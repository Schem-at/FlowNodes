//! Visual Minecraft Container & Comparator Composer popover for Flow Studio.
//!
//! Parallel to [`crate::palette_composer`], this anchored popover lets script authors inspect
//! and edit any `b.setChest(...)`, `b.setBarrel(...)`, `b.setHopper(...)`, `b.setShulker(...)`,
//! `b.setDispenser(...)`, `b.setDropper(...)`, `b.setFurnace(...)`, or `b.setBrewingStand(...)`
//! call — or insert a new pre-filled container at the caret — with:
//! - Real Minecraft item pictures decoded from the active resource pack (`item_icons`).
//! - Per-slot stack count controls (`-1`, `+1`, `+16`, `Max`, `×`) respecting vanilla 1/16/64 caps.
//! - Live redstone **Comparator Signal (`0–15`)** readout + 15-segment bar + one-click calibration
//!   buttons (`Sig 0, 1, 2, 4, 8, 12, 15` and `-`/`+` stepper).
//! - Category-filtered searchable item browser with item pictures.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId,
    InteractiveElement as _, IntoElement, LayoutId, MouseButton, ParentElement as _, Pixels, Point,
    SharedString, Size, StatefulInteractiveElement as _, Style, Styled as _, Window, deferred, div,
    point, px, rgba,
};
use gpui_component::input::{Input, InputState};

use flow_editor_core::item_catalog::{
    ItemCategory, canonical_item_id, comparator_signal_for_slots, items_for_signal, max_stack_size,
    pretty_item_label, search_items,
};

use crate::icon_provider::render_item_thumbnail;
use crate::theme::{
    FONT_MONO, FONT_SANS, accent_ink, accent_invert_bg, accent_invert_text, accent_soft, bg_inset,
    bg_overlay, bg_panel, bg_surface, bg_surface_hover, border_active, border_control,
    border_strong, border_subtle, semantic_run_bg, semantic_run_hover, semantic_run_text,
    text_muted, text_primary, text_secondary,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerKind {
    Chest,
    Barrel,
    Hopper,
    Shulker,
    Dispenser,
    Dropper,
    Furnace,
    BrewingStand,
}

impl ContainerKind {
    pub const ALL: &'static [Self] = &[
        Self::Chest,
        Self::Barrel,
        Self::Hopper,
        Self::Shulker,
        Self::Dispenser,
        Self::Dropper,
        Self::Furnace,
        Self::BrewingStand,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Chest => "Chest",
            Self::Barrel => "Barrel",
            Self::Hopper => "Hopper",
            Self::Shulker => "Shulker",
            Self::Dispenser => "Dispenser",
            Self::Dropper => "Dropper",
            Self::Furnace => "Furnace",
            Self::BrewingStand => "Brewing",
        }
    }

    pub fn method(self) -> &'static str {
        match self {
            Self::Chest => "setChest",
            Self::Barrel => "setBarrel",
            Self::Hopper => "setHopper",
            Self::Shulker => "setShulker",
            Self::Dispenser => "setDispenser",
            Self::Dropper => "setDropper",
            Self::Furnace => "setFurnace",
            Self::BrewingStand => "setBrewingStand",
        }
    }

    pub fn block_id(self) -> &'static str {
        match self {
            Self::Chest => "minecraft:chest",
            Self::Barrel => "minecraft:barrel",
            Self::Hopper => "minecraft:hopper",
            Self::Shulker => "minecraft:shulker_box",
            Self::Dispenser => "minecraft:dispenser",
            Self::Dropper => "minecraft:dropper",
            Self::Furnace => "minecraft:furnace",
            Self::BrewingStand => "minecraft:brewing_stand",
        }
    }

    pub fn slots(self) -> usize {
        match self {
            Self::Chest | Self::Barrel | Self::Shulker => 27,
            Self::Hopper | Self::BrewingStand => 5,
            Self::Dispenser | Self::Dropper => 9,
            Self::Furnace => 3,
        }
    }

    pub fn default_facing(self) -> &'static str {
        match self {
            Self::Hopper => "down",
            Self::Barrel | Self::Shulker => "up",
            _ => "north",
        }
    }

    pub fn valid_facings(self) -> &'static [&'static str] {
        match self {
            Self::Chest | Self::Furnace => &["north", "south", "east", "west"],
            Self::Hopper => &["down", "north", "south", "east", "west"],
            Self::Barrel | Self::Shulker | Self::Dispenser | Self::Dropper => {
                &["north", "south", "east", "west", "up", "down"]
            }
            Self::BrewingStand => &[],
        }
    }

    pub fn from_method_or_block(method: &str, block_id: &str) -> Self {
        match method {
            "setChest" => Self::Chest,
            "setBarrel" => Self::Barrel,
            "setHopper" => Self::Hopper,
            "setShulker" => Self::Shulker,
            "setDispenser" => Self::Dispenser,
            "setDropper" => Self::Dropper,
            "setFurnace" => Self::Furnace,
            "setBrewingStand" => Self::BrewingStand,
            _ => {
                let s = block_id.strip_prefix("minecraft:").unwrap_or(block_id);
                if s.contains("barrel") {
                    Self::Barrel
                } else if s.contains("hopper") {
                    Self::Hopper
                } else if s.contains("shulker") {
                    Self::Shulker
                } else if s.contains("dispenser") {
                    Self::Dispenser
                } else if s.contains("dropper") {
                    Self::Dropper
                } else if s.contains("furnace") || s.contains("smoker") {
                    Self::Furnace
                } else if s.contains("brewing") {
                    Self::BrewingStand
                } else {
                    Self::Chest
                }
            }
        }
    }
}

