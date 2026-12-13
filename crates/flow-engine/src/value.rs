//! Typed runtime values (`FlowValue`), content-hash fingerprinting, and NGRD binary codec.

use crate::sim::TickSim;
use indexmap::IndexMap;
use nucleation::animation::BuildAnimation;
use nucleation::building::BlockPalette;
use nucleation::grid::Grid2D;
use nucleation::sdf::{Field, Material};
use nucleation::{BoundingBox, UniversalSchematic};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt;
use std::sync::{Arc, Mutex};

/// Tight non-air block bounding box across all regions of a schematic.
///
/// Unlike `UniversalSchematic::get_tight_bounds()`, which only inspects
/// `default_region`, this unions every region's tight block bounds so
/// multi-region `.litematic` schematics report their full dimensions.
pub fn schematic_tight_bounds(schem: &UniversalSchematic) -> Option<BoundingBox> {
    let mut bounds: Option<BoundingBox> = None;
    for region in schem.get_all_regions().values() {
        if let Some(rb) = region.get_tight_bounds() {
            bounds = Some(match bounds {
                Some(acc) => acc.union(&rb),
                None => rb,
            });
        }
    }
    bounds
}

/// Tight non-air block dimensions `(width, height, length)` across all regions
/// of a schematic. Returns `(0, 0, 0)` when no non-air blocks exist.
pub fn schematic_tight_dimensions(schem: &UniversalSchematic) -> (i32, i32, i32) {
    schematic_tight_bounds(schem)
        .map(|b| b.get_dimensions())
        .unwrap_or((0, 0, 0))
}

/// Raw RGBA pixel image stored in contiguous row-major `width * height * 4` bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaImage {
    pub fn new(width: u32, height: u32) -> Self {
        let len = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        Self {
            width,
            height,
            data: vec![0u8; len],
        }
    }

    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            data,
        }
    }
}

/// Exported binary or text artifact produced by an `export` node or `Blocks.export(...)`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Artifact {
    pub format: String,
    pub filename: String,
    #[serde(skip)]
    pub data: Vec<u8>,
    pub base64: String,
    #[serde(default)]
    pub metadata: Value,
}

/// First-class typed value flowing along edges between Flow nodes.
///
/// Heavy native Nucleation objects (`UniversalSchematic`, `Grid2D`, `Field`, `Material`,
/// `BlockPalette`, `RgbaImage`) are held behind `Arc` so fan-out, memoization, and
/// pass-through nodes are O(1) zero-copy!
#[derive(Clone)]
pub enum FlowValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Bytes(Arc<Vec<u8>>),
    Schematic(Arc<UniversalSchematic>),
    Grid(Arc<Grid2D>),
    Field(Arc<Field>),
    Material(Arc<Material>),
    Palette(Arc<BlockPalette>),
    Image(Arc<RgbaImage>),
    Animation(Arc<Mutex<BuildAnimation>>),
    Simulation(Arc<Mutex<TickSim>>),
    Artifact(Arc<Artifact>),
    List(Vec<FlowValue>),
    Object(IndexMap<String, FlowValue>),
}

impl fmt::Debug for FlowValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlowValue::Null => write!(f, "Null"),
            FlowValue::Bool(b) => write!(f, "Bool({b})"),
            FlowValue::Number(n) => write!(f, "Number({n})"),
            FlowValue::String(s) => write!(f, "String({s:?})"),
            FlowValue::Bytes(b) => write!(f, "Bytes({} bytes)", b.len()),
            FlowValue::Schematic(s) => write!(f, "Schematic({} blocks)", s.total_blocks()),
            FlowValue::Grid(g) => write!(f, "Grid({}x{})", g.width(), g.height()),
            FlowValue::Field(_) => write!(f, "Field(..)"),
            FlowValue::Material(_) => write!(f, "Material(..)"),
            FlowValue::Palette(p) => write!(f, "Palette({} blocks)", p.len()),
            FlowValue::Image(i) => write!(f, "Image({}x{})", i.width, i.height),
            FlowValue::Animation(_) => write!(f, "Animation(..)"),
            FlowValue::Simulation(_) => write!(f, "Simulation(..)"),
            FlowValue::Artifact(a) => write!(f, "Artifact({}, {} bytes)", a.filename, a.data.len()),
            FlowValue::List(l) => f.debug_list().entries(l.iter()).finish(),
            FlowValue::Object(m) => f.debug_map().entries(m.iter()).finish(),
        }
    }
}

