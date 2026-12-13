//! 2D software graphics helpers for Flow scripts:
//! - Anti-aliased TrueType text rendering using the bundled open-license Inter Regular font (`ab_glyph`).
//! - Procedural Minecraft block/item icon rasterization backed by Nucleation's built-in procedural
//!   resource pack (`ResourcePackSource::builtin_procedural()`, zero Mojang assets) with optional
//!   user-supplied resource pack ZIP override.
//! - Source-over alpha blitting between RGBA8 buffers.

use ab_glyph::{Font, FontRef, ScaleFont, point};
use nucleation::blockpedia::{self, BlockFacts, color::texture_mapping::default_biome_tint};
use nucleation::meshing::ResourcePackSource;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

/// SIL Open Font License 1.1 — Inter Regular (same open font used by OpenSchematic).
const INTER_REGULAR_TTF: &[u8] = include_bytes!("../assets/Inter-Regular.ttf");

static FONT: OnceLock<FontRef<'static>> = OnceLock::new();
static BUILTIN_PACK: OnceLock<ResourcePackSource> = OnceLock::new();

fn font() -> &'static FontRef<'static> {
    FONT.get_or_init(|| FontRef::try_from_slice(INTER_REGULAR_TTF).expect("bundled Inter font"))
}

/// Lazily initialized zero-Mojang procedural resource pack shared across script runs.
pub fn builtin_procedural_pack() -> &'static ResourcePackSource {
    BUILTIN_PACK.get_or_init(ResourcePackSource::builtin_procedural)
}

/// Horizontal text alignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// Vertical text anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextBaseline {
    Top,
    Middle,
    Baseline,
}

/// Text drawing options parsed from JS `{ size, color, align, baseline, maxWidth, lineHeight }`.
#[derive(Clone, Copy, Debug)]
pub struct TextOptions {
    pub size: f32,
    pub color: [u8; 4],
    pub align: TextAlign,
    pub baseline: TextBaseline,
    pub max_width: Option<f32>,
    pub line_height: Option<f32>,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            size: 14.0,
            color: [255, 255, 255, 255],
            align: TextAlign::Left,
            baseline: TextBaseline::Top,
            max_width: None,
            line_height: None,
        }
    }
}

impl TextOptions {
    pub fn from_json(val: &Value) -> Self {
        let mut opts = Self::default();
        let Some(obj) = val.as_object() else {
            return opts;
        };
        if let Some(sz) = obj.get("size").and_then(Value::as_f64)
            && sz.is_finite()
        {
            opts.size = (sz as f32).clamp(4.0, 512.0);
        }
        if let Some(c) = obj.get("color") {
            opts.color = parse_color(c, opts.color);
        }
        if let Some(a) = obj.get("align").and_then(Value::as_str) {
            opts.align = match a.trim().to_ascii_lowercase().as_str() {
                "center" | "middle" => TextAlign::Center,
                "right" | "end" => TextAlign::Right,
                _ => TextAlign::Left,
            };
        }
        if let Some(b) = obj.get("baseline").and_then(Value::as_str) {
            opts.baseline = match b.trim().to_ascii_lowercase().as_str() {
                "middle" | "center" => TextBaseline::Middle,
                "baseline" | "alphabetic" => TextBaseline::Baseline,
                _ => TextBaseline::Top,
            };
        }
        if let Some(mw) = obj
            .get("maxWidth")
            .or_else(|| obj.get("max_width"))
            .and_then(Value::as_f64)
            && mw.is_finite()
            && mw > 0.0
        {
            opts.max_width = Some(mw as f32);
        }
        if let Some(lh) = obj
            .get("lineHeight")
            .or_else(|| obj.get("line_height"))
            .and_then(Value::as_f64)
            && lh.is_finite()
            && lh > 0.0
        {
            opts.line_height = Some(lh as f32);
        }
        opts
    }
}

