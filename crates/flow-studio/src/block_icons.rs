//! Reusable, lazy Minecraft block picture provider and cache.
//!
//! Resolves any Minecraft block ID (e.g. `"minecraft:stone_bricks"`, `"stone_bricks"`,
//! or `"minecraft:oak_stairs[facing=north]"`) into a crisp 32×32 `Arc<RenderImage>`
//! using textures and models already loaded in [`crate::viewers::schematic::current_resource_pack`].
//!
//! Design goals:
//! - **Zero bundled Mojang assets**: reads textures dynamically from the host-served resource pack.
//! - **Zero extra network or ZIP overhead**: reuses the already-decoded `ResourcePackSource`
//!   shared with the 3D schematic viewer.
//! - **Cheap at scale**: O(1) cached lookup after first access (~4 KiB per block at 32×32),
//!   negative-caches misses, and invalidates automatically when `pack_version` advances (e.g.
//!   once `/pack.zip` finishes downloading in the browser).
//! - **Reusable across UI**: used in code-editor block completions, Run & Outputs block inputs,
//!   and ready for a future creative-inventory-style block picker showing hundreds of blocks.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use gpui::{
    AnyElement, IntoElement as _, ObjectFit, RenderImage, Styled as _, StyledImage as _, div, img,
    px, rgba,
};
use nucleation::blockpedia::color::texture_mapping::default_biome_tint;
use nucleation::meshing::ResourcePackSource;
use serde_json::Value;

use crate::catalog::{BlockCatalog, canonical_block_id, catalog};
use crate::viewers::rgba_to_render_image;
use crate::viewers::schematic::current_resource_pack;

/// Rendered thumbnail dimension in pixels (32×32 = 4 KiB per cached block).
pub const BLOCK_ICON_SIZE: u32 = 32;

struct BlockIconCache {
    pack_version: u64,
    entries: HashMap<String, Option<Arc<RenderImage>>>,
}

static CACHE: RwLock<Option<BlockIconCache>> = RwLock::new(None);

/// Fetch (or lazily render and cache) the picture for a Minecraft block ID using the active
/// resource pack. Returns `None` if no texture could be resolved (callers can fall back to
/// `catalog().block_rgb(block_id)`).
pub fn block_picture(block_id: &str) -> Option<Arc<RenderImage>> {
    let canon = canonical_block_id(block_id);
    if canon.is_empty() || BlockCatalog::is_air(&canon) {
        return None;
    }

    let (pack_version, pack) = current_resource_pack();
    if let Ok(guard) = CACHE.read()
        && let Some(cache) = guard.as_ref()
        && cache.pack_version == pack_version
        && let Some(cached) = cache.entries.get(&canon)
    {
        return cached.clone();
    }

    let rendered = render_block_picture_rgba(&pack, &canon)
        .and_then(|rgba| rgba_to_render_image(BLOCK_ICON_SIZE, BLOCK_ICON_SIZE, rgba));

    if let Ok(mut guard) = CACHE.write() {
        let cache = guard.get_or_insert_with(|| BlockIconCache {
            pack_version,
            entries: HashMap::new(),
        });
        if cache.pack_version != pack_version {
            cache.pack_version = pack_version;
            cache.entries.clear();
        }
        cache.entries.insert(canon, rendered.clone());
    }

    rendered
}

/// Render a block picture directly from an explicit [`ResourcePackSource`] without touching
/// the global cache (handy for tests and off-thread previews).
pub fn block_picture_from_pack(
    pack: &ResourcePackSource,
    block_id: &str,
) -> Option<Arc<RenderImage>> {
    let canon = canonical_block_id(block_id);
    if canon.is_empty() || BlockCatalog::is_air(&canon) {
        return None;
    }
    render_block_picture_rgba(pack, &canon)
        .and_then(|rgba| rgba_to_render_image(BLOCK_ICON_SIZE, BLOCK_ICON_SIZE, rgba))
}

/// Number of entries currently stored in the global block-picture cache (diagnostic / test helper).
#[cfg(test)]
pub fn cached_entry_count() -> usize {
    CACHE
        .read()
        .ok()
        .and_then(|g| g.as_ref().map(|c| c.entries.len()))
        .unwrap_or(0)
}