impl FlowValue {
    pub fn from_json(v: Value) -> Self {
        match v {
            Value::Null => FlowValue::Null,
            Value::Bool(b) => FlowValue::Bool(b),
            Value::Number(n) => FlowValue::Number(n.as_f64().unwrap_or(0.0)),
            Value::String(s) => FlowValue::String(s),
            Value::Array(arr) => FlowValue::List(arr.into_iter().map(FlowValue::from_json).collect()),
            Value::Object(map) => {
                let mut out = IndexMap::with_capacity(map.len());
                for (k, val) in map {
                    out.insert(k, FlowValue::from_json(val));
                }
                FlowValue::Object(out)
            }
        }
    }

    /// Convert to a JSON summary suitable for APIs, CLI output, and FFI serialization.
    /// Heavy native objects are summarized with metadata (or encoded on demand via `export`).
    pub fn to_json_summary(&self) -> Value {
        match self {
            FlowValue::Null => Value::Null,
            FlowValue::Bool(b) => Value::Bool(*b),
            FlowValue::Number(n) => {
                if n.is_finite() {
                    serde_json::json!(n)
                } else {
                    Value::Null
                }
            }
            FlowValue::String(s) => Value::String(s.clone()),
            FlowValue::Bytes(b) => serde_json::json!({
                "__type": "bytes",
                "length": b.len(),
            }),
            FlowValue::Schematic(s) => {
                let (dx, dy, dz) = schematic_tight_dimensions(s);
                serde_json::json!({
                    "__type": "schematic",
                    "blocks": s.total_blocks(),
                    "dimensions": [dx, dy, dz],
                })
            }
            FlowValue::Grid(g) => {
                let (lo, hi) = g.min_max();
                serde_json::json!({
                    "__type": "grid",
                    "width": g.width(),
                    "height": g.height(),
                    "min": lo,
                    "max": hi,
                })
            }
            FlowValue::Field(_) => serde_json::json!({ "__type": "field" }),
            FlowValue::Material(_) => serde_json::json!({ "__type": "material" }),
            FlowValue::Palette(p) => serde_json::json!({
                "__type": "palette",
                "len": p.len(),
            }),
            FlowValue::Image(i) => serde_json::json!({
                "__type": "image",
                "width": i.width,
                "height": i.height,
            }),
            FlowValue::Animation(a) => {
                let dur = a.lock().map(|g| g.duration_ms()).unwrap_or(0.0);
                serde_json::json!({
                    "__type": "animation",
                    "duration_ms": dur,
                })
            }
            FlowValue::Simulation(s) => {
                let ticks = s.lock().map(|g| g.tick_count()).unwrap_or(0);
                serde_json::json!({
                    "__type": "simulation",
                    "ticks": ticks,
                })
            }
            FlowValue::Artifact(a) => serde_json::json!({
                "__type": "artifact",
                "format": a.format,
                "filename": a.filename,
                "bytes": a.data.len(),
                "metadata": a.metadata,
            }),
            FlowValue::List(items) => {
                Value::Array(items.iter().map(FlowValue::to_json_summary).collect())
            }
            FlowValue::Object(map) => {
                let mut out = Map::with_capacity(map.len());
                for (k, v) in map {
                    out.insert(k.clone(), v.to_json_summary());
                }
                Value::Object(out)
            }
        }
    }

    /// Produce a size-bounded JSON summary for `NodeTrace.value` previews.
    /// Keeps the exact same shape as `to_json_summary()` while capping strings, lists,
    /// objects, and total serialized byte size (`max_bytes`).
    pub fn to_bounded_json_summary(&self, max_bytes: usize) -> Value {
        let mut budget = max_bytes.max(128);
        self.to_bounded_inner(&mut budget, 0)
    }

