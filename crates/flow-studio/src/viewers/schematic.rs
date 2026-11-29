use anyhow::{Result, anyhow};
use gpui::RenderImage;
use nucleation::UniversalSchematic;
use nucleation::formats::manager::get_manager;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::catalog::{BlockCatalog, catalog};
use crate::viewers::rgba_to_render_image;

#[derive(Clone, Copy, Debug)]
pub struct CameraState {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub y_slice: i32,
}

impl CameraState {
    pub fn isometric(max_y: i32) -> Self {
        Self {
            yaw: std::f32::consts::FRAC_PI_4,
            pitch: 0.58,
            zoom: 1.0,
            y_slice: max_y.max(0),
        }
    }

    pub fn front(max_y: i32) -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.08,
            zoom: 1.0,
            y_slice: max_y.max(0),
        }
    }

    pub fn top_down(max_y: i32) -> Self {
        Self {
            yaw: 0.0,
            pitch: 1.52,
            zoom: 1.0,
            y_slice: max_y.max(0),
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

#[derive(Clone, Copy, Debug)]
struct VoxelCell {
    x: i16,
    y: i16,
    z: i16,
    rgb: [u8; 3],
    /// Bitmask of occupied 6-neighbors: bit0:+X, bit1:-X, bit2:+Y, bit3:-Y, bit4:+Z, bit5:-Z.
    neighbors: u8,
}

/// Decoded Minecraft schematic ready for real-time interactive 3D voxel software rendering.
pub struct SchematicModel {
    pub schematic: UniversalSchematic,
    pub dims: [i32; 3],
    pub voxel_count: usize,
    pub unique_blocks: usize,
    pub palette_top: Vec<PaletteStat>,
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
        let mut raw_blocks: Vec<(i32, i32, i32, String)> = Vec::new();
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut min_z = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        let mut max_z = i32::MIN;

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
            let id = crate::catalog::canonical_block_id(name);
            *counts.entry(id.clone()).or_insert(0) += 1;
            raw_blocks.push((pos.x, pos.y, pos.z, id));
        }

        let (dims, ox, oy, oz) = if raw_blocks.is_empty() {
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

        // Fast occupancy lookup to compute 6-neighbor bitmasks for interior culling
        let occupied: HashSet<(i32, i32, i32)> = raw_blocks
            .iter()
            .map(|&(x, y, z, _)| (x - ox, y - oy, z - oz))
            .collect();

        let mut voxels = Vec::with_capacity(raw_blocks.len());
        for (x, y, z, id) in &raw_blocks {
            let lx = x - ox;
            let ly = y - oy;
            let lz = z - oz;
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

        let voxel_count = voxels.len();
        let mut model = Self {
            schematic,
            dims,
            voxel_count,
            unique_blocks,
            palette_top,
            voxels,
            thumbnail: None,
        };

        let cam = CameraState::isometric(model.dims[1].saturating_sub(1));
        model.thumbnail = model.render_image(&cam, 220, 140, false);
        model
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

    pub fn render_image(
        &self,
        cam: &CameraState,
        width: u32,
        height: u32,
        draft: bool,
    ) -> Option<Arc<RenderImage>> {
        let rgba = self.render_rgba(cam, width, height, draft);
        rgba_to_render_image(width, height, rgba)
    }

    /// Fast, crisp 3D orthographic voxel software rasterizer with directional shading,
    /// subtle depth/AO contrast, Z-buffer occlusion, Y-slice clipping, and adaptive draft LOD.
    pub fn render_rgba(&self, cam: &CameraState, width: u32, height: u32, draft: bool) -> Vec<u8> {
        let w = width as usize;
        let h = height as usize;
        let mut rgba = vec![0u8; w * h * 4];
        // Dark slate studio backdrop with subtle vertical vignette
        for y in 0..h {
            let t = y as f32 / h.max(1) as f32;
            let br = (14.0 + t * 8.0) as u8;
            let bg = (18.0 + t * 10.0) as u8;
            let bb = (26.0 + t * 14.0) as u8;
            for x in 0..w {
                let i = (y * w + x) * 4;
                rgba[i] = br;
                rgba[i + 1] = bg;
                rgba[i + 2] = bb;
                rgba[i + 3] = 255;
            }
        }

        if self.voxels.is_empty() || w == 0 || h == 0 {
            return rgba;
        }

        let mut zbuf = vec![f32::NEG_INFINITY; w * h];

        let cx = (self.dims[0] as f32 - 1.0) * 0.5;
        let cy = (self.dims[1] as f32 - 1.0) * 0.5;
        let cz = (self.dims[2] as f32 - 1.0) * 0.5;
        let diag = ((self.dims[0] as f32).powi(2)
            + (self.dims[1] as f32).powi(2)
            + (self.dims[2] as f32).powi(2))
        .sqrt()
        .max(1.0);

        let scale = (w.min(h) as f32 * 0.80 / diag) * cam.zoom.clamp(0.3, 6.0);
        let half_w = w as f32 * 0.5;
        let half_h = h as f32 * 0.5;

        let cos_y = cam.yaw.cos();
        let sin_y = cam.yaw.sin();
        let cos_p = cam.pitch.cos();
        let sin_p = cam.pitch.sin();

        // Adaptive stride for very large schematics during interactive orbit drag
        let stride: i16 = if (draft && self.voxels.len() > 80_000) || self.voxels.len() > 450_000 {
            2
        } else {
            1
        };

        let y_slice = cam.y_slice.clamp(0, self.dims[1].saturating_sub(1)) as i16;
        let voxel_px = (scale * stride as f32 * 1.15).clamp(1.0, 22.0);
        let half_px = (voxel_px * 0.5).ceil() as i32;
        let top_band = ((voxel_px * 0.34).ceil() as i32).max(1);
        let inv_h = 1.0 / (self.dims[1].max(1) as f32);

        for v in &self.voxels {
            if v.y > y_slice {
                continue;
            }
            // Interior occlusion culling: skip completely hidden voxels below the active Y slice
            if v.y < y_slice && v.neighbors == 0x3f {
                continue;
            }
            if stride > 1 && ((v.x & 1) != 0 || (v.y & 1) != 0 || (v.z & 1) != 0) {
                continue;
            }

            let rx0 = v.x as f32 - cx;
            let ry0 = v.y as f32 - cy;
            let rz0 = v.z as f32 - cz;

            // Rotate around Y (yaw)
            let x1 = rx0 * cos_y - rz0 * sin_y;
            let z1 = rx0 * sin_y + rz0 * cos_y;
            // Rotate around X (pitch)
            let y2 = ry0 * cos_p - z1 * sin_p;
            let z2 = ry0 * sin_p + z1 * cos_p; // larger z2 = closer to viewer

            let sx = (half_w + x1 * scale).round() as i32;
            let sy = (half_h - y2 * scale).round() as i32;

            if sx + half_px < 0
                || sx - half_px >= w as i32
                || sy + half_px < 0
                || sy - half_px >= h as i32
            {
                continue;
            }

            // Subtle ambient occlusion + height gradient so structure reads crisply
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
                    // Slight per-face depth bias makes overlapping cubes interlock cleanly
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_real_schematic_bytes_to_shaded_rgba() {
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

        // Render 160x120 RGBA and verify shaded non-background pixels exist
        let cam = CameraState::isometric(3);
        let rgba = decoded.render_rgba(&cam, 160, 120, false);
        assert_eq!(rgba.len(), 160 * 120 * 4);
        let gold_like = rgba
            .chunks_exact(4)
            .filter(|p| p[0] > 180 && p[1] > 140 && p[2] < 100)
            .count();
        assert!(gold_like > 50, "expected shaded gold voxels, found {gold_like}");

        // Y-slice at 0 hides the gold roof
        let mut slice_cam = cam;
        slice_cam.y_slice = 0;
        let sliced = decoded.render_rgba(&slice_cam, 160, 120, false);
        let gold_sliced = sliced
            .chunks_exact(4)
            .filter(|p| p[0] > 180 && p[1] > 140 && p[2] < 100)
            .count();
        assert_eq!(gold_sliced, 0, "y_slice=0 should hide roof gold blocks");
    }
}
