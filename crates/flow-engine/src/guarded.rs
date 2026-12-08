//! Deadline-, cancellation-, and memory-guarded wrappers for heavy Nucleation operations.
//!
//! All helpers operate purely through Nucleation's public API while slicing work into small
//! bounded units so no single native host call can overrun `RunGuard`'s deadline, ignore
//! cooperative cancellation, or bypass block / host-byte caps.

use crate::error::{FlowError, RunGuard};
use nucleation::blockpedia::ExtendedColorData;
use nucleation::building::{
    BlockPalette, ImageDither, ImageOrientation, PolygonPrism, Shape, MAX_IMAGE_PIXELS,
};
use nucleation::geo::Footprint;
use nucleation::grid::{BiomeRule, Grid2D, MAX_BLUR_RADIUS, MAX_EROSION_ITERATIONS};
use nucleation::sdf::{auto_bounds_with_limits, Field, SampleBounds, VoxelPipeline};
use nucleation::voxelize::{MeshModel, VoxelizeOptions, VoxelizePlan};
use nucleation::{BlockState, Entity, UniversalSchematic};

/// Voxelize an SDF [`VoxelPipeline`] in bounded 3D tiles (or full-height XZ column tiles
/// when `needs_depth` is true) so `RunGuard` deadline, cancellation, and block caps are
/// enforced between every tile while preserving Nucleation's Rayon parallelism and exact
/// deterministic output.
pub(crate) fn voxelize_field_guarded(
    pipe: &VoxelPipeline,
    explicit_bounds: Option<SampleBounds>,
    name: &str,
    needs_depth: bool,
    guard: &RunGuard,
) -> Result<UniversalSchematic, FlowError> {
    guard.check()?;

    let limits = guard.sdf_limits();
    let bounds = match explicit_bounds {
        Some(b) => b,
        None => auto_bounds_with_limits(&pipe.geometry, limits).map_err(FlowError::script)?,
    };

    let precharged_box = guard.max_sdf_sample_volume <= nucleation::sdf::MAX_SDF_SAMPLE_VOLUME;
    guard.check_sdf_volume(bounds.min, bounds.max)?;

    let compiled = pipe.compile().map_err(FlowError::script)?;
    guard.check()?;

    let mut schem = UniversalSchematic::new(name.to_owned());
    let (x0, y0, z0) = (bounds.min[0], bounds.min[1], bounds.min[2]);
    let (x1, y1, z1) = (bounds.max[0], bounds.max[1], bounds.max[2]);
    schem.ensure_bounds((x0, y0, z0), (x1, y1, z1));
    // Keep `UniversalSchematic::ensure_bounds` inside per-tile `apply_to_schematic` calls
    // from replacing our pre-allocated full-bounds region while tiles are still empty.
    schem.default_region.entities.push(Entity::new(
        "__flow_bounds_pin".to_owned(),
        (0.0, 0.0, 0.0),
    ));

    // Align tile strides to 16-block chunks.
    // - Non-depth materials: 64×16×64 tiles (4×4 = 16 XZ chunks -> hits Nucleation's
    //   parallel chunk threshold while keeping each tile ~5–25 ms even on heavy Perlin SDFs).
    //   When remaining budget is tight (< 200 ms), use 32×16×32 tiles for even tighter abort.
    // - Depth-dependent materials (e.g. `Material.islandTerrain()`): full-Y 32×H×32 column
    //   tiles (4 columns -> hits Nucleation's parallel depth-column threshold while preserving
    //   exact `depth_below_surface` from top to bottom).
    let tight_budget = guard
        .remaining_timeout()?
        .is_some_and(|rem| rem.as_millis() <= 250);

    if needs_depth {
        let xz_step = if guard.has_time_or_cancel_limit() { 16 } else { 32 };
        let mut tx = x0;
        while tx <= x1 {
            let tx1 = (tx.saturating_add(xz_step - 1)).min(x1);
            let mut tz = z0;
            while tz <= z1 {
                guard.check()?;
                let tz1 = (tz.saturating_add(xz_step - 1)).min(z1);
                let tile = SampleBounds {
                    min: [tx, y0, tz],
                    max: [tx1, y1, tz1],
                };
                compiled.apply_to_schematic(&mut schem, tile);
                guard.check_blocks(schem.total_blocks().max(0) as usize)?;
                tz = match tz1.checked_add(1) {
                    Some(next) => next,
                    None => break,
                };
            }
            tx = match tx1.checked_add(1) {
                Some(next) => next,
                None => break,
            };
        }
    } else {
        let xz_step = if tight_budget { 32 } else { 64 };
        let y_step = 16;
        let mut ty = y0;
        while ty <= y1 {
            let ty1 = (ty.saturating_add(y_step - 1)).min(y1);
            let mut tx = x0;
            while tx <= x1 {
                let tx1 = (tx.saturating_add(xz_step - 1)).min(x1);
                let mut tz = z0;
                while tz <= z1 {
                    guard.check()?;
                    let tz1 = (tz.saturating_add(xz_step - 1)).min(z1);
                    let tile = SampleBounds {
                        min: [tx, ty, tz],
                        max: [tx1, ty1, tz1],
                    };
                    compiled.apply_to_schematic(&mut schem, tile);
                    guard.check_blocks(schem.total_blocks().max(0) as usize)?;
                    tz = match tz1.checked_add(1) {
                        Some(next) => next,
                        None => break,
                    };
                }
                tx = match tx1.checked_add(1) {
                    Some(next) => next,
                    None => break,
                };
            }
            ty = match ty1.checked_add(1) {
                Some(next) => next,
                None => break,
            };
        }
    }

    schem.default_region.entities.pop();
    guard.check()?;
    guard.check_blocks(schem.total_blocks().max(0) as usize)?;
    if !precharged_box {
        let est = RunGuard::estimate_schematic_bytes(&schem);
        if est > 0 {
            guard.reserve_host_bytes(est)?;
        }
    }
    Ok(schem)
}

