use anyhow::{Result, anyhow};
use gpui::RenderImage;
use nucleation::UniversalSchematic;
use nucleation::formats::manager::get_manager;
use std::collections::HashMap;
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use nucleation::meshing::{MeshConfig, ResourcePackSource};
#[cfg(not(target_arch = "wasm32"))]
use nucleation::rendering::{CameraConfig, GpuRenderer, GridConfig, Projection};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Mutex, OnceLock};

#[cfg(target_arch = "wasm32")]
use std::collections::HashSet;

use crate::catalog::{BlockCatalog, canonical_block_id, catalog};
#[cfg(not(target_arch = "wasm32"))]
use crate::theme::{VIEWPORT_3D_BG_LINEAR, VIEWPORT_3D_GRID_LINEAR};
#[cfg(target_arch = "wasm32")]
use crate::theme::{VIEWPORT_3D_BG_SRGB, VIEWPORT_3D_GRID_SRGB};
use crate::viewers::rgba_to_render_image;

#[cfg(not(target_arch = "wasm32"))]
static PROCEDURAL_PACK: OnceLock<ResourcePackSource> = OnceLock::new();

#[cfg(not(target_arch = "wasm32"))]
fn builtin_pack() -> &'static ResourcePackSource {
    PROCEDURAL_PACK.get_or_init(ResourcePackSource::builtin_procedural)
}

