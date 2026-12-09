use anyhow::{Result, anyhow};
use gpui::RenderImage;
use nucleation::UniversalSchematic;
use nucleation::formats::limits::DecodeLimits;
use nucleation::formats::manager::get_manager;
#[cfg(not(target_arch = "wasm32"))]
use nucleation::meshing::MeshConfig;
use nucleation::meshing::ResourcePackSource;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

#[cfg(not(target_arch = "wasm32"))]
use nucleation::rendering::{CameraConfig, GpuRenderer, GridConfig, Projection};

use crate::catalog::{BlockCatalog, canonical_block_id, catalog};
#[cfg(not(target_arch = "wasm32"))]
use crate::theme::{viewport_3d_bg_linear, viewport_3d_grid_linear};
use crate::viewers::rgba_to_render_image;

static MODEL_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

static RESOURCE_PACK: RwLock<Option<(u64, Arc<ResourcePackSource>)>> = RwLock::new(None);
static PACK_VERSION: AtomicU64 = AtomicU64::new(1);

/// Returns `(pack_version, Arc<ResourcePackSource>)`.
///
/// - Native: loads `FLOW_PACK_ZIP` layered over `builtin_procedural` if set and present,
///   otherwise falls back to `builtin_procedural`.
/// - WASM: returns the cached `/pack.zip` pack once `prefetch_web_resource_pack()` completes,
///   or `builtin_procedural` immediately while `/pack.zip` is still downloading.
pub fn current_resource_pack() -> (u64, Arc<ResourcePackSource>) {
    if let Ok(guard) = RESOURCE_PACK.read()
        && let Some((ver, pack)) = guard.as_ref()
    {
        return (*ver, pack.clone());
    }

    let built = {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let pack_path = std::env::var("FLOW_PACK_ZIP")
                .ok()
                .map(std::path::PathBuf::from)
                .filter(|p| p.exists());
            pack_path
                .and_then(|p| std::fs::read(p).ok())
                .and_then(|bytes| ResourcePackSource::from_bytes_with_builtin_fallback(&bytes).ok())
                .unwrap_or_else(ResourcePackSource::builtin_procedural)
        }
        #[cfg(target_arch = "wasm32")]
        {
            ResourcePackSource::builtin_procedural()
        }
    };

    let arc = Arc::new(built);
    let ver = PACK_VERSION.load(Ordering::Relaxed);
    if let Ok(mut guard) = RESOURCE_PACK.write() {
        if let Some((existing_ver, existing_pack)) = guard.as_ref() {
            return (*existing_ver, existing_pack.clone());
        }
        *guard = Some((ver, arc.clone()));
    }
    (ver, arc)
}

