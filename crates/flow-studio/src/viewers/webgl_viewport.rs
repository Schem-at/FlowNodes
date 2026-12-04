//! Hardware-accelerated WebGL2 3D Minecraft schematic viewport for `wasm32-unknown-unknown`.
//!
//! Streams compact 20-byte interleaved `CompactVertex` chunks with `u16` indices directly
//! from `nucleation::meshing::CompactChunkStream` into WebGL2 VBOs/IBOs using ONE shared
//! texture atlas and ONE shared `RGBA32F` greedy tile-rect lookup texture, dropping each
//! chunk's CPU buffers immediately after GPU upload (zero retained CPU mesh).
//!
//! Features:
//! - AO-exact greedy-tiled full cubes (seamless `textureGrad` mipmaps across `fract()` repeats)
//!   alongside direct-atlas `schematic-mesher` geometry for stairs, slabs, glass, water, leaves,
//!   redstone, block entities, and entities.
//! - Per-chunk AABB frustum culling + Y-slice culling, zero per-frame heap allocations.
//! - Automatic LOD safety valve (`1× -> 2× -> 4× -> 8× -> bounding shell`) if a huge or
//!   high-entropy noisy build exceeds the GPU vertex budget or triggers WebGL `OUT_OF_MEMORY`.

use nucleation::UniversalSchematic;
use nucleation::meshing::{CompactBatch, CompactChunkMesh, MeshConfig, ResourcePackSource};
use std::cell::RefCell;
use wasm_bindgen::JsCast;
use web_sys::{
    HtmlCanvasElement, WebGl2RenderingContext as GL, WebGlBuffer, WebGlProgram, WebGlShader,
    WebGlTexture, WebGlUniformLocation, WebGlVertexArrayObject,
};

use crate::theme::{viewport_3d_bg_srgb, viewport_3d_grid_srgb};
use crate::viewers::schematic::CameraState;

/// Maximum GPU vertices uploaded for a single model (~138 MiB VRAM with u16 indices).
/// Exceeding this budget triggers graceful fallback to a coarser LOD step instead of OOM.
const MAX_GPU_VERTICES: usize = 6_000_000;
const TILE_TEX_WIDTH: usize = 256;

const MESH_VERT_SRC: &str = r#"#version 300 es
precision highp float;

layout(location = 0) in ivec3 a_pos;
layout(location = 1) in uint a_tile_id;
layout(location = 2) in vec3 a_normal;
layout(location = 3) in vec4 a_color;
layout(location = 4) in uvec2 a_uv;

uniform mat4 u_view_proj;
uniform vec3 u_chunk_origin;
uniform float u_pos_scale;
uniform sampler2D u_tile_rects;

out vec3 v_normal;
out vec2 v_uv;
out vec4 v_color;
out float v_world_y;
flat out vec4 v_tile_rect;

void main() {
    vec3 world_pos = u_chunk_origin + vec3(a_pos) * u_pos_scale;
    gl_Position = u_view_proj * vec4(world_pos, 1.0);
    v_normal = a_normal;
    v_color = a_color;
    v_world_y = world_pos.y;
    if (a_tile_id == 0u) {
        v_uv = vec2(a_uv) * (1.0 / 65535.0);
        v_tile_rect = vec4(0.0, 0.0, -1.0, 0.0);
    } else {
        int idx = int(a_tile_id) - 1;
        v_uv = vec2(a_uv) * (1.0 / 1024.0);
        v_tile_rect = texelFetch(u_tile_rects, ivec2(idx & 255, idx >> 8), 0);
    }
}
"#;

const MESH_FRAG_SRC: &str = r#"#version 300 es
precision highp float;

in vec3 v_normal;
in vec2 v_uv;
in vec4 v_color;
in float v_world_y;
flat in vec4 v_tile_rect;

uniform sampler2D u_atlas;
uniform vec2 u_atlas_inv_size;
uniform float u_alpha_cutoff;
uniform float u_y_cutoff;

out vec4 out_color;

void main() {
    if (v_world_y > u_y_cutoff) {
        discard;
    }

    vec4 tex;
    if (v_tile_rect.z < 0.0) {
        tex = texture(u_atlas, v_uv);
    } else {
        vec2 frac_uv = fract(v_uv);
        vec2 half_px = 0.5 * u_atlas_inv_size;
        vec2 tile_span = max(v_tile_rect.zw - 2.0 * half_px, vec2(0.0));
        vec2 atlas_uv = v_tile_rect.xy + half_px + frac_uv * tile_span;
        // Clamp derivatives so mip selection stays inside this 16x16 tile and
        // never averages across adjacent atlas tiles or empty padding at far zoom.
        vec2 max_grad = v_tile_rect.zw * 0.125;
        vec2 uv_dx = clamp(dFdx(v_uv) * v_tile_rect.zw, -max_grad, max_grad);
        vec2 uv_dy = clamp(dFdy(v_uv) * v_tile_rect.zw, -max_grad, max_grad);
        tex = textureGrad(u_atlas, atlas_uv, uv_dx, uv_dy);
        tex.a = 1.0;
    }

    float mat_alpha = tex.a * v_color.a;
    if (mat_alpha <= 0.004) {
        discard;
    }
    if (u_alpha_cutoff > 0.0 && mat_alpha < u_alpha_cutoff) {
        discard;
    }

    vec3 n = normalize(v_normal);
    vec3 sun_dir = normalize(vec3(0.50, 0.92, 0.42));
    vec3 fill_dir = normalize(vec3(-0.62, 0.30, -0.48));

    float sun = max(dot(n, sun_dir), 0.0);
    float fill = max(dot(n, fill_dir), 0.0);
    vec3 hemi = mix(vec3(0.42, 0.43, 0.47), vec3(0.76, 0.78, 0.82), n.y * 0.5 + 0.5);
    vec3 lighting = hemi * 0.72 + vec3(0.42, 0.41, 0.39) * sun + vec3(0.11, 0.12, 0.15) * fill;

    // Nucleation's vertex color already carries biome tint and baked corner AO.
    vec3 rgb = tex.rgb * v_color.rgb * lighting;
    out_color = vec4(clamp(rgb, 0.0, 1.0), mat_alpha);
}
"#;

const LINE_VERT_SRC: &str = r#"#version 300 es
precision highp float;

layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec4 a_color;

uniform mat4 u_view_proj;

out vec4 v_color;

void main() {
    gl_Position = u_view_proj * vec4(a_pos, 1.0);
    v_color = a_color;
}
"#;

const LINE_FRAG_SRC: &str = r#"#version 300 es
precision highp float;

in vec4 v_color;
out vec4 out_color;

void main() {
    out_color = v_color;
}
"#;

/// Summary returned after streaming a schematic into WebGL2.
#[derive(Clone, Debug, Default)]
pub struct UploadSummary {
    pub lod_step: u32,
    pub chunk_count: usize,
    pub total_vertices: usize,
    pub total_triangles: usize,
    pub note: Option<String>,
}

struct GpuBatch {
    vao: WebGlVertexArrayObject,
    _vbo: WebGlBuffer,
    _ibo: WebGlBuffer,
    index_count: i32,
}

impl GpuBatch {
    fn dispose(self, gl: &GL) {
        gl.delete_vertex_array(Some(&self.vao));
        gl.delete_buffer(Some(&self._vbo));
        gl.delete_buffer(Some(&self._ibo));
    }
}

struct GpuChunk {
    origin: [f32; 3],
    pos_scale: f32,
    bounds_min: [f32; 3],
    bounds_max: [f32; 3],
    opaque: Vec<GpuBatch>,
    cutout: Vec<GpuBatch>,
    transparent: Vec<GpuBatch>,
}

