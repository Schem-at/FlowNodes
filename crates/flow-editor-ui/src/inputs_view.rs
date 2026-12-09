//! Embeddable Flow Inputs panel GPUI view (`"flow.inputs"`).
//!
//! Renders interactive controls for every visible input parameter of a [`FlowDocument`]
//! (numbers with steppers/bars, booleans, enums, Minecraft blocks with `IconProvider`/swatch
//! thumbnails, palettes, strings, sets, and conditional `when` visibility):
//! - Fills its parent (`size_full()`), opens no windows, never mutates global theme state,
//!   and follows `cx.theme()` via [`StudioPalette::from_gpui_theme`] + [`with_palette`].
//! - Responsive down to compact side panels and 1280×720 game overlays.

use std::collections::HashMap;
use std::sync::Arc;

use flow_editor_core::catalog::{PALETTE_PRESETS, catalog};
use flow_editor_core::flow_doc::{
    FlowDocument, FlowField, FlowType, InterfaceItem, is_field_visible,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px, rgba,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};

use crate::code_editor::{ScriptInputsSyncStatus, sync_script_inputs_if_valid};
use crate::icon_provider::{
    IconProvider, SwatchIconProvider, render_block_thumbnail, with_icon_provider,
};
use crate::icons::{StudioIcon, has_studio_assets, icon};
use crate::theme::{
    FONT_MONO, FONT_SANS, StudioPalette, accent_invert_bg, accent_invert_text, bg_inset, bg_panel,
    bg_surface, bg_surface_hover, border_active, border_control, border_strong, border_subtle,
    semantic_modified, semantic_run_bg, semantic_run_hover, semantic_run_text, switch_knob,
    switch_off_track, switch_on_track, text_muted, text_primary, text_secondary, with_palette,
};

/// Events emitted by [`FlowInputsView`] when a parameter changes or the user triggers Save/Run.
#[derive(Clone, Debug)]
pub enum FlowInputsEvent {
    ValueChanged {
        node_id: String,
        field_name: String,
        value: Value,
    },
    /// User clicked the schematic/image/file picker button on a file-backed input.
    PickFile {
        node_id: String,
        field_name: String,
        accept: Vec<String>,
    },
    /// User cleared the attached schematic/image/file on a file-backed input.
    ClearFile {
        node_id: String,
        field_name: String,
    },
    /// User clicked the optional `"Edit"` action on an input row (e.g. website Inspector).
    EditField {
        node_id: String,
    },
    /// User clicked the optional `"Edit Group"` action on a section header.
    EditSection {
        section_id: String,
    },
    ResetDefaults,
    SaveRequested,
    RunRequested,
}

/// Configuration for [`FlowInputsView`].
pub struct FlowInputsOptions {
    pub icons: Arc<dyn IconProvider>,
    pub palette_override: Option<StudioPalette>,
    /// Show the top header bar (`Inputs (N)`, Reset, Save, Run). Set to `false` when embedded
    /// inside a host panel/drawer that already renders its own header chrome.
    pub show_header: bool,
    /// Show the `"Inputs (N)"` title in the panel header. Set to `false` when embedded inside a
    /// dock tab that already displays the title (e.g. `panel-lib`'s `"Inputs (3)"` tab).
    pub show_title: bool,
    pub show_save_button: bool,
    pub show_run_button: bool,
    pub in_world_preview: bool,
    /// Show subtle `"Edit"` / `"Edit Group"` buttons on fields and sections for host inspectors.
    pub show_edit_buttons: bool,
    /// When `true` (default), fills the parent (`size_full()`) with its own scroll container.
    /// When `false`, expands vertically inside an outer scrollable panel.
    pub embedded_scroll: bool,
}

impl Default for FlowInputsOptions {
    fn default() -> Self {
        Self {
            icons: Arc::new(SwatchIconProvider),
            palette_override: None,
            show_header: true,
            show_title: true,
            show_save_button: true,
            show_run_button: true,
            in_world_preview: false,
            show_edit_buttons: false,
            embedded_scroll: true,
        }
    }
}

/// Snapshot of one visible input parameter row.
#[derive(Clone, Debug)]
pub struct InputFieldRow {
    pub node_id: String,
    pub field: FlowField,
    pub value: Option<Value>,
    pub file_path: Option<String>,
    pub is_overridden: bool,
}

/// Collect visible input parameter rows from a [`FlowDocument`], respecting `when` conditions.
pub fn visible_input_rows(flow: &FlowDocument) -> Vec<InputFieldRow> {
    let effective = flow.effective_input_values();
    let mut rows = Vec::new();
    for node in &flow.nodes {
        if node.is_field_node()
            && let Some(field) = node.field()
            && is_field_visible(&field, &effective)
        {
            rows.push(InputFieldRow {
                node_id: node.id.clone(),
                field,
                value: node.effective_value(),
                file_path: node.input_file_path().map(str::to_owned),
                is_overridden: node.is_overridden(),
            });
        }
    }
    rows
}