/// Render a small block picture (or a clean fallback colour swatch if unavailable) as a
/// fixed `size_px × size_px` GPUI element.
pub fn render_block_thumbnail(block_id: &str, size_px: f32) -> AnyElement {
    if let Some(picture) = block_picture(block_id) {
        img(picture)
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        let [r, g, b] = catalog().block_rgb(block_id);
        let swatch = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff;
        div()
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .rounded(px(3.0))
            .bg(rgba(swatch))
            .into_any_element()
    }
}

/// Raw RGBA8 square texture frame extracted from a `ResourcePackSource`.
struct TextureFrame {
    size: u32,
    rgba: Vec<u8>,
}

impl TextureFrame {
    fn sample(&self, u: f32, v: f32) -> [u8; 4] {
        let s = self.size as i32;
        let x = ((u * s as f32).floor() as i32).clamp(0, s - 1) as usize;
        let y = ((v * s as f32).floor() as i32).clamp(0, s - 1) as usize;
        let idx = (y * self.size as usize + x) * 4;
        [
            self.rgba[idx],
            self.rgba[idx + 1],
            self.rgba[idx + 2],
            self.rgba[idx + 3],
        ]
    }

    fn apply_tint(&mut self, tint: [u8; 3]) {
        for px in self.rgba.chunks_exact_mut(4) {
            px[0] = ((px[0] as u16 * tint[0] as u16) / 255) as u8;
            px[1] = ((px[1] as u16 * tint[1] as u16) / 255) as u8;
            px[2] = ((px[2] as u16 * tint[2] as u16) / 255) as u8;
        }
    }

    fn overlay_with(&mut self, top: &TextureFrame) {
        for y in 0..self.size {
            for x in 0..self.size {
                let u = (x as f32 + 0.5) / self.size as f32;
                let v = (y as f32 + 0.5) / self.size as f32;
                let src = top.sample(u, v);
                if src[3] == 0 {
                    continue;
                }
                let idx = (y * self.size + x) as usize * 4;
                let sa = src[3] as u16;
                let inv = 255 - sa;
                self.rgba[idx] = ((src[0] as u16 * sa + self.rgba[idx] as u16 * inv) / 255) as u8;
                self.rgba[idx + 1] =
                    ((src[1] as u16 * sa + self.rgba[idx + 1] as u16 * inv) / 255) as u8;
                self.rgba[idx + 2] =
                    ((src[2] as u16 * sa + self.rgba[idx + 2] as u16 * inv) / 255) as u8;
                self.rgba[idx + 3] = self.rgba[idx + 3].max(src[3]);
            }
        }
    }
}

fn load_texture_frame(pack: &ResourcePackSource, name: &str) -> Option<TextureFrame> {
    let norm = normalize_resource_loc(name);
    let (w, h, _, _) = pack.get_texture_info(&norm)?;
    if w == 0 || h == 0 {
        return None;
    }
    let pixels = pack.get_texture_pixels(&norm)?;
    // Animated textures are vertical strips of `w × w` frames; take the first frame.
    let frame_side = w.min(h);
    let needed = (frame_side as usize) * (frame_side as usize) * 4;
    if pixels.len() < needed {
        return None;
    }
    let mut out = Vec::with_capacity(needed);
    if frame_side == w {
        out.extend_from_slice(&pixels[..needed]);
    } else {
        for row in 0..frame_side as usize {
            let start = row * w as usize * 4;
            let end = start + frame_side as usize * 4;
            if end > pixels.len() {
                return None;
            }
            out.extend_from_slice(&pixels[start..end]);
        }
    }
    Some(TextureFrame {
        size: frame_side,
        rgba: out,
    })
}

fn normalize_resource_loc(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains(':') {
        trimmed.to_owned()
    } else {
        format!("minecraft:{trimmed}")
    }
}

fn resolve_texture_ref(textures: &HashMap<String, String>, key: &str) -> Option<String> {
    let mut cur = textures.get(key)?.as_str();
    for _ in 0..8 {
        if let Some(alias) = cur.strip_prefix('#') {
            cur = textures.get(alias)?.as_str();
        } else {
            return Some(normalize_resource_loc(cur));
        }
    }
    None
}

struct ModelSummary {
    textures: HashMap<String, String>,
    is_flat_cutout: bool,
}

