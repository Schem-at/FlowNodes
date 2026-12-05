//! Artifact encoding (`schem`, `litematic`, `mcstructure`, `png`, `mcfunction`, `json`, `txt`, `csv`, `bin`, `zip`)
//! and Minecraft `BlockPalette` resolution.

use crate::value::{encode_ngrd, normalize_block_id, Artifact, FlowValue, RgbaImage};
use base64::Engine as _;
use image::ImageEncoder;
use nucleation::building::BlockPalette;
use nucleation::formats::{litematic, mcstructure, schematic};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// Resolve a `PaletteChoice` JSON object (or preset name string) into a `BlockPalette` + block ID list + replace map.
pub fn resolve_palette_choice(
    choice: &Value,
) -> (BlockPalette, Vec<String>, HashMap<String, String>) {
    let preset = if let Some(s) = choice.as_str() {
        s.to_owned()
    } else {
        choice
            .get("preset")
            .and_then(Value::as_str)
            .unwrap_or("solid")
            .to_owned()
    };

    let base_pal = preset_to_palette(&preset);
    let mut ids: Vec<String> = if preset == "custom" {
        Vec::new()
    } else {
        base_pal.block_ids().map(ToOwned::to_owned).collect()
    };
    ids.sort();
    ids.dedup();

    let mut seen: HashSet<String> = ids.iter().cloned().collect();
    if let Some(inc) = choice.get("include").and_then(Value::as_array) {
        for item in inc {
            if let Some(s) = item.as_str() {
                let c = normalize_block_id(s);
                if seen.insert(c.clone()) {
                    ids.push(c);
                }
            }
        }
    }

    if let Some(exc) = choice.get("exclude").and_then(Value::as_array) {
        let excluded: HashSet<String> = exc
            .iter()
            .filter_map(Value::as_str)
            .map(normalize_block_id)
            .collect();
        ids.retain(|id| !excluded.contains(id));
    }

    let mut replace = HashMap::new();
    if let Some(rep) = choice.get("replace").and_then(Value::as_object) {
        for (k, v) in rep {
            if let Some(vs) = v.as_str() {
                replace.insert(normalize_block_id(k), normalize_block_id(vs));
            }
        }
    }

    if !replace.is_empty() {
        for item in &mut ids {
            if let Some(to) = replace.get(item) {
                *item = to.clone();
            }
        }
    }

    let pal = if choice
        .get("include")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
        && choice
            .get("exclude")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
        && replace.is_empty()
        && preset != "custom"
    {
        base_pal
    } else {
        BlockPalette::from_block_ids(ids.iter().map(String::as_str))
    };

    (pal, ids, replace)
}

pub fn preset_to_palette(preset: &str) -> BlockPalette {
    match preset.trim().to_lowercase().as_str() {
        "all" => BlockPalette::new_all(),
        "survival" => BlockPalette::builder().survival_obtainable_only().build(),
        "structural" => BlockPalette::new_structural(),
        "decorative" => BlockPalette::new_decorative(),
        "materials" => BlockPalette::new_materials(),
        "concrete" => BlockPalette::new_concrete(),
        "wool" => BlockPalette::new_wool(),
        "terracotta" => BlockPalette::new_terracotta(),
        "wood" => BlockPalette::new_wood(),
        "grayscale" => BlockPalette::new_grayscale(),
        "stone" => BlockPalette::new_structural(),
        "custom" => BlockPalette::from_block_ids(std::iter::empty::<&str>()),
        _ => BlockPalette::new_solid(),
    }
}

/// Encode an `RgbaImage` into PNG bytes using the `image` crate (fast, zero JS overhead).
pub fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    encoder
        .write_image(&img.data, img.width, img.height, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(out)
}

/// Decode PNG/JPEG/WebP/GIF bytes into an `RgbaImage`, optionally resizing to `target_width`.
pub fn decode_image_bytes(bytes: &[u8], target_width: Option<u32>) -> Result<RgbaImage, String> {
    let dyn_img = image::load_from_memory(bytes).map_err(|e| format!("image decode failed: {e}"))?;
    let resized = if let Some(w) = target_width.filter(|&w| w > 0) {
        let orig_w = dyn_img.width().max(1);
        let orig_h = dyn_img.height().max(1);
        let h = ((orig_h as f64 * w as f64) / orig_w as f64).round().max(1.0) as u32;
        dyn_img.resize_exact(w, h, image::imageops::FilterType::Lanczos3)
    } else {
        dyn_img
    };
    let rgba = resized.to_rgba8();
    Ok(RgbaImage::from_rgba(rgba.width(), rgba.height(), rgba.into_raw()))
}

