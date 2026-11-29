use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use indexmap::IndexMap;
use serde_json::{Map, Value};
use std::collections::HashSet;

use crate::flow_doc::FlowDocument;

/// Standard IEEE 802.3 CRC-32 matching `@flow/core/src/serialization/bundle.ts`.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = 0xedb8_8320 ^ (crc >> 1);
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn short_bytes_hash(bytes: &[u8]) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    // Base-36 encoding matching JS `(h >>> 0).toString(36)`
    if h == 0 {
        return "0".to_owned();
    }
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut n = h;
    let mut buf = Vec::new();
    while n > 0 {
        buf.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    buf.reverse();
    String::from_utf8(buf).unwrap()
}

/// Build a spec-compliant PKZIP (STORE) archive in memory.
pub fn create_zip_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut local_parts: Vec<Vec<u8>> = Vec::with_capacity(entries.len());
    let mut central_parts: Vec<Vec<u8>> = Vec::with_capacity(entries.len());
    let mut offset: u32 = 0;

    for &(raw_name, data) in entries {
        let name = raw_name.trim_start_matches('/');
        let name_bytes = name.as_bytes();
        let checksum = crc32(data);
        let size = data.len() as u32;

        let mut local = Vec::with_capacity(30 + name_bytes.len() + data.len());
        local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        local.extend_from_slice(&20u16.to_le_bytes()); // version needed
        local.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8
        local.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        local.extend_from_slice(&0u16.to_le_bytes()); // mod time
        local.extend_from_slice(&0x0021u16.to_le_bytes()); // mod date
        local.extend_from_slice(&checksum.to_le_bytes());
        local.extend_from_slice(&size.to_le_bytes());
        local.extend_from_slice(&size.to_le_bytes());
        local.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes()); // extra len
        local.extend_from_slice(name_bytes);
        local.extend_from_slice(data);

        let mut central = Vec::with_capacity(46 + name_bytes.len());
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8
        central.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x0021u16.to_le_bytes());
        central.extend_from_slice(&checksum.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);

        offset = offset.wrapping_add(local.len() as u32);
        local_parts.push(local);
        central_parts.push(central);
    }

    let central_size: u32 = central_parts.iter().map(|p| p.len() as u32).sum();
    let count = entries.len() as u16;
    let mut eocd = Vec::with_capacity(22);
    eocd.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&central_size.to_le_bytes());
    eocd.extend_from_slice(&offset.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());

    let total: usize = offset as usize + central_size as usize + eocd.len();
    let mut out = Vec::with_capacity(total);
    for p in local_parts {
        out.extend_from_slice(&p);
    }
    for p in central_parts {
        out.extend_from_slice(&p);
    }
    out.extend_from_slice(&eocd);
    out
}

/// Read a PKZIP (STORE) archive into an ordered map of `filename -> bytes`.
pub fn read_zip_archive(zip_bytes: &[u8]) -> Result<IndexMap<String, Vec<u8>>> {
    if zip_bytes.len() < 22 {
        bail!("Invalid ZIP archive: too short");
    }
    let min_offset = zip_bytes.len().saturating_sub(65557);
    let mut eocd_pos = None;
    for i in (min_offset..=zip_bytes.len() - 22).rev() {
        if u32::from_le_bytes(zip_bytes[i..i + 4].try_into().unwrap()) == 0x0605_4b50 {
            eocd_pos = Some(i);
            break;
        }
    }
    let eocd = eocd_pos.context("Invalid ZIP archive: End of Central Directory not found")?;
    let entry_count = u16::from_le_bytes(zip_bytes[eocd + 10..eocd + 12].try_into().unwrap()) as usize;
    let cd_offset = u32::from_le_bytes(zip_bytes[eocd + 16..eocd + 20].try_into().unwrap()) as usize;

    let mut files = IndexMap::with_capacity(entry_count);
    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if pos + 46 > zip_bytes.len()
            || u32::from_le_bytes(zip_bytes[pos..pos + 4].try_into().unwrap()) != 0x0201_4b50
        {
            bail!("Invalid ZIP archive: corrupt central directory entry");
        }
        let method = u16::from_le_bytes(zip_bytes[pos + 10..pos + 12].try_into().unwrap());
        let comp_size = u32::from_le_bytes(zip_bytes[pos + 20..pos + 24].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(zip_bytes[pos + 28..pos + 30].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(zip_bytes[pos + 30..pos + 32].try_into().unwrap()) as usize;
        let comment_len =
            u16::from_le_bytes(zip_bytes[pos + 32..pos + 34].try_into().unwrap()) as usize;
        let local_offset =
            u32::from_le_bytes(zip_bytes[pos + 42..pos + 46].try_into().unwrap()) as usize;

        if pos + 46 + name_len > zip_bytes.len() {
            bail!("Invalid ZIP archive: filename out of bounds");
        }
        let name = std::str::from_utf8(&zip_bytes[pos + 46..pos + 46 + name_len])
            .context("Invalid UTF-8 ZIP filename")?
            .to_owned();

        if method != 0 {
            bail!("Unsupported ZIP compression method {method} for \"{name}\" (expected STORE)");
        }
        if local_offset + 30 > zip_bytes.len()
            || u32::from_le_bytes(zip_bytes[local_offset..local_offset + 4].try_into().unwrap())
                != 0x0403_4b50
        {
            bail!("Invalid ZIP archive: corrupt local header for \"{name}\"");
        }
        let local_name_len =
            u16::from_le_bytes(zip_bytes[local_offset + 26..local_offset + 28].try_into().unwrap())
                as usize;
        let local_extra_len =
            u16::from_le_bytes(zip_bytes[local_offset + 28..local_offset + 30].try_into().unwrap())
                as usize;
        let data_start = local_offset + 30 + local_name_len + local_extra_len;
        if data_start + comp_size > zip_bytes.len() {
            bail!("Invalid ZIP archive: data out of bounds for \"{name}\"");
        }
        files.insert(name, zip_bytes[data_start..data_start + comp_size].to_vec());
        pos += 46 + name_len + extra_len + comment_len;
    }

    Ok(files)
}

/// Detect whether raw file bytes are a PKZIP `.flow` bundle (`PK\x03\x04`).
pub fn is_zip_bundle(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0..4] == [0x50, 0x4b, 0x03, 0x04]
}

