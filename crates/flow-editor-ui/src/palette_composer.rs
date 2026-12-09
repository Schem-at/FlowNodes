//! Reusable Minecraft Block Browser & Palette Composer for Flow Studio.
//!
//! Designed as a clean, composable foundation for a future creative-inventory-style block
//! picker:
//! - [`BlockCategory`] groups the live `nucleation::blockpedia` catalog into builder-friendly
//!   families (Concrete, Wool, Terracotta, Wood, Stone, Bricks, Glass, Lights, Nature, Metals).
//! - [`PaletteComposerState`] edits an ordered `Vec<String>` of Minecraft block IDs (from an
//!   existing `[...]` array literal or a new insertion at the caret) with live block pictures,
//!   reordering, Oklab lightness/hue sorting, deduplication, preset loading, and perceptual
//!   Oklab gradient interpolation between endpoints.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId,
    InteractiveElement as _, IntoElement, LayoutId, MouseButton, ParentElement as _, Pixels,
    Point, SharedString, Size, StatefulInteractiveElement as _, Style, Styled as _, Window,
    deferred, div, point, px, rgba,
};
use gpui_component::input::{Input, InputState};
use nucleation::blockpedia::{
    self,
    color::palettes::{GradientMethod, PaletteGenerator},
    ExtendedColorData,
};
use nucleation::building::BlockPalette;

use flow_editor_core::catalog::{BlockEntry, canonical_block_id, catalog};

use crate::icon_provider::render_block_thumbnail;
use crate::theme::{
    FONT_MONO, FONT_SANS, accent_ink, accent_invert_bg, accent_invert_text, accent_soft, bg_inset,
    bg_overlay, bg_panel, bg_surface, bg_surface_hover, border_active, border_control,
    border_strong, border_subtle, semantic_run_bg, semantic_run_hover, semantic_run_text,
    text_muted, text_primary, text_secondary,
};

/// Builder-oriented creative-inventory categories over the `nucleation::blockpedia` catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockCategory {
    All,
    Concrete,
    Wool,
    Terracotta,
    Wood,
    Stone,
    Bricks,
    Glass,
    Lights,
    Nature,
    Metals,
}

impl BlockCategory {
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Concrete,
        Self::Wool,
        Self::Terracotta,
        Self::Wood,
        Self::Stone,
        Self::Bricks,
        Self::Glass,
        Self::Lights,
        Self::Nature,
        Self::Metals,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Concrete => "Concrete",
            Self::Wool => "Wool",
            Self::Terracotta => "Terracotta",
            Self::Wood => "Wood",
            Self::Stone => "Stone",
            Self::Bricks => "Bricks",
            Self::Glass => "Glass",
            Self::Lights => "Lights",
            Self::Nature => "Nature",
            Self::Metals => "Metals",
        }
    }

    /// True if `entry` belongs to this creative-inventory category.
    pub fn matches(self, entry: &BlockEntry) -> bool {
        let short = entry.id.strip_prefix("minecraft:").unwrap_or(entry.id);
        match self {
            Self::All => entry.full_cube || entry.id.contains("glass") || entry.id.contains("lantern"),
            Self::Concrete => short.ends_with("_concrete") || short.ends_with("_concrete_powder"),
            Self::Wool => short.ends_with("_wool"),
            Self::Terracotta => short.ends_with("terracotta"),
            Self::Wood => {
                short.ends_with("_planks")
                    || short.ends_with("_log")
                    || short.ends_with("_wood")
                    || short.ends_with("_stem")
                    || short.ends_with("_hyphae")
                    || short.contains("bamboo_block")
                    || short.contains("bamboo_mosaic")
            }
            Self::Stone => {
                short.contains("stone")
                    || short.contains("deepslate")
                    || short.contains("granite")
                    || short.contains("diorite")
                    || short.contains("andesite")
                    || short.contains("tuff")
                    || short.contains("basalt")
                    || short.contains("calcite")
                    || short.contains("dripstone")
                    || short.contains("obsidian")
                    || short.contains("cobble")
            }
            Self::Bricks => {
                short.contains("brick")
                    || short.contains("tiles")
                    || short.contains("chiseled")
                    || short.contains("pillar")
                    || short.contains("polished")
                    || short.starts_with("cut_")
                    || short.starts_with("smooth_")
            }
            Self::Glass => short.contains("glass") && !short.contains("pane"),
            Self::Lights => {
                short.contains("lamp")
                    || short.contains("lantern")
                    || short.contains("glowstone")
                    || short.contains("shroomlight")
                    || short.contains("froglight")
                    || short.contains("beacon")
                    || short.contains("campfire")
                    || short.contains("jack_o_lantern")
                    || short.contains("ochre")
                    || short.contains("pearlescent")
                    || short.contains("verdant")
                    || short.contains("magma_block")
                    || short.contains("end_rod")
            }
            Self::Nature => {
                short.contains("grass")
                    || short.contains("dirt")
                    || short.contains("moss")
                    || short.contains("mud")
                    || short.contains("sand")
                    || short.contains("gravel")
                    || short.contains("clay")
                    || short.contains("leaves")
                    || short.contains("snow")
                    || short.contains("ice")
                    || short.contains("prismarine")
                    || short.contains("coral_block")
                    || short.contains("netherrack")
                    || short.contains("sculk")
                    || short.contains("amethyst")
                    || short.contains("mycelium")
                    || short.contains("podzol")
            }
            Self::Metals => {
                short.contains("copper")
                    || short.contains("iron_block")
                    || short.contains("gold_block")
                    || short.contains("diamond_block")
                    || short.contains("emerald_block")
                    || short.contains("netherite_block")
                    || short.contains("lapis_block")
                    || short.contains("redstone_block")
                    || short.contains("coal_block")
                    || short.contains("quartz")
                    || short.starts_with("raw_")
            }
        }
    }
}