/// Active state for the anchored Container Composer popover.
#[derive(Clone, Debug)]
pub struct ContainerComposerState {
    /// Existing call byte range to replace on Apply (`None` inserts a new call at caret).
    pub replace_range: Option<Range<usize>>,
    /// Screen-space anchor near the clicked inline pill or toolbar button.
    pub anchor: Point<Pixels>,
    /// Optional right-edge clamp (editor panel right edge) so popover stays inside the editor.
    pub container_right: Option<Pixels>,
    pub receiver: String,
    pub kind: ContainerKind,
    pub coords: String,
    pub facing: String,
    pub custom_name: Option<String>,
    pub color: Option<String>,
    pub items: Vec<(String, u32)>,
    pub category: ItemCategory,
    pub search_query: String,
    pub line_indent: String,
}

impl ContainerComposerState {
    pub fn signal(&self) -> u8 {
        comparator_signal_for_slots(self.kind.slots(), &self.items)
    }

    pub fn used_slots(&self) -> usize {
        self.items
            .iter()
            .map(|(id, cnt)| {
                let max_s = max_stack_size(id).max(1) as u32;
                cnt.div_ceil(max_s) as usize
            })
            .sum()
    }

    pub fn total_item_count(&self) -> u32 {
        self.items.iter().map(|(_, c)| *c).sum()
    }