/// Sample a [`Field`] into a [`Grid2D`] with per-row deadline & cancellation checks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn grid_from_field_guarded(
    field: &Field,
    min_x: f32,
    min_z: f32,
    width: usize,
    height: usize,
    y: f32,
    step: f32,
    guard: &RunGuard,
) -> Result<Grid2D, FlowError> {
    guard.check_grid_dims(width, height)?;
    if !min_x.is_finite()
        || !min_z.is_finite()
        || !y.is_finite()
        || !step.is_finite()
        || step <= 0.0
    {
        return Err(FlowError::script(
            "Grid2D::from_field requires finite origin/y and positive step",
        ));
    }
    let compiled = field.compile();
    let mut data = vec![0.0f32; width * height];
    for z in 0..height {
        guard.check()?;
        let fz = min_z + (z as f32) * step;
        let row = z * width;
        for x in 0..width {
            if x & 255 == 0 {
                guard.check()?;
            }
            let fx = min_x + (x as f32) * step;
            let v = compiled.eval(fx, y, fz);
            data[row + x] = if v.is_finite() { v } else { 0.0 };
        }
    }
    Grid2D::from_slice(width, height, &data).map_err(FlowError::script)
}

/// Separable box blur matching [`Grid2D::blur`] bit-for-bit with row/col deadline checks.
pub(crate) fn grid_blur_guarded(
    src: &Grid2D,
    radius: u32,
    guard: &RunGuard,
) -> Result<Grid2D, FlowError> {
    guard.check_grid_dims(src.width(), src.height())?;
    let r = radius.min(MAX_BLUR_RADIUS) as usize;
    if r == 0 {
        return Ok(src.clone());
    }
    let w = src.width();
    let h = src.height();
    let data = src.as_slice();
    let mut tmp = vec![0.0f32; data.len()];
    let mut out = vec![0.0f32; data.len()];

    for z in 0..h {
        if z & 3 == 0 {
            guard.check()?;
        }
        let row = z * w;
        for x in 0..w {
            let x0 = x.saturating_sub(r);
            let x1 = (x + r).min(w - 1);
            let mut sum = 0.0f32;
            for ix in x0..=x1 {
                sum += data[row + ix];
            }
            tmp[row + x] = sum / (x1 - x0 + 1) as f32;
        }
    }

    for x in 0..w {
        if x & 3 == 0 {
            guard.check()?;
        }
        for z in 0..h {
            let z0 = z.saturating_sub(r);
            let z1 = (z + r).min(h - 1);
            let mut sum = 0.0f32;
            for iz in z0..=z1 {
                sum += tmp[iz * w + x];
            }
            out[z * w + x] = sum / (z1 - z0 + 1) as f32;
        }
    }

    Grid2D::from_slice(w, h, &out).map_err(FlowError::script)
}

