use gpui::{
    AnyElement, Bounds, Context, CursorStyle, DispatchPhase, ElementId, EventEmitter, FocusHandle, Focusable,
    Hsla, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, PinchEvent, Pixels, Point, Render,
    ScrollDelta,
    ScrollEvent, SharedString, Styled, Window, canvas, div, point, px, quad, rgba, size,
};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use crate::commands::{CommandStack, GraphCommand};
use crate::geometry::{CubicBezier, InitialFrameAnchor, Rect, Vec2, Viewport};
use crate::hooks::{GraphHooks, NodeBodyRenderer, SectionRowRenderer};
use crate::ids::{EdgeId, FrameId, NodeId};
use crate::input::{self, WheelDevice};
use crate::model::{
    FRAME_HEADER_HEIGHT, GraphEdge, GraphNode, GraphState, NODE_HEADER_HEIGHT, NodeKind,
    NodeStatus, PORT_DOT_RADIUS, PORT_ROW_HEIGHT, PortDirection, PortEndpoint, REROUTE_RADIUS,
    SECTION_ROW_HEIGHT,
};
use crate::theme::GraphTheme;

/// Events emitted by `GraphCanvasView` so host applications can synchronize
/// domain documents, open inspectors, or trigger side-effects.
#[derive(Clone, Debug)]
pub enum GraphCanvasEvent {
    SelectionChanged,
    GraphChanged,
    NodeDoubleClicked(NodeId),
    SectionCollapseToggled { node_id: NodeId, collapsed: bool },
    CanvasContextMenu { screen_pos: Vec2, world_pos: Vec2 },
    NodeContextMenu { node_id: NodeId, screen_pos: Vec2, world_pos: Vec2 },
    StatusMessage(String),
}

#[derive(Clone, Debug)]
enum Interaction {
    Idle,
    Panning {
        start_screen: Vec2,
        start_pan: Vec2,
        from_right_click: bool,
        /// Started with the left button on empty canvas: a click without a drag clears the selection.
        from_empty_canvas: bool,
        moved: bool,
    },
    DraggingNodes {
        start_world: Vec2,
        origins: Vec<(NodeId, Vec2)>,
        moved: bool,
    },
    ResizingNode {
        node_id: NodeId,
        start_world: Vec2,
        origin_width: f32,
        origin_body_height: f32,
        moved: bool,
    },
    DraggingFrame {
        frame_id: FrameId,
        start_world: Vec2,
        origin_rect: Rect,
        node_origins: Vec<(NodeId, Vec2)>,
        moved: bool,
    },
    ResizingFrame {
        frame_id: FrameId,
        start_world: Vec2,
        origin_rect: Rect,
        moved: bool,
    },
    Marquee {
        start_world: Vec2,
        current_world: Vec2,
        additive: bool,
    },
    Connecting {
        from: PortEndpoint,
        from_direction: PortDirection,
        from_world: Vec2,
        #[allow(dead_code)]
        from_color: Hsla,
        cursor_world: Vec2,
        snapped: Option<SnappedTarget>,
        reject_reason: Option<String>,
    },
    CuttingWires {
        points_world: Vec<Vec2>,
        hit_edges: HashSet<EdgeId>,
    },
}

#[derive(Clone, Debug)]
struct SnappedTarget {
    endpoint: PortEndpoint,
    world_pos: Vec2,
    valid: bool,
}

/// Interactive GPUI node-graph canvas view.
pub struct GraphCanvasView {
    pub graph: GraphState,
    pub viewport: Viewport,
    pub commands: CommandStack,
    pub theme: GraphTheme,
    pub hooks: GraphHooks,
    pub body_renderer: Option<NodeBodyRenderer>,
    pub section_row_renderer: Option<SectionRowRenderer>,
    pub focus_handle: FocusHandle,
    interaction: Interaction,
    hovered_edge: Option<EdgeId>,
    hovered_port: Option<(PortEndpoint, PortDirection)>,
    canvas_bounds: Rc<RefCell<Bounds<Pixels>>>,
    clipboard_fallback: Option<String>,
    needs_initial_fit: bool,
    /// Canvas size the view was last framed for on its own. Until the user moves the view, a
    /// change of size (panels settling, a split opening) frames it again.
    auto_framed_for: Option<(f32, f32)>,
    initial_min_readable_zoom: f32,
    initial_frame_anchor: InitialFrameAnchor,
    space_panning: bool,
    pub pan_mode: bool,
}

/// Smallest zoom at which a graph opens: below this node text is too small to read.
const MIN_READABLE_ZOOM: f32 = 0.55;
const FRAME_PADDING: f32 = 44.0;

impl EventEmitter<GraphCanvasEvent> for GraphCanvasView {}

impl Focusable for GraphCanvasView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl GraphCanvasView {
    pub fn new(graph: GraphState, cx: &mut Context<Self>) -> Self {
        Self {
            graph,
            viewport: Viewport::default(),
            commands: CommandStack::default(),
            theme: GraphTheme::dark(),
            hooks: GraphHooks::default(),
            body_renderer: None,
            section_row_renderer: None,
            focus_handle: cx.focus_handle(),
            interaction: Interaction::Idle,
            hovered_edge: None,
            hovered_port: None,
            canvas_bounds: Rc::new(RefCell::new(Bounds::default())),
            clipboard_fallback: None,
            needs_initial_fit: true,
            auto_framed_for: None,
            initial_min_readable_zoom: MIN_READABLE_ZOOM,
            initial_frame_anchor: InitialFrameAnchor::Start,
            space_panning: false,
            pan_mode: false,
        }
    }

    /// Configure the minimum readable zoom and horizontal edge anchor used when opening or
    /// replacing a graph (`set_graph(..., true, cx)`). Does not affect `fit_to_content()`.
    pub fn set_initial_framing(&mut self, min_readable_zoom: f32, anchor: InitialFrameAnchor) {
        self.initial_min_readable_zoom = min_readable_zoom.clamp(self.viewport.min_zoom, 1.0);
        self.initial_frame_anchor = anchor;
    }

    pub fn set_pan_mode(&mut self, pan: bool, cx: &mut Context<Self>) {
        if self.pan_mode != pan {
            self.pan_mode = pan;
            cx.notify();
        }
    }

    pub fn set_hooks(&mut self, hooks: GraphHooks) {
        self.hooks = hooks;
    }

    pub fn set_body_renderer(&mut self, renderer: NodeBodyRenderer) {
        self.body_renderer = Some(renderer);
    }

    pub fn set_section_row_renderer(&mut self, renderer: SectionRowRenderer) {
        self.section_row_renderer = Some(renderer);
    }

    /// Replace graph data while keeping viewport, undo stack, and selection intact
    /// WITHOUT re-emitting `SelectionChanged` (prevents feedback loops during live edits).
    pub fn replace_graph_silent(&mut self, mut graph: GraphState, cx: &mut Context<Self>) {
        let prev_sel = self.graph.selection.clone();
        graph.snap_to_grid = self.graph.snap_to_grid;
        graph.grid_size = self.graph.grid_size;
        for id in prev_sel.nodes {
            if graph.nodes.contains_key(&id) {
                graph.selection.nodes.insert(id);
            }
        }
        for id in prev_sel.edges {
            if graph.edges.contains_key(&id) {
                graph.selection.edges.insert(id);
            }
        }
        for id in prev_sel.frames {
            if graph.frames.contains_key(&id) {
                graph.selection.frames.insert(id);
            }
        }
        self.graph = graph;
        cx.notify();
    }

    pub fn set_graph(&mut self, graph: GraphState, fit_view: bool, cx: &mut Context<Self>) {
        self.graph = graph;
        self.commands.clear();
        self.interaction = Interaction::Idle;
        self.hovered_edge = None;
        self.hovered_port = None;
        if fit_view {
            self.needs_initial_fit = true;
            self.frame_for_reading();
        }
        cx.emit(GraphCanvasEvent::SelectionChanged);
        cx.notify();
    }