    /// Format this container configuration as clean, idiomatic Flow JS.
    pub fn format_js(&self) -> String {
        let recv = if self.receiver.trim().is_empty() {
            "b"
        } else {
            self.receiver.trim()
        };
        let coords = if self.coords.trim().is_empty() {
            "0, 1, 0"
        } else {
            self.coords.trim()
        };
        let suffix = if self.replace_range.is_none() { ";" } else { "" };

        match self.kind {
            ContainerKind::Furnace => {
                let mut fields = Vec::new();
                if let Some((id, cnt)) = self.items.first() {
                    fields.push(format!("input: ['{id}', {cnt}]"));
                }
                if let Some((id, cnt)) = self.items.get(1) {
                    fields.push(format!("fuel: ['{id}', {cnt}]"));
                }
                if let Some((id, cnt)) = self.items.get(2) {
                    fields.push(format!("output: ['{id}', {cnt}]"));
                }
                if !self.facing.is_empty() && self.facing != self.kind.default_facing() {
                    fields.push(format!("facing: '{}'", self.facing));
                }
                if let Some(ref name) = self.custom_name
                    && !name.is_empty()
                {
                    fields.push(format!("name: '{}'", escape_js_single(name)));
                }
                format!(
                    "{recv}.setFurnace({coords}, {{ {} }}){suffix}",
                    fields.join(", ")
                )
            }
            ContainerKind::BrewingStand => {
                let mut fields = Vec::new();
                let bottles: Vec<String> = self
                    .items
                    .iter()
                    .take(3)
                    .map(|(id, _)| format!("'{id}'"))
                    .collect();
                if !bottles.is_empty() {
                    fields.push(format!("bottles: [{}]", bottles.join(", ")));
                }
                if let Some((id, cnt)) = self.items.get(3) {
                    fields.push(format!("ingredient: ['{id}', {cnt}]"));
                }
                if let Some((id, cnt)) = self.items.get(4) {
                    fields.push(format!("fuel: ['{id}', {cnt}]"));
                }
                if let Some(ref name) = self.custom_name
                    && !name.is_empty()
                {
                    fields.push(format!("name: '{}'", escape_js_single(name)));
                }
                format!(
                    "{recv}.setBrewingStand({coords}, {{ {} }}){suffix}",
                    fields.join(", ")
                )
            }
            _ => {
                let mut opts = Vec::new();
                if self.kind == ContainerKind::Shulker
                    && let Some(ref col) = self.color
                    && !col.is_empty()
                {
                    opts.push(format!("color: '{col}'"));
                }
                if !self.facing.is_empty() && self.facing != self.kind.default_facing() {
                    opts.push(format!("facing: '{}'", self.facing));
                }
                if let Some(ref name) = self.custom_name
                    && !name.is_empty()
                {
                    opts.push(format!("name: '{}'", escape_js_single(name)));
                }
                let opts_part = if opts.is_empty() {
                    String::new()
                } else {
                    format!(", {{ {} }}", opts.join(", "))
                };

                let items_js = if self.items.is_empty() {
                    "[]".to_owned()
                } else if self.items.len() <= 2 {
                    let entries: Vec<String> = self
                        .items
                        .iter()
                        .map(|(id, cnt)| format!("['{id}', {cnt}]"))
                        .collect();
                    format!("[{}]", entries.join(", "))
                } else {
                    let inner_indent = format!("{}  ", self.line_indent);
                    let mut s = String::from("[\n");
                    for (id, cnt) in &self.items {
                        s.push_str(&inner_indent);
                        s.push_str(&format!("['{id}', {cnt}],\n"));
                    }
                    s.push_str(&self.line_indent);
                    s.push(']');
                    s
                };
                format!(
                    "{recv}.{}({coords}, {items_js}{opts_part}){suffix}",
                    self.kind.method()
                )
            }
        }
    }
}