/// 4-neighbour thermal erosion matching [`Grid2D::erode`] bit-for-bit, respecting
/// [`MAX_EROSION_ITERATIONS`] and checking `RunGuard` every 16 rows.
pub(crate) fn grid_erode_guarded(
    src: &Grid2D,
    iterations: u32,
    talus: f32,
    rate: f32,
    guard: &RunGuard,
) -> Result<Grid2D, FlowError> {
    guard.check_grid_dims(src.width(), src.height())?;
    let iters = iterations.min(MAX_EROSION_ITERATIONS);
    let rate = rate.clamp(0.0, 0.5);
    let talus = talus.max(0.0);
    if iters == 0 || rate <= 0.0 || src.width() < 2 || src.height() < 2 {
        return Ok(src.clone());
    }
    let w = src.width();
    let h = src.height();
    let mut cur = src.as_slice().to_vec();
    let mut delta = vec![0.0f32; cur.len()];

    for _ in 0..iters {
        guard.check()?;
        delta.fill(0.0);
        for z in 0..h {
            if z & 15 == 0 {
                guard.check()?;
            }
            for x in 0..w {
                let idx = z * w + x;
                let center = cur[idx];
                let mut diffs = [0.0f32; 4];
                let mut idxs = [0usize; 4];
                let mut count = 0usize;
                let mut max_diff = 0.0f32;
                let mut total_diff = 0.0f32;

                let neighbours = [
                    (x > 0, idx.wrapping_sub(1)),
                    (x + 1 < w, idx + 1),
                    (z > 0, idx.wrapping_sub(w)),
                    (z + 1 < h, idx + w),
                ];
                for (valid, nidx) in neighbours {
                    if !valid {
                        continue;
                    }
                    let d = center - cur[nidx];
                    if d > talus {
                        diffs[count] = d;
                        idxs[count] = nidx;
                        count += 1;
                        total_diff += d;
                        if d > max_diff {
                            max_diff = d;
                        }
                    }
                }

                if count > 0 && total_diff > 0.0 {
                    let move_total = rate * (max_diff - talus);
                    delta[idx] -= move_total;
                    let scale = move_total / total_diff;
                    for k in 0..count {
                        delta[idxs[k]] += diffs[k] * scale;
                    }
                }
            }
        }
        for i in 0..cur.len() {
            cur[i] += delta[i];
        }
    }

    Grid2D::from_slice(w, h, &cur).map_err(FlowError::script)
}

/// Guarded heightmap-to-schematic conversion matching [`Grid2D::to_schematic_heightmap`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn grid_to_heightmap_guarded(
    grid: &Grid2D,
    amplitude: f32,
    base_y: i32,
    water_y: i32,
    surface_block: &str,
    subsurface_block: &str,
    deep_block: &str,
    water_block: &str,
    guard: &RunGuard,
) -> Result<UniversalSchematic, FlowError> {
    if !amplitude.is_finite() || amplitude <= 0.0 {
        return Err(FlowError::script("amplitude must be finite and positive"));
    }
    let cells = guard.check_grid_dims(grid.width(), grid.height())?;
    let est_blocks = cells.saturating_mul((amplitude.max(1.0) as usize / 2).max(1));
    if est_blocks > guard.max_blocks_per_build.saturating_mul(2) {
        guard.check_blocks(est_blocks)?;
    }

    let (_, hi_val) = grid.min_max();
    let max_col = ((hi_val * amplitude).ceil() as i32).max(1);
    let max_y = base_y.saturating_add(max_col).max(water_y);
    let min_y = base_y.min(water_y);
    let est_bytes = RunGuard::estimate_region_storage_bytes(
        (0, min_y, 0),
        (grid.width() as i32 - 1, max_y, grid.height() as i32 - 1),
        est_blocks,
    )
    .ok_or_else(|| guard.trip(FlowError::memory_limit("Heightmap bounds overflow")))?;
    guard.reserve_host_bytes(est_bytes)?;

    let mut schem = UniversalSchematic::new("heightmap".to_owned());
    let region = &mut schem.default_region;
    let surface_id = region.get_or_insert_palette_by_name(surface_block);
    let sub_id = region.get_or_insert_palette_by_name(subsurface_block);
    let deep_id = region.get_or_insert_palette_by_name(deep_block);
    let water_id = if !water_block.is_empty() {
        Some(region.get_or_insert_palette_by_name(water_block))
    } else {
        None
    };

    region.ensure_bounds(
        (0, min_y, 0),
        ((grid.width() as i32) - 1, max_y, (grid.height() as i32) - 1),
    );

    let data = grid.as_slice();
    let w = grid.width();
    let h_dim = grid.height();
    for z in 0..h_dim {
        if z & 7 == 0 {
            guard.check()?;
        }
        let row = z * w;
        for x in 0..w {
            let h = ((data[row + x] * amplitude).floor() as i32).max(1);
            let top_y = base_y + h - 1;
            let sub_start = (top_y - 3).max(base_y);
            for y in base_y..sub_start {
                region.set_block_at_index_unchecked(deep_id, x as i32, y, z as i32);
            }
            for y in sub_start..top_y {
                region.set_block_at_index_unchecked(sub_id, x as i32, y, z as i32);
            }
            if let Some(wid) = water_id {
                if top_y < water_y {
                    region.set_block_at_index_unchecked(sub_id, x as i32, top_y, z as i32);
                    for y in (top_y + 1)..=water_y {
                        region.set_block_at_index_unchecked(wid, x as i32, y, z as i32);
                    }
                } else {
                    region.set_block_at_index_unchecked(surface_id, x as i32, top_y, z as i32);
                }
            } else {
                region.set_block_at_index_unchecked(surface_id, x as i32, top_y, z as i32);
            }
        }
    }

    guard.check_blocks(schem.total_blocks().max(0) as usize)?;
    Ok(schem)
}

