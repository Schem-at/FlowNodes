//! Lazy Minecraft item picture provider backed by the host-served resource pack (`pack.zip`).
//!
//! Pure item catalog, vanilla stack limits, and redstone comparator math live in
//! [`flow_editor_core::item_catalog`] and are re-exported here; this module only handles
//! dynamic `pack.zip` texture rasterization and registering pack-discovered item IDs.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use gpui::{
    AnyElement, IntoElement as _, ObjectFit, RenderImage, Styled as _, StyledImage as _, div, img,
    px, rgba,
};
use nucleation::meshing::ResourcePackSource;

use crate::block_icons::{block_picture, block_picture_from_pack};
use crate::catalog::BlockCatalog;
use crate::viewers::rgba_to_render_image;
use crate::viewers::schematic::current_resource_pack;

pub use flow_editor_core::item_catalog::{
    ItemCategory, ItemEntry, MUSIC_DISCS, canonical_item_id, comparator_signal_for_slots,
    fallback_item_color, items_for_signal, max_stack_size, pretty_item_label,
    should_skip_texture_stem,
};

/// Rendered thumbnail dimension in pixels (32×32 = 4 KiB per cached item).
pub const ITEM_ICON_SIZE: u32 = 32;

struct ItemIconCache {
    pack_version: u64,
    entries: HashMap<String, Option<Arc<RenderImage>>>,
}

static ITEM_CACHE: RwLock<Option<ItemIconCache>> = RwLock::new(None);

fn sync_pack_items_into_catalog(pack_version: u64, pack: &ResourcePackSource) {
    let extra_ids: Vec<String> = pack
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
    flow_editor_core::item_catalog::register_extra_item_ids(pack_version, extra_ids);
}

/// True if `raw` matches a known non-block item (or curated item) in the live catalog or pack.
pub fn is_known_item_id(raw: &str) -> bool {
    let (pack_version, pack) = current_resource_pack();
    sync_pack_items_into_catalog(pack_version, &pack);
    flow_editor_core::item_catalog::is_known_item_id(raw)
}

/// Search the merged item + block catalog by category and substring query.
pub fn search_items(category: ItemCategory, query: &str, limit: usize) -> Vec<ItemEntry> {
    let (pack_version, pack) = current_resource_pack();
    sync_pack_items_into_catalog(pack_version, &pack);
    flow_editor_core::item_catalog::search_items(category, query, limit)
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

    sync_pack_items_into_catalog(pack_version, &pack);

    let rendered = render_item_picture_rgba(&pack, &canon)
        .and_then(|rgba| rgba_to_render_image(ITEM_ICON_SIZE, ITEM_ICON_SIZE, rgba))
        .or_else(|| block_picture(&canon));

    if let Ok(mut guard) = ITEM_CACHE.write() {
        let cache = guard.get_or_insert_with(|| ItemIconCache {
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
        let tint: [u16; 3] = [56, 93, 198];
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_picture_renders_from_pack_and_falls_back_to_block() {
        let pack = ResourcePackSource::builtin_procedural();
        let oak = item_picture_from_pack(&pack, "minecraft:oak_planks");
        assert!(oak.is_some(), "block items should fall back to block picture");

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