    pub fn execute_command(&mut self, cmd: GraphCommand, cx: &mut Context<Self>) {
        self.commands.execute(cmd, &mut self.graph);
        cx.emit(GraphCanvasEvent::GraphChanged);
        cx.notify();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.commands.undo(&mut self.graph) {
            cx.emit(GraphCanvasEvent::GraphChanged);
            cx.emit(GraphCanvasEvent::SelectionChanged);
            cx.notify();
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.commands.redo(&mut self.graph) {
            cx.emit(GraphCanvasEvent::GraphChanged);
            cx.emit(GraphCanvasEvent::SelectionChanged);
            cx.notify();
        }
    }

    pub fn toggle_snap_to_grid(&mut self, cx: &mut Context<Self>) {
        self.graph.snap_to_grid = !self.graph.snap_to_grid;
        let msg = if self.graph.snap_to_grid {
            format!("Snap to grid: ON ({}px)", self.graph.grid_size as i32)
        } else {
            "Snap to grid: OFF".to_owned()
        };
        cx.emit(GraphCanvasEvent::StatusMessage(msg));
        cx.notify();
    }

    fn canvas_size(&self) -> Option<(f32, f32)> {
        let bounds = *self.canvas_bounds.borrow();
        let w: f32 = bounds.size.width.into();
        let h: f32 = bounds.size.height.into();
        (w > 32.0 && h > 32.0).then_some((w, h))
    }

    /// The user took over the view: nothing frames it again until they ask.
    fn view_moved_by_user(&mut self) {
        self.auto_framed_for = None;
        self.needs_initial_fit = false;
    }

    /// Frame a graph that was just opened: everything if it stays legible, otherwise its configured
    /// reading edge (`Start` or `End`) at `initial_min_readable_zoom`, centered vertically.
    fn frame_for_reading(&mut self) {
        if let Some((w, h)) = self.canvas_size()
            && let Some(content) = self.graph.content_bounds()
        {
            let focus_y = if self.initial_frame_anchor == InitialFrameAnchor::End {
                // When focusing the output end on a narrow panel, center vertically on the
                // nodes visible in that rightmost viewport slice so output/build nodes sit
                // right in the vertical middle even if upstream inputs are offset vertically.
                let min_z = self.initial_min_readable_zoom;
                let avail_w = (w - FRAME_PADDING * 2.0).max(1.0);
                let avail_h = (h - FRAME_PADDING * 2.0).max(1.0);
                let fit = (avail_w / content.w.max(1.0)).min(avail_h / content.h.max(1.0));
                let zoom = fit
                    .clamp(min_z, 1.0)
                    .clamp(self.viewport.min_zoom, self.viewport.max_zoom);
                let slice_right = content.x + content.w;
                let slice_left = slice_right - avail_w / zoom;
                let mut acc: Option<Rect> = None;
                for node in self.graph.nodes.values() {
                    let b = node.bounds();
                    if b.x + b.w >= slice_left {
                        acc = Some(match acc {
                            Some(prev) => prev.union(b),
                            None => b,
                        });
                    }
                }
                acc.map(|r| r.center().y)
            } else {
                None
            };
            self.viewport.frame_for_reading_aligned(
                content,
                w,
                h,
                FRAME_PADDING,
                self.initial_min_readable_zoom,
                self.initial_frame_anchor,
                focus_y,
            );
            self.needs_initial_fit = false;
            self.auto_framed_for = Some((w, h));
        }
    }

    /// Frame the whole graph, however small that makes it.
    pub fn fit_to_content(&mut self) {
        if let Some((w, h)) = self.canvas_size()
            && let Some(content) = self.graph.content_bounds()
        {
            self.viewport.fit_rect(content, w, h, FRAME_PADDING);
            self.view_moved_by_user();
        }
    }

    /// Frame the selected nodes and frames. Returns `false` when nothing is selected.
    pub fn fit_to_selection(&mut self) -> bool {
        let selection = &self.graph.selection;
        let mut acc: Option<Rect> = None;
        let rects = selection
            .nodes
            .iter()
            .filter_map(|id| self.graph.nodes.get(id).map(|n| n.bounds()))
            .chain(
                selection
                    .frames
                    .iter()
                    .filter_map(|id| self.graph.frames.get(id).map(|f| f.rect)),
            );
        for rect in rects {
            acc = Some(match acc {
                Some(prev) => prev.union(rect),
                None => rect,
            });
        }
        let (Some(rect), Some((w, h))) = (acc, self.canvas_size()) else {
            return false;
        };
        self.viewport.fit_rect(rect, w, h, FRAME_PADDING * 2.0);
        self.view_moved_by_user();
        true
    }

    fn canvas_center(&self) -> Vec2 {
        let (w, h) = self.canvas_size().unwrap_or((2.0, 2.0));
        Vec2::new(w * 0.5, h * 0.5)
    }

    /// World-space coordinates at the center of the visible canvas viewport.
    pub fn viewport_center_world(&self) -> Vec2 {
        self.viewport.screen_to_world(self.canvas_center())
    }

    pub fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.viewport.zoom_at(self.canvas_center(), factor);
        self.view_moved_by_user();
        cx.notify();
    }