/// Clamp and step a numeric input value cleanly according to its [`FlowType::Number`] metadata.
pub fn step_number_value(
    current: f64,
    delta_steps: f64,
    min: Option<f64>,
    max: Option<f64>,
    step: Option<f64>,
    integer: Option<bool>,
) -> Value {
    let is_int = integer.unwrap_or(false);
    let step_sz = step.unwrap_or(if is_int { 1.0 } else { 0.5 }).max(1e-6);
    let mut next = current + delta_steps * step_sz;
    if let Some(lo) = min {
        next = next.max(lo);
    }
    if let Some(hi) = max {
        next = next.min(hi);
    }
    if is_int {
        json!(next.round() as i64)
    } else {
        let rounded = (next * 1000.0).round() / 1000.0;
        json!(rounded)
    }
}

/// Embeddable Flow Inputs view displaying live interactive controls for flow parameters.
pub struct FlowInputsView {
    flow: FlowDocument,
    icons: Arc<dyn IconProvider>,
    palette_override: Option<StudioPalette>,
    show_header: bool,
    show_title: bool,
    show_save_button: bool,
    show_run_button: bool,
    in_world_preview: bool,
    show_edit_buttons: bool,
    embedded_scroll: bool,
    dirty: bool,
    active_block_picker: Option<String>,
    block_search_input: Entity<InputState>,
    block_search_query: String,
    text_inputs: HashMap<String, Entity<InputState>>,
    text_inputs_dirty: bool,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FlowInputsEvent> for FlowInputsView {}

impl Focusable for FlowInputsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FlowInputsView {
    pub fn new(
        flow: FlowDocument,
        options: FlowInputsOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let block_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter blocks..."));
        let sub_blk = cx.subscribe_in(
            &block_search_input,
            window,
            |this, inp, ev, _window, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.block_search_query = inp.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );

        let mut view = Self {
            flow,
            icons: options.icons,
            palette_override: options.palette_override,
            show_header: options.show_header,
            show_title: options.show_title,
            show_save_button: options.show_save_button,
            show_run_button: options.show_run_button,
            in_world_preview: options.in_world_preview,
            show_edit_buttons: options.show_edit_buttons,
            embedded_scroll: options.embedded_scroll,
            dirty: false,
            active_block_picker: None,
            block_search_input,
            block_search_query: String::new(),
            text_inputs: HashMap::new(),
            text_inputs_dirty: false,
            focus_handle: cx.focus_handle(),
            _subscriptions: vec![sub_blk],
        };
        view.sync_text_inputs(window, cx);
        view
    }

    pub fn document(&self) -> &FlowDocument {
        &self.flow
    }

    pub fn set_document(
        &mut self,
        flow: FlowDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flow = flow;
        self.active_block_picker = None;
        self.sync_text_inputs(window, cx);
        cx.notify();
    }

    pub fn set_palette_override(&mut self, pal: Option<StudioPalette>, cx: &mut Context<Self>) {
        self.palette_override = pal;
        cx.notify();
    }

    pub fn set_icon_provider(&mut self, icons: Arc<dyn IconProvider>, cx: &mut Context<Self>) {
        self.icons = icons;
        cx.notify();
    }

    pub fn set_embedded_scroll(&mut self, embedded_scroll: bool, cx: &mut Context<Self>) {
        if self.embedded_scroll != embedded_scroll {
            self.embedded_scroll = embedded_scroll;
            cx.notify();
        }
    }

    pub fn set_show_edit_buttons(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_edit_buttons != show {
            self.show_edit_buttons = show;
            cx.notify();
        }
    }

    /// Sync document & dirty state directly from a shared [`flow_workspace::FlowWorkspace`].
    pub fn sync_from_workspace(
        &mut self,
        ws: &flow_workspace::FlowWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flow = ws.document().clone();
        self.dirty = ws.is_dirty();
        self.active_block_picker = None;
        self.sync_text_inputs(window, cx);
        cx.notify();
    }

