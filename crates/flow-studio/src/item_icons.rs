//! Lazy Minecraft item picture provider, cache, and searchable item catalog.
//!
//! Resolves any Minecraft item ID (e.g. `"minecraft:diamond"`, `"minecraft:music_disc_pigstep"`,
//! `"minecraft:redstone"`, or block items like `"minecraft:oak_planks"`) into a crisp 32×32
//! `Arc<RenderImage>` using textures already loaded in [`crate::viewers::schematic::current_resource_pack`].
//!
//! Design goals:
//! - **Zero bundled Mojang assets**: reads `assets/minecraft/textures/item/*.png` dynamically
//!   from the host-served resource pack (`pack.zip`), falling back to [`crate::block_icons::block_picture`]
//!   for 3D block items.
//! - **Zero extra network or ZIP overhead**: reuses the already-decoded `ResourcePackSource`.
//! - **Crisp pixel art**: nearest-neighbor upscaling from 16×16 to 32×32 with animated-strip
//!   first-frame extraction and potion-overlay tinting.
//! - **Shared redstone math**: mirrors `flow_engine::containers` stack sizes and vanilla
//!   comparator signal calculation (`0..=15`) for live preview inside the Container Composer.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};

use gpui::{
    AnyElement, IntoElement as _, ObjectFit, RenderImage, Styled as _, StyledImage as _, div, img,
    px, rgba,
};
use nucleation::meshing::ResourcePackSource;

use crate::block_icons::{block_picture, block_picture_from_pack};
use crate::catalog::{BlockCatalog, catalog};
use crate::viewers::rgba_to_render_image;
use crate::viewers::schematic::current_resource_pack;

/// Rendered thumbnail dimension in pixels (32×32 = 4 KiB per cached item).
pub const ITEM_ICON_SIZE: u32 = 32;

/// Vanilla music discs (short disc name, canonical item ID).
pub const MUSIC_DISCS: &[(&str, &str)] = &[
    ("13", "minecraft:music_disc_13"),
    ("cat", "minecraft:music_disc_cat"),
    ("blocks", "minecraft:music_disc_blocks"),
    ("chirp", "minecraft:music_disc_chirp"),
    ("far", "minecraft:music_disc_far"),
    ("mall", "minecraft:music_disc_mall"),
    ("mellohi", "minecraft:music_disc_mellohi"),
    ("stal", "minecraft:music_disc_stal"),
    ("strad", "minecraft:music_disc_strad"),
    ("ward", "minecraft:music_disc_ward"),
    ("11", "minecraft:music_disc_11"),
    ("wait", "minecraft:music_disc_wait"),
    ("otherside", "minecraft:music_disc_otherside"),
    ("5", "minecraft:music_disc_5"),
    ("pigstep", "minecraft:music_disc_pigstep"),
    ("relic", "minecraft:music_disc_relic"),
    ("creator", "minecraft:music_disc_creator"),
    ("creator_music_box", "minecraft:music_disc_creator_music_box"),
    ("precipice", "minecraft:music_disc_precipice"),
];