    /// Back to 100%, keeping the middle of the view where it is.
    pub fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        let factor = 1.0 / self.viewport.zoom.max(0.01);
        self.zoom_by(factor, cx);
    }

    pub fn delete_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(cmd) = CommandStack::build_delete_selection(&self.graph) {
            self.commands.execute(cmd, &mut self.graph);
            cx.emit(GraphCanvasEvent::GraphChanged);
            cx.emit(GraphCanvasEvent::SelectionChanged);
            cx.notify();
        }
    }

    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let payload = if let Some(hook) = &self.hooks.copy_paste {
            hook.serialize_selection(&self.graph)
        } else {
            self.graph.serialize_selection_default()
        };
        if let Some(text) = payload {
            let count = self.graph.selection.nodes.len();
            self.clipboard_fallback = Some(text.clone());
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            cx.emit(GraphCanvasEvent::StatusMessage(format!(
                "Copied {count} node(s)"
            )));
        }
    }

    pub fn paste_selection(&mut self, cx: &mut Context<Self>) {
        let payload = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .or_else(|| self.clipboard_fallback.clone());
        let Some(text) = payload else {
            return;
        };
        let result = if let Some(hook) = &self.hooks.copy_paste {
            hook.deserialize_into(&text, &mut self.graph)
        } else {
            self.graph
                .prepare_paste_default(&text, Vec2::new(40.0, 40.0))
                .map(|(nodes, edges)| {
                    let created: Vec<NodeId> = nodes.iter().map(|n| n.id.clone()).collect();
                    let mut cmds = Vec::with_capacity(nodes.len() + edges.len());
                    for node in nodes {
                        cmds.push(GraphCommand::AddNode { node });
                    }
                    for edge in edges {
                        cmds.push(GraphCommand::AddEdge { edge });
                    }
                    if !cmds.is_empty() {
                        self.commands.execute(
                            GraphCommand::Batch {
                                label: "Paste".to_owned(),
                                commands: cmds,
                            },
                            &mut self.graph,
                        );
                        self.graph.selection.clear();
                        for id in &created {
                            self.graph.selection.nodes.insert(id.clone());
                        }
                    }
                    created
                })
        };
        match result {
            Ok(created) if !created.is_empty() => {
                cx.emit(GraphCanvasEvent::GraphChanged);
                cx.emit(GraphCanvasEvent::SelectionChanged);
                cx.emit(GraphCanvasEvent::StatusMessage(format!(
                    "Pasted {} node(s)",
                    created.len()
                )));
                cx.notify();
            }
            Ok(_) => {}
            Err(err) => {
                cx.emit(GraphCanvasEvent::StatusMessage(err));
            }
        }
    }

    /// Add a new Frame backdrop around the current node selection (or at viewport center).
    pub fn add_frame_around_selection(&mut self, title: impl Into<String>, cx: &mut Context<Self>) {
        let rect = if !self.graph.selection.nodes.is_empty() {
            let mut acc: Option<Rect> = None;
            for id in &self.graph.selection.nodes {
                if let Some(n) = self.graph.nodes.get(id) {
                    let b = n.bounds();
                    acc = Some(match acc {
                        Some(r) => r.union(b),
                        None => b,
                    });
                }
            }
            let r = acc.unwrap_or(Rect::new(0.0, 0.0, 320.0, 220.0));
            Rect::new(
                r.x - 28.0,
                r.y - FRAME_HEADER_HEIGHT - 20.0,
                r.w + 56.0,
                r.h + FRAME_HEADER_HEIGHT + 48.0,
            )
        } else {
            let bounds = *self.canvas_bounds.borrow();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            let center = self.viewport.screen_to_world(Vec2::new(w * 0.5, h * 0.5));
            Rect::new(center.x - 180.0, center.y - 120.0, 360.0, 240.0)
        };
        let id = self.graph.next_frame_id("frame");
        let frame = crate::model::FrameNode::new(id.clone(), title, rect);
        self.commands
            .execute(GraphCommand::AddFrame { frame }, &mut self.graph);
        self.graph.selection.select_only_frame(id);
        cx.emit(GraphCanvasEvent::GraphChanged);
        cx.emit(GraphCanvasEvent::SelectionChanged);
        cx.notify();
    }

    /// Add a Reroute dot at the viewport center.
    pub fn add_reroute_at_center(&mut self, cx: &mut Context<Self>) {
        let bounds = *self.canvas_bounds.borrow();
        let w: f32 = bounds.size.width.into();
        let h: f32 = bounds.size.height.into();
        let center = self.viewport.screen_to_world(Vec2::new(w * 0.5, h * 0.5));
        let pos = if self.graph.snap_to_grid {
            center.snap(self.graph.grid_size)
        } else {
            center
        };
        let id = self.graph.next_node_id("reroute");
        let node = GraphNode::reroute(id.clone(), pos, None);
        self.commands
            .execute(GraphCommand::AddNode { node }, &mut self.graph);
        self.graph.selection.select_only_node(id);
        cx.emit(GraphCanvasEvent::GraphChanged);
        cx.emit(GraphCanvasEvent::SelectionChanged);
        cx.notify();
    }

    fn window_to_local(&self, pos: Point<Pixels>) -> Vec2 {
        let bounds = *self.canvas_bounds.borrow();
        let px_x: f32 = pos.x.into();
        let px_y: f32 = pos.y.into();
        let ox: f32 = bounds.origin.x.into();
        let oy: f32 = bounds.origin.y.into();
        Vec2::new(px_x - ox, px_y - oy)
    }

    fn hit_test_edge(&self, world_pos: Vec2, tolerance_screen_px: f32) -> Option<EdgeId> {
        let world_tol = tolerance_screen_px / self.viewport.zoom;
        let mut best: Option<(f32, EdgeId)> = None;
        for edge in self.graph.edges.values() {
            let Some((p0, p3)) = self.graph.edge_endpoints(edge) else {
                continue;
            };
            let curve = CubicBezier::wire(p0, p3);
            if !curve.control_bounds().expand(world_tol).contains_point(world_pos) {
                continue;
            }
            let d = curve.distance_to_point(world_pos, 24);
            if d <= world_tol && best.as_ref().is_none_or(|b| d < b.0) {
                best = Some((d, edge.id.clone()));
            }
        }
        best.map(|(_, id)| id)
    }

    fn hit_test_node(&self, world_pos: Vec2) -> Option<NodeId> {
        // Iterate in reverse insertion order so topmost node wins.
        for node in self.graph.nodes.values().rev() {
            if node.bounds().contains_point(world_pos) {
                return Some(node.id.clone());
            }
        }
        None
    }

    fn hit_test_node_resize(&self, world_pos: Vec2) -> Option<NodeId> {
        for node in self.graph.nodes.values().rev() {
            if let Some(r) = node.resize_handle_rect()
                && r.contains_point(world_pos)
            {
                return Some(node.id.clone());
            }
        }
        None
    }

    fn hit_test_interactive_body(&self, world_pos: Vec2) -> Option<NodeId> {
        for node in self.graph.nodes.values().rev() {
            if let Some(r) = node.interactive_body_rect()
                && r.contains_point(world_pos)
            {
                return Some(node.id.clone());
            }
        }
        None
    }

    fn hit_test_section_collapse_toggle(&self, world_pos: Vec2) -> Option<NodeId> {
        for node in self.graph.nodes.values().rev() {
            if matches!(node.kind, NodeKind::Section { .. }) {
                let toggle_rect = Rect::new(
                    node.position.x + 6.0,
                    node.position.y + 4.0,
                    26.0,
                    NODE_HEADER_HEIGHT - 8.0,
                );
                if toggle_rect.contains_point(world_pos) {
                    return Some(node.id.clone());
                }
            }
        }
        None
    }

    fn hit_test_frame_resize(&self, world_pos: Vec2) -> Option<FrameId> {
        for frame in self.graph.frames.values().rev() {
            if frame.resize_handle_rect().contains_point(world_pos) {
                return Some(frame.id.clone());
            }
        }
        None
    }

    fn hit_test_frame_header(&self, world_pos: Vec2) -> Option<FrameId> {
        for frame in self.graph.frames.values().rev() {
            if frame.header_rect().contains_point(world_pos) {
                return Some(frame.id.clone());
            }
        }
        None
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Consume every canvas press so embedded hosts (e.g. in-game overlays) never forward
        // graph drag/pan/click gestures through to the world camera or outer dock.
        cx.stop_propagation();
        window.focus(&self.focus_handle, cx);
        let local = self.window_to_local(event.position);
        let world = self.viewport.screen_to_world(local);

        // Middle button, Space+Left, Hand mode+Left, or Right button starts pan (Shift+Right starts wire cut;
        // quick right-click without dragging emits ContextMenu on mouse-up). Left on empty canvas
        // pans too, further down, once nothing else claimed the press.
        if event.button == MouseButton::Middle
            || (event.button == MouseButton::Left && (self.space_panning || self.pan_mode))
            || (event.button == MouseButton::Right && !event.modifiers.shift)
        {
            self.interaction = Interaction::Panning {
                start_screen: local,
                start_pan: self.viewport.pan,
                from_right_click: event.button == MouseButton::Right,
                from_empty_canvas: false,
                moved: false,
            };
            cx.notify();
            return;
        }

        // Wire-cut gesture: Alt+Left-drag or Shift+Right-drag
        if (event.button == MouseButton::Left && event.modifiers.alt)
            || (event.button == MouseButton::Right && event.modifiers.shift)
        {
            self.interaction = Interaction::CuttingWires {
                points_world: vec![world],
                hit_edges: HashSet::new(),
            };
            cx.notify();
            return;
        }

        if event.button != MouseButton::Left {
            return;
        }

        // 1. Check port hit first (higher priority than node body so ports right on edges grab cleanly)
        let port_grab_world = (PORT_DOT_RADIUS + 8.0) / self.viewport.zoom.max(0.25);
        if let Some((endpoint, spec, port_world)) =
            self.graph
                .find_nearest_port(world, port_grab_world, None, None)
        {
            let color = spec.color(self.theme.wire_default);
            self.interaction = Interaction::Connecting {
                from: endpoint,
                from_direction: spec.direction,
                from_world: port_world,
                from_color: color,
                cursor_world: world,
                snapped: None,
                reject_reason: None,
            };
            cx.notify();
            return;
        }

        // 2. Check section collapse toggle chevron
        if let Some(section_id) = self.hit_test_section_collapse_toggle(world) {
            if let Some(node) = self.graph.nodes.get(&section_id) {
                let next_collapsed = !node.is_collapsed_section();
                self.commands.execute(
                    GraphCommand::ToggleSectionCollapsed {
                        node_id: section_id.clone(),
                        collapsed: next_collapsed,
                    },
                    &mut self.graph,
                );
                cx.emit(GraphCanvasEvent::SectionCollapseToggled {
                    node_id: section_id,
                    collapsed: next_collapsed,
                });
                cx.emit(GraphCanvasEvent::GraphChanged);
                cx.notify();
            }
            return;
        }

        // 2b. Check resizable node corner handle
        if let Some(node_id) = self.hit_test_node_resize(world) {
            if let Some(node) = self.graph.nodes.get(&node_id) {
                let origin_body_height = match &node.kind {
                    NodeKind::Standard { body_height, .. } => *body_height,
                    _ => 0.0,
                };
                self.graph.selection.select_only_node(node_id.clone());
                self.interaction = Interaction::ResizingNode {
                    node_id,
                    start_world: world,
                    origin_width: node.width,
                    origin_body_height,
                    moved: false,
                };
                cx.emit(GraphCanvasEvent::SelectionChanged);
                cx.notify();
            }
            return;
        }

        // 2c. Event isolation: if click lands inside an interactive node body slot, select the node
        // without starting a node drag so embedded GPUI controls receive pointer events cleanly.
        if let Some(node_id) = self.hit_test_interactive_body(world) {
            if !self.graph.selection.nodes.contains(&node_id) {
                self.graph.selection.select_only_node(node_id);
                cx.emit(GraphCanvasEvent::SelectionChanged);
                cx.notify();
            }
            return;
        }

        // 3. Check node hit
        if let Some(node_id) = self.hit_test_node(world) {
            if event.click_count >= 2 {
                self.graph.selection.select_only_node(node_id.clone());
                cx.emit(GraphCanvasEvent::SelectionChanged);
                cx.emit(GraphCanvasEvent::NodeDoubleClicked(node_id));
                cx.notify();
                return;
            }
            if event.modifiers.shift {
                if self.graph.selection.nodes.contains(&node_id) {
                    self.graph.selection.nodes.remove(&node_id);
                } else {
                    self.graph.selection.nodes.insert(node_id.clone());
                }
            } else if !self.graph.selection.nodes.contains(&node_id) {
                self.graph.selection.select_only_node(node_id.clone());
            }
            let origins: Vec<(NodeId, Vec2)> = self
                .graph
                .selection
                .nodes
                .iter()
                .filter_map(|id| self.graph.nodes.get(id).map(|n| (id.clone(), n.position)))
                .collect();
            self.interaction = Interaction::DraggingNodes {
                start_world: world,
                origins,
                moved: false,
            };
            cx.emit(GraphCanvasEvent::SelectionChanged);
            cx.notify();
            return;
        }

        // 4. Check edge hit (double-click inserts a Reroute dot on the wire)
        if let Some(edge_id) = self.hit_test_edge(world, 9.0) {
            if event.click_count >= 2 {
                if let Some((reroute_id, cmd)) =
                    CommandStack::build_insert_reroute_on_edge(&self.graph, &edge_id, world)
                {
                    self.commands.execute(cmd, &mut self.graph);
                    self.graph.selection.select_only_node(reroute_id);
                    cx.emit(GraphCanvasEvent::GraphChanged);
                    cx.emit(GraphCanvasEvent::SelectionChanged);
                    cx.emit(GraphCanvasEvent::StatusMessage(
                        "Inserted reroute dot".to_owned(),
                    ));
                    cx.notify();
                }
                return;
            }
            if event.modifiers.shift {
                if self.graph.selection.edges.contains(&edge_id) {
                    self.graph.selection.edges.remove(&edge_id);
                } else {
                    self.graph.selection.edges.insert(edge_id);
                }
            } else {
                self.graph.selection.select_only_edge(edge_id);
            }
            cx.emit(GraphCanvasEvent::SelectionChanged);
            cx.notify();
            return;
        }

        // 5. Check frame resize corner or header drag
        if let Some(frame_id) = self.hit_test_frame_resize(world) {
            if let Some(frame) = self.graph.frames.get(&frame_id) {
                self.graph.selection.select_only_frame(frame_id.clone());
                self.interaction = Interaction::ResizingFrame {
                    frame_id,
                    start_world: world,
                    origin_rect: frame.rect,
                    moved: false,
                };
                cx.emit(GraphCanvasEvent::SelectionChanged);
                cx.notify();
            }
            return;
        }

        if let Some(frame_id) = self.hit_test_frame_header(world) {
            if let Some(frame) = self.graph.frames.get(&frame_id) {
                let origin_rect = frame.rect;
                let inside = self.graph.nodes_inside_frame(&frame_id);
                let node_origins: Vec<(NodeId, Vec2)> = inside
                    .into_iter()
                    .filter_map(|id| self.graph.nodes.get(&id).map(|n| (id, n.position)))
                    .collect();
                self.graph.selection.select_only_frame(frame_id.clone());
                self.interaction = Interaction::DraggingFrame {
                    frame_id,
                    start_world: world,
                    origin_rect,
                    node_origins,
                    moved: false,
                };
                cx.emit(GraphCanvasEvent::SelectionChanged);
                cx.notify();
            }
            return;
        }

        // 6. Empty canvas: Shift+drag box-selects (adding to the selection), a plain drag pans, and
        // a plain click clears the selection on mouse-up without moving the view.
        if event.modifiers.shift {
            self.interaction = Interaction::Marquee {
                start_world: world,
                current_world: world,
                additive: true,
            };
        } else {
            self.interaction = Interaction::Panning {
                start_screen: local,
                start_pan: self.viewport.pan,
                from_right_click: false,
                from_empty_canvas: true,
                moved: false,
            };
        }
        cx.notify();
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The button came up somewhere that never told us (another window, a lost event): end the
        // gesture here instead of leaving it stuck to the pointer.
        if event.pressed_button.is_none() && !matches!(self.interaction, Interaction::Idle) {
            let release = MouseUpEvent {
                position: event.position,
                modifiers: event.modifiers,
                ..Default::default()
            };
            self.handle_mouse_up(&release, _window, cx);
            return;
        }

        let local = self.window_to_local(event.position);
        let world = self.viewport.screen_to_world(local);
        if !matches!(self.interaction, Interaction::Idle) {
            cx.stop_propagation();
        }

        match &mut self.interaction {
            Interaction::Idle => {
                let port_tol = (PORT_DOT_RADIUS + 8.0) / self.viewport.zoom.max(0.25);
                let next_port = self
                    .graph
                    .find_nearest_port(world, port_tol, None, None)
                    .map(|(ep, spec, _)| (ep, spec.direction));
                let next_edge = if next_port.is_none() && self.hit_test_node(world).is_none() {
                    self.hit_test_edge(world, 9.0)
                } else {
                    None
                };
                if next_port != self.hovered_port || next_edge != self.hovered_edge {
                    self.hovered_port = next_port;
                    self.hovered_edge = next_edge;
                    cx.notify();
                }
            }
            Interaction::Panning {
                start_screen,
                start_pan,
                moved,
                ..
            } => {
                let delta = local - *start_screen;
                if delta.length() > 4.0 {
                    *moved = true;
                }
                if *moved {
                    self.viewport.pan = *start_pan + delta;
                    self.auto_framed_for = None;
                    self.needs_initial_fit = false;
                    cx.notify();
                }
            }
            Interaction::ResizingNode {
                node_id,
                start_world,
                origin_width,
                origin_body_height,
                moved,
            } => {
                let delta = world - *start_world;
                if delta.length() > 1.0 {
                    *moved = true;
                }
                if let Some(node) = self.graph.nodes.get_mut(node_id) {
                    node.width = (*origin_width + delta.x).clamp(180.0, 900.0);
                    if let NodeKind::Standard { body_height, .. } = &mut node.kind {
                        *body_height = (*origin_body_height + delta.y).clamp(24.0, 720.0);
                    }
                }
                cx.notify();
            }
            Interaction::DraggingNodes {
                start_world,
                origins,
                moved,
            } => {
                let delta = world - *start_world;
                if delta.length() > 1.0 {
                    *moved = true;
                }
                for (id, origin) in origins.iter() {
                    if let Some(node) = self.graph.nodes.get_mut(id) {
                        let raw = *origin + delta;
                        node.position = if self.graph.snap_to_grid {
                            raw.snap(self.graph.grid_size)
                        } else {
                            raw
                        };
                    }
                }
                cx.notify();
            }
            Interaction::DraggingFrame {
                frame_id,
                start_world,
                origin_rect,
                node_origins,
                moved,
            } => {
                let delta = world - *start_world;
                if delta.length() > 1.0 {
                    *moved = true;
                }
                let snapped_pos = if self.graph.snap_to_grid {
                    (origin_rect.min() + delta).snap(self.graph.grid_size)
                } else {
                    origin_rect.min() + delta
                };
                let applied_delta = snapped_pos - origin_rect.min();
                if let Some(frame) = self.graph.frames.get_mut(frame_id) {
                    frame.rect = Rect::new(
                        snapped_pos.x,
                        snapped_pos.y,
                        origin_rect.w,
                        origin_rect.h,
                    );
                }
                for (nid, origin) in node_origins.iter() {
                    if let Some(node) = self.graph.nodes.get_mut(nid) {
                        node.position = *origin + applied_delta;
                    }
                }
                cx.notify();
            }
            Interaction::ResizingFrame {
                frame_id,
                start_world,
                origin_rect,
                moved,
            } => {
                let delta = world - *start_world;
                if delta.length() > 1.0 {
                    *moved = true;
                }
                if let Some(frame) = self.graph.frames.get_mut(frame_id) {
                    let mut w = (origin_rect.w + delta.x).max(160.0);
                    let mut h = (origin_rect.h + delta.y).max(100.0);
                    if self.graph.snap_to_grid && self.graph.grid_size > 0.0 {
                        w = (w / self.graph.grid_size).round() * self.graph.grid_size;
                        h = (h / self.graph.grid_size).round() * self.graph.grid_size;
                    }
                    frame.rect = Rect::new(origin_rect.x, origin_rect.y, w.max(160.0), h.max(100.0));
                }
                cx.notify();
            }
            Interaction::Marquee {
                start_world,
                current_world,
                additive,
            } => {
                *current_world = world;
                let marquee_rect = Rect::from_points(*start_world, *current_world);
                if !*additive {
                    self.graph.selection.nodes.clear();
                    self.graph.selection.edges.clear();
                    self.graph.selection.frames.clear();
                }
                for node in self.graph.nodes.values() {
                    if node.bounds().intersects(marquee_rect) {
                        self.graph.selection.nodes.insert(node.id.clone());
                    }
                }
                cx.notify();
            }
            Interaction::Connecting {
                from,
                from_direction,
                cursor_world,
                snapped,
                reject_reason,
                ..
            } => {
                *cursor_world = world;
                let want_dir = match from_direction {
                    PortDirection::Output => PortDirection::Input,
                    PortDirection::Input => PortDirection::Output,
                };
                // Magnetic snap radius (~26 screen pixels)
                let snap_world = 26.0 / self.viewport.zoom.max(0.25);
                if let Some((cand_ep, _spec, cand_pos)) = self.graph.find_nearest_port(
                    world,
                    snap_world,
                    Some(want_dir),
                    Some(&from.node),
                ) {
                    let (src, dst) = match from_direction {
                        PortDirection::Output => (from.clone(), cand_ep.clone()),
                        PortDirection::Input => (cand_ep.clone(), from.clone()),
                    };
                    match self.hooks.can_connect(&self.graph, &src, &dst) {
                        Ok(()) => {
                            *snapped = Some(SnappedTarget {
                                endpoint: cand_ep,
                                world_pos: cand_pos,
                                valid: true,
                            });
                            *reject_reason = None;
                        }
                        Err(reason) => {
                            *snapped = Some(SnappedTarget {
                                endpoint: cand_ep,
                                world_pos: cand_pos,
                                valid: false,
                            });
                            *reject_reason = Some(reason);
                        }
                    }
                } else {
                    *snapped = None;
                    *reject_reason = None;
                }
                cx.notify();
            }
            Interaction::CuttingWires {
                points_world,
                hit_edges,
            } => {
                if let Some(&prev) = points_world.last()
                    && prev.distance(world) > 3.0 / self.viewport.zoom.max(0.25)
                {
                    for edge in self.graph.edges.values() {
                        if hit_edges.contains(&edge.id) {
                            continue;
                        }
                        if let Some((p0, p3)) = self.graph.edge_endpoints(edge) {
                            let curve = CubicBezier::wire(p0, p3);
                            if curve.intersects_segment(prev, world, 24) {
                                hit_edges.insert(edge.id.clone());
                            }
                        }
                    }
                    points_world.push(world);
                }
                cx.notify();
            }
        }
    }

    fn handle_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = self.window_to_local(event.position);
        let world = self.viewport.screen_to_world(local);
        let prev = std::mem::replace(&mut self.interaction, Interaction::Idle);
        if !matches!(prev, Interaction::Idle) {
            cx.stop_propagation();
        }
        match prev {
            Interaction::Panning {
                from_right_click: true,
                moved: false,
                ..
            } => {
                if let Some(node_id) = self.hit_test_node(world) {
                    self.graph.selection.select_only_node(node_id.clone());
                    cx.emit(GraphCanvasEvent::SelectionChanged);
                    cx.emit(GraphCanvasEvent::NodeContextMenu {
                        node_id,
                        screen_pos: local,
                        world_pos: world,
                    });
                } else {
                    cx.emit(GraphCanvasEvent::CanvasContextMenu {
                        screen_pos: local,
                        world_pos: world,
                    });
                }
            }
            Interaction::Panning {
                from_empty_canvas: true,
                moved: false,
                ..
            } => {
                if !self.graph.selection.is_empty() {
                    self.graph.selection.clear();
                    cx.emit(GraphCanvasEvent::SelectionChanged);
                }
            }
            Interaction::ResizingNode {
                node_id,
                origin_width,
                origin_body_height,
                moved,
                ..
            } => {
                if moved && let Some(node) = self.graph.nodes.get(&node_id) {
                    let new_body_height = match &node.kind {
                        NodeKind::Standard { body_height, .. } => *body_height,
                        _ => origin_body_height,
                    };
                    self.commands.push_applied(GraphCommand::ResizeNode {
                        node_id,
                        old_width: origin_width,
                        old_body_height: origin_body_height,
                        new_width: node.width,
                        new_body_height,
                    });
                    cx.emit(GraphCanvasEvent::GraphChanged);
                }
            }
            Interaction::DraggingNodes { origins, moved, .. } => {
                if moved {
                    let moves: Vec<(NodeId, Vec2, Vec2)> = origins
                        .into_iter()
                        .filter_map(|(id, old_pos)| {
                            let new_pos = self.graph.nodes.get(&id)?.position;
                            if (new_pos - old_pos).length() > 0.01 {
                                Some((id, old_pos, new_pos))
                            } else {
                                None
                            }
                        })
                        .collect();
                    if !moves.is_empty() {
                        self.commands.push_applied(GraphCommand::MoveNodes { moves });
                        cx.emit(GraphCanvasEvent::GraphChanged);
                    }
                }
            }
            Interaction::DraggingFrame {
                frame_id,
                origin_rect,
                node_origins,
                moved,
                ..
            } => {
                if moved && let Some(frame) = self.graph.frames.get(&frame_id) {
                    let new_rect = frame.rect;
                    let moved_nodes: Vec<(NodeId, Vec2, Vec2)> = node_origins
                        .into_iter()
                        .filter_map(|(id, old_pos)| {
                            let new_pos = self.graph.nodes.get(&id)?.position;
                            Some((id, old_pos, new_pos))
                        })
                        .collect();
                    self.commands.push_applied(GraphCommand::UpdateFrameRect {
                        id: frame_id,
                        old_rect: origin_rect,
                        new_rect,
                        moved_nodes,
                    });
                    cx.emit(GraphCanvasEvent::GraphChanged);
                }
            }
            Interaction::ResizingFrame {
                frame_id,
                origin_rect,
                moved,
                ..
            } => {
                if moved && let Some(frame) = self.graph.frames.get(&frame_id) {
                    self.commands.push_applied(GraphCommand::UpdateFrameRect {
                        id: frame_id,
                        old_rect: origin_rect,
                        new_rect: frame.rect,
                        moved_nodes: Vec::new(),
                    });
                    cx.emit(GraphCanvasEvent::GraphChanged);
                }
            }
            Interaction::Marquee { .. } => {
                cx.emit(GraphCanvasEvent::SelectionChanged);
            }
            Interaction::Connecting {
                from,
                from_direction,
                snapped,
                reject_reason,
                ..
            } => {
                if let Some(target) = snapped {
                    if target.valid {
                        let (src, dst) = match from_direction {
                            PortDirection::Output => (from, target.endpoint),
                            PortDirection::Input => (target.endpoint, from),
                        };
                        if !self.graph.has_duplicate_edge(&src, &dst) {
                            let edge_id = self.graph.next_edge_id(&src, &dst);
                            let edge = GraphEdge::new(edge_id, src, dst);
                            self.commands
                                .execute(GraphCommand::AddEdge { edge }, &mut self.graph);
                            cx.emit(GraphCanvasEvent::GraphChanged);
                        }
                    } else if let Some(reason) = reject_reason {
                        cx.emit(GraphCanvasEvent::StatusMessage(format!(
                            "Connection blocked: {reason}"
                        )));
                    }
                }
            }
            Interaction::CuttingWires { hit_edges, .. } => {
                if !hit_edges.is_empty() {
                    let ids: Vec<EdgeId> = hit_edges.into_iter().collect();
                    if let Some(cmd) = CommandStack::build_remove_edges(&self.graph, &ids) {
                        let count = ids.len();
                        self.commands.execute(cmd, &mut self.graph);
                        cx.emit(GraphCanvasEvent::GraphChanged);
                        cx.emit(GraphCanvasEvent::StatusMessage(format!(
                            "Cut {count} wire(s)"
                        )));
                    }
                }
            }
            Interaction::Idle | Interaction::Panning { .. } => {}
        }
        cx.notify();
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = self.window_to_local(event.position);
        let (dx, dy, notch): (f32, f32, f32) = match event.delta {
            ScrollDelta::Pixels(delta) => (delta.x.into(), delta.y.into(), 100.0),
            ScrollDelta::Lines(delta) => (delta.x * 40.0, delta.y * 40.0, 120.0),
        };
        let modifier = event.modifiers.platform || event.modifiers.control;
        match input::wheel_device(&event.delta) {
            // Shift+wheel is the usual sideways scroll.
            WheelDevice::Wheel if event.modifiers.shift && !modifier => {
                self.viewport.pan.x += if dx != 0.0 { dx } else { dy };
            }
            // A wheel zooms about the cursor: about 15% for a full notch, less for the small
            // steps a free-spinning or accelerated wheel sends.
            WheelDevice::Wheel => {
                let step = (dy.abs() / notch).clamp(0.25, 1.0) * 0.14 * dy.signum();
                self.viewport.zoom_at(local, step.exp());
            }
            // A pinch arrives as a scroll with Ctrl held; Cmd/Ctrl + two fingers zooms as well.
            WheelDevice::Trackpad if modifier => {
                let factor = (dy * 0.01).clamp(-0.3, 0.3).exp();
                self.viewport.zoom_at(local, factor);
            }
            WheelDevice::Trackpad => {
                self.viewport.pan.x += dx;
                self.viewport.pan.y += dy;
            }
        }
        self.view_moved_by_user();
        cx.stop_propagation();
        cx.notify();
    }

    fn handle_pinch(&mut self, event: &PinchEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let local = self.window_to_local(event.position);
        self.viewport
            .zoom_at(local, (1.0 + event.delta).clamp(0.7, 1.45));
        self.view_moved_by_user();
        cx.stop_propagation();
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.handle_shortcut(event, cx) {
            cx.stop_propagation();
        }
    }

    /// The canvas's keyboard shortcuts. Returns whether the key was one of them, so a host can
    /// offer keys to the canvas while something that does not take text has the focus.
    pub fn handle_shortcut(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let cmd = input::primary(&mods);
        // A chord with a modifier the shortcut does not name belongs to someone else.
        let other = if cmd {
            mods.alt
        } else {
            mods.alt || mods.platform || mods.control
        };
        if other {
            return false;
        }

        match key {
            "z" if cmd && mods.shift => self.redo(cx),
            "z" if cmd => self.undo(cx),
            "y" if cmd => self.redo(cx),
            "c" if cmd => self.copy_selection(cx),
            "x" if cmd => {
                self.copy_selection(cx);
                self.delete_selection(cx);
            }
            "v" if cmd => self.paste_selection(cx),
            "a" if cmd => {
                self.graph.selection.clear();
                for id in self.graph.nodes.keys() {
                    self.graph.selection.nodes.insert(id.clone());
                }
                cx.emit(GraphCanvasEvent::SelectionChanged);
                cx.notify();
            }
            "backspace" | "delete" if !cmd => self.delete_selection(cx),
            // F frames the selection, or everything when nothing is selected.
            "f" if !cmd && !mods.shift => {
                if !self.fit_to_selection() {
                    self.fit_to_content();
                }
                cx.notify();
            }
            // Shift+1 frames everything and Shift+2 the selection; some platforms report the
            // shifted character instead of the digit.
            "home" | "!" if !cmd => {
                self.fit_to_content();
                cx.notify();
            }
            "1" if !cmd && mods.shift => {
                self.fit_to_content();
                cx.notify();
            }
            "@" if !cmd => {
                self.fit_to_selection();
                cx.notify();
            }
            "2" if !cmd && mods.shift => {
                self.fit_to_selection();
                cx.notify();
            }
            "g" if !cmd && !mods.shift => self.toggle_snap_to_grid(cx),
            "=" | "+" if cmd => self.zoom_by(1.15, cx),
            "-" if cmd => self.zoom_by(1.0 / 1.15, cx),
            "0" if cmd => self.reset_zoom(cx),
            "escape" => {
                let idle = matches!(self.interaction, Interaction::Idle);
                if idle && self.graph.selection.is_empty() {
                    return false;
                }
                self.interaction = Interaction::Idle;
                if !self.graph.selection.is_empty() {
                    self.graph.selection.clear();
                    cx.emit(GraphCanvasEvent::SelectionChanged);
                }
                cx.notify();
            }
            "space" if !cmd => {
                if !self.space_panning {
                    self.space_panning = true;
                    cx.notify();
                }
            }
            _ => return false,
        }
        true
    }

    fn handle_key_up(
        &mut self,
        event: &KeyUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_shortcut_release(event, cx);
    }

    /// The other half of [`Self::handle_shortcut`]: ends what a held key started.
    pub fn handle_shortcut_release(&mut self, event: &KeyUpEvent, cx: &mut Context<Self>) {
        if event.keystroke.key.as_str() == "space" && self.space_panning {
            self.space_panning = false;
            cx.notify();
        }
    }

    fn paint_background_layer(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let origin = bounds.origin;
        let canvas_w: f32 = bounds.size.width.into();
        let canvas_h: f32 = bounds.size.height.into();
        let vp = self.viewport;
        let visible_world = vp.visible_world_rect(canvas_w, canvas_h);

        let to_win = |world: Vec2| -> Point<Pixels> {
            let s = vp.world_to_screen(world);
            point(origin.x + px(s.x), origin.y + px(s.y))
        };

        // 1. OpenSchematic 18px subtle dot grid (doubles spacing when dots would fall < 11px apart)
        let mut step = self.theme.grid_spacing.max(12.0);
        while step * vp.zoom < 11.0
            || ((canvas_w / (step * vp.zoom)) * (canvas_h / (step * vp.zoom))) > 3_200.0
        {
            step *= 2.0;
        }
        let start_x = (visible_world.x / step).floor() as i32;
        let end_x = ((visible_world.x + visible_world.w) / step).ceil() as i32;
        let start_y = (visible_world.y / step).floor() as i32;
        let end_y = ((visible_world.y + visible_world.h) / step).ceil() as i32;

        if (end_x - start_x).saturating_mul(end_y - start_y) <= 4_000 {
            let d = 2.0;
            let half = d * 0.5;
            let color = self.theme.grid_dot;
            for gx in start_x..=end_x {
                let wx = gx as f32 * step;
                let sx = origin.x + px(wx * vp.zoom + vp.pan.x);
                for gy in start_y..=end_y {
                    let wy = gy as f32 * step;
                    let sy = origin.y + px(wy * vp.zoom + vp.pan.y);
                    window.paint_quad(quad(
                        Bounds::new(point(sx - px(half), sy - px(half)), size(px(d), px(d))),
                        px(half),
                        color,
                        px(0.0),
                        color,
                        gpui::BorderStyle::Solid,
                    ));
                }
            }
        }

        // 2. Frames / backdrops
        for frame in self.graph.frames.values() {
            if !frame.rect.intersects(visible_world.expand(32.0)) {
                continue;
            }
            let sr = vp.world_rect_to_screen(frame.rect);
            let selected = self.graph.selection.frames.contains(&frame.id);
            let fill = frame
                .color_rgba
                .map(|c| {
                    let mut h: Hsla = rgba(c).into();
                    h.a = 0.18;
                    h
                })
                .unwrap_or(self.theme.frame_bg);
            let border = if selected {
                self.theme.node_selected_border
            } else {
                frame
                    .color_rgba
                    .map(|c| {
                        let mut h: Hsla = rgba(c).into();
                        h.a = 0.55;
                        h
                    })
                    .unwrap_or(self.theme.frame_border)
            };
            window.paint_quad(quad(
                Bounds::new(
                    point(origin.x + px(sr.x), origin.y + px(sr.y)),
                    size(px(sr.w), px(sr.h)),
                ),
                px(10.0 * vp.zoom),
                fill,
                px(if selected { 2.0 } else { 1.2 }),
                border,
                gpui::BorderStyle::Solid,
            ));

            // Resize grip dot at bottom-right
            let grip = 8.0 * vp.zoom;
            window.paint_quad(quad(
                Bounds::new(
                    point(
                        origin.x + px(sr.x + sr.w - grip - 4.0 * vp.zoom),
                        origin.y + px(sr.y + sr.h - grip - 4.0 * vp.zoom),
                    ),
                    size(px(grip), px(grip)),
                ),
                px(2.0),
                border,
                px(0.0),
                border,
                gpui::BorderStyle::Solid,
            ));
        }

        // 3. GPU cubic bezier wires (with viewport culling)
        let cut_hits: Option<&HashSet<EdgeId>> = match &self.interaction {
            Interaction::CuttingWires { hit_edges, .. } => Some(hit_edges),
            _ => None,
        };

        for edge in self.graph.edges.values() {
            let Some((p0_w, p3_w)) = self.graph.edge_endpoints(edge) else {
                continue;
            };
            let curve = CubicBezier::wire(p0_w, p3_w);
            if !curve.control_bounds().expand(24.0).intersects(visible_world) {
                continue;
            }

            let is_selected = self.graph.selection.edges.contains(&edge.id);
            let is_hovered = self.hovered_edge.as_ref() == Some(&edge.id);
            let is_cut = cut_hits.is_some_and(|set| set.contains(&edge.id));
            let is_live = self
                .graph
                .nodes
                .get(&edge.source.node)
                .is_some_and(|n| matches!(n.status, NodeStatus::Running));

            let color = if is_cut {
                self.theme.wire_cut_line
            } else if is_live {
                self.theme.wire_live
            } else if is_selected || is_hovered {
                self.theme.wire_selected
            } else {
                self.theme.wire_default
            };

            let width = (if is_selected || is_hovered || is_cut || is_live {
                1.75
            } else {
                1.25
            } * vp.zoom)
                .clamp(1.0, 2.8);

            let p0 = to_win(curve.p0);
            let p1 = to_win(curve.p1);
            let p2 = to_win(curve.p2);
            let p3 = to_win(curve.p3);

            let mut stroke = PathBuilder::stroke(px(width));
            if is_cut {
                stroke = stroke.dash_array(&[px(5.0), px(4.0)]);
            }
            stroke.move_to(p0);
            stroke.cubic_bezier_to(p3, p1, p2);
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }
        }

        // 4. Live drag-to-connect preview wire (always accent red while active)
        if let Interaction::Connecting {
            from_direction,
            from_world,
            cursor_world,
            snapped,
            ..
        } = &self.interaction
        {
            let target_world = snapped
                .as_ref()
                .map(|s| s.world_pos)
                .unwrap_or(*cursor_world);
            let (start, end) = match from_direction {
                PortDirection::Output => (*from_world, target_world),
                PortDirection::Input => (target_world, *from_world),
            };
            let curve = CubicBezier::wire(start, end);
            let color = match snapped {
                Some(s) if !s.valid => self.theme.wire_invalid,
                _ => self.theme.wire_live,
            };
            let width = (1.8 * vp.zoom).clamp(1.25, 3.0);
            let mut stroke = PathBuilder::stroke(px(width));
            if snapped.as_ref().is_some_and(|s| !s.valid) {
                stroke = stroke.dash_array(&[px(5.0), px(4.0)]);
            }
            stroke.move_to(to_win(curve.p0));
            stroke.cubic_bezier_to(to_win(curve.p3), to_win(curve.p1), to_win(curve.p2));
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }

            // Magnetic snap ring
            if let Some(s) = snapped {
                let sp = to_win(s.world_pos);
                let r = (PORT_DOT_RADIUS + 4.0) * vp.zoom;
                let ring_color = if s.valid {
                    self.theme.wire_live
                } else {
                    self.theme.wire_invalid
                };
                window.paint_quad(quad(
                    Bounds::new(
                        point(sp.x - px(r), sp.y - px(r)),
                        size(px(r * 2.0), px(r * 2.0)),
                    ),
                    px(r),
                    rgba(0x00000000),
                    px(1.8),
                    ring_color,
                    gpui::BorderStyle::Solid,
                ));
            }
        }

        // 5. Wire-cut gesture trail
        if let Interaction::CuttingWires { points_world, .. } = &self.interaction
            && points_world.len() >= 2
        {
            let mut cut_path = PathBuilder::stroke(px(2.4)).dash_array(&[px(8.0), px(5.0)]);
            cut_path.move_to(to_win(points_world[0]));
            for &pt in &points_world[1..] {
                cut_path.line_to(to_win(pt));
            }
            if let Ok(path) = cut_path.build() {
                window.paint_path(path, self.theme.wire_cut_line);
            }
        }

        // 6. Marquee selection box
        if let Interaction::Marquee {
            start_world,
            current_world,
            ..
        } = &self.interaction
        {
            let mr = vp.world_rect_to_screen(Rect::from_points(*start_world, *current_world));
            window.paint_quad(quad(
                Bounds::new(
                    point(origin.x + px(mr.x), origin.y + px(mr.y)),
                    size(px(mr.w), px(mr.h)),
                ),
                px(3.0),
                self.theme.marquee_fill,
                px(1.5),
                self.theme.marquee_border,
                gpui::BorderStyle::Solid,
            ));
        }
    }

    fn render_node(&self, node: &GraphNode, window: &mut Window) -> AnyElement {
        let vp = self.viewport;
        let z = vp.zoom;
        let selected = self.graph.selection.nodes.contains(&node.id);
        let screen_pos = vp.world_to_screen(node.position);
        let bounds = node.bounds();
        let sw = bounds.w * z;
        let sh = bounds.h * z;

        match &node.kind {
            NodeKind::Reroute { color_rgba } => {
                let fill: Hsla = color_rgba
                    .map(|c| rgba(c).into())
                    .unwrap_or(self.theme.reroute_fill);
                let border = if selected {
                    self.theme.node_selected_border
                } else {
                    self.theme.port_ring
                };
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "node-{}",
                        node.id
                    ))))
                    .absolute()
                    .left(px(screen_pos.x))
                    .top(px(screen_pos.y))
                    .w(px(REROUTE_RADIUS * 2.0 * z))
                    .h(px(REROUTE_RADIUS * 2.0 * z))
                    .rounded_full()
                    .bg(fill)
                    .border(px(if selected { 2.5 } else { 1.8 }))
                    .border_color(border)
                    .into_any_element()
            }
            NodeKind::Section {
                description,
                collapsed,
                accent_rgba,
                header_port,
                rows,
            } => {
                let accent: Hsla = accent_rgba
                    .map(|c| rgba(c).into())
                    .unwrap_or(self.theme.port_default);
                let border_color = if selected {
                    self.theme.node_selected_border
                } else {
                    self.theme.node_border
                };
                let font_sm = (11.0 * z).round().clamp(8.0, 20.0);
                let font_xs = (10.0 * z).round().clamp(7.0, 16.0);
                let pad_x = (10.0 * z).max(3.0);
                let radius = (8.0 * z).clamp(4.0, 12.0);
                let hover_border = self.theme.node_hover_border;

                let mut card = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "node-{}",
                        node.id
                    ))))
                    .absolute()
                    .left(px(screen_pos.x))
                    .top(px(screen_pos.y))
                    .w(px(sw))
                    .h(px(sh))
                    .rounded(px(radius))
                    .bg(self.theme.node_bg)
                    .border_1()
                    .border_color(border_color)
                    .when(!selected, |el| el.hover(move |s| s.border_color(hover_border)))
                    .flex()
                    .flex_col();

                // Artisan TileHeader: 6px dot + 11px uppercase mono title + quiet meta, dashed rule below
                let chevron = if *collapsed { "›" } else { "↓" };
                let header = div()
                    .h(px(NODE_HEADER_HEIGHT * z))
                    .px(px(pad_x))
                    .cursor(if matches!(self.interaction, Interaction::DraggingNodes { .. } | Interaction::Panning { .. }) {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0 * z))
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_size(px(font_sm))
                                    .text_color(self.theme.node_muted_text)
                                    .child(chevron),
                            )
                            .child(
                                div()
                                    .w(px((5.5 * z).clamp(3.5, 8.0)))
                                    .h(px((5.5 * z).clamp(3.5, 8.0)))
                                    .rounded_full()
                                    .bg(accent),
                            )
                            .child(
                                div()
                                    .text_size(px(font_sm))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(self.theme.node_text)
                                    .truncate()
                                    .child(node.title.to_uppercase()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0 * z))
                            .child(
                                div()
                                    .text_size(px(font_xs))
                                    .text_color(self.theme.node_muted_text)
                                    .child(format!("{}", rows.len())),
                            )
                            .when_some(header_port.as_ref(), |el, hp| {
                                el.child(
                                    div()
                                        .px(px(4.0 * z))
                                        .py(px(1.0 * z))
                                        .rounded(px(4.0 * z))
                                        .bg(self.theme.well_bg)
                                        .text_size(px(font_xs))
                                        .text_color(self.theme.node_muted_text)
                                        .child(hp.label.clone()),
                                )
                            }),
                    );
                card = card.child(header);

                if !*collapsed {
                    card = card.child(paint_dashed_rule(self.theme.node_border));
                    if let Some(desc) = description.as_deref().filter(|d| !d.is_empty()) {
                        card = card.child(
                            div()
                                .h(px(22.0 * z))
                                .px(px(pad_x))
                                .flex()
                                .items_center()
                                .text_size(px(font_xs))
                                .text_color(self.theme.node_muted_text)
                                .truncate()
                                .child(desc.to_owned()),
                        );
                    }
                    for (row_idx, row) in rows.iter().enumerate() {
                        if row_idx > 0 {
                            card = card.child(paint_dashed_rule(self.theme.node_border));
                        }
                        let custom_row = self
                            .section_row_renderer
                            .as_ref()
                            .and_then(|render_fn| render_fn(node, row, z, window));
                        if let Some(row_el) = custom_row {
                            card = card.child(
                                div()
                                    .h(px(SECTION_ROW_HEIGHT * z))
                                    .px(px(pad_x))
                                    .flex()
                                    .items_center()
                                    .overflow_hidden()
                                    .child(row_el),
                            );
                        } else {
                            card = card.child(
                                div()
                                    .h(px(SECTION_ROW_HEIGHT * z))
                                    .px(px(pad_x))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0 * z))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .text_size(px(font_sm))
                                            .text_color(self.theme.node_text)
                                            .truncate()
                                            .child(row.label.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0 * z))
                                            .when_some(row.value_preview.as_ref(), |el, val| {
                                                el.child(
                                                    div()
                                                        .px(px(5.0 * z))
                                                        .py(px(1.0 * z))
                                                        .rounded(px(4.0 * z))
                                                        .bg(self.theme.well_bg)
                                                        .text_size(px(font_xs))
                                                        .when_some(
                                                            self.theme.mono_font_family.clone(),
                                                            |el, f| el.font_family(f),
                                                        )
                                                        .text_color(self.theme.node_text)
                                                        .child(val.clone()),
                                                )
                                            })
                                            .when_some(row.type_badge.as_ref(), |el, badge| {
                                                el.child(
                                                    div()
                                                        .text_size(px(font_xs))
                                                        .text_color(self.theme.node_muted_text)
                                                        .child(badge.clone()),
                                                )
                                            }),
                                    ),
                            );
                        }
                    }
                }

                // Render section port sockets (8px circles/squares: open ring when idle, filled when connected)
                let mut port_dots = Vec::new();
                node.for_each_port_pos(|port, world_pos| {
                    let sp = vp.world_to_screen(world_pos);
                    let rel_x = sp.x - screen_pos.x;
                    let rel_y = sp.y - screen_pos.y;
                    let r = (4.0 * z).clamp(2.8, 8.0);
                    let is_hovered = self.hovered_port.as_ref().is_some_and(|(ep, dir)| {
                        ep.node == node.id && ep.port == port.id && *dir == port.direction
                    });
                    let is_connected = self.is_port_connected(&node.id, &port.id, port.direction);
                    let dot_r = if is_hovered { r * 1.25 } else { r };
                    let marker = port.color(self.theme.port_default);
                    let is_spatial = is_spatial_type_tag(&port.type_tag);
                    let sock_radius = if is_spatial { px((2.0 * z).clamp(1.0, 3.0)) } else { px(dot_r) };
                    let (bg_col, ring_col, border_w) = if is_connected || is_hovered {
                        (marker, self.theme.port_ring, (1.5 * z).clamp(1.0, 2.2))
                    } else {
                        (self.theme.port_ring, marker, (1.4 * z).clamp(1.0, 2.0))
                    };
                    port_dots.push(
                        div()
                            .absolute()
                            .left(px(rel_x - dot_r))
                            .top(px(rel_y - dot_r))
                            .w(px(dot_r * 2.0))
                            .h(px(dot_r * 2.0))
                            .rounded(sock_radius)
                            .bg(bg_col)
                            .border(px(border_w))
                            .border_color(ring_col),
                    );
                });
                card = card.children(port_dots);

                card.into_any_element()
            }
            NodeKind::Standard {
                subtitle,
                badge,
                accent_rgba,
                body_height,
                resizable,
                ..
            } => {
                let accent: Hsla = accent_rgba
                    .map(|c| rgba(c).into())
                    .unwrap_or(self.theme.port_default);
                let border_color = if selected {
                    self.theme.node_selected_border
                } else {
                    match node.status {
                        NodeStatus::Error => self.theme.status_error,
                        _ => self.theme.node_border,
                    }
                };
                let font_title = (11.0 * z).round().clamp(8.0, 20.0);
                let font_port = (10.5 * z).round().clamp(7.0, 18.0);
                let font_badge = (9.5 * z).round().clamp(7.0, 15.0);
                let pad_x = (10.0 * z).max(3.0);
                let radius = (8.0 * z).clamp(4.0, 12.0);
                let hover_border = self.theme.node_hover_border;

                let mut card = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "node-{}",
                        node.id
                    ))))
                    .absolute()
                    .left(px(screen_pos.x))
                    .top(px(screen_pos.y))
                    .w(px(sw))
                    .h(px(sh))
                    .rounded(px(radius))
                    .bg(self.theme.node_bg)
                    .border_1()
                    .border_color(border_color)
                    .when(!selected && !matches!(node.status, NodeStatus::Error), |el| {
                        el.hover(move |s| s.border_color(hover_border))
                    })
                    .flex()
                    .flex_col();

                if node.dimmed {
                    card = card.opacity(0.45);
                }

                let status_dot_color: Option<Hsla> = match node.status {
                    NodeStatus::Idle => None,
                    NodeStatus::Running => Some(self.theme.status_running),
                    NodeStatus::Ok => Some(self.theme.status_ok),
                    NodeStatus::Error => Some(self.theme.status_error),
                    NodeStatus::Pruned => Some(self.theme.status_pruned),
                };
                let timing_text = node.status_ms.map(|ms| {
                    if ms >= 100.0 {
                        format!("{:.0}ms", ms)
                    } else {
                        format!("{:.1}ms", ms)
                    }
                });

                // Artisan TileHeader: flat surface, 6px dot, 11px uppercase mono title, dashed separator below
                let header = div()
                    .h(px(NODE_HEADER_HEIGHT * z))
                    .px(px(pad_x))
                    .cursor(if matches!(self.interaction, Interaction::DraggingNodes { .. } | Interaction::Panning { .. }) {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0 * z))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0 * z))
                            .overflow_hidden()
                            .child({
                                let d = (5.5 * z).clamp(3.5, 8.0);
                                div()
                                    .w(px(d))
                                    .h(px(d))
                                    .rounded_full()
                                    .bg(status_dot_color.unwrap_or(accent))
                            })
                            .child(
                                div()
                                    .text_size(px(font_title))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(self.theme.node_text)
                                    .truncate()
                                    .child(node.title.to_uppercase()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0 * z))
                            .when_some(timing_text, |el, tm| {
                                el.child(
                                    div()
                                        .text_size(px(font_badge))
                                        .when_some(
                                            self.theme.mono_font_family.clone(),
                                            |el, f| el.font_family(f),
                                        )
                                        .text_color(self.theme.node_muted_text)
                                        .child(tm),
                                )
                            })
                            .when_some(badge.as_ref(), |el, b| {
                                el.child(
                                    div()
                                        .text_size(px(font_badge))
                                        .text_color(self.theme.node_muted_text)
                                        .child(b.clone()),
                                )
                            }),
                    );
                card = card.child(header);
                if !node.inputs.is_empty() || !node.outputs.is_empty() || *body_height > 0.0 {
                    card = card.child(paint_dashed_rule(self.theme.node_border));
                }

                // Ports section (aligned row-by-row with `node.port_positions()`)
                let row_count = node.inputs.len().max(node.outputs.len());
                if row_count > 0 {
                    let mut ports_box = div()
                        .pt(px(3.0 * z))
                        .pb(px(3.0 * z))
                        .flex()
                        .flex_col();
                    for idx in 0..row_count {
                        let inp = node.inputs.get(idx);
                        let out = node.outputs.get(idx);
                        ports_box = ports_box.child(
                            div()
                                .h(px(PORT_ROW_HEIGHT * z))
                                .px(px(pad_x))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0 * z))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0 * z))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .text_size(px(font_port))
                                                .text_color(self.theme.node_text)
                                                .truncate()
                                                .child(
                                                    inp.map(|p| p.label.clone()).unwrap_or_default(),
                                                ),
                                        )
                                        .when_some(
                                            inp.filter(|p| !p.type_tag.is_empty() && p.type_tag != p.label),
                                            |el, p| {
                                                el.child(
                                                    div()
                                                        .text_size(px(font_badge))
                                                        .text_color(self.theme.node_muted_text)
                                                        .truncate()
                                                        .child(p.type_tag.clone()),
                                                )
                                            },
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0 * z))
                                        .overflow_hidden()
                                        .when_some(
                                            out.filter(|p| !p.type_tag.is_empty() && p.type_tag != p.label),
                                            |el, p| {
                                                el.child(
                                                    div()
                                                        .text_size(px(font_badge))
                                                        .text_color(self.theme.node_muted_text)
                                                        .truncate()
                                                        .child(p.type_tag.clone()),
                                                )
                                            },
                                        )
                                        .child(
                                            div()
                                                .text_size(px(font_port))
                                                .text_color(self.theme.node_muted_text)
                                                .truncate()
                                                .child(
                                                    out.map(|p| p.label.clone()).unwrap_or_default(),
                                                ),
                                        ),
                                ),
                        );
                    }
                    card = card.child(ports_box);
                }

                // Custom `AnyElement` body slot (or subtitle fallback)
                if *body_height > 0.0 {
                    let body_content = self
                        .body_renderer
                        .as_ref()
                        .and_then(|render_fn| render_fn(node, &self.graph, z, window));
                    if let Some(elem) = body_content {
                        card = card.child(
                            div()
                                .h(px(*body_height * z))
                                .px(px(pad_x))
                                .overflow_hidden()
                                .child(elem),
                        );
                    } else if let Some(sub) = subtitle {
                        card = card.child(
                            div()
                                .h(px(*body_height * z))
                                .px(px(pad_x))
                                .flex()
                                .items_center()
                                .text_size(px(font_badge))
                                .text_color(self.theme.node_muted_text)
                                .truncate()
                                .child(sub.clone()),
                        );
                    }
                }

                // Port sockets on the left & right borders (8px circles/squares: open ring vs filled connected)
                let mut port_dots = Vec::new();
                node.for_each_port_pos(|port, world_pos| {
                    let sp = vp.world_to_screen(world_pos);
                    let rel_x = sp.x - screen_pos.x;
                    let rel_y = sp.y - screen_pos.y;
                    let r = (4.0 * z).clamp(2.8, 8.0);
                    let is_hovered = self.hovered_port.as_ref().is_some_and(|(ep, dir)| {
                        ep.node == node.id && ep.port == port.id && *dir == port.direction
                    });
                    let is_connected = self.is_port_connected(&node.id, &port.id, port.direction);
                    let dot_r = if is_hovered { r * 1.25 } else { r };
                    let marker = port.color(self.theme.port_default);
                    let is_spatial = is_spatial_type_tag(&port.type_tag);
                    let sock_radius = if is_spatial { px((2.0 * z).clamp(1.0, 3.0)) } else { px(dot_r) };
                    let (bg_col, ring_col, border_w) = if is_connected || is_hovered {
                        (marker, self.theme.port_ring, (1.5 * z).clamp(1.0, 2.2))
                    } else {
                        (self.theme.port_ring, marker, (1.4 * z).clamp(1.0, 2.0))
                    };
                    port_dots.push(
                        div()
                            .absolute()
                            .left(px(rel_x - dot_r))
                            .top(px(rel_y - dot_r))
                            .w(px(dot_r * 2.0))
                            .h(px(dot_r * 2.0))
                            .rounded(sock_radius)
                            .bg(bg_col)
                            .border(px(border_w))
                            .border_color(ring_col),
                    );
                });
                card = card.children(port_dots);

                if *resizable {
                    let grip = (6.0 * z).clamp(4.0, 9.0);
                    card = card.child(
                        div()
                            .absolute()
                            .right(px(4.0 * z))
                            .bottom(px(4.0 * z))
                            .w(px(grip))
                            .h(px(grip))
                            .rounded(px(1.5))
                            .bg(self.theme.node_hover_border),
                    );
                }

                card.into_any_element()
            }
        }
    }

    fn is_port_connected(&self, node_id: &NodeId, port_id: &crate::ids::PortId, dir: PortDirection) -> bool {
        self.graph.edges.values().any(|e| match dir {
            PortDirection::Output => e.source.node == *node_id && e.source.port == *port_id,
            PortDirection::Input => e.target.node == *node_id && e.target.port == *port_id,
        })
    }
}