/// Guarded biome heightmap-to-schematic conversion matching [`Grid2D::to_schematic_biomes`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn grid_to_biomes_guarded(
    elev: &Grid2D,
    moisture: &Grid2D,
    amplitude: f32,
    base_y: i32,
    water_y: i32,
    water_block: &str,
    rules: &[BiomeRule],
    guard: &RunGuard,
) -> Result<UniversalSchematic, FlowError> {
    if elev.width() != moisture.width() || elev.height() != moisture.height() {
        return Err(FlowError::script(
            "elevation and moisture grids must have matching dimensions",
        ));
    }
    if !amplitude.is_finite() || amplitude <= 0.0 {
        return Err(FlowError::script("amplitude must be finite and positive"));
    }
    if rules.is_empty() {
        return Err(FlowError::script("at least one biome rule is required"));
    }
    let cells = guard.check_grid_dims(elev.width(), elev.height())?;
    let est_blocks = cells.saturating_mul((amplitude.max(1.0) as usize / 2).max(1));
    if est_blocks > guard.max_blocks_per_build.saturating_mul(2) {
        guard.check_blocks(est_blocks)?;
    }

    let (_, hi_val) = elev.min_max();
    let max_col = ((hi_val * amplitude).ceil() as i32).max(1);
    let max_y = base_y.saturating_add(max_col).max(water_y);
    let min_y = base_y.min(water_y);
    let est_bytes = RunGuard::estimate_region_storage_bytes(
        (0, min_y, 0),
        (elev.width() as i32 - 1, max_y, elev.height() as i32 - 1),
        est_blocks,
    )
    .ok_or_else(|| guard.trip(FlowError::memory_limit("Biome heightmap bounds overflow")))?;
    guard.reserve_host_bytes(est_bytes)?;

    let mut schem = UniversalSchematic::new("biomes".to_owned());
    let region = &mut schem.default_region;

    struct PreparedBiome {
        min_e: f32,
        max_e: f32,
        min_m: f32,
        max_m: f32,
        surface_id: usize,
        sub_id: usize,
        deep_id: usize,
        sub_depth: i32,
        underwater_id: usize,
    }

    let prepared: Vec<PreparedBiome> = rules
        .iter()
        .map(|r| {
            let surface_id = region.get_or_insert_palette_by_name(&r.surface);
            let sub_id = region.get_or_insert_palette_by_name(
                r.subsurface.as_deref().unwrap_or("minecraft:dirt"),
            );
            let deep_id = region
                .get_or_insert_palette_by_name(r.deep.as_deref().unwrap_or("minecraft:stone"));
            let underwater_id = region.get_or_insert_palette_by_name(
                r.underwater_floor.as_deref().unwrap_or("minecraft:gravel"),
            );
            PreparedBiome {
                min_e: r.min_elev.unwrap_or(f32::NEG_INFINITY),
                max_e: r.max_elev.unwrap_or(f32::INFINITY),
                min_m: r.min_moist.unwrap_or(f32::NEG_INFINITY),
                max_m: r.max_moist.unwrap_or(f32::INFINITY),
                surface_id,
                sub_id,
                deep_id,
                sub_depth: r.subsurface_depth.unwrap_or(3).max(0),
                underwater_id,
            }
        })
        .collect();

    let water_id = if !water_block.is_empty() {
        Some(region.get_or_insert_palette_by_name(water_block))
    } else {
        None
    };

    region.ensure_bounds(
        (0, min_y, 0),
        ((elev.width() as i32) - 1, max_y, (elev.height() as i32) - 1),
    );

    let fallback = &prepared[prepared.len() - 1];
    let e_data = elev.as_slice();
    let m_data = moisture.as_slice();
    let w = elev.width();
    let h_dim = elev.height();
    for z in 0..h_dim {
        if z & 7 == 0 {
            guard.check()?;
        }
        let row = z * w;
        for x in 0..w {
            let e = e_data[row + x];
            let m = m_data[row + x];
            let biome = prepared
                .iter()
                .find(|b| e >= b.min_e && e <= b.max_e && m >= b.min_m && m <= b.max_m)
                .unwrap_or(fallback);

            let h = ((e * amplitude).floor() as i32).max(1);
            let top_y = base_y + h - 1;
            let sub_start = (top_y - biome.sub_depth).max(base_y);

            for y in base_y..sub_start {
                region.set_block_at_index_unchecked(biome.deep_id, x as i32, y, z as i32);
            }
            for y in sub_start..top_y {
                region.set_block_at_index_unchecked(biome.sub_id, x as i32, y, z as i32);
            }

            if let Some(wid) = water_id {
                if top_y < water_y {
                    region.set_block_at_index_unchecked(
                        biome.underwater_id,
                        x as i32,
                        top_y,
                        z as i32,
                    );
                    for y in (top_y + 1)..=water_y {
                        region.set_block_at_index_unchecked(wid, x as i32, y, z as i32);
                    }
                } else {
                    region.set_block_at_index_unchecked(
                        biome.surface_id,
                        x as i32,
                        top_y,
                        z as i32,
                    );
                }
            } else {
                region.set_block_at_index_unchecked(biome.surface_id, x as i32, top_y, z as i32);
            }
        }
    }

    guard.check_blocks(schem.total_blocks().max(0) as usize)?;
    Ok(schem)
}