/// Parse a color from CSS hex string (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`),
/// `[r, g, b]` / `[r, g, b, a]` array, or `{ r, g, b, a? }` object.
pub fn parse_color(val: &Value, default: [u8; 4]) -> [u8; 4] {
    if let Some(s) = val.as_str() {
        let hex = s.trim().trim_start_matches('#');
        let bytes = hex.as_bytes();
        let nibble = |b: u8| -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(10 + b - b'a'),
                b'A'..=b'F' => Some(10 + b - b'A'),
                _ => None,
            }
        };
        let byte2 = |hi: u8, lo: u8| -> Option<u8> { Some((nibble(hi)? << 4) | nibble(lo)?) };
        match bytes.len() {
            3 => {
                if let (Some(r), Some(g), Some(b)) =
                    (nibble(bytes[0]), nibble(bytes[1]), nibble(bytes[2]))
                {
                    return [r * 17, g * 17, b * 17, 255];
                }
            }
            4 => {
                if let (Some(r), Some(g), Some(b), Some(a)) = (
                    nibble(bytes[0]),
                    nibble(bytes[1]),
                    nibble(bytes[2]),
                    nibble(bytes[3]),
                ) {
                    return [r * 17, g * 17, b * 17, a * 17];
                }
            }
            6 => {
                if let (Some(r), Some(g), Some(b)) = (
                    byte2(bytes[0], bytes[1]),
                    byte2(bytes[2], bytes[3]),
                    byte2(bytes[4], bytes[5]),
                ) {
                    return [r, g, b, 255];
                }
            }
            8 => {
                if let (Some(r), Some(g), Some(b), Some(a)) = (
                    byte2(bytes[0], bytes[1]),
                    byte2(bytes[2], bytes[3]),
                    byte2(bytes[4], bytes[5]),
                    byte2(bytes[6], bytes[7]),
                ) {
                    return [r, g, b, a];
                }
            }
            _ => {}
        }
        return default;
    }
    if let Some(arr) = val.as_array()
        && arr.len() >= 3
    {
        let c = |i: usize, fb: u8| -> u8 {
            arr.get(i)
                .and_then(Value::as_f64)
                .map(|v| v.round().clamp(0.0, 255.0) as u8)
                .unwrap_or(fb)
        };
        return [c(0, default[0]), c(1, default[1]), c(2, default[2]), c(3, 255)];
    }
    if let Some(obj) = val.as_object() {
        let c = |k: &str, fb: u8| -> u8 {
            obj.get(k)
                .and_then(Value::as_f64)
                .map(|v| v.round().clamp(0.0, 255.0) as u8)
                .unwrap_or(fb)
        };
        return [
            c("r", default[0]),
            c("g", default[1]),
            c("b", default[2]),
            c("a", 255),
        ];
    }
    default
}

#[inline]
fn blend_pixel(dst: &mut [u8], src: [u8; 4]) {
    let sa = src[3] as u32;
    if sa == 0 {
        return;
    }
    if sa == 255 {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
        dst[3] = 255;
        return;
    }
    let da = dst[3] as u32;
    let inv_sa = 255 - sa;
    let out_a = sa + (da * inv_sa + 127) / 255;
    if out_a == 0 {
        dst[0] = 0;
        dst[1] = 0;
        dst[2] = 0;
        dst[3] = 0;
        return;
    }
    let premul_da = (da * inv_sa + 127) / 255;
    for ch in 0..3 {
        let num = src[ch] as u32 * sa + dst[ch] as u32 * premul_da;
        dst[ch] = ((num + out_a / 2) / out_a).min(255) as u8;
    }
    dst[3] = out_a.min(255) as u8;
}

fn measure_line_width(f: &FontRef<'_>, text: &str, size: f32) -> f32 {
    let scaled = f.as_scaled(size);
    let mut w = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let id = f.glyph_id(ch);
        if let Some(p) = prev {
            w += scaled.kern(p, id);
        }
        w += scaled.h_advance(id);
        prev = Some(id);
    }
    w
}