/// Filter the live block catalog by category and search query for the visual block grid.
pub fn browse_blocks(
    category: BlockCategory,
    query: &str,
    limit: usize,
) -> Vec<&'static BlockEntry> {
    let cat = catalog();
    let q = query.trim();
    if !q.is_empty() {
        let mut results = Vec::new();
        for entry in cat.search(q, None, None, limit * 3) {
            if category == BlockCategory::All || category.matches(entry) {
                results.push(entry);
                if results.len() >= limit {
                    break;
                }
            }
        }
        return results;
    }

    let mut items: Vec<&'static BlockEntry> = cat
        .all()
        .iter()
        .filter(|e| !flow_editor_core::catalog::BlockCatalog::is_air(e.id) && category.matches(e))
        .filter(|e| {
            // Keep creative-inventory browse focused on placeable building blocks
            !e.id.contains("command")
                && !e.id.contains("structure")
                && !e.id.contains("jigsaw")
                && !e.id.contains("shulker_box")
                && !e.id.contains("infested_")
                && !e.id.contains("barrier")
                && !e.id.contains("spawner")
                && !e.id.contains("bedrock")
        })
        .collect();
    // Order by perceptual lightness within category so browsing feels visual & coherent
    items.sort_by(|a, b| {
        let la = block_oklab(a.id).map_or(0.5, |c| c.oklab[0]);
        let lb = block_oklab(b.id).map_or(0.5, |c| c.oklab[0]);
        lb.total_cmp(&la).then_with(|| a.id.cmp(b.id))
    });
    items.truncate(limit);
    items
}

fn block_oklab(id: &str) -> Option<ExtendedColorData> {
    let canon = canonical_block_id(id);
    blockpedia::get_block(&canon)
        .and_then(|f| f.extras.color)
        .map(|c| c.to_extended())
}

/// Sort block IDs in place by perceptual Oklab lightness (`L*`).
pub fn sort_blocks_by_lightness(blocks: &mut [String], light_to_dark: bool) {
    blocks.sort_by(|a, b| {
        let la = block_oklab(a).map_or(0.5, |c| c.oklab[0]);
        let lb = block_oklab(b).map_or(0.5, |c| c.oklab[0]);
        if light_to_dark {
            lb.total_cmp(&la).then_with(|| a.cmp(b))
        } else {
            la.total_cmp(&lb).then_with(|| a.cmp(b))
        }
    });
}

/// Sort block IDs in place around the perceptual Oklab colour wheel (grouping neutrals at end).
pub fn sort_blocks_by_hue(blocks: &mut [String]) {
    blocks.sort_by(|a, b| {
        let key = |id: &str| -> (u8, f32, f32) {
            match block_oklab(id) {
                Some(c) => {
                    let chroma = (c.oklab[1] * c.oklab[1] + c.oklab[2] * c.oklab[2]).sqrt();
                    if chroma < 0.025 {
                        (1, c.oklab[0], 0.0)
                    } else {
                        let mut h = c.oklab[2].atan2(c.oklab[1]);
                        if h < 0.0 {
                            h += std::f32::consts::TAU;
                        }
                        (0, h, c.oklab[0])
                    }
                }
                None => (2, 0.0, 0.0),
            }
        };
        let ka = key(a);
        let kb = key(b);
        ka.0.cmp(&kb.0)
            .then_with(|| ka.1.total_cmp(&kb.1))
            .then_with(|| ka.2.total_cmp(&kb.2))
            .then_with(|| a.cmp(b))
    });
}

