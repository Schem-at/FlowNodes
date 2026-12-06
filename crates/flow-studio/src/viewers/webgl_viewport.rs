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
use std::collections::HashMap;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{
    HtmlCanvasElement, WebGl2RenderingContext as GL, WebGlBuffer, WebGlProgram, WebGlShader,
    WebGlTexture, WebGlUniformLocation, WebGlVertexArrayObject,
};

use crate::theme::{viewport_3d_accent_srgb, viewport_3d_bg_srgb, viewport_3d_grid_srgb};
use crate::viewers::schematic::CameraState;

/// Maximum total GPU vertices resident across cached scenes (~138 MiB VRAM with u16 indices).
/// Exceeding this budget evicts older cached scenes first, then steps down LOD instead of OOM.
const MAX_GPU_VERTICES: usize = 6_000_000;
/// Minimum uploaded vertex count (~23 MiB VRAM) before a single `webglcontextlost`
/// shortly after upload is blamed on GPU memory pressure and steps down LOD.
/// Lightweight scenes that lose context transiently recover at full 1× detail.
const GPU_OOM_FALLBACK_MIN_VERTICES: usize = 1_000_000;
const MAX_CACHED_SCENES: usize = 4;
const TILE_TEX_WIDTH: usize = 256;

fn next_coarser_lod(lod: u32) -> u32 {
    match lod {
        1 => 2,
        2 => 4,
        4 => 8,
        _ => 0, // 0 = bounding-box shell fallback
    }
}

fn perf_now_ms() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map_or(0.0, |p| p.now())
}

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

struct GpuScene {
    key: (u64, u64), // (model_id, pack_version)
    atlas: Option<WebGlTexture>,
    atlas_inv_size: [f32; 2],
    tile_rects_tex: Option<WebGlTexture>,
    chunks: Vec<GpuChunk>,
    grid: Option<GpuGrid>,
    bounds_min: [f32; 3],
    bounds_max: [f32; 3],
    total_vertices: usize,
    summary: UploadSummary,
    last_used: u64,
}