/// Curated core Minecraft items (always available even before `/pack.zip` finishes downloading).
const CURATED_ITEMS: &[(&str, ItemCategory)] = &[
    // Redstone & technical
    ("minecraft:redstone", ItemCategory::Redstone),
    ("minecraft:redstone_torch", ItemCategory::Redstone),
    ("minecraft:repeater", ItemCategory::Redstone),
    ("minecraft:comparator", ItemCategory::Redstone),
    ("minecraft:observer", ItemCategory::Redstone),
    ("minecraft:piston", ItemCategory::Redstone),
    ("minecraft:sticky_piston", ItemCategory::Redstone),
    ("minecraft:hopper", ItemCategory::Redstone),
    ("minecraft:dropper", ItemCategory::Redstone),
    ("minecraft:dispenser", ItemCategory::Redstone),
    ("minecraft:lever", ItemCategory::Redstone),
    ("minecraft:stone_button", ItemCategory::Redstone),
    ("minecraft:oak_button", ItemCategory::Redstone),
    ("minecraft:target", ItemCategory::Redstone),
    ("minecraft:slime_block", ItemCategory::Redstone),
    ("minecraft:honey_block", ItemCategory::Redstone),
    ("minecraft:redstone_lamp", ItemCategory::Redstone),
    ("minecraft:redstone_block", ItemCategory::Redstone),
    ("minecraft:daylight_detector", ItemCategory::Redstone),
    ("minecraft:note_block", ItemCategory::Redstone),
    ("minecraft:tnt", ItemCategory::Redstone),
    ("minecraft:minecart", ItemCategory::Redstone),
    ("minecraft:hopper_minecart", ItemCategory::Redstone),
    ("minecraft:chest_minecart", ItemCategory::Redstone),
    ("minecraft:rail", ItemCategory::Redstone),
    ("minecraft:powered_rail", ItemCategory::Redstone),
    ("minecraft:detector_rail", ItemCategory::Redstone),
    ("minecraft:activator_rail", ItemCategory::Redstone),
    ("minecraft:sculk_sensor", ItemCategory::Redstone),
    ("minecraft:calibrated_sculk_sensor", ItemCategory::Redstone),
    ("minecraft:crafter", ItemCategory::Redstone),
    ("minecraft:copper_bulb", ItemCategory::Redstone),
    // Ores, gems & materials
    ("minecraft:diamond", ItemCategory::Ores),
    ("minecraft:emerald", ItemCategory::Ores),
    ("minecraft:iron_ingot", ItemCategory::Ores),
    ("minecraft:gold_ingot", ItemCategory::Ores),
    ("minecraft:copper_ingot", ItemCategory::Ores),
    ("minecraft:netherite_ingot", ItemCategory::Ores),
    ("minecraft:netherite_scrap", ItemCategory::Ores),
    ("minecraft:coal", ItemCategory::Ores),
    ("minecraft:charcoal", ItemCategory::Ores),
    ("minecraft:lapis_lazuli", ItemCategory::Ores),
    ("minecraft:quartz", ItemCategory::Ores),
    ("minecraft:amethyst_shard", ItemCategory::Ores),
    ("minecraft:raw_iron", ItemCategory::Ores),
    ("minecraft:raw_gold", ItemCategory::Ores),
    ("minecraft:raw_copper", ItemCategory::Ores),
    ("minecraft:iron_nugget", ItemCategory::Ores),
    ("minecraft:gold_nugget", ItemCategory::Ores),
    ("minecraft:glowstone_dust", ItemCategory::Ores),
    ("minecraft:flint", ItemCategory::Ores),
    ("minecraft:clay_ball", ItemCategory::Ores),
    ("minecraft:brick", ItemCategory::Ores),
    ("minecraft:nether_brick", ItemCategory::Ores),
    ("minecraft:stick", ItemCategory::Ores),
    ("minecraft:string", ItemCategory::Ores),
    ("minecraft:feather", ItemCategory::Ores),
    ("minecraft:gunpowder", ItemCategory::Ores),
    ("minecraft:slime_ball", ItemCategory::Ores),
    ("minecraft:ender_pearl", ItemCategory::Ores),
    ("minecraft:ender_eye", ItemCategory::Ores),
    ("minecraft:nether_star", ItemCategory::Ores),
    ("minecraft:prismarine_shard", ItemCategory::Ores),
    ("minecraft:prismarine_crystals", ItemCategory::Ores),
    ("minecraft:bone", ItemCategory::Ores),
    ("minecraft:bone_meal", ItemCategory::Ores),
    ("minecraft:leather", ItemCategory::Ores),
    ("minecraft:paper", ItemCategory::Ores),
    ("minecraft:book", ItemCategory::Ores),
    ("minecraft:writable_book", ItemCategory::Ores),
    ("minecraft:written_book", ItemCategory::Ores),
    ("minecraft:enchanted_book", ItemCategory::Ores),
    ("minecraft:name_tag", ItemCategory::Ores),
    ("minecraft:echo_shard", ItemCategory::Ores),
    ("minecraft:breeze_rod", ItemCategory::Ores),
    // Tools, weapons & utility
    ("minecraft:wooden_shovel", ItemCategory::Tools),
    ("minecraft:wooden_pickaxe", ItemCategory::Tools),
    ("minecraft:stone_pickaxe", ItemCategory::Tools),
    ("minecraft:iron_pickaxe", ItemCategory::Tools),
    ("minecraft:diamond_pickaxe", ItemCategory::Tools),
    ("minecraft:netherite_pickaxe", ItemCategory::Tools),
    ("minecraft:diamond_axe", ItemCategory::Tools),
    ("minecraft:diamond_shovel", ItemCategory::Tools),
    ("minecraft:diamond_sword", ItemCategory::Tools),
    ("minecraft:netherite_sword", ItemCategory::Tools),
    ("minecraft:bow", ItemCategory::Tools),
    ("minecraft:crossbow", ItemCategory::Tools),
    ("minecraft:arrow", ItemCategory::Tools),
    ("minecraft:spectral_arrow", ItemCategory::Tools),
    ("minecraft:firework_rocket", ItemCategory::Tools),
    ("minecraft:trident", ItemCategory::Tools),
    ("minecraft:shield", ItemCategory::Tools),
    ("minecraft:elytra", ItemCategory::Tools),
    ("minecraft:flint_and_steel", ItemCategory::Tools),
    ("minecraft:shears", ItemCategory::Tools),
    ("minecraft:fishing_rod", ItemCategory::Tools),
    ("minecraft:compass", ItemCategory::Tools),
    ("minecraft:clock", ItemCategory::Tools),
    ("minecraft:spyglass", ItemCategory::Tools),
    ("minecraft:bucket", ItemCategory::Tools),
    ("minecraft:water_bucket", ItemCategory::Tools),
    ("minecraft:lava_bucket", ItemCategory::Tools),
    ("minecraft:milk_bucket", ItemCategory::Tools),
    ("minecraft:snowball", ItemCategory::Tools),
    ("minecraft:egg", ItemCategory::Tools),
    ("minecraft:totem_of_undying", ItemCategory::Tools),
    ("minecraft:torch", ItemCategory::Tools),
    ("minecraft:lantern", ItemCategory::Tools),
    ("minecraft:saddle", ItemCategory::Tools),
    ("minecraft:lead", ItemCategory::Tools),
    ("minecraft:oak_boat", ItemCategory::Tools),
    ("minecraft:filled_map", ItemCategory::Tools),
    ("minecraft:map", ItemCategory::Tools),
    ("minecraft:bundle", ItemCategory::Tools),
    // Food & farming
    ("minecraft:apple", ItemCategory::Food),
    ("minecraft:golden_apple", ItemCategory::Food),
    ("minecraft:enchanted_golden_apple", ItemCategory::Food),
    ("minecraft:bread", ItemCategory::Food),
    ("minecraft:cooked_beef", ItemCategory::Food),
    ("minecraft:cooked_porkchop", ItemCategory::Food),
    ("minecraft:cooked_chicken", ItemCategory::Food),
    ("minecraft:cooked_salmon", ItemCategory::Food),
    ("minecraft:golden_carrot", ItemCategory::Food),
    ("minecraft:carrot", ItemCategory::Food),
    ("minecraft:potato", ItemCategory::Food),
    ("minecraft:baked_potato", ItemCategory::Food),
    ("minecraft:melon_slice", ItemCategory::Food),
    ("minecraft:sweet_berries", ItemCategory::Food),
    ("minecraft:glow_berries", ItemCategory::Food),
    ("minecraft:cookie", ItemCategory::Food),
    ("minecraft:pumpkin_pie", ItemCategory::Food),
    ("minecraft:cake", ItemCategory::Food),
    ("minecraft:honey_bottle", ItemCategory::Food),
    ("minecraft:wheat", ItemCategory::Food),
    ("minecraft:wheat_seeds", ItemCategory::Food),
    ("minecraft:sugar_cane", ItemCategory::Food),
    ("minecraft:sugar", ItemCategory::Food),
    // Brewing & potions
    ("minecraft:potion", ItemCategory::Brewing),
    ("minecraft:splash_potion", ItemCategory::Brewing),
    ("minecraft:lingering_potion", ItemCategory::Brewing),
    ("minecraft:glass_bottle", ItemCategory::Brewing),
    ("minecraft:nether_wart", ItemCategory::Brewing),
    ("minecraft:blaze_rod", ItemCategory::Brewing),
    ("minecraft:blaze_powder", ItemCategory::Brewing),
    ("minecraft:ghast_tear", ItemCategory::Brewing),
    ("minecraft:magma_cream", ItemCategory::Brewing),
    ("minecraft:fermented_spider_eye", ItemCategory::Brewing),
    ("minecraft:spider_eye", ItemCategory::Brewing),
    ("minecraft:glistering_melon_slice", ItemCategory::Brewing),
    ("minecraft:rabbit_foot", ItemCategory::Brewing),
    ("minecraft:phantom_membrane", ItemCategory::Brewing),
    ("minecraft:dragon_breath", ItemCategory::Brewing),
    ("minecraft:pufferfish", ItemCategory::Brewing),
    ("minecraft:experience_bottle", ItemCategory::Brewing),
    // Storage & containers
    ("minecraft:chest", ItemCategory::Storage),
    ("minecraft:trapped_chest", ItemCategory::Storage),
    ("minecraft:barrel", ItemCategory::Storage),
    ("minecraft:shulker_box", ItemCategory::Storage),
    ("minecraft:ender_chest", ItemCategory::Storage),
    ("minecraft:furnace", ItemCategory::Storage),
    ("minecraft:blast_furnace", ItemCategory::Storage),
    ("minecraft:smoker", ItemCategory::Storage),
    ("minecraft:brewing_stand", ItemCategory::Storage),
    ("minecraft:jukebox", ItemCategory::Storage),
    ("minecraft:lectern", ItemCategory::Storage),
    ("minecraft:oak_sign", ItemCategory::Storage),
    ("minecraft:item_frame", ItemCategory::Storage),
    ("minecraft:glow_item_frame", ItemCategory::Storage),
    ("minecraft:crafting_table", ItemCategory::Storage),
    ("minecraft:anvil", ItemCategory::Storage),
    ("minecraft:enchanting_table", ItemCategory::Storage),
    // Music discs
    ("minecraft:music_disc_13", ItemCategory::Music),
    ("minecraft:music_disc_cat", ItemCategory::Music),
    ("minecraft:music_disc_blocks", ItemCategory::Music),
    ("minecraft:music_disc_chirp", ItemCategory::Music),
    ("minecraft:music_disc_far", ItemCategory::Music),
    ("minecraft:music_disc_mall", ItemCategory::Music),
    ("minecraft:music_disc_mellohi", ItemCategory::Music),
    ("minecraft:music_disc_stal", ItemCategory::Music),
    ("minecraft:music_disc_strad", ItemCategory::Music),
    ("minecraft:music_disc_ward", ItemCategory::Music),
    ("minecraft:music_disc_11", ItemCategory::Music),
    ("minecraft:music_disc_wait", ItemCategory::Music),
    ("minecraft:music_disc_otherside", ItemCategory::Music),
    ("minecraft:music_disc_5", ItemCategory::Music),
    ("minecraft:music_disc_pigstep", ItemCategory::Music),
    ("minecraft:music_disc_relic", ItemCategory::Music),
    ("minecraft:music_disc_creator", ItemCategory::Music),
    ("minecraft:music_disc_creator_music_box", ItemCategory::Music),
    ("minecraft:music_disc_precipice", ItemCategory::Music),
    // Common building blocks people stash in chests
    ("minecraft:oak_planks", ItemCategory::Blocks),
    ("minecraft:spruce_planks", ItemCategory::Blocks),
    ("minecraft:oak_log", ItemCategory::Blocks),
    ("minecraft:cobblestone", ItemCategory::Blocks),
    ("minecraft:stone", ItemCategory::Blocks),
    ("minecraft:stone_bricks", ItemCategory::Blocks),
    ("minecraft:deepslate_bricks", ItemCategory::Blocks),
    ("minecraft:glass", ItemCategory::Blocks),
    ("minecraft:white_wool", ItemCategory::Blocks),
    ("minecraft:white_concrete", ItemCategory::Blocks),
    ("minecraft:obsidian", ItemCategory::Blocks),
    ("minecraft:dirt", ItemCategory::Blocks),
    ("minecraft:sand", ItemCategory::Blocks),
    ("minecraft:gravel", ItemCategory::Blocks),
    ("minecraft:scaffolding", ItemCategory::Blocks),
];

