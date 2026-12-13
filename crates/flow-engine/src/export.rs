//! Artifact encoding (`schem`, `litematic`, `mcstructure`, `png`, `mcfunction`, `json`, `txt`, `csv`, `bin`, `zip`)
//! and Minecraft `BlockPalette` resolution.

use crate::error::{FlowError, RunGuard};
use crate::value::{
    encode_ngrd, normalize_block_id, schematic_tight_dimensions, Artifact, FlowValue, RgbaImage,
};
use base64::Engine as _;
use image::ImageEncoder;
use nucleation::building::BlockPalette;
use nucleation::formats::{litematic, mcstructure, schematic};
use nucleation::UniversalSchematic;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;

/// Minimum Minecraft Java data version supported by Nucleation's DataConverter (`V99`).
pub const MIN_MINECRAFT_DATA_VERSION: i32 = 99;

/// Known Minecraft Java Edition release strings mapped to their official `DataVersion`.
const MINECRAFT_RELEASE_DATA_VERSIONS: &[(&str, i32)] = &[
    ("1.12", 1139),
    ("1.12.1", 1241),
    ("1.12.2", 1343),
    ("1.13", 1519),
    ("1.13.1", 1628),
    ("1.13.2", 1631),
    ("1.14", 1952),
    ("1.14.1", 1957),
    ("1.14.2", 1963),
    ("1.14.3", 1968),
    ("1.14.4", 1976),
    ("1.15", 2225),
    ("1.15.1", 2227),
    ("1.15.2", 2230),
    ("1.16", 2566),
    ("1.16.1", 2567),
    ("1.16.2", 2578),
    ("1.16.3", 2580),
    ("1.16.4", 2584),
    ("1.16.5", 2586),
    ("1.17", 2724),
    ("1.17.1", 2730),
    ("1.18", 2860),
    ("1.18.1", 2865),
    ("1.18.2", 2975),
    ("1.19", 3105),
    ("1.19.1", 3117),
    ("1.19.2", 3120),
    ("1.19.3", 3218),
    ("1.19.4", 3337),
    ("1.20", 3463),
    ("1.20.1", 3465),
    ("1.20.2", 3578),
    ("1.20.3", 3698),
    ("1.20.4", 3700),
    ("1.20.5", 3837),
    ("1.20.6", 3839),
    ("1.21", 3953),
    ("1.21.1", 3955),
    ("1.21.2", 4080),
    ("1.21.3", 4082),
    ("1.21.4", 4189),
    ("1.21.5", 4325),
    ("1.21.6", 4435),
    ("1.21.7", 4438),
    ("1.21.8", 4440),
    ("1.21.9", 4554),
    ("1.21.10", 4556),
    ("1.21.11", 4671),
    ("26.1", 4786),
];

/// Validate a raw integer Minecraft data version.
pub fn validate_minecraft_data_version(data_version: i32) -> Result<i32, String> {
    if data_version < MIN_MINECRAFT_DATA_VERSION {
        return Err(format!(
            "invalid Minecraft data version {data_version}: must be >= {MIN_MINECRAFT_DATA_VERSION}"
        ));
    }
    Ok(data_version)
}

/// Resolve a Minecraft Java release string (e.g. `"1.21.4"`, `"1.20.4"`, `"latest"`) or an
/// integer data version string (e.g. `"4189"`) into a Minecraft `DataVersion` integer.
pub fn resolve_minecraft_data_version(spec: &str) -> Result<i32, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("Minecraft version must not be empty".to_owned());
    }
    if trimmed.eq_ignore_ascii_case("latest") || trimmed.eq_ignore_ascii_case("canonical") {
        return Ok(nucleation::dataconverter::CANONICAL_DATA_VERSION);
    }
    let normalized = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if let Ok(dv) = normalized.parse::<i32>() {
        return validate_minecraft_data_version(dv);
    }
    if let Some(&(_, dv)) = MINECRAFT_RELEASE_DATA_VERSIONS
        .iter()
        .find(|&&(ver, _)| ver == normalized)
    {
        return Ok(dv);
    }
    Err(format!(
        "unknown Minecraft version '{trimmed}'; pass a Java release like '1.21.4' or an integer data version >= {MIN_MINECRAFT_DATA_VERSION}"
    ))
}

fn prepare_schematic_for_version<'a>(
    s: &'a UniversalSchematic,
    target_data_version: Option<i32>,
) -> Result<Cow<'a, UniversalSchematic>, String> {
    let Some(dv) = target_data_version else {
        return Ok(Cow::Borrowed(s));
    };
    validate_minecraft_data_version(dv)?;
    if s.metadata.mc_version == Some(dv) && s.metadata.source_data_version == Some(dv) {
        return Ok(Cow::Borrowed(s));
    }
    let mut converted = s.clone();
    crate::containers::convert_schematic_for_data_version(&mut converted, dv);
    Ok(Cow::Owned(converted))
}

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