fn truncate_to_width(f: &FontRef<'_>, text: &str, size: f32, max_width: f32) -> String {
    if measure_line_width(f, text, size) <= max_width {
        return text.to_owned();
    }
    let ellipsis = '…';
    let ell_w = f.as_scaled(size).h_advance(f.glyph_id(ellipsis));
    let budget = (max_width - ell_w).max(0.0);
    let scaled = f.as_scaled(size);
    let mut w = 0.0f32;
    let mut prev = None;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let id = f.glyph_id(ch);
        let step = prev.map_or(0.0, |p| scaled.kern(p, id)) + scaled.h_advance(id);
        if w + step > budget {
            break;
        }
        w += step;
        end = idx + ch.len_utf8();
        prev = Some(id);
    }
    let trimmed = text[..end].trim_end();
    format!("{trimmed}{ellipsis}")
}

/// Measure the rendered bounding box `(width, height)` in pixels for `text`.
pub fn measure_text(text: &str, opts: TextOptions) -> (f32, f32) {
    let f = font();
    let line_h = opts.line_height.unwrap_or(opts.size * 1.25);
    let mut max_w = 0.0f32;
    let mut line_count = 0usize;
    for raw_line in text.split('\n') {
        line_count += 1;
        let line = match opts.max_width {
            Some(mw) => truncate_to_width(f, raw_line, opts.size, mw),
            None => raw_line.to_owned(),
        };
        max_w = max_w.max(measure_line_width(f, &line, opts.size));
    }
    let height = if line_count <= 1 {
        opts.size
    } else {
        (line_count - 1) as f32 * line_h + opts.size
    };
    (max_w, height)
}

/// Render anti-aliased UTF-8 text onto a row-major RGBA8 buffer (`width * height * 4` bytes).
pub fn draw_text_rgba(
    buf: &mut [u8],
    width: u32,
    height: u32,
    x: f32,
    y: f32,
    text: &str,
    opts: TextOptions,
) {
    if width == 0 || height == 0 || text.is_empty() || opts.color[3] == 0 {
        return;
    }
    let expected = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    if buf.len() < expected {
        return;
    }

    let f = font();
    let scaled = f.as_scaled(opts.size);
    let ascent = scaled.ascent();
    let descent = scaled.descent(); // negative
    let line_h = opts.line_height.unwrap_or(opts.size * 1.25);

    let lines: Vec<String> = text
        .split('\n')
        .map(|raw| match opts.max_width {
            Some(mw) => truncate_to_width(f, raw, opts.size, mw),
            None => raw.to_owned(),
        })
        .collect();

    let first_baseline_y = match opts.baseline {
        TextBaseline::Top => y + ascent,
        TextBaseline::Middle => {
            let block_h = if lines.len() <= 1 {
                ascent - descent
            } else {
                (lines.len() - 1) as f32 * line_h + (ascent - descent)
            };
            y - block_h * 0.5 + ascent
        }
        TextBaseline::Baseline => y,
    };

    for (line_idx, line) in lines.iter().enumerate() {
        let line_w = measure_line_width(f, line, opts.size);
        let start_x = match opts.align {
            TextAlign::Left => x,
            TextAlign::Center => x - line_w * 0.5,
            TextAlign::Right => x - line_w,
        };
        let baseline_y = first_baseline_y + line_idx as f32 * line_h;

        let mut pen = point(start_x, baseline_y);
        let mut prev = None;
        for ch in line.chars() {
            let id = f.glyph_id(ch);
            if let Some(p) = prev {
                pen.x += scaled.kern(p, id);
            }
            if let Some(glyph) = f.outline_glyph(id.with_scale_and_position(opts.size, pen)) {
                let bounds = glyph.px_bounds();
                let gx0 = bounds.min.x.floor() as i32;
                let gy0 = bounds.min.y.floor() as i32;
                glyph.draw(|dx, dy, coverage| {
                    let cov = coverage.clamp(0.0, 1.0);
                    let a = ((opts.color[3] as f32) * cov).round() as u8;
                    if a == 0 {
                        return;
                    }
                    let px = gx0 + dx as i32;
                    let py = gy0 + dy as i32;
                    if px < 0 || py < 0 || px >= width as i32 || py >= height as i32 {
                        return;
                    }
                    let idx = ((py as u32 * width + px as u32) as usize) * 4;
                    blend_pixel(&mut buf[idx..idx + 4], [opts.color[0], opts.color[1], opts.color[2], a]);
                });
            }
            pen.x += scaled.h_advance(id);
            prev = Some(id);
        }
    }
}

