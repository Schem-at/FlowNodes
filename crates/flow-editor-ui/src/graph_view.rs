//! Embeddable Flow node-graph canvas GPUI view (`"flow.graph"`).
//!
//! Built on `gpui-graph` and [`crate::projection`], designed to mount inside a `panel-lib`
//! panel (or `flow-studio`):
//! - Takes its size from the parent (`size_full()`), opens no windows, never mutates global
//!   theme state, and follows `cx.theme()` via [`StudioPalette::from_gpui_theme`] + [`with_palette`].
//! - Projects any [`FlowDocument`] bidirectionally with inline input controls, conditional `when`
//!   dimming, execution trace badges/timings, and host-supplied node thumbnails (from
//!   `PreviewProvider::render_preview` or `FlowRunResult::to_graph_overlay`).
//! - Includes a `+ Node` searchable picker, right-click canvas & node context menus (add Input /
//!   Code / Output / Preview, duplicate, delete, open code), secondary `Save` + `Cmd/Ctrl+S` with
//!   shared dirty state, and consumes all graph wheel/drag events so nothing leaks to the host.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use flow_editor_core::flow_doc::{
    FlowDocument, FlowNode, NodeCategory, NodeTemplate, create_node_from_template,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Render,
    RenderImage, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    canvas, div, px, rgba,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme as _, Sizable as _};
use gpui_graph::{GraphCanvasEvent, GraphCanvasView, GraphHooks, InitialFrameAnchor, NodeId, Vec2};
use serde_json::Value;

use crate::icon_provider::{IconProvider, SwatchIconProvider, with_icon_provider};
use crate::icons::{StudioIcon, has_studio_assets, icon};
use crate::projection::{
    FlowProjectionMap, GraphRunOverlay, InlineActionCallback, InlineNodeAction,
    build_flow_body_renderer, build_flow_can_connect_hook, build_flow_section_row_renderer,
    project_flow_to_graph_with_run, sync_graph_to_flow,
};
use crate::theme::{
    FONT_MONO, FONT_SANS, StudioPalette, accent_ink, accent_soft, bg_inset, bg_overlay, bg_panel,
    bg_surface, bg_surface_hover, border_active, border_control, border_strong, border_subtle,
    semantic_err_text, semantic_modified, semantic_run_bg, semantic_run_hover, semantic_run_text,
    text_muted, text_primary, text_secondary, with_palette,
};

/// Events emitted by [`FlowGraphView`] for the host (connector, `panel-lib`, or `flow-studio`).
#[derive(Clone, Debug)]
pub enum FlowGraphEvent {
    /// Graph topology, node positions, or section collapse state changed.
    DocumentChanged,
    /// Selection changed; carries the primary selected node ID (if any).
    SelectionChanged(Option<String>),
    /// User double-clicked a node or chose "Open Code" from its context menu.
    NodeActivated { node_id: String, node_type: String },
    /// User edited an inline input control directly on a canvas card.
    InputValueChanged { node_id: String, value: Value },
    /// User clicked the secondary Save button or pressed `Cmd/Ctrl+S`.
    SaveRequested,
    /// User clicked the Run button or pressed `Cmd/Ctrl+Enter`.
    RunRequested,
}

/// Configuration for [`FlowGraphView`].
pub struct FlowGraphOptions {
    pub icons: Arc<dyn IconProvider>,
    pub palette_override: Option<StudioPalette>,
    pub show_save_button: bool,
    pub show_run_button: bool,
    pub in_world_preview: bool,
}

impl Default for FlowGraphOptions {
    fn default() -> Self {
        Self {
            icons: Arc::new(SwatchIconProvider),
            palette_override: None,
            show_save_button: true,
            show_run_button: true,
            in_world_preview: false,
        }
    }
}

#[derive(Clone, Debug)]
enum GraphOverlayMenu {
    /// Searchable `+ Node` picker (opened from toolbar button or canvas context menu).
    AddPalette {
        screen_pos: Vec2,
        world_pos: Vec2,
    },
    /// Right-click context menu on empty canvas.
    CanvasMenu {
        screen_pos: Vec2,
        world_pos: Vec2,
    },
    /// Right-click context menu on a specific node.
    NodeMenu {
        node_id: String,
        screen_pos: Vec2,
    },
}

