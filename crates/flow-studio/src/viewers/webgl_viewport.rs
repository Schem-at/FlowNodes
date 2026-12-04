//! Hardware-accelerated WebGL2 3D Minecraft schematic viewport for `wasm32-unknown-unknown`.
//!
//! Renders `nucleation::meshing::MeshOutput` chunks directly on the GPU using the authentic
//! `/pack.zip` vanilla Minecraft texture atlas (with `builtin_procedural` fallback), crisp
//! nearest-neighbor mipmapped filtering, 3-point studio lighting, opaque/cutout/transparent
//! passes, world-space ground grid, and real-time GPU Y-layer clipping (`u_y_cutoff`).
//!
//! Plugs cleanly into GPUI's `ViewerPanelView` via a single `pointer-events: none` `<canvas>`
//! synced to the GPUI viewport rect every frame (zero CPU pixel readback during orbit/pan/zoom).

use nucleation::meshing::{MeshLayer, MeshOutput};
use std::cell::RefCell;
use wasm_bindgen::JsCast;
use web_sys::{
    HtmlCanvasElement, WebGl2RenderingContext as GL, WebGlBuffer, WebGlProgram, WebGlShader,
    WebGlTexture, WebGlUniformLocation, WebGlVertexArrayObject,
};

use crate::theme::{viewport_3d_bg_srgb, viewport_3d_grid_srgb};
use crate::viewers::schematic::CameraState;

const MESH_VERT_SRC: &str = r#"#version 300 es
precision highp float;

layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec2 a_uv;
layout(location = 3) in vec4 a_color;

uniform mat4 u_view_proj;

out vec3 v_normal;
out vec2 v_uv;
out vec4 v_color;
out float v_world_y;

void main() {
    gl_Position = u_view_proj * vec4(a_pos, 1.0);
    v_normal = a_normal;
    v_uv = a_uv;
    v_color = a_color;
    v_world_y = a_pos.y;
}
"#;

const MESH_FRAG_SRC: &str = r#"#version 300 es
precision highp float;

in vec3 v_normal;
in vec2 v_uv;
in vec4 v_color;
in float v_world_y;

uniform sampler2D u_atlas;
uniform float u_alpha_cutoff;
uniform float u_y_cutoff;

out vec4 out_color;