impl GpuChunk {
    fn dispose(self, gl: &GL) {
        for b in self.opaque {
            b.dispose(gl);
        }
        for b in self.cutout {
            b.dispose(gl);
        }
        for b in self.transparent {
            b.dispose(gl);
        }
    }
}

struct GpuGrid {
    vao: WebGlVertexArrayObject,
    _vbo: WebGlBuffer,
    vertex_count: i32,
}

impl GpuGrid {
    fn dispose(self, gl: &GL) {
        gl.delete_vertex_array(Some(&self.vao));
        gl.delete_buffer(Some(&self._vbo));
    }
}

struct WebGlViewport {
    canvas: HtmlCanvasElement,
    gl: GL,
    mesh_prog: WebGlProgram,
    u_mesh_vp: Option<WebGlUniformLocation>,
    u_chunk_origin: Option<WebGlUniformLocation>,
    u_pos_scale: Option<WebGlUniformLocation>,
    u_mesh_atlas: Option<WebGlUniformLocation>,
    u_tile_rects: Option<WebGlUniformLocation>,
    u_atlas_inv_size: Option<WebGlUniformLocation>,
    u_mesh_alpha_cutoff: Option<WebGlUniformLocation>,
    u_mesh_y_cutoff: Option<WebGlUniformLocation>,
    line_prog: WebGlProgram,
    u_line_vp: Option<WebGlUniformLocation>,
    uploaded_key: Option<(u64, u64)>, // (model_id, pack_version)
    atlas: Option<WebGlTexture>,
    atlas_inv_size: [f32; 2],
    tile_rects_tex: Option<WebGlTexture>,
    chunks: Vec<GpuChunk>,
    grid: Option<GpuGrid>,
    bounds_min: [f32; 3],
    bounds_max: [f32; 3],
    last_rect: Option<(f32, f32, f32, f32)>,
    last_clip_quantized: Option<[i32; 4]>,
    visible: bool,
    /// Reused staging buffers during streaming upload (cleared & shrunk after upload).
    stage_verts: Vec<u8>,
    stage_indices: Vec<u8>,
}

thread_local! {
    /// The area the view may show in (left, top, right, bottom).
    static CLIP: RefCell<Option<[f32; 4]>> = const { RefCell::new(None) };
    static VIEWPORT: RefCell<Option<WebGlViewport>> = const { RefCell::new(None) };
}

fn compile_shader(gl: &GL, ty: u32, src: &str) -> Result<WebGlShader, String> {
    let shader = gl
        .create_shader(ty)
        .ok_or_else(|| "create_shader failed".to_owned())?;
    gl.shader_source(&shader, src);
    gl.compile_shader(&shader);
    if gl
        .get_shader_parameter(&shader, GL::COMPILE_STATUS)
        .as_bool()
        .unwrap_or(false)
    {
        Ok(shader)
    } else {
        let log = gl.get_shader_info_log(&shader).unwrap_or_default();
        gl.delete_shader(Some(&shader));
        Err(format!("WebGL2 shader compile failed: {log}"))
    }
}

fn link_program(gl: &GL, vert_src: &str, frag_src: &str) -> Result<WebGlProgram, String> {
    let vs = compile_shader(gl, GL::VERTEX_SHADER, vert_src)?;
    let fs = compile_shader(gl, GL::FRAGMENT_SHADER, frag_src)?;
    let prog = gl
        .create_program()
        .ok_or_else(|| "create_program failed".to_owned())?;
    gl.attach_shader(&prog, &vs);
    gl.attach_shader(&prog, &fs);
    gl.link_program(&prog);
    gl.delete_shader(Some(&vs));
    gl.delete_shader(Some(&fs));
    if gl
        .get_program_parameter(&prog, GL::LINK_STATUS)
        .as_bool()
        .unwrap_or(false)
    {
        Ok(prog)
    } else {
        let log = gl.get_program_info_log(&prog).unwrap_or_default();
        gl.delete_program(Some(&prog));
        Err(format!("WebGL2 program link failed: {log}"))
    }
}

fn upload_vbo(gl: &GL, target: u32, bytes: &[u8]) -> Option<WebGlBuffer> {
    let buf = gl.create_buffer()?;
    gl.bind_buffer(target, Some(&buf));
    gl.buffer_data_with_u8_array(target, bytes, GL::STATIC_DRAW);
    Some(buf)
}

fn upload_compact_batch(
    gl: &GL,
    batch: &CompactBatch,
    stage_verts: &mut Vec<u8>,
    stage_indices: &mut Vec<u8>,
) -> Option<GpuBatch> {
    if batch.is_empty() {
        return None;
    }
    stage_verts.clear();
    let vbytes = batch.vertices.len() * 20;
    if stage_verts.capacity() < vbytes {
        stage_verts.try_reserve(vbytes - stage_verts.len()).ok()?;
    }
    for v in &batch.vertices {
        stage_verts.extend_from_slice(&v.pos[0].to_le_bytes());
        stage_verts.extend_from_slice(&v.pos[1].to_le_bytes());
        stage_verts.extend_from_slice(&v.pos[2].to_le_bytes());
        stage_verts.extend_from_slice(&v.tile_id.to_le_bytes());
        stage_verts.extend_from_slice(&[
            v.normal[0] as u8,
            v.normal[1] as u8,
            v.normal[2] as u8,
            v.normal[3] as u8,
        ]);
        stage_verts.extend_from_slice(&v.color);
        stage_verts.extend_from_slice(&v.uv[0].to_le_bytes());
        stage_verts.extend_from_slice(&v.uv[1].to_le_bytes());
    }

    stage_indices.clear();
    let ibytes = batch.indices.len() * 2;
    if stage_indices.capacity() < ibytes {
        stage_indices.try_reserve(ibytes - stage_indices.len()).ok()?;
    }
    for &idx in &batch.indices {
        stage_indices.extend_from_slice(&idx.to_le_bytes());
    }

    let vao = gl.create_vertex_array()?;
    gl.bind_vertex_array(Some(&vao));

    let vbo = upload_vbo(gl, GL::ARRAY_BUFFER, stage_verts)?;
    let stride = 20;
    // location 0: ivec3 a_pos (3 × i16, offset 0)
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_i_pointer_with_i32(0, 3, GL::SHORT, stride, 0);
    // location 1: uint a_tile_id (1 × u16, offset 6)
    gl.enable_vertex_attrib_array(1);
    gl.vertex_attrib_i_pointer_with_i32(1, 1, GL::UNSIGNED_SHORT, stride, 6);
    // location 2: vec3 a_normal (3 × snorm i8, offset 8)
    gl.enable_vertex_attrib_array(2);
    gl.vertex_attrib_pointer_with_i32(2, 3, GL::BYTE, true, stride, 8);
    // location 3: vec4 a_color (4 × unorm u8, offset 12)
    gl.enable_vertex_attrib_array(3);
    gl.vertex_attrib_pointer_with_i32(3, 4, GL::UNSIGNED_BYTE, true, stride, 12);
    // location 4: uvec2 a_uv (2 × u16, offset 16)
    gl.enable_vertex_attrib_array(4);
    gl.vertex_attrib_i_pointer_with_i32(4, 2, GL::UNSIGNED_SHORT, stride, 16);

    let ibo = upload_vbo(gl, GL::ELEMENT_ARRAY_BUFFER, stage_indices)?;

    gl.bind_vertex_array(None);
    gl.bind_buffer(GL::ARRAY_BUFFER, None);
    gl.bind_buffer(GL::ELEMENT_ARRAY_BUFFER, None);

    Some(GpuBatch {
        vao,
        _vbo: vbo,
        _ibo: ibo,
        index_count: batch.indices.len() as i32,
    })
}