/// Maximum decoded RGBA pixel buffer size permitted by `decode_image_bytes_guarded` (64 MiB).
const MAX_DECODED_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum single image edge permitted by `decode_image_bytes_guarded`.
const MAX_IMAGE_DIM: u32 = 16_384;

/// Decode PNG/JPEG/WebP/GIF bytes into an `RgbaImage`, optionally resizing to `target_width`,
/// enforcing `RunGuard` asset, memory, dimension, and deadline limits *before* full pixel decode.
pub fn decode_image_bytes_guarded(
    bytes: &[u8],
    target_width: Option<u32>,
    guard: &RunGuard,
    charge_input_bytes: bool,
) -> Result<RgbaImage, FlowError> {
    guard.check()?;
    if charge_input_bytes {
        guard.check_asset_bytes(bytes.len())?;
    }

    let make_reader = |max_alloc: u64| -> Result<image::ImageReader<Cursor<&[u8]>>, FlowError> {
        let mut reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| FlowError::asset(format!("image format detection failed: {e}")))?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_IMAGE_DIM);
        limits.max_image_height = Some(MAX_IMAGE_DIM);
        limits.max_alloc = Some(max_alloc.max(1));
        reader.limits(limits);
        Ok(reader)
    };

    // Inspect dimensions from the header BEFORE decoding pixel data so a tiny
    // compressed PNG decompression bomb cannot allocate gigabytes.
    let probe_cap = guard.remaining_host_bytes().min(MAX_DECODED_IMAGE_BYTES) as u64;
    let (orig_w, orig_h) = make_reader(probe_cap)?
        .into_dimensions()
        .map_err(|e| FlowError::asset(format!("image header decode failed: {e}")))?;
    if orig_w == 0 || orig_h == 0 {
        return Err(FlowError::asset("image dimensions must be non-zero"));
    }
    if orig_w > MAX_IMAGE_DIM || orig_h > MAX_IMAGE_DIM {
        return Err(guard.trip(FlowError::memory_limit(format!(
            "Image dimensions {orig_w}x{orig_h} exceed maximum edge ({MAX_IMAGE_DIM})"
        ))));
    }

    let orig_pixels = (orig_w as usize)
        .checked_mul(orig_h as usize)
        .ok_or_else(|| guard.trip(FlowError::memory_limit("Image dimensions overflow")))?;
    let orig_rgba_bytes = orig_pixels
        .checked_mul(4)
        .ok_or_else(|| guard.trip(FlowError::memory_limit("Image byte size overflow")))?;
    if orig_rgba_bytes > MAX_DECODED_IMAGE_BYTES {
        return Err(guard.trip(FlowError::memory_limit(format!(
            "Decoded image {orig_w}x{orig_h} ({orig_rgba_bytes} bytes) exceeds 64 MiB limit"
        ))));
    }
    // Pre-charge decoded RGBA bytes BEFORE decoding pixels.
    guard.reserve_host_bytes(orig_rgba_bytes)?;

    // If resizing is requested, validate and pre-charge target buffer BEFORE decoding/resizing.
    let resize_dims = if let Some(w) = target_width.filter(|&w| w > 0) {
        if w > MAX_IMAGE_DIM {
            return Err(guard.trip(FlowError::memory_limit(format!(
                "Requested image resize width ({w}) exceeds maximum edge ({MAX_IMAGE_DIM})"
            ))));
        }
        let h_f = ((orig_h as f64 * w as f64) / orig_w.max(1) as f64).round().max(1.0);
        if !h_f.is_finite() || h_f > MAX_IMAGE_DIM as f64 {
            return Err(guard.trip(FlowError::memory_limit(format!(
                "Requested image resize height ({h_f}) exceeds maximum edge ({MAX_IMAGE_DIM})"
            ))));
        }
        let h = h_f as u32;
        let dst_bytes = (w as usize)
            .checked_mul(h as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| guard.trip(FlowError::memory_limit("Resized image size overflow")))?;
        if dst_bytes > MAX_DECODED_IMAGE_BYTES {
            return Err(guard.trip(FlowError::memory_limit(format!(
                "Resized image {w}x{h} ({dst_bytes} bytes) exceeds 64 MiB limit"
            ))));
        }
        guard.reserve_host_bytes(dst_bytes)?;
        Some((w, h))
    } else {
        None
    };

    // Allow the image decoder enough internal scratch for this already-charged image
    // (e.g. 16-bit PNG / decoder row buffers) without ever exceeding the 64 MiB ceiling.
    let decode_alloc_cap = orig_rgba_bytes
        .saturating_mul(2)
        .clamp(64 * 1024, MAX_DECODED_IMAGE_BYTES) as u64;
    let dyn_img = make_reader(decode_alloc_cap)?
        .decode()
        .map_err(|e| {
            let msg = format!("image decode failed: {e}");
            if msg.to_lowercase().contains("limit") || msg.to_lowercase().contains("memory") {
                guard.trip(FlowError::memory_limit(msg))
            } else {
                FlowError::asset(msg)
            }
        })?;
    guard.check()?;

    let resized = if let Some((w, h)) = resize_dims {
        dyn_img.resize_exact(w, h, image::imageops::FilterType::Lanczos3)
    } else {
        dyn_img
    };
    guard.check()?;

    let rgba = resized.to_rgba8();
    Ok(RgbaImage::from_rgba(rgba.width(), rgba.height(), rgba.into_raw()))
}

