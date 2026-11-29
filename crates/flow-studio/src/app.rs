#[cfg(not(target_arch = "wasm32"))]
use gpui::PathPromptOptions;
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled,
    Window, div, px, rgba,
};
use gpui_component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_graph::{GraphCanvasEvent, GraphCanvasView, GraphHooks, NodeId, Vec2};
use serde_json::Value;
use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, RwLock};
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use crate::bundle::load_flow_bytes;
#[cfg(target_arch = "wasm32")]
use crate::bundle::pack_flow_bundle;
use crate::catalog::{PALETTE_PRESETS, PaletteChoice, canonical_block_id, catalog};
use crate::code_editor::{
    EditorNodeContext, PortHint, ScriptDiagnosticsSummary, active_signature_hint,
    analyze_flow_script, configure_flow_editor,
};
use crate::flow_doc::{
    FlowDocument, FlowField, FlowType, InterfaceItem, InterfaceKind, NodeTemplate,
    create_node_from_template, extract_node_ports, is_field_visible, merge_fields,
    normalize_interface, rename_section, reorder_interface_item, reorder_section_member,
    toggle_output_section_bundle, unmerge_section, validate_field_name,
};
use crate::host::{InitialContext, SampleEntry, is_web};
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
use crate::theme::*;
use crate::viewers::ViewerData;
#[cfg(not(target_arch = "wasm32"))]
use crate::viewers::decode_artifact_file;
#[cfg(target_arch = "wasm32")]
use crate::viewers::decode_artifact_bytes;
use crate::viewers::panel::ViewerPanelView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RightTab {
    Inspector,
    ToolForm,
    Viewers,
}

#[derive(Clone, Debug)]
struct AddNodeMenuState {
    screen_pos: Vec2,
    world_pos: Vec2,
}