/// Encode a `FlowValue` into a Format 3 export `Artifact`.
pub fn export_value(
    value: &FlowValue,
    format: &str,
    filename_stem: &str,
) -> Result<Artifact, String> {
    let fmt = format.trim().to_lowercase();
    let ext = match fmt.as_str() {
        "schem" | "sponge" | "schematic" => "schem",
        "litematic" => "litematic",
        "mcstructure" => "mcstructure",
        "snapshot" | "json" => "json",
        "png" => "png",
        "mcfunction" => "mcfunction",
        "txt" | "text" => "txt",
        "csv" => "csv",
        "zip" => "zip",
        "ngrd" => "ngrd",
        _ => "bin",
    };
    let filename = if filename_stem.ends_with(&format!(".{ext}")) {
        filename_stem.to_owned()
    } else {
        format!("{filename_stem}.{ext}")
    };

    let (data, metadata) = match fmt.as_str() {
        "schem" | "sponge" | "schematic" => match value {
            FlowValue::Schematic(s) => {
                let bytes = schematic::to_schematic(s)
                    .map_err(|e| format!("encoding .schem failed: {e}"))?;
                let (dx, dy, dz) = s.get_tight_dimensions();
                (
                    bytes,
                    serde_json::json!({
                        "blocks": s.total_blocks(),
                        "dimensions": [dx, dy, dz]
                    }),
                )
            }
            FlowValue::Bytes(b) => (b.as_ref().clone(), Value::Object(Map::new())),
            FlowValue::Artifact(a) => (a.data.clone(), a.metadata.clone()),
            _ => return Err("export(schem) requires a Schematic value".to_owned()),
        },
        "litematic" => match value {
            FlowValue::Schematic(s) => {
                let bytes = litematic::to_litematic(s)
                    .map_err(|e| format!("encoding .litematic failed: {e}"))?;
                let (dx, dy, dz) = s.get_tight_dimensions();
                (
                    bytes,
                    serde_json::json!({
                        "blocks": s.total_blocks(),
                        "dimensions": [dx, dy, dz]
                    }),
                )
            }
            FlowValue::Bytes(b) => (b.as_ref().clone(), Value::Object(Map::new())),
            FlowValue::Artifact(a) => (a.data.clone(), a.metadata.clone()),
            _ => return Err("export(litematic) requires a Schematic value".to_owned()),
        },
        "mcstructure" => match value {
            FlowValue::Schematic(s) => {
                let bytes = mcstructure::to_mcstructure(s)
                    .map_err(|e| format!("encoding .mcstructure failed: {e}"))?;
                let (dx, dy, dz) = s.get_tight_dimensions();
                (
                    bytes,
                    serde_json::json!({
                        "blocks": s.total_blocks(),
                        "dimensions": [dx, dy, dz]
                    }),
                )
            }
            FlowValue::Bytes(b) => (b.as_ref().clone(), Value::Object(Map::new())),
            FlowValue::Artifact(a) => (a.data.clone(), a.metadata.clone()),
            _ => return Err("export(mcstructure) requires a Schematic value".to_owned()),
        },
        "png" => match value {
            FlowValue::Image(img) => {
                let bytes = encode_png(img)?;
                (
                    bytes,
                    serde_json::json!({ "width": img.width, "height": img.height }),
                )
            }
            FlowValue::Grid(g) => {
                let rgba = g.to_rgba_bytes(nucleation::grid::GridColormap::Terrain);
                let img = RgbaImage::from_rgba(g.width() as u32, g.height() as u32, rgba);
                let bytes = encode_png(&img)?;
                (
                    bytes,
                    serde_json::json!({ "width": img.width, "height": img.height }),
                )
            }
            FlowValue::Bytes(b) => (b.as_ref().clone(), Value::Object(Map::new())),
            _ => return Err("export(png) requires an Image or Grid value".to_owned()),
        },
        "ngrd" => match value {
            FlowValue::Grid(g) => (
                encode_ngrd(g),
                serde_json::json!({ "width": g.width(), "height": g.height() }),
            ),
            _ => return Err("export(ngrd) requires a Grid value".to_owned()),
        },
        "mcfunction" | "txt" | "text" | "csv" => match value {
            FlowValue::String(s) => (s.as_bytes().to_vec(), Value::Object(Map::new())),
            FlowValue::Bytes(b) => (b.as_ref().clone(), Value::Object(Map::new())),
            other => {
                let text = serde_json::to_string_pretty(&other.to_json_summary())
                    .unwrap_or_default();
                (text.into_bytes(), Value::Object(Map::new()))
            }
        },
        "json" | "snapshot" => {
            let json_text = match value {
                FlowValue::String(s) => s.clone(),
                other => serde_json::to_string_pretty(&other.to_json_summary())
                    .map_err(|e| format!("JSON serialize failed: {e}"))?,
            };
            (json_text.into_bytes(), Value::Object(Map::new()))
        }
        "zip" => {
            let entries = collect_zip_entries(value)?;
            let bytes = create_stored_zip(&entries);
            let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
            (bytes, serde_json::json!({ "entries": names }))
        }
        _ => match value {
            FlowValue::Bytes(b) => (b.as_ref().clone(), Value::Object(Map::new())),
            FlowValue::String(s) => (s.as_bytes().to_vec(), Value::Object(Map::new())),
            FlowValue::Artifact(a) => (a.data.clone(), a.metadata.clone()),
            FlowValue::Grid(g) => (encode_ngrd(g), Value::Object(Map::new())),
            FlowValue::Schematic(s) => {
                let bytes = schematic::to_schematic(s)
                    .map_err(|e| format!("encoding .schem failed: {e}"))?;
                (bytes, Value::Object(Map::new()))
            }
            other => (
                serde_json::to_vec(&other.to_json_summary()).unwrap_or_default(),
                Value::Object(Map::new()),
            ),
        },
    };

    let base64 = base64::engine::general_purpose::STANDARD.encode(&data);
    Ok(Artifact {
        format: fmt,
        filename,
        data,
        base64,
        metadata,
    })
}