/// Pack a `FlowDocument` into a `.flow` portable ZIP bundle (`flow.json` + extracted `assets/*`).
pub fn pack_flow_bundle(flow: &FlowDocument) -> Result<Vec<u8>> {
    let mut cloned = flow.clone();
    let mut asset_entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for node in &mut cloned.nodes {
        if node.node_type == "asset"
            && let Some(obj) = node.data.as_object_mut()
            && let Some(b64) = obj.get("base64").and_then(|v| v.as_str())
            && !b64.is_empty()
        {
            let bytes = BASE64
                .decode(b64)
                .context("Invalid base64 in asset node")?;
            let format = obj
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("bin")
                .to_owned();
            let ext: String = format
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect();
            let ext = if ext.is_empty() { "bin" } else { ext.as_str() };
            let asset_path = format!("assets/{}_{}.{}", short_bytes_hash(&bytes), bytes.len(), ext);
            if seen.insert(asset_path.clone()) {
                asset_entries.push((asset_path.clone(), bytes.clone()));
            }
            obj.insert("size".to_owned(), Value::from(bytes.len() as u64));
            obj.insert("assetRef".to_owned(), Value::String(asset_path));
            obj.insert("base64".to_owned(), Value::String(String::new()));
        }
    }

    let mut meta = cloned
        .metadata
        .take()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_else(Map::new);
    meta.insert("bundleVersion".to_owned(), Value::from(1));
    cloned.metadata = Some(Value::Object(meta));

    let flow_json = cloned.to_json_pretty()?.into_bytes();

    let mut entries: Vec<(&str, &[u8])> = Vec::with_capacity(1 + asset_entries.len());
    entries.push(("flow.json", &flow_json));
    for (name, bytes) in &asset_entries {
        entries.push((name.as_str(), bytes.as_slice()));
    }
    Ok(create_zip_archive(&entries))
}

/// Unpack a `.flow` portable ZIP bundle back into a `FlowDocument` with inline base64 assets.
pub fn unpack_flow_bundle(zip_bytes: &[u8]) -> Result<FlowDocument> {
    let files = read_zip_archive(zip_bytes)?;
    let flow_bytes = files
        .get("flow.json")
        .context("Invalid .flow bundle: missing flow.json")?;
    let flow_str = std::str::from_utf8(flow_bytes).context("flow.json is not valid UTF-8")?;
    let mut doc = FlowDocument::from_json_str(flow_str)?;

    for node in &mut doc.nodes {
        if node.node_type == "asset"
            && let Some(obj) = node.data.as_object_mut()
            && let Some(asset_ref) = obj
                .get("assetRef")
                .and_then(|v| v.as_str())
                .map(|s| s.to_owned())
            && let Some(bytes) = files.get(&asset_ref)
        {
            obj.insert("base64".to_owned(), Value::String(BASE64.encode(bytes)));
            obj.remove("assetRef");
        }
    }
    Ok(doc)
}

/// Load either a format-3 `.json` file or a `.flow` ZIP bundle from raw bytes.
pub fn load_flow_bytes(bytes: &[u8]) -> Result<FlowDocument> {
    if is_zip_bundle(bytes) {
        unpack_flow_bundle(bytes)
    } else {
        let text = std::str::from_utf8(bytes).context("Flow file is not valid UTF-8")?;
        FlowDocument::from_json_str(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_flow_zip_bundle_with_assets() {
        let raw_asset = b"hello-minecraft-asset-bytes";
        let b64 = BASE64.encode(raw_asset);
        let json = serde_json::json!({
            "id": "asset-demo",
            "name": "Asset Demo",
            "format": 3,
            "nodes": [
                {
                    "id": "img",
                    "type": "asset",
                    "position": { "x": 10, "y": 20 },
                    "data": {
                        "label": "Logo",
                        "assetKind": "image",
                        "format": "png",
                        "base64": b64
                    }
                }
            ],
            "edges": []
        })
        .to_string();

        let doc = FlowDocument::from_json_str(&json).unwrap();
        let packed = pack_flow_bundle(&doc).unwrap();
        assert!(is_zip_bundle(&packed));

        let files = read_zip_archive(&packed).unwrap();
        assert!(files.contains_key("flow.json"));
        assert!(files.keys().any(|k| k.starts_with("assets/") && k.ends_with(".png")));

        let unpacked = load_flow_bytes(&packed).unwrap();
        assert_eq!(unpacked.id, "asset-demo");
        assert_eq!(
            unpacked.nodes[0].data.get("base64").and_then(|v| v.as_str()),
            Some(b64.as_str())
        );
    }
}
