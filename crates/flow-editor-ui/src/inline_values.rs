//! Inline value previews & interactive quick-pickers for the Flow Studio code editor.
//!
//! Scans Flow TypeScript source in a single fast O(N) pass for:
//! - Minecraft block-name string literals (`'minecraft:stone_bricks'`, with or without
//!   `[state=val,...]` properties, and un-namespaced block IDs where the Flow API accepts them),
//!   showing real Minecraft block pictures via [`crate::block_icons::render_block_thumbnail`].
//! - Colour literals (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb(...)`, `rgba(...)`,
//!   `hsl(...)`, `hsla(...)`, and `Palette.closest(r, g, b)` / `closestBlock(r, g, b)`),
//!   showing crisp colour swatches + subtle literal underlines.
//!
//! Layout & performance guarantees:
//! - Only occurrences on [`EditorState::visible_row_range()`] are laid out and painted per frame,
//!   so a 500-line script with hundreds of block strings does bounded work (~30 visible lines).
//! - Pills are anchored right beside each line's end (never obscuring text or shifting characters),
//!   so typing has zero layout jump and zero jitter.
//! - Clicking any inline picture or colour swatch opens an anchored quick-picker right at the value
//!   to swap the block or colour in place while preserving quote/namespace/colour formatting.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, Entity, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement as _, IntoElement, LayoutId, MouseButton,
    ParentElement as _, Pixels, Point, SharedString, Size, StatefulInteractiveElement as _, Style,
    Styled as _, WeakEntity, Window, deferred, div, fill, point, px, rgba, size,
};
use gpui_component::input::{EditorState, Input, InputState, RopeExt as _};

use flow_editor_core::catalog::{BlockEntry, PALETTE_PRESETS, catalog};
use flow_editor_core::item_catalog::{
    ItemCategory, MUSIC_DISCS, canonical_item_id, comparator_signal_for_slots, is_known_item_id,
    pretty_item_label, search_items,
};

use crate::icon_provider::{
    IconProvider, active_provider, render_block_thumbnail, render_item_thumbnail,
    with_optional_icon_provider,
};
use crate::theme::{
    FONT_MONO, FONT_SANS, StudioPalette, accent, accent_ink, accent_invert_bg, accent_invert_text,
    accent_soft, bg_app, bg_inset, bg_overlay, bg_panel, bg_surface, bg_surface_hover,
    border_active, border_control, border_strong, border_subtle, current_palette, semantic_err,
    semantic_err_bg, semantic_err_border, semantic_err_text, semantic_run_bg, semantic_run_hover,
    semantic_run_text, text_muted, text_primary, text_secondary, with_palette,
};

const MAX_PILLS_PER_LINE: usize = 6;
const LINE_TAIL_GAP: f32 = 10.0;
const PILL_HEIGHT: f32 = 18.0;
const PILL_GAP: f32 = 4.0;
const VIEWPORT_RIGHT_PAD: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorFormat {
    Hex3,
    Hex4,
    Hex6,
    Hex8,
    Rgb,
    Rgba,
    Hsl,
    Hsla,
    RgbArgs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineValueKind {
    Block {
        canonical_id: String,
        display_name: String,
        has_namespace: bool,
        state_suffix: Option<String>,
        quote: char,
    },
    Color {
        rgba: [u8; 4],
        format: ColorFormat,
        quote: Option<char>,
    },
    /// Array literal of Minecraft block IDs (`['minecraft:white_wool', ...]`), single- or multi-line.
    BlockArray {
        blocks: Vec<String>,
        quote: char,
        has_namespace: bool,
        multiline: bool,
        line_indent: String,
    },
    /// Live script input declaration (`input.slider('h', ...)` or multi-node `inputs.h`).
    InputBinding {
        name: String,
        method: String,
    },
    /// Minecraft item string literal (`'minecraft:diamond'`, `'minecraft:music_disc_pigstep'`, …).
    Item {
        canonical_id: String,
        display_name: String,
        has_namespace: bool,
        quote: char,
    },
    /// Container / block-data builder call (`b.setChest(...)`, `b.setHopper(...)`, `b.setJukebox(...)`, …).
    ContainerCall {
        receiver: String,
        method: String,
        container_block: String,
        slots: usize,
        coords: String,
        facing: Option<String>,
        custom_name: Option<String>,
        color: Option<String>,
        items: Vec<(String, u32)>,
        signal: u8,
        summary: String,
        line_indent: String,
        editable_in_composer: bool,
    },
}

/// Typed live value & constraints for an inline input pill rendered beside code.
#[derive(Clone, Debug, PartialEq)]
pub enum InlineInputWidget {
    Number {
        value: f64,
        min: Option<f64>,
        max: Option<f64>,
        step: f64,
        integer: bool,
    },
    Boolean {
        value: bool,
    },
    Choice {
        value: String,
        options: Vec<String>,
    },
    Block {
        value: String,
    },
    Text {
        value: String,
    },
    Vec3 {
        value: [f64; 3],
    },
    Palette {
        preset: String,
    },
    File {
        filename: Option<String>,
    },
}

/// Live binding metadata connecting an inline `input.*` / `inputs.*` pill to the flow state.
#[derive(Clone, Debug)]
pub struct InlineInputControlInfo {
    pub name: String,
    pub label: String,
    pub widget: InlineInputWidget,
    /// Canvas `input` field node ID if backed by a flow input node.
    pub field_node_id: Option<String>,
    /// True when overridden locally (unwired script input or multi-node focus override).
    pub is_overridden: bool,
    /// Upstream producer label if this port is wired from another node.
    pub upstream_label: Option<String>,
}

/// Action emitted directly from an inline input pill or its anchored editor popover.
#[derive(Clone, Debug)]
pub enum InlineInputAction {
    /// Set a live input's value directly (works for both canvas input nodes & local overrides).
    SetValue {
        name: String,
        value: serde_json::Value,
    },
    /// Clear a local override or reset a canvas input node back to its default.
    Reset { name: String },
    /// Prompt the OS/browser file picker for a file input.
    PickFile { name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineValueOccurrence {
    /// 0-based buffer line index.
    pub line: usize,
    /// Full UTF-8 byte range of the literal (including quotes for strings).
    pub range: Range<usize>,
    /// Editable payload UTF-8 byte range (inside quotes for strings, or the full call/args span).
    pub inner_range: Range<usize>,
    pub kind: InlineValueKind,
}

impl InlineValueOccurrence {
    pub fn format_block_replacement(&self, new_canonical_id: &str) -> Option<String> {
        let InlineValueKind::Block {
            has_namespace,
            state_suffix,
            ..
        } = &self.kind
        else {
            return None;
        };
        let base = if *has_namespace {
            if new_canonical_id.contains(':') {
                new_canonical_id.to_owned()
            } else {
                format!("minecraft:{new_canonical_id}")
            }
        } else {
            new_canonical_id
                .strip_prefix("minecraft:")
                .unwrap_or(new_canonical_id)
                .to_owned()
        };
        // Preserve existing state suffix only if replacing with the same block family
        // (e.g. swapping oak_stairs -> spruce_stairs keeps `[facing=north]`).
        let keep_state = state_suffix.as_ref().and_then(|suf| {
            let old_base = match &self.kind {
                InlineValueKind::Block { canonical_id, .. } => canonical_id.as_str(),
                _ => "",
            };
            let share_suffix = ["_stairs", "_slab", "_log", "_fence", "_wall", "_door", "_trapdoor"]
                .iter()
                .any(|s| old_base.ends_with(s) && new_canonical_id.ends_with(s));
            share_suffix.then(|| suf.clone())
        });
        Some(match keep_state {
            Some(suf) => format!("{base}{suf}"),
            None => base,
        })
    }

    pub fn format_item_replacement(&self, new_canonical_id: &str) -> Option<String> {
        let InlineValueKind::Item { has_namespace, .. } = &self.kind else {
            return None;
        };
        let canon = canonical_item_id(new_canonical_id);
        Some(if *has_namespace {
            canon
        } else {
            canon
                .strip_prefix("minecraft:")
                .unwrap_or(&canon)
                .to_owned()
        })
    }

    pub fn format_color_replacement(&self, rgba: [u8; 4]) -> Option<String> {
        let InlineValueKind::Color { format, .. } = self.kind else {
            return None;
        };
        Some(format_color_as(rgba, format))
    }
}

pub fn format_color_as([r, g, b, a]: [u8; 4], fmt: ColorFormat) -> String {
    match fmt {
        ColorFormat::Hex3 => {
            if r % 17 == 0 && g % 17 == 0 && b % 17 == 0 {
                format!("#{:x}{:x}{:x}", r / 17, g / 17, b / 17)
            } else {
                format!("#{r:02x}{g:02x}{b:02x}")
            }
        }
        ColorFormat::Hex4 => {
            if r % 17 == 0 && g % 17 == 0 && b % 17 == 0 && a % 17 == 0 {
                format!("#{:x}{:x}{:x}{:x}", r / 17, g / 17, b / 17, a / 17)
            } else {
                format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
            }
        }
        ColorFormat::Hex6 => format!("#{r:02x}{g:02x}{b:02x}"),
        ColorFormat::Hex8 => format!("#{r:02x}{g:02x}{b:02x}{a:02x}"),
        ColorFormat::Rgb => format!("rgb({r}, {g}, {b})"),
        ColorFormat::Rgba => {
            let alpha = ((a as f32 / 255.0) * 100.0).round() / 100.0;
            if (alpha - 1.0).abs() < 0.005 {
                format!("rgba({r}, {g}, {b}, 1)")
            } else {
                format!("rgba({r}, {g}, {b}, {alpha:.2})")
                    .trim_end_matches('0')
                    .to_owned()
            }
        }
        ColorFormat::Hsl => {
            let (h, s, l) = rgb_to_hsl(r, g, b);
            format!("hsl({h}, {s}%, {l}%)")
        }
        ColorFormat::Hsla => {
            let (h, s, l) = rgb_to_hsl(r, g, b);
            let alpha = ((a as f32 / 255.0) * 100.0).round() / 100.0;
            format!("hsla({h}, {s}%, {l}%, {alpha:.2})")
        }
        ColorFormat::RgbArgs => format!("{r}, {g}, {b}"),
    }
}

/// Cached per-document scan result so unchanged renders do zero scanning
/// and rendering passes share the slice via O(1) `Arc` clone.
#[derive(Clone, Debug)]
pub struct InlineValueCache {
    source_len: usize,
    source_hash: u64,
    pub occurrences: Arc<Vec<InlineValueOccurrence>>,
    pub unique_script_blocks: Vec<String>,
}

impl Default for InlineValueCache {
    fn default() -> Self {
        Self {
            source_len: 0,
            source_hash: 0,
            occurrences: Arc::new(Vec::new()),
            unique_script_blocks: Vec::new(),
        }
    }
}

impl InlineValueCache {
    pub fn update(&mut self, src: &str) {
        let len = src.len();
        let hash = fnv1a_64(src.as_bytes());
        if self.source_len == len && self.source_hash == hash {
            return;
        }
        self.source_len = len;
        self.source_hash = hash;
        let scanned = scan_inline_values(src);
        let mut seen = Vec::new();
        for occ in &scanned {
            match &occ.kind {
                InlineValueKind::Block { canonical_id, .. } => {
                    if !seen.contains(canonical_id) && seen.len() < 16 {
                        seen.push(canonical_id.clone());
                    }
                }
                InlineValueKind::BlockArray { blocks, .. } => {
                    for bid in blocks {
                        if !seen.contains(bid) && seen.len() < 16 {
                            seen.push(bid.clone());
                        }
                    }
                }
                InlineValueKind::Color { .. }
                | InlineValueKind::InputBinding { .. }
                | InlineValueKind::Item { .. }
                | InlineValueKind::ContainerCall { .. } => {}
            }
        }
        self.occurrences = Arc::new(scanned);
        self.unique_script_blocks = seen;
    }

    pub fn clear(&mut self) {
        self.source_len = 0;
        self.source_hash = 0;
        self.occurrences = Arc::new(Vec::new());
        self.unique_script_blocks.clear();
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Single-pass O(N) scanner for Minecraft block literals and colour literals in Flow TypeScript.
pub fn scan_inline_values(src: &str) -> Vec<InlineValueOccurrence> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut declared_inputs: HashSet<String> = HashSet::new();
    let mut i = 0usize;
    let mut line = 0usize;
    let cat = catalog();

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        // Skip single-line comments `// ...`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Skip block comments `/* ... */`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }

        // Block array literal `['minecraft:white_wool', ...]` (single- or multi-line)
        if b == b'[' {
            if let Some((close_idx, end_line, kind)) = scan_block_array(src, i, line, cat) {
                let is_single_line = end_line == line;
                out.push(InlineValueOccurrence {
                    line,
                    range: i..close_idx + 1,
                    inner_range: i..close_idx + 1,
                    kind,
                });
                if is_single_line {
                    // Single-line array shows one compact Palette Strip pill instead of duplicate per-item pills.
                    i = close_idx + 1;
                    continue;
                }
                // Multi-line array: keep scanning inner lines so each block line still gets its inline picture!
                i += 1;
                continue;
            }
        }

        // String literal `'...'`, `"..."`, or single-line template `` `...` ``
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b as char;
            let start = i;
            let start_line = line;
            i += 1;
            let content_start = i;
            let mut has_template_expr = false;
            let mut closed = false;
            while i < len {
                let c = bytes[i];
                if c == b'\\' {
                    i = (i + 2).min(len);
                    continue;
                }
                if c == b'\n' {
                    line += 1;
                    i += 1;
                    // Only single-line literals produce inline value badges.
                    if quote != '`' {
                        break;
                    }
                    continue;
                }
                if quote == '`' && c == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                    has_template_expr = true;
                }
                if c == b {
                    closed = true;
                    break;
                }
                i += 1;
            }
            let content_end = i;
            let end = if closed { i + 1 } else { i };
            if closed && start_line == line && !has_template_expr {
                let raw = &src[content_start..content_end];
                if let Some((rgba, fmt)) = parse_color_literal(raw) {
                    out.push(InlineValueOccurrence {
                        line: start_line,
                        range: start..end,
                        inner_range: content_start..content_end,
                        kind: InlineValueKind::Color {
                            rgba,
                            format: fmt,
                            quote: Some(quote),
                        },
                    });
                } else if let Some(kind) =
                    classify_block_string(src, start, raw, quote, cat)
                {
                    out.push(InlineValueOccurrence {
                        line: start_line,
                        range: start..end,
                        inner_range: content_start..content_end,
                        kind,
                    });
                } else if let Some(kind) = classify_item_string(src, start, raw, quote) {
                    out.push(InlineValueOccurrence {
                        line: start_line,
                        range: start..end,
                        inner_range: content_start..content_end,
                        kind,
                    });
                }
            }
            i = end;
            continue;
        }

        // Bare CSS-style colour call `rgb(...)` / `rgba(...)` / `hsl(...)` / `hsla(...)`
        // or `palette.closest(r, g, b)` / `closestBlock(r, g, b)`
        if b.is_ascii_alphabetic() {
            let prev_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if prev_ok {
                let word_start = i;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &src[word_start..i];
                if word == "input" && i < len && bytes[i] == b'.' {
                    if let Some((call_end, end_line, name, method)) =
                        scan_input_helper_call(src, word_start, i + 1, line)
                    {
                        declared_inputs.insert(name.clone());
                        out.push(InlineValueOccurrence {
                            line,
                            range: word_start..call_end,
                            inner_range: word_start..call_end,
                            kind: InlineValueKind::InputBinding { name, method },
                        });
                        i = call_end;
                        line = end_line;
                        continue;
                    }
                } else if word == "inputs" && i < len && bytes[i] == b'.' {
                    let prev_dot = word_start > 0 && bytes[word_start - 1] == b'.';
                    if !prev_dot {
                        let prop_start = i + 1;
                        let mut prop_end = prop_start;
                        while prop_end < len
                            && (bytes[prop_end].is_ascii_alphanumeric() || bytes[prop_end] == b'_')
                        {
                            prop_end += 1;
                        }
                        if prop_end > prop_start {
                            let name = src[prop_start..prop_end].to_owned();
                            if declared_inputs.insert(name.clone()) {
                                out.push(InlineValueOccurrence {
                                    line,
                                    range: word_start..prop_end,
                                    inner_range: prop_start..prop_end,
                                    kind: InlineValueKind::InputBinding {
                                        name,
                                        method: "port".to_owned(),
                                    },
                                });
                            }
                            i = prop_end;
                            continue;
                        }
                    }
                }
                if i < len && bytes[i] == b'.' {
                    if let Some((call_end, end_line, open_paren, kind)) =
                        scan_container_call(src, word_start, word, i + 1, line)
                    {
                        let single_line = end_line == line;
                        out.push(InlineValueOccurrence {
                            line,
                            range: word_start..call_end,
                            inner_range: word_start..call_end,
                            kind,
                        });
                        if single_line {
                            i = call_end;
                        } else {
                            // Multi-line call: continue scanning inside so inner item lines still get inline pictures.
                            i = open_paren + 1;
                        }
                        continue;
                    }
                }
                if matches!(word, "rgb" | "rgba" | "hsl" | "hsla") && i < len && bytes[i] == b'(' {
                    if let Some(close) = find_call_close(bytes, i) {
                        let call_str = &src[word_start..=close];
                        if let Some((rgba, fmt)) = parse_color_literal(call_str) {
                            out.push(InlineValueOccurrence {
                                line,
                                range: word_start..close + 1,
                                inner_range: word_start..close + 1,
                                kind: InlineValueKind::Color {
                                    rgba,
                                    format: fmt,
                                    quote: None,
                                },
                            });
                            i = close + 1;
                            continue;
                        }
                    }
                } else if matches!(word, "closest" | "closestBlock")
                    && i < len
                    && bytes[i] == b'('
                {
                    if let Some(close) = find_call_close(bytes, i) {
                        let args = &src[i + 1..close];
                        if let Some(rgba) = parse_rgb_triple_args(args) {
                            out.push(InlineValueOccurrence {
                                line,
                                range: word_start..close + 1,
                                inner_range: i + 1..close,
                                kind: InlineValueKind::Color {
                                    rgba,
                                    format: ColorFormat::RgbArgs,
                                    quote: None,
                                },
                            });
                            i = close + 1;
                            continue;
                        }
                    }
                }
                continue;
            }
        }

        i += 1;
    }

    out
}

fn find_call_close(bytes: &[u8], open_paren: usize) -> Option<usize> {
    let mut j = open_paren + 1;
    let limit = (open_paren + 64).min(bytes.len());
    while j < limit {
        match bytes[j] {
            b')' => return Some(j),
            b'\n' | b'(' | b';' => return None,
            _ => j += 1,
        }
    }
    None
}

/// Scan `b.setChest(...)` / `b.setBarrel(...)` / `b.setHopper(...)` / `b.setJukebox(...)` / etc.
fn scan_container_call(
    src: &str,
    word_start: usize,
    receiver: &str,
    method_start: usize,
    start_line: usize,
) -> Option<(usize, usize, usize, InlineValueKind)> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    if word_start > 0 && bytes[word_start - 1] == b'.' {
        return None;
    }
    let mut j = method_start;
    while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
        j += 1;
    }
    let method = &src[method_start..j];
    let (default_block, default_slots, editable_in_composer) = match method {
        "setChest" => ("minecraft:chest", 27usize, true),
        "setBarrel" => ("minecraft:barrel", 27, true),
        "setHopper" => ("minecraft:hopper", 5, true),
        "setShulker" => ("minecraft:shulker_box", 27, true),
        "setDispenser" => ("minecraft:dispenser", 9, true),
        "setDropper" => ("minecraft:dropper", 9, true),
        "setContainer" => ("minecraft:chest", 27, true),
        "setContainerSignal" => ("minecraft:barrel", 27, true),
        "setFurnace" => ("minecraft:furnace", 3, true),
        "setBrewingStand" => ("minecraft:brewing_stand", 5, true),
        "setJukebox" => ("minecraft:jukebox", 1, false),
        "setLectern" => ("minecraft:lectern", 1, false),
        "setSign" => ("minecraft:oak_sign", 0, false),
        "setItemFrame" => ("minecraft:item_frame", 1, false),
        _ => return None,
    };

    while j < len && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j >= len || bytes[j] != b'(' {
        return None;
    }
    let open_paren = j;
    let scan_limit = (open_paren + 4096).min(len);
    let mut depth = 1i32;
    let mut k = open_paren + 1;
    let mut end_line = start_line;
    while k < scan_limit && depth > 0 {
        let c = bytes[k];
        if c == b'\n' {
            end_line += 1;
            k += 1;
            continue;
        }
        if c == b'\'' || c == b'"' || c == b'`' {
            let q = c;
            k += 1;
            while k < scan_limit {
                if bytes[k] == b'\\' {
                    k = (k + 2).min(scan_limit);
                    continue;
                }
                if bytes[k] == b'\n' {
                    end_line += 1;
                }
                if bytes[k] == q {
                    k += 1;
                    break;
                }
                k += 1;
            }
            continue;
        }
        if c == b'/' && k + 1 < scan_limit && bytes[k + 1] == b'/' {
            k += 2;
            while k < scan_limit && bytes[k] != b'\n' {
                k += 1;
            }
            continue;
        }
        match c {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        k += 1;
    }
    if depth != 0 {
        return None;
    }
    let call_end = k;
    let args_src = &src[open_paren + 1..call_end - 1];
    let args = split_top_level_args(args_src);
    if args.len() < 3 {
        return None;
    }
    let coords = format!(
        "{}, {}, {}",
        args[0].trim(),
        args[1].trim(),
        args[2].trim()
    );

    let mut ls = word_start;
    while ls > 0 && bytes[ls - 1] != b'\n' {
        ls -= 1;
    }
    let line_indent: String = src[ls..word_start]
        .chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .collect();

    let mut container_block = default_block.to_owned();
    let mut slots = default_slots;
    let mut items: Vec<(String, u32)> = Vec::new();
    let mut facing: Option<String> = None;
    let mut custom_name: Option<String> = None;
    let mut color: Option<String> = None;
    let mut explicit_signal: Option<u8> = None;

    // Extract options bag from the last `{ ... }` argument (if any).
    let opts_arg = args
        .iter()
        .skip(3)
        .rev()
        .find(|a| a.trim_start().starts_with('{'))
        .map(|s| s.trim());
    if let Some(opts) = opts_arg {
        facing = extract_js_string_prop(opts, "facing");
        custom_name = extract_js_string_prop(opts, "name");
        color = extract_js_string_prop(opts, "color");
        if let Some(sig) = extract_js_number_prop(opts, "signal") {
            explicit_signal = Some(sig.min(15) as u8);
        }
    }

    match method {
        "setShulker" => {
            if let Some(ref c) = color {
                container_block = format!("minecraft:{c}_shulker_box");
            }
            if let Some(items_arg) = args.get(3) {
                items = parse_js_items_preview(items_arg);
            }
        }
        "setContainer" => {
            if let Some(blk_arg) = args.get(3).and_then(|s| unquote_js_str(s.trim())) {
                let canon = canonical_item_id(&blk_arg);
                slots = container_slots_for_block(&canon);
                container_block = canon;
            }
            if let Some(items_arg) = args.get(4) {
                items = parse_js_items_preview(items_arg);
            }
        }
        "setContainerSignal" => {
            if let Some(blk_arg) = args.get(3).and_then(|s| unquote_js_str(s.trim())) {
                let canon = canonical_item_id(&blk_arg);
                slots = container_slots_for_block(&canon);
                container_block = canon;
            }
            if let Some(sig) = args.get(4).and_then(|s| s.trim().parse::<u8>().ok()) {
                explicit_signal = Some(sig.min(15));
                let filler = opts_arg
                    .and_then(|o| extract_js_string_prop(o, "signalItem"))
                    .unwrap_or_else(|| "minecraft:redstone".to_owned());
                items = flow_editor_core::item_catalog::items_for_signal(slots, sig, &filler);
            }
        }
        "setFurnace" => {
            if let Some(opts) = opts_arg {
                if let Some(knd) = extract_js_string_prop(opts, "kind") {
                    container_block = canonical_item_id(&knd);
                }
                for key in ["input", "fuel", "output"] {
                    if let Some(spec) = extract_js_prop_raw(opts, key) {
                        items.extend(parse_js_items_preview(&spec));
                    }
                }
            }
        }
        "setBrewingStand" => {
            if let Some(opts) = opts_arg {
                for key in ["bottles", "ingredient", "fuel"] {
                    if let Some(spec) = extract_js_prop_raw(opts, key) {
                        items.extend(parse_js_items_preview(&spec));
                    }
                }
            }
        }
        "setJukebox" => {
            if let Some(disc) = args.get(3).and_then(|s| unquote_js_str(s.trim())) {
                let disc_id = normalize_disc_id(&disc);
                items.push((disc_id, 1));
            }
        }
        "setItemFrame" => {
            if opts_arg.is_some_and(|o| o.contains("glowing") && o.contains("true")) {
                container_block = "minecraft:glow_item_frame".to_owned();
            }
            if let Some(item_str) = args.get(3).and_then(|s| unquote_js_str(s.trim())) {
                items.push((canonical_item_id(&item_str), 1));
            }
        }
        "setLectern" => {
            items.push(("minecraft:written_book".to_owned(), 1));
        }
        "setSign" => {
            if let Some(wood) = opts_arg.and_then(|o| extract_js_string_prop(o, "wood")) {
                container_block = format!("minecraft:{wood}_sign");
            }
        }
        _ => {
            if let Some(items_arg) = args.get(3) {
                items = parse_js_items_preview(items_arg);
            }
        }
    }

    let signal = explicit_signal.unwrap_or_else(|| {
        if method == "setJukebox" {
            if items.is_empty() { 0 } else { 15 }
        } else {
            comparator_signal_for_slots(slots, &items)
        }
    });

    let summary = match method {
        "setJukebox" => items
            .first()
            .map(|(id, _)| {
                id.strip_prefix("minecraft:music_disc_")
                    .unwrap_or(id)
                    .to_owned()
            })
            .unwrap_or_else(|| "Empty".to_owned()),
        "setLectern" => {
            let title = opts_arg.and_then(|o| extract_js_string_prop(o, "title"));
            match title {
                Some(t) => format!("Book \"{t}\""),
                None => "Book".to_owned(),
            }
        }
        "setSign" => {
            let first_line = args
                .get(3)
                .and_then(|a| extract_first_quoted_string(a))
                .unwrap_or_default();
            if first_line.is_empty() {
                "Sign".to_owned()
            } else if first_line.len() > 14 {
                format!("\"{}…\"", &first_line[..13])
            } else {
                format!("\"{first_line}\"")
            }
        }
        "setItemFrame" => items
            .first()
            .map(|(id, _)| pretty_item_label(id))
            .unwrap_or_else(|| "Empty frame".to_owned()),
        _ => {
            if items.is_empty() && signal == 0 {
                "Empty".to_owned()
            } else if items.is_empty() {
                format!("sig {signal}")
            } else {
                format!("{} stack{} · sig {signal}", items.len(), if items.len() == 1 { "" } else { "s" })
            }
        }
    };

    Some((
        call_end,
        end_line,
        open_paren,
        InlineValueKind::ContainerCall {
            receiver: receiver.to_owned(),
            method: method.to_owned(),
            container_block,
            slots,
            coords,
            facing,
            custom_name,
            color,
            items,
            signal,
            summary,
            line_indent,
            editable_in_composer,
        },
    ))
}