/// Remove duplicate block IDs while preserving the first occurrence's order.
pub fn dedup_preserving_order(blocks: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    blocks.retain(|b| seen.insert(canonical_block_id(b)));
}

/// Generate a perceptually smooth Oklab gradient of `steps` Minecraft blocks between `from_id`
/// and `to_id`, drawing intermediate stops from `category` (or all solid blocks when `All`).
pub fn generate_oklab_block_gradient(
    from_id: &str,
    to_id: &str,
    steps: usize,
    category: BlockCategory,
) -> Vec<String> {
    let n = steps.clamp(2, 24);
    let start_canon = canonical_block_id(from_id);
    let end_canon = canonical_block_id(to_id);
    let Some(start_col) = block_oklab(&start_canon) else {
        return vec![start_canon, end_canon];
    };
    let Some(end_col) = block_oklab(&end_canon) else {
        return vec![start_canon, end_canon];
    };

    let pal = match category {
        BlockCategory::Concrete => BlockPalette::new_concrete(),
        BlockCategory::Wool => BlockPalette::new_wool(),
        BlockCategory::Terracotta => BlockPalette::new_terracotta(),
        BlockCategory::Wood => BlockPalette::new_wood(),
        BlockCategory::All => BlockPalette::new_solid(),
        other => {
            let ids: Vec<String> = browse_blocks(other, "", 256)
                .into_iter()
                .map(|b| b.id.to_owned())
                .collect();
            if ids.is_empty() {
                BlockPalette::new_solid()
            } else {
                BlockPalette::from_block_ids(ids.iter().map(String::as_str))
            }
        }
    };

    let ramp = PaletteGenerator::generate_gradient_palette(
        start_col,
        end_col,
        n,
        GradientMethod::LinearOklab,
    );
    let mut out = Vec::with_capacity(n);
    for (idx, col) in ramp.iter().enumerate() {
        if idx == 0 {
            out.push(start_canon.clone());
        } else if idx + 1 == n {
            out.push(end_canon.clone());
        } else {
            out.push(
                pal.find_closest(col)
                    .unwrap_or_else(|| "minecraft:stone".to_owned()),
            );
        }
    }
    out
}

/// Load a curated preset list ordered smoothly from dark to light.
pub fn preset_block_list(preset_id: &str) -> Vec<String> {
    let mut ids = catalog().preset_blocks(preset_id).to_vec();
    sort_blocks_by_lightness(&mut ids, false);
    ids
}

/// Format an ordered block list as a JS/TS array literal matching existing quote/namespace/indent.
pub fn format_block_array_js(
    blocks: &[String],
    quote: char,
    has_namespace: bool,
    multiline: bool,
    line_indent: &str,
) -> String {
    let fmt_id = |id: &str| -> String {
        let s = if has_namespace {
            canonical_block_id(id)
        } else {
            id.strip_prefix("minecraft:").unwrap_or(id).to_owned()
        };
        format!("{quote}{s}{quote}")
    };
    if blocks.is_empty() {
        return "[]".to_owned();
    }
    if !multiline && blocks.len() <= 3 {
        let joined = blocks
            .iter()
            .map(|b| fmt_id(b))
            .collect::<Vec<_>>()
            .join(", ");
        return format!("[{joined}]");
    }
    let inner_indent = format!("{line_indent}  ");
    let mut out = String::from("[\n");
    for b in blocks {
        out.push_str(&inner_indent);
        out.push_str(&fmt_id(b));
        out.push_str(",\n");
    }
    out.push_str(line_indent);
    out.push(']');
    out
}

/// Active state for the floating Palette Composer / Block Browser popover.
#[derive(Clone, Debug)]
pub struct PaletteComposerState {
    /// Byte range in `code_input` to replace (`[...]` for an existing array, or `cur..cur` for new).
    pub target_range: Range<usize>,
    pub anchor: Point<Pixels>,
    /// Right boundary of the code editor panel so the composer never extends over the 3D WebGL overlay.
    pub container_right: Option<Pixels>,
    pub blocks: Vec<String>,
    pub selected_idx: Option<usize>,
    pub hovered_block: Option<String>,
    pub category: BlockCategory,
    pub search_query: String,
    pub quote: char,
    pub has_namespace: bool,
    pub multiline: bool,
    pub line_indent: String,
    pub gradient_steps: usize,
}

impl PaletteComposerState {
    pub fn format_replacement(&self) -> String {
        format_block_array_js(
            &self.blocks,
            self.quote,
            self.has_namespace,
            self.multiline,
            &self.line_indent,
        )
    }
}

