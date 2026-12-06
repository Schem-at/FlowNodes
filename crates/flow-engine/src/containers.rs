//! Minecraft container & block-data NBT builders, readers, comparator signal solver, and item BOM.
//!
//! Produces dual-compatible NBT (Minecraft 1.20.5+/1.21 `count`/`components` alongside <=1.20.4
//! `Count`/`tag`) so generated `.schem` and `.litematic` schematics work cleanly across versions.

use crate::value::normalize_block_id;
use nucleation::block_entity::BlockEntity;
use nucleation::block_position::BlockPosition;
use nucleation::nbt::{NbtMap, NbtValue};
use nucleation::{Entity, NbtValue as EntityNbtValue, UniversalSchematic};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as JsonValue};
use std::collections::{BTreeMap, HashMap};

/// Metadata describing a Minecraft container block type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContainerKindSpec {
    pub entity_id: &'static str,
    pub slots: usize,
    pub default_block: &'static str,
}

/// Normalize a Minecraft item ID (defaults to `minecraft:` namespace, strips accidental whitespace).
pub fn normalize_item_id(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    if s.contains(':') {
        s.to_owned()
    } else {
        format!("minecraft:{s}")
    }
}

/// Look up slot count and block-entity ID for any standard container block state string.
pub fn container_spec_for_block(block_state: &str) -> ContainerKindSpec {
    let norm = normalize_block_id(block_state);
    let base = norm.split('[').next().unwrap_or(&norm);
    let short = base.strip_prefix("minecraft:").unwrap_or(base);
    if short == "hopper" {
        ContainerKindSpec {
            entity_id: "minecraft:hopper",
            slots: 5,
            default_block: "minecraft:hopper",
        }
    } else if short == "dispenser" {
        ContainerKindSpec {
            entity_id: "minecraft:dispenser",
            slots: 9,
            default_block: "minecraft:dispenser",
        }
    } else if short == "dropper" {
        ContainerKindSpec {
            entity_id: "minecraft:dropper",
            slots: 9,
            default_block: "minecraft:dropper",
        }
    } else if short == "crafter" {
        ContainerKindSpec {
            entity_id: "minecraft:crafter",
            slots: 9,
            default_block: "minecraft:crafter",
        }
    } else if short == "furnace" {
        ContainerKindSpec {
            entity_id: "minecraft:furnace",
            slots: 3,
            default_block: "minecraft:furnace",
        }
    } else if short == "blast_furnace" {
        ContainerKindSpec {
            entity_id: "minecraft:blast_furnace",
            slots: 3,
            default_block: "minecraft:blast_furnace",
        }
    } else if short == "smoker" {
        ContainerKindSpec {
            entity_id: "minecraft:smoker",
            slots: 3,
            default_block: "minecraft:smoker",
        }
    } else if short == "brewing_stand" {
        ContainerKindSpec {
            entity_id: "minecraft:brewing_stand",
            slots: 5,
            default_block: "minecraft:brewing_stand",
        }
    } else if short == "chiseled_bookshelf" {
        ContainerKindSpec {
            entity_id: "minecraft:chiseled_bookshelf",
            slots: 6,
            default_block: "minecraft:chiseled_bookshelf",
        }
    } else if short == "decorated_pot" {
        ContainerKindSpec {
            entity_id: "minecraft:decorated_pot",
            slots: 1,
            default_block: "minecraft:decorated_pot",
        }
    } else if short == "barrel" {
        ContainerKindSpec {
            entity_id: "minecraft:barrel",
            slots: 27,
            default_block: "minecraft:barrel",
        }
    } else if short == "trapped_chest" {
        ContainerKindSpec {
            entity_id: "minecraft:trapped_chest",
            slots: 27,
            default_block: "minecraft:trapped_chest",
        }
    } else if short == "shulker_box" || short.ends_with("_shulker_box") {
        ContainerKindSpec {
            entity_id: "minecraft:shulker_box",
            slots: 27,
            default_block: "minecraft:shulker_box",
        }
    } else {
        ContainerKindSpec {
            entity_id: "minecraft:chest",
            slots: 27,
            default_block: "minecraft:chest",
        }
    }
}

