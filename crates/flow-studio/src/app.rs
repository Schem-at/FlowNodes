#[cfg(not(target_arch = "wasm32"))]
use gpui::PathPromptOptions;
use gpui::{
    AppContext, Context, Entity, Focusable as _, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div, px, rgba,
};
use flow_editor_ui::{
    FlowInputsEvent, FlowInputsOptions, FlowInputsView, FlowProblemsEvent, FlowProblemsView,
};
use gpui_component::dock::{DockArea, DockEvent, DockLayout, DockPlacement, InsertTarget, PanelId};
use gpui_component::input::{
    Editor, EditorState, Input, InputEvent, InputState, Rope, Search, ToggleCodeActions,
};
use gpui_graph::{GraphCanvasEvent, GraphCanvasView, GraphHooks, NodeId, Vec2};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::block_icons::render_block_thumbnail;
#[cfg(not(target_arch = "wasm32"))]
use crate::bundle::load_flow_bytes;
#[cfg(target_arch = "wasm32")]
use crate::bundle::pack_flow_bundle;
use crate::catalog::{PALETTE_PRESETS, PaletteChoice, canonical_block_id, catalog};
use crate::code_editor::{
    EditorNodeContext, PortHint, ScriptDiagnosticsSummary, ScriptLineError, active_signature_hint,
    analyze_flow_script, compute_completions_with_mode, compute_delete_lines, compute_line_cut,
    compute_line_paste_offset, configure_flow_editor, current_line_copy_text, duplicate_lines,
    duplicate_lines_up, expand_line_selection, extract_error_location, input_snippet_for_port,
    insert_line_above_edit, is_popup_trigger_char, move_lines, next_occurrence_range,
    toggle_line_comments, try_format_flow_script, word_range_at,
};
use crate::completion_popup::{
    StudioCompletionState, extract_completion_query, render_completion_popup,
};
use crate::dock::{
    GraphDockPanel, PanelVisibility, StudioContentPanel, StudioPanelKind, WorkspacePreset,
    build_preset_layout_for_width, create_studio_dock_area, is_panel_in_dock,
};
use crate::flow_doc::{
    FlowDocument, FlowField, FlowType, InterfaceItem, NodeCategory, NodeTemplate,
    PORT_TYPE_OPTIONS, add_bundle_field, create_node_from_template, extract_node_ports,
    flow_type_from_port_tag, is_field_visible, merge_fields, normalize_interface,
    port_tag_for_flow_type, remove_bundle_field, remove_code_node_port, rename_section,
    reorder_section_member, set_code_node_port, set_node_data_type,
    sync_code_node_ports_from_source, toggle_output_section_bundle, unmerge_section,
    validate_field_name,
};
use crate::host::{InitialContext, SampleEntry, is_web};
use crate::icons::{StudioIcon, icon};
use crate::inline_values::{
    InlineInputAction, InlineInputControlInfo, InlineInputWidget, InlineLineError,
    InlineValueCache, InlineValueKind, InlineValueOccurrence, InlineValuePickerState,
    format_color_as, parse_color_literal, render_color_swatch, render_inline_value_overlay,
    render_inline_value_picker,
};
use crate::node_focus::{
    NodeInputSlot, RunScope, apply_port_overrides_to_flow, build_node_focused_flow,
    format_upstream_port_summary, inspect_node_inputs, is_multi_node_flow,
};
use crate::container_composer::{
    ContainerComposerAction, ContainerComposerState, ContainerKind, apply_container_mutation,
    render_container_composer,
};
use crate::item_icons::{ItemCategory, render_item_thumbnail, search_items};
use crate::palette_composer::{
    BlockCategory, PaletteComposerAction, PaletteComposerState, browse_blocks,
    dedup_preserving_order, generate_oklab_block_gradient, preset_block_list,
    render_palette_composer, sort_blocks_by_hue, sort_blocks_by_lightness,
};
use crate::reference_modal::{
    DocImageEntry, ReferenceModalAction, ReferenceModalState, render_reference_modal,
};
#[cfg(target_arch = "wasm32")]
use crate::host::{FileInputPayload, PickedFile};
use crate::projection::{
    FlowProjectionMap, InlineActionCallback, InlineNodeAction, build_flow_body_renderer,
    build_flow_can_connect_hook, build_flow_section_row_renderer, project_flow_to_graph_with_run,
    sync_graph_to_flow,
};
use crate::runner::FlowRunResult;
#[cfg(not(target_arch = "wasm32"))]
use crate::runner::run_flow_sync;
use crate::snippets::{FLOW_SNIPPETS, SnippetSession, expand_snippet_template};
use crate::theme::*;
use crate::viewers::ViewerData;
#[cfg(not(target_arch = "wasm32"))]
use crate::viewers::decode_artifact_file;
use crate::viewers::panel::{ViewerPanelEvent, ViewerPanelView};

#[derive(Clone, Debug)]
struct AddNodeMenuState {
    screen_pos: Vec2,
    world_pos: Vec2,
}

pub struct FlowStudioView {
    flow: FlowDocument,
    /// Shared headless workspace driving script-to-inputs sync, dirty tracking, waiting state,
    /// problems, and save payloads.
    workspace: flow_workspace::FlowWorkspace,
    /// Shared embeddable Inputs view driven directly by `workspace`.
    inputs_view: Entity<FlowInputsView>,
    /// Shared embeddable Problems view driven directly by `workspace`.
    problems_view: Entity<FlowProblemsView>,
    active_sample_id: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    source_path: Option<PathBuf>,
    flow_id: Option<String>,
    #[allow(dead_code)]
    can_edit: Option<bool>,
    samples: Vec<SampleEntry>,
    projection: Arc<FlowProjectionMap>,
    canvas: Entity<GraphCanvasView>,
    viewer_panel: Entity<ViewerPanelView>,
    /// Shows the selected node's output in Inspect while Run & Outputs has the main viewer.
    inspect_viewer: Entity<ViewerPanelView>,
    // Dockable workspace layout
    dock_area: Entity<DockArea>,
    graph_panel: Entity<GraphDockPanel>,
    code_panel: Entity<StudioContentPanel>,
    inspect_panel: Entity<StudioContentPanel>,
    run_panel: Entity<StudioContentPanel>,
    panel_visibility: PanelVisibility,
    active_preset: Option<WorkspacePreset>,
    /// Prevents programmatic `set_center` calls from clearing `active_preset` via `DockEvent::LayoutChanged`.
    suppress_preset_clear: bool,
    /// Preset to return to when exiting Code focus mode via `← Graph` or `Cmd+Shift+G`.
    return_from_code_preset: Option<WorkspacePreset>,
    // Editor & Inspector inputs
    code_input: Entity<EditorState>,
    completion_popup: StudioCompletionState,
    inline_values: InlineValueCache,
    hovered_inline_range: Option<std::ops::Range<usize>>,
    inline_picker: Option<InlineValuePickerState>,
    inline_picker_input: Entity<InputState>,
    palette_composer: Option<PaletteComposerState>,
    palette_composer_input: Entity<InputState>,
    container_composer: Option<ContainerComposerState>,
    container_composer_input: Entity<InputState>,
    reference_modal: Option<ReferenceModalState>,
    reference_search_input: Entity<InputState>,
    doc_image_cache: HashMap<String, DocImageEntry>,
    diag_generation: u64,
    script_sync_generation: u64,
    last_code_snapshot: String,
    /// Whole-line payload copied/cut via empty-selection `Cmd/Ctrl+C` or `Cmd/Ctrl+X`,
    /// used so `Cmd/Ctrl+V` with empty selection inserts the line above (VS Code convention).
    last_line_clipboard: Option<String>,
    /// Tracked occurrence ranges for sequential `Cmd/Ctrl+D` multi-cursor selection.
    cmd_d_selections: Vec<std::ops::Range<usize>>,
    /// Active snippet tab-stop navigation session (`Tab` / `Shift+Tab` / `Escape`).
    snippet_session: Option<SnippetSession>,
    _keystroke_interceptor: gpui::Subscription,
    editor_node_ctx: Arc<RwLock<EditorNodeContext>>,
    editor_diag_summary: ScriptDiagnosticsSummary,
    editor_diag_jump_ix: usize,
    editor_soft_wrap: bool,
    editor_font_size: f32,
    goto_line_open: bool,
    goto_line_input: Entity<InputState>,
    code_ports_drawer_open: bool,
    dismissed_runtime_error_gen: Option<u64>,
    value_input: Entity<InputState>,
    block_search_input: Entity<InputState>,
    field_name_input: Entity<InputState>,
    field_label_input: Entity<InputState>,
    field_num_min_input: Entity<InputState>,
    field_num_max_input: Entity<InputState>,
    field_num_step_input: Entity<InputState>,
    field_num_default_input: Entity<InputState>,
    field_options_input: Entity<InputState>,
    node_label_input: Entity<InputState>,
    new_port_name_input: Entity<InputState>,
    section_label_input: Entity<InputState>,
    add_node_search_input: Entity<InputState>,
    add_node_search_query: String,
    add_node_category: Option<NodeCategory>,
    ports_editor_open: bool,
    code_editor_expanded: HashSet<String>,
    editing_param_block: Option<(String, String)>,
    editing_port_type: Option<(bool, String)>,
    editing_code_node: Option<String>,
    editing_value_node: Option<String>,
    editing_node_id: Option<String>,
    editing_section_id: Option<String>,
    field_name_error: Option<String>,
    block_search_query: String,
    suppress_editor_sync: bool,
    // Studio UI state
    run_scope: RunScope,
    node_port_overrides: HashMap<(String, String), Value>,
    run_inputs_collapsed: bool,
    code_inputs_drawer_open: bool,
    /// Set when the user explicitly triggers Run while required inputs are unset; cleared once
    /// all required inputs are filled or a run begins. Auto-run keeps this false.
    missing_inputs_prompted: bool,
    /// True when the viewport is narrower than 680 px (e.g. phone screens): switches toolbar
    /// to a compact non-overlapping layout and stacks dock splits vertically.
    is_narrow_viewport: bool,
    fp_immersive_mode: bool,
    fp_inputs_open: bool,
    selected_output_key: Option<String>,
    add_menu: Option<AddNodeMenuState>,
    examples_menu_open: bool,
    auto_run: bool,
    run_generation: u64,
    is_running: bool,
    /// An edit arrived while a run was under way: run once more, with the newest state, when it ends.
    run_queued: bool,
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    is_saving: bool,
    dirty: bool,
    last_run: Option<FlowRunResult>,
    input_file_previews: HashMap<String, ViewerData>,
    #[cfg(target_arch = "wasm32")]
    uploaded_files: HashMap<String, PickedFile>,
    status: String,
}

impl FlowStudioView {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new(initial_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let initial = crate::host::load_native_initial_context(initial_path);
        Self::new_from_context(initial, window, cx)
    }

    #[cfg(target_arch = "wasm32")]
    pub fn new_web(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = InitialContext {
            flow: crate::host::builtin_starter_flow(),
            active_sample_id: None,
            flow_id: None,
            can_edit: Some(true),
            samples: Vec::new(),
            status: Some(if crate::host::has_bridge() {
                "Loading flow from Flow Studio host...".to_owned()
            } else {
                "Loaded starter flow (standalone mode)".to_owned()
            }),
            resource_pack_url: None,
            theme: None,
            theme_colors: None,
        };
        let studio = Self::new_from_context(placeholder, window, cx);
        if crate::host::has_bridge() {
            cx.spawn_in(window, async move |this, cx| {
                let ctx = crate::host::web_get_initial_context().await;
                let _ = this.update_in(cx, |studio, window, cx| {
                    studio.apply_initial_context(ctx, window, cx);
                });
            })
            .detach();
        } else {
            // Standalone mode: prefetch default `/pack.zip`.
            cx.spawn(async move |this, cx| {
                if crate::viewers::schematic::prefetch_web_resource_pack("/pack.zip".to_owned())
                    .await
                {
                    let _ = this.update(cx, |studio, cx| {
                        studio.viewer_panel.update(cx, |_, cx| cx.notify());
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        studio
    }

    fn new_from_context(initial: InitialContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let flow = initial.flow;
        let (graph, map) = project_flow_to_graph_with_run(&flow, None);
        let projection = Arc::new(map);
        let hooks = GraphHooks {
            can_connect: Some(build_flow_can_connect_hook(projection.clone())),
            ..Default::default()
        };
        let inline_cb = Self::make_inline_action_callback(cx);
        let body_renderer = build_flow_body_renderer(projection.clone(), inline_cb.clone());
        let section_row_renderer =
            build_flow_section_row_renderer(projection.clone(), inline_cb);

        let canvas = cx.new(|cx| {
            let mut view = GraphCanvasView::new(graph, cx);
            view.theme.font_family = Some(FONT_SANS.into());
            view.theme.mono_font_family = Some(FONT_MONO.into());
            view.set_hooks(hooks);
            view.set_body_renderer(body_renderer);
            view.set_section_row_renderer(section_row_renderer);
            view
        });

        let viewer_panel = cx.new(ViewerPanelView::new);
        cx.subscribe_in(
            &viewer_panel,
            window,
            |this, _vp, event: &ViewerPanelEvent, window, cx| match event {
                ViewerPanelEvent::EnterImmersive => {
                    this.enter_fp_immersive(window, cx);
                }
                ViewerPanelEvent::ExitImmersive => {
                    this.exit_fp_immersive(cx);
                }
                ViewerPanelEvent::SnapshotTaken => {}
            },
        )
        .detach();
        let inspect_viewer = cx.new(ViewerPanelView::new_snapshot);
        cx.subscribe_in(
            &inspect_viewer,
            window,
            |this, _vp, event: &ViewerPanelEvent, window, cx| match event {
                ViewerPanelEvent::EnterImmersive => {
                    this.enter_fp_immersive(window, cx);
                }
                ViewerPanelEvent::ExitImmersive => {
                    this.exit_fp_immersive(cx);
                }
                // It drew through the shared 3D view: the main viewer draws its own again.
                ViewerPanelEvent::SnapshotTaken => {
                    this.viewer_panel.update(cx, |_, cx| cx.notify());
                }
            },
        )
        .detach();

        let editor_node_ctx = Arc::new(RwLock::new(EditorNodeContext::default()));
        let editor_ctx_for_state = editor_node_ctx.clone();
        let code_input = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("typescript")
                .line_number(true)
                .searchable(true)
                .soft_wrap(true)
                .folding(true)
                .auto_close(true)
                .smart_indent(true)
                .placeholder("Select a code node to edit TypeScript / Psychoscript...");
            configure_flow_editor(&mut state, editor_ctx_for_state, cx);
            state
        });
        let value_input = cx.new(|cx| InputState::new(window, cx).placeholder("Field value..."));
        let block_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search Minecraft blocks..."));
        let field_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("field_name"));
        let field_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Display label"));
        let field_num_min_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("none"));
        let field_num_max_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("none"));
        let field_num_step_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("1"));
        let field_num_default_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        let field_options_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("opt1, opt2, opt3"));
        let node_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Node label"));
        let new_port_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("port_name"));
        let section_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Section title"));
        let add_node_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search nodes..."));
        let goto_line_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Line number (e.g. 42)"));
        let inline_picker_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search blocks or #hex / rgb(...)"));
        let palette_composer_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search blocks to add (Enter adds first match)...")
        });
        let container_composer_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search items (diamond, redstone, disc, planks)...")
        });
        let reference_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search API, guides, or intent (e.g. hollow, gradient, erode)...")
        });

        cx.subscribe_in(
            &goto_line_input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let raw = input.read(cx).value().trim().to_owned();
                    if let Ok(line_num) = raw.parse::<usize>()
                        && line_num > 0
                    {
                        this.goto_line_open = false;
                        this.jump_to_code_line(line_num, window, cx);
                    }
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &canvas,
            window,
            |this, canvas, event: &GraphCanvasEvent, window, cx| match event {
                GraphCanvasEvent::GraphChanged => {
                    sync_graph_to_flow(&canvas.read(cx).graph, &this.projection, &mut this.flow);
                    this.add_menu = None;
                    this.examples_menu_open = false;
                    this.mark_dirty();
                    cx.notify();
                }
                GraphCanvasEvent::SelectionChanged => {
                    this.add_menu = None;
                    this.examples_menu_open = false;
                    this.sync_inspector_from_selection(window, cx);
                    // When a custom code node is clicked while the Code panel is docked in a
                    // tabbed pane (e.g. Studio/Split), bring the Code tab forward seamlessly.
                    let selected_code_id = {
                        let sel = &canvas.read(cx).graph.selection.nodes;
                        if sel.len() == 1 {
                            sel.iter().next().and_then(|nid| {
                                let sid = nid.as_str();
                                this.flow
                                    .find_node(sid)
                                    .filter(|n| n.node_type == "code" && !n.is_preset_node())
                                    .map(|_| sid.to_owned())
                            })
                        } else {
                            None
                        }
                    };
                    if selected_code_id.is_some()
                        && is_panel_in_dock(this.dock_area.read(cx), &this.code_panel)
                    {
                        this.focus_panel(StudioPanelKind::Code, window, cx);
                    }
                    cx.notify();
                }
                GraphCanvasEvent::NodeDoubleClicked(id) => {
                    this.add_menu = None;
                    this.examples_menu_open = false;
                    let sid = id.as_str().to_owned();
                    let is_code = this
                        .flow
                        .find_node(&sid)
                        .is_some_and(|n| n.node_type == "code");
                    if is_code {
                        this.enter_code_focus(sid, window, cx);
                    } else {
                        this.focus_panel(StudioPanelKind::Inspect, window, cx);
                        this.sync_inspector_from_selection(window, cx);
                        cx.notify();
                    }
                }
                GraphCanvasEvent::SectionCollapseToggled { .. } => {
                    sync_graph_to_flow(&canvas.read(cx).graph, &this.projection, &mut this.flow);
                    cx.notify();
                }
                GraphCanvasEvent::CanvasContextMenu {
                    screen_pos,
                    world_pos,
                } => {
                    this.open_add_node_menu(*screen_pos, *world_pos, window, cx);
                }
                GraphCanvasEvent::NodeContextMenu { .. } => {
                    this.add_menu = None;
                    this.examples_menu_open = false;
                    this.focus_panel(StudioPanelKind::Inspect, window, cx);
                    this.sync_inspector_from_selection(window, cx);
                    cx.notify();
                }
                GraphCanvasEvent::StatusMessage(msg) => {
                    this.status = msg.clone();
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe(&code_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur) {
                this.last_line_clipboard = None;
                this.cmd_d_selections.clear();
                this.snippet_session = None;
                if this.completion_popup.open {
                    this.completion_popup.close();
                    cx.notify();
                }
                return;
            }
            if matches!(event, InputEvent::Change) {
                this.cmd_d_selections.clear();
                if this.suppress_editor_sync {
                    let cur_val = input.read(cx).value().to_string();
                    this.inline_values.update(&cur_val);
                    this.last_code_snapshot = cur_val;
                    this.completion_popup.close();
                    return;
                }
                let (updated, cursor) = {
                    let ed = input.read(cx);
                    (ed.value().to_string(), ed.cursor())
                };
                if let Some(sess) = this.snippet_session.as_mut()
                    && !sess.on_document_edit(updated.len(), cursor)
                {
                    this.snippet_session = None;
                }
                this.inline_picker = None;
                this.palette_composer = None;
                this.container_composer = None;
                this.hovered_inline_range = None;
                let line_count = updated.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
                if line_count <= 120 {
                    this.inline_values.update(&updated);
                }
                if this.flush_code_editor_to_flow(cx) {
                    this.schedule_auto_run_with_delay(Duration::from_millis(550), cx);
                }
                this.refresh_code_completions_after_edit(&updated, cursor, cx);
            }
        })
        .detach();

        cx.subscribe_in(
            &inline_picker_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let q = input.read(cx).value().to_string();
                    if let Some(picker) = this.inline_picker.as_mut() {
                        match &picker.occurrence.kind {
                            InlineValueKind::Block { .. }
                            | InlineValueKind::Item { .. }
                            | InlineValueKind::InputBinding { .. } => {
                                picker.search_query = q;
                            }
                            InlineValueKind::Color { .. } => picker.custom_color_text = q,
                            InlineValueKind::BlockArray { .. }
                            | InlineValueKind::ContainerCall { .. } => {}
                        }
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_inline_picker_input(window, cx);
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &palette_composer_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let q = input.read(cx).value().to_string();
                    if let Some(comp) = this.palette_composer.as_mut() {
                        comp.search_query = q;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    let (cat, q) = match this.palette_composer.as_ref() {
                        Some(c) => (c.category, c.search_query.clone()),
                        None => return,
                    };
                    if let Some(first) = browse_blocks(cat, &q, 1).into_iter().next() {
                        let bid = first.id.to_owned();
                        this.handle_palette_composer_action(
                            PaletteComposerAction::AppendBlock(bid),
                            window,
                            cx,
                        );
                    }
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &container_composer_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let q = input.read(cx).value().to_string();
                    if let Some(comp) = this.container_composer.as_mut() {
                        comp.search_query = q;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    let (cat, q) = match this.container_composer.as_ref() {
                        Some(c) => (c.category, c.search_query.clone()),
                        None => return,
                    };
                    if let Some(first) = search_items(cat, &q, 1).into_iter().next() {
                        this.handle_container_composer_action(
                            ContainerComposerAction::AddItem(first.id),
                            window,
                            cx,
                        );
                    }
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &reference_search_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let q = input.read(cx).value().to_string();
                    if let Some(modal) = this.reference_modal.as_mut() {
                        modal.set_query(q);
                        modal.status_toast = None;
                        this.ensure_visible_doc_images_loaded(cx);
                        cx.notify();
                    }
                }
            },
        )
        .detach();

        cx.subscribe(&block_search_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let q = input.read(cx).value().to_string();
                if q != this.block_search_query {
                    this.block_search_query = q;
                    cx.notify();
                }
            }
        })
        .detach();

        cx.subscribe(&field_name_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && !this.suppress_editor_sync
                && let Some(node_id) = this.editing_value_node.clone()
            {
                let candidate = input.read(cx).value().to_string();
                let current_name = this
                    .flow
                    .find_node(&node_id)
                    .and_then(|n| n.field())
                    .map(|f| f.name);
                if current_name.as_deref() == Some(candidate.as_str()) {
                    return;
                }
                match validate_field_name(&this.flow, &node_id, &candidate) {
                    Ok(()) => {
                        this.field_name_error = None;
                        if let Some(node) = this.flow.find_node_mut(&node_id)
                            && let Some(mut field) = node.field()
                        {
                            field.name = candidate;
                            node.set_field(&field);
                            this.reproject_canvas(false, cx);
                        }
                    }
                    Err(err) => {
                        this.field_name_error = Some(err);
                    }
                }
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(&add_node_search_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let q = input.read(cx).value().to_string();
                if q != this.add_node_search_query {
                    this.add_node_search_query = q;
                    cx.notify();
                }
            }
        })
        .detach();

        cx.subscribe(&node_label_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && !this.suppress_editor_sync
                && let Some(node_id) = this.editing_node_id.clone()
            {
                let next_lbl = input.read(cx).value().to_string();
                let current_lbl = this
                    .flow
                    .find_node(&node_id)
                    .map(|n| n.label())
                    .unwrap_or_default();
                if current_lbl == next_lbl || next_lbl.trim().is_empty() {
                    return;
                }
                if let Some(node) = this.flow.find_node_mut(&node_id) {
                    node.set_label(next_lbl);
                    this.mark_dirty();
                    this.reproject_canvas(false, cx);
                }
            }
        })
        .detach();

        for (slot_idx, num_input) in [
            (0usize, &field_num_min_input),
            (1usize, &field_num_max_input),
            (2usize, &field_num_step_input),
            (3usize, &field_num_default_input),
        ] {
            cx.subscribe(num_input, move |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && !this.suppress_editor_sync
                    && let Some(node_id) = this.editing_value_node.clone()
                {
                    let raw = input.read(cx).value().trim().to_owned();
                    let parsed: Option<f64> = if raw.is_empty() {
                        None
                    } else {
                        match raw.parse::<f64>() {
                            Ok(v) if v.is_finite() => Some(v),
                            _ => return,
                        }
                    };
                    if let Some(node) = this.flow.find_node_mut(&node_id)
                        && let Some(mut field) = node.field()
                        && let FlowType::Number {
                            min,
                            max,
                            step,
                            default,
                            ..
                        } = &mut field.field_type
                    {
                        let changed = match slot_idx {
                            0 => {
                                if *min == parsed {
                                    false
                                } else {
                                    *min = parsed;
                                    true
                                }
                            }
                            1 => {
                                if *max == parsed {
                                    false
                                } else {
                                    *max = parsed;
                                    true
                                }
                            }
                            2 => {
                                if *step == parsed || parsed.is_some_and(|s| s <= 0.0) {
                                    false
                                } else {
                                    *step = parsed;
                                    true
                                }
                            }
                            _ => {
                                if *default == parsed {
                                    false
                                } else {
                                    *default = parsed;
                                    true
                                }
                            }
                        };
                        if !changed {
                            return;
                        }
                        // Keep default & active value clamped inside [min, max] when bounds are valid
                        if let (Some(lo), Some(hi)) = (*min, *max)
                            && hi >= lo
                            && let Some(d) = *default
                        {
                            *default = Some(d.clamp(lo, hi));
                        }
                        node.set_field(&field);
                        this.mark_dirty();
                        this.reproject_canvas(false, cx);
                    }
                }
            })
            .detach();
        }

        cx.subscribe(&field_options_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && !this.suppress_editor_sync
                && let Some(node_id) = this.editing_value_node.clone()
            {
                let opts: Vec<String> = input
                    .read(cx)
                    .value()
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                if opts.is_empty() {
                    return;
                }
                if let Some(node) = this.flow.find_node_mut(&node_id)
                    && let Some(mut field) = node.field()
                {
                    match &mut field.field_type {
                        FlowType::Enum {
                            options, default, ..
                        } => {
                            let next_opts: Vec<Value> =
                                opts.iter().cloned().map(Value::String).collect();
                            if *options == next_opts {
                                return;
                            }
                            *options = next_opts;
                            if default.as_ref().is_none_or(|d| !options.contains(d)) {
                                *default = options.first().cloned();
                            }
                        }
                        FlowType::Set {
                            options, default, ..
                        } => {
                            if *options == opts {
                                return;
                            }
                            *options = opts;
                            if let Some(defs) = default {
                                defs.retain(|d| options.contains(d));
                            }
                        }
                        _ => return,
                    }
                    node.set_field(&field);
                    this.mark_dirty();
                    this.reproject_canvas(false, cx);
                }
            }
        })
        .detach();

        cx.subscribe(&field_label_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && !this.suppress_editor_sync
                && let Some(node_id) = this.editing_value_node.clone()
            {
                let val = input.read(cx).value().to_string();
                let next_opt = if val.trim().is_empty() {
                    None
                } else {
                    Some(val)
                };
                let current_lbl = this
                    .flow
                    .find_node(&node_id)
                    .and_then(|n| n.field())
                    .and_then(|f| f.label);
                if current_lbl == next_opt {
                    return;
                }
                if let Some(node) = this.flow.find_node_mut(&node_id)
                    && let Some(mut field) = node.field()
                {
                    field.label = next_opt;
                    node.set_field(&field);
                    this.reproject_canvas(false, cx);
                }
            }
        })
        .detach();

        cx.subscribe(&section_label_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && !this.suppress_editor_sync
                && let Some(sec_id) = this.editing_section_id.clone()
            {
                let val = input.read(cx).value().to_string();
                let current_lbl = this
                    .flow
                    .normalized_interface()
                    .inputs
                    .iter()
                    .chain(this.flow.normalized_interface().outputs.iter())
                    .find_map(|item| match item {
                        InterfaceItem::Section { section } if section.id == sec_id => {
                            Some(section.label.clone())
                        }
                        _ => None,
                    });
                if current_lbl.as_deref() == Some(val.as_str()) {
                    return;
                }
                if rename_section(&mut this.flow, &sec_id, val) {
                    this.reproject_canvas(false, cx);
                }
            }
        })
        .detach();

        let status = initial.status.unwrap_or_else(|| {
            format!(
                "Loaded {} ({} nodes, {} edges) • {} vanilla blocks ready",
                flow.name,
                flow.nodes.len(),
                flow.edges.len(),
                catalog().len()
            )
        });

        let studio_entity = cx.entity();
        let panel_visibility = PanelVisibility::default();
        let graph_panel = cx.new(|_| {
            GraphDockPanel::new(
                canvas.clone(),
                studio_entity.downgrade(),
                panel_visibility.flag(StudioPanelKind::Graph),
            )
        });
        let code_panel = cx.new(|cx| {
            StudioContentPanel::new(
                StudioPanelKind::Code,
                &studio_entity,
                panel_visibility.flag(StudioPanelKind::Code),
                cx,
            )
        });
        let inspect_panel = cx.new(|cx| {
            StudioContentPanel::new(
                StudioPanelKind::Inspect,
                &studio_entity,
                panel_visibility.flag(StudioPanelKind::Inspect),
                cx,
            )
        });
        let run_panel = cx.new(|cx| {
            StudioContentPanel::new(
                StudioPanelKind::Run,
                &studio_entity,
                panel_visibility.flag(StudioPanelKind::Run),
                cx,
            )
        });
        let initial_preset = Self::preferred_preset_for_doc(&flow);
        let initial_vp_width: f32 = window.viewport_size().width.into();
        let initial_narrow = initial_vp_width > 0.0 && initial_vp_width < 680.0;
        let dock_area = create_studio_dock_area(window, cx);
        let initial_layout = build_preset_layout_for_width(
            initial_preset,
            initial_narrow,
            &graph_panel,
            &code_panel,
            &inspect_panel,
            &run_panel,
        );
        dock_area.update(cx, |area, cx| {
            area.set_center(initial_layout, window, cx);
        });
        cx.subscribe(&dock_area, |this, _, event: &DockEvent, cx| {
            if matches!(event, DockEvent::LayoutChanged) && !this.suppress_preset_clear {
                this.active_preset = None;
            }
            cx.notify();
        })
        .detach();

        let studio_weak = cx.weak_entity();
        let _keystroke_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(studio) = studio_weak.upgrade() else {
                return;
            };
            let handled = studio.update(cx, |this, cx| {
                this.intercept_code_editor_keystroke(&event.keystroke, window, cx)
            });
            if handled {
                cx.stop_propagation();
            }
        });

        let workspace = flow_workspace::FlowWorkspace::from_flow_document(
            initial
                .flow_id
                .clone()
                .unwrap_or_else(|| flow.id.clone()),
            flow.name.clone(),
            flow.clone(),
        );

        let inputs_view = cx.new(|cx| {
            FlowInputsView::new(
                flow.clone(),
                FlowInputsOptions {
                    icons: Arc::new(crate::PackIconProvider),
                    palette_override: None,
                    show_header: false,
                    show_title: false,
                    show_save_button: false,
                    show_run_button: false,
                    in_world_preview: false,
                    show_edit_buttons: true,
                    embedded_scroll: false,
                },
                window,
                cx,
            )
        });
        cx.subscribe_in(&inputs_view, window, |this, _, event, window, cx| {
            match event {
                FlowInputsEvent::ValueChanged { node_id, value, .. } => {
                    this.workspace
                        .dispatch(flow_workspace::WorkspaceCommand::SetInputValue {
                            node_id: node_id.clone(),
                            value: value.clone(),
                        });
                    this.set_node_value(node_id, value.clone(), cx);
                }
                FlowInputsEvent::PickFile { node_id, .. } => {
                    this.prompt_input_file(node_id.clone(), cx);
                }
                FlowInputsEvent::ClearFile { node_id, .. } => {
                    this.clear_input_file(node_id, cx);
                }
                FlowInputsEvent::EditField { node_id } => {
                    this.focus_field_in_inspector(node_id, window, cx);
                }
                FlowInputsEvent::EditSection { section_id } => {
                    let sec_id = section_id.clone();
                    this.canvas.update(cx, |c, cx| {
                        c.graph.selection.select_only_node(NodeId::new(sec_id));
                        cx.notify();
                    });
                    this.focus_panel(StudioPanelKind::Inspect, window, cx);
                    this.sync_inspector_from_selection(window, cx);
                }
                FlowInputsEvent::ResetDefaults => {
                    this.workspace
                        .dispatch(flow_workspace::WorkspaceCommand::ResetInputs);
                    this.flow = this.workspace.document().clone();
                    this.mark_dirty();
                    this.reproject_canvas(false, cx);
                    this.schedule_auto_run_if_enabled(cx);
                    cx.notify();
                }
                FlowInputsEvent::SaveRequested => {
                    #[cfg(target_arch = "wasm32")]
                    if this.can_edit.unwrap_or(true) && !this.is_saving {
                        this.save_web_flow(cx);
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    this.save_export(false, cx);
                }
                FlowInputsEvent::RunRequested => {
                    this.run_current_flow(window, cx);
                }
            }
        })
        .detach();

        let problems_view = cx.new(|cx| {
            let mut pv = FlowProblemsView::new(cx);
            pv.set_compact_embedded(true, cx);
            pv
        });
        cx.subscribe_in(&problems_view, window, |this, _, event, window, cx| {
            let FlowProblemsEvent::JumpTo {
                doc_id,
                line_1,
                col_1,
            } = event;
            let node_id = (!doc_id.is_empty()).then(|| doc_id.clone());
            this.workspace
                .dispatch(flow_workspace::WorkspaceCommand::JumpToProblem {
                    node_id: node_id.clone(),
                    line_1: *line_1,
                    col_1: *col_1,
                });
            if let Some(nid) = node_id
                && this
                    .flow
                    .find_node(&nid)
                    .is_some_and(|n| n.node_type == "code")
                && this.editing_code_node.as_deref() != Some(nid.as_str())
            {
                this.load_code_node_into_editor(&nid, window, cx);
            }
            this.jump_to_code_location(*line_1, *col_1, window, cx);
        })
        .detach();

        let mut studio = Self {
            flow,
            workspace,
            inputs_view,
            problems_view,
            active_sample_id: initial.active_sample_id,
            #[cfg(not(target_arch = "wasm32"))]
            source_path: initial.source_path,
            flow_id: initial.flow_id,
            can_edit: initial.can_edit,
            samples: initial.samples,
            projection,
            canvas,
            viewer_panel,
            inspect_viewer,
            dock_area,
            graph_panel,
            code_panel,
            inspect_panel,
            run_panel,
            panel_visibility,
            active_preset: Some(initial_preset),
            suppress_preset_clear: false,
            return_from_code_preset: None,
            code_input,
            completion_popup: StudioCompletionState::new(),
            inline_values: InlineValueCache::default(),
            hovered_inline_range: None,
            inline_picker: None,
            inline_picker_input,
            palette_composer: None,
            palette_composer_input,
            container_composer: None,
            container_composer_input,
            reference_modal: None,
            reference_search_input,
            doc_image_cache: HashMap::new(),
            diag_generation: 0,
            script_sync_generation: 0,
            last_code_snapshot: String::new(),
            last_line_clipboard: None,
            cmd_d_selections: Vec::new(),
            snippet_session: None,
            _keystroke_interceptor,
            editor_node_ctx,
            editor_diag_summary: ScriptDiagnosticsSummary::default(),
            editor_diag_jump_ix: 0,
            editor_soft_wrap: true,
            editor_font_size: 13.0,
            goto_line_open: false,
            goto_line_input,
            code_ports_drawer_open: false,
            dismissed_runtime_error_gen: None,
            value_input,
            block_search_input,
            field_name_input,
            field_label_input,
            field_num_min_input,
            field_num_max_input,
            field_num_step_input,
            field_num_default_input,
            field_options_input,
            node_label_input,
            new_port_name_input,
            section_label_input,
            add_node_search_input,
            add_node_search_query: String::new(),
            add_node_category: None,
            ports_editor_open: false,
            code_editor_expanded: HashSet::new(),
            editing_param_block: None,
            editing_port_type: None,
            editing_code_node: None,
            editing_value_node: None,
            editing_node_id: None,
            editing_section_id: None,
            field_name_error: None,
            block_search_query: String::new(),
            suppress_editor_sync: false,
            run_scope: RunScope::Flow,
            node_port_overrides: HashMap::new(),
            run_inputs_collapsed: false,
            code_inputs_drawer_open: false,
            missing_inputs_prompted: false,
            is_narrow_viewport: initial_narrow,
            fp_immersive_mode: false,
            fp_inputs_open: true,
            selected_output_key: None,
            add_menu: None,
            examples_menu_open: false,
            auto_run: true,
            run_generation: 0,
            is_running: false,
            run_queued: false,
            is_saving: false,
            dirty: false,
            last_run: None,
            input_file_previews: HashMap::new(),
            #[cfg(target_arch = "wasm32")]
            uploaded_files: HashMap::new(),
            status,
        };
        studio.sync_inspector_from_selection(window, cx);
        studio.ensure_active_code_node(window, cx);
        studio
    }

    /// Single-script flows (exactly one editable custom code node) open directly in
    /// full-height `Code` mode; multi-node / visual-preset graphs open in `Studio`.
    fn preferred_preset_for_doc(doc: &FlowDocument) -> WorkspacePreset {
        let custom_code_count = doc
            .nodes
            .iter()
            .filter(|n| n.node_type == "code" && !n.is_preset_node())
            .count();
        if custom_code_count == 1 {
            WorkspacePreset::Code
        } else {
            WorkspacePreset::Studio
        }
    }

    /// Apply a dark or light theme (plus optional host hex color overrides) live across
    /// `flow-studio` chrome, `gpui_component::Theme`, and the `gpui-graph` canvas.
    pub fn apply_studio_theme(
        &mut self,
        mode: StudioThemeMode,
        overrides: Option<&serde_json::Map<String, serde_json::Value>>,
        cx: &mut Context<Self>,
    ) {
        let pal = crate::theme::set_theme(mode, overrides);
        let gpui_mode = match pal.mode {
            StudioThemeMode::Dark => gpui_component::ThemeMode::Dark,
            StudioThemeMode::Light => gpui_component::ThemeMode::Light,
        };
        gpui_component::Theme::change(gpui_mode, None, cx);
        let hl = crate::theme::build_highlight_theme(&pal);
        gpui_component::Theme::update(cx, |theme| {
            theme.font_family = FONT_SANS.into();
            theme.mono_font_family = FONT_MONO.into();
            theme.colors.background = gpui::rgba(pal.bg_panel).into();
            theme.colors.foreground = gpui::rgba(pal.text_primary).into();
            theme.colors.border = gpui::rgba(pal.border_subtle).into();
            theme.colors.drag_border = gpui::rgba(pal.tab_active_indicator).into();
            theme.highlight_theme = hl;
        });
        let graph_theme = pal.to_graph_theme();
        self.canvas.update(cx, |canvas, cx| {
            canvas.theme = graph_theme;
            cx.notify();
        });
        self.inputs_view
            .update(cx, |iv, cx| iv.set_palette_override(Some(pal), cx));
        self.problems_view
            .update(cx, |pv, cx| pv.set_palette_override(Some(pal), cx));
        self.viewer_panel.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    #[cfg(target_arch = "wasm32")]
    fn apply_initial_context(
        &mut self,
        ctx: InitialContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ctx.theme.is_some() || ctx.theme_colors.is_some() {
            let mode = ctx
                .theme
                .as_deref()
                .map(StudioThemeMode::parse)
                .unwrap_or(StudioThemeMode::Dark);
            self.apply_studio_theme(mode, ctx.theme_colors.as_ref(), cx);
        }

        // Prefetch configured resource pack URL (defaults to "/pack.zip"; empty string disables).
        let pack_url = ctx
            .resource_pack_url
            .unwrap_or_else(|| "/pack.zip".to_owned());
        if !pack_url.trim().is_empty() {
            cx.spawn(async move |this, cx| {
                if crate::viewers::schematic::prefetch_web_resource_pack(pack_url).await {
                    let _ = this.update(cx, |studio, cx| {
                        studio.viewer_panel.update(cx, |_, cx| cx.notify());
                        cx.notify();
                    });
                }
            })
            .detach();
        }

        self.flow_id = ctx.flow_id;
        self.can_edit = ctx.can_edit;
        self.samples = ctx.samples;
        let custom_status = ctx.status;
        self.apply_loaded_flow(ctx.flow, ctx.active_sample_id, window, cx);
        if let Some(st) = custom_status {
            self.status = st;
            cx.notify();
        }
    }

    /// Whether the keyboard is in a text field or the code editor.
    fn typing(&self, window: &Window, cx: &Context<Self>) -> bool {
        use gpui::Focusable as _;
        let fields = [
            &self.value_input,
            &self.block_search_input,
            &self.field_name_input,
            &self.field_label_input,
            &self.field_num_min_input,
            &self.field_num_max_input,
            &self.field_num_step_input,
            &self.field_num_default_input,
            &self.field_options_input,
            &self.node_label_input,
            &self.new_port_name_input,
            &self.section_label_input,
            &self.add_node_search_input,
            &self.goto_line_input,
            &self.inline_picker_input,
            &self.palette_composer_input,
            &self.container_composer_input,
            &self.reference_search_input,
        ];
        self.code_input.focus_handle(cx).contains_focused(window, cx)
            || fields
                .iter()
                .any(|field| field.focus_handle(cx).contains_focused(window, cx))
    }

    /// Whether the canvas gets the key itself, through the focus.
    fn canvas_has_keyboard(&self, window: &Window, cx: &Context<Self>) -> bool {
        use gpui::Focusable as _;
        self.canvas.focus_handle(cx).contains_focused(window, cx)
    }

    /// Workspace & graph shortcuts: global Cmd shortcuts work anywhere, while bare keys
    /// (Enter on a selected code node, Delete, F, Space) act on the canvas when not typing.
    fn offer_key_to_canvas(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = &event.keystroke.modifiers;
        let cmd = mods.platform || mods.control;
        let key = event.keystroke.key.as_str();

        if cmd && !mods.alt {
            if !mods.shift && key == "enter" {
                cx.stop_propagation();
                self.run_current_flow(window, cx);
                return;
            }
            if !mods.shift {
                match key {
                    "1" => {
                        cx.stop_propagation();
                        self.apply_workspace_preset(WorkspacePreset::Code, window, cx);
                        self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                        return;
                    }
                    "2" => {
                        cx.stop_propagation();
                        self.apply_workspace_preset(WorkspacePreset::Studio, window, cx);
                        return;
                    }
                    "3" => {
                        cx.stop_propagation();
                        self.apply_workspace_preset(WorkspacePreset::Default, window, cx);
                        return;
                    }
                    "4" => {
                        cx.stop_propagation();
                        self.apply_workspace_preset(WorkspacePreset::Split, window, cx);
                        return;
                    }
                    _ => {}
                }
            } else if key.eq_ignore_ascii_case("g") {
                cx.stop_propagation();
                if self.active_preset == Some(WorkspacePreset::Code) {
                    self.return_to_graph_from_code(window, cx);
                } else {
                    let target = self
                        .editing_code_node
                        .clone()
                        .or_else(|| self.code_nodes_ordered().into_iter().next().map(|(id, _, _)| id));
                    if let Some(nid) = target {
                        self.enter_code_focus(nid, window, cx);
                    } else {
                        self.apply_workspace_preset(WorkspacePreset::Code, window, cx);
                    }
                }
                return;
            }
        }

        if key == "escape" && self.goto_line_open {
            cx.stop_propagation();
            self.goto_line_open = false;
            self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
            cx.notify();
            return;
        }

        if self.typing(window, cx) {
            return;
        }

        // Pressing Enter with a single code node selected on the canvas opens it in Code mode.
        if key == "enter" && !cmd && !mods.alt && !mods.shift {
            let selected_code = {
                let sel = &self.canvas.read(cx).graph.selection.nodes;
                if sel.len() == 1 {
                    sel.iter().next().and_then(|nid| {
                        let sid = nid.as_str();
                        self.flow
                            .find_node(sid)
                            .filter(|n| n.node_type == "code")
                            .map(|_| sid.to_owned())
                    })
                } else {
                    None
                }
            };
            if let Some(nid) = selected_code {
                cx.stop_propagation();
                self.enter_code_focus(nid, window, cx);
                return;
            }
        }

        if self.canvas_has_keyboard(window, cx) {
            return;
        }
        if self
            .canvas
            .update(cx, |canvas, cx| canvas.handle_shortcut(event, cx))
        {
            cx.stop_propagation();
        }
    }

    fn offer_key_release_to_canvas(
        &mut self,
        event: &gpui::KeyUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas_has_keyboard(window, cx) {
            return;
        }
        self.canvas
            .update(cx, |canvas, cx| canvas.handle_shortcut_release(event, cx));
    }

    fn mark_dirty(&mut self) {
        if !self.dirty {
            self.dirty = true;
            #[cfg(target_arch = "wasm32")]
            crate::host::notify_flow_meta_changed(&self.flow.name, true);
        }
    }

    fn make_inline_action_callback(cx: &Context<Self>) -> InlineActionCallback {
        let weak = cx.weak_entity();
        Rc::new(move |action, window, app| {
            let _ = weak.update(app, |studio, cx| match action {
                InlineNodeAction::SetValue { node_id, value } => {
                    studio.set_node_value(&node_id, value, cx);
                }
                InlineNodeAction::PickFile { node_id } => {
                    studio.prompt_input_file(node_id, cx);
                }
                InlineNodeAction::FocusInspector { node_id } => {
                    studio.focus_field_in_inspector(&node_id, window, cx);
                }
            });
        })
    }

    fn reproject_canvas(&mut self, fit_view: bool, cx: &mut Context<Self>) {
        let overlay = self.last_run.as_ref().map(|r| r.to_graph_overlay());
        let (graph, map) = project_flow_to_graph_with_run(&self.flow, overlay.as_ref());
        let projection = Arc::new(map);
        let hooks = GraphHooks {
            can_connect: Some(build_flow_can_connect_hook(projection.clone())),
            ..Default::default()
        };
        let inline_cb = Self::make_inline_action_callback(cx);
        let body_renderer = build_flow_body_renderer(projection.clone(), inline_cb.clone());
        let section_row_renderer =
            build_flow_section_row_renderer(projection.clone(), inline_cb);
        self.projection = projection;

        self.canvas.update(cx, |canvas, cx| {
            canvas.set_hooks(hooks);
            canvas.set_body_renderer(body_renderer);
            canvas.set_section_row_renderer(section_row_renderer);
            if fit_view {
                canvas.set_graph(graph, true, cx);
            } else {
                // Silent replace: preserves selection & undo stack and never re-emits SelectionChanged!
                canvas.replace_graph_silent(graph, cx);
            }
        });
        self.sync_shared_views(cx);
    }

    /// Keep the shared `FlowInputsView` and `FlowProblemsView` synchronized with `self.workspace`.
    fn format_missing_inputs_summary(
        missing: &[flow_workspace::MissingRequiredInput],
    ) -> String {
        let names: Vec<String> = missing
            .iter()
            .map(|m| {
                let label = m.label.trim();
                if label.is_empty() {
                    m.name.clone()
                } else {
                    label.to_owned()
                }
            })
            .collect();
        match names.len() {
            0 => String::new(),
            1 => format!("Missing required input: {}", names[0]),
            _ => format!("Missing required inputs: {}", names.join(", ")),
        }
    }

    fn sync_shared_views(&mut self, cx: &mut Context<Self>) {
        self.workspace.document = self.flow.clone();
        if let Some(active_id) = self.active_code_node_id() {
            self.workspace.active_code_node_id = Some(active_id);
        }
        if self.workspace.missing_required_inputs().is_empty() {
            self.missing_inputs_prompted = false;
        }
        self.inputs_view.update(cx, |iv, cx| {
            iv.sync_from_workspace_deferred(&self.workspace, cx);
        });
        self.problems_view.update(cx, |pv, cx| {
            pv.set_from_workspace(&self.workspace, cx);
        });
    }

    fn refresh_code_diagnostics(&mut self, cx: &mut Context<Self>) {
        let node_ctx = self
            .editor_node_ctx
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let (mut diags, mut summary, total_lines) = {
            let state = self.code_input.read(cx);
            let (d, s) = analyze_flow_script(state.text(), &node_ctx);
            (d, s, state.value().lines().count().max(1))
        };

        // Surface active runtime errors from the last run directly on the offending line too
        // (so runtime errors like invalid brace shorthands or ReferenceError get the same red
        // line marker, gutter bar, inline error pill, and diagnostic jump as syntax errors).
        if let Some(active_id) = self.active_code_node_id()
            && let Some(run) = self.last_run.as_ref()
            && let Some(err_msg) = run
                .trace
                .get(&active_id)
                .and_then(|t| t.error.as_deref())
                .or_else(|| if !run.success { run.error.as_deref() } else { None })
            && let Some((ln_1, col_1)) = extract_error_location(err_msg)
        {
            let line_0 = ln_1.clamp(1, total_lines) - 1;
            let already_marked = summary.line_errors.iter().any(|e| e.line_0 == line_0);
            if !already_marked {
                let col_0 = col_1.saturating_sub(1);
                let pos = gpui_component::input::Position::new(line_0 as u32, col_0 as u32);
                let end_pos = gpui_component::input::Position::new(line_0 as u32, (col_0 + 1) as u32);
                let short_msg = crate::code_editor::short_error_reason(err_msg);
                summary.errors += 1;
                summary.positions.push(pos);
                summary.line_errors.push(ScriptLineError {
                    line_0,
                    col_1,
                    message: short_msg.clone(),
                });
                diags.push(
                    gpui_component::highlighter::Diagnostic::new(pos..end_pos, short_msg)
                        .with_severity(gpui_component::highlighter::DiagnosticSeverity::Error)
                        .with_source("runtime"),
                );
            }
        }

        self.editor_diag_summary = summary;
        self.code_input.update(cx, |editor, cx| {
            let rope = editor.text().clone();
            if let Some(set) = editor.diagnostics_mut() {
                set.reset(&rope);
                set.extend(diags);
            }
            cx.notify();
        });
        self.problems_view.update(cx, |pv, cx| {
            pv.set_from_workspace(&self.workspace, cx);
        });
    }

    /// Run diagnostics immediately on short scripts and debounce briefly on long scripts
    /// (> 80 lines) so rapid typing in a 500-line file stays completely lag-free.
    fn schedule_code_diagnostics(&mut self, line_count: usize, cx: &mut Context<Self>) {
        self.diag_generation = self.diag_generation.wrapping_add(1);
        if line_count <= 80 {
            self.refresh_code_diagnostics(cx);
            return;
        }
        let diag_gen = self.diag_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            let _ = this.update(cx, |studio, cx| {
                if studio.diag_generation == diag_gen {
                    let cur = studio.code_input.read(cx).value().to_string();
                    studio.inline_values.update(&cur);
                    studio.refresh_code_diagnostics(cx);
                }
            });
        })
        .detach();
    }

    fn apply_workspace_preset(
        &mut self,
        preset: WorkspacePreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if preset == WorkspacePreset::Code
            && self.active_preset != Some(WorkspacePreset::Code)
            && self.active_preset.is_some()
        {
            self.return_from_code_preset = self.active_preset;
        } else if preset != WorkspacePreset::Code {
            self.return_from_code_preset = None;
        }
        let layout = build_preset_layout_for_width(
            preset,
            self.is_narrow_viewport,
            &self.graph_panel,
            &self.code_panel,
            &self.inspect_panel,
            &self.run_panel,
        );
        self.suppress_preset_clear = true;
        self.dock_area.update(cx, |area, cx| {
            area.set_zoomed_out(window, cx);
            area.set_center(layout, window, cx);
        });
        self.active_preset = Some(preset);
        let entity = cx.entity();
        cx.defer(move |cx| {
            entity.update(cx, |this, _| {
                this.suppress_preset_clear = false;
            });
        });
        if preset == WorkspacePreset::Code {
            self.ensure_active_code_node(window, cx);
            if is_multi_node_flow(&self.flow) {
                self.run_scope = RunScope::Node;
                let active_id = self.editing_code_node.clone();
                let already_ran_node = self.last_run.as_ref().is_some_and(|r| {
                    r.run_scope == RunScope::Node && r.focused_node_id == active_id
                });
                if !already_ran_node && self.auto_run {
                    self.selected_output_key = None;
                    self.schedule_auto_run_with_delay(Duration::from_millis(60), cx);
                }
            }
        } else if self.run_scope == RunScope::Node {
            self.run_scope = RunScope::Flow;
            let was_node_run = self
                .last_run
                .as_ref()
                .is_some_and(|r| r.run_scope == RunScope::Node);
            if was_node_run && self.auto_run {
                self.selected_output_key = None;
                self.schedule_auto_run_with_delay(Duration::from_millis(60), cx);
            }
        }
        cx.notify();
    }

    fn panel_id_for(&self, kind: StudioPanelKind) -> PanelId {
        match kind {
            StudioPanelKind::Graph => PanelId::from(self.graph_panel.entity_id()),
            StudioPanelKind::Code => PanelId::from(self.code_panel.entity_id()),
            StudioPanelKind::Inspect => PanelId::from(self.inspect_panel.entity_id()),
            StudioPanelKind::Run => PanelId::from(self.run_panel.entity_id()),
        }
    }

    fn focus_panel(&mut self, kind: StudioPanelKind, window: &mut Window, cx: &mut Context<Self>) {
        let target_id = self.panel_id_for(kind);
        let already_in_dock = self.dock_area.read(cx).panel(target_id).is_some();

        if already_in_dock {
            let is_zoomed_elsewhere = {
                let area = self.dock_area.read(cx);
                area.is_zoomed()
                    && area
                        .layout(DockPlacement::Center)
                        .and_then(|t| t.find_panel_node(target_id))
                        != area.zoomed_group()
            };
            self.dock_area.update(cx, |area, cx| {
                if is_zoomed_elsewhere {
                    area.set_zoomed_out(window, cx);
                }
                area.select_panel(target_id, window, cx);
            });
            cx.notify();
            return;
        }

        // Reopen a closed Code, Inspect, or Run panel alongside its sibling (or beside Graph).
        let (panel_to_add, sibling_id) = match kind {
            StudioPanelKind::Code => (
                self.code_panel.clone(),
                PanelId::from(self.inspect_panel.entity_id()),
            ),
            StudioPanelKind::Inspect => (
                self.inspect_panel.clone(),
                PanelId::from(self.code_panel.entity_id()),
            ),
            StudioPanelKind::Run => (
                self.run_panel.clone(),
                PanelId::from(self.inspect_panel.entity_id()),
            ),
            StudioPanelKind::Graph => return,
        };

        let sibling_node = self
            .dock_area
            .read(cx)
            .layout(DockPlacement::Center)
            .and_then(|tree| tree.find_panel_node(sibling_id));

        if let Some(node) = sibling_node {
            self.dock_area.update(cx, |area, cx| {
                area.set_zoomed_out(window, cx);
                area.add_panel(panel_to_add, DockPlacement::Center, None, window, cx);
                area.move_panel(
                    target_id,
                    InsertTarget::Tabs {
                        node,
                        ix: None,
                        activate: true,
                    },
                    window,
                    cx,
                );
            });
        } else {
            let layout = DockLayout::h_split()
                .child(DockLayout::tabs().panel(self.graph_panel.clone()), None)
                .child(
                    DockLayout::tabs().panel(panel_to_add),
                    Some(px(440.0)),
                );
            self.dock_area.update(cx, |area, cx| {
                area.set_zoomed_out(window, cx);
                area.set_center(layout, window, cx);
            });
        }
        self.active_preset = None;
        cx.notify();
    }

    fn toggle_panel_zoom(
        &mut self,
        kind: StudioPanelKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_id = self.panel_id_for(kind);
        self.dock_area.update(cx, |area, cx| {
            if area.is_zoomed() {
                area.set_zoomed_out(window, cx);
            } else if let Some(node) = area
                .layout(DockPlacement::Center)
                .and_then(|tree| tree.find_panel_node(target_id))
            {
                area.set_zoomed_in(node, window, cx);
            }
        });
        cx.notify();
    }

    fn format_active_code_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (src, cursor_pos) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.cursor_position())
        };
        let formatted = match try_format_flow_script(&src) {
            Ok(out) => out,
            Err(reason) => {
                // Invalid or half-typed code: never alter or damage it; show why clearly.
                self.status = reason;
                cx.notify();
                return;
            }
        };
        if formatted == src {
            self.status = "Script is already formatted".to_owned();
            cx.notify();
            return;
        }
        self.snippet_session = None;
        self.inline_picker = None;
        self.palette_composer = None;
        // Single atomic undoable replacement (`Cmd/Ctrl+Z` restores pre-format code in one step),
        // keeping LSP diagnostics alive and updating inline values cleanly.
        self.replace_code_inner_range(0..src.len(), formatted.clone(), window, cx);
        let new_lines = formatted.lines().count().max(1) as u32;
        let clamped_line = cursor_pos.line.min(new_lines.saturating_sub(1));
        let line_len = formatted
            .lines()
            .nth(clamped_line as usize)
            .map(|l| l.chars().count() as u32)
            .unwrap_or(0);
        let clamped_pos = gpui_component::input::Position {
            line: clamped_line,
            character: cursor_pos.character.min(line_len),
        };
        self.code_input.update(cx, |editor, cx| {
            editor.set_cursor_position(clamped_pos, window, cx);
        });
        self.refresh_code_diagnostics(cx);
        self.status = "Formatted script".to_owned();
        cx.notify();
    }

    fn toggle_active_code_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (src, sel) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.selected_range())
        };
        let (updated, new_cursor_off) = toggle_line_comments(&src, sel);
        if updated == src {
            return;
        }
        let next_pos = gpui_component::input::RopeExt::offset_to_position(
            &gpui_component::input::Rope::from(updated.as_str()),
            new_cursor_off,
        );
        self.code_input.update(cx, |editor, cx| {
            editor.replace_all(updated, window, cx);
            editor.set_cursor_position(next_pos, window, cx);
        });
        cx.notify();
    }

    fn jump_to_next_diagnostic(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let positions = &self.editor_diag_summary.positions;
        if positions.is_empty() {
            return;
        }
        let idx = self.editor_diag_jump_ix % positions.len();
        let pos = positions[idx];
        self.editor_diag_jump_ix = (idx + 1) % positions.len();
        self.code_input.update(cx, |editor, cx| {
            editor.focus(window, cx);
            editor.set_cursor_position(pos, window, cx);
        });
        self.status = format!(
            "Jumped to diagnostic at Ln {}, Col {}",
            pos.line + 1,
            pos.character + 1
        );
        cx.notify();
    }

    fn move_active_code_lines(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let (src, sel) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.selected_range())
        };
        let (updated, new_cursor_off) = move_lines(&src, sel, delta);
        if updated == src {
            return;
        }
        let next_pos = gpui_component::input::RopeExt::offset_to_position(
            &gpui_component::input::Rope::from(updated.as_str()),
            new_cursor_off,
        );
        self.code_input.update(cx, |editor, cx| {
            editor.replace_all(updated, window, cx);
            editor.set_cursor_position(next_pos, window, cx);
        });
        cx.notify();
    }

    fn duplicate_active_code_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (src, sel) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.selected_range())
        };
        let (updated, new_cursor_off) = duplicate_lines(&src, sel);
        let next_pos = gpui_component::input::RopeExt::offset_to_position(
            &gpui_component::input::Rope::from(updated.as_str()),
            new_cursor_off,
        );
        self.code_input.update(cx, |editor, cx| {
            editor.replace_all(updated, window, cx);
            editor.set_cursor_position(next_pos, window, cx);
        });
        cx.notify();
    }

    fn duplicate_active_code_lines_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (src, sel) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.selected_range())
        };
        let (updated, new_cursor_off) = duplicate_lines_up(&src, sel);
        let next_pos = gpui_component::input::RopeExt::offset_to_position(
            &gpui_component::input::Rope::from(updated.as_str()),
            new_cursor_off,
        );
        self.code_input.update(cx, |editor, cx| {
            editor.replace_all(updated, window, cx);
            editor.set_cursor_position(next_pos, window, cx);
        });
        cx.notify();
    }

    fn set_code_cursor_offset(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.code_input.update(cx, |editor, cx| {
            let clamped = offset.min(editor.value().len());
            editor.set_selected_range(clamped..clamped, cx);
        });
    }

    fn delete_active_code_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (src, sel) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.selected_range())
        };
        let (del_range, next_cursor) = compute_delete_lines(&src, sel);
        if del_range.is_empty() {
            return;
        }
        self.replace_code_inner_range(del_range, String::new(), window, cx);
        self.set_code_cursor_offset(next_cursor, cx);
    }

    fn copy_or_cut_empty_selection_line(
        &mut self,
        is_cut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (src, sel) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.selected_range())
        };
        if !sel.is_empty() {
            // Non-empty selection: clear line-mode flag and let gpui-base copy/cut the selection.
            self.last_line_clipboard = None;
            return false;
        }
        if is_cut {
            let (copied, del_range, next_cursor) = compute_line_cut(&src, sel.start);
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
            self.last_line_clipboard = Some(copied);
            if !del_range.is_empty() {
                self.replace_code_inner_range(del_range, String::new(), window, cx);
                self.set_code_cursor_offset(next_cursor, cx);
            }
            self.status = "Cut line".to_owned();
        } else {
            let copied = current_line_copy_text(&src, sel.start);
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
            self.last_line_clipboard = Some(copied);
            self.status = "Copied line".to_owned();
        }
        cx.notify();
        true
    }

    fn try_paste_whole_line(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(line_clip) = self.last_line_clipboard.clone() else {
            return false;
        };
        let (src, sel) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.selected_range())
        };
        if !sel.is_empty() {
            return false;
        }
        // On native platforms we can check synchronously whether an external copy replaced
        // the clipboard since our whole-line copy/cut.
        if let Some(sys_clip) = cx.read_from_clipboard()
            && sys_clip.text().as_deref() != Some(line_clip.as_str())
        {
            self.last_line_clipboard = None;
            return false;
        }
        let (insert_at, col) = compute_line_paste_offset(&src, sel.start);
        let clip_len = line_clip.len();
        self.replace_code_inner_range(insert_at..insert_at, line_clip, window, cx);
        self.set_code_cursor_offset(insert_at + clip_len + col, cx);
        true
    }

    fn expand_code_line_selection(&mut self, cx: &mut Context<Self>) {
        let (src, sel) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.selected_range())
        };
        let next = expand_line_selection(&src, sel);
        self.cmd_d_selections.clear();
        self.code_input.update(cx, |editor, cx| {
            editor.set_selected_range(next, cx);
        });
        cx.notify();
    }

    fn select_next_word_occurrence(&mut self, cx: &mut Context<Self>) {
        let (src, sel) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.selected_range())
        };
        if sel.is_empty() {
            if let Some(word) = word_range_at(&src, sel.start) {
                self.cmd_d_selections = vec![word.clone()];
                self.code_input.update(cx, |editor, cx| {
                    editor.set_selected_range(word, cx);
                });
                cx.notify();
            }
            return;
        }
        let needle = src[sel.start.min(src.len())..sel.end.min(src.len())].to_owned();
        if self.cmd_d_selections.is_empty()
            || !self
                .cmd_d_selections
                .iter()
                .any(|r| r.start == sel.start && r.end == sel.end)
        {
            self.cmd_d_selections = vec![sel.clone()];
        }
        let after = self
            .cmd_d_selections
            .last()
            .map(|r| r.end)
            .unwrap_or(sel.end);
        if let Some(next) = next_occurrence_range(&src, &needle, &self.cmd_d_selections, after) {
            self.cmd_d_selections.push(next.clone());
            self.code_input.update(cx, |editor, cx| {
                editor.add_selection(next, cx);
            });
            cx.notify();
        }
    }

    fn insert_code_line_above(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (src, cur) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.cursor())
        };
        let (range, text, next_cur) = insert_line_above_edit(&src, cur);
        self.replace_code_inner_range(range, text, window, cx);
        self.set_code_cursor_offset(next_cur, cx);
    }

    fn jump_to_code_location(
        &mut self,
        one_based_line: usize,
        one_based_col: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let src = self.code_input.read(cx).value().to_string();
        let lines: Vec<&str> = src.lines().collect();
        let line_count = lines.len().max(1);
        let clamped_ln = one_based_line.clamp(1, line_count);
        let line_chars = lines
            .get(clamped_ln - 1)
            .map(|l| l.chars().count())
            .unwrap_or(0);
        let clamped_col = one_based_col.clamp(1, line_chars + 1);
        let pos = gpui_component::input::Position {
            line: (clamped_ln - 1) as u32,
            character: (clamped_col - 1) as u32,
        };
        self.code_input.update(cx, |editor, cx| {
            editor.focus(window, cx);
            editor.set_cursor_position(pos, window, cx);
        });
        self.status = format!("Jumped to Ln {clamped_ln}, Col {clamped_col}");
        cx.notify();
    }

    fn jump_to_code_line(
        &mut self,
        one_based_line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.jump_to_code_location(one_based_line, 1, window, cx);
    }

    fn open_goto_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cur_line = self.code_input.read(cx).cursor_position().line + 1;
        self.goto_line_open = true;
        self.goto_line_input.update(cx, |inp, cx| {
            inp.set_value(cur_line.to_string(), window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    fn refresh_code_completions_after_edit(
        &mut self,
        updated: &str,
        cursor: usize,
        cx: &mut Context<Self>,
    ) {
        let was_insertion = updated.len() > self.last_code_snapshot.len();
        self.last_code_snapshot = updated.to_owned();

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
            // While deleting/backspacing, keep filtering an already-open list,
            // but never spontaneously pop the list open if it was closed.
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
            .editor_node_ctx
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let rope = Rope::from(updated);
        let items = compute_completions_with_mode(updated, &rope, cursor, &node_ctx, false);
        let query = extract_completion_query(updated, cursor);
        self.completion_popup.open_with(cursor, query, items);
        cx.notify();
    }

    fn trigger_code_completions(&mut self, explicit: bool, cx: &mut Context<Self>) {
        let (src, cursor) = {
            let ed = self.code_input.read(cx);
            (ed.value().to_string(), ed.cursor())
        };
        let node_ctx = self
            .editor_node_ctx
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let rope = Rope::from(src.as_str());
        let items = compute_completions_with_mode(&src, &rope, cursor, &node_ctx, explicit);
        let query = extract_completion_query(&src, cursor);
        self.completion_popup.open_with(cursor, query, items);
        cx.notify();
    }

    /// Intercept code-editor completion and run keystrokes BEFORE GPUI dispatches
    /// `Input` keybindings (`Enter`, `MoveUp`, `MoveDown`, `IndentInline`, `Escape`),
    /// preventing browser `beforeinput`/`selectionchange` fallthrough on WASM.
    fn intercept_code_editor_keystroke(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let cmd = keystroke.modifiers.platform || keystroke.modifiers.control;
        let key = keystroke.key.as_str();

        // Cmd/Ctrl+S saves the current flow from anywhere in Studio.
        if cmd && !keystroke.modifiers.alt && !keystroke.modifiers.shift && key.eq_ignore_ascii_case("s") {
            #[cfg(target_arch = "wasm32")]
            {
                if self.can_edit.unwrap_or(true) && !self.is_saving {
                    self.save_web_flow(cx);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.save_export(false, cx);
            }
            return true;
        }

        // F1 or Cmd/Ctrl+K toggles the in-editor Reference & Guides modal from anywhere.
        if (key == "f1" && !cmd && !keystroke.modifiers.alt && !keystroke.modifiers.shift)
            || (cmd && !keystroke.modifiers.alt && !keystroke.modifiers.shift && key.eq_ignore_ascii_case("k"))
        {
            if self.reference_modal.is_some() {
                self.close_reference_modal(window, cx);
            } else {
                self.open_reference_modal(window, cx);
            }
            return true;
        }

        if self.reference_modal.is_some() && !cmd && !keystroke.modifiers.alt {
            match key {
                "escape" => {
                    self.close_reference_modal(window, cx);
                    return true;
                }
                "up" => {
                    if let Some(modal) = self.reference_modal.as_mut() {
                        modal.move_selection(-1);
                        modal.status_toast = None;
                    }
                    self.ensure_visible_doc_images_loaded(cx);
                    cx.notify();
                    return true;
                }
                "down" => {
                    if let Some(modal) = self.reference_modal.as_mut() {
                        modal.move_selection(1);
                        modal.status_toast = None;
                    }
                    self.ensure_visible_doc_images_loaded(cx);
                    cx.notify();
                    return true;
                }
                "enter" => {
                    let insert_code = self.reference_modal.as_ref().and_then(|m| {
                        m.active_hit().and_then(|hit| match hit.kind {
                            flow_api_spec::SearchHitKind::Api(spec) => {
                                if !spec.insert.is_empty() {
                                    Some(spec.insert.to_owned())
                                } else if !spec.example.is_empty() {
                                    Some(spec.example.to_owned())
                                } else {
                                    None
                                }
                            }
                            flow_api_spec::SearchHitKind::Guide { .. } => None,
                        })
                    });
                    if let Some(code) = insert_code {
                        self.handle_reference_modal_action(
                            ReferenceModalAction::InsertCode(code),
                            window,
                            cx,
                        );
                        return true;
                    }
                }
                _ => {}
            }
        }

        if self.container_composer.is_some()
            && !keystroke.modifiers.control
            && !keystroke.modifiers.platform
            && !keystroke.modifiers.alt
            && keystroke.key.as_str() == "escape"
        {
            self.container_composer = None;
            self.hovered_inline_range = None;
            self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
            cx.notify();
            return true;
        }
        if self.palette_composer.is_some()
            && !keystroke.modifiers.control
            && !keystroke.modifiers.platform
            && !keystroke.modifiers.alt
            && keystroke.key.as_str() == "escape"
        {
            self.palette_composer = None;
            self.hovered_inline_range = None;
            self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
            cx.notify();
            return true;
        }
        // Escape / Enter while an inline value picker is open must be intercepted ahead of
        // GPUI keybindings so `Enter` never leaks a browser `beforeinput` newline into `code_input`.
        if self.inline_picker.is_some()
            && !keystroke.modifiers.control
            && !keystroke.modifiers.platform
            && !keystroke.modifiers.alt
        {
            match keystroke.key.as_str() {
                "escape" => {
                    self.inline_picker = None;
                    self.hovered_inline_range = None;
                    self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                    cx.notify();
                    return true;
                }
                "enter" => {
                    self.submit_inline_picker_input(window, cx);
                    return true;
                }
                _ => {}
            }
        }
        if !self.code_input.focus_handle(cx).is_focused(window) {
            return false;
        }
        let mods = &keystroke.modifiers;
        let key = keystroke.key.as_str();
        let no_mods = !mods.control && !mods.platform && !mods.alt && !mods.shift;

        // Cmd/Ctrl+Enter runs the flow immediately; Shift+Cmd/Ctrl+Enter inserts a line above.
        if (mods.platform || mods.control) && !mods.alt && key == "enter" {
            if self.completion_popup.open {
                self.completion_popup.close();
            }
            if mods.shift {
                self.insert_code_line_above(window, cx);
            } else {
                self.run_current_flow(window, cx);
            }
            return true;
        }

        // VS Code clipboard & selection conventions when editing code:
        // - Cmd/Ctrl+C / Cmd/Ctrl+X with empty selection copies/cuts the whole line (+ `\n`)
        // - Cmd/Ctrl+V with empty selection after a whole-line copy/cut pastes the line above
        // - Cmd/Ctrl+L selects the current line (and extends one line per repeat)
        // - Cmd/Ctrl+Shift+K deletes the current line(s)
        // - Cmd/Ctrl+D selects word under cursor / adds next matching occurrence
        if (mods.platform || mods.control) && !mods.alt {
            if !mods.shift && key.eq_ignore_ascii_case("c") {
                return self.copy_or_cut_empty_selection_line(false, window, cx);
            }
            if !mods.shift && key.eq_ignore_ascii_case("x") {
                return self.copy_or_cut_empty_selection_line(true, window, cx);
            }
            if !mods.shift && key.eq_ignore_ascii_case("v") {
                return self.try_paste_whole_line(window, cx);
            }
            if !mods.shift && key.eq_ignore_ascii_case("l") {
                if self.completion_popup.open {
                    self.completion_popup.close();
                }
                self.expand_code_line_selection(cx);
                return true;
            }
            if mods.shift && key.eq_ignore_ascii_case("k") {
                if self.completion_popup.open {
                    self.completion_popup.close();
                }
                self.delete_active_code_lines(window, cx);
                return true;
            }
            if !mods.shift && key.eq_ignore_ascii_case("d") {
                if self.completion_popup.open {
                    self.completion_popup.close();
                }
                self.select_next_word_occurrence(cx);
                return true;
            }
        }

        // Explicit Ctrl+Space opens suggestions immediately on demand.
        if mods.control
            && !mods.platform
            && !mods.alt
            && !mods.shift
            && (key == "space" || keystroke.key_char.as_deref() == Some(" "))
        {
            self.trigger_code_completions(true, cx);
            return true;
        }

        if !self.completion_popup.open {
            // Snippet tab-stop navigation (`Tab` -> next stop, `Shift+Tab` -> prev stop, `Escape` -> exit)
            if self.snippet_session.is_some() && !mods.control && !mods.platform && !mods.alt {
                if key == "tab" {
                    let doc_len = self.code_input.read(cx).value().len();
                    if mods.shift {
                        if let Some(prev) = self
                            .snippet_session
                            .as_mut()
                            .and_then(|s| s.prev_stop(doc_len))
                        {
                            self.code_input.update(cx, |ed, cx| {
                                ed.set_selected_range(prev, cx);
                            });
                            cx.notify();
                        }
                        return true;
                    } else if let Some(sess) = self.snippet_session.as_mut() {
                        let (next_range, finished) = sess.next_stop(doc_len);
                        if finished {
                            self.snippet_session = None;
                        }
                        self.code_input.update(cx, |ed, cx| {
                            ed.set_selected_range(next_range, cx);
                        });
                        cx.notify();
                        return true;
                    }
                }
                if key == "escape" && !mods.shift {
                    self.snippet_session = None;
                    let cur = self.code_input.read(cx).cursor();
                    self.set_code_cursor_offset(cur, cx);
                    cx.notify();
                    return true;
                }
            }
            return false;
        }

        if no_mods {
            match key {
                "enter" | "tab" => {
                    let ix = self.completion_popup.selected_index;
                    self.accept_completion_at(ix, window, cx);
                    return true;
                }
                "down" => {
                    self.completion_popup.move_selection(1);
                    cx.notify();
                    return true;
                }
                "up" => {
                    self.completion_popup.move_selection(-1);
                    cx.notify();
                    return true;
                }
                "pagedown" => {
                    self.completion_popup.move_selection(6);
                    cx.notify();
                    return true;
                }
                "pageup" => {
                    self.completion_popup.move_selection(-6);
                    cx.notify();
                    return true;
                }
                "escape" => {
                    let cur = self.code_input.read(cx).cursor();
                    self.completion_popup.dismiss(Some(cur));
                    cx.notify();
                    return true;
                }
                "left" | "right" | "home" | "end" => {
                    self.completion_popup.close();
                    cx.notify();
                    return false;
                }
                _ => {}
            }
        } else if matches!(
            key,
            "enter" | "tab" | "up" | "down" | "left" | "right" | "home" | "end"
        ) {
            self.completion_popup.close();
            cx.notify();
        }
        false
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

        // Check if this completion item is a Flow tab-stop snippet.
        let snippet_def = item
            .data
            .as_ref()
            .and_then(|d| d.get("snippetTrigger"))
            .and_then(|v| v.as_str())
            .and_then(|trig| FLOW_SNIPPETS.iter().find(|s| s.trigger == trig));

        // Suppress the Change subscriber during synchronous completion insertion so the
        // inserted text never re-triggers the suggestion popup on its own trailing letter.
        let prev_suppress = self.suppress_editor_sync;
        self.suppress_editor_sync = true;
        let mut started_session: Option<(SnippetSession, std::ops::Range<usize>)> = None;

        if let Some(snip) = snippet_def {
            let (src, cur) = {
                let ed = self.code_input.read(cx);
                (ed.value().to_string(), ed.cursor())
            };
            let replace_start = item
                .text_edit
                .as_ref()
                .map(|te| {
                    let rope = Rope::from(src.as_str());
                    match te {
                        lsp_types::CompletionTextEdit::Edit(e) => {
                            gpui_component::input::RopeExt::position_to_offset(&rope, &e.range.start)
                        }
                        lsp_types::CompletionTextEdit::InsertAndReplace(e) => {
                            gpui_component::input::RopeExt::position_to_offset(&rope, &e.replace.start)
                        }
                    }
                })
                .unwrap_or_else(|| trigger_offset.min(cur));
            let replace_start = replace_start.min(cur);
            let (line_start, _) = crate::code_editor::line_bounds_at(&src, replace_start);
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
            self.code_input.update(cx, |editor, cx| {
                editor.insert_completion(&plain_item, replace_start..cur, window, cx);
                editor.focus(window, cx);
            });
            let new_len = self.code_input.read(cx).value().len();
            if let Some((session, first_stop)) = SnippetSession::start(expanded.stops, new_len) {
                self.code_input.update(cx, |editor, cx| {
                    editor.set_selected_range(first_stop.clone(), cx);
                });
                started_session = Some((session, first_stop));
            }
        } else {
            self.code_input.update(cx, |editor, cx| {
                let cur = editor.cursor();
                let start = trigger_offset.min(cur);
                editor.insert_completion(&item, start..cur, window, cx);
                editor.focus(window, cx);
            });
        }
        self.suppress_editor_sync = prev_suppress;
        self.snippet_session = started_session.map(|(s, _)| s);

        let updated = self.code_input.read(cx).value().to_string();
        self.inline_values.update(&updated);
        self.last_code_snapshot = updated;
        if self.flush_code_editor_to_flow(cx) {
            self.schedule_auto_run_with_delay(Duration::from_millis(550), cx);
        }
        cx.notify();
    }

    fn open_inline_value_picker(
        &mut self,
        occ: InlineValueOccurrence,
        anchor: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.completion_popup.close();
        if let InlineValueKind::BlockArray {
            blocks,
            quote,
            has_namespace,
            multiline,
            line_indent,
        } = occ.kind
        {
            let container_right = Some(self.code_input.read(cx).input_bounds().right());
            self.inline_picker = None;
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
        if let InlineValueKind::ContainerCall {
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
        } = occ.kind
        {
            self.inline_picker = None;
            self.palette_composer = None;
            if editable_in_composer {
                let kind = ContainerKind::from_method_or_block(&method, &container_block);
                let container_right = Some(self.code_input.read(cx).input_bounds().right());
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
            } else {
                let target_offset = occ.range.start;
                self.code_input.update(cx, |ed, cx| {
                    let clamped = target_offset.min(ed.value().len());
                    ed.set_selected_range(clamped..clamped, cx);
                    ed.focus(window, cx);
                });
            }
            return;
        }
        self.palette_composer = None;
        self.container_composer = None;
        let live_inputs = self.build_live_inline_inputs_map(cx);
        let (initial_input, placeholder) = match &occ.kind {
            InlineValueKind::Block { .. } => {
                (String::new(), "Search blocks (Enter to swap)...")
            }
            InlineValueKind::Item { .. } => {
                (String::new(), "Search items (Enter to swap)...")
            }
            InlineValueKind::Color { rgba, format, .. } => {
                (format_color_as(*rgba, *format), "#rrggbb or rgb(r, g, b)...")
            }
            InlineValueKind::BlockArray { .. } | InlineValueKind::ContainerCall { .. } => {
                (String::new(), "Search blocks...")
            }
            InlineValueKind::InputBinding { name, .. } => match live_inputs.get(name) {
                Some(info) => match &info.widget {
                    InlineInputWidget::Number { value, integer, .. } => {
                        let s = if *integer {
                            format!("{}", value.round() as i64)
                        } else {
                            format!("{value}")
                        };
                        (s, "Enter number...")
                    }
                    InlineInputWidget::Text { value } => (value.clone(), "Enter text..."),
                    InlineInputWidget::Vec3 { value } => (
                        format!("{}, {}, {}", value[0], value[1], value[2]),
                        "x, y, z",
                    ),
                    InlineInputWidget::Block { .. } => {
                        (String::new(), "Search blocks (Enter to set)...")
                    }
                    _ => (String::new(), "Value..."),
                },
                None => (String::new(), "Value..."),
            },
        };
        self.inline_picker = Some(InlineValuePickerState {
            occurrence: occ,
            anchor,
            search_query: initial_input.clone(),
            custom_color_text: initial_input.clone(),
        });
        self.inline_picker_input.update(cx, |inp, cx| {
            inp.set_placeholder(placeholder, window, cx);
            inp.set_value(initial_input, window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    /// Open the Palette Composer for the block array under the caret, or to insert a new
    /// block array at the caret if the caret isn't inside an existing block array.
    fn open_palette_composer_at_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.completion_popup.close();
        self.inline_picker = None;
        let (src, cursor, anchor) = {
            let ed = self.code_input.read(cx);
            let cur = ed.cursor();
            let cb = ed
                .range_to_bounds(&(cur..cur))
                .unwrap_or_else(|| ed.input_bounds());
            let anchor = gpui::point(cb.origin.x, cb.bottom() + px(4.0));
            (ed.value().to_string(), cur, anchor)
        };
        self.inline_values.update(&src);
        if let Some(occ) = self
            .inline_values
            .occurrences
            .iter()
            .find(|o| {
                matches!(o.kind, InlineValueKind::BlockArray { .. })
                    && o.range.start <= cursor
                    && cursor <= o.range.end
            })
            .cloned()
        {
            self.open_inline_value_picker(occ, anchor, window, cx);
            return;
        }
        let (line_start, _) = crate::code_editor::line_bounds_at(&src, cursor);
        let line_indent: String = src[line_start..cursor.min(src.len())]
            .chars()
            .take_while(|&c| c == ' ' || c == '\t')
            .collect();
        let container_right = Some(self.code_input.read(cx).input_bounds().right());
        self.palette_composer = Some(PaletteComposerState {
            target_range: cursor..cursor,
            anchor,
            container_right,
            blocks: Vec::new(),
            selected_idx: None,
            hovered_block: None,
            category: BlockCategory::All,
            search_query: String::new(),
            quote: '\'',
            has_namespace: true,
            multiline: true,
            line_indent,
            gradient_steps: 7,
        });
        self.palette_composer_input.update(cx, |inp, cx| {
            inp.set_value(String::new(), window, cx);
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
                self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                cx.notify();
            }
            PaletteComposerAction::Apply => {
                let Some(comp) = self.palette_composer.take() else {
                    return;
                };
                self.hovered_inline_range = None;
                let replacement = comp.format_replacement();
                let count = comp.blocks.len();
                self.replace_code_inner_range(comp.target_range, replacement, window, cx);
                self.status = format!("Updated block palette ({count} blocks)");
                cx.notify();
            }
            PaletteComposerAction::AppendBlock(bid) => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    comp.blocks.push(bid);
                    comp.selected_idx = Some(comp.blocks.len() - 1);
                    cx.notify();
                }
            }
            PaletteComposerAction::SelectTrayIndex(idx) => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    comp.selected_idx = if comp.selected_idx == Some(idx) {
                        None
                    } else if idx < comp.blocks.len() {
                        Some(idx)
                    } else {
                        None
                    };
                    cx.notify();
                }
            }
            PaletteComposerAction::MoveSelected(delta) => {
                if let Some(comp) = self.palette_composer.as_mut()
                    && let Some(idx) = comp.selected_idx
                    && idx < comp.blocks.len()
                {
                    let target = (idx as isize + delta)
                        .clamp(0, comp.blocks.len().saturating_sub(1) as isize)
                        as usize;
                    if target != idx {
                        comp.blocks.swap(idx, target);
                        comp.selected_idx = Some(target);
                        cx.notify();
                    }
                }
            }
            PaletteComposerAction::RemoveTrayIndex(idx) => {
                if let Some(comp) = self.palette_composer.as_mut()
                    && idx < comp.blocks.len()
                {
                    comp.blocks.remove(idx);
                    comp.selected_idx = comp.selected_idx.and_then(|s| {
                        if comp.blocks.is_empty() {
                            None
                        } else if s >= comp.blocks.len() {
                            Some(comp.blocks.len() - 1)
                        } else {
                            Some(s)
                        }
                    });
                    cx.notify();
                }
            }
            PaletteComposerAction::SortLightness(desc) => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    sort_blocks_by_lightness(&mut comp.blocks, desc);
                    comp.selected_idx = None;
                    cx.notify();
                }
            }
            PaletteComposerAction::SortHue => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    sort_blocks_by_hue(&mut comp.blocks);
                    comp.selected_idx = None;
                    cx.notify();
                }
            }
            PaletteComposerAction::Reverse => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    comp.blocks.reverse();
                    comp.selected_idx = None;
                    cx.notify();
                }
            }
            PaletteComposerAction::Dedupe => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    dedup_preserving_order(&mut comp.blocks);
                    comp.selected_idx = None;
                    cx.notify();
                }
            }
            PaletteComposerAction::FillGradient => {
                if let Some(comp) = self.palette_composer.as_mut()
                    && comp.blocks.len() >= 2
                {
                    let from = comp.blocks.first().cloned().unwrap_or_default();
                    let to = comp.blocks.last().cloned().unwrap_or_default();
                    comp.blocks = generate_oklab_block_gradient(
                        &from,
                        &to,
                        comp.gradient_steps,
                        comp.category,
                    );
                    comp.selected_idx = None;
                    cx.notify();
                }
            }
            PaletteComposerAction::SetGradientSteps(steps) => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    comp.gradient_steps = steps;
                    cx.notify();
                }
            }
            PaletteComposerAction::ClearTray => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    comp.blocks.clear();
                    comp.selected_idx = None;
                    cx.notify();
                }
            }
            PaletteComposerAction::LoadPreset(pid) => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    comp.blocks = preset_block_list(pid);
                    comp.selected_idx = None;
                    cx.notify();
                }
            }
            PaletteComposerAction::SetCategory(cat) => {
                if let Some(comp) = self.palette_composer.as_mut() {
                    comp.category = cat;
                    cx.notify();
                }
            }
            PaletteComposerAction::HoverBlock(bid) => {
                if let Some(comp) = self.palette_composer.as_mut()
                    && comp.hovered_block != bid
                {
                    comp.hovered_block = bid;
                    cx.notify();
                }
            }
        }
    }

    fn open_container_composer_at_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.completion_popup.close();
        self.inline_picker = None;
        self.palette_composer = None;
        let (src, cursor, anchor) = {
            let ed = self.code_input.read(cx);
            let cur = ed.cursor();
            let cb = ed
                .range_to_bounds(&(cur..cur))
                .unwrap_or_else(|| ed.input_bounds());
            let anchor = gpui::point(cb.origin.x, cb.bottom() + px(4.0));
            (ed.value().to_string(), cur, anchor)
        };
        self.inline_values.update(&src);
        if let Some(occ) = self
            .inline_values
            .occurrences
            .iter()
            .find(|o| {
                matches!(
                    o.kind,
                    InlineValueKind::ContainerCall {
                        editable_in_composer: true,
                        ..
                    }
                ) && o.range.start <= cursor
                    && cursor <= o.range.end
            })
            .cloned()
        {
            self.open_inline_value_picker(occ, anchor, window, cx);
            return;
        }
        let (line_start, _) = crate::code_editor::line_bounds_at(&src, cursor);
        let line_indent: String = src[line_start..cursor.min(src.len())]
            .chars()
            .take_while(|&c| c == ' ' || c == '\t')
            .collect();
        let container_right = Some(self.code_input.read(cx).input_bounds().right());
        self.container_composer = Some(ContainerComposerState {
            replace_range: None,
            anchor,
            container_right,
            receiver: "b".to_owned(),
            kind: ContainerKind::Chest,
            coords: "0, 1, 0".to_owned(),
            facing: "south".to_owned(),
            custom_name: None,
            color: None,
            items: vec![
                ("minecraft:diamond".to_owned(), 16),
                ("minecraft:oak_planks".to_owned(), 64),
            ],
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
                self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                cx.notify();
            }
            ContainerComposerAction::Apply => {
                let Some(comp) = self.container_composer.take() else {
                    return;
                };
                self.hovered_inline_range = None;
                let js = comp.format_js();
                let range = comp.replace_range.unwrap_or_else(|| {
                    let cur = self.code_input.read(cx).cursor();
                    cur..cur
                });
                self.replace_code_inner_range(range, js, window, cx);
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

    fn open_reference_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.completion_popup.close();
        self.inline_picker = None;
        self.palette_composer = None;
        self.container_composer = None;
        self.add_menu = None;
        self.examples_menu_open = false;

        let initial_sym = {
            let ed = self.code_input.read(cx);
            let src = ed.value().to_string();
            let cur = ed.cursor();
            crate::code_editor::symbol_at_cursor(&src, cur)
        };

        self.reference_modal = Some(ReferenceModalState::open(initial_sym.as_deref()));
        #[cfg(target_arch = "wasm32")]
        crate::viewers::webgl_viewport::set_modal_occluded(true);

        self.reference_search_input.update(cx, |inp, cx| {
            inp.set_value(String::new(), window, cx);
            inp.focus(window, cx);
        });
        self.ensure_visible_doc_images_loaded(cx);
        cx.notify();
    }

    fn close_reference_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reference_modal = None;
        #[cfg(target_arch = "wasm32")]
        crate::viewers::webgl_viewport::set_modal_occluded(false);
        if self.editing_code_node.is_some() {
            self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
        }
        cx.notify();
    }

    #[cfg_attr(not(target_arch = "wasm32"), allow(unused_variables))]
    fn ensure_visible_doc_images_loaded(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = match self.reference_modal.as_ref() {
            Some(modal) => modal
                .visible_doc_image_paths()
                .into_iter()
                .map(str::to_owned)
                .collect(),
            None => return,
        };
        for path in paths {
            if self.doc_image_cache.contains_key(&path) {
                continue;
            }
            self.doc_image_cache
                .insert(path.clone(), DocImageEntry::Loading);
            #[cfg(target_arch = "wasm32")]
            {
                let path_clone = path.clone();
                cx.spawn(async move |this, cx| {
                    let loaded =
                        crate::host::fetch_doc_image_web(path_clone.clone()).await;
                    let _ = this.update(cx, |studio, cx| {
                        let entry = match loaded {
                            Some((image, width, height)) => DocImageEntry::Loaded {
                                image,
                                width,
                                height,
                            },
                            None => DocImageEntry::Unavailable,
                        };
                        studio.doc_image_cache.insert(path_clone, entry);
                        cx.notify();
                    });
                })
                .detach();
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let entry = match crate::reference_modal::load_doc_image_native(&path) {
                    Some((image, width, height)) => DocImageEntry::Loaded {
                        image,
                        width,
                        height,
                    },
                    None => DocImageEntry::Unavailable,
                };
                self.doc_image_cache.insert(path, entry);
            }
        }
    }

    fn handle_reference_modal_action(
        &mut self,
        action: ReferenceModalAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ReferenceModalAction::Close => {
                self.close_reference_modal(window, cx);
            }
            ReferenceModalAction::SelectIndex(idx) => {
                if let Some(modal) = self.reference_modal.as_mut() {
                    if idx < modal.hits.len() {
                        modal.selected = idx;
                        modal.active_guide_section = None;
                        modal.status_toast = None;
                    }
                }
                self.ensure_visible_doc_images_loaded(cx);
                cx.notify();
            }
            ReferenceModalAction::SetMode(mode) => {
                if let Some(modal) = self.reference_modal.as_mut() {
                    modal.set_mode(mode);
                    modal.status_toast = None;
                }
                self.ensure_visible_doc_images_loaded(cx);
                cx.notify();
            }
            ReferenceModalAction::SetCategory(cat) => {
                if let Some(modal) = self.reference_modal.as_mut() {
                    modal.set_category(cat);
                    modal.status_toast = None;
                }
                self.ensure_visible_doc_images_loaded(cx);
                cx.notify();
            }
            ReferenceModalAction::QuickQuery(q) => {
                let q_str = q.to_owned();
                if let Some(modal) = self.reference_modal.as_mut() {
                    modal.set_query(q_str.clone());
                    modal.status_toast = None;
                }
                self.reference_search_input.update(cx, |inp, cx| {
                    inp.set_value(q_str, window, cx);
                    inp.focus(window, cx);
                });
                self.ensure_visible_doc_images_loaded(cx);
                cx.notify();
            }
            ReferenceModalAction::SelectGuideSection(sec_id) => {
                if let Some(modal) = self.reference_modal.as_mut() {
                    modal.active_guide_section = Some(sec_id);
                    modal.detail_scroll.scroll_to_item(0);
                }
                cx.notify();
            }
            ReferenceModalAction::CopyCode(code) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(code));
                if let Some(modal) = self.reference_modal.as_mut() {
                    modal.status_toast = Some("Copied to clipboard".to_owned());
                }
                cx.notify();
            }
            ReferenceModalAction::InsertCode(code) => {
                self.close_reference_modal(window, cx);
                if self.editing_code_node.is_some() {
                    let cur = self.code_input.read(cx).cursor();
                    self.replace_code_inner_range(cur..cur, code, window, cx);
                } else {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(code));
                    self.status = "Copied snippet to clipboard (open a code node to insert)".into();
                    cx.notify();
                }
            }
        }
    }

    fn submit_inline_picker_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let q = self.inline_picker_input.read(cx).value().trim().to_owned();
        let kind = self.inline_picker.as_ref().map(|p| p.occurrence.kind.clone());
        match kind {
            Some(InlineValueKind::Block { .. }) => {
                let target = if q.is_empty() {
                    catalog().all().first().map(|b| b.id.to_owned())
                } else {
                    catalog()
                        .search(&q, None, None, 1)
                        .into_iter()
                        .next()
                        .map(|b| b.id.to_owned())
                };
                if let Some(bid) = target {
                    self.apply_inline_block_pick(bid, window, cx);
                }
            }
            Some(InlineValueKind::Item { .. }) => {
                if let Some(first) = search_items(ItemCategory::All, &q, 1).into_iter().next() {
                    self.apply_inline_block_pick(first.id, window, cx);
                }
            }
            Some(InlineValueKind::Color { .. }) => {
                if let Some((col, _)) = parse_color_literal(&q) {
                    self.apply_inline_color_pick(col, window, cx);
                }
            }
            Some(InlineValueKind::InputBinding { name, .. }) => {
                let live_inputs = self.build_live_inline_inputs_map(cx);
                if let Some(info) = live_inputs.get(&name) {
                    match &info.widget {
                        InlineInputWidget::Number { integer, .. } => {
                            if let Ok(num) = q.parse::<f64>() {
                                let v = if *integer {
                                    Value::from(num.round() as i64)
                                } else {
                                    Value::from(num)
                                };
                                self.handle_inline_input_action(
                                    InlineInputAction::SetValue { name, value: v },
                                    window,
                                    cx,
                                );
                                self.inline_picker = None;
                                self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                            }
                        }
                        InlineInputWidget::Block { .. } => {
                            if let Some(blk) = catalog().search(&q, None, None, 1).into_iter().next() {
                                self.handle_inline_input_action(
                                    InlineInputAction::SetValue {
                                        name,
                                        value: Value::String(blk.id.to_owned()),
                                    },
                                    window,
                                    cx,
                                );
                                self.inline_picker = None;
                                self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                            }
                        }
                        InlineInputWidget::Text { .. } => {
                            self.handle_inline_input_action(
                                InlineInputAction::SetValue {
                                    name,
                                    value: Value::String(q),
                                },
                                window,
                                cx,
                            );
                            self.inline_picker = None;
                            self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                        }
                        InlineInputWidget::Vec3 { .. } => {
                            let nums: Vec<f64> = q
                                .trim_matches(|c| c == '[' || c == ']' || c == ' ')
                                .split(',')
                                .filter_map(|s| s.trim().parse::<f64>().ok())
                                .collect();
                            if nums.len() == 3 {
                                self.handle_inline_input_action(
                                    InlineInputAction::SetValue {
                                        name,
                                        value: serde_json::json!(nums),
                                    },
                                    window,
                                    cx,
                                );
                                self.inline_picker = None;
                                self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some(InlineValueKind::BlockArray { .. } | InlineValueKind::ContainerCall { .. })
            | None => {}
        }
    }

    /// Build the live inline-input control map for the currently active code node,
    /// supporting BOTH single-script flows (`input.*(...)` with or without canvas Input nodes)
    /// AND multi-node flows (`inputs.<port>` wired from input nodes, upstream nodes, or unwired).
    fn build_live_inline_inputs_map(
        &self,
        cx: &Context<Self>,
    ) -> HashMap<String, InlineInputControlInfo> {
        let mut map: HashMap<String, InlineInputControlInfo> = HashMap::new();
        let Some(active_nid) = self.active_code_node_id() else {
            return map;
        };

        // 1. Index all canvas `input` field nodes by field name for fallback matching.
        let mut field_nodes_by_name: HashMap<String, (&crate::flow_doc::FlowNode, FlowField)> =
            HashMap::new();
        for n in &self.flow.nodes {
            if n.is_field_node()
                && let Some(f) = n.field()
            {
                field_nodes_by_name.insert(f.name.clone(), (n, f));
            }
        }

        // 2. Populate from inspected code-node input slots (covers wired input nodes,
        //    upstream-wired ports, and unwired declared ports).
        for slot in inspect_node_inputs(&self.flow, &active_nid) {
            match slot {
                NodeInputSlot::WiredFromInputNode {
                    port_name,
                    input_node_id,
                    field,
                    ..
                } => {
                    if let Some(in_node) = self.flow.find_node(&input_node_id) {
                        let val = in_node.effective_value().or_else(|| {
                            in_node
                                .input_file_path()
                                .map(|p| Value::String(p.to_owned()))
                        });
                        if let Some(widget) = flow_type_to_inline_widget(&field.field_type, val.as_ref()) {
                            let info = InlineInputControlInfo {
                                name: port_name.clone(),
                                label: field.display_label().to_owned(),
                                widget,
                                field_node_id: Some(input_node_id),
                                is_overridden: in_node.is_overridden(),
                                upstream_label: None,
                            };
                            map.insert(field.name.clone(), info.clone());
                            map.insert(port_name, info);
                        }
                    }
                }
                NodeInputSlot::WiredFromUpstreamNode {
                    port_name,
                    port_type,
                    source_node_label,
                    ..
                } => {
                    let ov = self
                        .node_port_overrides
                        .get(&(active_nid.clone(), port_name.clone()));
                    if let Some(widget) = flow_type_to_inline_widget(&port_type, ov) {
                        map.insert(
                            port_name.clone(),
                            InlineInputControlInfo {
                                name: port_name.clone(),
                                label: port_name,
                                widget,
                                field_node_id: None,
                                is_overridden: ov.is_some(),
                                upstream_label: Some(format!("← {source_node_label}")),
                            },
                        );
                    }
                }
                NodeInputSlot::Unwired {
                    port_name,
                    port_type,
                    default_value,
                } => {
                    if let Some((in_node, field)) = field_nodes_by_name.get(&port_name) {
                        let val = in_node.effective_value().or_else(|| {
                            in_node
                                .input_file_path()
                                .map(|p| Value::String(p.to_owned()))
                        });
                        if let Some(widget) =
                            flow_type_to_inline_widget(&field.field_type, val.as_ref())
                        {
                            map.insert(
                                port_name.clone(),
                                InlineInputControlInfo {
                                    name: port_name,
                                    label: field.display_label().to_owned(),
                                    widget,
                                    field_node_id: Some(in_node.id.clone()),
                                    is_overridden: in_node.is_overridden(),
                                    upstream_label: None,
                                },
                            );
                            continue;
                        }
                    }
                    let ov = self
                        .node_port_overrides
                        .get(&(active_nid.clone(), port_name.clone()));
                    let eff = ov.or(default_value.as_ref());
                    if let Some(widget) = flow_type_to_inline_widget(&port_type, eff) {
                        map.insert(
                            port_name.clone(),
                            InlineInputControlInfo {
                                name: port_name.clone(),
                                label: port_name,
                                widget,
                                field_node_id: None,
                                is_overridden: ov.is_some(),
                                upstream_label: None,
                            },
                        );
                    }
                }
            }
        }

        // 3. Populate any `input.<method>('name', ...)` declarations directly from the live buffer
        //    so even freshly typed single-script inputs get instant inline controls right away!
        let src = self.code_input.read(cx).value().to_string();
        for occ in self.inline_values.occurrences.iter() {
            if let InlineValueKind::InputBinding { name, method } = &occ.kind {
                if map.contains_key(name) || method == "port" {
                    continue;
                }
                // Check canvas input node first
                if let Some((in_node, field)) = field_nodes_by_name.get(name) {
                    let val = in_node.effective_value();
                    if let Some(widget) =
                        flow_type_to_inline_widget(&field.field_type, val.as_ref())
                    {
                        map.insert(
                            name.clone(),
                            InlineInputControlInfo {
                                name: name.clone(),
                                label: field.display_label().to_owned(),
                                widget,
                                field_node_id: Some(in_node.id.clone()),
                                is_overridden: in_node.is_overridden(),
                                upstream_label: None,
                            },
                        );
                        continue;
                    }
                }
                let call_src = src.get(occ.range.clone()).unwrap_or("");
                let ov = self
                    .node_port_overrides
                    .get(&(active_nid.clone(), name.clone()));
                if let Some(widget) = infer_widget_from_input_call(method, call_src, ov) {
                    map.insert(
                        name.clone(),
                        InlineInputControlInfo {
                            name: name.clone(),
                            label: name.clone(),
                            widget,
                            field_node_id: None,
                            is_overridden: ov.is_some(),
                            upstream_label: None,
                        },
                    );
                }
            }
        }
        map
    }

    fn handle_inline_input_action(
        &mut self,
        action: InlineInputAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live_inputs = self.build_live_inline_inputs_map(cx);
        let Some(active_nid) = self.active_code_node_id() else {
            return;
        };
        match action {
            InlineInputAction::SetValue { name, value } => {
                if let Some(field_nid) = live_inputs.get(&name).and_then(|i| i.field_node_id.clone())
                {
                    self.set_node_value(&field_nid, value, cx);
                } else {
                    self.set_unwired_port_override(active_nid, name, value, cx);
                }
            }
            InlineInputAction::Reset { name } => {
                if let Some(field_nid) = live_inputs.get(&name).and_then(|i| i.field_node_id.clone())
                {
                    self.reset_node_to_default(&field_nid, window, cx);
                } else {
                    self.node_port_overrides.remove(&(active_nid, name));
                    self.schedule_auto_run_if_enabled(cx);
                    cx.notify();
                }
            }
            InlineInputAction::PickFile { name } => {
                if let Some(field_nid) = live_inputs.get(&name).and_then(|i| i.field_node_id.clone())
                {
                    self.prompt_input_file(field_nid, cx);
                } else {
                    self.status = format!("Wire an Input File node to `{name}` to upload a file");
                    cx.notify();
                }
            }
        }
    }

    fn replace_code_inner_range(
        &mut self,
        range: std::ops::Range<usize>,
        replacement: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur_len = self.code_input.read(cx).value().len();
        if range.start > range.end || range.end > cur_len {
            return;
        }
        // Leave `insert_text: None` so `insert_completion` replaces `range` (rather than
        // collapsing to `range.end..range.end`).
        let item = lsp_types::CompletionItem {
            label: replacement,
            insert_text: None,
            ..Default::default()
        };
        let prev_suppress = self.suppress_editor_sync;
        self.suppress_editor_sync = true;
        self.code_input.update(cx, |editor, cx| {
            editor.insert_completion(&item, range, window, cx);
            editor.focus(window, cx);
        });
        self.suppress_editor_sync = prev_suppress;

        let updated = self.code_input.read(cx).value().to_string();
        self.inline_values.update(&updated);
        self.last_code_snapshot = updated;
        if self.flush_code_editor_to_flow(cx) {
            self.schedule_auto_run_with_delay(Duration::from_millis(120), cx);
        }
        cx.notify();
    }

    fn apply_inline_block_pick(
        &mut self,
        canonical_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.inline_picker.take() else {
            return;
        };
        self.hovered_inline_range = None;
        if let Some(replacement) = picker
            .occurrence
            .format_block_replacement(&canonical_id)
            .or_else(|| picker.occurrence.format_item_replacement(&canonical_id))
        {
            self.replace_code_inner_range(picker.occurrence.inner_range, replacement, window, cx);
        }
    }

    fn apply_inline_color_pick(
        &mut self,
        col: [u8; 4],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.inline_picker.take() else {
            return;
        };
        self.hovered_inline_range = None;
        if let Some(replacement) = picker.occurrence.format_color_replacement(col) {
            self.replace_code_inner_range(picker.occurrence.inner_range, replacement, window, cx);
        }
    }

    /// Synchronize the active code editor buffer into `self.flow`.
    ///
    /// Returns `true` when the node's stored source changed. Falls back to the first
    /// code node if `editing_code_node` was unset while a code node exists, so user
    /// edits can never be silently dropped on the floor.
    fn flush_code_editor_to_flow(&mut self, cx: &mut Context<Self>) -> bool {
        let node_id = self
            .editing_code_node
            .clone()
            .filter(|id| {
                self.flow
                    .find_node(id)
                    .is_some_and(|n| n.node_type == "code")
            })
            .or_else(|| {
                let first = self.code_nodes_ordered().into_iter().next().map(|(id, _, _)| id);
                if let Some(id) = first.as_ref() {
                    self.editing_code_node = Some(id.clone());
                }
                first
            });
        let Some(node_id) = node_id else {
            return false;
        };
        let updated = self.code_input.read(cx).value().to_string();
        let unchanged = self
            .flow
            .find_node(&node_id)
            .and_then(|n| n.code())
            .is_some_and(|cur| cur == updated);
        if unchanged {
            return false;
        }
        if self.flow.find_node(&node_id).is_some() {
            let line_count = updated.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
            let events = self.workspace.dispatch(flow_workspace::WorkspaceCommand::EditCode {
                node_id: Some(node_id.clone()),
                source: updated.clone(),
                sync_now: false,
            });
            if let Some(node) = self.flow.find_node_mut(&node_id) {
                node.set_code(updated);
            }
            if self.workspace.is_dirty()
                || events
                    .iter()
                    .any(|e| matches!(e, flow_workspace::WorkspaceEvent::DirtyChanged(true)))
            {
                self.mark_dirty();
            }
            if self.panel_visibility.is_visible(StudioPanelKind::Graph) {
                self.refresh_code_preview(&node_id, cx);
            }
            self.schedule_code_diagnostics(line_count, cx);
            self.schedule_script_input_sync(cx);
            return true;
        }
        false
    }

    fn refresh_editor_node_ctx(&self, node_id: &str) {
        let Some(node) = self.flow.find_node(node_id) else {
            return;
        };
        let ports = extract_node_ports(node);
        if let Ok(mut guard) = self.editor_node_ctx.write() {
            *guard = EditorNodeContext {
                node_id: node.id.clone(),
                node_title: node.label(),
                inputs: ports
                    .inputs
                    .into_iter()
                    .map(|p| PortHint {
                        id: p.id,
                        label: p.label,
                        type_name: p.flow_type.display_name(),
                    })
                    .collect(),
                outputs: ports
                    .outputs
                    .into_iter()
                    .map(|p| PortHint {
                        id: p.id,
                        label: p.label,
                        type_name: p.flow_type.display_name(),
                    })
                    .collect(),
            };
        }
    }

    /// Synchronize single-script `input.<kind>(...)` declarations from the active code node into
    /// `self.flow`'s input nodes, wires, contract, and interface through [`flow_workspace::FlowWorkspace`].
    /// When the script has syntax errors, the last good inputs stay untouched and diagnostics show
    /// the error.
    fn sync_active_script_inputs(&mut self, cx: &mut Context<Self>) -> bool {
        if is_multi_node_flow(&self.flow) {
            return false;
        }
        let Some(node_id) = self.active_code_node_id() else {
            return false;
        };
        // Keep workspace synced with any inspector/input value edits made outside the code buffer.
        self.workspace.document = self.flow.clone();
        self.workspace.active_code_node_id = Some(node_id.clone());
        let events = self
            .workspace
            .dispatch(flow_workspace::WorkspaceCommand::FlushScriptSync);
        let inputs_changed = events
            .iter()
            .any(|e| matches!(e, flow_workspace::WorkspaceEvent::InputsChanged(r) if r.changed));
        if inputs_changed {
            self.flow = self.workspace.document().clone();
            // Drop cached port overrides and file previews for removed or kind-changed inputs.
            let live_ids: HashSet<String> = self
                .flow
                .nodes
                .iter()
                .filter(|n| n.is_field_node())
                .map(|n| n.id.clone())
                .collect();
            let live_names: HashSet<String> = self
                .flow
                .nodes
                .iter()
                .filter(|n| n.is_field_node())
                .filter_map(|n| n.field().map(|f| f.name))
                .collect();
            self.node_port_overrides
                .retain(|(nid, pname), _| nid != &node_id || live_names.contains(pname));
            self.input_file_previews
                .retain(|nid, _| live_ids.contains(nid));
            #[cfg(target_arch = "wasm32")]
            self.uploaded_files
                .retain(|nid, _| live_ids.contains(nid));

            self.mark_dirty();
            self.refresh_editor_node_ctx(&node_id);
            self.refresh_code_diagnostics(cx);
            self.reproject_canvas(false, cx);
            cx.notify();
            true
        } else {
            if !self.workspace.syntax_problems().is_empty() {
                self.refresh_code_diagnostics(cx);
            }
            false
        }
    }

    fn schedule_script_input_sync(&mut self, cx: &mut Context<Self>) {
        if is_multi_node_flow(&self.flow) {
            return;
        }
        self.script_sync_generation = self.script_sync_generation.wrapping_add(1);
        let sync_gen = self.script_sync_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = this.update(cx, |studio, cx| {
                if studio.script_sync_generation == sync_gen {
                    studio.sync_active_script_inputs(cx);
                }
            });
        })
        .detach();
    }

    fn adjust_editor_font_size(&mut self, next_size: f32, cx: &mut Context<Self>) {
        let clamped = next_size.clamp(11.0, 20.0);
        if (clamped - self.editor_font_size).abs() > 0.05 {
            self.editor_font_size = clamped;
            self.status = format!("Editor font size: {:.0}px", clamped);
            cx.notify();
        }
    }

    /// Return all code nodes in the flow ordered left-to-right on the graph (custom scripts
    /// first when mixing custom and visual presets, preserving document order on ties).
    fn code_nodes_ordered(&self) -> Vec<(String, String, bool)> {
        let mut nodes: Vec<(bool, i64, usize, String, String)> = self
            .flow
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.node_type == "code")
            .map(|(ix, n)| {
                let x_ord = (n.position.x * 10.0).round() as i64;
                (n.is_preset_node(), x_ord, ix, n.id.clone(), n.label())
            })
            .collect();
        nodes.sort_by_key(|(is_preset, x_ord, ix, _, _)| (*is_preset, *x_ord, *ix));
        nodes
            .into_iter()
            .map(|(is_preset, _, _, id, label)| (id, label, is_preset))
            .collect()
    }

    /// Load a specific code node into `code_input`, updating LSP port hints, node label input,
    /// and diagnostics without altering the workspace layout.
    fn load_code_node_into_editor(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.flow.find_node(node_id).cloned() else {
            return;
        };
        if node.node_type != "code" {
            return;
        }
        let code = node.code().unwrap_or("").to_owned();
        let ports = extract_node_ports(&node);
        if let Ok(mut guard) = self.editor_node_ctx.write() {
            *guard = EditorNodeContext {
                node_id: node.id.clone(),
                node_title: node.label(),
                inputs: ports
                    .inputs
                    .into_iter()
                    .map(|p| PortHint {
                        id: p.id,
                        label: p.label,
                        type_name: p.flow_type.display_name(),
                    })
                    .collect(),
                outputs: ports
                    .outputs
                    .into_iter()
                    .map(|p| PortHint {
                        id: p.id,
                        label: p.label,
                        type_name: p.flow_type.display_name(),
                    })
                    .collect(),
            };
        }
        self.editing_code_node = Some(node.id.clone());
        self.editing_node_id = Some(node.id.clone());
        let lbl = node.label();
        if self.node_label_input.read(cx).value().as_ref() != lbl.as_str() {
            self.suppress_editor_sync = true;
            self.node_label_input.update(cx, |inp, cx| {
                inp.set_value(lbl, window, cx);
            });
            self.suppress_editor_sync = false;
        }
        if self.code_input.read(cx).value().as_ref() != code.as_str() {
            self.suppress_editor_sync = true;
            self.code_input.update(cx, |input, cx| {
                input.set_value(code.clone(), window, cx);
            });
            self.suppress_editor_sync = false;
        }
        self.inline_values.update(&code);
        self.inline_picker = None;
        self.hovered_inline_range = None;
        self.last_code_snapshot = code;
        self.completion_popup.close();
        self.refresh_code_diagnostics(cx);
    }

    /// Guarantee `editing_code_node` points to an existing code node in `self.flow` whenever
    /// the flow contains at least one code node.
    fn ensure_active_code_node(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cur) = self.editing_code_node.clone()
            && self
                .flow
                .find_node(&cur)
                .is_some_and(|n| n.node_type == "code")
        {
            return;
        }
        if let Some((first_id, _, _)) = self.code_nodes_ordered().into_iter().next() {
            self.load_code_node_into_editor(&first_id, window, cx);
        } else {
            self.editing_code_node = None;
        }
    }

    /// Promote a code node into full-height `Code` mode, remembering the prior graph layout
    /// so `← Graph` / `Cmd+Shift+G` returns without losing graph context.
    fn enter_code_focus(
        &mut self,
        node_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_preset != Some(WorkspacePreset::Code) {
            self.return_from_code_preset =
                Some(self.active_preset.unwrap_or(WorkspacePreset::Studio));
        }
        self.canvas.update(cx, |c, cx| {
            c.graph.selection.select_only_node(NodeId::new(node_id.clone()));
            cx.notify();
        });
        self.load_code_node_into_editor(&node_id, window, cx);
        if is_multi_node_flow(&self.flow) {
            self.run_scope = RunScope::Node;
            self.selected_output_key = None;
        }
        if self.active_preset != Some(WorkspacePreset::Code) {
            let layout = build_preset_layout_for_width(
                WorkspacePreset::Code,
                self.is_narrow_viewport,
                &self.graph_panel,
                &self.code_panel,
                &self.inspect_panel,
                &self.run_panel,
            );
            self.suppress_preset_clear = true;
            self.dock_area.update(cx, |area, cx| {
                area.set_zoomed_out(window, cx);
                area.set_center(layout, window, cx);
            });
            self.active_preset = Some(WorkspacePreset::Code);
            let entity = cx.entity();
            cx.defer(move |cx| {
                entity.update(cx, |this, _| {
                    this.suppress_preset_clear = false;
                });
            });
        } else {
            self.focus_panel(StudioPanelKind::Code, window, cx);
        }
        if is_multi_node_flow(&self.flow) && self.auto_run {
            self.schedule_auto_run_with_delay(Duration::from_millis(40), cx);
        }
        self.code_input.update(cx, |ed, cx| ed.focus(window, cx));
        cx.notify();
    }

    fn return_to_graph_from_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .return_from_code_preset
            .take()
            .unwrap_or(WorkspacePreset::Studio);
        self.apply_workspace_preset(target, window, cx);
    }

    fn add_new_code_node_and_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_x = self
            .flow
            .nodes
            .iter()
            .map(|n| n.position.x)
            .fold(120.0_f64, f64::max)
            + 320.0;
        let new_node = create_node_from_template(&self.flow, NodeTemplate::Code, next_x, 180.0);
        let new_id = new_node.id.clone();
        self.flow.nodes.push(new_node);
        self.mark_dirty();
        self.reproject_canvas(false, cx);
        self.enter_code_focus(new_id, window, cx);
    }

    fn insert_input_port_snippet(
        &mut self,
        port: &PortHint,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snippet = format!("{}\n", input_snippet_for_port(port));
        self.code_input.update(cx, |editor, cx| {
            editor.focus(window, cx);
            editor.insert(snippet, window, cx);
        });
        self.status = format!("Inserted input reader for '{}'", port.id);
        cx.notify();
    }

    fn refresh_code_preview(&mut self, node_id: &str, cx: &mut Context<Self>) {
        let mut new_map = (*self.projection).clone();
        if let Some(node) = self.flow.find_node(node_id) {
            let preview: Vec<String> = node
                .code()
                .unwrap_or("")
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(4)
                .map(|l| {
                    let trimmed = l.trim_end();
                    if trimmed.len() > 40 {
                        format!("{}…", &trimmed[..39])
                    } else {
                        trimmed.to_owned()
                    }
                })
                .collect();
            new_map.code_previews.insert(node_id.to_owned(), preview);
        }
        let projection = Arc::new(new_map);
        let inline_cb = Self::make_inline_action_callback(cx);
        let renderer = build_flow_body_renderer(projection.clone(), inline_cb.clone());
        let section_row_renderer =
            build_flow_section_row_renderer(projection.clone(), inline_cb);
        self.projection = projection;
        self.canvas.update(cx, |c, cx| {
            c.set_body_renderer(renderer);
            c.set_section_row_renderer(section_row_renderer);
            cx.notify();
        });
    }

    fn apply_loaded_flow(
        &mut self,
        doc: FlowDocument,
        sample_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.status = format!(
            "Loaded {} ({} nodes, {} edges)",
            doc.name,
            doc.nodes.len(),
            doc.edges.len()
        );
        self.flow = doc.clone();
        self.workspace.dispatch(flow_workspace::WorkspaceCommand::LoadFlowDocument {
            id: self.flow_id.clone().unwrap_or_else(|| doc.id.clone()),
            title: doc.name.clone(),
            revision: 0,
            document: doc,
            active_code_node_id: None,
        });
        self.active_sample_id = sample_id;
        self.dirty = self.workspace.is_dirty();
        self.last_run = None;
        self.selected_output_key = None;
        self.editing_code_node = None;
        self.editing_port_type = None;
        self.editing_param_block = None;
        self.code_editor_expanded.clear();
        self.editing_value_node = None;
        self.editing_section_id = None;
        self.add_menu = None;
        self.examples_menu_open = false;
        self.fp_immersive_mode = false;
        self.goto_line_open = false;
        self.code_ports_drawer_open = false;
        self.dismissed_runtime_error_gen = None;
        self.return_from_code_preset = None;
        self.run_scope = RunScope::Flow;
        self.node_port_overrides.clear();
        self.inline_picker = None;
        self.hovered_inline_range = None;
        self.inline_values.clear();
        self.input_file_previews.clear();
        #[cfg(target_arch = "wasm32")]
        {
            self.uploaded_files.clear();
            crate::host::notify_flow_meta_changed(&self.flow.name, false);
        }
        self.viewer_panel.update(cx, |vp, cx| {
            vp.set_immersive_mode(false, cx);
            vp.set_data(String::new(), None, cx);
        });
        self.reproject_canvas(true, cx);
        self.sync_inspector_from_selection(window, cx);
        self.ensure_active_code_node(window, cx);
        let preferred = Self::preferred_preset_for_doc(&self.flow);
        self.apply_workspace_preset(preferred, window, cx);
        // Auto is on by default, so a flow shows its result as soon as it opens.
        self.schedule_auto_run_if_enabled(cx);
        cx.notify();
    }

    fn load_sample_entry(
        &mut self,
        entry: SampleEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(path) = entry.path else {
                self.status = format!("Sample \"{}\" has no local path", entry.id);
                cx.notify();
                return;
            };
            match std::fs::read(&path).and_then(|b| {
                load_flow_bytes(&b)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            }) {
                Ok(doc) => {
                    self.source_path = Some(path);
                    self.apply_loaded_flow(doc, Some(entry.id), window, cx);
                }
                Err(err) => {
                    self.status = format!("Load failed: {err}");
                    cx.notify();
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let sample_id = entry.id.clone();
            self.status = format!("Loading example \"{}\"...", entry.name);
            cx.notify();
            cx.spawn_in(window, async move |this, cx| {
                let res = crate::host::web_load_sample(&sample_id).await;
                let _ = this.update_in(cx, |studio, window, cx| match res {
                    Ok(doc) => {
                        studio.flow_id = None;
                        studio.apply_loaded_flow(doc, Some(sample_id), window, cx);
                    }
                    Err(err) => {
                        studio.status = format!("Load failed: {err}");
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// Gives Inspect's own viewer the selected node's output from the last run, if it has one.
    fn sync_inspect_viewer(&mut self, cx: &mut Context<Self>) {
        let selection = &self.canvas.read(cx).graph.selection.nodes;
        let selected = (selection.len() == 1)
            .then(|| selection.iter().next().map(|id| id.as_str().to_owned()))
            .flatten();
        let shown = selected.and_then(|id| {
            let viewer = self.last_run.as_ref()?.node_viewers.get(&id)?.clone();
            let title = self
                .flow
                .find_node(&id)
                .map(|n| n.label())
                .unwrap_or_else(|| id.clone());
            Some((title, viewer))
        });
        self.inspect_viewer.update(cx, |vp, cx| match shown {
            Some((title, viewer)) => vp.set_data_with_options(title, Some(viewer), true, cx),
            None => vp.set_data(String::new(), None, cx),
        });
    }

    fn sync_inspector_from_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected: Vec<NodeId> = self
            .canvas
            .read(cx)
            .graph
            .selection
            .nodes
            .iter()
            .cloned()
            .collect();

        self.sync_inspect_viewer(cx);
        self.field_name_error = None;
        // Preserve `editing_code_node` across empty/non-code canvas selections (including the
        // SelectionChanged emitted after `canvas.set_graph`) so the Code panel stays bound to
        // its active script tab; only drop it if that node no longer exists in the flow.
        if let Some(cur) = self.editing_code_node.as_deref()
            && !self
                .flow
                .find_node(cur)
                .is_some_and(|n| n.node_type == "code")
        {
            self.editing_code_node = None;
        }
        self.editing_port_type = None;
        self.editing_param_block = None;
        self.code_editor_expanded.clear();
        self.editing_value_node = None;
        self.editing_node_id = None;
        self.editing_section_id = None;

        if selected.len() != 1 {
            return;
        }
        let id = selected[0].as_str().to_owned();

        // Check if a derived section card is selected
        if self.projection.section_members.contains_key(&id) {
            let iface = self.flow.normalized_interface();
            if let Some(sec) = iface
                .inputs
                .iter()
                .chain(iface.outputs.iter())
                .find_map(|item| match item {
                    InterfaceItem::Section { section } if section.id == id => Some(section.clone()),
                    _ => None,
                })
            {
                self.editing_section_id = Some(id);
                if self.section_label_input.read(cx).value().as_ref() != sec.label.as_str() {
                    self.suppress_editor_sync = true;
                    self.section_label_input.update(cx, |inp, cx| {
                        inp.set_value(sec.label, window, cx);
                    });
                    self.suppress_editor_sync = false;
                }
                // Auto-open the first field member's authoring editor so min/max/step/etc. are immediately editable!
                if let Some(first_field) = sec
                    .items
                    .iter()
                    .find(|r| self.flow.find_node(&r.field).is_some_and(|n| n.is_field_node()))
                {
                    let member_id = first_field.field.clone();
                    self.load_field_authoring_inputs(&member_id, window, cx);
                }
            }
            return;
        }

        // With Run & Outputs hidden, Inspect borrows the main viewer for the selected node. While
        // it is visible it keeps the output chosen there, and Inspect shows the node in its own.
        if !self.panel_visibility.is_visible(StudioPanelKind::Run)
            && let Some(viewer) = self
                .last_run
                .as_ref()
                .and_then(|r| r.node_viewers.get(&id))
                .cloned()
        {
            let title = self
                .flow
                .find_node(&id)
                .map(|n| n.label())
                .unwrap_or_else(|| id.clone());
            self.viewer_panel.update(cx, |vp, cx| {
                vp.set_data(title, Some(viewer), cx);
            });
        }

        if let Some(node) = self.flow.find_node(&id).cloned() {
            if !node.is_field_node() {
                self.editing_node_id = Some(id.clone());
                let lbl = node.label();
                if self.node_label_input.read(cx).value().as_ref() != lbl.as_str() {
                    self.suppress_editor_sync = true;
                    self.node_label_input.update(cx, |inp, cx| {
                        inp.set_value(lbl, window, cx);
                    });
                    self.suppress_editor_sync = false;
                }
            }
            if node.node_type == "code" {
                self.load_code_node_into_editor(&id, window, cx);
                return;
            }
            if node.node_type == "constant" {
                let val_str = node
                    .data
                    .get("value")
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                self.suppress_editor_sync = true;
                if self.value_input.read(cx).value().as_ref() != val_str.as_str() {
                    self.value_input.update(cx, |input, cx| {
                        input.set_value(val_str, window, cx);
                    });
                }
                self.suppress_editor_sync = false;
                return;
            }
            if node.is_field_node() {
                self.load_field_authoring_inputs(&id, window, cx);
            }
        }
    }

    fn load_field_authoring_inputs(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.flow.find_node(node_id).cloned() else {
            return;
        };
        if !node.is_field_node() {
            return;
        }
        let val_str = node
            .effective_value()
            .map(|v| match v {
                Value::String(s) => s,
                other => other.to_string(),
            })
            .unwrap_or_default();
        let field_opt = node.field();
        let (fname, flabel) = field_opt
            .as_ref()
            .map(|f| (f.name.clone(), f.label.clone().unwrap_or_default()))
            .unwrap_or_default();
        self.editing_value_node = Some(node_id.to_owned());
        self.field_name_error = None;
        self.suppress_editor_sync = true;
        if self.value_input.read(cx).value().as_ref() != val_str.as_str() {
            self.value_input.update(cx, |input, cx| {
                input.set_value(val_str, window, cx);
            });
        }
        if self.field_name_input.read(cx).value().as_ref() != fname.as_str() {
            self.field_name_input.update(cx, |input, cx| {
                input.set_value(fname, window, cx);
            });
        }
        if self.field_label_input.read(cx).value().as_ref() != flabel.as_str() {
            self.field_label_input.update(cx, |input, cx| {
                input.set_value(flabel, window, cx);
            });
        }
        if let Some(field) = field_opt {
            let fmt_opt_num = |o: Option<f64>| -> String {
                o.map(|v| {
                    if (v - v.round()).abs() < 1e-9 {
                        format!("{}", v.round() as i64)
                    } else {
                        format!("{v}")
                    }
                })
                .unwrap_or_default()
            };
            match &field.field_type {
                FlowType::Number {
                    min,
                    max,
                    step,
                    default,
                    ..
                } => {
                    let pairs = [
                        (&self.field_num_min_input, fmt_opt_num(*min)),
                        (&self.field_num_max_input, fmt_opt_num(*max)),
                        (&self.field_num_step_input, fmt_opt_num(*step)),
                        (&self.field_num_default_input, fmt_opt_num(*default)),
                    ];
                    for (inp, txt) in pairs {
                        if inp.read(cx).value().as_ref() != txt.as_str() {
                            inp.update(cx, |s, cx| s.set_value(txt, window, cx));
                        }
                    }
                }
                FlowType::Enum { options, .. } => {
                    let joined = options
                        .iter()
                        .map(|v| match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    if self.field_options_input.read(cx).value().as_ref() != joined.as_str() {
                        self.field_options_input
                            .update(cx, |s, cx| s.set_value(joined, window, cx));
                    }
                }
                FlowType::Set { options, .. } => {
                    let joined = options.join(", ");
                    if self.field_options_input.read(cx).value().as_ref() != joined.as_str() {
                        self.field_options_input
                            .update(cx, |s, cx| s.set_value(joined, window, cx));
                    }
                }
                _ => {}
            }
        }
        self.suppress_editor_sync = false;
    }

    fn focus_field_in_inspector(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_canvas_node = self
            .projection
            .member_to_section
            .get(node_id)
            .map(|(sec_id, _)| sec_id.clone())
            .unwrap_or_else(|| node_id.to_owned());
        self.canvas.update(cx, |c, cx| {
            c.graph
                .selection
                .select_only_node(NodeId::new(target_canvas_node));
            cx.notify();
        });
        self.focus_panel(StudioPanelKind::Inspect, window, cx);
        self.sync_inspector_from_selection(window, cx);
        self.load_field_authoring_inputs(node_id, window, cx);
        cx.notify();
    }

    /// Update a field's canvas working value, reproject the graph, and trigger debounced Auto-run if enabled.
    fn set_node_value(&mut self, node_id: &str, value: Value, cx: &mut Context<Self>) {
        if let Some(node) = self.flow.find_node_mut(node_id) {
            node.set_canvas_value(value);
            self.reproject_canvas(false, cx);
            self.schedule_auto_run_if_enabled(cx);
            cx.notify();
        }
    }

    fn reset_node_to_default(&mut self, node_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(node) = self.flow.find_node_mut(node_id) {
            node.reset_to_default();
            self.status = format!("Reset \"{node_id}\" to tool default");
            self.reproject_canvas(false, cx);
            self.sync_inspector_from_selection(window, cx);
            self.schedule_auto_run_if_enabled(cx);
            cx.notify();
        }
    }

    fn promote_node_value_to_default(&mut self, node_id: &str, cx: &mut Context<Self>) {
        if let Some(node) = self.flow.find_node_mut(node_id)
            && node.set_canvas_value_as_default()
        {
            self.status = format!("Saved \"{node_id}\" working value as field default");
            self.reproject_canvas(false, cx);
            cx.notify();
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn prompt_input_file(&mut self, node_id: String, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select Flow Input File".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let path_str = path.to_string_lossy().to_string();
                let preview_task = cx
                    .background_executor()
                    .spawn(async move { decode_artifact_file(&path, None).ok() });
                let preview = preview_task.await;
                let _ = this.update(cx, |studio, cx| {
                    if let Some(node) = studio.flow.find_node_mut(&node_id) {
                        node.set_input_file_path(Some(path_str.clone()));
                    }
                    if let Some(v) = preview {
                        studio.input_file_previews.insert(node_id.clone(), v);
                    }
                    studio.status = format!("Attached file: {path_str}");
                    studio.mark_dirty();
                    studio.reproject_canvas(false, cx);
                    studio.schedule_auto_run_if_enabled(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    #[cfg(target_arch = "wasm32")]
    fn prompt_input_file(&mut self, node_id: String, cx: &mut Context<Self>) {
        let accept = self
            .flow
            .find_node(&node_id)
            .and_then(|n| n.field())
            .map(|f| match f.field_type {
                FlowType::Schematic { .. } => {
                    ".schem,.litematic,.mcstructure,.nbt,.schematic,.snapshot".to_owned()
                }
                FlowType::Image { .. } => ".png,.jpg,.jpeg,.webp,.gif".to_owned(),
                FlowType::File { accept, .. } => accept
                    .map(|a| a.join(","))
                    .unwrap_or_else(|| "*/*".to_owned()),
                _ => "*/*".to_owned(),
            })
            .unwrap_or_else(|| "*/*".to_owned());

        cx.spawn(async move |this, cx| {
            match crate::host::web_pick_file(&accept).await {
                Ok(Some(picked)) => {
                    let ext = picked
                        .name
                        .rsplit('.')
                        .next()
                        .unwrap_or("")
                        .to_lowercase();
                    let preview =
                        crate::viewers::decode_artifact_arc(picked.bytes.clone(), &picked.name, &ext)
                            .ok();
                    let _ = this.update(cx, |studio, cx| {
                        let name = picked.name.clone();
                        if let Some(node) = studio.flow.find_node_mut(&node_id) {
                            node.set_input_file_path(Some(name.clone()));
                        }
                        studio.uploaded_files.insert(node_id.clone(), picked);
                        if let Some(v) = preview {
                            studio.input_file_previews.insert(node_id.clone(), v);
                        }
                        studio.status = format!("Attached file: {name}");
                        studio.mark_dirty();
                        studio.reproject_canvas(false, cx);
                        studio.schedule_auto_run_if_enabled(cx);
                        cx.notify();
                    });
                }
                Ok(None) => {}
                Err(err) => {
                    let _ = this.update(cx, |studio, cx| {
                        studio.status = format!("File picker error: {err}");
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn clear_input_file(&mut self, node_id: &str, cx: &mut Context<Self>) {
        if let Some(node) = self.flow.find_node_mut(node_id) {
            node.set_input_file_path(None);
            self.input_file_previews.remove(node_id);
            #[cfg(target_arch = "wasm32")]
            self.uploaded_files.remove(node_id);
            self.status = format!("Cleared file on \"{node_id}\"");
            self.mark_dirty();
            self.reproject_canvas(false, cx);
            self.schedule_auto_run_if_enabled(cx);
            cx.notify();
        }
    }

    fn open_add_node_menu(
        &mut self,
        screen_pos: Vec2,
        world_pos: Vec2,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.examples_menu_open = false;
        self.add_node_search_query.clear();
        self.add_node_category = None;
        self.add_node_search_input.update(cx, |inp, cx| {
            inp.set_value(String::new(), window, cx);
            inp.focus(window, cx);
        });
        self.add_menu = Some(AddNodeMenuState {
            screen_pos,
            world_pos,
        });
        cx.notify();
    }

    fn add_node_from_template(
        &mut self,
        template: NodeTemplate,
        world_pos: Vec2,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let node = create_node_from_template(&self.flow, template, world_pos.x as f64, world_pos.y as f64);
        let new_id = node.id.clone();
        self.flow.nodes.push(node);
        self.add_menu = None;
        self.status = format!("Added node \"{new_id}\"");
        self.reproject_canvas(false, cx);
        self.canvas.update(cx, |c, cx| {
            c.graph.selection.select_only_node(NodeId::new(new_id));
            cx.notify();
        });
        self.focus_panel(StudioPanelKind::Inspect, window, cx);
        self.sync_inspector_from_selection(window, cx);
        cx.notify();
    }

    fn merge_selected_nodes(&mut self, cx: &mut Context<Self>) {
        let selected: Vec<String> = self
            .canvas
            .read(cx)
            .graph
            .selection
            .nodes
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        match merge_fields(&self.flow, &selected, "Group") {
            Ok(new_iface) => {
                self.flow.interface = Some(new_iface);
                self.status = format!("Merged {} field(s) into a section card", selected.len());
                self.reproject_canvas(false, cx);
                cx.notify();
            }
            Err(err) => {
                self.status = format!("Merge refused: {err}");
                cx.notify();
            }
        }
    }

    fn unmerge_section_by_id(&mut self, section_id: &str, cx: &mut Context<Self>) {
        match unmerge_section(&self.flow, section_id) {
            Ok(new_iface) => {
                self.flow.interface = Some(new_iface);
                self.status = format!("Unmerged section \"{section_id}\"");
                self.reproject_canvas(false, cx);
                cx.notify();
            }
            Err(err) => {
                self.status = format!("Unmerge refused: {err}");
                cx.notify();
            }
        }
    }

    fn toggle_section_emit_object(&mut self, section_id: &str, cx: &mut Context<Self>) {
        let mut iface = normalize_interface(&self.flow);
        let mut toggled = None;
        for item in &mut iface.inputs {
            if let InterfaceItem::Section { section } = item
                && section.id == section_id
            {
                let next = !section.emit_object.unwrap_or(false);
                if !next && self.flow.edges.iter().any(|e| e.source == section_id) {
                    self.status = format!(
                        "Cannot disable emitObject on \"{}\" while its object port is wired.",
                        section.label
                    );
                    cx.notify();
                    return;
                }
                section.emit_object = if next { Some(true) } else { None };
                toggled = Some((section.label.clone(), next));
            }
        }
        if let Some((label, enabled)) = toggled {
            self.flow.interface = Some(iface);
            self.status = format!(
                "Section \"{label}\" emitObject: {}",
                if enabled { "ON ({ } port active)" } else { "OFF" }
            );
            self.reproject_canvas(false, cx);
            cx.notify();
        }
    }

    fn save_export(&mut self, as_bundle: bool, cx: &mut Context<Self>) {
        sync_graph_to_flow(&self.canvas.read(cx).graph, &self.projection, &mut self.flow);
        self.flush_code_editor_to_flow(cx);
        if self.workspace.has_pending_script_sync() {
            self.sync_active_script_inputs(cx);
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            match crate::host::save_native_export(&self.flow, as_bundle) {
                Ok(msg) => self.status = msg,
                Err(err) => self.status = format!("Save failed: {err}"),
            }
            cx.notify();
        }
        #[cfg(target_arch = "wasm32")]
        {
            let stem = if self.flow.id.is_empty() {
                "flow"
            } else {
                &self.flow.id
            };
            let res = if as_bundle {
                pack_flow_bundle(&self.flow).map(|b| (format!("{stem}.flow"), b))
            } else {
                self.flow
                    .to_json_pretty()
                    .map(|t| (format!("{stem}.json"), t.into_bytes()))
            };
            match res {
                Ok((filename, bytes)) => {
                    let kib = bytes.len() as f64 / 1024.0;
                    crate::host::download_file(&filename, &bytes);
                    self.status = format!("Downloaded {filename} ({kib:.1} KiB)");
                }
                Err(err) => {
                    self.status = format!("Export failed: {err}");
                }
            }
            cx.notify();
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn save_web_flow(&mut self, cx: &mut Context<Self>) {
        sync_graph_to_flow(&self.canvas.read(cx).graph, &self.projection, &mut self.flow);
        self.flush_code_editor_to_flow(cx);
        let active_code_id = self.active_code_node_id();
        let payload = Self::prepare_workspace_save_payload(
            &mut self.workspace,
            &mut self.flow,
            active_code_id,
        );
        self.reproject_canvas(false, cx);
        let json = payload.flow_json;
        self.is_saving = true;
        self.status = "Saving flow...".to_owned();
        cx.notify();

        let saved_content = payload.content;
        cx.spawn(async move |this, cx| {
            let outcome = crate::host::web_save_flow(&json).await;
            let _ = this.update(cx, |studio, cx| {
                studio.is_saving = false;
                if outcome.ok {
                    if let Some(id) = outcome.flow_id {
                        studio.flow_id = Some(id);
                    }
                    studio.workspace.dispatch(flow_workspace::WorkspaceCommand::MarkSaved {
                        content: saved_content,
                        revision: None,
                    });
                    studio.dirty = studio.workspace.is_dirty();
                    crate::host::notify_flow_meta_changed(&studio.flow.name, studio.dirty);
                } else {
                    studio.workspace.dispatch(
                        flow_workspace::WorkspaceCommand::MarkSaveFailed(outcome.message.clone()),
                    );
                }
                studio.status = outcome.message;
                cx.notify();
            });
        })
        .detach();
    }

    /// Reconcile `flow` through `workspace` and produce the canonical [`flow_workspace::SavePayload`].
    /// Shared by website saves and the host-wiring unit test.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub(crate) fn prepare_workspace_save_payload(
        workspace: &mut flow_workspace::FlowWorkspace,
        flow: &mut FlowDocument,
        active_code_node_id: Option<String>,
    ) -> flow_workspace::SavePayload {
        let pending_before = workspace.has_pending_script_sync();
        let incoming_code = active_code_node_id
            .as_deref()
            .and_then(|nid| flow.find_node(nid))
            .and_then(|n| n.code())
            .map(str::to_owned);
        let code_changed = incoming_code.as_deref() != workspace.active_code_source();
        workspace.document = flow.clone();
        if active_code_node_id.is_some() {
            workspace.active_code_node_id = active_code_node_id;
        }
        // Only run script-to-inputs sync when code actually changed or a sync is pending so
        // saving an untouched document never rewrites author-authored labels or positions.
        if pending_before || code_changed {
            let _ = workspace.dispatch(flow_workspace::WorkspaceCommand::FlushScriptSync);
        }
        let events = workspace.dispatch(flow_workspace::WorkspaceCommand::RequestSave);
        *flow = workspace.document().clone();
        events
            .into_iter()
            .find_map(|ev| match ev {
                flow_workspace::WorkspaceEvent::SaveRequested(p) => Some(p),
                _ => None,
            })
            .unwrap_or_else(|| workspace.build_save_payload())
    }

    fn schedule_auto_run_if_enabled(&mut self, cx: &mut Context<Self>) {
        self.schedule_auto_run_with_delay(Duration::from_millis(250), cx);
    }

    fn schedule_auto_run_with_delay(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if !self.auto_run {
            return;
        }
        self.run_generation = self.run_generation.wrapping_add(1);
        let run_gen = self.run_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |studio, cx| {
                if studio.auto_run && studio.run_generation == run_gen {
                    studio.run_current_flow_with_gen(run_gen, false, cx);
                }
            });
        })
        .detach();
    }

    fn enter_fp_immersive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Ensure a 3D schematic output is loaded in the viewer panel if one exists.
        if !self.viewer_panel.read(cx).has_schematic() {
            if let Some((key, data)) = self.last_run.as_ref().and_then(|res| {
                res.output_viewers
                    .iter()
                    .find(|(_, v)| matches!(v, ViewerData::Schematic(_)))
                    .map(|(k, v)| (k.clone(), v.clone()))
            }) {
                self.selected_output_key = Some(key.clone());
                self.viewer_panel.update(cx, |vp, cx| {
                    vp.set_data(key, Some(data), cx);
                });
            } else {
                self.status = "Run the flow to produce a 3D schematic before entering First-Person mode".to_owned();
                cx.notify();
                return;
            }
        }
        self.fp_immersive_mode = true;
        self.fp_inputs_open = true;
        self.auto_run = true;
        self.add_menu = None;
        self.examples_menu_open = false;
        self.viewer_panel.update(cx, |vp, cx| {
            vp.set_immersive_mode(true, cx);
            vp.enter_first_person(window, cx);
        });
        self.status =
            "First-Person Live Explorer — WASD to fly, drag to look, tweak inputs live".to_owned();
        cx.notify();
    }

    fn exit_fp_immersive(&mut self, cx: &mut Context<Self>) {
        self.fp_immersive_mode = false;
        self.viewer_panel.update(cx, |vp, cx| {
            vp.set_immersive_mode(false, cx);
        });
        self.status = "Returned to Flow Studio workspace".to_owned();
        cx.notify();
    }

    fn run_current_flow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_generation = self.run_generation.wrapping_add(1);
        let run_gen = self.run_generation;
        if !self.fp_immersive_mode {
            self.focus_panel(StudioPanelKind::Run, window, cx);
        }
        self.run_current_flow_with_gen(run_gen, true, cx);
    }

    /// Drop the previous run's decoded schematics and GPU buffers before
    /// decoding the next run's artifacts, so old and new builds never coexist
    /// in WASM linear memory (which cannot shrink).
    #[cfg(target_arch = "wasm32")]
    fn release_previous_run_memory(&mut self, cx: &mut Context<Self>) {
        self.last_run = None;
        self.viewer_panel.update(cx, |vp, _| {
            vp.clear_data_preserving_view();
        });
        self.inspect_viewer.update(cx, |vp, _| {
            vp.clear_data_preserving_view();
        });
        crate::viewers::webgl_viewport::release_gpu_resources();
    }

    fn apply_run_result(&mut self, result: FlowRunResult, cx: &mut Context<Self>) {
        // One run at a time, so this is the run that was started last. If edits arrived
        // meanwhile, its result is still shown and one more run follows with the newest state.
        self.is_running = false;
        if std::mem::take(&mut self.run_queued) {
            self.run_generation = self.run_generation.wrapping_add(1);
            let run_gen = self.run_generation;
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |studio, cx| {
                    if studio.run_generation == run_gen {
                        studio.run_current_flow_with_gen(run_gen, false, cx);
                    }
                });
            })
            .detach();
        }
        if result.success {
            if let Some(stats) = &result.stats {
                self.status = format!(
                    "Ran {} nodes in {:.1}ms (compile {:.1}ms, run {:.1}ms) • {} viewer(s)",
                    stats.node_count,
                    stats.total_ms,
                    stats.compile_ms,
                    stats.run_ms,
                    result.output_viewers.len()
                );
            } else {
                self.status = "Flow run completed".to_owned();
            }

            // Pick best default viewer (prefer Schematic, else Image/Grid, else first)
            let preferred_key = self
                .selected_output_key
                .as_ref()
                .filter(|k| result.output_viewers.contains_key(k.as_str()))
                .cloned()
                .or_else(|| {
                    result
                        .output_viewers
                        .iter()
                        .find(|(_, v)| matches!(v, ViewerData::Schematic(_)))
                        .map(|(k, _)| k.clone())
                })
                .or_else(|| result.output_viewers.keys().next().cloned());

            self.selected_output_key = preferred_key.clone();
            if let Some(key) = preferred_key
                && let Some(data) = result.output_viewers.get(&key).cloned()
            {
                self.viewer_panel.update(cx, |vp, cx| {
                    vp.set_data_with_options(key, Some(data), true, cx);
                });
            }
        } else {
            self.status = format!(
                "Flow run failed: {}",
                result.error.as_deref().unwrap_or("unknown error")
            );
        }
        let ws_status = if result.success {
            flow_editor_core::run_types::RunStatus::Succeeded {
                summary: self.status.clone(),
            }
        } else {
            let msg = result
                .error
                .clone()
                .unwrap_or_else(|| "Flow run failed".to_owned());
            let loc = extract_error_location(&msg);
            flow_editor_core::run_types::RunStatus::Failed {
                message: msg,
                location: loc,
            }
        };
        let err_node_id = if result.success {
            None
        } else {
            result
                .trace
                .iter()
                .find(|(_, t)| t.error.is_some() || t.status == "error")
                .map(|(id, _)| id.clone())
                .or_else(|| self.active_code_node_id())
        };
        self.workspace
            .dispatch(flow_workspace::WorkspaceCommand::ApplyRunStatus {
                status: ws_status,
                error_node_id: err_node_id,
            });
        self.last_run = Some(result);
        self.refresh_code_diagnostics(cx);
        self.sync_inspect_viewer(cx);
        self.reproject_canvas(false, cx);
        cx.notify();
    }

    fn active_code_node_id(&self) -> Option<String> {
        self.editing_code_node
            .clone()
            .filter(|id| {
                self.flow
                    .find_node(id)
                    .is_some_and(|n| n.node_type == "code")
            })
            .or_else(|| {
                self.code_nodes_ordered()
                    .into_iter()
                    .next()
                    .map(|(id, _, _)| id)
            })
    }

    fn effective_run_scope(&self) -> (RunScope, Option<String>) {
        if is_multi_node_flow(&self.flow) && self.run_scope == RunScope::Node {
            if let Some(id) = self.active_code_node_id() {
                return (RunScope::Node, Some(id));
            }
        }
        (RunScope::Flow, None)
    }

    fn set_run_scope(&mut self, scope: RunScope, cx: &mut Context<Self>) {
        if self.run_scope == scope {
            return;
        }
        self.run_scope = scope;
        self.selected_output_key = None;
        self.run_generation = self.run_generation.wrapping_add(1);
        let run_gen = self.run_generation;
        self.run_current_flow_with_gen(run_gen, false, cx);
        cx.notify();
    }

    fn set_unwired_port_override(
        &mut self,
        node_id: String,
        port_name: String,
        val: Value,
        cx: &mut Context<Self>,
    ) {
        self.node_port_overrides.insert((node_id, port_name), val);
        self.schedule_auto_run_with_delay(Duration::from_millis(220), cx);
        cx.notify();
    }

    fn run_current_flow_with_gen(
        &mut self,
        run_gen: u64,
        explicit: bool,
        cx: &mut Context<Self>,
    ) {
        // A slow run must not pile up behind live edits: wait for it, then run once.
        if self.is_running {
            self.run_queued = true;
            return;
        }
        sync_graph_to_flow(&self.canvas.read(cx).graph, &self.projection, &mut self.flow);
        self.flush_code_editor_to_flow(cx);
        if self.workspace.has_pending_script_sync() {
            self.sync_active_script_inputs(cx);
        }

        let (scope, focus_node_id) = self.effective_run_scope();

        // Workspace-level rule: when a required input simply has no value yet (e.g. an unset
        // `input.schematic("value")`), auto-run waits quietly, while an explicit Run click names
        // the missing input(s) and opens the Inputs panel so the user knows what to supply.
        self.workspace.document = self.flow.clone();
        if let Some(active_id) = self.active_code_node_id() {
            self.workspace.active_code_node_id = Some(active_id);
        }
        let missing = if scope == RunScope::Flow {
            self.workspace.missing_required_inputs()
        } else {
            Vec::new()
        };
        if !missing.is_empty()
            && let Some(prompt) = self.workspace.waiting_prompt()
        {
            let _ = self
                .workspace
                .dispatch(flow_workspace::WorkspaceCommand::RequestRun);
            if self.last_run.as_ref().is_some_and(|r| !r.success) {
                self.last_run = None;
            }
            if explicit {
                self.missing_inputs_prompted = true;
                self.code_inputs_drawer_open = true;
                self.run_inputs_collapsed = false;
                self.status = Self::format_missing_inputs_summary(&missing);
            } else {
                self.status = prompt;
            }
            self.refresh_code_diagnostics(cx);
            self.sync_shared_views(cx);
            cx.notify();
            return;
        }
        self.missing_inputs_prompted = false;

        let exec_flow = match (&scope, &focus_node_id) {
            (RunScope::Node, Some(fid)) => {
                build_node_focused_flow(&self.flow, fid, &self.node_port_overrides)
                    .unwrap_or_else(|| {
                        apply_port_overrides_to_flow(&self.flow, &self.node_port_overrides)
                    })
            }
            _ => apply_port_overrides_to_flow(&self.flow, &self.node_port_overrides),
        };
        let running_label = match (&scope, &focus_node_id) {
            (RunScope::Node, Some(fid)) => self
                .flow
                .find_node(fid)
                .map(|n| n.label())
                .unwrap_or_else(|| exec_flow.name.clone()),
            _ => exec_flow.name.clone(),
        };
        self.is_running = true;
        self.status = format!("Running {running_label}...");
        cx.notify();

        #[cfg(not(target_arch = "wasm32"))]
        {
            let scope_copy = scope;
            let focus_copy = focus_node_id.clone();
            let task = cx.background_executor().spawn(async move {
                let mut res = run_flow_sync(&exec_flow, run_gen);
                res.run_scope = scope_copy;
                res.focused_node_id = focus_copy;
                res
            });

            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |studio, cx| {
                    studio.apply_run_result(result, cx);
                });
            })
            .detach();
        }

        #[cfg(target_arch = "wasm32")]
        {
            let inputs_json = crate::host::collect_inputs_json(&exec_flow);
            let mut file_inputs = Vec::new();
            for node in &exec_flow.nodes {
                if node.is_field_node()
                    && let Some(field) = node.field()
                    && let Some(picked) = self.uploaded_files.get(&node.id)
                {
                    file_inputs.push(FileInputPayload {
                        field_name: field.name,
                        name: picked.name.clone(),
                        bytes: picked.bytes.clone(),
                    });
                }
            }
            let scope_copy = scope;
            let focus_copy = focus_node_id.clone();
            cx.spawn(async move |this, cx| {
                let raw = crate::host::web_run_flow_raw(
                    &exec_flow,
                    &inputs_json,
                    &file_inputs,
                    run_gen,
                )
                .await;
                if raw.should_release_previous() {
                    let _ = this.update(cx, |studio, cx| {
                        studio.release_previous_run_memory(cx);
                    });
                }
                let mut result = crate::host::web_decode_run_result(&exec_flow, raw, run_gen);
                result.run_scope = scope_copy;
                result.focused_node_id = focus_copy;
                let _ = this.update(cx, |studio, cx| {
                    studio.apply_run_result(result, cx);
                });
            })
            .detach();
        }
    }

    /// Render a typed interactive input widget for any format-3 field (`number`, `boolean`,
    /// `string`/`username`, `enum`, `set`, `vec3`, `block`, `palette`, `file`/`schematic`/`image`).
    #[allow(clippy::too_many_arguments)]
    fn render_typed_field_widget(
        &self,
        node_id: &str,
        field: &FlowField,
        effective_val: Option<Value>,
        is_overridden: bool,
        file_path: Option<&str>,
        id_prefix: &str,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let nid = node_id.to_owned();
        let nid_reset = node_id.to_owned();
        let nid_promote = node_id.to_owned();

        let header_row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .overflow_hidden()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(text_primary()))
                            .truncate()
                            .child(field.display_label().to_owned()),
                    )
                    .children(is_overridden.then(|| {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(5.0))
                                    .h(px(5.0))
                                    .rounded_full()
                                    .bg(rgba(semantic_modified())),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgba(text_muted()))
                                    .child("modified"),
                            )
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(is_overridden.then(|| {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id(SharedString::from(format!("{id_prefix}-rst-{node_id}")))
                                    .px_1p5()
                                    .py(px(1.0))
                                    .rounded(px(3.0))
                                    .cursor_pointer()
                                    .bg(rgba(bg_surface()))
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .border_1()
                                    .border_color(rgba(border_control()))
                                    .text_xs()
                                    .text_color(rgba(text_secondary()))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.reset_node_to_default(&nid_reset, window, cx);
                                    }))
                                    .child("Reset"),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("{id_prefix}-def-{node_id}")))
                                    .px_1p5()
                                    .py(px(1.0))
                                    .rounded(px(3.0))
                                    .cursor_pointer()
                                    .bg(rgba(bg_surface()))
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .border_1()
                                    .border_color(rgba(border_control()))
                                    .text_xs()
                                    .text_color(rgba(text_primary()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.promote_node_value_to_default(&nid_promote, cx);
                                    }))
                                    .child("Set Default"),
                            )
                    }))
                    .children((id_prefix != "insp" && id_prefix != "sec-insp").then(|| {
                        let nid_cfg = node_id.to_owned();
                        div()
                            .id(SharedString::from(format!("{id_prefix}-cfg-{node_id}")))
                            .px_1p5()
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(bg_surface())).text_color(rgba(text_primary())))
                            .text_size(px(11.0))
                            .text_color(rgba(text_muted()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.focus_field_in_inspector(&nid_cfg, window, cx);
                            }))
                            .child("Edit")
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(text_muted()))
                            .child(field.field_type.display_name()),
                    ),
            );

        let control: gpui::AnyElement = match &field.field_type {
            FlowType::Number {
                min,
                max,
                step,
                integer,
                widget,
                ..
            } => {
                let cur = effective_val
                    .as_ref()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(min.unwrap_or(0.0));
                let step_v = step.unwrap_or(if *integer == Some(true) { 1.0 } else { 0.5 });
                let lo = *min;
                let hi = *max;
                let is_int = *integer == Some(true);
                let clamp_val = move |raw: f64| -> Value {
                    let mut v = raw;
                    if let Some(a) = lo {
                        v = v.max(a);
                    }
                    if let Some(b) = hi {
                        v = v.min(b);
                    }
                    if is_int {
                        Value::from(v.round() as i64)
                    } else {
                        serde_json::Number::from_f64((v * 1000.0).round() / 1000.0)
                            .map(Value::Number)
                            .unwrap_or_else(|| Value::from(0))
                    }
                };
                let nid_dec = nid.clone();
                let nid_inc = nid.clone();

                let show_slider = lo.is_some()
                    && hi.is_some()
                    && widget.as_deref() != Some("input");

                let mut box_el = div().flex().flex_col().gap(px(5.0)).child(
                    // Single-piece recessed well: ghost −, tabular value, ghost + (no triple borders)
                    div()
                        .h(px(30.0))
                        .px(px(2.0))
                        .rounded(px(6.0))
                        .bg(rgba(bg_inset()))
                        .border_1()
                        .border_color(rgba(0x00000000))
                        .hover(|s| s.border_color(rgba(border_strong())))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-dec-{node_id}")))
                                .w(px(26.0))
                                .h(px(24.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgba(bg_surface_hover())).text_color(rgba(text_primary())))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(rgba(text_secondary()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_node_value(&nid_dec, clamp_val(cur - step_v), cx);
                                }))
                                .child("−"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .justify_center()
                                .font_family(FONT_MONO)
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgba(text_primary()))
                                .child(if is_int {
                                    format!("{}", cur.round() as i64)
                                } else {
                                    format!("{cur:.2}")
                                }),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-inc-{node_id}")))
                                .w(px(26.0))
                                .h(px(24.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgba(bg_surface_hover())).text_color(rgba(text_primary())))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(rgba(text_secondary()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_node_value(&nid_inc, clamp_val(cur + step_v), cx);
                                }))
                                .child("+"),
                        ),
                );

                if show_slider && let (Some(a), Some(b)) = (lo, hi) && b > a {
                    // 10 clickable stop segments for instant scrubbing across min..max
                    let stops = 10usize;
                    let segs: Vec<_> = (0..=stops)
                        .map(|i| {
                            let frac = i as f64 / stops as f64;
                            let target = a + (b - a) * frac;
                            let filled = cur >= target - 1e-6;
                            let nid_s = nid.clone();
                            div()
                                .id(SharedString::from(format!("{id_prefix}-sl-{node_id}-{i}")))
                                .flex_1()
                                .h(px(4.0))
                                .cursor_pointer()
                                .bg(if filled {
                                    rgba(slider_fill())
                                } else {
                                    rgba(slider_track())
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_node_value(&nid_s, clamp_val(target), cx);
                                }))
                        })
                        .collect();
                    box_el = box_el.child(
                        div()
                            .w_full()
                            .rounded(px(2.0))
                            .overflow_hidden()
                            .flex()
                            .flex_row()
                            .gap(px(1.5))
                            .children(segs),
                    );
                }
                box_el.into_any_element()
            }
            FlowType::Boolean { .. } => {
                let cur = effective_val
                    .as_ref()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                div()
                    .id(SharedString::from(format!("{id_prefix}-bool-{node_id}")))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_node_value(&nid, Value::Bool(!cur), cx);
                    }))
                    .child(
                        div()
                            .w(px(32.0))
                            .h(px(18.0))
                            .p(px(2.0))
                            .rounded_full()
                            .bg(if cur {
                                rgba(switch_on_track())
                            } else {
                                rgba(switch_off_track())
                            })
                            .border_1()
                            .border_color(if cur {
                                rgba(switch_on_track())
                            } else {
                                rgba(border_control())
                            })
                            .flex()
                            .items_center()
                            .justify_end()
                            .when(!cur, |el| el.justify_start())
                            .child(div().w(px(12.0)).h(px(12.0)).rounded_full().bg(rgba(switch_knob()))),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if cur {
                                rgba(text_primary())
                            } else {
                                rgba(text_muted())
                            })
                            .child(if cur { "Enabled (true)" } else { "Disabled (false)" }),
                    )
                    .into_any_element()
            }
            FlowType::Enum { options, labels, .. } => {
                let pills: Vec<_> = options
                    .iter()
                    .enumerate()
                    .map(|(i, opt)| {
                        let key = match opt {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        let label = labels
                            .as_ref()
                            .and_then(|m| m.get(&key))
                            .cloned()
                            .unwrap_or_else(|| key.clone());
                        let active = effective_val.as_ref() == Some(opt);
                        let opt_val = opt.clone();
                        let nid_e = nid.clone();
                        div()
                            .id(SharedString::from(format!("{id_prefix}-enum-{node_id}-{i}")))
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if active {
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_surface())
                            })
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .border_color(if active {
                                rgba(border_active())
                            } else {
                                rgba(border_control())
                            })
                            .text_xs()
                            .text_color(if active {
                                rgba(text_primary())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_node_value(&nid_e, opt_val.clone(), cx);
                            }))
                            .child(label)
                    })
                    .collect();
                div().flex().flex_wrap().gap_1().children(pills).into_any_element()
            }
            FlowType::Set { options, labels, .. } => {
                let selected: Vec<String> = effective_val
                    .as_ref()
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(|s| s.to_owned()))
                            .collect()
                    })
                    .unwrap_or_default();
                let chips: Vec<_> = options
                    .iter()
                    .enumerate()
                    .map(|(i, opt)| {
                        let active = selected.contains(opt);
                        let label = labels
                            .as_ref()
                            .and_then(|m| m.get(opt))
                            .cloned()
                            .unwrap_or_else(|| opt.clone());
                        let mut next = selected.clone();
                        if active {
                            next.retain(|s| s != opt);
                        } else {
                            next.push(opt.clone());
                        }
                        let nid_s = nid.clone();
                        div()
                            .id(SharedString::from(format!("{id_prefix}-set-{node_id}-{i}")))
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if active {
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_surface())
                            })
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .border_color(if active {
                                rgba(border_active())
                            } else {
                                rgba(border_control())
                            })
                            .text_xs()
                            .text_color(if active {
                                rgba(text_primary())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let arr: Vec<Value> =
                                    next.iter().cloned().map(Value::String).collect();
                                this.set_node_value(&nid_s, Value::Array(arr), cx);
                            }))
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(active.then(|| {
                                div()
                                    .w(px(5.5))
                                    .h(px(5.5))
                                    .rounded_full()
                                    .bg(rgba(semantic_ok()))
                            }))
                            .child(label)
                    })
                    .collect();
                div().flex().flex_wrap().gap_1().children(chips).into_any_element()
            }
            FlowType::Vec3 { .. } => {
                let cur: [f64; 3] = effective_val
                    .as_ref()
                    .and_then(|v| v.as_array())
                    .filter(|a| a.len() == 3)
                    .map(|a| {
                        [
                            a[0].as_f64().unwrap_or(0.0),
                            a[1].as_f64().unwrap_or(0.0),
                            a[2].as_f64().unwrap_or(0.0),
                        ]
                    })
                    .unwrap_or([0.0, 0.0, 0.0]);
                let axes = ["X", "Y", "Z"];
                let cells: Vec<_> = (0..3)
                    .map(|axis| {
                        let nid_dec = nid.clone();
                        let nid_inc = nid.clone();
                        let mut dec_v = cur;
                        dec_v[axis] -= 1.0;
                        let mut inc_v = cur;
                        inc_v[axis] += 1.0;
                        div()
                            .flex_1()
                            .p_1()
                            .rounded(px(4.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_control()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "{id_prefix}-v3d-{node_id}-{axis}"
                                    )))
                                    .cursor_pointer()
                                    .text_color(rgba(text_muted()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_node_value(&nid_dec, serde_json::json!(dec_v), cx);
                                    }))
                                    .child("−"),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_primary()))
                                    .child(format!("{}:{:.0}", axes[axis], cur[axis])),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "{id_prefix}-v3i-{node_id}-{axis}"
                                    )))
                                    .cursor_pointer()
                                    .text_color(rgba(text_muted()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_node_value(&nid_inc, serde_json::json!(inc_v), cx);
                                    }))
                                    .child("+"),
                            )
                    })
                    .collect();
                div().flex().gap_1().children(cells).into_any_element()
            }
            FlowType::Block { tag, block_kind, .. } => {
                let current_id = effective_val
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .unwrap_or("minecraft:stone")
                    .to_owned();
                let cat = catalog();
                let matches = cat.search(
                    &self.block_search_query,
                    tag.as_deref(),
                    block_kind.as_deref(),
                    8,
                );
                let results: Vec<_> = matches
                    .into_iter()
                    .map(|entry| {
                        let picked = entry.id.to_owned();
                        let nid_b = nid.clone();
                        let is_cur = canonical_block_id(&current_id) == entry.id;
                        div()
                            .id(SharedString::from(format!(
                                "{id_prefix}-blk-{node_id}-{}",
                                entry.id
                            )))
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if is_cur {
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_surface())
                            })
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .border_color(if is_cur {
                                rgba(border_active())
                            } else {
                                rgba(border_subtle())
                            })
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_node_value(&nid_b, Value::String(picked.clone()), cx);
                            }))
                            .child(render_block_thumbnail(entry.id, 14.0))
                            .child(
                                div()
                                    .text_color(if is_cur {
                                        rgba(text_primary())
                                    } else {
                                        rgba(text_secondary())
                                    })
                                    .truncate()
                                    .child(entry.display_name.clone()),
                            )
                    })
                    .collect();

                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded(px(4.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_control()))
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(render_block_thumbnail(&current_id, 16.0))
                            .child(div().text_color(rgba(text_primary())).child(current_id)),
                    )
                    .child(Input::new(&self.block_search_input))
                    .child(div().flex().flex_wrap().gap_1().children(results))
                    .into_any_element()
            }
            FlowType::Palette { presets, .. } => {
                let choice: PaletteChoice = effective_val
                    .as_ref()
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let cat = catalog();
                let resolved = cat.resolve_palette(&choice);

                let allowed: Vec<_> = PALETTE_PRESETS
                    .iter()
                    .filter(|p| {
                        presets
                            .as_ref()
                            .is_none_or(|list| list.is_empty() || list.iter().any(|a| a == p.id))
                    })
                    .collect();

                let preset_pills: Vec<_> = allowed
                    .into_iter()
                    .map(|p| {
                        let active = choice.preset == p.id;
                        let mut next = choice.clone();
                        next.preset = p.id.to_owned();
                        let nid_p = nid.clone();
                        div()
                            .id(SharedString::from(format!(
                                "{id_prefix}-pal-{node_id}-{}",
                                p.id
                            )))
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if active {
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_surface())
                            })
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .border_color(if active {
                                rgba(border_active())
                            } else {
                                rgba(border_control())
                            })
                            .text_xs()
                            .text_color(if active {
                                rgba(text_primary())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Ok(v) = serde_json::to_value(&next) {
                                    this.set_node_value(&nid_p, v, cx);
                                }
                            }))
                            .child(p.id)
                    })
                    .collect();

                let swatches: Vec<_> = resolved
                    .iter()
                    .take(24)
                    .map(|blk| {
                        let [r, g, b] = cat.block_rgb(blk);
                        let hex =
                            ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff;
                        div()
                            .w(px(12.0))
                            .h(px(12.0))
                            .rounded(px(2.0))
                            .bg(rgba(hex))
                    })
                    .collect();

                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(div().flex().flex_wrap().gap_1().children(preset_pills))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(2.0))
                            .children(swatches),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(text_muted()))
                            .child(format!(
                                "Preset: {} • {} blocks (+{} / -{})",
                                choice.preset,
                                resolved.len(),
                                choice.include.len(),
                                choice.exclude.len()
                            )),
                    )
                    .into_any_element()
            }
            FlowType::File { .. } | FlowType::Schematic { .. } | FlowType::Image { .. } => {
                let nid_pick = nid.clone();
                let nid_clr = nid.clone();
                let attached_label = file_path.map(|p| {
                    std::path::Path::new(p)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(p)
                        .to_owned()
                });
                let preview_summary = self
                    .input_file_previews
                    .get(node_id)
                    .map(|v| v.short_summary());

                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id(SharedString::from(format!("{id_prefix}-file-{node_id}")))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(rgba(bg_surface()))
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .border_1()
                                    .border_color(rgba(border_control()))
                                    .text_xs()
                                    .text_color(rgba(text_primary()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.prompt_input_file(nid_pick.clone(), cx);
                                    }))
                                    .child(match field.field_type {
                                        FlowType::Schematic { .. } => "Choose Schematic...",
                                        FlowType::Image { .. } => "Choose Image...",
                                        _ => "Choose File...",
                                    }),
                            )
                            .children(attached_label.as_ref().map(|_| {
                                div()
                                    .id(SharedString::from(format!("{id_prefix}-fclr-{node_id}")))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(rgba(semantic_err_bg()))
                                    .border_1()
                                    .border_color(rgba(semantic_err_border()))
                                    .text_xs()
                                    .text_color(rgba(semantic_err_text()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.clear_input_file(&nid_clr, cx);
                                    }))
                                    .child("Clear")
                            })),
                    )
                    .children(attached_label.map(|fname| {
                        div()
                            .text_xs()
                            .text_color(rgba(text_secondary()))
                            .child(format!(
                                "{}{}",
                                fname,
                                preview_summary
                                    .map(|s| format!(" ({s})"))
                                    .unwrap_or_default()
                            ))
                    }))
                    .into_any_element()
            }
            FlowType::String { .. } | FlowType::Username { .. } => {
                let cur = effective_val
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                // If this exact field is active in the Inspector, render live editable Input + Apply
                if self.editing_value_node.as_deref() == Some(node_id) {
                    let nid_apply = nid.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().flex_1().child(Input::new(&self.value_input)))
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-strapp-{node_id}")))
                                .px_2()
                                .py_1()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(rgba(accent_invert_bg()))
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(accent_invert_text()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let txt = this.value_input.read(cx).value().to_string();
                                    this.set_node_value(&nid_apply, Value::String(txt), cx);
                                }))
                                .child("Apply"),
                        )
                        .into_any_element()
                } else {
                    let nid_sel = nid.clone();
                    let parsed_col = parse_color_literal(&cur);
                    let color_quick_swatches: Vec<gpui::AnyElement> = if parsed_col.is_some() {
                        ["#0ea5e9", "#f59e0b", "#10b981", "#dc2626", "#8b5cf6", "#e2e8f0"]
                            .iter()
                            .enumerate()
                            .map(|(six, hex)| {
                                let (c, _) = parse_color_literal(hex).unwrap();
                                let nid_sw = nid.clone();
                                let hex_s = (*hex).to_owned();
                                div()
                                    .id(SharedString::from(format!(
                                        "{id_prefix}-strcol-{node_id}-{six}"
                                    )))
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_node_value(
                                            &nid_sw,
                                            Value::String(hex_s.clone()),
                                            cx,
                                        );
                                    }))
                                    .child(render_color_swatch(c, 13.0))
                                    .into_any_element()
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    div()
                        .id(SharedString::from(format!("{id_prefix}-strsel-{node_id}")))
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgba(bg_inset()))
                        .border_1()
                        .border_color(rgba(border_control()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .text_xs()
                        .text_color(if cur.is_empty() {
                            rgba(text_muted())
                        } else {
                            rgba(text_primary())
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.focus_field_in_inspector(&nid_sel, window, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w_0()
                                .children(parsed_col.map(|(c, _)| render_color_swatch(c, 13.0)))
                                .child(
                                    div()
                                        .when(parsed_col.is_some(), |el| el.font_family(FONT_MONO))
                                        .truncate()
                                        .child(if cur.is_empty() {
                                            "(click to edit text)".to_owned()
                                        } else {
                                            cur
                                        }),
                                ),
                        )
                        .when(!color_quick_swatches.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .flex_shrink_0()
                                    .children(color_quick_swatches),
                            )
                        })
                        .into_any_element()
                }
            }
            _ => div()
                .text_xs()
                .text_color(rgba(text_muted()))
                .child(
                    effective_val
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "—".to_owned()),
                )
                .into_any_element(),
        };

        div()
            .py(px(3.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(header_row)
            .children(field.description.as_ref().filter(|d| !d.is_empty()).map(|d| {
                div()
                    .text_size(px(11.0))
                    .text_color(rgba(text_muted()))
                    .child(d.clone())
            }))
            .child(control)
            .child(div().pt(px(3.0)).child(dashed_rule(border_subtle())))
            .into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_undo = self.canvas.read(cx).commands.can_undo();
        let can_redo = self.canvas.read(cx).commands.can_redo();
        let snap_on = self.canvas.read(cx).graph.snap_to_grid;
        let selected_count = self.canvas.read(cx).graph.selection.nodes.len();

        let web_mode = is_web();
        let run_tool_id = self.flow_id.clone();
        let has_samples = !self.samples.is_empty();
        let examples_open = self.examples_menu_open;
        let code_in_dock = is_panel_in_dock(self.dock_area.read(cx), &self.code_panel);
        let inspect_in_dock = is_panel_in_dock(self.dock_area.read(cx), &self.inspect_panel);
        let run_in_dock = is_panel_in_dock(self.dock_area.read(cx), &self.run_panel);
        let active_preset = self.active_preset;
        let in_code_mode = active_preset == Some(WorkspacePreset::Code);

        type ClickCb = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App)>;
        let layout_seg_btn =
            |id: &'static str,
             ic: StudioIcon,
             label: &'static str,
             active: bool,
             on_click: ClickCb| {
                div()
                    .id(id)
                    .h(px(28.0))
                    .px(px(9.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .bg(if active {
                        rgba(accent_invert_bg())
                    } else {
                        rgba(0x00000000)
                    })
                    .hover(move |s| {
                        if active {
                            s.bg(rgba(accent_invert_bg()))
                        } else {
                            s.text_color(rgba(text_primary()))
                        }
                    })
                    .active(|s| s.opacity(0.85))
                    .text_size(px(12.0))
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .text_color(if active {
                        rgba(accent_invert_text())
                    } else {
                        rgba(text_secondary())
                    })
                    .on_click(move |ev, win, app| on_click(ev, win, app))
                    .child(icon(
                        ic,
                        12.0,
                        if active { accent_invert_text() } else { text_muted() },
                    ))
                    .child(label)
            };

        let divider = || {
            div()
                .flex_shrink_0()
                .w(px(1.0))
                .h(px(16.0))
                .bg(rgba(border_subtle()))
        };

        let is_narrow = self.is_narrow_viewport;

        div()
            .h(px(46.0))
            .w_full()
            .px(px(if is_narrow { 10.0 } else { 16.0 }))
            .bg(rgba(bg_app()))
            .border_b_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(if is_narrow { 6.0 } else { 8.0 }))
            .child(
                // Left: script identity (red unsaved dot + 13.5px semibold title) + Examples/Docs
                div()
                    .flex()
                    .items_center()
                    .gap(px(if is_narrow { 6.0 } else { 10.0 }))
                    .min_w_0()
                    .flex_shrink(1.0)
                    .when(is_narrow, |el| el.flex_1())
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .min_w_0()
                            .flex_shrink(1.0)
                            .when(!is_narrow, |el| el.max_w(px(210.0)))
                            .children((self.dirty && web_mode).then(|| {
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(rgba(semantic_modified()))
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_size(px(13.5))
                                    .text_color(rgba(text_primary()))
                                    .truncate()
                                    .child(if web_mode && !self.flow.name.is_empty() {
                                        self.flow.name.clone()
                                    } else {
                                        "New script".to_owned()
                                    }),
                            ),
                    )
                    .children((!is_narrow && has_samples).then(divider))
                    .children((!is_narrow && has_samples).then(|| {
                        div()
                            .id("btn-examples-menu")
                            .h(px(32.0))
                            .px(px(10.0))
                            .flex_shrink_0()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if examples_open {
                                rgba(accent_invert_bg())
                            } else {
                                rgba(bg_panel())
                            })
                            .border_color(if examples_open {
                                rgba(accent_invert_bg())
                            } else {
                                rgba(border_subtle())
                            })
                            .hover(move |s| {
                                if examples_open {
                                    s.bg(rgba(accent_invert_bg()))
                                } else {
                                    s.border_color(rgba(border_active()))
                                        .text_color(rgba(text_primary()))
                                }
                            })
                            .active(|s| s.opacity(0.85))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if examples_open {
                                rgba(accent_invert_text())
                            } else {
                                rgba(text_primary())
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.examples_menu_open = !this.examples_menu_open;
                                if this.examples_menu_open {
                                    this.add_menu = None;
                                }
                                cx.notify();
                            }))
                            .child("Examples")
                            .child(icon(
                                if examples_open {
                                    StudioIcon::ChevronUp
                                } else {
                                    StudioIcon::ChevronDown
                                },
                                12.0,
                                if examples_open {
                                    accent_invert_text()
                                } else {
                                    text_muted()
                                },
                            ))
                    }))
                    .children((!is_narrow).then(|| {
                        let docs_open = self.reference_modal.is_some();
                        div()
                            .id("btn-top-docs")
                            .h(px(32.0))
                            .px(px(10.0))
                            .flex_shrink_0()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if docs_open {
                                rgba(accent_invert_bg())
                            } else {
                                rgba(bg_panel())
                            })
                            .border_color(if docs_open {
                                rgba(accent_invert_bg())
                            } else {
                                rgba(border_subtle())
                            })
                            .hover(move |s| {
                                if docs_open {
                                    s.bg(rgba(accent_invert_bg()))
                                } else {
                                    s.border_color(rgba(border_active()))
                                        .text_color(rgba(text_primary()))
                                }
                            })
                            .active(|s| s.opacity(0.85))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if docs_open {
                                rgba(accent_invert_text())
                            } else {
                                rgba(text_primary())
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.reference_modal.is_some() {
                                    this.close_reference_modal(window, cx);
                                } else {
                                    this.open_reference_modal(window, cx);
                                }
                            }))
                            .child(icon(
                                StudioIcon::Book,
                                12.5,
                                if docs_open {
                                    accent_invert_text()
                                } else {
                                    text_muted()
                                },
                            ))
                            .child("Docs")
                    })),
            )
            .child(
                // Center + Right: OpenSchematic 32px controls, Segmented layout switcher, and ONE red Run CTA
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(if is_narrow { 6.0 } else { 8.0 }))
                    .when(!is_narrow, |el| el.flex_1().min_w_0())
                    .when(is_narrow, |el| el.flex_shrink_0())
                    .children((!is_narrow).then(|| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .overflow_hidden()
                            .min_w_0()
                            .children((!in_code_mode).then(|| {
                                // Secondary + Node button (shown in Graph / Studio / Split modes)
                                div()
                                    .id("btn-add-node")
                                    .h(px(32.0))
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .px(px(11.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .bg(if self.add_menu.is_some() {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(bg_panel())
                                    })
                                    .border_color(if self.add_menu.is_some() {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(border_subtle())
                                    })
                                    .hover(|s| {
                                        s.border_color(rgba(border_active()))
                                            .text_color(rgba(text_primary()))
                                    })
                                    .active(|s| s.opacity(0.85))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if self.add_menu.is_some() {
                                        rgba(accent_invert_text())
                                    } else {
                                        rgba(text_primary())
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if this.add_menu.is_some() {
                                            this.add_menu = None;
                                            cx.notify();
                                        } else {
                                            let vp = this.canvas.read(cx).viewport;
                                            let world_pos =
                                                vp.screen_to_world(Vec2::new(360.0, 220.0));
                                            this.open_add_node_menu(
                                                Vec2::new(24.0, 56.0),
                                                world_pos,
                                                window,
                                                cx,
                                            );
                                        }
                                    }))
                                    .child(icon(
                                        StudioIcon::Plus,
                                        12.5,
                                        if self.add_menu.is_some() {
                                            accent_invert_text()
                                        } else {
                                            text_primary()
                                        },
                                    ))
                                    .child("Node")
                            }))
                            .children((!in_code_mode).then(|| {
                                // Ghost Undo / Redo / Fit / Snap canvas controls
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .child(toolbar_seg_icon(
                                        "btn-undo",
                                        StudioIcon::Undo,
                                        can_undo,
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            this.canvas.update(cx, |c, cx| c.undo(cx));
                                        }),
                                    ))
                                    .child(toolbar_seg_icon(
                                        "btn-redo",
                                        StudioIcon::Redo,
                                        can_redo,
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            this.canvas.update(cx, |c, cx| c.redo(cx));
                                        }),
                                    ))
                                    .child(toolbar_seg_icon(
                                        "btn-fit",
                                        StudioIcon::Fit,
                                        true,
                                        false,
                                        cx.listener(|this, _, _, cx| {
                                            this.canvas.update(cx, |c, cx| {
                                                c.fit_to_content();
                                                cx.notify();
                                            });
                                        }),
                                    ))
                                    .child(toolbar_seg_icon(
                                        "btn-snap",
                                        StudioIcon::Snap,
                                        true,
                                        snap_on,
                                        cx.listener(|this, _, _, cx| {
                                            this.canvas
                                                .update(cx, |c, cx| c.toggle_snap_to_grid(cx));
                                        }),
                                    ))
                            }))
                            .children((!in_code_mode && selected_count >= 2).then(|| {
                                toolbar_btn_with_icon(
                                    "btn-merge",
                                    StudioIcon::Merge,
                                    "Merge",
                                    true,
                                    false,
                                    cx.listener(|this, _, _, cx| this.merge_selected_nodes(cx)),
                                )
                            }))
                            .children((!in_code_mode).then(divider))
                            .child(
                                // OpenSchematic Segmented layout switcher: Code | Studio | Graph | Split
                                div()
                                    .flex_shrink_0()
                                    .h(px(32.0))
                                    .flex()
                                    .items_center()
                                    .p(px(2.0))
                                    .rounded(px(6.0))
                                    .bg(rgba(bg_inset()))
                                    .gap(px(2.0))
                                    .child(layout_seg_btn(
                                        "btn-layout-code",
                                        StudioIcon::Code,
                                        WorkspacePreset::Code.label(),
                                        active_preset == Some(WorkspacePreset::Code),
                                        Box::new(cx.listener(|this, _, window, cx| {
                                            this.apply_workspace_preset(
                                                WorkspacePreset::Code,
                                                window,
                                                cx,
                                            );
                                            this.code_input
                                                .update(cx, |ed, cx| ed.focus(window, cx));
                                        })),
                                    ))
                                    .child(layout_seg_btn(
                                        "btn-layout-studio",
                                        StudioIcon::LayoutStudio,
                                        WorkspacePreset::Studio.label(),
                                        active_preset == Some(WorkspacePreset::Studio),
                                        Box::new(cx.listener(|this, _, window, cx| {
                                            this.apply_workspace_preset(
                                                WorkspacePreset::Studio,
                                                window,
                                                cx,
                                            );
                                        })),
                                    ))
                                    .child(layout_seg_btn(
                                        "btn-layout-default",
                                        StudioIcon::LayoutTabbed,
                                        WorkspacePreset::Default.label(),
                                        active_preset == Some(WorkspacePreset::Default),
                                        Box::new(cx.listener(|this, _, window, cx| {
                                            this.apply_workspace_preset(
                                                WorkspacePreset::Default,
                                                window,
                                                cx,
                                            );
                                        })),
                                    ))
                                    .child(layout_seg_btn(
                                        "btn-layout-split",
                                        StudioIcon::LayoutSplit,
                                        WorkspacePreset::Split.label(),
                                        active_preset == Some(WorkspacePreset::Split),
                                        Box::new(cx.listener(|this, _, window, cx| {
                                            this.apply_workspace_preset(
                                                WorkspacePreset::Split,
                                                window,
                                                cx,
                                            );
                                        })),
                                    )),
                            )
                            .children((!code_in_dock).then(|| {
                                toolbar_btn_with_icon(
                                    "btn-reopen-code",
                                    StudioIcon::Code,
                                    "Code",
                                    true,
                                    false,
                                    cx.listener(|this, _, window, cx| {
                                        this.focus_panel(StudioPanelKind::Code, window, cx);
                                    }),
                                )
                            }))
                            .children((!in_code_mode && !inspect_in_dock).then(|| {
                                toolbar_btn_with_icon(
                                    "btn-reopen-inspect",
                                    StudioIcon::Sliders,
                                    "Inspect",
                                    true,
                                    false,
                                    cx.listener(|this, _, window, cx| {
                                        this.focus_panel(StudioPanelKind::Inspect, window, cx);
                                    }),
                                )
                            }))
                            .children((!run_in_dock).then(|| {
                                toolbar_btn_with_icon(
                                    "btn-reopen-run",
                                    StudioIcon::Terminal,
                                    "Run",
                                    true,
                                    false,
                                    cx.listener(|this, _, window, cx| {
                                        this.focus_panel(StudioPanelKind::Run, window, cx);
                                    }),
                                )
                            }))
                            .child(divider())
                            .children(web_mode.then(|| {
                                toolbar_btn_with_icon(
                                    "btn-web-save",
                                    StudioIcon::Save,
                                    if self.is_saving { "Saving..." } else { "Save" },
                                    !self.is_saving,
                                    self.dirty,
                                    cx.listener(|_this, _, _, _cx| {
                                        #[cfg(target_arch = "wasm32")]
                                        _this.save_web_flow(_cx);
                                    }),
                                )
                            }))
                            .children((!web_mode).then(|| {
                                toolbar_btn_with_icon(
                                    "btn-save-json",
                                    StudioIcon::Save,
                                    ".json",
                                    true,
                                    false,
                                    cx.listener(|this, _, _, cx| this.save_export(false, cx)),
                                )
                            }))
                            .child(toolbar_btn_with_icon(
                                "btn-save-flow",
                                StudioIcon::Download,
                                ".flow",
                                true,
                                false,
                                cx.listener(|this, _, _, cx| this.save_export(true, cx)),
                            ))
                            .children(run_tool_id.filter(|_| web_mode).map(|id| {
                                toolbar_icon_btn(
                                    "btn-web-run-tool",
                                    StudioIcon::ExternalLink,
                                    true,
                                    false,
                                    cx.listener(move |_, _, _, _| {
                                        let _ = &id;
                                        #[cfg(target_arch = "wasm32")]
                                        crate::host::navigate(&format!("/run/{id}"));
                                    }),
                                )
                            }))
                            .children(web_mode.then(|| {
                                toolbar_icon_btn(
                                    "btn-web-docs",
                                    StudioIcon::Book,
                                    true,
                                    false,
                                    cx.listener(|_, _, _, _| {
                                        #[cfg(target_arch = "wasm32")]
                                        crate::host::open_docs();
                                    }),
                                )
                            }))
                    }))
                    .child(
                        // Pinned flush-right execution cluster: compact Examples on phone + Auto switch + hero Run CTA
                        div()
                            .flex()
                            .items_center()
                            .gap(px(if is_narrow { 6.0 } else { 8.0 }))
                            .flex_shrink_0()
                            .children((!is_narrow).then(divider))
                            .children((is_narrow && has_samples).then(|| {
                                div()
                                    .id("btn-examples-menu")
                                    .h(px(32.0))
                                    .px(px(8.0))
                                    .flex_shrink_0()
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .bg(if examples_open {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(bg_panel())
                                    })
                                    .border_color(if examples_open {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(border_subtle())
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if examples_open {
                                        rgba(accent_invert_text())
                                    } else {
                                        rgba(text_primary())
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.examples_menu_open = !this.examples_menu_open;
                                        if this.examples_menu_open {
                                            this.add_menu = None;
                                        }
                                        cx.notify();
                                    }))
                                    .child("Examples")
                                    .child(icon(
                                        if examples_open {
                                            StudioIcon::ChevronUp
                                        } else {
                                            StudioIcon::ChevronDown
                                        },
                                        11.0,
                                        if examples_open {
                                            accent_invert_text()
                                        } else {
                                            text_muted()
                                        },
                                    ))
                            }))
                            .when(
                                !is_narrow
                                    && self.last_run.as_ref().is_some_and(|r| {
                                        r.output_viewers
                                            .values()
                                            .any(|v| matches!(v, ViewerData::Schematic(_)))
                                    }),
                                |el| {
                                    el.child(toolbar_btn_with_icon(
                                        "btn-toolbar-fp",
                                        StudioIcon::Eye,
                                        "First Person",
                                        true,
                                        false,
                                        cx.listener(|this, _, window, cx| {
                                            this.enter_fp_immersive(window, cx);
                                        }),
                                    ))
                                },
                            )
                            .child(
                                // OpenSchematic pressed Chip for Auto-run (ink fill when ON, never green or red)
                                div()
                                    .id("btn-autorun")
                                    .h(px(32.0))
                                    .px(px(if is_narrow { 8.0 } else { 11.0 }))
                                    .rounded(px(6.0))
                                    .flex_shrink_0()
                                    .cursor_pointer()
                                    .border_1()
                                    .bg(if self.auto_run {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(bg_panel())
                                    })
                                    .border_color(if self.auto_run {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(border_subtle())
                                    })
                                    .hover(|s| s.border_color(rgba(border_active())))
                                    .active(|s| s.opacity(0.85))
                                    .flex()
                                    .items_center()
                                    .gap(px(if is_narrow { 4.5 } else { 6.0 }))
                                    .text_size(px(if is_narrow { 11.5 } else { 12.0 }))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if self.auto_run {
                                        rgba(accent_invert_text())
                                    } else {
                                        rgba(text_secondary())
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.auto_run = !this.auto_run;
                                        this.status = if this.auto_run {
                                            "Auto-run enabled (debounced 250ms on input changes)"
                                                .to_owned()
                                        } else {
                                            "Auto-run disabled".to_owned()
                                        };
                                        if this.auto_run {
                                            this.run_current_flow(window, cx);
                                        } else {
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        div()
                                            .w(px(5.5))
                                            .h(px(5.5))
                                            .rounded_full()
                                            .bg(if self.auto_run {
                                                rgba(accent_invert_text())
                                            } else {
                                                rgba(dot_color())
                                            }),
                                    )
                                    .child("Auto"),
                            )
                            .child(
                                // The ONE primary red CTA button on screen (OpenSchematic accent-solid #e02c00)
                                div()
                                    .id("btn-run-flow")
                                    .h(px(32.0))
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .px(px(if is_narrow { 10.0 } else { 14.0 }))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(if self.is_running {
                                        rgba(accent_soft())
                                    } else {
                                        rgba(semantic_run_bg())
                                    })
                                    .when(self.is_running, |s| {
                                        s.border_1().border_color(rgba(accent()))
                                    })
                                    .hover(|s| {
                                        if self.is_running {
                                            s.bg(rgba(accent_soft()))
                                        } else {
                                            s.bg(rgba(semantic_run_hover()))
                                        }
                                    })
                                    .active(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if self.is_running {
                                        rgba(accent_ink())
                                    } else {
                                        rgba(semantic_run_text())
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.run_current_flow(window, cx)
                                    }))
                                    .child(icon(
                                        if self.is_running {
                                            StudioIcon::Sparkles
                                        } else {
                                            StudioIcon::Play
                                        },
                                        12.0,
                                        if self.is_running {
                                            accent_ink()
                                        } else {
                                            semantic_run_text()
                                        },
                                    ))
                                    .child(if self.is_running {
                                        "Running..."
                                    } else {
                                        "Run"
                                    }),
                            ),
                    ),
            )
    }

    fn render_field_authoring_card(
        &self,
        node_id: &str,
        field: &FlowField,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let sel_id = node_id.to_owned();
        let kinds = [
            ("number", "Number"),
            ("boolean", "Bool"),
            ("string", "String"),
            ("block", "Block"),
            ("palette", "Palette"),
            ("enum", "Enum"),
            ("set", "Set"),
            ("vec3", "Vec3"),
            ("file", "File"),
        ];
        let cur_kind = field.field_type.display_name();
        let kind_pills: Vec<_> = kinds
            .into_iter()
            .map(|(k, lbl)| {
                let nid_k = sel_id.clone();
                let active = cur_kind == k
                    || (k == "number" && cur_kind == "int")
                    || (k == "boolean" && cur_kind == "bool");
                div()
                    .id(SharedString::from(format!("fkind-{sel_id}-{k}")))
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .border_1()
                    .bg(if active {
                        rgba(bg_surface_active())
                    } else {
                        rgba(bg_surface())
                    })
                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                    .border_color(if active {
                        rgba(border_active())
                    } else {
                        rgba(border_control())
                    })
                    .text_xs()
                    .text_color(if active {
                        rgba(text_primary())
                    } else {
                        rgba(text_secondary())
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(n) = this.flow.find_node_mut(&nid_k)
                            && let Some(mut f) = n.field()
                        {
                            f.field_type = match k {
                                "number" => FlowType::Number {
                                    min: Some(0.0),
                                    max: Some(64.0),
                                    step: Some(1.0),
                                    integer: Some(true),
                                    default: Some(16.0),
                                    widget: Some("slider".to_owned()),
                                },
                                "boolean" => FlowType::Boolean {
                                    default: Some(false),
                                },
                                "string" => FlowType::String {
                                    default: Some(String::new()),
                                    multiline: None,
                                    required: None,
                                },
                                "block" => FlowType::Block {
                                    default: Some("minecraft:stone_bricks".to_owned()),
                                    tag: None,
                                    block_kind: None,
                                },
                                "palette" => FlowType::Palette {
                                    default: Some(serde_json::json!({
                                        "preset": "solid",
                                        "include": [],
                                        "exclude": [],
                                        "replace": {}
                                    })),
                                    presets: None,
                                },
                                "enum" => FlowType::Enum {
                                    options: vec![
                                        Value::String("a".into()),
                                        Value::String("b".into()),
                                    ],
                                    labels: None,
                                    default: Some(Value::String("a".into())),
                                },
                                "set" => FlowType::Set {
                                    options: vec!["a".into(), "b".into()],
                                    labels: None,
                                    default: Some(vec![]),
                                },
                                "vec3" => FlowType::Vec3 {
                                    default: Some([0.0, 0.0, 0.0]),
                                },
                                _ => FlowType::File {
                                    accept: None,
                                    max_bytes: None,
                                    default: None,
                                },
                            };
                            n.set_field(&f);
                            n.reset_to_default();
                            this.mark_dirty();
                            this.reproject_canvas(false, cx);
                            this.load_field_authoring_inputs(&nid_k, window, cx);
                            cx.notify();
                        }
                    }))
                    .child(lbl)
            })
            .collect();

        let req_on = field.required.unwrap_or(false);
        let adv_on = field.advanced.unwrap_or(false);
        let nid_req = sel_id.clone();
        let nid_adv = sel_id.clone();

        div()
            .p_2()
            .rounded(px(6.0))
            .bg(rgba(bg_inset()))
            .border_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(text_muted()))
                    .child("RANGE & FIELD SETTINGS"),
            )
            .children(match &field.field_type {
                FlowType::Number {
                    integer, widget, ..
                } => {
                    let is_int = integer.unwrap_or(false);
                    let is_slider = widget.as_deref() != Some("input");
                    let nid_int = sel_id.clone();
                    let nid_wid = sel_id.clone();
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgba(text_muted()))
                                                    .child("Min"),
                                            )
                                            .child(Input::new(&self.field_num_min_input)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgba(text_muted()))
                                                    .child("Max"),
                                            )
                                            .child(Input::new(&self.field_num_max_input)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgba(text_muted()))
                                                    .child("Step"),
                                            )
                                            .child(Input::new(&self.field_num_step_input)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgba(text_muted()))
                                                    .child("Default"),
                                            )
                                            .child(Input::new(&self.field_num_default_input)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "field-num-int-{sel_id}"
                                            )))
                                            .px_2()
                                            .py_0p5()
                                            .rounded(px(4.0))
                                            .cursor_pointer()
                                            .border_1()
                                            .bg(if is_int {
                                                rgba(bg_surface_active())
                                            } else {
                                                rgba(bg_surface())
                                            })
                                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                                            .border_color(if is_int {
                                                rgba(border_active())
                                            } else {
                                                rgba(border_control())
                                            })
                                            .text_xs()
                                            .text_color(if is_int {
                                                rgba(text_primary())
                                            } else {
                                                rgba(text_secondary())
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(n) = this.flow.find_node_mut(&nid_int)
                                                    && let Some(mut f) = n.field()
                                                    && let FlowType::Number { integer, .. } =
                                                        &mut f.field_type
                                                {
                                                    *integer = Some(!is_int);
                                                    n.set_field(&f);
                                                    this.mark_dirty();
                                                    this.reproject_canvas(false, cx);
                                                }
                                            }))
                                            .child(if is_int {
                                                "Mode: Integer"
                                            } else {
                                                "Mode: Float"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "field-num-wid-{sel_id}"
                                            )))
                                            .px_2()
                                            .py_0p5()
                                            .rounded(px(4.0))
                                            .cursor_pointer()
                                            .border_1()
                                            .bg(if is_slider {
                                                rgba(bg_surface_active())
                                            } else {
                                                rgba(bg_surface())
                                            })
                                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                                            .border_color(if is_slider {
                                                rgba(border_active())
                                            } else {
                                                rgba(border_control())
                                            })
                                            .text_xs()
                                            .text_color(if is_slider {
                                                rgba(text_primary())
                                            } else {
                                                rgba(text_secondary())
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(n) = this.flow.find_node_mut(&nid_wid)
                                                    && let Some(mut f) = n.field()
                                                    && let FlowType::Number { widget, .. } =
                                                        &mut f.field_type
                                                {
                                                    *widget = Some(
                                                        if is_slider { "input" } else { "slider" }
                                                            .to_owned(),
                                                    );
                                                    n.set_field(&f);
                                                    this.mark_dirty();
                                                    this.reproject_canvas(false, cx);
                                                }
                                            }))
                                            .child(if is_slider {
                                                "Widget: Slider"
                                            } else {
                                                "Widget: Input"
                                            }),
                                    ),
                            )
                            .into_any_element(),
                    )
                }
                FlowType::Enum { .. } | FlowType::Set { .. } => Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgba(text_muted()))
                                .child("Options (comma-separated):"),
                        )
                        .child(Input::new(&self.field_options_input))
                        .into_any_element(),
                ),
                FlowType::String { multiline, .. } => {
                    let is_multi = multiline.unwrap_or(false);
                    let nid_ml = sel_id.clone();
                    Some(
                        div()
                            .id(SharedString::from(format!("field-str-ml-{sel_id}")))
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if is_multi {
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_surface())
                            })
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .border_color(if is_multi {
                                rgba(border_active())
                            } else {
                                rgba(border_control())
                            })
                            .text_xs()
                            .text_color(if is_multi {
                                rgba(text_primary())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(n) = this.flow.find_node_mut(&nid_ml)
                                    && let Some(mut f) = n.field()
                                    && let FlowType::String { multiline, .. } = &mut f.field_type
                                {
                                    *multiline = Some(!is_multi);
                                    n.set_field(&f);
                                    this.mark_dirty();
                                    this.reproject_canvas(false, cx);
                                }
                            }))
                            .child(if is_multi {
                                "Multiline: ON"
                            } else {
                                "Multiline: OFF"
                            })
                            .into_any_element(),
                    )
                }
                _ => None,
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(text_muted()))
                            .child("Contract Key (name):"),
                    )
                    .child(Input::new(&self.field_name_input))
                    .children(self.field_name_error.as_ref().map(|e| {
                        div()
                            .text_xs()
                            .text_color(rgba(semantic_err()))
                            .child(e.clone())
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().text_color(rgba(text_muted())).child("Label:"))
                    .child(Input::new(&self.field_label_input)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(text_muted()))
                            .child("Type Kind:"),
                    )
                    .child(div().flex().flex_wrap().gap_1().children(kind_pills)),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .id(SharedString::from(format!("field-req-{sel_id}")))
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if req_on {
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_surface())
                            })
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .border_color(if req_on {
                                rgba(border_active())
                            } else {
                                rgba(border_control())
                            })
                            .text_xs()
                            .text_color(if req_on {
                                rgba(text_primary())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(n) = this.flow.find_node_mut(&nid_req)
                                    && let Some(mut f) = n.field()
                                {
                                    f.required = if req_on { None } else { Some(true) };
                                    n.set_field(&f);
                                    this.mark_dirty();
                                    cx.notify();
                                }
                            }))
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(req_on.then(|| {
                                div()
                                    .w(px(5.5))
                                    .h(px(5.5))
                                    .rounded_full()
                                    .bg(rgba(semantic_ok()))
                            }))
                            .child("Required"),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("field-adv-{sel_id}")))
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if adv_on {
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_surface())
                            })
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .border_color(if adv_on {
                                rgba(border_active())
                            } else {
                                rgba(border_control())
                            })
                            .text_xs()
                            .text_color(if adv_on {
                                rgba(text_primary())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(n) = this.flow.find_node_mut(&nid_adv)
                                    && let Some(mut f) = n.field()
                                {
                                    f.advanced = if adv_on { None } else { Some(true) };
                                    n.set_field(&f);
                                    this.mark_dirty();
                                    cx.notify();
                                }
                            }))
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(adv_on.then(|| {
                                div()
                                    .w(px(5.5))
                                    .h(px(5.5))
                                    .rounded_full()
                                    .bg(rgba(semantic_ok()))
                            }))
                            .child("Advanced"),
                    ),
            )
            .children(field.when.as_ref().map(|w| {
                div()
                    .text_xs()
                    .text_color(rgba(semantic_warn()))
                    .child(format!(
                        "Condition: when {} {}{}",
                        w.field,
                        w.is.as_ref().map(|v| format!("== {v}")).unwrap_or_default(),
                        w.not.as_ref().map(|v| format!("!= {v}")).unwrap_or_default()
                    ))
            }))
            .into_any_element()
    }

    fn set_code_param_value(
        &mut self,
        node_id: &str,
        port_name: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        if let Some(n) = self.flow.find_node_mut(node_id)
            && n.set_code_input_default(port_name, value)
        {
            self.mark_dirty();
            self.reproject_canvas(false, cx);
            self.schedule_auto_run_if_enabled(cx);
            cx.notify();
        }
    }

    fn render_code_node_parameters(
        &self,
        node: &crate::flow_doc::FlowNode,
        ports: &crate::flow_doc::NodePorts,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if ports.inputs.is_empty() {
            return None;
        }
        let mut wired_sources: HashMap<&str, String> = HashMap::new();
        for edge in &self.flow.edges {
            if edge.target == node.id
                && let Some(th) = edge.target_handle.as_deref()
            {
                let src_label = self
                    .flow
                    .find_node(&edge.source)
                    .map(|n| n.label())
                    .unwrap_or_else(|| edge.source.clone());
                wired_sources.insert(th, src_label);
            }
        }

        const QUICK_BLOCKS: &[&str] = &[
            "minecraft:stone_bricks",
            "minecraft:mossy_stone_bricks",
            "minecraft:cracked_stone_bricks",
            "minecraft:deepslate_bricks",
            "minecraft:quartz_block",
            "minecraft:grass_block",
            "minecraft:sand",
            "minecraft:sandstone",
            "minecraft:snow_block",
            "minecraft:stone",
            "minecraft:oak_planks",
            "minecraft:spruce_planks",
            "minecraft:cobblestone",
            "minecraft:prismarine",
            "minecraft:glowstone",
            "minecraft:sea_lantern",
            "minecraft:amethyst_block",
            "minecraft:copper_block",
            "minecraft:terracotta",
            "minecraft:white_concrete",
            "minecraft:black_concrete",
            "minecraft:obsidian",
        ];
        const QUICK_HEX_COLORS: &[(&str, u32)] = &[
            ("#38bdf8", 0x38bdf8ff),
            ("#1e3a8a", 0x1e3a8aff),
            ("#22d3ee", 0x22d3eeff),
            ("#10b981", 0x10b981ff),
            ("#facc15", 0xfacc15ff),
            ("#f97316", 0xf97316ff),
            ("#ef4444", 0xef4444ff),
            ("#ec4899", 0xec4899ff),
            ("#a855f7", 0xa855f7ff),
            ("#f8fafc", 0xf8fafcff),
            ("#334155", 0x334155ff),
        ];

        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        for (p_idx, p) in ports.inputs.iter().enumerate() {
            let color = p.flow_type.color_rgba();
            if let Some(src_label) = wired_sources.get(p.id.as_str()) {
                rows.push(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(5.0))
                        .bg(rgba(bg_inset()))
                        .border_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(rgba(color)))
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(rgba(text_primary()))
                                        .child(p.label.clone()),
                                ),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(rgba(semantic_ok_bg()))
                                .border_1()
                                .border_color(rgba(semantic_ok_border()))
                                .font_family(FONT_MONO)
                                .text_color(rgba(semantic_ok()))
                                .truncate()
                                .child(format!("← {src_label}")),
                        )
                        .into_any_element(),
                );
                continue;
            }

            let cur_val = node.code_input_default(&p.id);
            match &p.flow_type {
                FlowType::Number {
                    min,
                    max,
                    step,
                    integer,
                    default,
                    ..
                } => {
                    let cur = cur_val
                        .as_ref()
                        .and_then(|v| v.as_f64())
                        .or(*default)
                        .or(*min)
                        .unwrap_or(0.0);
                    let st = step.unwrap_or(1.0);
                    let lo = *min;
                    let hi = *max;
                    let is_int = integer.unwrap_or(false) || (st.fract().abs() < 1e-6);
                    let fmt_num = |v: f64| -> String {
                        if is_int && (v.fract().abs() < 1e-4) {
                            format!("{}", v.round() as i64)
                        } else if st < 0.01 {
                            format!("{v:.3}")
                        } else if st < 0.1 {
                            format!("{v:.2}")
                        } else {
                            format!("{v:.1}")
                        }
                    };
                    let clamp_round = move |v: f64| -> Value {
                        let mut x = v;
                        if let Some(a) = lo {
                            x = x.max(a);
                        }
                        if let Some(b) = hi {
                            x = x.min(b);
                        }
                        if is_int {
                            Value::from(x.round() as i64)
                        } else {
                            let rounded = (x * 1000.0).round() / 1000.0;
                            serde_json::json!(rounded)
                        }
                    };

                    let nid_dec = node.id.clone();
                    let pid_dec = p.id.clone();
                    let nid_inc = node.id.clone();
                    let pid_inc = p.id.clone();

                    let slider_bar = match (lo, hi) {
                        (Some(a), Some(b)) if b > a => {
                            let segs = 16usize;
                            let seg_els: Vec<_> = (0..segs)
                                .map(|i| {
                                    let frac = i as f64 / (segs - 1) as f64;
                                    let raw = a + frac * (b - a);
                                    let snapped = a + ((raw - a) / st).round() * st;
                                    let target = snapped.clamp(a, b);
                                    let filled = cur + st * 0.25 >= target;
                                    let nid_s = node.id.clone();
                                    let pid_s = p.id.clone();
                                    let val_s = clamp_round(target);
                                    div()
                                        .id(SharedString::from(format!(
                                            "param-seg-{p_idx}-{i}-{}",
                                            p.id
                                        )))
                                        .flex_1()
                                        .h(px(6.0))
                                        .cursor_pointer()
                                        .bg(if filled {
                                            rgba(slider_fill())
                                        } else {
                                            rgba(slider_track())
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_code_param_value(
                                                &nid_s,
                                                &pid_s,
                                                val_s.clone(),
                                                cx,
                                            );
                                        }))
                                })
                                .collect();
                            Some(
                                div()
                                    .w_full()
                                    .rounded_full()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_row()
                                    .gap(px(1.0))
                                    .children(seg_els),
                            )
                        }
                        _ => None,
                    };

                    rows.push(
                        div()
                            .p_2()
                            .rounded(px(5.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .text_xs()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .rounded_full()
                                                    .bg(rgba(color)),
                                            )
                                            .child(
                                                div()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgba(text_primary()))
                                                    .child(p.label.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "param-dec-{p_idx}-{}",
                                                        p.id
                                                    )))
                                                    .w(px(20.0))
                                                    .h(px(20.0))
                                                    .rounded(px(4.0))
                                                    .cursor_pointer()
                                                    .bg(rgba(bg_surface()))
                                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                                    .border_1()
                                                    .border_color(rgba(border_control()))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(rgba(text_primary()))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.set_code_param_value(
                                                            &nid_dec,
                                                            &pid_dec,
                                                            clamp_round(cur - st),
                                                            cx,
                                                        );
                                                    }))
                                                    .child("−"),
                                            )
                                            .child(
                                                div()
                                                    .min_w(px(36.0))
                                                    .text_center()
                                                    .font_family(FONT_MONO)
                                                    .text_color(rgba(text_primary()))
                                                    .child(fmt_num(cur)),
                                            )
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "param-inc-{p_idx}-{}",
                                                        p.id
                                                    )))
                                                    .w(px(20.0))
                                                    .h(px(20.0))
                                                    .rounded(px(4.0))
                                                    .cursor_pointer()
                                                    .bg(rgba(bg_surface()))
                                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                                    .border_1()
                                                    .border_color(rgba(border_control()))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(rgba(text_primary()))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.set_code_param_value(
                                                            &nid_inc,
                                                            &pid_inc,
                                                            clamp_round(cur + st),
                                                            cx,
                                                        );
                                                    }))
                                                    .child("+"),
                                            ),
                                    ),
                            )
                            .children(slider_bar)
                            .into_any_element(),
                    );
                }
                FlowType::Boolean { default } => {
                    let cur = cur_val
                        .as_ref()
                        .and_then(|v| v.as_bool())
                        .or(*default)
                        .unwrap_or(false);
                    let nid = node.id.clone();
                    let pid = p.id.clone();
                    rows.push(
                        div()
                            .id(SharedString::from(format!("param-bool-{p_idx}-{}", p.id)))
                            .px_2()
                            .py_1p5()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(rgba(bg_inset()))
                            .hover(|s| s.bg(rgba(bg_surface())))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_code_param_value(&nid, &pid, Value::Bool(!cur), cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div().w(px(6.0)).h(px(6.0)).rounded_full().bg(rgba(color)),
                                    )
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(rgba(text_primary()))
                                            .child(p.label.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(30.0))
                                    .h(px(16.0))
                                    .rounded_full()
                                    .p(px(2.0))
                                    .bg(if cur {
                                        rgba(switch_on_track())
                                    } else {
                                        rgba(switch_off_track())
                                    })
                                    .flex()
                                    .items_center()
                                    .when(cur, |s| s.justify_end())
                                    .child(
                                        div()
                                            .w(px(10.0))
                                            .h(px(10.0))
                                            .rounded_full()
                                            .bg(rgba(switch_knob())),
                                    ),
                            )
                            .into_any_element(),
                    );
                }
                FlowType::Enum {
                    options,
                    labels,
                    default,
                } => {
                    let cur = cur_val
                        .as_ref()
                        .and_then(|v| v.as_str())
                        .or_else(|| default.as_ref().and_then(|v| v.as_str()))
                        .or_else(|| options.first().and_then(|v| v.as_str()))
                        .unwrap_or("")
                        .to_owned();
                    let opt_chips: Vec<_> = options
                        .iter()
                        .enumerate()
                        .map(|(oi, opt)| {
                            let opt_str = opt
                                .as_str()
                                .map(|s| s.to_owned())
                                .unwrap_or_else(|| opt.to_string());
                            let is_sel = opt_str == cur;
                            let disp = labels
                                .as_ref()
                                .and_then(|m| m.get(&opt_str))
                                .cloned()
                                .unwrap_or_else(|| opt_str.replace('_', " "));
                            let nid = node.id.clone();
                            let pid = p.id.clone();
                            let opt_val = opt.clone();
                            div()
                                .id(SharedString::from(format!(
                                    "param-enum-{p_idx}-{oi}-{}",
                                    p.id
                                )))
                                .px_2()
                                .py_0p5()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .border_1()
                                .bg(if is_sel {
                                    rgba(accent_invert_bg())
                                } else {
                                    rgba(bg_surface())
                                })
                                .hover(|s| {
                                    if is_sel {
                                        s.bg(rgba(accent_invert_bg()))
                                    } else {
                                        s.bg(rgba(bg_surface_hover()))
                                    }
                                })
                                .border_color(if is_sel {
                                    rgba(accent_invert_bg())
                                } else {
                                    rgba(border_control())
                                })
                                .text_xs()
                                .text_color(if is_sel {
                                    rgba(accent_invert_text())
                                } else {
                                    rgba(text_secondary())
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_code_param_value(&nid, &pid, opt_val.clone(), cx);
                                }))
                                .child(disp)
                        })
                        .collect();
                    rows.push(
                        div()
                            .p_2()
                            .rounded(px(5.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .child(
                                        div().w(px(6.0)).h(px(6.0)).rounded_full().bg(rgba(color)),
                                    )
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(rgba(text_primary()))
                                            .child(p.label.clone()),
                                    ),
                            )
                            .child(div().flex().flex_wrap().gap_1().children(opt_chips))
                            .into_any_element(),
                    );
                }
                FlowType::Block { default, .. } => {
                    let cur = cur_val
                        .as_ref()
                        .and_then(|v| v.as_str())
                        .or(default.as_deref())
                        .unwrap_or("minecraft:stone")
                        .to_owned();
                    let cid = canonical_block_id(&cur);
                    let rgb = catalog().block_rgb(&cid);
                    let sw = ((rgb[0] as u32) << 24)
                        | ((rgb[1] as u32) << 16)
                        | ((rgb[2] as u32) << 8)
                        | 0xff;
                    let short = cur.strip_prefix("minecraft:").unwrap_or(&cur).to_owned();
                    let is_open = self
                        .editing_param_block
                        .as_ref()
                        .is_some_and(|(n, pn)| n == &node.id && pn == &p.id);
                    let nid_tog = node.id.clone();
                    let pid_tog = p.id.clone();

                    let picker = is_open.then(|| {
                        let chips: Vec<_> = QUICK_BLOCKS
                            .iter()
                            .enumerate()
                            .map(|(bi, &bid)| {
                                let bc = canonical_block_id(bid);
                                let is_cur = cid == bc;
                                let nid_b = node.id.clone();
                                let pid_b = p.id.clone();
                                let bstr = bid.to_owned();
                                let bshort = bid.strip_prefix("minecraft:").unwrap_or(bid);
                                div()
                                    .id(SharedString::from(format!(
                                        "param-blk-{p_idx}-{bi}-{}",
                                        p.id
                                    )))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(if is_cur {
                                        rgba(bg_surface_active())
                                    } else {
                                        rgba(bg_surface())
                                    })
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .border_1()
                                    .border_color(if is_cur {
                                        rgba(border_active())
                                    } else {
                                        rgba(border_subtle())
                                    })
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(rgba(text_primary()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.editing_param_block = None;
                                        this.set_code_param_value(
                                            &nid_b,
                                            &pid_b,
                                            Value::String(bstr.clone()),
                                            cx,
                                        );
                                    }))
                                    .child(render_block_thumbnail(bid, 13.0))
                                    .child(bshort)
                            })
                            .collect();
                        div()
                            .pt_1()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .children(chips)
                    });

                    rows.push(
                        div()
                            .p_2()
                            .rounded(px(5.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .text_xs()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .rounded_full()
                                                    .bg(rgba(color)),
                                            )
                                            .child(
                                                div()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgba(text_primary()))
                                                    .child(p.label.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "param-blk-btn-{p_idx}-{}",
                                                p.id
                                            )))
                                            .px_2()
                                            .py_0p5()
                                            .rounded(px(4.0))
                                            .cursor_pointer()
                                            .bg(rgba(bg_surface()))
                                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                                            .border_1()
                                            .border_color(if is_open {
                                                rgba(border_active())
                                            } else {
                                                rgba(border_control())
                                            })
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .text_color(rgba(text_primary()))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let key = (nid_tog.clone(), pid_tog.clone());
                                                if this.editing_param_block.as_ref() == Some(&key) {
                                                    this.editing_param_block = None;
                                                } else {
                                                    this.editing_param_block = Some(key);
                                                }
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .w(px(10.0))
                                                    .h(px(10.0))
                                                    .rounded(px(2.0))
                                                    .bg(rgba(sw)),
                                            )
                                            .child(short),
                                    ),
                            )
                            .children(picker)
                            .into_any_element(),
                    );
                }
                FlowType::String { default, .. } => {
                    let cur = cur_val
                        .as_ref()
                        .and_then(|v| v.as_str())
                        .or(default.as_deref())
                        .unwrap_or("")
                        .to_owned();
                    let is_hex = cur.starts_with('#') && cur.len() == 7;
                    let hex_rgba = is_hex
                        .then(|| u32::from_str_radix(&cur[1..], 16).ok().map(|rgb| (rgb << 8) | 0xff))
                        .flatten();
                    let swatches = is_hex.then(|| {
                        let sw_els: Vec<_> = QUICK_HEX_COLORS
                            .iter()
                            .enumerate()
                            .map(|(ci, &(hex, col))| {
                                let is_cur = cur.eq_ignore_ascii_case(hex);
                                let nid_c = node.id.clone();
                                let pid_c = p.id.clone();
                                div()
                                    .id(SharedString::from(format!(
                                        "param-hex-{p_idx}-{ci}-{}",
                                        p.id
                                    )))
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(rgba(col))
                                    .border_1()
                                    .border_color(if is_cur {
                                        rgba(0xffffffff)
                                    } else {
                                        rgba(0x00000055)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_code_param_value(
                                            &nid_c,
                                            &pid_c,
                                            Value::String(hex.to_owned()),
                                            cx,
                                        );
                                    }))
                            })
                            .collect();
                        div().flex().flex_wrap().gap_1().children(sw_els)
                    });
                    rows.push(
                        div()
                            .p_2()
                            .rounded(px(5.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_xs()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .rounded_full()
                                                    .bg(rgba(color)),
                                            )
                                            .child(
                                                div()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgba(text_primary()))
                                                    .child(p.label.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .children(hex_rgba.map(|c| {
                                                div()
                                                    .w(px(11.0))
                                                    .h(px(11.0))
                                                    .rounded(px(2.5))
                                                    .bg(rgba(c))
                                            }))
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_color(rgba(text_secondary()))
                                                    .child(cur),
                                            ),
                                    ),
                            )
                            .children(swatches)
                            .into_any_element(),
                    );
                }
                _ => {
                    rows.push(
                        div()
                            .px_2()
                            .py_1()
                            .rounded(px(5.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div().w(px(6.0)).h(px(6.0)).rounded_full().bg(rgba(color)),
                                    )
                                    .child(
                                        div()
                                            .text_color(rgba(text_secondary()))
                                            .child(p.label.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_disabled()))
                                    .child(format!("wire {}", p.flow_type.display_name())),
                            )
                            .into_any_element(),
                    );
                }
            }
        }

        Some(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(text_muted()))
                        .child("PARAMETERS"),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    pub(crate) fn render_code_panel(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let code_nodes = self.code_nodes_ordered();
        let active_id = self
            .editing_code_node
            .clone()
            .filter(|id| {
                self.flow
                    .find_node(id)
                    .is_some_and(|n| n.node_type == "code")
            })
            .or_else(|| code_nodes.first().map(|(id, _, _)| id.clone()));

        let Some(active_id) = active_id else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.0))
                .p(px(24.0))
                .bg(rgba(bg_panel()))
                .child(icon(StudioIcon::Code, 28.0, text_muted()))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(text_primary()))
                        .child("No script node in this flow"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgba(text_muted()))
                        .child("Create a TypeScript script node to write code directly alongside live inputs and 3D output."),
                )
                .child(
                    div()
                        .id("code-empty-new-script")
                        .h(px(32.0))
                        .px(px(12.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(rgba(accent_invert_bg()))
                        .hover(|s| s.opacity(0.9))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(accent_invert_text()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_new_code_node_and_focus(window, cx);
                        }))
                        .child(icon(StudioIcon::Plus, 13.0, accent_invert_text()))
                        .child("New Script"),
                )
                .into_any_element();
        };

        let Some(node) = self.flow.find_node(&active_id).cloned() else {
            return div().size_full().bg(rgba(bg_panel())).into_any_element();
        };
        let is_preset = node.is_preset_node();
        let ports = extract_node_ports(&node);
        let in_count = ports.inputs.len();
        let out_count = ports.outputs.len();

        // Diagnostics badge
        let diag = &self.editor_diag_summary;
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

        // Cursor, selection, line count, and signature hint
        let (sig_hint, cursor_pos, line_count, sel_len) = {
            let st = self.code_input.read(cx);
            let src = st.value();
            let sel = st.selected_range();
            let lines = src.as_ref().split('\n').count().max(1);
            (
                active_signature_hint(src.as_ref(), st.cursor()),
                st.cursor_position(),
                lines,
                sel.end.saturating_sub(sel.start),
            )
        };

        let wrap_on = self.editor_soft_wrap;
        let font_sz = self.editor_font_size;
        let is_zoomed = self.dock_area.read(cx).is_zoomed();
        let in_code_mode = self.active_preset == Some(WorkspacePreset::Code);
        let show_return_to_graph = in_code_mode && self.return_from_code_preset.is_some();

        // Active runtime / parse error for this node (suppressed when waiting for required inputs)
        let runtime_err: Option<(u64, String, Option<(usize, usize)>)> =
            if self.workspace.waiting_prompt().is_some() {
                None
            } else {
                self.last_run.as_ref().and_then(|r| {
                    if self.dismissed_runtime_error_gen == Some(r.generation) {
                        return None;
                    }
                    let node_err = r
                        .trace
                        .get(&active_id)
                        .and_then(|t| t.error.clone())
                        .or_else(|| if !r.success { r.error.clone() } else { None })?;
                    let loc = extract_error_location(&node_err).or_else(|| {
                        self.editor_diag_summary
                            .line_errors
                            .first()
                            .map(|e| (e.line_0 + 1, e.col_1))
                    });
                    Some((r.generation, node_err, loc))
                })
            };

        // Script file tabs across all code nodes in the flow
        let script_tabs: Vec<gpui::AnyElement> = code_nodes
            .iter()
            .enumerate()
            .map(|(ix, (nid, label, preset))| {
                let is_active = nid == &active_id;
                let nid_click = nid.clone();
                let trace_entry = self.last_run.as_ref().and_then(|r| r.trace.get(nid));
                let dot_col = match trace_entry {
                    Some(t) if t.error.is_some() || t.status == "error" => semantic_err(),
                    Some(t) if t.status == "ok" => semantic_ok(),
                    _ if is_active => accent(),
                    _ => dot_color(),
                };
                let ms_badge = if is_active {
                    trace_entry
                        .filter(|t| t.ms > 0.0)
                        .map(|t| format!("{:.1}ms", t.ms))
                } else {
                    None
                };
                div()
                    .id(SharedString::from(format!("code-script-tab-{ix}")))
                    .relative()
                    .h_full()
                    .px(px(10.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .border_r_1()
                    .border_color(rgba(border_subtle()))
                    .bg(if is_active {
                        rgba(bg_panel())
                    } else {
                        rgba(bg_app())
                    })
                    .hover(move |s| {
                        if is_active {
                            s.bg(rgba(bg_panel()))
                        } else {
                            s.bg(rgba(bg_surface()))
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.canvas.update(cx, |c, cx| {
                            c.graph
                                .selection
                                .select_only_node(NodeId::new(nid_click.clone()));
                            cx.notify();
                        });
                        this.load_code_node_into_editor(&nid_click, window, cx);
                        if is_multi_node_flow(&this.flow) && this.run_scope == RunScope::Node {
                            this.selected_output_key = None;
                            this.schedule_auto_run_with_delay(Duration::from_millis(40), cx);
                        }
                        this.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(5.5))
                            .h(px(5.5))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(rgba(dot_col)),
                    )
                    .child(
                        div()
                            .max_w(px(190.0))
                            .text_size(px(11.5))
                            .font_weight(if is_active {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::MEDIUM
                            })
                            .text_color(if is_active {
                                rgba(text_primary())
                            } else {
                                rgba(text_muted())
                            })
                            .truncate()
                            .child(label.clone()),
                    )
                    .when(*preset, |el| {
                        el.child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgba(text_muted()))
                                .child("preset"),
                        )
                    })
                    .children(ms_badge.map(|ms| {
                        div()
                            .text_size(px(10.5))
                            .font_family(FONT_MONO)
                            .text_color(rgba(text_muted()))
                            .child(ms)
                    }))
                    .when(is_active, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(0.0))
                                .right(px(0.0))
                                .bottom_0()
                                .h(px(1.5))
                                .bg(rgba(accent())),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        // Compact icon button helper for IDE action bar
        let ide_icon_btn = |id: &'static str,
                            ic: StudioIcon,
                            active: bool,
                            ic_color: u32,
                            on_click: Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App)>| {
            div()
                .id(id)
                .w(px(24.0))
                .h(px(24.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .bg(if active {
                    rgba(bg_surface_active())
                } else {
                    rgba(0x00000000)
                })
                .border_1()
                .border_color(if active {
                    rgba(border_active())
                } else {
                    rgba(0x00000000)
                })
                .hover(|s| {
                    s.bg(rgba(bg_surface_hover()))
                        .border_color(rgba(border_control()))
                })
                .active(|s| s.opacity(0.8))
                .on_click(move |ev, win, app| on_click(ev, win, app))
                .child(icon(ic, 12.5, ic_color))
        };

        let header_bar = div()
            .h(px(36.0))
            .w_full()
            .flex_shrink_0()
            .bg(rgba(bg_app()))
            .border_b_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .items_center()
            .justify_between()
            .child(
                // Left: optional `← Graph` breadcrumb + script tabs + `+` add script
                div()
                    .h_full()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .children(show_return_to_graph.then(|| {
                        div()
                            .id("code-btn-back-graph")
                            .h_full()
                            .px(px(10.0))
                            .border_r_1()
                            .border_color(rgba(border_subtle()))
                            .cursor_pointer()
                            .bg(rgba(bg_app()))
                            .hover(|s| s.bg(rgba(bg_surface())))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgba(text_secondary()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.return_to_graph_from_code(window, cx);
                            }))
                            .child(icon(StudioIcon::ArrowLeft, 12.0, text_muted()))
                            .child("Graph")
                    }))
                    .children(script_tabs)
                    .child(
                        div()
                            .id("code-btn-add-script-tab")
                            .w(px(28.0))
                            .h_full()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(rgba(bg_surface())))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_new_code_node_and_focus(window, cx);
                            }))
                            .child(icon(StudioIcon::Plus, 12.0, text_muted())),
                    ),
            )
            .child(
                // Right: Diagnostic badge + IDE tools (Find, Go to line, Quick Fix, Format, Wrap, Font size, Maximize)
                div()
                    .px(px(8.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("code-diag-pill")
                            .h(px(22.0))
                            .px(px(7.0))
                            .rounded(px(4.0))
                            .bg(rgba(bg_panel()))
                            .border_1()
                            .border_color(if has_diags {
                                rgba(border_control())
                            } else {
                                rgba(border_subtle())
                            })
                            .when(has_diags, |s| {
                                s.cursor_pointer()
                                    .hover(|h| {
                                        h.bg(rgba(bg_surface_hover()))
                                            .border_color(rgba(border_strong()))
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.jump_to_next_diagnostic(window, cx);
                                    }))
                            })
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(11.0))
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
                    )
                    .child(ide_icon_btn(
                        "code-btn-find",
                        StudioIcon::Search,
                        false,
                        text_secondary(),
                        Box::new(cx.listener(|this, _, window, cx| {
                            this.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                            window.dispatch_action(Box::new(Search), cx);
                        })),
                    ))
                    .child(ide_icon_btn(
                        "code-btn-goto-line",
                        StudioIcon::Hash,
                        self.goto_line_open,
                        if self.goto_line_open {
                            text_primary()
                        } else {
                            text_secondary()
                        },
                        Box::new(cx.listener(|this, _, window, cx| {
                            if this.goto_line_open {
                                this.goto_line_open = false;
                                this.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                                cx.notify();
                            } else {
                                this.open_goto_line(window, cx);
                            }
                        })),
                    ))
                    .child(ide_icon_btn(
                        "code-btn-quickfix",
                        StudioIcon::Lightbulb,
                        false,
                        if has_diags {
                            semantic_warn()
                        } else {
                            text_muted()
                        },
                        Box::new(cx.listener(|this, _, window, cx| {
                            this.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                            window.dispatch_action(Box::new(ToggleCodeActions), cx);
                        })),
                    ))
                    .child(
                        div()
                            .id("code-btn-docs")
                            .h(px(24.0))
                            .px(px(7.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(if self.reference_modal.is_some() {
                                accent_soft()
                            } else {
                                bg_panel()
                            }))
                            .border_1()
                            .border_color(rgba(if self.reference_modal.is_some() {
                                border_active()
                            } else {
                                border_subtle()
                            }))
                            .hover(|s| {
                                s.bg(rgba(bg_surface_hover()))
                                    .border_color(rgba(border_strong()))
                            })
                            .active(|s| s.opacity(0.8))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(11.0))
                            .text_color(rgba(if self.reference_modal.is_some() {
                                accent_ink()
                            } else {
                                text_secondary()
                            }))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.reference_modal.is_some() {
                                    this.close_reference_modal(window, cx);
                                } else {
                                    this.open_reference_modal(window, cx);
                                }
                            }))
                            .child(icon(StudioIcon::Book, 11.5, text_secondary()))
                            .child("Docs"),
                    )
                    .child(
                        div()
                            .id("code-btn-palette")
                            .h(px(24.0))
                            .px(px(7.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(if self.palette_composer.is_some() {
                                accent_soft()
                            } else {
                                bg_panel()
                            }))
                            .border_1()
                            .border_color(rgba(if self.palette_composer.is_some() {
                                border_active()
                            } else {
                                border_subtle()
                            }))
                            .hover(|s| {
                                s.bg(rgba(bg_surface_hover()))
                                    .border_color(rgba(border_strong()))
                            })
                            .active(|s| s.opacity(0.8))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(11.0))
                            .text_color(rgba(if self.palette_composer.is_some() {
                                accent_ink()
                            } else {
                                text_secondary()
                            }))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.palette_composer.is_some() {
                                    this.palette_composer = None;
                                    this.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                                    cx.notify();
                                } else {
                                    this.open_palette_composer_at_cursor(window, cx);
                                }
                            }))
                            .child(render_block_thumbnail("minecraft:stone_bricks", 12.0))
                            .child("Palette"),
                    )
                    .child(
                        div()
                            .id("code-btn-container")
                            .h(px(24.0))
                            .px(px(7.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(if self.container_composer.is_some() {
                                accent_soft()
                            } else {
                                bg_panel()
                            }))
                            .border_1()
                            .border_color(rgba(if self.container_composer.is_some() {
                                border_active()
                            } else {
                                border_subtle()
                            }))
                            .hover(|s| {
                                s.bg(rgba(bg_surface_hover()))
                                    .border_color(rgba(border_strong()))
                            })
                            .active(|s| s.opacity(0.8))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(11.0))
                            .text_color(rgba(if self.container_composer.is_some() {
                                accent_ink()
                            } else {
                                text_secondary()
                            }))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.container_composer.is_some() {
                                    this.container_composer = None;
                                    this.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                                    cx.notify();
                                } else {
                                    this.open_container_composer_at_cursor(window, cx);
                                }
                            }))
                            .child(render_item_thumbnail("minecraft:chest", 12.0))
                            .child("Chest"),
                    )
                    .child(
                        div()
                            .id("code-btn-format")
                            .h(px(24.0))
                            .px(px(7.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(bg_panel()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .hover(|s| {
                                s.bg(rgba(bg_surface_hover()))
                                    .border_color(rgba(border_strong()))
                            })
                            .active(|s| s.opacity(0.8))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(11.0))
                            .text_color(rgba(text_secondary()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.format_active_code_editor(window, cx);
                            }))
                            .child(icon(StudioIcon::Wand, 11.5, text_secondary()))
                            .child("Format"),
                    )
                    .child(ide_icon_btn(
                        "code-btn-wrap",
                        StudioIcon::WrapText,
                        wrap_on,
                        if wrap_on { text_primary() } else { text_muted() },
                        Box::new(cx.listener(|this, _, window, cx| {
                            this.editor_soft_wrap = !this.editor_soft_wrap;
                            let next = this.editor_soft_wrap;
                            this.code_input.update(cx, |editor, cx| {
                                editor.set_soft_wrap(next, window, cx);
                            });
                            cx.notify();
                        })),
                    ))
                    .child(
                        // Compact font-size stepper (A- / A+)
                        div()
                            .flex()
                            .items_center()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .bg(rgba(bg_panel()))
                            .child(
                                div()
                                    .id("code-btn-font-dec")
                                    .h(px(22.0))
                                    .px(px(5.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.5))
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_muted()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.adjust_editor_font_size(
                                            this.editor_font_size - 1.0,
                                            cx,
                                        );
                                    }))
                                    .child("A-"),
                            )
                            .child(
                                div()
                                    .w(px(1.0))
                                    .h(px(12.0))
                                    .bg(rgba(border_subtle())),
                            )
                            .child(
                                div()
                                    .id("code-btn-font-inc")
                                    .h(px(22.0))
                                    .px(px(5.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.5))
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_secondary()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.adjust_editor_font_size(
                                            this.editor_font_size + 1.0,
                                            cx,
                                        );
                                    }))
                                    .child("A+"),
                            ),
                    )
                    .child(ide_icon_btn(
                        "code-btn-wide",
                        if is_zoomed {
                            StudioIcon::Minimize
                        } else {
                            StudioIcon::Maximize
                        },
                        is_zoomed,
                        if is_zoomed {
                            text_primary()
                        } else {
                            text_secondary()
                        },
                        Box::new(cx.listener(|this, _, window, cx| {
                            this.toggle_panel_zoom(StudioPanelKind::Code, window, cx);
                        })),
                    )),
            );

        // Optional inline Go-to-Line bar
        let goto_bar = self.goto_line_open.then(|| {
            div()
                .h(px(34.0))
                .px(px(12.0))
                .flex_shrink_0()
                .bg(rgba(bg_surface()))
                .border_b_1()
                .border_color(rgba(border_subtle()))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(text_secondary()))
                        .child(format!("GO TO LINE (1–{line_count})")),
                )
                .child(div().w(px(140.0)).child(Input::new(&self.goto_line_input)))
                .child(
                    div()
                        .id("code-goto-submit")
                        .h(px(24.0))
                        .px(px(9.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgba(accent_invert_bg()))
                        .hover(|s| s.opacity(0.9))
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(accent_invert_text()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let raw = this.goto_line_input.read(cx).value().trim().to_owned();
                            if let Ok(line_num) = raw.parse::<usize>()
                                && line_num > 0
                            {
                                this.goto_line_open = false;
                                this.jump_to_code_line(line_num, window, cx);
                            }
                        }))
                        .child("Jump"),
                )
                .child(
                    div()
                        .id("code-goto-close")
                        .ml_auto()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(rgba(text_muted()))
                        .hover(|s| s.text_color(rgba(text_primary())))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.goto_line_open = false;
                            this.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                            cx.notify();
                        }))
                        .child("×"),
                )
        });

        // Optional preset source notice
        let preset_banner = is_preset.then(|| {
            div()
                .px(px(12.0))
                .py(px(5.0))
                .flex_shrink_0()
                .bg(rgba(bg_inset()))
                .border_b_1()
                .border_color(rgba(border_subtle()))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(11.0))
                .text_color(rgba(text_muted()))
                .child("Built-in visual preset source — editing turns this node into a custom TypeScript script.")
        });

        // Compact 28px Inputs & Ports quick-bar (collapsible Ports & Rename drawer below when toggled)
        let wired_input_hints: Vec<PortHint> = self
            .editor_node_ctx
            .read()
            .map(|g| g.inputs.clone())
            .unwrap_or_default();
        let input_chips: Vec<gpui::AnyElement> = wired_input_hints
            .into_iter()
            .enumerate()
            .map(|(idx, port)| {
                let port_for_click = port.clone();
                div()
                    .id(SharedString::from(format!("code-port-chip-{idx}")))
                    .h(px(20.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_control()))
                    })
                    .active(|s| s.opacity(0.8))
                    .flex()
                    .items_center()
                    .gap(px(3.5))
                    .text_size(px(11.0))
                    .font_family(FONT_MONO)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.insert_input_port_snippet(&port_for_click, window, cx);
                    }))
                    .child(icon(StudioIcon::Plus, 9.5, text_muted()))
                    .child(
                        div()
                            .text_color(rgba(text_primary()))
                            .child(port.id.clone()),
                    )
                    .child(
                        div()
                            .text_color(rgba(text_muted()))
                            .child(format!(":{}", port.type_name)),
                    )
                    .into_any_element()
            })
            .collect();

        let ports_drawer_open = self.code_ports_drawer_open;
        let sub_strip = div()
            .min_h(px(28.0))
            .px(px(12.0))
            .py(px(4.0))
            .flex_shrink_0()
            .bg(rgba(bg_panel()))
            .border_b_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(text_muted()))
                            .pr(px(3.0))
                            .child(if input_chips.is_empty() {
                                "NO WIRED INPUTS"
                            } else {
                                "INPUTS"
                            }),
                    )
                    .children(input_chips),
            )
            .child(
                div()
                    .id("code-btn-ports-drawer")
                    .h(px(20.0))
                    .px(px(7.0))
                    .flex_shrink_0()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(if ports_drawer_open {
                        rgba(bg_surface_active())
                    } else {
                        rgba(bg_inset())
                    })
                    .border_1()
                    .border_color(if ports_drawer_open {
                        rgba(border_active())
                    } else {
                        rgba(border_subtle())
                    })
                    .hover(|s| {
                        s.bg(rgba(bg_surface_hover()))
                            .border_color(rgba(border_control()))
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(10.5))
                    .font_family(FONT_MONO)
                    .text_color(rgba(text_secondary()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.code_ports_drawer_open = !this.code_ports_drawer_open;
                        cx.notify();
                    }))
                    .child(format!("Ports {in_count}→{out_count}"))
                    .child(icon(
                        if ports_drawer_open {
                            StudioIcon::ChevronUp
                        } else {
                            StudioIcon::ChevronDown
                        },
                        10.5,
                        text_muted(),
                    )),
            );

        // Expandable inline Ports & Rename drawer (collapsed by default so code owns ~90% of height)
        let ports_drawer = ports_drawer_open.then(|| {
            let nid_sync = active_id.clone();
            let nid_add_in = active_id.clone();
            let nid_add_out = active_id.clone();
            let make_port_pill = |p: &crate::flow_doc::NodePortDef, is_out: bool, idx: usize| {
                let nid_del = active_id.clone();
                let pname = p.id.clone();
                let dir = if is_out { "out" } else { "in" };
                div()
                    .id(SharedString::from(format!("cd-port-{dir}-{idx}-{}", p.id)))
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(rgba(bg_panel()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.0))
                    .font_family(FONT_MONO)
                    .child(
                        div()
                            .w(px(5.5))
                            .h(px(5.5))
                            .rounded_full()
                            .bg(rgba(p.flow_type.color_rgba())),
                    )
                    .child(div().text_color(rgba(text_primary())).child(p.id.clone()))
                    .child(
                        div()
                            .text_color(rgba(text_muted()))
                            .child(p.flow_type.display_name()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("cd-port-del-{dir}-{idx}")))
                            .cursor_pointer()
                            .text_color(rgba(text_muted()))
                            .hover(|s| s.text_color(rgba(semantic_err())))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                remove_code_node_port(&mut this.flow, &nid_del, is_out, &pname);
                                this.mark_dirty();
                                this.reproject_canvas(false, cx);
                                this.load_code_node_into_editor(&nid_del, window, cx);
                                cx.notify();
                            }))
                            .child("×"),
                    )
            };
            let in_pills: Vec<_> = ports
                .inputs
                .iter()
                .enumerate()
                .map(|(i, p)| make_port_pill(p, false, i))
                .collect();
            let out_pills: Vec<_> = ports
                .outputs
                .iter()
                .enumerate()
                .map(|(i, p)| make_port_pill(p, true, i))
                .collect();

            div()
                .id("code-ports-drawer")
                .occlude()
                .max_h(px(190.0))
                .overflow_y_scroll()
                .on_scroll(|_, _, cx| {
                    cx.stop_propagation();
                })
                .flex_shrink_0()
                .px(px(12.0))
                .py(px(8.0))
                .bg(rgba(bg_inset()))
                .border_b_1()
                .border_color(rgba(border_subtle()))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .flex_1()
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(text_muted()))
                                        .child("SCRIPT NAME"),
                                )
                                .child(div().w(px(220.0)).child(Input::new(&self.node_label_input))),
                        )
                        .child(
                            div()
                                .id("cd-btn-sync-ports")
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(rgba(bg_panel()))
                                .border_1()
                                .border_color(rgba(border_control()))
                                .hover(|s| s.bg(rgba(bg_surface_hover())))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .text_color(rgba(text_primary()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(n) = this.flow.find_node_mut(&nid_sync) {
                                        let (ic, oc) = sync_code_node_ports_from_source(n);
                                        this.mark_dirty();
                                        this.reproject_canvas(false, cx);
                                        this.load_code_node_into_editor(&nid_sync, window, cx);
                                        this.status = format!(
                                            "Synced ports from code ({ic} in, {oc} out)"
                                        );
                                        cx.notify();
                                    }
                                }))
                                .child("Sync from Code"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(text_muted()))
                                .child("IN:"),
                        )
                        .children(in_pills)
                        .child(
                            div()
                                .pl(px(8.0))
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(text_muted()))
                                .child("OUT:"),
                        )
                        .children(out_pills),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().w(px(180.0)).child(Input::new(&self.new_port_name_input)))
                        .child(
                            div()
                                .id("cd-btn-add-in")
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(rgba(bg_panel()))
                                .border_1()
                                .border_color(rgba(border_control()))
                                .hover(|s| s.bg(rgba(bg_surface_hover())))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .text_color(rgba(text_primary()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let raw = this
                                        .new_port_name_input
                                        .read(cx)
                                        .value()
                                        .trim()
                                        .to_owned();
                                    let name = if raw.is_empty() {
                                        format!("in_{}", in_count + 1)
                                    } else {
                                        raw
                                    };
                                    if let Some(n) = this.flow.find_node_mut(&nid_add_in) {
                                        set_code_node_port(
                                            n,
                                            false,
                                            &name,
                                            flow_type_from_port_tag("unknown"),
                                        );
                                        this.new_port_name_input
                                            .update(cx, |inp, cx| inp.set_value(String::new(), window, cx));
                                        this.mark_dirty();
                                        this.reproject_canvas(false, cx);
                                        this.load_code_node_into_editor(&nid_add_in, window, cx);
                                        cx.notify();
                                    }
                                }))
                                .child("+ In"),
                        )
                        .child(
                            div()
                                .id("cd-btn-add-out")
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(rgba(bg_panel()))
                                .border_1()
                                .border_color(rgba(border_control()))
                                .hover(|s| s.bg(rgba(bg_surface_hover())))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .text_color(rgba(text_primary()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let raw = this
                                        .new_port_name_input
                                        .read(cx)
                                        .value()
                                        .trim()
                                        .to_owned();
                                    let name = if raw.is_empty() {
                                        format!("out_{}", out_count + 1)
                                    } else {
                                        raw
                                    };
                                    if let Some(n) = this.flow.find_node_mut(&nid_add_out) {
                                        set_code_node_port(
                                            n,
                                            true,
                                            &name,
                                            flow_type_from_port_tag("unknown"),
                                        );
                                        this.new_port_name_input
                                            .update(cx, |inp, cx| inp.set_value(String::new(), window, cx));
                                        this.mark_dirty();
                                        this.reproject_canvas(false, cx);
                                        this.load_code_node_into_editor(&nid_add_out, window, cx);
                                        cx.notify();
                                    }
                                }))
                                .child("+ Out"),
                        ),
                )
        });

        // Runtime / parse error strip pinned inside the Code panel when the script failed
        let error_strip = runtime_err.map(|(run_gen, msg, err_loc)| {
            div()
                .px(px(12.0))
                .py(px(6.0))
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
                        .id("code-err-msg-jump")
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .min_w_0()
                        .flex_1()
                        .when(err_loc.is_some(), |el| el.cursor_pointer())
                        .when_some(err_loc, |el, (ln, col)| {
                            el.on_click(cx.listener(move |this, _, window, cx| {
                                this.jump_to_code_location(ln, col, window, cx);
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
                                .text_size(px(11.5))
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
                        .children(err_loc.map(|(ln, col)| {
                            div()
                                .id("code-err-jump-line")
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
                                    this.jump_to_code_location(ln, col, window, cx);
                                }))
                                .child(format!("Ln {ln}:{col} ↗"))
                        }))
                        .child(
                            div()
                                .id("code-err-dismiss")
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgba(semantic_err_text()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dismissed_runtime_error_gen = Some(run_gen);
                                    cx.notify();
                                }))
                                .child("×"),
                        ),
                )
        });

        // Main flush code editor surface
        let studio_for_accept = cx.entity().downgrade();
        let studio_for_hover = cx.entity().downgrade();
        let studio_for_dismiss = cx.entity().downgrade();
        let completion_overlay = render_completion_popup(
            self.code_input.downgrade(),
            &self.completion_popup,
            Rc::new(move |ix, window, cx| {
                if let Some(studio) = studio_for_accept.upgrade() {
                    studio.update(cx, |this, cx| this.accept_completion_at(ix, window, cx));
                }
            }),
            Rc::new(move |ix, _window, cx| {
                if let Some(studio) = studio_for_hover.upgrade() {
                    studio.update(cx, |this, cx| {
                        if this.completion_popup.selected_index != ix {
                            this.completion_popup.select_index(ix);
                            cx.notify();
                        }
                    });
                }
            }),
            Rc::new(move |_window, cx| {
                if let Some(studio) = studio_for_dismiss.upgrade() {
                    studio.update(cx, |this, cx| {
                        let cur = this.code_input.read(cx).cursor();
                        this.completion_popup.dismiss(Some(cur));
                        cx.notify();
                    });
                }
            }),
        );

        let live_inline_inputs = Arc::new(self.build_live_inline_inputs_map(cx));
        let mut line_err_map: HashMap<usize, InlineLineError> = HashMap::new();
        for e in &self.editor_diag_summary.line_errors {
            line_err_map.entry(e.line_0).or_insert_with(|| InlineLineError {
                col_1: e.col_1,
                message: e.message.clone(),
            });
        }
        let line_errors = Arc::new(line_err_map);
        let studio_for_inline_click = cx.entity().downgrade();
        let studio_for_inline_hover = cx.entity().downgrade();
        let studio_for_inline_input = cx.entity().downgrade();
        let studio_for_inline_jump = cx.entity().downgrade();
        let inline_overlay = render_inline_value_overlay(
            self.code_input.downgrade(),
            self.inline_values.occurrences.clone(),
            live_inline_inputs.clone(),
            line_errors,
            self.hovered_inline_range.clone(),
            Rc::new(move |occ, anchor, window, cx| {
                if let Some(studio) = studio_for_inline_click.upgrade() {
                    studio.update(cx, |this, cx| {
                        this.open_inline_value_picker(occ, anchor, window, cx);
                    });
                }
            }),
            Rc::new(move |range, _window, cx| {
                if let Some(studio) = studio_for_inline_hover.upgrade() {
                    studio.update(cx, |this, cx| {
                        if this.hovered_inline_range != range {
                            this.hovered_inline_range = range;
                            cx.notify();
                        }
                    });
                }
            }),
            Rc::new(move |action, window, cx| {
                if let Some(studio) = studio_for_inline_input.upgrade() {
                    studio.update(cx, |this, cx| {
                        this.handle_inline_input_action(action, window, cx);
                    });
                }
            }),
            Rc::new(move |ln, col, window, cx| {
                if let Some(studio) = studio_for_inline_jump.upgrade() {
                    studio.update(cx, |this, cx| {
                        this.jump_to_code_location(ln, col, window, cx);
                    });
                }
            }),
        );

        let studio_for_pick_blk = cx.entity().downgrade();
        let studio_for_pick_col = cx.entity().downgrade();
        let studio_for_pick_inp = cx.entity().downgrade();
        let studio_for_pick_dismiss = cx.entity().downgrade();
        let inline_picker_overlay = self.inline_picker.as_ref().map(|picker| {
            render_inline_value_picker(
                picker,
                &self.inline_picker_input,
                &self.inline_values.unique_script_blocks,
                live_inline_inputs.as_ref(),
                Rc::new(move |bid, window, cx| {
                    if let Some(studio) = studio_for_pick_blk.upgrade() {
                        studio.update(cx, |this, cx| {
                            this.apply_inline_block_pick(bid, window, cx);
                        });
                    }
                }),
                Rc::new(move |col, window, cx| {
                    if let Some(studio) = studio_for_pick_col.upgrade() {
                        studio.update(cx, |this, cx| {
                            this.apply_inline_color_pick(col, window, cx);
                        });
                    }
                }),
                Rc::new(move |action, window, cx| {
                    if let Some(studio) = studio_for_pick_inp.upgrade() {
                        studio.update(cx, |this, cx| {
                            this.handle_inline_input_action(action, window, cx);
                        });
                    }
                }),
                Rc::new(move |window, cx| {
                    if let Some(studio) = studio_for_pick_dismiss.upgrade() {
                        studio.update(cx, |this, cx| {
                            this.inline_picker = None;
                            this.hovered_inline_range = None;
                            this.code_input.update(cx, |ed, cx| ed.focus(window, cx));
                            cx.notify();
                        });
                    }
                }),
            )
        });

        let studio_for_palette = cx.entity().downgrade();
        let palette_composer_overlay = self.palette_composer.as_ref().map(|comp| {
            render_palette_composer(
                comp,
                &self.palette_composer_input,
                Rc::new(move |action, window, cx| {
                    if let Some(studio) = studio_for_palette.upgrade() {
                        studio.update(cx, |this, cx| {
                            this.handle_palette_composer_action(action, window, cx);
                        });
                    }
                }),
            )
        });

        let studio_for_container = cx.entity().downgrade();
        let container_composer_overlay = self.container_composer.as_ref().map(|comp| {
            render_container_composer(
                comp,
                &self.container_composer_input,
                Rc::new(move |action, window, cx| {
                    if let Some(studio) = studio_for_container.upgrade() {
                        studio.update(cx, |this, cx| {
                            this.handle_container_composer_action(action, window, cx);
                        });
                    }
                }),
            )
        });

        let editor_surface = div()
            .flex_1()
            .min_h(px(120.0))
            .w_full()
            .bg(rgba(bg_panel()))
            .on_key_down(cx.listener(
                |this, event: &gpui::KeyDownEvent, window, cx| {
                    let mods = &event.keystroke.modifiers;
                    let cmd = mods.platform || mods.control;
                    let key = event.keystroke.key.as_str();
                    if mods.alt && !cmd {
                        if mods.shift && key == "up" {
                            cx.stop_propagation();
                            this.duplicate_active_code_lines_up(window, cx);
                            return;
                        }
                        if mods.shift && key == "down" {
                            cx.stop_propagation();
                            this.duplicate_active_code_lines(window, cx);
                            return;
                        }
                        if !mods.shift && key == "up" {
                            cx.stop_propagation();
                            this.move_active_code_lines(-1, window, cx);
                            return;
                        }
                        if !mods.shift && key == "down" {
                            cx.stop_propagation();
                            this.move_active_code_lines(1, window, cx);
                            return;
                        }
                        if !mods.shift && key.eq_ignore_ascii_case("z") {
                            cx.stop_propagation();
                            this.editor_soft_wrap = !this.editor_soft_wrap;
                            let next = this.editor_soft_wrap;
                            this.code_input
                                .update(cx, |ed, cx| ed.set_soft_wrap(next, window, cx));
                            cx.notify();
                            return;
                        }
                    }
                    if !cmd {
                        return;
                    }
                    if key == "/" {
                        cx.stop_propagation();
                        this.toggle_active_code_comments(window, cx);
                    } else if mods.shift && key.eq_ignore_ascii_case("f") {
                        cx.stop_propagation();
                        this.format_active_code_editor(window, cx);
                    } else if mods.shift && key.eq_ignore_ascii_case("d") {
                        cx.stop_propagation();
                        this.duplicate_active_code_lines(window, cx);
                    } else if !mods.shift && !mods.alt && key.eq_ignore_ascii_case("g") {
                        cx.stop_propagation();
                        this.open_goto_line(window, cx);
                    } else if key == "=" || key == "+" {
                        cx.stop_propagation();
                        this.adjust_editor_font_size(this.editor_font_size + 1.0, cx);
                    } else if key == "-" {
                        cx.stop_propagation();
                        this.adjust_editor_font_size(this.editor_font_size - 1.0, cx);
                    } else if key == "0" && !mods.shift {
                        cx.stop_propagation();
                        this.adjust_editor_font_size(13.0, cx);
                    }
                },
            ))
            .child(
                Editor::new(&self.code_input)
                    .appearance(false)
                    .bordered(false)
                    .text_size(px(font_sz))
                    .h_full(),
            )
            .children(inline_overlay)
            .children(completion_overlay)
            .children(inline_picker_overlay)
            .children(palette_composer_overlay)
            .children(container_composer_overlay);

        // Rich IDE footer
        let footer = div()
            .h(px(26.0))
            .px(px(12.0))
            .flex_shrink_0()
            .bg(rgba(bg_app()))
            .border_t_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.0))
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
                    } else {
                        sig_hint.unwrap_or_else(|| {
                            "⌘↵ Run · ⌘C/X Line · ⌘L Select Line · ⌘D Next · Alt+↑↓ Move · ⌘/ Comment · Shift+⌘F Format"
                                .to_owned()
                        })
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(11.0))
                    .font_family(FONT_MONO)
                    .text_color(rgba(text_muted()))
                    .child(format!("{line_count} ln"))
                    .children((sel_len > 0).then(|| div().child(format!("{sel_len} sel"))))
                    .child(
                        div()
                            .id("code-footer-pos")
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .cursor_pointer()
                            .hover(|s| {
                                s.bg(rgba(bg_surface_hover()))
                                    .text_color(rgba(text_primary()))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_goto_line(window, cx);
                            }))
                            .child(format!(
                                "Ln {}, Col {}",
                                cursor_pos.line + 1,
                                cursor_pos.character + 1
                            )),
                    ),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgba(bg_panel()))
            .overflow_hidden()
            .child(header_bar)
            .children(preset_banner)
            .children(goto_bar)
            .child(sub_strip)
            .children(ports_drawer)
            .child(editor_surface)
            .children(error_strip)
            .child(footer)
            .into_any_element()
    }

    pub(crate) fn render_inspector_panel(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let selected: Vec<NodeId> = self
            .canvas
            .read(cx)
            .graph
            .selection
            .nodes
            .iter()
            .cloned()
            .collect();

        if selected.is_empty() {
            let desc = self
                .flow
                .description()
                .unwrap_or("Click any node, section, or output below (or on the canvas) to focus and edit it.")
                .to_owned();

            let build_focus_chip = |id_prefix: &'static str,
                                    node_id: String,
                                    label: String,
                                    accent: u32,
                                    sub: String| {
                let target_id = node_id.clone();
                div()
                    .id(SharedString::from(format!("ov-{id_prefix}-{node_id}")))
                    .h(px(32.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(bg_surface())))
                    .active(|s| s.opacity(0.85))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(12.0))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_field_in_inspector(&target_id, window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(rgba(accent)),
                            )
                            .child(
                                div()
                                    .text_color(rgba(text_primary()))
                                    .truncate()
                                    .child(label),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(rgba(text_muted()))
                            .child(sub),
                    )
            };

            let interleave_dashed = |rows: Vec<gpui::Stateful<gpui::Div>>| -> Vec<gpui::AnyElement> {
                let mut out = Vec::with_capacity(rows.len() * 2);
                for (i, row) in rows.into_iter().enumerate() {
                    if i > 0 {
                        out.push(dashed_rule(border_subtle()));
                    }
                    out.push(row.into_any_element());
                }
                out
            };

            let input_chips: Vec<_> = self
                .flow
                .nodes
                .iter()
                .filter(|n| n.is_field_node())
                .map(|n| {
                    let sub = n
                        .field()
                        .map(|f| f.field_type.display_name())
                        .unwrap_or_else(|| "input".to_owned());
                    build_focus_chip("in", n.id.clone(), n.label(), PIGMENT_NUMBER, sub)
                })
                .collect();
            let input_count = input_chips.len();

            let code_chips: Vec<_> = self
                .flow
                .nodes
                .iter()
                .filter(|n| n.node_type == "code")
                .map(|n| {
                    let p = extract_node_ports(n);
                    build_focus_chip(
                        "code",
                        n.id.clone(),
                        n.label(),
                        PIGMENT_SCHEMATIC,
                        format!("{}→{}", p.inputs.len(), p.outputs.len()),
                    )
                })
                .collect();
            let code_count = code_chips.len();

            let output_chips: Vec<_> = self
                .flow
                .nodes
                .iter()
                .filter(|n| matches!(n.node_type.as_str(), "output" | "preview" | "export"))
                .map(|n| {
                    let sub = self
                        .last_run
                        .as_ref()
                        .and_then(|r| r.node_viewers.get(&n.id))
                        .map(|v| v.kind_label().to_owned())
                        .unwrap_or_else(|| n.node_type.clone());
                    build_focus_chip("out", n.id.clone(), n.label(), PIGMENT_STRING, sub)
                })
                .collect();
            let output_count = output_chips.len();

            let section_heading = |title: &'static str, count: usize| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pb(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(text_muted()))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgba(text_muted()))
                            .child(format!("{count}")),
                    )
            };

            return div()
                .id("inspector-overview-scroll")
                .flex_1()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(text_primary()))
                                .child(self.flow.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgba(text_secondary()))
                                .child(desc),
                        ),
                )
                .children((input_count > 0).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(dashed_rule(border_subtle()))
                        .child(div().pt(px(8.0)).child(section_heading("INPUTS", input_count)))
                        .children(interleave_dashed(input_chips))
                }))
                .children((code_count > 0).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(dashed_rule(border_subtle()))
                        .child(div().pt(px(8.0)).child(section_heading("SCRIPTS", code_count)))
                        .children(interleave_dashed(code_chips))
                }))
                .children((output_count > 0).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(dashed_rule(border_subtle()))
                        .child(div().pt(px(8.0)).child(section_heading("OUTPUTS", output_count)))
                        .children(interleave_dashed(output_chips))
                }))
                .into_any_element();
        }

        if selected.len() > 1 {
            return div()
                .flex_1()
                .p_3()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(text_primary()))
                        .child(format!("{} nodes selected", selected.len())),
                )
                .child(
                    div()
                        .id("inspector-merge-btn")
                        .px_3()
                        .py_2()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgba(accent_invert_bg()))
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(accent_invert_text()))
                        .on_click(cx.listener(|this, _, _, cx| this.merge_selected_nodes(cx)))
                        .child("Merge Selected Fields into Section Card"),
                )
                .into_any_element();
        }

        let sel_id = selected[0].as_str().to_owned();

        // Derived Section card inspector
        if self.projection.section_members.contains_key(&sel_id) {
            let iface = self.flow.normalized_interface();
            let eff_vals = self.flow.effective_input_values();
            let found = iface
                .inputs
                .iter()
                .map(|i| (true, i))
                .chain(iface.outputs.iter().map(|i| (false, i)))
                .find_map(|(is_in, item)| match item {
                    InterfaceItem::Section { section } if section.id == sel_id => {
                        Some((is_in, section.clone()))
                    }
                    _ => None,
                });
            if let Some((is_input_sec, sec)) = found {
                let emit_on = sec.emit_object == Some(true);
                let bundle_on = sec.bundle.as_deref() == Some("zip");
                let sec_id_toggle = sec.id.clone();
                let sec_id_unmerge = sec.id.clone();
                let sec_id_bundle = sec.id.clone();

                let member_widgets: Vec<_> = sec
                    .items
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, r)| {
                        let node = self.flow.find_node(&r.field)?;
                        let sid_up = sec.id.clone();
                        let sid_dn = sec.id.clone();
                        if let Some(field) = node.field() {
                            if !is_field_visible(&field, &eff_vals) {
                                return None;
                            }
                            let is_editing_member =
                                self.editing_value_node.as_deref() == Some(node.id.as_str());
                            let nid_edit = node.id.clone();
                            Some(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(self.render_typed_field_widget(
                                        &node.id,
                                        &field,
                                        node.effective_value(),
                                        node.is_overridden(),
                                        node.input_file_path(),
                                        "sec-insp",
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "secm-edit-{}-{idx}",
                                                        sec.id
                                                    )))
                                                    .px_2()
                                                    .py_0p5()
                                                    .rounded(px(3.0))
                                                    .cursor_pointer()
                                                    .bg(if is_editing_member {
                                                        rgba(bg_surface_active())
                                                    } else {
                                                        rgba(bg_surface())
                                                    })
                                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                                    .border_1()
                                                    .border_color(if is_editing_member {
                                                        rgba(border_active())
                                                    } else {
                                                        rgba(border_control())
                                                    })
                                                    .text_xs()
                                                    .text_color(if is_editing_member {
                                                        rgba(text_primary())
                                                    } else {
                                                        rgba(text_secondary())
                                                    })
                                                    .on_click(cx.listener(move |this, _, window, cx| {
                                                        if this.editing_value_node.as_deref()
                                                            == Some(nid_edit.as_str())
                                                        {
                                                            this.editing_value_node = None;
                                                        } else {
                                                            this.load_field_authoring_inputs(
                                                                &nid_edit, window, cx,
                                                            );
                                                        }
                                                        cx.notify();
                                                    }))
                                                    .child(if is_editing_member {
                                                        "Range & Settings ↓"
                                                    } else {
                                                        "Range & Settings ›"
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "secm-up-{}-{idx}",
                                                                sec.id
                                                            )))
                                                            .px_1p5()
                                                            .rounded(px(3.0))
                                                            .cursor_pointer()
                                                            .bg(rgba(bg_surface()))
                                                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                                                            .border_1()
                                                            .border_color(rgba(border_control()))
                                                            .text_xs()
                                                            .text_color(rgba(text_secondary()))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    if reorder_section_member(
                                                                        &mut this.flow,
                                                                        &sid_up,
                                                                        idx,
                                                                        -1,
                                                                    ) {
                                                                        this.reproject_canvas(
                                                                            false, cx,
                                                                        );
                                                                    }
                                                                },
                                                            ))
                                                            .child("↑"),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "secm-dn-{}-{idx}",
                                                                sec.id
                                                            )))
                                                            .px_1p5()
                                                            .rounded(px(3.0))
                                                            .cursor_pointer()
                                                            .bg(rgba(bg_surface()))
                                                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                                                            .border_1()
                                                            .border_color(rgba(border_control()))
                                                            .text_xs()
                                                            .text_color(rgba(text_secondary()))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    if reorder_section_member(
                                                                        &mut this.flow,
                                                                        &sid_dn,
                                                                        idx,
                                                                        1,
                                                                    ) {
                                                                        this.reproject_canvas(
                                                                            false, cx,
                                                                        );
                                                                    }
                                                                },
                                                            ))
                                                            .child("↓"),
                                                    ),
                                            ),
                                    )
                                    .children(is_editing_member.then(|| {
                                        self.render_field_authoring_card(&node.id, &field, cx)
                                    })),
                            )
                        } else {
                            Some(
                                div()
                                    .p_2()
                                    .rounded(px(6.0))
                                    .bg(rgba(bg_inset()))
                                    .border_1()
                                    .border_color(rgba(border_subtle()))
                                    .text_xs()
                                    .text_color(rgba(text_primary()))
                                    .child(node.label()),
                            )
                        }
                    })
                    .collect();

                return div()
                    .id("sec-inspector-scroll")
                    .flex_1()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(text_secondary()))
                                    .child(format!("SECTION ({})", sec.id)),
                            ),
                    )
                    .child(Input::new(&self.section_label_input))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(is_input_sec.then(|| {
                                div()
                                    .id("sec-toggle-emit")
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .bg(if emit_on {
                                        rgba(bg_surface_active())
                                    } else {
                                        rgba(bg_surface())
                                    })
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .border_color(if emit_on {
                                        rgba(border_active())
                                    } else {
                                        rgba(border_control())
                                    })
                                    .text_xs()
                                    .text_color(if emit_on {
                                        rgba(text_primary())
                                    } else {
                                        rgba(text_secondary())
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_section_emit_object(&sec_id_toggle, cx);
                                    }))
                                    .child(if emit_on {
                                        "emitObject: ON ({ })"
                                    } else {
                                        "Enable emitObject"
                                    })
                            }))
                            .children((!is_input_sec).then(|| {
                                div()
                                    .id("sec-toggle-bundle")
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .bg(if bundle_on {
                                        rgba(bg_surface_active())
                                    } else {
                                        rgba(bg_surface())
                                    })
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .border_color(if bundle_on {
                                        rgba(border_active())
                                    } else {
                                        rgba(border_control())
                                    })
                                    .text_xs()
                                    .text_color(if bundle_on {
                                        rgba(text_primary())
                                    } else {
                                        rgba(text_secondary())
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(st) = toggle_output_section_bundle(
                                            &mut this.flow,
                                            &sec_id_bundle,
                                        ) {
                                            this.status = format!(
                                                "Output bundle zip: {}",
                                                if st { "ON" } else { "OFF" }
                                            );
                                            this.reproject_canvas(false, cx);
                                            cx.notify();
                                        }
                                    }))
                                    .child(if bundle_on {
                                        "bundle: zip (ON)"
                                    } else {
                                        "Enable zip bundle"
                                    })
                            }))
                            .child(
                                div()
                                    .id("sec-unmerge-btn")
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(rgba(semantic_err_bg()))
                                    .border_1()
                                    .border_color(rgba(semantic_err_border()))
                                    .text_xs()
                                    .text_color(rgba(semantic_err_text()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.unmerge_section_by_id(&sec_id_unmerge, cx);
                                    }))
                                    .child("Unmerge"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(member_widgets),
                    )
                    .into_any_element();
            }
        }

        // Standard Flow node inspector
        let Some(node) = self.flow.find_node(&sel_id).cloned() else {
            return div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(rgba(text_muted()))
                .child(format!("Graph node: {sel_id} (reroute / helper)"))
                .into_any_element();
        };

        let ports = extract_node_ports(&node);
        let port_summary = format!(
            "In: {}  •  Out: {}",
            if ports.inputs.is_empty() {
                "none".to_owned()
            } else {
                ports
                    .inputs
                    .iter()
                    .map(|p| format!("{}:{}", p.id, p.flow_type.display_name()))
                    .collect::<Vec<_>>()
                    .join(", ")
            },
            if ports.outputs.is_empty() {
                "none".to_owned()
            } else {
                ports
                    .outputs
                    .iter()
                    .map(|p| format!("{}:{}", p.id, p.flow_type.display_name()))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        );

        let is_code_node = node.node_type == "code";
        let mut panel = div()
            .id("inspector-scroll-panel")
            .w_full()
            .min_w(px(0.0))
            .flex_1()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(if node.is_field_node() {
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(text_primary()))
                            .truncate()
                            .child(node.label())
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .child(Input::new(&self.node_label_input))
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(3.0))
                            .bg(rgba(bg_surface()))
                            .border_1()
                            .border_color(rgba(border_control()))
                            .text_xs()
                            .text_color(rgba(text_secondary()))
                            .child(
                                node.preset_category()
                                    .unwrap_or(&node.node_type)
                                    .to_owned(),
                            ),
                    ),
            )
            .when(!is_code_node, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(rgba(text_muted()))
                        .child(port_summary.clone()),
                )
            });

        if is_code_node {
            let is_preset = node.is_preset_node();
            let nid_open = sel_id.clone();
            let line_count = node.code().map(|c| c.lines().count()).unwrap_or(0);
            panel = panel.child(
                div()
                    .id("inspect-btn-open-code")
                    .h(px(34.0))
                    .flex_shrink_0()
                    .px(px(12.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(rgba(accent_invert_bg()))
                    .hover(|s| s.opacity(0.9))
                    .active(|s| s.opacity(0.85))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(accent_invert_text()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.enter_code_focus(nid_open.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(icon(StudioIcon::Code, 13.5, accent_invert_text()))
                            .child(if is_preset {
                                "Edit Source in Code"
                            } else {
                                "Open in Code Editor"
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_family(FONT_MONO)
                            .opacity(0.8)
                            .child(format!("{line_count} ln  ↵")),
                    ),
            );

            if let Some(params_card) = self.render_code_node_parameters(&node, &ports, cx) {
                panel = panel.child(params_card);
            }

            {
            let ports_open = self.ports_editor_open;
            let in_count = ports.inputs.len();
            let out_count = ports.outputs.len();
            let nid_sync = sel_id.clone();
            let editing_port_type = self.editing_port_type.clone();

            let build_port_chips = |list: &[crate::flow_doc::NodePortDef], is_output: bool| -> Vec<gpui::AnyElement> {
                list.iter()
                    .enumerate()
                    .map(|(idx, p)| {
                        let nid_del = sel_id.clone();
                        let pname_pick = p.id.clone();
                        let pname_d = p.id.clone();
                        let type_label = p.flow_type.display_name();
                        let type_color = p.flow_type.color_rgba();
                        let dir_tag = if is_output { "out" } else { "in" };
                        let is_picking = editing_port_type
                            .as_ref()
                            .is_some_and(|(o, n)| *o == is_output && n == &p.id);
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.0))
                            .bg(rgba(bg_surface()))
                            .border_1()
                            .border_color(if is_picking {
                                rgba(border_active())
                            } else {
                                rgba(border_control())
                            })
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(rgba(type_color)),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_primary()))
                                    .child(p.id.clone()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("port-type-{dir_tag}-{idx}-{}", p.id)))
                                    .px_1p5()
                                    .rounded(px(3.0))
                                    .cursor_pointer()
                                    .bg(if is_picking {
                                        rgba(bg_surface_active())
                                    } else {
                                        rgba(bg_inset())
                                    })
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .font_family(FONT_MONO)
                                    .text_color(if is_picking {
                                        rgba(text_primary())
                                    } else {
                                        rgba(text_secondary())
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let target = (is_output, pname_pick.clone());
                                        if this.editing_port_type.as_ref() == Some(&target) {
                                            this.editing_port_type = None;
                                        } else {
                                            this.editing_port_type = Some(target);
                                        }
                                        cx.notify();
                                    }))
                                    .child(type_label),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("port-del-{dir_tag}-{idx}-{}", p.id)))
                                    .cursor_pointer()
                                    .text_color(rgba(text_muted()))
                                    .hover(|s| s.text_color(rgba(semantic_err())))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if this
                                            .editing_port_type
                                            .as_ref()
                                            .is_some_and(|(o, n)| *o == is_output && n == &pname_d)
                                        {
                                            this.editing_port_type = None;
                                        }
                                        remove_code_node_port(&mut this.flow, &nid_del, is_output, &pname_d);
                                        this.mark_dirty();
                                        this.reproject_canvas(false, cx);
                                        this.sync_inspector_from_selection(window, cx);
                                    }))
                                    .child("×"),
                            )
                            .into_any_element()
                    })
                    .collect()
            };

            let build_type_picker = |is_output: bool, list: &[crate::flow_doc::NodePortDef]| -> Option<gpui::AnyElement> {
                let (_, active_name) = editing_port_type.as_ref().filter(|(o, _)| *o == is_output)?;
                let cur_port = list.iter().find(|p| &p.id == active_name)?;
                let cur_tag = port_tag_for_flow_type(&cur_port.flow_type);
                let dir_tag = if is_output { "out" } else { "in" };
                let pills: Vec<_> = PORT_TYPE_OPTIONS
                    .iter()
                    .map(|(tag, label)| {
                        let nid_set = sel_id.clone();
                        let pname_set = active_name.clone();
                        let tag_s = *tag;
                        let selected = cur_tag == *tag;
                        let dot_color = flow_type_from_port_tag(tag_s).color_rgba();
                        div()
                            .id(SharedString::from(format!("port-pick-{dir_tag}-{tag_s}")))
                            .px_1p5()
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if selected {
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_surface())
                            })
                            .border_color(if selected {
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
                            .gap_1()
                            .text_xs()
                            .font_family(FONT_MONO)
                            .text_color(if selected {
                                rgba(text_primary())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(n) = this.flow.find_node_mut(&nid_set) {
                                    set_code_node_port(
                                        n,
                                        is_output,
                                        &pname_set,
                                        flow_type_from_port_tag(tag_s),
                                    );
                                    this.editing_port_type = None;
                                    this.mark_dirty();
                                    this.reproject_canvas(false, cx);
                                    this.sync_inspector_from_selection(window, cx);
                                }
                            }))
                            .child(
                                div()
                                    .w(px(5.0))
                                    .h(px(5.0))
                                    .rounded_full()
                                    .bg(rgba(dot_color)),
                            )
                            .child(*label)
                    })
                    .collect();
                Some(
                    div()
                        .p_1p5()
                        .rounded(px(5.0))
                        .bg(rgba(bg_app()))
                        .border_1()
                        .border_color(rgba(border_control()))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgba(text_muted()))
                                .child(format!("Type for `{active_name}`:")),
                        )
                        .child(div().flex().flex_wrap().gap_1().children(pills))
                        .into_any_element(),
                )
            };

            let in_chips = build_port_chips(&ports.inputs, false);
            let out_chips = build_port_chips(&ports.outputs, true);
            let in_picker = build_type_picker(false, &ports.inputs);
            let out_picker = build_type_picker(true, &ports.outputs);
            let nid_add_in = sel_id.clone();
            let nid_add_out = sel_id.clone();

            panel = panel.child(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .p_2()
                    .rounded(px(6.0))
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .id("code-toggle-ports")
                                    .min_w(px(0.0))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .text_color(rgba(text_primary()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ports_editor_open = !this.ports_editor_open;
                                        if !this.ports_editor_open {
                                            this.editing_port_type = None;
                                        }
                                        cx.notify();
                                    }))
                                    .child(if ports_open { "↓" } else { "›" })
                                    .child(format!("Ports ({in_count} in • {out_count} out)")),
                            )
                            .child(
                                div()
                                    .id("code-sync-ports")
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(rgba(bg_surface()))
                                    .hover(|s| {
                                        s.bg(rgba(bg_surface_hover()))
                                            .border_color(rgba(border_strong()))
                                    })
                                    .active(|s| s.opacity(0.8))
                                    .border_1()
                                    .border_color(rgba(border_control()))
                                    .text_xs()
                                    .text_color(rgba(text_secondary()))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(n) = this.flow.find_node_mut(&nid_sync) {
                                            let (si, so) = sync_code_node_ports_from_source(n);
                                            this.editing_port_type = None;
                                            this.status = if si == 0 && so == 0 {
                                                "Ports & types already match code".to_owned()
                                            } else {
                                                format!(
                                                    "Synced ports & types from code ({si} in, {so} out)"
                                                )
                                            };
                                            this.mark_dirty();
                                            this.reproject_canvas(false, cx);
                                            this.sync_inspector_from_selection(window, cx);
                                            cx.notify();
                                        }
                                    }))
                                    .child("Sync from Code"),
                            ),
                    )
                    .when(!ports_open, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(rgba(text_muted()))
                                .truncate()
                                .child(port_summary.clone()),
                        )
                    })
                    .when(ports_open, |el| {
                        el.child(
                            div()
                                .w_full()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgba(text_muted()))
                                        .child("Inputs (click type to pick):"),
                                )
                                .child(if in_chips.is_empty() {
                                    div()
                                        .text_xs()
                                        .text_color(rgba(text_disabled()))
                                        .child("No inputs")
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(in_chips)
                                        .into_any_element()
                                })
                                .children(in_picker),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgba(text_muted()))
                                        .child("Outputs (click type to pick):"),
                                )
                                .child(if out_chips.is_empty() {
                                    div()
                                        .text_xs()
                                        .text_color(rgba(text_disabled()))
                                        .child("No outputs")
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .children(out_chips)
                                        .into_any_element()
                                })
                                .children(out_picker),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w(px(0.0))
                                .pt_1()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .child(Input::new(&self.new_port_name_input)),
                                )
                                .child(
                                    div()
                                        .id("code-add-in-port")
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .px_2()
                                        .py_1()
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .bg(rgba(bg_surface()))
                                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                                        .border_1()
                                        .border_color(rgba(border_control()))
                                        .text_xs()
                                        .text_color(rgba(text_primary()))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let raw = this
                                                .new_port_name_input
                                                .read(cx)
                                                .value()
                                                .trim()
                                                .to_owned();
                                            let name = if raw.is_empty() {
                                                format!("in_{}", in_count + 1)
                                            } else {
                                                raw
                                            };
                                            if let Some(n) = this.flow.find_node_mut(&nid_add_in) {
                                                set_code_node_port(
                                                    n,
                                                    false,
                                                    &name,
                                                    flow_type_from_port_tag("number"),
                                                );
                                                this.new_port_name_input.update(cx, |inp, cx| {
                                                    inp.set_value(String::new(), window, cx);
                                                });
                                                this.mark_dirty();
                                                this.reproject_canvas(false, cx);
                                                this.sync_inspector_from_selection(window, cx);
                                                this.editing_port_type = Some((false, name));
                                                cx.notify();
                                            }
                                        }))
                                        .child("+ In"),
                                )
                                .child(
                                    div()
                                        .id("code-add-out-port")
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .px_2()
                                        .py_1()
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .bg(rgba(bg_surface()))
                                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                                        .border_1()
                                        .border_color(rgba(border_control()))
                                        .text_xs()
                                        .text_color(rgba(text_primary()))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let raw = this
                                                .new_port_name_input
                                                .read(cx)
                                                .value()
                                                .trim()
                                                .to_owned();
                                            let name = if raw.is_empty() {
                                                format!("out_{}", out_count + 1)
                                            } else {
                                                raw
                                            };
                                            if let Some(n) = this.flow.find_node_mut(&nid_add_out) {
                                                set_code_node_port(
                                                    n,
                                                    true,
                                                    &name,
                                                    flow_type_from_port_tag("unknown"),
                                                );
                                                this.new_port_name_input.update(cx, |inp, cx| {
                                                    inp.set_value(String::new(), window, cx);
                                                });
                                                this.mark_dirty();
                                                this.reproject_canvas(false, cx);
                                                this.sync_inspector_from_selection(window, cx);
                                                this.editing_port_type = Some((true, name));
                                                cx.notify();
                                            }
                                        }))
                                        .child("+ Out"),
                                ),
                        )
                    }),
            );
            }
        } else if matches!(node.node_type.as_str(), "output" | "preview" | "export") {
            if node.node_type != "export" {
                let cur_tag = ports
                    .inputs
                    .first()
                    .map(|p| port_tag_for_flow_type(&p.flow_type))
                    .unwrap_or("unknown");
                let out_type_pills: Vec<_> = [
                    ("schematic", "Schematic"),
                    ("image", "Image"),
                    ("number", "Number"),
                    ("string", "Text"),
                    ("object", "JSON"),
                    ("unknown", "Any"),
                ]
                .into_iter()
                .map(|(tag, lbl)| {
                    let nid_t = sel_id.clone();
                    let active = cur_tag == tag;
                    div()
                        .id(SharedString::from(format!("out-type-{tag}")))
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .border_1()
                        .bg(if active { rgba(bg_surface_active()) } else { rgba(bg_surface()) })
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .border_color(if active { rgba(border_active()) } else { rgba(border_control()) })
                        .text_xs()
                        .text_color(if active { rgba(text_primary()) } else { rgba(text_secondary()) })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(n) = this.flow.find_node_mut(&nid_t) {
                                set_node_data_type(n, tag);
                                this.mark_dirty();
                                this.reproject_canvas(false, cx);
                            }
                        }))
                        .child(lbl)
                })
                .collect();
                panel = panel.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .child(div().text_xs().text_color(rgba(text_muted())).child("Type:"))
                        .children(out_type_pills),
                );
            }
            let has_viewer = self
                .last_run
                .as_ref()
                .is_some_and(|r| r.node_viewers.contains_key(&sel_id));
            let run_also_visible = self.panel_visibility.is_visible(StudioPanelKind::Run);
            if has_viewer && !run_also_visible {
                panel = panel.child(div().flex_1().child(self.viewer_panel.clone()));
            } else if has_viewer {
                panel = panel.child(div().flex_1().child(self.inspect_viewer.clone()));
            } else {
                panel = panel.child(
                    div()
                        .p_3()
                        .rounded(px(6.0))
                        .bg(rgba(bg_inset()))
                        .border_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgba(text_muted()))
                                .child("Run the flow to preview this output live (3D schematic, image, heightmap, table, or JSON)."),
                        )
                        .child(
                            div()
                                .id("insp-output-run-btn")
                                .self_start()
                                .px_3()
                                .py_1()
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(rgba(semantic_run_bg()))
                                .hover(|s| s.bg(rgba(semantic_run_hover())))
                                .active(|s| s.opacity(0.85))
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(semantic_run_text()))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.run_current_flow(window, cx)
                                }))
                                .child(if self.is_running { "Running..." } else { "Run" }),
                        ),
                );
            }
        } else if node.is_field_node()
            && let Some(field) = node.field()
        {
            panel = panel
                .child(self.render_typed_field_widget(
                    &node.id,
                    &field,
                    node.effective_value(),
                    node.is_overridden(),
                    node.input_file_path(),
                    "insp",
                    cx,
                ))
                .child(self.render_field_authoring_card(&node.id, &field, cx));
        } else if matches!(node.node_type.as_str(), "bundle" | "unbundle") {
            let fields: Vec<String> = node
                .data
                .get("fields")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| {
                            v.as_str()
                                .or_else(|| v.get("name").and_then(|n| n.as_str()))
                                .map(|s| s.to_owned())
                        })
                        .collect()
                })
                .unwrap_or_default();
            let field_rows: Vec<_> = fields
                .iter()
                .enumerate()
                .map(|(i, fname)| {
                    let nid_del = sel_id.clone();
                    let fname_del = fname.clone();
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .bg(rgba(bg_surface()))
                        .border_1()
                        .border_color(rgba(border_control()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_color(rgba(text_primary()))
                                .child(fname.clone()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("bundle-del-{i}-{fname}")))
                                .cursor_pointer()
                                .text_color(rgba(text_muted()))
                                .hover(|s| s.text_color(rgba(semantic_err())))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    remove_bundle_field(&mut this.flow, &nid_del, &fname_del);
                                    this.mark_dirty();
                                    this.reproject_canvas(false, cx);
                                    this.sync_inspector_from_selection(window, cx);
                                }))
                                .child("×"),
                        )
                })
                .collect();
            let nid_add = sel_id.clone();
            let count = fields.len();
            panel = panel.child(
                div()
                    .p_2()
                    .rounded(px(6.0))
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgba(text_secondary()))
                            .child("Object Fields"),
                    )
                    .child(div().flex().flex_col().gap_1().children(field_rows))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().flex_1().child(Input::new(&self.new_port_name_input)))
                            .child(
                                div()
                                    .id("bundle-add-field")
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(rgba(bg_surface()))
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .border_1()
                                    .border_color(rgba(border_control()))
                                    .text_xs()
                                    .text_color(rgba(text_primary()))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let raw = this
                                            .new_port_name_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .to_owned();
                                        let name = if raw.is_empty() {
                                            format!("field_{}", count + 1)
                                        } else {
                                            raw
                                        };
                                        if let Some(n) = this.flow.find_node_mut(&nid_add) {
                                            add_bundle_field(n, &name);
                                            this.new_port_name_input.update(cx, |inp, cx| {
                                                inp.set_value(String::new(), window, cx);
                                            });
                                            this.mark_dirty();
                                            this.reproject_canvas(false, cx);
                                            this.sync_inspector_from_selection(window, cx);
                                        }
                                    }))
                                    .child("+ Field"),
                            ),
                    ),
            );
        } else if node.node_type == "constant" {
            let cur_tag = node
                .data
                .get("dataType")
                .and_then(|v| v.as_str())
                .unwrap_or("number");
            let type_pills: Vec<_> = [
                ("number", "Number"),
                ("string", "String"),
                ("boolean", "Bool"),
                ("object", "JSON"),
                ("block", "Block"),
            ]
            .into_iter()
            .map(|(tag, lbl)| {
                let nid_t = sel_id.clone();
                let active = cur_tag == tag;
                div()
                    .id(SharedString::from(format!("const-type-{tag}")))
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .border_1()
                    .bg(if active { rgba(bg_surface_active()) } else { rgba(bg_surface()) })
                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                    .border_color(if active { rgba(border_active()) } else { rgba(border_control()) })
                    .text_xs()
                    .text_color(if active { rgba(text_primary()) } else { rgba(text_secondary()) })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(n) = this.flow.find_node_mut(&nid_t) {
                            set_node_data_type(n, tag);
                            this.mark_dirty();
                            this.reproject_canvas(false, cx);
                        }
                    }))
                    .child(lbl)
            })
            .collect();
            let nid_val = sel_id.clone();
            let cur_tag_owned = cur_tag.to_owned();
            panel = panel.child(
                div()
                    .p_2()
                    .rounded(px(6.0))
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_xs().text_color(rgba(text_muted())).child("Constant Type:"))
                    .child(div().flex().flex_wrap().gap_1().children(type_pills))
                    .child(div().text_xs().text_color(rgba(text_muted())).child("Constant Value:"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().flex_1().child(Input::new(&self.value_input)))
                            .child(
                                div()
                                    .id("const-apply-val")
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(rgba(bg_surface()))
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .border_1()
                                    .border_color(rgba(border_control()))
                                    .text_xs()
                                    .text_color(rgba(text_primary()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let txt = this.value_input.read(cx).value().to_string();
                                        let parsed = match cur_tag_owned.as_str() {
                                            "number" => txt
                                                .trim()
                                                .parse::<f64>()
                                                .ok()
                                                .and_then(serde_json::Number::from_f64)
                                                .map(Value::Number)
                                                .unwrap_or_else(|| Value::String(txt)),
                                            "boolean" => Value::Bool(txt.trim() == "true"),
                                            "object" => serde_json::from_str(&txt)
                                                .unwrap_or_else(|_| Value::String(txt)),
                                            _ => Value::String(txt),
                                        };
                                        if let Some(n) = this.flow.find_node_mut(&nid_val)
                                            && let Some(obj) = n.data.as_object_mut()
                                        {
                                            obj.insert("value".to_owned(), parsed);
                                            this.mark_dirty();
                                            this.reproject_canvas(false, cx);
                                            this.schedule_auto_run_if_enabled(cx);
                                        }
                                    }))
                                    .child("Apply"),
                            ),
                    ),
            );
        } else {
            let pretty = serde_json::to_string_pretty(&node.data).unwrap_or_default();
            panel = panel.child(
                div()
                    .flex_1()
                    .p_2()
                    .rounded(px(6.0))
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .font_family(FONT_MONO)
                    .text_xs()
                    .text_color(rgba(text_secondary()))
                    .overflow_hidden()
                    .child(pretty),
            );
        }

        // Any other node that produced something viewable in the last run shows it here too.
        let is_output_node = matches!(node.node_type.as_str(), "output" | "preview" | "export");
        let produced = self
            .last_run
            .as_ref()
            .is_some_and(|r| r.node_viewers.contains_key(&sel_id));
        if !is_output_node && !node.is_field_node() && produced {
            panel = panel.child(
                div()
                    .flex_shrink_0()
                    .h(px(260.0))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(self.inspect_viewer.clone()),
            );
        }

        panel.into_any_element()
    }

    fn render_waiting_inputs_card(
        &self,
        missing: &[flow_workspace::MissingRequiredInput],
        prompt: String,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let primary_file = missing.first().and_then(|m| match m.field_type {
            FlowType::Schematic { .. } => Some((m.node_id.clone(), "Choose Schematic…")),
            FlowType::Image { .. } => Some((m.node_id.clone(), "Choose Image…")),
            FlowType::File { .. } => Some((m.node_id.clone(), "Choose File…")),
            _ => None,
        });
        let prompted = self.missing_inputs_prompted;
        let display_text = if prompted {
            Self::format_missing_inputs_summary(missing)
        } else {
            prompt
        };

        let action_btn = if let Some((node_id, btn_label)) = primary_file {
            div()
                .id("workspace-waiting-pick-file")
                .h(px(26.0))
                .px(px(10.0))
                .flex_shrink_0()
                .rounded(px(5.0))
                .cursor_pointer()
                .bg(rgba(bg_surface()))
                .border_1()
                .border_color(rgba(if prompted {
                    semantic_warn()
                } else {
                    border_control()
                }))
                .hover(|s| {
                    s.bg(rgba(bg_surface_hover()))
                        .border_color(rgba(border_strong()))
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgba(text_primary()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.prompt_input_file(node_id.clone(), cx);
                }))
                .child(btn_label)
        } else {
            div()
                .id("workspace-waiting-open-inputs")
                .h(px(26.0))
                .px(px(10.0))
                .flex_shrink_0()
                .rounded(px(5.0))
                .cursor_pointer()
                .bg(rgba(bg_surface()))
                .border_1()
                .border_color(rgba(if prompted {
                    semantic_warn()
                } else {
                    border_control()
                }))
                .hover(|s| {
                    s.bg(rgba(bg_surface_hover()))
                        .border_color(rgba(border_strong()))
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgba(text_primary()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.code_inputs_drawer_open = true;
                    this.run_inputs_collapsed = false;
                    cx.notify();
                }))
                .child("Open Inputs")
        };

        div()
            .id("workspace-waiting-inputs-card")
            .p(px(10.0))
            .flex_shrink_0()
            .rounded(px(6.0))
            .bg(rgba(bg_inset()))
            .border_1()
            .border_color(rgba(if prompted {
                semantic_warn()
            } else {
                border_subtle()
            }))
            .flex()
            .when(self.is_narrow_viewport, |el| {
                el.flex_col().items_stretch().gap(px(8.0))
            })
            .when(!self.is_narrow_viewport, |el| {
                el.flex_wrap().items_center().justify_between().gap(px(8.0))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .min_w(px(140.0))
                    .flex_1()
                    .child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(rgba(if prompted {
                                semantic_warn()
                            } else {
                                text_muted()
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .font_family(FONT_SANS)
                            .font_weight(if prompted {
                                gpui::FontWeight::MEDIUM
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(rgba(if prompted {
                                text_primary()
                            } else {
                                text_secondary()
                            }))
                            .child(display_text),
                    ),
            )
            .child(action_btn)
            .into_any_element()
    }

    fn render_fp_immersive_workspace(&self, cx: &Context<Self>) -> gpui::Div {
        let total_inputs = self.flow.nodes.iter().filter(|n| n.is_field_node()).count();
        let has_visible_inputs = !flow_editor_ui::inputs_view::visible_input_rows(&self.flow).is_empty();
        let schem_meta = self.viewer_panel.read(cx).schematic_summary();
        let (active_title, active_summary) = schem_meta.unwrap_or_else(|| {
            (
                self.selected_output_key
                    .clone()
                    .unwrap_or_else(|| "Schematic".to_owned()),
                String::new(),
            )
        });

        let schem_pills: Vec<_> = self
            .last_run
            .as_ref()
            .map(|res| {
                let schems: Vec<_> = res
                    .output_viewers
                    .iter()
                    .filter(|(_, d)| matches!(d, ViewerData::Schematic(_)))
                    .collect();
                if schems.len() <= 1 {
                    return Vec::new();
                }
                schems
                    .into_iter()
                    .map(|(key, data)| {
                        let is_sel = self.selected_output_key.as_deref() == Some(key.as_str());
                        let k_clone = key.clone();
                        let d_clone = data.clone();
                        div()
                            .id(SharedString::from(format!("fp-out-pill-{key}")))
                            .px_2()
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .border_1()
                            .bg(if is_sel {
                                rgba(accent_invert_bg())
                            } else {
                                rgba(bg_surface())
                            })
                            .hover(|s| {
                                if is_sel {
                                    s.bg(rgba(accent_invert_bg()))
                                } else {
                                    s.bg(rgba(bg_surface_hover()))
                                }
                            })
                            .border_color(if is_sel {
                                rgba(accent_invert_bg())
                            } else {
                                rgba(border_control())
                            })
                            .text_xs()
                            .font_weight(if is_sel {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(if is_sel {
                                rgba(accent_invert_text())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.selected_output_key = Some(k_clone.clone());
                                this.viewer_panel.update(cx, |vp, cx| {
                                    vp.set_data(k_clone.clone(), Some(d_clone.clone()), cx);
                                    vp.enter_first_person(window, cx);
                                });
                                cx.notify();
                            }))
                            .child(key.clone())
                    })
                    .collect()
            })
            .unwrap_or_default();

        let run_ms_label = self
            .last_run
            .as_ref()
            .and_then(|r| r.stats.as_ref())
            .map(|s| format!("{:.0}ms", s.total_ms));
        let run_error = self.last_run.as_ref().and_then(|r| r.error.clone());

        let top_bar = div()
            .h(px(44.0))
            .px_3()
            .bg(rgba(bg_panel()))
            .border_b_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .min_w(px(0.0))
                    .child(toolbar_btn_with_icon(
                        "fp-exit-btn",
                        StudioIcon::ArrowLeft,
                        "Back to Graph",
                        true,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.exit_fp_immersive(cx);
                        }),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(text_primary()))
                                    .truncate()
                                    .child(active_title),
                            )
                            .when(!active_summary.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px_2()
                                        .py(px(2.0))
                                        .rounded(px(4.0))
                                        .bg(rgba(bg_inset()))
                                        .border_1()
                                        .border_color(rgba(border_subtle()))
                                        .font_family(FONT_MONO)
                                        .text_xs()
                                        .text_color(rgba(text_muted()))
                                        .child(active_summary),
                                )
                            }),
                    )
                    .when(!schem_pills.is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .children(schem_pills),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        // Auto-run pill toggle switch
                        div()
                            .id("fp-btn-autorun")
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(7.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .hover(|s| s.bg(rgba(bg_surface())))
                            .active(|s| s.opacity(0.85))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.auto_run = !this.auto_run;
                                if this.auto_run {
                                    this.run_current_flow(window, cx);
                                } else {
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(if self.auto_run {
                                        gpui::FontWeight::MEDIUM
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(if self.auto_run {
                                        rgba(text_primary())
                                    } else {
                                        rgba(text_muted())
                                    })
                                    .child("Live Auto"),
                            )
                            .child(
                                div()
                                    .w(px(30.0))
                                    .h(px(16.0))
                                    .rounded_full()
                                    .p(px(2.0))
                                    .border_1()
                                    .border_color(if self.auto_run {
                                        rgba(switch_on_track())
                                    } else {
                                        rgba(border_subtle())
                                    })
                                    .bg(if self.auto_run {
                                        rgba(switch_on_track())
                                    } else {
                                        rgba(switch_off_track())
                                    })
                                    .flex()
                                    .items_center()
                                    .when(self.auto_run, |s| s.justify_end())
                                    .child(
                                        div()
                                            .w(px(10.0))
                                            .h(px(10.0))
                                            .rounded_full()
                                            .bg(rgba(switch_knob())),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("fp-btn-run")
                            .h(px(32.0))
                            .px(px(12.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if self.is_running {
                                rgba(accent_soft())
                            } else {
                                rgba(semantic_run_bg())
                            })
                            .when(self.is_running, |s| {
                                s.border_1().border_color(rgba(accent()))
                            })
                            .hover(|s| {
                                if self.is_running {
                                    s.bg(rgba(accent_soft()))
                                } else {
                                    s.bg(rgba(semantic_run_hover()))
                                }
                            })
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if self.is_running {
                                rgba(accent_ink())
                            } else {
                                rgba(semantic_run_text())
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.run_current_flow(window, cx);
                            }))
                            .child(icon(
                                StudioIcon::Play,
                                11.0,
                                if self.is_running {
                                    accent_ink()
                                } else {
                                    semantic_run_text()
                                },
                            ))
                            .child(if self.is_running { "Running..." } else { "Run" }),
                    )
                    .child(toolbar_btn_with_icon(
                        "fp-toggle-inputs",
                        StudioIcon::PanelRight,
                        if self.fp_inputs_open {
                            "Hide Inputs"
                        } else {
                            "Live Inputs"
                        },
                        true,
                        self.fp_inputs_open,
                        cx.listener(|this, _, _, cx| {
                            this.fp_inputs_open = !this.fp_inputs_open;
                            cx.notify();
                        }),
                    )),
            );

        let inputs_drawer = self.fp_inputs_open.then(|| {
            div()
                .w(px(330.0))
                .flex_shrink_0()
                .h_full()
                .bg(rgba(bg_panel()))
                .border_l_1()
                .border_color(rgba(border_subtle()))
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(
                    div()
                        .h(px(36.0))
                        .px_3()
                        .border_b_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(icon(StudioIcon::Sliders, 12.5, text_muted()))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(text_primary()))
                                        .child(format!("LIVE INPUTS ({total_inputs})")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .font_family(FONT_MONO)
                                .text_xs()
                                .child(
                                    div()
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .rounded_full()
                                        .bg(if self.is_running {
                                            rgba(semantic_warn())
                                        } else if self.auto_run {
                                            rgba(semantic_ok())
                                        } else {
                                            rgba(text_disabled())
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(rgba(text_muted()))
                                        .child(if self.is_running {
                                            "Rebuilding...".to_owned()
                                        } else if let Some(ms) = run_ms_label {
                                            ms
                                        } else if self.auto_run {
                                            "Live".to_owned()
                                        } else {
                                            "Manual".to_owned()
                                        }),
                                ),
                        ),
                )
                .children(run_error.map(|err| {
                    div()
                        .mx_3()
                        .mt_2()
                        .p_2()
                        .rounded(px(6.0))
                        .bg(rgba(semantic_err_bg()))
                        .border_1()
                        .border_color(rgba(semantic_err_border()))
                        .text_xs()
                        .text_color(rgba(semantic_err_text()))
                        .child(err)
                }))
                .child(
                    div()
                        .id("fp-inputs-scroll")
                        .flex_1()
                        .min_h(px(0.0))
                        .p_3()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_2p5()
                        .when(!has_visible_inputs, |el| {
                            el.child(
                                div()
                                    .p_3()
                                    .rounded(px(6.0))
                                    .bg(rgba(bg_inset()))
                                    .border_1()
                                    .border_color(rgba(border_subtle()))
                                    .text_xs()
                                    .text_color(rgba(text_muted()))
                                    .child(
                                        "No Flow input fields in this graph yet. Add Input nodes to tweak parameters live while flying through your schematic.",
                                    ),
                            )
                        })
                        .when(has_visible_inputs, |el| el.child(self.inputs_view.clone())),
                )
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .font_family(FONT_SANS)
            .bg(rgba(bg_app()))
            .text_color(rgba(text_primary()))
            .overflow_hidden()
            .child(top_bar)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .overflow_hidden()
                            .child(self.viewer_panel.clone()),
                    )
                    .children(inputs_drawer),
            )
    }

    /// Render all inputs of a single focused code node:
    /// - Wired input nodes render their full interactive controls (`render_typed_field_widget`).
    /// - Upstream code/preset nodes show live arrived-value summaries + click-to-open upstream node.
    /// - Unwired ports show inline local-test controls so the node can be worked on in isolation.
    fn render_focused_node_inputs(
        &self,
        node_id: &str,
        cx: &Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let slots = inspect_node_inputs(&self.flow, node_id);
        let mut out = Vec::with_capacity(slots.len());

        for (idx, slot) in slots.into_iter().enumerate() {
            match slot {
                NodeInputSlot::WiredFromInputNode {
                    input_node_id,
                    field,
                    ..
                } => {
                    if let Some(in_node) = self.flow.find_node(&input_node_id) {
                        out.push(
                            self.render_typed_field_widget(
                                &in_node.id,
                                &field,
                                in_node.effective_value(),
                                in_node.is_overridden(),
                                in_node.input_file_path(),
                                "node-run",
                                cx,
                            )
                            .into_any_element(),
                        );
                    }
                }
                NodeInputSlot::WiredFromUpstreamNode {
                    port_name,
                    port_type,
                    source_node_id,
                    source_node_label,
                    source_port,
                } => {
                    let trace_entry = self
                        .last_run
                        .as_ref()
                        .and_then(|r| r.trace.get(&source_node_id));
                    let summary = format_upstream_port_summary(trace_entry, &source_port)
                        .unwrap_or_else(|| "Run node to inspect upstream value".to_owned());
                    let is_cached = trace_entry
                        .is_some_and(|t| t.status == "ok" && (t.cached || t.ms < 0.05));
                    let src_is_code = self
                        .flow
                        .find_node(&source_node_id)
                        .is_some_and(|n| n.node_type == "code");
                    let src_id_click = source_node_id.clone();

                    out.push(
                        div()
                            .id(SharedString::from(format!("node-in-up-{idx}-{port_name}")))
                            .px(px(9.0))
                            .py(px(7.0))
                            .rounded(px(6.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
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
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .flex_shrink_0()
                                                    .rounded_full()
                                                    .bg(rgba(port_type.color_rgba())),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .font_family(FONT_MONO)
                                                    .text_color(rgba(text_primary()))
                                                    .truncate()
                                                    .child(port_name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.0))
                                                    .font_family(FONT_MONO)
                                                    .text_color(rgba(text_muted()))
                                                    .child(port_type.display_name()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .flex_shrink_0()
                                            .when(is_cached, |el| {
                                                el.child(
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(3.0))
                                                        .bg(rgba(bg_panel()))
                                                        .border_1()
                                                        .border_color(rgba(border_subtle()))
                                                        .text_size(px(9.5))
                                                        .font_family(FONT_MONO)
                                                        .text_color(rgba(semantic_ok()))
                                                        .child("cached"),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "node-in-jump-{idx}"
                                                    )))
                                                    .px(px(6.0))
                                                    .py(px(1.5))
                                                    .rounded(px(4.0))
                                                    .bg(rgba(bg_panel()))
                                                    .border_1()
                                                    .border_color(rgba(border_subtle()))
                                                    .when(src_is_code, |el| {
                                                        el.cursor_pointer()
                                                            .hover(|s| {
                                                                s.bg(rgba(bg_surface_hover()))
                                                                    .border_color(rgba(
                                                                        border_strong(),
                                                                    ))
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.enter_code_focus(
                                                                        src_id_click.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                    })
                                                    .text_size(px(10.0))
                                                    .text_color(rgba(text_secondary()))
                                                    .child(format!("← {source_node_label}")),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_secondary()))
                                    .truncate()
                                    .child(summary),
                            )
                            .into_any_element(),
                    );
                }
                NodeInputSlot::Unwired {
                    port_name,
                    port_type,
                    default_value,
                } => {
                    out.push(self.render_unwired_port_control(
                        node_id,
                        idx,
                        &port_name,
                        &port_type,
                        default_value,
                        cx,
                    ));
                }
            }
        }
        out
    }

    /// Render a compact interactive test-value control for an unwired code-node input port.
    fn render_unwired_port_control(
        &self,
        node_id: &str,
        idx: usize,
        port_name: &str,
        port_type: &FlowType,
        default_value: Option<Value>,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let key = (node_id.to_owned(), port_name.to_owned());
        let override_val = self.node_port_overrides.get(&key).cloned();
        let is_overridden = override_val.is_some();
        let current = override_val.or(default_value);

        let nid_reset = node_id.to_owned();
        let pname_reset = port_name.to_owned();

        let control: gpui::AnyElement = match port_type {
            FlowType::Boolean { .. } => {
                let cur_bool = current.as_ref().and_then(|v| v.as_bool()).unwrap_or(false);
                let nid_c = node_id.to_owned();
                let pname_c = port_name.to_owned();
                div()
                    .id(SharedString::from(format!("unwired-bool-{idx}-{port_name}")))
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(if cur_bool {
                        rgba(accent_invert_bg())
                    } else {
                        rgba(bg_panel())
                    })
                    .border_1()
                    .border_color(rgba(border_control()))
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .font_family(FONT_MONO)
                    .text_color(if cur_bool {
                        rgba(accent_invert_text())
                    } else {
                        rgba(text_secondary())
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_unwired_port_override(
                            nid_c.clone(),
                            pname_c.clone(),
                            Value::Bool(!cur_bool),
                            cx,
                        );
                    }))
                    .child(if cur_bool { "true" } else { "false" })
                    .into_any_element()
            }
            FlowType::Number {
                min,
                max,
                step,
                integer,
                ..
            } => {
                let cur_num = current.as_ref().and_then(|v| v.as_f64()).unwrap_or(0.0);
                let st = step.unwrap_or(1.0).max(0.1);
                let is_int = integer.unwrap_or(false) || (st - st.round()).abs() < 1e-6;
                let clamp = |v: f64| {
                    let mut x = v;
                    if let Some(lo) = min {
                        x = x.max(*lo);
                    }
                    if let Some(hi) = max {
                        x = x.min(*hi);
                    }
                    if is_int {
                        Value::from(x.round() as i64)
                    } else {
                        Value::from((x * 100.0).round() / 100.0)
                    }
                };
                let dec_val = clamp(cur_num - st);
                let inc_val = clamp(cur_num + st);
                let nid_d = node_id.to_owned();
                let pname_d = port_name.to_owned();
                let nid_i = node_id.to_owned();
                let pname_i = port_name.to_owned();
                let formatted = if is_int {
                    format!("{}", cur_num.round() as i64)
                } else {
                    format!("{cur_num:.2}")
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .id(SharedString::from(format!("unwired-dec-{idx}-{port_name}")))
                            .w(px(24.0))
                            .h(px(24.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(bg_panel()))
                            .border_1()
                            .border_color(rgba(border_control()))
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .font_family(FONT_MONO)
                            .text_color(rgba(text_primary()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_unwired_port_override(
                                    nid_d.clone(),
                                    pname_d.clone(),
                                    dec_val.clone(),
                                    cx,
                                );
                            }))
                            .child("-"),
                    )
                    .child(
                        div()
                            .min_w(px(46.0))
                            .px(px(8.0))
                            .h(px(24.0))
                            .rounded(px(4.0))
                            .bg(rgba(bg_panel()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.5))
                            .font_family(FONT_MONO)
                            .text_color(rgba(text_primary()))
                            .child(formatted),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("unwired-inc-{idx}-{port_name}")))
                            .w(px(24.0))
                            .h(px(24.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(bg_panel()))
                            .border_1()
                            .border_color(rgba(border_control()))
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .font_family(FONT_MONO)
                            .text_color(rgba(text_primary()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_unwired_port_override(
                                    nid_i.clone(),
                                    pname_i.clone(),
                                    inc_val.clone(),
                                    cx,
                                );
                            }))
                            .child("+"),
                    )
                    .into_any_element()
            }
            FlowType::Block { .. } => {
                let cur_blk = current
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .unwrap_or("minecraft:stone_bricks")
                    .to_owned();
                let choices = [
                    "minecraft:stone_bricks",
                    "minecraft:deepslate_bricks",
                    "minecraft:oak_planks",
                    "minecraft:gold_block",
                    "minecraft:prismarine",
                ];
                let chips: Vec<gpui::AnyElement> = choices
                    .iter()
                    .enumerate()
                    .map(|(cix, blk)| {
                        let is_sel = cur_blk == *blk;
                        let nid_c = node_id.to_owned();
                        let pname_c = port_name.to_owned();
                        let blk_s = (*blk).to_owned();
                        div()
                            .id(SharedString::from(format!(
                                "unwired-blk-{idx}-{cix}-{port_name}"
                            )))
                            .h(px(24.0))
                            .px(px(5.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(if is_sel {
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_panel())
                            })
                            .border_1()
                            .border_color(if is_sel {
                                rgba(border_active())
                            } else {
                                rgba(border_subtle())
                            })
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_unwired_port_override(
                                    nid_c.clone(),
                                    pname_c.clone(),
                                    Value::String(blk_s.clone()),
                                    cx,
                                );
                            }))
                            .child(render_block_thumbnail(blk, 14.0))
                            .into_any_element()
                    })
                    .collect();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(render_block_thumbnail(&cur_blk, 16.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_primary()))
                                    .truncate()
                                    .child(cur_blk),
                            ),
                    )
                    .child(div().flex().flex_wrap().gap(px(4.0)).children(chips))
                    .into_any_element()
            }
            FlowType::String { .. } => {
                let cur_str = current
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                if let Some((col, _)) = parse_color_literal(&cur_str) {
                    let presets = [
                        "#0ea5e9", "#f59e0b", "#10b981", "#dc2626", "#8b5cF6", "#e2e8f0",
                    ];
                    let sws: Vec<gpui::AnyElement> = presets
                        .iter()
                        .enumerate()
                        .map(|(six, hex)| {
                            let (c, _) = parse_color_literal(hex).unwrap();
                            let nid_c = node_id.to_owned();
                            let pname_c = port_name.to_owned();
                            let hex_s = (*hex).to_owned();
                            div()
                                .id(SharedString::from(format!(
                                    "unwired-col-{idx}-{six}-{port_name}"
                                )))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_unwired_port_override(
                                        nid_c.clone(),
                                        pname_c.clone(),
                                        Value::String(hex_s.clone()),
                                        cx,
                                    );
                                }))
                                .child(render_color_swatch(c, 16.0))
                                .into_any_element()
                        })
                        .collect();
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
                                .child(render_color_swatch(col, 14.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_family(FONT_MONO)
                                        .text_color(rgba(text_primary()))
                                        .child(cur_str),
                                ),
                        )
                        .child(div().flex().items_center().gap(px(4.0)).children(sws))
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(11.0))
                        .font_family(FONT_MONO)
                        .text_color(rgba(text_secondary()))
                        .child(if cur_str.is_empty() {
                            "(empty)".to_owned()
                        } else {
                            cur_str
                        })
                        .into_any_element()
                }
            }
            _ => div()
                .text_size(px(11.0))
                .font_family(FONT_MONO)
                .text_color(rgba(text_muted()))
                .child(
                    current
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "Unwired".to_owned()),
                )
                .into_any_element(),
        };

        div()
            .id(SharedString::from(format!("node-in-unwired-{idx}-{port_name}")))
            .px(px(9.0))
            .py(px(7.0))
            .rounded(px(6.0))
            .bg(rgba(bg_inset()))
            .border_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .flex_col()
            .gap(px(5.0))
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
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(rgba(port_type.color_rgba())),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_primary()))
                                    .child(port_name.to_owned()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(text_muted()))
                                    .child(port_type.display_name()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(3.0))
                                    .bg(rgba(bg_panel()))
                                    .border_1()
                                    .border_color(rgba(border_subtle()))
                                    .text_size(px(9.5))
                                    .text_color(rgba(text_muted()))
                                    .child("unwired"),
                            )
                            .when(is_overridden, |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "unwired-reset-{idx}-{port_name}"
                                        )))
                                        .cursor_pointer()
                                        .text_size(px(10.0))
                                        .text_color(rgba(text_muted()))
                                        .hover(|s| s.text_color(rgba(text_primary())))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.node_port_overrides
                                                .remove(&(nid_reset.clone(), pname_reset.clone()));
                                            this.schedule_auto_run_with_delay(
                                                Duration::from_millis(120),
                                                cx,
                                            );
                                            cx.notify();
                                        }))
                                        .child("Reset"),
                                )
                            }),
                    ),
            )
            .child(control)
            .into_any_element()
    }

    pub(crate) fn render_run_panel(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let iface = self.flow.normalized_interface();
        let multi_node = is_multi_node_flow(&self.flow);
        let (effective_scope, focus_node_id) = self.effective_run_scope();
        let is_node_scope = effective_scope == RunScope::Node && focus_node_id.is_some();

        let inputs_collapsed = self.run_inputs_collapsed;
        let focused_input_els: Option<Vec<gpui::AnyElement>> =
            if let (true, Some(fid)) = (is_node_scope, focus_node_id.as_deref()) {
                Some(self.render_focused_node_inputs(fid, cx))
            } else {
                None
            };
        let visible_flow_inputs = flow_editor_ui::inputs_view::visible_input_rows(&self.flow).len();
        let has_inputs = match &focused_input_els {
            Some(els) => !els.is_empty(),
            None => visible_flow_inputs > 0,
        };
        let total_inputs = match &focused_input_els {
            Some(els) => els.len(),
            None => self.flow.nodes.iter().filter(|n| n.is_field_node()).count(),
        };
        let inputs_heading = if is_node_scope { "NODE INPUTS" } else { "INPUTS" };
        let outputs_heading = if is_node_scope { "NODE OUTPUTS" } else { "OUTPUTS" };

        // In Code mode, keep the live 3D/output view pinned and comfortably full-height
        // right beside the code at all times, with Inputs tucked into an optional bottom drawer
        // (and also directly editable inline beside the code).
        if self.active_preset == Some(WorkspacePreset::Code) {
            return self.render_code_mode_live_output_panel(
                multi_node,
                effective_scope,
                is_node_scope,
                focused_input_els,
                has_inputs,
                total_inputs,
                inputs_heading,
                cx,
            );
        }

        let mut container = div()
            .id("run-tab-scroll")
            .flex_1()
            .p_3()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .overflow_y_scroll();

        // Scope switcher (ONLY for multi-node flows; single-script flows stay one clean layout)
        if multi_node {
            let active_label = self
                .active_code_node_id()
                .and_then(|id| self.flow.find_node(&id).map(|n| n.label()))
                .unwrap_or_else(|| "Active node".to_owned());
            let node_active = effective_scope == RunScope::Node;

            container = container.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pb(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .p(px(2.0))
                            .rounded(px(6.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .child(
                                div()
                                    .id("run-scope-node")
                                    .h(px(22.0))
                                    .px(px(8.0))
                                    .rounded(px(4.5))
                                    .cursor_pointer()
                                    .bg(if node_active {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(0x000000_00)
                                    })
                                    .hover(move |s| {
                                        if node_active {
                                            s.bg(rgba(accent_invert_bg()))
                                        } else {
                                            s.bg(rgba(bg_surface_hover()))
                                        }
                                    })
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if node_active {
                                        rgba(accent_invert_text())
                                    } else {
                                        rgba(text_secondary())
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_run_scope(RunScope::Node, cx);
                                    }))
                                    .child("This Node"),
                            )
                            .child(
                                div()
                                    .id("run-scope-flow")
                                    .h(px(22.0))
                                    .px(px(8.0))
                                    .rounded(px(4.5))
                                    .cursor_pointer()
                                    .bg(if !node_active {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(0x000000_00)
                                    })
                                    .hover(move |s| {
                                        if !node_active {
                                            s.bg(rgba(accent_invert_bg()))
                                        } else {
                                            s.bg(rgba(bg_surface_hover()))
                                        }
                                    })
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if !node_active {
                                        rgba(accent_invert_text())
                                    } else {
                                        rgba(text_secondary())
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_run_scope(RunScope::Flow, cx);
                                    }))
                                    .child("Full Flow"),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_right()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgba(text_muted()))
                            .truncate()
                            .child(if node_active {
                                active_label
                            } else {
                                self.flow.name.clone()
                            }),
                    ),
            );
        }

        let waiting_missing = if !is_node_scope {
            self.workspace.missing_required_inputs()
        } else {
            Vec::new()
        };
        let waiting_prompt = if !waiting_missing.is_empty() {
            self.workspace.waiting_prompt()
        } else {
            None
        };
        let has_problems = !self.problems_view.read(cx).is_empty();

        if let Some(prompt) = waiting_prompt.clone() {
            container = container
                .child(self.render_waiting_inputs_card(&waiting_missing, prompt, cx))
                .child(dashed_rule(border_subtle()));
        } else if let Some(res) = &self.last_run {
            let stats_banner = if let Some(stats) = &res.stats {
                format!(
                    "{} nodes · {:.1}ms run · {:.1}ms total",
                    stats.node_count, stats.run_ms, stats.total_ms
                )
            } else {
                format!("Runner: {}", res.runner_label)
            };

            let dot_col = if self.is_running {
                accent()
            } else if res.success {
                semantic_ok()
            } else {
                semantic_err()
            };

            container = container
                .child(
                    // Plain Artisan caption run-summary line (no green tinted box)
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .text_size(px(11.5))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .min_w_0()
                                .child(
                                    div()
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(rgba(dot_col)),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_color(if res.success {
                                            rgba(text_secondary())
                                        } else {
                                            rgba(semantic_err_text())
                                        })
                                        .truncate()
                                        .child(stats_banner),
                                ),
                        )
                        .children(self.is_running.then(|| {
                            div()
                                .px_1p5()
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(rgba(accent_soft()))
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(accent_ink()))
                                .child("Running...")
                        })),
                )
                .when(has_problems, |el| el.child(self.problems_view.clone()))
                .child(dashed_rule(border_subtle()));
        } else if has_problems {
            container = container
                .child(self.problems_view.clone())
                .child(dashed_rule(border_subtle()));
        }

        // Inputs section (collapsible so the 3D viewer / outputs can expand freely)
        if has_inputs {
            container = container.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id("run-toggle-inputs")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .py_0p5()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run_inputs_collapsed = !this.run_inputs_collapsed;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(text_muted()))
                                    .child(if inputs_collapsed { "›" } else { "↓" })
                                    .child(inputs_heading)
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::NORMAL)
                                            .child(format!("{total_inputs}")),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgba(text_muted()))
                                    .child(if inputs_collapsed { "Show" } else { "Hide" }),
                            ),
                    )
                    .when(!inputs_collapsed, |el| match focused_input_els {
                        Some(els) => el.child(div().flex().flex_col().gap_2().children(els)),
                        None => el.child(self.inputs_view.clone()),
                    }),
            );
        }

        // 2. Grouped OUTPUTS (live viewer + OpenSchematic Chip tabs, or declared outputs pre-run)
        if let Some(res) = &self.last_run {
            let output_pills: Vec<_> = res
                .output_viewers
                .iter()
                .map(|(key, data)| {
                    let is_sel = self.selected_output_key.as_deref() == Some(key.as_str());
                    let k_clone = key.clone();
                    let d_clone = data.clone();
                    div()
                        .id(SharedString::from(format!("out-pill-{key}")))
                        .h(px(30.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .border_1()
                        .bg(if is_sel {
                            rgba(accent_invert_bg())
                        } else {
                            rgba(bg_panel())
                        })
                        .hover(move |s| {
                            if is_sel {
                                s.bg(rgba(accent_invert_bg()))
                            } else {
                                s.border_color(rgba(border_active()))
                            }
                        })
                        .active(|s| s.opacity(0.85))
                        .border_color(if is_sel {
                            rgba(accent_invert_bg())
                        } else {
                            rgba(border_subtle())
                        })
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if is_sel {
                            rgba(accent_invert_text())
                        } else {
                            rgba(text_secondary())
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_output_key = Some(k_clone.clone());
                            this.viewer_panel.update(cx, |vp, cx| {
                                vp.set_data(k_clone.clone(), Some(d_clone.clone()), cx);
                            });
                            cx.notify();
                        }))
                        .child(key.clone())
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::NORMAL)
                                .text_color(if is_sel {
                                    rgba(accent_invert_text())
                                } else {
                                    rgba(text_muted())
                                })
                                .child(data.kind_label()),
                        )
                })
                .collect();

            let preview_is_stale =
                (!res.success || res.error.is_some()) && self.viewer_panel.read(cx).has_data();
            container = container
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .when(has_inputs, |el| el.child(dashed_rule(border_subtle())))
                        .child(
                            div()
                                .pt(px(2.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(text_muted()))
                                        .child(outputs_heading)
                                        .child(
                                            div()
                                                .font_weight(gpui::FontWeight::NORMAL)
                                                .child(format!("{}", res.output_viewers.len())),
                                        ),
                                )
                                .when(preview_is_stale, |el| {
                                    el.child(render_stale_preview_chip())
                                }),
                        )
                        .when(preview_is_stale, |el| {
                            el.child(render_stale_preview_banner())
                        })
                        .child(div().flex().flex_wrap().gap(px(6.0)).children(output_pills))
                        .child(
                            div()
                                .flex_1()
                                .when(preview_is_stale, |el| {
                                    el.rounded(px(6.0))
                                        .border_1()
                                        .border_color(rgba(semantic_warn()))
                                        .p(px(2.0))
                                })
                                .child(self.viewer_panel.clone()),
                        ),
                )
                .children((!res.logs.is_empty()).then(|| {
                    div()
                        .p_2()
                        .rounded(px(6.0))
                        .bg(rgba(bg_inset()))
                        .border_1()
                        .border_color(rgba(border_subtle()))
                        .font_family(FONT_MONO)
                        .text_xs()
                        .text_color(rgba(text_secondary()))
                        .child(res.logs.join("\n"))
                }));
        } else {
            let output_nodes: Vec<_> = iface
                .outputs
                .iter()
                .map(|item| match item {
                    InterfaceItem::Field(r) => {
                        let lbl = self
                            .flow
                            .find_node(&r.field)
                            .map(|n| n.label())
                            .unwrap_or_else(|| r.field.clone());
                        let target_id = r.field.clone();
                        div()
                            .id(SharedString::from(format!("run-out-pre-{}", r.field)))
                            .p_2()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(rgba(bg_surface()))
                            .hover(|s| {
                                s.bg(rgba(bg_surface_hover()))
                                    .border_color(rgba(border_strong()))
                            })
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.focus_field_in_inspector(&target_id, window, cx);
                            }))
                            .child(div().text_color(rgba(text_primary())).child(lbl))
                            .child(div().text_color(rgba(text_muted())).child("Inspect ›"))
                    }
                    InterfaceItem::Section { section } => div()
                        .id(SharedString::from(format!("run-out-sec-{}", section.id)))
                        .p_2()
                        .rounded(px(5.0))
                        .bg(rgba(bg_surface()))
                        .border_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .text_color(rgba(text_primary()))
                                .child(format!("{} ({} outputs)", section.label, section.items.len())),
                        )
                        .child(div().text_color(rgba(text_muted())).child("section")),
                })
                .collect();

            container = container.child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgba(border_subtle()))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(text_muted()))
                            .child(format!("OUTPUTS ({})", output_nodes.len())),
                    )
                    .children(output_nodes)
                    .child(
                        div()
                            .p_3()
                            .rounded(px(6.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if self.is_running {
                                        rgba(semantic_warn())
                                    } else {
                                        rgba(text_muted())
                                    })
                                    .child(if self.is_running {
                                        "Executing flow..."
                                    } else {
                                        "Run the flow (or toggle Auto-run) to render 3D schematics, images, heightmaps, and data outputs here."
                                    }),
                            )
                            .child(
                                div()
                                    .id("run-tab-cta-btn")
                                    .self_start()
                                    .px_3()
                                    .py_1()
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(rgba(semantic_run_bg()))
                                    .hover(|s| s.bg(rgba(semantic_run_hover())))
                                    .active(|s| s.opacity(0.85))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(semantic_run_text()))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.run_current_flow(window, cx)
                                    }))
                                    .child(if self.is_running { "Running..." } else { "Run" }),
                            ),
                    ),
            );
        }

        container.into_any_element()
    }

    /// Dedicated Code-mode output panel: keeps the live 3D schematic / image / data viewer
    /// pinned full-height beside the code at all times, with Inputs tucked into an optional
    /// bounded bottom drawer (while every `input.*` / `inputs.*` is also settable inline at the code).
    #[allow(clippy::too_many_arguments)]
    fn render_code_mode_live_output_panel(
        &self,
        multi_node: bool,
        effective_scope: RunScope,
        is_node_scope: bool,
        focused_input_els: Option<Vec<gpui::AnyElement>>,
        has_inputs: bool,
        total_inputs: usize,
        inputs_heading: &str,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let drawer_open = self.code_inputs_drawer_open && has_inputs;
        let waiting_missing = if !is_node_scope {
            self.workspace.missing_required_inputs()
        } else {
            Vec::new()
        };
        let waiting_prompt = if !waiting_missing.is_empty() {
            self.workspace.waiting_prompt()
        } else {
            None
        };
        let has_problems = !self.problems_view.read(cx).is_empty();

        // Compact single-row status + output tabs + Inputs drawer toggle
        let dot_col = if self.is_running {
            accent()
        } else if has_problems {
            semantic_err()
        } else if waiting_prompt.is_some() {
            if self.missing_inputs_prompted {
                semantic_warn()
            } else {
                text_muted()
            }
        } else if let Some(res) = &self.last_run {
            if res.success {
                semantic_ok()
            } else {
                semantic_err()
            }
        } else {
            text_muted()
        };
        let timing_lbl = if self.is_running {
            "Running…".to_owned()
        } else if has_problems {
            "Error".to_owned()
        } else if waiting_prompt.is_some() {
            if self.missing_inputs_prompted {
                Self::format_missing_inputs_summary(&waiting_missing)
            } else {
                "Waiting".to_owned()
            }
        } else if let Some(res) = &self.last_run {
            if let Some(stats) = &res.stats {
                format!("{:.1}ms", stats.run_ms)
            } else if res.success {
                "Ready".to_owned()
            } else {
                "Error".to_owned()
            }
        } else {
            "Not run".to_owned()
        };

        let mut header_left = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_w_0()
            .flex_1()
            .overflow_hidden()
            .child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgba(dot_col)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.0))
                    .font_family(if self.missing_inputs_prompted && waiting_prompt.is_some() {
                        FONT_SANS
                    } else {
                        FONT_MONO
                    })
                    .text_color(rgba(if self.missing_inputs_prompted && waiting_prompt.is_some() {
                        text_primary()
                    } else {
                        text_secondary()
                    }))
                    .child(timing_lbl),
            );

        if multi_node {
            let node_active = effective_scope == RunScope::Node;
            header_left = header_left.child(
                div()
                    .flex()
                    .items_center()
                    .p(px(1.5))
                    .rounded(px(5.0))
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .child(
                        div()
                            .id("code-out-scope-node")
                            .h(px(20.0))
                            .px(px(6.0))
                            .rounded(px(3.5))
                            .cursor_pointer()
                            .bg(if node_active {
                                rgba(accent_invert_bg())
                            } else {
                                rgba(0x000000_00)
                            })
                            .flex()
                            .items_center()
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if node_active {
                                rgba(accent_invert_text())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_run_scope(RunScope::Node, cx);
                            }))
                            .child("Node"),
                    )
                    .child(
                        div()
                            .id("code-out-scope-flow")
                            .h(px(20.0))
                            .px(px(6.0))
                            .rounded(px(3.5))
                            .cursor_pointer()
                            .bg(if !node_active {
                                rgba(accent_invert_bg())
                            } else {
                                rgba(0x000000_00)
                            })
                            .flex()
                            .items_center()
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if !node_active {
                                rgba(accent_invert_text())
                            } else {
                                rgba(text_secondary())
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_run_scope(RunScope::Flow, cx);
                            }))
                            .child("Flow"),
                    ),
            );
        }

        let header = div()
            .px(px(10.0))
            .py(px(6.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgba(border_subtle()))
            .bg(rgba(bg_panel()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(header_left)
            .when(has_inputs, |el| {
                el.child(
                    div()
                        .id("code-live-inputs-toggle")
                        .h(px(22.0))
                        .px(px(7.0))
                        .rounded(px(4.5))
                        .cursor_pointer()
                        .bg(rgba(if drawer_open {
                            accent_soft()
                        } else {
                            bg_inset()
                        }))
                        .border_1()
                        .border_color(rgba(if drawer_open {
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
                        .gap(px(4.0))
                        .text_size(px(10.5))
                        .font_family(FONT_SANS)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgba(if drawer_open {
                            accent_ink()
                        } else {
                            text_secondary()
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.code_inputs_drawer_open = !this.code_inputs_drawer_open;
                            cx.notify();
                        }))
                        .child(format!("Inputs ({total_inputs})"))
                        .child(if drawer_open { "▾" } else { "▴" }),
                )
            });

        // Compact output switcher bar (only shown when the node returns >1 outputs)
        let output_bar = self.last_run.as_ref().and_then(|res| {
            if res.output_viewers.len() <= 1 {
                return None;
            }
            let pills: Vec<_> = res
                .output_viewers
                .iter()
                .map(|(key, data)| {
                    let is_sel = self.selected_output_key.as_deref() == Some(key.as_str());
                    let k_clone = key.clone();
                    let d_clone = data.clone();
                    div()
                        .id(SharedString::from(format!("code-out-pill-{key}")))
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(4.5))
                        .cursor_pointer()
                        .border_1()
                        .bg(if is_sel {
                            rgba(accent_invert_bg())
                        } else {
                            rgba(bg_panel())
                        })
                        .border_color(if is_sel {
                            rgba(accent_invert_bg())
                        } else {
                            rgba(border_subtle())
                        })
                        .hover(move |s| {
                            if is_sel {
                                s.bg(rgba(accent_invert_bg()))
                            } else {
                                s.border_color(rgba(border_active()))
                            }
                        })
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if is_sel {
                            rgba(accent_invert_text())
                        } else {
                            rgba(text_secondary())
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_output_key = Some(k_clone.clone());
                            this.viewer_panel.update(cx, |vp, cx| {
                                vp.set_data(k_clone.clone(), Some(d_clone.clone()), cx);
                            });
                            cx.notify();
                        }))
                        .child(key.clone())
                        .child(
                            div()
                                .text_size(px(9.5))
                                .font_weight(gpui::FontWeight::NORMAL)
                                .text_color(if is_sel {
                                    rgba(accent_invert_text())
                                } else {
                                    rgba(text_muted())
                                })
                                .child(data.kind_label()),
                        )
                })
                .collect();
            Some(
                div()
                    .px(px(10.0))
                    .py(px(5.0))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(rgba(border_subtle()))
                    .bg(rgba(bg_app()))
                    .flex()
                    .flex_wrap()
                    .gap(px(5.0))
                    .children(pills),
            )
        });

        let problems_strip = has_problems.then(|| {
            div()
                .mx(px(10.0))
                .mt(px(8.0))
                .flex_shrink_0()
                .child(self.problems_view.clone())
        });

        let waiting_strip = (!has_problems)
            .then(|| {
                waiting_prompt.clone().map(|prompt| {
                    div()
                        .mx(px(10.0))
                        .mt(px(8.0))
                        .flex_shrink_0()
                        .child(self.render_waiting_inputs_card(&waiting_missing, prompt, cx))
                })
            })
            .flatten();

        let preview_is_stale = (has_problems
            || self
                .last_run
                .as_ref()
                .is_some_and(|r| !r.success || r.error.is_some()))
            && self.viewer_panel.read(cx).has_data();

        // Always-visible full-height live output area
        let viewer_min_h = if self.is_narrow_viewport { 64.0 } else { 220.0 };
        let viewer_area = if self.last_run.is_some() {
            div()
                .flex_1()
                .min_h(px(viewer_min_h))
                .w_full()
                .p(px(8.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .overflow_hidden()
                .when(preview_is_stale, |el| {
                    el.child(render_stale_preview_banner())
                })
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .when(preview_is_stale, |el| {
                            el.rounded(px(6.0))
                                .border_1()
                                .border_color(rgba(semantic_warn()))
                                .p(px(2.0))
                        })
                        .child(self.viewer_panel.clone()),
                )
        } else {
            div()
                .flex_1()
                .min_h(px(viewer_min_h))
                .w_full()
                .p(px(if self.is_narrow_viewport { 10.0 } else { 16.0 }))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgba(if self.missing_inputs_prompted && waiting_prompt.is_some() {
                            text_primary()
                        } else {
                            text_muted()
                        }))
                        .child(if self.is_running {
                            "Executing script…".to_owned()
                        } else if waiting_prompt.is_some() {
                            if self.missing_inputs_prompted {
                                Self::format_missing_inputs_summary(&waiting_missing)
                            } else {
                                "Preview updates automatically once required inputs are set."
                                    .to_owned()
                            }
                        } else {
                            "Live 3D output appears here as you code.".to_owned()
                        }),
                )
                .when(waiting_prompt.is_none(), |el| {
                    el.child(
                        div()
                            .id("code-live-run-cta")
                            .px_3()
                            .py_1p5()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(rgba(semantic_run_bg()))
                            .hover(|s| s.bg(rgba(semantic_run_hover())))
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(semantic_run_text()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.run_current_flow(window, cx);
                            }))
                            .child(if self.is_running { "Running…" } else { "Run (⌘↵)" }),
                    )
                })
        };

        let logs_strip = self.last_run.as_ref().and_then(|res| {
            if res.logs.is_empty() {
                return None;
            }
            Some(
                div()
                    .id("code-live-logs")
                    .occlude()
                    .max_h(px(76.0))
                    .overflow_y_scroll()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .flex_shrink_0()
                    .px(px(10.0))
                    .py(px(6.0))
                    .bg(rgba(bg_inset()))
                    .border_t_1()
                    .border_color(rgba(border_subtle()))
                    .font_family(FONT_MONO)
                    .text_size(px(10.5))
                    .text_color(rgba(text_secondary()))
                    .child(res.logs.join("\n")),
            )
        });

        let inputs_drawer = drawer_open.then(|| {
            div()
                .id("code-live-inputs-drawer")
                .occlude()
                .max_h(px(235.0))
                .overflow_y_scroll()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .flex_shrink_0()
                .p(px(10.0))
                .bg(rgba(bg_app()))
                .border_t_1()
                .border_color(rgba(border_strong()))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(text_muted()))
                                .child(format!("{inputs_heading} ({total_inputs})")),
                        )
                        .child(
                            div()
                                .id("code-live-inputs-close")
                                .cursor_pointer()
                                .text_size(px(10.5))
                                .text_color(rgba(text_muted()))
                                .hover(|s| s.text_color(rgba(text_primary())))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.code_inputs_drawer_open = false;
                                    cx.notify();
                                }))
                                .child("Hide"),
                        ),
                )
                .child(match focused_input_els {
                    Some(els) => div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .children(els)
                        .into_any_element(),
                    None => self.inputs_view.clone().into_any_element(),
                })
        });

        div()
            .id("code-mode-live-output")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgba(bg_panel()))
            .child(header)
            .children(output_bar)
            .children(problems_strip)
            .children(waiting_strip)
            .child(viewer_area)
            .children(logs_strip)
            .children(inputs_drawer)
            .into_any_element()
    }

    fn render_add_node_palette(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.add_menu.as_ref()?;
        let world_pos = menu.world_pos;
        let q = self.add_node_search_query.trim().to_ascii_lowercase();
        let active_cat = self.add_node_category;

        let mut cat_tabs: Vec<gpui::AnyElement> = Vec::new();
        {
            let is_all = active_cat.is_none();
            cat_tabs.push(
                div()
                    .id("add-cat-all")
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(3.0))
                    .cursor_pointer()
                    .bg(if is_all { rgba(bg_surface_active()) } else { rgba(bg_surface()) })
                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                    .border_1()
                    .border_color(if is_all { rgba(border_active()) } else { rgba(border_subtle()) })
                    .text_xs()
                    .text_color(if is_all { rgba(text_primary()) } else { rgba(text_secondary()) })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.add_node_category = None;
                        cx.notify();
                    }))
                    .child("All")
                    .into_any_element(),
            );
        }
        for &cat in NodeCategory::ALL {
            let is_active = active_cat == Some(cat);
            cat_tabs.push(
                div()
                    .id(SharedString::from(format!("add-cat-{}", cat.short_label())))
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(3.0))
                    .cursor_pointer()
                    .bg(if is_active { rgba(bg_surface_active()) } else { rgba(bg_surface()) })
                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                    .border_1()
                    .border_color(if is_active { rgba(border_active()) } else { rgba(border_subtle()) })
                    .text_xs()
                    .text_color(if is_active { rgba(text_primary()) } else { rgba(text_secondary()) })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.add_node_category = Some(cat);
                        cx.notify();
                    }))
                    .child(cat.short_label())
                    .into_any_element(),
            );
        }

        let mut sections: Vec<gpui::AnyElement> = Vec::new();
        let mut idx_counter = 0usize;
        for &cat in NodeCategory::ALL {
            if active_cat.is_some() && active_cat != Some(cat) {
                continue;
            }
            let matching: Vec<_> = NodeTemplate::CATALOG
                .iter()
                .filter(|m| m.category == cat)
                .filter(|m| {
                    q.is_empty()
                        || m.label.to_ascii_lowercase().contains(&q)
                        || m.description.to_ascii_lowercase().contains(&q)
                        || m.category.label().to_ascii_lowercase().contains(&q)
                })
                .collect();
            if matching.is_empty() {
                continue;
            }
            sections.push(
                div()
                    .pt_1p5()
                    .pb_0p5()
                    .px_1()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(text_muted()))
                    .child(cat.label().to_uppercase())
                    .into_any_element(),
            );
            for meta in matching {
                let tpl = meta.template;
                let item_id = idx_counter;
                idx_counter += 1;
                sections.push(
                    div()
                        .id(SharedString::from(format!("add-tpl-{item_id}")))
                        .px_2()
                        .py_1p5()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(bg_surface_hover())))
                        .flex()
                        .items_start()
                        .gap_2()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.add_node_from_template(tpl, world_pos, window, cx);
                        }))
                        .child(
                            div()
                                .mt(px(5.0))
                                .w(px(7.0))
                                .h(px(7.0))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(rgba(meta.accent_rgba)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(rgba(text_primary()))
                                        .child(meta.label),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgba(text_muted()))
                                        .truncate()
                                        .child(meta.description),
                                ),
                        )
                        .into_any_element(),
                );
            }
        }

        if sections.is_empty() {
            sections.push(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(rgba(text_muted()))
                    .child("No matching node templates.")
                    .into_any_element(),
            );
        }

        Some(
            div()
                .id("add-node-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.add_menu = None;
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.add_menu = None;
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("add-node-palette")
                        .absolute()
                        .left(px(menu.screen_pos.x.clamp(12.0, 660.0)))
                        .top(px(menu.screen_pos.y.clamp(52.0, 260.0)))
                        .w(px(348.0))
                        .max_h(px(500.0))
                        .p_2()
                        .rounded(px(8.0))
                        .bg(rgba(bg_overlay()))
                        .border_1()
                        .border_color(rgba(border_strong()))
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .occlude()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(text_primary()))
                                        .child("Add Flow Node"),
                                )
                                .child(
                                    div()
                                        .id("close-add-menu")
                                        .cursor_pointer()
                                        .text_color(rgba(text_muted()))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.add_menu = None;
                                            cx.notify();
                                        }))
                                        .child("×"),
                                ),
                        )
                        .child(Input::new(&self.add_node_search_input))
                        .child(div().flex().flex_wrap().gap_1().children(cat_tabs))
                        .child(
                            div()
                                .id("add-node-list-scroll")
                                .flex_1()
                                .max_h(px(320.0))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .children(sections),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_examples_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.examples_menu_open || self.samples.is_empty() {
            return None;
        }
        let items: Vec<_> = self
            .samples
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let is_active = self.active_sample_id.as_deref() == Some(entry.id.as_str());
                let entry_clone = entry.clone();
                div()
                    .id(SharedString::from(format!("example-opt-{i}-{}", entry.id)))
                    .px_2()
                    .py_1p5()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(if is_active {
                        rgba(bg_surface_active())
                    } else {
                        rgba(0x00000000)
                    })
                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_xs()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.examples_menu_open = false;
                        this.load_sample_entry(entry_clone.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .text_color(if is_active {
                                rgba(text_primary())
                            } else {
                                rgba(text_secondary())
                            })
                            .truncate()
                            .child(entry.name.clone()),
                    )
                    .children(is_active.then(|| {
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded_full()
                            .bg(rgba(semantic_ok()))
                    }))
            })
            .collect();

        let left_px = if is_web() { 112.0 } else { 118.0 };
        Some(
            div()
                .id("examples-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.examples_menu_open = false;
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.examples_menu_open = false;
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("examples-dropdown")
                        .absolute()
                        .left(px(left_px))
                        .top(px(48.0))
                        .w(px(260.0))
                        .max_h(px(360.0))
                        .p_2()
                        .rounded(px(6.0))
                        .bg(rgba(bg_overlay()))
                        .border_1()
                        .border_color(rgba(border_strong()))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .overflow_y_scroll()
                        .occlude()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .pb_1()
                                .mb_1()
                                .border_b_1()
                                .border_color(rgba(border_subtle()))
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(text_primary()))
                                        .child(format!("Examples ({})", self.samples.len())),
                                )
                                .child(
                                    div()
                                        .id("close-examples-menu")
                                        .cursor_pointer()
                                        .text_color(rgba(text_muted()))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.examples_menu_open = false;
                                            cx.notify();
                                        }))
                                        .child("×"),
                                ),
                        )
                        .children(items),
                )
                .into_any_element(),
        )
    }
}

trait DivCondExt: Sized {
    fn when(self, cond: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if cond { f(self) } else { self }
    }
    fn when_some<T>(self, opt: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match opt {
            Some(v) => f(self, v),
            None => self,
        }
    }
}
impl DivCondExt for gpui::Div {}
impl DivCondExt for gpui::Stateful<gpui::Div> {}

impl Render for FlowStudioView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vp_width: f32 = window.viewport_size().width.into();
        let is_narrow = vp_width > 0.0 && vp_width < 680.0;
        if is_narrow != self.is_narrow_viewport {
            self.is_narrow_viewport = is_narrow;
            if let Some(preset) = self.active_preset {
                let layout = build_preset_layout_for_width(
                    preset,
                    is_narrow,
                    &self.graph_panel,
                    &self.code_panel,
                    &self.inspect_panel,
                    &self.run_panel,
                );
                self.suppress_preset_clear = true;
                self.dock_area.update(cx, |area, cx| {
                    area.set_zoomed_out(window, cx);
                    area.set_center(layout, window, cx);
                });
                let entity = cx.entity();
                cx.defer(move |cx| {
                    entity.update(cx, |this, _| {
                        this.suppress_preset_clear = false;
                    });
                });
            }
        }

        if self.fp_immersive_mode {
            #[cfg(target_arch = "wasm32")]
            {
                let blocked = cx.has_active_drag() || self.reference_modal.is_some();
                self.viewer_panel.update(cx, |vp, _| {
                    vp.set_webgl_blocked(blocked);
                });
                crate::viewers::webgl_viewport::set_modal_occluded(self.reference_modal.is_some());
            }
            return self.render_fp_immersive_workspace(cx);
        }

        let add_palette = self.render_add_node_palette(cx);
        let examples_menu = self.render_examples_menu(cx);
        let reference_overlay = self.reference_modal.as_ref().map(|modal| {
            let vp_size = window.viewport_size();
            let w: f32 = vp_size.width.into();
            let h: f32 = vp_size.height.into();
            let weak = cx.entity().downgrade();
            render_reference_modal(
                modal,
                &self.reference_search_input,
                &self.doc_image_cache,
                w,
                h,
                Rc::new(move |action, window, cx| {
                    if let Some(studio) = weak.upgrade() {
                        studio.update(cx, |this, cx| {
                            this.handle_reference_modal_action(action, window, cx);
                        });
                    }
                }),
            )
        });

        #[cfg(target_arch = "wasm32")]
        {
            crate::viewers::webgl_viewport::set_modal_occluded(reference_overlay.is_some());
            // A maximised panel covers the others, and the 3D view would stay drawn on top of it.
            let covered = |kind: StudioPanelKind| {
                let area = self.dock_area.read(cx);
                area.is_zoomed()
                    && area
                        .layout(DockPlacement::Center)
                        .and_then(|t| t.find_panel_node(self.panel_id_for(kind)))
                        != area.zoomed_group()
            };
            let run_shown = self.panel_visibility.is_visible(StudioPanelKind::Run);
            let run_visible = run_shown && !covered(StudioPanelKind::Run);
            let inspect_visible = self.panel_visibility.is_visible(StudioPanelKind::Inspect)
                && !covered(StudioPanelKind::Inspect);
            let inspector_shows_viewer = inspect_visible && !run_shown && {
                let sel = &self.canvas.read(cx).graph.selection.nodes;
                sel.len() == 1
                    && sel.iter().next().is_some_and(|id| {
                        let sid = id.as_str();
                        self.flow
                            .find_node(sid)
                            .is_some_and(|n| {
                                matches!(n.node_type.as_str(), "output" | "preview" | "export")
                            })
                            && self
                                .last_run
                                .as_ref()
                                .is_some_and(|r| r.node_viewers.contains_key(sid))
                    })
            };
            let viewer_mounted =
                (run_visible && self.last_run.is_some()) || inspector_shows_viewer;
            let blocked = !viewer_mounted
                || add_palette.is_some()
                || examples_menu.is_some()
                || reference_overlay.is_some()
                || cx.has_active_drag();
            self.viewer_panel.update(cx, |vp, _| {
                vp.set_webgl_blocked(blocked);
            });
        }

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .font_family(FONT_SANS)
            .bg(rgba(bg_app()))
            .text_color(rgba(text_primary()))
            .on_key_down(cx.listener(Self::offer_key_to_canvas))
            .on_key_up(cx.listener(Self::offer_key_release_to_canvas))
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .child(self.dock_area.clone()),
            )
            .child({
                let status_dot = if !self.problems_view.read(cx).is_empty() {
                    Some(semantic_err())
                } else if self.workspace.waiting_prompt().is_some() {
                    if self.missing_inputs_prompted {
                        Some(semantic_warn())
                    } else {
                        None
                    }
                } else {
                    match &self.last_run {
                        Some(r) if r.success => Some(semantic_ok()),
                        Some(_) => Some(semantic_err()),
                        None => None,
                    }
                };
                let kbd_hint = |key: &'static str, label: &'static str| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .h(px(20.0))
                                .px(px(5.0))
                                .rounded(px(4.0))
                                .bg(rgba(bg_panel()))
                                .border_1()
                                .border_color(rgba(border_subtle()))
                                .flex()
                                .items_center()
                                .text_size(px(10.5))
                                .text_color(rgba(text_muted()))
                                .child(key),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgba(text_muted()))
                                .child(label),
                        )
                };
                div()
                    .h(px(30.0))
                    .px(px(if self.is_narrow_viewport { 10.0 } else { 16.0 }))
                    .bg(rgba(bg_app()))
                    .border_t_1()
                    .border_color(rgba(border_subtle()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .text_size(px(11.5))
                    .text_color(rgba(if self.missing_inputs_prompted && self.workspace.waiting_prompt().is_some() {
                        text_primary()
                    } else {
                        text_muted()
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .children(status_dot.map(|c| {
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(rgba(c))
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(SharedString::from(self.status.clone())),
                            ),
                    )
                    .children((!self.is_narrow_viewport).then(|| {
                        let in_code = self.active_preset == Some(WorkspacePreset::Code);
                        let mut hints = div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .flex_shrink_0();
                        if in_code {
                            hints = hints
                                .child(kbd_hint("F1 / ⌘K", "Docs"))
                                .child(kbd_hint("⌘F", "Find"))
                                .child(kbd_hint("⌘2", "Graph"))
                                .child(kbd_hint("⌘↵", "Run"));
                        } else {
                            hints = hints
                                .child(kbd_hint("F1 / ⌘K", "Docs"))
                                .child(kbd_hint("Space", "Pan"))
                                .child(kbd_hint("⌘1", "Code"))
                                .child(kbd_hint("⌘↵", "Run"));
                        }
                        hints
                    }))
            })
            .children(add_palette)
            .children(examples_menu)
            .children(reference_overlay)
    }
}

fn toolbar_seg_icon(
    id: &'static str,
    which: StudioIcon,
    enabled: bool,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let fg = if !enabled {
        text_disabled()
    } else if active {
        accent_invert_text()
    } else {
        text_secondary()
    };
    let el = div()
        .id(id)
        .w(px(32.0))
        .h(px(32.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(if active {
            rgba(accent_invert_bg())
        } else {
            rgba(0x00000000)
        })
        .child(icon(which, 14.0, fg));
    if enabled {
        el.cursor_pointer()
            .hover(move |s| {
                if active {
                    s.bg(rgba(accent_invert_bg()))
                } else {
                    s.bg(rgba(bg_surface()))
                }
            })
            .active(|s| s.opacity(0.8))
            .on_click(on_click)
    } else {
        el
    }
}

fn toolbar_icon_btn(
    id: &'static str,
    which: StudioIcon,
    enabled: bool,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let fg = if !enabled {
        text_disabled()
    } else if active {
        accent_invert_text()
    } else {
        text_secondary()
    };
    let el = div()
        .id(id)
        .w(px(32.0))
        .h(px(32.0))
        .flex_shrink_0()
        .rounded(px(6.0))
        .bg(if active {
            rgba(accent_invert_bg())
        } else {
            rgba(0x00000000)
        })
        .flex()
        .items_center()
        .justify_center()
        .child(icon(which, 14.0, fg));
    if enabled {
        el.cursor_pointer()
            .hover(move |s| {
                if active {
                    s.bg(rgba(accent_invert_bg()))
                } else {
                    s.bg(rgba(bg_surface()))
                }
            })
            .active(|s| s.opacity(0.8))
            .on_click(on_click)
    } else {
        el
    }
}

fn toolbar_btn_with_icon(
    id: &'static str,
    which: StudioIcon,
    label: &'static str,
    enabled: bool,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(accent_invert_bg())
    } else if enabled {
        rgba(bg_panel())
    } else {
        rgba(bg_panel())
    };
    let border = if active {
        rgba(accent_invert_bg())
    } else {
        rgba(border_subtle())
    };
    let fg = if active {
        accent_invert_text()
    } else if enabled {
        text_primary()
    } else {
        text_disabled()
    };
    let el = div()
        .id(id)
        .h(px(32.0))
        .flex_shrink_0()
        .whitespace_nowrap()
        .px(px(11.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgba(fg))
        .child(icon(which, 12.5, fg))
        .child(label);
    if enabled {
        el.cursor_pointer()
            .hover(move |s| {
                if active {
                    s.bg(rgba(accent_invert_bg()))
                } else {
                    s.border_color(rgba(border_active()))
                }
            })
            .active(|s| s.opacity(0.85))
            .on_click(on_click)
    } else {
        el
    }
}

fn flow_type_to_inline_widget(
    ft: &FlowType,
    val: Option<&Value>,
) -> Option<InlineInputWidget> {
    match ft {
        FlowType::Number {
            min,
            max,
            step,
            integer,
            default,
            ..
        } => {
            let v = val
                .and_then(Value::as_f64)
                .or(*default)
                .or(*min)
                .unwrap_or(0.0);
            let st = step.unwrap_or(1.0).max(0.01);
            let is_int = integer.unwrap_or(false) || (st - st.round()).abs() < 1e-6;
            Some(InlineInputWidget::Number {
                value: v,
                min: *min,
                max: *max,
                step: st,
                integer: is_int,
            })
        }
        FlowType::Boolean { default } => Some(InlineInputWidget::Boolean {
            value: val.and_then(Value::as_bool).or(*default).unwrap_or(false),
        }),
        FlowType::Enum {
            options, default, ..
        } => {
            let val_to_str = |v: &Value| -> String {
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            };
            let opt_strs: Vec<String> = options.iter().map(val_to_str).collect();
            let cur = val
                .map(val_to_str)
                .or_else(|| default.as_ref().map(val_to_str))
                .or_else(|| opt_strs.first().cloned())
                .unwrap_or_default();
            Some(InlineInputWidget::Choice {
                value: cur,
                options: opt_strs,
            })
        }
        FlowType::Block { default, .. } => Some(InlineInputWidget::Block {
            value: canonical_block_id(
                val.and_then(Value::as_str)
                    .or(default.as_deref())
                    .unwrap_or("minecraft:stone"),
            ),
        }),
        FlowType::String { default, .. } => Some(InlineInputWidget::Text {
            value: val
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| default.clone())
                .unwrap_or_default(),
        }),
        FlowType::Vec3 { default } => {
            let arr = val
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
            Some(InlineInputWidget::Vec3 { value: arr })
        }
        FlowType::Palette { default, .. } => {
            let preset = val
                .and_then(|v| {
                    v.as_str()
                        .or_else(|| v.get("preset").and_then(Value::as_str))
                })
                .or_else(|| {
                    default.as_ref().and_then(|d| {
                        d.as_str()
                            .or_else(|| d.get("preset").and_then(Value::as_str))
                    })
                })
                .unwrap_or("solid")
                .to_owned();
            Some(InlineInputWidget::Palette { preset })
        }
        FlowType::File { .. } | FlowType::Schematic { .. } | FlowType::Image { .. } => {
            let filename = val
                .and_then(|v| v.get("name").and_then(Value::as_str).or_else(|| v.as_str()))
                .map(str::to_owned);
            Some(InlineInputWidget::File { filename })
        }
        _ => None,
    }
}

/// Infer a live inline widget directly from a freshly typed `input.<method>('name', ...)` call
/// (so single-script flows work inline immediately even before input nodes exist on the canvas).
fn infer_widget_from_input_call(
    method: &str,
    call_src: &str,
    override_val: Option<&Value>,
) -> Option<InlineInputWidget> {
    let extract_num_prop = |key: &str| -> Option<f64> {
        let needle = format!("{key}:");
        let pos = call_src.find(&needle)?;
        let rest = call_src[pos + needle.len()..].trim_start();
        let tok: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
            .collect();
        tok.parse::<f64>().ok()
    };
    let extract_str_prop = |key: &str| -> Option<String> {
        let needle = format!("{key}:");
        let pos = call_src.find(&needle)?;
        let rest = call_src[pos + needle.len()..].trim_start();
        let q = rest.chars().next()?;
        if q != '\'' && q != '"' {
            return None;
        }
        let inner = &rest[1..];
        let end = inner.find(q)?;
        Some(inner[..end].to_owned())
    };
    let second_arg_raw = || -> Option<&str> {
        let open = call_src.find('(')?;
        let comma = call_src[open + 1..].find(',')?;
        let rest = call_src[open + 1 + comma + 1..].trim();
        Some(rest.trim_end_matches(')').trim())
    };
    let second_arg_str = || -> Option<String> {
        let rest = second_arg_raw()?;
        let q = rest.chars().next()?;
        if q != '\'' && q != '"' {
            return None;
        }
        let inner = &rest[1..];
        let end = inner.find(q)?;
        Some(inner[..end].to_owned())
    };

    match method {
        "slider" | "number" | "int" | "float" => {
            let min = extract_num_prop("min");
            let max = extract_num_prop("max");
            let step = extract_num_prop("step").unwrap_or(if method == "float" { 0.1 } else { 1.0 });
            let def = extract_num_prop("default").or_else(|| {
                second_arg_raw().and_then(|s| {
                    let tok: String = s
                        .chars()
                        .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
                        .collect();
                    tok.parse::<f64>().ok()
                })
            });
            let value = override_val
                .and_then(Value::as_f64)
                .or(def)
                .or(min)
                .unwrap_or(10.0);
            let integer = method == "int" || (step - step.round()).abs() < 1e-6;
            Some(InlineInputWidget::Number {
                value,
                min,
                max,
                step: step.max(0.01),
                integer,
            })
        }
        "toggle" | "bool" | "boolean" => {
            let def = call_src.contains("true");
            let value = override_val.and_then(Value::as_bool).unwrap_or(def);
            Some(InlineInputWidget::Boolean { value })
        }
        "block" => {
            let def = extract_str_prop("default")
                .or_else(second_arg_str)
                .unwrap_or_else(|| "minecraft:stone".to_owned());
            let value = canonical_block_id(
                override_val
                    .and_then(Value::as_str)
                    .unwrap_or(&def),
            );
            Some(InlineInputWidget::Block { value })
        }
        "choice" | "select" => {
            let mut options = Vec::new();
            if let (Some(lb), Some(rb)) = (call_src.find('['), call_src.find(']'))
                && rb > lb
            {
                let inner = &call_src[lb + 1..rb];
                for part in inner.split(',') {
                    let t = part.trim().trim_matches(|c| c == '\'' || c == '"');
                    if !t.is_empty() {
                        options.push(t.to_owned());
                    }
                }
            }
            let def = extract_str_prop("default")
                .or_else(|| options.first().cloned())
                .unwrap_or_default();
            let value = override_val
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or(def);
            Some(InlineInputWidget::Choice { value, options })
        }
        "text" | "string" | "username" => {
            let def = extract_str_prop("default")
                .or_else(second_arg_str)
                .unwrap_or_default();
            let value = override_val
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or(def);
            Some(InlineInputWidget::Text { value })
        }
        "vec3" => {
            let def = if let (Some(lb), Some(rb)) = (call_src.find('['), call_src.find(']'))
                && rb > lb
            {
                let nums: Vec<f64> = call_src[lb + 1..rb]
                    .split(',')
                    .filter_map(|s| s.trim().parse::<f64>().ok())
                    .collect();
                if nums.len() == 3 {
                    [nums[0], nums[1], nums[2]]
                } else {
                    [0.0, 0.0, 0.0]
                }
            } else {
                [0.0, 0.0, 0.0]
            };
            let value = override_val
                .and_then(Value::as_array)
                .filter(|a| a.len() == 3)
                .map(|a| {
                    [
                        a[0].as_f64().unwrap_or(0.0),
                        a[1].as_f64().unwrap_or(0.0),
                        a[2].as_f64().unwrap_or(0.0),
                    ]
                })
                .unwrap_or(def);
            Some(InlineInputWidget::Vec3 { value })
        }
        "palette" => {
            let def = extract_str_prop("preset").unwrap_or_else(|| "solid".to_owned());
            let preset = override_val
                .and_then(|v| {
                    v.as_str()
                        .or_else(|| v.get("preset").and_then(Value::as_str))
                })
                .map(str::to_owned)
                .unwrap_or(def);
            Some(InlineInputWidget::Palette { preset })
        }
        "file" | "schematic" | "build" | "image" => {
            let filename = override_val
                .and_then(|v| v.get("name").and_then(Value::as_str).or_else(|| v.as_str()))
                .map(str::to_owned);
            Some(InlineInputWidget::File { filename })
        }
        _ => None,
    }
}

/// Strip outer `"Node 'X' (id): runtime: "` and trailing `"(line N, col M)"` wrappers so
/// inline error pills beside the offending code line show the crisp core message.
fn render_stale_preview_chip() -> gpui::AnyElement {
    let warn = semantic_warn();
    let warn_bg = (warn & 0xffff_ff00) | 0x22;
    div()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(rgba(warn_bg))
        .border_1()
        .border_color(rgba(warn))
        .font_family(FONT_MONO)
        .text_size(px(9.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgba(warn))
        .child("STALE")
        .into_any_element()
}

fn render_stale_preview_banner() -> gpui::AnyElement {
    let warn = semantic_warn();
    let warn_bg = (warn & 0xffff_ff00) | 0x1e;
    let warn_border = (warn & 0xffff_ff00) | 0x88;
    div()
        .px(px(8.0))
        .py(px(5.0))
        .flex_shrink_0()
        .rounded(px(5.0))
        .bg(rgba(warn_bg))
        .border_1()
        .border_color(rgba(warn_border))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .child(
                    div()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(3.5))
                        .bg(rgba(warn))
                        .font_family(FONT_MONO)
                        .text_size(px(9.5))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgba(0x1614_12ff))
                        .child("STALE"),
                )
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_size(px(11.0))
                        .text_color(rgba(text_primary()))
                        .truncate()
                        .child("Showing last good preview — fix error to refresh"),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_workspace::{FlowWorkspace, WorkspaceCommand};

    #[test]
    fn studio_host_save_bridge_wires_flow_workspace_for_script_mode_inputs() {
        let mut flow = FlowDocument::from_json_str(
            r#"{
              "format": 3,
              "name": "Lantern Pillar",
              "nodes": [
                {
                  "id": "in_height",
                  "type": "input",
                  "position": { "x": 40, "y": 40 },
                  "data": {
                    "label": "Pillar height",
                    "value": 10,
                    "field": {
                      "name": "height",
                      "type": { "kind": "number", "integer": true, "min": 4, "max": 24, "default": 10 }
                    }
                  }
                },
                {
                  "id": "build",
                  "type": "code",
                  "position": { "x": 360, "y": 100 },
                  "data": {
                    "label": "Build pillar",
                    "code": "const height = input.slider('height', { min: 4, max: 24, default: 10 });\nreturn { schematic: Build.create('P') };",
                    "contract": {
                      "inputs": { "height": { "type": "int" } },
                      "outputs": { "schematic": { "type": "schematic" } }
                    }
                  }
                },
                {
                  "id": "out",
                  "type": "output",
                  "position": { "x": 720, "y": 120 },
                  "data": { "label": "Schematic", "portName": "schematic", "portType": "schematic" }
                }
              ],
              "edges": [
                { "id": "e1", "source": "in_height", "sourceHandle": "value", "target": "build", "targetHandle": "height" },
                { "id": "e2", "source": "build", "sourceHandle": "schematic", "target": "out", "targetHandle": "schematic" }
              ]
            }"#,
        )
        .unwrap();
        let mut workspace =
            FlowWorkspace::from_flow_document("web-flow", "Lantern Pillar", flow.clone());

        // Simulate website code edit without running debounce first.
        flow.find_node_mut("build")
            .unwrap()
            .set_code("const value = input.schematic(\"value\");\nreturn { schematic: Build.create('W') };".into());

        let payload = FlowStudioView::prepare_workspace_save_payload(
            &mut workspace,
            &mut flow,
            Some("build".into()),
        );
        let saved = FlowDocument::from_json_str(&payload.flow_json).unwrap();
        let fields: Vec<(String, String)> = saved
            .nodes
            .iter()
            .filter(|n| n.is_field_node())
            .filter_map(|n| {
                n.field()
                    .map(|f| (f.name.clone(), f.field_type.display_name()))
            })
            .collect();
        assert_eq!(fields, vec![("value".into(), "schematic".into())]);

        workspace.dispatch(WorkspaceCommand::MarkSaved {
            content: payload.content,
            revision: Some(1),
        });
        assert!(!workspace.is_dirty());

        // Workspace-level waiting rule: unset required schematic input waits quietly without running.
        assert_eq!(
            workspace.waiting_prompt().as_deref(),
            Some("Choose a schematic for value")
        );
        let run_events = workspace.dispatch(WorkspaceCommand::RequestRun);
        assert!(
            run_events
                .iter()
                .any(|e| matches!(e, flow_workspace::WorkspaceEvent::RunWaitingForInputs(_)))
        );
        assert!(workspace.all_problems().is_empty());
    }

    #[test]
    fn missing_inputs_summary_names_every_unset_required_input() {
        use flow_workspace::MissingRequiredInput;
        let single = vec![MissingRequiredInput {
            node_id: "n1".into(),
            name: "file".into(),
            label: "Schematic".into(),
            field_type: FlowType::File {
                accept: None,
                max_bytes: None,
                default: None,
            },
            prompt: "Choose a file for file".into(),
        }];
        assert_eq!(
            FlowStudioView::format_missing_inputs_summary(&single),
            "Missing required input: Schematic"
        );

        let multiple = vec![
            single[0].clone(),
            MissingRequiredInput {
                node_id: "n2".into(),
                name: "mask".into(),
                label: "   ".into(),
                field_type: FlowType::Image { default: None },
                prompt: "Choose an image for mask".into(),
            },
        ];
        assert_eq!(
            FlowStudioView::format_missing_inputs_summary(&multiple),
            "Missing required inputs: Schematic, mask"
        );
    }
}