/// Embeddable interactive node-graph view for format-3 [`FlowDocument`]s.
pub struct FlowGraphView {
    flow: FlowDocument,
    overlay: Option<GraphRunOverlay>,
    projection: Arc<FlowProjectionMap>,
    canvas: Entity<GraphCanvasView>,
    icons: Arc<dyn IconProvider>,
    palette_override: Option<StudioPalette>,
    show_save_button: bool,
    show_run_button: bool,
    in_world_preview: bool,
    dirty: bool,
    snap_enabled: bool,
    last_theme_mode: Option<crate::theme::StudioThemeMode>,
    active_menu: Option<GraphOverlayMenu>,
    add_search_input: Entity<InputState>,
    add_search_query: String,
    add_category: Option<NodeCategory>,
    canvas_size: Rc<Cell<(f32, f32)>>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FlowGraphEvent> for FlowGraphView {}

impl Focusable for FlowGraphView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FlowGraphView {
    pub fn new(
        flow: FlowDocument,
        options: FlowGraphOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (graph, map) = project_flow_to_graph_with_run(&flow, None);
        let projection = Arc::new(map);
        let inline_cb = Self::make_inline_callback(cx);
        let hooks = GraphHooks {
            can_connect: Some(build_flow_can_connect_hook(projection.clone())),
            ..Default::default()
        };
        let body_renderer = build_flow_body_renderer(projection.clone(), inline_cb.clone());
        let section_row_renderer =
            build_flow_section_row_renderer(projection.clone(), inline_cb);

        let canvas = cx.new(|cx| {
            let mut view = GraphCanvasView::new(graph, cx);
            view.theme.font_family = Some(FONT_SANS.into());
            view.theme.mono_font_family = Some(FONT_MONO.into());
            // Default to a readable 80% zoom centered vertically on the output end so compact
            // in-game docks open directly on readable build/output nodes; Fit still shows all.
            view.set_initial_framing(0.80, InitialFrameAnchor::End);
            view.set_hooks(hooks);
            view.set_body_renderer(body_renderer);
            view.set_section_row_renderer(section_row_renderer);
            view
        });

        let add_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search nodes (code, input, sphere...)"));
        let sub_search = cx.subscribe_in(
            &add_search_input,
            window,
            |this, inp, ev, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.add_search_query = inp.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );

        let sub = cx.subscribe_in(&canvas, window, |this, canvas, ev: &GraphCanvasEvent, _w, cx| {
            match ev {
                GraphCanvasEvent::GraphChanged => {
                    let g = canvas.read(cx).graph.clone();
                    sync_graph_to_flow(&g, &this.projection, &mut this.flow);
                    this.dirty = true;
                    cx.emit(FlowGraphEvent::DocumentChanged);
                    cx.notify();
                }
                GraphCanvasEvent::SelectionChanged => {
                    let primary = canvas
                        .read(cx)
                        .graph
                        .selection
                        .nodes
                        .iter()
                        .next()
                        .map(|id| id.0.to_string());
                    cx.emit(FlowGraphEvent::SelectionChanged(primary));
                }
                GraphCanvasEvent::NodeDoubleClicked(node_id) => {
                    this.active_menu = None;
                    let id = node_id.0.to_string();
                    let node_type = this
                        .flow
                        .find_node(&id)
                        .map(|n| n.node_type.clone())
                        .unwrap_or_default();
                    cx.emit(FlowGraphEvent::NodeActivated {
                        node_id: id,
                        node_type,
                    });
                }
                GraphCanvasEvent::SectionCollapseToggled { .. } => {
                    let g = canvas.read(cx).graph.clone();
                    sync_graph_to_flow(&g, &this.projection, &mut this.flow);
                    this.dirty = true;
                    cx.emit(FlowGraphEvent::DocumentChanged);
                    cx.notify();
                }
                GraphCanvasEvent::CanvasContextMenu {
                    screen_pos,
                    world_pos,
                } => {
                    this.active_menu = Some(GraphOverlayMenu::CanvasMenu {
                        screen_pos: *screen_pos,
                        world_pos: *world_pos,
                    });
                    cx.notify();
                }
                GraphCanvasEvent::NodeContextMenu {
                    node_id,
                    screen_pos,
                    ..
                } => {
                    this.active_menu = Some(GraphOverlayMenu::NodeMenu {
                        node_id: node_id.0.to_string(),
                        screen_pos: *screen_pos,
                    });
                    cx.notify();
                }
                _ => {}
            }
        });

        Self {
            flow,
            overlay: None,
            projection,
            canvas,
            icons: options.icons,
            palette_override: options.palette_override,
            show_save_button: options.show_save_button,
            show_run_button: options.show_run_button,
            in_world_preview: options.in_world_preview,
            dirty: false,
            snap_enabled: true,
            last_theme_mode: None,
            active_menu: None,
            add_search_input,
            add_search_query: String::new(),
            add_category: None,
            canvas_size: Rc::new(Cell::new((0.0, 0.0))),
            focus_handle: cx.focus_handle(),
            _subscriptions: vec![sub, sub_search],
        }
    }

    fn make_inline_callback(cx: &Context<Self>) -> InlineActionCallback {
        let weak = cx.entity().downgrade();
        Rc::new(move |action, _window, cx| {
            if let Some(view) = weak.upgrade() {
                view.update(cx, |this, cx| this.handle_inline_action(action, cx));
            }
        })
    }

    fn handle_inline_action(&mut self, action: InlineNodeAction, cx: &mut Context<Self>) {
        match action {
            InlineNodeAction::SetValue { node_id, value } => {
                if let Some(node) = self.flow.find_node_mut(&node_id) {
                    node.set_canvas_value(value.clone());
                    self.dirty = true;
                    self.reproject(true, cx);
                    cx.emit(FlowGraphEvent::InputValueChanged { node_id, value });
                    cx.emit(FlowGraphEvent::DocumentChanged);
                }
            }
            InlineNodeAction::FocusInspector { node_id } => {
                let node_type = self
                    .flow
                    .find_node(&node_id)
                    .map(|n| n.node_type.clone())
                    .unwrap_or_default();
                cx.emit(FlowGraphEvent::NodeActivated { node_id, node_type });
            }
            InlineNodeAction::PickFile { .. } => {}
        }
    }