/// Vanilla Minecraft max stack size for an item ID (`1`, `16`, or `64`).
pub fn max_stack_size(item_id: &str) -> u32 {
    let short = item_id
        .trim()
        .strip_prefix("minecraft:")
        .unwrap_or(item_id.trim());

    // Stack-to-16 items
    if matches!(
        short,
        "ender_pearl"
            | "snowball"
            | "egg"
            | "bucket"
            | "armor_stand"
            | "honey_bottle"
            | "written_book"
            | "wind_charge"
    ) || short.ends_with("_sign")
        || short.ends_with("_banner")
    {
        return 16;
    }

    // Non-stackable (max stack 1) items
    if short.starts_with("music_disc_")
        || short.ends_with("_sword")
        || short.ends_with("_pickaxe")
        || short.ends_with("_axe")
        || short.ends_with("_shovel")
        || short.ends_with("_hoe")
        || short.ends_with("_helmet")
        || short.ends_with("_chestplate")
        || short.ends_with("_leggings")
        || short.ends_with("_boots")
        || short.ends_with("_horse_armor")
        || short.ends_with("_shulker_box")
        || short == "shulker_box"
        || short.ends_with("_bed")
        || short.ends_with("_boat")
        || short.ends_with("_raft")
        || short.ends_with("_bucket")
        || short.ends_with("_minecart")
        || short.ends_with("_stew")
        || short.ends_with("_soup")
        || matches!(
            short,
            "bow"
                | "crossbow"
                | "trident"
                | "mace"
                | "shield"
                | "elytra"
                | "fishing_rod"
                | "flint_and_steel"
                | "shears"
                | "spyglass"
                | "brush"
                | "goat_horn"
                | "saddle"
                | "minecart"
                | "potion"
                | "splash_potion"
                | "lingering_potion"
                | "enchanted_book"
                | "writable_book"
                | "totem_of_undying"
                | "cake"
                | "carrot_on_a_stick"
                | "warped_fungus_on_a_stick"
                | "bundle"
        )
    {
        return 1;
    }

    64
}

/// One occupied slot inside a container.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerSlot {
    pub slot: u8,
    pub id: String,
    pub count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Exact vanilla Minecraft comparator signal strength (0..=15) for a container with `slot_count`
/// slots holding `items`.
pub fn comparator_signal(slot_count: usize, items: &[ContainerSlot]) -> u8 {
    if slot_count == 0 || items.is_empty() {
        return 0;
    }
    let mut sum = 0.0_f64;
    let mut non_empty = false;
    for item in items {
        if item.count == 0 || item.id.is_empty() {
            continue;
        }
        non_empty = true;
        let max_s = max_stack_size(&item.id).max(1) as f64;
        sum += (item.count as f64) / max_s;
    }
    if !non_empty {
        return 0;
    }
    let ratio = (sum / (slot_count as f64)).clamp(0.0, 1.0);
    let sig = (1.0 + ratio * 14.0).floor() as i32;
    sig.clamp(0, 15) as u8
}

/// Compute the minimal item list producing an exact comparator `signal` (0..=15) in a container
/// with `slot_count` slots using `filler_item` (default `'minecraft:redstone'`).
pub fn items_for_signal(slot_count: usize, signal: u8, filler_item: &str) -> Vec<ContainerSlot> {
    let sig = signal.min(15);
    if sig == 0 || slot_count == 0 {
        return Vec::new();
    }
    let item_id = if filler_item.trim().is_empty() {
        "minecraft:redstone".to_owned()
    } else {
        normalize_item_id(filler_item)
    };
    let stack_max = max_stack_size(&item_id).max(1);
    let capacity = (slot_count as u32).saturating_mul(stack_max);

    // Exact Minecraft inverse formula: minimum item count `n` such that floor(1 + 14 * n / cap) >= sig.
    let min_items = if sig == 1 {
        1u32
    } else {
        let num = (sig as u64 - 1) * (capacity as u64);
        let mut n = num.div_ceil(14) as u32;
        while n < capacity {
            let check = (1.0 + 14.0 * (n as f64) / (capacity as f64)).floor() as u8;
            if check >= sig {
                break;
            }
            n += 1;
        }
        n.min(capacity)
    };

    let mut out = Vec::new();
    let mut rem = min_items;
    let mut slot = 0usize;
    while rem > 0 && slot < slot_count {
        let cnt = rem.min(stack_max);
        out.push(ContainerSlot {
            slot: slot as u8,
            id: item_id.clone(),
            count: cnt,
            name: None,
        });
        rem -= cnt;
        slot += 1;
    }
    out
}