/// Creative-inventory-style item categories for the Container Composer and item browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemCategory {
    All,
    Redstone,
    Ores,
    Tools,
    Food,
    Brewing,
    Music,
    Storage,
    Blocks,
}

impl ItemCategory {
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Redstone,
        Self::Ores,
        Self::Tools,
        Self::Food,
        Self::Brewing,
        Self::Music,
        Self::Storage,
        Self::Blocks,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Redstone => "Redstone",
            Self::Ores => "Materials",
            Self::Tools => "Tools",
            Self::Food => "Food",
            Self::Brewing => "Brewing",
            Self::Music => "Discs",
            Self::Storage => "Storage",
            Self::Blocks => "Blocks",
        }
    }
}

/// Entry in the searchable item catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemEntry {
    pub id: String,
    pub label: String,
    pub category: ItemCategory,
    pub max_stack: u8,
}

struct ItemIconCache {
    pack_version: u64,
    entries: HashMap<String, Option<Arc<RenderImage>>>,
    discovered_items: Vec<ItemEntry>,
}

static ITEM_CACHE: RwLock<Option<ItemIconCache>> = RwLock::new(None);

/// Normalize an item ID to canonical `"minecraft:name"` form (strips any `[state]` suffix).
pub fn canonical_item_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = trimmed.split('[').next().unwrap_or(trimmed).trim();
    if base.is_empty() {
        return String::new();
    }
    let lower = base.to_ascii_lowercase();
    if lower.contains(':') {
        lower
    } else {
        format!("minecraft:{lower}")
    }
}