/// Source-over alpha blit of `src` (`sw × sh`) onto `dst` (`dw × dh`) at `(dx, dy)`
/// optionally scaled to `(out_w, out_h)` via nearest-neighbor sampling (preserving crisp pixel art).
pub fn blit_rgba(
    dst: &mut [u8],
    dw: u32,
    dh: u32,
    src: &[u8],
    sw: u32,
    sh: u32,
    dx: i32,
    dy: i32,
    out_w: Option<u32>,
    out_h: Option<u32>,
) {
    if dw == 0 || dh == 0 || sw == 0 || sh == 0 {
        return;
    }
    let tw = out_w.unwrap_or(sw).max(1);
    let th = out_h.unwrap_or(sh).max(1);
    let dst_need = (dw as usize).saturating_mul(dh as usize).saturating_mul(4);
    let src_need = (sw as usize).saturating_mul(sh as usize).saturating_mul(4);
    if dst.len() < dst_need || src.len() < src_need {
        return;
    }

    let x_start = 0i32.max(-dx);
    let y_start = 0i32.max(-dy);
    let x_end = (tw as i32).min(dw as i32 - dx);
    let y_end = (th as i32).min(dh as i32 - dy);
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    for py in y_start..y_end {
        let sy = ((py as u64 * sh as u64) / th as u64).min(sh as u64 - 1) as u32;
        let ty = (dy + py) as u32;
        for px in x_start..x_end {
            let sx = ((px as u64 * sw as u64) / tw as u64).min(sw as u64 - 1) as u32;
            let tx = (dx + px) as u32;
            let sidx = ((sy * sw + sx) as usize) * 4;
            let didx = ((ty * dw + tx) as usize) * 4;
            let spx = [src[sidx], src[sidx + 1], src[sidx + 2], src[sidx + 3]];
            blend_pixel(&mut dst[didx..didx + 4], spx);
        }
    }
}

// ── Procedural / resource-pack Minecraft block & item icon rasterizer ────────

#[derive(Clone)]
struct TextureFrame {
    size: u32,
    rgba: Vec<u8>,
}

impl TextureFrame {
    fn from_solid_rgb(rgb: [u8; 3]) -> Self {
        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16u32 {
            for x in 0..16u32 {
                // Subtle procedural pixel speckle so fallback cubes stay tactile & legible.
                let mut n = x
                    .wrapping_mul(374_761_393)
                    .wrapping_add(y.wrapping_mul(668_265_263));
                n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
                let delta = (((n ^ (n >> 16)) & 0xFF) as i32 - 128) / 28;
                rgba.push((rgb[0] as i32 + delta).clamp(0, 255) as u8);
                rgba.push((rgb[1] as i32 + delta).clamp(0, 255) as u8);
                rgba.push((rgb[2] as i32 + delta).clamp(0, 255) as u8);
                rgba.push(255);
            }
        }
        Self { size: 16, rgba }
    }

    #[inline]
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
            if px[3] > 0 {
                px[0] = ((px[0] as u16 * tint[0] as u16) / 255) as u8;
                px[1] = ((px[1] as u16 * tint[1] as u16) / 255) as u8;
                px[2] = ((px[2] as u16 * tint[2] as u16) / 255) as u8;
            }
        }
    }

    fn overlay_with(&mut self, overlay: &TextureFrame) {
        if overlay.size != self.size {
            return;
        }
        for (dst, src) in self.rgba.chunks_exact_mut(4).zip(overlay.rgba.chunks_exact(4)) {
            blend_pixel(dst, [src[0], src[1], src[2], src[3]]);
        }
    }
}

fn normalize_resource_loc(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains(':') {
        trimmed.to_owned()
    } else {
        format!("minecraft:{trimmed}")
    }
}

fn canonical_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = trimmed
        .split('[')
        .next()
        .unwrap_or(trimmed)
        .split('{')
        .next()
        .unwrap_or(trimmed)
        .trim();
    if base.is_empty() {
        return String::new();
    }
    if base.contains(':') {
        base.to_owned()
    } else {
        format!("minecraft:{base}")
    }
}