    /// Sync document & dirty state from a shared [`flow_workspace::FlowWorkspace`] without
    /// requiring a `&mut Window` (e.g. from debounced async tasks); text input controls refresh
    /// automatically on the next render frame.
    pub fn sync_from_workspace_deferred(
        &mut self,
        ws: &flow_workspace::FlowWorkspace,
        cx: &mut Context<Self>,
    ) {
        self.flow = ws.document().clone();
        self.dirty = ws.is_dirty();
        self.active_block_picker = None;
        self.text_inputs_dirty = true;
        cx.notify();
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Synchronize shared workspace unsaved state onto this inputs view.
    pub fn set_dirty(&mut self, dirty: bool, cx: &mut Context<Self>) {
        if self.dirty != dirty {
            self.dirty = dirty;
            cx.notify();
        }
    }

    /// Show or hide the `"Inputs (N)"` header title (useful when a host dock tab already shows it).
    pub fn set_show_title(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_title != show {
            self.show_title = show;
            cx.notify();
        }
    }

    /// Update the attached schematic/image/file path shown on a file-backed input row.
    pub fn set_input_file(
        &mut self,
        node_id: &str,
        path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(node) = self.flow.find_node_mut(node_id) {
            node.set_input_file_path(path);
            self.dirty = true;
            cx.notify();
        }
    }

    /// Reconcile single-script `input.<kind>(...)` declarations from `source` into this view's
    /// [`FlowDocument`] when `source` parses cleanly, preserving values for surviving inputs and
    /// keeping last good inputs untouched while `source` has syntax errors.
    pub fn sync_from_script_source(
        &mut self,
        code_node_id: &str,
        source: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ScriptInputsSyncStatus {
        if let Some(node) = self.flow.find_node_mut(code_node_id) {
            node.set_code(source.to_owned());
        }
        let status = sync_script_inputs_if_valid(&mut self.flow, code_node_id);
        if let ScriptInputsSyncStatus::Synced(ref res) = status
            && res.changed
        {
            self.dirty = true;
            self.active_block_picker = None;
            self.sync_text_inputs(window, cx);
            cx.notify();
        }
        status
    }

    fn sync_text_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.text_inputs_dirty = false;
        self.text_inputs.clear();
        for node in &self.flow.nodes {
            if !node.is_field_node() {
                continue;
            }
            let Some(field) = node.field() else {
                continue;
            };
            if matches!(
                field.field_type,
                FlowType::String { .. } | FlowType::Username { .. }
            ) {
                let nid = node.id.clone();
                let fname = field.name.clone();
                let init_val = node
                    .effective_value()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                let inp = cx.new(|cx| {
                    let mut st = InputState::new(window, cx).placeholder("Value...");
                    st.set_value(init_val, window, cx);
                    st
                });
                let nid_sub = nid.clone();
                let sub = cx.subscribe_in(&inp, window, move |this, inp, ev, _w, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let s = inp.read(cx).value().to_string();
                        this.apply_value(&nid_sub, &fname, Value::String(s), cx);
                    }
                });
                self._subscriptions.push(sub);
                self.text_inputs.insert(nid, inp);
            }
        }
    }

    fn apply_value(
        &mut self,
        node_id: &str,
        field_name: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        if let Some(node) = self.flow.find_node_mut(node_id) {
            node.set_canvas_value(value.clone());
            self.dirty = true;
            cx.emit(FlowInputsEvent::ValueChanged {
                node_id: node_id.to_owned(),
                field_name: field_name.to_owned(),
                value,
            });
            cx.notify();
        }
    }

    fn reset_all_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for node in &mut self.flow.nodes {
            if node.is_field_node() {
                node.reset_to_default();
            }
        }
        self.dirty = true;
        self.sync_text_inputs(window, cx);
        cx.emit(FlowInputsEvent::ResetDefaults);
        cx.notify();
    }

    fn on_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = event.keystroke.modifiers;
        let cmd = mods.platform || mods.control;
        let key = event.keystroke.key.as_str();
        if cmd && !mods.alt && !mods.shift && key.eq_ignore_ascii_case("s") {
            cx.stop_propagation();
            cx.emit(FlowInputsEvent::SaveRequested);
            return;
        }
        if cmd && !mods.alt && key == "enter" {
            cx.stop_propagation();
            cx.emit(FlowInputsEvent::RunRequested);
        }
    }
}