/// Guarded RGBA quantization matching [`nucleation::building::quantize_rgba_to_schematic`]
/// bit-for-bit, with pre-allocation memory/block guards and per-row deadline checks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn quantize_rgba_guarded(
    palette: &BlockPalette,
    rgba: &[u8],
    width: usize,
    height: usize,
    orientation: ImageOrientation,
    dither: ImageDither,
    alpha_threshold: u8,
    guard: &RunGuard,
) -> Result<UniversalSchematic, FlowError> {
    guard.check()?;
    if width == 0 || height == 0 {
        return Err(FlowError::script("image dimensions must be non-zero"));
    }
    let pixels = width
        .checked_mul(height)
        .ok_or_else(|| guard.trip(FlowError::memory_limit("Image dimensions overflow")))?;
    if pixels > MAX_IMAGE_PIXELS {
        return Err(guard.trip(FlowError::memory_limit(format!(
            "image pixel count {pixels} exceeds limit {MAX_IMAGE_PIXELS}"
        ))));
    }
    let expected_bytes = pixels
        .checked_mul(4)
        .ok_or_else(|| guard.trip(FlowError::memory_limit("Image byte size overflow")))?;
    if rgba.len() != expected_bytes {
        return Err(FlowError::script(format!(
            "expected {} RGBA bytes for {}x{}, got {}",
            expected_bytes,
            width,
            height,
            rgba.len()
        )));
    }
    if palette.is_empty() {
        return Err(FlowError::script("palette is empty"));
    }
    guard.check_blocks(pixels)?;
    guard.reserve_host_bytes(expected_bytes)?;

    let mut schem = UniversalSchematic::new("image".to_owned());
    let region = &mut schem.default_region;
    let entries: Vec<(ExtendedColorData, usize)> = palette
        .entries()
        .iter()
        .map(|(color, id)| (*color, region.get_or_insert_palette_by_name(id)))
        .collect();

    let (max_x, max_y, max_z) = match orientation {
        ImageOrientation::WallXy => ((width as i32) - 1, (height as i32) - 1, 0),
        ImageOrientation::WallZy => (0, (height as i32) - 1, (width as i32) - 1),
        ImageOrientation::FloorXz => ((width as i32) - 1, 0, (height as i32) - 1),
    };
    region.ensure_bounds((0, 0, 0), (max_x, max_y, max_z));

    let map_coords = |px: usize, py: usize| -> (i32, i32, i32) {
        match orientation {
            ImageOrientation::WallXy => (px as i32, (height - 1 - py) as i32, 0),
            ImageOrientation::WallZy => (0, (height - 1 - py) as i32, px as i32),
            ImageOrientation::FloorXz => (px as i32, 0, py as i32),
        }
    };

    match dither {
        ImageDither::None => {
            for py in 0..height {
                guard.check()?;
                let row = py * width;
                for px in 0..width {
                    if px & 255 == 0 {
                        guard.check()?;
                    }
                    let off = (row + px) * 4;
                    if rgba[off + 3] < alpha_threshold {
                        continue;
                    }
                    let target =
                        ExtendedColorData::from_rgb(rgba[off], rgba[off + 1], rgba[off + 2]);
                    let best = closest_entry(&entries, &target);
                    let (x, y, z) = map_coords(px, py);
                    region.set_block_at_index_unchecked(best.1, x, y, z);
                }
            }
        }
        ImageDither::Bayer4 => {
            const BAYER4: [f32; 16] = [
                0.0 / 16.0,
                8.0 / 16.0,
                2.0 / 16.0,
                10.0 / 16.0,
                12.0 / 16.0,
                4.0 / 16.0,
                14.0 / 16.0,
                6.0 / 16.0,
                3.0 / 16.0,
                11.0 / 16.0,
                1.0 / 16.0,
                9.0 / 16.0,
                15.0 / 16.0,
                7.0 / 16.0,
                13.0 / 16.0,
                5.0 / 16.0,
            ];
            for py in 0..height {
                guard.check()?;
                let row = py * width;
                for px in 0..width {
                    if px & 255 == 0 {
                        guard.check()?;
                    }
                    let off = (row + px) * 4;
                    if rgba[off + 3] < alpha_threshold {
                        continue;
                    }
                    let target =
                        ExtendedColorData::from_rgb(rgba[off], rgba[off + 1], rgba[off + 2]);
                    let (first, second) = two_closest_entries(&entries, &target);
                    let chosen = if let Some((s_idx, s_dist)) = second {
                        let total = first.1 + s_dist;
                        if total > 1e-6 {
                            let weight = first.1 / total;
                            let threshold = BAYER4[((py & 3) << 2) | (px & 3)];
                            if weight > threshold {
                                s_idx
                            } else {
                                first.0
                            }
                        } else {
                            first.0
                        }
                    } else {
                        first.0
                    };
                    let (x, y, z) = map_coords(px, py);
                    region.set_block_at_index_unchecked(chosen, x, y, z);
                }
            }
        }
        ImageDither::FloydSteinberg => {
            let mut cur_err = vec![[0.0f32; 3]; width];
            let mut nxt_err = vec![[0.0f32; 3]; width];

            for py in 0..height {
                guard.check()?;
                let row = py * width;
                for px in 0..width {
                    if px & 255 == 0 {
                        guard.check()?;
                    }
                    let off = (row + px) * 4;
                    if rgba[off + 3] < alpha_threshold {
                        continue;
                    }
                    let r = (rgba[off] as f32 + cur_err[px][0]).clamp(0.0, 255.0);
                    let g = (rgba[off + 1] as f32 + cur_err[px][1]).clamp(0.0, 255.0);
                    let b = (rgba[off + 2] as f32 + cur_err[px][2]).clamp(0.0, 255.0);

                    let target = ExtendedColorData::from_rgb(
                        r.round() as u8,
                        g.round() as u8,
                        b.round() as u8,
                    );
                    let (chosen_color, chosen_idx) = closest_entry(&entries, &target);
                    let (x, y, z) = map_coords(px, py);
                    region.set_block_at_index_unchecked(chosen_idx, x, y, z);

                    let er = r - chosen_color.rgb[0] as f32;
                    let eg = g - chosen_color.rgb[1] as f32;
                    let eb = b - chosen_color.rgb[2] as f32;

                    if px + 1 < width {
                        cur_err[px + 1][0] += er * (7.0 / 16.0);
                        cur_err[px + 1][1] += eg * (7.0 / 16.0);
                        cur_err[px + 1][2] += eb * (7.0 / 16.0);
                    }
                    if py + 1 < height {
                        if px > 0 {
                            nxt_err[px - 1][0] += er * (3.0 / 16.0);
                            nxt_err[px - 1][1] += eg * (3.0 / 16.0);
                            nxt_err[px - 1][2] += eb * (3.0 / 16.0);
                        }
                        nxt_err[px][0] += er * (5.0 / 16.0);
                        nxt_err[px][1] += eg * (5.0 / 16.0);
                        nxt_err[px][2] += eb * (5.0 / 16.0);
                        if px + 1 < width {
                            nxt_err[px + 1][0] += er * (1.0 / 16.0);
                            nxt_err[px + 1][1] += eg * (1.0 / 16.0);
                            nxt_err[px + 1][2] += eb * (1.0 / 16.0);
                        }
                    }
                }
                std::mem::swap(&mut cur_err, &mut nxt_err);
                nxt_err.fill([0.0; 3]);
            }
        }
    }

    guard.check_blocks(schem.total_blocks().max(0) as usize)?;
    Ok(schem)
}