fn collect_zip_entries(value: &FlowValue) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut entries = Vec::new();
    match value {
        FlowValue::Object(map) => {
            for (k, v) in map {
                add_zip_entry(k, v, &mut entries)?;
            }
        }
        FlowValue::List(items) => {
            for (i, v) in items.iter().enumerate() {
                add_zip_entry(&format!("item_{i}"), v, &mut entries)?;
            }
        }
        other => add_zip_entry("output", other, &mut entries)?,
    }
    Ok(entries)
}

fn ensure_ext(key: &str, ext: &str) -> String {
    let suffix = format!(".{ext}");
    if key.ends_with(&suffix) {
        key.to_owned()
    } else {
        format!("{key}{suffix}")
    }
}

fn add_zip_entry(
    key: &str,
    val: &FlowValue,
    entries: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    match val {
        FlowValue::Artifact(a) => entries.push((a.filename.clone(), a.data.clone())),
        FlowValue::Schematic(s) => {
            let bytes = schematic::to_schematic(s).map_err(|e| e.to_string())?;
            entries.push((ensure_ext(key, "schem"), bytes));
        }
        FlowValue::Image(img) => {
            entries.push((ensure_ext(key, "png"), encode_png(img)?));
        }
        FlowValue::Grid(g) => {
            entries.push((ensure_ext(key, "ngrd"), encode_ngrd(g)));
        }
        FlowValue::String(s) => {
            let name = if key.contains('.') {
                key.to_owned()
            } else {
                format!("{key}.txt")
            };
            entries.push((name, s.as_bytes().to_vec()));
        }
        FlowValue::Bytes(b) => entries.push((key.to_owned(), b.as_ref().clone())),
        other => {
            let json = serde_json::to_vec_pretty(&other.to_json_summary()).unwrap_or_default();
            entries.push((ensure_ext(key, "json"), json));
        }
    }
    Ok(())
}

/// Pure-Rust zero-dependency stored-mode (method 0) ZIP archive writer with IEEE CRC32.
pub fn create_stored_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let offset = out.len() as u32;

        // Local file header
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method = stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method = stored
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);

    // End of central directory record
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk num
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
