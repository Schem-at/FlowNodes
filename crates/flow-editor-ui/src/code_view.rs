//! Embeddable TypeScript / Psychoscript code editor GPUI view (`"flow.code"`).
//!
//! Designed as Thin Slice 1 for `panel-lib`'s `panel_host::register_view("flow.code", ...)`
//! and reusable in any GPUI host:
//! - Fills its parent (`size_full()`), opens no windows, never calls `gpui_component::init`,
//!   and never mutates global theme or global keymaps.
//! - Follows `cx.theme()` automatically (`StudioPalette::from_gpui_theme`), with optional host
//!   palette override, scoped per render via [`with_palette`] and [`with_icon_provider`].
//! - Full code intelligence matching the website: `TsFlowHighlighter`, completions (API, blocks,
//!   items, snippets, local vars), hover docs, signature hints, live `oxc_parser` diagnostics +
//!   runtime error markers, clickable `Ln L:C ↗` error jump, stale-preview banner, inline value
//!   pills & quick-pickers, Format, searchable Reference drawer (`F1` / `Cmd+K`), Save (`Cmd/Ctrl+S`),
//!   and Run (`Cmd/Ctrl+Enter`) wired through [`FlowEditorHost`].

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use flow_editor_core::host::ScriptDocument;
use flow_editor_core::item_catalog::ItemCategory;
use flow_editor_core::preview::BuildSummary;
use flow_editor_core::run_types::{RunStatus, ScriptLineError};
use flow_editor_core::snippets::{FLOW_SNIPPETS, SnippetSession, expand_snippet_template};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, AvailableSpace, Bounds, Context, Element, ElementId, Entity,
    EventEmitter, FocusHandle, Focusable, GlobalElementId, InspectorElementId,
    InteractiveElement as _, IntoElement, KeyDownEvent, LayoutId, MouseMoveEvent,
    ParentElement as _, Pixels, Point, Render, SharedString, Size, StatefulInteractiveElement as _,
    Style, Styled as _, Subscription, Window, canvas, deferred, div, point, px, rgba,
};
use gpui_component::ActiveTheme as _;
use gpui_component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_component::input::{
    Editor, EditorState, InputEvent, InputState, Position, Rope, RopeExt,
};

use crate::code_editor::{
    EditorNodeContext, HoverDocCard, ScriptDiagnosticsSummary, active_signature_hint,
    analyze_flow_script, compute_completions_with_mode, compute_hover_doc_card,
    configure_flow_editor, extract_error_location, line_bounds_at, short_error_reason,
    symbol_at_cursor, try_format_flow_script,
};
use crate::completion_popup::{
    StudioCompletionState, extract_completion_query, render_completion_popup,
};
use crate::container_composer::{
    ContainerComposerAction, ContainerComposerState, ContainerKind, apply_container_mutation,
    render_container_composer,
};
use crate::host::{FlowEditorHost, NoopEditorHost};
use crate::icon_provider::{IconProvider, SwatchIconProvider, with_icon_provider};
use crate::icons::{StudioIcon, has_studio_assets, icon};
use crate::inline_values::{
    InlineLineError, InlineValueCache, InlineValueKind, InlineValueOccurrence,
    InlineValuePickerState, render_inline_value_overlay, render_inline_value_picker,
};
use crate::palette_composer::{
    BlockCategory, PaletteComposerAction, PaletteComposerState, apply_palette_mutation,
    render_palette_composer,
};
use crate::preview_provider::{NoopPreviewProvider, PreviewProvider};
use crate::reference_view::{FlowReferenceEvent, FlowReferenceView};
use crate::theme::{
    FONT_MONO, FONT_SANS, StudioPalette, accent_ink, accent_soft, bg_app, bg_inset, bg_overlay,
    bg_panel, bg_surface, bg_surface_hover, border_active, border_control, border_strong,
    border_subtle, current_palette, semantic_err, semantic_err_bg, semantic_err_border,
    semantic_err_text, semantic_modified, semantic_ok, semantic_run_bg, semantic_run_hover,
    semantic_run_text, semantic_warn, text_muted, text_primary, text_secondary, with_palette,
};

/// Configuration passed by the host when constructing [`FlowCodeEditorView`].
pub struct FlowCodeEditorOptions {
    pub host: Arc<dyn FlowEditorHost>,
    pub icons: Arc<dyn IconProvider>,
    pub preview: Arc<dyn PreviewProvider>,
    pub palette_override: Option<StudioPalette>,
    pub node_context: EditorNodeContext,
    pub font_size: f32,
    pub soft_wrap: bool,
}

impl Default for FlowCodeEditorOptions {
    fn default() -> Self {
        Self {
            host: Arc::new(NoopEditorHost),
            icons: Arc::new(SwatchIconProvider),
            preview: Arc::new(NoopPreviewProvider),
            palette_override: None,
            node_context: EditorNodeContext::default(),
            font_size: 13.0,
            soft_wrap: true,
        }
    }
}

/// Events emitted by [`FlowCodeEditorView`] for GPUI-native host listeners.
#[derive(Clone, Debug)]
pub enum FlowCodeEditorEvent {
    SourceChanged {
        doc_id: String,
        dirty: bool,
    },
    /// Emitted whenever live syntax (`oxc_parser`) or runtime diagnostics change.
    DiagnosticsChanged {
        doc_id: String,
        summary: ScriptDiagnosticsSummary,
    },
    SaveRequested(ScriptDocument),
    RunRequested(ScriptDocument),
}

/// Embeddable TypeScript / Psychoscript editor view built for `panel-lib` and `flow-studio`.
pub struct FlowCodeEditorView {
    doc_id: String,
    title: String,
    subtitle: Option<String>,
    saved_source: String,
    dirty: bool,

    host: Arc<dyn FlowEditorHost>,
    icons: Arc<dyn IconProvider>,
    preview: Arc<dyn PreviewProvider>,
    palette_override: Option<StudioPalette>,

    editor: Entity<EditorState>,
    node_ctx: Arc<RwLock<EditorNodeContext>>,
    diag_summary: ScriptDiagnosticsSummary,
    diag_generation: u64,
    diag_cycle_idx: usize,

    completion_popup: StudioCompletionState,
    snippet_session: Option<SnippetSession>,
    inline_values: InlineValueCache,
    inline_picker: Option<InlineValuePickerState>,
    inline_picker_input: Entity<InputState>,
    palette_composer: Option<PaletteComposerState>,
    palette_composer_input: Entity<InputState>,
    container_composer: Option<ContainerComposerState>,
    container_composer_input: Entity<InputState>,
    hovered_inline_range: Option<Range<usize>>,
    hover_tooltip: Option<(HoverDocCard, Bounds<Pixels>)>,

    reference_open: bool,
    reference_view: Option<Entity<FlowReferenceView>>,

    run_status: RunStatus,
    has_good_preview: bool,
    preview_summary: Option<BuildSummary>,
    dismissed_error_banner: bool,
    status_note: Option<String>,

    font_size: f32,
    soft_wrap: bool,
    header_width: Rc<Cell<f32>>,
    last_snapshot: String,
    suppress_sync: bool,

    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FlowCodeEditorEvent> for FlowCodeEditorView {}

impl Focusable for FlowCodeEditorView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FlowCodeEditorView {
    /// Construct a new embeddable [`FlowCodeEditorView`] ready to mount inside a host panel.
    pub fn new(
        doc: ScriptDocument,
        options: FlowCodeEditorOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let node_ctx = Arc::new(RwLock::new(options.node_context));
        let node_ctx_for_ed = Arc::clone(&node_ctx);
        let initial_source = doc.source.clone();
        let soft_wrap = options.soft_wrap;

        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("typescript")
                .line_number(true)
                .searchable(true)
                .soft_wrap(soft_wrap)
                .folding(true)
                .auto_close(true)
                .smart_indent(true)
                .placeholder("Write Flow TypeScript / Psychoscript...");
            configure_flow_editor(&mut state, node_ctx_for_ed, cx);
            // FlowCodeEditorView renders its own synchronous, theme-matched, viewport-clamped
            // hover doc card instead of gpui-component's timer-delayed markdown HoverPopover.
            state.lsp_mut().hover_provider = None;
            state.set_value(initial_source.clone(), window, cx);
            state
        });