#[inline]
fn closest_entry(
    entries: &[(ExtendedColorData, usize)],
    target: &ExtendedColorData,
) -> (ExtendedColorData, usize) {
    let mut best_dist = f32::INFINITY;
    let mut best = entries[0];
    for &(color, idx) in entries {
        let d = color.distance_oklab(target);
        if d < best_dist {
            best_dist = d;
            best = (color, idx);
        }
    }
    best
}

#[inline]
fn two_closest_entries(
    entries: &[(ExtendedColorData, usize)],
    target: &ExtendedColorData,
) -> ((usize, f32), Option<(usize, f32)>) {
    let mut first = (entries[0].1, f32::INFINITY);
    let mut second: Option<(usize, f32)> = None;
    for &(color, idx) in entries {
        let d = color.distance_oklab(target);
        if d < first.1 {
            if first.1.is_finite() {
                second = Some(first);
            }
            first = (idx, d);
        } else if second.is_none_or(|(_, sd)| d < sd) {
            second = Some((idx, d));
        }
    }
    (first, second)
}

/// Guarded footprint extrusion matching [`nucleation::geo::extrude_footprints`] with
/// bounding-box pre-checks, host-byte accounting, block caps, and deadline/cancel checks.
pub(crate) fn extrude_footprints_guarded(
    name: &str,
    footprints: &[Footprint],
    base_block: Option<&str>,
    guard: &RunGuard,
) -> Result<UniversalSchematic, FlowError> {
    guard.check()?;

    let (mut lo_x, mut lo_y, mut lo_z) = (i32::MAX, i32::MAX, i32::MAX);
    let (mut hi_x, mut hi_y, mut hi_z) = (i32::MIN, i32::MIN, i32::MIN);
    let mut any_pt = false;
    for f in footprints {
        for &(x, z) in &f.polygon {
            if !x.is_finite() || !z.is_finite() {
                return Err(FlowError::script(
                    "footprint polygon contains non-finite coordinates",
                ));
            }
            any_pt = true;
            lo_x = lo_x.min(x.floor() as i32);
            hi_x = hi_x.max(x.ceil() as i32);
            lo_z = lo_z.min(z.floor() as i32);
            hi_z = hi_z.max(z.ceil() as i32);
        }
        if f.polygon.len() >= 3 {
            lo_y = lo_y.min(f.y_min);
            hi_y = hi_y.max(f.y_max);
        }
    }
    let base = base_block.filter(|b| !b.is_empty());
    if any_pt {
        if base.is_some() {
            lo_y = lo_y.min(0);
            hi_y = hi_y.max(0);
        }
        if lo_y <= hi_y {
            let est_bytes =
                RunGuard::estimate_region_storage_bytes((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z), 0)
                    .ok_or_else(|| {
                        guard.trip(FlowError::memory_limit("Footprint bounding box overflow"))
                    })?;
            guard.reserve_host_bytes(est_bytes)?;
        }
    }

    let mut s = UniversalSchematic::new(name.to_owned());
    let mut written = 0usize;

    if let Some(base_id) = base
        && any_pt
    {
        let dx = (hi_x as i64 - lo_x as i64 + 1).max(0) as u128;
        let dz = (hi_z as i64 - lo_z as i64 + 1).max(0) as u128;
        let area = dx.saturating_mul(dz);
        if area > guard.max_blocks_per_build as u128 {
            return Err(guard.trip(FlowError::memory_limit(format!(
                "Footprint base slab ({area} blocks) exceeds max_blocks_per_build ({})",
                guard.max_blocks_per_build
            ))));
        }
        let bs = BlockState::new(base_id);
        for x in lo_x..=hi_x {
            guard.check()?;
            for z in lo_z..=hi_z {
                s.set_block(x, 0, z, &bs);
                written += 1;
                if written & 4095 == 0 {
                    guard.check_blocks(s.total_blocks().max(0) as usize)?;
                }
            }
        }
    }

    let mut order: Vec<usize> = (0..footprints.len()).collect();
    order.sort_by_key(|&i| footprints[i].y_max);
    for &i in &order {
        guard.check()?;
        let f = &footprints[i];
        if f.polygon.len() < 3 {
            continue;
        }
        let bs = BlockState::new(f.block.as_str());
        let prism = PolygonPrism::new(f.polygon.clone(), f.y_min, f.y_max);
        let (min_x, min_y, min_z, max_x, max_y, max_z) = prism.bounds();
        let dx = (max_x as i64 - min_x as i64 + 1).max(0) as u128;
        let dy = (max_y as i64 - min_y as i64 + 1).max(0) as u128;
        let dz = (max_z as i64 - min_z as i64 + 1).max(0) as u128;
        let bbox_vol = dx.saturating_mul(dy).saturating_mul(dz);
        if bbox_vol > (guard.max_blocks_per_build as u128).saturating_mul(16).max(65_536) {
            return Err(guard.trip(FlowError::memory_limit(format!(
                "Footprint prism volume ({bbox_vol}) exceeds limit for max_blocks_per_build ({})",
                guard.max_blocks_per_build
            ))));
        }
        let mut scans = 0usize;
        for y in min_y..=max_y {
            guard.check()?;
            for x in min_x..=max_x {
                for z in min_z..=max_z {
                    scans += 1;
                    if scans & 4095 == 0 {
                        guard.check()?;
                    }
                    if prism.contains(x, y, z) {
                        s.set_block(x, y, z, &bs);
                        written += 1;
                        if written & 1023 == 0 {
                            guard.check_blocks(s.total_blocks().max(0) as usize)?;
                        }
                    }
                }
            }
        }
        guard.check_blocks(s.total_blocks().max(0) as usize)?;
    }

    guard.check_blocks(s.total_blocks().max(0) as usize)?;
    Ok(s)
}