fn dilate_transparent_rgb(width: usize, height: usize, pixels: &[u8]) -> Vec<u8> {
    let mut buf = pixels.to_vec();
    let mut next = buf.clone();
    // Spread RGB from opaque/translucent texels into adjacent alpha==0 padding
    // without modifying alpha, preventing dark RGB bleeding during mipmap generation.
    for _ in 0..4 {
        let mut changed = false;
        for y in 0..height {
            for x in 0..width {
                let i = (y * width + x) * 4;
                if buf[i + 3] != 0 || (buf[i] | buf[i + 1] | buf[i + 2]) != 0 {
                    continue;
                }
                let mut r = 0u32;
                let mut g = 0u32;
                let mut b = 0u32;
                let mut count = 0u32;
                for dy in -1i32..=1 {
                    let ny = y as i32 + dy;
                    if ny < 0 || ny >= height as i32 {
                        continue;
                    }
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = x as i32 + dx;
                        if nx < 0 || nx >= width as i32 {
                            continue;
                        }
                        let ni = (ny as usize * width + nx as usize) * 4;
                        if buf[ni + 3] != 0 || (buf[ni] | buf[ni + 1] | buf[ni + 2]) != 0 {
                            r += buf[ni] as u32;
                            g += buf[ni + 1] as u32;
                            b += buf[ni + 2] as u32;
                            count += 1;
                        }
                    }
                }
                if count > 0 {
                    next[i] = (r / count) as u8;
                    next[i + 1] = (g / count) as u8;
                    next[i + 2] = (b / count) as u8;
                    changed = true;
                }
            }
        }
        buf.copy_from_slice(&next);
        if !changed {
            break;
        }
    }
    buf
}

fn upload_atlas_tex(gl: &GL, width: u32, height: u32, pixels: &[u8]) -> Option<(WebGlTexture, [f32; 2])> {
    let tex = gl.create_texture()?;
    gl.bind_texture(GL::TEXTURE_2D, Some(&tex));
    gl.pixel_storei(GL::UNPACK_FLIP_Y_WEBGL, 0);
    gl.pixel_storei(GL::UNPACK_ALIGNMENT, 1);

    let w = width.max(1) as i32;
    let h = height.max(1) as i32;
    let fallback_px = [255u8, 255, 255, 255];
    let dilated;
    let (tw, th, px) = if pixels.len() == (w as usize * h as usize * 4) {
        dilated = dilate_transparent_rgb(w as usize, h as usize, pixels);
        (w, h, dilated.as_slice())
    } else {
        (1, 1, &fallback_px[..])
    };

    let _ = gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
        GL::TEXTURE_2D,
        0,
        GL::RGBA as i32,
        tw,
        th,
        0,
        GL::RGBA,
        GL::UNSIGNED_BYTE,
        Some(px),
    );
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_WRAP_S, GL::CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_WRAP_T, GL::CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_MAG_FILTER, GL::NEAREST as i32);
    gl.tex_parameteri(
        GL::TEXTURE_2D,
        GL::TEXTURE_MIN_FILTER,
        GL::NEAREST_MIPMAP_LINEAR as i32,
    );
    // Cap mipmap chain at level 3 (2x2 per 16x16 tile) so distant views never
    // bleed across tile borders in the shared atlas.
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_MAX_LEVEL, 3);
    gl.generate_mipmap(GL::TEXTURE_2D);
    gl.bind_texture(GL::TEXTURE_2D, None);
    Some((tex, [1.0 / tw as f32, 1.0 / th as f32]))
}

fn upload_tile_rects_tex(gl: &GL, rects: &[[f32; 4]]) -> Option<WebGlTexture> {
    let tex = gl.create_texture()?;
    gl.bind_texture(GL::TEXTURE_2D, Some(&tex));
    gl.pixel_storei(GL::UNPACK_FLIP_Y_WEBGL, 0);
    gl.pixel_storei(GL::UNPACK_ALIGNMENT, 1);

    let rows = (rects.len().max(1) + TILE_TEX_WIDTH - 1) / TILE_TEX_WIDTH;
    let mut flat = vec![0.0f32; TILE_TEX_WIDTH * rows * 4];
    for (i, r) in rects.iter().enumerate() {
        let base = i * 4;
        flat[base..base + 4].copy_from_slice(r);
    }
    let js_arr = js_sys::Float32Array::from(flat.as_slice());
    let _ = gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_array_buffer_view(
        GL::TEXTURE_2D,
        0,
        GL::RGBA32F as i32,
        TILE_TEX_WIDTH as i32,
        rows as i32,
        0,
        GL::RGBA,
        GL::FLOAT,
        Some(&js_arr),
    );
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_WRAP_S, GL::CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_WRAP_T, GL::CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_MAG_FILTER, GL::NEAREST as i32);
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_MIN_FILTER, GL::NEAREST as i32);
    gl.bind_texture(GL::TEXTURE_2D, None);
    Some(tex)
}

