//! Embeddable Flow node-graph canvas GPUI view (`"flow.graph"`).
//!
//! Built on `gpui-graph` and [`crate::projection`], designed to mount inside a `panel-lib`
//! panel (or `flow-studio`):
//! - Takes its size from the parent (`size_full()`), opens no windows, never mutates global
//!   theme state, and follows `cx.theme()` via [`StudioPalette::from_gpui_theme`] + [`with_palette`].
//! - Projects any [`FlowDocument`] bidirectionally with inline input controls, conditional `when`
//!   dimming, execution trace badges/timings, and host-supplied node thumbnails (from
//!   `PreviewProvider::render_preview` or `FlowRunResult::to_graph_overlay`).
//! - Emits clean [`FlowGraphEvent`] notifications when nodes/edges change, a code node is
//!   selected/double-clicked, or an inline input value is edited.

use std::rc::Rc;
use std::sync::Arc;

use flow_editor_core::flow_doc::{FlowDocument, FlowNode};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, RenderImage, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px, rgba,
};
use gpui_component::ActiveTheme as _;
use gpui_graph::{GraphCanvasEvent, GraphCanvasView, GraphHooks, NodeId};
use serde_json::Value;

use crate::icon_provider::{IconProvider, SwatchIconProvider, with_icon_provider};
use crate::icons::{StudioIcon, icon};
use crate::projection::{
    FlowProjectionMap, GraphRunOverlay, InlineActionCallback, InlineNodeAction,
    build_flow_body_renderer, build_flow_can_connect_hook, build_flow_section_row_renderer,
    project_flow_to_graph_with_run, sync_graph_to_flow,
};
use crate::theme::{
    FONT_MONO, FONT_SANS, StudioPalette, accent_invert_bg, accent_invert_text, bg_inset, bg_panel,
    bg_surface, bg_surface_hover, border_active, border_control, border_subtle, semantic_run_bg,
    semantic_run_hover, semantic_run_text, text_muted, text_primary, text_secondary, with_palette,
};

/// Events emitted by [`FlowGraphView`] for the host (connector, `panel-lib`, or `flow-studio`).
#[derive(Clone, Debug)]
pub enum FlowGraphEvent {
    /// Graph topology, node positions, or section collapse state changed.
    DocumentChanged,
    /// Selection changed; carries the primary selected node ID (if any).
    SelectionChanged(Option<String>),
    /// User double-clicked a node (typically to open a `"code"` node in `FlowCodeEditorView`).
    NodeActivated { node_id: String, node_type: String },
    /// User edited an inline input control directly on a canvas card.
    InputValueChanged { node_id: String, value: Value },
    /// User clicked the compact Run button in the graph toolbar.
    RunRequested,
}

/// Configuration for [`FlowGraphView`].
pub struct FlowGraphOptions {
    pub icons: Arc<dyn IconProvider>,
    pub palette_override: Option<StudioPalette>,
    pub show_run_button: bool,
    pub in_world_preview: bool,
}

impl Default for FlowGraphOptions {
    fn default() -> Self {
        Self {
            icons: Arc::new(SwatchIconProvider),
            palette_override: None,
            show_run_button: true,
            in_world_preview: false,
        }
    }
}

/// Embeddable interactive node-graph view for format-3 [`FlowDocument`]s.
pub struct FlowGraphView {
    flow: FlowDocument,
    overlay: Option<GraphRunOverlay>,
    projection: Arc<FlowProjectionMap>,
    canvas: Entity<GraphCanvasView>,
    icons: Arc<dyn IconProvider>,
    palette_override: Option<StudioPalette>,
    show_run_button: bool,
    in_world_preview: bool,
    snap_enabled: bool,
    last_theme_mode: Option<crate::theme::StudioThemeMode>,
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
            view.set_hooks(hooks);
            view.set_body_renderer(body_renderer);
            view.set_section_row_renderer(section_row_renderer);
            view
        });

        let sub = cx.subscribe_in(&canvas, window, |this, canvas, ev: &GraphCanvasEvent, _w, cx| {
            match ev {
                GraphCanvasEvent::GraphChanged => {
                    let g = canvas.read(cx).graph.clone();
                    sync_graph_to_flow(&g, &this.projection, &mut this.flow);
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
                    cx.emit(FlowGraphEvent::DocumentChanged);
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
            show_run_button: options.show_run_button,
            in_world_preview: options.in_world_preview,
            snap_enabled: true,
            last_theme_mode: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: vec![sub],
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
        self.reproject(false, cx);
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

    /// Add a new node to the flow near the canvas center and reproject.
    pub fn add_node(&mut self, node: FlowNode, cx: &mut Context<Self>) {
        let id = node.id.clone();
        self.flow.nodes.push(node);
        self.reproject(true, cx);
        self.canvas.update(cx, |cv, cx| {
            cv.graph.selection.nodes.clear();
            cv.graph.selection.nodes.insert(NodeId::new(id));
            cx.notify();
        });
        cx.emit(FlowGraphEvent::DocumentChanged);
    }

    pub fn fit_to_content(&mut self, cx: &mut Context<Self>) {
        self.canvas.update(cx, |cv, cx| {
            cv.fit_to_content();
            cx.notify();
        });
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
        let run_label = if self.in_world_preview {
            "Run in World"
        } else {
            "Run"
        };

        with_palette(pal, || {
            with_icon_provider(&self.icons, || {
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
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(text_primary()))
                                    .truncate()
                                    .child(self.flow.name.clone()),
                            )
                            .child(
                                div()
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
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .flex_shrink_0()
                            .child(graph_toolbar_btn(
                                "flow-graph-undo",
                                StudioIcon::Undo,
                                "Undo",
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas.update(cx, |cv, cx| cv.undo(cx));
                                }),
                            ))
                            .child(graph_toolbar_btn(
                                "flow-graph-redo",
                                StudioIcon::Redo,
                                "Redo",
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas.update(cx, |cv, cx| cv.redo(cx));
                                }),
                            ))
                            .child(graph_toolbar_btn(
                                "flow-graph-fit",
                                StudioIcon::Fit,
                                "Fit",
                                false,
                                cx.listener(|this, _, _, cx| this.fit_to_content(cx)),
                            ))
                            .child(graph_toolbar_btn(
                                "flow-graph-snap",
                                StudioIcon::Snap,
                                "Snap",
                                self.snap_enabled,
                                cx.listener(|this, _, _, cx| {
                                    this.snap_enabled = !this.snap_enabled;
                                    this.canvas.update(cx, |cv, cx| cv.toggle_snap_to_grid(cx));
                                    cx.notify();
                                }),
                            ))
                            .when(self.show_run_button, |el| {
                                el.child(
                                    div()
                                        .id("flow-graph-run")
                                        .h(px(24.0))
                                        .px(px(9.0))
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
                                        .child(icon(StudioIcon::Play, 10.5, semantic_run_text()))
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
                    .child(toolbar)
                    .child(div().flex_1().min_h(px(0.0)).w_full().child(self.canvas.clone()))
            })
        })
    }
}

fn graph_toolbar_btn(
    id: &'static str,
    ic: StudioIcon,
    label: &'static str,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let fg = if active {
        accent_invert_text()
    } else {
        text_secondary()
    };
    div()
        .id(SharedString::from(id))
        .h(px(24.0))
        .px(px(7.0))
        .rounded(px(5.0))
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
        .text_color(rgba(fg))
        .on_click(on_click)
        .child(icon(ic, 11.5, fg))
        .child(label)
}