        let inline_picker_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter blocks or hex color...")
        });
        let palette_composer_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search Minecraft blocks..."));
        let container_composer_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search items..."));

        let sub_ed = cx.subscribe_in(&editor, window, |this, ed, event, _window, cx| {
            if matches!(event, InputEvent::Change) && !this.suppress_sync {
                let (updated, cursor) = {
                    let st = ed.read(cx);
                    (st.value().to_string(), st.cursor())
                };
                this.dirty = updated != this.saved_source;
                this.hover_tooltip = None;
                if let Some(sess) = this.snippet_session.as_mut()
                    && !sess.on_document_edit(updated.len(), cursor)
                {
                    this.snippet_session = None;
                }
                this.inline_values.update(&updated);
                let line_count = updated.lines().count().max(1);
                this.schedule_diagnostics(line_count, cx);
                this.refresh_completions_after_edit(&updated, cursor, cx);
                this.host.on_source_changed(&this.doc_id, &updated);
                cx.emit(FlowCodeEditorEvent::SourceChanged {
                    doc_id: this.doc_id.clone(),
                    dirty: this.dirty,
                });
                cx.notify();
            }
        });

        let sub_picker = cx.subscribe_in(
            &inline_picker_input,
            window,
            |this, inp, event, _window, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(picker) = this.inline_picker.as_mut()
                {
                    let val = inp.read(cx).value().to_string();
                    match picker.occurrence.kind {
                        InlineValueKind::Block { .. } => picker.search_query = val,
                        InlineValueKind::Color { .. } => picker.custom_color_text = val,
                        _ => {}
                    }
                    cx.notify();
                }
            },
        );

        let sub_palette = cx.subscribe_in(
            &palette_composer_input,
            window,
            |this, inp, event, _window, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(comp) = this.palette_composer.as_mut()
                {
                    comp.search_query = inp.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        let sub_container = cx.subscribe_in(
            &container_composer_input,
            window,
            |this, inp, event, _window, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(comp) = this.container_composer.as_mut()
                {
                    comp.search_query = inp.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );

        let mut inline_values = InlineValueCache::default();
        inline_values.update(&doc.source);

        let mut view = Self {
            doc_id: doc.id,
            title: doc.title,
            subtitle: doc.subtitle,
            saved_source: doc.source.clone(),
            dirty: false,
            host: options.host,
            icons: options.icons,
            preview: options.preview,
            palette_override: options.palette_override,
            editor,
            node_ctx,
            diag_summary: ScriptDiagnosticsSummary::default(),
            diag_generation: 0,
            diag_cycle_idx: 0,
            completion_popup: StudioCompletionState::new(),
            snippet_session: None,
            inline_values,
            inline_picker: None,
            inline_picker_input,
            palette_composer: None,
            palette_composer_input,
            container_composer: None,
            container_composer_input,
            hovered_inline_range: None,
            hover_tooltip: None,
            reference_open: false,
            reference_view: None,
            run_status: RunStatus::Idle,
            has_good_preview: false,
            preview_summary: None,
            dismissed_error_banner: false,
            status_note: None,
            font_size: options.font_size.clamp(10.0, 22.0),
            soft_wrap: options.soft_wrap,
            header_width: Rc::new(Cell::new(0.0)),
            last_snapshot: doc.source,
            suppress_sync: false,
            focus_handle: cx.focus_handle(),
            _subscriptions: vec![sub_ed, sub_picker, sub_palette, sub_container],
        };
        view.refresh_diagnostics(cx);
        view
    }

    /// Replace the loaded document (e.g. when the player switches scripts in the connector).
    pub fn set_document(
        &mut self,
        doc: ScriptDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.doc_id = doc.id;
        self.title = doc.title;
        self.subtitle = doc.subtitle;
        self.saved_source = doc.source.clone();
        self.last_snapshot = doc.source.clone();
        self.dirty = false;
        self.completion_popup.close();
        self.inline_picker = None;
        self.palette_composer = None;
        self.container_composer = None;
        self.hover_tooltip = None;
        self.snippet_session = None;
        self.run_status = RunStatus::Idle;
        self.has_good_preview = false;
        self.preview_summary = None;
        self.dismissed_error_banner = false;
        self.status_note = None;

        self.suppress_sync = true;
        self.editor.update(cx, |ed, cx| {
            ed.set_value(doc.source.clone(), window, cx);
        });
        self.suppress_sync = false;

        self.inline_values.update(&doc.source);
        self.refresh_diagnostics(cx);
        cx.notify();
    }

    pub fn document(&self, cx: &App) -> ScriptDocument {
        ScriptDocument {
            id: self.doc_id.clone(),
            title: self.title.clone(),
            source: self.source(cx),
            subtitle: self.subtitle.clone(),
        }
    }

    pub fn source(&self, cx: &App) -> String {
        self.editor.read(cx).value().to_string()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn is_reference_open(&self) -> bool {
        self.reference_open
    }

    /// Current live syntax (`oxc_parser`) + runtime diagnostics summary for the open script.
    pub fn diagnostics(&self) -> &ScriptDiagnosticsSummary {
        &self.diag_summary
    }

    /// Update the status bar note shown in the footer (pass `None` to restore shortcut hints).
    pub fn set_status_note(&mut self, note: Option<String>, cx: &mut Context<Self>) {
        self.status_note = note;
        cx.notify();
    }

    /// Mark the current editor buffer as saved (for synchronous hosts or when the async host
    /// confirms the latest buffer has been persisted).
    pub fn mark_saved(&mut self, cx: &mut Context<Self>) {
        let current = self.source(cx);
        self.mark_saved_source(current, cx);
    }

    /// Confirm an asynchronous save of `saved_source`. If the user kept typing while the write
    /// was in flight, `dirty` stays `true` until the newer edits are saved too.
    pub fn mark_saved_source(&mut self, saved_source: String, cx: &mut Context<Self>) {
        let current = self.source(cx);
        self.saved_source = saved_source;
        self.dirty = current != self.saved_source;
        self.status_note = Some("Saved".into());
        cx.notify();
    }

    /// Report that an asynchronous save failed after [`trigger_save`] queued it. Keeps/restores
    /// the dirty indicator and displays the error in the status bar.
    pub fn mark_save_failed(&mut self, err: impl Into<String>, cx: &mut Context<Self>) {
        self.dirty = true;
        self.status_note = Some(format!("Save failed: {}", err.into()));
        cx.notify();
    }

    pub fn set_node_context(&mut self, ctx: EditorNodeContext, cx: &mut Context<Self>) {
        if let Ok(mut guard) = self.node_ctx.write() {
            *guard = ctx;
        }
        self.refresh_diagnostics(cx);
        cx.notify();
    }

    /// Feed execution status from the host's runner (`flow-runner` / web worker) back into
    /// the editor. Automatically updates runtime line markers and stale-preview banners.
    pub fn set_run_status(&mut self, status: RunStatus, cx: &mut Context<Self>) {
        match &status {
            RunStatus::Succeeded { .. } => {
                self.has_good_preview = true;
                self.dismissed_error_banner = false;
            }
            RunStatus::Failed { .. } => {
                self.dismissed_error_banner = false;
            }
            RunStatus::Idle | RunStatus::Running => {}
        }
        self.run_status = status;
        self.refresh_diagnostics(cx);
        cx.notify();
    }

    /// Update the lightweight build summary (dimensions & block count) shown in the status bar.
    pub fn set_preview_summary(&mut self, summary: Option<BuildSummary>, cx: &mut Context<Self>) {
        if summary.is_some() {
            self.has_good_preview = true;
        }
        self.preview_summary = summary;
        cx.notify();
    }

    /// Override the resolved [`StudioPalette`] without mutating global theme state or opening
    /// any overlays (specifically never changes `reference_open`).
    pub fn set_palette_override(&mut self, pal: Option<StudioPalette>, cx: &mut Context<Self>) {
        self.palette_override = pal;
        if let Some(ref_view) = &self.reference_view {
            ref_view.update(cx, |v, cx| v.set_palette_override(pal, cx));
        }
        cx.notify();
    }

    /// Jump the caret and focus the editor at 1-based `(line, col)`.
    pub fn jump_to_location(
        &mut self,
        one_based_line: usize,
        one_based_col: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let src = self.source(cx);
        let lines: Vec<&str> = src.lines().collect();
        let line_count = lines.len().max(1);
        let clamped_ln = one_based_line.clamp(1, line_count);
        let line_chars = lines
            .get(clamped_ln - 1)
            .map(|l| l.chars().count())
            .unwrap_or(0);
        let clamped_col = one_based_col.clamp(1, line_chars + 1);
        let pos = Position {
            line: (clamped_ln - 1) as u32,
            character: (clamped_col - 1) as u32,
        };
        self.editor.update(cx, |ed, cx| {
            ed.focus(window, cx);
            ed.set_cursor_position(pos, window, cx);
        });
        self.status_note = Some(format!("Ln {clamped_ln}:{clamped_col}"));
        cx.notify();
    }

    /// Open the embedded searchable Reference & Guides drawer, optionally pre-focused on a symbol.
    pub fn open_reference(
        &mut self,
        symbol: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.completion_popup.close();
        self.inline_picker = None;
        self.hover_tooltip = None;
        let sym = symbol.map(str::to_owned).or_else(|| {
            let ed = self.editor.read(cx);
            symbol_at_cursor(ed.value().as_ref(), ed.cursor())
        });

        let drawer_w_hint = (self.header_width.get() - 16.0).max(0.0);
        if let Some(view) = &self.reference_view {
            view.update(cx, |v, cx| {
                v.set_panel_width_hint(drawer_w_hint);
                v.open_symbol(sym.as_deref(), window, cx);
            });
        } else {
            let icons = Arc::clone(&self.icons);
            let pal = self.palette_override;
            let view = cx.new(|cx| {
                let mut v = FlowReferenceView::new(sym.as_deref(), icons, true, window, cx);
                v.set_panel_width_hint(drawer_w_hint);
                if let Some(p) = pal {
                    v.set_palette_override(Some(p), cx);
                }
                v
            });
            let sub = cx.subscribe_in(&view, window, |this, _v, ev, window, cx| match ev {
                FlowReferenceEvent::InsertCode(code) => {
                    this.insert_text_at_cursor(code, window, cx);
                    this.reference_open = false;
                    cx.notify();
                }
                FlowReferenceEvent::CopyCode(_) => {}
                FlowReferenceEvent::CloseRequested => {
                    this.reference_open = false;
                    this.editor.update(cx, |ed, cx| ed.focus(window, cx));
                    cx.notify();
                }
            });
            self._subscriptions.push(sub);
            view.update(cx, |v, cx| v.focus_search(window, cx));
            self.reference_view = Some(view);
        }
        self.reference_open = true;
        cx.notify();
    }

    pub fn trigger_save(&mut self, cx: &mut Context<Self>) {
        let caps = self.host.capabilities();
        if !caps.can_save {
            return;
        }
        let doc = self.document(cx);
        match self.host.save_script(&doc) {
            Ok(()) => {
                if caps.async_save {
                    self.status_note = Some("Saving…".into());
                } else {
                    self.saved_source = doc.source.clone();
                    self.dirty = false;
                    self.status_note = Some("Saved".into());
                }
                cx.emit(FlowCodeEditorEvent::SaveRequested(doc));
            }
            Err(err) => {
                self.status_note = Some(format!("Save failed: {err}"));
            }
        }
        cx.notify();
    }

    pub fn trigger_run(&mut self, cx: &mut Context<Self>) {
        if !self.host.capabilities().can_run {
            return;
        }
        let doc = self.document(cx);
        self.run_status = RunStatus::Running;
        self.dismissed_error_banner = false;
        match self.host.run_script(&doc) {
            Ok(()) => {
                cx.emit(FlowCodeEditorEvent::RunRequested(doc));
            }
            Err(err) => {
                let loc = extract_error_location(&err);
                self.run_status = RunStatus::Failed {
                    message: err,
                    location: loc,
                };
                self.refresh_diagnostics(cx);
            }
        }
        cx.notify();
    }

    fn format_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let src = self.source(cx);
        match try_format_flow_script(&src) {
            Ok(formatted) if formatted != src => {
                self.suppress_sync = true;
                self.editor.update(cx, |ed, cx| {
                    ed.set_value(formatted.clone(), window, cx);
                    ed.focus(window, cx);
                });
                self.suppress_sync = false;
                self.dirty = formatted != self.saved_source;
                self.last_snapshot = formatted.clone();
                self.inline_values.update(&formatted);
                self.refresh_diagnostics(cx);
                self.host.on_source_changed(&self.doc_id, &formatted);
                self.status_note = Some("Formatted".into());
            }
            Ok(_) => {
                self.status_note = Some("Already formatted".into());
            }
            Err(err) => {
                self.status_note = Some(format!("Format skipped: {err}"));
            }
        }
        cx.notify();
    }

    fn insert_text_at_cursor(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let item = lsp_types::CompletionItem {
            label: text.to_owned(),
            insert_text: None,
            ..Default::default()
        };
        self.editor.update(cx, |ed, cx| {
            let cur = ed.cursor();
            ed.insert_completion(&item, cur..cur, window, cx);
            ed.focus(window, cx);
        });
    }

    fn is_preview_stale(&self) -> bool {
        is_preview_stale_state(self.has_good_preview, self.diag_summary.errors, &self.run_status)
    }

    fn refresh_diagnostics(&mut self, cx: &mut Context<Self>) {
        let node_ctx = self
            .node_ctx
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let (mut diags, mut summary, total_lines) = {
            let state = self.editor.read(cx);
            let (d, s) = analyze_flow_script(state.text(), &node_ctx);
            (d, s, state.value().lines().count().max(1))
        };

        if let RunStatus::Failed {
            ref message,
            location,
        } = self.run_status
            && let Some((ln_1, col_1)) = location.or_else(|| extract_error_location(message))
        {
            let line_0 = ln_1.clamp(1, total_lines) - 1;
            if !summary.line_errors.iter().any(|e| e.line_0 == line_0) {
                let col_0 = col_1.saturating_sub(1);
                let pos = Position::new(line_0 as u32, col_0 as u32);
                let end_pos = Position::new(line_0 as u32, (col_0 + 1) as u32);
                let short_msg = short_error_reason(message);
                summary.errors += 1;
                summary.positions.push(pos);
                summary.line_errors.push(ScriptLineError {
                    line_0,
                    col_1,
                    message: short_msg.clone(),
                });
                diags.push(
                    Diagnostic::new(pos..end_pos, short_msg)
                        .with_severity(DiagnosticSeverity::Error)
                        .with_source("runtime"),
                );
            }
        }

        let changed = self.diag_summary != summary;
        self.diag_summary = summary;
        self.editor.update(cx, |ed, cx| {
            let rope = ed.text().clone();
            if let Some(set) = ed.diagnostics_mut() {
                set.reset(&rope);
                set.extend(diags);
            }
            cx.notify();
        });
        if changed {
            cx.emit(FlowCodeEditorEvent::DiagnosticsChanged {
                doc_id: self.doc_id.clone(),
                summary: self.diag_summary.clone(),
            });
        }
    }

    fn schedule_diagnostics(&mut self, line_count: usize, cx: &mut Context<Self>) {
        self.diag_generation = self.diag_generation.wrapping_add(1);
        if line_count <= 80 {
            self.refresh_diagnostics(cx);
            return;
        }
        let diag_gen = self.diag_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.diag_generation == diag_gen {
                    view.refresh_diagnostics(cx);
                }
            });
        })
        .detach();
    }

    fn refresh_completions_after_edit(
        &mut self,
        updated: &str,
        cursor: usize,
        cx: &mut Context<Self>,
    ) {
        let was_insertion = updated.len() > self.last_snapshot.len();
        self.last_snapshot = updated.to_owned();

        if cursor == 0 || cursor > updated.len() || !updated.is_char_boundary(cursor) {
            if self.completion_popup.open {
                self.completion_popup.close();
                cx.notify();
            }
            return;
        }
        let prev_ch = updated[..cursor].chars().next_back();
        let should_query = if was_insertion {
            prev_ch.is_some_and(is_popup_trigger_char)
        } else {
            self.completion_popup.open && prev_ch.is_some_and(is_popup_trigger_char)
        };
        if !should_query {
            if self.completion_popup.open {
                self.completion_popup.close();
                cx.notify();
            }
            return;
        }
        if !was_insertion && self.completion_popup.was_dismissed_at(cursor) {
            return;
        }

        let node_ctx = self
            .node_ctx
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let rope = Rope::from(updated);
        let items = compute_completions_with_mode(updated, &rope, cursor, &node_ctx, false);
        let query = extract_completion_query(updated, cursor);
        self.completion_popup.open_with(cursor, query, items);
        if self.completion_popup.open {
            self.hover_tooltip = None;
        }
        cx.notify();
    }

    fn trigger_completions(&mut self, explicit: bool, cx: &mut Context<Self>) {
        let (src, cursor) = {
            let ed = self.editor.read(cx);
            (ed.value().to_string(), ed.cursor())
        };
        let node_ctx = self
            .node_ctx
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let rope = Rope::from(src.as_str());
        let items = compute_completions_with_mode(&src, &rope, cursor, &node_ctx, explicit);
        let query = extract_completion_query(&src, cursor);
        self.completion_popup.open_with(cursor, query, items);
        if self.completion_popup.open {
            self.hover_tooltip = None;
        }
        cx.notify();
    }

    fn accept_completion_at(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.completion_popup.items.get(index).cloned() else {
            return;
        };
        let trigger_offset = self.completion_popup.trigger_offset;
        self.completion_popup.close();

        let snippet_def = item
            .data
            .as_ref()
            .and_then(|d| d.get("snippetTrigger"))
            .and_then(|v| v.as_str())
            .and_then(|trig| FLOW_SNIPPETS.iter().find(|s| s.trigger == trig));

        let prev_suppress = self.suppress_sync;
        self.suppress_sync = true;
        let mut started_session: Option<SnippetSession> = None;

        if let Some(snip) = snippet_def {
            let (src, cur) = {
                let ed = self.editor.read(cx);
                (ed.value().to_string(), ed.cursor())
            };
            let replace_start = item
                .text_edit
                .as_ref()
                .map(|te| {
                    let rope = Rope::from(src.as_str());
                    match te {
                        lsp_types::CompletionTextEdit::Edit(e) => {
                            RopeExt::position_to_offset(&rope, &e.range.start)
                        }
                        lsp_types::CompletionTextEdit::InsertAndReplace(e) => {
                            RopeExt::position_to_offset(&rope, &e.replace.start)
                        }
                    }
                })
                .unwrap_or_else(|| trigger_offset.min(cur))
                .min(cur);
            let (line_start, _) = line_bounds_at(&src, replace_start);
            let line_indent: String = src[line_start..replace_start]
                .chars()
                .take_while(|&c| c == ' ' || c == '\t')
                .collect();
            let expanded = expand_snippet_template(snip.body, replace_start, &line_indent);
            let plain_item = lsp_types::CompletionItem {
                label: expanded.text.clone(),
                insert_text: None,
                ..Default::default()
            };
            self.editor.update(cx, |ed, cx| {
                ed.insert_completion(&plain_item, replace_start..cur, window, cx);
                ed.focus(window, cx);
            });
            let new_len = self.editor.read(cx).value().len();
            if let Some((session, first_stop)) = SnippetSession::start(expanded.stops, new_len) {
                self.editor.update(cx, |ed, cx| {
                    ed.set_selected_range(first_stop, cx);
                });
                started_session = Some(session);
            }
        } else {
            self.editor.update(cx, |ed, cx| {
                let cur = ed.cursor();
                let start = trigger_offset.min(cur);
                ed.insert_completion(&item, start..cur, window, cx);
                ed.focus(window, cx);
            });
        }
        self.suppress_sync = prev_suppress;
        self.snippet_session = started_session;

        let updated = self.source(cx);
        self.dirty = updated != self.saved_source;
        self.inline_values.update(&updated);
        self.last_snapshot = updated.clone();
        self.refresh_diagnostics(cx);
        self.host.on_source_changed(&self.doc_id, &updated);
        cx.notify();
    }

    fn open_inline_picker(
        &mut self,
        occ: InlineValueOccurrence,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.completion_popup.close();
        self.hover_tooltip = None;
        let container_right = Some(self.editor.read(cx).input_bounds().right());
        match occ.kind {
            InlineValueKind::BlockArray {
                blocks,
                quote,
                has_namespace,
                multiline,
                line_indent,
            } => {
                self.inline_picker = None;
                self.container_composer = None;
                self.palette_composer = Some(PaletteComposerState {
                    target_range: occ.range,
                    anchor,
                    container_right,
                    blocks,
                    selected_idx: None,
                    hovered_block: None,
                    category: BlockCategory::All,
                    search_query: String::new(),
                    quote,
                    has_namespace,
                    multiline,
                    line_indent,
                    gradient_steps: 7,
                });
                self.palette_composer_input.update(cx, |inp, cx| {
                    inp.set_value(String::new(), window, cx);
                    inp.focus(window, cx);
                });
                cx.notify();
                return;
            }
            InlineValueKind::ContainerCall {
                receiver,
                method,
                container_block,
                coords,
                facing,
                custom_name,
                color,
                items,
                line_indent,
                editable_in_composer,
                ..
            } => {
                self.inline_picker = None;
                self.palette_composer = None;
                if editable_in_composer {
                    let kind = ContainerKind::from_method_or_block(&method, &container_block);
                    self.container_composer = Some(ContainerComposerState {
                        replace_range: Some(occ.range),
                        anchor,
                        container_right,
                        receiver,
                        kind,
                        coords,
                        facing: facing.unwrap_or_else(|| kind.default_facing().to_owned()),
                        custom_name,
                        color,
                        items,
                        category: ItemCategory::All,
                        search_query: String::new(),
                        line_indent,
                    });
                    self.container_composer_input.update(cx, |inp, cx| {
                        inp.set_value(String::new(), window, cx);
                        inp.focus(window, cx);
                    });
                    cx.notify();
                }
                return;
            }
            InlineValueKind::Block { .. } | InlineValueKind::Color { .. } => {}
            _ => return,
        }
        self.palette_composer = None;
        self.container_composer = None;
        let custom_color_text = match &occ.kind {
            InlineValueKind::Color { rgba: [r, g, b, _], .. } => {
                format!("#{r:02x}{g:02x}{b:02x}")
            }
            _ => String::new(),
        };
        let init_input = custom_color_text.clone();
        self.inline_picker = Some(InlineValuePickerState {
            occurrence: occ,
            anchor,
            search_query: String::new(),
            custom_color_text,
        });
        self.inline_picker_input.update(cx, |inp, cx| {
            inp.set_value(init_input, window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    fn handle_palette_composer_action(
        &mut self,
        action: PaletteComposerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PaletteComposerAction::Close => {
                self.palette_composer = None;
                self.hovered_inline_range = None;
                self.editor.update(cx, |ed, cx| ed.focus(window, cx));
                cx.notify();
            }
            PaletteComposerAction::Apply => {
                if let Some(comp) = self.palette_composer.take() {
                    self.hovered_inline_range = None;
                    let replacement = comp.format_replacement();
                    self.apply_inline_replacement(comp.target_range, replacement, window, cx);
                }
            }
            other => {
                if let Some(comp) = self.palette_composer.as_mut()
                    && apply_palette_mutation(comp, &other)
                {
                    cx.notify();
                }
            }
        }
    }

    fn handle_container_composer_action(
        &mut self,
        action: ContainerComposerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ContainerComposerAction::Dismiss => {
                self.container_composer = None;
                self.hovered_inline_range = None;
                self.editor.update(cx, |ed, cx| ed.focus(window, cx));
                cx.notify();
            }
            ContainerComposerAction::Apply => {
                if let Some(comp) = self.container_composer.take() {
                    self.hovered_inline_range = None;
                    let js = comp.format_js();
                    let range = comp.replace_range.unwrap_or_else(|| {
                        let cur = self.editor.read(cx).cursor();
                        cur..cur
                    });
                    self.apply_inline_replacement(range, js, window, cx);
                }
            }
            other => {
                if let Some(comp) = self.container_composer.as_mut()
                    && apply_container_mutation(comp, &other)
                {
                    cx.notify();
                }
            }
        }
    }

    fn apply_inline_replacement(
        &mut self,
        range: Range<usize>,
        replacement: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = lsp_types::CompletionItem {
            label: replacement,
            insert_text: None,
            ..Default::default()
        };
        self.inline_picker = None;
        self.editor.update(cx, |ed, cx| {
            ed.insert_completion(&item, range, window, cx);
            ed.focus(window, cx);
        });
        cx.notify();
    }

    fn cycle_diagnostic(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.diag_summary.positions.is_empty() {
            return;
        }
        let pos = self.diag_summary.positions[self.diag_cycle_idx % self.diag_summary.positions.len()];
        self.diag_cycle_idx = (self.diag_cycle_idx + 1) % self.diag_summary.positions.len();
        self.jump_to_location(pos.line as usize + 1, pos.character as usize + 1, window, cx);
    }

    /// Capture-phase key handler scoped strictly to this view.
    ///
    /// Crucial for `panel-lib` integration: `Escape` only calls `cx.stop_propagation()` when
    /// an internal overlay (completions, inline picker, reference drawer, or snippet session)
    /// is open. When nothing internal is open, `Escape` propagates so `panel-lib` can close
    /// the overlay normally.
    fn on_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let mods = &ks.modifiers;
        let cmd = mods.platform || mods.control;
        let key = ks.key.as_str();

        // F1 or Cmd/Ctrl+K toggles the Reference drawer.
        if (key == "f1" && !cmd && !mods.alt && !mods.shift)
            || (cmd && !mods.alt && !mods.shift && key.eq_ignore_ascii_case("k"))
        {
            cx.stop_propagation();
            if self.reference_open {
                self.reference_open = false;
                self.editor.update(cx, |ed, cx| ed.focus(window, cx));
                cx.notify();
            } else {
                self.open_reference(None, window, cx);
            }
            return;
        }

        // Save (Cmd/Ctrl+S) and Run (Cmd/Ctrl+Enter)
        if cmd && !mods.alt && !mods.shift && key.eq_ignore_ascii_case("s") {
            cx.stop_propagation();
            self.trigger_save(cx);
            return;
        }
        if cmd && !mods.alt && key == "enter" {
            cx.stop_propagation();
            self.trigger_run(cx);
            return;
        }

        // Format (Shift+Alt+F or Shift+Cmd/Ctrl+F)
        if mods.shift && (mods.alt || cmd) && key.eq_ignore_ascii_case("f") {
            cx.stop_propagation();
            self.format_script(window, cx);
            return;
        }

        // Explicit completions (Ctrl+Space)
        if mods.control && !mods.platform && !mods.alt && key == "space" {
            cx.stop_propagation();
            self.trigger_completions(true, cx);
            return;
        }

        // Font zoom (Cmd/Ctrl +/-/0)
        if cmd && !mods.alt {
            if key == "=" || key == "+" {
                cx.stop_propagation();
                self.font_size = (self.font_size + 1.0).clamp(10.0, 22.0);
                cx.notify();
                return;
            }
            if key == "-" {
                cx.stop_propagation();
                self.font_size = (self.font_size - 1.0).clamp(10.0, 22.0);
                cx.notify();
                return;
            }
            if key == "0" && !mods.shift {
                cx.stop_propagation();
                self.font_size = 13.0;
                cx.notify();
                return;
            }
        }

        // Internal overlay Escape hierarchy (closes inner overlay first; propagates when clear)
        if key == "escape" && !cmd && !mods.alt {
            if self.completion_popup.open {
                let cur = self.editor.read(cx).cursor();
                self.completion_popup.dismiss(Some(cur));
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if self.palette_composer.is_some() {
                self.palette_composer = None;
                self.editor.update(cx, |ed, cx| ed.focus(window, cx));
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if self.container_composer.is_some() {
                self.container_composer = None;
                self.editor.update(cx, |ed, cx| ed.focus(window, cx));
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if self.inline_picker.is_some() {
                self.inline_picker = None;
                self.editor.update(cx, |ed, cx| ed.focus(window, cx));
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if self.reference_open {
                self.reference_open = false;
                self.editor.update(cx, |ed, cx| ed.focus(window, cx));
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if self.snippet_session.is_some() {
                self.snippet_session = None;
                cx.stop_propagation();
                cx.notify();
                return;
            }
            // Nothing open inside the editor: intentionally do NOT stop propagation so
            // panel-lib can close the overlay.
            return;
        }

        // Completion popup navigation & acceptance
        if self.completion_popup.open && !cmd && !mods.alt {
            match key {
                "up" => {
                    self.completion_popup.move_selection(-1);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "down" => {
                    self.completion_popup.move_selection(1);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "pageup" => {
                    self.completion_popup.move_selection(-6);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "pagedown" => {
                    self.completion_popup.move_selection(6);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "enter" | "tab" => {
                    let ix = self.completion_popup.selected_index;
                    self.accept_completion_at(ix, window, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        // Snippet placeholder navigation (Tab / Shift+Tab)
        if !self.completion_popup.open
            && !cmd
            && !mods.alt
            && key == "tab"
            && let Some(mut sess) = self.snippet_session.take()
        {
            let doc_len = self.editor.read(cx).value().len();
            if mods.shift {
                if let Some(range) = sess.prev_stop(doc_len) {
                    self.editor.update(cx, |ed, cx| {
                        ed.set_selected_range(range, cx);
                    });
                    self.snippet_session = Some(sess);
                    cx.stop_propagation();
                    cx.notify();
                }
            } else {
                let (range, finished) = sess.next_stop(doc_len);
                self.editor.update(cx, |ed, cx| {
                    ed.set_selected_range(range, cx);
                });
                if !finished {
                    self.snippet_session = Some(sess);
                }
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    fn on_editor_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reference_open
            || self.completion_popup.open
            || self.inline_picker.is_some()
            || self.palette_composer.is_some()
            || self.container_composer.is_some()
            || self.hovered_inline_range.is_some()
        {
            if self.hover_tooltip.take().is_some() {
                cx.notify();
            }
            return;
        }

        let pos = event.position;
        let hit = {
            let st = self.editor.read(cx);
            if let (Some(text_bounds), Some(visible)) = (st.text_bounds(), st.visible_row_range())
                && text_bounds.contains(&pos)
            {
                let src_shared = st.value();
                let src: &str = src_shared.as_ref();
                find_hovered_ident_in_editor(&st, src, visible, pos)
            } else {
                None
            }
        };

        let Some((tok_range, tok_bounds)) = hit else {
            if self.hover_tooltip.take().is_some() {
                cx.notify();
            }
            return;
        };

        if let Some((existing, existing_bounds)) = &mut self.hover_tooltip
            && existing.range == tok_range
        {
            *existing_bounds = tok_bounds;
            return;
        }

        let src = self.editor.read(cx).value();
        let node_ctx = self
            .node_ctx
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let next = compute_hover_doc_card(src.as_ref(), tok_range.start, &node_ctx)
            .map(|card| (card, tok_bounds));
        if self.hover_tooltip.is_some() || next.is_some() {
            self.hover_tooltip = next;
            cx.notify();
        }
    }
}

fn find_hovered_ident_in_editor(
    st: &EditorState,
    src: &str,
    visible: Range<usize>,
    pos: Point<Pixels>,
) -> Option<(Range<usize>, Bounds<Pixels>)> {
    let bytes = src.as_bytes();
    let pad = px(1.5);
    let mut line_start = 0usize;
    let mut row = 0usize;

    while line_start <= bytes.len() && row < visible.end {
        let mut line_end = line_start;
        while line_end < bytes.len() && bytes[line_end] != b'\n' {
            line_end += 1;
        }
        let next_start = if line_end < bytes.len() {
            line_end + 1
        } else {
            bytes.len() + 1
        };
        let trim_end = if line_end > line_start && bytes[line_end - 1] == b'\r' {
            line_end - 1
        } else {
            line_end
        };

        if row >= visible.start && trim_end > line_start {
            let row_top = st
                .range_to_bounds(&(line_start..line_start))
                .map(|b| b.top());
            let row_bottom = st
                .range_to_bounds(&(trim_end..trim_end))
                .map(|b| b.bottom())
                .or_else(|| {
                    st.range_to_bounds(&(line_start..line_start))
                        .map(|b| b.bottom())
                });
            if let (Some(top), Some(bottom)) = (row_top, row_bottom)
                && pos.y >= top - pad
                && pos.y <= bottom + pad
            {
                let mut i = line_start;
                while i < trim_end {
                    let b = bytes[i];
                    if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
                        let start = i;
                        i += 1;
                        while i < trim_end
                            && (bytes[i].is_ascii_alphanumeric()
                                || bytes[i] == b'_'
                                || bytes[i] == b'$')
                        {
                            i += 1;
                        }
                        if let Some(tb) = st.range_to_bounds(&(start..i))
                            && pos.x >= tb.left() - pad
                            && pos.x <= tb.right() + pad
                            && pos.y >= tb.top() - pad
                            && pos.y <= tb.bottom() + pad
                        {
                            return Some((start..i, tb));
                        }
                    } else {
                        i += 1;
                    }
                }
            }
        }

        line_start = next_start;
        row += 1;
    }
    None
}

fn is_popup_trigger_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '\'' | '"' | '/')
}

/// Pure helper deciding whether the stale-preview banner should appear.
pub(crate) fn is_preview_stale_state(
    has_good_preview: bool,
    syntax_error_count: usize,
    run_status: &RunStatus,
) -> bool {
    has_good_preview && (syntax_error_count > 0 || matches!(run_status, RunStatus::Failed { .. }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeaderLayoutTier {
    /// Wide panel (`>= 640 px`): full toolbar button labels + optional subtitle.
    Wide,
    /// Compact panel (`380..640 px`, e.g. 520 px in-game panel): icon-only Format/Wrap/Docs
    /// and short `"Run"` label so the script title never collapses to `"pi…"`.
    Compact,
    /// Ultra-narrow panel (`< 380 px`): wraps header into two rows.
    Stacked,
}

pub(crate) fn header_layout_tier(width: f32) -> HeaderLayoutTier {
    if width <= 0.0 || width >= 640.0 {
        HeaderLayoutTier::Wide
    } else if width >= 380.0 {
        HeaderLayoutTier::Compact
    } else {
        HeaderLayoutTier::Stacked
    }
}

pub(crate) fn shortcut_hints_for_os(is_macos: bool) -> &'static str {
    if is_macos {
        "⌘S Save · ⌘↵ Run · ⌃Space Complete · F1 Docs"
    } else {
        "Ctrl+S Save · Ctrl+Enter Run · Ctrl+Space Complete · F1 Docs"
    }
}

fn default_shortcut_hints() -> &'static str {
    shortcut_hints_for_os(cfg!(target_os = "macos"))
}

impl Render for FlowCodeEditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self
            .palette_override
            .unwrap_or_else(|| StudioPalette::from_gpui_theme(cx.theme()));
        let caps = self.host.capabilities();
        let preview_caps = self.preview.capabilities();

        // Determine responsive header tier from last measured panel width (falling back to
        // editor bounds or viewport width before the first header paint).
        let measured_w = self.header_width.get();
        let effective_w = if measured_w > 1.0 {
            measured_w
        } else {
            let ed_w: f32 = self.editor.read(cx).input_bounds().size.width.into();
            if ed_w > 1.0 {
                ed_w
            } else {
                window.viewport_size().width.into()
            }
        };
        let tier = header_layout_tier(effective_w);
        let compact_toolbar = tier != HeaderLayoutTier::Wide;
        let stacked_header = tier == HeaderLayoutTier::Stacked;
        let has_icons = has_studio_assets(cx);

        with_palette(pal, || {
            with_icon_provider(&self.icons, || {
                let (sig_hint, cursor_pos, line_count, sel_len) = {
                    let st = self.editor.read(cx);
                    let src = st.value();
                    let sel = st.selected_range();
                    (
                        active_signature_hint(src.as_ref(), st.cursor()),
                        st.cursor_position(),
                        src.as_ref().split('\n').count().max(1),
                        sel.end.saturating_sub(sel.start),
                    )
                };

                let diag = &self.diag_summary;
                let has_diags = !diag.positions.is_empty();
                let (diag_label, diag_color) = if diag.errors > 0 {
                    (
                        format!(
                            "{} err{}",
                            diag.errors,
                            if diag.warnings > 0 {
                                format!(", {} warn", diag.warnings)
                            } else {
                                String::new()
                            }
                        ),
                        semantic_err(),
                    )
                } else if diag.warnings > 0 {
                    (format!("{} warn", diag.warnings), semantic_warn())
                } else {
                    ("OK".to_owned(), semantic_ok())
                };

                let stale = self.is_preview_stale();
                let is_running = matches!(self.run_status, RunStatus::Running);
                let run_label = if is_running {
                    "Running…"
                } else if !compact_toolbar && (caps.in_world_preview || preview_caps.world_preview) {
                    "Run in World"
                } else {
                    "Run"
                };

                let width_cell = self.header_width.clone();
                let weak_for_width = cx.entity().downgrade();
                let width_probe = canvas(
                    move |bounds, _window, cx| {
                        let w: f32 = bounds.size.width.into();
                        if w > 1.0 {
                            let prev = width_cell.get();
                            let prev_tier = header_layout_tier(prev);
                            let next_tier = header_layout_tier(w);
                            width_cell.set(w);
                            if prev_tier != next_tier
                                && let Some(v) = weak_for_width.upgrade()
                            {
                                v.update(cx, |_, cx| cx.notify());
                            }
                        }
                    },
                    |_, _, _, _| {},
                )
                .w_full()
                .h(px(0.0));

                // Compact responsive header bar (adapts cleanly for 520px panels and 1280×720 overlays)
                let header = div()
                    .w_full()
                    .flex_shrink_0()
                    .bg(rgba(bg_panel()))
                    .border_b_1()
                    .border_color(rgba(border_subtle()))
                    .flex()
                    .flex_col()
                    .child(width_probe)
                    .child(
                        div()
                            .min_h(px(36.0))
                            .px(px(10.0))
                            .py(px(if stacked_header { 5.0 } else { 0.0 }))
                            .flex()
                            .when(stacked_header, |el| el.flex_wrap())
                            .items_center()
                            .justify_between()
                            .gap(px(if compact_toolbar { 6.0 } else { 8.0 }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .min_w_0()
                                    .flex_1()
                                    .when(has_icons, |el| {
                                        el.child(icon(StudioIcon::Code, 13.0, text_secondary()))
                                    })
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgba(text_primary()))
                                            .truncate()
                                            .child(self.title.clone()),
                                    )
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
                                    .when(!compact_toolbar, |el| {
                                        el.when_some(self.subtitle.as_ref(), |el, sub| {
                                            el.child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(rgba(text_muted()))
                                                    .truncate()
                                                    .child(sub.clone()),
                                            )
                                        })
                                    })
                                    .child(
                                        div()
                                            .id("flow-code-diag-pill")
                                            .px(px(6.0))
                                            .py(px(2.0))
                                            .flex_shrink_0()
                                            .rounded(px(4.0))
                                            .bg(rgba(bg_inset()))
                                            .border_1()
                                            .border_color(rgba(border_subtle()))
                                            .when(has_diags, |el| {
                                                el.cursor_pointer()
                                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.cycle_diagnostic(window, cx);
                                                    }))
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .text_size(px(10.5))
                                            .font_family(FONT_MONO)
                                            .text_color(rgba(diag_color))
                                            .child(
                                                div()
                                                    .w(px(5.0))
                                                    .h(px(5.0))
                                                    .rounded_full()
                                                    .bg(rgba(diag_color)),
                                            )
                                            .child(diag_label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .flex_shrink_0()
                                    .child(toolbar_btn(
                                        "flow-code-btn-format",
                                        StudioIcon::Wand,
                                        has_icons,
                                        if !compact_toolbar {
                                            Some("Format")
                                        } else if !has_icons {
                                            Some("Fmt")
                                        } else {
                                            None
                                        },
                                        false,
                                        cx.listener(|this, _, window, cx| {
                                            this.format_script(window, cx);
                                        }),
                                    ))
                                    .child(toolbar_btn(
                                        "flow-code-btn-wrap",
                                        StudioIcon::WrapText,
                                        has_icons,
                                        if !compact_toolbar || !has_icons {
                                            Some("Wrap")
                                        } else {
                                            None
                                        },
                                        self.soft_wrap,
                                        cx.listener(|this, _, window, cx| {
                                            this.soft_wrap = !this.soft_wrap;
                                            let next = this.soft_wrap;
                                            this.editor
                                                .update(cx, |ed, cx| ed.set_soft_wrap(next, window, cx));
                                            cx.notify();
                                        }),
                                    ))
                                    .child(toolbar_btn(
                                        "flow-code-btn-docs",
                                        StudioIcon::Book,
                                        has_icons,
                                        if !compact_toolbar || !has_icons {
                                            Some("Docs")
                                        } else {
                                            None
                                        },
                                        self.reference_open,
                                        cx.listener(|this, _, window, cx| {
                                            if this.reference_open {
                                                this.reference_open = false;
                                                this.editor
                                                    .update(cx, |ed, cx| ed.focus(window, cx));
                                                cx.notify();
                                            } else {
                                                this.open_reference(None, window, cx);
                                            }
                                        }),
                                    ))
                                    .when(caps.can_save, |el| {
                                        // Keep Run as the sole primary CTA; style Save as a
                                        // secondary button (subtle dot + brighter text when dirty,
                                        // never a filled white primary pill beside Run).
                                        let save_fg = if self.dirty {
                                            text_primary()
                                        } else {
                                            text_secondary()
                                        };
                                        el.child(
                                            div()
                                                .id("flow-code-btn-save")
                                                .h(px(24.0))
                                                .px(px(7.0))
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
                                                .text_size(px(11.0))
                                                .font_weight(if self.dirty {
                                                    gpui::FontWeight::MEDIUM
                                                } else {
                                                    gpui::FontWeight::NORMAL
                                                })
                                                .text_color(rgba(save_fg))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.trigger_save(cx);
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
                                                    el.child(icon(StudioIcon::Save, 11.5, save_fg))
                                                })
                                                .child("Save"),
                                        )
                                    })
                                    .when(caps.can_run, |el| {
                                        el.child(
                                            div()
                                                .id("flow-code-btn-run")
                                                .h(px(24.0))
                                                .px(px(if compact_toolbar { 7.0 } else { 9.0 }))
                                                .rounded(px(5.0))
                                                .cursor_pointer()
                                                .bg(rgba(semantic_run_bg()))
                                                .hover(|s| s.bg(rgba(semantic_run_hover())))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_size(px(11.0))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(rgba(semantic_run_text()))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.trigger_run(cx);
                                                }))
                                                .when(has_icons, |el| {
                                                    el.child(icon(
                                                        StudioIcon::Play,
                                                        10.5,
                                                        semantic_run_text(),
                                                    ))
                                                })
                                                .child(run_label),
                                        )
                                    }),
                            ),
                    );

                // Stale preview banner (visible whenever a previous good build is shown while code is broken)
                let stale_banner = stale.then(|| {
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .flex_shrink_0()
                        .bg(rgba(bg_inset()))
                        .border_b_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(11.0))
                        .text_color(rgba(semantic_warn()))
                        .child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(rgba(semantic_warn())),
                        )
                        .child("Showing last good preview — fix error to refresh")
                });

                // Runtime error strip with clickable Ln:Col jump
                let error_strip = if !self.dismissed_error_banner {
                    if let RunStatus::Failed {
                        ref message,
                        location,
                    } = self.run_status
                    {
                        let loc = location.or_else(|| extract_error_location(message));
                        let msg = message.clone();
                        Some(
                            div()
                                .px(px(10.0))
                                .py(px(5.0))
                                .flex_shrink_0()
                                .bg(rgba(semantic_err_bg()))
                                .border_t_1()
                                .border_color(rgba(semantic_err_border()))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("flow-code-err-msg")
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .min_w_0()
                                        .flex_1()
                                        .when(loc.is_some(), |el| el.cursor_pointer())
                                        .when_some(loc, |el, (ln, col)| {
                                            el.on_click(cx.listener(move |this, _, window, cx| {
                                                this.jump_to_location(ln, col, window, cx);
                                            }))
                                        })
                                        .child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .flex_shrink_0()
                                                .rounded_full()
                                                .bg(rgba(semantic_err())),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .text_size(px(11.0))
                                                .font_family(FONT_MONO)
                                                .text_color(rgba(semantic_err_text()))
                                                .truncate()
                                                .child(msg),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .flex_shrink_0()
                                        .children(loc.map(|(ln, col)| {
                                            div()
                                                .id("flow-code-err-jump")
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .rounded(px(4.0))
                                                .cursor_pointer()
                                                .bg(rgba(bg_panel()))
                                                .border_1()
                                                .border_color(rgba(semantic_err_border()))
                                                .hover(|s| s.bg(rgba(bg_surface_hover())))
                                                .text_size(px(10.5))
                                                .font_family(FONT_MONO)
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(rgba(semantic_err_text()))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.jump_to_location(ln, col, window, cx);
                                                }))
                                                .child(format!("Ln {ln}:{col} ↗"))
                                        }))
                                        .child(
                                            div()
                                                .id("flow-code-err-dismiss")
                                                .cursor_pointer()
                                                .text_xs()
                                                .text_color(rgba(semantic_err_text()))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.dismissed_error_banner = true;
                                                    cx.notify();
                                                }))
                                                .child("×"),
                                        ),
                                ),
                        )
                    } else {
                        None
                    }
                } else {
                    None
                };

                // Overlays: suppressed whenever the Docs drawer is open so deferred editor
                // overlays (inline chips, completions, hover cards) can never paint over it.
                let show_editor_overlays = !self.reference_open;

                let weak_accept = cx.entity().downgrade();
                let weak_hover = cx.entity().downgrade();
                let weak_dismiss = cx.entity().downgrade();
                let completion_overlay = if show_editor_overlays {
                    render_completion_popup(
                        self.editor.downgrade(),
                        &self.completion_popup,
                        Rc::new(move |ix, window, cx| {
                            if let Some(v) = weak_accept.upgrade() {
                                v.update(cx, |this, cx| this.accept_completion_at(ix, window, cx));
                            }
                        }),
                        Rc::new(move |ix, _window, cx| {
                            if let Some(v) = weak_hover.upgrade() {
                                v.update(cx, |this, cx| {
                                    if this.completion_popup.selected_index != ix {
                                        this.completion_popup.select_index(ix);
                                        cx.notify();
                                    }
                                });
                            }
                        }),
                        Rc::new(move |_window, cx| {
                            if let Some(v) = weak_dismiss.upgrade() {
                                v.update(cx, |this, cx| {
                                    let cur = this.editor.read(cx).cursor();
                                    this.completion_popup.dismiss(Some(cur));
                                    cx.notify();
                                });
                            }
                        }),
                    )
                } else {
                    None
                };

                let mut line_err_map: HashMap<usize, InlineLineError> = HashMap::new();
                for e in &self.diag_summary.line_errors {
                    line_err_map.entry(e.line_0).or_insert_with(|| InlineLineError {
                        col_1: e.col_1,
                        message: e.message.clone(),
                    });
                }
                let empty_inputs = Arc::new(HashMap::new());
                let weak_ic = cx.entity().downgrade();
                let weak_ih = cx.entity().downgrade();
                let weak_ij = cx.entity().downgrade();
                let inline_overlay = if show_editor_overlays {
                    render_inline_value_overlay(
                        self.editor.downgrade(),
                        self.inline_values.occurrences.clone(),
                        empty_inputs.clone(),
                        Arc::new(line_err_map),
                        self.hovered_inline_range.clone(),
                        Rc::new(move |occ, anchor, window, cx| {
                            if let Some(v) = weak_ic.upgrade() {
                                v.update(cx, |this, cx| {
                                    this.open_inline_picker(occ, anchor, window, cx);
                                });
                            }
                        }),
                        Rc::new(move |range, _window, cx| {
                            if let Some(v) = weak_ih.upgrade() {
                                v.update(cx, |this, cx| {
                                    if this.hovered_inline_range != range {
                                        this.hovered_inline_range = range;
                                        if this.hovered_inline_range.is_some() {
                                            this.hover_tooltip = None;
                                        }
                                        cx.notify();
                                    }
                                });
                            }
                        }),
                        Rc::new(|_, _, _| {}),
                        Rc::new(move |ln, col, window, cx| {
                            if let Some(v) = weak_ij.upgrade() {
                                v.update(cx, |this, cx| {
                                    this.jump_to_location(ln, col, window, cx);
                                });
                            }
                        }),
                    )
                } else {
                    None
                };

                let weak_pb = cx.entity().downgrade();
                let weak_pc = cx.entity().downgrade();
                let weak_pd = cx.entity().downgrade();
                let inline_picker_overlay = if show_editor_overlays {
                    self.inline_picker.as_ref().map(|picker| {
                        render_inline_value_picker(
                            picker,
                            &self.inline_picker_input,
                            &self.inline_values.unique_script_blocks,
                            empty_inputs.as_ref(),
                            Rc::new(move |bid, window, cx| {
                                if let Some(v) = weak_pb.upgrade() {
                                    v.update(cx, |this, cx| {
                                        if let Some(p) = &this.inline_picker
                                            && let Some(rep) =
                                                p.occurrence.format_block_replacement(&bid)
                                        {
                                            let range = p.occurrence.range.clone();
                                            this.apply_inline_replacement(range, rep, window, cx);
                                        }
                                    });
                                }
                            }),
                            Rc::new(move |col, window, cx| {
                                if let Some(v) = weak_pc.upgrade() {
                                    v.update(cx, |this, cx| {
                                        if let Some(p) = &this.inline_picker
                                            && let Some(rep) =
                                                p.occurrence.format_color_replacement(col)
                                        {
                                            let range = p.occurrence.range.clone();
                                            this.apply_inline_replacement(range, rep, window, cx);
                                        }
                                    });
                                }
                            }),
                            Rc::new(|_, _, _| {}),
                            Rc::new(move |window, cx| {
                                if let Some(v) = weak_pd.upgrade() {
                                    v.update(cx, |this, cx| {
                                        this.inline_picker = None;
                                        this.editor.update(cx, |ed, cx| ed.focus(window, cx));
                                        cx.notify();
                                    });
                                }
                            }),
                        )
                    })
                } else {
                    None
                };

                let weak_pal = cx.entity().downgrade();
                let palette_composer_overlay = if show_editor_overlays {
                    self.palette_composer.as_ref().map(|comp| {
                        render_palette_composer(
                            comp,
                            &self.palette_composer_input,
                            Rc::new(move |action, window, cx| {
                                if let Some(v) = weak_pal.upgrade() {
                                    v.update(cx, |this, cx| {
                                        this.handle_palette_composer_action(action, window, cx);
                                    });
                                }
                            }),
                        )
                    })
                } else {
                    None
                };

                let weak_cnt = cx.entity().downgrade();
                let container_composer_overlay = if show_editor_overlays {
                    self.container_composer.as_ref().map(|comp| {
                        render_container_composer(
                            comp,
                            &self.container_composer_input,
                            Rc::new(move |action, window, cx| {
                                if let Some(v) = weak_cnt.upgrade() {
                                    v.update(cx, |this, cx| {
                                        this.handle_container_composer_action(action, window, cx);
                                    });
                                }
                            }),
                        )
                    })
                } else {
                    None
                };

                let hover_tooltip_overlay = if show_editor_overlays {
                    self.hover_tooltip.as_ref().map(|(card, tok_bounds)| {
                        let container_bounds = self.editor.read(cx).input_bounds();
                        render_hover_doc_tooltip(card.clone(), *tok_bounds, container_bounds)
                    })
                } else {
                    None
                };

                // Optional toggleable searchable Reference drawer overlaid cleanly inside the panel
                let ref_overlay = if self.reference_open {
                    self.reference_view.as_ref().map(|rv| {
                        div()
                            .id("flow-code-reference-drawer")
                            .absolute()
                            .inset(px(8.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(rgba(border_strong()))
                            .bg(rgba(bg_overlay()))
                            .shadow_xl()
                            .overflow_hidden()
                            .child(rv.clone())
                    })
                } else {
                    None
                };

                // Compact status footer (signature hint / build summary / cursor position)
                let right_summary = self.preview_summary.as_ref().map(|s| {
                    if caps.in_world_preview || preview_caps.world_preview {
                        format!("{} • In World", s.short_label())
                    } else {
                        s.short_label()
                    }
                });
                let footer = div()
                    .h(px(24.0))
                    .px(px(10.0))
                    .flex_shrink_0()
                    .bg(rgba(bg_app()))
                    .border_t_1()
                    .border_color(rgba(border_subtle()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.5))
                            .font_family(FONT_MONO)
                            .text_color(if self.snippet_session.is_some() {
                                rgba(accent_ink())
                            } else if sig_hint.is_some() {
                                rgba(text_primary())
                            } else {
                                rgba(text_muted())
                            })
                            .truncate()
                            .child(if let Some(ref sess) = self.snippet_session {
                                sess.step_label()
                            } else if let Some(hint) = sig_hint {
                                hint
                            } else if let Some(note) = &self.status_note {
                                note.clone()
                            } else {
                                default_shortcut_hints().to_owned()
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(px(10.5))
                            .font_family(FONT_MONO)
                            .text_color(rgba(text_muted()))
                            .when_some(right_summary, |el, s| {
                                el.child(div().text_color(rgba(text_secondary())).child(s))
                            })
                            .child(format!("{line_count} ln"))
                            .when(sel_len > 0, |el| el.child(format!("{sel_len} sel")))
                            .child(format!(
                                "Ln {}, Col {}",
                                cursor_pos.line + 1,
                                cursor_pos.character + 1
                            )),
                    );

                div()
                    .id("flow-code-editor-view")
                    .size_full()
                    .relative()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .bg(rgba(bg_panel()))
                    .font_family(FONT_SANS)
                    .track_focus(&self.focus_handle)
                    .capture_key_down(cx.listener(Self::on_capture_key_down))
                    .child(header)
                    .children(stale_banner)
                    .child(
                        div()
                            .id("flow-code-editor-surface")
                            .flex_1()
                            .min_h(px(80.0))
                            .w_full()
                            .relative()
                            .bg(rgba(bg_panel()))
                            .on_mouse_move(cx.listener(Self::on_editor_mouse_move))
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if !hovered && this.hover_tooltip.take().is_some() {
                                    cx.notify();
                                }
                            }))
                            .child(
                                Editor::new(&self.editor)
                                    .appearance(false)
                                    .bordered(false)
                                    .text_size(px(self.font_size))
                                    .h_full(),
                            )
                            .children(inline_overlay)
                            .children(completion_overlay)
                            .children(inline_picker_overlay)
                            .children(palette_composer_overlay)
                            .children(container_composer_overlay)
                            .children(hover_tooltip_overlay),
                    )
                    .children(error_strip)
                    .child(footer)
                    .children(ref_overlay)
            })
        })
    }
}