fn build_grid_gpu(gl: &GL, bmin: [f32; 3], bmax: [f32; 3]) -> Option<GpuGrid> {
    let cx = (bmin[0] + bmax[0]) * 0.5;
    let cz = (bmin[2] + bmax[2]) * 0.5;
    let span = (bmax[0] - bmin[0]).max(bmax[2] - bmin[2]).max(8.0);
    let half = ((span * 0.5 + 4.0).ceil() as i32).clamp(8, 256);
    let step = if half > 128 {
        8
    } else if half > 48 {
        4
    } else if half > 24 {
        2
    } else {
        1
    };
    let y = bmin[1] - 0.01;
    let [gr, gg, gb] = viewport_3d_grid_srgb();
    let base_col = [gr as f32 / 255.0, gg as f32 / 255.0, gb as f32 / 255.0, 0.55];
    let x_axis_col = [0.64, 0.34, 0.34, 0.72];
    let z_axis_col = [0.36, 0.50, 0.66, 0.72];

    let mut data: Vec<f32> = Vec::new();
    let push_v = |buf: &mut Vec<f32>, p: [f32; 3], c: [f32; 4]| {
        buf.extend_from_slice(&p);
        buf.extend_from_slice(&c);
    };

    let cx_i = cx.round() as i32;
    let cz_i = cz.round() as i32;
    let x0 = (cx_i - half) as f32;
    let x1 = (cx_i + half) as f32;
    let z0 = (cz_i - half) as f32;
    let z1 = (cz_i + half) as f32;

    let mut k = -half;
    while k <= half {
        let xf = (cx_i + k) as f32;
        let zf = (cz_i + k) as f32;
        let col_z = if k == 0 { z_axis_col } else { base_col };
        let col_x = if k == 0 { x_axis_col } else { base_col };
        push_v(&mut data, [xf, y, z0], col_z);
        push_v(&mut data, [xf, y, z1], col_z);
        push_v(&mut data, [x0, y, zf], col_x);
        push_v(&mut data, [x1, y, zf], col_x);
        k += step;
    }

    let vao = gl.create_vertex_array()?;
    gl.bind_vertex_array(Some(&vao));
    let mut bytes = Vec::with_capacity(data.len() * 4);
    for &f in &data {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    let vbo = upload_vbo(gl, GL::ARRAY_BUFFER, &bytes)?;
    let stride = 7 * 4;
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_pointer_with_i32(0, 3, GL::FLOAT, false, stride, 0);
    gl.enable_vertex_attrib_array(1);
    gl.vertex_attrib_pointer_with_i32(1, 4, GL::FLOAT, false, stride, 3 * 4);
    gl.bind_vertex_array(None);
    gl.bind_buffer(GL::ARRAY_BUFFER, None);

    Some(GpuGrid {
        vao,
        _vbo: vbo,
        vertex_count: (data.len() / 7) as i32,
    })
}

/// Build a fallback 12-triangle bounding-box shell when even 8× LOD exceeds GPU memory.
fn build_bounding_shell_chunk(bmin: [f32; 3], bmax: [f32; 3]) -> CompactChunkMesh {
    use nucleation::meshing::CompactVertex;
    let span = (bmax[0] - bmin[0])
        .max(bmax[1] - bmin[1])
        .max(bmax[2] - bmin[2])
        .max(1.0);
    let pos_scale = span / 16384.0;
    let inv = 1.0 / pos_scale;
    let q = |x: f32, y: f32, z: f32| -> [i16; 3] {
        [
            ((x - bmin[0]) * inv).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
            ((y - bmin[1]) * inv).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
            ((z - bmin[2]) * inv).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
        ]
    };
    let (x0, y0, z0) = (bmin[0], bmin[1], bmin[2]);
    let (x1, y1, z1) = (bmax[0], bmax[1], bmax[2]);
    let col = [148, 163, 184, 255];
    let faces: [([i8; 4], [[i16; 3]; 4]); 6] = [
        ([0, 127, 0, 0], [q(x0, y1, z0), q(x1, y1, z0), q(x1, y1, z1), q(x0, y1, z1)]),
        ([0, -127, 0, 0], [q(x0, y0, z1), q(x1, y0, z1), q(x1, y0, z0), q(x0, y0, z0)]),
        ([0, 0, -127, 0], [q(x1, y1, z0), q(x0, y1, z0), q(x0, y0, z0), q(x1, y0, z0)]),
        ([0, 0, 127, 0], [q(x0, y1, z1), q(x1, y1, z1), q(x1, y0, z1), q(x0, y0, z1)]),
        ([-127, 0, 0, 0], [q(x0, y1, z0), q(x0, y1, z1), q(x0, y0, z1), q(x0, y0, z0)]),
        ([127, 0, 0, 0], [q(x1, y1, z1), q(x1, y1, z0), q(x1, y0, z0), q(x1, y0, z1)]),
    ];
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (normal, pts) in faces {
        let base = vertices.len() as u16;
        for p in pts {
            vertices.push(CompactVertex {
                pos: p,
                tile_id: 0,
                normal,
                color: col,
                uv: [0, 0],
            });
        }
        indices.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
    }
    CompactChunkMesh {
        origin: bmin,
        pos_scale,
        bounds_min: bmin,
        bounds_max: bmax,
        opaque: vec![CompactBatch { vertices, indices }],
        cutout: Vec::new(),
        transparent: Vec::new(),
    }
}

impl WebGlViewport {
    fn create() -> Option<Self> {
        let win = web_sys::window()?;
        let doc = win.document()?;
        let body = doc.body()?;

        let canvas: HtmlCanvasElement = if let Some(el) = doc.get_element_by_id("flow-studio-3d-canvas") {
            el.dyn_into().ok()?
        } else {
            let el = doc.create_element("canvas").ok()?;
            el.set_id("flow-studio-3d-canvas");
            let canvas: HtmlCanvasElement = el.dyn_into().ok()?;
            let style = canvas.style();
            let _ = style.set_property("position", "fixed");
            let _ = style.set_property("pointer-events", "none");
            let _ = style.set_property("z-index", "2");
            let _ = style.set_property("border-radius", "5px");
            let _ = style.set_property("display", "none");
            let _ = body.append_child(&canvas);
            canvas
        };

        let opts = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&opts, &"antialias".into(), &true.into());
        let _ = js_sys::Reflect::set(&opts, &"alpha".into(), &false.into());
        let _ = js_sys::Reflect::set(&opts, &"depth".into(), &true.into());
        let _ = js_sys::Reflect::set(&opts, &"preserveDrawingBuffer".into(), &false.into());
        let _ = js_sys::Reflect::set(&opts, &"powerPreference".into(), &"high-performance".into());

        let gl: GL = canvas
            .get_context_with_context_options("webgl2", &opts)
            .ok()??
            .dyn_into()
            .ok()?;

        let mesh_prog = link_program(&gl, MESH_VERT_SRC, MESH_FRAG_SRC).ok()?;
        let u_mesh_vp = gl.get_uniform_location(&mesh_prog, "u_view_proj");
        let u_chunk_origin = gl.get_uniform_location(&mesh_prog, "u_chunk_origin");
        let u_pos_scale = gl.get_uniform_location(&mesh_prog, "u_pos_scale");
        let u_mesh_atlas = gl.get_uniform_location(&mesh_prog, "u_atlas");
        let u_tile_rects = gl.get_uniform_location(&mesh_prog, "u_tile_rects");
        let u_atlas_inv_size = gl.get_uniform_location(&mesh_prog, "u_atlas_inv_size");
        let u_mesh_alpha_cutoff = gl.get_uniform_location(&mesh_prog, "u_alpha_cutoff");
        let u_mesh_y_cutoff = gl.get_uniform_location(&mesh_prog, "u_y_cutoff");

        let line_prog = link_program(&gl, LINE_VERT_SRC, LINE_FRAG_SRC).ok()?;
        let u_line_vp = gl.get_uniform_location(&line_prog, "u_view_proj");

        Some(Self {
            canvas,
            gl,
            mesh_prog,
            u_mesh_vp,
            u_chunk_origin,
            u_pos_scale,
            u_mesh_atlas,
            u_tile_rects,
            u_atlas_inv_size,
            u_mesh_alpha_cutoff,
            u_mesh_y_cutoff,
            line_prog,
            u_line_vp,
            uploaded_key: None,
            atlas: None,
            atlas_inv_size: [1.0, 1.0],
            tile_rects_tex: None,
            chunks: Vec::new(),
            grid: None,
            bounds_min: [0.0; 3],
            bounds_max: [1.0; 3],
            last_rect: None,
            last_clip_quantized: None,
            visible: false,
            stage_verts: Vec::new(),
            stage_indices: Vec::new(),
        })
    }

    fn release_scene(&mut self) {
        for chunk in self.chunks.drain(..) {
            chunk.dispose(&self.gl);
        }
        if let Some(atlas) = self.atlas.take() {
            self.gl.delete_texture(Some(&atlas));
        }
        if let Some(tex) = self.tile_rects_tex.take() {
            self.gl.delete_texture(Some(&tex));
        }
        if let Some(grid) = self.grid.take() {
            grid.dispose(&self.gl);
        }
        self.uploaded_key = None;
        self.stage_verts = Vec::new();
        self.stage_indices = Vec::new();
    }

    fn upload_chunk_mesh(&mut self, mesh: &CompactChunkMesh) -> Option<GpuChunk> {
        let mut opaque = Vec::with_capacity(mesh.opaque.len());
        for b in &mesh.opaque {
            if let Some(gb) =
                upload_compact_batch(&self.gl, b, &mut self.stage_verts, &mut self.stage_indices)
            {
                opaque.push(gb);
            }
        }
        let mut cutout = Vec::with_capacity(mesh.cutout.len());
        for b in &mesh.cutout {
            if let Some(gb) =
                upload_compact_batch(&self.gl, b, &mut self.stage_verts, &mut self.stage_indices)
            {
                cutout.push(gb);
            }
        }
        let mut transparent = Vec::with_capacity(mesh.transparent.len());
        for b in &mesh.transparent {
            if let Some(gb) =
                upload_compact_batch(&self.gl, b, &mut self.stage_verts, &mut self.stage_indices)
            {
                transparent.push(gb);
            }
        }
        if opaque.is_empty() && cutout.is_empty() && transparent.is_empty() {
            return None;
        }
        Some(GpuChunk {
            origin: mesh.origin,
            pos_scale: mesh.pos_scale,
            bounds_min: mesh.bounds_min,
            bounds_max: mesh.bounds_max,
            opaque,
            cutout,
            transparent,
        })
    }

    /// Stream `schematic` directly into WebGL2 chunk by chunk, dropping CPU mesh
    /// buffers after each chunk upload. Automatically steps down to coarser LOD
    /// (`2× -> 4× -> 8× -> bounding shell`) if vertex budget or GPU memory is exceeded.
    fn upload_streaming(
        &mut self,
        model_id: u64,
        pack_version: u64,
        schematic: &UniversalSchematic,
        pack: &ResourcePackSource,
        fallback_dims: [i32; 3],
        fallback_min_y: i32,
    ) -> UploadSummary {
        if self.uploaded_key == Some((model_id, pack_version)) {
            return UploadSummary {
                lod_step: 1,
                chunk_count: self.chunks.len(),
                ..Default::default()
            };
        }

        let cfg = MeshConfig::default();

        // Clear any stale WebGL error before measuring OOM during upload.
        while self.gl.get_error() != GL::NO_ERROR {}

        for &lod in &[1u32, 2, 4, 8] {
            self.release_scene();

            let mut stream = match schematic.stream_compact_chunks(pack, &cfg, lod) {
                Ok(s) => s,
                Err(err) => {
                    log::warn!("flow-studio: meshing at LOD {lod}x failed: {err}");
                    continue;
                }
            };

            // Upload shared atlas ONCE and immediately drop its CPU pixels!
            if let Some(atlas) = stream.take_atlas() {
                if let Some((tex, inv)) =
                    upload_atlas_tex(&self.gl, atlas.width, atlas.height, &atlas.pixels)
                {
                    self.atlas = Some(tex);
                    self.atlas_inv_size = inv;
                }
                drop(atlas);
            }
            self.tile_rects_tex = upload_tile_rects_tex(&self.gl, stream.tile_rects());

            let mut bmin = [f32::MAX; 3];
            let mut bmax = [f32::MIN; 3];
            let mut total_verts = 0usize;
            let mut total_tris = 0usize;
            let mut exceeded_budget = false;

            for chunk_res in &mut stream {
                let chunk = match chunk_res {
                    Ok(c) => c,
                    Err(err) => {
                        log::warn!("flow-studio: chunk stream failed at LOD {lod}x: {err}");
                        exceeded_budget = true;
                        break;
                    }
                };
                let cv = chunk.total_vertices();
                let ct = chunk.total_triangles();
                if total_verts + cv > MAX_GPU_VERTICES {
                    exceeded_budget = true;
                    break;
                }
                for i in 0..3 {
                    bmin[i] = bmin[i].min(chunk.bounds_min[i]);
                    bmax[i] = bmax[i].max(chunk.bounds_max[i]);
                }
                if let Some(gpu_chunk) = self.upload_chunk_mesh(&chunk) {
                    self.chunks.push(gpu_chunk);
                    total_verts += cv;
                    total_tris += ct;
                }
                drop(chunk);

                // Check for GPU OOM periodically (every 32 chunks) to avoid stalling WebGL.
                if self.chunks.len() % 32 == 0 && self.gl.get_error() == GL::OUT_OF_MEMORY {
                    log::warn!("flow-studio: WebGL OUT_OF_MEMORY at LOD {lod}x ({total_verts} verts)");
                    exceeded_budget = true;
                    break;
                }
            }

            if !exceeded_budget && self.gl.get_error() == GL::OUT_OF_MEMORY {
                exceeded_budget = true;
            }

            // Free transient staging buffers immediately.
            self.stage_verts = Vec::new();
            self.stage_indices = Vec::new();

            if exceeded_budget {
                continue;
            }

            if bmin[0] > bmax[0] {
                bmin = [0.0; 3];
                bmax = [1.0; 3];
            }
            self.bounds_min = bmin;
            self.bounds_max = bmax;
            self.grid = build_grid_gpu(&self.gl, bmin, bmax);
            self.uploaded_key = Some((model_id, pack_version));

            let note = if lod > 1 {
                Some(format!(
                    "{lod}× LOD preview ({} tris) — full build kept for export",
                    total_tris
                ))
            } else {
                None
            };
            log::info!(
                "flow-studio: streamed {} chunks ({} verts, {} tris, LOD {}x)",
                self.chunks.len(),
                total_verts,
                total_tris,
                lod
            );
            return UploadSummary {
                lod_step: lod,
                chunk_count: self.chunks.len(),
                total_vertices: total_verts,
                total_triangles: total_tris,
                note,
            };
        }

        // Last-resort safety valve: bounding-box shell so the editor never crashes.
        self.release_scene();
        let bmin = [0.0, fallback_min_y as f32, 0.0];
        let bmax = [
            fallback_dims[0].max(1) as f32,
            (fallback_min_y + fallback_dims[1].max(1)) as f32,
            fallback_dims[2].max(1) as f32,
        ];
        if let Some((tex, inv)) = upload_atlas_tex(&self.gl, 1, 1, &[255, 255, 255, 255]) {
            self.atlas = Some(tex);
            self.atlas_inv_size = inv;
        }
        self.tile_rects_tex = upload_tile_rects_tex(&self.gl, &[]);
        let shell = build_bounding_shell_chunk(bmin, bmax);
        if let Some(gc) = self.upload_chunk_mesh(&shell) {
            self.chunks.push(gc);
        }
        self.stage_verts = Vec::new();
        self.stage_indices = Vec::new();
        self.bounds_min = bmin;
        self.bounds_max = bmax;
        self.grid = build_grid_gpu(&self.gl, bmin, bmax);
        self.uploaded_key = Some((model_id, pack_version));

        UploadSummary {
            lod_step: 0,
            chunk_count: self.chunks.len(),
            total_vertices: 24,
            total_triangles: 12,
            note: Some("Bounding-shell preview (build exceeds GPU budget; full build kept for export)".to_owned()),
        }
    }

    fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            let _ = self
                .canvas
                .style()
                .set_property("display", if visible { "block" } else { "none" });
        }
    }

    fn sync_rect(&mut self, x: f32, y: f32, w: f32, h: f32) -> (u32, u32) {
        let dpr = web_sys::window()
            .map(|win| win.device_pixel_ratio() as f32)
            .unwrap_or(1.0)
            .clamp(1.0, 2.5);
        let cw = w.max(1.0);
        let ch = h.max(1.0);
        let pw = (cw * dpr).round().max(1.0) as u32;
        let ph = (ch * dpr).round().max(1.0) as u32;

        if self.last_rect != Some((x, y, cw, ch)) {
            let style = self.canvas.style();
            let _ = style.set_property("left", &format!("{x:.1}px"));
            let _ = style.set_property("top", &format!("{y:.1}px"));
            let _ = style.set_property("width", &format!("{cw:.1}px"));
            let _ = style.set_property("height", &format!("{ch:.1}px"));
            self.last_rect = Some((x, y, cw, ch));
        }
        if self.canvas.width() != pw {
            self.canvas.set_width(pw);
        }
        if self.canvas.height() != ph {
            self.canvas.set_height(ph);
        }
        (pw, ph)
    }

    fn draw_scene(&self, cam: &CameraState, min_y: i32, max_y_rel: i32, pw: u32, ph: u32) {
        let gl = &self.gl;
        gl.viewport(0, 0, pw as i32, ph as i32);

        let [br, bg, bb] = viewport_3d_bg_srgb();
        gl.clear_color(
            br as f32 / 255.0,
            bg as f32 / 255.0,
            bb as f32 / 255.0,
            1.0,
        );
        gl.depth_mask(true);
        gl.clear(GL::COLOR_BUFFER_BIT | GL::DEPTH_BUFFER_BIT);
        gl.enable(GL::DEPTH_TEST);
        gl.depth_func(GL::LESS);

        let aspect = pw.max(1) as f32 / ph.max(1) as f32;
        let vp = compute_gl_view_proj(self.bounds_min, self.bounds_max, cam, aspect);
        let frustum = extract_frustum_planes(&vp);

        // 1. Optional ground grid
        if cam.show_grid
            && let Some(grid) = &self.grid
        {
            gl.use_program(Some(&self.line_prog));
            gl.uniform_matrix4fv_with_f32_array(self.u_line_vp.as_ref(), false, &vp);
            gl.enable(GL::BLEND);
            gl.blend_func(GL::SRC_ALPHA, GL::ONE_MINUS_SRC_ALPHA);
            gl.depth_mask(false);
            gl.bind_vertex_array(Some(&grid.vao));
            gl.draw_arrays(GL::LINES, 0, grid.vertex_count);
            gl.bind_vertex_array(None);
            gl.depth_mask(true);
            gl.disable(GL::BLEND);
        }

        if self.chunks.is_empty() {
            return;
        }

        // Y-layer cutoff in world coordinates (unclipped when at max_y_rel)
        let y_cutoff = if cam.y_slice >= max_y_rel {
            1.0e9_f32
        } else {
            (min_y + cam.y_slice + 1) as f32 + 0.002
        };

        gl.use_program(Some(&self.mesh_prog));
        gl.uniform_matrix4fv_with_f32_array(self.u_mesh_vp.as_ref(), false, &vp);
        gl.uniform1i(self.u_mesh_atlas.as_ref(), 0);
        gl.uniform1i(self.u_tile_rects.as_ref(), 1);
        gl.uniform2f(
            self.u_atlas_inv_size.as_ref(),
            self.atlas_inv_size[0],
            self.atlas_inv_size[1],
        );
        gl.uniform1f(self.u_mesh_y_cutoff.as_ref(), y_cutoff);

        // Bind shared atlas + tile rect lookup texture ONCE for all chunks!
        gl.active_texture(GL::TEXTURE0);
        gl.bind_texture(GL::TEXTURE_2D, self.atlas.as_ref());
        gl.active_texture(GL::TEXTURE1);
        gl.bind_texture(GL::TEXTURE_2D, self.tile_rects_tex.as_ref());

        // 2. Opaque pass (depth write on, back-face culling on)
        gl.disable(GL::BLEND);
        gl.depth_mask(true);
        gl.enable(GL::CULL_FACE);
        gl.cull_face(GL::BACK);
        gl.uniform1f(self.u_mesh_alpha_cutoff.as_ref(), 0.0);
        for chunk in &self.chunks {
            if chunk.opaque.is_empty()
                || chunk.bounds_min[1] > y_cutoff
                || !aabb_in_frustum(&frustum, chunk.bounds_min, chunk.bounds_max)
            {
                continue;
            }
            gl.uniform3f(
                self.u_chunk_origin.as_ref(),
                chunk.origin[0],
                chunk.origin[1],
                chunk.origin[2],
            );
            gl.uniform1f(self.u_pos_scale.as_ref(), chunk.pos_scale);
            for batch in &chunk.opaque {
                gl.bind_vertex_array(Some(&batch.vao));
                gl.draw_elements_with_i32(GL::TRIANGLES, batch.index_count, GL::UNSIGNED_SHORT, 0);
            }
        }

        // 3. Cutout pass (foliage/grass/flowers/torches: alpha discard, double-sided)
        let mut cutout_bound = false;
        for chunk in &self.chunks {
            if chunk.cutout.is_empty()
                || chunk.bounds_min[1] > y_cutoff
                || !aabb_in_frustum(&frustum, chunk.bounds_min, chunk.bounds_max)
            {
                continue;
            }
            if !cutout_bound {
                gl.disable(GL::CULL_FACE);
                gl.uniform1f(self.u_mesh_alpha_cutoff.as_ref(), 0.5);
                cutout_bound = true;
            }
            gl.uniform3f(
                self.u_chunk_origin.as_ref(),
                chunk.origin[0],
                chunk.origin[1],
                chunk.origin[2],
            );
            gl.uniform1f(self.u_pos_scale.as_ref(), chunk.pos_scale);
            for batch in &chunk.cutout {
                gl.bind_vertex_array(Some(&batch.vao));
                gl.draw_elements_with_i32(GL::TRIANGLES, batch.index_count, GL::UNSIGNED_SHORT, 0);
            }
        }

        // 4. Transparent pass (water/glass/ice: alpha blend, depth write off)
        let mut trans_bound = false;
        for chunk in &self.chunks {
            if chunk.transparent.is_empty()
                || chunk.bounds_min[1] > y_cutoff
                || !aabb_in_frustum(&frustum, chunk.bounds_min, chunk.bounds_max)
            {
                continue;
            }
            if !trans_bound {
                gl.disable(GL::CULL_FACE);
                gl.enable(GL::BLEND);
                gl.blend_func(GL::SRC_ALPHA, GL::ONE_MINUS_SRC_ALPHA);
                gl.depth_mask(false);
                gl.uniform1f(self.u_mesh_alpha_cutoff.as_ref(), 0.0);
                trans_bound = true;
            }
            gl.uniform3f(
                self.u_chunk_origin.as_ref(),
                chunk.origin[0],
                chunk.origin[1],
                chunk.origin[2],
            );
            gl.uniform1f(self.u_pos_scale.as_ref(), chunk.pos_scale);
            for batch in &chunk.transparent {
                gl.bind_vertex_array(Some(&batch.vao));
                gl.draw_elements_with_i32(GL::TRIANGLES, batch.index_count, GL::UNSIGNED_SHORT, 0);
            }
        }

        gl.bind_vertex_array(None);
        gl.depth_mask(true);
        gl.disable(GL::BLEND);
    }

    #[allow(clippy::too_many_arguments)]
    fn capture_thumbnail(
        &mut self,
        model_id: u64,
        pack_version: u64,
        schematic: &UniversalSchematic,
        pack: &ResourcePackSource,
        fallback_dims: [i32; 3],
        cam: &CameraState,
        min_y: i32,
        max_y_rel: i32,
        width: u32,
        height: u32,
    ) -> Option<Vec<u8>> {
        if self.uploaded_key != Some((model_id, pack_version)) {
            self.upload_streaming(model_id, pack_version, schematic, pack, fallback_dims, min_y);
        }
        let prev_w = self.canvas.width();
        let prev_h = self.canvas.height();
        self.canvas.set_width(width);
        self.canvas.set_height(height);
        self.draw_scene(cam, min_y, max_y_rel, width, height);

        let mut flipped = vec![0u8; (width * height * 4) as usize];
        self.gl
            .read_pixels_with_opt_u8_array(
                0,
                0,
                width as i32,
                height as i32,
                GL::RGBA,
                GL::UNSIGNED_BYTE,
                Some(&mut flipped),
            )
            .ok()?;

        if prev_w > 0 && prev_h > 0 {
            self.canvas.set_width(prev_w);
            self.canvas.set_height(prev_h);
        }

        let row_bytes = (width * 4) as usize;
        let mut rgba = vec![0u8; flipped.len()];
        for y in 0..height as usize {
            let src_y = height as usize - 1 - y;
            rgba[y * row_bytes..(y + 1) * row_bytes]
                .copy_from_slice(&flipped[src_y * row_bytes..(src_y + 1) * row_bytes]);
        }
        Some(rgba)
    }
}