    fn to_bounded_inner(&self, budget: &mut usize, depth: usize) -> Value {
        if *budget == 0 || depth > 8 {
            return serde_json::json!({ "__truncated": true });
        }
        match self {
            FlowValue::String(s) => {
                let cap = (*budget).min(1024);
                if s.len() <= cap {
                    *budget = budget.saturating_sub(s.len() + 2);
                    Value::String(s.clone())
                } else {
                    let mut end = cap.min(s.len());
                    while end > 0 && !s.is_char_boundary(end) {
                        end -= 1;
                    }
                    *budget = budget.saturating_sub(end + 16);
                    Value::String(format!("{}… ({} bytes)", &s[..end], s.len()))
                }
            }
            FlowValue::List(items) => {
                let max_items = items.len().min(32);
                let mut out = Vec::with_capacity(max_items + 1);
                for item in items.iter().take(max_items) {
                    if *budget < 32 {
                        out.push(serde_json::json!({
                            "__truncated": true,
                            "total_items": items.len()
                        }));
                        return Value::Array(out);
                    }
                    out.push(item.to_bounded_inner(budget, depth + 1));
                }
                if items.len() > max_items {
                    out.push(serde_json::json!({
                        "__truncated": true,
                        "total_items": items.len()
                    }));
                }
                Value::Array(out)
            }
            FlowValue::Object(map) => {
                let max_keys = map.len().min(48);
                let mut out = Map::with_capacity(max_keys + 1);
                for (i, (k, v)) in map.iter().enumerate() {
                    if i >= max_keys || *budget < 32 {
                        out.insert(
                            "__truncated".to_owned(),
                            serde_json::json!(map.len().saturating_sub(i)),
                        );
                        break;
                    }
                    *budget = budget.saturating_sub(k.len() + 4);
                    out.insert(k.clone(), v.to_bounded_inner(budget, depth + 1));
                }
                Value::Object(out)
            }
            other => {
                let v = other.to_json_summary();
                let approx = serde_json::to_string(&v).map(|s| s.len()).unwrap_or(16);
                *budget = budget.saturating_sub(approx);
                v
            }
        }
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            FlowValue::Null => false,
            FlowValue::Bool(b) => *b,
            FlowValue::Number(n) => *n != 0.0 && !n.is_nan(),
            FlowValue::String(s) => !s.is_empty(),
            FlowValue::List(l) => !l.is_empty(),
            FlowValue::Object(m) => !m.is_empty(),
            FlowValue::Bytes(b) => !b.is_empty(),
            _ => true,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            FlowValue::Number(n) => Some(*n),
            FlowValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            FlowValue::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            FlowValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            FlowValue::Bool(b) => Some(*b),
            FlowValue::Number(n) => Some(*n != 0.0),
            FlowValue::String(s) => match s.trim().to_lowercase().as_str() {
                "true" | "1" | "on" | "yes" => Some(true),
                "false" | "0" | "off" | "no" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn as_schematic(&self) -> Option<&Arc<UniversalSchematic>> {
        match self {
            FlowValue::Schematic(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_grid(&self) -> Option<&Arc<Grid2D>> {
        match self {
            FlowValue::Grid(g) => Some(g),
            _ => None,
        }
    }

    pub fn as_field(&self) -> Option<&Arc<Field>> {
        match self {
            FlowValue::Field(f) => Some(f),
            _ => None,
        }
    }

    pub fn as_material(&self) -> Option<&Arc<Material>> {
        match self {
            FlowValue::Material(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_image(&self) -> Option<&Arc<RgbaImage>> {
        match self {
            FlowValue::Image(i) => Some(i),
            _ => None,
        }
    }

    /// Approximate block-count weight for memoization cache budgeting.
    pub fn approx_weight(&self) -> usize {
        match self {
            FlowValue::Schematic(s) => s.total_blocks().max(0) as usize,
            FlowValue::Grid(g) => g.len() / 8,
            FlowValue::Image(i) => i.data.len() / 16,
            FlowValue::Bytes(b) => b.len() / 16,
            FlowValue::List(l) => l.iter().map(FlowValue::approx_weight).sum(),
            FlowValue::Object(m) => m.values().map(FlowValue::approx_weight).sum(),
            _ => 1,
        }
    }

    /// Compute a fast, deterministic 64-bit FNV-1a content fingerprint for memoization.
    /// Returns `None` for non-deterministic / stateful mutable handles (`Simulation`, `Animation`).
    pub fn fingerprint(&self, pointer_tokens: &std::collections::HashMap<usize, u64>) -> Option<u64> {
        let mut h = Fnv64::new();
        self.hash_into(&mut h, pointer_tokens, 0)?;
        Some(h.finish())
    }

    fn hash_into(
        &self,
        h: &mut Fnv64,
        pointer_tokens: &std::collections::HashMap<usize, u64>,
        depth: usize,
    ) -> Option<()> {
        if depth > 16 {
            return None;
        }
        match self {
            FlowValue::Null => h.write_u8(0),
            FlowValue::Bool(b) => {
                h.write_u8(1);
                h.write_u8(u8::from(*b));
            }
            FlowValue::Number(n) => {
                h.write_u8(2);
                let bits = if *n == 0.0 { 0u64 } else { n.to_bits() };
                h.write_u64(bits);
            }
            FlowValue::String(s) => {
                h.write_u8(3);
                h.write_u64(s.len() as u64);
                h.write_bytes(s.as_bytes());
            }
            FlowValue::Bytes(b) => {
                h.write_u8(4);
                h.write_u64(b.len() as u64);
                h.write_bytes(b);
            }
            FlowValue::Schematic(s) => {
                h.write_u8(5);
                let ptr = Arc::as_ptr(s) as usize;
                let tok = *pointer_tokens.get(&ptr)?;
                h.write_u64(tok);
            }
            FlowValue::Grid(g) => {
                h.write_u8(6);
                let ptr = Arc::as_ptr(g) as usize;
                if let Some(&tok) = pointer_tokens.get(&ptr) {
                    h.write_u64(tok);
                } else {
                    h.write_u64(g.width() as u64);
                    h.write_u64(g.height() as u64);
                    for &v in g.as_slice() {
                        h.write_u32(v.to_bits());
                    }
                }
            }
            FlowValue::Field(f) => {
                h.write_u8(7);
                let ptr = Arc::as_ptr(f) as usize;
                if let Some(&tok) = pointer_tokens.get(&ptr) {
                    h.write_u64(tok);
                } else if let Ok(json) = f.to_json() {
                    h.write_bytes(json.as_bytes());
                } else {
                    return None;
                }
            }
            FlowValue::Material(m) => {
                h.write_u8(8);
                let ptr = Arc::as_ptr(m) as usize;
                let tok = *pointer_tokens.get(&ptr)?;
                h.write_u64(tok);
            }
            FlowValue::Palette(p) => {
                h.write_u8(9);
                let ptr = Arc::as_ptr(p) as usize;
                if let Some(&tok) = pointer_tokens.get(&ptr) {
                    h.write_u64(tok);
                } else {
                    h.write_u64(p.len() as u64);
                    for id in p.block_ids() {
                        h.write_bytes(id.as_bytes());
                        h.write_u8(0);
                    }
                }
            }
            FlowValue::Image(i) => {
                h.write_u8(10);
                h.write_u32(i.width);
                h.write_u32(i.height);
                let ptr = Arc::as_ptr(i) as usize;
                if let Some(&tok) = pointer_tokens.get(&ptr) {
                    h.write_u64(tok);
                } else {
                    h.write_bytes(&i.data);
                }
            }
            FlowValue::Artifact(a) => {
                h.write_u8(11);
                h.write_bytes(a.format.as_bytes());
                h.write_bytes(a.filename.as_bytes());
                h.write_bytes(&a.data);
            }
            FlowValue::Animation(_) | FlowValue::Simulation(_) => return None,
            FlowValue::List(items) => {
                h.write_u8(12);
                h.write_u64(items.len() as u64);
                for item in items {
                    item.hash_into(h, pointer_tokens, depth + 1)?;
                }
            }
            FlowValue::Object(map) => {
                h.write_u8(13);
                h.write_u64(map.len() as u64);
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                for k in keys {
                    h.write_u64(k.len() as u64);
                    h.write_bytes(k.as_bytes());
                    map[k].hash_into(h, pointer_tokens, depth + 1)?;
                }
            }
        }
        Some(())
    }

    /// Record deterministic content tokens for any `Arc`-backed handles in this value tree
    /// so downstream nodes can memoize O(1) without hashing megabytes of voxel data.
    pub fn register_tokens(
        &self,
        base_token: u64,
        pointer_tokens: &mut std::collections::HashMap<usize, u64>,
    ) {
        self.register_tokens_inner(base_token, pointer_tokens, 0);
    }

    fn register_tokens_inner(
        &self,
        token: u64,
        pointer_tokens: &mut std::collections::HashMap<usize, u64>,
        depth: usize,
    ) {
        if depth > 16 {
            return;
        }
        match self {
            FlowValue::Schematic(s) => {
                pointer_tokens.insert(Arc::as_ptr(s) as usize, token);
            }
            FlowValue::Grid(g) => {
                pointer_tokens.insert(Arc::as_ptr(g) as usize, token);
            }
            FlowValue::Field(f) => {
                pointer_tokens.insert(Arc::as_ptr(f) as usize, token);
            }
            FlowValue::Material(m) => {
                pointer_tokens.insert(Arc::as_ptr(m) as usize, token);
            }
            FlowValue::Palette(p) => {
                pointer_tokens.insert(Arc::as_ptr(p) as usize, token);
            }
            FlowValue::Image(i) => {
                pointer_tokens.insert(Arc::as_ptr(i) as usize, token);
            }
            FlowValue::List(items) => {
                for (idx, item) in items.iter().enumerate() {
                    let child_tok = fnv_mix(token, idx as u64);
                    item.register_tokens_inner(child_tok, pointer_tokens, depth + 1);
                }
            }
            FlowValue::Object(map) => {
                for (k, v) in map {
                    let mut h = Fnv64::from_seed(token);
                    h.write_bytes(k.as_bytes());
                    v.register_tokens_inner(h.finish(), pointer_tokens, depth + 1);
                }
            }
            _ => {}
        }
    }
}

/// Fast 64-bit FNV-1a hasher (deterministic across platforms & runs, unlike `DefaultHasher`).
#[derive(Clone, Copy)]
pub struct Fnv64(u64);

impl Fnv64 {
    pub const OFFSET: u64 = 0xcbf29ce484222325;
    pub const PRIME: u64 = 0x00000100000001b3;

    pub fn new() -> Self {
        Self(Self::OFFSET)
    }

    pub fn from_seed(seed: u64) -> Self {
        Self(seed)
    }

    #[inline]
    pub fn write_u8(&mut self, b: u8) {
        self.0 ^= b as u64;
        self.0 = self.0.wrapping_mul(Self::PRIME);
    }

    #[inline]
    pub fn write_u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u8(b);
        }
    }

    #[inline]
    pub fn finish(self) -> u64 {
        self.0
    }
}

impl Default for Fnv64 {
    fn default() -> Self {
        Self::new()
    }
}

pub fn fnv_hash_str(s: &str) -> u64 {
    let mut h = Fnv64::new();
    h.write_bytes(s.as_bytes());
    h.finish()
}

pub fn fnv_mix(a: u64, b: u64) -> u64 {
    let mut h = Fnv64::from_seed(a);
    h.write_u64(b);
    h.finish()
}

/// Encode a `Grid2D` into the NGRD wire format (`"NGRD" + u32 width + u32 height + f32[w*h] LE`).
pub fn encode_ngrd(grid: &Grid2D) -> Vec<u8> {
    let w = grid.width() as u32;
    let h = grid.height() as u32;
    let slice = grid.as_slice();
    let mut out = Vec::with_capacity(12 + slice.len() * 4);
    out.extend_from_slice(b"NGRD");
    out.extend_from_slice(&w.to_le_bytes());
    out.extend_from_slice(&h.to_le_bytes());
    for &v in slice {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Decode an NGRD binary blob back into a `Grid2D`.
pub fn decode_ngrd(bytes: &[u8]) -> Result<Grid2D, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"NGRD" {
        return Err("invalid NGRD header".to_owned());
    }
    let w = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let h = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let expected = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .and_then(|n| n.checked_add(12))
        .ok_or_else(|| "NGRD dimensions overflow".to_owned())?;
    if bytes.len() < expected {
        return Err(format!(
            "truncated NGRD payload: got {} bytes, need {expected}",
            bytes.len()
        ));
    }
    let mut values = Vec::with_capacity(w * h);
    for &chunk in bytes[12..expected].as_chunks::<4>().0 {
        values.push(f32::from_le_bytes(chunk));
    }
    Grid2D::from_slice(w, h, &values)
}

/// Normalize a Minecraft block ID (`"stone"` -> `"minecraft:stone"`), preserving state `[...]` & NBT `{...}`.
pub fn normalize_block_id(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return "minecraft:air".to_owned();
    }
    let head = s
        .split('[')
        .next()
        .unwrap_or(s)
        .split('{')
        .next()
        .unwrap_or(s);
    if head.contains(':') {
        s.to_owned()
    } else {
        format!("minecraft:{s}")
    }
}
