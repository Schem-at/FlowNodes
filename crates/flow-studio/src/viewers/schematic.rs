use anyhow::{Result, anyhow};
use gpui::RenderImage;
use nucleation::UniversalSchematic;
use nucleation::formats::manager::get_manager;
use nucleation::meshing::{MeshConfig, ResourcePackSource};
use nucleation::rendering::{CameraConfig, GpuRenderer, GridConfig, Projection};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::catalog::{BlockCatalog, canonical_block_id, catalog};
use crate::theme::{VIEWPORT_3D_BG_LINEAR, VIEWPORT_3D_GRID_LINEAR};
use crate::viewers::rgba_to_render_image;

static PROCEDURAL_PACK: OnceLock<ResourcePackSource> = OnceLock::new();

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

const VIEWPORT_RENDER_W: u32 = 720;
const VIEWPORT_RENDER_H: u32 = 500;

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

/// Decoded Minecraft schematic backed directly by Nucleation's hardware WGPU/Metal `GpuRenderer`
/// and built-in procedural Minecraft block resource pack.
pub struct SchematicModel {
    pub schematic: UniversalSchematic,
    pub dims: [i32; 3],
    pub min_y: i32,
    pub voxel_count: usize,
    pub unique_blocks: usize,
    pub palette_top: Vec<PaletteStat>,
    gpu_full: Mutex<Option<GpuRenderer>>,
    gpu_sliced: Mutex<Option<(i32, GpuRenderer)>>,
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
            *counts.entry(id).or_insert(0) += 1;
        }

        let (dims, origin_y) = if voxel_count == 0 {
            let (w, h, l) = schematic.get_dimensions();
            ([w.max(0), h.max(0), l.max(0)], 0)
        } else {
            (
                [max_x - min_x + 1, max_y - min_y + 1, max_z - min_z + 1],
                min_y,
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
        palette_top.sort_by(|a, b| b.count.cmp(&a.count));
        palette_top.truncate(12);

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

    pub fn export_schem_bytes(&self) -> Result<Vec<u8>> {
        let mgr = get_manager();
        let guard = mgr
            .lock()
            .map_err(|_| anyhow!("FormatManager mutex poisoned"))?;
        guard
            .write_with_settings("schematic", &self.schematic, None, None)
            .map_err(|e| anyhow!("Failed to export .schem: {e}"))
    }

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

    /// Render a frame using Nucleation's real Metal/WGPU `GpuRenderer` (handles full model and Y-slices).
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

    pub fn render_image(&self, cam: &CameraState) -> Option<Arc<RenderImage>> {
        let (w, h, rgba) = self.render_rgba(cam)?;
        rgba_to_render_image(w, h, rgba)
    }
}

#[cfg(test)]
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
            .chunks_exact(4)
            .filter(|p| p[0] > 40 || p[1] > 45 || p[2] > 55)
            .count();
        assert!(non_bg > 500, "expected shaded 3D model pixels, found {non_bg}");

        // Verify Y-layer slice renders cleanly through GPU renderer
        let mut slice_cam = cam;
        slice_cam.y_slice = 1;
        assert!(decoded.render_rgba(&slice_cam).is_some());
    }
}