/// Vanilla stack size limit for an item (`1`, `16`, or `64`), matching `flow_engine::containers`.
pub fn max_stack_size(item_id: &str) -> u8 {
    let canon = canonical_item_id(item_id);
    let short = canon.strip_prefix("minecraft:").unwrap_or(&canon);

    if matches!(
        short,
        "ender_pearl"
            | "egg"
            | "snowball"
            | "bucket"
            | "honey_bottle"
            | "armor_stand"
            | "wind_charge"
    ) || short.ends_with("_sign")
        || short.ends_with("_hanging_sign")
        || short.ends_with("_banner")
    {
        return 16;
    }

    if short.ends_with("_sword")
        || short.ends_with("_pickaxe")
        || short.ends_with("_axe")
        || short.ends_with("_shovel")
        || short.ends_with("_hoe")
        || short.ends_with("_helmet")
        || short.ends_with("_chestplate")
        || short.ends_with("_leggings")
        || short.ends_with("_boots")
        || short.ends_with("_horse_armor")
        || short.ends_with("_boat")
        || short.ends_with("_raft")
        || short.ends_with("_minecart")
        || short.ends_with("_bucket")
        || short.ends_with("_bed")
        || short.ends_with("_shulker_box")
        || short.ends_with("_stew")
        || short.ends_with("_soup")
        || short.starts_with("music_disc_")
        || matches!(
            short,
            "shulker_box"
                | "bow"
                | "crossbow"
                | "trident"
                | "mace"
                | "shield"
                | "elytra"
                | "fishing_rod"
                | "carrot_on_a_stick"
                | "warped_fungus_on_a_stick"
                | "flint_and_steel"
                | "shears"
                | "spyglass"
                | "brush"
                | "goat_horn"
                | "totem_of_undying"
                | "saddle"
                | "minecart"
                | "potion"
                | "splash_potion"
                | "lingering_potion"
                | "enchanted_book"
                | "writable_book"
                | "written_book"
                | "knowledge_book"
                | "cake"
                | "wolf_armor"
                | "bundle"
        )
    {
        return 1;
    }

    64
}