/// Stream a schematic directly into the WebGL2 viewport, returning upload stats & any LOD note.
pub fn upload_schematic_streaming(
    model_id: u64,
    pack_version: u64,
    schematic: &UniversalSchematic,
    pack: &ResourcePackSource,
    dims: [i32; 3],
    min_y: i32,
) -> Option<UploadSummary> {
    VIEWPORT.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = WebGlViewport::create();
        }
        let vp = slot.as_mut()?;
        Some(vp.upload_streaming(model_id, pack_version, schematic, pack, dims, min_y))
    })
}

/// Free all GPU buffers/textures held by the WebGL2 viewport (called before decoding a new run).
pub fn release_gpu_resources() {
    VIEWPORT.with(|cell| {
        if let Some(vp) = cell.borrow_mut().as_mut() {
            vp.release_scene();
        }
    });
}

/// Returns true if `(model_id, pack_version)` is already uploaded on the GPU.
pub fn is_uploaded(model_id: u64, pack_version: u64) -> bool {
    VIEWPORT.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|vp| vp.uploaded_key == Some((model_id, pack_version)))
    })
}

/// Sync the hardware WebGL2 `<canvas>` position & size to GPUI's viewport bounds and draw
/// the already-uploaded model (returns `false` if `(model_id, pack_version)` is not currently
/// resident on the GPU and needs streaming upload first).
pub fn sync_and_render_uploaded(
    model_id: u64,
    pack_version: u64,
    cam: &CameraState,
    min_y: i32,
    max_y_rel: i32,
    rect: (f32, f32, f32, f32),
) -> bool {
    let (x, y, w, h) = rect;
    if w < 4.0 || h < 4.0 {
        hide();
        return true;
    }
    VIEWPORT.with(|cell| {
        let mut slot = cell.borrow_mut();
        let Some(vp) = slot.as_mut() else {
            return false;
        };
        if vp.uploaded_key != Some((model_id, pack_version)) {
            return false;
        }
        vp.set_visible(true);
        let (pw, ph) = vp.sync_rect(x, y, w, h);
        vp.draw_scene(cam, min_y, max_y_rel, pw, ph);
        CLIP.with(|clip| {
            let quant = match *clip.borrow() {
                Some([left, top, right, bottom]) => Some([
                    ((top - y).max(0.0) * 10.0).round() as i32,
                    ((x + w - right).max(0.0) * 10.0).round() as i32,
                    ((y + h - bottom).max(0.0) * 10.0).round() as i32,
                    ((left - x).max(0.0) * 10.0).round() as i32,
                ]),
                None => None,
            };
            if vp.last_clip_quantized != quant {
                vp.last_clip_quantized = quant;
                let style = vp.canvas.style();
                match quant {
                    Some([t, r, b, l]) => {
                        let _ = style.set_property(
                            "clip-path",
                            &format!(
                                "inset({:.1}px {:.1}px {:.1}px {:.1}px)",
                                t as f32 * 0.1,
                                r as f32 * 0.1,
                                b as f32 * 0.1,
                                l as f32 * 0.1,
                            ),
                        );
                    }
                    None => {
                        let _ = style.set_property("clip-path", "none");
                    }
                }
            }
        });
        true
    })
}

