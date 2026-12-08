//! Native Rust fast-path for all 22 visual preset nodes (`shape-*`, `field-*`, `mat-*`,
//! `grid-*`, `build-*`, `math-op`).
//!
//! When a `code` node carries a known `presetId` AND its `code` matches the canonical
//! preset template (ignoring whitespace), execution bypasses QuickJS-NG completely and
//! runs directly on Nucleation's Rust structs with zero interpreter overhead.
//!
//! If the user edits even one token of the node's source code, the code-match check
//! returns `None` and the node seamlessly executes in QuickJS-NG instead.

use crate::doc::FlowNode;
use crate::error::{FlowError, RunGuard};
use crate::export::preset_to_palette;
use crate::guarded::{
    grid_blur_guarded, grid_erode_guarded, grid_from_field_guarded, grid_to_biomes_guarded,
    voxelize_field_guarded,
};
use crate::value::{normalize_block_id, FlowValue, RgbaImage};
use indexmap::IndexMap;
use nucleation::blockpedia::ExtendedColorData;
use nucleation::building::{GradientStop, InterpolationSpace};
use nucleation::grid::{BiomeRule, Grid2D, GridColormap};
use nucleation::sdf::{Channel, Field, Material, VoxelPipeline};
use nucleation::{BlockState, UniversalSchematic};
use std::sync::Arc;

/// Attempt to execute a `code` node directly in native Rust if it is an unmodified visual preset.
///
/// Matches either by explicit `presetId` or by canonical `function generate(...)` body (ignoring
/// `type Inputs/Outputs` default-value annotations). If the user adds comments/helpers or edits any
/// token inside `generate`, returns `Ok(None)` so it transparently runs in QuickJS-NG instead.
pub fn try_execute_native_preset(
    node: &FlowNode,
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<Option<IndexMap<String, FlowValue>>, FlowError> {
    guard.check()?;
    let code = node
        .data_str("code")
        .or_else(|| node.data_str("script"))
        .unwrap_or("");
    let Some(gen_idx) = code.find("function generate(") else {
        return Ok(None);
    };
    let preamble = code[..gen_idx].trim();
    // Bail out to QuickJS-NG if user added comments or custom top-level statements before `function generate`
    if preamble.contains("//") || preamble.contains("/*") {
        return Ok(None);
    }
    for line in preamble.lines() {
        let t = line.trim();
        if !t.is_empty() && !t.starts_with("type Inputs") && !t.starts_with("type Outputs") {
            return Ok(None);
        }
    }
    let fn_body = &code[gen_idx..];

    let preset_id = if let Some(pid) = node
        .data_str("presetId")
        .or_else(|| node.data_str("templateId"))
    {
        let Some(expected) = canonical_preset_body(pid) else {
            return Ok(None);
        };
        if !code_matches_canonical(fn_body, expected) {
            return Ok(None);
        }
        pid
    } else {
        let Some(pid) = ALL_PRESET_IDS
            .iter()
            .copied()
            .find(|&pid| canonical_preset_body(pid).is_some_and(|exp| code_matches_canonical(fn_body, exp)))
        else {
            return Ok(None);
        };
        pid
    };

    let out = match preset_id {
        "shape-sphere" => exec_shape_sphere(inputs).map_err(FlowError::script)?,
        "shape-box" => exec_shape_box(inputs).map_err(FlowError::script)?,
        "shape-cylinder" => exec_shape_cylinder(inputs).map_err(FlowError::script)?,
        "shape-torus" => exec_shape_torus(inputs).map_err(FlowError::script)?,
        "field-transform" => exec_field_transform(inputs).map_err(FlowError::script)?,
        "field-boolean" => exec_field_boolean(inputs).map_err(FlowError::script)?,
        "field-shell" => exec_field_shell(inputs).map_err(FlowError::script)?,
        "field-displace" => exec_field_displace(inputs).map_err(FlowError::script)?,
        "field-voxelize" => exec_field_voxelize(inputs, guard)?,
        "mat-solid" => exec_mat_solid(inputs).map_err(FlowError::script)?,
        "mat-weighted" => exec_mat_weighted(inputs).map_err(FlowError::script)?,
        "mat-gradient" => exec_mat_gradient(inputs).map_err(FlowError::script)?,
        "grid-noise" => exec_grid_noise(inputs, guard)?,
        "grid-landform" => exec_grid_landform(inputs, guard)?,
        "grid-erode" => exec_grid_erode(inputs, guard)?,
        "grid-filter" => exec_grid_filter(inputs, guard)?,
        "grid-combine" => exec_grid_combine(inputs, guard)?,
        "grid-to-terrain" => exec_grid_to_terrain(inputs, guard)?,
        "build-paste" => exec_build_paste(inputs, guard)?,
        "build-transform" => exec_build_transform(inputs, guard)?,
        "build-replace" => exec_build_replace(inputs, guard)?,
        "math-op" => exec_math_op(inputs).map_err(FlowError::script)?,
        _ => return Ok(None),
    };
    guard.check()?;
    Ok(Some(out))
}

fn code_matches_canonical(actual: &str, canonical: &str) -> bool {
    let mut a = actual.chars().filter(|c| !c.is_whitespace());
    let mut b = canonical.chars().filter(|c| !c.is_whitespace());
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if x == y => continue,
            _ => return false,
        }
    }
}

fn get_f64(inputs: &IndexMap<String, FlowValue>, key: &str, default: f64) -> f64 {
    inputs
        .get(key)
        .and_then(FlowValue::as_f64)
        .filter(|n| n.is_finite())
        .unwrap_or(default)
}