/// Vanilla Minecraft redstone comparator signal (`0..=15`) for a container with `slots` slots.
pub fn comparator_signal_for_slots(slots: usize, items: &[(String, u32)]) -> u8 {
    if slots == 0 || items.is_empty() {
        return 0;
    }
    let mut sum_ratios = 0.0_f64;
    let mut non_empty = false;
    for (id, count) in items {
        if *count == 0 {
            continue;
        }
        non_empty = true;
        let max_s = max_stack_size(id).max(1) as f64;
        // A single entry with count > max_stack spreads across multiple stacks.
        let mut remaining = *count;
        while remaining > 0 {
            let chunk = remaining.min(max_s as u32);
            sum_ratios += (chunk as f64) / max_s;
            remaining -= chunk;
        }
    }
    if !non_empty {
        return 0;
    }
    let fill = (sum_ratios / (slots as f64)).clamp(0.0, 1.0);
    let signal = (fill * 14.0).floor() as u8 + 1;
    signal.min(15)
}

/// Compute minimal stacks of `filler_item` that produce exact comparator signal `0..=15`
/// in a container with `slots` slots.
pub fn items_for_signal(slots: usize, target_signal: u8, filler_item: &str) -> Vec<(String, u32)> {
    let target = target_signal.min(15);
    if target == 0 || slots == 0 {
        return Vec::new();
    }
    let canon = canonical_item_id(filler_item);
    let max_s = max_stack_size(&canon).max(1) as usize;
    let max_total = slots * max_s;

    let count_for_signal = |sig: u8| -> usize {
        if sig == 0 {
            return 0;
        }
        if sig == 1 {
            return 1;
        }
        if sig >= 15 {
            return max_total;
        }
        let approx = (((sig as f64 - 1.0) * (slots as f64) * (max_s as f64)) / 14.0).ceil() as usize;
        approx.clamp(1, max_total)
    };

    let mut total = count_for_signal(target);
    let eval = |n: usize| -> u8 {
        if n == 0 {
            return 0;
        }
        let ratio = (n as f64) / ((slots * max_s) as f64);
        (((ratio.clamp(0.0, 1.0) * 14.0).floor() as u8) + 1).min(15)
    };
    if eval(total) != target {
        for cand in 1..=max_total {
            if eval(cand) == target {
                total = cand;
                break;
            }
        }
    }

    let mut out = Vec::new();
    let mut rem = total as u32;
    while rem > 0 {
        let take = rem.min(max_s as u32);
        out.push((canon.clone(), take));
        rem -= take;
    }
    out
}

/// Fetch (or lazily render and cache) the picture for a Minecraft item ID using the active
/// resource pack. Uses `minecraft:item/<tex>` textures first and falls back to 3D block pictures
/// for block items.
pub fn item_picture(item_id: &str) -> Option<Arc<RenderImage>> {
    let canon = canonical_item_id(item_id);
    if canon.is_empty() || BlockCatalog::is_air(&canon) {
        return None;
    }

    let (pack_version, pack) = current_resource_pack();
    if let Ok(guard) = ITEM_CACHE.read()
        && let Some(cache) = guard.as_ref()
        && cache.pack_version == pack_version
        && let Some(cached) = cache.entries.get(&canon)
    {
        return cached.clone();
    }

    let rendered = render_item_picture_rgba(&pack, &canon)
        .and_then(|rgba| rgba_to_render_image(ITEM_ICON_SIZE, ITEM_ICON_SIZE, rgba))
        .or_else(|| block_picture(&canon));

    if let Ok(mut guard) = ITEM_CACHE.write() {
        let cache = guard.get_or_insert_with(|| ItemIconCache {
            pack_version,
            entries: HashMap::new(),
            discovered_items: build_discovered_items(&pack),
        });
        if cache.pack_version != pack_version {
            cache.pack_version = pack_version;
            cache.entries.clear();
            cache.discovered_items = build_discovered_items(&pack);
        }
        cache.entries.insert(canon, rendered.clone());
    }

    rendered
}

/// Render an item picture directly from an explicit [`ResourcePackSource`] without touching
/// global caches (useful for deterministic tests).
pub fn item_picture_from_pack(
    pack: &ResourcePackSource,
    item_id: &str,
) -> Option<Arc<RenderImage>> {
    let canon = canonical_item_id(item_id);
    if canon.is_empty() || BlockCatalog::is_air(&canon) {
        return None;
    }
    render_item_picture_rgba(pack, &canon)
        .and_then(|rgba| rgba_to_render_image(ITEM_ICON_SIZE, ITEM_ICON_SIZE, rgba))
        .or_else(|| block_picture_from_pack(pack, &canon))
}

/// Render a crisp `size_px × size_px` GPUI thumbnail for any Minecraft item (with block fallback
/// and a deterministic coloured badge if neither texture is loaded yet).
pub fn render_item_thumbnail(item_id: &str, size_px: f32) -> AnyElement {
    if let Some(picture) = item_picture(item_id) {
        img(picture)
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        let swatch = fallback_item_color(item_id);
        div()
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .rounded(px(3.0))
            .bg(rgba(swatch))
            .into_any_element()
    }
}

/// True if `raw` matches a known non-block item (or curated item) in the live catalog or pack.
pub fn is_known_item_id(raw: &str) -> bool {
    let canon = canonical_item_id(raw);
    if canon.is_empty() || BlockCatalog::is_air(&canon) {
        return false;
    }
    if CURATED_ITEMS.iter().any(|(id, _)| *id == canon) {
        return true;
    }
    if MUSIC_DISCS.iter().any(|(_, id)| *id == canon) {
        return true;
    }
    let items = all_items_snapshot();
    items.iter().any(|e| e.id == canon)
}