fn render_hover_doc_tooltip(
    card: HoverDocCard,
    token_bounds: Bounds<Pixels>,
    container_bounds: Bounds<Pixels>,
) -> AnyElement {
    deferred(FlowHoverTooltipElement {
        card,
        token_bounds,
        container_bounds,
        palette: current_palette(),
        content: None,
    })
    .with_priority(30)
    .into_any_element()
}

struct FlowHoverTooltipElement {
    card: HoverDocCard,
    token_bounds: Bounds<Pixels>,
    container_bounds: Bounds<Pixels>,
    palette: StudioPalette,
    content: Option<AnyElement>,
}

impl Element for FlowHoverTooltipElement {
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
    ) {
        let palette = self.palette;
        let vp = window.viewport_size();
        let has_container = f32::from(self.container_bounds.size.width) > 40.0;
        let min_x = if has_container {
            self.container_bounds.left() + px(8.0)
        } else {
            px(8.0)
        };
        let max_right = if has_container {
            self.container_bounds.right().min(vp.width) - px(8.0)
        } else {
            vp.width - px(8.0)
        };
        let avail_w = f32::from(max_right - min_x).max(200.0);
        let card_max_w = avail_w.min(360.0);

        let mut body = with_palette(palette, || {
            div()
                .id("flow-hover-doc-card")
                .max_w(px(card_max_w))
                .p(px(9.0))
                .rounded(px(6.0))
                .bg(rgba(bg_overlay()))
                .border_1()
                .border_color(rgba(border_strong()))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(5.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(rgba(accent_soft()))
                                .border_1()
                                .border_color(rgba(border_active()))
                                .text_size(px(9.5))
                                .font_family(FONT_SANS)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(accent_ink()))
                                .child(self.card.badge.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(rgba(bg_panel()))
                                .border_1()
                                .border_color(rgba(border_subtle()))
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .text_color(rgba(text_primary()))
                                .whitespace_normal()
                                .child(self.card.signature.clone()),
                        ),
                )
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_size(px(11.0))
                        .text_color(rgba(text_secondary()))
                        .whitespace_normal()
                        .child(self.card.summary.clone()),
                )
                .when_some(self.card.detail.as_ref(), |el, det| {
                    let trimmed = if det.chars().count() > 220 {
                        let prefix: String = det.chars().take(219).collect();
                        format!("{prefix}…")
                    } else {
                        det.clone()
                    };
                    el.child(
                        div()
                            .font_family(FONT_SANS)
                            .text_size(px(10.5))
                            .text_color(rgba(text_muted()))
                            .whitespace_normal()
                            .child(trimmed),
                    )
                })
                .child(
                    div()
                        .pt(px(2.0))
                        .border_t_1()
                        .border_color(rgba(border_subtle()))
                        .font_family(FONT_MONO)
                        .text_size(px(9.5))
                        .text_color(rgba(text_muted()))
                        .child("F1 for full docs & examples"),
                )
                .into_any_element()
        });

        let measured = body.layout_as_root(
            Size {
                width: AvailableSpace::Definite(px(card_max_w)),
                height: AvailableSpace::MinContent,
            },
            window,
            cx,
        );
        let pw = measured.width;
        let ph = measured.height;
        let gap = px(6.0);
        let margin = px(8.0);

        let max_x = (max_right - pw).max(min_x);
        let x = self.token_bounds.left().clamp(min_x, max_x);

        let top_limit = if has_container {
            self.container_bounds.top().max(margin)
        } else {
            margin
        };
        let above_y = self.token_bounds.top() - ph - gap;
        let below_y = self.token_bounds.bottom() + gap;
        let y = if above_y >= top_limit {
            above_y
        } else if below_y + ph + margin <= vp.height {
            below_y
        } else {
            (vp.height - ph - margin).max(margin)
        };

        body.prepaint_at(point(x, y), window, cx);
        self.content = Some(body);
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
        if let Some(content) = self.content.as_mut() {
            content.paint(window, cx);
        }
    }
}