/// Capture a thumbnail/snapshot directly from the already-uploaded GPU scene without
/// touching CPU schematic storage. Returns `None` if not currently uploaded.
pub fn capture_uploaded_thumbnail(
    model_id: u64,
    pack_version: u64,
    cam: &CameraState,
    min_y: i32,
    max_y_rel: i32,
    width: u32,
    height: u32,
) -> Option<Vec<u8>> {
    VIEWPORT.with(|cell| {
        let mut slot = cell.borrow_mut();
        let vp = slot.as_mut()?;
        if vp.uploaded_key != Some((model_id, pack_version)) {
            return None;
        }
        let prev_w = vp.canvas.width();
        let prev_h = vp.canvas.height();
        vp.canvas.set_width(width);
        vp.canvas.set_height(height);
        vp.draw_scene(cam, min_y, max_y_rel, width, height);

        let mut flipped = vec![0u8; (width * height * 4) as usize];
        vp.gl
            .read_pixels_with_opt_u8_array(
                0,
                0,
                width as i32,
                height as i32,
                GL::RGBA,
                GL::UNSIGNED_BYTE,
                Some(&mut flipped),
            )
            .ok()?;

        if prev_w > 0 && prev_h > 0 {
            vp.canvas.set_width(prev_w);
            vp.canvas.set_height(prev_h);
        }

        let row_bytes = (width * 4) as usize;
        let mut rgba = vec![0u8; flipped.len()];
        for y in 0..height as usize {
            let src_y = height as usize - 1 - y;
            rgba[y * row_bytes..(y + 1) * row_bytes]
                .copy_from_slice(&flipped[src_y * row_bytes..(src_y + 1) * row_bytes]);
        }
        Some(rgba)
    })
}