/// Actions emitted by interactive controls inside the Palette Composer.
#[derive(Clone, Debug)]
pub enum PaletteComposerAction {
    AppendBlock(String),
    SelectTrayIndex(usize),
    MoveSelected(isize),
    RemoveTrayIndex(usize),
    SortLightness(bool),
    SortHue,
    Reverse,
    Dedupe,
    FillGradient,
    SetGradientSteps(usize),
    ClearTray,
    LoadPreset(&'static str),
    SetCategory(BlockCategory),
    HoverBlock(Option<String>),
    Apply,
    Close,
}

pub type OnPaletteComposerAction = Rc<dyn Fn(PaletteComposerAction, &mut Window, &mut App)>;

/// Compute clamped `(x, y, width, height)` for an anchored composer popover so it always fits
/// cleanly inside both the viewport (including 1280×720 and HiDPI-scaled 853×480 screens) and an
/// optional container right edge without clipping past any edge.
#[allow(clippy::too_many_arguments)]
pub fn clamp_popover_rect(
    anchor_x: f32,
    anchor_y: f32,
    container_right: Option<f32>,
    vp_w: f32,
    vp_h: f32,
    max_w: f32,
    max_h: f32,
    min_w: f32,
    measured_h: f32,
    pad: f32,
) -> (f32, f32, f32, f32) {
    let right_edge = container_right.map(|r| r.min(vp_w)).unwrap_or(vp_w);
    let avail_w = (right_edge - pad * 2.0).max(160.0);
    let w = max_w.min(avail_w).max(min_w.min(avail_w));
    let avail_h = (vp_h - pad * 2.0).max(160.0);
    let h_cap = max_h.min(avail_h);
    let h = measured_h.min(h_cap).max(160.0_f32.min(h_cap));

    let max_x = (right_edge - w - pad).max(pad);
    let x = anchor_x.min(max_x).max(pad);
    let below_y = anchor_y + 4.0;
    let y = if below_y + h + pad <= vp_h {
        below_y
    } else {
        (anchor_y - h - 24.0)
            .max(pad)
            .min((vp_h - h - pad).max(pad))
    };
    (x, y, w, h)
}

/// Apply a non-Apply/Close mutation to [`PaletteComposerState`], returning `true` if state changed.
pub fn apply_palette_mutation(
    comp: &mut PaletteComposerState,
    action: &PaletteComposerAction,
) -> bool {
    match action {
        PaletteComposerAction::AppendBlock(bid) => {
            comp.blocks.push(bid.clone());
            comp.selected_idx = Some(comp.blocks.len() - 1);
            true
        }
        PaletteComposerAction::SelectTrayIndex(idx) => {
            comp.selected_idx = if comp.selected_idx == Some(*idx) {
                None
            } else if *idx < comp.blocks.len() {
                Some(*idx)
            } else {
                None
            };
            true
        }
        PaletteComposerAction::MoveSelected(delta) => {
            if let Some(idx) = comp.selected_idx
                && idx < comp.blocks.len()
            {
                let target = (idx as isize + *delta)
                    .clamp(0, comp.blocks.len().saturating_sub(1) as isize)
                    as usize;
                if target != idx {
                    comp.blocks.swap(idx, target);
                    comp.selected_idx = Some(target);
                    return true;
                }
            }
            false
        }
        PaletteComposerAction::RemoveTrayIndex(idx) => {
            if *idx < comp.blocks.len() {
                comp.blocks.remove(*idx);
                comp.selected_idx = comp.selected_idx.and_then(|s| {
                    if comp.blocks.is_empty() {
                        None
                    } else if s >= comp.blocks.len() {
                        Some(comp.blocks.len() - 1)
                    } else {
                        Some(s)
                    }
                });
                true
            } else {
                false
            }
        }
        PaletteComposerAction::SortLightness(desc) => {
            sort_blocks_by_lightness(&mut comp.blocks, *desc);
            comp.selected_idx = None;
            true
        }
        PaletteComposerAction::SortHue => {
            sort_blocks_by_hue(&mut comp.blocks);
            comp.selected_idx = None;
            true
        }
        PaletteComposerAction::Reverse => {
            comp.blocks.reverse();
            comp.selected_idx = None;
            true
        }
        PaletteComposerAction::Dedupe => {
            dedup_preserving_order(&mut comp.blocks);
            comp.selected_idx = None;
            true
        }
        PaletteComposerAction::FillGradient => {
            if comp.blocks.len() >= 2 {
                let first = comp.blocks.first().cloned().unwrap_or_default();
                let last = comp.blocks.last().cloned().unwrap_or_default();
                let grad = generate_oklab_block_gradient(&first, &last, comp.gradient_steps, comp.category);
                if !grad.is_empty() {
                    comp.blocks = grad;
                    comp.selected_idx = None;
                    return true;
                }
            }
            false
        }
        PaletteComposerAction::SetGradientSteps(steps) => {
            let clamped = (*steps).clamp(2, 24);
            if comp.gradient_steps != clamped {
                comp.gradient_steps = clamped;
                true
            } else {
                false
            }
        }
        PaletteComposerAction::ClearTray => {
            comp.blocks.clear();
            comp.selected_idx = None;
            true
        }
        PaletteComposerAction::LoadPreset(name) => {
            let preset = preset_block_list(name);
            if !preset.is_empty() {
                comp.blocks = preset;
                comp.selected_idx = None;
                true
            } else {
                false
            }
        }
        PaletteComposerAction::SetCategory(cat) => {
            comp.category = *cat;
            true
        }
        PaletteComposerAction::HoverBlock(bid) => {
            if comp.hovered_block != *bid {
                comp.hovered_block = bid.clone();
                true
            } else {
                false
            }
        }
        PaletteComposerAction::Apply | PaletteComposerAction::Close => false,
    }
}

struct AnchoredComposerElement {
    anchor: Point<Pixels>,
    container_right: Option<Pixels>,
    max_width: f32,
    max_height: f32,
    content: AnyElement,
}

impl Element for AnchoredComposerElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
        let vp = window.viewport_size();
        let vp_w: f32 = vp.width.into();
        let vp_h: f32 = vp.height.into();
        let cr: Option<f32> = self.container_right.map(Into::into);
        let pad = 12.0_f32;
        let (_, _, pre_w, _) = clamp_popover_rect(
            self.anchor.x.into(),
            self.anchor.y.into(),
            cr,
            vp_w,
            vp_h,
            self.max_width,
            self.max_height,
            280.0,
            self.max_height,
            pad,
        );