    pub fn document(&self) -> &FlowDocument {
        &self.flow
    }

    pub fn set_document(&mut self, flow: FlowDocument, cx: &mut Context<Self>) {
        self.flow = flow;
        self.active_menu = None;
        self.reproject(false, cx);
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Synchronize shared workspace unsaved state onto this graph view.
    pub fn set_dirty(&mut self, dirty: bool, cx: &mut Context<Self>) {
        if self.dirty != dirty {
            self.dirty = dirty;
            cx.notify();
        }
    }

    /// Update per-node trace badges and rendered thumbnails (e.g. from `PreviewProvider`).
    pub fn set_run_overlay(&mut self, overlay: Option<GraphRunOverlay>, cx: &mut Context<Self>) {
        self.overlay = overlay;
        self.reproject(true, cx);
    }

    /// Update a single output/preview node's thumbnail image asynchronously as `PreviewProvider`
    /// completes offscreen renders.
    pub fn set_node_thumbnail(
        &mut self,
        node_id: String,
        image: Option<Arc<RenderImage>>,
        summary: String,
        cx: &mut Context<Self>,
    ) {
        let overlay = self.overlay.get_or_insert_with(GraphRunOverlay::default);
        overlay.node_previews.insert(node_id, (image, summary));
        self.reproject(true, cx);
    }

    pub fn set_palette_override(&mut self, pal: Option<StudioPalette>, cx: &mut Context<Self>) {
        self.palette_override = pal;
        self.last_theme_mode = None;
        cx.notify();
    }

    /// Add a new node to the flow and reproject.
    pub fn add_node(&mut self, node: FlowNode, cx: &mut Context<Self>) {
        let id = node.id.clone();
        self.flow.nodes.push(node);
        if self.flow.interface.is_some() {
            self.flow.interface = Some(self.flow.normalized_interface());
        }
        self.dirty = true;
        self.active_menu = None;
        self.reproject(true, cx);
        self.canvas.update(cx, |cv, cx| {
            cv.graph.selection.select_only_node(NodeId::new(&id));
            cx.notify();
        });
        cx.emit(FlowGraphEvent::SelectionChanged(Some(id)));
        cx.emit(FlowGraphEvent::DocumentChanged);
    }

    /// Instantiate a canonical format-3 node from `template` at `pos` (or near the visible canvas
    /// center when `pos` is `None`), select it, and emit [`FlowGraphEvent::DocumentChanged`].
    pub fn add_node_from_template(
        &mut self,
        template: NodeTemplate,
        pos: Option<(f64, f64)>,
        cx: &mut Context<Self>,
    ) -> String {
        let (raw_x, raw_y) = pos.unwrap_or_else(|| {
            let center = self.canvas.read(cx).viewport_center_world();
            next_staggered_node_position(&self.flow, (center.x as f64, center.y as f64))
        });
        let (x, y) = if self.snap_enabled {
            let snapped = Vec2::new(raw_x as f32, raw_y as f32).snap(20.0);
            (snapped.x as f64, snapped.y as f64)
        } else {
            (raw_x, raw_y)
        };
        let node = create_node_from_template(&self.flow, template, x, y);
        let id = node.id.clone();
        self.add_node(node, cx);
        id
    }

    /// Duplicate an existing node (assigning a fresh node ID and unique field name if input) and
    /// place it offset `(+40, +40)` from the original.
    pub fn duplicate_node(&mut self, node_id: &str, cx: &mut Context<Self>) -> Option<String> {
        let dup = duplicate_flow_node(&self.flow, node_id)?;
        let id = dup.id.clone();
        self.add_node(dup, cx);
        Some(id)
    }

    /// Delete a specific node by ID along with its incident wires and stale interface references.
    pub fn delete_node(&mut self, node_id: &str, cx: &mut Context<Self>) -> bool {
        self.active_menu = None;
        if !delete_flow_node(&mut self.flow, node_id) {
            return false;
        }
        self.dirty = true;
        self.reproject(true, cx);
        self.canvas.update(cx, |cv, cx| {
            cv.graph.selection.clear();
            cx.notify();
        });
        cx.emit(FlowGraphEvent::SelectionChanged(None));
        cx.emit(FlowGraphEvent::DocumentChanged);
        true
    }

    /// Delete the currently selected nodes and/or wires via `gpui-graph` and sync to `FlowDocument`.
    pub fn delete_selection(&mut self, cx: &mut Context<Self>) {
        self.active_menu = None;
        self.canvas.update(cx, |cv, cx| cv.delete_selection(cx));
    }

    /// Open the searchable `+ Node` picker inside the graph panel.
    pub fn open_add_palette(
        &mut self,
        screen_pos: Vec2,
        world_pos: Vec2,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_search_query.clear();
        self.add_category = None;
        self.add_search_input.update(cx, |inp, cx| {
            inp.set_value(String::new(), window, cx);
            inp.focus(window, cx);
        });
        self.active_menu = Some(GraphOverlayMenu::AddPalette {
            screen_pos,
            world_pos,
        });
        cx.notify();
    }

    pub fn fit_to_content(&mut self, cx: &mut Context<Self>) {
        self.canvas.update(cx, |cv, cx| {
            cv.fit_to_content();
            cx.notify();
        });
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
            cx.emit(FlowGraphEvent::SaveRequested);
            return;
        }
        if cmd && !mods.alt && key == "enter" {
            cx.stop_propagation();
            cx.emit(FlowGraphEvent::RunRequested);
            return;
        }
        if key == "escape" && !cmd && !mods.alt && self.active_menu.is_some() {
            self.active_menu = None;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.active_menu, Some(GraphOverlayMenu::AddPalette { .. })) {
            return;
        }
        // Forward Delete/Backspace and standard graph shortcuts if the outer view (e.g. after a
        // toolbar click) holds focus instead of the inner GraphCanvasView.
        let handled = self.canvas.update(cx, |cv, cx| cv.handle_shortcut(event, cx));
        if handled {
            cx.stop_propagation();
        }
    }