fn escape_js_single(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

#[derive(Clone, Debug)]
pub enum ContainerComposerAction {
    Dismiss,
    Apply,
    SetKind(ContainerKind),
    SetFacing(String),
    AddItem(String),
    AdjustCount { index: usize, delta: i32 },
    SetMaxStack(usize),
    RemoveItem(usize),
    ClearItems,
    CalibrateSignal(u8),
    SetCategory(ItemCategory),
    SetSearchQuery(String),
}

pub type OnContainerComposerAction =
    Rc<dyn Fn(ContainerComposerAction, &mut Window, &mut App) + 'static>;

/// Apply a state mutation in place (returns `true` if the state changed).
pub fn apply_container_mutation(
    state: &mut ContainerComposerState,
    action: &ContainerComposerAction,
) -> bool {
    match action {
        ContainerComposerAction::SetKind(kind) => {
            if state.kind == *kind {
                return false;
            }
            state.kind = *kind;
            let valid = kind.valid_facings();
            if valid.is_empty() {
                state.facing.clear();
            } else if !valid.contains(&state.facing.as_str()) {
                state.facing = kind.default_facing().to_owned();
            }
            true
        }
        ContainerComposerAction::SetFacing(dir) => {
            state.facing = dir.clone();
            true
        }
        ContainerComposerAction::AddItem(raw_id) => {
            let canon = canonical_item_id(raw_id);
            if canon.is_empty() {
                return false;
            }
            let max_s = max_stack_size(&canon) as u32;
            if max_s > 1
                && let Some((_, cnt)) = state.items.iter_mut().find(|(id, _)| id == &canon)
            {
                let max_allowed = (state.kind.slots() as u32) * max_s;
                *cnt = (*cnt + max_s.min(16)).min(max_allowed);
                return true;
            }
            if state.used_slots() >= state.kind.slots() {
                return false;
            }
            let initial = if max_s == 1 { 1 } else { max_s.min(16) };
            state.items.push((canon, initial));
            true
        }
        ContainerComposerAction::AdjustCount { index, delta } => {
            let Some((id, cnt)) = state.items.get_mut(*index) else {
                return false;
            };
            let max_s = max_stack_size(id) as u32;
            let max_allowed = (state.kind.slots() as u32) * max_s;
            let next = (*cnt as i64) + (*delta as i64);
            if next <= 0 {
                state.items.remove(*index);
            } else {
                *cnt = (next as u32).min(max_allowed);
            }
            true
        }
        ContainerComposerAction::SetMaxStack(index) => {
            let Some((id, cnt)) = state.items.get_mut(*index) else {
                return false;
            };
            let max_s = max_stack_size(id) as u32;
            *cnt = max_s;
            true
        }
        ContainerComposerAction::RemoveItem(index) => {
            if *index < state.items.len() {
                state.items.remove(*index);
                true
            } else {
                false
            }
        }
        ContainerComposerAction::ClearItems => {
            if state.items.is_empty() {
                return false;
            }
            state.items.clear();
            true
        }
        ContainerComposerAction::CalibrateSignal(target) => {
            let filler = state
                .items
                .first()
                .map(|(id, _)| id.clone())
                .unwrap_or_else(|| "minecraft:redstone".to_owned());
            state.items = items_for_signal(state.kind.slots(), *target, &filler);
            true
        }
        ContainerComposerAction::SetCategory(cat) => {
            state.category = *cat;
            true
        }
        ContainerComposerAction::SetSearchQuery(q) => {
            state.search_query = q.clone();
            true
        }
        ContainerComposerAction::Dismiss | ContainerComposerAction::Apply => false,
    }
}

struct AnchoredContainerElement {
    anchor: Point<Pixels>,
    container_right: Option<Pixels>,
    max_width: f32,
    max_height: f32,
    content: AnyElement,
}

impl Element for AnchoredContainerElement {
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
        let (_, _, pre_w, _) = crate::palette_composer::clamp_popover_rect(
            self.anchor.x.into(),
            self.anchor.y.into(),
            cr,
            vp_w,
            vp_h,
            self.max_width,
            self.max_height,
            300.0,
            self.max_height,
            pad,
        );

        let avail = Size {
            width: gpui::AvailableSpace::Definite(px(pre_w)),
            height: gpui::AvailableSpace::MinContent,
        };
        let measured = self.content.layout_as_root(avail, window, cx);
        let measured_h: f32 = measured.height.into();
        let (x, y, w, h) = crate::palette_composer::clamp_popover_rect(
            self.anchor.x.into(),
            self.anchor.y.into(),
            cr,
            vp_w,
            vp_h,
            self.max_width,
            self.max_height,
            300.0,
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

/// Render the anchored Container & Comparator Composer popover.
pub fn render_container_composer(
    state: &ContainerComposerState,
    search_input: &Entity<InputState>,
    on_action: OnContainerComposerAction,
) -> AnyElement {
    let signal = state.signal();
    let slots = state.kind.slots();
    let used = state.used_slots();
    let total_items = state.total_item_count();
    let redstone_active = 0xe548_4dffu32;

    // 1. Header bar
    let on_apply_hdr = on_action.clone();
    let on_close_hdr = on_action.clone();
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
                .gap(px(7.0))
                .min_w_0()
                .child(render_item_thumbnail(state.kind.block_id(), 18.0))
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(text_primary()))
                        .child(if state.replace_range.is_some() {
                            format!("Edit {}", state.kind.label())
                        } else {
                            format!("Insert {}", state.kind.label())
                        }),
                )
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(if signal > 0 {
                            rgba(0xe548_4d24)
                        } else {
                            rgba(bg_inset())
                        })
                        .border_1()
                        .border_color(if signal > 0 {
                            rgba(0xe548_4d88)
                        } else {
                            rgba(border_subtle())
                        })
                        .font_family(FONT_MONO)
                        .text_size(px(10.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if signal > 0 {
                            rgba(redstone_active)
                        } else {
                            rgba(text_muted())
                        })
                        .child(format!("SIG {signal}/15")),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id("cont-comp-apply-btn")
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .bg(rgba(semantic_run_bg()))
                        .hover(|s| s.bg(rgba(semantic_run_hover())))
                        .font_family(FONT_SANS)
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(semantic_run_text()))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            on_apply_hdr(ContainerComposerAction::Apply, window, cx);
                        })
                        .child(if state.replace_range.is_some() {
                            "Apply"
                        } else {
                            "Insert"
                        }),
                )
                .child(
                    div()
                        .id("cont-comp-close-btn")
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(rgba(text_muted()))
                        .hover(|s| s.bg(rgba(bg_surface_hover())).text_color(rgba(text_primary())))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            on_close_hdr(ContainerComposerAction::Dismiss, window, cx);
                        })
                        .child("×"),
                ),
        );

    // 2. Container kind selector chips
    let kind_chips: Vec<AnyElement> = ContainerKind::ALL
        .iter()
        .enumerate()
        .map(|(ix, &kind)| {
            let active = state.kind == kind;
            let cb = on_action.clone();
            div()
                .id(SharedString::from(format!("cont-kind-{ix}")))
                .px(px(6.0))
                .py(px(3.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .bg(if active {
                    rgba(accent_soft())
                } else {
                    rgba(bg_inset())
                })
                .border_1()
                .border_color(if active {
                    rgba(border_active())
                } else {
                    rgba(border_subtle())
                })
                .hover(|s| s.bg(rgba(bg_surface_hover())))
                .flex()
                .items_center()
                .gap(px(4.0))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(ContainerComposerAction::SetKind(kind), window, cx);
                })
                .child(render_item_thumbnail(kind.block_id(), 13.0))
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_size(px(10.5))
                        .text_color(if active {
                            rgba(accent_ink())
                        } else {
                            rgba(text_secondary())
                        })
                        .child(kind.label()),
                )
                .into_any_element()
        })
        .collect();

    // 3. Facing + Comparator signal calibration bar
    let valid_facings = state.kind.valid_facings();
    let facing_chips: Vec<AnyElement> = valid_facings
        .iter()
        .enumerate()
        .map(|(ix, &dir)| {
            let active = state.facing == dir;
            let cb = on_action.clone();
            let dir_s = dir.to_owned();
            div()
                .id(SharedString::from(format!("cont-face-{ix}")))
                .px(px(5.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .bg(if active {
                    rgba(accent_invert_bg())
                } else {
                    rgba(bg_inset())
                })
                .border_1()
                .border_color(if active {
                    rgba(border_active())
                } else {
                    rgba(border_subtle())
                })
                .font_family(FONT_MONO)
                .text_size(px(9.5))
                .text_color(if active {
                    rgba(accent_invert_text())
                } else {
                    rgba(text_muted())
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(ContainerComposerAction::SetFacing(dir_s.clone()), window, cx);
                })
                .child(dir)
                .into_any_element()
        })
        .collect();

    let sig_presets: [u8; 7] = [0, 1, 2, 4, 8, 12, 15];
    let sig_chips: Vec<AnyElement> = sig_presets
        .iter()
        .enumerate()
        .map(|(ix, &target)| {
            let active = signal == target;
            let cb = on_action.clone();
            div()
                .id(SharedString::from(format!("cont-sig-{ix}")))
                .px(px(5.5))
                .py(px(2.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .bg(if active {
                    rgba(0xe548_4d30)
                } else {
                    rgba(bg_inset())
                })
                .border_1()
                .border_color(if active {
                    rgba(redstone_active)
                } else {
                    rgba(border_subtle())
                })
                .hover(|s| s.bg(rgba(bg_surface_hover())))
                .font_family(FONT_MONO)
                .text_size(px(9.5))
                .text_color(if active {
                    rgba(redstone_active)
                } else {
                    rgba(text_secondary())
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(ContainerComposerAction::CalibrateSignal(target), window, cx);
                })
                .child(format!("{target}"))
                .into_any_element()
        })
        .collect();

    // 15-segment comparator power bar
    let signal_bar_segments: Vec<AnyElement> = (1u8..=15)
        .map(|lvl| {
            let lit = lvl <= signal;
            let cb = on_action.clone();
            div()
                .id(SharedString::from(format!("cont-sig-bar-{lvl}")))
                .flex_1()
                .h(px(6.0))
                .rounded(px(2.0))
                .cursor_pointer()
                .bg(if lit {
                    rgba(redstone_active)
                } else {
                    rgba(bg_surface())
                })
                .hover(|s| s.bg(rgba(0xe548_4daa)))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(ContainerComposerAction::CalibrateSignal(lvl), window, cx);
                })
                .into_any_element()
        })
        .collect();

    // 4. Current container slot tray
    let slot_rows: Vec<AnyElement> = state
        .items
        .iter()
        .enumerate()
        .map(|(ix, (item_id, count))| {
            let max_s = max_stack_size(item_id);
            let label = pretty_item_label(item_id);
            let cb_m1 = on_action.clone();
            let cb_p1 = on_action.clone();
            let cb_p16 = on_action.clone();
            let cb_max = on_action.clone();
            let cb_rm = on_action.clone();

            div()
                .id(SharedString::from(format!("cont-slot-row-{ix}")))
                .flex_shrink_0()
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
                        .flex_1()
                        .child(render_item_thumbnail(item_id, 18.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .font_family(FONT_SANS)
                                .text_size(px(11.0))
                                .text_color(rgba(text_primary()))
                                .truncate()
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .flex_shrink_0()
                        .child(tiny_step_btn(
                            format!("cont-m1-{ix}"),
                            "-1",
                            move |w, cx| {
                                cb_m1(
                                    ContainerComposerAction::AdjustCount {
                                        index: ix,
                                        delta: -1,
                                    },
                                    w,
                                    cx,
                                );
                            },
                        ))
                        .child(
                            div()
                                .min_w(px(32.0))
                                .text_center()
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(text_primary()))
                                .child(format!("×{count}")),
                        )
                        .child(tiny_step_btn(
                            format!("cont-p1-{ix}"),
                            "+1",
                            move |w, cx| {
                                cb_p1(
                                    ContainerComposerAction::AdjustCount {
                                        index: ix,
                                        delta: 1,
                                    },
                                    w,
                                    cx,
                                );
                            },
                        ))
                        .when(max_s > 1, |el| {
                            el.child(tiny_step_btn(
                                format!("cont-p16-{ix}"),
                                "+16",
                                move |w, cx| {
                                    cb_p16(
                                        ContainerComposerAction::AdjustCount {
                                            index: ix,
                                            delta: 16,
                                        },
                                        w,
                                        cx,
                                    );
                                },
                            ))
                            .child(tiny_step_btn(
                                format!("cont-max-{ix}"),
                                &format!("{max_s}"),
                                move |w, cx| {
                                    cb_max(ContainerComposerAction::SetMaxStack(ix), w, cx);
                                },
                            ))
                        })
                        .child(
                            div()
                                .id(SharedString::from(format!("cont-rm-{ix}")))
                                .px(px(4.0))
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(rgba(text_muted()))
                                .hover(|s| {
                                    s.bg(rgba(bg_surface_hover()))
                                        .text_color(rgba(text_primary()))
                                })
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    cb_rm(ContainerComposerAction::RemoveItem(ix), window, cx);
                                })
                                .child("×"),
                        ),
                )
                .into_any_element()
        })
        .collect();

    let on_clear = on_action.clone();
    let contents_section = div()
        .px(px(12.0))
        .py(px(7.0))
        .border_b_1()
        .border_color(rgba(border_subtle()))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.0))
                        .text_color(rgba(text_muted()))
                        .child(format!(
                            "CONTENTS · {used}/{slots} slots · {total_items} items"
                        )),
                )
                .when(!state.items.is_empty(), |el| {
                    el.child(
                        div()
                            .id("cont-clear-btn")
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .cursor_pointer()
                            .font_family(FONT_SANS)
                            .text_size(px(10.0))
                            .text_color(rgba(text_muted()))
                            .hover(|s| {
                                s.bg(rgba(bg_surface_hover()))
                                    .text_color(rgba(text_primary()))
                            })
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                on_clear(ContainerComposerAction::ClearItems, window, cx);
                            })
                            .child("Clear"),
                    )
                }),
        )
        .child(
            div()
                .id("cont-slots-scroll")
                .max_h(px(112.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .when(slot_rows.is_empty(), |el| {
                    el.child(
                        div()
                            .py(px(8.0))
                            .text_center()
                            .font_family(FONT_SANS)
                            .text_size(px(11.0))
                            .text_color(rgba(text_muted()))
                            .child("Click items below or pick a signal target (0–15)"),
                    )
                })
                .children(slot_rows),
        );

    // 5. Category tabs + searchable item browser grid
    let cat_chips: Vec<AnyElement> = ItemCategory::ALL
        .iter()
        .enumerate()
        .map(|(ix, &cat)| {
            let active = state.category == cat;
            let cb = on_action.clone();
            div()
                .id(SharedString::from(format!("cont-cat-{ix}")))
                .px(px(6.0))
                .py(px(2.5))
                .rounded(px(4.0))
                .cursor_pointer()
                .bg(if active {
                    rgba(accent_invert_bg())
                } else {
                    rgba(bg_inset())
                })
                .border_1()
                .border_color(if active {
                    rgba(border_active())
                } else {
                    rgba(border_subtle())
                })
                .font_family(FONT_SANS)
                .text_size(px(10.0))
                .text_color(if active {
                    rgba(accent_invert_text())
                } else {
                    rgba(text_secondary())
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(ContainerComposerAction::SetCategory(cat), window, cx);
                })
                .child(cat.label())
                .into_any_element()
        })
        .collect();

    let catalog_items = search_items(state.category, &state.search_query, 60);
    let mut item_grid_rows: Vec<AnyElement> = Vec::new();
    for (row_ix, chunk) in catalog_items.chunks(3).enumerate() {
        let mut row_cells: Vec<AnyElement> = Vec::with_capacity(3);
        for (col_ix, entry) in chunk.iter().enumerate() {
            let id_add = entry.id.clone();
            let cb = on_action.clone();
            row_cells.push(
                div()
                    .id(SharedString::from(format!("cont-itm-{row_ix}-{col_ix}")))
                    .flex_1()
                    .min_w_0()
                    .h(px(30.0))
                    .px(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_control()))
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb(ContainerComposerAction::AddItem(id_add.clone()), window, cx);
                    })
                    .child(render_item_thumbnail(&entry.id, 18.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .font_family(FONT_SANS)
                            .text_size(px(10.5))
                            .text_color(rgba(text_primary()))
                            .truncate()
                            .child(entry.label.clone()),
                    )
                    .into_any_element(),
            );
        }
        while row_cells.len() < 3 {
            row_cells.push(div().flex_1().into_any_element());
        }
        item_grid_rows.push(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(4.0))
                .children(row_cells)
                .into_any_element(),
        );
    }

    let browser_section = div()
        .px(px(12.0))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(div().w_full().child(Input::new(search_input)))
        .child(div().flex().flex_wrap().gap(px(3.5)).children(cat_chips))
        .child(
            div()
                .id("cont-item-grid-scroll")
                .h(px(154.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .when(item_grid_rows.is_empty(), |el| {
                    el.child(
                        div()
                            .py(px(18.0))
                            .text_center()
                            .font_family(FONT_SANS)
                            .text_size(px(11.0))
                            .text_color(rgba(text_muted()))
                            .child("No matching items"),
                    )
                })
                .children(item_grid_rows),
        );

    // 6. Live JS preview footer
    let preview_line = state.format_js().replace('\n', " ");
    let preview_short = if preview_line.len() > 68 {
        format!("{}…", &preview_line[..67])
    } else {
        preview_line
    };
    let footer = div()
        .px(px(12.0))
        .py(px(6.0))
        .bg(rgba(bg_panel()))
        .border_t_1()
        .border_color(rgba(border_subtle()))
        .font_family(FONT_MONO)
        .text_size(px(10.0))
        .text_color(rgba(text_muted()))
        .truncate()
        .child(preview_short);

    let on_dismiss_out = on_action.clone();
    let card = div()
        .id("studio-container-composer-card")
        .occlude()
        .w_full()
        .rounded(px(10.0))
        .bg(rgba(bg_overlay()))
        .border_1()
        .border_color(rgba(border_strong()))
        .shadow_xl()
        .overflow_hidden()
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_scroll(|_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down_out(move |_, window, cx| {
            on_dismiss_out(ContainerComposerAction::Dismiss, window, cx);
        })
        .child(header)
        .child(
            div()
                .id("container-composer-body-scroll")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(px(12.0))
                        .py(px(6.0))
                        .border_b_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(div().flex().flex_wrap().gap(px(4.0)).children(kind_chips))
                        .when(!facing_chips.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .font_family(FONT_SANS)
                                            .text_size(px(10.0))
                                            .text_color(rgba(text_muted()))
                                            .child("Facing:"),
                                    )
                                    .children(facing_chips),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .font_family(FONT_SANS)
                                                .text_size(px(10.0))
                                                .text_color(rgba(text_muted()))
                                                .child("Signal:"),
                                        )
                                        .children(sig_chips),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(2.0))
                                        .children(signal_bar_segments),
                                ),
                        ),
                )
                .child(contents_section)
                .child(browser_section),
        )
        .child(footer)
        .into_any_element();

    deferred(AnchoredContainerElement {
        anchor: state.anchor,
        container_right: state.container_right,
        max_width: 472.0,
        max_height: 540.0,
        content: card,
    })
    .with_priority(3)
    .into_any_element()
}

