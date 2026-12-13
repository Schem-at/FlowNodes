//! Native Rust host store and `__nuc` / `__flow` bindings installed into QuickJS-NG.

use crate::error::{FlowError, RunGuard};
use crate::export::{
    decode_image_bytes_guarded, export_value_for_data_version, preset_to_palette,
    resolve_palette_choice,
};
use crate::guarded::{
    extrude_footprints_guarded, grid_blur_guarded, grid_erode_guarded, grid_from_field_guarded,
    grid_to_biomes_guarded, grid_to_heightmap_guarded, quantize_rgba_guarded,
    voxelize_field_guarded, voxelize_model_guarded,
};
use crate::providers::HostProviders;
use crate::sim::{SimLoadOptions, SimSettleMode, TickSim};
use crate::value::{normalize_block_id, RgbaImage};
use base64::Engine as _;
use nucleation::animation::{presets as anim_presets, BuildAnimation};
use nucleation::block_entity::BlockEntity;
use nucleation::block_position::BlockPosition;
use nucleation::blockpedia::color::palettes::{GradientMethod, PaletteGenerator};
use nucleation::blockpedia::{self, ExtendedColorData};
use nucleation::building::{
    BlockPalette, GradientStop, ImageDither, ImageOrientation, InterpolationSpace,
};
use nucleation::formats::{litematic, manager, schematic};
use nucleation::geo::parse_footprints_json;
use nucleation::grid::{BiomeRule, Grid2D, GridColormap};
use nucleation::nbt::NbtMap;
use nucleation::sdf::{
    face_mask, Aabb, Channel, Condition, DistanceKind, ExprProgram, Field, Material, MaterialLayer,
    SampleBounds, VoxelPipeline,
};
use nucleation::voxelize::{MeshModel, VoxelizeOptions};
use nucleation::{BlockState, UniversalSchematic};
use rquickjs::function::Rest;
use rquickjs::{Array, Ctx, Exception, Function, Object, Result as JsResult, TypedArray, Value as JsValue};
use serde_json::Value as JsonValue;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub(crate) struct BuildEntry {
    pub schem: Arc<UniversalSchematic>,
    pub palette_cache: HashMap<String, usize>,
    pub write_counter: usize,
    pub charged_bytes: usize,
}

impl BuildEntry {
    pub fn new(schem: Arc<UniversalSchematic>) -> Self {
        let charged_bytes = RunGuard::estimate_schematic_bytes(&schem);
        Self {
            schem,
            palette_cache: HashMap::new(),
            write_counter: 0,
            charged_bytes,
        }
    }

    /// Copy-on-Write mutable access to the underlying `UniversalSchematic`.
    pub fn schem_mut(&mut self) -> &mut UniversalSchematic {
        if Arc::strong_count(&self.schem) > 1 {
            self.palette_cache.clear();
        }
        Arc::make_mut(&mut self.schem)
    }

    /// Charge `RunGuard` if mutating this handle will trigger a Copy-on-Write clone.
    pub fn prepare_cow_clone(&mut self, guard: &RunGuard) -> Result<(), FlowError> {
        guard.check()?;
        if Arc::strong_count(&self.schem) > 1 {
            let est = RunGuard::estimate_schematic_bytes(&self.schem);
            if est > 0 {
                guard.reserve_host_bytes(est)?;
            }
            self.charged_bytes = est;
        }
        Ok(())
    }

    /// Pre-check and charge `RunGuard` before expanding `default_region` to cover `min..=max`.
    /// Prevents sparse writes (e.g. `(0,0,0)` and `(255,255,255)`) or huge lines/pastes from
    /// allocating an unguarded 64 MiB+ dense buffer or massive chunk directory.
    pub fn reserve_for_bounds(
        &mut self,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
        extra_blocks: usize,
        guard: &RunGuard,
    ) -> Result<(), FlowError> {
        let req_min = (min.0.min(max.0), min.1.min(max.1), min.2.min(max.2));
        let req_max = (min.0.max(max.0), min.1.max(max.1), min.2.max(max.2));
        let cur_blocks = self.schem.total_blocks().max(0) as usize;
        let (sx, sy, sz) = self.schem.default_region.size;
        let untouched = cur_blocks == 0 && sx <= 1 && sy <= 1 && sz <= 1;
        let (u_min, u_max) = if untouched {
            (req_min, req_max)
        } else {
            let pos = self.schem.default_region.position;
            let cur_max = (
                pos.0.saturating_add(sx.saturating_sub(1)),
                pos.1.saturating_add(sy.saturating_sub(1)),
                pos.2.saturating_add(sz.saturating_sub(1)),
            );
            (
                (pos.0.min(req_min.0), pos.1.min(req_min.1), pos.2.min(req_min.2)),
                (
                    cur_max.0.max(req_max.0),
                    cur_max.1.max(req_max.1),
                    cur_max.2.max(req_max.2),
                ),
            )
        };
        let projected = RunGuard::estimate_region_storage_bytes(
            u_min,
            u_max,
            cur_blocks.saturating_add(extra_blocks),
        )
        .ok_or_else(|| guard.trip(FlowError::memory_limit("Build coordinate span overflow")))?;

        if Arc::strong_count(&self.schem) > 1 {
            if projected > 0 {
                guard.reserve_host_bytes(projected)?;
            }
            self.charged_bytes = projected;
        } else if projected > self.charged_bytes {
            let delta = projected - self.charged_bytes;
            guard.reserve_host_bytes(delta)?;
            self.charged_bytes = projected;
        }
        Ok(())
    }
}

/// Per-Context native handle table bridging QuickJS-NG handles (`sch_1`, `grd_2`, ...)
/// directly to zero-copy `Arc<T>` Nucleation Rust objects.
pub(crate) struct HostStore {
    next_id: u64,
    pub schematics: HashMap<String, BuildEntry>,
    pub grids: HashMap<String, Arc<Grid2D>>,
    pub fields: HashMap<String, Arc<Field>>,
    pub materials: HashMap<String, Arc<Material>>,
    pub depth_materials: HashSet<String>,
    pub palettes: HashMap<String, Arc<BlockPalette>>,
    pub sims: HashMap<String, Arc<Mutex<TickSim>>>,
    pub animations: HashMap<String, Arc<Mutex<BuildAnimation>>>,
    pub custom_packs: HashMap<u64, Arc<nucleation::meshing::ResourcePackSource>>,
    pub providers: Arc<dyn HostProviders>,
    pub guard: Arc<RunGuard>,
}

impl HostStore {
    pub fn new(providers: Arc<dyn HostProviders>, guard: Arc<RunGuard>) -> Self {
        Self {
            next_id: 1,
            schematics: HashMap::new(),
            grids: HashMap::new(),
            fields: HashMap::new(),
            materials: HashMap::new(),
            depth_materials: HashSet::new(),
            palettes: HashMap::new(),
            sims: HashMap::new(),
            animations: HashMap::new(),
            custom_packs: HashMap::new(),
            providers,
            guard,
        }
    }

    pub fn clear_handles(&mut self) {
        self.schematics.clear();
        self.grids.clear();
        self.fields.clear();
        self.materials.clear();
        self.depth_materials.clear();
        self.palettes.clear();
        self.sims.clear();
        self.animations.clear();
        self.custom_packs.clear();
        self.next_id = 1;
    }

    pub fn get_or_load_pack(
        &mut self,
        zip_bytes: &[u8],
    ) -> Result<Arc<nucleation::meshing::ResourcePackSource>, FlowError> {
        self.guard.check()?;
        // FNV-1a 64-bit fingerprint combined with byte length.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ (zip_bytes.len() as u64);
        for &b in zip_bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        if let Some(pack) = self.custom_packs.get(&h) {
            return Ok(Arc::clone(pack));
        }
        self.guard.reserve_host_bytes(zip_bytes.len().saturating_mul(2))?;
        let pack = nucleation::meshing::ResourcePackSource::from_bytes_with_builtin_fallback(
            zip_bytes,
        )
        .map_err(|e| FlowError::script(format!("loading resource pack failed: {e}")))?;
        let arc = Arc::new(pack);
        self.custom_packs.insert(h, Arc::clone(&arc));
        Ok(arc)
    }

    fn alloc_id(&mut self, prefix: &str) -> String {
        let id = self.next_id;
        self.next_id += 1;
        format!("{prefix}_{id}")
    }

    pub fn insert_schematic(&mut self, s: Arc<UniversalSchematic>) -> String {
        let id = self.alloc_id("sch");
        self.schematics.insert(id.clone(), BuildEntry::new(s));
        id
    }

    pub fn insert_grid(&mut self, g: Arc<Grid2D>) -> String {
        let id = self.alloc_id("grd");
        self.grids.insert(id.clone(), g);
        id
    }

    pub fn insert_field(&mut self, f: Arc<Field>) -> String {
        let id = self.alloc_id("fld");
        self.fields.insert(id.clone(), f);
        id
    }

    pub fn insert_material(&mut self, m: Arc<Material>) -> String {
        let id = self.alloc_id("mat");
        self.materials.insert(id.clone(), m);
        id
    }

    pub fn insert_palette(&mut self, p: Arc<BlockPalette>) -> String {
        let id = self.alloc_id("pal");
        self.palettes.insert(id.clone(), p);
        id
    }

    pub fn insert_sim(&mut self, s: Arc<Mutex<TickSim>>) -> String {
        let id = self.alloc_id("sim");
        self.sims.insert(id.clone(), s);
        id
    }

    pub fn insert_animation(&mut self, a: Arc<Mutex<BuildAnimation>>) -> String {
        let id = self.alloc_id("anim");
        self.animations.insert(id.clone(), a);
        id
    }

    fn get_schem(&self, id: &str) -> Result<&Arc<UniversalSchematic>, String> {
        self.schematics
            .get(id)
            .map(|e| &e.schem)
            .ok_or_else(|| format!("Unknown Build handle: {id}"))
    }

    fn get_schem_entry_mut(&mut self, id: &str) -> Result<&mut BuildEntry, String> {
        self.schematics
            .get_mut(id)
            .ok_or_else(|| format!("Unknown Build handle: {id}"))
    }

    fn get_grid(&self, id: &str) -> Result<Arc<Grid2D>, String> {
        self.grids
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown Grid handle: {id}"))
    }

    fn get_field(&self, id: &str) -> Result<Arc<Field>, String> {
        self.fields
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown Field handle: {id}"))
    }

    fn get_material(&self, id: &str) -> Result<Arc<Material>, String> {
        self.materials
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown Material handle: {id}"))
    }

    fn get_palette(&self, id: &str) -> Result<Arc<BlockPalette>, String> {
        self.palettes
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown Palette handle: {id}"))
    }

    fn get_sim(&self, id: &str) -> Result<Arc<Mutex<TickSim>>, String> {
        self.sims
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown Sim handle: {id}"))
    }

    fn get_anim(&self, id: &str) -> Result<Arc<Mutex<BuildAnimation>>, String> {
        self.animations
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown BuildAnimation handle: {id}"))
    }
}

fn js_err<'js>(ctx: &Ctx<'js>, msg: impl std::fmt::Display) -> rquickjs::Error {
    Exception::throw_message(ctx, &msg.to_string())
}

fn flow_err<'js>(ctx: &Ctx<'js>, guard: &RunGuard, err: FlowError) -> rquickjs::Error {
    let e = guard.trip(err);
    js_err(ctx, e)
}

fn arg_i32(args: &[JsValue<'_>], idx: usize) -> i32 {
    args.get(idx)
        .and_then(|v| v.as_int().or_else(|| v.as_float().map(|f| f as i32)))
        .unwrap_or(0)
}

fn arg_str(args: &[JsValue<'_>], idx: usize) -> String {
    args.get(idx)
        .and_then(|v| v.as_string())
        .and_then(|s| s.to_string().ok())
        .unwrap_or_default()
}

type BoxArgs = (String, i32, i32, i32, i32, i32, i32, String);

fn parse_box_args(ctx: &Ctx<'_>, args: &[JsValue<'_>]) -> JsResult<BoxArgs> {
    if args.len() < 8 {
        return Err(js_err(ctx, "expected 8 arguments (id, x1, y1, z1, x2, y2, z2, block)"));
    }
    Ok((
        arg_str(args, 0),
        arg_i32(args, 1),
        arg_i32(args, 2),
        arg_i32(args, 3),
        arg_i32(args, 4),
        arg_i32(args, 5),
        arg_i32(args, 6),
        arg_str(args, 7),
    ))
}

fn parse_hex_rgb(hex: &str) -> [u8; 3] {
    let s = hex.trim().trim_start_matches('#');
    if s.len() >= 6 {
        let r = u8::from_str_radix(&s[0..2], 16).unwrap_or(255);
        let g = u8::from_str_radix(&s[2..4], 16).unwrap_or(255);
        let b = u8::from_str_radix(&s[4..6], 16).unwrap_or(255);
        [r, g, b]
    } else if s.len() == 3 {
        let r = u8::from_str_radix(&s[0..1], 16).unwrap_or(15) * 17;
        let g = u8::from_str_radix(&s[1..2], 16).unwrap_or(15) * 17;
        let b = u8::from_str_radix(&s[2..3], 16).unwrap_or(15) * 17;
        [r, g, b]
    } else {
        [255, 255, 255]
    }
}

/// Resolve a `Palette.gradient` endpoint, which may be a hex colour (`#rrggbb` / `#rgb`)
/// or a Minecraft block ID (`minecraft:deepslate` / `deepslate`).
fn resolve_palette_endpoint(spec: &str) -> Option<(ExtendedColorData, Option<String>)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(hex) = trimmed.strip_prefix('#') {
        if (hex.len() == 3 || hex.len() == 6 || hex.len() == 8)
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
        {
            let [r, g, b] = parse_hex_rgb(trimmed);
            return Some((ExtendedColorData::from_rgb(r, g, b), None));
        }
        return None;
    }
    let norm = normalize_block_id(trimmed);
    let base = norm.split('[').next().unwrap_or(&norm);
    let facts = blockpedia::get_block(base)?;
    let col = facts.extras.color?.to_extended();
    Some((col, Some(norm)))
}

/// Install `__nuc` and `__flow` native host objects onto `ctx.globals()`.
pub(crate) fn install_host_bindings<'js>(
    ctx: &Ctx<'js>,
    store: Rc<RefCell<HostStore>>,
) -> JsResult<()> {
    let nuc = Object::new(ctx.clone())?;
    let flow = Object::new(ctx.clone())?;

    install_build_bindings(ctx, &nuc, &flow, Rc::clone(&store))?;
    install_grid_bindings(ctx, &nuc, &flow, Rc::clone(&store))?;
    install_field_material_bindings(ctx, &nuc, Rc::clone(&store))?;
    install_palette_sim_anim_bindings(ctx, &nuc, &flow, Rc::clone(&store))?;
    install_blocks_bytes_schemati_bindings(ctx, &flow, Rc::clone(&store))?;

    let globals = ctx.globals();
    globals.set("__nuc", nuc)?;
    globals.set("__flow", flow)?;
    Ok(())
}

// ── Build (UniversalSchematic) ──────────────────────────────────────────────