/// Decode PNG/JPEG/WebP/GIF bytes into an `RgbaImage`, optionally resizing to `target_width`.
pub fn decode_image_bytes(bytes: &[u8], target_width: Option<u32>) -> Result<RgbaImage, String> {
    let guard = RunGuard::unlimited();
    decode_image_bytes_guarded(bytes, target_width, &guard, false).map_err(|e| e.message)
}

/// Encode a `FlowValue` into a Format 3 export `Artifact` using Nucleation's default data version.
pub fn export_value(
    value: &FlowValue,
    format: &str,
    filename_stem: &str,
) -> Result<Artifact, String> {
    export_value_for_data_version(value, format, filename_stem, None)
}

/// Encode a `FlowValue` into a Format 3 export `Artifact`, optionally converting schematic
/// content and format headers to `target_data_version` (e.g. `Some(4189)` for Minecraft 1.21.4).
///
/// When `target_data_version` is `None`, default export behavior is unchanged.
pub fn export_value_for_data_version(
    value: &FlowValue,
    format: &str,
    filename_stem: &str,
    target_data_version: Option<i32>,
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
                let prepared = prepare_schematic_for_version(s, target_data_version)?;
                let bytes = schematic::to_schematic(&prepared)
                    .map_err(|e| format!("encoding .schem failed: {e}"))?;
                let (dx, dy, dz) = schematic_tight_dimensions(&prepared);
                let mut meta = serde_json::json!({
                    "blocks": prepared.total_blocks(),
                    "dimensions": [dx, dy, dz]
                });
                if let Some(dv) = target_data_version
                    && let Some(obj) = meta.as_object_mut()
                {
                    obj.insert("dataVersion".to_owned(), Value::from(dv));
                }
                (bytes, meta)
            }
            FlowValue::Bytes(b) => (b.as_ref().clone(), Value::Object(Map::new())),
            FlowValue::Artifact(a) => (a.data.clone(), a.metadata.clone()),
            _ => return Err("export(schem) requires a Schematic value".to_owned()),
        },
        "litematic" => match value {
            FlowValue::Schematic(s) => {
                let prepared = prepare_schematic_for_version(s, target_data_version)?;
                let bytes = litematic::to_litematic(&prepared)
                    .map_err(|e| format!("encoding .litematic failed: {e}"))?;
                let (dx, dy, dz) = schematic_tight_dimensions(&prepared);
                let mut meta = serde_json::json!({
                    "blocks": prepared.total_blocks(),
                    "dimensions": [dx, dy, dz]
                });
                if let Some(dv) = target_data_version
                    && let Some(obj) = meta.as_object_mut()
                {
                    obj.insert("dataVersion".to_owned(), Value::from(dv));
                }
                (bytes, meta)
            }
            FlowValue::Bytes(b) => (b.as_ref().clone(), Value::Object(Map::new())),
            FlowValue::Artifact(a) => (a.data.clone(), a.metadata.clone()),
            _ => return Err("export(litematic) requires a Schematic value".to_owned()),
        },
        "mcstructure" => match value {
            FlowValue::Schematic(s) => {
                let bytes = mcstructure::to_mcstructure(s)
                    .map_err(|e| format!("encoding .mcstructure failed: {e}"))?;
                let (dx, dy, dz) = schematic_tight_dimensions(s);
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
            let entries = collect_zip_entries(value, target_data_version)?;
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
                let prepared = prepare_schematic_for_version(s, target_data_version)?;
                let bytes = schematic::to_schematic(&prepared)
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

fn collect_zip_entries(
    value: &FlowValue,
    target_data_version: Option<i32>,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut entries = Vec::new();
    match value {
        FlowValue::Object(map) => {
            for (k, v) in map {
                add_zip_entry(k, v, target_data_version, &mut entries)?;
            }
        }
        FlowValue::List(items) => {
            for (i, v) in items.iter().enumerate() {
                add_zip_entry(&format!("item_{i}"), v, target_data_version, &mut entries)?;
            }
        }
        other => add_zip_entry("output", other, target_data_version, &mut entries)?,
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
    target_data_version: Option<i32>,
    entries: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    match val {
        FlowValue::Artifact(a) => entries.push((a.filename.clone(), a.data.clone())),
        FlowValue::Schematic(s) => {
            let prepared = prepare_schematic_for_version(s, target_data_version)?;
            let bytes = schematic::to_schematic(&prepared).map_err(|e| e.to_string())?;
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