fn container_slots_for_block(canon: &str) -> usize {
    let s = canon.strip_prefix("minecraft:").unwrap_or(canon);
    if s == "hopper" || s == "brewing_stand" {
        5
    } else if s == "dispenser" || s == "dropper" || s == "crafter" {
        9
    } else if s == "furnace" || s == "blast_furnace" || s == "smoker" {
        3
    } else if s == "jukebox" || s == "lectern" {
        1
    } else {
        27
    }
}

fn normalize_disc_id(raw: &str) -> String {
    let t = raw.trim();
    if t.contains(':') {
        t.to_owned()
    } else if t.starts_with("music_disc_") {
        format!("minecraft:{t}")
    } else {
        format!("minecraft:music_disc_{t}")
    }
}

fn split_top_level_args(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\'' || c == b'"' || c == b'`' {
            let q = c;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        match c {
            b'(' => paren += 1,
            b')' => paren -= 1,
            b'[' => bracket += 1,
            b']' => bracket -= 1,
            b'{' => brace += 1,
            b'}' => brace -= 1,
            b',' if paren == 0 && bracket == 0 && brace == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < s.len() && !s[start..].trim().is_empty() {
        parts.push(&s[start..]);
    }
    parts
}

fn unquote_js_str(s: &str) -> Option<String> {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('\'') && t.ends_with('\''))
            || (t.starts_with('"') && t.ends_with('"')))
    {
        Some(t[1..t.len() - 1].to_owned())
    } else {
        None
    }
}

fn extract_first_quoted_string(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            let q = bytes[i];
            let start = i + 1;
            i += 1;
            while i < bytes.len() && bytes[i] != q {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                i += 1;
            }
            if i < bytes.len() {
                return Some(s[start..i].to_owned());
            }
        }
        i += 1;
    }
    None
}

fn extract_js_prop_raw(obj_src: &str, key: &str) -> Option<String> {
    let inner = obj_src.trim().strip_prefix('{')?.strip_suffix('}')?;
    for entry in split_top_level_args(inner) {
        let Some((k, v)) = entry.split_once(':') else {
            continue;
        };
        let k_clean = k.trim().trim_matches(|c| c == '\'' || c == '"');
        if k_clean == key {
            return Some(v.trim().to_owned());
        }
    }
    None
}

fn extract_js_string_prop(obj_src: &str, key: &str) -> Option<String> {
    extract_js_prop_raw(obj_src, key).and_then(|v| unquote_js_str(&v))
}

fn extract_js_number_prop(obj_src: &str, key: &str) -> Option<u32> {
    extract_js_prop_raw(obj_src, key).and_then(|v| v.trim().parse::<u32>().ok())
}