fn inspect_block_model(pack: &ResourcePackSource, canon: &str) -> Option<ModelSummary> {
    let short = canon.strip_prefix("minecraft:").unwrap_or(canon);

    // 1. Resolve representative model location from blockstate JSON (or direct `block/<name>`).
    let mut model_name = pack
        .get_blockstate_json(canon)
        .and_then(|json| pick_model_from_blockstate(&json))
        .unwrap_or_else(|| format!("minecraft:block/{short}"));

    // 2. Walk parent chain to gather merged texture bindings and detect flat/cutout templates.
    let mut textures: HashMap<String, String> = HashMap::new();
    let mut is_flat_cutout = false;
    let mut found_any = false;

    for _ in 0..8 {
        let Some(json) = pack.get_model_json(&model_name) else {
            break;
        };
        let Ok(val) = serde_json::from_str::<Value>(&json) else {
            break;
        };
        found_any = true;
        if let Some(tex_obj) = val.get("textures").and_then(|v| v.as_object()) {
            for (k, v) in tex_obj {
                if let Some(s) = v.as_str() {
                    // Child definitions take precedence over parent defaults.
                    textures.entry(k.clone()).or_insert_with(|| s.to_owned());
                }
            }
        }
        let Some(parent) = val.get("parent").and_then(|v| v.as_str()) else {
            break;
        };
        let p_short = parent
            .strip_prefix("minecraft:")
            .unwrap_or(parent)
            .strip_prefix("block/")
            .unwrap_or(parent);
        if is_flat_model_parent(p_short) {
            is_flat_cutout = true;
        }
        model_name = normalize_resource_loc(parent);
    }

    found_any.then_some(ModelSummary {
        textures,
        is_flat_cutout,
    })
}

fn is_flat_model_parent(parent: &str) -> bool {
    matches!(
        parent,
        "cross"
            | "tinted_cross"
            | "crop"
            | "template_torch"
            | "template_torch_wall"
            | "torch"
            | "rail_flat"
            | "rail_raised_ne"
            | "rail_raised_sw"
            | "rail_curved"
            | "template_rail_raised_ne"
            | "template_rail_raised_sw"
            | "flower_pot_cross"
            | "tinted_flower_pot_cross"
            | "template_glass_pane_post"
            | "template_glass_pane_side"
            | "coral_fan"
            | "coral_wall_fan"
            | "stem_growth0"
            | "stem_growth1"
            | "stem_growth2"
            | "stem_growth3"
            | "stem_growth4"
            | "stem_growth5"
            | "stem_growth6"
            | "stem_growth7"
            | "template_fire_floor"
            | "template_hanging_lantern"
            | "template_lantern"
    ) || parent.contains("cross")
        || parent.contains("torch")
        || parent.contains("rail")
        || parent.contains("crop")
        || parent.contains("coral")
        || parent.contains("amethyst")
        || parent.contains("vine")
}

fn pick_model_from_blockstate(json: &str) -> Option<String> {
    let val: Value = serde_json::from_str(json).ok()?;
    if let Some(variants) = val.get("variants").and_then(|v| v.as_object()) {
        // Prefer canonical upright/default variants when available.
        let preferred_keys = [
            "",
            "axis=y",
            "facing=north",
            "facing=south",
            "facing=north,lit=false",
            "half=bottom",
            "type=bottom",
            "lit=false",
            "snowy=false",
            "open=false",
        ];
        for key in preferred_keys {
            if let Some(entry) = variants.get(key)
                && let Some(model) = extract_variant_model(entry)
            {
                return Some(normalize_resource_loc(model));
            }
        }
        // For crops/age variants, prefer the mature (lexicographically last) stage.
        let mut keys: Vec<&String> = variants.keys().collect();
        keys.sort();
        if keys.iter().any(|k| k.contains("age="))
            && let Some(last_key) = keys.last()
            && let Some(model) = variants.get(*last_key).and_then(extract_variant_model)
        {
            return Some(normalize_resource_loc(model));
        }
        for key in keys {
            if let Some(model) = variants.get(key).and_then(extract_variant_model) {
                return Some(normalize_resource_loc(model));
            }
        }
    }
    if let Some(multipart) = val.get("multipart").and_then(|v| v.as_array()) {
        for case in multipart {
            if let Some(model) = case.get("apply").and_then(extract_variant_model) {
                return Some(normalize_resource_loc(model));
            }
        }
    }
    None
}