    fn reproject(&mut self, preserve_camera: bool, cx: &mut Context<Self>) {
        let (graph, map) = project_flow_to_graph_with_run(&self.flow, self.overlay.as_ref());
        let projection = Arc::new(map);
        let inline_cb = Self::make_inline_callback(cx);
        let hooks = GraphHooks {
            can_connect: Some(build_flow_can_connect_hook(projection.clone())),
            ..Default::default()
        };
        let body_renderer = build_flow_body_renderer(projection.clone(), inline_cb.clone());
        let section_row_renderer =
            build_flow_section_row_renderer(projection.clone(), inline_cb);
        self.projection = projection;

        self.canvas.update(cx, |cv, cx| {
            cv.set_hooks(hooks);
            cv.set_body_renderer(body_renderer);
            cv.set_section_row_renderer(section_row_renderer);
            if preserve_camera {
                cv.replace_graph_silent(graph, cx);
            } else {
                cv.set_graph(graph, true, cx);
            }
        });
        cx.notify();
    }

    fn render_overlay_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.active_menu.as_ref()?;
        let (pw, ph) = self.canvas_size.get();
        let panel_w = if pw > 40.0 { pw } else { 540.0 };
        let panel_h = if ph > 40.0 { ph } else { 620.0 };

        let card = match menu {
            GraphOverlayMenu::CanvasMenu {
                screen_pos,
                world_pos,
            } => {
                let menu_w = 196.0f32;
                let menu_h = 250.0f32;
                let (x, y) = clamp_menu_origin(*screen_pos, menu_w, menu_h, panel_w, panel_h);
                let wp = *world_pos;
                let sp = *screen_pos;
                div()
                    .id("flow-graph-canvas-ctx-menu")
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(menu_w))
                    .p(px(5.0))
                    .rounded(px(7.0))
                    .bg(rgba(bg_overlay()))
                    .border_1()
                    .border_color(rgba(border_strong()))
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(ctx_menu_header("Add Node"))
                    .child(ctx_menu_item(
                        "fg-ctx-add-input-num",
                        "Input (Number)",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.add_node_from_template(
                                NodeTemplate::InputNumber,
                                Some((wp.x as f64, wp.y as f64)),
                                cx,
                            );
                        }),
                    ))
                    .child(ctx_menu_item(
                        "fg-ctx-add-input-blk",
                        "Input (Block)",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.add_node_from_template(
                                NodeTemplate::InputBlock,
                                Some((wp.x as f64, wp.y as f64)),
                                cx,
                            );
                        }),
                    ))
                    .child(ctx_menu_item(
                        "fg-ctx-add-code",
                        "Code Node",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.add_node_from_template(
                                NodeTemplate::Code,
                                Some((wp.x as f64, wp.y as f64)),
                                cx,
                            );
                        }),
                    ))
                    .child(ctx_menu_item(
                        "fg-ctx-add-output",
                        "Output Node",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.add_node_from_template(
                                NodeTemplate::Output,
                                Some((wp.x as f64, wp.y as f64)),
                                cx,
                            );
                        }),
                    ))
                    .child(ctx_menu_item(
                        "fg-ctx-add-preview",
                        "Preview Node",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.add_node_from_template(
                                NodeTemplate::Preview,
                                Some((wp.x as f64, wp.y as f64)),
                                cx,
                            );
                        }),
                    ))
                    .child(ctx_menu_divider())
                    .child(ctx_menu_item(
                        "fg-ctx-all-nodes",
                        "All Nodes…",
                        false,
                        cx.listener(move |this, _, window, cx| {
                            this.open_add_palette(sp, wp, window, cx);
                        }),
                    ))
                    .child(ctx_menu_item(
                        "fg-ctx-fit",
                        "Fit View",
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.active_menu = None;
                            this.fit_to_content(cx);
                        }),
                    ))
                    .into_any_element()
            }
            GraphOverlayMenu::NodeMenu {
                node_id,
                screen_pos,
            } => {
                let node = self.flow.find_node(node_id);
                let is_code = node.is_some_and(|n| n.node_type == "code");
                let node_label = node
                    .map(FlowNode::label)
                    .unwrap_or_else(|| node_id.clone());
                let menu_w = 188.0f32;
                let menu_h = if is_code { 148.0 } else { 118.0 };
                let (x, y) = clamp_menu_origin(*screen_pos, menu_w, menu_h, panel_w, panel_h);
                let nid_open = node_id.clone();
                let nid_dup = node_id.clone();
                let nid_del = node_id.clone();
                let ntype = node.map(|n| n.node_type.clone()).unwrap_or_default();

                div()
                    .id("flow-graph-node-ctx-menu")
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(menu_w))
                    .p(px(5.0))
                    .rounded(px(7.0))
                    .bg(rgba(bg_overlay()))
                    .border_1()
                    .border_color(rgba(border_strong()))
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(ctx_menu_header(&node_label))
                    .when(is_code, |el| {
                        el.child(ctx_menu_item(
                            "fg-node-open-code",
                            "Open Code",
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.active_menu = None;
                                cx.emit(FlowGraphEvent::NodeActivated {
                                    node_id: nid_open.clone(),
                                    node_type: ntype.clone(),
                                });
                                cx.notify();
                            }),
                        ))
                    })
                    .child(ctx_menu_item(
                        "fg-node-duplicate",
                        "Duplicate Node",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.duplicate_node(&nid_dup, cx);
                        }),
                    ))
                    .child(ctx_menu_divider())
                    .child(ctx_menu_item(
                        "fg-node-delete",
                        "Delete Node",
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.delete_node(&nid_del, cx);
                        }),
                    ))
                    .into_any_element()
            }
            GraphOverlayMenu::AddPalette {
                screen_pos,
                world_pos,
            } => {
                let menu_w = (panel_w - 24.0).clamp(260.0, 340.0);
                let menu_h = (panel_h - 24.0).clamp(240.0, 420.0);
                let (x, y) = clamp_menu_origin(*screen_pos, menu_w, menu_h, panel_w, panel_h);
                let wp = *world_pos;
                let q = self.add_search_query.trim().to_ascii_lowercase();

                let quick_templates: &[(&str, NodeTemplate)] = &[
                    ("Input", NodeTemplate::InputNumber),
                    ("Block", NodeTemplate::InputBlock),
                    ("Code", NodeTemplate::Code),
                    ("Output", NodeTemplate::Output),
                    ("Preview", NodeTemplate::Preview),
                ];

                let mut cat_tabs = div().flex().flex_wrap().gap(px(3.0));
                let all_active = self.add_category.is_none();
                cat_tabs = cat_tabs.child(cat_chip(
                    "fg-cat-all",
                    "All",
                    all_active,
                    cx.listener(|this, _, _, cx| {
                        this.add_category = None;
                        cx.notify();
                    }),
                ));
                for &cat in NodeCategory::ALL {
                    let active = self.add_category == Some(cat);
                    cat_tabs = cat_tabs.child(cat_chip(
                        SharedString::from(format!("fg-cat-{}", cat.short_label())),
                        cat.short_label(),
                        active,
                        cx.listener(move |this, _, _, cx| {
                            this.add_category = Some(cat);
                            cx.notify();
                        }),
                    ));
                }

                let mut rows: Vec<gpui::AnyElement> = Vec::new();
                for (ix, meta) in NodeTemplate::CATALOG.iter().enumerate() {
                    if let Some(cat) = self.add_category
                        && meta.category != cat
                    {
                        continue;
                    }
                    if !q.is_empty()
                        && !meta.label.to_ascii_lowercase().contains(&q)
                        && !meta.description.to_ascii_lowercase().contains(&q)
                        && !meta.category.label().to_ascii_lowercase().contains(&q)
                    {
                        continue;
                    }
                    let tmpl = meta.template;
                    rows.push(
                        div()
                            .id(SharedString::from(format!("fg-tmpl-{ix}")))
                            .px(px(7.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.add_node_from_template(
                                    tmpl,
                                    Some((wp.x as f64, wp.y as f64)),
                                    cx,
                                );
                            }))
                            .child(
                                div()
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
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(rgba(text_primary()))
                                            .truncate()
                                            .child(meta.label),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(9.5))
                                            .text_color(rgba(text_muted()))
                                            .truncate()
                                            .child(meta.description),
                                    ),
                            )
                            .into_any_element(),
                    );
                }

                if rows.is_empty() {
                    rows.push(
                        div()
                            .p(px(10.0))
                            .text_size(px(11.0))
                            .text_color(rgba(text_muted()))
                            .child("No matching node templates.")
                            .into_any_element(),
                    );
                }

                let mut quick_row = div().flex().flex_wrap().gap(px(4.0));
                for (ix, &(lbl, tmpl)) in quick_templates.iter().enumerate() {
                    quick_row = quick_row.child(
                        div()
                            .id(SharedString::from(format!("fg-quick-{ix}")))
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(rgba(accent_soft()))
                            .border_1()
                            .border_color(rgba(border_active()))
                            .hover(|s| s.opacity(0.9))
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgba(accent_ink()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.add_node_from_template(
                                    tmpl,
                                    Some((wp.x as f64, wp.y as f64)),
                                    cx,
                                );
                            }))
                            .child(format!("+ {lbl}")),
                    );
                }

                div()
                    .id("flow-graph-add-palette")
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(menu_w))
                    .max_h(px(menu_h))
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(rgba(bg_overlay()))
                    .border_1()
                    .border_color(rgba(border_strong()))
                    .shadow_xl()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(text_primary()))
                                    .child("Add Flow Node"),
                            )
                            .child(
                                div()
                                    .id("flow-graph-add-close")
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(rgba(text_muted()))
                                    .hover(|s| s.bg(rgba(bg_surface_hover())))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_menu = None;
                                        cx.notify();
                                    }))
                                    .child("×"),
                            ),
                    )
                    .child(quick_row)
                    .child(Input::new(&self.add_search_input).small().cleanable(true))
                    .child(cat_tabs)
                    .child(
                        div()
                            .id("flow-graph-add-scroll")
                            .flex_1()
                            .min_h(px(60.0))
                            .max_h(px((menu_h - 165.0).max(80.0)))
                            .overflow_y_scroll()
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(rows),
                    )
                    .into_any_element()
            }
        };

        Some(
            div()
                .id("flow-graph-menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.active_menu = None;
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.active_menu = None;
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(card)
                .into_any_element(),
        )
    }
}