impl GpuScene {
    fn dispose(self, gl: &GL, context_lost: bool) {
        if context_lost {
            return;
        }
        for chunk in self.chunks {
            chunk.dispose(gl);
        }
        if let Some(atlas) = self.atlas {
            gl.delete_texture(Some(&atlas));
        }
        if let Some(tex) = self.tile_rects_tex {
            gl.delete_texture(Some(&tex));
        }
        if let Some(grid) = self.grid {
            grid.dispose(gl);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct LastUpload {
    model_id: u64,
    lod: u32,
    vertices: usize,
    finished_at_ms: f64,
    in_progress: bool,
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
    /// LRU cache of uploaded GPU scenes so tab switches & Run+Inspect dual-viewer
    /// orbits stay instant within the shared `MAX_GPU_VERTICES` VRAM budget.
    scenes: Vec<GpuScene>,
    use_clock: u64,
    context_lost: bool,
    /// Per-model minimum LOD stepped down when GPU OOM or repeated post-upload loss occurs.
    min_lod_for_model: HashMap<u64, u32>,
    /// Most recent upload metadata so an asynchronous GPU OOM arriving as
    /// `webglcontextlost` right after a heavy upload steps down LOD, while transient
    /// context loss on small builds recovers at full 1× detail.
    last_upload: Option<LastUpload>,
    /// Consecutive recent context-loss count for `(model_id, lod)` so even a smaller
    /// scene that repeatedly crashes a constrained GPU will still step down instead of looping.
    recent_loss_streak: Option<(u64, u32, u32)>,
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
    static LISTENERS_ATTACHED: RefCell<bool> = const { RefCell::new(false) };
    /// Callback invoked after `webglcontextrestored` to immediately re-stream & redraw
    /// the active 3D model without waiting for the next user run.
    static REHYDRATE_CB: RefCell<Option<Box<dyn Fn()>>> = RefCell::new(None);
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

    let Some(vbo) = upload_vbo(gl, GL::ARRAY_BUFFER, stage_verts) else {
        gl.bind_vertex_array(None);
        gl.bind_buffer(GL::ARRAY_BUFFER, None);
        gl.delete_vertex_array(Some(&vao));
        return None;
    };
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

    let Some(ibo) = upload_vbo(gl, GL::ELEMENT_ARRAY_BUFFER, stage_indices) else {
        gl.bind_vertex_array(None);
        gl.bind_buffer(GL::ARRAY_BUFFER, None);
        gl.bind_buffer(GL::ELEMENT_ARRAY_BUFFER, None);
        gl.delete_buffer(Some(&vbo));
        gl.delete_vertex_array(Some(&vao));
        return None;
    };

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
    let [ar, ag, ab] = viewport_3d_accent_srgb();
    let base_col = [gr as f32 / 255.0, gg as f32 / 255.0, gb as f32 / 255.0, 0.48];
    let x_axis_col = [ar as f32 / 255.0, ag as f32 / 255.0, ab as f32 / 255.0, 0.72];
    let z_axis_col = [gr as f32 / 255.0, gg as f32 / 255.0, gb as f32 / 255.0, 0.78];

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
    let Some(vbo) = upload_vbo(gl, GL::ARRAY_BUFFER, &bytes) else {
        gl.bind_vertex_array(None);
        gl.bind_buffer(GL::ARRAY_BUFFER, None);
        gl.delete_vertex_array(Some(&vao));
        return None;
    };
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

        LISTENERS_ATTACHED.with(|flag| {
            if !*flag.borrow() {
                *flag.borrow_mut() = true;
                let on_lost = Closure::<dyn FnMut(web_sys::Event)>::new(|ev: web_sys::Event| {
                    ev.prevent_default();
                    let now = perf_now_ms();
                    VIEWPORT.with(|cell| {
                        if let Some(vp) = cell.borrow_mut().as_mut() {
                            vp.context_lost = true;
                            for scene in vp.scenes.drain(..) {
                                scene.dispose(&vp.gl, true);
                            }
                            // Only blame a recent context loss on GPU memory pressure when
                            // the uploaded scene was genuinely heavy (>= 1M vertices) or
                            // the exact same (model, lod) has already lost context repeatedly
                            // right after upload. Small scenes recover at full 1× detail.
                            if let Some(u) = vp.last_upload {
                                let recent = u.in_progress || (now - u.finished_at_ms) < 5_000.0;
                                let is_heavy = u.vertices >= GPU_OOM_FALLBACK_MIN_VERTICES;
                                let streak = match vp.recent_loss_streak {
                                    Some((mid, lod, n))
                                        if mid == u.model_id && lod == u.lod && recent =>
                                    {
                                        n + 1
                                    }
                                    _ if recent => 1,
                                    _ => 0,
                                };
                                vp.recent_loss_streak = if streak > 0 {
                                    Some((u.model_id, u.lod, streak))
                                } else {
                                    None
                                };
                                if recent && (is_heavy || streak >= 2) {
                                    let next = next_coarser_lod(u.lod);
                                    vp.min_lod_for_model.insert(u.model_id, next);
                                    log::warn!(
                                        "flow-studio: WebGL context lost after LOD {}x upload ({} verts, streak={streak}) -> stepping down to LOD {next}x",
                                        u.lod,
                                        u.vertices
                                    );
                                } else {
                                    log::info!(
                                        "flow-studio: WebGL context lost on lightweight scene ({} verts, LOD {}x) -> restoring at full detail",
                                        u.vertices,
                                        u.lod
                                    );
                                }
                            }
                        }
                    });
                });
                let _ = canvas
                    .add_event_listener_with_callback("webglcontextlost", on_lost.as_ref().unchecked_ref());
                on_lost.forget();

                let on_restored = Closure::<dyn FnMut(web_sys::Event)>::new(|_ev: web_sys::Event| {
                    let restored_ok = VIEWPORT.with(|cell| {
                        if let Some(vp) = cell.borrow_mut().as_mut() {
                            vp.reinit_after_context_restore()
                        } else {
                            false
                        }
                    });
                    if restored_ok {
                        REHYDRATE_CB.with(|cb| {
                            if let Some(f) = cb.borrow().as_ref() {
                                f();
                            }
                        });
                        if let Some(win) = web_sys::window()
                            && let Ok(ev) = web_sys::Event::new("resize")
                        {
                            let _ = win.dispatch_event(&ev);
                        }
                    }
                });
                let _ = canvas.add_event_listener_with_callback(
                    "webglcontextrestored",
                    on_restored.as_ref().unchecked_ref(),
                );
                on_restored.forget();
            }
        });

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
            scenes: Vec::new(),
            use_clock: 0,
            context_lost: false,
            min_lod_for_model: HashMap::new(),
            last_upload: None,
            recent_loss_streak: None,
            last_rect: None,
            last_clip_quantized: None,
            visible: false,
            stage_verts: Vec::new(),
            stage_indices: Vec::new(),
        })
    }