        let avail = Size {
            width: gpui::AvailableSpace::Definite(px(pre_w)),
            height: gpui::AvailableSpace::MinContent,
        };
        let measured = self.content.layout_as_root(avail, window, cx);
        let measured_h: f32 = measured.height.into();
        let (x, y, w, h) = clamp_popover_rect(
            self.anchor.x.into(),
            self.anchor.y.into(),
            cr,
            vp_w,
            vp_h,
            self.max_width,
            self.max_height,
            280.0,
            measured_h,
            pad,
        );
        if measured_h > h + 0.5 {
            let clamped_avail = Size {
                width: gpui::AvailableSpace::Definite(px(w)),
                height: gpui::AvailableSpace::Definite(px(h)),
            };
            self.content.layout_as_root(clamped_avail, window, cx);
        }

        self.content.prepaint_at(point(px(x), px(y)), window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.content.paint(window, cx);
    }
}

/// Render the anchored Palette Composer & Creative Block Browser popover.
pub fn render_palette_composer(
    state: &PaletteComposerState,
    search_input: &Entity<InputState>,
    on_action: OnPaletteComposerAction,
) -> AnyElement {
    let block_count = state.blocks.len();
    let selected_idx = state.selected_idx.filter(|&i| i < block_count);
    let can_gradient = block_count >= 2;

    // Header bar
    let on_apply = on_action.clone();
    let on_close = on_action.clone();
    let header = div()
        .px(px(12.0))
        .py(px(8.0))
        .border_b_1()
        .border_color(rgba(border_subtle()))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_family(FONT_SANS)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(text_primary()))
                        .child("Block Palette"),
                )
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(999.0))
                        .bg(rgba(accent_soft()))
                        .text_size(px(10.0))
                        .font_family(FONT_MONO)
                        .text_color(rgba(accent_ink()))
                        .child(if block_count == 1 {
                            "1 block".to_owned()
                        } else {
                            format!("{block_count} blocks")
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id("pal-comp-cancel")
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .border_1()
                        .border_color(rgba(border_control()))
                        .bg(rgba(bg_panel()))
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .text_size(px(11.0))
                        .font_family(FONT_SANS)
                        .text_color(rgba(text_secondary()))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            on_close(PaletteComposerAction::Close, window, cx);
                        })
                        .child("Cancel"),
                )
                .child(
                    div()
                        .id("pal-comp-apply")
                        .px(px(10.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .bg(rgba(semantic_run_bg()))
                        .hover(|s| s.bg(rgba(semantic_run_hover())))
                        .text_size(px(11.0))
                        .font_family(FONT_SANS)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(semantic_run_text()))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            on_apply(PaletteComposerAction::Apply, window, cx);
                        })
                        .child("Apply"),
                ),
        );

    // Ordered Palette Tray (current array with pictures, select, reorder, remove)
    let mut tray_chips = div().flex().flex_wrap().items_center().gap(px(4.0));
    if state.blocks.is_empty() {
        tray_chips = tray_chips.child(
            div()
                .py(px(6.0))
                .text_size(px(11.0))
                .font_family(FONT_SANS)
                .text_color(rgba(text_muted()))
                .child("Click any block below or load a preset to build your palette…"),
        );
    } else {
        for (idx, bid) in state.blocks.iter().enumerate() {
            let is_sel = selected_idx == Some(idx);
            let on_sel = on_action.clone();
            let on_rem = on_action.clone();
            let on_hov = on_action.clone();
            let bid_hov = bid.clone();
            let short = bid.strip_prefix("minecraft:").unwrap_or(bid).to_owned();
            tray_chips = tray_chips.child(
                div()
                    .id(SharedString::from(format!("pal-tray-{idx}")))
                    .h(px(28.0))
                    .pl(px(4.0))
                    .pr(px(3.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .bg(rgba(if is_sel { accent_soft() } else { bg_panel() }))
                    .border_1()
                    .border_color(rgba(if is_sel {
                        border_active()
                    } else {
                        border_control()
                    }))
                    .hover(|s| s.border_color(rgba(border_strong())))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .on_hover(move |hovered, window, cx| {
                        on_hov(
                            PaletteComposerAction::HoverBlock(hovered.then(|| bid_hov.clone())),
                            window,
                            cx,
                        );
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_sel(PaletteComposerAction::SelectTrayIndex(idx), window, cx);
                    })
                    .child(render_block_thumbnail(bid, 18.0))
                    .when(state.blocks.len() <= 10 || is_sel, |el| {
                        el.child(
                            div()
                                .max_w(px(88.0))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(px(10.0))
                                .font_family(FONT_MONO)
                                .text_color(rgba(if is_sel {
                                    accent_ink()
                                } else {
                                    text_secondary()
                                }))
                                .child(short),
                        )
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("pal-tray-rm-{idx}")))
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded(px(3.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .text_size(px(10.0))
                            .text_color(rgba(text_muted()))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                on_rem(PaletteComposerAction::RemoveTrayIndex(idx), window, cx);
                            })
                            .child("×"),
                    ),
            );
        }
    }

    // Selected-item reorder + array transformation toolbar
    let tool_btn = |id: &'static str,
                    label: String,
                    enabled: bool,
                    action: PaletteComposerAction,
                    cb: OnPaletteComposerAction| {
        div()
            .id(id)
            .px(px(6.0))
            .py(px(2.5))
            .rounded(px(4.0))
            .border_1()
            .border_color(rgba(border_subtle()))
            .bg(rgba(bg_panel()))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_strong()))
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb(action.clone(), window, cx);
                    })
            })
            .text_size(px(10.0))
            .font_family(FONT_SANS)
            .text_color(rgba(if enabled {
                text_secondary()
            } else {
                text_muted()
            }))
            .child(label)
    };

    let can_left = selected_idx.is_some_and(|i| i > 0);
    let can_right = selected_idx.is_some_and(|i| i + 1 < block_count);
    let has_multi = block_count >= 2;
    let next_steps = match state.gradient_steps {
        5 => 7,
        7 => 9,
        _ => 5,
    };

    let tray_tools = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .child(tool_btn(
            "pal-move-left",
            "←".to_owned(),
            can_left,
            PaletteComposerAction::MoveSelected(-1),
            on_action.clone(),
        ))
        .child(tool_btn(
            "pal-move-right",
            "→".to_owned(),
            can_right,
            PaletteComposerAction::MoveSelected(1),
            on_action.clone(),
        ))
        .child(tool_btn(
            "pal-sort-light",
            "Dark→Light".to_owned(),
            has_multi,
            PaletteComposerAction::SortLightness(false),
            on_action.clone(),
        ))
        .child(tool_btn(
            "pal-sort-hue",
            "Hue".to_owned(),
            has_multi,
            PaletteComposerAction::SortHue,
            on_action.clone(),
        ))
        .child(tool_btn(
            "pal-reverse",
            "Reverse".to_owned(),
            has_multi,
            PaletteComposerAction::Reverse,
            on_action.clone(),
        ))
        .child(tool_btn(
            "pal-dedupe",
            "Dedupe".to_owned(),
            has_multi,
            PaletteComposerAction::Dedupe,
            on_action.clone(),
        ))
        .child(tool_btn(
            "pal-gradient",
            format!("Gradient ({})", state.gradient_steps),
            can_gradient,
            PaletteComposerAction::FillGradient,
            on_action.clone(),
        ))
        .child(tool_btn(
            "pal-grad-steps",
            format!("{}s", next_steps),
            can_gradient,
            PaletteComposerAction::SetGradientSteps(next_steps),
            on_action.clone(),
        ))
        .child(tool_btn(
            "pal-clear",
            "Clear".to_owned(),
            block_count > 0,
            PaletteComposerAction::ClearTray,
            on_action.clone(),
        ));

    // Quick preset row
    let mut presets_row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(10.0))
                .font_family(FONT_SANS)
                .text_color(rgba(text_muted()))
                .child("Presets:"),
        );
    for (pid, label) in [
        ("concrete", "Concrete"),
        ("wool", "Wool"),
        ("terracotta", "Terracotta"),
        ("wood", "Wood"),
        ("grayscale", "Grayscale"),
    ] {
        let cb = on_action.clone();
        presets_row = presets_row.child(
            div()
                .id(SharedString::from(format!("pal-preset-{pid}")))
                .px(px(6.0))
                .py(px(1.5))
                .rounded(px(4.0))
                .cursor_pointer()
                .bg(rgba(bg_inset()))
                .border_1()
                .border_color(rgba(border_subtle()))
                .hover(|s| {
                    s.bg(rgba(bg_surface_hover()))
                        .border_color(rgba(border_strong()))
                })
                .text_size(px(10.0))
                .font_family(FONT_SANS)
                .text_color(rgba(text_secondary()))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(PaletteComposerAction::LoadPreset(pid), window, cx);
                })
                .child(label),
        );
    }

    let tray_section = div()
        .px(px(12.0))
        .py(px(8.0))
        .bg(rgba(bg_inset()))
        .border_b_1()
        .border_color(rgba(border_subtle()))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(tray_chips)
        .child(tray_tools)
        .child(presets_row);

    // Creative-inventory-style Category Chips
    let mut cat_bar = div().flex().flex_wrap().items_center().gap(px(4.0));
    for &cat in BlockCategory::ALL {
        let active = state.category == cat;
        let cb = on_action.clone();
        cat_bar = cat_bar.child(
            div()
                .id(SharedString::from(format!("pal-cat-{}", cat.label())))
                .px(px(7.0))
                .py(px(2.5))
                .rounded(px(999.0))
                .cursor_pointer()
                .bg(rgba(if active { accent_soft() } else { bg_panel() }))
                .border_1()
                .border_color(rgba(if active {
                    border_active()
                } else {
                    border_subtle()
                }))
                .hover(|s| s.border_color(rgba(border_strong())))
                .text_size(px(10.0))
                .font_family(FONT_SANS)
                .text_color(rgba(if active {
                    accent_ink()
                } else {
                    text_secondary()
                }))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(PaletteComposerAction::SetCategory(cat), window, cx);
                })
                .child(cat.label()),
        );
    }

    // Visual Block Browser Grid (clickable real Minecraft block pictures!)
    let matches = browse_blocks(state.category, &state.search_query, 108);
    let mut grid = div()
        .id("pal-browser-grid")
        .max_h(px(204.0))
        .overflow_y_scroll()
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .pr(px(2.0));

    if matches.is_empty() {
        grid = grid.child(
            div()
                .py(px(16.0))
                .w_full()
                .text_size(px(11.0))
                .font_family(FONT_SANS)
                .text_color(rgba(text_muted()))
                .child("No matching blocks in this category."),
        );
    } else {
        for (i, entry) in matches.iter().enumerate() {
            let count_in_tray = state
                .blocks
                .iter()
                .filter(|b| canonical_block_id(b) == entry.id)
                .count();
            let bid = entry.id.to_owned();
            let bid_hov = bid.clone();
            let cb_click = on_action.clone();
            let cb_hov = on_action.clone();
            grid = grid.child(
                div()
                    .id(SharedString::from(format!("pal-grid-{i}")))
                    .relative()
                    .w(px(36.0))
                    .h(px(36.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .bg(rgba(if count_in_tray > 0 {
                        accent_soft()
                    } else {
                        bg_panel()
                    }))
                    .border_1()
                    .border_color(rgba(if count_in_tray > 0 {
                        border_active()
                    } else {
                        border_subtle()
                    }))
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_strong()))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_hover(move |hovered, window, cx| {
                        cb_hov(
                            PaletteComposerAction::HoverBlock(hovered.then(|| bid_hov.clone())),
                            window,
                            cx,
                        );
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb_click(PaletteComposerAction::AppendBlock(bid.clone()), window, cx);
                    })
                    .child(render_block_thumbnail(entry.id, 24.0))
                    .when(count_in_tray > 0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(1.0))
                                .right(px(2.0))
                                .px(px(3.0))
                                .rounded(px(3.0))
                                .bg(rgba(accent_invert_bg()))
                                .text_size(px(8.0))
                                .font_family(FONT_MONO)
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(rgba(accent_invert_text()))
                                .child(count_in_tray.to_string()),
                        )
                    }),
            );
        }
    }

    // Hover status readout bar (shows block name + canonical ID)
    let hover_bar = {
        let hovered_entry = state
            .hovered_block
            .as_deref()
            .and_then(|id| catalog().get(id));
        div()
            .px(px(12.0))
            .py(px(6.0))
            .border_t_1()
            .border_color(rgba(border_subtle()))
            .bg(rgba(bg_surface()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(if let Some(entry) = hovered_entry {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(render_block_thumbnail(entry.id, 14.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_family(FONT_SANS)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgba(text_primary()))
                            .child(entry.display_name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .font_family(FONT_MONO)
                            .text_color(rgba(text_muted()))
                            .child(entry.id),
                    )
            } else {
                div()
                    .text_size(px(10.0))
                    .font_family(FONT_SANS)
                    .text_color(rgba(text_muted()))
                    .child("Click tiles to add • Select tray chip to reorder (←/→) • Esc closes")
            })
    };

    let browser_section = div()
        .px(px(12.0))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(7.0))
        .child(Input::new(search_input))
        .child(cat_bar)
        .child(grid);

    let card = div()
        .id("palette-composer-card")
        .occlude()
        .w_full()
        .rounded(px(9.0))
        .overflow_hidden()
        .bg(rgba(bg_overlay()))
        .border_1()
        .border_color(rgba(border_strong()))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_scroll(|_, _, cx| {
            cx.stop_propagation();
        })
        .flex()
        .flex_col()
        .child(header)
        .child(
            div()
                .id("palette-composer-body-scroll")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .child(tray_section)
                .child(browser_section),
        )
        .child(hover_bar)
        .into_any_element();

    deferred(AnchoredComposerElement {
        anchor: state.anchor,
        container_right: state.container_right,
        max_width: 448.0,
        max_height: 540.0,
        content: card,
    })
    .with_priority(4)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popover_clamps_cleanly_at_1280x720_and_compact_hidpi_panels() {
        // 1280x720 with anchor near bottom-right corner
        let (x, y, w, h) =
            clamp_popover_rect(1200.0, 690.0, None, 1280.0, 720.0, 472.0, 540.0, 300.0, 620.0, 12.0);
        assert!(x >= 12.0 && x + w <= 1268.0, "x={x} w={w}");
        assert!(y >= 12.0 && y + h <= 708.0, "y={y} h={h}");
        assert!(h <= 540.0);

        // 1280x720 at 1.5x scale (~853x480 logical) inside a 420px-wide editor panel
        let (x2, y2, w2, h2) = clamp_popover_rect(
            380.0,
            450.0,
            Some(420.0),
            853.0,
            480.0,
            472.0,
            540.0,
            300.0,
            600.0,
            12.0,
        );
        assert!(x2 >= 12.0 && x2 + w2 <= 408.5, "x2={x2} w2={w2}");
        assert!(y2 >= 12.0 && y2 + h2 <= 468.5, "y2={y2} h2={h2}");
        assert!(w2 <= 396.0);
        assert!(h2 <= 456.0);
    }

    #[test]
    fn palette_composer_sorting_dedup_gradient_and_formatting() {
        let mut blocks = vec![
            "minecraft:white_concrete".to_owned(),
            "minecraft:black_concrete".to_owned(),
            "minecraft:gray_concrete".to_owned(),
            "minecraft:white_concrete".to_owned(),
        ];
        dedup_preserving_order(&mut blocks);
        assert_eq!(blocks.len(), 3);

        sort_blocks_by_lightness(&mut blocks, false);
        assert_eq!(blocks[0], "minecraft:black_concrete");
        assert_eq!(blocks[2], "minecraft:white_concrete");

        let grad = generate_oklab_block_gradient(
            "minecraft:black_wool",
            "minecraft:white_wool",
            5,
            BlockCategory::Wool,
        );
        assert_eq!(grad.len(), 5);
        assert_eq!(grad[0], "minecraft:black_wool");
        assert_eq!(grad[4], "minecraft:white_wool");

        let single = format_block_array_js(&blocks, '\'', true, false, "  ");
        assert!(single.starts_with("['minecraft:black_concrete'"));
        assert!(!single.contains('\n'));

        let multi = format_block_array_js(&blocks, '\'', true, true, "  ");
        assert!(multi.starts_with("[\n    'minecraft:black_concrete',"));
        assert!(multi.ends_with("\n  ]"));

        // Creative-inventory categories return relevant blocks
        let concrete = browse_blocks(BlockCategory::Concrete, "", 50);
        assert!(concrete.iter().any(|b| b.id == "minecraft:blue_concrete"));
        let wool = browse_blocks(BlockCategory::Wool, "white", 10);
        assert!(wool.iter().any(|b| b.id == "minecraft:white_wool"));
    }
}