fn install_build_bindings<'js>(
    ctx: &Ctx<'js>,
    nuc: &Object<'js>,
    flow: &Object<'js>,
    store: Rc<RefCell<HostStore>>,
) -> JsResult<()> {
    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildCreate",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, name: String| -> JsResult<String> {
                let mut guard = st.borrow_mut();
                guard.guard.check().map_err(|e| js_err(&ctx, e))?;
                let schem = UniversalSchematic::new(name);
                Ok(guard.insert_schematic(Arc::new(schem)))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildSet",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, x: i32, y: i32, z: i32, block: String| -> JsResult<bool> {
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry.write_counter += 1;
                    if entry.write_counter & 511 == 0 || entry.write_counter > run_guard.max_blocks_per_build {
                        run_guard
                            .check_blocks(entry.schem.total_blocks().max(0) as usize + 1)
                            .map_err(|e| js_err(&ctx, e))?;
                    }
                    entry
                        .reserve_for_bounds((x, y, z), (x, y, z), 1, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let norm = normalize_block_id(&block);
                    if norm.contains('[') || norm.contains('{') {
                        let has_nbt = norm.contains('{');
                        let pre_charge = if has_nbt {
                            norm.len().saturating_mul(2).max(128)
                        } else if norm.len() > 256 {
                            norm.len()
                        } else {
                            0
                        };
                        if pre_charge > 0 {
                            run_guard
                                .reserve_host_bytes(pre_charge)
                                .map_err(|e| js_err(&ctx, e))?;
                        }
                        let schem = entry.schem_mut();
                        schem
                            .set_block_from_string(x, y, z, &norm)
                            .map_err(|e| js_err(&ctx, e))?;
                        if has_nbt
                            && let Some(be) = schem.get_block_entity(BlockPosition { x, y, z })
                        {
                            // Charge both the stored BlockEntity NBT and Nucleation's
                            // `block_string_cache` entry for unique NBT block strings.
                            let actual = RunGuard::estimate_block_entity_bytes(be)
                                .saturating_add(norm.len())
                                .saturating_add(64);
                            if actual > pre_charge {
                                run_guard
                                    .reserve_host_bytes(actual - pre_charge)
                                    .map_err(|e| js_err(&ctx, e))?;
                            }
                        }
                        return Ok(true);
                    }
                    if Arc::strong_count(&entry.schem) > 1 {
                        entry.palette_cache.clear();
                    }
                    let schem = Arc::make_mut(&mut entry.schem);
                    let pid = if let Some(&pid) = entry.palette_cache.get(&norm) {
                        pid
                    } else {
                        let pid = schem.default_region.get_or_insert_palette_by_name(&norm);
                        entry.palette_cache.insert(norm, pid);
                        pid
                    };
                    schem.default_region.ensure_bounds((x, y, z), (x, y, z));
                    schem
                        .default_region
                        .set_block_at_index_unchecked(pid, x, y, z);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildGet",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, x: i32, y: i32, z: i32| -> JsResult<String> {
                    let guard = st.borrow();
                    let schem = guard.get_schem(&id).map_err(|e| js_err(&ctx, e))?;
                    Ok(schem
                        .get_block(x, y, z)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "minecraft:air".to_owned()))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildBox",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> JsResult<bool> {
                    let (id, x1, y1, z1, x2, y2, z2, block) = parse_box_args(&ctx, &args.0)?;
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let vol = run_guard
                        .check_box_volume(
                            (x1.min(x2), y1.min(y2), z1.min(z2)),
                            (x1.max(x2), y1.max(y2), z1.max(z2)),
                        )
                        .map_err(|e| js_err(&ctx, e))?;
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds(
                            (x1.min(x2), y1.min(y2), z1.min(z2)),
                            (x1.max(x2), y1.max(y2), z1.max(z2)),
                            vol,
                            &run_guard,
                        )
                        .map_err(|e| js_err(&ctx, e))?;
                    let norm = normalize_block_id(&block);
                    if norm.contains('{') {
                        let nbt_charge = norm
                            .len()
                            .saturating_mul(2)
                            .saturating_add(vol.saturating_mul(256));
                        run_guard
                            .reserve_host_bytes(nbt_charge)
                            .map_err(|e| js_err(&ctx, e))?;
                    }
                    entry.schem_mut().fill_cuboid_str((x1, y1, z1), (x2, y2, z2), &norm);
                    run_guard
                        .check_blocks(entry.schem.total_blocks().max(0) as usize)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildHollowBox",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> JsResult<u32> {
                    let (id, x1, y1, z1, x2, y2, z2, block) = parse_box_args(&ctx, &args.0)?;
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let (lo_x, hi_x) = (x1.min(x2), x1.max(x2));
                    let (lo_y, hi_y) = (y1.min(y2), y1.max(y2));
                    let (lo_z, hi_z) = (z1.min(z2), z1.max(z2));
                    let vol = run_guard
                        .check_box_volume((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z))
                        .map_err(|e| js_err(&ctx, e))?;
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z), vol, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let norm = normalize_block_id(&block);
                    let schem = entry.schem_mut();
                    let state = BlockState::from_block_string(&norm)
                        .unwrap_or_else(|_| BlockState::new(norm));
                    schem
                        .default_region
                        .ensure_bounds((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z));
                    let pid = schem.default_region.get_or_insert_palette_by_state(&state);
                    let mut count = 0u32;
                    for y in lo_y..=hi_y {
                        run_guard.check().map_err(|e| js_err(&ctx, e))?;
                        for z in lo_z..=hi_z {
                            if (z - lo_z) & 15 == 0 {
                                run_guard.check().map_err(|e| js_err(&ctx, e))?;
                            }
                            for x in lo_x..=hi_x {
                                if x == lo_x || x == hi_x || y == lo_y || y == hi_y || z == lo_z || z == hi_z {
                                    schem.default_region.set_block_at_index_unchecked(pid, x, y, z);
                                    count += 1;
                                }
                            }
                        }
                    }
                    run_guard
                        .check_blocks(entry.schem.total_blocks().max(0) as usize)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(count)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildWalls",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> JsResult<u32> {
                    let (id, x1, y1, z1, x2, y2, z2, block) = parse_box_args(&ctx, &args.0)?;
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let (lo_x, hi_x) = (x1.min(x2), x1.max(x2));
                    let (lo_y, hi_y) = (y1.min(y2), y1.max(y2));
                    let (lo_z, hi_z) = (z1.min(z2), z1.max(z2));
                    let vol = run_guard
                        .check_box_volume((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z))
                        .map_err(|e| js_err(&ctx, e))?;
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z), vol, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let norm = normalize_block_id(&block);
                    let schem = entry.schem_mut();
                    let state = BlockState::from_block_string(&norm)
                        .unwrap_or_else(|_| BlockState::new(norm));
                    schem
                        .default_region
                        .ensure_bounds((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z));
                    let pid = schem.default_region.get_or_insert_palette_by_state(&state);
                    let mut count = 0u32;
                    for y in lo_y..=hi_y {
                        run_guard.check().map_err(|e| js_err(&ctx, e))?;
                        for z in lo_z..=hi_z {
                            if (z - lo_z) & 15 == 0 {
                                run_guard.check().map_err(|e| js_err(&ctx, e))?;
                            }
                            for x in lo_x..=hi_x {
                                if x == lo_x || x == hi_x || z == lo_z || z == hi_z {
                                    schem.default_region.set_block_at_index_unchecked(pid, x, y, z);
                                    count += 1;
                                }
                            }
                        }
                    }
                    run_guard
                        .check_blocks(entry.schem.total_blocks().max(0) as usize)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(count)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildSphere",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      cx: f64,
                      cy: f64,
                      cz: f64,
                      r: f64,
                      block: String|
                      -> JsResult<bool> {
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let r_abs = r.abs();
                    if !cx.is_finite() || !cy.is_finite() || !cz.is_finite() || !r_abs.is_finite() {
                        return Err(js_err(&ctx, "buildSphere coordinates and radius must be finite"));
                    }
                    let lo_x = (cx - r_abs).floor() as i32;
                    let hi_x = (cx + r_abs).ceil() as i32;
                    let lo_y = (cy - r_abs).floor() as i32;
                    let hi_y = (cy + r_abs).ceil() as i32;
                    let lo_z = (cz - r_abs).floor() as i32;
                    let hi_z = (cz + r_abs).ceil() as i32;
                    let vol = run_guard
                        .check_box_volume((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z))
                        .map_err(|e| js_err(&ctx, e))?;
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z), vol, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let norm = normalize_block_id(&block);
                    let schem = entry.schem_mut();
                    let r2 = r_abs * r_abs;
                    let state = BlockState::from_block_string(&norm)
                        .unwrap_or_else(|_| BlockState::new(norm));
                    schem
                        .default_region
                        .ensure_bounds((lo_x, lo_y, lo_z), (hi_x, hi_y, hi_z));
                    let pid = schem.default_region.get_or_insert_palette_by_state(&state);
                    for y in lo_y..=hi_y {
                        run_guard.check().map_err(|e| js_err(&ctx, e))?;
                        let dy = y as f64 - cy;
                        for z in lo_z..=hi_z {
                            if (z - lo_z) & 15 == 0 {
                                run_guard.check().map_err(|e| js_err(&ctx, e))?;
                            }
                            let dz = z as f64 - cz;
                            for x in lo_x..=hi_x {
                                let dx = x as f64 - cx;
                                if dx * dx + dy * dy + dz * dz <= r2 {
                                    schem.default_region.set_block_at_index_unchecked(pid, x, y, z);
                                }
                            }
                        }
                    }
                    run_guard
                        .check_blocks(entry.schem.total_blocks().max(0) as usize)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildLine",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, args: Rest<JsValue<'js>>| -> JsResult<u32> {
                    let (id, x1, y1, z1, x2, y2, z2, block) = parse_box_args(&ctx, &args.0)?;
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    let dx = (x2 as i64 - x1 as i64) as f64;
                    let dy = (y2 as i64 - y1 as i64) as f64;
                    let dz = (z2 as i64 - z1 as i64) as f64;
                    let steps = dx.abs().max(dy.abs()).max(dz.abs()).ceil() as usize;
                    run_guard
                        .check_blocks(steps.saturating_add(1))
                        .map_err(|e| js_err(&ctx, e))?;
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    let min_b = (x1.min(x2), y1.min(y2), z1.min(z2));
                    let max_b = (x1.max(x2), y1.max(y2), z1.max(z2));
                    entry
                        .reserve_for_bounds(min_b, max_b, steps.saturating_add(1), &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let norm = normalize_block_id(&block);
                    let schem = entry.schem_mut();
                    let state = BlockState::from_block_string(&norm)
                        .unwrap_or_else(|_| BlockState::new(norm));
                    schem.default_region.ensure_bounds(min_b, max_b);
                    let pid = schem.default_region.get_or_insert_palette_by_state(&state);
                    if steps == 0 {
                        schem
                            .default_region
                            .set_block_at_index_unchecked(pid, x1, y1, z1);
                        run_guard
                            .check_blocks(entry.schem.total_blocks().max(0) as usize)
                            .map_err(|e| js_err(&ctx, e))?;
                        return Ok(1);
                    }
                    let mut count = 0u32;
                    for i in 0..=steps {
                        if i & 1023 == 0 {
                            run_guard.check().map_err(|e| js_err(&ctx, e))?;
                        }
                        let t = i as f64 / steps as f64;
                        let x = (x1 as f64 + dx * t).round() as i32;
                        let y = (y1 as f64 + dy * t).round() as i32;
                        let z = (z1 as f64 + dz * t).round() as i32;
                        schem
                            .default_region
                            .set_block_at_index_unchecked(pid, x, y, z);
                        count += 1;
                    }
                    run_guard
                        .check_blocks(entry.schem.total_blocks().max(0) as usize)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(count)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildPaste",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      other_id: String,
                      dx: i32,
                      dy: i32,
                      dz: i32,
                      skip_air: bool|
                      -> JsResult<bool> {
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    let src = Arc::clone(guard.get_schem(&other_id).map_err(|e| js_err(&ctx, e))?);
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    if let Some(bounds) = src.get_content_bounds() {
                        let paste_min = (
                            bounds.min.0.checked_add(dx).ok_or_else(|| {
                                flow_err(&ctx, &run_guard, FlowError::memory_limit("buildPaste X offset overflow"))
                            })?,
                            bounds.min.1.checked_add(dy).ok_or_else(|| {
                                flow_err(&ctx, &run_guard, FlowError::memory_limit("buildPaste Y offset overflow"))
                            })?,
                            bounds.min.2.checked_add(dz).ok_or_else(|| {
                                flow_err(&ctx, &run_guard, FlowError::memory_limit("buildPaste Z offset overflow"))
                            })?,
                        );
                        let paste_max = (
                            bounds.max.0.checked_add(dx).ok_or_else(|| {
                                flow_err(&ctx, &run_guard, FlowError::memory_limit("buildPaste X offset overflow"))
                            })?,
                            bounds.max.1.checked_add(dy).ok_or_else(|| {
                                flow_err(&ctx, &run_guard, FlowError::memory_limit("buildPaste Y offset overflow"))
                            })?,
                            bounds.max.2.checked_add(dz).ok_or_else(|| {
                                flow_err(&ctx, &run_guard, FlowError::memory_limit("buildPaste Z offset overflow"))
                            })?,
                        );
                        let src_blocks = src.total_blocks().max(0) as usize;
                        let dst_blocks = entry.schem.total_blocks().max(0) as usize;
                        let before_charged = entry.charged_bytes;
                        entry
                            .reserve_for_bounds(paste_min, paste_max, src_blocks, &run_guard)
                            .map_err(|e| js_err(&ctx, e))?;
                        let storage_delta = entry.charged_bytes.saturating_sub(before_charged);
                        let src_aux_bytes = RunGuard::estimate_schematic_aux_bytes(&src);
                        let work_charge = src_blocks.saturating_mul(4).saturating_add(src_aux_bytes);
                        if work_charge > storage_delta {
                            run_guard
                                .reserve_host_bytes(work_charge - storage_delta)
                                .map_err(|e| js_err(&ctx, e))?;
                        }
                        if dst_blocks.saturating_add(src_blocks) > run_guard.max_blocks_per_build
                            && entry
                                .schem
                                .get_content_bounds()
                                .is_none_or(|db| {
                                    paste_max.0 < db.min.0
                                        || paste_min.0 > db.max.0
                                        || paste_max.1 < db.min.1
                                        || paste_min.1 > db.max.1
                                        || paste_max.2 < db.min.2
                                        || paste_min.2 > db.max.2
                                })
                        {
                            run_guard
                                .check_blocks(dst_blocks.saturating_add(src_blocks))
                                .map_err(|e| js_err(&ctx, e))?;
                        }
                        let excluded = if skip_air {
                            vec![BlockState::new("minecraft:air")]
                        } else {
                            Vec::new()
                        };
                        entry
                            .schem_mut()
                            .stamp_box(&src, &bounds, paste_min, &excluded)
                            .map_err(|e| js_err(&ctx, e))?;
                        run_guard
                            .check_blocks(entry.schem.total_blocks().max(0) as usize)
                            .map_err(|e| js_err(&ctx, e))?;
                    }
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildFillExpr",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      bounds: Array<'js>,
                      expr: String,
                      palette: Array<'js>|
                      -> JsResult<u32> {
                    if bounds.len() != 6 {
                        return Err(js_err(
                            &ctx,
                            "fillExpr bounds must be [minX, minY, minZ, maxX, maxY, maxZ]",
                        ));
                    }
                    let min_x: i32 = bounds.get(0)?;
                    let min_y: i32 = bounds.get(1)?;
                    let min_z: i32 = bounds.get(2)?;
                    let max_x: i32 = bounds.get(3)?;
                    let max_y: i32 = bounds.get(4)?;
                    let max_z: i32 = bounds.get(5)?;
                    let mut pal_blocks = Vec::with_capacity(palette.len());
                    for i in 0..palette.len() {
                        let s: String = palette.get(i)?;
                        pal_blocks.push(normalize_block_id(&s));
                    }
                    let prog = ExprProgram::compile(&expr, &[]).map_err(|e| js_err(&ctx, e))?;
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let vol = run_guard
                        .check_box_volume(
                            (min_x.min(max_x), min_y.min(max_y), min_z.min(max_z)),
                            (min_x.max(max_x), min_y.max(max_y), min_z.max(max_z)),
                        )
                        .map_err(|e| js_err(&ctx, e))?;
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds(
                            (min_x.min(max_x), min_y.min(max_y), min_z.min(max_z)),
                            (min_x.max(max_x), min_y.max(max_y), min_z.max(max_z)),
                            vol,
                            &run_guard,
                        )
                        .map_err(|e| js_err(&ctx, e))?;
                    let schem = entry.schem_mut();
                    schem
                        .default_region
                        .ensure_bounds((min_x, min_y, min_z), (max_x, max_y, max_z));
                    let pids: Vec<usize> = pal_blocks
                        .iter()
                        .map(|b| {
                            let st = BlockState::from_block_string(b)
                                .unwrap_or_else(|_| BlockState::new(b.as_str()));
                            schem.default_region.get_or_insert_palette_by_state(&st)
                        })
                        .collect();
                    let mut placed = 0u32;
                    let mut evals = 0usize;
                    for y in min_y..=max_y {
                        run_guard.check().map_err(|e| js_err(&ctx, e))?;
                        for z in min_z..=max_z {
                            for x in min_x..=max_x {
                                evals += 1;
                                if evals & 1023 == 0 {
                                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                                }
                                let v = prog.eval_f32(x as f32, y as f32, z as f32, &|_, _, _, _| 0.0);
                                let idx = v.floor() as i32;
                                if idx >= 1 && (idx as usize) <= pids.len() {
                                    schem.default_region.set_block_at_index_unchecked(
                                        pids[(idx - 1) as usize],
                                        x,
                                        y,
                                        z,
                                    );
                                    placed += 1;
                                }
                            }
                        }
                    }
                    run_guard
                        .check_blocks(entry.schem.total_blocks().max(0) as usize)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(placed)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildReplace",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, mapping_json: String| -> JsResult<u32> {
                    let raw: HashMap<String, String> =
                        serde_json::from_str(&mapping_json).map_err(|e| js_err(&ctx, e))?;
                    let map: HashMap<String, BlockState> = raw
                        .into_iter()
                        .map(|(k, v)| {
                            let nk = normalize_block_id(&k);
                            let nv = normalize_block_id(&v);
                            let st = BlockState::from_block_string(&nv)
                                .unwrap_or_else(|_| BlockState::new(nv));
                            (nk, st)
                        })
                        .collect();
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .prepare_cow_clone(&run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    entry.palette_cache.clear();
                    let schem = entry.schem_mut();
                    let mut edits: Vec<(BlockPosition, BlockState)> = Vec::new();
                    for (i, (pos, b)) in schem.iter_blocks().enumerate() {
                        if i & 4095 == 0 {
                            run_guard.check().map_err(|e| js_err(&ctx, e))?;
                        }
                        if let Some(to) = map
                            .get(b.get_name())
                            .or_else(|| map.get(&b.to_string()))
                        {
                            edits.push((pos, to.clone()));
                        }
                    }
                    let count = edits.len() as u32;
                    for (i, (p, to)) in edits.into_iter().enumerate() {
                        if i & 4095 == 0 {
                            run_guard.check().map_err(|e| js_err(&ctx, e))?;
                        }
                        schem.set_block(p.x, p.y, p.z, &to);
                    }
                    Ok(count)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildCounts",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, include_air: bool, with_facts: bool| -> JsResult<String> {
                    let guard = st.borrow();
                    let schem = guard.get_schem(&id).map_err(|e| js_err(&ctx, e))?;
                    let mut counts: HashMap<String, usize> = HashMap::new();
                    for (state, n) in schem.count_block_types() {
                        let name = state.get_name();
                        let is_air = nucleation::blockpedia::get_block(name)
                            .is_some_and(|f| f.kind == "minecraft:air");
                        if !include_air && is_air {
                            continue;
                        }
                        *counts.entry(name.to_owned()).or_insert(0) += n;
                    }
                    let mut items: Vec<JsonValue> = counts
                        .into_iter()
                        .map(|(block, count)| {
                            if with_facts {
                                let facts: JsonValue = nucleation::blockpedia::facts_json::block_facts_json(&block)
                                    .and_then(|s| serde_json::from_str(&s).ok())
                                    .unwrap_or(JsonValue::Null);
                                serde_json::json!({
                                    "block": block,
                                    "count": count,
                                    "facts": facts,
                                })
                            } else {
                                serde_json::json!({ "block": block, "count": count })
                            }
                        })
                        .collect();
                    items.sort_by(|a, b| {
                        b["count"]
                            .as_u64()
                            .unwrap_or(0)
                            .cmp(&a["count"].as_u64().unwrap_or(0))
                            .then_with(|| {
                                a["block"]
                                    .as_str()
                                    .unwrap_or("")
                                    .cmp(b["block"].as_str().unwrap_or(""))
                            })
                    });
                    serde_json::to_string(&items).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildBlockCount",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<i32> {
                let guard = st.borrow();
                let schem = guard.get_schem(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(schem.total_blocks())
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildFlipX",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<bool> {
                let mut guard = st.borrow_mut();
                let run_guard = Arc::clone(&guard.guard);
                let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                entry
                    .prepare_cow_clone(&run_guard)
                    .map_err(|e| js_err(&ctx, e))?;
                entry
                    .schem_mut()
                    .flip_schematic_x()
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildFlipZ",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<bool> {
                let mut guard = st.borrow_mut();
                let run_guard = Arc::clone(&guard.guard);
                let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                entry
                    .prepare_cow_clone(&run_guard)
                    .map_err(|e| js_err(&ctx, e))?;
                entry
                    .schem_mut()
                    .flip_schematic_z()
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "buildTranslate",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, dx: i32, dy: i32, dz: i32| -> JsResult<bool> {
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .prepare_cow_clone(&run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    entry
                        .schem_mut()
                        .translate_schematic(dx, dy, dz)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(true)
                },
            )?,
        )?;
    }

    // __flow build extensions
    {
        let st = Rc::clone(&store);
        flow.set(
            "buildRotate",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, axis: String, deg: i32| -> JsResult<bool> {
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .prepare_cow_clone(&run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let schem = entry.schem_mut();
                    match axis.as_str() {
                        "x" => schem.rotate_schematic_x(deg),
                        "z" => schem.rotate_schematic_z(deg),
                        _ => schem.rotate_schematic_y(deg),
                    }
                    .map_err(|e| js_err(&ctx, e))?;
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildSetBlocks",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, positions: Array<'js>, block: String| -> JsResult<bool> {
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let len = positions.len();
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    run_guard
                        .check_blocks(len)
                        .map_err(|e| js_err(&ctx, e))?;
                    let mut coords: Vec<(i32, i32, i32)> = Vec::with_capacity(len.min(65_536));
                    let mut min_b = (i32::MAX, i32::MAX, i32::MAX);
                    let mut max_b = (i32::MIN, i32::MIN, i32::MIN);
                    for i in 0..len {
                        if i & 1023 == 0 {
                            run_guard.check().map_err(|e| js_err(&ctx, e))?;
                        }
                        let item: JsValue<'js> = positions.get(i)?;
                        let pt = if let Some(arr) = item.as_array() {
                            Some((arr.get(0)?, arr.get(1)?, arr.get(2)?))
                        } else if let Some(obj) = item.as_object() {
                            Some((obj.get("x")?, obj.get("y")?, obj.get("z")?))
                        } else {
                            None
                        };
                        if let Some((x, y, z)) = pt {
                            min_b = (min_b.0.min(x), min_b.1.min(y), min_b.2.min(z));
                            max_b = (max_b.0.max(x), max_b.1.max(y), max_b.2.max(z));
                            coords.push((x, y, z));
                        }
                    }
                    if coords.is_empty() {
                        return Ok(true);
                    }
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry.write_counter += coords.len();
                    entry
                        .reserve_for_bounds(min_b, max_b, coords.len(), &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let norm = normalize_block_id(&block);
                    let schem = entry.schem_mut();
                    let state = BlockState::from_block_string(&norm)
                        .unwrap_or_else(|_| BlockState::new(norm));
                    for (i, (x, y, z)) in coords.into_iter().enumerate() {
                        if i & 1023 == 0 {
                            run_guard.check().map_err(|e| js_err(&ctx, e))?;
                        }
                        schem.set_block(x, y, z, &state);
                    }
                    run_guard
                        .check_blocks(entry.schem.total_blocks().max(0) as usize)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildSetBlockEntity",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      x: i32,
                      y: i32,
                      z: i32,
                      entity_id: String,
                      snbt: String|
                      -> JsResult<bool> {
                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    let pre_charge = snbt.len().saturating_mul(2).max(128);
                    run_guard
                        .reserve_host_bytes(pre_charge)
                        .map_err(|e| js_err(&ctx, e))?;
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds((x, y, z), (x, y, z), 1, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let compound =
                        quartz_nbt::snbt::parse(&snbt).map_err(|e| js_err(&ctx, e))?;
                    let nbt = NbtMap::from_quartz_nbt(&compound);
                    let mut be = BlockEntity::new(normalize_block_id(&entity_id), (x, y, z));
                    be.set_nbt(nbt);
                    let actual = RunGuard::estimate_block_entity_bytes(&be);
                    if actual > pre_charge {
                        run_guard
                            .reserve_host_bytes(actual - pre_charge)
                            .map_err(|e| js_err(&ctx, e))?;
                    }
                    entry
                        .schem_mut()
                        .set_block_entity(BlockPosition { x, y, z }, be);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildSetBarrelSignal",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      x: i32,
                      y: i32,
                      z: i32,
                      raw_signal: f64,
                      raw_facing: String|
                      -> JsResult<bool> {
                    use crate::containers::{build_container_block_entity, items_for_signal};
                    let sig = raw_signal.round().clamp(0.0, 15.0) as u8;
                    let facing = match raw_facing.as_str() {
                        "down" | "north" | "south" | "east" | "west" => raw_facing.as_str(),
                        _ => "up",
                    };
                    let slots = items_for_signal(27, sig, "minecraft:redstone");
                    let be = build_container_block_entity(
                        "minecraft:barrel",
                        (x, y, z),
                        &slots,
                        None,
                        None,
                    );

                    let mut guard = st.borrow_mut();
                    let run_guard = Arc::clone(&guard.guard);
                    run_guard
                        .reserve_host_bytes(RunGuard::estimate_block_entity_bytes(&be))
                        .map_err(|e| js_err(&ctx, e))?;
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds((x, y, z), (x, y, z), 1, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let schem = entry.schem_mut();
                    schem
                        .set_block_from_string(
                            x,
                            y,
                            z,
                            &format!("minecraft:barrel[facing={facing},open=false]"),
                        )
                        .map_err(|e| js_err(&ctx, e))?;
                    schem.set_block_entity(BlockPosition { x, y, z }, be);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildSetContainer",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      x: i32,
                      y: i32,
                      z: i32,
                      spec_json: String|
                      -> JsResult<bool> {
                    use crate::containers::{
                        build_container_block_entity, container_spec_for_block, items_for_signal,
                        parse_container_items_json,
                    };
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let pre_charge = spec_json.len().max(128);
                    run_guard
                        .reserve_host_bytes(pre_charge)
                        .map_err(|e| js_err(&ctx, e))?;
                    let spec_val: JsonValue =
                        serde_json::from_str(&spec_json).unwrap_or(JsonValue::Null);
                    let block = spec_val
                        .get("block")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("minecraft:chest");
                    let norm_block = normalize_block_id(block);
                    let spec = container_spec_for_block(&norm_block);
                    let opts = spec_val.get("opts").unwrap_or(&JsonValue::Null);
                    let items_val = spec_val.get("items").unwrap_or(&JsonValue::Null);

                    let slots = if let Some(sig) = opts.get("signal").and_then(JsonValue::as_f64) {
                        let filler = opts
                            .get("signalItem")
                            .or_else(|| opts.get("filler"))
                            .and_then(JsonValue::as_str)
                            .unwrap_or("minecraft:redstone");
                        items_for_signal(spec.slots, sig.round().clamp(0.0, 15.0) as u8, filler)
                    } else {
                        parse_container_items_json(items_val, spec.slots)
                            .map_err(|e| js_err(&ctx, e))?
                    };

                    let custom_name = opts
                        .get("name")
                        .or_else(|| opts.get("customName"))
                        .and_then(JsonValue::as_str);
                    let lock = opts.get("lock").and_then(JsonValue::as_str);
                    let be = build_container_block_entity(
                        spec.entity_id,
                        (x, y, z),
                        &slots,
                        custom_name,
                        lock,
                    );
                    let actual = RunGuard::estimate_block_entity_bytes(&be);
                    if actual > pre_charge {
                        run_guard
                            .reserve_host_bytes(actual - pre_charge)
                            .map_err(|e| js_err(&ctx, e))?;
                    }

                    let mut guard = st.borrow_mut();
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds((x, y, z), (x, y, z), 1, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let schem = entry.schem_mut();
                    schem
                        .set_block_from_string(x, y, z, &norm_block)
                        .map_err(|e| js_err(&ctx, e))?;
                    schem.set_block_entity(BlockPosition { x, y, z }, be);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        flow.set(
            "buildComparatorSignal",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, slots: i32, items_json: String| -> JsResult<i32> {
                    use crate::containers::{comparator_signal, parse_container_items_json};
                    let slot_count = slots.max(0) as usize;
                    let items_val: JsonValue =
                        serde_json::from_str(&items_json).unwrap_or(JsonValue::Null);
                    let parsed = parse_container_items_json(&items_val, slot_count.max(27))
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(comparator_signal(slot_count, &parsed) as i32)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildSetJukebox",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, x: i32, y: i32, z: i32, disc: String| -> JsResult<bool> {
                    use crate::containers::build_jukebox_block_entity;
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let pre_charge = disc.len().max(128);
                    run_guard
                        .reserve_host_bytes(pre_charge)
                        .map_err(|e| js_err(&ctx, e))?;
                    let (block_state, be) = build_jukebox_block_entity((x, y, z), &disc);
                    let actual = RunGuard::estimate_block_entity_bytes(&be);
                    if actual > pre_charge {
                        run_guard
                            .reserve_host_bytes(actual - pre_charge)
                            .map_err(|e| js_err(&ctx, e))?;
                    }
                    let mut guard = st.borrow_mut();
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds((x, y, z), (x, y, z), 1, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let schem = entry.schem_mut();
                    schem
                        .set_block_from_string(x, y, z, &block_state)
                        .map_err(|e| js_err(&ctx, e))?;
                    schem.set_block_entity(BlockPosition { x, y, z }, be);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildSetLectern",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      x: i32,
                      y: i32,
                      z: i32,
                      pages_json: String,
                      opts_json: String|
                      -> JsResult<bool> {
                    use crate::containers::build_lectern_block_entity;
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let pre_charge = pages_json.len().saturating_add(opts_json.len()).max(128);
                    run_guard
                        .reserve_host_bytes(pre_charge)
                        .map_err(|e| js_err(&ctx, e))?;
                    let pages_val: JsonValue =
                        serde_json::from_str(&pages_json).unwrap_or(JsonValue::Null);
                    let pages: Vec<String> = match pages_val {
                        JsonValue::Array(arr) => arr
                            .into_iter()
                            .map(|v| match v {
                                JsonValue::String(s) => s,
                                other => other.to_string(),
                            })
                            .collect(),
                        JsonValue::String(s) if !s.is_empty() => vec![s],
                        _ => Vec::new(),
                    };
                    let opts: JsonValue =
                        serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let title = opts.get("title").and_then(JsonValue::as_str).unwrap_or("Book");
                    let author = opts.get("author").and_then(JsonValue::as_str).unwrap_or("Builder");
                    let facing = opts.get("facing").and_then(JsonValue::as_str).unwrap_or("north");
                    let page = opts.get("page").and_then(JsonValue::as_u64).unwrap_or(1) as usize;

                    let (block_state, be) =
                        build_lectern_block_entity((x, y, z), &pages, title, author, facing, page);
                    let actual = RunGuard::estimate_block_entity_bytes(&be);
                    if actual > pre_charge {
                        run_guard
                            .reserve_host_bytes(actual - pre_charge)
                            .map_err(|e| js_err(&ctx, e))?;
                    }
                    let mut guard = st.borrow_mut();
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds((x, y, z), (x, y, z), 1, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let schem = entry.schem_mut();
                    schem
                        .set_block_from_string(x, y, z, &block_state)
                        .map_err(|e| js_err(&ctx, e))?;
                    schem.set_block_entity(BlockPosition { x, y, z }, be);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildSetSign",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      x: i32,
                      y: i32,
                      z: i32,
                      lines_json: String,
                      opts_json: String|
                      -> JsResult<bool> {
                    use crate::containers::build_sign_block_entity;
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let pre_charge = lines_json.len().saturating_add(opts_json.len()).max(128);
                    run_guard
                        .reserve_host_bytes(pre_charge)
                        .map_err(|e| js_err(&ctx, e))?;
                    let parse_lines = |v: &JsonValue| -> Vec<String> {
                        match v {
                            JsonValue::Array(arr) => arr
                                .iter()
                                .take(4)
                                .map(|el| match el {
                                    JsonValue::String(s) => s.clone(),
                                    JsonValue::Null => String::new(),
                                    other => other.to_string(),
                                })
                                .collect(),
                            JsonValue::String(s) => {
                                s.lines().take(4).map(str::to_owned).collect()
                            }
                            _ => Vec::new(),
                        }
                    };
                    let lines_val: JsonValue =
                        serde_json::from_str(&lines_json).unwrap_or(JsonValue::Null);
                    let opts: JsonValue =
                        serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let front_lines = parse_lines(&lines_val);
                    let back_lines = opts
                        .get("backLines")
                        .or_else(|| opts.get("back"))
                        .map(parse_lines)
                        .unwrap_or_default();
                    let wood = opts.get("wood").and_then(JsonValue::as_str).unwrap_or("oak");
                    let wall = opts.get("wall").and_then(JsonValue::as_bool).unwrap_or(false);
                    let hanging = opts.get("hanging").and_then(JsonValue::as_bool).unwrap_or(false);
                    let facing = opts.get("facing").and_then(JsonValue::as_str).unwrap_or("north");
                    let rotation = opts.get("rotation").and_then(JsonValue::as_i64).unwrap_or(0) as i32;
                    let color = opts.get("color").and_then(JsonValue::as_str).unwrap_or("black");
                    let glowing = opts.get("glowing").and_then(JsonValue::as_bool).unwrap_or(false);
                    let waxed = opts.get("waxed").and_then(JsonValue::as_bool).unwrap_or(false);

                    let (block_state, be) = build_sign_block_entity(
                        (x, y, z),
                        &front_lines,
                        &back_lines,
                        wood,
                        wall,
                        hanging,
                        facing,
                        rotation,
                        color,
                        glowing,
                        waxed,
                    );
                    let actual = RunGuard::estimate_block_entity_bytes(&be);
                    if actual > pre_charge {
                        run_guard
                            .reserve_host_bytes(actual - pre_charge)
                            .map_err(|e| js_err(&ctx, e))?;
                    }
                    let mut guard = st.borrow_mut();
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .reserve_for_bounds((x, y, z), (x, y, z), 1, &run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let schem = entry.schem_mut();
                    schem
                        .set_block_from_string(x, y, z, &block_state)
                        .map_err(|e| js_err(&ctx, e))?;
                    schem.set_block_entity(BlockPosition { x, y, z }, be);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildSetItemFrame",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      x: i32,
                      y: i32,
                      z: i32,
                      item: String,
                      opts_json: String|
                      -> JsResult<bool> {
                    use crate::containers::build_item_frame_entity;
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let pre_charge = item.len().saturating_add(opts_json.len()).max(128);
                    run_guard
                        .reserve_host_bytes(pre_charge)
                        .map_err(|e| js_err(&ctx, e))?;
                    let opts: JsonValue =
                        serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let facing = opts.get("facing").and_then(JsonValue::as_str).unwrap_or("north");
                    let rotation = opts.get("rotation").and_then(JsonValue::as_i64).unwrap_or(0) as i32;
                    let glowing = opts.get("glowing").and_then(JsonValue::as_bool).unwrap_or(false);
                    let invisible = opts.get("invisible").and_then(JsonValue::as_bool).unwrap_or(false);
                    let fixed = opts.get("fixed").and_then(JsonValue::as_bool).unwrap_or(false);
                    let custom_name = opts
                        .get("name")
                        .or_else(|| opts.get("customName"))
                        .and_then(JsonValue::as_str);

                    let entity = build_item_frame_entity(
                        (x, y, z),
                        &item,
                        facing,
                        rotation,
                        glowing,
                        invisible,
                        fixed,
                        custom_name,
                    );
                    let actual = RunGuard::estimate_entity_bytes(&entity);
                    if actual > pre_charge {
                        run_guard
                            .reserve_host_bytes(actual - pre_charge)
                            .map_err(|e| js_err(&ctx, e))?;
                    }
                    let mut guard = st.borrow_mut();
                    let entry = guard.get_schem_entry_mut(&id).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .prepare_cow_clone(&run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    entry.schem_mut().add_entity(entity);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildGetContainer",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, x: i32, y: i32, z: i32| -> JsResult<String> {
                    use crate::containers::read_container_json;
                    let guard = st.borrow();
                    let schem = guard.get_schem(&id).map_err(|e| js_err(&ctx, e))?;
                    let val = read_container_json(&schem, x, y, z).unwrap_or(JsonValue::Null);
                    serde_json::to_string(&val).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildGetBlockEntity",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, x: i32, y: i32, z: i32| -> JsResult<String> {
                    use crate::containers::read_block_entity_json;
                    let guard = st.borrow();
                    let schem = guard.get_schem(&id).map_err(|e| js_err(&ctx, e))?;
                    let val = read_block_entity_json(&schem, x, y, z).unwrap_or(JsonValue::Null);
                    serde_json::to_string(&val).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildItemCounts",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                    use crate::containers::collect_item_counts;
                    let guard = st.borrow();
                    let schem = guard.get_schem(&id).map_err(|e| js_err(&ctx, e))?;
                    let rows: Vec<JsonValue> = collect_item_counts(&schem)
                        .into_iter()
                        .map(|(item, count)| serde_json::json!({ "item": item, "count": count }))
                        .collect();
                    serde_json::to_string(&rows).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "decodeSchematic",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, raw: JsValue<'js>, format: String| -> JsResult<String> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let bytes: Vec<u8> = if let Some(ta) = raw.as_object().and_then(|o| TypedArray::<u8>::from_object(o.clone()).ok()) {
                        let slice = unsafe { ta.as_bytes() }.unwrap_or(&[]);
                        run_guard.check_asset_bytes(slice.len()).map_err(|e| js_err(&ctx, e))?;
                        slice.to_vec()
                    } else if let Some(s) = raw.as_string() {
                        let b64 = s.to_string()?;
                        let est = (b64.len() / 4).saturating_mul(3);
                        run_guard.check_asset_bytes(est).map_err(|e| js_err(&ctx, e))?;
                        let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
                        base64::engine::general_purpose::STANDARD
                            .decode(clean)
                            .map_err(|e| js_err(&ctx, e))?
                    } else {
                        return Err(js_err(&ctx, "Build.fromBytes expects Uint8Array or base64 string"));
                    };
                    let limits = run_guard.decode_limits();
                    let schem = match format.to_lowercase().as_str() {
                        "schem" | "sponge" => schematic::from_schematic_bounded(&bytes, &limits)
                            .map_err(|e| {
                                js_err(
                                    &ctx,
                                    crate::error::format_schematic_decode_error(&e, &bytes, &limits),
                                )
                            })?,
                        "litematic" => litematic::from_litematic_bounded(&bytes, &limits)
                            .map_err(|e| {
                                js_err(
                                    &ctx,
                                    crate::error::format_schematic_decode_error(&e, &bytes, &limits),
                                )
                            })?,
                        _ => {
                            let mgr = manager::get_manager();
                            let guard = mgr.lock().map_err(|e| js_err(&ctx, e))?;
                            guard.read_bounded(&bytes, &limits).map_err(|e| {
                                js_err(
                                    &ctx,
                                    crate::error::format_schematic_decode_error(&e, &bytes, &limits),
                                )
                            })?
                        }
                    };
                    run_guard
                        .check_and_charge_schematic(&schem)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(st.borrow_mut().insert_schematic(Arc::new(schem)))
                },
            )?,
        )?;
    }

    Ok(())
}

// ── Grid2D ──────────────────────────────────────────────────────────────────

fn install_grid_bindings<'js>(
    ctx: &Ctx<'js>,
    nuc: &Object<'js>,
    flow: &Object<'js>,
    store: Rc<RefCell<HostStore>>,
) -> JsResult<()> {
    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridCreate",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, w: i32, h: i32, fill: f64| -> JsResult<String> {
                    let wu = w.max(1) as usize;
                    let hu = h.max(1) as usize;
                    st.borrow()
                        .guard
                        .check_grid_dims(wu, hu)
                        .map_err(|e| js_err(&ctx, e))?;
                    let g = Grid2D::new(wu, hu, fill as f32).map_err(|e| js_err(&ctx, e))?;
                    Ok(st.borrow_mut().insert_grid(Arc::new(g)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridFromField",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, fid: String, w: i32, h: i32, opts_json: String| -> JsResult<String> {
                    let wu = w.max(1) as usize;
                    let hu = h.max(1) as usize;
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let min_x = opts.get("minX").and_then(JsonValue::as_f64).unwrap_or(0.0) as f32;
                    let min_z = opts.get("minZ").and_then(JsonValue::as_f64).unwrap_or(0.0) as f32;
                    let y = opts.get("y").and_then(JsonValue::as_f64).unwrap_or(0.0) as f32;
                    let step = opts.get("step").and_then(JsonValue::as_f64).unwrap_or(1.0) as f32;
                    let field = st.borrow().get_field(&fid).map_err(|e| js_err(&ctx, e))?;
                    let g = grid_from_field_guarded(
                        &field,
                        min_x,
                        min_z,
                        wu,
                        hu,
                        y,
                        step,
                        &run_guard,
                    )
                    .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    Ok(st.borrow_mut().insert_grid(Arc::new(g)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridWidth",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<u32> {
                let g = st.borrow().get_grid(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(g.width() as u32)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridHeight",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<u32> {
                let g = st.borrow().get_grid(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(g.height() as u32)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "gridReadBuf",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String| -> JsResult<TypedArray<'js, f32>> {
                    let (g, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    run_guard
                        .reserve_host_bytes(g.len().saturating_mul(4))
                        .map_err(|e| js_err(&ctx, e))?;
                    TypedArray::new(ctx.clone(), g.as_slice())
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "gridWriteBuf",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, w: i32, h: i32, arr: TypedArray<'js, f32>| -> JsResult<bool> {
                    let wu = w.max(1) as usize;
                    let hu = h.max(1) as usize;
                    st.borrow()
                        .guard
                        .check_grid_dims(wu, hu)
                        .map_err(|e| js_err(&ctx, e))?;
                    let slice = unsafe { arr.as_slice() };
                    let g = Grid2D::from_slice(wu, hu, slice).map_err(|e| js_err(&ctx, e))?;
                    st.borrow_mut().grids.insert(id, Arc::new(g));
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "gridFromArray",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, w: i32, h: i32, arr: TypedArray<'js, f32>| -> JsResult<String> {
                    let wu = w.max(1) as usize;
                    let hu = h.max(1) as usize;
                    st.borrow()
                        .guard
                        .check_grid_dims(wu, hu)
                        .map_err(|e| js_err(&ctx, e))?;
                    let slice = unsafe { arr.as_slice() };
                    let g = Grid2D::from_slice(wu, hu, slice).map_err(|e| js_err(&ctx, e))?;
                    Ok(st.borrow_mut().insert_grid(Arc::new(g)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "gridToRgba",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, palette: String| -> JsResult<TypedArray<'js, u8>> {
                    let (g, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    run_guard
                        .check_grid_dims(g.width(), g.height())
                        .map_err(|e| js_err(&ctx, e))?;
                    let cmap = match palette.to_lowercase().as_str() {
                        "grayscale" | "gray" => GridColormap::Grayscale,
                        "terrain" => GridColormap::Terrain,
                        "heatmap" | "magma" => GridColormap::Heatmap,
                        _ => GridColormap::Viridis,
                    };
                    let rgba = g.to_rgba_bytes(cmap);
                    TypedArray::new(ctx.clone(), rgba)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridNormalize",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let (g, run_guard) = {
                    let st_ref = st.borrow();
                    (
                        st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                        Arc::clone(&st_ref.guard),
                    )
                };
                run_guard
                    .check_grid_dims(g.width(), g.height())
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(st.borrow_mut().insert_grid(Arc::new(g.normalize())))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridClamp",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, lo: f64, hi: f64| -> JsResult<String> {
                    let (g, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    run_guard
                        .check_grid_dims(g.width(), g.height())
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(st
                        .borrow_mut()
                        .insert_grid(Arc::new(g.clamp(lo as f32, hi as f32))))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridScaleOffset",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, mul: f64, add: f64| -> JsResult<String> {
                    let (g, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    run_guard
                        .check_grid_dims(g.width(), g.height())
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(st
                        .borrow_mut()
                        .insert_grid(Arc::new(g.scale_offset(mul as f32, add as f32))))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridTerrace",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, steps: i32| -> JsResult<String> {
                    let (g, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    run_guard
                        .check_grid_dims(g.width(), g.height())
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(st
                        .borrow_mut()
                        .insert_grid(Arc::new(g.terrace(steps.max(1) as u32))))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridBlur",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, r: i32| -> JsResult<String> {
                    let (g, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let blurred = grid_blur_guarded(&g, r.max(0) as u32, &run_guard)
                        .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    Ok(st.borrow_mut().insert_grid(Arc::new(blurred)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridErode",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, iters: i32, talus: f64, rate: f64| -> JsResult<String> {
                    let (g, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let cur = grid_erode_guarded(
                        &g,
                        iters.max(0) as u32,
                        talus as f32,
                        rate as f32,
                        &run_guard,
                    )
                    .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    Ok(st.borrow_mut().insert_grid(Arc::new(cur)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridCombine",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, a_id: String, b_id: String, op: String, t: f64| -> JsResult<String> {
                    let (a, b, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&a_id).map_err(|e| js_err(&ctx, e))?,
                            st_ref.get_grid(&b_id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    run_guard
                        .check_grid_dims(a.width(), a.height())
                        .map_err(|e| js_err(&ctx, e))?;
                    let res = match op.as_str() {
                        "add" => a.add_grid(&b),
                        "sub" => a.sub_grid(&b),
                        "mul" => a.mul_grid(&b),
                        "min" => a.min_grid(&b),
                        "max" => a.max_grid(&b),
                        _ => a.lerp_grid(&b, t as f32),
                    }
                    .map_err(|e| js_err(&ctx, e))?;
                    Ok(st.borrow_mut().insert_grid(Arc::new(res)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridToHeightmap",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, opts_json: String| -> JsResult<String> {
                    let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let amp = opts.get("amplitude").and_then(JsonValue::as_f64).unwrap_or(24.0) as f32;
                    let base_y = opts.get("baseY").and_then(JsonValue::as_i64).unwrap_or(0) as i32;
                    let water_y = opts.get("waterY").and_then(JsonValue::as_i64).unwrap_or(6) as i32;
                    let surface = normalize_block_id(
                        opts.get("surface").and_then(JsonValue::as_str).unwrap_or("grass_block"),
                    );
                    let subsurface = normalize_block_id(
                        opts.get("subsurface").and_then(JsonValue::as_str).unwrap_or("dirt"),
                    );
                    let deep = normalize_block_id(
                        opts.get("deep").and_then(JsonValue::as_str).unwrap_or("stone"),
                    );
                    let water = match opts.get("water") {
                        Some(JsonValue::Bool(false)) => String::new(),
                        Some(JsonValue::String(s)) => normalize_block_id(s),
                        _ => "minecraft:water".to_owned(),
                    };
                    let (g, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let schem = grid_to_heightmap_guarded(
                        &g,
                        amp,
                        base_y,
                        water_y,
                        &surface,
                        &subsurface,
                        &deep,
                        &water,
                        &run_guard,
                    )
                    .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    Ok(st.borrow_mut().insert_schematic(Arc::new(schem)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "gridToBiomes",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, mid: String, opts_json: String| -> JsResult<String> {
                    let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let amp = opts.get("amplitude").and_then(JsonValue::as_f64).unwrap_or(28.0) as f32;
                    let base_y = opts.get("baseY").and_then(JsonValue::as_i64).unwrap_or(0) as i32;
                    let water_y = opts.get("waterY").and_then(JsonValue::as_i64).unwrap_or(8) as i32;
                    let water = match opts.get("water") {
                        Some(JsonValue::Bool(false)) => String::new(),
                        Some(JsonValue::String(s)) => normalize_block_id(s),
                        _ => "minecraft:water".to_owned(),
                    };
                    let mut rules = Vec::new();
                    if let Some(arr) = opts.get("biomes").and_then(JsonValue::as_array) {
                        for item in arr {
                            let surface = normalize_block_id(
                                item.get("surface").and_then(JsonValue::as_str).unwrap_or("grass_block"),
                            );
                            let subsurface = item
                                .get("subsurface")
                                .and_then(JsonValue::as_str)
                                .map(normalize_block_id);
                            let deep = item
                                .get("deep")
                                .and_then(JsonValue::as_str)
                                .map(normalize_block_id);
                            let underwater_floor = item
                                .get("underwater_floor")
                                .and_then(JsonValue::as_str)
                                .map(normalize_block_id);
                            rules.push(BiomeRule {
                                min_elev: item.get("min_elev").and_then(JsonValue::as_f64).map(|v| v as f32),
                                max_elev: item.get("max_elev").and_then(JsonValue::as_f64).map(|v| v as f32),
                                min_moist: item.get("min_moist").and_then(JsonValue::as_f64).map(|v| v as f32),
                                max_moist: item.get("max_moist").and_then(JsonValue::as_f64).map(|v| v as f32),
                                surface,
                                subsurface,
                                deep,
                                subsurface_depth: item
                                    .get("subsurface_depth")
                                    .and_then(JsonValue::as_i64)
                                    .map(|v| v as i32),
                                underwater_floor,
                            });
                        }
                    }
                    let (elev, moist, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_grid(&id).map_err(|e| js_err(&ctx, e))?,
                            st_ref.get_grid(&mid).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let schem = grid_to_biomes_guarded(
                        &elev,
                        &moist,
                        amp,
                        base_y,
                        water_y,
                        &water,
                        &rules,
                        &run_guard,
                    )
                    .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    Ok(st.borrow_mut().insert_schematic(Arc::new(schem)))
                },
            )?,
        )?;
    }

    Ok(())
}

// ── Field, Material, VoxelPipeline ──────────────────────────────────────────

fn install_field_material_bindings<'js>(
    ctx: &Ctx<'js>,
    nuc: &Object<'js>,
    store: Rc<RefCell<HostStore>>,
) -> JsResult<()> {
    macro_rules! field_ctor {
        ($name:literal, $closure:expr) => {{
            let st = Rc::clone(&store);
            nuc.set(
                $name,
                Function::new(ctx.clone(), $closure(st))?,
            )?;
        }};
    }

    field_ctor!("fieldSphere", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, r: f64| -> JsResult<String> {
        let f = Field::sphere(r as f32).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(f)))
    });
    field_ctor!("fieldBox", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, hx: f64, hy: f64, hz: f64, round: f64| -> JsResult<String> {
        let f = Field::box_shape([hx as f32, hy as f32, hz as f32], round as f32).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(f)))
    });
    field_ctor!("fieldEllipsoid", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, rx: f64, ry: f64, rz: f64| -> JsResult<String> {
        let f = Field::ellipsoid([rx as f32, ry as f32, rz as f32]).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(f)))
    });
    field_ctor!("fieldCylinder", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, r: f64, hh: f64| -> JsResult<String> {
        let f = Field::capped_cylinder(r as f32, hh as f32).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(f)))
    });
    field_ctor!("fieldTorus", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, maj: f64, min: f64| -> JsResult<String> {
        let f = Field::torus(maj as f32, min as f32).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(f)))
    });
    field_ctor!("fieldPerlin2", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, freq: f64, seed: i32, octaves: i32| -> JsResult<String> {
        let f = Field::perlin_fbm2(freq as f32, seed, octaves.max(1) as u32).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(f)))
    });
    field_ctor!("fieldPerlin3", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, freq: f64, seed: i32, octaves: i32| -> JsResult<String> {
        let f = Field::perlin_fbm3(freq as f32, seed, octaves.max(1) as u32).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(f)))
    });
    field_ctor!("fieldExpr", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, src: String, bounds_json: String| -> JsResult<String> {
        let bounds = if !bounds_json.is_empty() {
            let arr: Vec<f32> = serde_json::from_str(&bounds_json).unwrap_or_default();
            if arr.len() == 6 {
                Some(Aabb { min: [arr[0], arr[1], arr[2]], max: [arr[3], arr[4], arr[5]] })
            } else {
                None
            }
        } else {
            None
        };
        let f = Field::expr_with(&src, &[], bounds, DistanceKind::Implicit).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(f)))
    });
    field_ctor!("fieldTranslate", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, id: String, dx: f64, dy: f64, dz: f64| -> JsResult<String> {
        let f = st.borrow().get_field(&id).map_err(|e| js_err(&ctx, e))?;
        let out = f.translate([dx as f32, dy as f32, dz as f32]).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(out)))
    });
    field_ctor!("fieldRotate", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, id: String, rx: f64, ry: f64, rz: f64| -> JsResult<String> {
        let f = st.borrow().get_field(&id).map_err(|e| js_err(&ctx, e))?;
        let out = f.rotate([rx as f32, ry as f32, rz as f32]).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(out)))
    });
    field_ctor!("fieldScale", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, id: String, sc: f64| -> JsResult<String> {
        let f = st.borrow().get_field(&id).map_err(|e| js_err(&ctx, e))?;
        let out = f.scale(sc as f32).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(out)))
    });
    field_ctor!("fieldShell", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, id: String, t: f64| -> JsResult<String> {
        let f = st.borrow().get_field(&id).map_err(|e| js_err(&ctx, e))?;
        let out = f.shell(t as f32).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(out)))
    });
    field_ctor!("fieldAddConst", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, id: String, v: f64| -> JsResult<String> {
        let f = st.borrow().get_field(&id).map_err(|e| js_err(&ctx, e))?;
        let c = Field::constant(v as f32).map_err(|e| js_err(&ctx, e))?;
        let out = f.add(&c);
        Ok(st.borrow_mut().insert_field(Arc::new(out)))
    });
    field_ctor!("fieldDisplace", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, id: String, nid: String, amp: f64| -> JsResult<String> {
        let f = st.borrow().get_field(&id).map_err(|e| js_err(&ctx, e))?;
        let n = st.borrow().get_field(&nid).map_err(|e| js_err(&ctx, e))?;
        let out = f.displace(&n, amp as f32).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(out)))
    });
    field_ctor!("fieldUnion", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, a: String, b: String| -> JsResult<String> {
        let fa = st.borrow().get_field(&a).map_err(|e| js_err(&ctx, e))?;
        let fb = st.borrow().get_field(&b).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(fa.union(&fb))))
    });
    field_ctor!("fieldSmoothUnion", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, a: String, b: String, k: f64| -> JsResult<String> {
        let fa = st.borrow().get_field(&a).map_err(|e| js_err(&ctx, e))?;
        let fb = st.borrow().get_field(&b).map_err(|e| js_err(&ctx, e))?;
        if !k.is_finite() || k < 0.0 {
            return Err(js_err(
                &ctx,
                "Field.smoothUnion: blend k must be finite and >= 0 (use 0 for a hard union)",
            ));
        }
        let out = if k == 0.0 {
            fa.union(&fb)
        } else {
            fa.smooth_union(&fb, k as f32).map_err(|e| js_err(&ctx, e))?
        };
        Ok(st.borrow_mut().insert_field(Arc::new(out)))
    });
    field_ctor!("fieldSubtract", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, a: String, b: String| -> JsResult<String> {
        let fa = st.borrow().get_field(&a).map_err(|e| js_err(&ctx, e))?;
        let fb = st.borrow().get_field(&b).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(fa.subtract(&fb))))
    });
    field_ctor!("fieldIntersect", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, a: String, b: String| -> JsResult<String> {
        let fa = st.borrow().get_field(&a).map_err(|e| js_err(&ctx, e))?;
        let fb = st.borrow().get_field(&b).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(fa.intersect(&fb))))
    });
    field_ctor!("fieldTag", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, id: String, t: i32| -> JsResult<String> {
        let f = st.borrow().get_field(&id).map_err(|e| js_err(&ctx, e))?;
        let out = f.tag(t.clamp(1, u16::MAX as i32) as u16).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_field(Arc::new(out)))
    });

    // Materials
    field_ctor!("matSolid", |st: Rc<RefCell<HostStore>>| move |_ctx: Ctx<'js>, block: String| -> JsResult<String> {
        let mat = Material::solid(normalize_block_id(&block));
        Ok(st.borrow_mut().insert_material(Arc::new(mat)))
    });
    field_ctor!("matWeighted", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, blocks_json: String, weights_json: String, seed: i32| -> JsResult<String> {
        let blocks: Vec<String> = serde_json::from_str(&blocks_json).map_err(|e| js_err(&ctx, e))?;
        let weights: Vec<f32> = serde_json::from_str(&weights_json).map_err(|e| js_err(&ctx, e))?;
        let entries: Vec<(BlockState, f32)> = blocks
            .into_iter()
            .zip(weights)
            .map(|(b, w)| {
                let nb = normalize_block_id(&b);
                let state = BlockState::from_block_string(&nb).unwrap_or_else(|_| BlockState::new(nb));
                (state, w)
            })
            .collect();
        let mat = Material::weighted(entries, seed).map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_material(Arc::new(mat)))
    });
    field_ctor!("matOklabGradient", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, color_a: String, color_b: String, opts_json: String| -> JsResult<String> {
        let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
        let fam = opts.get("family").and_then(JsonValue::as_str).unwrap_or("concrete");
        let mut pal = preset_to_palette(fam);
        if opts.get("dither").and_then(JsonValue::as_bool).unwrap_or(true) {
            pal = pal.dithered();
        }
        let axis = opts.get("axis").and_then(JsonValue::as_str).unwrap_or("y").to_lowercase();
        let chan = match axis.as_str() {
            "x" => Channel::WorldX,
            "z" => Channel::WorldZ,
            _ => Channel::WorldY,
        };
        let lo = opts.get("min").and_then(JsonValue::as_f64).unwrap_or(-10.0) as f32;
        let hi = opts.get("max").and_then(JsonValue::as_f64).unwrap_or(10.0) as f32;
        let ca = parse_hex_rgb(&color_a);
        let cb = parse_hex_rgb(&color_b);
        let stops = vec![
            GradientStop { position: 0.0, color: ExtendedColorData::from_rgb(ca[0], ca[1], ca[2]) },
            GradientStop { position: 1.0, color: ExtendedColorData::from_rgb(cb[0], cb[1], cb[2]) },
        ];
        let mat = Material::channel_gradient(chan, stops, lo, hi, Arc::new(pal), InterpolationSpace::Oklab)
            .map_err(|e| js_err(&ctx, e))?;
        Ok(st.borrow_mut().insert_material(Arc::new(mat)))
    });
    field_ctor!("matIslandTerrain", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>| -> JsResult<String> {
        let top_cond = Condition::exposed_face(face_mask::TOP, false)
            .and(Condition::slope_range(Some(0.0), Some(0.7)));
        let dirt_cond = Condition::depth_below_surface(Some(1), Some(2));
        let stone_mix = Material::weighted(
            vec![
                (BlockState::new("minecraft:stone"), 0.64),
                (BlockState::new("minecraft:cobblestone"), 0.20),
                (BlockState::new("minecraft:andesite"), 0.16),
            ],
            31,
        )
        .map_err(|e| js_err(&ctx, e))?;
        let mat = Material::layered(
            vec![
                MaterialLayer { condition: top_cond, material: Material::solid("minecraft:grass_block") },
                MaterialLayer { condition: dirt_cond, material: Material::solid("minecraft:dirt") },
            ],
            Some(stone_mix),
        );
        let mut guard = st.borrow_mut();
        let id = guard.insert_material(Arc::new(mat));
        guard.depth_materials.insert(id.clone());
        Ok(id)
    });
    field_ctor!("matTagMatcher", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, cases_json: String, blend: bool| -> JsResult<String> {
        let raw: HashMap<String, String> = serde_json::from_str(&cases_json).map_err(|e| js_err(&ctx, e))?;
        let mut cases = Vec::with_capacity(raw.len());
        let mut uses_depth = false;
        {
            let guard = st.borrow();
            for (k, mid) in raw {
                if let Ok(tag) = k.parse::<u16>() {
                    let m = guard.get_material(&mid).map_err(|e| js_err(&ctx, e))?;
                    if guard.depth_materials.contains(&mid) {
                        uses_depth = true;
                    }
                    cases.push((tag, m.as_ref().clone()));
                }
            }
        }
        let mat = Material::match_tag(cases, Material::solid("minecraft:stone"), blend, 41);
        let mut guard = st.borrow_mut();
        let id = guard.insert_material(Arc::new(mat));
        if uses_depth {
            guard.depth_materials.insert(id.clone());
        }
        Ok(id)
    });
    field_ctor!("voxelize", |st: Rc<RefCell<HostStore>>| move |ctx: Ctx<'js>, fid: String, mid: String, opts_json: String| -> JsResult<String> {
        let run_guard = Arc::clone(&st.borrow().guard);
        run_guard.check().map_err(|e| js_err(&ctx, e))?;
        let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
        let name = opts.get("name").and_then(JsonValue::as_str).unwrap_or("sdf_build");
        let bounds = if let Some(arr) = opts.get("bounds").and_then(JsonValue::as_array) {
            if arr.len() == 6 {
                let min = [
                    arr[0].as_f64().unwrap_or(0.0) as i32,
                    arr[1].as_f64().unwrap_or(0.0) as i32,
                    arr[2].as_f64().unwrap_or(0.0) as i32,
                ];
                let max = [
                    arr[3].as_f64().unwrap_or(0.0) as i32,
                    arr[4].as_f64().unwrap_or(0.0) as i32,
                    arr[5].as_f64().unwrap_or(0.0) as i32,
                ];
                Some(
                    SampleBounds::new_with_limits(min, max, run_guard.sdf_limits())
                        .map_err(|e| js_err(&ctx, e))?,
                )
            } else {
                None
            }
        } else {
            None
        };
        let (field, mat, needs_depth) = {
            let st_ref = st.borrow();
            (
                st_ref.get_field(&fid).map_err(|e| js_err(&ctx, e))?,
                st_ref.get_material(&mid).map_err(|e| js_err(&ctx, e))?,
                st_ref.depth_materials.contains(&mid),
            )
        };
        let pipe = VoxelPipeline::new(field.as_ref().clone(), mat.as_ref().clone());
        let schem = voxelize_field_guarded(&pipe, bounds, name, needs_depth, &run_guard)
            .map_err(|e| flow_err(&ctx, &run_guard, e))?;
        Ok(st.borrow_mut().insert_schematic(Arc::new(schem)))
    });

    Ok(())
}

// ── Palette, Sim, BuildAnimation ────────────────────────────────────────────

fn install_palette_sim_anim_bindings<'js>(
    ctx: &Ctx<'js>,
    nuc: &Object<'js>,
    flow: &Object<'js>,
    store: Rc<RefCell<HostStore>>,
) -> JsResult<()> {
    {
        let st = Rc::clone(&store);
        nuc.set(
            "palPreset",
            Function::new(ctx.clone(), move |name: String| -> String {
                let pal = preset_to_palette(&name);
                st.borrow_mut().insert_palette(Arc::new(pal))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "palFromBlocks",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, json: String| -> JsResult<String> {
                let ids: Vec<String> = serde_json::from_str(&json).map_err(|e| js_err(&ctx, e))?;
                let norm: Vec<String> = ids.iter().map(|s| normalize_block_id(s)).collect();
                let pal = BlockPalette::from_block_ids(norm.iter().map(String::as_str));
                Ok(st.borrow_mut().insert_palette(Arc::new(pal)))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "palClosest",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, r: i32, g: i32, b: i32| -> JsResult<String> {
                    let pal = st.borrow().get_palette(&id).map_err(|e| js_err(&ctx, e))?;
                    let target = ExtendedColorData::from_rgb(
                        r.clamp(0, 255) as u8,
                        g.clamp(0, 255) as u8,
                        b.clamp(0, 255) as u8,
                    );
                    Ok(pal
                        .find_closest(&target)
                        .unwrap_or_else(|| "minecraft:stone".to_owned()))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "palImageToSchematic",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      rgba: TypedArray<'js, u8>,
                      w: i32,
                      h: i32,
                      opts_json: String|
                      -> JsResult<String> {
                    let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let (pal, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_palette(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let wu = w.max(1) as usize;
                    let hu = h.max(1) as usize;
                    let bytes = unsafe { rgba.as_bytes() }
                        .ok_or_else(|| js_err(&ctx, "detached Uint8Array"))?;
                    let orient = match opts
                        .get("orientation")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("wall_xy")
                        .to_lowercase()
                        .as_str()
                    {
                        "floor_xz" | "floor" => ImageOrientation::FloorXz,
                        "wall_zy" => ImageOrientation::WallZy,
                        _ => ImageOrientation::WallXy,
                    };
                    let dither = match opts
                        .get("dither")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("floyd_steinberg")
                        .to_lowercase()
                        .as_str()
                    {
                        "none" | "off" => ImageDither::None,
                        "bayer4" | "bayer" => ImageDither::Bayer4,
                        _ => ImageDither::FloydSteinberg,
                    };
                    let alpha = opts
                        .get("alphaThreshold")
                        .and_then(JsonValue::as_u64)
                        .unwrap_or(128)
                        .min(255) as u8;
                    let schem = quantize_rgba_guarded(
                        &pal,
                        bytes,
                        wu,
                        hu,
                        orient,
                        dither,
                        alpha,
                        &run_guard,
                    )
                    .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    Ok(st.borrow_mut().insert_schematic(Arc::new(schem)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "palForMaterial",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, translucent: bool| -> JsResult<String> {
                    let pal = st.borrow().get_palette(&id).map_err(|e| js_err(&ctx, e))?;
                    let filtered = pal.for_material(translucent);
                    Ok(st.borrow_mut().insert_palette(Arc::new(filtered)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "palLen",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<u32> {
                let pal = st.borrow().get_palette(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(pal.len() as u32)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "palBlocks",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String| -> JsResult<Vec<String>> {
                    let pal = st.borrow().get_palette(&id).map_err(|e| js_err(&ctx, e))?;
                    Ok(pal.block_ids().map(|s| s.to_owned()).collect())
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "palSorted",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, by: String| -> JsResult<Vec<String>> {
                    let pal = st.borrow().get_palette(&id).map_err(|e| js_err(&ctx, e))?;
                    let mut items: Vec<(String, Option<ExtendedColorData>)> = pal
                        .block_ids()
                        .map(|bid| {
                            let col = blockpedia::get_block(bid)
                                .and_then(|f| f.extras.color)
                                .map(|c| c.to_extended());
                            (bid.to_owned(), col)
                        })
                        .collect();
                    match by.trim().to_ascii_lowercase().as_str() {
                        "light_to_dark" | "lightness_desc" | "desc" => {
                            items.sort_by(|a, b| {
                                let la = a.1.as_ref().map_or(0.5, |c| c.oklab[0]);
                                let lb = b.1.as_ref().map_or(0.5, |c| c.oklab[0]);
                                lb.total_cmp(&la).then_with(|| a.0.cmp(&b.0))
                            });
                        }
                        "hue" => {
                            items.sort_by(|a, b| {
                                let key = |col: &Option<ExtendedColorData>| -> (u8, f32, f32) {
                                    match col {
                                        Some(c) => {
                                            let chroma =
                                                (c.oklab[1] * c.oklab[1] + c.oklab[2] * c.oklab[2])
                                                    .sqrt();
                                            if chroma < 0.025 {
                                                // Group near-neutrals cleanly at the end by lightness
                                                (1, c.oklab[0], 0.0)
                                            } else {
                                                let mut h = c.oklab[2].atan2(c.oklab[1]);
                                                if h < 0.0 {
                                                    h += std::f32::consts::TAU;
                                                }
                                                (0, h, c.oklab[0])
                                            }
                                        }
                                        None => (2, 0.0, 0.0),
                                    }
                                };
                                let ka = key(&a.1);
                                let kb = key(&b.1);
                                ka.0.cmp(&kb.0)
                                    .then_with(|| ka.1.total_cmp(&kb.1))
                                    .then_with(|| ka.2.total_cmp(&kb.2))
                                    .then_with(|| a.0.cmp(&b.0))
                            });
                        }
                        "name" | "alpha" => {
                            items.sort_by(|a, b| a.0.cmp(&b.0));
                        }
                        _ => {
                            // Default: perceptual dark-to-light by Oklab L*
                            items.sort_by(|a, b| {
                                let la = a.1.as_ref().map_or(0.5, |c| c.oklab[0]);
                                let lb = b.1.as_ref().map_or(0.5, |c| c.oklab[0]);
                                la.total_cmp(&lb).then_with(|| a.0.cmp(&b.0))
                            });
                        }
                    }
                    Ok(items.into_iter().map(|(id, _)| id).collect())
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "palGradient",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      from_spec: String,
                      to_spec: String,
                      steps: i32|
                      -> JsResult<Vec<String>> {
                    let pal = st.borrow().get_palette(&id).map_err(|e| js_err(&ctx, e))?;
                    let n = steps.clamp(2, 64) as usize;
                    let (start_col, start_block) = resolve_palette_endpoint(&from_spec)
                        .ok_or_else(|| {
                            js_err(
                                &ctx,
                                format!("Unknown block or hex color '{from_spec}' in Palette.gradient"),
                            )
                        })?;
                    let (end_col, end_block) = resolve_palette_endpoint(&to_spec).ok_or_else(
                        || {
                            js_err(
                                &ctx,
                                format!("Unknown block or hex color '{to_spec}' in Palette.gradient"),
                            )
                        },
                    )?;
                    let ramp = PaletteGenerator::generate_gradient_palette(
                        start_col,
                        end_col,
                        n,
                        GradientMethod::LinearOklab,
                    );
                    let mut out = Vec::with_capacity(n);
                    for (idx, col) in ramp.iter().enumerate() {
                        let picked = if idx == 0 {
                            start_block.clone().unwrap_or_else(|| {
                                pal.find_closest(col)
                                    .unwrap_or_else(|| "minecraft:stone".to_owned())
                            })
                        } else if idx + 1 == n {
                            end_block.clone().unwrap_or_else(|| {
                                pal.find_closest(col)
                                    .unwrap_or_else(|| "minecraft:stone".to_owned())
                            })
                        } else {
                            pal.find_closest(col)
                                .unwrap_or_else(|| "minecraft:stone".to_owned())
                        };
                        out.push(picked);
                    }
                    Ok(out)
                },
            )?,
        )?;
    }

    // Sim
    {
        let st = Rc::clone(&store);
        nuc.set(
            "simCreate",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, bid: String, opts_json: String| -> JsResult<String> {
                    let (schem, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            Arc::clone(st_ref.get_schem(&bid).map_err(|e| js_err(&ctx, e))?),
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let opts = parse_sim_load_options(&opts_json).map_err(|e| js_err(&ctx, e))?;
                    let sim = TickSim::from_schematic_with_options(&schem, opts, &run_guard)
                        .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    Ok(st.borrow_mut().insert_sim(Arc::new(Mutex::new(sim))))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simBlockEntityAudit",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, bid: String| -> JsResult<String> {
                let schem = Arc::clone(st.borrow().get_schem(&bid).map_err(|e| js_err(&ctx, e))?);
                Ok(TickSim::block_entity_audit_json(&schem))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "simUse",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, x: i32, y: i32, z: i32| -> JsResult<bool> {
                    let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                    let mut g = sim.lock().map_err(|e| js_err(&ctx, e))?;
                    g.use_block(x, y, z);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "simPlace",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, x: i32, y: i32, z: i32, state: String| -> JsResult<String> {
                    let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                    let mut g = sim.lock().map_err(|e| js_err(&ctx, e))?;
                    g.place_block(x, y, z, &state).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "simStep",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, ticks: i32| -> JsResult<String> {
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let mut g = sim.lock().map_err(|e| js_err(&ctx, e))?;
                    let r = g.step(ticks.max(0) as u64, &run_guard).map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    serde_json::to_string(&serde_json::json!({
                        "tick": r.tick,
                        "changes": r.changes,
                        "quiescent": r.quiescent,
                        "stopped": r.stopped,
                        "refusal": r.refusal,
                    }))
                    .map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "simSettle",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, budget: i32| -> JsResult<String> {
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let mut g = sim.lock().map_err(|e| js_err(&ctx, e))?;
                    let r = g.settle(budget.max(0) as u64, &run_guard).map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    serde_json::to_string(&serde_json::json!({
                        "tick": r.tick,
                        "changes": r.changes,
                        "quiescent": r.quiescent,
                        "stopped": r.stopped,
                        "refusal": r.refusal,
                    }))
                    .map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "simGet",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, x: i32, y: i32, z: i32| -> JsResult<String> {
                    let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                    let g = sim.lock().map_err(|e| js_err(&ctx, e))?;
                    Ok(g.get_block(x, y, z))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        nuc.set(
            "simBake",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, name: String| -> JsResult<String> {
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let schem = sim
                        .lock()
                        .map_err(|e| js_err(&ctx, e))?
                        .bake(&name, &run_guard)
                        .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    Ok(st.borrow_mut().insert_schematic(Arc::new(schem)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simRecordTimeline",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                sim.lock().map_err(|e| js_err(&ctx, e))?.record_timeline();
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simStopTimeline",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                sim.lock().map_err(|e| js_err(&ctx, e))?.stop_timeline();
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simTickCount",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<f64> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(sim.lock().map_err(|e| js_err(&ctx, e))?.tick_count() as f64)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simMachineGraphJson",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let (sim, run_guard) = {
                    let st_ref = st.borrow();
                    (
                        st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                        Arc::clone(&st_ref.guard),
                    )
                };
                run_guard.check().map_err(|e| js_err(&ctx, e))?;
                let json = sim.lock().map_err(|e| js_err(&ctx, e))?.machine_graph_json();
                run_guard
                    .reserve_host_bytes(json.len())
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simTimelineActivityJson",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let (sim, run_guard) = {
                    let st_ref = st.borrow();
                    (
                        st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                        Arc::clone(&st_ref.guard),
                    )
                };
                run_guard.check().map_err(|e| js_err(&ctx, e))?;
                let json = sim
                    .lock()
                    .map_err(|e| js_err(&ctx, e))?
                    .timeline_activity_json();
                run_guard
                    .reserve_host_bytes(json.len())
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simBakeTo",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, bid: String| -> JsResult<u32> {
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let mut guard = st.borrow_mut();
                    let entry = guard.get_schem_entry_mut(&bid).map_err(|e| js_err(&ctx, e))?;
                    entry
                        .prepare_cow_clone(&run_guard)
                        .map_err(|e| js_err(&ctx, e))?;
                    let changed = sim
                        .lock()
                        .map_err(|e| js_err(&ctx, e))?
                        .bake_to(entry.schem_mut(), &run_guard)
                        .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    Ok(changed)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simOrigin",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let (x, y, z) = sim.lock().map_err(|e| js_err(&ctx, e))?.origin();
                Ok(format!("[{x},{y},{z}]"))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simSettleMode",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(sim.lock().map_err(|e| js_err(&ctx, e))?.settle_mode().as_str().to_owned())
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simMotionSemantics",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(sim.lock().map_err(|e| js_err(&ctx, e))?.motion_semantics().to_owned())
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simBounds",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let (mn, mx) = sim.lock().map_err(|e| js_err(&ctx, e))?.bounds();
                Ok(format!(
                    "{{\"min\":[{},{},{}],\"max\":[{},{},{}]}}",
                    mn.0, mn.1, mn.2, mx.0, mx.1, mx.2
                ))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simSeed",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, seed: f64| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                sim.lock().map_err(|e| js_err(&ctx, e))?.set_rng_seed(seed as i64);
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simQuiescent",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let q = sim.lock().map_err(|e| js_err(&ctx, e))?.is_quiescent();
                Ok(q)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simCheckpoint",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<u32> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let cid = sim.lock().map_err(|e| js_err(&ctx, e))?.checkpoint();
                Ok(cid)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simRestore",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, cid: u32| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                sim.lock()
                    .map_err(|e| js_err(&ctx, e))?
                    .restore(cid)
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simChangesJson",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, from_idx: i32| -> JsResult<String> {
                let (sim, run_guard) = {
                    let st_ref = st.borrow();
                    (
                        st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                        Arc::clone(&st_ref.guard),
                    )
                };
                run_guard.check().map_err(|e| js_err(&ctx, e))?;
                let json = sim
                    .lock()
                    .map_err(|e| js_err(&ctx, e))?
                    .changes_json_from(from_idx.max(0) as usize);
                run_guard.reserve_host_bytes(json.len()).map_err(|e| js_err(&ctx, e))?;
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simChangesCount",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<u32> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let n = sim.lock().map_err(|e| js_err(&ctx, e))?.changes_count() as u32;
                Ok(n)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simClearChanges",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let ok = sim.lock().map_err(|e| js_err(&ctx, e))?.clear_changes();
                Ok(ok)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simEventsJson",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let (sim, run_guard) = {
                    let st_ref = st.borrow();
                    (
                        st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                        Arc::clone(&st_ref.guard),
                    )
                };
                let json = sim.lock().map_err(|e| js_err(&ctx, e))?.events_summary_json();
                run_guard.reserve_host_bytes(json.len()).map_err(|e| js_err(&ctx, e))?;
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simRecordUpdates",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, on: bool| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                sim.lock().map_err(|e| js_err(&ctx, e))?.record_updates(on);
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simClearUpdates",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                sim.lock().map_err(|e| js_err(&ctx, e))?.clear_updates();
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simUpdatesCount",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<u32> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let n = sim.lock().map_err(|e| js_err(&ctx, e))?.updates_count() as u32;
                Ok(n)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simUpdatesJson",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, from_t: f64, to_t: f64| -> JsResult<String> {
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let from = if from_t.is_finite() && from_t >= 0.0 { from_t as u64 } else { 0 };
                    let to = if to_t.is_finite() && to_t >= 0.0 { to_t as u64 } else { u64::MAX };
                    let json = sim.lock().map_err(|e| js_err(&ctx, e))?.updates_json_range(from, to);
                    run_guard.reserve_host_bytes(json.len()).map_err(|e| js_err(&ctx, e))?;
                    Ok(json)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simMovingBlocksJson",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let json = sim.lock().map_err(|e| js_err(&ctx, e))?.moving_blocks_json();
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simSnapshotJson",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let (sim, run_guard) = {
                    let st_ref = st.borrow();
                    (
                        st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                        Arc::clone(&st_ref.guard),
                    )
                };
                let json = sim.lock().map_err(|e| js_err(&ctx, e))?.snapshot_json();
                run_guard.reserve_host_bytes(json.len()).map_err(|e| js_err(&ctx, e))?;
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simProbesJson",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, pos_json: String| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let positions: Vec<[i32; 3]> = serde_json::from_str(&pos_json)
                    .map_err(|e| js_err(&ctx, format!("probes expects [[x,y,z], ...]: {e}")))?;
                let json = sim.lock().map_err(|e| js_err(&ctx, e))?.read_probes_json(&positions);
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simEntitiesJson",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let json = sim.lock().map_err(|e| js_err(&ctx, e))?.entities_json();
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simRegionJson",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, box_json: String| -> JsResult<String> {
                let (a, b) = parse_box_json(&box_json).map_err(|e| js_err(&ctx, e))?;
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let json = sim.lock().map_err(|e| js_err(&ctx, e))?.region_summary_json(a, b);
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simWatchAdd",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, box_json: String| -> JsResult<u32> {
                let (a, b) = parse_box_json(&box_json).map_err(|e| js_err(&ctx, e))?;
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let wid = sim
                    .lock()
                    .map_err(|e| js_err(&ctx, e))?
                    .add_watch(a, b)
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(wid)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simWatchSamples",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, wid: u32| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let json = sim
                    .lock()
                    .map_err(|e| js_err(&ctx, e))?
                    .watch_samples_json(wid)
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simWatchCurrent",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, wid: u32| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let json = sim
                    .lock()
                    .map_err(|e| js_err(&ctx, e))?
                    .watch_current_json(wid)
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simWatchBounds",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, wid: u32| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let json = sim
                    .lock()
                    .map_err(|e| js_err(&ctx, e))?
                    .watch_bounds_json(wid)
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(json)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simWatchReset",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, wid: u32| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                sim.lock()
                    .map_err(|e| js_err(&ctx, e))?
                    .watch_reset(wid)
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simWatchStop",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String, wid: u32| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                sim.lock()
                    .map_err(|e| js_err(&ctx, e))?
                    .watch_stop(wid)
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildSimulationOrigin",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, bid: String| -> JsResult<String> {
                let guard = st.borrow();
                let schem = guard.get_schem(&bid).map_err(|e| js_err(&ctx, e))?;
                match schem.simulation_origin() {
                    Some((x, y, z)) => Ok(format!("[{x},{y},{z}]")),
                    None => Ok("null".to_owned()),
                }
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildBounds",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, bid: String| -> JsResult<String> {
                let guard = st.borrow();
                let schem = guard.get_schem(&bid).map_err(|e| js_err(&ctx, e))?;
                match crate::value::schematic_tight_bounds(&schem) {
                    Some(bb) => {
                        let (dx, dy, dz) = bb.get_dimensions();
                        Ok(format!(
                            "{{\"min\":[{},{},{}],\"max\":[{},{},{}],\"size\":[{},{},{}],\"empty\":false}}",
                            bb.min.0, bb.min.1, bb.min.2, bb.max.0, bb.max.1, bb.max.2, dx, dy, dz
                        ))
                    }
                    None => Ok(
                        "{\"min\":[0,0,0],\"max\":[0,0,0],\"size\":[0,0,0],\"empty\":true}"
                            .to_owned(),
                    ),
                }
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "buildNormalize",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, bid: String| -> JsResult<bool> {
                let mut guard = st.borrow_mut();
                let run_guard = Arc::clone(&guard.guard);
                let entry = guard.get_schem_entry_mut(&bid).map_err(|e| js_err(&ctx, e))?;
                let Some(bb) = crate::value::schematic_tight_bounds(&entry.schem) else {
                    return Ok(false);
                };
                if bb.min == (0, 0, 0) {
                    return Ok(true);
                }
                entry
                    .prepare_cow_clone(&run_guard)
                    .map_err(|e| js_err(&ctx, e))?;
                entry
                    .schem_mut()
                    .translate_schematic(-bb.min.0, -bb.min.1, -bb.min.2)
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(true)
            })?,
        )?;
    }

    {
        flow.set(
            "imageMeasureText",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'js>, text: String, opts_json: String| -> JsResult<String> {
                    let val: JsonValue =
                        serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let opts = crate::graphics::TextOptions::from_json(&val);
                    let (w, h) = crate::graphics::measure_text(&text, opts);
                    Ok(format!(
                        "{{\"width\":{},\"height\":{}}}",
                        (w * 100.0).round() / 100.0,
                        (h * 100.0).round() / 100.0
                    ))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "imageDrawText",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      dst: TypedArray<'js, u8>,
                      text: String,
                      spec_json: String|
                      -> JsResult<bool> {
                    st.borrow().guard.check().map_err(|e| js_err(&ctx, e))?;
                    let val: JsonValue =
                        serde_json::from_str(&spec_json).unwrap_or(JsonValue::Null);
                    let w = val.get("width").and_then(JsonValue::as_i64).unwrap_or(0).max(0) as u32;
                    let h = val.get("height").and_then(JsonValue::as_i64).unwrap_or(0).max(0) as u32;
                    let x = val.get("x").and_then(JsonValue::as_f64).unwrap_or(0.0) as f32;
                    let y = val.get("y").and_then(JsonValue::as_f64).unwrap_or(0.0) as f32;
                    let opts = crate::graphics::TextOptions::from_json(
                        val.get("opts").unwrap_or(&JsonValue::Null),
                    );
                    let mut raw = dst
                        .as_raw()
                        .ok_or_else(|| js_err(&ctx, "detached Uint8Array"))?;
                    let slice: &mut [u8] = unsafe { raw.as_mut() };
                    crate::graphics::draw_text_rgba(slice, w, h, x, y, &text, opts);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "imageBlit",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      dst: TypedArray<'js, u8>,
                      src: TypedArray<'js, u8>,
                      rect_json: String|
                      -> JsResult<bool> {
                    st.borrow().guard.check().map_err(|e| js_err(&ctx, e))?;
                    let r: [i32; 8] = serde_json::from_str(&rect_json)
                        .map_err(|e| js_err(&ctx, format!("invalid blit rect: {e}")))?;
                    let [dw, dh, sw, sh, dx, dy, out_w, out_h] = r;
                    let mut dst_raw = dst
                        .as_raw()
                        .ok_or_else(|| js_err(&ctx, "detached destination Uint8Array"))?;
                    let src_raw = src
                        .as_raw()
                        .ok_or_else(|| js_err(&ctx, "detached source Uint8Array"))?;
                    let ow = (out_w > 0).then_some(out_w as u32);
                    let oh = (out_h > 0).then_some(out_h as u32);
                    if dst_raw.as_ptr() as *const u8 == src_raw.as_ptr() as *const u8 {
                        let copy = unsafe { src_raw.as_ref().to_vec() };
                        let dst_slice = unsafe { dst_raw.as_mut() };
                        crate::graphics::blit_rgba(
                            dst_slice,
                            dw.max(0) as u32,
                            dh.max(0) as u32,
                            &copy,
                            sw.max(0) as u32,
                            sh.max(0) as u32,
                            dx,
                            dy,
                            ow,
                            oh,
                        );
                    } else {
                        let dst_slice = unsafe { dst_raw.as_mut() };
                        let src_slice = unsafe { src_raw.as_ref() };
                        crate::graphics::blit_rgba(
                            dst_slice,
                            dw.max(0) as u32,
                            dh.max(0) as u32,
                            src_slice,
                            sw.max(0) as u32,
                            sh.max(0) as u32,
                            dx,
                            dy,
                            ow,
                            oh,
                        );
                    }
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksIcon",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      block_id: String,
                      size: i32,
                      pack_raw: JsValue<'js>|
                      -> JsResult<TypedArray<'js, u8>> {
                    let s = size.clamp(4, 256) as u32;
                    let rgba = if let Some(ta) = pack_raw
                        .as_object()
                        .and_then(|o| TypedArray::<u8>::from_object(o.clone()).ok())
                    {
                        let bytes = unsafe { ta.as_bytes() }
                            .ok_or_else(|| js_err(&ctx, "detached resource pack Uint8Array"))?;
                        let pack = {
                            let mut guard = st.borrow_mut();
                            let rg = Arc::clone(&guard.guard);
                            guard
                                .get_or_load_pack(bytes)
                                .map_err(|e| flow_err(&ctx, &rg, e))?
                        };
                        crate::graphics::render_block_icon_rgba(&pack, &block_id, s)
                    } else {
                        st.borrow().guard.check().map_err(|e| js_err(&ctx, e))?;
                        let pack = crate::graphics::builtin_procedural_pack();
                        crate::graphics::render_block_icon_rgba(pack, &block_id, s)
                    };
                    TypedArray::new(ctx.clone(), rgba)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simHasKnownOrigin",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(sim.lock().map_err(|e| js_err(&ctx, e))?.has_known_origin())
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simDiscardRecording",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<bool> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                sim.lock().map_err(|e| js_err(&ctx, e))?.discard_recording();
                Ok(true)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simRefusal",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                let guard = sim.lock().map_err(|e| js_err(&ctx, e))?;
                serde_json::to_string(&guard.refusal()).map_err(|e| js_err(&ctx, e))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simRunChecked",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, ticks: f64| -> JsResult<String> {
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let t = if ticks.is_finite() && ticks > 0.0 { ticks as u64 } else { 0 };
                    let mut g = sim.lock().map_err(|e| js_err(&ctx, e))?;
                    let r = g
                        .run_checked(t, &run_guard)
                        .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    serde_json::to_string(&serde_json::json!({
                        "tick": r.tick,
                        "changes": r.changes,
                        "quiescent": r.quiescent,
                        "stopped": r.stopped,
                        "refusal": r.refusal,
                    }))
                    .map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simHasBlockCollision",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, box_json: String| -> JsResult<bool> {
                    let (a, b) = parse_box_json(&box_json).map_err(|e| js_err(&ctx, e))?;
                    let sim = st.borrow().get_sim(&id).map_err(|e| js_err(&ctx, e))?;
                    let hit = sim
                        .lock()
                        .map_err(|e| js_err(&ctx, e))?
                        .has_block_collision(a, b)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(hit)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simMeasureAperture",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      box_json: String,
                      ticks: f64,
                      required_ticks: f64|
                      -> JsResult<String> {
                    let (a, b) = parse_box_json(&box_json).map_err(|e| js_err(&ctx, e))?;
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let t = if ticks.is_finite() && ticks > 0.0 { ticks as u64 } else { 0 };
                    let req = if required_ticks.is_finite() && required_ticks > 0.0 {
                        required_ticks as u64
                    } else {
                        1
                    };
                    let reading = sim
                        .lock()
                        .map_err(|e| js_err(&ctx, e))?
                        .measure_aperture(a, b, t, req, &run_guard)
                        .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    serde_json::to_string(&reading).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simWaitForClear",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      box_json: String,
                      max_ticks: f64,
                      required_ticks: f64,
                      stop_on_stable: bool,
                      require_transition: bool|
                      -> JsResult<String> {
                    let (a, b) = parse_box_json(&box_json).map_err(|e| js_err(&ctx, e))?;
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let max_t = if max_ticks.is_finite() && max_ticks > 0.0 {
                        max_ticks as u64
                    } else {
                        0
                    };
                    let req = if required_ticks.is_finite() && required_ticks > 0.0 {
                        required_ticks as u64
                    } else {
                        1
                    };
                    let report = sim
                        .lock()
                        .map_err(|e| js_err(&ctx, e))?
                        .wait_for_clear(a, b, max_t, req, stop_on_stable, require_transition, &run_guard)
                        .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    serde_json::to_string(&report).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simWaitForSolid",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      box_json: String,
                      max_ticks: f64,
                      required_ticks: f64,
                      stop_on_stable: bool|
                      -> JsResult<String> {
                    let (a, b) = parse_box_json(&box_json).map_err(|e| js_err(&ctx, e))?;
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let max_t = if max_ticks.is_finite() && max_ticks > 0.0 {
                        max_ticks as u64
                    } else {
                        0
                    };
                    let req = if required_ticks.is_finite() && required_ticks > 0.0 {
                        required_ticks as u64
                    } else {
                        1
                    };
                    let report = sim
                        .lock()
                        .map_err(|e| js_err(&ctx, e))?
                        .wait_for_solid(a, b, max_t, req, stop_on_stable, &run_guard)
                        .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    serde_json::to_string(&report).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "simWaitForBlockQuiet",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      id: String,
                      max_ticks: f64,
                      quiet_window: f64|
                      -> JsResult<String> {
                    let (sim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_sim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let max_t = if max_ticks.is_finite() && max_ticks > 0.0 {
                        max_ticks as u64
                    } else {
                        0
                    };
                    let q = if quiet_window.is_finite() && quiet_window > 0.0 {
                        quiet_window as u64
                    } else {
                        1
                    };
                    let report = sim
                        .lock()
                        .map_err(|e| js_err(&ctx, e))?
                        .wait_for_block_quiet(max_t, q, &run_guard)
                        .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    serde_json::to_string(&report).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    // BuildAnimation
    {
        let st = Rc::clone(&store);
        flow.set(
            "animCreate",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, name: String| -> JsResult<String> {
                let mut guard = st.borrow_mut();
                guard.guard.check().map_err(|e| js_err(&ctx, e))?;
                Ok(guard.insert_animation(Arc::new(Mutex::new(BuildAnimation::new(name)))))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "animSetDropAndPop",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, duration_ms: f64, height: f64| -> JsResult<bool> {
                    let anim = st.borrow().get_anim(&id).map_err(|e| js_err(&ctx, e))?;
                    anim.lock()
                        .map_err(|e| js_err(&ctx, e))?
                        .set_default_effect(anim_presets::drop_and_pop(duration_ms as f32, height as f32));
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "animSetStepMs",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, ms: f64| -> JsResult<bool> {
                    let anim = st.borrow().get_anim(&id).map_err(|e| js_err(&ctx, e))?;
                    anim.lock()
                        .map_err(|e| js_err(&ctx, e))?
                        .set_step_ms(ms as f32);
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "animSetBlock",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, x: i32, y: i32, z: i32, block: String| -> JsResult<bool> {
                    let (anim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_anim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    let norm = normalize_block_id(&block);
                    let pre_charge = if norm.contains('{') {
                        norm.len().saturating_mul(2).max(128)
                    } else {
                        norm.len().max(32)
                    };
                    run_guard
                        .reserve_host_bytes(pre_charge)
                        .map_err(|e| js_err(&ctx, e))?;
                    let mut lock = anim.lock().map_err(|e| js_err(&ctx, e))?;
                    let cur_blocks = lock.schematic().total_blocks().max(0) as usize;
                    run_guard
                        .check_blocks(cur_blocks.saturating_add(1))
                        .map_err(|e| js_err(&ctx, e))?;
                    lock.set_block(x, y, z, &norm)
                        .map_err(|e| js_err(&ctx, e))?;
                    if norm.contains('{')
                        && let Some(be) = lock.schematic().get_block_entity(BlockPosition { x, y, z })
                    {
                        let actual = RunGuard::estimate_block_entity_bytes(be)
                            .saturating_add(norm.len())
                            .saturating_add(64);
                        if actual > pre_charge {
                            run_guard
                                .reserve_host_bytes(actual - pre_charge)
                                .map_err(|e| js_err(&ctx, e))?;
                        }
                    }
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "animGroupCount",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<u32> {
                let anim = st.borrow().get_anim(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(anim.lock().map_err(|e| js_err(&ctx, e))?.groups().len() as u32)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "animDurationMs",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<f64> {
                let anim = st.borrow().get_anim(&id).map_err(|e| js_err(&ctx, e))?;
                Ok(anim.lock().map_err(|e| js_err(&ctx, e))?.duration_ms() as f64)
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "animFrameJson",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: String, t_ms: f64| -> JsResult<String> {
                    let (anim, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            st_ref.get_anim(&id).map_err(|e| js_err(&ctx, e))?,
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    let frame = anim.lock().map_err(|e| js_err(&ctx, e))?.frame_at(t_ms as f32);
                    let json = serde_json::to_string(&frame).map_err(|e| js_err(&ctx, e))?;
                    run_guard
                        .reserve_host_bytes(json.len())
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(json)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "animToBuild",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> JsResult<String> {
                let (anim, run_guard) = {
                    let st_ref = st.borrow();
                    (
                        st_ref.get_anim(&id).map_err(|e| js_err(&ctx, e))?,
                        Arc::clone(&st_ref.guard),
                    )
                };
                let cloned = anim.lock().map_err(|e| js_err(&ctx, e))?.schematic().clone();
                run_guard
                    .check_and_charge_schematic(&cloned)
                    .map_err(|e| js_err(&ctx, e))?;
                Ok(st.borrow_mut().insert_schematic(Arc::new(cloned)))
            })?,
        )?;
    }

    Ok(())
}

// ── Blocks, Bytes, Schemati, Progress, Logger ───────────────────────────────

fn install_blocks_bytes_schemati_bindings<'js>(
    ctx: &Ctx<'js>,
    flow: &Object<'js>,
    store: Rc<RefCell<HostStore>>,
) -> JsResult<()> {
    {
        let st = Rc::clone(&store);
        flow.set(
            "progress",
            Function::new(ctx.clone(), move |percent: f64, message: String| {
                st.borrow().providers.on_progress(percent, &message);
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "log",
            Function::new(ctx.clone(), move |level: String, message: String| {
                st.borrow().providers.on_log(&level, &message);
            })?,
        )?;
    }

    // Bytes helpers (zero-base64 overhead with TypedArray<u8>)
    {
        let st = Rc::clone(&store);
        flow.set(
            "bytesFromBase64",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, b64: String| -> JsResult<TypedArray<'js, u8>> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let est = (b64.len() / 4).saturating_mul(3);
                    run_guard
                        .reserve_host_bytes(est)
                        .map_err(|e| js_err(&ctx, e))?;
                    let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(clean)
                        .map_err(|e| js_err(&ctx, e))?;
                    TypedArray::new(ctx.clone(), bytes)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "bytesToBase64",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, arr: TypedArray<'js, u8>| -> JsResult<String> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let bytes = unsafe { arr.as_bytes() }
                        .ok_or_else(|| js_err(&ctx, "detached Uint8Array"))?;
                    run_guard
                        .reserve_host_bytes(bytes.len().div_ceil(3).saturating_mul(4))
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "bytesFromUtf8",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, text: String| -> JsResult<TypedArray<'js, u8>> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    run_guard
                        .reserve_host_bytes(text.len())
                        .map_err(|e| js_err(&ctx, e))?;
                    TypedArray::new(ctx.clone(), text.into_bytes())
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "bytesToUtf8",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, arr: TypedArray<'js, u8>| -> JsResult<String> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let bytes = unsafe { arr.as_bytes() }
                        .ok_or_else(|| js_err(&ctx, "detached Uint8Array"))?;
                    run_guard
                        .reserve_host_bytes(bytes.len())
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(String::from_utf8_lossy(bytes).into_owned())
                },
            )?,
        )?;
    }

    // Blocks.*
    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksImage",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, raw: TypedArray<'js, u8>, width: i32| -> JsResult<Object<'js>> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let bytes = unsafe { raw.as_bytes() }
                        .ok_or_else(|| js_err(&ctx, "detached Uint8Array"))?;
                    let img = decode_image_bytes_guarded(
                        bytes,
                        if width > 0 { Some(width as u32) } else { None },
                        &run_guard,
                        true,
                    )
                    .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    let obj = Object::new(ctx.clone())?;
                    obj.set("width", img.width)?;
                    obj.set("height", img.height)?;
                    obj.set("data", TypedArray::new(ctx.clone(), img.data)?)?;
                    Ok(obj)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksSkin",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, username: String| -> JsResult<Object<'js>> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    let img: RgbaImage = st
                        .borrow()
                        .providers
                        .fetch_skin(&username)
                        .map_err(|e| js_err(&ctx, e))?;
                    run_guard
                        .reserve_host_bytes(img.data.len())
                        .map_err(|e| js_err(&ctx, e))?;
                    let obj = Object::new(ctx.clone())?;
                    obj.set("width", img.width)?;
                    obj.set("height", img.height)?;
                    obj.set("slim", false)?;
                    obj.set("data", TypedArray::new(ctx.clone(), img.data)?)?;
                    Ok(obj)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksPalette",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, choice_json: String| -> JsResult<String> {
                    let choice: JsonValue =
                        serde_json::from_str(&choice_json).unwrap_or(JsonValue::Null);
                    let (pal, ids, replace) = resolve_palette_choice(&choice);
                    let pid = st.borrow_mut().insert_palette(Arc::new(pal));
                    serde_json::to_string(&serde_json::json!({
                        "paletteId": pid,
                        "ids": ids,
                        "replace": replace,
                    }))
                    .map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksPixelArt",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      rgba: TypedArray<'js, u8>,
                      w: i32,
                      h: i32,
                      pal_id: String,
                      opts_json: String|
                      -> JsResult<String> {
                    let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let (pal, run_guard) = {
                        let st_ref = st.borrow();
                        let pal = if pal_id.is_empty() {
                            Arc::new(BlockPalette::new_solid())
                        } else {
                            st_ref.get_palette(&pal_id).map_err(|e| js_err(&ctx, e))?
                        };
                        (pal, Arc::clone(&st_ref.guard))
                    };
                    let wu = w.max(1) as usize;
                    let hu = h.max(1) as usize;
                    let bytes = unsafe { rgba.as_bytes() }
                        .ok_or_else(|| js_err(&ctx, "detached Uint8Array"))?;
                    let orient = match opts
                        .get("orientation")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("wall_xy")
                        .to_lowercase()
                        .as_str()
                    {
                        "floor_xz" | "floor" => ImageOrientation::FloorXz,
                        "wall_zy" => ImageOrientation::WallZy,
                        _ => ImageOrientation::WallXy,
                    };
                    let dither = match opts
                        .get("dither")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("floyd_steinberg")
                        .to_lowercase()
                        .as_str()
                    {
                        "none" | "off" => ImageDither::None,
                        "bayer4" | "bayer" => ImageDither::Bayer4,
                        _ => ImageDither::FloydSteinberg,
                    };
                    let alpha = opts
                        .get("alphaThreshold")
                        .and_then(JsonValue::as_u64)
                        .unwrap_or(128)
                        .min(255) as u8;
                    let mut schem = quantize_rgba_guarded(
                        &pal,
                        bytes,
                        wu,
                        hu,
                        orient,
                        dither,
                        alpha,
                        &run_guard,
                    )
                    .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    if let Some(rep) = opts.get("replace").and_then(JsonValue::as_object)
                        && !rep.is_empty()
                    {
                        let map: HashMap<String, BlockState> = rep
                            .iter()
                            .filter_map(|(k, v)| {
                                v.as_str().map(|vs| {
                                    let nv = normalize_block_id(vs);
                                    let st = BlockState::from_block_string(&nv)
                                        .unwrap_or_else(|_| BlockState::new(nv));
                                    (normalize_block_id(k), st)
                                })
                            })
                            .collect();
                        let mut edits = Vec::new();
                        for (i, (p, b)) in schem.iter_blocks().enumerate() {
                            if i & 4095 == 0 {
                                run_guard.check().map_err(|e| js_err(&ctx, e))?;
                            }
                            if let Some(to) = map.get(b.get_name()) {
                                edits.push((p, to.clone()));
                            }
                        }
                        for (i, (p, to)) in edits.into_iter().enumerate() {
                            if i & 4095 == 0 {
                                run_guard.check().map_err(|e| js_err(&ctx, e))?;
                            }
                            schem.set_block(p.x, p.y, p.z, &to);
                        }
                    }
                    run_guard
                        .check_blocks(schem.total_blocks().max(0) as usize)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(st.borrow_mut().insert_schematic(Arc::new(schem)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksMeasure",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, bid: String| -> JsResult<String> {
                let guard = st.borrow();
                let schem = guard.get_schem(&bid).map_err(|e| js_err(&ctx, e))?;
                let (dx, dy, dz) = crate::value::schematic_tight_dimensions(&schem);
                let mut blocks_used: HashMap<String, usize> = HashMap::new();
                for (state, n) in schem.count_block_types() {
                    let name = state.get_name();
                    if nucleation::blockpedia::get_block(name)
                        .is_some_and(|f| f.kind == "minecraft:air")
                    {
                        continue;
                    }
                    *blocks_used.entry(name.to_owned()).or_insert(0) += n;
                }
                let count = schem.total_blocks();
                let palette_size = blocks_used.len();
                serde_json::to_string(&serde_json::json!({
                    "dimensions": [dx, dy, dz],
                    "block_count": count,
                    "blocks_used": blocks_used,
                    "palette_size": palette_size,
                    "placed": count,
                }))
                .map_err(|e| js_err(&ctx, e))
            })?,
        )?;
    }

    {
        flow.set(
            "blocksInfo",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'js>, block: String| -> JsResult<String> {
                    let trimmed = block.trim();
                    let base = trimmed
                        .split('[')
                        .next()
                        .unwrap_or(trimmed)
                        .split('{')
                        .next()
                        .unwrap_or(trimmed)
                        .trim();
                    if base.is_empty() {
                        return Ok("null".to_owned());
                    }
                    Ok(nucleation::blockpedia::facts_json::block_facts_json(base)
                        .unwrap_or_else(|| "null".to_owned()))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksMaterials",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, bid: String| -> JsResult<String> {
                    let guard = st.borrow();
                    let schem = guard.get_schem(&bid).map_err(|e| js_err(&ctx, e))?;
                    Ok(nucleation::blockpedia::materials_json(&schem))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksExport",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, bid: String, format: String| -> JsResult<Object<'js>> {
                    let (schem, run_guard) = {
                        let st_ref = st.borrow();
                        (
                            Arc::clone(st_ref.get_schem(&bid).map_err(|e| js_err(&ctx, e))?),
                            Arc::clone(&st_ref.guard),
                        )
                    };
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    let art = export_value_for_data_version(
                        &crate::value::FlowValue::Schematic(schem),
                        &format,
                        "output",
                        run_guard.target_data_version,
                    )
                    .map_err(|e| js_err(&ctx, e))?;
                    run_guard
                        .check_artifact_bytes(art.data.len())
                        .map_err(|e| js_err(&ctx, e))?;
                    run_guard
                        .reserve_host_bytes(art.data.len())
                        .map_err(|e| js_err(&ctx, e))?;
                    let obj = Object::new(ctx.clone())?;
                    obj.set("format", art.format)?;
                    obj.set("filename", art.filename)?;
                    obj.set("data", TypedArray::new(ctx.clone(), art.data)?)?;
                    obj.set("base64", art.base64)?;
                    Ok(obj)
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksVoxelizeModel",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      raw: TypedArray<'js, u8>,
                      filename: String,
                      pal_id: String,
                      opts_json: String|
                      -> JsResult<String> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    let bytes = unsafe { raw.as_bytes() }
                        .ok_or_else(|| js_err(&ctx, "detached Uint8Array"))?;
                    run_guard
                        .check_asset_bytes(bytes.len())
                        .map_err(|e| js_err(&ctx, e))?;
                    let pal = if pal_id.is_empty() {
                        Arc::new(BlockPalette::new_solid())
                    } else {
                        st.borrow().get_palette(&pal_id).map_err(|e| js_err(&ctx, e))?
                    };
                    let model = if filename.to_lowercase().ends_with(".obj") {
                        let text = String::from_utf8_lossy(bytes);
                        MeshModel::from_obj_str(&text).map_err(|e| js_err(&ctx, e))?
                    } else {
                        MeshModel::from_glb_bytes(bytes).map_err(|e| js_err(&ctx, e))?
                    };
                    let opts: VoxelizeOptions = serde_json::from_str(&opts_json).unwrap_or_default();
                    let (schem, plan) =
                        voxelize_model_guarded(model, &opts, pal, "Voxelized Model", &run_guard)
                            .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    let sid = st.borrow_mut().insert_schematic(Arc::new(schem));
                    serde_json::to_string(&serde_json::json!({
                        "schematicId": sid,
                        "planned_dimensions": [plan.dimensions[0], plan.dimensions[1], plan.dimensions[2]],
                    }))
                    .map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "blocksExtrudeFootprints",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      buildings_json: String,
                      base_block: String,
                      name: String|
                      -> JsResult<String> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    run_guard
                        .check_asset_bytes(buildings_json.len())
                        .map_err(|e| js_err(&ctx, e))?;
                    let footprints =
                        parse_footprints_json(&buildings_json).map_err(|e| js_err(&ctx, e))?;
                    let base = if base_block.trim().is_empty() {
                        None
                    } else {
                        Some(normalize_block_id(&base_block))
                    };
                    let schem =
                        extrude_footprints_guarded(&name, &footprints, base.as_deref(), &run_guard)
                            .map_err(|e| flow_err(&ctx, &run_guard, e))?;
                    Ok(st.borrow_mut().insert_schematic(Arc::new(schem)))
                },
            )?,
        )?;
    }

    // Schemati.* via pluggable HostProviders
    {
        let st = Rc::clone(&store);
        flow.set(
            "schematiSearch",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, opts_json: String| -> JsResult<String> {
                let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                let res = st
                    .borrow()
                    .providers
                    .schemati_search(&opts)
                    .map_err(|e| js_err(&ctx, e))?;
                serde_json::to_string(&res).map_err(|e| js_err(&ctx, e))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "schematiGetSchematic",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id_or_slug: String, opts_json: String| -> JsResult<String> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let schem = st
                        .borrow()
                        .providers
                        .schemati_get_schematic(&id_or_slug, &opts)
                        .map_err(|e| js_err(&ctx, e))?;
                    run_guard
                        .check_and_charge_schematic(&schem)
                        .map_err(|e| js_err(&ctx, e))?;
                    Ok(st.borrow_mut().insert_schematic(Arc::new(schem)))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "schematiGetSchematicData",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id_or_slug: String, opts_json: String| -> JsResult<String> {
                    let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let res = st
                        .borrow()
                        .providers
                        .schemati_get_schematic_data(&id_or_slug, &opts)
                        .map_err(|e| js_err(&ctx, e))?;
                    serde_json::to_string(&res).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "schematiGetTags",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> JsResult<String> {
                let res = st
                    .borrow()
                    .providers
                    .schemati_get_tags()
                    .map_err(|e| js_err(&ctx, e))?;
                serde_json::to_string(&res).map_err(|e| js_err(&ctx, e))
            })?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "schematiUploadSchematic",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, bid: String, opts_json: String| -> JsResult<String> {
                    let opts: JsonValue = serde_json::from_str(&opts_json).unwrap_or(JsonValue::Null);
                    let schem = Arc::clone(st.borrow().get_schem(&bid).map_err(|e| js_err(&ctx, e))?);
                    let res = st
                        .borrow()
                        .providers
                        .schemati_upload_schematic(&schem, &opts)
                        .map_err(|e| js_err(&ctx, e))?;
                    serde_json::to_string(&res).map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = Rc::clone(&store);
        flow.set(
            "schematiLoadSchematic",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id_or_slug: String| -> JsResult<String> {
                    let run_guard = Arc::clone(&st.borrow().guard);
                    run_guard.check().map_err(|e| js_err(&ctx, e))?;
                    let (schem, name) = st
                        .borrow()
                        .providers
                        .schemati_load_schematic(&id_or_slug)
                        .map_err(|e| js_err(&ctx, e))?;
                    run_guard
                        .check_and_charge_schematic(&schem)
                        .map_err(|e| js_err(&ctx, e))?;
                    let sid = st.borrow_mut().insert_schematic(Arc::new(schem));
                    serde_json::to_string(&serde_json::json!({
                        "schematicId": sid,
                        "name": name,
                    }))
                    .map_err(|e| js_err(&ctx, e))
                },
            )?,
        )?;
    }

    Ok(())
}

fn parse_sim_load_options(raw: &str) -> Result<SimLoadOptions, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(SimLoadOptions::default());
    }
    if !trimmed.starts_with('{') {
        let settle = SimSettleMode::parse(trimmed)?;
        return Ok(SimLoadOptions {
            settle,
            ..SimLoadOptions::default()
        });
    }
    let val: JsonValue =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid Sim.from options JSON: {e}"))?;
    let mut opts = SimLoadOptions::default();
    if let Some(s) = val.get("settle").and_then(JsonValue::as_str) {
        opts.settle = SimSettleMode::parse(s)?;
    }
    if let Some(arr) = val.get("origin").and_then(JsonValue::as_array) {
        if arr.len() != 3 {
            return Err("Sim.from opts.origin must be [x, y, z]".to_owned());
        }
        let x = arr[0]
            .as_f64()
            .ok_or_else(|| "Sim.from opts.origin[0] must be a number".to_owned())?
            as i32;
        let y = arr[1]
            .as_f64()
            .ok_or_else(|| "Sim.from opts.origin[1] must be a number".to_owned())?
            as i32;
        let z = arr[2]
            .as_f64()
            .ok_or_else(|| "Sim.from opts.origin[2] must be a number".to_owned())?
            as i32;
        opts.origin = Some((x, y, z));
    }
    if let Some(arr) = val
        .get("extraStates")
        .or_else(|| val.get("extra_states"))
        .and_then(JsonValue::as_array)
    {
        for item in arr {
            if let Some(s) = item.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    opts.extra_states.push(t.to_owned());
                }
            }
        }
    }
    if let Some(seed) = val.get("seed").and_then(JsonValue::as_f64) {
        opts.seed = Some(seed as i64);
    }
    if let Some(record) = val.get("record").and_then(JsonValue::as_bool) {
        opts.record = record;
    }
    Ok(opts)
}

fn parse_box_json(raw: &str) -> Result<((i32, i32, i32), (i32, i32, i32)), String> {
    let val: JsonValue =
        serde_json::from_str(raw).map_err(|e| format!("invalid box JSON: {e}"))?;
    if let Some(arr) = val.as_array() {
        if arr.len() == 6 {
            let n = |i: usize| {
                arr[i]
                    .as_f64()
                    .map(|v| v as i32)
                    .ok_or_else(|| format!("box[{i}] must be a number"))
            };
            return Ok(((n(0)?, n(1)?, n(2)?), (n(3)?, n(4)?, n(5)?)));
        }
        if arr.len() == 2
            && let (Some(a), Some(b)) = (arr[0].as_array(), arr[1].as_array())
            && a.len() == 3
            && b.len() == 3
        {
            let p = |v: &[JsonValue]| -> Result<(i32, i32, i32), String> {
                Ok((
                    v[0].as_f64().ok_or("box coord must be a number")? as i32,
                    v[1].as_f64().ok_or("box coord must be a number")? as i32,
                    v[2].as_f64().ok_or("box coord must be a number")? as i32,
                ))
            };
            return Ok((p(a)?, p(b)?));
        }
    }
    if let Some(obj) = val.as_object()
        && let (Some(mn), Some(mx)) = (
            obj.get("min").and_then(JsonValue::as_array),
            obj.get("max").and_then(JsonValue::as_array),
        )
        && mn.len() == 3
        && mx.len() == 3
    {
        let p = |v: &[JsonValue]| -> Result<(i32, i32, i32), String> {
            Ok((
                v[0].as_f64().ok_or("box coord must be a number")? as i32,
                v[1].as_f64().ok_or("box coord must be a number")? as i32,
                v[2].as_f64().ok_or("box coord must be a number")? as i32,
            ))
        };
        return Ok((p(mn)?, p(mx)?));
    }
    Err("box must be [x1, y1, z1, x2, y2, z2], [[x1,y1,z1],[x2,y2,z2]], or { min: [x,y,z], max: [x,y,z] }".to_owned())
}