void main() {
    if (v_world_y > u_y_cutoff) {
        discard;
    }

    vec4 tex = texture(u_atlas, v_uv);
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

struct GpuLayer {
    vao: WebGlVertexArrayObject,
    _vbo_pos: WebGlBuffer,
    _vbo_norm: WebGlBuffer,
    _vbo_uv: WebGlBuffer,
    _vbo_col: WebGlBuffer,
    _ibo: WebGlBuffer,
    index_count: i32,
}

impl GpuLayer {
    fn dispose(self, gl: &GL) {
        gl.delete_vertex_array(Some(&self.vao));
        gl.delete_buffer(Some(&self._vbo_pos));
        gl.delete_buffer(Some(&self._vbo_norm));
        gl.delete_buffer(Some(&self._vbo_uv));
        gl.delete_buffer(Some(&self._vbo_col));
        gl.delete_buffer(Some(&self._ibo));
    }
}

struct GpuChunk {
    atlas: WebGlTexture,
    opaque: Option<GpuLayer>,
    cutout: Option<GpuLayer>,
    transparent: Option<GpuLayer>,
}

impl GpuChunk {
    fn dispose(self, gl: &GL) {
        gl.delete_texture(Some(&self.atlas));
        if let Some(l) = self.opaque {
            l.dispose(gl);
        }
        if let Some(l) = self.cutout {
            l.dispose(gl);
        }
        if let Some(l) = self.transparent {
            l.dispose(gl);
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
    u_mesh_atlas: Option<WebGlUniformLocation>,
    u_mesh_alpha_cutoff: Option<WebGlUniformLocation>,
    u_mesh_y_cutoff: Option<WebGlUniformLocation>,
    line_prog: WebGlProgram,
    u_line_vp: Option<WebGlUniformLocation>,
    uploaded_key: Option<(u64, u64)>, // (model_id, pack_version)
    chunks: Vec<GpuChunk>,
    grid: Option<GpuGrid>,
    bounds_min: [f32; 3],
    bounds_max: [f32; 3],
    last_rect: Option<(f32, f32, f32, f32)>,
    visible: bool,
}

thread_local! {
    /// The area the view may show in (left, top, right, bottom), and the clip last applied.
    static CLIP: RefCell<(Option<[f32; 4]>, String)> = const { RefCell::new((None, String::new())) };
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

fn upload_layer(gl: &GL, layer: &MeshLayer) -> Option<GpuLayer> {
    if layer.is_empty() {
        return None;
    }
    let vao = gl.create_vertex_array()?;
    gl.bind_vertex_array(Some(&vao));

    let vbo_pos = upload_vbo(gl, GL::ARRAY_BUFFER, layer.positions_bytes())?;
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_pointer_with_i32(0, 3, GL::FLOAT, false, 0, 0);

    let vbo_norm = upload_vbo(gl, GL::ARRAY_BUFFER, layer.normals_bytes())?;
    gl.enable_vertex_attrib_array(1);
    gl.vertex_attrib_pointer_with_i32(1, 3, GL::FLOAT, false, 0, 0);

    let vbo_uv = upload_vbo(gl, GL::ARRAY_BUFFER, layer.uvs_bytes())?;
    gl.enable_vertex_attrib_array(2);
    gl.vertex_attrib_pointer_with_i32(2, 2, GL::FLOAT, false, 0, 0);

    let vbo_col = upload_vbo(gl, GL::ARRAY_BUFFER, layer.colors_bytes())?;
    gl.enable_vertex_attrib_array(3);
    gl.vertex_attrib_pointer_with_i32(3, 4, GL::FLOAT, false, 0, 0);

    let ibo = upload_vbo(gl, GL::ELEMENT_ARRAY_BUFFER, layer.indices_bytes())?;

    gl.bind_vertex_array(None);
    gl.bind_buffer(GL::ARRAY_BUFFER, None);
    gl.bind_buffer(GL::ELEMENT_ARRAY_BUFFER, None);

    Some(GpuLayer {
        vao,
        _vbo_pos: vbo_pos,
        _vbo_norm: vbo_norm,
        _vbo_uv: vbo_uv,
        _vbo_col: vbo_col,
        _ibo: ibo,
        index_count: layer.indices.len() as i32,
    })
}

fn upload_atlas(gl: &GL, mesh: &MeshOutput) -> Option<WebGlTexture> {
    let tex = gl.create_texture()?;
    gl.bind_texture(GL::TEXTURE_2D, Some(&tex));
    gl.pixel_storei(GL::UNPACK_FLIP_Y_WEBGL, 0);
    gl.pixel_storei(GL::UNPACK_ALIGNMENT, 1);

    let w = mesh.atlas.width.max(1) as i32;
    let h = mesh.atlas.height.max(1) as i32;
    let fallback_px = [255u8, 255, 255, 255];
    let pixels: &[u8] = if mesh.atlas.pixels.len() == (w as usize * h as usize * 4) {
        &mesh.atlas.pixels
    } else {
        &fallback_px
    };
    let (tw, th) = if pixels.len() == 4 { (1, 1) } else { (w, h) };

    let _ = gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
        GL::TEXTURE_2D,
        0,
        GL::RGBA as i32,
        tw,
        th,
        0,
        GL::RGBA,
        GL::UNSIGNED_BYTE,
        Some(pixels),
    );
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_WRAP_S, GL::CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_WRAP_T, GL::CLAMP_TO_EDGE as i32);
    // Crisp authentic Minecraft pixel art up close; mipmapped smooth sampling far away
    gl.tex_parameteri(GL::TEXTURE_2D, GL::TEXTURE_MAG_FILTER, GL::NEAREST as i32);
    gl.tex_parameteri(
        GL::TEXTURE_2D,
        GL::TEXTURE_MIN_FILTER,
        GL::NEAREST_MIPMAP_LINEAR as i32,
    );
    gl.generate_mipmap(GL::TEXTURE_2D);
    gl.bind_texture(GL::TEXTURE_2D, None);
    Some(tex)
}

fn build_grid_gpu(gl: &GL, bmin: [f32; 3], bmax: [f32; 3]) -> Option<GpuGrid> {
    let cx = (bmin[0] + bmax[0]) * 0.5;
    let cz = (bmin[2] + bmax[2]) * 0.5;
    let span = (bmax[0] - bmin[0]).max(bmax[2] - bmin[2]).max(8.0);
    let half = ((span * 0.5 + 4.0).ceil() as i32).clamp(8, 128);
    let step = if half > 48 {
        4
    } else if half > 24 {
        2
    } else {
        1
    };
    let y = bmin[1] - 0.01;
    let [gr, gg, gb] = viewport_3d_grid_srgb();
    let base_col = [gr as f32 / 255.0, gg as f32 / 255.0, gb as f32 / 255.0, 0.55];
    let x_axis_col = [0.64, 0.34, 0.34, 0.72]; // muted studio terracotta-red
    let z_axis_col = [0.36, 0.50, 0.66, 0.72]; // muted studio steel-blue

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
    let bytes = bytemuck_f32_bytes(&data);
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

fn bytemuck_f32_bytes(slice: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(slice.len() * 4);
    for &f in slice {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out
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
        let u_mesh_atlas = gl.get_uniform_location(&mesh_prog, "u_atlas");
        let u_mesh_alpha_cutoff = gl.get_uniform_location(&mesh_prog, "u_alpha_cutoff");
        let u_mesh_y_cutoff = gl.get_uniform_location(&mesh_prog, "u_y_cutoff");

        let line_prog = link_program(&gl, LINE_VERT_SRC, LINE_FRAG_SRC).ok()?;
        let u_line_vp = gl.get_uniform_location(&line_prog, "u_view_proj");

        Some(Self {
            canvas,
            gl,
            mesh_prog,
            u_mesh_vp,
            u_mesh_atlas,
            u_mesh_alpha_cutoff,
            u_mesh_y_cutoff,
            line_prog,
            u_line_vp,
            uploaded_key: None,
            chunks: Vec::new(),
            grid: None,
            bounds_min: [0.0; 3],
            bounds_max: [1.0; 3],
            last_rect: None,
            visible: false,
        })
    }

    fn ensure_uploaded(&mut self, model_id: u64, pack_version: u64, meshes: &[MeshOutput]) {
        if self.uploaded_key == Some((model_id, pack_version)) {
            return;
        }
        for chunk in self.chunks.drain(..) {
            chunk.dispose(&self.gl);
        }
        if let Some(grid) = self.grid.take() {
            grid.dispose(&self.gl);
        }

        let mut bmin = [f32::MAX; 3];
        let mut bmax = [f32::MIN; 3];
        for mesh in meshes {
            for i in 0..3 {
                bmin[i] = bmin[i].min(mesh.bounds.min[i]);
                bmax[i] = bmax[i].max(mesh.bounds.max[i]);
            }
            if let Some(atlas) = upload_atlas(&self.gl, mesh) {
                let opaque = upload_layer(&self.gl, &mesh.opaque);
                let cutout = upload_layer(&self.gl, &mesh.cutout);
                let transparent = upload_layer(&self.gl, &mesh.transparent);
                self.chunks.push(GpuChunk {
                    atlas,
                    opaque,
                    cutout,
                    transparent,
                });
            }
        }
        if bmin[0] > bmax[0] {
            bmin = [0.0; 3];
            bmax = [1.0; 3];
        }
        self.bounds_min = bmin;
        self.bounds_max = bmax;
        self.grid = build_grid_gpu(&self.gl, bmin, bmax);
        self.uploaded_key = Some((model_id, pack_version));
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

        // Y-layer cutoff in world coordinates (unclipped when at max_y_rel)
        let y_cutoff = if cam.y_slice >= max_y_rel {
            1.0e9_f32
        } else {
            (min_y + cam.y_slice + 1) as f32 + 0.002
        };

        gl.use_program(Some(&self.mesh_prog));
        gl.uniform_matrix4fv_with_f32_array(self.u_mesh_vp.as_ref(), false, &vp);
        gl.uniform1i(self.u_mesh_atlas.as_ref(), 0);
        gl.uniform1f(self.u_mesh_y_cutoff.as_ref(), y_cutoff);
        gl.active_texture(GL::TEXTURE0);

        // 2. Opaque pass (depth write on, back-face culling on)
        gl.disable(GL::BLEND);
        gl.depth_mask(true);
        gl.enable(GL::CULL_FACE);
        gl.cull_face(GL::BACK);
        gl.uniform1f(self.u_mesh_alpha_cutoff.as_ref(), 0.0);
        for chunk in &self.chunks {
            if let Some(layer) = &chunk.opaque {
                gl.bind_texture(GL::TEXTURE_2D, Some(&chunk.atlas));
                gl.bind_vertex_array(Some(&layer.vao));
                gl.draw_elements_with_i32(GL::TRIANGLES, layer.index_count, GL::UNSIGNED_INT, 0);
            }
        }

        // 3. Cutout pass (foliage/grass/flowers/torches: alpha discard, double-sided)
        gl.disable(GL::CULL_FACE);
        gl.uniform1f(self.u_mesh_alpha_cutoff.as_ref(), 0.5);
        for chunk in &self.chunks {
            if let Some(layer) = &chunk.cutout {
                gl.bind_texture(GL::TEXTURE_2D, Some(&chunk.atlas));
                gl.bind_vertex_array(Some(&layer.vao));
                gl.draw_elements_with_i32(GL::TRIANGLES, layer.index_count, GL::UNSIGNED_INT, 0);
            }
        }

        // 4. Transparent pass (water/glass/ice: alpha blend, depth write off)
        gl.enable(GL::BLEND);
        gl.blend_func(GL::SRC_ALPHA, GL::ONE_MINUS_SRC_ALPHA);
        gl.depth_mask(false);
        gl.uniform1f(self.u_mesh_alpha_cutoff.as_ref(), 0.0);
        for chunk in &self.chunks {
            if let Some(layer) = &chunk.transparent {
                gl.bind_texture(GL::TEXTURE_2D, Some(&chunk.atlas));
                gl.bind_vertex_array(Some(&layer.vao));
                gl.draw_elements_with_i32(GL::TRIANGLES, layer.index_count, GL::UNSIGNED_INT, 0);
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
        meshes: &[MeshOutput],
        cam: &CameraState,
        min_y: i32,
        max_y_rel: i32,
        width: u32,
        height: u32,
    ) -> Option<Vec<u8>> {
        self.ensure_uploaded(model_id, pack_version, meshes);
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

        // Restore backing store size if currently visible
        if prev_w > 0 && prev_h > 0 {
            self.canvas.set_width(prev_w);
            self.canvas.set_height(prev_h);
        }

        // Flip Y from OpenGL bottom-left origin to top-left image origin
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

/// Sync the hardware WebGL2 `<canvas>` position & size to GPUI's viewport bounds and draw.
pub fn sync_and_render(
    model_id: u64,
    pack_version: u64,
    meshes: &[MeshOutput],
    cam: &CameraState,
    min_y: i32,
    max_y_rel: i32,
    rect: (f32, f32, f32, f32),
) {
    let (x, y, w, h) = rect;
    if w < 4.0 || h < 4.0 {
        hide();
        return;
    }
    VIEWPORT.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = WebGlViewport::create();
        }
        if let Some(vp) = slot.as_mut() {
            vp.ensure_uploaded(model_id, pack_version, meshes);
            vp.set_visible(true);
            let (pw, ph) = vp.sync_rect(x, y, w, h);
            vp.draw_scene(cam, min_y, max_y_rel, pw, ph);
            CLIP.with(|clip| {
                let mut clip = clip.borrow_mut();
                let inset = match clip.0 {
                    Some([left, top, right, bottom]) => format!(
                        "inset({:.1}px {:.1}px {:.1}px {:.1}px)",
                        (top - y).max(0.0),
                        (x + w - right).max(0.0),
                        (y + h - bottom).max(0.0),
                        (left - x).max(0.0),
                    ),
                    None => "none".to_owned(),
                };
                if clip.1 != inset {
                    let _ = vp.canvas.style().set_property("clip-path", &inset);
                    clip.1 = inset;
                }
            });
        }
    });
}

/// The view sits above the editor's own drawing, so nothing there clips it. This keeps it inside
/// the panel it belongs to when that panel scrolls it partly out of sight.
pub fn clip_to(left: f32, top: f32, right: f32, bottom: f32) {
    CLIP.with(|clip| clip.borrow_mut().0 = Some([left, top, right, bottom]));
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

/// Render a one-shot hardware-accelerated textured 3D thumbnail for canvas node cards.
#[allow(clippy::too_many_arguments)]
pub fn render_thumbnail_rgba(
    model_id: u64,
    pack_version: u64,
    meshes: &[MeshOutput],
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
            meshes,
            cam,
            min_y,
            max_y_rel,
            width,
            height,
        )
    })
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
            out[col * 4 + row] = (0..4)
                .map(|k| a[k * 4 + row] * b[col * 4 + k])
                .sum();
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

fn perspective_gl(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> [f32; 16] {
    let f = 1.0 / (fov_y_rad * 0.5).tan();
    let nf = 1.0 / (near - far);
    [
        f / aspect, 0.0, 0.0, 0.0,
        0.0, f, 0.0, 0.0,
        0.0, 0.0, (far + near) * nf, -1.0,
        0.0, 0.0, 2.0 * far * near * nf, 0.0,
    ]
}

fn ortho_gl(half_w: f32, half_h: f32, near: f32, far: f32) -> [f32; 16] {
    let nf = 1.0 / (near - far);
    [
        1.0 / half_w, 0.0, 0.0, 0.0,
        0.0, 1.0 / half_h, 0.0, 0.0,
        0.0, 0.0, 2.0 * nf, 0.0,
        0.0, 0.0, (far + near) * nf, 1.0,
    ]
}

fn compute_gl_view_proj(
    bmin: [f32; 3],
    bmax: [f32; 3],
    cam: &CameraState,
    aspect: f32,
) -> [f32; 16] {
    let dx = (bmax[0] - bmin[0]).max(1.0);
    let dy = (bmax[1] - bmin[1]).max(1.0);
    let dz = (bmax[2] - bmin[2]).max(1.0);
    let diag = (dx * dx + dy * dy + dz * dz).sqrt().max(1.0);

    if cam.first_person {
        let fwd = cam.fp_forward();
        let eye = cam.fp_pos;
        let target = [eye[0] + fwd[0], eye[1] + fwd[1], eye[2] + fwd[2]];
        let view = look_at(eye, target, [0.0, 1.0, 0.0]);
        let fov_rad = 72.0_f32.to_radians();
        let near = 0.08;
        let far = (diag * 12.0).max(512.0);
        let proj = perspective_gl(fov_rad, aspect.max(0.1), near, far);
        return mul_mat4(&proj, &view);
    }

    let center = [
        (bmin[0] + bmax[0]) * 0.5 + cam.pan[0],
        (bmin[1] + bmax[1]) * 0.5 + cam.pan[1],
        (bmin[2] + bmax[2]) * 0.5 + cam.pan[2],
    ];
    let radius = 0.5 * diag;

    let yaw = cam.yaw_deg.to_radians();
    let pitch = cam.pitch_deg.clamp(-88.0, 88.0).to_radians();
    let zoom = cam.zoom.clamp(0.25, 12.0);
    let fov_rad = 42.0_f32.to_radians();

    let fit_dist = (radius / (fov_rad * 0.5).sin()) * 1.12;
    let dist = (fit_dist / zoom).max(0.5);

    let dir = [
        pitch.cos() * yaw.sin(),
        pitch.sin(),
        pitch.cos() * yaw.cos(),
    ];
    let eye = [
        center[0] + dir[0] * dist,
        center[1] + dir[1] * dist,
        center[2] + dir[2] * dist,
    ];

    let view = look_at(eye, center, [0.0, 1.0, 0.0]);
    let near = (dist - radius * 3.0).max(0.08);
    let far = (dist + radius * 4.0).max(near + 100.0);

    let proj = if cam.orthographic {
        let half_h = (radius * 1.18) / zoom;
        let half_w = half_h * aspect.max(0.1);
        ortho_gl(half_w, half_h, -radius * 4.0, dist + radius * 4.0)
    } else {
        perspective_gl(fov_rad, aspect.max(0.1), near, far)
    };

    mul_mat4(&proj, &view)
}