/// Search the merged item + block catalog by category and substring query.
pub fn search_items(category: ItemCategory, query: &str, limit: usize) -> Vec<ItemEntry> {
    let all = all_items_snapshot();
    let q = query.trim().to_ascii_lowercase();
    let q_stripped = q.strip_prefix("minecraft:").unwrap_or(&q);

    let mut scored: Vec<(u8, usize, ItemEntry)> = Vec::new();
    for (idx, entry) in all.into_iter().enumerate() {
        if category != ItemCategory::All && entry.category != category {
            continue;
        }
        if q_stripped.is_empty() {
            scored.push((0, idx, entry));
            continue;
        }
        let short = entry.id.strip_prefix("minecraft:").unwrap_or(&entry.id);
        let label_l = entry.label.to_ascii_lowercase();
        let rank = if short == q_stripped || entry.id == q {
            0
        } else if short.starts_with(q_stripped) || label_l.starts_with(q_stripped) {
            1
        } else if short.split('_').any(|w| w.starts_with(q_stripped)) {
            2
        } else if short.contains(q_stripped) || label_l.contains(q_stripped) {
            3
        } else {
            continue;
        };
        scored.push((rank, idx, entry));
    }

    scored.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, e)| e)
        .collect()
}

fn all_items_snapshot() -> Vec<ItemEntry> {
    let (pack_version, pack) = current_resource_pack();
    if let Ok(guard) = ITEM_CACHE.read()
        && let Some(cache) = guard.as_ref()
        && cache.pack_version == pack_version
    {
        return cache.discovered_items.clone();
    }
    let built = build_discovered_items(&pack);
    if let Ok(mut guard) = ITEM_CACHE.write() {
        let cache = guard.get_or_insert_with(|| ItemIconCache {
            pack_version,
            entries: HashMap::new(),
            discovered_items: built.clone(),
        });
        if cache.pack_version != pack_version {
            cache.pack_version = pack_version;
            cache.entries.clear();
            cache.discovered_items = built.clone();
        }
    }
    built
}

fn build_discovered_items(pack: &ResourcePackSource) -> Vec<ItemEntry> {
    let mut seen: BTreeMap<String, ItemCategory> = BTreeMap::new();
    let mut ordered: Vec<ItemEntry> = Vec::with_capacity(600);

    // 1. Curated items first in ergonomic order (redstone, gems, tools, food, brewing, storage, discs).
    for &(id, cat) in CURATED_ITEMS {
        if seen.insert(id.to_owned(), cat).is_none() {
            ordered.push(ItemEntry {
                id: id.to_owned(),
                label: pretty_item_label(id),
                category: cat,
                max_stack: max_stack_size(id),
            });
        }
    }

    // 2. Discover every vanilla `minecraft:item/*` texture from the loaded resource pack.
    let mut pack_items: Vec<String> = pack
        .list_textures()
        .into_iter()
        .filter_map(|t| {
            let short = t.strip_prefix("minecraft:item/")?;
            if should_skip_texture_stem(short) {
                return None;
            }
            Some(format!("minecraft:{short}"))
        })
        .collect();
    pack_items.sort();
    pack_items.dedup();

    for id in pack_items {
        if seen.contains_key(&id) {
            continue;
        }
        let cat = classify_item(&id);
        seen.insert(id.clone(), cat);
        ordered.push(ItemEntry {
            label: pretty_item_label(&id),
            max_stack: max_stack_size(&id),
            id,
            category: cat,
        });
    }

    // 3. Append full-cube & notable blocks from blockpedia so any block can also be put in chests.
    for blk in catalog().all() {
        if BlockCatalog::is_air(blk.id) || seen.contains_key(blk.id) {
            continue;
        }
        if !blk.full_cube
            && !blk.id.contains("stairs")
            && !blk.id.contains("slab")
            && !blk.id.contains("torch")
            && !blk.id.contains("lantern")
            && !blk.id.contains("chest")
            && !blk.id.contains("shulker")
        {
            continue;
        }
        seen.insert(blk.id.to_owned(), ItemCategory::Blocks);
        ordered.push(ItemEntry {
            id: blk.id.to_owned(),
            label: blk.display_name.to_owned(),
            category: ItemCategory::Blocks,
            max_stack: max_stack_size(blk.id),
        });
    }

    ordered
}

fn should_skip_texture_stem(short: &str) -> bool {
    // Filter animation / state / UI overlay sub-textures from `textures/item/`.
    if short.contains('/')
        || short.ends_with("_overlay")
        || short.starts_with("empty_")
        || short.starts_with("broken_")
        || short.contains("_pulling_")
        || short.contains("_standby")
        || short.contains("_charged")
        || short.contains("_cast")
        || short.ends_with("_base")
        || short.ends_with("_open_back")
        || short.ends_with("_open_front")
        || short.ends_with("_filled")
        || short.ends_with("_trim")
        || short.ends_with("_lit")
        || short.starts_with("spyglass_model")
    {
        return true;
    }
    // Animated compass/clock frame indices (`clock_00`..`clock_63`, `compass_00`..`compass_31`).
    if let Some(rest) = short
        .strip_prefix("clock_")
        .or_else(|| short.strip_prefix("compass_"))
        .or_else(|| short.strip_prefix("recovery_compass_"))
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    false
}