#[derive(Clone, Copy, Debug)]
pub struct CameraState {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub zoom: f32,
    pub y_slice: i32,
    pub orthographic: bool,
    pub show_grid: bool,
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
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn to_nucleation_camera(self) -> CameraConfig {
        CameraConfig {
            yaw_deg: self.yaw_deg,
            pitch_deg: self.pitch_deg,
            zoom: self.zoom.clamp(0.35, 5.0),
            fov_deg: 42.0,
            target: None,
            projection: if self.orthographic {
                Projection::Orthographic
            } else {
                Projection::Perspective
            },
            background: Some(VIEWPORT_3D_BG_LINEAR),
            sphere_fit: true,
            light_direction: [0.45, 1.0, 0.55],
            directional_intensity: 1.15,
            ambient_light: 0.38,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PaletteStat {
    #[allow(dead_code)]
    pub block_id: String,
    pub display_name: String,
    pub rgb: [u8; 3],
    pub count: usize,
}

impl PaletteStat {
    pub fn swatch_rgba(&self) -> u32 {
        let [r, g, b] = self.rgb;
        ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff
    }
}

#[cfg(not(target_arch = "wasm32"))]
const VIEWPORT_RENDER_W: u32 = 720;
#[cfg(not(target_arch = "wasm32"))]
const VIEWPORT_RENDER_H: u32 = 500;

#[cfg(target_arch = "wasm32")]
const WASM_VIEWPORT_W: u32 = 480;
#[cfg(target_arch = "wasm32")]
const WASM_VIEWPORT_H: u32 = 330;

#[cfg(not(target_arch = "wasm32"))]
fn default_grid_config(min_y: i32) -> GridConfig {
    GridConfig {
        half_extent: 16,
        fit_to_bounds: true,
        margin: 2,
        spacing: 2,
        plane_y: min_y as f32,
        show_axes: true,
        line_rgba: VIEWPORT_3D_GRID_LINEAR,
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
    let pack = builtin_pack();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let meshes = schematic
        .mesh_chunks_parallel(pack, &MeshConfig::default(), 64, threads)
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

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy, Debug)]
struct VoxelCell {
    x: i16,
    y: i16,
    z: i16,
    rgb: [u8; 3],
    /// Bitmask of occupied 6-neighbors: bit0:+X, bit1:-X, bit2:+Y, bit3:-Y, bit4:+Z, bit5:-Z.
    neighbors: u8,
}

/// Decoded Minecraft schematic:
/// - Native: backed by Nucleation's hardware WGPU/Metal `GpuRenderer` and procedural block pack.
/// - WASM: backed by a fast synchronous shaded 3D voxel software rasterizer (zero GPU readback stalls).
pub struct SchematicModel {
    pub schematic: UniversalSchematic,
    pub dims: [i32; 3],
    #[allow(dead_code)]
    pub min_y: i32,
    pub voxel_count: usize,
    pub unique_blocks: usize,
    pub palette_top: Vec<PaletteStat>,
    #[cfg(not(target_arch = "wasm32"))]
    gpu_full: Mutex<Option<GpuRenderer>>,
    #[cfg(not(target_arch = "wasm32"))]
    gpu_sliced: Mutex<Option<(i32, GpuRenderer)>>,
    #[cfg(target_arch = "wasm32")]
    voxels: Vec<VoxelCell>,
    pub thumbnail: Option<Arc<RenderImage>>,
}

impl SchematicModel {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mgr = get_manager();
        let guard = mgr
            .lock()
            .map_err(|_| anyhow!("FormatManager mutex poisoned"))?;
        let schematic = guard
            .read(bytes)
            .map_err(|e| anyhow!("Failed to decode schematic: {e}"))?;
        drop(guard);
        Ok(Self::from_schematic(schematic))
    }

    pub fn from_schematic(schematic: UniversalSchematic) -> Self {
        let cat = catalog();
        let mut counts: HashMap<String, usize> = HashMap::new();
        #[cfg(target_arch = "wasm32")]
        let mut raw_blocks: Vec<(i32, i32, i32, String)> = Vec::new();
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut min_z = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        let mut max_z = i32::MIN;
        let mut voxel_count = 0usize;

        for (pos, state) in schematic.iter_blocks() {
            let name = state.name.as_str();
            if BlockCatalog::is_air(name) {
                continue;
            }
            min_x = min_x.min(pos.x);
            min_y = min_y.min(pos.y);
            min_z = min_z.min(pos.z);
            max_x = max_x.max(pos.x);
            max_y = max_y.max(pos.y);
            max_z = max_z.max(pos.z);
            voxel_count += 1;
            let id = canonical_block_id(name);
            *counts.entry(id.clone()).or_insert(0) += 1;
            #[cfg(target_arch = "wasm32")]
            raw_blocks.push((pos.x, pos.y, pos.z, id));
        }

        let (dims, _ox, origin_y, _oz) = if voxel_count == 0 {
            let (w, h, l) = schematic.get_dimensions();
            ([w.max(0), h.max(0), l.max(0)], 0, 0, 0)
        } else {
            (
                [max_x - min_x + 1, max_y - min_y + 1, max_z - min_z + 1],
                min_x,
                min_y,
                min_z,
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

        #[cfg(not(target_arch = "wasm32"))]
        {
            // Build hardware WGPU/Metal renderer once off-thread so orbiting is instantaneous!
            let mut gpu_full =
                build_gpu_renderer(&schematic, VIEWPORT_RENDER_W, VIEWPORT_RENDER_H, origin_y, true);

            let init_cam = CameraState::perspective(dims[1].saturating_sub(1));
            let thumbnail = gpu_full.as_mut().and_then(|r| {
                let rgba = r.render_frame(&init_cam.to_nucleation_camera()).ok()?;
                rgba_to_render_image(r.width, r.height, rgba)
            });

            Self {
                schematic,
                dims,
                min_y: origin_y,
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
            let occupied: HashSet<(i32, i32, i32)> = raw_blocks
                .iter()
                .map(|&(x, y, z, _)| (x - _ox, y - origin_y, z - _oz))
                .collect();

            let mut voxels = Vec::with_capacity(raw_blocks.len());
            for (x, y, z, id) in &raw_blocks {
                let lx = x - _ox;
                let ly = y - origin_y;
                let lz = z - _oz;
                let mut mask = 0u8;
                if occupied.contains(&(lx + 1, ly, lz)) {
                    mask |= 1 << 0;
                }
                if occupied.contains(&(lx - 1, ly, lz)) {
                    mask |= 1 << 1;
                }
                if occupied.contains(&(lx, ly + 1, lz)) {
                    mask |= 1 << 2;
                }
                if occupied.contains(&(lx, ly - 1, lz)) {
                    mask |= 1 << 3;
                }
                if occupied.contains(&(lx, ly, lz + 1)) {
                    mask |= 1 << 4;
                }
                if occupied.contains(&(lx, ly, lz - 1)) {
                    mask |= 1 << 5;
                }
                let rgb = cat.block_rgb(id);
                voxels.push(VoxelCell {
                    x: lx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    y: ly.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    z: lz.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    rgb,
                    neighbors: mask,
                });
            }

            let mut model = Self {
                schematic,
                dims,
                min_y: origin_y,
                voxel_count,
                unique_blocks,
                palette_top,
                voxels,
                thumbnail: None,
            };
            let init_cam = CameraState::perspective(dims[1].saturating_sub(1));
            let thumb_rgba = model.render_software_rgba(&init_cam, 220, 140);
            model.thumbnail = rgba_to_render_image(220, 140, thumb_rgba);
            model
        }
    }

    pub fn export_schem_bytes(&self) -> Result<Vec<u8>> {
        let mgr = get_manager();
        let guard = mgr
            .lock()
            .map_err(|_| anyhow!("FormatManager mutex poisoned"))?;
        guard
            .write_with_settings("schematic", &self.schematic, None, None)
            .map_err(|e| anyhow!("Failed to export .schem: {e}"))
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
        let ncam = cam.to_nucleation_camera();

        if y_slice >= max_y {
            let mut guard = self.gpu_full.lock().ok()?;
            let renderer = guard.as_mut()?;
            renderer.set_grid(grid_cfg);
            let rgba = renderer.render_frame(&ncam).ok()?;
            return Some((renderer.width, renderer.height, rgba));
        }

        // Render active Y-slice with cached sliced GPU renderer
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

    /// Render a frame using the fast synchronous shaded 3D voxel software rasterizer on WASM.
    #[cfg(target_arch = "wasm32")]
    pub fn render_rgba(&self, cam: &CameraState) -> Option<(u32, u32, Vec<u8>)> {
        let rgba = self.render_software_rgba(cam, WASM_VIEWPORT_W, WASM_VIEWPORT_H);
        Some((WASM_VIEWPORT_W, WASM_VIEWPORT_H, rgba))
    }

    #[cfg(target_arch = "wasm32")]
    fn render_software_rgba(&self, cam: &CameraState, width: u32, height: u32) -> Vec<u8> {
        let w = width as usize;
        let h = height as usize;
        let mut rgba = vec![0u8; w * h * 4];
        let [bg_r, bg_g, bg_b] = VIEWPORT_3D_BG_SRGB;

        // Neutral charcoal studio backdrop with subtle vertical tone
        for y in 0..h {
            let t = y as f32 / h.max(1) as f32;
            let lift = (t * 4.0) as u8;
            let br = bg_r.saturating_add(lift);
            let bg = bg_g.saturating_add(lift);
            let bb = bg_b.saturating_add(lift);
            for x in 0..w {
                let i = (y * w + x) * 4;
                rgba[i] = br;
                rgba[i + 1] = bg;
                rgba[i + 2] = bb;
                rgba[i + 3] = 255;
            }
        }

        if w == 0 || h == 0 {
            return rgba;
        }

        let mut zbuf = vec![f32::NEG_INFINITY; w * h];

        let cx = (self.dims[0].max(1) as f32 - 1.0) * 0.5;
        let cy = (self.dims[1].max(1) as f32 - 1.0) * 0.5;
        let cz = (self.dims[2].max(1) as f32 - 1.0) * 0.5;
        let diag = ((self.dims[0].max(1) as f32).powi(2)
            + (self.dims[1].max(1) as f32).powi(2)
            + (self.dims[2].max(1) as f32).powi(2))
        .sqrt()
        .max(1.0);

        let scale = (w.min(h) as f32 * 0.78 / diag) * cam.zoom.clamp(0.35, 5.0);
        let half_w = w as f32 * 0.5;
        let half_h = h as f32 * 0.5;

        let yaw = cam.yaw_deg.to_radians();
        let pitch = cam.pitch_deg.to_radians();
        let cos_y = yaw.cos();
        let sin_y = yaw.sin();
        let cos_p = pitch.cos();
        let sin_p = pitch.sin();

        let persp_dist = diag * 2.4;
        let project_pt = |rx: f32, ry: f32, rz: f32| -> (f32, f32, f32, f32) {
            let x1 = rx * cos_y - rz * sin_y;
            let z1 = rx * sin_y + rz * cos_y;
            let y2 = ry * cos_p - z1 * sin_p;
            let z2 = ry * sin_p + z1 * cos_p;
            let p_factor = if cam.orthographic {
                1.0
            } else {
                (persp_dist / (persp_dist - z2).max(diag * 0.35)).clamp(0.35, 2.5)
            };
            let sx = half_w + x1 * scale * p_factor;
            let sy = half_h - y2 * scale * p_factor;
            (sx, sy, z2, p_factor)
        };

        // Subtle neutral charcoal ground grid on y = -0.5 when enabled
        if cam.show_grid {
            let [gr, gg, gb] = VIEWPORT_3D_GRID_SRGB;
            let half_ext = ((self.dims[0].max(self.dims[2]) as f32) * 0.5 + 3.0).ceil() as i32;
            let step = if half_ext > 24 { 4 } else { 2 };
            let gy = -0.5 - cy;
            let draw_line = |p0: (f32, f32, f32, f32),
                             p1: (f32, f32, f32, f32),
                             col: [u8; 3],
                             buf: &mut [u8],
                             zb: &mut [f32]| {
                let dx = p1.0 - p0.0;
                let dy = p1.1 - p0.1;
                let steps = dx.abs().max(dy.abs()).ceil().min(1200.0) as i32;
                if steps <= 0 {
                    return;
                }
                for s in 0..=steps {
                    let t = s as f32 / steps as f32;
                    let px_i = (p0.0 + dx * t).round() as i32;
                    let py_i = (p0.1 + dy * t).round() as i32;
                    if px_i < 0 || px_i >= w as i32 || py_i < 0 || py_i >= h as i32 {
                        continue;
                    }
                    let z = p0.2 + (p1.2 - p0.2) * t - 0.15;
                    let idx = py_i as usize * w + px_i as usize;
                    if z > zb[idx] {
                        zb[idx] = z;
                        let o = idx * 4;
                        buf[o] = col[0];
                        buf[o + 1] = col[1];
                        buf[o + 2] = col[2];
                        buf[o + 3] = 255;
                    }
                }
            };
            let ext_f = half_ext as f32;
            let mut k = -half_ext;
            while k <= half_ext {
                let kf = k as f32;
                let col = if k == 0 {
                    [gr.saturating_add(16), gg.saturating_add(16), gb.saturating_add(18)]
                } else {
                    [gr, gg, gb]
                };
                draw_line(
                    project_pt(kf, gy, -ext_f),
                    project_pt(kf, gy, ext_f),
                    col,
                    &mut rgba,
                    &mut zbuf,
                );
                draw_line(
                    project_pt(-ext_f, gy, kf),
                    project_pt(ext_f, gy, kf),
                    col,
                    &mut rgba,
                    &mut zbuf,
                );
                k += step;
            }
        }

        if self.voxels.is_empty() {
            return rgba;
        }

        let stride: i16 = if self.voxels.len() > 260_000 { 2 } else { 1 };
        let y_slice = cam.y_slice.clamp(0, self.dims[1].saturating_sub(1)) as i16;
        let inv_h = 1.0 / (self.dims[1].max(1) as f32);

        for v in &self.voxels {
            if v.y > y_slice {
                continue;
            }
            if v.y < y_slice && v.neighbors == 0x3f {
                continue;
            }
            if stride > 1 && ((v.x & 1) != 0 || (v.y & 1) != 0 || (v.z & 1) != 0) {
                continue;
            }

            let (sx_f, sy_f, z2, p_factor) =
                project_pt(v.x as f32 - cx, v.y as f32 - cy, v.z as f32 - cz);
            let sx = sx_f.round() as i32;
            let sy = sy_f.round() as i32;
            let cube_px = (scale * p_factor * stride as f32 * 1.18).clamp(2.0, 26.0) as i32;
            let half_px = (cube_px / 2).max(1);
            let top_band = (cube_px / 3).max(1);

            if sx + half_px < 0
                || sx - half_px >= w as i32
                || sy + half_px < 0
                || sy - half_px >= h as i32
            {
                continue;
            }

            let neighbor_cnt = v.neighbors.count_ones() as f32;
            let ao = 1.0 - neighbor_cnt * 0.045;
            let height_lift = 0.88 + (v.y as f32 * inv_h) * 0.18;
            let base_shade = (ao * height_lift).clamp(0.55, 1.12);

            let top_mul = (base_shade * 1.12).min(1.22);
            let left_mul = base_shade * 0.90;
            let right_mul = base_shade * 0.72;

            let y_min = (sy - half_px).max(0);
            let y_max = (sy + half_px).min(h as i32 - 1);
            let x_min = (sx - half_px).max(0);
            let x_max = (sx + half_px).min(w as i32 - 1);

            for py in y_min..=y_max {
                let dy = py - sy;
                let row_off = py as usize * w;
                for px_i in x_min..=x_max {
                    let idx = row_off + px_i as usize;
                    let depth = z2 - (dy as f32) * 0.01;
                    if depth <= zbuf[idx] {
                        continue;
                    }
                    zbuf[idx] = depth;

                    let mul = if dy <= -half_px + top_band {
                        top_mul
                    } else if px_i < sx {
                        left_mul
                    } else {
                        right_mul
                    };

                    let out_i = idx * 4;
                    rgba[out_i] = (v.rgb[0] as f32 * mul).clamp(0.0, 255.0) as u8;
                    rgba[out_i + 1] = (v.rgb[1] as f32 * mul).clamp(0.0, 255.0) as u8;
                    rgba[out_i + 2] = (v.rgb[2] as f32 * mul).clamp(0.0, 255.0) as u8;
                    rgba[out_i + 3] = 255;
                }
            }
        }

        rgba
    }

    pub fn render_image(&self, cam: &CameraState) -> Option<Arc<RenderImage>> {
        let (w, h, rgba) = self.render_rgba(cam)?;
        rgba_to_render_image(w, h, rgba)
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
        assert_eq!(model.voxel_count, 64);
        assert_eq!(model.unique_blocks, 2);

        // Export to .schem bytes and re-decode cleanly
        let bytes = model.export_schem_bytes().unwrap();
        let decoded = SchematicModel::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.voxel_count, 64);

        // Verify hardware GPU render produces crisp non-empty RGBA output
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

        // Verify Y-layer slice renders cleanly through GPU renderer
        let mut slice_cam = cam;
        slice_cam.y_slice = 1;
        assert!(decoded.render_rgba(&slice_cam).is_some());
    }
}