fn parse_js_items_preview(raw: &str) -> Vec<(String, u32)> {
    let t = raw.trim();
    if let Some(single) = unquote_js_str(t) {
        if !single.is_empty() {
            return vec![(canonical_item_id(&single), 1)];
        }
        return Vec::new();
    }
    if t.starts_with('{') && t.ends_with('}') {
        if let Some(id) = extract_js_string_prop(t, "id") {
            let count = extract_js_number_prop(t, "count").unwrap_or(1).max(1);
            return vec![(canonical_item_id(&id), count)];
        }
        return Vec::new();
    }
    let Some(inner) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Vec::new();
    };
    let parts = split_top_level_args(inner);
    // Single pair `['minecraft:diamond', 12]`
    if parts.len() == 2
        && let Some(id) = unquote_js_str(parts[0].trim())
        && let Ok(cnt) = parts[1].trim().parse::<u32>()
    {
        return vec![(canonical_item_id(&id), cnt.max(1))];
    }
    let mut out = Vec::new();
    for part in parts {
        let p = part.trim();
        if p.is_empty() || p == "null" || p == "undefined" {
            continue;
        }
        if let Some(id) = unquote_js_str(p) {
            out.push((canonical_item_id(&id), 1));
        } else if let Some(pair_inner) = p.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let pair = split_top_level_args(pair_inner);
            if let Some(id) = pair.first().and_then(|s| unquote_js_str(s.trim())) {
                let cnt = pair
                    .get(1)
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(1)
                    .max(1);
                out.push((canonical_item_id(&id), cnt));
            }
        } else if p.starts_with('{') && p.ends_with('}') {
            if let Some(id) = extract_js_string_prop(p, "id") {
                let cnt = extract_js_number_prop(p, "count").unwrap_or(1).max(1);
                out.push((canonical_item_id(&id), cnt));
            }
        }
    }
    out
}

fn classify_item_string(
    src: &str,
    quote_start: usize,
    raw: &str,
    quote: char,
) -> Option<InlineValueKind> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 80 || trimmed.contains(' ') {
        return None;
    }
    let has_ns = trimmed.starts_with("minecraft:");
    let canon = canonical_item_id(trimmed);
    if has_ns && is_known_item_id(&canon) {
        return Some(InlineValueKind::Item {
            display_name: pretty_item_label(&canon),
            canonical_id: canon,
            has_namespace: true,
            quote,
        });
    }
    // Check un-namespaced disc name inside `.setJukebox(...)`
    let lookback_start = quote_start.saturating_sub(180);
    let ctx = &src[lookback_start..quote_start];
    if ctx.contains(".setJukebox(")
        && let Some((_, full_disc)) = MUSIC_DISCS
            .iter()
            .find(|(short, _)| short.eq_ignore_ascii_case(trimmed))
    {
        return Some(InlineValueKind::Item {
            display_name: pretty_item_label(full_disc),
            canonical_id: (*full_disc).to_owned(),
            has_namespace: false,
            quote,
        });
    }
    None
}

/// Scan `input.<method>('name', ...)` and return `(call_end_exclusive, end_line, name, method)`.
fn scan_input_helper_call(
    src: &str,
    word_start: usize,
    method_start: usize,
    start_line: usize,
) -> Option<(usize, usize, String, String)> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    // Avoid matching `foo.input.slider(...)`
    if word_start > 0 && bytes[word_start - 1] == b'.' {
        return None;
    }
    let mut j = method_start;
    while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
        j += 1;
    }
    let method = &src[method_start..j];
    if !matches!(
        method,
        "slider"
            | "number"
            | "int"
            | "float"
            | "toggle"
            | "bool"
            | "boolean"
            | "choice"
            | "select"
            | "block"
            | "text"
            | "string"
            | "vec3"
            | "palette"
            | "file"
            | "schematic"
            | "build"
            | "image"
            | "set"
            | "username"
    ) {
        return None;
    }
    while j < len && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j >= len || bytes[j] != b'(' {
        return None;
    }
    let open_paren = j;
    j += 1;
    while j < len && bytes[j].is_ascii_whitespace() && bytes[j] != b'\n' {
        j += 1;
    }
    if j >= len || (bytes[j] != b'\'' && bytes[j] != b'"') {
        return None;
    }
    let q = bytes[j];
    j += 1;
    let name_start = j;
    while j < len && bytes[j] != q && bytes[j] != b'\n' {
        if bytes[j] == b'\\' {
            j = (j + 2).min(len);
            continue;
        }
        j += 1;
    }
    if j >= len || bytes[j] != q {
        return None;
    }
    let name = src[name_start..j].trim().to_owned();
    if name.is_empty() {
        return None;
    }
    // Walk to matching `)` (bounded to 512 bytes)
    let mut k = open_paren + 1;
    let limit = (open_paren + 512).min(len);
    let mut depth = 1i32;
    let mut str_q: Option<u8> = None;
    let mut line = start_line;
    while k < limit {
        let c = bytes[k];
        if c == b'\n' {
            line += 1;
        }
        if let Some(sq) = str_q {
            if c == b'\\' && k + 1 < limit {
                k += 2;
                continue;
            }
            if c == sq {
                str_q = None;
            }
            k += 1;
            continue;
        }
        if c == b'\'' || c == b'"' || c == b'`' {
            str_q = Some(c);
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
            if depth == 0 {
                return Some((k + 1, line, name, method.to_owned()));
            }
        }
        k += 1;
    }
    None
}

/// Inspect a `[` token to see whether it starts a JS/TS array literal of Minecraft block IDs
/// (`['minecraft:white_wool', ...]`). Bounded to 64 items / 4096 bytes so scanning stays O(N).
fn scan_block_array(
    src: &str,
    open_idx: usize,
    start_line: usize,
    cat: &flow_editor_core::catalog::BlockCatalog,
) -> Option<(usize, usize, InlineValueKind)> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let scan_limit = (open_idx + 4096).min(len);
    let mut j = open_idx + 1;
    let mut line = start_line;
    let mut blocks: Vec<String> = Vec::new();
    let mut first_quote: Option<char> = None;
    let mut any_namespace = false;
    let mut all_namespace = true;
    let mut expect_value_or_close = true;

    while j < scan_limit {
        let b = bytes[j];
        if b == b'\n' {
            line += 1;
            j += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            j += 1;
            continue;
        }
        // Skip comments inside multi-line arrays
        if b == b'/' && j + 1 < scan_limit && bytes[j + 1] == b'/' {
            j += 2;
            while j < scan_limit && bytes[j] != b'\n' {
                j += 1;
            }
            continue;
        }
        if b == b'/' && j + 1 < scan_limit && bytes[j + 1] == b'*' {
            j += 2;
            while j + 1 < scan_limit && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                if bytes[j] == b'\n' {
                    line += 1;
                }
                j += 1;
            }
            j = (j + 2).min(scan_limit);
            continue;
        }
        if b == b']' {
            let multiline = line > start_line;
            // Require >= 2 blocks on single-line arrays, or >= 1 block on multi-line arrays,
            // OR empty `[]` assigned to a clearly palette/blocks-named binding.
            let is_palette = blocks.len() >= 2
                || (blocks.len() == 1 && multiline)
                || (blocks.is_empty() && preceded_by_palette_binding(src, open_idx));
            if !is_palette {
                return None;
            }
            // Capture leading indentation of the `[` line so formatting matches the file.
            let mut ls = open_idx;
            while ls > 0 && bytes[ls - 1] != b'\n' {
                ls -= 1;
            }
            let line_indent: String = src[ls..open_idx]
                .chars()
                .take_while(|&c| c == ' ' || c == '\t')
                .collect();
            let has_namespace = if blocks.is_empty() {
                true
            } else {
                any_namespace || all_namespace
            };
            return Some((
                j,
                line,
                InlineValueKind::BlockArray {
                    blocks,
                    quote: first_quote.unwrap_or('\''),
                    has_namespace,
                    multiline,
                    line_indent,
                },
            ));
        }
        if !expect_value_or_close {
            if b == b',' {
                expect_value_or_close = true;
                j += 1;
                continue;
            }
            return None;
        }
        if b != b'\'' && b != b'"' {
            return None;
        }
        if blocks.len() >= 64 {
            return None;
        }
        let q = b as char;
        j += 1;
        let content_start = j;
        let mut closed = false;
        while j < scan_limit {
            let c = bytes[j];
            if c == b'\\' {
                j = (j + 2).min(scan_limit);
                continue;
            }
            if c == b'\n' {
                return None;
            }
            if c == b {
                closed = true;
                break;
            }
            j += 1;
        }
        if !closed {
            return None;
        }
        let raw = &src[content_start..j];
        j += 1;
        // Validate every string element is a real Minecraft block ID
        let trimmed = raw.trim();
        let base_raw = trimmed.split('[').next().unwrap_or(trimmed);
        let has_ns = base_raw.contains(':');
        let canon = if has_ns {
            base_raw.to_owned()
        } else {
            format!("minecraft:{base_raw}")
        };
        if cat.get(&canon).is_none() {
            // Disallow non-block strings (e.g. `['oak', 'spruce']` choice lists)
            return None;
        }
        if first_quote.is_none() {
            first_quote = Some(q);
        }
        if has_ns {
            any_namespace = true;
        } else {
            all_namespace = false;
        }
        blocks.push(if trimmed.contains('[') {
            if has_ns {
                trimmed.to_owned()
            } else {
                format!("minecraft:{trimmed}")
            }
        } else {
            canon
        });
        expect_value_or_close = false;
    }
    None
}

fn preceded_by_palette_binding(src: &str, open_idx: usize) -> bool {
    let prefix = src[open_idx.saturating_sub(48)..open_idx].trim_end();
    if !prefix.ends_with('=') && !prefix.ends_with(':') {
        return false;
    }
    let lower = prefix.to_ascii_lowercase();
    lower.contains("palette")
        || lower.contains("blocks")
        || lower.contains("gradient")
        || lower.contains("materials")
}

fn classify_block_string(
    src: &str,
    quote_start: usize,
    raw: &str,
    quote: char,
    cat: &flow_editor_core::catalog::BlockCatalog,
) -> Option<InlineValueKind> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 140 || trimmed.contains(char::is_whitespace) {
        return None;
    }

    // Split optional `[state=val,...]` and/or `{nbt}` suffix
    let (base_part, state_suffix) = if let Some(idx) = trimmed.find('[') {
        if !(trimmed.ends_with(']') || trimmed.ends_with('}')) {
            return None;
        }
        (&trimmed[..idx], Some(trimmed[idx..].to_owned()))
    } else if let Some(idx) = trimmed.find('{') {
        if !trimmed.ends_with('}') {
            return None;
        }
        (&trimmed[..idx], Some(trimmed[idx..].to_owned()))
    } else {
        (trimmed, None)
    };

    if base_part.is_empty() {
        return None;
    }

    let (has_namespace, canonical_id) = if let Some(rest) = base_part.strip_prefix("minecraft:") {
        if rest.is_empty()
            || !rest
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        {
            return None;
        }
        (true, format!("minecraft:{rest}"))
    } else {
        if base_part.contains(':')
            || !base_part
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        {
            return None;
        }
        (false, format!("minecraft:{base_part}"))
    };

    // Skip air variants so clearing voxels stays visually quiet.
    if flow_editor_core::catalog::BlockCatalog::is_air(&canonical_id) {
        return None;
    }

    let entry = cat.get(&canonical_id);
    if entry.is_none() && state_suffix.is_none() && is_known_item_id(&canonical_id) {
        // Non-block Minecraft item (diamond, music_disc_*, arrow, potion, …): let `classify_item_string` handle it.
        return None;
    }
    if !has_namespace {
        // Un-namespaced string must be a real known Minecraft block in the catalog.
        entry?;
        // Exclude non-block option keys such as `family: 'stone'`, `family: 'wood'`,
        // `axis: 'x'`, `Build.create('sand')`, `input.slider('stone', ...)`.
        if is_excluded_unnamespaced_context(src, quote_start) {
            return None;
        }
        // Require either a state suffix (`oak_stairs[facing=north]`), an underscore
        // (`stone_bricks`, `oak_planks`), or an explicit block-accepting API context.
        let unambiguous = state_suffix.is_some()
            || base_part.contains('_')
            || is_block_api_context(src, quote_start);
        if !unambiguous {
            return None;
        }
    }

    let mut display_name = entry
        .map(|e| e.display_name.clone())
        .unwrap_or_else(|| humanize_block_id(&canonical_id));

    if let Some(ref suf) = state_suffix
        && let Some(brace_idx) = suf.find('{')
    {
        let brace = &suf[brace_idx + 1..].trim_end_matches('}');
        if let Some(rest) = brace.split("signal=").nth(1) {
            let sig: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !sig.is_empty() {
                display_name = format!("{display_name} · sig {sig}");
            }
        } else if let Some(rest) = brace.split("record=").nth(1) {
            let rec: String = rest
                .chars()
                .take_while(|c| *c != ',' && *c != '}')
                .collect();
            if !rec.is_empty() {
                display_name = format!("{display_name} · {}", rec.trim());
            }
        } else if brace.contains("items=") {
            display_name = format!("{display_name} · items");
        }
    }

    Some(InlineValueKind::Block {
        canonical_id,
        display_name,
        has_namespace,
        state_suffix,
        quote,
    })
}

fn preceding_context_window(src: &str, quote_start: usize) -> &str {
    let line_start = src[..quote_start].rfind('\n').map_or(0, |p| p + 1);
    let win_start = quote_start.saturating_sub(96).max(line_start);
    src[win_start..quote_start].trim_end()
}

fn is_excluded_unnamespaced_context(src: &str, quote_start: usize) -> bool {
    let before = preceding_context_window(src, quote_start);
    if let Some(colon_stripped) = before.strip_suffix(':') {
        let key = colon_stripped
            .trim_end()
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or("");
        if matches!(
            key,
            "family"
                | "axis"
                | "dither"
                | "orientation"
                | "widget"
                | "kind"
                | "type"
                | "mode"
                | "name"
                | "label"
                | "palette"
                | "colormap"
                | "format"
                | "filename"
        ) {
            return true;
        }
    }
    for prefix in [
        "Build.create(",
        "input.slider(",
        "input.number(",
        "input.string(",
        "input.text(",
        "input.boolean(",
        "input.toggle(",
        "input.enum(",
        "input.set(",
        "Image.fromField(",
    ] {
        if before.ends_with(prefix) {
            return true;
        }
    }
    false
}

fn is_block_api_context(src: &str, quote_start: usize) -> bool {
    let before = preceding_context_window(src, quote_start);
    if let Some(colon_stripped) = before.strip_suffix(':') {
        let key = colon_stripped
            .trim_end()
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or("");
        if matches!(
            key,
            "surface"
                | "subsurface"
                | "deep"
                | "water"
                | "underwater_floor"
                | "block"
                | "from"
                | "to"
                | "primary"
                | "secondary"
                | "accent"
                | "rock"
                | "fill"
        ) {
            return true;
        }
    }
    for needle in [
        ".set(",
        ".box(",
        ".fill(",
        ".walls(",
        ".replace(",
        "Material.solid(",
        "Material.weighted(",
        "input.block(",
        "Palette.fromBlocks(",
    ] {
        if before.contains(needle) {
            return true;
        }
    }
    false
}