impl Render for FlowInputsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.text_inputs_dirty {
            self.sync_text_inputs(window, cx);
        }
        let pal = self
            .palette_override
            .unwrap_or_else(|| StudioPalette::from_gpui_theme(cx.theme()));
        let rows = visible_input_rows(&self.flow);
        let overridden_count = rows.iter().filter(|r| r.is_overridden).count();
        let has_icons = has_studio_assets(cx);
        let run_label = if self.in_world_preview && !self.show_save_button {
            "Run in World"
        } else {
            "Run"
        };

        with_palette(pal, || {
            with_icon_provider(&self.icons, || {
                let save_fg = if self.dirty {
                    text_primary()
                } else {
                    text_secondary()
                };
                let show_header = self.show_header
                    && (self.show_title
                        || self.dirty
                        || overridden_count > 0
                        || self.show_save_button
                        || self.show_run_button);
                let header = show_header.then(|| {
                    div()
                        .h(px(if self.show_title { 34.0 } else { 30.0 }))
                        .px(px(10.0))
                        .flex_shrink_0()
                        .bg(rgba(bg_panel()))
                        .border_b_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .min_w_0()
                                .when(self.show_title && has_icons, |el| {
                                    el.child(icon(StudioIcon::Sliders, 12.5, text_secondary()))
                                })
                                .when(self.show_title, |el| {
                                    el.child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgba(text_primary()))
                                            .truncate()
                                            .child(format!("Inputs ({})", rows.len())),
                                    )
                                })
                                .when(self.dirty, |el| {
                                    el.child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(rgba(semantic_modified())),
                                    )
                                })
                                .when(!self.show_title && self.dirty, |el| {
                                    el.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgba(text_muted()))
                                            .child("Unsaved"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .flex_shrink_0()
                                .when(overridden_count > 0, |el| {
                                    el.child(
                                        div()
                                            .id("flow-inputs-reset")
                                            .h(px(22.0))
                                            .px(px(6.0))
                                            .rounded(px(4.0))
                                            .cursor_pointer()
                                            .bg(rgba(bg_surface()))
                                            .border_1()
                                            .border_color(rgba(border_control()))
                                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                                            .flex()
                                            .items_center()
                                            .text_size(px(10.5))
                                            .text_color(rgba(text_secondary()))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.reset_all_defaults(window, cx);
                                            }))
                                            .child("Reset"),
                                    )
                                })
                                .when(self.show_save_button, |el| {
                                    el.child(
                                        div()
                                            .id("flow-inputs-save")
                                            .h(px(24.0))
                                            .px(px(6.0))
                                            .rounded(px(5.0))
                                            .cursor_pointer()
                                            .bg(rgba(bg_surface()))
                                            .border_1()
                                            .border_color(rgba(if self.dirty {
                                                border_strong()
                                            } else {
                                                border_control()
                                            }))
                                            .hover(|s| {
                                                s.bg(rgba(bg_surface_hover()))
                                                    .text_color(rgba(text_primary()))
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .text_size(px(10.5))
                                            .font_weight(if self.dirty {
                                                gpui::FontWeight::MEDIUM
                                            } else {
                                                gpui::FontWeight::NORMAL
                                            })
                                            .text_color(rgba(save_fg))
                                            .on_click(cx.listener(|_this, _, _, cx| {
                                                cx.emit(FlowInputsEvent::SaveRequested);
                                            }))
                                            .when(self.dirty, |el| {
                                                el.child(
                                                    div()
                                                        .w(px(5.0))
                                                        .h(px(5.0))
                                                        .flex_shrink_0()
                                                        .rounded_full()
                                                        .bg(rgba(semantic_modified())),
                                                )
                                            })
                                            .when(has_icons, |el| {
                                                el.child(icon(StudioIcon::Save, 10.5, save_fg))
                                            })
                                            .child("Save"),
                                    )
                                })
                                .when(self.show_run_button, |el| {
                                    el.child(
                                        div()
                                            .id("flow-inputs-run")
                                            .h(px(24.0))
                                            .px(px(7.0))
                                            .rounded(px(5.0))
                                            .cursor_pointer()
                                            .bg(rgba(semantic_run_bg()))
                                            .hover(|s| s.bg(rgba(semantic_run_hover())))
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgba(semantic_run_text()))
                                            .on_click(cx.listener(|_this, _, _, cx| {
                                                cx.emit(FlowInputsEvent::RunRequested);
                                            }))
                                            .when(has_icons, |el| {
                                                el.child(icon(
                                                    StudioIcon::Play,
                                                    10.0,
                                                    semantic_run_text(),
                                                ))
                                            })
                                            .child(run_label),
                                    )
                                }),
                        )
                });

                let mut list_items: Vec<gpui::AnyElement> = Vec::new();
                if rows.is_empty() {
                    list_items.push(
                        div()
                            .p(px(14.0))
                            .rounded(px(6.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .text_size(px(11.5))
                            .text_color(rgba(text_muted()))
                            .child("This flow has no exposed input parameters.")
                            .into_any_element(),
                    );
                } else {
                    let mut by_id: HashMap<String, InputFieldRow> = rows
                        .into_iter()
                        .map(|r| (r.node_id.clone(), r))
                        .collect();
                    let iface = self.flow.normalized_interface();
                    let mut row_idx = 0usize;

                    for (sec_idx, item) in iface.inputs.iter().enumerate() {
                        match item {
                            InterfaceItem::Field(r) => {
                                if let Some(row) = by_id.remove(&r.field) {
                                    list_items.push(self.render_row(row_idx, row, cx));
                                    row_idx += 1;
                                }
                            }
                            InterfaceItem::Section { section } => {
                                let mut members = Vec::new();
                                for r in &section.items {
                                    if let Some(row) = by_id.remove(&r.field) {
                                        members.push(self.render_row(row_idx, row, cx));
                                        row_idx += 1;
                                    }
                                }
                                if !members.is_empty() {
                                    let sec_id = section.id.clone();
                                    let sec_label = section.label.to_uppercase();
                                    list_items.push(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(10.0))
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_color(rgba(text_muted()))
                                                            .child(sec_label),
                                                    )
                                                    .when(self.show_edit_buttons, |el| {
                                                        el.child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "finp-edit-sec-{sec_idx}"
                                                                )))
                                                                .cursor_pointer()
                                                                .text_size(px(10.0))
                                                                .text_color(rgba(text_muted()))
                                                                .hover(|s| {
                                                                    s.text_color(rgba(text_primary()))
                                                                })
                                                                .on_click(cx.listener(
                                                                    move |_this, _, _, cx| {
                                                                        cx.emit(
                                                                            FlowInputsEvent::EditSection {
                                                                                section_id: sec_id
                                                                                    .clone(),
                                                                            },
                                                                        );
                                                                    },
                                                                ))
                                                                .child("Edit Group"),
                                                        )
                                                    }),
                                            )
                                            .children(members)
                                            .into_any_element(),
                                    );
                                }
                            }
                        }
                    }
                    // Render any remaining visible field nodes not referenced by `interface`.
                    for node in &self.flow.nodes {
                        if let Some(row) = by_id.remove(&node.id) {
                            list_items.push(self.render_row(row_idx, row, cx));
                            row_idx += 1;
                        }
                    }
                }

                if self.embedded_scroll {
                    let body = div()
                        .id("flow-inputs-scroll")
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_y_scroll()
                        .p(px(10.0))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .children(list_items);

                    div()
                        .id("flow-inputs-view")
                        .size_full()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .bg(rgba(bg_panel()))
                        .font_family(FONT_SANS)
                        .track_focus(&self.focus_handle)
                        .capture_key_down(cx.listener(Self::on_capture_key_down))
                        .children(header)
                        .child(body)
                } else {
                    div()
                        .id("flow-inputs-view")
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .font_family(FONT_SANS)
                        .track_focus(&self.focus_handle)
                        .capture_key_down(cx.listener(Self::on_capture_key_down))
                        .children(header)
                        .children(list_items)
                }
            })
        })
    }
}