fn toolbar_btn(
    id: &'static str,
    ic: StudioIcon,
    show_icon: bool,
    label: Option<&'static str>,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    // Active toggles (Wrap, Docs) use a quiet tinted/bordered state so orange Run stays primary.
    let fg = if active {
        accent_ink()
    } else {
        text_secondary()
    };
    let icon_only = label.is_none();
    div()
        .id(SharedString::from(id))
        .h(px(24.0))
        .when(icon_only, |el| el.w(px(24.0)).justify_center())
        .when(!icon_only, |el| el.px(px(7.0)))
        .rounded(px(5.0))
        .cursor_pointer()
        .bg(rgba(if active {
            accent_soft()
        } else {
            bg_surface()
        }))
        .border_1()
        .border_color(rgba(if active {
            border_strong()
        } else {
            border_control()
        }))
        .hover(move |s| {
            if active {
                s.opacity(0.92)
            } else {
                s.bg(rgba(bg_surface_hover()))
                    .text_color(rgba(text_primary()))
            }
        })
        .flex()
        .items_center()
        .gap(px(4.0))
        .text_size(px(11.0))
        .font_weight(if active {
            gpui::FontWeight::MEDIUM
        } else {
            gpui::FontWeight::NORMAL
        })
        .text_color(rgba(fg))
        .on_click(on_click)
        .when(show_icon, |el| el.child(icon(ic, 11.5, fg)))
        .when_some(label, |el, text| el.child(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_preview_banner_tracks_prior_good_preview_and_errors() {
        assert!(!is_preview_stale_state(false, 1, &RunStatus::Idle));
        assert!(!is_preview_stale_state(true, 0, &RunStatus::Idle));
        assert!(is_preview_stale_state(true, 1, &RunStatus::Idle));
        assert!(is_preview_stale_state(
            true,
            0,
            &RunStatus::Failed {
                message: "boom".into(),
                location: Some((3, 1)),
            }
        ));
        assert!(!is_preview_stale_state(
            true,
            0,
            &RunStatus::Succeeded {
                summary: "ok".into(),
            }
        ));
    }

    #[test]
    fn symbol_and_short_error_helpers_extract_cleanly() {
        assert_eq!(
            symbol_at_cursor("b.setChest(0, 0, 0)", 5).as_deref(),
            Some("b.setChest")
        );
        assert_eq!(
            short_error_reason("Node Build (build): TypeScript parse error at line 4:10: Unexpected token"),
            "Unexpected token"
        );
    }

    #[test]
    fn scoped_palette_does_not_mutate_global_theme() {
        let before = crate::theme::current_palette().mode;
        let flipped = match before {
            crate::theme::StudioThemeMode::Dark => StudioPalette::light(),
            crate::theme::StudioThemeMode::Light => StudioPalette::dark(),
        };
        let inside = with_palette(flipped, || crate::theme::current_palette().mode);
        assert_eq!(inside, flipped.mode);
        assert_eq!(crate::theme::current_palette().mode, before);
    }

    #[test]
    fn shortcut_hints_use_ctrl_on_windows_and_linux_and_cmd_on_macos() {
        assert!(shortcut_hints_for_os(true).contains("⌘S Save"));
        assert!(shortcut_hints_for_os(true).contains("⌘↵ Run"));
        assert!(shortcut_hints_for_os(false).contains("Ctrl+S Save"));
        assert!(shortcut_hints_for_os(false).contains("Ctrl+Enter Run"));
        assert!(!shortcut_hints_for_os(false).contains('⌘'));
    }

    #[test]
    fn header_layout_tier_switches_to_compact_in_520px_panel() {
        assert_eq!(header_layout_tier(900.0), HeaderLayoutTier::Wide);
        assert_eq!(header_layout_tier(520.0), HeaderLayoutTier::Compact);
        assert_eq!(header_layout_tier(320.0), HeaderLayoutTier::Stacked);
    }
}