fn extract_variant_model(entry: &Value) -> Option<&str> {
    if let Some(m) = entry.get("model").and_then(|v| v.as_str()) {
        return Some(m);
    }
    entry
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|v| v.get("model"))
        .and_then(|v| v.as_str())
}

/// Core software rasterizer producing a 32×32 RGBA8 thumbnail for `raw_id` (canonicalized).
pub(crate) fn render_block_picture_rgba(
    pack: &ResourcePackSource,
    raw_id: &str,
) -> Option<Vec<u8>> {
    let canon = canonical_block_id(raw_id);
    if canon.is_empty() || BlockCatalog::is_air(&canon) {
        return None;
    }
    let canon = canon.as_str();
    let short = canon.strip_prefix("minecraft:").unwrap_or(canon);
    let entry = catalog().get(canon);
    let is_full_cube = entry.map(|e| e.full_cube).unwrap_or(false);

    // 1. Official 2D item texture for non-cube blocks (lantern, doors, signs, campfires, cake,
    //    bell, brewing stand, cauldron, hopper, flower pot, repeater, comparator, etc.).
    if !is_full_cube {
        let item_loc = format!("minecraft:item/{short}");
        if let Some(mut frame) = load_texture_frame(pack, &item_loc) {
            if let Some(tint) = default_biome_tint(short)
                && matches!(short, "lily_pad" | "sugar_cane" | "redstone_wire")
            {
                frame.apply_tint(tint);
            }
            return Some(rasterize_flat_sprite(&frame, BLOCK_ICON_SIZE));
        }
    }

    // 2. Model-driven resolution from the active resource pack.
    if let Some(summary) = inspect_block_model(pack, canon) {
        let pick = |keys: &[&str]| -> Option<String> {
            keys.iter()
                .find_map(|k| resolve_texture_ref(&summary.textures, k))
        };

        if summary.is_flat_cutout
            || matches!(
                short,
                "ladder"
                    | "cobweb"
                    | "vine"
                    | "lily_pad"
                    | "iron_bars"
                    | "chain"
                    | "torch"
                    | "soul_torch"
                    | "redstone_torch"
                    | "lever"
                    | "tripwire_hook"
                    | "fire"
                    | "soul_fire"
            )
        {
            if let Some(tex_name) = pick(&[
                "cross", "plant", "torch", "rail", "crop", "pane", "texture", "all", "side",
                "top", "particle",
            ]) && let Some(mut frame) = load_texture_frame(pack, &tex_name)
            {
                if let Some(tint) = default_biome_tint(short) {
                    frame.apply_tint(tint);
                }
                return Some(rasterize_flat_sprite(&frame, BLOCK_ICON_SIZE));
            }
        }

        let top_name = pick(&["top", "up", "end", "all", "wall", "planks", "texture", "particle"]);
        let front_name = pick(&[
            "front", "north", "side", "all", "wall", "planks", "texture", "top", "end", "particle",
        ]);
        let side_name = pick(&[
            "side", "east", "west", "south", "all", "wall", "planks", "texture", "front", "top",
            "end", "particle",
        ]);
        let overlay_name = pick(&["overlay"]);

        if let Some(mut top) = top_name
            .as_deref()
            .and_then(|n| load_texture_frame(pack, n))
            .or_else(|| {
                front_name
                    .as_deref()
                    .and_then(|n| load_texture_frame(pack, n))
            })
        {
            let mut front = front_name
                .as_deref()
                .and_then(|n| load_texture_frame(pack, n))
                .unwrap_or_else(|| TextureFrame {
                    size: top.size,
                    rgba: top.rgba.clone(),
                });
            let mut side = side_name
                .as_deref()
                .and_then(|n| load_texture_frame(pack, n))
                .unwrap_or_else(|| TextureFrame {
                    size: front.size,
                    rgba: front.rgba.clone(),
                });

            apply_block_tints(short, pack, overlay_name.as_deref(), &mut top, &mut front, &mut side);
            let height_frac = block_height_fraction(short);
            return Some(rasterize_isometric_cube(
                &top,
                &front,
                &side,
                height_frac,
                BLOCK_ICON_SIZE,
            ));
        }
    }

    // 3. Direct texture & derived-name fallback (fluids, entity-rendered blocks, waxed copper,
    //    stairs/slabs/fences/beds/shulkers whose model may be missing or custom).
    if let Some(mut frame) = fallback_texture_frame(pack, short) {
        if let Some(tint) = default_biome_tint(short) {
            frame.apply_tint(tint);
        }
        let height_frac = block_height_fraction(short);
        if is_full_cube
            || short.ends_with("_slab")
            || short.ends_with("_stairs")
            || short.ends_with("_wool")
            || short.ends_with("_concrete")
            || short.ends_with("_shulker_box")
            || short.ends_with("_bed")
            || short.ends_with("chest")
            || matches!(short, "water" | "lava" | "bubble_column")
        {
            return Some(rasterize_isometric_cube(
                &frame,
                &frame,
                &frame,
                height_frac,
                BLOCK_ICON_SIZE,
            ));
        }
        return Some(rasterize_flat_sprite(&frame, BLOCK_ICON_SIZE));
    }

    None
}