impl FlowInputsView {
    fn render_row(&self, idx: usize, row: InputFieldRow, cx: &Context<Self>) -> gpui::AnyElement {
        let label = row
            .field
            .label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| row.field.name.clone());
        let desc = row.field.description.clone();
        let nid = row.node_id.clone();
        let fname = row.field.name.clone();

        let control: gpui::AnyElement = match &row.field.field_type {
            FlowType::Boolean { default } => {
                let on = row
                    .value
                    .as_ref()
                    .and_then(Value::as_bool)
                    .or(*default)
                    .unwrap_or(false);
                let nid_c = nid.clone();
                let fn_c = fname.clone();
                div()
                    .id(SharedString::from(format!("finp-bool-{idx}")))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_value(&nid_c, &fn_c, Value::Bool(!on), cx);
                    }))
                    .child(
                        div()
                            .w(px(32.0))
                            .h(px(18.0))
                            .p(px(2.0))
                            .rounded_full()
                            .bg(rgba(if on {
                                switch_on_track()
                            } else {
                                switch_off_track()
                            }))
                            .flex()
                            .items_center()
                            .when(on, |el| el.justify_end())
                            .child(
                                div()
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .rounded_full()
                                    .bg(rgba(switch_knob())),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.0))
                            .text_color(rgba(text_secondary()))
                            .child(if on { "true" } else { "false" }),
                    )
                    .into_any_element()
            }
            FlowType::Number {
                min,
                max,
                step,
                integer,
                default,
                ..
            } => {
                let cur = row
                    .value
                    .as_ref()
                    .and_then(Value::as_f64)
                    .or(*default)
                    .or(*min)
                    .unwrap_or(0.0);
                let min_v = *min;
                let max_v = *max;
                let step_v = *step;
                let int_v = *integer;
                let formatted = if int_v.unwrap_or(false) {
                    format!("{}", cur.round() as i64)
                } else {
                    format!("{cur:.2}")
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_owned()
                };
                let pct = match (min_v, max_v) {
                    (Some(lo), Some(hi)) if hi > lo => Some(((cur - lo) / (hi - lo)).clamp(0.0, 1.0)),
                    _ => None,
                };
                let nid_dec = nid.clone();
                let fn_dec = fname.clone();
                let nid_inc = nid.clone();
                let fn_inc = fname.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(step_btn(
                                format!("finp-num-dec-{idx}"),
                                "−",
                                cx.listener(move |this, _, _, cx| {
                                    let v = step_number_value(cur, -1.0, min_v, max_v, step_v, int_v);
                                    this.apply_value(&nid_dec, &fn_dec, v, cx);
                                }),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .rounded(px(4.0))
                                    .bg(rgba(bg_inset()))
                                    .border_1()
                                    .border_color(rgba(border_subtle()))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .text_color(rgba(text_primary()))
                                    .child(formatted),
                            )
                            .child(step_btn(
                                format!("finp-num-inc-{idx}"),
                                "+",
                                cx.listener(move |this, _, _, cx| {
                                    let v = step_number_value(cur, 1.0, min_v, max_v, step_v, int_v);
                                    this.apply_value(&nid_inc, &fn_inc, v, cx);
                                }),
                            )),
                    )
                    .when_some(pct, |el, ratio| {
                        el.child(
                            div()
                                .w_full()
                                .h(px(4.0))
                                .rounded_full()
                                .bg(rgba(bg_inset()))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(ratio as f32))
                                        .bg(rgba(accent_invert_bg())),
                                ),
                        )
                    })
                    .into_any_element()
            }
            FlowType::Enum {
                options,
                labels,
                default,
            } => {
                let current = row.value.as_ref().or(default.as_ref());
                let mut chips = div().flex().flex_wrap().gap(px(4.0));
                for (opt_ix, opt) in options.iter().enumerate() {
                    let active = current == Some(opt);
                    let raw = opt
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| opt.to_string());
                    let display = labels
                        .as_ref()
                        .and_then(|m| m.get(&raw).cloned())
                        .unwrap_or(raw);
                    let nid_c = nid.clone();
                    let fn_c = fname.clone();
                    let opt_val = opt.clone();
                    chips = chips.child(
                        div()
                            .id(SharedString::from(format!("finp-enum-{idx}-{opt_ix}")))
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(if active {
                                accent_invert_bg()
                            } else {
                                bg_surface()
                            }))
                            .border_1()
                            .border_color(rgba(if active {
                                border_active()
                            } else {
                                border_control()
                            }))
                            .text_size(px(11.0))
                            .text_color(rgba(if active {
                                accent_invert_text()
                            } else {
                                text_secondary()
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_value(&nid_c, &fn_c, opt_val.clone(), cx);
                            }))
                            .child(display),
                    );
                }
                chips.into_any_element()
            }
            FlowType::Block {
                default,
                tag,
                block_kind,
            } => {
                let cur_block = row
                    .value
                    .as_ref()
                    .and_then(Value::as_str)
                    .or(default.as_deref())
                    .unwrap_or("minecraft:stone")
                    .to_owned();
                let is_open = self.active_block_picker.as_deref() == Some(&nid);
                let nid_toggle = nid.clone();
                let mut col = div().flex().flex_col().gap(px(5.0)).child(
                    div()
                        .id(SharedString::from(format!("finp-blk-{idx}")))
                        .h(px(26.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .bg(rgba(bg_surface()))
                        .border_1()
                        .border_color(rgba(if is_open {
                            border_active()
                        } else {
                            border_control()
                        }))
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.active_block_picker.as_deref() == Some(&nid_toggle) {
                                this.active_block_picker = None;
                            } else {
                                this.active_block_picker = Some(nid_toggle.clone());
                                this.block_search_query.clear();
                                this.block_search_input.update(cx, |inp, cx| {
                                    inp.set_value(String::new(), window, cx);
                                    inp.focus(window, cx);
                                });
                            }
                            cx.notify();
                        }))
                        .child(render_block_thumbnail(&cur_block, 15.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(11.0))
                                .text_color(rgba(text_primary()))
                                .child(cur_block.strip_prefix("minecraft:").unwrap_or(&cur_block).to_owned()),
                        ),
                );
                if is_open {
                    let matches = catalog().search(
                        &self.block_search_query,
                        tag.as_deref(),
                        block_kind.as_deref(),
                        12,
                    );
                    let mut list = div()
                        .p(px(6.0))
                        .rounded(px(5.0))
                        .bg(rgba(bg_inset()))
                        .border_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(Input::new(&self.block_search_input));
                    let mut grid = div().flex().flex_wrap().gap(px(3.0));
                    for (m_ix, entry) in matches.into_iter().enumerate() {
                        let bid = entry.id.to_owned();
                        let nid_c = nid.clone();
                        let fn_c = fname.clone();
                        grid = grid.child(
                            div()
                                .id(SharedString::from(format!("finp-blk-opt-{idx}-{m_ix}")))
                                .px(px(5.0))
                                .py(px(3.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(rgba(bg_surface()))
                                .hover(|s| s.bg(rgba(bg_surface_hover())))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.active_block_picker = None;
                                    this.apply_value(&nid_c, &fn_c, Value::String(bid.clone()), cx);
                                }))
                                .child(render_block_thumbnail(entry.id, 13.0))
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(10.0))
                                        .text_color(rgba(text_secondary()))
                                        .child(entry.display_name.clone()),
                                ),
                        );
                    }
                    list = list.child(grid);
                    col = col.child(list);
                }
                col.into_any_element()
            }
            FlowType::Palette { presets, .. } => {
                let current_name = row.value.as_ref().and_then(Value::as_str).unwrap_or("");
                let allowed: Vec<&str> = presets
                    .as_ref()
                    .map(|p| p.iter().map(String::as_str).collect())
                    .unwrap_or_else(|| PALETTE_PRESETS.iter().map(|p| p.id).collect());
                let mut chips = div().flex().flex_wrap().gap(px(4.0));
                for (p_ix, pid) in allowed.into_iter().take(8).enumerate() {
                    let active = current_name.eq_ignore_ascii_case(pid);
                    let nid_c = nid.clone();
                    let fn_c = fname.clone();
                    let pid_owned = pid.to_owned();
                    chips = chips.child(
                        div()
                            .id(SharedString::from(format!("finp-pal-{idx}-{p_ix}")))
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(if active {
                                accent_invert_bg()
                            } else {
                                bg_surface()
                            }))
                            .border_1()
                            .border_color(rgba(if active {
                                border_active()
                            } else {
                                border_control()
                            }))
                            .text_size(px(10.5))
                            .text_color(rgba(if active {
                                accent_invert_text()
                            } else {
                                text_secondary()
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_value(
                                    &nid_c,
                                    &fn_c,
                                    Value::String(pid_owned.clone()),
                                    cx,
                                );
                            }))
                            .child(pid.to_owned()),
                    );
                }
                chips.into_any_element()
            }
            FlowType::String { .. } | FlowType::Username { .. } => {
                if let Some(inp) = self.text_inputs.get(&nid) {
                    div().w_full().child(Input::new(inp)).into_any_element()
                } else {
                    div().into_any_element()
                }
            }
            FlowType::Set {
                options,
                labels,
                default,
            } => {
                let selected: Vec<String> = row
                    .value
                    .as_ref()
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .or_else(|| default.clone())
                    .unwrap_or_default();
                let mut chips = div().flex().flex_wrap().gap(px(4.0));
                for (opt_ix, opt) in options.iter().enumerate() {
                    let active = selected.iter().any(|s| s == opt);
                    let display = labels
                        .as_ref()
                        .and_then(|m| m.get(opt).cloned())
                        .unwrap_or_else(|| opt.clone());
                    let nid_c = nid.clone();
                    let fn_c = fname.clone();
                    let opt_c = opt.clone();
                    let cur_sel = selected.clone();
                    chips = chips.child(
                        div()
                            .id(SharedString::from(format!("finp-set-{idx}-{opt_ix}")))
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(if active {
                                accent_invert_bg()
                            } else {
                                bg_surface()
                            }))
                            .border_1()
                            .border_color(rgba(if active {
                                border_active()
                            } else {
                                border_control()
                            }))
                            .text_size(px(11.0))
                            .text_color(rgba(if active {
                                accent_invert_text()
                            } else {
                                text_secondary()
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut next = cur_sel.clone();
                                if let Some(pos) = next.iter().position(|s| s == &opt_c) {
                                    next.remove(pos);
                                } else {
                                    next.push(opt_c.clone());
                                }
                                let arr: Vec<Value> = next.into_iter().map(Value::String).collect();
                                this.apply_value(&nid_c, &fn_c, Value::Array(arr), cx);
                            }))
                            .child(display),
                    );
                }
                chips.into_any_element()
            }
            FlowType::Vec3 { default, .. } => {
                let coords: [f64; 3] = row
                    .value
                    .as_ref()
                    .and_then(Value::as_array)
                    .filter(|a| a.len() == 3)
                    .map(|a| {
                        [
                            a[0].as_f64().unwrap_or(0.0),
                            a[1].as_f64().unwrap_or(0.0),
                            a[2].as_f64().unwrap_or(0.0),
                        ]
                    })
                    .or(*default)
                    .unwrap_or([0.0, 0.0, 0.0]);
                let min_v = None;
                let max_v = None;
                let step_v = Some(1.0);
                let int_v = Some(true);
                let mut axis_row = div().flex().items_center().gap(px(4.0));
                for (axis_ix, axis_lbl) in ["X", "Y", "Z"].iter().enumerate() {
                    let v = coords[axis_ix];
                    let formatted = if int_v.unwrap_or(false) {
                        format!("{}", v.round() as i64)
                    } else {
                        format!("{v:.1}")
                            .trim_end_matches('0')
                            .trim_end_matches('.')
                            .to_owned()
                    };
                    let nid_dec = nid.clone();
                    let fn_dec = fname.clone();
                    let nid_inc = nid.clone();
                    let fn_inc = fname.clone();
                    axis_row = axis_row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(step_btn(
                                format!("finp-vec-{idx}-{axis_ix}-dec"),
                                "−",
                                cx.listener(move |this, _, _, cx| {
                                    let mut next = coords;
                                    let nv = step_number_value(v, -1.0, min_v, max_v, step_v, int_v);
                                    next[axis_ix] = nv.as_f64().unwrap_or(v);
                                    this.apply_value(&nid_dec, &fn_dec, json!(next), cx);
                                }),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(24.0))
                                    .rounded(px(4.0))
                                    .bg(rgba(bg_inset()))
                                    .border_1()
                                    .border_color(rgba(border_subtle()))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.5))
                                    .text_color(rgba(text_primary()))
                                    .child(format!("{axis_lbl}:{formatted}")),
                            )
                            .child(step_btn(
                                format!("finp-vec-{idx}-{axis_ix}-inc"),
                                "+",
                                cx.listener(move |this, _, _, cx| {
                                    let mut next = coords;
                                    let nv = step_number_value(v, 1.0, min_v, max_v, step_v, int_v);
                                    next[axis_ix] = nv.as_f64().unwrap_or(v);
                                    this.apply_value(&nid_inc, &fn_inc, json!(next), cx);
                                }),
                            )),
                    );
                }
                axis_row.into_any_element()
            }
            FlowType::Schematic { .. } | FlowType::Image { .. } | FlowType::File { .. } => {
                let (btn_label, accept_exts): (&'static str, Vec<String>) =
                    match &row.field.field_type {
                        FlowType::Schematic { .. } => (
                            "Choose Schematic…",
                            vec![
                                ".schem".into(),
                                ".litematic".into(),
                                ".mcstructure".into(),
                                ".nbt".into(),
                                ".schematic".into(),
                            ],
                        ),
                        FlowType::Image { .. } => (
                            "Choose Image…",
                            vec![
                                ".png".into(),
                                ".jpg".into(),
                                ".jpeg".into(),
                                ".webp".into(),
                                ".gif".into(),
                            ],
                        ),
                        FlowType::File { accept, .. } => (
                            "Choose File…",
                            accept.clone().unwrap_or_else(|| vec!["*/*".into()]),
                        ),
                        _ => ("Choose File…", vec!["*/*".into()]),
                    };
                let attached = row
                    .file_path
                    .as_deref()
                    .or_else(|| {
                        row.value.as_ref().and_then(|v| {
                            v.get("name")
                                .and_then(Value::as_str)
                                .or_else(|| v.as_str())
                        })
                    })
                    .map(|p| {
                        std::path::Path::new(p)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(p)
                            .to_owned()
                    });
                let nid_pick = nid.clone();
                let fn_pick = fname.clone();
                let nid_clr = nid.clone();
                let fn_clr = fname.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id(SharedString::from(format!("finp-file-pick-{idx}")))
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .bg(rgba(bg_surface()))
                                    .border_1()
                                    .border_color(rgba(border_control()))
                                    .hover(|s| {
                                        s.bg(rgba(bg_surface_hover()))
                                            .border_color(rgba(border_strong()))
                                    })
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .text_color(rgba(text_primary()))
                                    .on_click(cx.listener(move |_this, _, _, cx| {
                                        cx.emit(FlowInputsEvent::PickFile {
                                            node_id: nid_pick.clone(),
                                            field_name: fn_pick.clone(),
                                            accept: accept_exts.clone(),
                                        });
                                    }))
                                    .child(btn_label),
                            )
                            .when(attached.is_some(), |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("finp-file-clr-{idx}")))
                                        .h(px(24.0))
                                        .px(px(7.0))
                                        .rounded(px(5.0))
                                        .cursor_pointer()
                                        .bg(rgba(bg_surface()))
                                        .border_1()
                                        .border_color(rgba(border_control()))
                                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                                        .flex()
                                        .items_center()
                                        .text_size(px(10.5))
                                        .text_color(rgba(text_secondary()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_input_file(&nid_clr, None, cx);
                                            cx.emit(FlowInputsEvent::ClearFile {
                                                node_id: nid_clr.clone(),
                                                field_name: fn_clr.clone(),
                                            });
                                        }))
                                        .child("Clear"),
                                )
                            }),
                    )
                    .when_some(attached, |el, fname| {
                        el.child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .text_color(rgba(text_secondary()))
                                .truncate()
                                .child(fname),
                        )
                    })
                    .into_any_element()
            }
            _ => {
                let summary = row
                    .value
                    .as_ref()
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "default".to_owned());
                div()
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(4.0))
                    .bg(rgba(bg_inset()))
                    .font_family(FONT_MONO)
                    .text_size(px(10.5))
                    .text_color(rgba(text_muted()))
                    .truncate()
                    .child(summary)
                    .into_any_element()
            }
        };

        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .pb(px(8.0))
            .border_b_1()
            .border_color(rgba(border_subtle()))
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
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgba(text_primary()))
                                    .child(label),
                            )
                            .when(row.is_overridden, |el| {
                                el.child(
                                    div()
                                        .w(px(5.0))
                                        .h(px(5.0))
                                        .rounded_full()
                                        .bg(rgba(semantic_modified())),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(self.show_edit_buttons, |el| {
                                let nid_edit = nid.clone();
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("finp-edit-{idx}")))
                                        .cursor_pointer()
                                        .text_size(px(10.0))
                                        .text_color(rgba(text_muted()))
                                        .hover(|s| s.text_color(rgba(text_primary())))
                                        .on_click(cx.listener(move |_this, _, _, cx| {
                                            cx.emit(FlowInputsEvent::EditField {
                                                node_id: nid_edit.clone(),
                                            });
                                        }))
                                        .child("Edit"),
                                )
                            })
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(9.5))
                                    .text_color(rgba(text_muted()))
                                    .child(row.field.field_type.display_name()),
                            ),
                    ),
            )
            .when_some(desc.filter(|d| !d.trim().is_empty()), |el, d| {
                el.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgba(text_muted()))
                        .child(d),
                )
            })
            .child(control)
            .into_any_element()
    }
}