fn is_spatial_type_tag(tag: &str) -> bool {
    let t = tag.to_ascii_lowercase();
    t.contains("schem")
        || t.contains("block")
        || t.contains("palette")
        || t.contains("grid")
        || t.contains("image")
        || t.contains("file")
        || t.contains("field")
        || t.contains("material")
        || t.contains("build")
}

fn paint_dashed_rule(color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let y = bounds.origin.y + bounds.size.height * 0.5;
            let mut stroke = PathBuilder::stroke(px(1.0)).dash_array(&[px(4.0), px(3.0)]);
            stroke.move_to(point(bounds.origin.x, y));
            stroke.line_to(point(bounds.origin.x + bounds.size.width, y));
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w_full()
    .h(px(1.0))
    .flex_shrink_0()
    .into_any_element()
}

trait DivExt: Sized {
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

impl DivExt for gpui::Div {}
impl DivExt for gpui::Stateful<gpui::Div> {}

impl Render for GraphCanvasView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_ref = self.canvas_bounds.clone();
        let canvas_view = cx.entity().clone();
        let stored_bounds = *self.canvas_bounds.borrow();
        let canvas_w: f32 = stored_bounds.size.width.into();
        let canvas_h: f32 = stored_bounds.size.height.into();

        // Frame the graph once layout bounds are known, and again while the layout is still
        // settling, until the user moves the view.
        if canvas_w > 32.0 && canvas_h > 32.0 {
            let resized = self
                .auto_framed_for
                .is_some_and(|(w, h)| (w - canvas_w).abs() > 0.5 || (h - canvas_h).abs() > 0.5);
            if self.needs_initial_fit || resized {
                self.frame_for_reading();
            }
        }