fn apply_block_tints(
    short: &str,
    pack: &ResourcePackSource,
    overlay_name: Option<&str>,
    top: &mut TextureFrame,
    front: &mut TextureFrame,
    side: &mut TextureFrame,
) {
    let Some(tint) = default_biome_tint(short) else {
        return;
    };
    if short == "grass_block" {
        top.apply_tint(tint);
        if let Some(mut overlay) = overlay_name
            .and_then(|n| load_texture_frame(pack, n))
            .or_else(|| load_texture_frame(pack, "minecraft:block/grass_block_side_overlay"))
        {
            overlay.apply_tint(tint);
            front.overlay_with(&overlay);
            side.overlay_with(&overlay);
        }
    } else {
        top.apply_tint(tint);
        front.apply_tint(tint);
        side.apply_tint(tint);
    }
}

fn block_height_fraction(short: &str) -> f32 {
    if short.ends_with("_slab") {
        0.5
    } else if short.ends_with("_carpet")
        || short.ends_with("_pressure_plate")
        || short == "snow"
        || short == "moss_carpet"
        || short == "pale_moss_carpet"
    {
        0.2
    } else if short.ends_with("_trapdoor") || short.ends_with("_button") {
        0.25
    } else {
        1.0
    }
}

fn fallback_texture_frame(pack: &ResourcePackSource, short: &str) -> Option<TextureFrame> {
    let explicit = match short {
        "water" | "bubble_column" | "water_cauldron" => Some("minecraft:block/water_still"),
        "lava" | "lava_cauldron" => Some("minecraft:block/lava_still"),
        "chest" | "trapped_chest" => Some("minecraft:block/oak_planks"),
        "ender_chest" => Some("minecraft:block/obsidian"),
        "shulker_box" => Some("minecraft:block/purple_terracotta"),
        "fire" => Some("minecraft:block/fire_0"),
        "soul_fire" => Some("minecraft:block/soul_fire_0"),
        "nether_portal" => Some("minecraft:block/nether_portal"),
        "redstone_wire" => Some("minecraft:item/redstone"),
        _ => None,
    };
    if let Some(tex) = explicit
        && let Some(frame) = load_texture_frame(pack, tex)
    {
        return Some(frame);
    }

    let direct_candidates = [
        format!("minecraft:item/{short}"),
        format!("minecraft:block/{short}"),
        format!("minecraft:block/{short}_side"),
        format!("minecraft:block/{short}_front"),
        format!("minecraft:block/{short}_top"),
        format!("minecraft:block/{short}_still"),
    ];
    for cand in &direct_candidates {
        if let Some(frame) = load_texture_frame(pack, cand) {
            return Some(frame);
        }
    }

    // Derived material names (waxed copper, stairs/slabs/walls/fences/beds/banners/shulkers).
    let stripped = short.strip_prefix("waxed_").unwrap_or(short);
    if stripped != short
        && let Some(frame) = fallback_texture_frame(pack, stripped)
    {
        return Some(frame);
    }
    for (suffix, replacements) in [
        ("_stairs", &["", "s", "_planks", "_block"][..]),
        ("_slab", &["", "s", "_planks", "_block"][..]),
        ("_wall", &["", "s", "_block"][..]),
        ("_fence_gate", &["_planks", ""][..]),
        ("_fence", &["_planks", ""][..]),
        ("_pressure_plate", &["_planks", "", "_block"][..]),
        ("_button", &["_planks", ""][..]),
        ("_hanging_sign", &["_planks", "_log"][..]),
        ("_wall_sign", &["_planks"][..]),
        ("_sign", &["_planks"][..]),
        ("_bed", &["_wool"][..]),
        ("_wall_banner", &["_wool"][..]),
        ("_banner", &["_wool"][..]),
        ("_shulker_box", &["_concrete", "_terracotta"][..]),
        ("_wood", &["_log"][..]),
        ("_hyphae", &["_stem"][..]),
    ] {
        if let Some(base) = stripped.strip_suffix(suffix) {
            for rep in replacements {
                let candidate = format!("minecraft:block/{base}{rep}");
                if let Some(frame) = load_texture_frame(pack, &candidate) {
                    return Some(frame);
                }
            }
        }
    }

    None
}