/// Sync the hardware WebGL2 `<canvas>` position & size to GPUI's viewport bounds and draw.
#[allow(clippy::too_many_arguments)]
pub fn sync_and_render(
    model_id: u64,
    pack_version: u64,
    schematic: &UniversalSchematic,
    pack: &ResourcePackSource,
    dims: [i32; 3],
    cam: &CameraState,
    min_y: i32,
    max_y_rel: i32,
    rect: (f32, f32, f32, f32),
) -> Option<UploadSummary> {
    let (x, y, w, h) = rect;
    if w < 4.0 || h < 4.0 {
        hide();
        return None;
    }
    VIEWPORT.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = WebGlViewport::create();
        }
        let vp = slot.as_mut()?;
        let uploaded = if vp.uploaded_key != Some((model_id, pack_version)) {
            Some(vp.upload_streaming(model_id, pack_version, schematic, pack, dims, min_y))
        } else {
            None
        };
        vp.set_visible(true);
        let (pw, ph) = vp.sync_rect(x, y, w, h);
        vp.draw_scene(cam, min_y, max_y_rel, pw, ph);
        CLIP.with(|clip| {
            let quant = match *clip.borrow() {
                Some([left, top, right, bottom]) => Some([
                    ((top - y).max(0.0) * 10.0).round() as i32,
                    ((x + w - right).max(0.0) * 10.0).round() as i32,
                    ((y + h - bottom).max(0.0) * 10.0).round() as i32,
                    ((left - x).max(0.0) * 10.0).round() as i32,
                ]),
                None => None,
            };
            if vp.last_clip_quantized != quant {
                vp.last_clip_quantized = quant;
                let style = vp.canvas.style();
                match quant {
                    Some([t, r, b, l]) => {
                        let _ = style.set_property(
                            "clip-path",
                            &format!(
                                "inset({:.1}px {:.1}px {:.1}px {:.1}px)",
                                t as f32 * 0.1,
                                r as f32 * 0.1,
                                b as f32 * 0.1,
                                l as f32 * 0.1,
                            ),
                        );
                    }
                    None => {
                        let _ = style.set_property("clip-path", "none");
                    }
                }
            }
        });
        uploaded
    })
}