/// Asynchronously fetch a Minecraft resource pack zip (default `/pack.zip`, configurable via
/// `getInitialContext().resourcePackUrl`) in the browser and install it over `builtin_procedural`,
/// bumping `PACK_VERSION` so any open 3D viewer upgrades seamlessly to real vanilla textures.
#[cfg(target_arch = "wasm32")]
pub async fn prefetch_web_resource_pack(url: String) -> bool {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    let url = url.trim();
    if url.is_empty() {
        return false;
    }
    let Some(win) = web_sys::window() else {
        return false;
    };
    let Ok(resp_val) = JsFuture::from(win.fetch_with_str(url)).await else {
        return false;
    };
    let Ok(resp) = resp_val.dyn_into::<web_sys::Response>() else {
        return false;
    };
    if !resp.ok() {
        log::info!("flow-studio: {url} returned status {}, using procedural pack", resp.status());
        return false;
    }
    let Ok(buf_promise) = resp.array_buffer() else {
        return false;
    };
    let Ok(buf_val) = JsFuture::from(buf_promise).await else {
        return false;
    };
    let bytes = js_sys::Uint8Array::new(&buf_val).to_vec();
    match ResourcePackSource::from_bytes_with_builtin_fallback(&bytes) {
        Ok(pack) => {
            let next_ver = PACK_VERSION.fetch_add(1, Ordering::Relaxed) + 1;
            if let Ok(mut guard) = RESOURCE_PACK.write() {
                *guard = Some((next_ver, Arc::new(pack)));
            }
            log::info!(
                "flow-studio: loaded {url} ({:.1} MiB) -> pack v{next_ver}",
                bytes.len() as f64 / (1024.0 * 1024.0)
            );
            true
        }
        Err(err) => {
            log::warn!("flow-studio: failed to parse {url} ({err}), keeping procedural pack");
            false
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CameraState {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub zoom: f32,
    pub y_slice: i32,
    pub orthographic: bool,
    pub show_grid: bool,
    pub pan: [f32; 3],
    pub first_person: bool,
    pub fp_pos: [f32; 3],
    pub fp_speed: f32,
}

impl CameraState {
    pub fn perspective(max_y: i32) -> Self {
        Self {
            yaw_deg: 42.0,
            pitch_deg: 28.0,
            zoom: 1.05,
            y_slice: max_y.max(0),
            orthographic: false,
            show_grid: true,
            pan: [0.0; 3],
            first_person: false,
            fp_pos: [0.0; 3],
            fp_speed: 12.0,
        }
    }

    pub fn isometric(max_y: i32) -> Self {
        Self {
            yaw_deg: 45.0,
            pitch_deg: 35.264,
            zoom: 1.05,
            y_slice: max_y.max(0),
            orthographic: true,
            show_grid: true,
            pan: [0.0; 3],
            first_person: false,
            fp_pos: [0.0; 3],
            fp_speed: 12.0,
        }
    }

    pub fn front(max_y: i32) -> Self {
        Self {
            yaw_deg: 0.0,
            pitch_deg: 8.0,
            zoom: 1.05,
            y_slice: max_y.max(0),
            orthographic: false,
            show_grid: true,
            pan: [0.0; 3],
            first_person: false,
            fp_pos: [0.0; 3],
            fp_speed: 12.0,
        }
    }

    pub fn top_down(max_y: i32) -> Self {
        Self {
            yaw_deg: 0.0,
            pitch_deg: 85.0,
            zoom: 1.05,
            y_slice: max_y.max(0),
            orthographic: true,
            show_grid: true,
            pan: [0.0; 3],
            first_person: false,
            fp_pos: [0.0; 3],
            fp_speed: 12.0,
        }
    }

    /// Unit forward look direction in first-person mode (`yaw = 0°` looks along `-Z`,
    /// `yaw = +90°` looks along `+X`, positive `pitch` looks up).
    pub fn fp_forward(&self) -> [f32; 3] {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.clamp(-88.0, 88.0).to_radians();
        [
            pitch.cos() * yaw.sin(),
            pitch.sin(),
            -pitch.cos() * yaw.cos(),
        ]
    }

    /// Horizontal unit right vector in first-person mode (orthogonal to `fp_forward` and world Y).
    pub fn fp_right(&self) -> [f32; 3] {
        let yaw = self.yaw_deg.to_radians();
        [yaw.cos(), 0.0, yaw.sin()]
    }

    /// Position the camera at a welcoming human-scale vantage point right outside the
    /// schematic looking inward, and switch to first-person fly mode.
    pub fn enter_first_person(&mut self, center: [f32; 3], min_y: i32, dims: [i32; 3]) {
        let dx = dims[0].max(1) as f32;
        let dy = dims[1].max(1) as f32;
        let dz = dims[2].max(1) as f32;
        let diag = (dx * dx + dy * dy + dz * dz).sqrt().max(4.0);
        let eye_y = min_y as f32 + (dy * 0.28).clamp(1.75, 8.0);
        let spawn = [
            center[0] + dx * 0.28,
            eye_y,
            center[2] + dz * 0.5 + (diag * 0.24).clamp(3.0, 12.0),
        ];
        let to_center = [
            center[0] - spawn[0],
            (center[1] - spawn[1]) * 0.55,
            center[2] - spawn[2],
        ];
        let horiz = (to_center[0] * to_center[0] + to_center[2] * to_center[2])
            .sqrt()
            .max(1e-4);
        self.first_person = true;
        self.orthographic = false;
        self.fp_pos = spawn;
        self.yaw_deg = to_center[0].atan2(-to_center[2]).to_degrees();
        self.pitch_deg = to_center[1].atan2(horiz).to_degrees().clamp(-80.0, 80.0);
        self.fp_speed = (diag * 0.35).clamp(6.0, 24.0);
    }

    /// Leave first-person fly mode and return to a clean 3D perspective orbit camera.
    pub fn exit_first_person(&mut self) {
        self.first_person = false;
        self.orthographic = false;
        self.yaw_deg = 42.0;
        self.pitch_deg = 28.0;
        self.zoom = 1.05;
        self.pan = [0.0; 3];
    }

    /// Fly in first-person mode along the camera's forward/right axes and world up.
    pub fn fp_move(&mut self, forward_in: f32, right_in: f32, up_in: f32, dt_secs: f32) {
        let fwd = self.fp_forward();
        let right = self.fp_right();
        let dir = [
            fwd[0] * forward_in + right[0] * right_in,
            fwd[1] * forward_in + up_in,
            fwd[2] * forward_in + right[2] * right_in,
        ];
        let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        if len > 1e-4 {
            // Normalize so diagonal flight doesn't move faster than axial flight.
            let scale = (self.fp_speed * dt_secs) / len.max(1.0);
            for (pos, d) in self.fp_pos.iter_mut().zip(dir) {
                *pos += d * scale;
            }
        }
    }

    /// Multiply first-person fly speed within a comfortable blocks/sec range.
    pub fn adjust_fp_speed(&mut self, factor: f32) {
        self.fp_speed = (self.fp_speed * factor).clamp(2.0, 60.0);
    }

    /// Pan target along the camera's screen right/up basis vectors.
    pub fn pan_by_screen_delta(&mut self, dx: f32, dy: f32, model_diag: f32) {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.clamp(-88.0, 88.0).to_radians();
        let scale = (model_diag / self.zoom.clamp(0.25, 12.0)) * 0.0028;

        // Camera right vector (perpendicular to view dir and world up)
        let right = [yaw.cos(), 0.0, -yaw.sin()];
        // Camera up vector
        let up = [
            -pitch.sin() * yaw.sin(),
            pitch.cos(),
            -pitch.sin() * yaw.cos(),
        ];

        for i in 0..3 {
            self.pan[i] += (-dx * right[i] + dy * up[i]) * scale;
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn to_nucleation_camera(self, center: [f32; 3], diag: f32) -> CameraConfig {
        if self.first_person {
            let fwd = self.fp_forward();
            let look_dist = (diag * 0.45).max(4.0);
            let target = [
                self.fp_pos[0] + fwd[0] * look_dist,
                self.fp_pos[1] + fwd[1] * look_dist,
                self.fp_pos[2] + fwd[2] * look_dist,
            ];
            return CameraConfig {
                yaw_deg: -self.yaw_deg,
                pitch_deg: -self.pitch_deg.clamp(-88.0, 88.0),
                zoom: 2.6,
                fov_deg: 72.0,
                target: Some(target),
                projection: Projection::Perspective,
                background: Some(viewport_3d_bg_linear()),
                sphere_fit: true,
                light_direction: [0.45, 1.0, 0.55],
                directional_intensity: 1.15,
                ambient_light: 0.38,
            };
        }
        let target = if self.pan.iter().any(|v| v.abs() > 1e-4) {
            Some([
                center[0] + self.pan[0],
                center[1] + self.pan[1],
                center[2] + self.pan[2],
            ])
        } else {
            None
        };
        CameraConfig {
            yaw_deg: self.yaw_deg,
            pitch_deg: self.pitch_deg,
            zoom: self.zoom.clamp(0.25, 12.0),
            fov_deg: 42.0,
            target,
            projection: if self.orthographic {
                Projection::Orthographic
            } else {
                Projection::Perspective
            },
            background: Some(viewport_3d_bg_linear()),
            sphere_fit: true,
            light_direction: [0.45, 1.0, 0.55],
            directional_intensity: 1.15,
            ambient_light: 0.38,
        }
    }
}

pub use flow_editor_core::preview::PaletteStat;

#[cfg(not(target_arch = "wasm32"))]
const VIEWPORT_RENDER_W: u32 = 760;
#[cfg(not(target_arch = "wasm32"))]
const VIEWPORT_RENDER_H: u32 = 520;

#[cfg(not(target_arch = "wasm32"))]
fn default_grid_config(min_y: i32) -> GridConfig {
    GridConfig {
        half_extent: 16,
        fit_to_bounds: true,
        margin: 2,
        spacing: 2,
        plane_y: min_y as f32,
        show_axes: true,
        line_rgba: viewport_3d_grid_linear(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn build_gpu_renderer(
    schematic: &UniversalSchematic,
    width: u32,
    height: u32,
    min_y: i32,
    show_grid: bool,
) -> Option<GpuRenderer> {
    let (_, pack) = current_resource_pack();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let meshes = schematic
        .mesh_chunks_parallel(&pack, &MeshConfig::default(), 64, threads)
        .ok()?;
    if meshes.is_empty() {
        return None;
    }
    let renderer = pollster::block_on(GpuRenderer::new(&meshes, width, height, None)).ok()?;
    if show_grid {
        renderer.set_grid(Some(default_grid_config(min_y)));
    }
    Some(renderer)
}

/// Decoded Minecraft schematic powered by `nucleation::meshing` + vanilla `/pack.zip` textures:
/// - Native: renders via Nucleation's hardware Metal/WGPU `GpuRenderer`.
/// - WASM: streams compact 20-byte vertices directly into WebGL2 (zero retained CPU mesh)
///   with automatic LOD degradation if a huge build exceeds the GPU vertex budget.
pub struct SchematicModel {
    #[allow(dead_code)]
    pub id: u64,
    #[cfg(not(target_arch = "wasm32"))]
    pub schematic: UniversalSchematic,
    /// On WASM, if created from encoded bytes (e.g. `.schem`), we drop the decoded
    /// `UniversalSchematic` right after streaming to WebGL2 and retain only the compact
    /// compressed bytes for instant Save `.schem` and rare late `/pack.zip` re-streaming.
    #[cfg(target_arch = "wasm32")]
    schematic: Option<UniversalSchematic>,
    #[cfg(target_arch = "wasm32")]
    raw_bytes: Option<(Arc<[u8]>, String)>,
    pub dims: [i32; 3],
    pub min_y: i32,
    #[allow(dead_code)]
    pub center: [f32; 3],
    pub voxel_count: usize,
    pub unique_blocks: usize,
    pub palette_top: Vec<PaletteStat>,
    #[cfg(not(target_arch = "wasm32"))]
    gpu_full: Mutex<Option<GpuRenderer>>,
    #[cfg(not(target_arch = "wasm32"))]
    gpu_sliced: Mutex<Option<(i32, GpuRenderer)>>,
    #[cfg(target_arch = "wasm32")]
    preview_note: Mutex<Option<String>>,
    pub thumbnail: Option<Arc<RenderImage>>,
}

/// Unified defensible decode limits for all schematics opened in the editor
/// (both flow run outputs and user-picked files, since shared flows are untrusted).
///
/// Every bound stays at or below `DecodeLimits::default()`. Sponge `.schem`
/// `BlockData` streams straight into narrow 4-bit/8-bit 16³ chunks without
/// buffering the decompressed byte stream, so 512 MiB decompressed / 512M
/// bounding volume covers up to ~200M-block builds while preventing hostile
/// inputs from allocating toward the 4 GiB WASM ceiling.
pub fn editor_decode_limits() -> DecodeLimits {
    let mut limits = DecodeLimits::default();
    limits.max_input_bytes = 64 * 1024 * 1024;
    limits.max_volume = 512 * 1024 * 1024;
    limits.max_decompressed_bytes = 512 * 1024 * 1024;
    limits.max_nbt_collection_items = 512 * 1024 * 1024;
    limits.max_nbt_nodes = 8_000_000;
    limits.max_palette_entries = 65_536;
    limits.max_block_entities = 250_000;
    limits.max_entities = 100_000;
    limits
}

fn decode_schematic_bytes(bytes: &[u8], ext: &str) -> Result<UniversalSchematic> {
    let limits = editor_decode_limits();

    if ext.eq_ignore_ascii_case("schem") {
        nucleation::formats::schematic::from_schematic_bounded(bytes, &limits)
            .map_err(|e| anyhow!("Failed to decode .schem: {e}"))
    } else {
        let mgr = get_manager();
        let guard = mgr
            .lock()
            .map_err(|_| anyhow!("FormatManager mutex poisoned"))?;
        guard
            .read_bounded(bytes, &limits)
            .map_err(|e| anyhow!("Failed to decode schematic: {e}"))
    }
}

impl SchematicModel {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::from_bytes_with_hint(bytes, "")
    }

    pub fn from_bytes_with_hint(bytes: &[u8], ext: &str) -> Result<Self> {
        let schematic = decode_schematic_bytes(bytes, ext)?;
        #[cfg(target_arch = "wasm32")]
        {
            let mut model = Self::from_schematic(schematic);
            // Drop the decoded UniversalSchematic now that GPU buffers + thumbnail are uploaded,
            // retaining only the compact compressed bytes (~0.3–2 MiB) for export / late pack reload.
            model.schematic = None;
            model.raw_bytes = Some((Arc::from(bytes), ext.to_owned()));
            Ok(model)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Ok(Self::from_schematic(schematic))
        }
    }

    pub fn from_schematic(schematic: UniversalSchematic) -> Self {
        let id = MODEL_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
        let cat = catalog();
        // Count per palette index using chunk-aware `Region::palette_counts()`
        // so uniform 16³ chunks are counted in O(1) instead of visiting millions of cells.
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut min_z = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        let mut max_z = i32::MIN;
        let mut voxel_count = 0usize;

        for (_, region) in schematic.get_all_regions() {
            let palette = region.palette_slice();
            let (idx_counts, tight_bbox) = region.palette_counts();
            if let Some(tb) = tight_bbox {
                min_x = min_x.min(tb.min.0);
                min_y = min_y.min(tb.min.1);
                min_z = min_z.min(tb.min.2);
                max_x = max_x.max(tb.max.0);
                max_y = max_y.max(tb.max.1);
                max_z = max_z.max(tb.max.2);
            }
            for (i, count) in idx_counts.into_iter().enumerate() {
                if count > 0
                    && let Some(st) = palette.get(i)
                    && !BlockCatalog::is_air(st.name.as_str())
                {
                    voxel_count += count;
                    let cid = canonical_block_id(st.name.as_str());
                    *counts.entry(cid).or_insert(0) += count;
                }
            }
        }

        let (dims, origin_y, center) = if voxel_count == 0 {
            let (w, h, l) = schematic.get_dimensions();
            (
                [w.max(0), h.max(0), l.max(0)],
                0,
                [w as f32 * 0.5, h as f32 * 0.5, l as f32 * 0.5],
            )
        } else {
            (
                [max_x - min_x + 1, max_y - min_y + 1, max_z - min_z + 1],
                min_y,
                [
                    (min_x + max_x + 1) as f32 * 0.5,
                    (min_y + max_y + 1) as f32 * 0.5,
                    (min_z + max_z + 1) as f32 * 0.5,
                ],
            )
        };

        let unique_blocks = counts.len();
        let mut palette_top: Vec<PaletteStat> = counts
            .into_iter()
            .map(|(block_id, count)| {
                let display_name = cat
                    .get(&block_id)
                    .map(|e| e.display_name.clone())
                    .unwrap_or_else(|| block_id.clone());
                let rgb = cat.block_rgb(&block_id);
                PaletteStat {
                    block_id,
                    display_name,
                    rgb,
                    count,
                }
            })
            .collect();
        palette_top.sort_by_key(|a| std::cmp::Reverse(a.count));
        palette_top.truncate(12);

        let max_y_rel = dims[1].saturating_sub(1).max(0);
        let init_cam = CameraState::perspective(max_y_rel);

        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut gpu_full =
                build_gpu_renderer(&schematic, VIEWPORT_RENDER_W, VIEWPORT_RENDER_H, origin_y, true);

            let init_diag = ((dims[0].max(1) as f32).powi(2)
                + (dims[1].max(1) as f32).powi(2)
                + (dims[2].max(1) as f32).powi(2))
            .sqrt()
            .max(1.0);
            let thumbnail = gpu_full.as_mut().and_then(|r| {
                let rgba = r
                    .render_frame(&init_cam.to_nucleation_camera(center, init_diag))
                    .ok()?;
                rgba_to_render_image(r.width, r.height, rgba)
            });

            Self {
                id,
                schematic,
                dims,
                min_y: origin_y,
                center,
                voxel_count,
                unique_blocks,
                palette_top,
                gpu_full: Mutex::new(gpu_full),
                gpu_sliced: Mutex::new(None),
                thumbnail,
            }
        }

        #[cfg(target_arch = "wasm32")]
        {
            let (pack_ver, pack) = current_resource_pack();
            let summary = crate::viewers::webgl_viewport::upload_schematic_streaming(
                id,
                pack_ver,
                &schematic,
                &pack,
                dims,
                origin_y,
            );
            let preview_note = summary.as_ref().and_then(|s| s.note.clone());
            let has_chunks = summary.as_ref().is_some_and(|s| s.chunk_count > 0);
            let thumbnail = if has_chunks {
                crate::viewers::webgl_viewport::render_thumbnail_rgba(
                    id,
                    pack_ver,
                    &schematic,
                    &pack,
                    dims,
                    &init_cam,
                    origin_y,
                    max_y_rel,
                    240,
                    150,
                )
                .and_then(|rgba| rgba_to_render_image(240, 150, rgba))
            } else {
                None
            };

            Self {
                id,
                schematic: Some(schematic),
                raw_bytes: None,
                dims,
                min_y: origin_y,
                center,
                voxel_count,
                unique_blocks,
                palette_top,
                preview_note: Mutex::new(preview_note),
                thumbnail,
            }
        }
    }

    pub fn preview_note(&self) -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        {
            self.preview_note.lock().ok().and_then(|g| g.clone())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            None
        }
    }

    pub fn diag(&self) -> f32 {
        ((self.dims[0].max(1) as f32).powi(2)
            + (self.dims[1].max(1) as f32).powi(2)
            + (self.dims[2].max(1) as f32).powi(2))
        .sqrt()
        .max(1.0)
    }

    pub fn export_schem_bytes(&self) -> Result<Vec<u8>> {
        #[cfg(target_arch = "wasm32")]
        {
            if let Some((bytes, ext)) = &self.raw_bytes {
                // Re-encode through Nucleation's streaming reader/writer so saved
                // `.schem` files preserve the exact normalized metadata (Offset [0,0,0]
                // and Metadata.mc_version) that WorldEdit and the native build expect,
                // without materializing a dense volume buffer.
                let schematic = decode_schematic_bytes(bytes, ext)?;
                let mgr = get_manager();
                let guard = mgr
                    .lock()
                    .map_err(|_| anyhow!("FormatManager mutex poisoned"))?;
                return guard
                    .write_with_settings("schematic", &schematic, None, None)
                    .map_err(|e| anyhow!("Failed to export .schem: {e}"));
            }
            let Some(schematic) = self.schematic.as_ref() else {
                return Err(anyhow!("Schematic data unavailable for export"));
            };
            let mgr = get_manager();
            let guard = mgr
                .lock()
                .map_err(|_| anyhow!("FormatManager mutex poisoned"))?;
            guard
                .write_with_settings("schematic", schematic, None, None)
                .map_err(|e| anyhow!("Failed to export .schem: {e}"))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mgr = get_manager();
            let guard = mgr
                .lock()
                .map_err(|_| anyhow!("FormatManager mutex poisoned"))?;
            guard
                .write_with_settings("schematic", &self.schematic, None, None)
                .map_err(|e| anyhow!("Failed to export .schem: {e}"))
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn build_sliced_schematic(&self, max_rel_y: i32) -> UniversalSchematic {
        let cutoff_y = self.min_y + max_rel_y;
        let mut sliced = UniversalSchematic::new("Slice".to_owned());
        for (pos, state) in self.schematic.iter_blocks() {
            if pos.y <= cutoff_y && !BlockCatalog::is_air(&state.name) {
                let _ = sliced.set_block(pos.x, pos.y, pos.z, state);
            }
        }
        sliced
    }

    /// Render a frame using Nucleation's real Metal/WGPU `GpuRenderer` on native.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_rgba(&self, cam: &CameraState) -> Option<(u32, u32, Vec<u8>)> {
        let max_y = self.dims[1].saturating_sub(1).max(0);
        let y_slice = cam.y_slice.clamp(0, max_y);
        let grid_cfg = cam.show_grid.then(|| default_grid_config(self.min_y));
        let ncam = cam.to_nucleation_camera(self.center, self.diag());

        if y_slice >= max_y {
            let mut guard = self.gpu_full.lock().ok()?;
            let renderer = guard.as_mut()?;
            renderer.set_grid(grid_cfg);
            let rgba = renderer.render_frame(&ncam).ok()?;
            return Some((renderer.width, renderer.height, rgba));
        }

        let mut guard = self.gpu_sliced.lock().ok()?;
        let needs_rebuild = guard.as_ref().is_none_or(|(y, _)| *y != y_slice);
        if needs_rebuild {
            let sliced = self.build_sliced_schematic(y_slice);
            let renderer = build_gpu_renderer(
                &sliced,
                VIEWPORT_RENDER_W,
                VIEWPORT_RENDER_H,
                self.min_y,
                cam.show_grid,
            )?;
            *guard = Some((y_slice, renderer));
        }
        let (_, renderer) = guard.as_mut()?;
        renderer.set_grid(grid_cfg);
        let rgba = renderer.render_frame(&ncam).ok()?;
        Some((renderer.width, renderer.height, rgba))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_image(&self, cam: &CameraState) -> Option<Arc<RenderImage>> {
        let (w, h, rgba) = self.render_rgba(cam)?;
        rgba_to_render_image(w, h, rgba)
    }

    /// A picture of this schematic from `cam`, drawn through the shared WebGL view without
    /// showing it. For a second viewer that cannot own that view.
    #[cfg(target_arch = "wasm32")]
    pub fn render_snapshot(
        &self,
        cam: &CameraState,
        width: u32,
        height: u32,
    ) -> Option<Arc<RenderImage>> {
        let (pack_ver, pack) = current_resource_pack();
        let max_y_rel = self.dims[1].saturating_sub(1).max(0);
        if let Some(rgba) = crate::viewers::webgl_viewport::capture_uploaded_thumbnail(
            self.id, pack_ver, cam, self.min_y, max_y_rel, width, height,
        ) {
            return rgba_to_render_image(width, height, rgba);
        }
        let decoded_tmp;
        let schematic = if let Some(s) = self.schematic.as_ref() {
            s
        } else if let Some((bytes, ext)) = &self.raw_bytes {
            decoded_tmp = decode_schematic_bytes(bytes, ext).ok()?;
            &decoded_tmp
        } else {
            return None;
        };
        let rgba = crate::viewers::webgl_viewport::render_thumbnail_rgba(
            self.id,
            pack_ver,
            schematic,
            &pack,
            self.dims,
            cam,
            self.min_y,
            max_y_rel,
            width,
            height,
        )?;
        rgba_to_render_image(width, height, rgba)
    }

    /// Sync and render this schematic directly on the hardware WebGL2 canvas overlaid onto
    /// GPUI's viewport bounds. Automatically re-streams if `/pack.zip` finished loading or
    /// after a WebGL context loss/restore!
    #[cfg(target_arch = "wasm32")]
    pub fn render_webgl_viewport(self: &Arc<Self>, cam: &CameraState, rect: (f32, f32, f32, f32)) {
        // Register a lightweight Weak rehydrate callback so `webglcontextrestored`
        // immediately re-streams and redraws the active picture without waiting for a new run.
        let weak = Arc::downgrade(self);
        let cam_copy = *cam;
        crate::viewers::webgl_viewport::set_rehydrate_callback(Some(Box::new(move || {
            if let Some(model) = weak.upgrade() {
                model.render_webgl_viewport_inner(&cam_copy, rect);
            }
        })));
        self.render_webgl_viewport_inner(cam, rect);
    }

    #[cfg(target_arch = "wasm32")]
    fn render_webgl_viewport_inner(&self, cam: &CameraState, rect: (f32, f32, f32, f32)) {
        let (pack_ver, pack) = current_resource_pack();
        let max_y_rel = self.dims[1].saturating_sub(1).max(0);
        if crate::viewers::webgl_viewport::sync_and_render_uploaded(
            self.id,
            pack_ver,
            cam,
            self.min_y,
            max_y_rel,
            rect,
        ) {
            return;
        }
        let decoded_tmp;
        let schematic = if let Some(s) = self.schematic.as_ref() {
            s
        } else if let Some((bytes, ext)) = &self.raw_bytes {
            let Ok(s) = decode_schematic_bytes(bytes, ext) else {
                return;
            };
            decoded_tmp = s;
            &decoded_tmp
        } else {
            return;
        };
        if let Some(summary) = crate::viewers::webgl_viewport::sync_and_render(
            self.id,
            pack_ver,
            schematic,
            &pack,
            self.dims,
            cam,
            self.min_y,
            max_y_rel,
            rect,
        ) && let Ok(mut guard) = self.preview_note.lock()
        {
            *guard = summary.note;
        }
    }
}

/// Website / desktop host plug-in implementing [`flow_editor_ui::PreviewProvider`] using
/// `nucleation` + `schematic-mesher` (`wgpu` on native, WebGL2 on `wasm32`).
///
/// Lives in `flow-studio` so `flow-editor-core` and `flow-editor-ui` never link the mesher.
#[derive(Default)]
pub struct MesherPreviewProvider {
    builds: std::sync::RwLock<std::collections::HashMap<flow_editor_core::preview::BuildId, Arc<SchematicModel>>>,
}

impl MesherPreviewProvider {
    pub fn new() -> Self {
        Self::default()
    }
}

impl flow_editor_ui::PreviewProvider for MesherPreviewProvider {
    fn capabilities(&self) -> flow_editor_core::preview::PreviewCapabilities {
        flow_editor_core::preview::PreviewCapabilities {
            world_preview: false,
            panel_images: true,
            interactive_orbit: true,
            y_slice: true,
            first_person: true,
        }
    }

    fn load_build(
        &self,
        build_id: flow_editor_core::preview::BuildId,
        source: flow_editor_core::preview::BuildSource,
    ) -> Result<flow_editor_core::preview::BuildSummary, flow_editor_core::preview::PreviewError> {
        use flow_editor_core::preview::{BuildSource, BuildSummary, PreviewError};

        let model = match source {
            BuildSource::Bytes { bytes, format } => SchematicModel::from_bytes_with_hint(&bytes, &format)
                .map_err(|e| PreviewError::Failed(e.to_string()))?,
            #[cfg(not(target_arch = "wasm32"))]
            BuildSource::ArtifactPath { path, format } => {
                let bytes = std::fs::read(&path)
                    .map_err(|e| PreviewError::Failed(e.to_string()))?;
                SchematicModel::from_bytes_with_hint(&bytes, &format)
                    .map_err(|e| PreviewError::Failed(e.to_string()))?
            }
            #[cfg(target_arch = "wasm32")]
            BuildSource::ArtifactPath { .. } => return Err(PreviewError::Unsupported),
            BuildSource::HostHandle(_) => return Err(PreviewError::Unsupported),
        };

        let summary = BuildSummary {
            dims: model.dims,
            min_y: model.min_y,
            voxel_count: model.voxel_count,
            unique_blocks: model.unique_blocks,
            palette_top: model.palette_top.clone(),
        };
        if let Ok(mut guard) = self.builds.write() {
            guard.insert(build_id, Arc::new(model));
        }
        Ok(summary)
    }

    fn release_build(&self, build_id: flow_editor_core::preview::BuildId) {
        if let Ok(mut guard) = self.builds.write() {
            guard.remove(&build_id);
        }
    }

    fn render_preview(
        &self,
        request: flow_editor_core::preview::PreviewRequest,
    ) -> Result<flow_editor_ui::PreviewFrame, flow_editor_core::preview::PreviewError> {
        use flow_editor_core::preview::{PreviewError, PreviewProjection};

        let model = self
            .builds
            .read()
            .ok()
            .and_then(|g| g.get(&request.build_id).cloned())
            .ok_or(PreviewError::NotFound(request.build_id))?;

        let max_y = (model.dims[1] - 1).max(0);
        let cam = CameraState {
            yaw_deg: request.camera.yaw_deg,
            pitch_deg: request.camera.pitch_deg,
            zoom: request.camera.zoom,
            y_slice: request.camera.y_slice.unwrap_or(max_y).clamp(0, max_y),
            orthographic: request.camera.projection == PreviewProjection::Orthographic,
            show_grid: request.camera.show_grid,
            pan: request.camera.pan,
            first_person: false,
            fp_pos: [0.0; 3],
            fp_speed: 12.0,
        };

        #[cfg(not(target_arch = "wasm32"))]
        let image = model
            .render_image(&cam)
            .ok_or_else(|| PreviewError::Failed("GPU renderer unavailable".into()))?;
        #[cfg(target_arch = "wasm32")]
        let image = model
            .render_snapshot(&cam, request.width, request.height)
            .ok_or_else(|| PreviewError::Failed("WebGL snapshot unavailable".into()))?;

        Ok(flow_editor_ui::PreviewFrame {
            request_id: request.request_id,
            width: request.width,
            height: request.height,
            image,
        })
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn renders_real_schematic_bytes_via_nucleation_gpu_renderer() {
        let mut schem = UniversalSchematic::new("TestCube".to_owned());
        for x in 0..4 {
            for y in 0..4 {
                for z in 0..4 {
                    let blk = if y == 3 {
                        "minecraft:gold_block"
                    } else {
                        "minecraft:stone_bricks"
                    };
                    let _ = schem.set_block_from_string(x, y, z, blk);
                }
            }
        }
        let model = SchematicModel::from_schematic(schem);
        assert_eq!(model.dims, [4, 4, 4]);

        // Also verify the plug-in MesherPreviewProvider end-to-end (load -> render -> release).
        let bytes = model.export_schem_bytes().expect("export schem");
        let provider = MesherPreviewProvider::new();
        assert!(flow_editor_ui::PreviewProvider::capabilities(&provider).panel_images);
        let id = flow_editor_core::preview::BuildId(42);
        let summary = flow_editor_ui::PreviewProvider::load_build(
            &provider,
            id,
            flow_editor_core::preview::BuildSource::Bytes {
                bytes: Arc::new(bytes),
                format: "schem".into(),
            },
        )
        .expect("load_build via MesherPreviewProvider");
        assert_eq!(summary.dims, [4, 4, 4]);
        assert_eq!(summary.voxel_count, 64);
        let frame = flow_editor_ui::PreviewProvider::render_preview(
            &provider,
            flow_editor_core::preview::PreviewRequest::node_thumbnail(id, 1, 1.0),
        )
        .expect("render_preview via MesherPreviewProvider");
        assert_eq!((frame.width, frame.height), (240, 150));
        flow_editor_ui::PreviewProvider::release_build(&provider, id);
        assert_eq!(
            flow_editor_ui::PreviewProvider::render_preview(
                &provider,
                flow_editor_core::preview::PreviewRequest::node_thumbnail(id, 2, 1.0),
            )
            .err(),
            Some(flow_editor_core::preview::PreviewError::NotFound(id))
        );
        assert_eq!(model.voxel_count, 64);
        assert_eq!(model.unique_blocks, 2);

        let bytes = model.export_schem_bytes().unwrap();
        let decoded = SchematicModel::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.voxel_count, 64);

        // Exporting a decoded .schem built at a negative offset must be byte-for-byte
        // identical to Nucleation's decode -> write_with_settings path (normalizing
        // Offset to [0, 0, 0] and including Metadata.mc_version).
        let mut neg = UniversalSchematic::new("NegOffset".to_owned());
        let _ = neg.set_block_from_string(-12, -12, -12, "minecraft:stone");
        let _ = neg.set_block_from_string(-10, -10, -10, "minecraft:stone");
        let raw_engine_schem = nucleation::formats::schematic::to_schematic(&neg).unwrap();
        let loaded = SchematicModel::from_bytes_with_hint(&raw_engine_schem, "schem").unwrap();
        let saved = loaded.export_schem_bytes().unwrap();

        let ref_decoded = nucleation::formats::schematic::from_schematic(&raw_engine_schem).unwrap();
        let ref_saved = {
            let mgr = get_manager();
            let guard = mgr.lock().unwrap();
            guard
                .write_with_settings("schematic", &ref_decoded, None, None)
                .unwrap()
        };
        assert_eq!(saved, ref_saved, "saved .schem must match normalized decode->write bytes");
        assert_ne!(
            saved, raw_engine_schem,
            "saved .schem should normalize negative engine Offset and Metadata.mc_version"
        );

        let cam = CameraState::perspective(3);
        let (w, h, rgba) = decoded.render_rgba(&cam).expect("GPU render must succeed");
        assert_eq!(rgba.len(), w as usize * h as usize * 4);
        let non_bg = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 40 || p[1] > 45 || p[2] > 55)
            .count();
        assert!(non_bg > 500, "expected shaded 3D model pixels, found {non_bg}");

        let mut slice_cam = cam;
        slice_cam.y_slice = 1;
        assert!(decoded.render_rgba(&slice_cam).is_some());

        let mut fp_cam = cam;
        fp_cam.enter_first_person(decoded.center, decoded.min_y, decoded.dims);
        assert!(fp_cam.first_person);
        assert!(!fp_cam.orthographic);
        assert!(decoded.render_rgba(&fp_cam).is_some());
    }

    #[test]
    fn first_person_camera_basis_movement_and_speed_clamping() {
        let mut cam = CameraState::perspective(24);
        cam.enter_first_person([16.0, 12.0, 16.0], 0, [32, 24, 32]);
        assert!(cam.first_person);
        assert!(!cam.orthographic);

        // Forward and right vectors are unit-length and mutually orthogonal.
        let fwd = cam.fp_forward();
        let right = cam.fp_right();
        let fwd_len = (fwd[0] * fwd[0] + fwd[1] * fwd[1] + fwd[2] * fwd[2]).sqrt();
        let right_len = (right[0] * right[0] + right[1] * right[1] + right[2] * right[2]).sqrt();
        let dot = fwd[0] * right[0] + fwd[1] * right[1] + fwd[2] * right[2];
        assert!((fwd_len - 1.0).abs() < 1e-4, "fwd_len={fwd_len}");
        assert!((right_len - 1.0).abs() < 1e-4, "right_len={right_len}");
        assert!(dot.abs() < 1e-4, "fwd·right={dot}");

        // Spawn aims generally toward the schematic center.
        let to_center = [
            16.0 - cam.fp_pos[0],
            12.0 - cam.fp_pos[1],
            16.0 - cam.fp_pos[2],
        ];
        let aim = fwd[0] * to_center[0] + fwd[1] * to_center[1] + fwd[2] * to_center[2];
        assert!(aim > 0.0, "expected FP spawn to face schematic center");

        // Moving forward advances along fp_forward by fp_speed * dt.
        cam.fp_speed = 10.0;
        let start = cam.fp_pos;
        cam.fp_move(1.0, 0.0, 0.0, 0.5);
        let moved = [
            cam.fp_pos[0] - start[0],
            cam.fp_pos[1] - start[1],
            cam.fp_pos[2] - start[2],
        ];
        let dist = (moved[0] * moved[0] + moved[1] * moved[1] + moved[2] * moved[2]).sqrt();
        assert!((dist - 5.0).abs() < 1e-3, "expected 5.0 blocks moved, got {dist}");

        // Diagonal movement is normalized so speed does not exceed fp_speed * dt.
        let diag_start = cam.fp_pos;
        cam.fp_move(1.0, 1.0, 1.0, 0.5);
        let dm = [
            cam.fp_pos[0] - diag_start[0],
            cam.fp_pos[1] - diag_start[1],
            cam.fp_pos[2] - diag_start[2],
        ];
        let diag_dist = (dm[0] * dm[0] + dm[1] * dm[1] + dm[2] * dm[2]).sqrt();
        assert!(
            (diag_dist - 5.0).abs() < 1e-3,
            "expected normalized diagonal distance 5.0, got {diag_dist}"
        );

        // Speed clamping respects [2.0, 60.0].
        cam.adjust_fp_speed(100.0);
        assert_eq!(cam.fp_speed, 60.0);
        cam.adjust_fp_speed(0.001);
        assert_eq!(cam.fp_speed, 2.0);

        cam.exit_first_person();
        assert!(!cam.first_person);
    }

    #[test]
    fn editor_decode_limits_stay_within_nucleation_defaults() {
        let defaults = DecodeLimits::default();
        let limits = editor_decode_limits();
        assert!(limits.max_input_bytes <= defaults.max_input_bytes);
        assert!(limits.max_decompressed_bytes <= defaults.max_decompressed_bytes);
        assert!(limits.max_volume <= defaults.max_volume);
        assert!(limits.max_nbt_collection_items <= defaults.max_nbt_collection_items);
        assert!(limits.max_nbt_nodes <= defaults.max_nbt_nodes);
        assert!(limits.max_palette_entries <= defaults.max_palette_entries);
        assert!(limits.max_block_entities <= defaults.max_block_entities);
        assert!(limits.max_entities <= defaults.max_entities);
    }

    #[test]
    fn campfire_pillar_preserves_solid_atlas_uvs_in_compact_stream() {
        let mut pack = ResourcePackSource::builtin_procedural();
        let campfire_bs = r#"{"variants":{"facing=north,lit=true":{"model":"minecraft:block/campfire"},"facing=north,lit=false":{"model":"minecraft:block/campfire"}}}"#;
        let campfire_model = r##"{"textures":{"log":"block/campfire_log","lit_log":"minecraft:block/campfire_log_lit","fire":"minecraft:block/campfire_fire"},"elements":[{"from":[0,0,0],"to":[16,7,16],"faces":{"down":{"texture":"#log"},"up":{"texture":"#lit_log"},"north":{"texture":"#log"},"south":{"texture":"#log"},"west":{"texture":"#log"},"east":{"texture":"#log"}}},{"from":[2,4,8],"to":[14,16,8],"faces":{"north":{"texture":"#fire"},"south":{"texture":"#fire"}}}]}"##;
        pack.add_blockstate_json("minecraft:campfire", campfire_bs)
            .unwrap();
        pack.add_model_json("minecraft:block/campfire", campfire_model)
            .unwrap();
        pack.add_texture(
            "minecraft:block/campfire_log",
            16,
            16,
            vec![120, 80, 40, 255].repeat(16 * 16),
        )
        .unwrap();
        pack.add_texture(
            "minecraft:block/campfire_log_lit",
            16,
            16,
            vec![220, 100, 20, 255].repeat(16 * 16),
        )
        .unwrap();
        pack.add_texture(
            "minecraft:block/campfire_fire",
            16,
            16,
            vec![255, 160, 20, 255].repeat(16 * 16),
        )
        .unwrap();
        for i in 0..12 {
            pack.add_texture(
                &format!("minecraft:particle/big_smoke_{i}"),
                16,
                16,
                vec![200, 200, 200, 255].repeat(16 * 16),
            )
            .unwrap();
        }

        let mut s = nucleation::UniversalSchematic::new("Campfire Pillar".to_string());
        s.fill_cuboid_str((-1, 0, -1), (1, 0, 1), "minecraft:polished_andesite");
        s.fill_cuboid_str((0, 1, 0), (0, 9, 0), "minecraft:stone_bricks");
        s.fill_cuboid_str((-1, 10, -1), (1, 10, 1), "minecraft:chiseled_stone_bricks");
        let _ = s.set_block_from_string(0, 11, 0, "minecraft:campfire");

        let mut stream =
            nucleation::meshing::surface_chunks::stream_compact_chunks(&s, &pack, &MeshConfig::default(), 1)
                .unwrap();
        let atlas = stream.take_atlas().expect("shared atlas");
        let mut opaque_verts = 0usize;
        let mut transparent_hits = 0usize;
        for chunk in stream {
            let chunk = chunk.unwrap();
            for batch in &chunk.opaque {
                for v in &batch.vertices {
                    if v.tile_id == 0 {
                        opaque_verts += 1;
                        let u = (v.uv[0] as f32 / 65535.0).clamp(0.0, 0.9999);
                        let tv = (v.uv[1] as f32 / 65535.0).clamp(0.0, 0.9999);
                        let px = (u * atlas.width as f32) as usize;
                        let py = (tv * atlas.height as f32) as usize;
                        if atlas.pixels[(py * atlas.width as usize + px) * 4 + 3] == 0 {
                            transparent_hits += 1;
                        }
                    }
                }
            }
        }
        assert!(opaque_verts > 0);
        assert_eq!(transparent_hits, 0);
    }

    #[test]
    #[ignore = "manual benchmark for large terrain schematics (/tmp/terrain_334.schem)"]
    fn bench_large_terrain_decode_and_mesh() {
        let bytes = std::fs::read("/tmp/terrain_334.schem").expect("run JS bench first");
        let t0 = std::time::Instant::now();
        let mgr = get_manager();
        let schem = mgr.lock().unwrap().read(&bytes).unwrap();
        let decode_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = std::time::Instant::now();
        let mut voxels = 0usize;
        let mut unique = 0usize;
        for (region_name, region) in schem.get_all_regions() {
            let palette = schem
                .get_palette_from_region(&region_name)
                .unwrap_or_default();
            let is_air_pal: Vec<bool> = palette
                .iter()
                .map(|st| BlockCatalog::is_air(st.name.as_str()))
                .collect();
            let mut idx_counts = vec![0usize; palette.len()];
            for (_, idx) in region.content_cells() {
                let i = idx as usize;
                if i < is_air_pal.len() && !is_air_pal[i] {
                    idx_counts[i] += 1;
                    voxels += 1;
                }
            }
            unique += idx_counts.iter().filter(|&&c| c > 0).count();
        }
        let scan_ms = t1.elapsed().as_secs_f64() * 1000.0;

        let (_, pack) = current_resource_pack();
        for chunk_size in [64i32, 128i32] {
            let tm = std::time::Instant::now();
            let meshes: Vec<_> = schem
                .mesh_chunks(&pack, &MeshConfig::default(), chunk_size)
                .filter_map(|r| r.ok())
                .collect();
            let mesh_ms = tm.elapsed().as_secs_f64() * 1000.0;
            let total_tris: usize = meshes
                .iter()
                .map(|m| (m.opaque.indices.len() + m.cutout.indices.len() + m.transparent.indices.len()) / 3)
                .sum();
            let atlas_bytes: usize = meshes.iter().map(|m| m.atlas.pixels.len()).sum();
            eprintln!(
                "terrain_334: voxels={voxels} unique={unique} decode={decode_ms:.1}ms scan={scan_ms:.1}ms chunk={chunk_size} chunks={} mesh={mesh_ms:.1}ms tris={total_tris} atlas_kib={}",
                meshes.len(),
                atlas_bytes / 1024
            );
        }
    }
}