fn tiny_step_btn(
    id: String,
    label: &str,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(id))
        .px(px(4.5))
        .py(px(1.5))
        .rounded(px(3.0))
        .cursor_pointer()
        .bg(rgba(bg_surface()))
        .border_1()
        .border_color(rgba(border_subtle()))
        .hover(|s| {
            s.bg(rgba(bg_surface_hover()))
                .border_color(rgba(border_control()))
        })
        .font_family(FONT_MONO)
        .text_size(px(9.5))
        .text_color(rgba(text_secondary()))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(label.to_owned())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_state(kind: ContainerKind) -> ContainerComposerState {
        ContainerComposerState {
            replace_range: None,
            anchor: point(px(100.0), px(100.0)),
            container_right: None,
            receiver: "b".to_owned(),
            kind,
            coords: "0, 1, 0".to_owned(),
            facing: kind.default_facing().to_owned(),
            custom_name: None,
            color: None,
            items: Vec::new(),
            category: ItemCategory::All,
            search_query: String::new(),
            line_indent: String::new(),
        }
    }

    #[test]
    fn container_composer_calibrates_exact_comparator_signals_and_formats_js() {
        let mut st = sample_state(ContainerKind::Hopper);
        apply_container_mutation(&mut st, &ContainerComposerAction::CalibrateSignal(7));
        assert_eq!(st.signal(), 7);
        let js = st.format_js();
        assert!(js.starts_with("b.setHopper(0, 1, 0, ["), "got {js}");
        assert!(js.ends_with(';'));

        // Switch to Chest and add items
        apply_container_mutation(&mut st, &ContainerComposerAction::ClearItems);
        apply_container_mutation(&mut st, &ContainerComposerAction::SetKind(ContainerKind::Chest));
        apply_container_mutation(
            &mut st,
            &ContainerComposerAction::AddItem("minecraft:diamond".to_owned()),
        );
        apply_container_mutation(
            &mut st,
            &ContainerComposerAction::SetFacing("south".to_owned()),
        );
        let chest_js = st.format_js();
        assert!(
            chest_js.contains("b.setChest(0, 1, 0, [['minecraft:diamond', 16]], { facing: 'south' });"),
            "unexpected js: {chest_js}"
        );
    }

    #[test]
    fn furnace_and_brewing_stand_format_structured_options() {
        let mut furn = sample_state(ContainerKind::Furnace);
        furn.items = vec![
            ("minecraft:raw_iron".to_owned(), 32),
            ("minecraft:coal".to_owned(), 8),
        ];
        let fjs = furn.format_js();
        assert!(fjs.contains("b.setFurnace(0, 1, 0, { input: ['minecraft:raw_iron', 32], fuel: ['minecraft:coal', 8] });"), "got {fjs}");
    }
}