    fn reinit_after_context_restore(&mut self) -> bool {
        self.context_lost = false;
        for scene in self.scenes.drain(..) {
            scene.dispose(&self.gl, true);
        }
        self.last_rect = None;
        self.last_clip_quantized = None;
        let Ok(mesh_prog) = link_program(&self.gl, MESH_VERT_SRC, MESH_FRAG_SRC) else {
            log::warn!("flow-studio: failed to relink mesh shader after context restore");
            return false;
        };
        let Ok(line_prog) = link_program(&self.gl, LINE_VERT_SRC, LINE_FRAG_SRC) else {
            log::warn!("flow-studio: failed to relink line shader after context restore");
            return false;
        };
        self.u_mesh_vp = self.gl.get_uniform_location(&mesh_prog, "u_view_proj");
        self.u_chunk_origin = self.gl.get_uniform_location(&mesh_prog, "u_chunk_origin");
        self.u_pos_scale = self.gl.get_uniform_location(&mesh_prog, "u_pos_scale");
        self.u_mesh_atlas = self.gl.get_uniform_location(&mesh_prog, "u_atlas");
        self.u_tile_rects = self.gl.get_uniform_location(&mesh_prog, "u_tile_rects");
        self.u_atlas_inv_size = self.gl.get_uniform_location(&mesh_prog, "u_atlas_inv_size");
        self.u_mesh_alpha_cutoff = self.gl.get_uniform_location(&mesh_prog, "u_alpha_cutoff");
        self.u_mesh_y_cutoff = self.gl.get_uniform_location(&mesh_prog, "u_y_cutoff");
        self.u_line_vp = self.gl.get_uniform_location(&line_prog, "u_view_proj");
        self.mesh_prog = mesh_prog;
        self.line_prog = line_prog;
        log::info!("flow-studio: WebGL2 context restored and shaders relinked");
        true
    }

    fn release_all_scenes(&mut self) {
        let lost = self.context_lost || self.gl.is_context_lost();
        for scene in self.scenes.drain(..) {
            scene.dispose(&self.gl, lost);
        }
        self.min_lod_for_model.clear();
        self.last_upload = None;
        self.recent_loss_streak = None;
        self.stage_verts = Vec::new();
        self.stage_indices = Vec::new();
    }

    fn touch_scene(&mut self, key: (u64, u64)) -> Option<usize> {
        let idx = self.scenes.iter().position(|s| s.key == key)?;
        self.use_clock = self.use_clock.wrapping_add(1);
        self.scenes[idx].last_used = self.use_clock;
        Some(idx)
    }

    fn total_cached_vertices(&self) -> usize {
        self.scenes.iter().map(|s| s.total_vertices).sum()
    }