fn load_texture_frame(pack: &ResourcePackSource, tex_name: &str) -> Option<TextureFrame> {
    let normalized = normalize_resource_loc(tex_name);
    let stripped = normalized.strip_prefix("minecraft:").unwrap_or(&normalized);
    let candidates = [
        normalized.clone(),
        stripped.to_owned(),
        format!("minecraft:block/{stripped}"),
        format!("block/{stripped}"),
    ];
    for cand in &candidates {
        if let Some((w, h, _is_anim, _frame_count)) = pack.get_texture_info(cand)
            && let Some(pixels) = pack.get_texture_pixels(cand)
            && w > 0
            && h > 0
        {
            let side = w.min(h);
            let need = (side as usize).saturating_mul(side as usize).saturating_mul(4);
            if pixels.len() >= need {
                return Some(TextureFrame {
                    size: side,
                    rgba: pixels[..need].to_vec(),
                });
            }
        }
    }
    None
}

fn resolve_texture_ref(textures: &HashMap<String, String>, key: &str) -> Option<String> {
    let mut current = textures.get(key)?.as_str();
    for _ in 0..8 {
        if let Some(target) = current.strip_prefix('#') {
            current = textures.get(target)?.as_str();
        } else {
            return Some(normalize_resource_loc(current));
        }
    }
    None
}