/// Guarded mesh voxelization enforcing `plan.volume`, host memory bytes, and wall-clock /
/// cancellation limits even if Nucleation's inner voxelizer runs past the deadline.
pub(crate) fn voxelize_model_guarded(
    model: MeshModel,
    opts: &VoxelizeOptions,
    pal: std::sync::Arc<BlockPalette>,
    name: &str,
    guard: &RunGuard,
) -> Result<(UniversalSchematic, VoxelizePlan), FlowError> {
    guard.check()?;
    let plan = model.voxelize_plan(opts).map_err(FlowError::script)?;
    let vol = usize::try_from(plan.volume).unwrap_or(usize::MAX);
    guard.check_blocks(vol)?;
    guard.reserve_host_bytes(vol.saturating_mul(4))?;

    #[cfg(not(target_arch = "wasm32"))]
    let schem = if guard.has_time_or_cancel_limit() {
        use std::sync::mpsc;
        use std::time::Duration;

        let opts_owned = opts.clone();
        let name_owned = name.to_owned();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = model.voxelize_with_options(&opts_owned, &pal, &name_owned);
            let _ = tx.send(res);
        });
        loop {
            guard.check()?;
            let poll = guard
                .remaining_timeout()?
                .map(|rem| rem.min(Duration::from_millis(10)))
                .unwrap_or(Duration::from_millis(10));
            match rx.recv_timeout(poll) {
                Ok(res) => break res.map_err(FlowError::script)?,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(FlowError::script("mesh voxelizer worker terminated unexpectedly"));
                }
            }
        }
    } else {
        model
            .voxelize_with_options(opts, &pal, name)
            .map_err(FlowError::script)?
    };

    #[cfg(target_arch = "wasm32")]
    let schem = model
        .voxelize_with_options(opts, &pal, name)
        .map_err(FlowError::script)?;

    guard.check()?;
    guard.check_blocks(schem.total_blocks().max(0) as usize)?;
    Ok((schem, plan))
}