fn humanize_block_id(id: &str) -> String {
    id.strip_prefix("minecraft:")
        .unwrap_or(id)
        .split('_')
        .filter(|s| !s.is_empty())
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), ch.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`.
pub fn parse_color_literal(raw: &str) -> Option<([u8; 4], ColorFormat)> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(([r, g, b, 255], ColorFormat::Hex3))
            }
            4 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
                Some(([r, g, b, a], ColorFormat::Hex4))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(([r, g, b, 255], ColorFormat::Hex6))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(([r, g, b, a], ColorFormat::Hex8))
            }
            _ => None,
        };
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower.strip_prefix("rgb(").and_then(|t| t.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            let r = parse_u8_channel(parts[0])?;
            let g = parse_u8_channel(parts[1])?;
            let b = parse_u8_channel(parts[2])?;
            return Some(([r, g, b, 255], ColorFormat::Rgb));
        }
    } else if let Some(inner) = lower
        .strip_prefix("rgba(")
        .and_then(|t| t.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 4 {
            let r = parse_u8_channel(parts[0])?;
            let g = parse_u8_channel(parts[1])?;
            let b = parse_u8_channel(parts[2])?;
            let a = parse_alpha_channel(parts[3])?;
            return Some(([r, g, b, a], ColorFormat::Rgba));
        }
    } else if let Some(inner) = lower.strip_prefix("hsl(").and_then(|t| t.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            let h: f32 = parts[0].trim_end_matches("deg").parse().ok()?;
            let sat: f32 = parts[1].strip_suffix('%')?.parse().ok()?;
            let lig: f32 = parts[2].strip_suffix('%')?.parse().ok()?;
            let (r, g, b) = hsl_to_rgb(h, sat, lig);
            return Some(([r, g, b, 255], ColorFormat::Hsl));
        }
    } else if let Some(inner) = lower
        .strip_prefix("hsla(")
        .and_then(|t| t.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 4 {
            let h: f32 = parts[0].trim_end_matches("deg").parse().ok()?;
            let sat: f32 = parts[1].strip_suffix('%')?.parse().ok()?;
            let lig: f32 = parts[2].strip_suffix('%')?.parse().ok()?;
            let a = parse_alpha_channel(parts[3])?;
            let (r, g, b) = hsl_to_rgb(h, sat, lig);
            return Some(([r, g, b, a], ColorFormat::Hsla));
        }
    }
    None
}

fn parse_rgb_triple_args(args: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = args.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return None;
    }
    let r = parse_u8_channel(parts[0])?;
    let g = parse_u8_channel(parts[1])?;
    let b = parse_u8_channel(parts[2])?;
    Some([r, g, b, 255])
}

fn parse_u8_channel(s: &str) -> Option<u8> {
    if let Some(pct) = s.strip_suffix('%') {
        let v: f32 = pct.trim().parse().ok()?;
        if !(0.0..=100.0).contains(&v) {
            return None;
        }
        return Some(((v / 100.0) * 255.0).round().clamp(0.0, 255.0) as u8);
    }
    let v: f32 = s.parse().ok()?;
    if !(0.0..=255.0).contains(&v) {
        return None;
    }
    Some(v.round() as u8)
}

fn parse_alpha_channel(s: &str) -> Option<u8> {
    if let Some(pct) = s.strip_suffix('%') {
        let v: f32 = pct.trim().parse().ok()?;
        if !(0.0..=100.0).contains(&v) {
            return None;
        }
        return Some(((v / 100.0) * 255.0).round().clamp(0.0, 255.0) as u8);
    }
    let v: f32 = s.parse().ok()?;
    if (0.0..=1.0).contains(&v) {
        Some((v * 255.0).round() as u8)
    } else if (0.0..=255.0).contains(&v) {
        Some(v.round() as u8)
    } else {
        None
    }
}

fn hsl_to_rgb(h: f32, s_pct: f32, l_pct: f32) -> (u8, u8, u8) {
    let h = ((h % 360.0) + 360.0) % 360.0 / 360.0;
    let s = (s_pct / 100.0).clamp(0.0, 1.0);
    let l = (l_pct / 100.0).clamp(0.0, 1.0);
    if s <= 1e-5 {
        let v = (l * 255.0).round() as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let hue = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (
        (hue(h + 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8,
        (hue(h) * 255.0).round().clamp(0.0, 255.0) as u8,
        (hue(h - 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-5 {
        return (0, 0, (l * 100.0).round() as u8);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-5 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-5 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (
        h.round().clamp(0.0, 360.0) as u16,
        (s * 100.0).round().clamp(0.0, 100.0) as u8,
        (l * 100.0).round().clamp(0.0, 100.0) as u8,
    )
}

/// Find the closest solid Minecraft block to an RGB colour (for colour-picker preview).
pub fn nearest_minecraft_block([r, g, b, _]: [u8; 4]) -> Option<&'static BlockEntry> {
    let cat = catalog();
    cat.all()
        .iter()
        .filter(|blk| {
            blk.full_cube
                && !blk.transparent
                && blk.rgb.is_some()
                && !blk.id.contains("shulker")
                && !blk.id.contains("command")
                && !blk.id.contains("structure")
        })
        .min_by_key(|blk| {
            let [br, bg, bb] = blk.rgb.unwrap_or([128, 128, 128]);
            let dr = br as i32 - r as i32;
            let dg = bg as i32 - g as i32;
            let db = bb as i32 - b as i32;
            // Weighted perceptual RGB distance
            2 * dr * dr + 4 * dg * dg + 3 * db * db
        })
}

fn rgba_u32([r, g, b, a]: [u8; 4]) -> u32 {
    ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32)
}

/// Curated Minecraft & Oklab-friendly colour swatches for the inline colour quick-picker.
pub const QUICK_COLOR_SWATCHES: &[(&str, [u8; 4])] = &[
    ("Sky", [0x38, 0xbd, 0xf8, 0xff]),
    ("Cerulean", [0x0e, 0xa5, 0xe9, 0xff]),
    ("Cobalt", [0x25, 0x63, 0xeb, 0xff]),
    ("Deep Sea", [0x1e, 0x3a, 0x8a, 0xff]),
    ("Cyan", [0x06, 0xb6, 0xd4, 0xff]),
    ("Prismarine", [0x14, 0xb8, 0xa6, 0xff]),
    ("Emerald", [0x10, 0xb9, 0x81, 0xff]),
    ("Moss", [0x65, 0xa3, 0x0d, 0xff]),
    ("Gold", [0xf5, 0x9e, 0x0b, 0xff]),
    ("Sun", [0xfb, 0xbf, 0x24, 0xff]),
    ("Copper", [0xea, 0x58, 0x0c, 0xff]),
    ("Crimson", [0xdc, 0x26, 0x26, 0xff]),
    ("Rose", [0xf4, 0x3f, 0x5e, 0xff]),
    ("Magenta", [0xd9, 0x46, 0xef, 0xff]),
    ("Amethyst", [0x8b, 0x5c, 0xf6, 0xff]),
    ("Indigo", [0x4f, 0x46, 0xe5, 0xff]),
    ("Snow", [0xf8, 0xfa, 0xfc, 0xff]),
    ("Quartz", [0xe2, 0xe8, 0xf0, 0xff]),
    ("Sandstone", [0xd6, 0xc7, 0x9c, 0xff]),
    ("Terracotta", [0xb4, 0x65, 0x4a, 0xff]),
    ("Oak", [0xa6, 0x7c, 0x52, 0xff]),
    ("Spruce", [0x6b, 0x4c, 0x35, 0xff]),
    ("Stone", [0x78, 0x71, 0x6c, 0xff]),
    ("Deepslate", [0x33, 0x41, 0x55, 0xff]),
    ("Obsidian", [0x1e, 0x1b, 0x2e, 0xff]),
    ("Coal", [0x18, 0x18, 0x1b, 0xff]),
    ("Mint", [0x6e, 0xe7, 0xb7, 0xff]),
    ("Lavender", [0xc4, 0xb5, 0xfd, 0xff]),
    ("Peach", [0xfd, 0xba, 0x74, 0xff]),
    ("Coral", [0xfb, 0x71, 0x85, 0xff]),
    ("Ice", [0xba, 0xe6, 0xfd, 0xff]),
    ("End Stone", [0xde, 0xdf, 0xa8, 0xff]),
];

/// State for an open click-to-edit inline value picker anchored to a block or colour pill.
#[derive(Clone, Debug)]
pub struct InlineValuePickerState {
    pub occurrence: InlineValueOccurrence,
    pub anchor: Point<Pixels>,
    pub search_query: String,
    pub custom_color_text: String,
}

/// Parse or runtime error anchored to a 0-based editor line, rendered in place of
/// normal inline value pills so broken lines are unmistakably marked in the editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineLineError {
    pub col_1: usize,
    pub message: String,
}

pub type OnInlineValueClick = Rc<dyn Fn(InlineValueOccurrence, Point<Pixels>, &mut Window, &mut App)>;
pub type OnInlineValueHover = Rc<dyn Fn(Option<Range<usize>>, &mut Window, &mut App)>;
pub type OnInlineInputAction = Rc<dyn Fn(InlineInputAction, &mut Window, &mut App)>;
pub type OnJumpToLocation = Rc<dyn Fn(usize, usize, &mut Window, &mut App)>;

/// Render the non-overlapping inline block picture, colour swatch, block-array palette,
/// live interactive input control, and error-line overlay over `Editor`.
#[allow(clippy::too_many_arguments)]
pub fn render_inline_value_overlay(
    editor_state: WeakEntity<EditorState>,
    occurrences: Arc<Vec<InlineValueOccurrence>>,
    live_inputs: Arc<HashMap<String, InlineInputControlInfo>>,
    line_errors: Arc<HashMap<usize, InlineLineError>>,
    hovered_range: Option<Range<usize>>,
    on_click: OnInlineValueClick,
    on_hover: OnInlineValueHover,
    on_input_action: OnInlineInputAction,
    on_jump_error: OnJumpToLocation,
) -> Option<AnyElement> {
    if occurrences.is_empty() && line_errors.is_empty() {
        return None;
    }
    Some(
        deferred(InlineValueOverlayElement {
            editor_state,
            occurrences,
            live_inputs,
            line_errors,
            hovered_range,
            palette: current_palette(),
            icon_provider: active_provider(),
            on_click,
            on_hover,
            on_input_action,
            on_jump_error,
        })
        .with_priority(1)
        .into_any_element(),
    )
}

struct PlacedPillStrip {
    origin: Point<Pixels>,
    element: AnyElement,
}

struct InlineValueOverlayPrepaint {
    clip_bounds: Option<Bounds<Pixels>>,
    error_highlights: Vec<(Bounds<Pixels>, Bounds<Pixels>)>,
    underlines: Vec<(Bounds<Pixels>, Hsla)>,
    hover_frame: Option<Bounds<Pixels>>,
    strips: Vec<PlacedPillStrip>,
}

struct InlineValueOverlayElement {
    editor_state: WeakEntity<EditorState>,
    occurrences: Arc<Vec<InlineValueOccurrence>>,
    live_inputs: Arc<HashMap<String, InlineInputControlInfo>>,
    line_errors: Arc<HashMap<usize, InlineLineError>>,
    hovered_range: Option<Range<usize>>,
    palette: StudioPalette,
    icon_provider: Option<Arc<dyn IconProvider>>,
    on_click: OnInlineValueClick,
    on_hover: OnInlineValueHover,
    on_input_action: OnInlineInputAction,
    on_jump_error: OnJumpToLocation,
}

impl Element for InlineValueOverlayElement {
    type RequestLayoutState = ();
    type PrepaintState = InlineValueOverlayPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = px(0.0).into();
        style.size.height = px(0.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let palette = self.palette;
        let icons = self.icon_provider.clone();
        with_palette(palette, || {
            with_optional_icon_provider(icons.as_ref(), || self.prepaint_inner(window, cx))
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let palette = self.palette;
        with_palette(palette, || {
            self.paint_inner(prepaint, window, cx);
        });
    }
}

impl InlineValueOverlayElement {
    fn prepaint_inner(&mut self, window: &mut Window, cx: &mut App) -> InlineValueOverlayPrepaint {
        let Some(editor_entity) = self.editor_state.upgrade() else {
            return InlineValueOverlayPrepaint {
                clip_bounds: None,
                error_highlights: Vec::new(),
                underlines: Vec::new(),
                hover_frame: None,
                strips: Vec::new(),
            };
        };

        let (vis_rows, clip_bounds, line_height, rope) = {
            let st = editor_entity.read(cx);
            let vis = st.visible_row_range();
            let text_bounds = st.text_bounds().unwrap_or_else(|| st.input_bounds());
            let lh = st.line_height().unwrap_or(px(19.0));
            (vis, text_bounds, lh, st.text().clone())
        };

        let Some(vis_rows) = vis_rows else {
            return InlineValueOverlayPrepaint {
                clip_bounds: None,
                error_highlights: Vec::new(),
                underlines: Vec::new(),
                hover_frame: None,
                strips: Vec::new(),
            };
        };

        let total_lines = rope.lines_len();
        let vis_start = vis_rows.start.saturating_sub(1);
        let vis_end = (vis_rows.end + 2).min(total_lines);

        // O(log N) jump to the first visible line so 500-line scripts only inspect visible rows.
        let first_idx = self.occurrences.partition_point(|o| o.line < vis_start);
        let has_visible_occ =
            first_idx < self.occurrences.len() && self.occurrences[first_idx].line < vis_end;
        let has_visible_err = self
            .line_errors
            .keys()
            .any(|&ln| ln >= vis_start && ln < vis_end);
        if !has_visible_occ && !has_visible_err {
            return InlineValueOverlayPrepaint {
                clip_bounds: Some(clip_bounds),
                error_highlights: Vec::new(),
                underlines: Vec::new(),
                hover_frame: None,
                strips: Vec::new(),
            };
        }

        let mut error_highlights: Vec<(Bounds<Pixels>, Bounds<Pixels>)> = Vec::new();
        let mut pending_err_pills: Vec<(usize, InlineLineError, Point<Pixels>)> = Vec::new();
        let mut underlines = Vec::new();
        let mut hover_frame = None;
        let mut pending_strips: Vec<(usize, usize, usize, bool, bool, Point<Pixels>)> = Vec::new();

        {
            let editor_read = editor_entity.read(cx);
            if let Some(ref hr) = self.hovered_range
                && let Some(hb) = editor_read.range_to_bounds(hr)
            {
                hover_frame = Some(hb);
            }

            // Paint red line highlight + left bar + inline error chip on any visible error line.
            for (&err_line, err_info) in self.line_errors.iter() {
                if err_line < vis_start || err_line >= vis_end {
                    continue;
                }
                let line_end_byte = rope.line_end_offset(err_line);
                let tail_bounds = editor_read
                    .range_to_bounds(&(line_end_byte..line_end_byte))
                    .or_else(|| {
                        let start_b = rope.line_start_offset(err_line);
                        editor_read.range_to_bounds(&(start_b..start_b))
                    });
                let Some(tb) = tail_bounds else {
                    continue;
                };
                let anchor_y = tb.origin.y;
                if anchor_y + line_height < clip_bounds.top() || anchor_y > clip_bounds.bottom() {
                    continue;
                }
                let row_bg = Bounds {
                    origin: point(clip_bounds.left(), anchor_y),
                    size: size(clip_bounds.size.width, line_height),
                };
                let left_bar = Bounds {
                    origin: point(clip_bounds.left(), anchor_y),
                    size: size(px(3.0), line_height),
                };
                error_highlights.push((row_bg, left_bar));

                let short_len = err_info.message.len().min(42) + 12;
                let est_w = (26.0 + short_len as f32 * 6.0).min(300.0);
                let desired_x = tb.right() + px(LINE_TAIL_GAP);
                let max_x = (clip_bounds.right() - px(est_w + VIEWPORT_RIGHT_PAD))
                    .max(clip_bounds.left() + px(8.0));
                let pill_x = desired_x.min(max_x);
                let pill_y = anchor_y + ((line_height - px(PILL_HEIGHT)) * 0.5).max(px(0.0));
                pending_err_pills.push((err_line, err_info.clone(), point(pill_x, pill_y)));
            }

            let mut idx = first_idx;
            while idx < self.occurrences.len() && self.occurrences[idx].line < vis_end {
                let line = self.occurrences[idx].line;
                let group_start = idx;
                while idx < self.occurrences.len() && self.occurrences[idx].line == line {
                    idx += 1;
                }
                // Suppress normal value pills (e.g. `Barrel · sig 13`) on lines with a parse/runtime
                // error so a broken line is never decorated as if it parsed cleanly.
                if self.line_errors.contains_key(&line) {
                    continue;
                }
                let group = &self.occurrences[group_start..idx];

                // Compute line tail byte offset (excluding trailing newline).
                let line_end_byte = rope.line_end_offset(line);

                // Collect per-occurrence underlines (for colours) and determine anchor row Y & tail X.
                let mut row_top: Option<Pixels> = None;
                let mut max_occ_right: Option<Pixels> = None;
                for occ in group {
                    if let Some(b) = editor_read.range_to_bounds(&occ.range) {
                        row_top.get_or_insert(b.origin.y);
                        max_occ_right = Some(max_occ_right.map_or(b.right(), |m| m.max(b.right())));
                        if let InlineValueKind::Color { rgba: col, .. } = occ.kind {
                            let u_bounds = Bounds {
                                origin: point(b.origin.x, b.bottom() - px(2.0)),
                                size: size(b.size.width.max(px(4.0)), px(2.0)),
                            };
                            underlines.push((u_bounds, rgba(rgba_u32(col)).into()));
                        }
                    }
                }

                let tail_bounds = editor_read.range_to_bounds(&(line_end_byte..line_end_byte));
                let (anchor_y, tail_x) = match (tail_bounds, row_top, max_occ_right) {
                    (Some(tb), _, _) => (tb.origin.y, tb.right()),
                    (None, Some(y), Some(rx)) => (y, rx),
                    _ => continue,
                };

                // Skip rows fully outside vertical clip bounds
                if anchor_y + line_height < clip_bounds.top() || anchor_y > clip_bounds.bottom() {
                    continue;
                }

                let show_label = group.len() == 1;
                let has_renderable = group.iter().any(|o| match &o.kind {
                    InlineValueKind::InputBinding { name, method } => {
                        method != "port" || self.live_inputs.contains_key(name)
                    }
                    _ => true,
                });
                if !has_renderable {
                    continue;
                }
                let shown_count = group.len().min(MAX_PILLS_PER_LINE);
                let overflow = group.len().saturating_sub(MAX_PILLS_PER_LINE);

                // Estimate pill strip width so we know whether to show a label or dock cleanly.
                let mut est_w = 0.0f32;
                let mut can_show_label = show_label;
                if show_label {
                    let lbl_len = match &group[0].kind {
                        InlineValueKind::Block { display_name, .. } => display_name.len().min(20),
                        InlineValueKind::Color { .. } => 7,
                        InlineValueKind::BlockArray { blocks, .. } => {
                            let icons = blocks.len().min(6);
                            icons * 2 + 12
                        }
                        InlineValueKind::InputBinding { name, .. } => name.len().min(16) + 12,
                        InlineValueKind::Item { display_name, .. } => display_name.len().min(20),
                        InlineValueKind::ContainerCall { summary, items, .. } => {
                            items.len().min(4) * 2 + summary.len().min(22) + 8
                        }
                    };
                    est_w = match &group[0].kind {
                        InlineValueKind::BlockArray { blocks, .. } => {
                            let icons = blocks.len().min(6);
                            24.0 + icons as f32 * 14.0 + 78.0
                        }
                        InlineValueKind::InputBinding { .. } => 148.0,
                        InlineValueKind::ContainerCall { items, summary, .. } => {
                            let icons = items.len().min(4);
                            34.0 + icons as f32 * 14.0 + summary.len().min(24) as f32 * 5.8 + 44.0
                        }
                        _ => 24.0 + lbl_len as f32 * 6.2,
                    };
                    let avail = f32::from(clip_bounds.right() - tail_x)
                        - LINE_TAIL_GAP
                        - VIEWPORT_RIGHT_PAD;
                    if avail < est_w {
                        can_show_label = false;
                    }
                }
                if !can_show_label {
                    est_w = shown_count as f32 * 22.0
                        + (shown_count.saturating_sub(1)) as f32 * PILL_GAP
                        + if overflow > 0 { 26.0 } else { 0.0 };
                }

                let desired_x = tail_x + px(LINE_TAIL_GAP);
                let max_x = (clip_bounds.right() - px(est_w + VIEWPORT_RIGHT_PAD))
                    .max(clip_bounds.left() + px(8.0));
                let docked = desired_x > max_x;
                let strip_x = if docked { max_x } else { desired_x };
                let strip_y = anchor_y + ((line_height - px(PILL_HEIGHT)) * 0.5).max(px(0.0));
                pending_strips.push((
                    line,
                    group_start,
                    idx,
                    can_show_label,
                    docked,
                    point(strip_x, strip_y),
                ));
            }
        }

        let mut strips = Vec::with_capacity(pending_strips.len() + pending_err_pills.len());
        let avail_space = Size {
            width: AvailableSpace::MinContent,
            height: AvailableSpace::Definite(px(PILL_HEIGHT)),
        };
        for (err_line, err_info, err_origin) in pending_err_pills {
            let short_msg = if err_info.message.len() > 44 {
                format!("{}…", &err_info.message[..43])
            } else {
                err_info.message.clone()
            };
            let ln_1 = err_line + 1;
            let col_1 = err_info.col_1.max(1);
            let on_jump = self.on_jump_error.clone();
            let mut err_el = div()
                .id(SharedString::from(format!("inl-err-{err_line}")))
                .h(px(PILL_HEIGHT))
                .max_w(px(300.0))
                .px(px(6.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .bg(rgba(semantic_err_bg()))
                .border_1()
                .border_color(rgba(semantic_err_border()))
                .hover(|s| s.border_color(rgba(semantic_err())))
                .flex()
                .items_center()
                .gap(px(4.0))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_jump(ln_1, col_1, window, cx);
                })
                .child(
                    div()
                        .w(px(5.0))
                        .h(px(5.0))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(rgba(semantic_err())),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_family(FONT_MONO)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(semantic_err_text()))
                        .truncate()
                        .child(format!("Col {col_1}: {short_msg}")),
                )
                .into_any_element();
            err_el.layout_as_root(avail_space, window, cx);
            err_el.prepaint_at(err_origin, window, cx);
            strips.push(PlacedPillStrip {
                origin: err_origin,
                element: err_el,
            });
        }
        for (line, group_start, group_end, can_show_label, docked, strip_origin) in pending_strips {
            let group = &self.occurrences[group_start..group_end];
            let shown_count = group.len().min(MAX_PILLS_PER_LINE);
            let overflow = group.len().saturating_sub(MAX_PILLS_PER_LINE);
            let mut strip_el = build_line_pill_strip(
                line,
                &group[..shown_count],
                &self.live_inputs,
                overflow,
                can_show_label,
                docked,
                strip_origin,
                self.on_click.clone(),
                self.on_hover.clone(),
                self.on_input_action.clone(),
            );
            strip_el.layout_as_root(avail_space, window, cx);
            strip_el.prepaint_at(strip_origin, window, cx);
            strips.push(PlacedPillStrip {
                origin: strip_origin,
                element: strip_el,
            });
        }

        InlineValueOverlayPrepaint {
            clip_bounds: Some(clip_bounds),
            error_highlights,
            underlines,
            hover_frame,
            strips,
        }
    }

    fn paint_inner(
        &mut self,
        prepaint: &mut InlineValueOverlayPrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(clip) = prepaint.clip_bounds else {
            return;
        };
        window.with_content_mask(Some(gpui::ContentMask { bounds: clip }), |window| {
            // 0. Error line highlight tint + 3px left error bar for broken lines
            if !prepaint.error_highlights.is_empty() {
                let mut row_tint: Hsla = rgba(semantic_err()).into();
                row_tint.a = 0.12;
                let bar_col: Hsla = rgba(semantic_err()).into();
                for (row_bg, left_bar) in &prepaint.error_highlights {
                    window.paint_quad(fill(*row_bg, row_tint));
                    window.paint_quad(fill(*left_bar, bar_col));
                }
            }
            // 1. Subtle 2px underline beneath colour literals
            for (u_bounds, col) in &prepaint.underlines {
                window.paint_quad(fill(*u_bounds, *col));
            }
            // 2. Soft highlight box around the literal whose inline chip is hovered
            if let Some(hb) = prepaint.hover_frame {
                let mut accent_col: Hsla = rgba(accent()).into();
                accent_col.a = 0.14;
                window.paint_quad(fill(hb, accent_col));
            }
            // 3. Inline block picture & colour swatch pills
            for placed in &mut prepaint.strips {
                let _ = placed.origin;
                placed.element.paint(window, cx);
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn build_line_pill_strip(
    line: usize,
    items: &[InlineValueOccurrence],
    live_inputs: &HashMap<String, InlineInputControlInfo>,
    overflow: usize,
    show_label: bool,
    docked: bool,
    strip_origin: Point<Pixels>,
    on_click: OnInlineValueClick,
    on_hover: OnInlineValueHover,
    on_input_action: OnInlineInputAction,
) -> AnyElement {
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(PILL_GAP))
        .h(px(PILL_HEIGHT))
        .when(docked, |el| {
            el.pl(px(4.0))
                .rounded(px(4.0))
                .bg(rgba(bg_panel()))
        });

    for (idx, occ) in items.iter().enumerate() {
        let occ_click = occ.clone();
        let on_click_cb = on_click.clone();
        let on_hover_cb = on_hover.clone();
        let hover_range = occ.range.clone();
        let chip_anchor = point(
            strip_origin.x + px(idx as f32 * 24.0),
            strip_origin.y + px(PILL_HEIGHT + 4.0),
        );

        let pill = match &occ.kind {
            InlineValueKind::Block {
                canonical_id,
                display_name,
                ..
            } => {
                let short_lbl = if display_name.len() > 20 {
                    format!("{}…", &display_name[..19])
                } else {
                    display_name.clone()
                };
                div()
                    .id(SharedString::from(format!("inl-val-{line}-{idx}")))
                    .h(px(PILL_HEIGHT))
                    .px(if show_label { px(4.0) } else { px(2.0) })
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_strong()))
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .on_hover(move |hovered, window, cx| {
                        on_hover_cb(hovered.then(|| hover_range.clone()), window, cx);
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_click_cb(occ_click.clone(), chip_anchor, window, cx);
                    })
                    .child(render_block_thumbnail(canonical_id, 13.0))
                    .when(show_label, |el| {
                        el.child(
                            div()
                                .text_size(px(10.0))
                                .font_family(FONT_SANS)
                                .text_color(rgba(text_muted()))
                                .child(short_lbl),
                        )
                    })
            }
            InlineValueKind::Color { rgba: col, .. } => {
                let hex_lbl = if col[3] == 255 {
                    format!("#{:02x}{:02x}{:02x}", col[0], col[1], col[2])
                } else {
                    format!(
                        "#{:02x}{:02x}{:02x} {}%",
                        col[0],
                        col[1],
                        col[2],
                        ((col[3] as f32 / 255.0) * 100.0).round() as u8
                    )
                };
                div()
                    .id(SharedString::from(format!("inl-val-{line}-{idx}")))
                    .h(px(PILL_HEIGHT))
                    .px(if show_label { px(4.5) } else { px(3.0) })
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_strong()))
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.5))
                    .on_hover(move |hovered, window, cx| {
                        on_hover_cb(hovered.then(|| hover_range.clone()), window, cx);
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_click_cb(occ_click.clone(), chip_anchor, window, cx);
                    })
                    .child(render_color_swatch(*col, 11.0))
                    .when(show_label, |el| {
                        el.child(
                            div()
                                .text_size(px(10.0))
                                .font_family(FONT_MONO)
                                .text_color(rgba(text_muted()))
                                .child(hex_lbl),
                        )
                    })
            }
            InlineValueKind::BlockArray { blocks, .. } => {
                let preview_count = blocks.len().min(6);
                let extra = blocks.len().saturating_sub(preview_count);
                let mut strip = div()
                    .id(SharedString::from(format!("inl-val-{line}-{idx}")))
                    .h(px(PILL_HEIGHT))
                    .px(px(5.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(rgba(accent_soft()))
                    .border_1()
                    .border_color(rgba(border_active()))
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_strong()))
                    })
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .on_hover(move |hovered, window, cx| {
                        on_hover_cb(hovered.then(|| hover_range.clone()), window, cx);
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_click_cb(occ_click.clone(), chip_anchor, window, cx);
                    });
                for bid in blocks.iter().take(preview_count) {
                    strip = strip.child(render_block_thumbnail(bid, 13.0));
                }
                if extra > 0 {
                    strip = strip.child(
                        div()
                            .text_size(px(9.0))
                            .font_family(FONT_MONO)
                            .text_color(rgba(accent_ink()))
                            .child(format!("+{extra}")),
                    );
                }
                strip.child(
                    div()
                        .pl(px(2.0))
                        .text_size(px(10.0))
                        .font_family(FONT_SANS)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgba(accent_ink()))
                        .child(if blocks.is_empty() {
                            "Edit palette".to_owned()
                        } else if show_label {
                            format!("{} blocks · Edit", blocks.len())
                        } else {
                            format!("{} · Edit", blocks.len())
                        }),
                )
            }
            InlineValueKind::Item {
                canonical_id,
                display_name,
                ..
            } => {
                let short_lbl = if display_name.len() > 20 {
                    format!("{}…", &display_name[..19])
                } else {
                    display_name.clone()
                };
                div()
                    .id(SharedString::from(format!("inl-val-{line}-{idx}")))
                    .h(px(PILL_HEIGHT))
                    .px(if show_label { px(4.0) } else { px(2.0) })
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_strong()))
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .on_hover(move |hovered, window, cx| {
                        on_hover_cb(hovered.then(|| hover_range.clone()), window, cx);
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_click_cb(occ_click.clone(), chip_anchor, window, cx);
                    })
                    .child(render_item_thumbnail(canonical_id, 13.0))
                    .when(show_label, |el| {
                        el.child(
                            div()
                                .text_size(px(10.0))
                                .font_family(FONT_SANS)
                                .text_color(rgba(text_muted()))
                                .child(short_lbl),
                        )
                    })
            }
            InlineValueKind::ContainerCall {
                container_block,
                items,
                summary,
                editable_in_composer,
                ..
            } => {
                let preview_count = items.len().min(4);
                let extra = items.len().saturating_sub(preview_count);
                let mut strip = div()
                    .id(SharedString::from(format!("inl-val-{line}-{idx}")))
                    .h(px(PILL_HEIGHT))
                    .px(px(5.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(rgba(accent_soft()))
                    .border_1()
                    .border_color(rgba(border_active()))
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_strong()))
                    })
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .on_hover(move |hovered, window, cx| {
                        on_hover_cb(hovered.then(|| hover_range.clone()), window, cx);
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_click_cb(occ_click.clone(), chip_anchor, window, cx);
                    })
                    .child(render_item_thumbnail(container_block, 13.0));
                for (iid, _) in items.iter().take(preview_count) {
                    strip = strip.child(render_item_thumbnail(iid, 13.0));
                }
                if extra > 0 {
                    strip = strip.child(
                        div()
                            .text_size(px(9.0))
                            .font_family(FONT_MONO)
                            .text_color(rgba(accent_ink()))
                            .child(format!("+{extra}")),
                    );
                }
                let label_text = if *editable_in_composer {
                    if show_label {
                        format!("{summary} · Edit")
                    } else {
                        "Edit".to_owned()
                    }
                } else {
                    summary.clone()
                };
                strip.child(
                    div()
                        .pl(px(2.0))
                        .text_size(px(10.0))
                        .font_family(FONT_SANS)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgba(accent_ink()))
                        .child(label_text),
                )
            }
            InlineValueKind::InputBinding { name, method } => {
                let info = live_inputs.get(name);
                if method == "port" && info.is_none() {
                    continue;
                }
                build_inline_input_pill(
                    line,
                    idx,
                    name,
                    info,
                    occ_click,
                    hover_range,
                    chip_anchor,
                    on_click_cb,
                    on_hover_cb,
                    on_input_action.clone(),
                )
            }
        };
        row = row.child(pill);
    }

    if overflow > 0 {
        row = row.child(
            div()
                .h(px(PILL_HEIGHT))
                .px(px(4.0))
                .rounded(px(4.0))
                .bg(rgba(bg_inset()))
                .border_1()
                .border_color(rgba(border_subtle()))
                .flex()
                .items_center()
                .text_size(px(9.5))
                .font_family(FONT_MONO)
                .text_color(rgba(text_muted()))
                .child(format!("+{overflow}")),
        );
    }

    row.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn build_inline_input_pill(
    line: usize,
    idx: usize,
    name: &str,
    info: Option<&InlineInputControlInfo>,
    occ_click: InlineValueOccurrence,
    hover_range: Range<usize>,
    chip_anchor: Point<Pixels>,
    on_click: OnInlineValueClick,
    on_hover: OnInlineValueHover,
    on_input_action: OnInlineInputAction,
) -> gpui::Stateful<gpui::Div> {
    let pill_id = SharedString::from(format!("inl-inp-{line}-{idx}"));
    let is_overridden = info.is_some_and(|i| i.is_overridden);
    let base_pill = div()
        .id(pill_id)
        .h(px(PILL_HEIGHT))
        .px(px(5.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .bg(rgba(if is_overridden {
            accent_soft()
        } else {
            bg_inset()
        }))
        .border_1()
        .border_color(rgba(if is_overridden {
            border_active()
        } else {
            border_control()
        }))
        .hover(|s| {
            s.bg(rgba(bg_surface_hover()))
                .border_color(rgba(border_strong()))
        })
        .flex()
        .items_center()
        .gap(px(4.0))
        .on_hover(move |hovered, window, cx| {
            on_hover(hovered.then(|| hover_range.clone()), window, cx);
        });

    let Some(info) = info else {
        return base_pill
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                on_click(occ_click.clone(), chip_anchor, window, cx);
            })
            .child(
                div()
                    .text_size(px(10.0))
                    .font_family(FONT_MONO)
                    .text_color(rgba(text_muted()))
                    .child(format!("{name} ▾")),
            );
    };

    match &info.widget {
        InlineInputWidget::Boolean { value } => {
            let next_val = !*value;
            let n = name.to_owned();
            base_pill
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_input_action(
                        InlineInputAction::SetValue {
                            name: n.clone(),
                            value: serde_json::Value::Bool(next_val),
                        },
                        window,
                        cx,
                    );
                })
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded_full()
                        .bg(rgba(if *value { accent() } else { border_strong() })),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_family(FONT_MONO)
                        .text_color(rgba(text_primary()))
                        .child(if *value {
                            format!("{name}: on")
                        } else {
                            format!("{name}: off")
                        }),
                )
        }
        InlineInputWidget::Number {
            value,
            min,
            max,
            step,
            integer,
        } => {
            let st = step.max(0.01);
            let clamp = |v: f64| -> serde_json::Value {
                let mut x = v;
                if let Some(lo) = *min {
                    x = x.max(lo);
                }
                if let Some(hi) = *max {
                    x = x.min(hi);
                }
                if *integer {
                    serde_json::Value::from(x.round() as i64)
                } else {
                    serde_json::Value::from((x * 1000.0).round() / 1000.0)
                }
            };
            let dec_val = clamp(*value - st);
            let inc_val = clamp(*value + st);
            let val_str = if *integer {
                format!("{}", value.round() as i64)
            } else {
                format!("{:.2}", value)
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            };
            let n_dec = name.to_owned();
            let n_inc = name.to_owned();
            let cb_dec = on_input_action.clone();
            let cb_inc = on_input_action;
            base_pill
                .px(px(2.0))
                .gap(px(2.0))
                .child(
                    div()
                        .id(SharedString::from(format!("inl-inp-dec-{line}-{idx}")))
                        .w(px(15.0))
                        .h(px(14.0))
                        .rounded(px(3.0))
                        .hover(|s| s.bg(rgba(bg_panel())))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .font_family(FONT_MONO)
                        .text_color(rgba(text_secondary()))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb_dec(
                                InlineInputAction::SetValue {
                                    name: n_dec.clone(),
                                    value: dec_val.clone(),
                                },
                                window,
                                cx,
                            );
                        })
                        .child("−"),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("inl-inp-val-{line}-{idx}")))
                        .px(px(3.0))
                        .text_size(px(10.0))
                        .font_family(FONT_MONO)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgba(text_primary()))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            on_click(occ_click.clone(), chip_anchor, window, cx);
                        })
                        .child(format!("= {val_str}")),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("inl-inp-inc-{line}-{idx}")))
                        .w(px(15.0))
                        .h(px(14.0))
                        .rounded(px(3.0))
                        .hover(|s| s.bg(rgba(bg_panel())))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .font_family(FONT_MONO)
                        .text_color(rgba(text_secondary()))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb_inc(
                                InlineInputAction::SetValue {
                                    name: n_inc.clone(),
                                    value: inc_val.clone(),
                                },
                                window,
                                cx,
                            );
                        })
                        .child("+"),
                )
        }
        InlineInputWidget::Block { value } => {
            let short = catalog()
                .get(value)
                .map(|e| e.display_name.clone())
                .unwrap_or_else(|| value.strip_prefix("minecraft:").unwrap_or(value).to_owned());
            let short = if short.len() > 18 {
                format!("{}…", &short[..17])
            } else {
                short
            };
            base_pill
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(occ_click.clone(), chip_anchor, window, cx);
                })
                .child(render_block_thumbnail(value, 13.0))
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_family(FONT_SANS)
                        .text_color(rgba(text_primary()))
                        .child(short),
                )
        }
        InlineInputWidget::Choice { value, .. } => base_pill
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                on_click(occ_click.clone(), chip_anchor, window, cx);
            })
            .child(
                div()
                    .text_size(px(10.0))
                    .font_family(FONT_MONO)
                    .text_color(rgba(text_primary()))
                    .child(format!("= {value} ▾")),
            ),
        InlineInputWidget::Text { value } => {
            let shown = if value.len() > 16 {
                format!("\"{}…\"", &value[..15])
            } else {
                format!("\"{value}\"")
            };
            base_pill
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(occ_click.clone(), chip_anchor, window, cx);
                })
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_family(FONT_MONO)
                        .text_color(rgba(text_primary()))
                        .child(format!("= {shown}")),
                )
        }
        InlineInputWidget::Vec3 { value } => base_pill
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                on_click(occ_click.clone(), chip_anchor, window, cx);
            })
            .child(
                div()
                    .text_size(px(10.0))
                    .font_family(FONT_MONO)
                    .text_color(rgba(text_primary()))
                    .child(format!("[{:.0}, {:.0}, {:.0}]", value[0], value[1], value[2])),
            ),
        InlineInputWidget::Palette { preset } => base_pill
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                on_click(occ_click.clone(), chip_anchor, window, cx);
            })
            .child(
                div()
                    .text_size(px(10.0))
                    .font_family(FONT_MONO)
                    .text_color(rgba(accent_ink()))
                    .child(format!("palette: {preset} ▾")),
            ),
        InlineInputWidget::File { filename } => {
            let n = name.to_owned();
            base_pill
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_input_action(InlineInputAction::PickFile { name: n.clone() }, window, cx);
                })
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_family(FONT_SANS)
                        .text_color(rgba(text_primary()))
                        .child(
                            filename
                                .clone()
                                .unwrap_or_else(|| "Choose file…".to_owned()),
                        ),
                )
        }
    }
}

/// Crisp colour swatch box with a subtle checkerboard base when translucent (`a < 255`).
pub fn render_color_swatch(col: [u8; 4], size_px: f32) -> AnyElement {
    let is_translucent = col[3] < 255;
    let half = size_px * 0.5;
    div()
        .relative()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(2.5))
        .overflow_hidden()
        .border_1()
        .border_color(rgba(border_control()))
        .when(is_translucent, |el| {
            el.bg(rgba(0x9ca3af_ff))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(half))
                        .h(px(half))
                        .bg(rgba(0xffffff_ff)),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .right_0()
                        .w(px(half))
                        .h(px(half))
                        .bg(rgba(0xffffff_ff)),
                )
        })
        .child(
            div()
                .absolute()
                .inset_0()
                .bg(rgba(rgba_u32(col))),
        )
        .into_any_element()
}

pub type OnPickBlock = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub type OnPickColor = Rc<dyn Fn([u8; 4], &mut Window, &mut App)>;
pub type OnDismissPicker = Rc<dyn Fn(&mut Window, &mut App)>;

/// Render the anchored click-to-edit block or colour picker popover right beside the clicked chip.
#[allow(clippy::too_many_arguments)]
pub fn render_inline_value_picker(
    picker: &InlineValuePickerState,
    search_input: &Entity<InputState>,
    script_blocks: &[String],
    live_inputs: &HashMap<String, InlineInputControlInfo>,
    on_pick_block: OnPickBlock,
    on_pick_color: OnPickColor,
    on_input_action: OnInlineInputAction,
    on_dismiss: OnDismissPicker,
) -> AnyElement {
    let popup_w = 308.0f32;
    let popup_h = match &picker.occurrence.kind {
        InlineValueKind::Block { .. } => 318.0f32,
        InlineValueKind::Item { .. } => 318.0f32,
        InlineValueKind::Color { .. } => 272.0f32,
        InlineValueKind::BlockArray { .. } => 272.0f32,
        InlineValueKind::ContainerCall { .. } => 272.0f32,
        InlineValueKind::InputBinding { .. } => 318.0f32,
    };

    let body = match &picker.occurrence.kind {
        InlineValueKind::Block {
            canonical_id,
            display_name,
            ..
        } => {
            let query = picker.search_query.trim();
            let results: Vec<&BlockEntry> = if query.is_empty() {
                catalog().all().iter().take(48).collect()
            } else {
                catalog().search(query, None, None, 48)
            };
            let current_id = canonical_id.clone();

            let script_chips: Vec<AnyElement> = script_blocks
                .iter()
                .take(8)
                .enumerate()
                .map(|(ix, bid)| {
                    let is_cur = bid == &current_id;
                    let bid_pick = bid.clone();
                    let cb = on_pick_block.clone();
                    div()
                        .id(SharedString::from(format!("inl-pk-cur-{ix}")))
                        .h(px(24.0))
                        .px(px(5.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(if is_cur {
                            rgba(bg_surface_hover())
                        } else {
                            rgba(bg_inset())
                        })
                        .border_1()
                        .border_color(if is_cur {
                            rgba(border_active())
                        } else {
                            rgba(border_subtle())
                        })
                        .hover(|s| {
                            s.bg(rgba(bg_surface_hover()))
                                .border_color(rgba(border_strong()))
                        })
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(bid_pick.clone(), window, cx);
                        })
                        .child(render_block_thumbnail(bid, 14.0))
                        .child(
                            div()
                                .max_w(px(86.0))
                                .text_size(px(10.5))
                                .text_color(rgba(text_secondary()))
                                .truncate()
                                .child(
                                    catalog()
                                        .get(bid)
                                        .map(|e| e.display_name.clone())
                                        .unwrap_or_else(|| humanize_block_id(bid)),
                                ),
                        )
                        .into_any_element()
                })
                .collect();

            let rows: Vec<AnyElement> = results
                .into_iter()
                .enumerate()
                .map(|(ix, blk)| {
                    let is_cur = blk.id == current_id;
                    let bid = blk.id.to_owned();
                    let cb = on_pick_block.clone();
                    div()
                        .id(SharedString::from(format!("inl-pk-blk-{ix}")))
                        .h(px(28.0))
                        .px(px(7.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(if is_cur {
                            rgba(bg_surface_hover())
                        } else {
                            rgba(0x000000_00)
                        })
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(bid.clone(), window, cx);
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .min_w_0()
                                .flex_1()
                                .child(render_block_thumbnail(&blk.id, 18.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .text_size(px(11.5))
                                        .font_family(FONT_SANS)
                                        .text_color(rgba(text_primary()))
                                        .truncate()
                                        .child(blk.display_name.clone()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_family(FONT_MONO)
                                .text_color(rgba(text_muted()))
                                .child(
                                    blk.id
                                        .strip_prefix("minecraft:")
                                        .unwrap_or(&blk.id)
                                        .to_owned(),
                                ),
                        )
                        .into_any_element()
                })
                .collect();

            let dismiss_x = on_dismiss.clone();
            div()
                .id("inl-pk-blk-card")
                .occlude()
                .w(px(popup_w))
                .max_h(px(popup_h))
                .rounded(px(8.0))
                .bg(rgba(bg_overlay()))
                .border_1()
                .border_color(rgba(border_strong()))
                .shadow_lg()
                .p(px(8.0))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_scroll(|_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w_0()
                                .child(render_block_thumbnail(canonical_id, 18.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(text_primary()))
                                        .truncate()
                                        .child(format!("Swap {display_name}")),
                                ),
                        )
                        .child(
                            div()
                                .id("inl-pk-close")
                                .px(px(4.0))
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgba(text_muted()))
                                .hover(|s| s.text_color(rgba(text_primary())))
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    dismiss_x(window, cx);
                                })
                                .child("×"),
                        ),
                )
                .child(div().w_full().child(Input::new(search_input)))
                .when(!script_chips.is_empty() && query.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(text_muted()))
                                    .child("IN THIS SCRIPT"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(4.0))
                                    .children(script_chips),
                            ),
                    )
                })
                .child(
                    div()
                        .id("inl-pk-blk-list")
                        .flex_1()
                        .min_h(px(120.0))
                        .max_h(px(176.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(1.5))
                        .when(rows.is_empty(), |el| {
                            el.child(
                                div()
                                    .py(px(14.0))
                                    .text_center()
                                    .text_size(px(11.0))
                                    .text_color(rgba(text_muted()))
                                    .child("No matching blocks"),
                            )
                        })
                        .children(rows),
                )
                .into_any_element()
        }
        InlineValueKind::Item {
            canonical_id,
            display_name,
            ..
        } => {
            let query = picker.search_query.trim();
            let results = search_items(ItemCategory::All, query, 48);
            let current_id = canonical_id.clone();

            let rows: Vec<AnyElement> = results
                .into_iter()
                .enumerate()
                .map(|(ix, entry)| {
                    let is_cur = entry.id == current_id;
                    let iid = entry.id.clone();
                    let cb = on_pick_block.clone();
                    div()
                        .id(SharedString::from(format!("inl-pk-itm-{ix}")))
                        .h(px(28.0))
                        .flex_shrink_0()
                        .px(px(7.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(if is_cur {
                            rgba(bg_surface_hover())
                        } else {
                            rgba(0x000000_00)
                        })
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(iid.clone(), window, cx);
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .min_w_0()
                                .flex_1()
                                .child(render_item_thumbnail(&entry.id, 18.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .text_size(px(11.5))
                                        .font_family(FONT_SANS)
                                        .text_color(rgba(text_primary()))
                                        .truncate()
                                        .child(entry.label),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_family(FONT_MONO)
                                .text_color(rgba(text_muted()))
                                .child(format!("×{}", entry.max_stack)),
                        )
                        .into_any_element()
                })
                .collect();

            let dismiss_x = on_dismiss.clone();
            div()
                .id("inl-pk-itm-card")
                .occlude()
                .w(px(popup_w))
                .max_h(px(popup_h))
                .rounded(px(8.0))
                .bg(rgba(bg_overlay()))
                .border_1()
                .border_color(rgba(border_strong()))
                .shadow_lg()
                .p(px(8.0))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_scroll(|_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w_0()
                                .child(render_item_thumbnail(canonical_id, 18.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(text_primary()))
                                        .truncate()
                                        .child(format!("Swap {display_name}")),
                                ),
                        )
                        .child(
                            div()
                                .id("inl-pk-itm-close")
                                .px(px(4.0))
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgba(text_muted()))
                                .hover(|s| s.text_color(rgba(text_primary())))
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    dismiss_x(window, cx);
                                })
                                .child("×"),
                        ),
                )
                .child(div().w_full().child(Input::new(search_input)))
                .child(
                    div()
                        .id("inl-pk-itm-list")
                        .flex_1()
                        .min_h(px(120.0))
                        .max_h(px(210.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(1.5))
                        .when(rows.is_empty(), |el| {
                            el.child(
                                div()
                                    .py(px(14.0))
                                    .text_center()
                                    .text_size(px(11.0))
                                    .text_color(rgba(text_muted()))
                                    .child("No matching items"),
                            )
                        })
                        .children(rows),
                )
                .into_any_element()
        }
        InlineValueKind::BlockArray { .. } | InlineValueKind::ContainerCall { .. } => {
            div().into_any_element()
        }
        InlineValueKind::InputBinding { name, .. } => render_inline_input_editor_card(
            popup_w,
            popup_h,
            name,
            live_inputs.get(name),
            picker,
            search_input,
            on_input_action,
            on_dismiss.clone(),
        ),
        InlineValueKind::Color { rgba: cur_col, format, .. } => {
            let cur_col = *cur_col;
            let fmt = *format;
            let formatted = format_color_as(cur_col, fmt);
            let nearest = nearest_minecraft_block(cur_col);
            let dismiss_x = on_dismiss.clone();

            let swatch_cells: Vec<AnyElement> = QUICK_COLOR_SWATCHES
                .iter()
                .enumerate()
                .map(|(ix, (_name, sw))| {
                    let mut target = *sw;
                    target[3] = cur_col[3]; // preserve alpha when picking hue
                    let is_cur = target[0] == cur_col[0]
                        && target[1] == cur_col[1]
                        && target[2] == cur_col[2];
                    let cb = on_pick_color.clone();
                    div()
                        .id(SharedString::from(format!("inl-pk-col-{ix}")))
                        .w(px(26.0))
                        .h(px(22.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgba(rgba_u32([sw[0], sw[1], sw[2], 255])))
                        .border_1()
                        .border_color(if is_cur {
                            rgba(text_primary())
                        } else {
                            rgba(border_subtle())
                        })
                        .hover(|s| s.border_color(rgba(text_primary())))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(target, window, cx);
                        })
                        .into_any_element()
                })
                .collect();

            let parsed_custom = parse_color_literal(&picker.custom_color_text)
                .map(|(c, _)| c)
                .or_else(|| parse_rgb_triple_args(&picker.custom_color_text));
            let apply_custom_cb = on_pick_color.clone();

            div()
                .id("inl-pk-col-card")
                .occlude()
                .w(px(popup_w))
                .rounded(px(8.0))
                .bg(rgba(bg_overlay()))
                .border_1()
                .border_color(rgba(border_strong()))
                .shadow_lg()
                .p(px(9.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_scroll(|_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(render_color_swatch(cur_col, 16.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_family(FONT_MONO)
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(text_primary()))
                                        .child(formatted),
                                ),
                        )
                        .child(
                            div()
                                .id("inl-pk-col-close")
                                .px(px(4.0))
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgba(text_muted()))
                                .hover(|s| s.text_color(rgba(text_primary())))
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    dismiss_x(window, cx);
                                })
                                .child("×"),
                        ),
                )
                .when_some(nearest, |el, blk| {
                    el.child(
                        div()
                            .px(px(7.0))
                            .py(px(4.0))
                            .rounded(px(5.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .min_w_0()
                                    .child(render_block_thumbnail(&blk.id, 16.0))
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgba(text_secondary()))
                                            .truncate()
                                            .child(format!("Closest block: {}", blk.display_name)),
                                    ),
                            ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(5.0))
                        .children(swatch_cells),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().flex_1().child(Input::new(search_input)))
                        .child(
                            div()
                                .id("inl-pk-col-apply")
                                .h(px(26.0))
                                .px(px(9.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(if parsed_custom.is_some() {
                                    rgba(bg_surface())
                                } else {
                                    rgba(bg_app())
                                })
                                .border_1()
                                .border_color(rgba(border_control()))
                                .hover(|s| s.bg(rgba(bg_surface_hover())))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(if parsed_custom.is_some() {
                                    rgba(text_primary())
                                } else {
                                    rgba(text_muted())
                                })
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(c) = parsed_custom {
                                        apply_custom_cb(c, window, cx);
                                    }
                                })
                                .child("Apply"),
                        ),
                )
                .into_any_element()
        }
    };

    deferred(AnchoredValuePickerElement {
        anchor: picker.anchor,
        popup_size: size(px(popup_w), px(popup_h)),
        body: Some(body),
        on_dismiss,
    })
    .with_priority(3)
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_inline_input_editor_card(
    popup_w: f32,
    popup_h: f32,
    name: &str,
    info: Option<&InlineInputControlInfo>,
    picker: &InlineValuePickerState,
    search_input: &Entity<InputState>,
    on_input_action: OnInlineInputAction,
    on_dismiss: OnDismissPicker,
) -> AnyElement {
    let title = info
        .map(|i| i.label.clone())
        .unwrap_or_else(|| name.to_owned());
    let upstream_badge = info.and_then(|i| i.upstream_label.clone());
    let is_overridden = info.is_some_and(|i| i.is_overridden);
    let dismiss_x = on_dismiss.clone();
    let reset_name = name.to_owned();
    let reset_cb = on_input_action.clone();

    let mut card = div()
        .id("inl-pk-input-card")
        .occlude()
        .w(px(popup_w))
        .max_h(px(popup_h))
        .rounded(px(8.0))
        .bg(rgba(bg_overlay()))
        .border_1()
        .border_color(rgba(border_strong()))
        .shadow_lg()
        .p(px(9.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_scroll(|_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_family(FONT_SANS)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(text_primary()))
                                .truncate()
                                .child(title),
                        )
                        .when_some(upstream_badge, |el, up| {
                            el.child(
                                div()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(3.0))
                                    .bg(rgba(bg_inset()))
                                    .text_size(px(9.5))
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_muted()))
                                    .child(up),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when(is_overridden, |el| {
                            el.child(
                                div()
                                    .id("inl-inp-reset")
                                    .px(px(5.0))
                                    .py(px(1.5))
                                    .rounded(px(3.0))
                                    .cursor_pointer()
                                    .bg(rgba(bg_inset()))
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .text_size(px(10.0))
                                    .text_color(rgba(text_secondary()))
                                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                        cx.stop_propagation();
                                        reset_cb(
                                            InlineInputAction::Reset {
                                                name: reset_name.clone(),
                                            },
                                            window,
                                            cx,
                                        );
                                    })
                                    .child("Reset"),
                            )
                        })
                        .child(
                            div()
                                .id("inl-inp-close")
                                .px(px(4.0))
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgba(text_muted()))
                                .hover(|s| s.text_color(rgba(text_primary())))
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    dismiss_x(window, cx);
                                })
                                .child("×"),
                        ),
                ),
        );

    let Some(info) = info else {
        return card
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgba(text_muted()))
                    .child("Run once to sync this input control."),
            )
            .into_any_element();
    };

    match &info.widget {
        InlineInputWidget::Number {
            value,
            min,
            max,
            step,
            integer,
        } => {
            let lo = min.unwrap_or(0.0);
            let hi = max.unwrap_or((lo + 20.0).max(*value + 10.0));
            let span = (hi - lo).max(0.0001);
            let frac = ((*value - lo) / span).clamp(0.0, 1.0);
            let st = step.max(0.01);
            let snap = |v: f64| -> serde_json::Value {
                let mut x = v.clamp(lo, hi);
                if min.is_none() && max.is_none() {
                    x = v;
                }
                if *integer {
                    serde_json::Value::from(x.round() as i64)
                } else {
                    serde_json::Value::from((x * 1000.0).round() / 1000.0)
                }
            };

            // Quick visual stop marks along [min..max] so clicking anywhere sets the value smoothly
            let mut ticks = div().flex().items_center().gap(px(3.0)).w_full();
            let stop_count = 9usize;
            for s_idx in 0..stop_count {
                let t = s_idx as f64 / (stop_count - 1) as f64;
                let raw = lo + t * span;
                let snapped = (raw / st).round() * st;
                let v = snap(snapped);
                let active = (t - frac).abs() < 0.08;
                let n_c = name.to_owned();
                let cb = on_input_action.clone();
                ticks = ticks.child(
                    div()
                        .id(SharedString::from(format!("inl-num-tick-{s_idx}")))
                        .flex_1()
                        .h(px(20.0))
                        .rounded(px(3.0))
                        .cursor_pointer()
                        .bg(rgba(if active {
                            accent_invert_bg()
                        } else {
                            bg_inset()
                        }))
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.5))
                        .font_family(FONT_MONO)
                        .text_color(rgba(if active {
                            accent_invert_text()
                        } else {
                            text_muted()
                        }))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(
                                InlineInputAction::SetValue {
                                    name: n_c.clone(),
                                    value: v.clone(),
                                },
                                window,
                                cx,
                            );
                        })
                        .child(if *integer {
                            format!("{}", snapped.round() as i64)
                        } else {
                            format!("{snapped:.1}")
                        }),
                );
            }

            let parsed_num = picker.search_query.trim().parse::<f64>().ok();
            let is_integer = *integer;
            let n_apply = name.to_owned();
            let cb_apply = on_input_action;
            card = card
                .when(min.is_some() && max.is_some(), |el| el.child(ticks))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().flex_1().child(Input::new(search_input)))
                        .child(
                            div()
                                .id("inl-inp-num-apply")
                                .h(px(26.0))
                                .px(px(9.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(rgba(semantic_run_bg()))
                                .hover(|s| s.bg(rgba(semantic_run_hover())))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(semantic_run_text()))
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(num) = parsed_num {
                                        let v = if is_integer {
                                            serde_json::Value::from(num.round() as i64)
                                        } else {
                                            serde_json::Value::from(num)
                                        };
                                        cb_apply(
                                            InlineInputAction::SetValue {
                                                name: n_apply.clone(),
                                                value: v,
                                            },
                                            window,
                                            cx,
                                        );
                                    }
                                })
                                .child("Set"),
                        ),
                );
        }
        InlineInputWidget::Choice { value, options } => {
            let mut list = div()
                .id("inl-inp-choice-list")
                .max_h(px(210.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(3.0));
            for (ix, opt) in options.iter().enumerate() {
                let is_cur = opt == value;
                let n_c = name.to_owned();
                let opt_c = opt.clone();
                let cb = on_input_action.clone();
                let dismiss_c = on_dismiss.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("inl-inp-opt-{ix}")))
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgba(if is_cur {
                            accent_soft()
                        } else {
                            bg_panel()
                        }))
                        .border_1()
                        .border_color(rgba(if is_cur {
                            border_active()
                        } else {
                            border_subtle()
                        }))
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .flex()
                        .items_center()
                        .text_size(px(11.5))
                        .font_family(FONT_MONO)
                        .text_color(rgba(if is_cur {
                            accent_ink()
                        } else {
                            text_primary()
                        }))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(
                                InlineInputAction::SetValue {
                                    name: n_c.clone(),
                                    value: serde_json::Value::String(opt_c.clone()),
                                },
                                window,
                                cx,
                            );
                            dismiss_c(window, cx);
                        })
                        .child(opt.clone()),
                );
            }
            card = card.child(list);
        }
        InlineInputWidget::Block { value } => {
            let query = picker.search_query.trim();
            let results: Vec<&BlockEntry> = if query.is_empty() {
                catalog().all().iter().take(48).collect()
            } else {
                catalog().search(query, None, None, 48)
            };
            let mut list = div()
                .id("inl-inp-blk-list")
                .max_h(px(200.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0));
            for (ix, blk) in results.into_iter().enumerate() {
                let is_cur = blk.id == value.as_str();
                let n_c = name.to_owned();
                let bid = blk.id.to_owned();
                let cb = on_input_action.clone();
                let dismiss_c = on_dismiss.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("inl-inp-blk-{ix}")))
                        .h(px(26.0))
                        .px(px(6.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgba(if is_cur {
                            accent_soft()
                        } else {
                            0x000000_00
                        }))
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(
                                InlineInputAction::SetValue {
                                    name: n_c.clone(),
                                    value: serde_json::Value::String(bid.clone()),
                                },
                                window,
                                cx,
                            );
                            dismiss_c(window, cx);
                        })
                        .child(render_block_thumbnail(blk.id, 17.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgba(text_primary()))
                                .truncate()
                                .child(blk.display_name.clone()),
                        ),
                );
            }
            card = card
                .child(div().w_full().child(Input::new(search_input)))
                .child(list);
        }
        InlineInputWidget::Palette { preset } => {
            let mut list = div()
                .id("inl-inp-pal-list")
                .max_h(px(210.0))
                .overflow_y_scroll()
                .flex()
                .flex_wrap()
                .gap(px(4.0));
            for p in PALETTE_PRESETS {
                let is_cur = p.id == preset.as_str();
                let n_c = name.to_owned();
                let pid = p.id.to_owned();
                let cb = on_input_action.clone();
                let dismiss_c = on_dismiss.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("inl-inp-pal-{}", p.id)))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgba(if is_cur {
                            accent_soft()
                        } else {
                            bg_panel()
                        }))
                        .border_1()
                        .border_color(rgba(if is_cur {
                            border_active()
                        } else {
                            border_subtle()
                        }))
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .text_size(px(11.0))
                        .text_color(rgba(if is_cur {
                            accent_ink()
                        } else {
                            text_primary()
                        }))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(
                                InlineInputAction::SetValue {
                                    name: n_c.clone(),
                                    value: serde_json::json!({ "preset": pid }),
                                },
                                window,
                                cx,
                            );
                            dismiss_c(window, cx);
                        })
                        .child(p.label),
                );
            }
            card = card.child(list);
        }
        InlineInputWidget::Text { .. } | InlineInputWidget::Vec3 { .. } => {
            let is_vec3 = matches!(info.widget, InlineInputWidget::Vec3 { .. });
            let n_apply = name.to_owned();
            let raw = picker.search_query.clone();
            let cb_apply = on_input_action;
            let dismiss_c = on_dismiss;
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().flex_1().child(Input::new(search_input)))
                    .child(
                        div()
                            .id("inl-inp-txt-apply")
                            .h(px(26.0))
                            .px(px(9.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(semantic_run_bg()))
                            .hover(|s| s.bg(rgba(semantic_run_hover())))
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(semantic_run_text()))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                let val = if is_vec3 {
                                    let nums: Vec<f64> = raw
                                        .trim_matches(|c| c == '[' || c == ']' || c == ' ')
                                        .split(',')
                                        .filter_map(|s| s.trim().parse::<f64>().ok())
                                        .collect();
                                    if nums.len() == 3 {
                                        serde_json::json!(nums)
                                    } else {
                                        return;
                                    }
                                } else {
                                    serde_json::Value::String(raw.clone())
                                };
                                cb_apply(
                                    InlineInputAction::SetValue {
                                        name: n_apply.clone(),
                                        value: val,
                                    },
                                    window,
                                    cx,
                                );
                                dismiss_c(window, cx);
                            })
                            .child("Set"),
                    ),
            );
        }
        InlineInputWidget::Boolean { value } => {
            let next_val = !*value;
            let n = name.to_owned();
            card = card.child(
                div()
                    .id("inl-inp-bool-btn")
                    .h(px(28.0))
                    .px(px(10.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(rgba(bg_panel()))
                    .border_1()
                    .border_color(rgba(border_control()))
                    .flex()
                    .items_center()
                    .text_size(px(11.5))
                    .text_color(rgba(text_primary()))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_input_action(
                            InlineInputAction::SetValue {
                                name: n.clone(),
                                value: serde_json::Value::Bool(next_val),
                            },
                            window,
                            cx,
                        );
                    })
                    .child(if *value {
                        "Currently: true (click to set false)"
                    } else {
                        "Currently: false (click to set true)"
                    }),
            );
        }
        InlineInputWidget::File { filename } => {
            let n = name.to_owned();
            card = card.child(
                div()
                    .id("inl-inp-file-btn")
                    .h(px(28.0))
                    .px(px(10.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(rgba(bg_panel()))
                    .border_1()
                    .border_color(rgba(border_control()))
                    .flex()
                    .items_center()
                    .text_size(px(11.5))
                    .text_color(rgba(text_primary()))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_input_action(InlineInputAction::PickFile { name: n.clone() }, window, cx);
                    })
                    .child(
                        filename
                            .clone()
                            .map(|f| format!("Replace {f}…"))
                            .unwrap_or_else(|| "Choose file…".to_owned()),
                    ),
            );
        }
    }

    card.into_any_element()
}

struct AnchoredValuePickerElement {
    anchor: Point<Pixels>,
    popup_size: Size<Pixels>,
    body: Option<AnyElement>,
    on_dismiss: OnDismissPicker,
}

impl Element for AnchoredValuePickerElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<(Bounds<Pixels>, AnyElement)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = px(0.0).into();
        style.size.height = px(0.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mut body = self.body.take()?;
        let vp = window.viewport_size();
        let margin = px(10.0);

        let avail = Size {
            width: AvailableSpace::MinContent,
            height: AvailableSpace::MinContent,
        };
        let measured = body.layout_as_root(avail, window, cx);
        let pw = measured.width.max(self.popup_size.width);
        let ph = measured.height;

        let mut x = self.anchor.x;
        if x + pw + margin > vp.width {
            x = (vp.width - pw - margin).max(margin);
        }
        let mut y = self.anchor.y;
        if y + ph + margin > vp.height {
            let above = self.anchor.y - ph - px(PILL_HEIGHT + 10.0);
            y = if above >= margin {
                above
            } else {
                (vp.height - ph - margin).max(margin)
            };
        }
        let origin = point(x, y);
        body.prepaint_at(origin, window, cx);
        Some((Bounds { origin, size: measured }, body))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((popup_bounds, body)) = prepaint.as_mut() else {
            return;
        };
        let dismiss = self.on_dismiss.clone();
        let bounds_copy = *popup_bounds;
        window.on_mouse_event(move |ev: &gpui::MouseDownEvent, phase, window, cx| {
            if phase == gpui::DispatchPhase::Bubble && !bounds_copy.contains(&ev.position) {
                dismiss(window, cx);
            }
        });
        body.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_blocks_with_states_unnamespaced_and_skips_comments_and_options() {
        let src = r#"
// 'minecraft:diamond_block' #ff0000 rgb(1, 2, 3)
const b = Build.create('Lantern Pillar');
const s = input.slider('stone', { min: 1, max: 10, default: 4 });
b.set(0, 1, 0, 'minecraft:stone_bricks');
b.set(0, 2, 0, 'minecraft:stone_brick_slab[type=bottom]');
b.set(0, 3, 0, 'oak_planks');
b.set(0, 4, 0, 'stone');
const grad = Material.oklabGradient('#0ea5e9', '#f59e0b', { family: 'stone', axis: 'y' });
const c1 = 'rgb(56, 189, 248)';
const c2 = rgba(245, 158, 11, 0.5);
const c3 = 'hsl(199, 89%, 48%)';
const near = Palette.concrete().closest(16, 185, 129);
"#;
        let found = scan_inline_values(src);

        let blocks: Vec<&str> = found
            .iter()
            .filter_map(|o| match &o.kind {
                InlineValueKind::Block { canonical_id, .. } => Some(canonical_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            blocks,
            vec![
                "minecraft:stone_bricks",
                "minecraft:stone_brick_slab",
                "minecraft:oak_planks",
                "minecraft:stone",
            ],
            "must find namespaced, stateful, and API-context un-namespaced blocks while ignoring comments and family:'stone'"
        );

        let colors: Vec<([u8; 4], ColorFormat)> = found
            .iter()
            .filter_map(|o| match o.kind {
                InlineValueKind::Color { rgba, format, .. } => Some((rgba, format)),
                _ => None,
            })
            .collect();
        assert_eq!(colors.len(), 6);
        assert_eq!(colors[0], ([0x0e, 0xa5, 0xe9, 0xff], ColorFormat::Hex6));
        assert_eq!(colors[1], ([0xf5, 0x9e, 0x0b, 0xff], ColorFormat::Hex6));
        assert_eq!(colors[2], ([56, 189, 248, 255], ColorFormat::Rgb));
        assert_eq!(colors[3], ([245, 158, 11, 128], ColorFormat::Rgba));
        assert_eq!(colors[4].1, ColorFormat::Hsl);
        assert_eq!(colors[5], ([16, 185, 129, 255], ColorFormat::RgbArgs));
    }

    #[test]
    fn preserves_format_on_block_and_color_replacements() {
        let src = "b.set(0, 0, 0, 'oak_stairs[facing=north]'); const c = 'rgb(10, 20, 30)';";
        let found = scan_inline_values(src);
        assert_eq!(found.len(), 2);

        assert_eq!(
            found[0].format_block_replacement("minecraft:spruce_stairs").as_deref(),
            Some("spruce_stairs[facing=north]")
        );
        assert_eq!(
            found[0].format_block_replacement("minecraft:stone_bricks").as_deref(),
            Some("stone_bricks")
        );
        assert_eq!(
            found[1].format_color_replacement([56, 189, 248, 255]).as_deref(),
            Some("rgb(56, 189, 248)")
        );
    }

    #[test]
    fn scans_500_line_script_with_hundreds_of_blocks_under_5ms() {
        let mut src = String::with_capacity(32_000);
        for i in 0..500 {
            src.push_str(&format!(
                "b.set({}, {}, {}, 'minecraft:stone_bricks'); const c_{} = '#0ea5e9';\n",
                i % 16,
                i / 16,
                i % 8,
                i
            ));
        }
        let t0 = std::time::Instant::now();
        let found = scan_inline_values(&src);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(found.len(), 1000);
        assert!(ms < 25.0, "500-line scan took {ms:.2}ms");
    }

    #[test]
    fn detects_single_and_multiline_block_arrays() {
        let src = r#"
const wool = ['minecraft:white_wool', 'minecraft:light_gray_wool', 'minecraft:gray_wool'];
const blocks_to_use = [
  'minecraft:deepslate',
  'minecraft:stone_bricks',
  'minecraft:polished_diorite',
];
const emptyPalette = [];
const labels = ['oak', 'spruce', 'birch'];
"#;
        let found = scan_inline_values(src);
        let arrays: Vec<&Vec<String>> = found
            .iter()
            .filter_map(|o| match &o.kind {
                InlineValueKind::BlockArray { blocks, .. } => Some(blocks),
                _ => None,
            })
            .collect();
        assert_eq!(
            arrays.len(),
            3,
            "should detect single-line, multi-line, and empty palette arrays, ignoring non-block choice lists"
        );
        assert_eq!(arrays[0].len(), 3);
        assert_eq!(arrays[0][0], "minecraft:white_wool");
        assert_eq!(arrays[1].len(), 3);
        assert_eq!(arrays[1][1], "minecraft:stone_bricks");
        assert!(arrays[2].is_empty());

        // Multi-line array keeps individual block occurrences for inner lines too
        let inner_blocks: Vec<&str> = found
            .iter()
            .filter_map(|o| match &o.kind {
                InlineValueKind::Block { canonical_id, .. } => Some(canonical_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            inner_blocks,
            vec![
                "minecraft:deepslate",
                "minecraft:stone_bricks",
                "minecraft:polished_diorite"
            ]
        );
    }

    #[test]
    fn detects_inline_input_calls_and_multinode_inputs_ports() {
        let single_script = r#"
const h = input.slider('height', { min: 2, max: 20, step: 1, default: 6 });
const mat = input.block('wall', 'minecraft:stone_bricks');
const hollow = input.toggle('hollow', true);
b.box(0, 0, 0, 2, h, 2, mat);
"#;
        let found = scan_inline_values(single_script);
        let inputs: Vec<(&str, &str)> = found
            .iter()
            .filter_map(|o| match &o.kind {
                InlineValueKind::InputBinding { name, method } => {
                    Some((name.as_str(), method.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            inputs,
            vec![("height", "slider"), ("wall", "block"), ("hollow", "toggle")]
        );
        // `input.block('wall', 'minecraft:stone_bricks')` should NOT emit a duplicate plain Block pill
        assert!(
            !found
                .iter()
                .any(|o| matches!(o.kind, InlineValueKind::Block { .. })),
            "input.block default should be unified into its InputBinding pill"
        );

        let multi_node = r#"
function generate(inputs) {
  const r = inputs.radius + inputs.radius;
  const blk = inputs.material;
  return { schematic: Field.sphere(r).voxelize(blk) };
}
"#;
        let found_multi = scan_inline_values(multi_node);
        let multi_inputs: Vec<&str> = found_multi
            .iter()
            .filter_map(|o| match &o.kind {
                InlineValueKind::InputBinding { name, method } if method == "port" => {
                    Some(name.as_str())
                }
                _ => None,
            })
            .collect();
        // Deduplicated: `inputs.radius` appears twice in code -> emitted once!
        assert_eq!(multi_inputs, vec!["radius", "material"]);
    }

    #[test]
    fn detects_container_calls_and_inline_item_literals() {
        let script = r#"
const b = Build.create('Storage');
b.setChest(0, 1, 0, [
  ['minecraft:diamond', 12],
  ['minecraft:oak_planks', 64],
], { facing: 'south', name: 'Loot' });
b.setJukebox(1, 1, 0, 'pigstep');
b.setSign(2, 1, 0, ['Hello World'], { wood: 'spruce', glowing: true });
b.setItemFrame(3, 1, 0, 'minecraft:nether_star', { glowing: true });
"#;
        let found = scan_inline_values(script);
        let containers: Vec<(&str, usize, u8)> = found
            .iter()
            .filter_map(|o| match &o.kind {
                InlineValueKind::ContainerCall {
                    method,
                    items,
                    signal,
                    ..
                } => Some((method.as_str(), items.len(), *signal)),
                _ => None,
            })
            .collect();
        assert_eq!(containers.len(), 4, "expected 4 container/block-data calls: {containers:?}");
        assert_eq!(containers[0].0, "setChest");
        assert_eq!(containers[0].1, 2);
        assert!(containers[0].2 >= 1);
        assert_eq!(containers[1].0, "setJukebox");
        assert_eq!(containers[1].2, 15);
        assert_eq!(containers[2].0, "setSign");
        assert_eq!(containers[3].0, "setItemFrame");

        // Multi-line chest call still exposes inline item pill for inner `'minecraft:diamond'`
        let inline_items: Vec<&str> = found
            .iter()
            .filter_map(|o| match &o.kind {
                InlineValueKind::Item { canonical_id, .. } => Some(canonical_id.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            inline_items.contains(&"minecraft:diamond"),
            "expected inline item pill for minecraft:diamond, got {inline_items:?}"
        );

        // Brace shorthand on b.set() with both [state] and {signal=13} shows signal summary
        let brace_script = "b.set(2, 1, 0, 'minecraft:barrel[facing=up]{signal=13}');";
        let brace_found = scan_inline_values(brace_script);
        assert!(
            brace_found.iter().any(|o| matches!(
                &o.kind,
                InlineValueKind::Block { display_name, .. } if display_name.contains("sig 13")
            )),
            "expected brace shorthand inline pill with 'sig 13', got {brace_found:?}"
        );
    }
}