fn classify_item(canon: &str) -> ItemCategory {
    let s = canon.strip_prefix("minecraft:").unwrap_or(canon);
    if s.starts_with("music_disc_") {
        ItemCategory::Music
    } else if s.contains("redstone")
        || s.contains("rail")
        || s.contains("minecart")
        || s.contains("piston")
        || s.contains("repeater")
        || s.contains("comparator")
        || s.contains("hopper")
        || s.contains("observer")
        || s.contains("dispenser")
        || s.contains("dropper")
    {
        ItemCategory::Redstone
    } else if s.contains("potion")
        || s.contains("blaze")
        || s.contains("brewing")
        || s.contains("bottle")
        || s.contains("wart")
    {
        ItemCategory::Brewing
    } else if s.ends_with("_sword")
        || s.ends_with("_pickaxe")
        || s.ends_with("_axe")
        || s.ends_with("_shovel")
        || s.ends_with("_hoe")
        || s.ends_with("_helmet")
        || s.ends_with("_chestplate")
        || s.ends_with("_leggings")
        || s.ends_with("_boots")
        || s.ends_with("_bucket")
        || s.ends_with("_boat")
        || s.contains("arrow")
        || s.contains("bow")
    {
        ItemCategory::Tools
    } else if s.contains("cooked_")
        || s.contains("apple")
        || s.contains("bread")
        || s.contains("berry")
        || s.contains("berries")
        || s.contains("stew")
        || s.contains("soup")
        || s.contains("pie")
        || s.contains("cake")
        || s.contains("carrot")
        || s.contains("potato")
        || s.contains("melon")
        || s.contains("beef")
        || s.contains("pork")
        || s.contains("mutton")
        || s.contains("cod")
        || s.contains("salmon")
    {
        ItemCategory::Food
    } else if s.contains("chest")
        || s.contains("barrel")
        || s.contains("shulker")
        || s.contains("sign")
        || s.contains("furnace")
        || s.contains("smoker")
        || s.contains("jukebox")
        || s.contains("lectern")
        || s.contains("item_frame")
    {
        ItemCategory::Storage
    } else {
        ItemCategory::Ores
    }
}

pub fn pretty_item_label(canon: &str) -> String {
    let short = canon.strip_prefix("minecraft:").unwrap_or(canon);
    short
        .split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Alias table for vanilla items whose 2D sprite texture name differs from their item ID.
fn item_texture_alias(short: &str) -> Option<&'static str> {
    Some(match short {
        "clock" => "minecraft:item/clock_00",
        "compass" => "minecraft:item/compass_16",
        "recovery_compass" => "minecraft:item/recovery_compass_16",
        "crossbow" => "minecraft:item/crossbow_standby",
        "filled_map" => "minecraft:item/filled_map",
        "writable_book" => "minecraft:item/writable_book",
        "written_book" => "minecraft:item/written_book",
        _ => return None,
    })
}

fn render_item_picture_rgba(pack: &ResourcePackSource, canon: &str) -> Option<Vec<u8>> {
    let short = canon.strip_prefix("minecraft:").unwrap_or(canon);

    // Certain full-3D container blocks look better as isometric block cubes than flat item icons.
    if matches!(
        short,
        "chest"
            | "trapped_chest"
            | "ender_chest"
            | "barrel"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "dispenser"
            | "dropper"
            | "jukebox"
            | "lectern"
            | "shulker_box"
    ) || short.ends_with("_shulker_box")
    {
        return None;
    }

    let primary_tex = item_texture_alias(short)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("minecraft:item/{short}"));

    let (w, h, pixels) = load_first_square_frame(pack, &primary_tex)?;
    let mut frame = pixels;

    // Potions compose `item/potion` (glass bottle) over tinted `item/potion_overlay` (liquid).
    if matches!(short, "potion" | "splash_potion" | "lingering_potion")
        && let Some((ow, oh, overlay)) =
            load_first_square_frame(pack, "minecraft:item/potion_overlay")
        && ow == w
        && oh == h
    {
        let tint: [u16; 3] = [56, 93, 198]; // Classic water/healing-blue potion liquid
        for (dst, src) in frame.chunks_exact_mut(4).zip(overlay.chunks_exact(4)) {
            if src[3] == 0 {
                continue;
            }
            let r = ((src[0] as u16 * tint[0]) / 255) as u8;
            let g = ((src[1] as u16 * tint[1]) / 255) as u8;
            let b = ((src[2] as u16 * tint[2]) / 255) as u8;
            if dst[3] == 0 {
                dst[0] = r;
                dst[1] = g;
                dst[2] = b;
                dst[3] = src[3];
            } else {
                // Blend liquid beneath glass bottle highlight.
                let da = dst[3] as u16;
                let inv = 255 - da;
                dst[0] = ((dst[0] as u16 * da + r as u16 * inv) / 255) as u8;
                dst[1] = ((dst[1] as u16 * da + g as u16 * inv) / 255) as u8;
                dst[2] = ((dst[2] as u16 * da + b as u16 * inv) / 255) as u8;
                dst[3] = dst[3].max(src[3]);
            }
        }
    }

    Some(scale_nearest_rgba(&frame, w, h, ITEM_ICON_SIZE, ITEM_ICON_SIZE))
}