/// The view sits above the editor's own drawing, so nothing there clips it. This keeps it inside
/// the panel it belongs to when that panel scrolls it partly out of sight.
pub fn clip_to(left: f32, top: f32, right: f32, bottom: f32) {
    CLIP.with(|clip| *clip.borrow_mut() = Some([left, top, right, bottom]));
}

/// Hide the hardware WebGL2 `<canvas>` immediately (when switching tabs, non-schematic viewers,
/// or opening an overlay dropdown above the viewport).
pub fn hide() {
    VIEWPORT.with(|cell| {
        if let Some(vp) = cell.borrow_mut().as_mut() {
            vp.set_visible(false);
        }
    });
}

/// Render a one-shot hardware-accelerated textured 3D thumbnail or Inspect snapshot.
#[allow(clippy::too_many_arguments)]
pub fn render_thumbnail_rgba(
    model_id: u64,
    pack_version: u64,
    schematic: &UniversalSchematic,
    pack: &ResourcePackSource,
    dims: [i32; 3],
    cam: &CameraState,
    min_y: i32,
    max_y_rel: i32,
    width: u32,
    height: u32,
) -> Option<Vec<u8>> {
    VIEWPORT.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = WebGlViewport::create();
        }
        slot.as_mut()?.capture_thumbnail(
            model_id,
            pack_version,
            schematic,
            pack,
            dims,
            cam,
            min_y,
            max_y_rel,
            width,
            height,
        )
    })
}

// ---------------------------------------------------------------------------
// Frustum Culling (Gribb-Hartmann planes from column-major view-projection)
// ---------------------------------------------------------------------------

#[inline]
fn extract_frustum_planes(m: &[f32; 16]) -> [[f32; 4]; 6] {
    let row = |r: usize| [m[r], m[4 + r], m[8 + r], m[12 + r]];
    let r0 = row(0);
    let r1 = row(1);
    let r2 = row(2);
    let r3 = row(3);
    let add = |a: [f32; 4], b: [f32; 4]| [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]];
    let sub = |a: [f32; 4], b: [f32; 4]| [a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]];
    [
        add(r3, r0), // Left
        sub(r3, r0), // Right
        add(r3, r1), // Bottom
        sub(r3, r1), // Top
        add(r3, r2), // Near
        sub(r3, r2), // Far
    ]
}

#[inline]
fn aabb_in_frustum(planes: &[[f32; 4]; 6], bmin: [f32; 3], bmax: [f32; 3]) -> bool {
    for &[a, b, c, d] in planes {
        let px = if a >= 0.0 { bmax[0] } else { bmin[0] };
        let py = if b >= 0.0 { bmax[1] } else { bmin[1] };
        let pz = if c >= 0.0 { bmax[2] } else { bmin[2] };
        if a * px + b * py + c * pz + d < 0.0 {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// OpenGL Right-Handed Camera Math (Column-Major 4x4)
// ---------------------------------------------------------------------------

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm3(a: [f32; 3]) -> [f32; 3] {
    let l = dot3(a, a).sqrt().max(1e-6);
    [a[0] / l, a[1] / l, a[2] / l]
}

fn mul_mat4(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = a[row] * b[col * 4]
                + a[4 + row] * b[col * 4 + 1]
                + a[8 + row] * b[col * 4 + 2]
                + a[12 + row] * b[col * 4 + 3];
        }
    }
    out
}

fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> [f32; 16] {
    let f = norm3(sub3(target, eye));
    let s = norm3(cross3(f, up));
    let u = cross3(s, f);
    [
        s[0], u[0], -f[0], 0.0,
        s[1], u[1], -f[1], 0.0,
        s[2], u[2], -f[2], 0.0,
        -dot3(s, eye), -dot3(u, eye), dot3(f, eye), 1.0,
    ]
}

fn perspective(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> [f32; 16] {
    let f = 1.0 / (fov_y_rad * 0.5).tan().max(1e-4);
    let nf = 1.0 / (near - far);
    [
        f / aspect.max(1e-3), 0.0, 0.0, 0.0,
        0.0, f, 0.0, 0.0,
        0.0, 0.0, (far + near) * nf, -1.0,
        0.0, 0.0, (2.0 * far * near) * nf, 0.0,
    ]
}

fn ortho(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> [f32; 16] {
    let rl = 1.0 / (right - left).max(1e-4);
    let tb = 1.0 / (top - bottom).max(1e-4);
    let fn_ = 1.0 / (far - near).max(1e-4);
    [
        2.0 * rl, 0.0, 0.0, 0.0,
        0.0, 2.0 * tb, 0.0, 0.0,
        0.0, 0.0, -2.0 * fn_, 0.0,
        -(right + left) * rl, -(top + bottom) * tb, -(far + near) * fn_, 1.0,
    ]
}

fn compute_gl_view_proj(
    bmin: [f32; 3],
    bmax: [f32; 3],
    cam: &CameraState,
    aspect: f32,
) -> [f32; 16] {
    let center = [
        (bmin[0] + bmax[0]) * 0.5,
        (bmin[1] + bmax[1]) * 0.5,
        (bmin[2] + bmax[2]) * 0.5,
    ];
    let dx = (bmax[0] - bmin[0]).max(1.0);
    let dy = (bmax[1] - bmin[1]).max(1.0);
    let dz = (bmax[2] - bmin[2]).max(1.0);
    let radius = ((dx * dx + dy * dy + dz * dz).sqrt() * 0.5).max(1.0);

    if cam.first_person {
        let fwd = cam.fp_forward();
        let eye = cam.fp_pos;
        let target = [eye[0] + fwd[0], eye[1] + fwd[1], eye[2] + fwd[2]];
        let view = look_at(eye, target, [0.0, 1.0, 0.0]);
        let proj = perspective(72.0_f32.to_radians(), aspect, 0.08, (radius * 12.0).max(500.0));
        return mul_mat4(&proj, &view);
    }

    let target = [
        center[0] + cam.pan[0],
        center[1] + cam.pan[1],
        center[2] + cam.pan[2],
    ];
    let yaw = cam.yaw_deg.to_radians();
    let pitch = cam.pitch_deg.clamp(-88.0, 88.0).to_radians();
    let dir = [
        pitch.cos() * yaw.sin(),
        pitch.sin(),
        pitch.cos() * yaw.cos(),
    ];
    let zoom = cam.zoom.clamp(0.25, 12.0);
    let fov_rad = 42.0_f32.to_radians();

    if cam.orthographic {
        let half_h = (radius * 1.18) / zoom;
        let half_w = half_h * aspect;
        let dist = radius * 3.0 + 10.0;
        let eye = [
            target[0] + dir[0] * dist,
            target[1] + dir[1] * dist,
            target[2] + dir[2] * dist,
        ];
        let view = look_at(eye, target, [0.0, 1.0, 0.0]);
        let proj = ortho(-half_w, half_w, -half_h, half_h, 0.1, dist * 4.0);
        mul_mat4(&proj, &view)
    } else {
        let half_fov = fov_rad * 0.5;
        let min_sin = half_fov.sin().min((half_fov.tan() * aspect).atan().sin()).max(0.1);
        let dist = ((radius * 1.15) / min_sin) / zoom;
        let eye = [
            target[0] + dir[0] * dist,
            target[1] + dir[1] * dist,
            target[2] + dir[2] * dist,
        ];
        let near = (dist - radius * 2.5).max(0.1);
        let far = (dist + radius * 4.0).max(near + 200.0);
        let view = look_at(eye, target, [0.0, 1.0, 0.0]);
        let proj = perspective(fov_rad, aspect, near, far);
        mul_mat4(&proj, &view)
    }
}