fn get_str<'a>(inputs: &'a IndexMap<String, FlowValue>, key: &str, default: &'a str) -> &'a str {
    inputs
        .get(key)
        .and_then(FlowValue::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
}

fn get_bool(inputs: &IndexMap<String, FlowValue>, key: &str, default: bool) -> bool {
    inputs
        .get(key)
        .and_then(FlowValue::as_bool)
        .unwrap_or(default)
}

fn single(key: &str, val: FlowValue) -> IndexMap<String, FlowValue> {
    let mut m = IndexMap::with_capacity(1);
    m.insert(key.to_owned(), val);
    m
}

fn parse_hex_rgb(hex: &str) -> [u8; 3] {
    let s = hex.trim().trim_start_matches('#');
    if s.len() >= 6 {
        let r = u8::from_str_radix(&s[0..2], 16).unwrap_or(255);
        let g = u8::from_str_radix(&s[2..4], 16).unwrap_or(255);
        let b = u8::from_str_radix(&s[4..6], 16).unwrap_or(255);
        [r, g, b]
    } else {
        [255, 255, 255]
    }
}

// ── Shapes & SDF ────────────────────────────────────────────────────────────

fn exec_shape_sphere(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let r = get_f64(inputs, "radius", 12.0).max(1.0) as f32;
    let f = Field::sphere(r).map_err(|e| e.to_string())?;
    Ok(single("field", FlowValue::Field(Arc::new(f))))
}

fn exec_shape_box(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let hx = (get_f64(inputs, "width", 16.0).max(1.0) / 2.0) as f32;
    let hy = (get_f64(inputs, "height", 16.0).max(1.0) / 2.0) as f32;
    let hz = (get_f64(inputs, "depth", 16.0).max(1.0) / 2.0) as f32;
    let round = get_f64(inputs, "round", 0.0).max(0.0) as f32;
    let f = Field::box_shape([hx, hy, hz], round).map_err(|e| e.to_string())?;
    Ok(single("field", FlowValue::Field(Arc::new(f))))
}

fn exec_shape_cylinder(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let r = get_f64(inputs, "radius", 8.0).max(1.0) as f32;
    let hh = (get_f64(inputs, "height", 20.0).max(1.0) / 2.0) as f32;
    let f = Field::capped_cylinder(r, hh).map_err(|e| e.to_string())?;
    Ok(single("field", FlowValue::Field(Arc::new(f))))
}

fn exec_shape_torus(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let maj = get_f64(inputs, "major_r", 12.0).max(2.0) as f32;
    let min = get_f64(inputs, "minor_r", 4.0).max(1.0) as f32;
    let f = Field::torus(maj, min).map_err(|e| e.to_string())?;
    Ok(single("field", FlowValue::Field(Arc::new(f))))
}

fn exec_field_transform(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let mut f = inputs
        .get("field")
        .and_then(FlowValue::as_field)
        .ok_or_else(|| "field-transform requires a Field input".to_owned())?
        .as_ref()
        .clone();
    let x = get_f64(inputs, "x", 0.0) as f32;
    let y = get_f64(inputs, "y", 0.0) as f32;
    let z = get_f64(inputs, "z", 0.0) as f32;
    let rot_x = get_f64(inputs, "rot_x", 0.0);
    let rot_y = get_f64(inputs, "rot_y", 0.0);
    let scale = get_f64(inputs, "scale", 1.0);

    // `Field::rotate` takes degrees; match the preset JS identically.
    if scale != 1.0 && scale > 0.0 {
        f = f.scale(scale as f32).map_err(|e| e.to_string())?;
    }
    if rot_x != 0.0 || rot_y != 0.0 {
        f = f
            .rotate([rot_x as f32, rot_y as f32, 0.0])
            .map_err(|e| e.to_string())?;
    }
    if x != 0.0 || y != 0.0 || z != 0.0 {
        f = f.translate([x, y, z]).map_err(|e| e.to_string())?;
    }
    Ok(single("field", FlowValue::Field(Arc::new(f))))
}

fn exec_field_boolean(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let a = inputs
        .get("a")
        .and_then(FlowValue::as_field)
        .ok_or_else(|| "field-boolean requires Field input 'a'".to_owned())?;
    let b = inputs
        .get("b")
        .and_then(FlowValue::as_field)
        .ok_or_else(|| "field-boolean requires Field input 'b'".to_owned())?;
    let op = get_str(inputs, "op", "smooth_union");
    let blend = get_f64(inputs, "blend", 3.0).max(0.1) as f32;
    let f = match op {
        "union" => a.union(b),
        "subtract" => a.subtract(b),
        "intersect" => a.intersect(b),
        _ => a.smooth_union(b, blend).map_err(|e| e.to_string())?,
    };
    Ok(single("field", FlowValue::Field(Arc::new(f))))
}

fn exec_field_shell(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let field = inputs
        .get("field")
        .and_then(FlowValue::as_field)
        .ok_or_else(|| "field-shell requires a Field input".to_owned())?;
    let thickness = get_f64(inputs, "thickness", 2.0).max(0.5) as f32;
    let f = field.shell(thickness).map_err(|e| e.to_string())?;
    Ok(single("field", FlowValue::Field(Arc::new(f))))
}

fn exec_field_displace(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let field = inputs
        .get("field")
        .and_then(FlowValue::as_field)
        .ok_or_else(|| "field-displace requires a Field input".to_owned())?;
    let strength = get_f64(inputs, "strength", 3.0) as f32;
    if strength <= 0.0 {
        return Ok(single("field", FlowValue::Field(Arc::clone(field))));
    }
    let scale = get_f64(inputs, "scale", 0.08).max(0.01) as f32;
    let seed = get_f64(inputs, "seed", 42.0).round() as i32;
    let noise = Field::perlin_fbm3(scale, seed, 3).map_err(|e| e.to_string())?;
    let f = field.displace(&noise, strength).map_err(|e| e.to_string())?;
    Ok(single("field", FlowValue::Field(Arc::new(f))))
}

fn exec_field_voxelize(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    guard.check()?;
    let field = inputs
        .get("field")
        .and_then(FlowValue::as_field)
        .ok_or_else(|| FlowError::script("field-voxelize requires a Field input"))?;
    let mat = if let Some(m) = inputs.get("material").and_then(FlowValue::as_material) {
        m.as_ref().clone()
    } else {
        let block = normalize_block_id(get_str(inputs, "block", "minecraft:stone_bricks"));
        Material::solid(block)
    };
    let pipe = VoxelPipeline::new(field.as_ref().clone(), mat);
    let schem = voxelize_field_guarded(&pipe, None, "Shape", false, guard)?;
    let blocks = schem.total_blocks().max(0) as usize;
    let mut out = IndexMap::with_capacity(2);
    out.insert("schematic".to_owned(), FlowValue::Schematic(Arc::new(schem)));
    out.insert("blocks".to_owned(), FlowValue::Number(blocks as f64));
    Ok(out)
}

// ── Materials ───────────────────────────────────────────────────────────────

fn exec_mat_solid(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let block = normalize_block_id(get_str(inputs, "block", "minecraft:quartz_block"));
    Ok(single("material", FlowValue::Material(Arc::new(Material::solid(block)))))
}

fn exec_mat_weighted(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let primary = normalize_block_id(get_str(inputs, "primary", "minecraft:stone_bricks"));
    let secondary = normalize_block_id(get_str(inputs, "secondary", "minecraft:mossy_stone_bricks"));
    let accent = normalize_block_id(get_str(inputs, "accent", "minecraft:cracked_stone_bricks"));
    let m = get_f64(inputs, "mix", 0.35).clamp(0.0, 1.0) as f32;
    let seed = get_f64(inputs, "seed", 17.0).round() as i32;
    let entries = vec![
        (BlockState::from_block_string(&primary).unwrap_or_else(|_| BlockState::new(primary)), 1.0 - m),
        (BlockState::from_block_string(&secondary).unwrap_or_else(|_| BlockState::new(secondary)), m * 0.65),
        (BlockState::from_block_string(&accent).unwrap_or_else(|_| BlockState::new(accent)), m * 0.35),
    ];
    let mat = Material::weighted(entries, seed).map_err(|e| e.to_string())?;
    Ok(single("material", FlowValue::Material(Arc::new(mat))))
}

fn exec_mat_gradient(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let color_a = parse_hex_rgb(get_str(inputs, "color_a", "#38bdf8"));
    let color_b = parse_hex_rgb(get_str(inputs, "color_b", "#1e3a8a"));
    let family = get_str(inputs, "family", "concrete");
    let axis = get_str(inputs, "axis", "y");
    let s = get_f64(inputs, "span", 18.0).max(2.0) as f32;
    let dither = get_bool(inputs, "dither", true);

    let mut pal = preset_to_palette(family);
    if dither {
        pal = pal.dithered();
    }
    let chan = match axis.to_lowercase().as_str() {
        "x" => Channel::WorldX,
        "z" => Channel::WorldZ,
        _ => Channel::WorldY,
    };
    let stops = vec![
        GradientStop {
            position: 0.0,
            color: ExtendedColorData::from_rgb(color_a[0], color_a[1], color_a[2]),
        },
        GradientStop {
            position: 1.0,
            color: ExtendedColorData::from_rgb(color_b[0], color_b[1], color_b[2]),
        },
    ];
    let mat = Material::channel_gradient(
        chan,
        stops,
        -s,
        s,
        Arc::new(pal),
        InterpolationSpace::Oklab,
    )
    .map_err(|e| e.to_string())?;
    Ok(single("material", FlowValue::Material(Arc::new(mat))))
}

// ── Terrain & Grids ─────────────────────────────────────────────────────────

fn exec_grid_noise(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    let s = get_f64(inputs, "size", 64.0).round().max(16.0) as usize;
    let scale = get_f64(inputs, "scale", 0.045).max(0.005) as f32;
    let octaves = get_f64(inputs, "octaves", 4.0).round().max(1.0) as u32;
    let seed = get_f64(inputs, "seed", 42.0).round() as i32;
    let f = Field::perlin_fbm2(scale, seed, octaves).map_err(|e| FlowError::script(e.to_string()))?;
    let grid = grid_from_field_guarded(&f, 0.0, 0.0, s, s, 0.0, 1.0, guard)?.normalize();
    guard.check()?;
    Ok(single("grid", FlowValue::Grid(Arc::new(grid))))
}

fn exec_grid_landform(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    let src = inputs
        .get("grid")
        .and_then(FlowValue::as_grid)
        .ok_or_else(|| FlowError::script("grid-landform requires a Grid2D input"))?;
    let shape = get_str(inputs, "shape", "island");
    let k = get_f64(inputs, "strength", 0.85).clamp(0.0, 1.0);
    let w = src.width();
    let h = src.height();
    guard.check_grid_dims(w, h)?;
    let slice = src.as_slice();
    let hx = ((w.saturating_sub(1)) as f64) / 2.0;
    let hz = ((h.saturating_sub(1)) as f64) / 2.0;
    let mut vals = vec![0.0f32; w * h];

    let compute_row = |z: usize, row: &mut [f32]| {
        let nz = if hz == 0.0 { 0.0 } else { (z as f64 - hz) / hz };
        let base = z * w;
        for (x, cell) in row.iter_mut().enumerate() {
            let nx = if hx == 0.0 { 0.0 } else { (x as f64 - hx) / hx };
            let r = nx.hypot(nz);
            let v = slice[base + x] as f64;
            let s = match shape {
                "island" => (v * (1.15 - r * 0.9)).max(0.0),
                "volcano" => {
                    let cone = (1.0 - r * 0.95).max(0.0);
                    let crater = if r < 0.28 { (0.28 - r) * 2.1 } else { 0.0 };
                    (cone * 0.85 + v * 0.25 - crater).clamp(0.0, 1.0)
                }
                "canyon" => {
                    let ridge = (nx * 2.2 + v * 1.4).sin().abs();
                    (0.22 + ridge * 0.65 + v * 0.2).clamp(0.0, 1.0)
                }
                _ => (v * 0.78 + (1.0 - r * 0.65).max(0.0) * 0.34).clamp(0.0, 1.0),
            };
            *cell = (v * (1.0 - k) + s * k) as f32;
        }
    };

    #[cfg(feature = "parallel")]
    {
        if w * h >= 16_384 {
            use rayon::prelude::*;
            vals.par_chunks_mut(w)
                .enumerate()
                .try_for_each(|(z, row)| -> Result<(), FlowError> {
                    if z & 15 == 0 {
                        guard.check()?;
                    }
                    compute_row(z, row);
                    Ok(())
                })?;
        } else {
            for (z, row) in vals.chunks_mut(w).enumerate() {
                if z & 15 == 0 {
                    guard.check()?;
                }
                compute_row(z, row);
            }
        }
    }
    #[cfg(not(feature = "parallel"))]
    {
        for (z, row) in vals.chunks_mut(w).enumerate() {
            if z & 15 == 0 {
                guard.check()?;
            }
            compute_row(z, row);
        }
    }

    let out = Grid2D::from_slice(w, h, &vals)
        .map_err(FlowError::script)?
        .normalize();
    Ok(single("grid", FlowValue::Grid(Arc::new(out))))
}

fn exec_grid_erode(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    let src = inputs
        .get("grid")
        .and_then(FlowValue::as_grid)
        .ok_or_else(|| FlowError::script("grid-erode requires a Grid2D input"))?;
    let iters = get_f64(inputs, "iterations", 18.0).round().max(0.0) as u32;
    if iters == 0 {
        return Ok(single("grid", FlowValue::Grid(Arc::clone(src))));
    }
    let talus = get_f64(inputs, "talus", 0.03) as f32;
    let rate = get_f64(inputs, "rate", 0.25) as f32;
    let g = grid_erode_guarded(src, iters, talus, rate, guard)?;
    guard.check()?;
    Ok(single("grid", FlowValue::Grid(Arc::new(g.normalize()))))
}

fn exec_grid_filter(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    let src = inputs
        .get("grid")
        .and_then(FlowValue::as_grid)
        .ok_or_else(|| FlowError::script("grid-filter requires a Grid2D input"))?;
    let blur = get_f64(inputs, "blur", 0.0).round().max(0.0) as u32;
    let terrace = get_f64(inputs, "terrace_steps", 0.0).round().max(0.0) as u32;
    let mut g = if blur > 0 {
        grid_blur_guarded(src, blur, guard)?
    } else {
        guard.check_grid_dims(src.width(), src.height())?;
        src.as_ref().clone()
    };
    if terrace > 1 {
        guard.check()?;
        g = g.terrace(terrace);
    }
    Ok(single("grid", FlowValue::Grid(Arc::new(g.normalize()))))
}

fn exec_grid_combine(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    let a = inputs
        .get("a")
        .and_then(FlowValue::as_grid)
        .ok_or_else(|| FlowError::script("grid-combine requires Grid2D input 'a'"))?;
    let b = inputs
        .get("b")
        .and_then(FlowValue::as_grid)
        .ok_or_else(|| FlowError::script("grid-combine requires Grid2D input 'b'"))?;
    guard.check_grid_dims(a.width(), a.height())?;
    let op = get_str(inputs, "op", "lerp");
    let factor = get_f64(inputs, "factor", 0.5) as f32;
    let g = match op {
        "add" => a.add_grid(b),
        "sub" => a.sub_grid(b),
        "mul" => a.mul_grid(b),
        "min" => a.min_grid(b),
        "max" => a.max_grid(b),
        _ => a.lerp_grid(b, factor),
    }
    .map_err(FlowError::script)?;
    Ok(single("grid", FlowValue::Grid(Arc::new(g.normalize()))))
}

fn exec_grid_to_terrain(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    let elev = inputs
        .get("elevation")
        .and_then(FlowValue::as_grid)
        .ok_or_else(|| FlowError::script("grid-to-terrain requires an 'elevation' Grid2D"))?;
    let cells = guard.check_grid_dims(elev.width(), elev.height())?;
    let amp = get_f64(inputs, "amplitude", 20.0).round().max(4.0);
    // Conservative pre-check: average column ~half amplitude
    let est_blocks = cells.saturating_mul((amp as usize / 2).max(1));
    if est_blocks > guard.max_blocks_per_build.saturating_mul(2) {
        guard.check_blocks(est_blocks)?;
    }
    let moist_owned;
    let moist: &Grid2D = match inputs.get("moisture").and_then(FlowValue::as_grid) {
        Some(m) => m.as_ref(),
        None => {
            moist_owned = Grid2D::new(elev.width(), elev.height(), 0.4).map_err(FlowError::script)?;
            &moist_owned
        }
    };
    let sea_level = get_f64(inputs, "sea_level", 0.32) as f32;
    let snow_line = get_f64(inputs, "snow_line", 0.78) as f32;
    let surface = normalize_block_id(get_str(inputs, "surface", "minecraft:grass_block"));
    let rock = normalize_block_id(get_str(inputs, "rock", "minecraft:stone"));
    let water_y = (sea_level as f64 * amp).round() as i32;

    let rules = vec![
        BiomeRule {
            min_elev: None,
            max_elev: Some(sea_level + 0.06),
            min_moist: None,
            max_moist: None,
            surface: "minecraft:sand".to_owned(),
            subsurface: Some("minecraft:sandstone".to_owned()),
            deep: Some(rock.clone()),
            subsurface_depth: None,
            underwater_floor: None,
        },
        BiomeRule {
            min_elev: Some(snow_line),
            max_elev: None,
            min_moist: None,
            max_moist: None,
            surface: "minecraft:snow_block".to_owned(),
            subsurface: Some(rock.clone()),
            deep: Some("minecraft:deepslate".to_owned()),
            subsurface_depth: None,
            underwater_floor: None,
        },
        BiomeRule {
            min_elev: Some(snow_line - 0.14),
            max_elev: None,
            min_moist: None,
            max_moist: None,
            surface: rock.clone(),
            subsurface: Some(rock.clone()),
            deep: Some("minecraft:deepslate".to_owned()),
            subsurface_depth: None,
            underwater_floor: None,
        },
        BiomeRule {
            min_elev: None,
            max_elev: None,
            min_moist: Some(0.56),
            max_moist: None,
            surface: "minecraft:moss_block".to_owned(),
            subsurface: Some("minecraft:dirt".to_owned()),
            deep: Some(rock.clone()),
            subsurface_depth: None,
            underwater_floor: None,
        },
        BiomeRule {
            min_elev: None,
            max_elev: None,
            min_moist: None,
            max_moist: None,
            surface,
            subsurface: Some("minecraft:dirt".to_owned()),
            deep: Some(rock),
            subsurface_depth: None,
            underwater_floor: None,
        },
    ];

    let schem = grid_to_biomes_guarded(
        elev,
        moist,
        amp as f32,
        0,
        water_y,
        "minecraft:water",
        &rules,
        guard,
    )?;
    guard.reserve_host_bytes(cells.saturating_mul(4))?;
    let rgba = elev.to_rgba_bytes(GridColormap::Terrain);
    let map = RgbaImage::from_rgba(elev.width() as u32, elev.height() as u32, rgba);

    let mut out = IndexMap::with_capacity(2);
    out.insert("schematic".to_owned(), FlowValue::Schematic(Arc::new(schem)));
    out.insert("map".to_owned(), FlowValue::Image(Arc::new(map)));
    Ok(out)
}

// ── Builds & Math ───────────────────────────────────────────────────────────

fn paste_into_guarded(
    dst: &mut UniversalSchematic,
    src: &UniversalSchematic,
    dx: i32,
    dy: i32,
    dz: i32,
    skip_air: bool,
    guard: &RunGuard,
) -> Result<(), FlowError> {
    guard.check()?;
    let Some(bounds) = src.get_content_bounds() else {
        return Ok(());
    };
    let paste_min = (
        bounds.min.0.saturating_add(dx),
        bounds.min.1.saturating_add(dy),
        bounds.min.2.saturating_add(dz),
    );
    let paste_max = (
        bounds.max.0.saturating_add(dx),
        bounds.max.1.saturating_add(dy),
        bounds.max.2.saturating_add(dz),
    );
    let dst_blocks = dst.total_blocks().max(0) as usize;
    let src_blocks = src.total_blocks().max(0) as usize;
    let (new_min, new_max) = if let Some(db) = dst.get_content_bounds() {
        (
            (
                db.min.0.min(paste_min.0),
                db.min.1.min(paste_min.1),
                db.min.2.min(paste_min.2),
            ),
            (
                db.max.0.max(paste_max.0),
                db.max.1.max(paste_max.1),
                db.max.2.max(paste_max.2),
            ),
        )
    } else {
        (paste_min, paste_max)
    };
    let prev_bytes = RunGuard::estimate_schematic_bytes(dst);
    let src_aux = RunGuard::estimate_schematic_aux_bytes(src);
    let next_bytes = RunGuard::estimate_region_storage_bytes(
        new_min,
        new_max,
        dst_blocks.saturating_add(src_blocks),
    )
    .ok_or_else(|| guard.trip(FlowError::memory_limit("Pasted schematic bounds overflow")))?
    .saturating_add(RunGuard::estimate_schematic_aux_bytes(dst))
    .saturating_add(src_aux);
    let delta = next_bytes
        .saturating_sub(prev_bytes)
        .max(src_blocks.saturating_mul(4).saturating_add(src_aux));
    if delta > 0 {
        guard.reserve_host_bytes(delta)?;
    }

    let excluded = if skip_air {
        vec![BlockState::new("minecraft:air")]
    } else {
        Vec::new()
    };
    dst.stamp_box(src, &bounds, paste_min, &excluded)
        .map_err(FlowError::script)?;
    guard.check_blocks(dst.total_blocks().max(0) as usize)?;
    Ok(())
}

fn exec_build_paste(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    guard.check()?;
    let mut out = UniversalSchematic::new("Combined".to_owned());
    if let Some(base) = inputs.get("base").and_then(FlowValue::as_schematic) {
        paste_into_guarded(&mut out, base, 0, 0, 0, true, guard)?;
    }
    if let Some(overlay) = inputs.get("overlay").and_then(FlowValue::as_schematic) {
        let x = get_f64(inputs, "x", 0.0).round() as i32;
        let y = get_f64(inputs, "y", 0.0).round() as i32;
        let z = get_f64(inputs, "z", 0.0).round() as i32;
        paste_into_guarded(&mut out, overlay, x, y, z, true, guard)?;
    }
    guard.check_blocks(out.total_blocks().max(0) as usize)?;
    Ok(single("schematic", FlowValue::Schematic(Arc::new(out))))
}

fn exec_build_transform(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    guard.check()?;
    let mut out = UniversalSchematic::new("Transformed".to_owned());
    if let Some(src) = inputs.get("schematic").and_then(FlowValue::as_schematic) {
        paste_into_guarded(&mut out, src, 0, 0, 0, true, guard)?;
    }
    let deg = get_f64(inputs, "rotate_y", 0.0).round() as i32;
    if deg != 0 {
        guard.check()?;
        out.rotate_schematic_y(deg).map_err(FlowError::script)?;
    }
    if get_bool(inputs, "flip_x", false) {
        guard.check()?;
        out.flip_schematic_x().map_err(FlowError::script)?;
    }
    if get_bool(inputs, "flip_z", false) {
        guard.check()?;
        out.flip_schematic_z().map_err(FlowError::script)?;
    }
    guard.check_blocks(out.total_blocks().max(0) as usize)?;
    Ok(single("schematic", FlowValue::Schematic(Arc::new(out))))
}

fn exec_build_replace(
    inputs: &IndexMap<String, FlowValue>,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    guard.check()?;
    let mut out = UniversalSchematic::new("Replaced".to_owned());
    if let Some(src) = inputs.get("schematic").and_then(FlowValue::as_schematic) {
        paste_into_guarded(&mut out, src, 0, 0, 0, true, guard)?;
        let from = normalize_block_id(get_str(inputs, "from", "minecraft:stone"));
        let to = normalize_block_id(get_str(inputs, "to", "minecraft:deepslate_bricks"));
        let to_state = BlockState::from_block_string(&to).unwrap_or_else(|_| BlockState::new(to));
        let matches: Vec<_> = out
            .iter_blocks()
            .filter(|(_, b)| b.get_name() == from || b.to_string() == from)
            .map(|(p, _)| p)
            .collect();
        for (i, p) in matches.into_iter().enumerate() {
            if i & 4095 == 0 {
                guard.check()?;
            }
            out.set_block(p.x, p.y, p.z, &to_state);
        }
    }
    guard.check_blocks(out.total_blocks().max(0) as usize)?;
    Ok(single("schematic", FlowValue::Schematic(Arc::new(out))))
}

fn exec_math_op(inputs: &IndexMap<String, FlowValue>) -> Result<IndexMap<String, FlowValue>, String> {
    let a = get_f64(inputs, "a", 0.0);
    let b = get_f64(inputs, "b", 0.0);
    let op = get_str(inputs, "op", "add");
    let v = match op {
        "sub" => a - b,
        "mul" => a * b,
        "div" => {
            if b == 0.0 {
                0.0
            } else {
                a / b
            }
        }
        "min" => a.min(b),
        "max" => a.max(b),
        _ => a + b,
    };
    Ok(single("value", FlowValue::Number(v)))
}

const ALL_PRESET_IDS: &[&str] = &[
    "shape-sphere",
    "shape-box",
    "shape-cylinder",
    "shape-torus",
    "field-transform",
    "field-boolean",
    "field-shell",
    "field-displace",
    "field-voxelize",
    "mat-solid",
    "mat-weighted",
    "mat-gradient",
    "grid-noise",
    "grid-landform",
    "grid-erode",
    "grid-filter",
    "grid-combine",
    "grid-to-terrain",
    "build-paste",
    "build-transform",
    "build-replace",
    "math-op",
];

fn canonical_preset_body(preset_id: &str) -> Option<&'static str> {
    let full = canonical_preset_code(preset_id)?;
    let idx = full.find("function generate(")?;
    Some(&full[idx..])
}