fn load_first_square_frame(pack: &ResourcePackSource, tex_name: &str) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h, _, _) = pack.get_texture_info(tex_name)?;
    if w == 0 || h == 0 {
        return None;
    }
    let pixels = pack.get_texture_pixels(tex_name)?;
    let side = w.min(h);
    let needed = (side as usize) * (side as usize) * 4;
    if pixels.len() < needed {
        return None;
    }
    let mut out = Vec::with_capacity(needed);
    if side == w {
        out.extend_from_slice(&pixels[..needed]);
    } else {
        for row in 0..side as usize {
            let start = row * w as usize * 4;
            let end = start + side as usize * 4;
            if end > pixels.len() {
                return None;
            }
            out.extend_from_slice(&pixels[start..end]);
        }
    }
    Some((side, side, out))
}

fn scale_nearest_rgba(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dw as usize) * (dh as usize) * 4];
    for dy in 0..dh {
        let sy = ((dy as u64 * sh as u64) / dh as u64).min(sh as u64 - 1) as usize;
        for dx in 0..dw {
            let sx = ((dx as u64 * sw as u64) / dw as u64).min(sw as u64 - 1) as usize;
            let si = (sy * sw as usize + sx) * 4;
            let di = (dy as usize * dw as usize + dx as usize) * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

fn fallback_item_color(item_id: &str) -> u32 {
    let canon = canonical_item_id(item_id);
    if let Some(entry) = catalog().get(&canon)
        && let Some([r, g, b]) = entry.rgb
    {
        return ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff;
    }
    let short = canon.strip_prefix("minecraft:").unwrap_or(&canon);
    match short {
        s if s.contains("diamond") => 0x4aed_d9ff,
        s if s.contains("emerald") => 0x17dd_62ff,
        s if s.contains("redstone") => 0xd92b_2bff,
        s if s.contains("gold") || s.contains("clock") || s.contains("blaze") => 0xfadf_4bff,
        s if s.contains("iron") || s.contains("bucket") || s.contains("compass") => 0xcfd6_deff,
        s if s.contains("netherite") || s.contains("coal") => 0x4a46_4eff,
        s if s.contains("lapis") || s.contains("potion") => 0x3b6e_d6ff,
        s if s.contains("music_disc") => 0x9b6b_f5ff,
        _ => 0x8b94_9eff,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_stack_sizes_match_vanilla() {
        assert_eq!(max_stack_size("minecraft:diamond"), 64);
        assert_eq!(max_stack_size("minecraft:ender_pearl"), 16);
        assert_eq!(max_stack_size("minecraft:oak_sign"), 16);
        assert_eq!(max_stack_size("minecraft:wooden_shovel"), 1);
        assert_eq!(max_stack_size("minecraft:music_disc_pigstep"), 1);
        assert_eq!(max_stack_size("minecraft:potion"), 1);
        assert_eq!(max_stack_size("minecraft:water_bucket"), 1);
    }

    #[test]
    fn comparator_signal_round_trips_0_through_15() {
        for slots in [3usize, 5, 9, 27] {
            for target in 0..=15u8 {
                let items = items_for_signal(slots, target, "minecraft:redstone");
                let actual = comparator_signal_for_slots(slots, &items);
                assert_eq!(
                    actual, target,
                    "slots={slots} target={target} items={items:?}"
                );
            }
        }
    }

    #[test]
    fn item_picture_renders_from_pack_and_falls_back_to_block() {
        let pack = ResourcePackSource::builtin_procedural();
        // Block item falls back cleanly to block_picture_from_pack
        let oak = item_picture_from_pack(&pack, "minecraft:oak_planks");
        assert!(oak.is_some(), "block items should fall back to block picture");

        // Curated catalog search finds items by keyword and category
        let redstone = search_items(ItemCategory::Redstone, "comp", 10);
        assert!(
            redstone.iter().any(|e| e.id == "minecraft:comparator"),
            "expected comparator in redstone search: {redstone:?}"
        );
        let discs = search_items(ItemCategory::Music, "pigstep", 10);
        assert_eq!(discs.len(), 1);
        assert_eq!(discs[0].id, "minecraft:music_disc_pigstep");
    }

    #[test]
    fn real_pack_zip_renders_item_textures_if_present() {
        let pack_path = std::env::var("FLOW_STUDIO_PACK_ZIP")
            .unwrap_or_else(|_| "../openschematic/storage/minecraft/pack.zip".to_owned());
        let Ok(bytes) = std::fs::read(&pack_path) else {
            return;
        };
        let pack = ResourcePackSource::from_bytes_with_builtin_fallback(&bytes)
            .expect("pack.zip should parse");
        for item in [
            "minecraft:diamond",
            "minecraft:redstone",
            "minecraft:music_disc_pigstep",
            "minecraft:clock",
            "minecraft:compass",
            "minecraft:potion",
            "minecraft:nether_star",
            "minecraft:written_book",
            "minecraft:chest",
            "minecraft:barrel",
        ] {
            assert!(
                item_picture_from_pack(&pack, item).is_some(),
                "expected item picture for {item} from pack.zip"
            );
        }
    }
}