    /// Evict oldest cached scenes until total resident vertices + `needed_verts` fits
    /// within `MAX_GPU_VERTICES` and scene count < `MAX_CACHED_SCENES`.
    fn evict_for_budget(&mut self, needed_verts: usize) {
        let lost = self.context_lost || self.gl.is_context_lost();
        while !self.scenes.is_empty()
            && (self.scenes.len() >= MAX_CACHED_SCENES
                || self.total_cached_vertices().saturating_add(needed_verts) > MAX_GPU_VERTICES)
        {
            if let Some((oldest_idx, _)) = self
                .scenes
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.last_used)
            {
                let evicted = self.scenes.swap_remove(oldest_idx);
                evicted.dispose(&self.gl, lost);
            } else {
                break;
            }
        }
    }

    fn remove_scene(&mut self, key: (u64, u64)) {
        let lost = self.context_lost || self.gl.is_context_lost();
        if let Some(idx) = self.scenes.iter().position(|s| s.key == key) {
            let old = self.scenes.swap_remove(idx);
            old.dispose(&self.gl, lost);
        }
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
    /// (`2× -> 4× -> 8× -> bounding shell`) if vertex budget, GPU OOM, or WebGL
    /// context loss is encountered.
    fn upload_streaming(
        &mut self,
        model_id: u64,
        pack_version: u64,
        schematic: &UniversalSchematic,
        pack: &ResourcePackSource,
        fallback_dims: [i32; 3],
        fallback_min_y: i32,
    ) -> UploadSummary {
        let key = (model_id, pack_version);
        if let Some(idx) = self.touch_scene(key) {
            return self.scenes[idx].summary.clone();
        }
        if self.context_lost || self.gl.is_context_lost() {
            self.context_lost = true;
            return UploadSummary {
                lod_step: 0,
                chunk_count: 0,
                total_vertices: 0,
                total_triangles: 0,
                note: Some("WebGL context lost — waiting for browser to restore GPU...".to_owned()),
            };
        }

        let cfg = MeshConfig::default();
        let min_lod = self.min_lod_for_model.get(&model_id).copied().unwrap_or(1);

        // Clear any stale WebGL error before measuring OOM during upload.
        while self.gl.get_error() != GL::NO_ERROR {}

        // If a previous OOM/context-loss stepped all the way past 8×, go straight to shell.
        let lod_candidates: &[u32] = match min_lod {
            0 => &[],
            1 => &[1, 2, 4, 8],
            2 => &[2, 4, 8],
            4 => &[4, 8],
            _ => &[8],
        };

        for &lod in lod_candidates {
            self.remove_scene(key);
            self.last_upload = Some(LastUpload {
                model_id,
                lod,
                vertices: 0,
                finished_at_ms: perf_now_ms(),
                in_progress: true,
            });

            let mut stream = match schematic.stream_compact_chunks(pack, &cfg, lod) {
                Ok(s) => s,
                Err(err) => {
                    log::warn!("flow-studio: meshing at LOD {lod}x failed: {err}");
                    continue;
                }
            };

            let mut atlas_tex = None;
            let mut atlas_inv = [1.0f32, 1.0f32];
            if let Some(atlas) = stream.take_atlas() {
                if let Some((tex, inv)) =
                    upload_atlas_tex(&self.gl, atlas.width, atlas.height, &atlas.pixels)
                {
                    atlas_tex = Some(tex);
                    atlas_inv = inv;
                }
                drop(atlas);
            }
            let tile_rects_tex = upload_tile_rects_tex(&self.gl, stream.tile_rects());

            let mut chunks: Vec<GpuChunk> = Vec::new();
            let mut bmin = [f32::MAX; 3];
            let mut bmax = [f32::MIN; 3];
            let mut total_verts = 0usize;
            let mut total_tris = 0usize;
            let mut exceeded_budget = false;
            let mut lost_mid_upload = false;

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
                // Evict older cached scenes before this upload would exceed total VRAM budget.
                if self.total_cached_vertices().saturating_add(total_verts + cv) > MAX_GPU_VERTICES {
                    self.evict_for_budget(total_verts + cv);
                }
                for i in 0..3 {
                    bmin[i] = bmin[i].min(chunk.bounds_min[i]);
                    bmax[i] = bmax[i].max(chunk.bounds_max[i]);
                }
                if let Some(gpu_chunk) = self.upload_chunk_mesh(&chunk) {
                    chunks.push(gpu_chunk);
                    total_verts += cv;
                    total_tris += ct;
                    if let Some(u) = self.last_upload.as_mut() {
                        u.vertices = total_verts;
                    }
                }
                drop(chunk);

                // Check for GPU OOM or context loss periodically without stalling WebGL.
                if chunks.len() % 32 == 0 {
                    if self.gl.is_context_lost() {
                        lost_mid_upload = true;
                        break;
                    }
                    if self.gl.get_error() == GL::OUT_OF_MEMORY {
                        log::warn!("flow-studio: WebGL OUT_OF_MEMORY at LOD {lod}x ({total_verts} verts)");
                        exceeded_budget = true;
                        break;
                    }
                }
            }

            if !lost_mid_upload && self.gl.is_context_lost() {
                lost_mid_upload = true;
            }
            if !lost_mid_upload && !exceeded_budget && self.gl.get_error() == GL::OUT_OF_MEMORY {
                exceeded_budget = true;
            }

            self.stage_verts = Vec::new();
            self.stage_indices = Vec::new();

            if lost_mid_upload {
                self.context_lost = true;
                let streak = match self.recent_loss_streak {
                    Some((mid, prev_lod, n)) if mid == model_id && prev_lod == lod => n + 1,
                    _ => 1,
                };
                self.recent_loss_streak = Some((model_id, lod, streak));
                let is_heavy = total_verts >= GPU_OOM_FALLBACK_MIN_VERTICES;
                let note = if is_heavy || streak >= 2 {
                    let next = next_coarser_lod(lod);
                    self.min_lod_for_model.insert(model_id, next);
                    log::warn!(
                        "flow-studio: WebGL context lost during LOD {lod}x upload ({total_verts} verts, streak={streak}) -> stepping down to LOD {next}x"
                    );
                    "WebGL context lost — recovering at coarser detail..."
                } else {
                    log::info!(
                        "flow-studio: WebGL context lost during lightweight LOD {lod}x upload ({total_verts} verts) -> will retry at full detail"
                    );
                    "WebGL context lost — restoring..."
                };
                return UploadSummary {
                    lod_step: lod,
                    chunk_count: 0,
                    total_vertices: 0,
                    total_triangles: 0,
                    note: Some(note.to_owned()),
                };
            }

            if exceeded_budget {
                let partial = GpuScene {
                    key,
                    atlas: atlas_tex,
                    atlas_inv_size: atlas_inv,
                    tile_rects_tex,
                    chunks,
                    grid: None,
                    bounds_min: [0.0; 3],
                    bounds_max: [1.0; 3],
                    total_vertices: total_verts,
                    summary: UploadSummary::default(),
                    last_used: 0,
                };
                partial.dispose(&self.gl, false);
                self.min_lod_for_model.insert(model_id, next_coarser_lod(lod));
                continue;
            }

            if bmin[0] > bmax[0] {
                bmin = [0.0; 3];
                bmax = [1.0; 3];
            }
            let grid = build_grid_gpu(&self.gl, bmin, bmax);
            let note = if lod > 1 {
                Some(format!(
                    "{lod}× LOD preview ({} tris) — full build kept for export",
                    total_tris
                ))
            } else {
                None
            };
            let summary = UploadSummary {
                lod_step: lod,
                chunk_count: chunks.len(),
                total_vertices: total_verts,
                total_triangles: total_tris,
                note,
            };
            self.evict_for_budget(total_verts);
            self.use_clock = self.use_clock.wrapping_add(1);
            self.scenes.push(GpuScene {
                key,
                atlas: atlas_tex,
                atlas_inv_size: atlas_inv,
                tile_rects_tex,
                chunks,
                grid,
                bounds_min: bmin,
                bounds_max: bmax,
                total_vertices: total_verts,
                summary: summary.clone(),
                last_used: self.use_clock,
            });
            self.last_upload = Some(LastUpload {
                model_id,
                lod,
                vertices: total_verts,
                finished_at_ms: perf_now_ms(),
                in_progress: false,
            });
            if matches!(self.recent_loss_streak, Some((mid, _, _)) if mid != model_id) {
                self.recent_loss_streak = None;
            }
            log::info!(
                "flow-studio: streamed {} chunks ({} verts, {} tris, LOD {}x, cached_scenes={})",
                summary.chunk_count,
                total_verts,
                total_tris,
                lod,
                self.scenes.len()
            );
            return summary;
        }

        // Last-resort safety valve: bounding-box shell so the editor never crashes.
        self.remove_scene(key);
        let bmin = [-0.5, fallback_min_y as f32 - 0.5, -0.5];
        let bmax = [
            fallback_dims[0].max(1) as f32 - 0.5,
            (fallback_min_y + fallback_dims[1].max(1)) as f32 - 0.5,
            fallback_dims[2].max(1) as f32 - 0.5,
        ];
        let (atlas_tex, atlas_inv) = upload_atlas_tex(&self.gl, 1, 1, &[255, 255, 255, 255])
            .map(|(t, inv)| (Some(t), inv))
            .unwrap_or((None, [1.0, 1.0]));
        let tile_rects_tex = upload_tile_rects_tex(&self.gl, &[]);
        let shell = build_bounding_shell_chunk(bmin, bmax);
        let mut chunks = Vec::new();
        if let Some(gc) = self.upload_chunk_mesh(&shell) {
            chunks.push(gc);
        }
        self.stage_verts = Vec::new();
        self.stage_indices = Vec::new();
        let grid = build_grid_gpu(&self.gl, bmin, bmax);
        let summary = UploadSummary {
            lod_step: 0,
            chunk_count: chunks.len(),
            total_vertices: 24,
            total_triangles: 12,
            note: Some("Bounding-shell preview (build exceeds GPU budget; full build kept for export)".to_owned()),
        };
        self.evict_for_budget(24);
        self.use_clock = self.use_clock.wrapping_add(1);
        self.scenes.push(GpuScene {
            key,
            atlas: atlas_tex,
            atlas_inv_size: atlas_inv,
            tile_rects_tex,
            chunks,
            grid,
            bounds_min: bmin,
            bounds_max: bmax,
            total_vertices: 24,
            summary: summary.clone(),
            last_used: self.use_clock,
        });
        summary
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

    fn draw_scene(
        &self,
        scene_idx: usize,
        cam: &CameraState,
        min_y: i32,
        max_y_rel: i32,
        pw: u32,
        ph: u32,
    ) {
        if self.context_lost || self.gl.is_context_lost() {
            return;
        }
        let Some(scene) = self.scenes.get(scene_idx) else {
            return;
        };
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
        let vp = compute_gl_view_proj(scene.bounds_min, scene.bounds_max, cam, aspect);
        let frustum = extract_frustum_planes(&vp);

        // 1. Optional ground grid
        if cam.show_grid
            && let Some(grid) = &scene.grid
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

        if scene.chunks.is_empty() {
            return;
        }

        // Y-layer cutoff in block-centered world coordinates: block `y` spans `[y-0.5, y+0.5]`.
        let y_cutoff = if cam.y_slice >= max_y_rel {
            1.0e9_f32
        } else {
            (min_y + cam.y_slice) as f32 + 0.502
        };

        gl.use_program(Some(&self.mesh_prog));
        gl.uniform_matrix4fv_with_f32_array(self.u_mesh_vp.as_ref(), false, &vp);
        gl.uniform1i(self.u_mesh_atlas.as_ref(), 0);
        gl.uniform1i(self.u_tile_rects.as_ref(), 1);
        gl.uniform2f(
            self.u_atlas_inv_size.as_ref(),
            scene.atlas_inv_size[0],
            scene.atlas_inv_size[1],
        );
        gl.uniform1f(self.u_mesh_y_cutoff.as_ref(), y_cutoff);

        // Bind shared atlas + tile rect lookup texture ONCE for all chunks!
        gl.active_texture(GL::TEXTURE0);
        gl.bind_texture(GL::TEXTURE_2D, scene.atlas.as_ref());
        gl.active_texture(GL::TEXTURE1);
        gl.bind_texture(GL::TEXTURE_2D, scene.tile_rects_tex.as_ref());

        // 2. Opaque pass (depth write on, back-face culling on)
        gl.disable(GL::BLEND);
        gl.depth_mask(true);
        gl.enable(GL::CULL_FACE);
        gl.cull_face(GL::BACK);
        gl.uniform1f(self.u_mesh_alpha_cutoff.as_ref(), 0.0);
        for chunk in &scene.chunks {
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
        for chunk in &scene.chunks {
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
        for chunk in &scene.chunks {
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

    fn readback_scene(
        &mut self,
        scene_idx: usize,
        cam: &CameraState,
        min_y: i32,
        max_y_rel: i32,
        width: u32,
        height: u32,
    ) -> Option<Vec<u8>> {
        if self.context_lost || self.gl.is_context_lost() {
            return None;
        }
        let prev_w = self.canvas.width();
        let prev_h = self.canvas.height();
        self.canvas.set_width(width);
        self.canvas.set_height(height);
        self.draw_scene(scene_idx, cam, min_y, max_y_rel, width, height);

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
        let key = (model_id, pack_version);
        let scene_idx = match self.touch_scene(key) {
            Some(i) => i,
            None => {
                self.upload_streaming(model_id, pack_version, schematic, pack, fallback_dims, min_y);
                self.touch_scene(key)?
            }
        };
        self.readback_scene(scene_idx, cam, min_y, max_y_rel, width, height)
    }
}

/// Register a callback invoked after `webglcontextrestored` so the active 3D
/// model re-streams and paints itself immediately without waiting for a new run.
pub fn set_rehydrate_callback(cb: Option<Box<dyn Fn()>>) {
    REHYDRATE_CB.with(|slot| *slot.borrow_mut() = cb);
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
    REHYDRATE_CB.with(|slot| *slot.borrow_mut() = None);
    VIEWPORT.with(|cell| {
        if let Some(vp) = cell.borrow_mut().as_mut() {
            vp.release_all_scenes();
        }
    });
}

/// Returns true if `(model_id, pack_version)` is already cached on the GPU.
#[allow(dead_code)]
pub fn is_uploaded(model_id: u64, pack_version: u64) -> bool {
    VIEWPORT.with(|cell| {
        cell.borrow().as_ref().is_some_and(|vp| {
            !vp.context_lost && vp.scenes.iter().any(|s| s.key == (model_id, pack_version))
        })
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
    if MODAL_OCCLUDED.with(|c| c.get()) {
        hide();
        return true;
    }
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
        if vp.context_lost || vp.gl.is_context_lost() {
            vp.context_lost = true;
            return true;
        }
        let Some(scene_idx) = vp.touch_scene((model_id, pack_version)) else {
            return false;
        };
        vp.set_visible(true);
        let (pw, ph) = vp.sync_rect(x, y, w, h);
        vp.draw_scene(scene_idx, cam, min_y, max_y_rel, pw, ph);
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

/// Capture a thumbnail/snapshot directly from an already-cached GPU scene without
/// touching CPU schematic storage. Returns `None` if not currently cached.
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
        if vp.context_lost || vp.gl.is_context_lost() {
            return None;
        }
        let scene_idx = vp.touch_scene((model_id, pack_version))?;
        vp.readback_scene(scene_idx, cam, min_y, max_y_rel, width, height)
    })
}

/// Rebuild cached 3D ground grids with the active theme's grid & accent colours.
pub fn refresh_theme() {
    VIEWPORT.with(|cell| {
        if let Some(vp) = cell.borrow_mut().as_mut() {
            if vp.context_lost || vp.gl.is_context_lost() {
                return;
            }
            for scene in &mut vp.scenes {
                if let Some(old) = scene.grid.take() {
                    old.dispose(&vp.gl);
                }
                scene.grid = build_grid_gpu(&vp.gl, scene.bounds_min, scene.bounds_max);
            }
        }
    });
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
    if MODAL_OCCLUDED.with(|c| c.get()) {
        hide();
        return None;
    }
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
        if vp.context_lost || vp.gl.is_context_lost() {
            vp.context_lost = true;
            return None;
        }
        let key = (model_id, pack_version);
        let (scene_idx, uploaded) = match vp.touch_scene(key) {
            Some(i) => (i, None),
            None => {
                let summary =
                    vp.upload_streaming(model_id, pack_version, schematic, pack, dims, min_y);
                let Some(i) = vp.touch_scene(key) else {
                    return Some(summary);
                };
                (i, Some(summary))
            }
        };
        vp.set_visible(true);
        let (pw, ph) = vp.sync_rect(x, y, w, h);
        vp.draw_scene(scene_idx, cam, min_y, max_y_rel, pw, ph);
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

thread_local! {
    static MODAL_OCCLUDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Suppress the hardware WebGL2 `<canvas>` overlay while a full-screen modal (e.g. Reference &
/// Guides) is open so the DOM canvas never floats above GPUI's modal surface.
pub fn set_modal_occluded(occluded: bool) {
    MODAL_OCCLUDED.with(|c| c.set(occluded));
    if occluded {
        hide();
    }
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