        let visible_world = if canvas_w > 1.0 && canvas_h > 1.0 {
            self.viewport
                .visible_world_rect(canvas_w, canvas_h)
                .expand(96.0)
        } else {
            Rect::new(-10_000.0, -10_000.0, 20_000.0, 20_000.0)
        };

        // Frame titles (culled)
        let frame_labels: Vec<AnyElement> = self
            .graph
            .frames
            .values()
            .filter(|f| f.rect.intersects(visible_world))
            .map(|frame| {
                let sp = self.viewport.world_to_screen(frame.rect.min());
                let font_sz = (12.0 * self.viewport.zoom).round().clamp(8.0, 22.0);
                div()
                    .absolute()
                    .left(px(sp.x + 10.0 * self.viewport.zoom))
                    .top(px(sp.y + 5.0 * self.viewport.zoom))
                    .text_size(px(font_sz))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(self.theme.node_muted_text)
                    .child(frame.title.clone())
                    .into_any_element()
            })
            .collect();

        // Viewport-culled nodes
        let node_elements: Vec<AnyElement> = self
            .graph
            .nodes
            .values()
            .filter(|n| n.bounds().intersects(visible_world))
            .map(|n| self.render_node(n, window))
            .collect();

        // Connection rejection tooltip if hovering incompatible port
        let reject_badge: Option<AnyElement> = match &self.interaction {
            Interaction::Connecting {
                cursor_world,
                reject_reason: Some(reason),
                ..
            } => {
                let sp = self.viewport.world_to_screen(*cursor_world);
                Some(
                    div()
                        .absolute()
                        .left(px(sp.x + 14.0))
                        .top(px(sp.y - 24.0))
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .bg(self.theme.error_bg)
                        .border_1()
                        .border_color(self.theme.wire_invalid)
                        .text_xs()
                        .text_color(self.theme.error_text)
                        .child(reason.clone())
                        .into_any_element(),
                )
            }
            _ => None,
        };