/// Canonical preset source strings (must match `flow-studio/src/flow_doc.rs` and visual examples).
fn canonical_preset_code(preset_id: &str) -> Option<&'static str> {
    Some(match preset_id {
        "shape-sphere" => "type Inputs = { radius: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: Field.sphere(Math.max(1, inputs.radius)) };\n}",
        "shape-box" => "type Inputs = { width: number; height: number; depth: number; round: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: Field.box(Math.max(1, inputs.width) / 2, Math.max(1, inputs.height) / 2, Math.max(1, inputs.depth) / 2, Math.max(0, inputs.round)) };\n}",
        "shape-cylinder" => "type Inputs = { radius: number; height: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: Field.cylinder(Math.max(1, inputs.radius), Math.max(1, inputs.height) / 2) };\n}",
        "shape-torus" => "type Inputs = { major_r: number; minor_r: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: Field.torus(Math.max(2, inputs.major_r), Math.max(1, inputs.minor_r)) };\n}",
        "field-transform" => "type Inputs = { field: Field; x: number; y: number; z: number; rot_x: number; rot_y: number; scale: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  let f = inputs.field;\n  if (inputs.scale !== 1 && inputs.scale > 0) f = f.scale(inputs.scale);\n  if (inputs.rot_x !== 0 || inputs.rot_y !== 0) f = f.rotate(inputs.rot_x, inputs.rot_y, 0);\n  if (inputs.x !== 0 || inputs.y !== 0 || inputs.z !== 0) f = f.translate(inputs.x, inputs.y, inputs.z);\n  return { field: f };\n}",
        "field-boolean" => "type Inputs = { a: Field; b: Field; op: 'smooth_union' | 'union' | 'subtract' | 'intersect'; blend: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  if (inputs.op === 'union') return { field: inputs.a.union(inputs.b) };\n  if (inputs.op === 'subtract') return { field: inputs.a.subtract(inputs.b) };\n  if (inputs.op === 'intersect') return { field: inputs.a.intersect(inputs.b) };\n  return { field: inputs.a.smoothUnion(inputs.b, Math.max(0.1, inputs.blend)) };\n}",
        "field-shell" => "type Inputs = { field: Field; thickness: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: inputs.field.shell(Math.max(0.5, inputs.thickness)) };\n}",
        "field-displace" => "type Inputs = { field: Field; scale: number; strength: number; seed: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  if (inputs.strength <= 0) return { field: inputs.field };\n  const noise = Field.perlin3(Math.max(0.01, inputs.scale), Math.round(inputs.seed), 3);\n  return { field: inputs.field.displace(noise, inputs.strength) };\n}",
        "field-voxelize" => "type Inputs = { field: Field; material: Material; block: string };\ntype Outputs = { schematic: Build; blocks: number };\nfunction generate(inputs: Inputs): Outputs {\n  const mat = inputs.material || Material.solid(inputs.block || 'minecraft:stone_bricks');\n  const schematic = inputs.field.voxelize(mat, { name: 'Shape' });\n  return { schematic, blocks: schematic.blockCount() };\n}",
        "mat-solid" => "type Inputs = { block: string };\ntype Outputs = { material: Material };\nfunction generate(inputs: Inputs): Outputs {\n  return { material: Material.solid(inputs.block || 'minecraft:quartz_block') };\n}",
        "mat-weighted" => "type Inputs = { primary: string; secondary: string; accent: string; mix: number; seed: number };\ntype Outputs = { material: Material };\nfunction generate(inputs: Inputs): Outputs {\n  const m = Math.max(0, Math.min(1, inputs.mix));\n  return { material: Material.weighted([inputs.primary, inputs.secondary, inputs.accent], [1 - m, m * 0.65, m * 0.35], Math.round(inputs.seed)) };\n}",
        "mat-gradient" => "type Inputs = { color_a: string; color_b: string; family: 'concrete' | 'terracotta' | 'wool' | 'stone' | 'wood'; axis: 'y' | 'x' | 'z'; span: number; dither: boolean };\ntype Outputs = { material: Material };\nfunction generate(inputs: Inputs): Outputs {\n  const s = Math.max(2, inputs.span);\n  return { material: Material.oklabGradient(inputs.color_a, inputs.color_b, { family: inputs.family, axis: inputs.axis, min: -s, max: s, dither: inputs.dither }) };\n}",
        "grid-noise" => "type Inputs = { size: number; scale: number; octaves: number; seed: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  const s = Math.max(16, Math.round(inputs.size));\n  const grid = Grid.fromField(Field.perlin2(Math.max(0.005, inputs.scale), Math.round(inputs.seed), Math.max(1, Math.round(inputs.octaves))), s, s).normalize();\n  return { grid };\n}",
        "grid-landform" => "type Inputs = { grid: RustGrid; shape: 'island' | 'alpine' | 'volcano' | 'canyon'; strength: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  const w = inputs.grid.width, h = inputs.grid.height;\n  const out = Grid.create(w, h, 0);\n  const hx = (w - 1) / 2, hz = (h - 1) / 2;\n  const k = Math.max(0, Math.min(1, inputs.strength));\n  for (let z = 0; z < h; z++) {\n    for (let x = 0; x < w; x++) {\n      const nx = (x - hx) / hx, nz = (z - hz) / hz;\n      const r = Math.hypot(nx, nz);\n      const v = inputs.grid.get(x, z);\n      let s = v;\n      if (inputs.shape === 'island') s = Math.max(0, v * (1.15 - r * 0.9));\n      else if (inputs.shape === 'volcano') {\n        const cone = Math.max(0, 1 - r * 0.95);\n        const crater = r < 0.28 ? (0.28 - r) * 2.1 : 0;\n        s = Math.max(0, Math.min(1, cone * 0.85 + v * 0.25 - crater));\n      } else if (inputs.shape === 'canyon') {\n        const ridge = Math.abs(Math.sin(nx * 2.2 + v * 1.4));\n        s = Math.max(0, Math.min(1, 0.22 + ridge * 0.65 + v * 0.2));\n      } else {\n        s = Math.max(0, Math.min(1, v * 0.78 + Math.max(0, 1 - r * 0.65) * 0.34));\n      }\n      out.set(x, z, v * (1 - k) + s * k);\n    }\n  }\n  return { grid: out.normalize() };\n}",
        "grid-erode" => "type Inputs = { grid: RustGrid; iterations: number; talus: number; rate: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  const iters = Math.max(0, Math.round(inputs.iterations));\n  if (iters === 0) return { grid: inputs.grid };\n  return { grid: inputs.grid.erode(iters, inputs.talus, inputs.rate).normalize() };\n}",
        "grid-filter" => "type Inputs = { grid: RustGrid; terrace_steps: number; blur: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  let g = inputs.grid;\n  if (inputs.blur > 0) g = g.blur(Math.round(inputs.blur));\n  if (inputs.terrace_steps > 1) g = g.terrace(Math.round(inputs.terrace_steps));\n  return { grid: g.normalize() };\n}",
        "grid-combine" => "type Inputs = { a: RustGrid; b: RustGrid; op: 'lerp' | 'add' | 'sub' | 'mul' | 'min' | 'max'; factor: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  let g = inputs.a;\n  if (inputs.op === 'add') g = inputs.a.add(inputs.b);\n  else if (inputs.op === 'sub') g = inputs.a.sub(inputs.b);\n  else if (inputs.op === 'mul') g = inputs.a.mul(inputs.b);\n  else if (inputs.op === 'min') g = inputs.a.min(inputs.b);\n  else if (inputs.op === 'max') g = inputs.a.max(inputs.b);\n  else g = inputs.a.lerp(inputs.b, inputs.factor);\n  return { grid: g.normalize() };\n}",
        "grid-to-terrain" => "type Inputs = { elevation: RustGrid; moisture: RustGrid; amplitude: number; sea_level: number; snow_line: number; surface: string; rock: string };\ntype Outputs = { schematic: Build; map: Image };\nfunction generate(inputs: Inputs): Outputs {\n  const moist = inputs.moisture || Grid.create(inputs.elevation.width, inputs.elevation.height, 0.4);\n  const amp = Math.max(4, Math.round(inputs.amplitude));\n  const waterY = Math.round(inputs.sea_level * amp);\n  const schematic = inputs.elevation.toBiomes(moist, {\n    amplitude: amp,\n    waterY,\n    biomes: [\n      { max_elev: inputs.sea_level + 0.06, surface: 'minecraft:sand', subsurface: 'minecraft:sandstone', deep: inputs.rock },\n      { min_elev: inputs.snow_line, surface: 'minecraft:snow_block', subsurface: inputs.rock, deep: 'minecraft:deepslate' },\n      { min_elev: inputs.snow_line - 0.14, surface: inputs.rock, subsurface: inputs.rock, deep: 'minecraft:deepslate' },\n      { min_moist: 0.56, surface: 'minecraft:moss_block', subsurface: 'minecraft:dirt', deep: inputs.rock },\n      { surface: inputs.surface, subsurface: 'minecraft:dirt', deep: inputs.rock },\n    ],\n  });\n  return { schematic, map: Image.fromField(inputs.elevation, 'terrain') };\n}",
        "build-paste" => "type Inputs = { base: Build; overlay: Build; x: number; y: number; z: number };\ntype Outputs = { schematic: Build };\nfunction generate(inputs: Inputs): Outputs {\n  const out = Build.create('Combined');\n  if (inputs.base) out.paste(inputs.base, 0, 0, 0);\n  if (inputs.overlay) out.paste(inputs.overlay, Math.round(inputs.x), Math.round(inputs.y), Math.round(inputs.z));\n  return { schematic: out };\n}",
        "build-transform" => "type Inputs = { schematic: Build; rotate_y: '0' | '90' | '180' | '270'; flip_x: boolean; flip_z: boolean };\ntype Outputs = { schematic: Build };\nfunction generate(inputs: Inputs): Outputs {\n  const out = Build.create('Transformed');\n  if (inputs.schematic) out.paste(inputs.schematic, 0, 0, 0);\n  const deg = Number(inputs.rotate_y) || 0;\n  if (deg !== 0) out.rotateY(deg);\n  if (inputs.flip_x) out.flipX();\n  if (inputs.flip_z) out.flipZ();\n  return { schematic: out };\n}",
        "build-replace" => "type Inputs = { schematic: Build; from: string; to: string };\ntype Outputs = { schematic: Build };\nfunction generate(inputs: Inputs): Outputs {\n  const out = Build.create('Replaced');\n  if (inputs.schematic) {\n    out.paste(inputs.schematic, 0, 0, 0);\n    out.replace({ [inputs.from]: inputs.to });\n  }\n  return { schematic: out };\n}",
        "math-op" => "type Inputs = { a: number; b: number; op: 'add' | 'sub' | 'mul' | 'div' | 'min' | 'max' };\ntype Outputs = { value: number };\nfunction generate(inputs: Inputs): Outputs {\n  const a = Number(inputs.a) || 0, b = Number(inputs.b) || 0;\n  if (inputs.op === 'sub') return { value: a - b };\n  if (inputs.op === 'mul') return { value: a * b };\n  if (inputs.op === 'div') return { value: b === 0 ? 0 : a / b };\n  if (inputs.op === 'min') return { value: Math.min(a, b) };\n  if (inputs.op === 'max') return { value: Math.max(a, b) };\n  return { value: a + b };\n}",
        _ => return None,
    })
}