fn push_auto_slot(
    by_slot: &mut BTreeMap<u8, ContainerSlot>,
    next_free: &mut usize,
    slot_count: usize,
    id: String,
    count: u32,
    name: Option<String>,
) -> Result<(), String> {
    if id.is_empty() || count == 0 {
        return Ok(());
    }
    let max_s = max_stack_size(&id).max(1);
    let mut rem = count;
    while rem > 0 {
        while *next_free < slot_count && by_slot.contains_key(&(*next_free as u8)) {
            *next_free += 1;
        }
        if *next_free >= slot_count {
            return Err(format!(
                "Container overflow: exceeded {slot_count} slots while placing {id}"
            ));
        }
        let take = rem.min(max_s);
        by_slot.insert(
            *next_free as u8,
            ContainerSlot {
                slot: *next_free as u8,
                id: id.clone(),
                count: take,
                name: name.clone(),
            },
        );
        rem -= take;
        *next_free += 1;
    }
    Ok(())
}

/// Parse flexible JS `items` JSON into normalized [`ContainerSlot`] entries:
/// - Array of `'minecraft:diamond'`, `['minecraft:diamond', 16]`, or `{ id, count?, slot?, name? }`
/// - Object mapping slot index strings (`"0"`, `"4"`) to any of the above item forms.
pub fn parse_container_items_json(
    items_val: &JsonValue,
    slot_count: usize,
) -> Result<Vec<ContainerSlot>, String> {
    let mut by_slot: BTreeMap<u8, ContainerSlot> = BTreeMap::new();
    let mut next_free: usize = 0;

    let parse_one = |val: &JsonValue| -> Result<(Option<u8>, String, u32, Option<String>), String> {
        match val {
            JsonValue::Null => Ok((None, String::new(), 0, None)),
            JsonValue::String(s) => Ok((None, normalize_item_id(s), 1, None)),
            JsonValue::Array(pair) => {
                let id = pair
                    .first()
                    .and_then(JsonValue::as_str)
                    .map(normalize_item_id)
                    .unwrap_or_default();
                let count = pair
                    .get(1)
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(1) as u32;
                let name = pair
                    .get(2)
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                Ok((None, id, count, name))
            }
            JsonValue::Object(obj) => {
                let id = obj
                    .get("id")
                    .or_else(|| obj.get("item"))
                    .and_then(JsonValue::as_str)
                    .map(normalize_item_id)
                    .unwrap_or_default();
                let count = obj
                    .get("count")
                    .or_else(|| obj.get("Count"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(1) as u32;
                let slot = obj.get("slot").or_else(|| obj.get("Slot")).and_then(|v| {
                    v.as_u64()
                        .map(|n| n as u8)
                        .or_else(|| v.as_str().and_then(|s| s.parse::<u8>().ok()))
                });
                let name = obj
                    .get("name")
                    .or_else(|| obj.get("customName"))
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                Ok((slot, id, count, name))
            }
            other => Err(format!("Unsupported container item spec: {other}")),
        }
    };

    match items_val {
        JsonValue::Null => {}
        JsonValue::Array(arr) => {
            for entry in arr {
                let (slot, id, count, name) = parse_one(entry)?;
                if id.is_empty() || count == 0 {
                    continue;
                }
                if let Some(s) = slot {
                    if (s as usize) >= slot_count {
                        return Err(format!(
                            "Slot {s} out of range for container with {slot_count} slots"
                        ));
                    }
                    let max_s = max_stack_size(&id).max(1);
                    by_slot.insert(
                        s,
                        ContainerSlot {
                            slot: s,
                            id,
                            count: count.min(max_s),
                            name,
                        },
                    );
                } else {
                    push_auto_slot(&mut by_slot, &mut next_free, slot_count, id, count, name)?;
                }
            }
        }
        JsonValue::Object(map) => {
            for (k, v) in map {
                let slot_num = k.parse::<usize>().map_err(|_| {
                    format!("Container slot map key {k:?} must be an integer slot index")
                })?;
                if slot_num >= slot_count {
                    return Err(format!(
                        "Slot {slot_num} out of range for container with {slot_count} slots"
                    ));
                }
                let (_, id, count, name) = parse_one(v)?;
                if id.is_empty() || count == 0 {
                    continue;
                }
                let max_s = max_stack_size(&id).max(1);
                by_slot.insert(
                    slot_num as u8,
                    ContainerSlot {
                        slot: slot_num as u8,
                        id,
                        count: count.min(max_s),
                        name,
                    },
                );
            }
        }
        other => return Err(format!("Container items must be an array or slot map, got {other}")),
    }

    Ok(by_slot.into_values().collect())
}

fn item_stack_nbt(id: &str, count: u32, slot: Option<u8>, custom_name: Option<&str>) -> NbtValue {
    let mut map = NbtMap::new();
    if let Some(s) = slot {
        map.insert("Slot".to_owned(), NbtValue::Byte(s as i8));
    }
    map.insert("id".to_owned(), NbtValue::String(id.to_owned()));
    map.insert("count".to_owned(), NbtValue::Int(count as i32));
    map.insert("Count".to_owned(), NbtValue::Byte(count.min(127) as i8));
    if let Some(name) = custom_name {
        let json_name = json!({ "text": name }).to_string();
        let mut comp = NbtMap::new();
        comp.insert(
            "minecraft:custom_name".to_owned(),
            NbtValue::String(json_name.clone()),
        );
        map.insert("components".to_owned(), NbtValue::Compound(comp));

        let mut display = NbtMap::new();
        display.insert("Name".to_owned(), NbtValue::String(json_name));
        let mut tag = NbtMap::new();
        tag.insert("display".to_owned(), NbtValue::Compound(display));
        map.insert("tag".to_owned(), NbtValue::Compound(tag));
    }
    NbtValue::Compound(map)
}

fn item_stack_entity_nbt(id: &str, count: u32, custom_name: Option<&str>) -> EntityNbtValue {
    let mut map: HashMap<String, EntityNbtValue> = HashMap::new();
    map.insert("id".to_owned(), EntityNbtValue::String(id.to_owned()));
    map.insert("count".to_owned(), EntityNbtValue::Int(count as i32));
    map.insert("Count".to_owned(), EntityNbtValue::Byte(count.min(127) as i8));
    if let Some(name) = custom_name {
        let json_name = json!({ "text": name }).to_string();
        let mut comp = HashMap::new();
        comp.insert(
            "minecraft:custom_name".to_owned(),
            EntityNbtValue::String(json_name.clone()),
        );
        map.insert("components".to_owned(), EntityNbtValue::Compound(comp));

        let mut display = HashMap::new();
        display.insert("Name".to_owned(), EntityNbtValue::String(json_name));
        let mut tag = HashMap::new();
        tag.insert("display".to_owned(), EntityNbtValue::Compound(display));
        map.insert("tag".to_owned(), EntityNbtValue::Compound(tag));
    }
    EntityNbtValue::Compound(map)
}

/// Build a container `BlockEntity` (`chest`, `barrel`, `hopper`, `shulker_box`, `dispenser`,
/// `dropper`, `furnace`, `brewing_stand`, etc.).
pub fn build_container_block_entity(
    entity_id: &str,
    pos: (i32, i32, i32),
    items: &[ContainerSlot],
    custom_name: Option<&str>,
    lock: Option<&str>,
) -> BlockEntity {
    let mut nbt = NbtMap::new();
    let list: Vec<NbtValue> = items
        .iter()
        .map(|s| item_stack_nbt(&s.id, s.count, Some(s.slot), s.name.as_deref()))
        .collect();
    nbt.insert("Items".to_owned(), NbtValue::List(list));
    if let Some(name) = custom_name
        && !name.is_empty()
    {
        nbt.insert(
            "CustomName".to_owned(),
            NbtValue::String(json!({ "text": name }).to_string()),
        );
    }
    if let Some(key) = lock
        && !key.is_empty()
    {
        nbt.insert("Lock".to_owned(), NbtValue::String(key.to_owned()));
    }
    let mut be = BlockEntity::new(entity_id.to_owned(), pos);
    be.set_nbt(nbt);
    be
}

/// Build a `minecraft:jukebox` block entity holding a music disc (or empty if `disc` is empty).
pub fn build_jukebox_block_entity(pos: (i32, i32, i32), disc: &str) -> (String, BlockEntity) {
    let mut nbt = NbtMap::new();
    let trimmed = disc.trim();
    let block_state = if trimmed.is_empty() {
        "minecraft:jukebox[has_record=false]".to_owned()
    } else {
        let item_id = if trimmed.contains(':') {
            trimmed.to_owned()
        } else if trimmed.starts_with("music_disc_") {
            format!("minecraft:{trimmed}")
        } else {
            format!("minecraft:music_disc_{trimmed}")
        };
        nbt.insert("RecordItem".to_owned(), item_stack_nbt(&item_id, 1, None, None));
        nbt.insert("ticks_since_song_started".to_owned(), NbtValue::Long(0));
        "minecraft:jukebox[has_record=true]".to_owned()
    };
    let mut be = BlockEntity::new("minecraft:jukebox".to_owned(), pos);
    be.set_nbt(nbt);
    (block_state, be)
}

/// Build a `minecraft:lectern` block entity holding a written book and open at `page` (1-based).
pub fn build_lectern_block_entity(
    pos: (i32, i32, i32),
    pages: &[String],
    title: &str,
    author: &str,
    facing: &str,
    page_1_based: usize,
) -> (String, BlockEntity) {
    let dir = match facing {
        "north" | "south" | "east" | "west" => facing,
        _ => "north",
    };
    let mut nbt = NbtMap::new();
    let has_book = !pages.is_empty();
    let block_state = format!("minecraft:lectern[facing={dir},has_book={has_book},powered=false]");
    if has_book {
        let mut book = NbtMap::new();
        book.insert("id".to_owned(), NbtValue::String("minecraft:written_book".to_owned()));
        book.insert("count".to_owned(), NbtValue::Int(1));
        book.insert("Count".to_owned(), NbtValue::Byte(1));

        // 1.20.5+ data components
        let comp_pages: Vec<NbtValue> = pages
            .iter()
            .map(|p| {
                let mut m = NbtMap::new();
                m.insert("raw".to_owned(), NbtValue::String(p.clone()));
                NbtValue::Compound(m)
            })
            .collect();
        let mut title_obj = NbtMap::new();
        title_obj.insert("raw".to_owned(), NbtValue::String(title.to_owned()));
        let mut book_content = NbtMap::new();
        book_content.insert("title".to_owned(), NbtValue::Compound(title_obj));
        book_content.insert("author".to_owned(), NbtValue::String(author.to_owned()));
        book_content.insert("pages".to_owned(), NbtValue::List(comp_pages));
        let mut components = NbtMap::new();
        components.insert(
            "minecraft:written_book_content".to_owned(),
            NbtValue::Compound(book_content),
        );
        book.insert("components".to_owned(), NbtValue::Compound(components));

        // <=1.20.4 legacy `tag`
        let tag_pages: Vec<NbtValue> = pages
            .iter()
            .map(|p| NbtValue::String(json!({ "text": p }).to_string()))
            .collect();
        let mut tag = NbtMap::new();
        tag.insert("title".to_owned(), NbtValue::String(title.to_owned()));
        tag.insert("author".to_owned(), NbtValue::String(author.to_owned()));
        tag.insert("pages".to_owned(), NbtValue::List(tag_pages));
        book.insert("tag".to_owned(), NbtValue::Compound(tag));

        nbt.insert("Book".to_owned(), NbtValue::Compound(book));
        let page_idx = page_1_based.saturating_sub(1).min(pages.len() - 1) as i32;
        nbt.insert("Page".to_owned(), NbtValue::Int(page_idx));
    }
    let mut be = BlockEntity::new("minecraft:lectern".to_owned(), pos);
    be.set_nbt(nbt);
    (block_state, be)
}

/// Build a standing, wall, or hanging sign block state and modern 1.20+ `front_text`/`back_text` NBT.
#[allow(clippy::too_many_arguments)]
pub fn build_sign_block_entity(
    pos: (i32, i32, i32),
    front_lines: &[String],
    back_lines: &[String],
    wood: &str,
    wall: bool,
    hanging: bool,
    facing: &str,
    rotation: i32,
    color: &str,
    glowing: bool,
    waxed: bool,
) -> (String, BlockEntity) {
    let wood_clean = match wood {
        "oak" | "spruce" | "birch" | "jungle" | "acacia" | "dark_oak" | "mangrove" | "cherry"
        | "bamboo" | "crimson" | "warped" | "pale_oak" => wood,
        _ => "oak",
    };
    let dir = match facing {
        "north" | "south" | "east" | "west" => facing,
        _ => "north",
    };
    let rot = rotation.rem_euclid(16);

    let (block_state, entity_id) = if hanging {
        if wall {
            (
                format!("minecraft:{wood_clean}_wall_hanging_sign[facing={dir}]"),
                "minecraft:hanging_sign",
            )
        } else {
            (
                format!("minecraft:{wood_clean}_hanging_sign[rotation={rot}]"),
                "minecraft:hanging_sign",
            )
        }
    } else if wall {
        (
            format!("minecraft:{wood_clean}_wall_sign[facing={dir}]"),
            "minecraft:sign",
        )
    } else {
        (
            format!("minecraft:{wood_clean}_sign[rotation={rot}]"),
            "minecraft:sign",
        )
    };

    let make_side = |lines: &[String]| -> NbtValue {
        let mut msgs = Vec::with_capacity(4);
        for i in 0..4 {
            let line = lines.get(i).map(String::as_str).unwrap_or("");
            msgs.push(NbtValue::String(json!({ "text": line }).to_string()));
        }
        let mut side = NbtMap::new();
        side.insert("messages".to_owned(), NbtValue::List(msgs));
        side.insert(
            "color".to_owned(),
            NbtValue::String(if color.is_empty() { "black" } else { color }.to_owned()),
        );
        side.insert(
            "has_glowing_text".to_owned(),
            NbtValue::Byte(if glowing { 1 } else { 0 }),
        );
        NbtValue::Compound(side)
    };

    let mut nbt = NbtMap::new();
    nbt.insert("front_text".to_owned(), make_side(front_lines));
    nbt.insert("back_text".to_owned(), make_side(back_lines));
    nbt.insert("is_waxed".to_owned(), NbtValue::Byte(if waxed { 1 } else { 0 }));

    let mut be = BlockEntity::new(entity_id.to_owned(), pos);
    be.set_nbt(nbt);
    (block_state, be)
}

/// Build an item frame entity (`minecraft:item_frame` or `minecraft:glow_item_frame`).
#[allow(clippy::too_many_arguments)]
pub fn build_item_frame_entity(
    pos: (i32, i32, i32),
    item: &str,
    facing: &str,
    rotation: i32,
    glowing: bool,
    invisible: bool,
    fixed: bool,
    custom_name: Option<&str>,
) -> Entity {
    let entity_id = if glowing {
        "minecraft:glow_item_frame"
    } else {
        "minecraft:item_frame"
    };
    let facing_byte: i8 = match facing {
        "down" => 0,
        "up" => 1,
        "north" => 2,
        "south" => 3,
        "west" => 4,
        "east" => 5,
        _ => 2,
    };
    let mut entity = Entity::new(
        entity_id.to_owned(),
        (pos.0 as f64 + 0.5, pos.1 as f64 + 0.5, pos.2 as f64 + 0.5),
    );
    entity.nbt.insert("TileX".to_owned(), EntityNbtValue::Int(pos.0));
    entity.nbt.insert("TileY".to_owned(), EntityNbtValue::Int(pos.1));
    entity.nbt.insert("TileZ".to_owned(), EntityNbtValue::Int(pos.2));
    entity.nbt.insert("Facing".to_owned(), EntityNbtValue::Byte(facing_byte));
    entity.nbt.insert(
        "ItemRotation".to_owned(),
        EntityNbtValue::Byte(rotation.rem_euclid(8) as i8),
    );
    entity.nbt.insert(
        "Invisible".to_owned(),
        EntityNbtValue::Byte(if invisible { 1 } else { 0 }),
    );
    entity.nbt.insert(
        "Fixed".to_owned(),
        EntityNbtValue::Byte(if fixed { 1 } else { 0 }),
    );

    let norm_item = normalize_item_id(item);
    if !norm_item.is_empty() {
        entity.nbt.insert(
            "Item".to_owned(),
            item_stack_entity_nbt(&norm_item, 1, custom_name),
        );
    }
    entity
}

/// Convert an [`NbtValue`] tree into plain JSON for JS introspection (`b.getBlockEntity`).
pub fn nbt_value_to_json(v: &NbtValue) -> JsonValue {
    match v {
        NbtValue::String(s) => JsonValue::String(s.clone()),
        NbtValue::Int(n) => json!(n),
        NbtValue::Long(n) => json!(n),
        NbtValue::Float(n) => json!(n),
        NbtValue::Double(n) => json!(n),
        NbtValue::Byte(n) => json!(n),
        NbtValue::Short(n) => json!(n),
        NbtValue::IntArray(a) => json!(a),
        NbtValue::LongArray(a) => json!(a),
        NbtValue::ByteArray(a) => json!(a),
        NbtValue::List(items) => JsonValue::Array(items.iter().map(nbt_value_to_json).collect()),
        NbtValue::Compound(map) => {
            let mut out = Map::new();
            for (k, val) in map.iter() {
                out.insert(k.clone(), nbt_value_to_json(val));
            }
            JsonValue::Object(out)
        }
    }
}

fn extract_nbt_int(v: &NbtValue) -> Option<i64> {
    match v {
        NbtValue::Byte(n) => Some(*n as i64),
        NbtValue::Short(n) => Some(*n as i64),
        NbtValue::Int(n) => Some(*n as i64),
        NbtValue::Long(n) => Some(*n),
        _ => None,
    }
}

fn extract_item_entry(map: &NbtMap) -> Option<ContainerSlot> {
    let id = match map.get("id") {
        Some(NbtValue::String(s)) if !s.is_empty() => normalize_item_id(s),
        _ => return None,
    };
    let count = map
        .get("count")
        .or_else(|| map.get("Count"))
        .and_then(extract_nbt_int)
        .unwrap_or(1)
        .max(0) as u32;
    if count == 0 {
        return None;
    }
    let slot = map
        .get("Slot")
        .or_else(|| map.get("slot"))
        .and_then(extract_nbt_int)
        .unwrap_or(0)
        .clamp(0, 255) as u8;
    Some(ContainerSlot {
        slot,
        id,
        count,
        name: None,
    })
}

fn extract_entity_item_entry(map: &HashMap<String, EntityNbtValue>) -> Option<ContainerSlot> {
    let id = match map.get("id") {
        Some(EntityNbtValue::String(s)) if !s.is_empty() => normalize_item_id(s),
        _ => return None,
    };
    let count = match map.get("count").or_else(|| map.get("Count")) {
        Some(EntityNbtValue::Byte(n)) => *n as i64,
        Some(EntityNbtValue::Short(n)) => *n as i64,
        Some(EntityNbtValue::Int(n)) => *n as i64,
        Some(EntityNbtValue::Long(n)) => *n,
        _ => 1,
    }
    .max(0) as u32;
    if count == 0 {
        return None;
    }
    Some(ContainerSlot {
        slot: 0,
        id,
        count,
        name: None,
    })
}

/// Read a block entity at `(x, y, z)` as a normalized container summary JSON object, or `None`.
pub fn read_container_json(schem: &UniversalSchematic, x: i32, y: i32, z: i32) -> Option<JsonValue> {
    let pos = BlockPosition { x, y, z };
    let be = schem.get_block_entity(pos)?;
    let block_str = schem
        .get_block(x, y, z)
        .map(|b| b.to_string())
        .unwrap_or_else(|| be.id.to_string());
    let spec = container_spec_for_block(&block_str);

    let mut items = Vec::new();
    if let Some(NbtValue::List(list)) = be.nbt.get("Items") {
        for entry in list {
            if let NbtValue::Compound(c) = entry
                && let Some(slot) = extract_item_entry(c)
            {
                items.push(slot);
            }
        }
    } else if let Some(NbtValue::Compound(rec)) = be.nbt.get("RecordItem")
        && let Some(slot) = extract_item_entry(rec)
    {
        items.push(slot);
    } else if let Some(NbtValue::Compound(book)) = be.nbt.get("Book")
        && let Some(slot) = extract_item_entry(book)
    {
        items.push(slot);
    }
    items.sort_by_key(|i| i.slot);

    let signal = if be.id == "minecraft:jukebox" {
        if items.is_empty() { 0 } else { 15 }
    } else {
        comparator_signal(spec.slots, &items)
    };

    let custom_name = match be.nbt.get("CustomName") {
        Some(NbtValue::String(raw)) => serde_json::from_str::<JsonValue>(raw)
            .ok()
            .and_then(|v| v.get("text").and_then(JsonValue::as_str).map(str::to_owned))
            .or_else(|| Some(raw.clone())),
        _ => None,
    };

    Some(json!({
        "id": be.id,
        "block": block_str,
        "slots": spec.slots,
        "signal": signal,
        "customName": custom_name,
        "items": items,
    }))
}

/// Read raw block entity data at `(x, y, z)` as `{ id, position, nbt }`, or `None`.
pub fn read_block_entity_json(
    schem: &UniversalSchematic,
    x: i32,
    y: i32,
    z: i32,
) -> Option<JsonValue> {
    let be = schem.get_block_entity(BlockPosition { x, y, z })?;
    let mut nbt_obj = Map::new();
    for (k, v) in be.nbt.iter() {
        nbt_obj.insert(k.clone(), nbt_value_to_json(v));
    }
    Some(json!({
        "id": be.id,
        "position": [be.position.0, be.position.1, be.position.2],
        "nbt": JsonValue::Object(nbt_obj),
    }))
}

/// Aggregate all items across every container, jukebox, lectern, and item frame in the Build,
/// sorted descending by count (survival item BOM / shopping list).
pub fn collect_item_counts(schem: &UniversalSchematic) -> Vec<(String, u64)> {
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();

    for be in schem.get_block_entities_as_list() {
        if let Some(NbtValue::List(list)) = be.nbt.get("Items") {
            for entry in list {
                if let NbtValue::Compound(c) = entry
                    && let Some(slot) = extract_item_entry(c)
                {
                    *totals.entry(slot.id).or_insert(0) += slot.count as u64;
                }
            }
        }
        if let Some(NbtValue::Compound(rec)) = be.nbt.get("RecordItem")
            && let Some(slot) = extract_item_entry(rec)
        {
            *totals.entry(slot.id).or_insert(0) += slot.count as u64;
        }
        if let Some(NbtValue::Compound(book)) = be.nbt.get("Book")
            && let Some(slot) = extract_item_entry(book)
        {
            *totals.entry(slot.id).or_insert(0) += slot.count as u64;
        }
    }

    for entity in schem.get_entities_as_list() {
        if let Some(EntityNbtValue::Compound(item)) = entity.nbt.get("Item")
            && let Some(slot) = extract_entity_item_entry(item)
        {
            *totals.entry(slot.id).or_insert(0) += slot.count as u64;
        }
    }

    let mut rows: Vec<(String, u64)> = totals.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    rows
}