/// Pure helper: compute a non-overlapping placement for a newly added node near `fallback_center`.
pub(crate) fn next_staggered_node_position(
    flow: &FlowDocument,
    fallback_center: (f64, f64),
) -> (f64, f64) {
    let mut x = fallback_center.0;
    let mut y = fallback_center.1;
    for _ in 0..16 {
        let collides = flow
            .nodes
            .iter()
            .any(|n| (n.position.x - x).abs() < 28.0 && (n.position.y - y).abs() < 28.0);
        if !collides {
            break;
        }
        x += 36.0;
        y += 36.0;
    }
    (x, y)
}

/// Pure helper: duplicate `node_id` with a fresh unique node ID (and fresh field name for inputs).
pub(crate) fn duplicate_flow_node(flow: &FlowDocument, node_id: &str) -> Option<FlowNode> {
    let orig = flow.find_node(node_id)?;
    let mut copy = orig.clone();
    copy.id = flow.next_node_id(&orig.id);
    copy.position.x += 40.0;
    copy.position.y += 40.0;
    if copy.is_field_node()
        && let Some(mut field) = copy.field()
    {
        field.name = flow.next_field_name(&field.name);
        if let Some(lbl) = field.label.as_mut() {
            lbl.push_str(" Copy");
        }
        if let Some(obj) = copy.data.as_object_mut()
            && let Ok(val) = serde_json::to_value(&field)
        {
            obj.insert("field".to_owned(), val);
        }
    } else if let Some(lbl) = copy
        .data
        .get("label")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
    {
        copy.set_label(format!("{lbl} Copy"));
    }
    Some(copy)
}