fn step_btn(
    id: String,
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(id))
        .w(px(24.0))
        .h(px(24.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .bg(rgba(bg_surface()))
        .border_1()
        .border_color(rgba(border_control()))
        .hover(|s| s.bg(rgba(bg_surface_hover())))
        .flex()
        .items_center()
        .justify_center()
        .font_family(FONT_MONO)
        .text_size(px(12.0))
        .text_color(rgba(text_primary()))
        .on_click(on_click)
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_editor_core::bundle::load_flow_bytes;

    #[test]
    fn step_number_respects_bounds_and_integer_mode() {
        assert_eq!(
            step_number_value(5.0, 1.0, Some(1.0), Some(10.0), Some(2.0), Some(true)),
            json!(7)
        );
        assert_eq!(
            step_number_value(9.0, 2.0, Some(1.0), Some(10.0), Some(2.0), Some(true)),
            json!(10)
        );
        assert_eq!(
            step_number_value(1.0, -3.0, Some(0.0), Some(5.0), Some(0.5), Some(false)),
            json!(0.0)
        );
    }

    #[test]
    fn visible_input_rows_evaluates_when_conditions_on_sample_flows() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../flow-engine/tests/fixtures/flows/examples");
        let path = dir.join("input-output-kitchen-sink.json");
        let bytes = std::fs::read(&path).expect("read kitchen-sink fixture");
        let flow = load_flow_bytes(&bytes).expect("load flow");
        let rows = visible_input_rows(&flow);
        assert!(!rows.is_empty(), "kitchen-sink should expose visible input rows");
    }
}