/// Nearest-neighbor centered 2D sprite rasterizer into a `size × size` transparent RGBA8 canvas.
fn rasterize_flat_sprite(frame: &TextureFrame, size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let pad = 2u32;
    let draw = size.saturating_sub(pad * 2).max(1);
    for y in 0..draw {
        for x in 0..draw {
            let u = (x as f32 + 0.5) / draw as f32;
            let v = (y as f32 + 0.5) / draw as f32;
            let px = frame.sample(u, v);
            let ox = x + pad;
            let oy = y + pad;
            let idx = (oy * size + ox) as usize * 4;
            out[idx..idx + 4].copy_from_slice(&px);
        }
    }
    out
}

/// Crisp nearest-neighbor Minecraft-style isometric mini-block rasterizer (top / front-left /
/// front-right faces with classic directional shading: 100% top, 80% left, 62% right).
fn rasterize_isometric_cube(
    top: &TextureFrame,
    front: &TextureFrame,
    side: &TextureFrame,
    height_frac: f32,
    size: u32,
) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let h_frac = height_frac.clamp(0.15, 1.0);

    let s = size as f32;
    let cx = s * 0.5;
    let hw = s * 0.42; // half horizontal width (~13.44px on 32px canvas)
    let hh = hw * 0.5; // 2:1 isometric diamond half-height (~6.72px)
    let full_vh = hw; // full vertical side height (~13.44px)
    let vh = full_vh * h_frac;

    // Anchor bottom consistently so slabs/carpets visibly sit lower than full blocks.
    let bottom_y = s * 0.5 + full_vh;
    let mid_y = bottom_y - vh;
    let top_apex_y = mid_y - 2.0 * hh;

    for py_i in 0..size {
        let py = py_i as f32 + 0.5;
        for px_i in 0..size {
            let px = px_i as f32 + 0.5;
            let dx = px - cx;

            // 1. Top diamond face
            let dy_top = py - top_apex_y;
            let u_top = 0.5 * (dy_top / hh + dx / hw);
            let v_top = 0.5 * (dy_top / hh - dx / hw);
            let sampled = if (0.0..1.0).contains(&u_top) && (0.0..1.0).contains(&v_top) {
                Some((top.sample(u_top, v_top), 1.0_f32))
            } else if dx < 0.0 {
                // 2. Front-left face
                let u = (px - (cx - hw)) / hw;
                if (0.0..1.0).contains(&u) {
                    let y_top_edge = (mid_y - hh) + u * hh;
                    let v = (py - y_top_edge) / vh;
                    if (0.0..1.0).contains(&v) {
                        let v_tex = (1.0 - h_frac) + v * h_frac;
                        Some((front.sample(u, v_tex), 0.80_f32))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                // 3. Front-right face
                let u = dx / hw;
                if (0.0..1.0).contains(&u) {
                    let y_top_edge = mid_y - u * hh;
                    let v = (py - y_top_edge) / vh;
                    if (0.0..1.0).contains(&v) {
                        let v_tex = (1.0 - h_frac) + v * h_frac;
                        Some((side.sample(u, v_tex), 0.62_f32))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            if let Some(([r, g, b, a], shade)) = sampled
                && a > 0
            {
                let idx = (py_i * size + px_i) as usize * 4;
                out[idx] = ((r as f32 * shade).round() as u32).min(255) as u8;
                out[idx + 1] = ((g as f32 * shade).round() as u32).min(255) as u8;
                out[idx + 2] = ((b as f32 * shade).round() as u32).min(255) as u8;
                out[idx + 3] = a;
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_pack() -> ResourcePackSource {
        let mut pack = ResourcePackSource::builtin_procedural();
        // Add a uniform solid 16×16 texture & model so directional shading comparisons are exact.
        let mut stone_bricks_px = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..(16 * 16) {
            stone_bricks_px.extend_from_slice(&[150, 152, 156, 255]);
        }
        pack.add_texture("minecraft:block/stone_bricks", 16, 16, stone_bricks_px)
            .expect("add stone_bricks texture");
        pack.add_model_json(
            "minecraft:block/stone_bricks",
            r#"{"parent":"minecraft:block/cube_all","textures":{"all":"minecraft:block/stone_bricks"}}"#,
        )
        .expect("add stone_bricks model");

        // Add a non-cube item sprite texture (lantern)
        let mut lantern_px = vec![0u8; 16 * 16 * 4];
        for y in 4..14 {
            for x in 5..11 {
                let idx = (y * 16 + x) * 4;
                lantern_px[idx..idx + 4].copy_from_slice(&[240, 185, 70, 255]);
            }
        }
        pack.add_texture("minecraft:item/lantern", 16, 16, lantern_px)
            .expect("add lantern item texture");

        pack
    }

    #[test]
    fn rasterizes_isometric_cube_with_distinct_directional_shading() {
        let pack = synthetic_pack();
        let rgba = render_block_picture_rgba(&pack, "minecraft:stone_bricks")
            .expect("stone_bricks should render");
        assert_eq!(rgba.len(), (BLOCK_ICON_SIZE * BLOCK_ICON_SIZE * 4) as usize);

        // Top face pixel (x=16, y=8) should be brighter than left (x=10, y=20) which is
        // brighter than right (x=22, y=20).
        let luma = |x: u32, y: u32| -> u32 {
            let idx = (y * BLOCK_ICON_SIZE + x) as usize * 4;
            assert!(rgba[idx + 3] > 0, "pixel ({x},{y}) should be opaque");
            rgba[idx] as u32 + rgba[idx + 1] as u32 + rgba[idx + 2] as u32
        };
        let top_l = luma(16, 8);
        let left_l = luma(10, 20);
        let right_l = luma(22, 20);
        assert!(top_l > left_l, "top ({top_l}) should be brighter than left ({left_l})");
        assert!(left_l > right_l, "left ({left_l}) should be brighter than right ({right_l})");
    }

    #[test]
    fn rasterizes_non_cube_item_sprite_and_skips_air() {
        let pack = synthetic_pack();
        assert!(block_picture_from_pack(&pack, "minecraft:air").is_none());

        let lantern = render_block_picture_rgba(&pack, "lantern").expect("lantern should render");
        // Center pixel of lantern should be warm golden opaque; corner (0,0) transparent.
        assert_eq!(lantern[3], 0);
        let mid = (16 * BLOCK_ICON_SIZE + 16) as usize * 4;
        assert_eq!(lantern[mid + 3], 255);
        assert!(lantern[mid] > 200 && lantern[mid + 1] > 150);
    }

    #[test]
    fn strips_block_state_properties_and_handles_animated_strips() {
        let mut pack = synthetic_pack();
        // 16×64 animated texture (4 frames): frame 0 is cyan, frame 1..3 are magenta.
        let mut anim = Vec::with_capacity(16 * 64 * 4);
        for row in 0..64 {
            for _ in 0..16 {
                if row < 16 {
                    anim.extend_from_slice(&[40, 200, 230, 255]);
                } else {
                    anim.extend_from_slice(&[255, 0, 255, 255]);
                }
            }
        }
        pack.add_texture("minecraft:block/sea_lantern", 16, 64, anim)
            .expect("add animated texture");
        let rgba = render_block_picture_rgba(&pack, "minecraft:sea_lantern[lit=true]")
            .expect("animated block should render");
        // Top pixel must come from frame 0 (cyan, low red, high blue), never magenta.
        let idx = (8 * BLOCK_ICON_SIZE + 16) as usize * 4;
        assert!(rgba[idx + 2] > 180 && rgba[idx] < 80);
    }

    #[test]
    fn global_cache_reuses_arc_across_repeated_lookups() {
        let first = block_picture("minecraft:stone").expect("procedural stone should render");
        let second = block_picture("stone").expect("canonical lookup should hit cache");
        assert!(Arc::ptr_eq(&first, &second));
        assert!(cached_entry_count() >= 1);
    }
}