/// Pure helper: remove `node_id`, its incident edges, and stale interface references from `flow`.
pub(crate) fn delete_flow_node(flow: &mut FlowDocument, node_id: &str) -> bool {
    let before = flow.nodes.len();
    flow.nodes.retain(|n| n.id != node_id);
    if flow.nodes.len() == before {
        return false;
    }
    flow.edges
        .retain(|e| e.source != node_id && e.target != node_id);
    if flow.interface.is_some() {
        flow.interface = Some(flow.normalized_interface());
    }
    true
}

fn clamp_menu_origin(
    pos: Vec2,
    menu_w: f32,
    menu_h: f32,
    panel_w: f32,
    panel_h: f32,
) -> (f32, f32) {
    let margin = 8.0f32;
    let max_x = (panel_w - menu_w - margin).max(margin);
    let max_y = (panel_h - menu_h - margin).max(margin);
    (pos.x.clamp(margin, max_x), pos.y.clamp(margin, max_y))
}

impl Render for FlowGraphView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self
            .palette_override
            .unwrap_or_else(|| StudioPalette::from_gpui_theme(cx.theme()));
        if self.last_theme_mode != Some(pal.mode) {
            self.last_theme_mode = Some(pal.mode);
            let gt = pal.to_graph_theme();
            self.canvas.update(cx, |cv, _cx| {
                cv.theme = gt;
            });
        }

        let node_count = self.flow.nodes.len();
        let edge_count = self.flow.edges.len();
        let (measured_w, _) = self.canvas_size.get();
        let compact = measured_w > 1.0 && measured_w < 680.0;
        let has_icons = has_studio_assets(cx);
        let run_label = if !compact && self.in_world_preview {
            "Run in World"
        } else {
            "Run"
        };

        let size_cell = self.canvas_size.clone();
        let weak_for_size = cx.entity().downgrade();
        let size_probe = canvas(
            move |bounds, _window, cx| {
                let w: f32 = bounds.size.width.into();
                let h: f32 = bounds.size.height.into();
                if w > 1.0 && h > 1.0 {
                    let (pw, ph) = size_cell.get();
                    let prev_compact = pw > 1.0 && pw < 680.0;
                    let next_compact = w < 680.0;
                    size_cell.set((w, h));
                    if (prev_compact != next_compact || (pw - w).abs() > 8.0 || (ph - h).abs() > 8.0)
                        && let Some(v) = weak_for_size.upgrade()
                    {
                        if prev_compact != next_compact {
                            v.update(cx, |_, cx| cx.notify());
                        }
                    }
                }
            },
            |_, _, _, _| {},
        )
        .size_full()
        .absolute()
        .inset_0();

        with_palette(pal, || {
            with_icon_provider(&self.icons, || {
                let save_fg = if self.dirty {
                    text_primary()
                } else {
                    text_secondary()
                };
                let overlay_menu = self.render_overlay_menu(cx);

                let toolbar = div()
                    .h(px(34.0))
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
                            .gap(px(6.0))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(text_primary()))
                                    .truncate()
                                    .child(self.flow.name.clone()),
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
                            .when(!compact, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(6.0))
                                        .py(px(1.5))
                                        .rounded(px(4.0))
                                        .bg(rgba(bg_inset()))
                                        .border_1()
                                        .border_color(rgba(border_subtle()))
                                        .font_family(FONT_MONO)
                                        .text_size(px(10.0))
                                        .text_color(rgba(text_muted()))
                                        .child(format!("{node_count} nodes · {edge_count} wires")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .flex_shrink_0()
                            .child(graph_toolbar_btn(
                                "flow-graph-add-node",
                                StudioIcon::Plus,
                                has_icons,
                                Some(if has_icons { "Node" } else { "+ Node" }),
                                matches!(self.active_menu, Some(GraphOverlayMenu::AddPalette { .. })),
                                cx.listener(|this, _, window, cx| {
                                    if matches!(
                                        this.active_menu,
                                        Some(GraphOverlayMenu::AddPalette { .. })
                                    ) {
                                        this.active_menu = None;
                                        cx.notify();
                                    } else {
                                        let center = this.canvas.read(cx).viewport_center_world();
                                        let (pw, _) = this.canvas_size.get();
                                        let screen_x = if pw > 100.0 {
                                            (pw - 350.0).max(12.0)
                                        } else {
                                            12.0
                                        };
                                        this.open_add_palette(
                                            Vec2::new(screen_x, 10.0),
                                            center,
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                            ))
                            .child(graph_toolbar_btn(
                                "flow-graph-undo",
                                StudioIcon::Undo,
                                has_icons,
                                if !compact || !has_icons {
                                    Some("Undo")
                                } else {
                                    None
                                },
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas.update(cx, |cv, cx| cv.undo(cx));
                                }),
                            ))
                            .child(graph_toolbar_btn(
                                "flow-graph-redo",
                                StudioIcon::Redo,
                                has_icons,
                                if !compact || !has_icons {
                                    Some("Redo")
                                } else {
                                    None
                                },
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas.update(cx, |cv, cx| cv.redo(cx));
                                }),
                            ))
                            .child(graph_toolbar_btn(
                                "flow-graph-fit",
                                StudioIcon::Fit,
                                has_icons,
                                if !compact || !has_icons {
                                    Some("Fit")
                                } else {
                                    None
                                },
                                false,
                                cx.listener(|this, _, _, cx| this.fit_to_content(cx)),
                            ))
                            .child(graph_toolbar_btn(
                                "flow-graph-snap",
                                StudioIcon::Snap,
                                has_icons,
                                if !compact || !has_icons {
                                    Some("Snap")
                                } else {
                                    None
                                },
                                self.snap_enabled,
                                cx.listener(|this, _, _, cx| {
                                    this.snap_enabled = !this.snap_enabled;
                                    this.canvas.update(cx, |cv, cx| cv.toggle_snap_to_grid(cx));
                                    cx.notify();
                                }),
                            ))
                            .when(self.show_save_button, |el| {
                                el.child(
                                    div()
                                        .id("flow-graph-save")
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
                                        .on_click(cx.listener(|_this, _, _, cx| {
                                            cx.emit(FlowGraphEvent::SaveRequested);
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
                                            el.child(icon(StudioIcon::Save, 11.0, save_fg))
                                        })
                                        .child("Save"),
                                )
                            })
                            .when(self.show_run_button, |el| {
                                el.child(
                                    div()
                                        .id("flow-graph-run")
                                        .h(px(24.0))
                                        .px(px(if compact { 7.0 } else { 9.0 }))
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
                                        .on_click(cx.listener(|_this, _, _, cx| {
                                            cx.emit(FlowGraphEvent::RunRequested);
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
                    );

                div()
                    .id("flow-graph-view")
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .bg(rgba(bg_panel()))
                    .font_family(FONT_SANS)
                    .track_focus(&self.focus_handle)
                    .capture_key_down(cx.listener(Self::on_capture_key_down))
                    .on_key_down(cx.listener(Self::on_key_down))
                    .child(toolbar)
                    .child(
                        div()
                            .id("flow-graph-canvas-host")
                            .flex_1()
                            .min_h(px(0.0))
                            .w_full()
                            .relative()
                            .overflow_hidden()
                            .occlude()
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_mouse_move(|_, _, cx| cx.stop_propagation())
                            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .child(size_probe)
                            .child(self.canvas.clone())
                            .children(overlay_menu),
                    )
            })
        })
    }
}

fn graph_toolbar_btn(
    id: &'static str,
    ic: StudioIcon,
    show_icon: bool,
    label: Option<&'static str>,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    // Active toggles use a quiet tinted/bordered state so orange Run stays the sole primary CTA.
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

fn ctx_menu_header(title: &str) -> gpui::Div {
    div()
        .px(px(7.0))
        .py(px(3.0))
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgba(text_muted()))
        .truncate()
        .child(title.to_owned())
}

fn ctx_menu_divider() -> gpui::Div {
    div()
        .h(px(1.0))
        .my(px(2.0))
        .bg(rgba(border_subtle()))
}

fn ctx_menu_item(
    id: &'static str,
    label: &'static str,
    danger: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let fg = if danger {
        semantic_err_text()
    } else {
        text_primary()
    };
    div()
        .id(SharedString::from(id))
        .px(px(7.0))
        .py(px(5.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(bg_surface_hover())))
        .text_size(px(11.0))
        .text_color(rgba(fg))
        .on_click(on_click)
        .child(label)
}

fn cat_chip(
    id: impl Into<SharedString>,
    label: &'static str,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(999.0))
        .cursor_pointer()
        .bg(rgba(if active { accent_soft() } else { bg_surface() }))
        .border_1()
        .border_color(rgba(if active {
            border_active()
        } else {
            border_subtle()
        }))
        .text_size(px(10.0))
        .text_color(rgba(if active {
            accent_ink()
        } else {
            text_secondary()
        }))
        .hover(|s| s.bg(rgba(bg_surface_hover())))
        .on_click(on_click)
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_editor_core::flow_doc::FlowEdge;

    fn empty_flow() -> FlowDocument {
        FlowDocument {
            id: "test".into(),
            name: "Graph Ops Test".into(),
            version: None,
            format: 3,
            metadata: None,
            nodes: Vec::new(),
            edges: Vec::new(),
            interface: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn duplicate_and_delete_flow_node_preserve_document_invariants() {
        let mut flow = empty_flow();
        let inp = create_node_from_template(&flow, NodeTemplate::InputNumber, 0.0, 0.0);
        let inp_id = inp.id.clone();
        let inp_field = inp.field().unwrap().name;
        flow.nodes.push(inp);

        let code = create_node_from_template(&flow, NodeTemplate::Code, 300.0, 0.0);
        let code_id = code.id.clone();
        flow.nodes.push(code);

        let out = create_node_from_template(&flow, NodeTemplate::Output, 600.0, 0.0);
        let out_id = out.id.clone();
        flow.nodes.push(out);

        flow.edges.push(FlowEdge {
            id: "e1".into(),
            source: inp_id.clone(),
            target: code_id.clone(),
            source_handle: Some("output".into()),
            target_handle: Some("input".into()),
            extra: Default::default(),
        });
        flow.edges.push(FlowEdge {
            id: "e2".into(),
            source: code_id.clone(),
            target: out_id.clone(),
            source_handle: Some("output".into()),
            target_handle: Some("input".into()),
            extra: Default::default(),
        });
        flow.interface = Some(flow.normalized_interface());

        // Duplicating an input node assigns a fresh node ID, fresh field name, and offset position.
        let dup_inp = duplicate_flow_node(&flow, &inp_id).expect("duplicate input");
        assert_ne!(dup_inp.id, inp_id);
        assert_ne!(dup_inp.field().unwrap().name, inp_field);
        assert_eq!(dup_inp.position.x, 40.0);
        assert_eq!(dup_inp.position.y, 40.0);
        flow.nodes.push(dup_inp);

        // Deleting the code node removes it and both incident wires.
        assert!(delete_flow_node(&mut flow, &code_id));
        assert!(flow.find_node(&code_id).is_none());
        assert!(flow.edges.is_empty());
        assert!(!delete_flow_node(&mut flow, "nonexistent"));
    }

    #[test]
    fn context_menu_clamps_inside_540x690_panel() {
        let (x, y) = clamp_menu_origin(Vec2::new(520.0, 660.0), 196.0, 250.0, 540.0, 690.0);
        assert!(x >= 8.0 && x + 196.0 <= 532.0);
        assert!(y >= 8.0 && y + 250.0 <= 682.0);
    }
}