pub struct FlowStudioView {
    flow: FlowDocument,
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
    // Editor & Inspector inputs
    code_input: Entity<EditorState>,
    editor_node_ctx: Arc<RwLock<EditorNodeContext>>,
    editor_diag_summary: ScriptDiagnosticsSummary,
    editor_soft_wrap: bool,
    value_input: Entity<InputState>,
    block_search_input: Entity<InputState>,
    field_name_input: Entity<InputState>,
    field_label_input: Entity<InputState>,
    section_label_input: Entity<InputState>,
    editing_code_node: Option<String>,
    editing_value_node: Option<String>,
    editing_section_id: Option<String>,
    field_name_error: Option<String>,
    block_search_query: String,
    suppress_editor_sync: bool,
    // Studio UI state
    active_tab: RightTab,
    sidebar_width: f32,
    sidebar_resizing: Option<(Pixels, f32)>,
    selected_output_key: Option<String>,
    add_menu: Option<AddNodeMenuState>,
    examples_menu_open: bool,
    auto_run: bool,
    run_generation: u64,
    is_running: bool,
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
        };
        let studio = Self::new_from_context(placeholder, window, cx);
        // Prefetch Schemat.io's vanilla Minecraft /pack.zip in background so the 3D WebGL2
        // schematic viewer uses authentic vanilla block textures (with instant procedural fallback).
        cx.spawn(async move |this, cx| {
            if crate::viewers::schematic::prefetch_web_resource_pack().await {
                let _ = this.update(cx, |studio, cx| {
                    studio.viewer_panel.update(cx, |_, cx| cx.notify());
                    cx.notify();
                });
            }
        })
        .detach();
        if crate::host::has_bridge() {
            cx.spawn_in(window, async move |this, cx| {
                let ctx = crate::host::web_get_initial_context().await;
                let _ = this.update_in(cx, |studio, window, cx| {
                    studio.apply_initial_context(ctx, window, cx);
                });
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
        let section_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Section title"));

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
                    cx.notify();
                }
                GraphCanvasEvent::NodeDoubleClicked(_id) => {
                    this.add_menu = None;
                    this.examples_menu_open = false;
                    this.active_tab = RightTab::Inspector;
                    this.sync_inspector_from_selection(window, cx);
                    cx.notify();
                }
                GraphCanvasEvent::SectionCollapseToggled { .. } => {
                    sync_graph_to_flow(&canvas.read(cx).graph, &this.projection, &mut this.flow);
                    cx.notify();
                }
                GraphCanvasEvent::CanvasContextMenu {
                    screen_pos,
                    world_pos,
                } => {
                    this.examples_menu_open = false;
                    this.add_menu = Some(AddNodeMenuState {
                        screen_pos: *screen_pos,
                        world_pos: *world_pos,
                    });
                    cx.notify();
                }
                GraphCanvasEvent::NodeContextMenu { .. } => {
                    this.add_menu = None;
                    this.examples_menu_open = false;
                    this.active_tab = RightTab::Inspector;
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
            if matches!(event, InputEvent::Change)
                && !this.suppress_editor_sync
                && let Some(node_id) = this.editing_code_node.clone()
            {
                let updated = input.read(cx).value().to_string();
                let unchanged = this
                    .flow
                    .find_node(&node_id)
                    .and_then(|n| n.code())
                    .is_some_and(|cur| cur == updated);
                if unchanged {
                    return;
                }
                if let Some(node) = this.flow.find_node_mut(&node_id) {
                    node.set_code(updated);
                    this.mark_dirty();
                    this.refresh_code_preview(&node_id, cx);
                    this.refresh_code_diagnostics(cx);
                }
            }
        })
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

        let mut studio = Self {
            flow,
            active_sample_id: initial.active_sample_id,
            #[cfg(not(target_arch = "wasm32"))]
            source_path: initial.source_path,
            flow_id: initial.flow_id,
            can_edit: initial.can_edit,
            samples: initial.samples,
            projection,
            canvas,
            viewer_panel,
            code_input,
            editor_node_ctx,
            editor_diag_summary: ScriptDiagnosticsSummary::default(),
            editor_soft_wrap: true,
            value_input,
            block_search_input,
            field_name_input,
            field_label_input,
            section_label_input,
            editing_code_node: None,
            editing_value_node: None,
            editing_section_id: None,
            field_name_error: None,
            block_search_query: String::new(),
            suppress_editor_sync: false,
            active_tab: RightTab::ToolForm,
            sidebar_width: 460.0,
            sidebar_resizing: None,
            selected_output_key: None,
            add_menu: None,
            examples_menu_open: false,
            auto_run: false,
            run_generation: 0,
            is_running: false,
            is_saving: false,
            dirty: false,
            last_run: None,
            input_file_previews: HashMap::new(),
            #[cfg(target_arch = "wasm32")]
            uploaded_files: HashMap::new(),
            status,
        };
        studio.sync_inspector_from_selection(window, cx);
        studio
    }

    #[cfg(target_arch = "wasm32")]
    fn apply_initial_context(
        &mut self,
        ctx: InitialContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                    let target_canvas_node = studio
                        .projection
                        .member_to_section
                        .get(&node_id)
                        .map(|(sec_id, _)| sec_id.clone())
                        .unwrap_or_else(|| node_id.clone());
                    studio.canvas.update(cx, |c, cx| {
                        c.graph
                            .selection
                            .select_only_node(NodeId::new(target_canvas_node));
                        cx.notify();
                    });
                    studio.active_tab = RightTab::Inspector;
                    studio.sync_inspector_from_selection(window, cx);
                    cx.notify();
                }
            });
        })
    }

    fn reproject_canvas(&mut self, fit_view: bool, cx: &mut Context<Self>) {
        let (graph, map) = project_flow_to_graph_with_run(&self.flow, self.last_run.as_ref());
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
    }

    fn refresh_code_diagnostics(&mut self, cx: &mut Context<Self>) {
        let node_ctx = self
            .editor_node_ctx
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let (diags, summary) = {
            let state = self.code_input.read(cx);
            analyze_flow_script(state.text(), &node_ctx)
        };
        self.editor_diag_summary = summary;
        self.code_input.update(cx, |editor, cx| {
            let rope = editor.text().clone();
            if let Some(set) = editor.diagnostics_mut() {
                set.reset(&rope);
                set.extend(diags);
            }
            cx.notify();
        });
    }

    fn handle_sidebar_resize_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((start_x, start_w)) = self.sidebar_resizing else {
            return;
        };
        let dx: f32 = (start_x - event.position.x).into();
        let win_w: f32 = window.viewport_size().width.into();
        let max_w = (win_w - 260.0).clamp(480.0, 1120.0);
        let next_w = (start_w + dx).clamp(320.0, max_w);
        if (next_w - self.sidebar_width).abs() >= 0.5 {
            self.sidebar_width = next_w;
            cx.notify();
        }
    }

    fn handle_sidebar_resize_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_resizing.take().is_some() {
            cx.notify();
        }
    }

    fn toggle_sidebar_width(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let win_w: f32 = window.viewport_size().width.into();
        let wide_target = (win_w * 0.54).clamp(640.0, 860.0);
        if self.sidebar_width >= 580.0 {
            self.sidebar_width = 460.0;
        } else {
            self.sidebar_width = wide_target;
        }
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
        self.flow = doc;
        self.active_sample_id = sample_id;
        self.dirty = false;
        self.last_run = None;
        self.selected_output_key = None;
        self.editing_code_node = None;
        self.editing_value_node = None;
        self.editing_section_id = None;
        self.add_menu = None;
        self.examples_menu_open = false;
        self.input_file_previews.clear();
        #[cfg(target_arch = "wasm32")]
        {
            self.uploaded_files.clear();
            crate::host::notify_flow_meta_changed(&self.flow.name, false);
        }
        self.viewer_panel.update(cx, |vp, cx| {
            vp.set_data(String::new(), None, cx);
        });
        self.reproject_canvas(true, cx);
        self.sync_inspector_from_selection(window, cx);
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

        self.field_name_error = None;
        self.editing_code_node = None;
        self.editing_value_node = None;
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
            }
            return;
        }

        // Check if this node has a live decoded viewer (output, preview, export, or traced node)
        if let Some(viewer) = self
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
            if node.node_type == "code" {
                let code = node.code().unwrap_or("").to_owned();
                let ports = extract_node_ports(&node);
                if let Ok(mut guard) = self.editor_node_ctx.write() {
                    *guard = EditorNodeContext {
                        node_id: id.clone(),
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
                self.editing_code_node = Some(id);
                if self.code_input.read(cx).value().as_ref() != code.as_str() {
                    self.suppress_editor_sync = true;
                    self.code_input.update(cx, |input, cx| {
                        input.set_value(code, window, cx);
                    });
                    self.suppress_editor_sync = false;
                }
                self.refresh_code_diagnostics(cx);
                return;
            }
            if node.is_field_node() {
                let val_str = node
                    .effective_value()
                    .map(|v| match v {
                        Value::String(s) => s,
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                let (fname, flabel) = node
                    .field()
                    .map(|f| (f.name, f.label.unwrap_or_default()))
                    .unwrap_or_default();
                self.editing_value_node = Some(id);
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
                self.suppress_editor_sync = false;
            }
        }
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
                    let preview = decode_artifact_bytes(&picked.bytes, &picked.name, &ext).ok();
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
        self.active_tab = RightTab::Inspector;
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
        let json = match self.flow.to_json_pretty() {
            Ok(s) => s,
            Err(err) => {
                self.status = format!("Serialize failed: {err}");
                cx.notify();
                return;
            }
        };
        self.is_saving = true;
        self.status = "Saving flow...".to_owned();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let outcome = crate::host::web_save_flow(&json).await;
            let _ = this.update(cx, |studio, cx| {
                studio.is_saving = false;
                if outcome.ok {
                    if let Some(id) = outcome.flow_id {
                        studio.flow_id = Some(id);
                    }
                    studio.dirty = false;
                    crate::host::notify_flow_meta_changed(&studio.flow.name, false);
                }
                studio.status = outcome.message;
                cx.notify();
            });
        })
        .detach();
    }

    fn schedule_auto_run_if_enabled(&mut self, cx: &mut Context<Self>) {
        if !self.auto_run {
            return;
        }
        self.run_generation = self.run_generation.wrapping_add(1);
        let run_gen = self.run_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |studio, cx| {
                if studio.auto_run && studio.run_generation == run_gen {
                    studio.run_current_flow_with_gen(run_gen, false, cx);
                }
            });
        })
        .detach();
    }

    fn run_current_flow(&mut self, cx: &mut Context<Self>) {
        self.run_generation = self.run_generation.wrapping_add(1);
        let run_gen = self.run_generation;
        self.run_current_flow_with_gen(run_gen, true, cx);
    }

    fn apply_run_result(&mut self, result: FlowRunResult, cx: &mut Context<Self>) {
        // Ignore stale results if a newer auto-run superseded this generation
        if result.generation != self.run_generation {
            return;
        }
        self.is_running = false;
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
        self.last_run = Some(result);
        self.reproject_canvas(false, cx);
        cx.notify();
    }

    fn run_current_flow_with_gen(
        &mut self,
        run_gen: u64,
        switch_to_viewers: bool,
        cx: &mut Context<Self>,
    ) {
        sync_graph_to_flow(&self.canvas.read(cx).graph, &self.projection, &mut self.flow);

        let flow_snapshot = self.flow.clone();
        self.is_running = true;
        if switch_to_viewers {
            self.active_tab = RightTab::Viewers;
        }
        self.status = format!("Running {}...", flow_snapshot.name);
        cx.notify();

        #[cfg(not(target_arch = "wasm32"))]
        {
            let task = cx
                .background_executor()
                .spawn(async move { run_flow_sync(&flow_snapshot, run_gen) });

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
            let inputs_json = crate::host::collect_inputs_json(&flow_snapshot);
            let mut file_inputs = Vec::new();
            for node in &flow_snapshot.nodes {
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
            cx.spawn(async move |this, cx| {
                let result =
                    crate::host::web_run_flow(&flow_snapshot, &inputs_json, &file_inputs, run_gen)
                        .await;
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
                            .text_color(rgba(TEXT_PRIMARY))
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
                                    .bg(rgba(SEMANTIC_MODIFIED)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgba(TEXT_MUTED))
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
                                    .bg(rgba(BG_SURFACE))
                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                    .border_1()
                                    .border_color(rgba(BORDER_CONTROL))
                                    .text_xs()
                                    .text_color(rgba(TEXT_SECONDARY))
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
                                    .bg(rgba(BG_SURFACE))
                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                    .border_1()
                                    .border_color(rgba(BORDER_CONTROL))
                                    .text_xs()
                                    .text_color(rgba(TEXT_PRIMARY))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.promote_node_value_to_default(&nid_promote, cx);
                                    }))
                                    .child("Set Default"),
                            )
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(TEXT_MUTED))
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

                let mut box_el = div().flex().flex_col().gap_1p5().child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-dec-{node_id}")))
                                .px_2()
                                .py_0p5()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(rgba(BG_SURFACE))
                                .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                .border_1()
                                .border_color(rgba(BORDER_CONTROL))
                                .text_xs()
                                .text_color(rgba(TEXT_PRIMARY))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_node_value(&nid_dec, clamp_val(cur - step_v), cx);
                                }))
                                .child("−"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .px_2()
                                .py_0p5()
                                .rounded(px(4.0))
                                .bg(rgba(BG_INSET))
                                .border_1()
                                .border_color(rgba(BORDER_CONTROL))
                                .flex()
                                .justify_center()
                                .font_family(FONT_MONO)
                                .text_xs()
                                .text_color(rgba(TEXT_PRIMARY))
                                .child(if is_int {
                                    format!("{}", cur.round() as i64)
                                } else {
                                    format!("{cur:.2}")
                                }),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-inc-{node_id}")))
                                .px_2()
                                .py_0p5()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(rgba(BG_SURFACE))
                                .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                .border_1()
                                .border_color(rgba(BORDER_CONTROL))
                                .text_xs()
                                .text_color(rgba(TEXT_PRIMARY))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_node_value(&nid_inc, clamp_val(cur + step_v), cx);
                                }))
                                .child("+"),
                        ),
                );

                if show_slider && let (Some(a), Some(b)) = (lo, hi) && b > a {
                    // 10 clickable stop segments for silky instant scrubbing across min..max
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
                                .h(px(5.0))
                                .cursor_pointer()
                                .bg(if filled {
                                    rgba(SLIDER_FILL)
                                } else {
                                    rgba(SLIDER_TRACK)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_node_value(&nid_s, clamp_val(target), cx);
                                }))
                        })
                        .collect();
                    box_el = box_el.child(
                        div()
                            .w_full()
                            .rounded_full()
                            .overflow_hidden()
                            .flex()
                            .flex_row()
                            .gap(px(1.0))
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
                                rgba(SWITCH_ON_TRACK)
                            } else {
                                rgba(SWITCH_OFF_TRACK)
                            })
                            .border_1()
                            .border_color(if cur {
                                rgba(SWITCH_ON_TRACK)
                            } else {
                                rgba(BORDER_CONTROL)
                            })
                            .flex()
                            .items_center()
                            .justify_end()
                            .when(!cur, |el| el.justify_start())
                            .child(div().w(px(12.0)).h(px(12.0)).rounded_full().bg(rgba(SWITCH_KNOB))),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if cur {
                                rgba(TEXT_PRIMARY)
                            } else {
                                rgba(TEXT_MUTED)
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
                                rgba(BG_SURFACE_ACTIVE)
                            } else {
                                rgba(BG_SURFACE)
                            })
                            .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                            .border_color(if active {
                                rgba(BORDER_ACTIVE)
                            } else {
                                rgba(BORDER_CONTROL)
                            })
                            .text_xs()
                            .text_color(if active {
                                rgba(TEXT_PRIMARY)
                            } else {
                                rgba(TEXT_SECONDARY)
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
                                rgba(BG_SURFACE_ACTIVE)
                            } else {
                                rgba(BG_SURFACE)
                            })
                            .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                            .border_color(if active {
                                rgba(BORDER_ACTIVE)
                            } else {
                                rgba(BORDER_CONTROL)
                            })
                            .text_xs()
                            .text_color(if active {
                                rgba(TEXT_PRIMARY)
                            } else {
                                rgba(TEXT_SECONDARY)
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
                                    .bg(rgba(SEMANTIC_OK))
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
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_CONTROL))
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
                                    .text_color(rgba(TEXT_MUTED))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_node_value(&nid_dec, serde_json::json!(dec_v), cx);
                                    }))
                                    .child("−"),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(TEXT_PRIMARY))
                                    .child(format!("{}:{:.0}", axes[axis], cur[axis])),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "{id_prefix}-v3i-{node_id}-{axis}"
                                    )))
                                    .cursor_pointer()
                                    .text_color(rgba(TEXT_MUTED))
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
                let [r, g, b] = cat.block_rgb(&current_id);
                let cur_swatch = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff;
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
                                rgba(BG_SURFACE_ACTIVE)
                            } else {
                                rgba(BG_SURFACE)
                            })
                            .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                            .border_color(if is_cur {
                                rgba(BORDER_ACTIVE)
                            } else {
                                rgba(BORDER_SUBTLE)
                            })
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_node_value(&nid_b, Value::String(picked.clone()), cx);
                            }))
                            .child(
                                div()
                                    .w(px(10.0))
                                    .h(px(10.0))
                                    .rounded(px(2.0))
                                    .bg(rgba(entry.swatch_rgba())),
                            )
                            .child(
                                div()
                                    .text_color(if is_cur {
                                        rgba(TEXT_PRIMARY)
                                    } else {
                                        rgba(TEXT_SECONDARY)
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
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_CONTROL))
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .w(px(12.0))
                                    .h(px(12.0))
                                    .rounded(px(2.0))
                                    .bg(rgba(cur_swatch)),
                            )
                            .child(div().text_color(rgba(TEXT_PRIMARY)).child(current_id)),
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
                                rgba(BG_SURFACE_ACTIVE)
                            } else {
                                rgba(BG_SURFACE)
                            })
                            .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                            .border_color(if active {
                                rgba(BORDER_ACTIVE)
                            } else {
                                rgba(BORDER_CONTROL)
                            })
                            .text_xs()
                            .text_color(if active {
                                rgba(TEXT_PRIMARY)
                            } else {
                                rgba(TEXT_SECONDARY)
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
                            .text_color(rgba(TEXT_MUTED))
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
                                    .bg(rgba(BG_SURFACE))
                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                    .border_1()
                                    .border_color(rgba(BORDER_CONTROL))
                                    .text_xs()
                                    .text_color(rgba(TEXT_PRIMARY))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.prompt_input_file(nid_pick.clone(), cx);
                                    }))
                                    .child("Choose File..."),
                            )
                            .children(attached_label.as_ref().map(|_| {
                                div()
                                    .id(SharedString::from(format!("{id_prefix}-fclr-{node_id}")))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(rgba(SEMANTIC_ERR_BG))
                                    .border_1()
                                    .border_color(rgba(SEMANTIC_ERR_BORDER))
                                    .text_xs()
                                    .text_color(rgba(SEMANTIC_ERR_TEXT))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.clear_input_file(&nid_clr, cx);
                                    }))
                                    .child("Clear")
                            })),
                    )
                    .children(attached_label.map(|fname| {
                        div()
                            .text_xs()
                            .text_color(rgba(TEXT_SECONDARY))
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
                                .bg(rgba(ACCENT_INVERT_BG))
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(ACCENT_INVERT_TEXT))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let txt = this.value_input.read(cx).value().to_string();
                                    this.set_node_value(&nid_apply, Value::String(txt), cx);
                                }))
                                .child("Apply"),
                        )
                        .into_any_element()
                } else {
                    let nid_sel = nid.clone();
                    div()
                        .id(SharedString::from(format!("{id_prefix}-strsel-{node_id}")))
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgba(BG_INSET))
                        .border_1()
                        .border_color(rgba(BORDER_CONTROL))
                        .text_xs()
                        .text_color(if cur.is_empty() {
                            rgba(TEXT_MUTED)
                        } else {
                            rgba(TEXT_PRIMARY)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.canvas.update(cx, |c, cx| {
                                c.graph.selection.select_only_node(NodeId::new(nid_sel.clone()));
                                cx.notify();
                            });
                            this.active_tab = RightTab::Inspector;
                            this.sync_inspector_from_selection(window, cx);
                            cx.notify();
                        }))
                        .child(if cur.is_empty() {
                            "(click to edit text)".to_owned()
                        } else {
                            cur
                        })
                        .into_any_element()
                }
            }
            _ => div()
                .text_xs()
                .text_color(rgba(TEXT_MUTED))
                .child(
                    effective_val
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "—".to_owned()),
                )
                .into_any_element(),
        };

        div()
            .p_2()
            .rounded(px(6.0))
            .bg(rgba(BG_SURFACE))
            .border_1()
            .border_color(if is_overridden {
                rgba(BORDER_STRONG)
            } else {
                rgba(BORDER_SUBTLE)
            })
            .flex()
            .flex_col()
            .gap_1p5()
            .child(header_row)
            .children(field.description.as_ref().filter(|d| !d.is_empty()).map(|d| {
                div()
                    .text_xs()
                    .text_color(rgba(TEXT_MUTED))
                    .child(d.clone())
            }))
            .child(control)
            .into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_undo = self.canvas.read(cx).commands.can_undo();
        let can_redo = self.canvas.read(cx).commands.can_redo();
        let snap_on = self.canvas.read(cx).graph.snap_to_grid;
        let selected_nodes: Vec<String> = self
            .canvas
            .read(cx)
            .graph
            .selection
            .nodes
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        let selected_section = if selected_nodes.len() == 1
            && self.projection.section_members.contains_key(&selected_nodes[0])
        {
            Some(selected_nodes[0].clone())
        } else {
            None
        };

        let web_mode = is_web();
        let run_tool_id = self.flow_id.clone();
        let has_samples = !self.samples.is_empty();
        let examples_open = self.examples_menu_open;

        div()
            .h(px(44.0))
            .w_full()
            .px_3()
            .bg(rgba(BG_PANEL))
            .border_b_1()
            .border_color(rgba(BORDER_SUBTLE))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                // Left: back button (web), flow title, compact Examples dropdown trigger
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .flex_shrink(1.0)
                    .children(web_mode.then(|| {
                        toolbar_btn(
                            "btn-web-back",
                            "← Tools",
                            true,
                            false,
                            cx.listener(|_, _, _, _| {
                                #[cfg(target_arch = "wasm32")]
                                crate::host::navigate("/");
                            }),
                        )
                    }))
                    .child(
                        div()
                            .max_w(px(180.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_sm()
                            .text_color(rgba(TEXT_PRIMARY))
                            .truncate()
                            .child(if self.dirty && web_mode {
                                format!("{} •", self.flow.name)
                            } else if web_mode && !self.flow.name.is_empty() {
                                self.flow.name.clone()
                            } else {
                                "Flow Studio".to_owned()
                            }),
                    )
                    .children(has_samples.then(|| {
                        div()
                            .flex_shrink_0()
                            .w(px(1.0))
                            .h(px(16.0))
                            .bg(rgba(BORDER_SUBTLE))
                    }))
                    .children(has_samples.then(|| {
                        toolbar_btn(
                            "btn-examples-menu",
                            if examples_open {
                                "Examples ↑"
                            } else {
                                "Examples ↓"
                            },
                            true,
                            examples_open,
                            cx.listener(|this, _, _, cx| {
                                this.examples_menu_open = !this.examples_menu_open;
                                if this.examples_menu_open {
                                    this.add_menu = None;
                                }
                                cx.notify();
                            }),
                        )
                    })),
            )
            .child(
                // Center/right: editing controls (shrinkable) + pinned flush-right Run cluster
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_1p5()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .overflow_hidden()
                            .min_w_0()
                            .child(toolbar_btn(
                                "btn-add-node",
                                "+ Node",
                                true,
                                self.add_menu.is_some(),
                                cx.listener(|this, _, _, cx| {
                                    this.examples_menu_open = false;
                                    if this.add_menu.is_some() {
                                        this.add_menu = None;
                                    } else {
                                        let vp = this.canvas.read(cx).viewport;
                                        let world_pos = vp.screen_to_world(Vec2::new(360.0, 220.0));
                                        this.add_menu = Some(AddNodeMenuState {
                                            screen_pos: Vec2::new(24.0, 56.0),
                                            world_pos,
                                        });
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(toolbar_btn(
                                "btn-undo",
                                "Undo",
                                can_undo,
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas.update(cx, |c, cx| c.undo(cx));
                                }),
                            ))
                            .child(toolbar_btn(
                                "btn-redo",
                                "Redo",
                                can_redo,
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas.update(cx, |c, cx| c.redo(cx));
                                }),
                            ))
                            .child(toolbar_btn(
                                "btn-fit",
                                "Fit",
                                true,
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas.update(cx, |c, cx| {
                                        c.fit_to_content();
                                        cx.notify();
                                    });
                                }),
                            ))
                            .child(toolbar_btn(
                                "btn-snap",
                                if snap_on { "Snap: ON" } else { "Snap" },
                                true,
                                snap_on,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas.update(cx, |c, cx| c.toggle_snap_to_grid(cx));
                                }),
                            ))
                            .child(toolbar_btn(
                                "btn-frame",
                                "+Frame",
                                true,
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas
                                        .update(cx, |c, cx| c.add_frame_around_selection("Stage", cx));
                                }),
                            ))
                            .child(toolbar_btn(
                                "btn-reroute",
                                "+Reroute",
                                true,
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas.update(cx, |c, cx| c.add_reroute_at_center(cx));
                                }),
                            ))
                            .child(toolbar_btn(
                                "btn-merge",
                                "Merge",
                                selected_nodes.len() >= 2,
                                false,
                                cx.listener(|this, _, _, cx| this.merge_selected_nodes(cx)),
                            ))
                            .child({
                                let sec = selected_section.clone();
                                toolbar_btn(
                                    "btn-unmerge",
                                    "Unmerge",
                                    sec.is_some(),
                                    false,
                                    cx.listener(move |this, _, _, cx| {
                                        if let Some(id) = &sec {
                                            this.unmerge_section_by_id(id, cx);
                                        }
                                    }),
                                )
                            })
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(1.0))
                                    .h(px(16.0))
                                    .bg(rgba(BORDER_SUBTLE)),
                            )
                            .children(web_mode.then(|| {
                                toolbar_btn(
                                    "btn-web-save",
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
                                toolbar_btn(
                                    "btn-save-json",
                                    "Save .json",
                                    true,
                                    false,
                                    cx.listener(|this, _, _, cx| this.save_export(false, cx)),
                                )
                            }))
                            .child(toolbar_btn(
                                "btn-save-flow",
                                if web_mode { ".flow" } else { "Save .flow" },
                                true,
                                false,
                                cx.listener(|this, _, _, cx| this.save_export(true, cx)),
                            ))
                            .children(run_tool_id.filter(|_| web_mode).map(|id| {
                                toolbar_btn(
                                    "btn-web-run-tool",
                                    "Run Tool",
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
                                toolbar_btn(
                                    "btn-web-docs",
                                    "Docs",
                                    true,
                                    false,
                                    cx.listener(|_, _, _, _| {
                                        #[cfg(target_arch = "wasm32")]
                                        crate::host::open_docs();
                                    }),
                                )
                            })),
                    )
                    .child(
                        // Pinned flush-right run cluster: never shrinks or clips at 1280-1500px
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(1.0))
                                    .h(px(16.0))
                                    .bg(rgba(BORDER_SUBTLE)),
                            )
                            .child(
                                div()
                                    .id("btn-autorun")
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .bg(if self.auto_run {
                                        rgba(BG_SURFACE_ACTIVE)
                                    } else {
                                        rgba(BG_SURFACE)
                                    })
                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                    .border_color(if self.auto_run {
                                        rgba(BORDER_ACTIVE)
                                    } else {
                                        rgba(BORDER_CONTROL)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .text_color(if self.auto_run {
                                        rgba(TEXT_PRIMARY)
                                    } else {
                                        rgba(TEXT_SECONDARY)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.auto_run = !this.auto_run;
                                        this.status = if this.auto_run {
                                            "Auto-run enabled (debounced 250ms on input changes)"
                                                .to_owned()
                                        } else {
                                            "Auto-run disabled".to_owned()
                                        };
                                        if this.auto_run {
                                            this.run_current_flow(cx);
                                        } else {
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded_full()
                                            .bg(if self.auto_run {
                                                rgba(SEMANTIC_OK)
                                            } else {
                                                rgba(TEXT_DISABLED)
                                            }),
                                    )
                                    .child("Auto-run"),
                            )
                            .child(
                                div()
                                    .id("btn-run-flow")
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .px_3()
                                    .py_1()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .bg(if self.is_running {
                                        rgba(BG_SURFACE_ACTIVE)
                                    } else {
                                        rgba(SEMANTIC_RUN_BG)
                                    })
                                    .hover(|s| {
                                        if self.is_running {
                                            s.bg(rgba(BG_SURFACE_ACTIVE))
                                        } else {
                                            s.bg(rgba(SEMANTIC_RUN_HOVER))
                                        }
                                    })
                                    .border_color(if self.is_running {
                                        rgba(SEMANTIC_WARN)
                                    } else {
                                        rgba(SEMANTIC_RUN_BG)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if self.is_running {
                                        rgba(TEXT_PRIMARY)
                                    } else {
                                        rgba(SEMANTIC_RUN_TEXT)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| this.run_current_flow(cx)))
                                    .children(self.is_running.then(|| {
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded_full()
                                            .bg(rgba(SEMANTIC_WARN))
                                    }))
                                    .child(if self.is_running {
                                        "Running..."
                                    } else {
                                        "Run Flow"
                                    }),
                            ),
                    ),
            )
    }

    fn render_inspector_tab(&self, cx: &Context<Self>) -> gpui::AnyElement {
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
                .unwrap_or("Select any node or section card on the canvas to inspect or edit it.")
                .to_owned();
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
                        .text_color(rgba(TEXT_PRIMARY))
                        .child(self.flow.name.clone()),
                )
                .child(div().text_xs().text_color(rgba(TEXT_SECONDARY)).child(desc))
                .child(
                    div()
                        .p_2()
                        .rounded(px(6.0))
                        .bg(rgba(BG_INSET))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_xs()
                        .text_color(rgba(TEXT_SECONDARY))
                        .child(format!("Format: {}", self.flow.format))
                        .child(format!("Nodes: {}", self.flow.nodes.len()))
                        .child(format!("Edges: {}", self.flow.edges.len()))
                        .child("Right-click the canvas to insert new nodes, or switch to Tool Form to tweak inputs live."),
                )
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
                        .text_color(rgba(TEXT_PRIMARY))
                        .child(format!("{} nodes selected", selected.len())),
                )
                .child(
                    div()
                        .id("inspector-merge-btn")
                        .px_3()
                        .py_2()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgba(ACCENT_INVERT_BG))
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(ACCENT_INVERT_TEXT))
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
                                            .justify_end()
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
                                                    .bg(rgba(BG_SURFACE))
                                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                                    .border_1()
                                                    .border_color(rgba(BORDER_CONTROL))
                                                    .text_xs()
                                                    .text_color(rgba(TEXT_SECONDARY))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if reorder_section_member(
                                                            &mut this.flow,
                                                            &sid_up,
                                                            idx,
                                                            -1,
                                                        ) {
                                                            this.reproject_canvas(false, cx);
                                                        }
                                                    }))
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
                                                    .bg(rgba(BG_SURFACE))
                                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                                    .border_1()
                                                    .border_color(rgba(BORDER_CONTROL))
                                                    .text_xs()
                                                    .text_color(rgba(TEXT_SECONDARY))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if reorder_section_member(
                                                            &mut this.flow,
                                                            &sid_dn,
                                                            idx,
                                                            1,
                                                        ) {
                                                            this.reproject_canvas(false, cx);
                                                        }
                                                    }))
                                                    .child("↓"),
                                            ),
                                    ),
                            )
                        } else {
                            Some(
                                div()
                                    .p_2()
                                    .rounded(px(6.0))
                                    .bg(rgba(BG_INSET))
                                    .border_1()
                                    .border_color(rgba(BORDER_SUBTLE))
                                    .text_xs()
                                    .text_color(rgba(TEXT_PRIMARY))
                                    .child(node.label()),
                            )
                        }
                    })
                    .collect();

                return div()
                    .flex_1()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(TEXT_SECONDARY))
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
                                        rgba(BG_SURFACE_ACTIVE)
                                    } else {
                                        rgba(BG_SURFACE)
                                    })
                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                    .border_color(if emit_on {
                                        rgba(BORDER_ACTIVE)
                                    } else {
                                        rgba(BORDER_CONTROL)
                                    })
                                    .text_xs()
                                    .text_color(if emit_on {
                                        rgba(TEXT_PRIMARY)
                                    } else {
                                        rgba(TEXT_SECONDARY)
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
                                        rgba(BG_SURFACE_ACTIVE)
                                    } else {
                                        rgba(BG_SURFACE)
                                    })
                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                    .border_color(if bundle_on {
                                        rgba(BORDER_ACTIVE)
                                    } else {
                                        rgba(BORDER_CONTROL)
                                    })
                                    .text_xs()
                                    .text_color(if bundle_on {
                                        rgba(TEXT_PRIMARY)
                                    } else {
                                        rgba(TEXT_SECONDARY)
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
                                    .bg(rgba(SEMANTIC_ERR_BG))
                                    .border_1()
                                    .border_color(rgba(SEMANTIC_ERR_BORDER))
                                    .text_xs()
                                    .text_color(rgba(SEMANTIC_ERR_TEXT))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.unmerge_section_by_id(&sec_id_unmerge, cx);
                                    }))
                                    .child("Unmerge"),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .overflow_hidden()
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
                .text_color(rgba(TEXT_MUTED))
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

        let mut panel = div()
            .flex_1()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(TEXT_PRIMARY))
                            .child(node.label()),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(3.0))
                            .bg(rgba(BG_SURFACE))
                            .border_1()
                            .border_color(rgba(BORDER_CONTROL))
                            .text_xs()
                            .text_color(rgba(TEXT_SECONDARY))
                            .child(node.node_type.clone()),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgba(TEXT_MUTED))
                    .child(port_summary),
            );

        if node.node_type == "code" {
            let diag = self.editor_diag_summary;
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
                    SEMANTIC_ERR,
                )
            } else if diag.warnings > 0 {
                (format!("{} warn", diag.warnings), SEMANTIC_WARN)
            } else {
                ("OK".to_owned(), SEMANTIC_OK)
            };

            let sig_hint = {
                let st = self.code_input.read(cx);
                let src = st.value();
                active_signature_hint(src.as_ref(), st.cursor())
            };
            let wrap_on = self.editor_soft_wrap;
            let is_wide = self.sidebar_width >= 580.0;

            panel = panel
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgba(TEXT_MUTED))
                                        .child("TypeScript / Psychoscript"),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(3.0))
                                        .bg(rgba(BG_SURFACE))
                                        .border_1()
                                        .border_color(rgba(BORDER_SUBTLE))
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .text_xs()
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
                                .gap_1()
                                .child(
                                    div()
                                        .id("code-btn-suggest")
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(3.0))
                                        .cursor_pointer()
                                        .bg(rgba(BG_SURFACE))
                                        .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                        .border_1()
                                        .border_color(rgba(BORDER_CONTROL))
                                        .text_xs()
                                        .text_color(rgba(TEXT_SECONDARY))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.code_input.update(cx, |editor, cx| {
                                                editor.focus(window, cx);
                                                editor.show_completions(window, cx);
                                            });
                                        }))
                                        .child("Suggest"),
                                )
                                .child(
                                    div()
                                        .id("code-btn-wrap")
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(3.0))
                                        .cursor_pointer()
                                        .bg(if wrap_on {
                                            rgba(BG_SURFACE_ACTIVE)
                                        } else {
                                            rgba(BG_SURFACE)
                                        })
                                        .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                        .border_1()
                                        .border_color(if wrap_on {
                                            rgba(BORDER_ACTIVE)
                                        } else {
                                            rgba(BORDER_CONTROL)
                                        })
                                        .text_xs()
                                        .text_color(if wrap_on {
                                            rgba(TEXT_PRIMARY)
                                        } else {
                                            rgba(TEXT_SECONDARY)
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.editor_soft_wrap = !this.editor_soft_wrap;
                                            let next = this.editor_soft_wrap;
                                            this.code_input.update(cx, |editor, cx| {
                                                editor.set_soft_wrap(next, window, cx);
                                            });
                                            cx.notify();
                                        }))
                                        .child("Wrap"),
                                )
                                .child(
                                    div()
                                        .id("code-btn-wide")
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(3.0))
                                        .cursor_pointer()
                                        .bg(if is_wide {
                                            rgba(BG_SURFACE_ACTIVE)
                                        } else {
                                            rgba(BG_SURFACE)
                                        })
                                        .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                        .border_1()
                                        .border_color(if is_wide {
                                            rgba(BORDER_ACTIVE)
                                        } else {
                                            rgba(BORDER_CONTROL)
                                        })
                                        .text_xs()
                                        .text_color(if is_wide {
                                            rgba(TEXT_PRIMARY)
                                        } else {
                                            rgba(TEXT_SECONDARY)
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_sidebar_width(window, cx);
                                        }))
                                        .child(if is_wide { "Narrow →" } else { "← Wide" }),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h(px(360.0))
                        .child(Editor::new(&self.code_input).h_full()),
                )
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .bg(rgba(BG_INSET))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .text_xs()
                        .when(sig_hint.is_some(), |el| el.font_family(FONT_MONO))
                        .text_color(if sig_hint.is_some() {
                            rgba(TEXT_PRIMARY)
                        } else {
                            rgba(TEXT_MUTED)
                        })
                        .truncate()
                        .child(sig_hint.unwrap_or_else(|| {
                            "Ctrl+Space: autocomplete • Tab: accept ghost hint • Hover: docs • Cmd/Ctrl+F: find"
                                .to_owned()
                        })),
                );
        } else if matches!(node.node_type.as_str(), "output" | "preview" | "export") {
            let has_viewer = self
                .last_run
                .as_ref()
                .is_some_and(|r| r.node_viewers.contains_key(&sel_id));
            if has_viewer {
                panel = panel.child(div().flex_1().child(self.viewer_panel.clone()));
            } else {
                panel = panel.child(
                    div()
                        .p_3()
                        .rounded(px(6.0))
                        .bg(rgba(BG_INSET))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .text_xs()
                        .text_color(rgba(TEXT_MUTED))
                        .child("Click \"Run Flow\" to decode and inspect live schematics, images, heightmaps, and data for this node."),
                );
            }
        } else if node.is_field_node()
            && let Some(field) = node.field()
        {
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
                    let active = cur_kind == k || (k == "number" && cur_kind == "int") || (k == "boolean" && cur_kind == "bool");
                    div()
                        .id(SharedString::from(format!("fkind-{k}")))
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .border_1()
                        .bg(if active {
                            rgba(BG_SURFACE_ACTIVE)
                        } else {
                            rgba(BG_SURFACE)
                        })
                        .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                        .border_color(if active {
                            rgba(BORDER_ACTIVE)
                        } else {
                            rgba(BORDER_CONTROL)
                        })
                        .text_xs()
                        .text_color(if active {
                            rgba(TEXT_PRIMARY)
                        } else {
                            rgba(TEXT_SECONDARY)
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
                                    "boolean" => FlowType::Boolean { default: Some(false) },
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
                                        options: vec![Value::String("a".into()), Value::String("b".into())],
                                        labels: None,
                                        default: Some(Value::String("a".into())),
                                    },
                                    "set" => FlowType::Set {
                                        options: vec!["a".into(), "b".into()],
                                        labels: None,
                                        default: Some(vec![]),
                                    },
                                    "vec3" => FlowType::Vec3 { default: Some([0.0, 0.0, 0.0]) },
                                    _ => FlowType::File {
                                        accept: None,
                                        max_bytes: None,
                                        default: None,
                                    },
                                };
                                n.set_field(&f);
                                n.reset_to_default();
                                this.reproject_canvas(false, cx);
                                this.sync_inspector_from_selection(window, cx);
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
                .child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(TEXT_MUTED))
                                .child("FIELD AUTHORING (FORMAT 3)"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().text_xs().text_color(rgba(TEXT_MUTED)).child("Contract Key (name):"))
                                .child(Input::new(&self.field_name_input))
                                .children(self.field_name_error.as_ref().map(|e| {
                                    div().text_xs().text_color(rgba(SEMANTIC_ERR)).child(e.clone())
                                })),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().text_xs().text_color(rgba(TEXT_MUTED)).child("Label:"))
                                .child(Input::new(&self.field_label_input)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().text_xs().text_color(rgba(TEXT_MUTED)).child("Type Kind:"))
                                .child(div().flex().flex_wrap().gap_1().children(kind_pills)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    div()
                                        .id("field-toggle-req")
                                        .px_2()
                                        .py_0p5()
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .border_1()
                                        .bg(if req_on { rgba(BG_SURFACE_ACTIVE) } else { rgba(BG_SURFACE) })
                                        .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                        .border_color(if req_on { rgba(BORDER_ACTIVE) } else { rgba(BORDER_CONTROL) })
                                        .text_xs()
                                        .text_color(if req_on { rgba(TEXT_PRIMARY) } else { rgba(TEXT_SECONDARY) })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(n) = this.flow.find_node_mut(&nid_req)
                                                && let Some(mut f) = n.field()
                                            {
                                                f.required = if req_on { None } else { Some(true) };
                                                n.set_field(&f);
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
                                                .bg(rgba(SEMANTIC_OK))
                                        }))
                                        .child("Required"),
                                )
                                .child(
                                    div()
                                        .id("field-toggle-adv")
                                        .px_2()
                                        .py_0p5()
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .border_1()
                                        .bg(if adv_on { rgba(BG_SURFACE_ACTIVE) } else { rgba(BG_SURFACE) })
                                        .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                        .border_color(if adv_on { rgba(BORDER_ACTIVE) } else { rgba(BORDER_CONTROL) })
                                        .text_xs()
                                        .text_color(if adv_on { rgba(TEXT_PRIMARY) } else { rgba(TEXT_SECONDARY) })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(n) = this.flow.find_node_mut(&nid_adv)
                                                && let Some(mut f) = n.field()
                                            {
                                                f.advanced = if adv_on { None } else { Some(true) };
                                                n.set_field(&f);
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
                                                .bg(rgba(SEMANTIC_OK))
                                        }))
                                        .child("Advanced"),
                                ),
                        )
                        .children(field.when.as_ref().map(|w| {
                            div()
                                .text_xs()
                                .text_color(rgba(SEMANTIC_WARN))
                                .child(format!(
                                    "Condition: when {} {}{}",
                                    w.field,
                                    w.is.as_ref().map(|v| format!("== {v}")).unwrap_or_default(),
                                    w.not.as_ref().map(|v| format!("!= {v}")).unwrap_or_default()
                                ))
                        })),
                );
        } else {
            let pretty = serde_json::to_string_pretty(&node.data).unwrap_or_default();
            panel = panel.child(
                div()
                    .flex_1()
                    .p_2()
                    .rounded(px(6.0))
                    .bg(rgba(BG_INSET))
                    .border_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .font_family(FONT_MONO)
                    .text_xs()
                    .text_color(rgba(TEXT_SECONDARY))
                    .overflow_hidden()
                    .child(pretty),
            );
        }

        panel.into_any_element()
    }

    fn render_tool_form_tab(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let iface = self.flow.normalized_interface();
        let eff_vals = self.flow.effective_input_values();

        let input_els: Vec<_> = iface
            .inputs
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| match item {
                InterfaceItem::Field(r) => {
                    let node = self.flow.find_node(&r.field)?;
                    let field = node.field()?;
                    if !is_field_visible(&field, &eff_vals) {
                        return None;
                    }
                    Some(
                        self.render_typed_field_widget(
                            &node.id,
                            &field,
                            node.effective_value(),
                            node.is_overridden(),
                            node.input_file_path(),
                            "form",
                            cx,
                        )
                        .into_any_element(),
                    )
                }
                InterfaceItem::Section { section } => {
                    let emit_on = section.emit_object == Some(true);
                    let sid_emit = section.id.clone();
                    let sid_unmerge = section.id.clone();
                    let member_els: Vec<_> = section
                        .items
                        .iter()
                        .filter_map(|r| {
                            let node = self.flow.find_node(&r.field)?;
                            let field = node.field()?;
                            if !is_field_visible(&field, &eff_vals) {
                                return None;
                            }
                            Some(self.render_typed_field_widget(
                                &node.id,
                                &field,
                                node.effective_value(),
                                node.is_overridden(),
                                node.input_file_path(),
                                "form",
                                cx,
                            ))
                        })
                        .collect();

                    if member_els.is_empty() {
                        return None;
                    }

                    Some(
                        div()
                            .p_2()
                            .rounded(px(6.0))
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgba(TEXT_PRIMARY))
                                            .child(section.label.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!("tf-up-{idx}")))
                                                    .px_1p5()
                                                    .rounded(px(3.0))
                                                    .cursor_pointer()
                                                    .bg(rgba(BG_SURFACE))
                                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                                    .border_1()
                                                    .border_color(rgba(BORDER_CONTROL))
                                                    .text_xs()
                                                    .text_color(rgba(TEXT_SECONDARY))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if reorder_interface_item(
                                                            &mut this.flow,
                                                            InterfaceKind::Inputs,
                                                            idx,
                                                            -1,
                                                        ) {
                                                            this.reproject_canvas(false, cx);
                                                        }
                                                    }))
                                                    .child("↑"),
                                            )
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!("tf-dn-{idx}")))
                                                    .px_1p5()
                                                    .rounded(px(3.0))
                                                    .cursor_pointer()
                                                    .bg(rgba(BG_SURFACE))
                                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                                    .border_1()
                                                    .border_color(rgba(BORDER_CONTROL))
                                                    .text_xs()
                                                    .text_color(rgba(TEXT_SECONDARY))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if reorder_interface_item(
                                                            &mut this.flow,
                                                            InterfaceKind::Inputs,
                                                            idx,
                                                            1,
                                                        ) {
                                                            this.reproject_canvas(false, cx);
                                                        }
                                                    }))
                                                    .child("↓"),
                                            )
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "tf-emit-{}",
                                                        section.id
                                                    )))
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(px(3.0))
                                                    .cursor_pointer()
                                                    .border_1()
                                                    .bg(if emit_on {
                                                        rgba(BG_SURFACE_ACTIVE)
                                                    } else {
                                                        rgba(BG_SURFACE)
                                                    })
                                                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                                    .border_color(if emit_on {
                                                        rgba(BORDER_ACTIVE)
                                                    } else {
                                                        rgba(BORDER_CONTROL)
                                                    })
                                                    .text_xs()
                                                    .text_color(if emit_on {
                                                        rgba(TEXT_PRIMARY)
                                                    } else {
                                                        rgba(TEXT_SECONDARY)
                                                    })
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.toggle_section_emit_object(
                                                            &sid_emit, cx,
                                                        );
                                                    }))
                                                    .child("{ }"),
                                            )
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "tf-unm-{}",
                                                        section.id
                                                    )))
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(px(3.0))
                                                    .cursor_pointer()
                                                    .bg(rgba(SEMANTIC_ERR_BG))
                                                    .border_1()
                                                    .border_color(rgba(SEMANTIC_ERR_BORDER))
                                                    .text_xs()
                                                    .text_color(rgba(SEMANTIC_ERR_TEXT))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.unmerge_section_by_id(
                                                            &sid_unmerge, cx,
                                                        );
                                                    }))
                                                    .child("Unmerge"),
                                            ),
                                    ),
                            )
                            .children(member_els)
                            .into_any_element(),
                    )
                }
            })
            .collect();

        let output_els: Vec<_> = iface
            .outputs
            .iter()
            .map(|item| match item {
                InterfaceItem::Field(r) => {
                    let lbl = self
                        .flow
                        .find_node(&r.field)
                        .map(|n| n.label())
                        .unwrap_or_else(|| r.field.clone());
                    let summary = self
                        .last_run
                        .as_ref()
                        .and_then(|run| run.node_viewers.get(&r.field))
                        .map(|v| format!(" — {}", v.short_summary()))
                        .unwrap_or_default();
                    div()
                        .p_2()
                        .rounded(px(6.0))
                        .bg(rgba(BG_SURFACE))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(rgba(SEMANTIC_OK)),
                        )
                        .child(
                            div()
                                .text_color(rgba(TEXT_PRIMARY))
                                .child(format!("{lbl}{summary}")),
                        )
                }
                InterfaceItem::Section { section } => {
                    let bundle_on = section.bundle.as_deref() == Some("zip");
                    let sid_b = section.id.clone();
                    div()
                        .p_2()
                        .rounded(px(6.0))
                        .bg(rgba(BG_SURFACE))
                        .border_1()
                        .border_color(rgba(BORDER_SUBTLE))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .text_color(rgba(TEXT_PRIMARY))
                                .child(format!("{} ({} outputs)", section.label, section.items.len())),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("tf-zip-{}", section.id)))
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(3.0))
                                .cursor_pointer()
                                .border_1()
                                .bg(if bundle_on { rgba(BG_SURFACE_ACTIVE) } else { rgba(BG_SURFACE) })
                                .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                                .border_color(if bundle_on { rgba(BORDER_ACTIVE) } else { rgba(BORDER_CONTROL) })
                                .text_color(if bundle_on { rgba(TEXT_PRIMARY) } else { rgba(TEXT_SECONDARY) })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    toggle_output_section_bundle(&mut this.flow, &sid_b);
                                    this.reproject_canvas(false, cx);
                                    cx.notify();
                                }))
                                .child(if bundle_on { "zip: ON" } else { "zip" }),
                        )
                }
            })
            .collect();

        div()
            .id("tool-form-scroll")
            .flex_1()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .overflow_y_scroll()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(TEXT_MUTED))
                    .child("TOOL INPUTS (LIVE INTERFACE)"),
            )
            .child(div().flex().flex_col().gap_2().children(input_els))
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(TEXT_MUTED))
                    .child("OUTPUTS"),
            )
            .child(div().flex().flex_col().gap_1().children(output_els))
            .into_any_element()
    }

    fn render_viewers_tab(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let Some(res) = &self.last_run else {
            return div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(if self.is_running {
                    rgba(SEMANTIC_WARN)
                } else {
                    rgba(TEXT_MUTED)
                })
                .child(if self.is_running {
                    "Executing flow via @flow/runtime (--out-dir --trace --json)..."
                } else {
                    "Click \"Run Flow\" (or enable Auto-run) to execute the graph and inspect live 3D schematics, images, heightmaps, tables, and JSON outputs."
                })
                .into_any_element();
        };

        let stats_banner = if let Some(stats) = &res.stats {
            format!(
                "Nodes: {} • Compile: {:.1}ms • Run: {:.1}ms • Total: {:.1}ms • #{}",
                stats.node_count, stats.compile_ms, stats.run_ms, stats.total_ms, stats.hash
            )
        } else {
            format!("Runner: {}", res.runner_label)
        };

        let output_pills: Vec<_> = res
            .output_viewers
            .iter()
            .map(|(key, data)| {
                let is_sel = self.selected_output_key.as_deref() == Some(key.as_str());
                let k_clone = key.clone();
                let d_clone = data.clone();
                div()
                    .id(SharedString::from(format!("out-pill-{key}")))
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .border_1()
                    .bg(if is_sel {
                        rgba(ACCENT_INVERT_BG)
                    } else {
                        rgba(BG_SURFACE)
                    })
                    .hover(|s| {
                        if is_sel {
                            s.bg(rgba(ACCENT_INVERT_BG))
                        } else {
                            s.bg(rgba(BG_SURFACE_HOVER))
                        }
                    })
                    .border_color(if is_sel {
                        rgba(ACCENT_INVERT_BG)
                    } else {
                        rgba(BORDER_CONTROL)
                    })
                    .text_xs()
                    .font_weight(if is_sel {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(if is_sel {
                        rgba(ACCENT_INVERT_TEXT)
                    } else {
                        rgba(TEXT_SECONDARY)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_output_key = Some(k_clone.clone());
                        this.viewer_panel.update(cx, |vp, cx| {
                            vp.set_data(k_clone.clone(), Some(d_clone.clone()), cx);
                        });
                        cx.notify();
                    }))
                    .child(format!("{key} ({})", data.kind_label()))
            })
            .collect();

        div()
            .id("viewers-tab-scroll")
            .flex_1()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .overflow_y_scroll()
            .child(
                div()
                    .p_2()
                    .rounded(px(6.0))
                    .bg(if res.success {
                        rgba(SEMANTIC_OK_BG)
                    } else {
                        rgba(SEMANTIC_ERR_BG)
                    })
                    .border_1()
                    .border_color(if self.is_running {
                        rgba(SEMANTIC_WARN)
                    } else if res.success {
                        rgba(SEMANTIC_OK_BORDER)
                    } else {
                        rgba(SEMANTIC_ERR_BORDER)
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_xs()
                    .text_color(rgba(TEXT_PRIMARY))
                    .child(div().truncate().child(stats_banner))
                    .children(self.is_running.then(|| {
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(3.0))
                            .bg(rgba(BG_SURFACE_ACTIVE))
                            .border_1()
                            .border_color(rgba(SEMANTIC_WARN))
                            .text_xs()
                            .text_color(rgba(TEXT_PRIMARY))
                            .child("Updating...")
                    })),
            )
            .children(res.error.as_ref().map(|err| {
                div()
                    .p_2()
                    .rounded(px(6.0))
                    .bg(rgba(SEMANTIC_ERR_BG))
                    .border_1()
                    .border_color(rgba(SEMANTIC_ERR_BORDER))
                    .text_xs()
                    .text_color(rgba(SEMANTIC_ERR_TEXT))
                    .child(err.clone())
            }))
            .child(div().flex().flex_wrap().gap_1().children(output_pills))
            .child(div().flex_1().child(self.viewer_panel.clone()))
            .children((!res.logs.is_empty()).then(|| {
                div()
                    .p_2()
                    .rounded(px(6.0))
                    .bg(rgba(BG_INSET))
                    .border_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .text_xs()
                    .text_color(rgba(TEXT_SECONDARY))
                    .child(res.logs.join("\n"))
            }))
            .into_any_element()
    }

    fn render_add_node_palette(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.add_menu.as_ref()?;
        let world_pos = menu.world_pos;
        let items: Vec<_> = NodeTemplate::ALL
            .iter()
            .enumerate()
            .map(|(i, &(tpl, label, cat))| {
                div()
                    .id(SharedString::from(format!("add-tpl-{i}")))
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_node_from_template(tpl, world_pos, window, cx);
                    }))
                    .child(div().text_color(rgba(TEXT_PRIMARY)).child(label))
                    .child(div().text_color(rgba(TEXT_MUTED)).child(cat))
            })
            .collect();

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
                        .left(px(menu.screen_pos.x.clamp(12.0, 720.0)))
                        .top(px(menu.screen_pos.y.clamp(52.0, 420.0)))
                        .w(px(230.0))
                        .p_2()
                        .rounded(px(6.0))
                        .bg(rgba(BG_OVERLAY))
                        .border_1()
                        .border_color(rgba(BORDER_STRONG))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .pb_1()
                                .mb_1()
                                .border_b_1()
                                .border_color(rgba(BORDER_SUBTLE))
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(TEXT_PRIMARY))
                                        .child("Add Flow Node"),
                                )
                                .child(
                                    div()
                                        .id("close-add-menu")
                                        .cursor_pointer()
                                        .text_color(rgba(TEXT_MUTED))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.add_menu = None;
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
                        rgba(BG_SURFACE_ACTIVE)
                    } else {
                        rgba(0x00000000)
                    })
                    .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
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
                                rgba(TEXT_PRIMARY)
                            } else {
                                rgba(TEXT_SECONDARY)
                            })
                            .truncate()
                            .child(entry.name.clone()),
                    )
                    .children(is_active.then(|| {
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded_full()
                            .bg(rgba(SEMANTIC_OK))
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
                        .bg(rgba(BG_OVERLAY))
                        .border_1()
                        .border_color(rgba(BORDER_STRONG))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .overflow_y_scroll()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .pb_1()
                                .mb_1()
                                .border_b_1()
                                .border_color(rgba(BORDER_SUBTLE))
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(TEXT_PRIMARY))
                                        .child(format!("Examples ({})", self.samples.len())),
                                )
                                .child(
                                    div()
                                        .id("close-examples-menu")
                                        .cursor_pointer()
                                        .text_color(rgba(TEXT_MUTED))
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
}
impl DivCondExt for gpui::Div {}

impl Render for FlowStudioView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab_btn = |id: &'static str,
                       label: &'static str,
                       tab: RightTab,
                       active: RightTab,
                       cx: &mut Context<Self>| {
            let is_active = tab == active;
            div()
                .id(id)
                .flex_1()
                .py_2()
                .cursor_pointer()
                .flex()
                .justify_center()
                .text_xs()
                .font_weight(if is_active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::NORMAL
                })
                .bg(rgba(BG_PANEL))
                .hover(|s| s.bg(rgba(BG_SURFACE)))
                .border_b_2()
                .border_color(if is_active {
                    rgba(TAB_ACTIVE_INDICATOR)
                } else {
                    rgba(BORDER_SUBTLE)
                })
                .text_color(if is_active {
                    rgba(TEXT_PRIMARY)
                } else {
                    rgba(TEXT_MUTED)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active_tab = tab;
                    cx.notify();
                }))
                .child(label)
        };

        let right_content = match self.active_tab {
            RightTab::Inspector => self.render_inspector_tab(cx).into_any_element(),
            RightTab::ToolForm => self.render_tool_form_tab(cx).into_any_element(),
            RightTab::Viewers => self.render_viewers_tab(cx).into_any_element(),
        };

        let add_palette = self.render_add_node_palette(cx);
        let examples_menu = self.render_examples_menu(cx);

        #[cfg(target_arch = "wasm32")]
        {
            let inspector_shows_viewer = self.active_tab == RightTab::Inspector && {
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
                (self.active_tab == RightTab::Viewers && self.last_run.is_some())
                    || inspector_shows_viewer;
            let blocked = !viewer_mounted || add_palette.is_some() || examples_menu.is_some();
            self.viewer_panel.update(cx, |vp, _| {
                vp.set_webgl_blocked(blocked);
            });
        }

        let sidebar_w = self.sidebar_width;
        let is_resizing_sidebar = self.sidebar_resizing.is_some();
        let sidebar_wide = sidebar_w >= 580.0;

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .font_family(FONT_SANS)
            .bg(rgba(BG_APP))
            .text_color(rgba(TEXT_PRIMARY))
            .on_mouse_move(cx.listener(Self::handle_sidebar_resize_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_sidebar_resize_up))
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(div().flex_1().min_w(px(240.0)).h_full().child(self.canvas.clone()))
                    .child(
                        // Draggable vertical split handle (double-click toggles wide/compact)
                        div()
                            .id("sidebar-resize-handle")
                            .w(px(6.0))
                            .flex_shrink_0()
                            .h_full()
                            .cursor_col_resize()
                            .flex()
                            .justify_center()
                            .bg(rgba(BG_APP))
                            .hover(|s| s.bg(rgba(BG_SURFACE)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                                    if event.click_count >= 2 {
                                        this.toggle_sidebar_width(window, cx);
                                    } else {
                                        this.sidebar_resizing =
                                            Some((event.position.x, this.sidebar_width));
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .w(px(if is_resizing_sidebar { 2.0 } else { 1.0 }))
                                    .h_full()
                                    .bg(if is_resizing_sidebar {
                                        rgba(TAB_ACTIVE_INDICATOR)
                                    } else {
                                        rgba(BORDER_SUBTLE)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .w(px(sidebar_w))
                            .flex_shrink_0()
                            .h_full()
                            .bg(rgba(BG_PANEL))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_stretch()
                                    .child(
                                        div()
                                            .id("sidebar-toggle-width")
                                            .px_2()
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .bg(rgba(BG_PANEL))
                                            .hover(|s| {
                                                s.bg(rgba(BG_SURFACE))
                                                    .text_color(rgba(TEXT_PRIMARY))
                                            })
                                            .border_b_2()
                                            .border_r_1()
                                            .border_color(rgba(BORDER_SUBTLE))
                                            .text_xs()
                                            .text_color(rgba(TEXT_MUTED))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_sidebar_width(window, cx);
                                            }))
                                            .child(if sidebar_wide { "→" } else { "←" }),
                                    )
                                    .child(tab_btn(
                                        "tab-toolform",
                                        "Tool Form",
                                        RightTab::ToolForm,
                                        self.active_tab,
                                        cx,
                                    ))
                                    .child(tab_btn(
                                        "tab-inspector",
                                        "Inspector & Code",
                                        RightTab::Inspector,
                                        self.active_tab,
                                        cx,
                                    ))
                                    .child(tab_btn(
                                        "tab-viewers",
                                        "Viewers & Run",
                                        RightTab::Viewers,
                                        self.active_tab,
                                        cx,
                                    )),
                            )
                            .child(right_content),
                    ),
            )
            .child(
                div()
                    .h(px(28.0))
                    .px_3()
                    .bg(rgba(BG_PANEL))
                    .border_t_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(rgba(TEXT_MUTED))
                    .child(SharedString::from(self.status.clone()))
                    .child("Right-click: add node • Drag ports: connect • Alt+Drag: cut wires • Dbl-click wire: reroute • Cmd/Ctrl+Scroll: zoom"),
            )
            .children(add_palette)
            .children(examples_menu)
    }
}

fn toolbar_btn(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(BG_SURFACE_ACTIVE)
    } else if enabled {
        rgba(BG_SURFACE)
    } else {
        rgba(BG_PANEL)
    };
    let border = if active {
        rgba(BORDER_ACTIVE)
    } else if enabled {
        rgba(BORDER_CONTROL)
    } else {
        rgba(BORDER_SUBTLE)
    };
    let fg = if active {
        rgba(TEXT_PRIMARY)
    } else if enabled {
        rgba(TEXT_SECONDARY)
    } else {
        rgba(TEXT_DISABLED)
    };
    let el = div()
        .id(id)
        .flex_shrink_0()
        .whitespace_nowrap()
        .px_2()
        .py_1()
        .rounded(px(4.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_xs()
        .text_color(fg)
        .child(label);
    if enabled {
        el.cursor_pointer()
            .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)).text_color(rgba(TEXT_PRIMARY)))
            .on_click(on_click)
    } else {
        el
    }
}