struct ModelSummary {
    textures: HashMap<String, String>,
    is_flat_cutout: bool,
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

fn pick_model_from_blockstate(json: &str) -> Option<String> {
    let val: Value = serde_json::from_str(json).ok()?;
    if let Some(variants) = val.get("variants").and_then(|v| v.as_object()) {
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
        let mut keys: Vec<&String> = variants.keys().collect();
        keys.sort();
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

fn inspect_block_model(pack: &ResourcePackSource, block_id: &str) -> Option<ModelSummary> {
    let short = block_id.strip_prefix("minecraft:").unwrap_or(block_id);
    let start_model = pack
        .get_blockstate_json(block_id)
        .or_else(|| pack.get_blockstate_json(short))
        .and_then(|bs| pick_model_from_blockstate(&bs))
        .unwrap_or_else(|| format!("minecraft:block/{short}"));

    let mut textures: HashMap<String, String> = HashMap::new();
    let mut is_flat_cutout = false;
    let mut model_name = start_model;
    let mut found_any = false;

    for _ in 0..8 {
        let model_short = model_name.strip_prefix("minecraft:").unwrap_or(&model_name);
        let Some(json_str) = pack
            .get_model_json(&model_name)
            .or_else(|| pack.get_model_json(model_short))
        else {
            break;
        };
        found_any = true;
        let Ok(val) = serde_json::from_str::<Value>(&json_str) else {
            break;
        };
        if let Some(tex_obj) = val.get("textures").and_then(|v| v.as_object()) {
            for (k, v) in tex_obj {
                if let Some(s) = v.as_str() {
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

fn block_height_fraction(facts: Option<&BlockFacts>) -> f32 {
    if let Some(f) = facts {
        return match f.kind {
            "minecraft:slab" | "minecraft:weathering_copper_slab" => 0.5,
            "minecraft:carpet"
            | "minecraft:wool_carpet"
            | "minecraft:mossy_carpet"
            | "minecraft:pressure_plate"
            | "minecraft:weighted_pressure_plate"
            | "minecraft:snow_layer"
            | "minecraft:repeater"
            | "minecraft:comparator" => 0.2,
            "minecraft:trapdoor"
            | "minecraft:weathering_copper_trapdoor"
            | "minecraft:button" => 0.25,
            _ => 1.0,
        };
    }
    1.0
}

fn fallback_texture_frame(
    pack: &ResourcePackSource,
    short: &str,
    facts: Option<&BlockFacts>,
) -> Option<TextureFrame> {
    let explicit = match short {
        "water" | "bubble_column" | "water_cauldron" => Some("minecraft:block/water_still"),
        "lava" | "lava_cauldron" => Some("minecraft:block/lava_still"),
        "chest" | "trapped_chest" => Some("minecraft:block/oak_planks"),
        "ender_chest" => Some("minecraft:block/obsidian"),
        "shulker_box" => Some("minecraft:block/purple_terracotta"),
        "fire" => Some("minecraft:block/fire_0"),
        "soul_fire" => Some("minecraft:block/soul_fire_0"),
        "nether_portal" => Some("minecraft:block/nether_portal"),
        "redstone_wire" | "redstone" => Some("minecraft:block/redstone_dust_dot"),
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
    if let Some(base) = facts.and_then(|f| f.base_block) {
        let base_short = base.strip_prefix("minecraft:").unwrap_or(base);
        if base_short != short {
            return fallback_texture_frame(pack, base_short, blockpedia::get_block(base));
        }
    }
    None
}

fn rasterize_flat_sprite(frame: &TextureFrame, size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let pad = (size / 16).max(1);
    let draw = size.saturating_sub(pad * 2).max(1);
    for y in 0..draw {
        for x in 0..draw {
            let u = (x as f32 + 0.5) / draw as f32;
            let v = (y as f32 + 0.5) / draw as f32;
            let px = frame.sample(u, v);
            let idx = ((y + pad) * size + (x + pad)) as usize * 4;
            out[idx..idx + 4].copy_from_slice(&px);
        }
    }
    out
}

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
    let hw = s * 0.42;
    let hh = hw * 0.5;
    let full_vh = hw;
    let vh = full_vh * h_frac;

    let bottom_y = s * 0.5 + full_vh;
    let mid_y = bottom_y - vh;
    let top_apex_y = mid_y - 2.0 * hh;

    for py_i in 0..size {
        let py = py_i as f32 + 0.5;
        for px_i in 0..size {
            let px = px_i as f32 + 0.5;
            let dx = px - cx;

            let dy_top = py - top_apex_y;
            let u_top = 0.5 * (dy_top / hh + dx / hw);
            let v_top = 0.5 * (dy_top / hh - dx / hw);
            let sampled = if (0.0..1.0).contains(&u_top) && (0.0..1.0).contains(&v_top) {
                Some((top.sample(u_top, v_top), 1.0_f32))
            } else if dx < 0.0 {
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

/// Render a `size × size` transparent RGBA8 icon for a Minecraft block or item ID from `pack`
/// (typically `builtin_procedural_pack()` or a user-supplied resource pack with procedural fallback).
/// Falls back cleanly to a procedurally textured isometric cube in the block's `blockpedia` color
/// if no texture is present in the pack.
pub fn render_block_icon_rgba(pack: &ResourcePackSource, raw_id: &str, size: u32) -> Vec<u8> {
    let size = size.clamp(4, 256);
    let canon = canonical_id(raw_id);
    if canon.is_empty() {
        return vec![0u8; (size * size * 4) as usize];
    }
    let facts = blockpedia::get_block(&canon).or_else(|| blockpedia::block_for_item(&canon));
    if facts.is_some_and(|f| f.kind == "minecraft:air") {
        return vec![0u8; (size * size * 4) as usize];
    }
    let short = canon.strip_prefix("minecraft:").unwrap_or(&canon);
    let model_id = facts.map(|f| f.id).unwrap_or(canon.as_str());
    let model_short = model_id.strip_prefix("minecraft:").unwrap_or(model_id);
    let is_full_cube = facts.is_some_and(|f| f.full_cube);

    // 1. Direct 2D item texture (custom pack or procedural pack item sprite) for non-cube items/blocks.
    if !is_full_cube {
        let item_loc = format!("minecraft:item/{short}");
        if let Some(mut frame) = load_texture_frame(pack, &item_loc) {
            if let Some(tint) = default_biome_tint(short)
                && matches!(short, "lily_pad" | "sugar_cane" | "redstone_wire" | "redstone")
            {
                frame.apply_tint(tint);
            }
            return rasterize_flat_sprite(&frame, size);
        }
    }

    // 2. Resource-pack model resolution.
    if let Some(summary) = inspect_block_model(pack, model_id) {
        let pick = |keys: &[&str]| -> Option<String> {
            keys.iter()
                .find_map(|k| resolve_texture_ref(&summary.textures, k))
        };

        let kind_is_flat = facts.is_some_and(|f| {
            matches!(
                f.kind,
                "minecraft:torch"
                    | "minecraft:wall_torch"
                    | "minecraft:redstone_torch"
                    | "minecraft:redstone_wall_torch"
                    | "minecraft:lever"
                    | "minecraft:redstone_wire"
                    | "minecraft:tripwire_hook"
                    | "minecraft:rail"
                    | "minecraft:powered_rail"
                    | "minecraft:detector_rail"
                    | "minecraft:activator_rail"
                    | "minecraft:ladder"
                    | "minecraft:web"
                    | "minecraft:vine"
                    | "minecraft:fire"
                    | "minecraft:soul_fire"
                    | "minecraft:iron_bars"
                    | "minecraft:chain"
            )
        });

        if summary.is_flat_cutout || kind_is_flat {
            if let Some(tex_name) = pick(&[
                "cross", "plant", "torch", "rail", "crop", "pane", "texture", "all", "side", "top",
                "particle",
            ]) && let Some(mut frame) = load_texture_frame(pack, &tex_name)
            {
                if let Some(tint) = default_biome_tint(short) {
                    frame.apply_tint(tint);
                }
                return rasterize_flat_sprite(&frame, size);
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
            .or_else(|| front_name.as_deref().and_then(|n| load_texture_frame(pack, n)))
        {
            let mut front = front_name
                .as_deref()
                .and_then(|n| load_texture_frame(pack, n))
                .unwrap_or_else(|| top.clone());
            let mut side = side_name
                .as_deref()
                .and_then(|n| load_texture_frame(pack, n))
                .unwrap_or_else(|| front.clone());

            if let Some(tint) = default_biome_tint(short) {
                if short == "grass_block" {
                    top.apply_tint(tint);
                    if let Some(mut ov) = overlay_name
                        .as_deref()
                        .and_then(|n| load_texture_frame(pack, n))
                        .or_else(|| {
                            load_texture_frame(pack, "minecraft:block/grass_block_side_overlay")
                        })
                    {
                        ov.apply_tint(tint);
                        front.overlay_with(&ov);
                        side.overlay_with(&ov);
                    }
                } else {
                    top.apply_tint(tint);
                    front.apply_tint(tint);
                    side.apply_tint(tint);
                }
            }

            let h_frac = block_height_fraction(facts);
            return rasterize_isometric_cube(&top, &front, &side, h_frac, size);
        }
    }

    // 3. Direct / base_block texture fallback in the pack.
    if let Some(mut frame) = fallback_texture_frame(pack, model_short, facts) {
        if let Some(tint) = default_biome_tint(model_short) {
            frame.apply_tint(tint);
        }
        let h_frac = block_height_fraction(facts);
        let render_as_cube = is_full_cube
            || facts.is_some_and(|f| {
                matches!(
                    f.kind,
                    "minecraft:slab"
                        | "minecraft:weathering_copper_slab"
                        | "minecraft:stair"
                        | "minecraft:weathering_copper_stair"
                        | "minecraft:shulker_box"
                        | "minecraft:bed"
                        | "minecraft:chest"
                        | "minecraft:trapped_chest"
                        | "minecraft:ender_chest"
                        | "minecraft:liquid"
                        | "minecraft:bubble_column"
                        | "minecraft:piston_base"
                        | "minecraft:repeater"
                        | "minecraft:comparator"
                )
            });
        if render_as_cube {
            return rasterize_isometric_cube(&frame, &frame, &frame, h_frac, size);
        }
        return rasterize_flat_sprite(&frame, size);
    }

    // 4. Blockpedia color fallback: shaded procedural isometric cube (never blank).
    let rgb = facts
        .and_then(|f| f.extras.color.as_ref().map(|c| c.rgb))
        .unwrap_or([150, 150, 160]);
    let frame = TextureFrame::from_solid_rgb(rgb);
    let h_frac = block_height_fraction(facts);
    rasterize_isometric_cube(&frame, &frame, &frame, h_frac, size)
}