        // HUD zoom + mode indicator in bottom-left
        let zoom_pct = (self.viewport.zoom * 100.0).round() as i32;
        let hud_text = format!(
            "{}%  ·  {} nodes  ·  {} edges{}{}",
            zoom_pct,
            self.graph.nodes.len(),
            self.graph.edges.len(),
            if self.pan_mode || self.space_panning {
                "  ·  HAND"
            } else {
                ""
            },
            if self.graph.snap_to_grid {
                "  ·  SNAP"
            } else {
                ""
            }
        );

        let canvas_cursor = match &self.interaction {
            Interaction::Panning { .. }
            | Interaction::DraggingNodes { .. }
            | Interaction::DraggingFrame { .. } => CursorStyle::ClosedHand,
            Interaction::Connecting { .. } | Interaction::CuttingWires { .. } => {
                CursorStyle::Crosshair
            }
            _ if self.hovered_port.is_some() => CursorStyle::Crosshair,
            _ if self.pan_mode || self.space_panning => CursorStyle::OpenHand,
            _ => CursorStyle::Arrow,
        };

        // A gesture that began on the canvas follows the pointer wherever it goes (over the side
        // panes, the toolbar, and outside the window while the platform keeps sending events) and
        // ends wherever the button comes up. The element's own listeners only hear the pointer
        // while it is over the canvas, so the gesture listens on the window for as long as it lasts.
        let gesture_active = !matches!(self.interaction, Interaction::Idle);
        let gesture_view = cx.entity().clone();
        let bounds_view = cx.entity().clone();
        let bg_canvas = canvas(
            move |bounds, window, cx| {
                let prev = *bounds_ref.borrow();
                *bounds_ref.borrow_mut() = bounds;
                let dw = (f32::from(prev.size.width) - f32::from(bounds.size.width)).abs();
                let dh = (f32::from(prev.size.height) - f32::from(bounds.size.height)).abs();
                if dw > 0.5 || dh > 0.5 {
                    let view = bounds_view.clone();
                    window.defer(cx, move |_window, cx| {
                        view.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            move |bounds, _, window, cx| {
                canvas_view.read(cx).paint_background_layer(bounds, window);
                if gesture_active {
                    let view = gesture_view.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            cx.stop_propagation();
                            view.update(cx, |this, cx| this.handle_mouse_move(event, window, cx));
                        }
                    });
                    let view = gesture_view.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            cx.stop_propagation();
                            view.update(cx, |this, cx| this.handle_mouse_up(event, window, cx));
                        }
                    });
                }
            },
        )
        .size_full()
        .absolute()
        .top_0()
        .left_0();

        div()
            .id("gpui-graph-canvas")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .overflow_hidden()
            .cursor(canvas_cursor)
            .bg(self.theme.canvas_bg)
            .when_some(self.theme.font_family.clone(), |el, f| el.font_family(f))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::handle_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::handle_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::handle_mouse_up))
            .on_scroll(cx.listener(Self::handle_scroll_wheel))
            .on_pinch(cx.listener(Self::handle_pinch))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_key_up(cx.listener(Self::handle_key_up))
            .child(bg_canvas)
            .children(frame_labels)
            .children(node_elements)
            .when_some(reject_badge, |el, badge| el.child(badge))
            .child(
                div()
                    .absolute()
                    .left(px(12.0))
                    .bottom(px(10.0))
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .bg(self.theme.hud_bg)
                    .border_1()
                    .border_color(self.theme.node_border)
                    .text_size(px(11.0))
                    .when_some(self.theme.mono_font_family.clone(), |el, f| {
                        el.font_family(f)
                    })
                    .text_color(self.theme.node_muted_text)
                    .child(hud_text),
            )
    }
}
