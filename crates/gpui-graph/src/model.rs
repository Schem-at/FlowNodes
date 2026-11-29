use gpui::Hsla;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::geometry::{Rect, Vec2};
use crate::ids::{EdgeId, FrameId, NodeId, PortId};

/// Port direction on a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PortDirection {
    Input,
    Output,
}

/// Endpoint identifying a specific port on a specific node.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PortEndpoint {
    pub node: NodeId,
    pub port: PortId,
}

impl PortEndpoint {
    pub fn new(node: impl Into<NodeId>, port: impl Into<PortId>) -> Self {
        Self {
            node: node.into(),
            port: port.into(),
        }
    }
}

/// Port descriptor rendered along a node's left (Input) or right (Output) edge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PortSpec {
    pub id: PortId,
    pub label: String,
    pub direction: PortDirection,
    /// Opaque type tag used by consumer `can_connect` hooks and tooltips.
    #[serde(default)]
    pub type_tag: String,
    /// Optional RGBA hex override (`0xRRGGBBAA`) for serializable port/wire color.
    #[serde(default)]
    pub color_rgba: Option<u32>,
}

impl PortSpec {
    pub fn input(id: impl Into<PortId>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            direction: PortDirection::Input,
            type_tag: String::new(),
            color_rgba: None,
        }
    }

    pub fn output(id: impl Into<PortId>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            direction: PortDirection::Output,
            type_tag: String::new(),
            color_rgba: None,
        }
    }

    pub fn with_type(mut self, type_tag: impl Into<String>, color_rgba: u32) -> Self {
        self.type_tag = type_tag.into();
        self.color_rgba = Some(color_rgba);
        self
    }

    pub fn color(&self, fallback: Hsla) -> Hsla {
        self.color_rgba
            .map(|hex| gpui::rgba(hex).into())
            .unwrap_or(fallback)
    }
}

/// A single row inside a multi-row collapsible `Section` card.
///
/// Each row carries an optional input port and/or output port (plus a short value
/// summary and underlying `member_node_id` when representing a derived card).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SectionRow {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub value_preview: Option<String>,
    #[serde(default)]
    pub type_badge: Option<String>,
    #[serde(default)]
    pub input_port: Option<PortSpec>,
    #[serde(default)]
    pub output_port: Option<PortSpec>,
}

/// Optional runtime execution status displayed as a header indicator on a node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeStatus {
    #[default]
    Idle,
    Running,
    Ok,
    Error,
    Pruned,
}

/// Node visual/structural variant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum NodeKind {
    Standard {
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        badge: Option<String>,
        #[serde(default)]
        accent_rgba: Option<u32>,
        /// Extra vertical space reserved for the custom `AnyElement` body slot (world px).
        #[serde(default)]
        body_height: f32,
        /// When true, pointer events inside the body slot pass directly to embedded GPUI widgets
        /// instead of initiating node dragging.
        #[serde(default)]
        body_interactive: bool,
        /// When true, renders a bottom-right corner handle allowing interactive width/body resize.
        #[serde(default)]
        resizable: bool,
    },
    /// Compact circular pass-through junction dot.
    Reroute {
        #[serde(default)]
        color_rgba: Option<u32>,
    },
    /// Multi-row collapsible card with per-row ports and an optional header port
    /// (e.g. Flow format-3 merged input/output sections with `emitObject`).
    Section {
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        collapsed: bool,
        #[serde(default)]
        accent_rgba: Option<u32>,
        #[serde(default)]
        header_port: Option<PortSpec>,
        #[serde(default)]
        rows: Vec<SectionRow>,
    },
}

impl Default for NodeKind {
    fn default() -> Self {
        Self::Standard {
            subtitle: None,
            badge: None,
            accent_rgba: None,
            body_height: 0.0,
            body_interactive: false,
            resizable: false,
        }
    }
}

/// A single node on the canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: NodeId,
    pub title: String,
    pub position: Vec2,
    pub width: f32,
    pub kind: NodeKind,
    #[serde(default)]
    pub inputs: Vec<PortSpec>,
    #[serde(default)]
    pub outputs: Vec<PortSpec>,
    #[serde(default)]
    pub status: NodeStatus,
    #[serde(default)]
    pub status_ms: Option<f64>,
    #[serde(default)]
    pub dimmed: bool,
}

/// Layout metrics in world coordinates (unscaled by viewport zoom).
pub const NODE_HEADER_HEIGHT: f32 = 34.0;
pub const PORT_ROW_HEIGHT: f32 = 26.0;
pub const SECTION_ROW_HEIGHT: f32 = 42.0;
pub const NODE_PADDING_BOTTOM: f32 = 10.0;
pub const REROUTE_RADIUS: f32 = 10.0;
pub const PORT_DOT_RADIUS: f32 = 6.0;
pub const FRAME_HEADER_HEIGHT: f32 = 28.0;

impl GraphNode {
    pub fn standard(id: impl Into<NodeId>, title: impl Into<String>, position: Vec2) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            position,
            width: 240.0,
            kind: NodeKind::default(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            status: NodeStatus::Idle,
            status_ms: None,
            dimmed: false,
        }
    }

    pub fn reroute(id: impl Into<NodeId>, position: Vec2, color_rgba: Option<u32>) -> Self {
        let mut inp = PortSpec::input("in", "");
        inp.color_rgba = color_rgba;
        let mut out = PortSpec::output("out", "");
        out.color_rgba = color_rgba;
        Self {
            id: id.into(),
            title: String::new(),
            position,
            width: REROUTE_RADIUS * 2.0,
            kind: NodeKind::Reroute { color_rgba },
            inputs: vec![inp],
            outputs: vec![out],
            status: NodeStatus::Idle,
            status_ms: None,
            dimmed: false,
        }
    }

    /// World-space rectangle of the interactive body slot (Standard nodes with `body_interactive: true`
    /// OR expanded Section cards whose rows contain embedded inline controls).
    pub fn interactive_body_rect(&self) -> Option<Rect> {
        match &self.kind {
            NodeKind::Standard {
                body_height,
                body_interactive: true,
                ..
            } if *body_height > 0.0 => {
                let port_rows = self.inputs.len().max(self.outputs.len());
                let ports_h = if port_rows > 0 {
                    port_rows as f32 * PORT_ROW_HEIGHT + 6.0
                } else {
                    0.0
                };
                Some(Rect::new(
                    self.position.x + 12.0,
                    self.position.y + NODE_HEADER_HEIGHT + ports_h,
                    (self.width - 24.0).max(16.0),
                    *body_height,
                ))
            }
            NodeKind::Section {
                collapsed: false,
                description,
                rows,
                ..
            } if !rows.is_empty() => {
                let desc_h = if description.as_deref().is_some_and(|d| !d.is_empty()) {
                    22.0
                } else {
                    0.0
                };
                // Isolate the inline control region (keep a 14px margin on left/right for port grabs!)
                Some(Rect::new(
                    self.position.x + 14.0,
                    self.position.y + NODE_HEADER_HEIGHT + desc_h,
                    (self.width - 28.0).max(16.0),
                    rows.len() as f32 * SECTION_ROW_HEIGHT,
                ))
            }
            _ => None,
        }
    }

    /// World-space resize handle rectangle at the bottom-right corner for resizable Standard nodes.
    pub fn resize_handle_rect(&self) -> Option<Rect> {
        if matches!(
            self.kind,
            NodeKind::Standard {
                resizable: true,
                ..
            }
        ) {
            let b = self.bounds();
            let s = 14.0;
            Some(Rect::new(b.x + b.w - s, b.y + b.h - s, s, s))
        } else {
            None
        }
    }

    /// Compute the deterministic world-space height of this node.
    pub fn computed_height(&self) -> f32 {
        match &self.kind {
            NodeKind::Standard { body_height, .. } => {
                let port_rows = self.inputs.len().max(self.outputs.len());
                let ports_h = if port_rows > 0 {
                    port_rows as f32 * PORT_ROW_HEIGHT + 6.0
                } else {
                    0.0
                };
                NODE_HEADER_HEIGHT + ports_h + body_height.max(0.0) + NODE_PADDING_BOTTOM
            }
            NodeKind::Reroute { .. } => REROUTE_RADIUS * 2.0,
            NodeKind::Section {
                collapsed,
                description,
                rows,
                ..
            } => {
                if *collapsed {
                    NODE_HEADER_HEIGHT + 6.0
                } else {
                    let desc_h = if description.as_deref().is_some_and(|d| !d.is_empty()) {
                        22.0
                    } else {
                        0.0
                    };
                    NODE_HEADER_HEIGHT
                        + desc_h
                        + (rows.len().max(1) as f32 * SECTION_ROW_HEIGHT)
                        + NODE_PADDING_BOTTOM
                }
            }
        }
    }

    pub fn bounds(&self) -> Rect {
        match &self.kind {
            NodeKind::Reroute { .. } => Rect::new(
                self.position.x,
                self.position.y,
                REROUTE_RADIUS * 2.0,
                REROUTE_RADIUS * 2.0,
            ),
            _ => Rect::new(
                self.position.x,
                self.position.y,
                self.width,
                self.computed_height(),
            ),
        }
    }

    /// Visit every port on this node together with its exact world-space anchor center
    /// without allocating.
    pub fn for_each_port_pos<'a>(&'a self, mut f: impl FnMut(&'a PortSpec, Vec2)) {
        match &self.kind {
            NodeKind::Reroute { .. } => {
                let c = Vec2::new(
                    self.position.x + REROUTE_RADIUS,
                    self.position.y + REROUTE_RADIUS,
                );
                if let Some(p) = self.inputs.first() {
                    f(p, Vec2::new(c.x - REROUTE_RADIUS, c.y));
                }
                if let Some(p) = self.outputs.first() {
                    f(p, Vec2::new(c.x + REROUTE_RADIUS, c.y));
                }
            }
            NodeKind::Standard { .. } => {
                for (idx, port) in self.inputs.iter().enumerate() {
                    let y = self.position.y
                        + NODE_HEADER_HEIGHT
                        + 3.0
                        + (idx as f32 + 0.5) * PORT_ROW_HEIGHT;
                    f(port, Vec2::new(self.position.x, y));
                }
                for (idx, port) in self.outputs.iter().enumerate() {
                    let y = self.position.y
                        + NODE_HEADER_HEIGHT
                        + 3.0
                        + (idx as f32 + 0.5) * PORT_ROW_HEIGHT;
                    f(port, Vec2::new(self.position.x + self.width, y));
                }
            }
            NodeKind::Section {
                collapsed,
                description,
                header_port,
                rows,
                ..
            } => {
                let header_mid_y = self.position.y + NODE_HEADER_HEIGHT * 0.5;
                if let Some(hp) = header_port {
                    let x = match hp.direction {
                        PortDirection::Input => self.position.x,
                        PortDirection::Output => self.position.x + self.width,
                    };
                    f(hp, Vec2::new(x, header_mid_y));
                }
                let desc_h = if description.as_deref().is_some_and(|d| !d.is_empty()) {
                    22.0
                } else {
                    0.0
                };
                for (idx, row) in rows.iter().enumerate() {
                    let y = if *collapsed {
                        header_mid_y
                    } else {
                        self.position.y
                            + NODE_HEADER_HEIGHT
                            + desc_h
                            + (idx as f32 + 0.5) * SECTION_ROW_HEIGHT
                    };
                    if let Some(ip) = &row.input_port {
                        f(ip, Vec2::new(self.position.x, y));
                    }
                    if let Some(op) = &row.output_port {
                        f(op, Vec2::new(self.position.x + self.width, y));
                    }
                }
            }
        }
    }

    /// Iterate every port on this node together with its exact world-space anchor center.
    pub fn port_positions(&self) -> Vec<(PortSpec, Vec2)> {
        let mut out = Vec::new();
        self.for_each_port_pos(|p, pos| out.push((p.clone(), pos)));
        out
    }

    /// Allocation-free lookup of a port's world position and spec reference.
    pub fn find_port_ref(&self, direction: PortDirection, port_id: &PortId) -> Option<(&PortSpec, Vec2)> {
        let mut found = None;
        self.for_each_port_pos(|p, pos| {
            if found.is_none() && p.direction == direction && &p.id == port_id {
                found = Some((p, pos));
            }
        });
        found
    }

    pub fn find_port(&self, direction: PortDirection, port_id: &PortId) -> Option<(PortSpec, Vec2)> {
        self.find_port_ref(direction, port_id)
            .map(|(p, pos)| (p.clone(), pos))
    }

    pub fn is_collapsed_section(&self) -> bool {
        matches!(
            self.kind,
            NodeKind::Section {
                collapsed: true,
                ..
            }
        )
    }
}

/// Directed edge between an output port and an input port.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub id: EdgeId,
    pub source: PortEndpoint,
    pub target: PortEndpoint,
    /// Optional RGBA color override (`0xRRGGBBAA`); if `None`, inherits source port color.
    #[serde(default)]
    pub color_rgba: Option<u32>,
    #[serde(default)]
    pub label: Option<String>,
}

impl GraphEdge {
    pub fn new(
        id: impl Into<EdgeId>,
        source: PortEndpoint,
        target: PortEndpoint,
    ) -> Self {
        Self {
            id: id.into(),
            source,
            target,
            color_rgba: None,
            label: None,
        }
    }

    pub fn with_color(mut self, rgba: u32) -> Self {
        self.color_rgba = Some(rgba);
        self
    }
}

/// Visual grouping backdrop/frame placed behind nodes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameNode {
    pub id: FrameId,
    pub title: String,
    pub rect: Rect,
    #[serde(default)]
    pub color_rgba: Option<u32>,
}

impl FrameNode {
    pub fn new(id: impl Into<FrameId>, title: impl Into<String>, rect: Rect) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            rect,
            color_rgba: None,
        }
    }

    pub fn header_rect(&self) -> Rect {
        Rect::new(self.rect.x, self.rect.y, self.rect.w, FRAME_HEADER_HEIGHT)
    }

    pub fn resize_handle_rect(&self) -> Rect {
        let s = 16.0;
        Rect::new(
            self.rect.x + self.rect.w - s,
            self.rect.y + self.rect.h - s,
            s,
            s,
        )
    }
}

/// Selection state for nodes, edges, and frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub nodes: HashSet<NodeId>,
    pub edges: HashSet<EdgeId>,
    pub frames: HashSet<FrameId>,
}

impl Selection {
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.edges.clear();
        self.frames.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.edges.is_empty() && self.frames.is_empty()
    }

    pub fn select_only_node(&mut self, id: NodeId) {
        self.clear();
        self.nodes.insert(id);
    }

    pub fn select_only_edge(&mut self, id: EdgeId) {
        self.clear();
        self.edges.insert(id);
    }

    pub fn select_only_frame(&mut self, id: FrameId) {
        self.clear();
        self.frames.insert(id);
    }
}

/// Clipboard payload for generic graph copy/paste.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphClipboard {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// Complete serializable graph state (order-preserving via `IndexMap`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GraphState {
    pub nodes: IndexMap<NodeId, GraphNode>,
    pub edges: IndexMap<EdgeId, GraphEdge>,
    pub frames: IndexMap<FrameId, FrameNode>,
    #[serde(skip)]
    pub selection: Selection,
    #[serde(default)]
    pub snap_to_grid: bool,
    #[serde(default = "default_grid_size")]
    pub grid_size: f32,
}

fn default_grid_size() -> f32 {
    20.0
}

impl GraphState {
    pub fn new() -> Self {
        Self {
            nodes: IndexMap::new(),
            edges: IndexMap::new(),
            frames: IndexMap::new(),
            selection: Selection::default(),
            snap_to_grid: false,
            grid_size: 20.0,
        }
    }

    pub fn add_node(&mut self, node: GraphNode) {
        self.nodes.insert(node.id.clone(), node);
    }

    pub fn add_edge(&mut self, edge: GraphEdge) {
        self.edges.insert(edge.id.clone(), edge);
    }

    pub fn add_frame(&mut self, frame: FrameNode) {
        self.frames.insert(frame.id.clone(), frame);
    }

    pub fn has_duplicate_edge(&self, source: &PortEndpoint, target: &PortEndpoint) -> bool {
        self.edges
            .values()
            .any(|e| &e.source == source && &e.target == target)
    }

    pub fn next_edge_id(&self, source: &PortEndpoint, target: &PortEndpoint) -> EdgeId {
        let base = format!(
            "{}:{}-{}:{}",
            source.node.as_str(),
            source.port.as_str(),
            target.node.as_str(),
            target.port.as_str()
        );
        if !self.edges.contains_key(&EdgeId::new(&base)) {
            return EdgeId::new(base);
        }
        let mut n = 2usize;
        loop {
            let candidate = EdgeId::new(format!("{base}_{n}"));
            if !self.edges.contains_key(&candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    pub fn next_node_id(&self, prefix: &str) -> NodeId {
        let mut n = 1usize;
        loop {
            let candidate = NodeId::new(format!("{prefix}_{n}"));
            if !self.nodes.contains_key(&candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    pub fn next_frame_id(&self, prefix: &str) -> FrameId {
        let mut n = 1usize;
        loop {
            let candidate = FrameId::new(format!("{prefix}_{n}"));
            if !self.frames.contains_key(&candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    /// World-space bounding box of all nodes and frames, or `None` if empty.
    pub fn content_bounds(&self) -> Option<Rect> {
        let mut acc: Option<Rect> = None;
        for node in self.nodes.values() {
            let b = node.bounds();
            acc = Some(match acc {
                Some(prev) => prev.union(b),
                None => b,
            });
        }
        for frame in self.frames.values() {
            acc = Some(match acc {
                Some(prev) => prev.union(frame.rect),
                None => frame.rect,
            });
        }
        acc
    }

    /// Resolve world-space endpoints `(source_pos, target_pos)` for an edge (zero allocations).
    pub fn edge_endpoints(&self, edge: &GraphEdge) -> Option<(Vec2, Vec2)> {
        let src_node = self.nodes.get(&edge.source.node)?;
        let dst_node = self.nodes.get(&edge.target.node)?;
        let (_, src_pos) = src_node.find_port_ref(PortDirection::Output, &edge.source.port)?;
        let (_, dst_pos) = dst_node.find_port_ref(PortDirection::Input, &edge.target.port)?;
        Some((src_pos, dst_pos))
    }

    /// Resolve the display color of an edge (edge override > source port color > fallback).
    pub fn edge_color(&self, edge: &GraphEdge, fallback: Hsla) -> Hsla {
        if let Some(rgba) = edge.color_rgba {
            return gpui::rgba(rgba).into();
        }
        if let Some(src_node) = self.nodes.get(&edge.source.node)
            && let Some((port, _)) = src_node.find_port_ref(PortDirection::Output, &edge.source.port)
        {
            return port.color(fallback);
        }
        fallback
    }

    /// Find the closest port within `max_world_dist` of `world_pos`.
    /// Optionally filter by `direction` and exclude a node ID.
    pub fn find_nearest_port(
        &self,
        world_pos: Vec2,
        max_world_dist: f32,
        direction: Option<PortDirection>,
        exclude_node: Option<&NodeId>,
    ) -> Option<(PortEndpoint, PortSpec, Vec2)> {
        let mut best: Option<(f32, &NodeId, &PortSpec, Vec2)> = None;
        let max_d_sq = max_world_dist * max_world_dist;
        for node in self.nodes.values() {
            if exclude_node.is_some_and(|ex| ex == &node.id) {
                continue;
            }
            // Fast AABB reject before scanning individual ports
            if !node.bounds().expand(max_world_dist).contains_point(world_pos) {
                continue;
            }
            node.for_each_port_pos(|port, pos| {
                if direction.is_some_and(|d| d != port.direction) {
                    return;
                }
                let d_sq = (pos - world_pos).length_sq();
                if d_sq <= max_d_sq && best.as_ref().is_none_or(|b| d_sq < b.0) {
                    best = Some((d_sq, &node.id, port, pos));
                }
            });
        }
        best.map(|(_, nid, spec, pos)| {
            (
                PortEndpoint::new(nid.clone(), spec.id.clone()),
                spec.clone(),
                pos,
            )
        })
    }

    /// Check whether adding an edge `src -> dst` would introduce a directed cycle.
    /// Consumers can invoke this inside their `can_connect` hook for DAG enforcement.
    pub fn would_create_cycle(&self, src: &NodeId, dst: &NodeId) -> bool {
        if src == dst {
            return true;
        }
        let mut visited = HashSet::new();
        let mut stack = vec![dst.clone()];
        while let Some(cur) = stack.pop() {
            if &cur == src {
                return true;
            }
            if !visited.insert(cur.clone()) {
                continue;
            }
            for edge in self.edges.values() {
                if edge.source.node == cur {
                    stack.push(edge.target.node.clone());
                }
            }
        }
        false
    }

    /// Find all nodes whose center falls inside a frame's interior rectangle.
    pub fn nodes_inside_frame(&self, frame_id: &FrameId) -> Vec<NodeId> {
        let Some(frame) = self.frames.get(frame_id) else {
            return Vec::new();
        };
        self.nodes
            .values()
            .filter(|n| frame.rect.contains_point(n.bounds().center()))
            .map(|n| n.id.clone())
            .collect()
    }

    /// Default JSON serialization of the current node selection + internal edges.
    pub fn serialize_selection_default(&self) -> Option<String> {
        if self.selection.nodes.is_empty() {
            return None;
        }
        let nodes: Vec<GraphNode> = self
            .nodes
            .values()
            .filter(|n| self.selection.nodes.contains(&n.id))
            .cloned()
            .collect();
        let edges: Vec<GraphEdge> = self
            .edges
            .values()
            .filter(|e| {
                self.selection.nodes.contains(&e.source.node)
                    && self.selection.nodes.contains(&e.target.node)
            })
            .cloned()
            .collect();
        serde_json::to_string(&GraphClipboard { nodes, edges }).ok()
    }

    /// Prepare pasted clones and internal edges (offset by `offset`) without mutating state yet,
    /// so callers can execute them through `CommandStack` for full undo/redo support.
    pub fn prepare_paste_default(
        &self,
        payload: &str,
        offset: Vec2,
    ) -> Result<(Vec<GraphNode>, Vec<GraphEdge>), String> {
        let clip: GraphClipboard =
            serde_json::from_str(payload).map_err(|e| format!("Invalid graph clipboard: {e}"))?;
        let mut id_map = std::collections::HashMap::<NodeId, NodeId>::new();
        let mut taken_nodes: HashSet<NodeId> = self.nodes.keys().cloned().collect();
        let mut taken_edges: HashSet<EdgeId> = self.edges.keys().cloned().collect();
        let mut new_nodes = Vec::with_capacity(clip.nodes.len());

        for mut node in clip.nodes {
            let old_id = node.id.clone();
            let mut n = 1usize;
            let new_id = loop {
                let cand = NodeId::new(format!("{}_{n}", old_id.as_str()));
                if taken_nodes.insert(cand.clone()) {
                    break cand;
                }
                n += 1;
            };
            node.id = new_id.clone();
            node.position += offset;
            id_map.insert(old_id, new_id);
            new_nodes.push(node);
        }

        let mut new_edges = Vec::new();
        for mut edge in clip.edges {
            if let (Some(src), Some(dst)) = (
                id_map.get(&edge.source.node).cloned(),
                id_map.get(&edge.target.node).cloned(),
            ) {
                edge.source.node = src;
                edge.target.node = dst;
                let base = format!(
                    "{}:{}-{}:{}",
                    edge.source.node.as_str(),
                    edge.source.port.as_str(),
                    edge.target.node.as_str(),
                    edge.target.port.as_str()
                );
                let mut n = 1usize;
                let eid = loop {
                    let cand = if n == 1 {
                        EdgeId::new(base.clone())
                    } else {
                        EdgeId::new(format!("{base}_{n}"))
                    };
                    if taken_edges.insert(cand.clone()) {
                        break cand;
                    }
                    n += 1;
                };
                edge.id = eid;
                new_edges.push(edge);
            }
        }
        Ok((new_nodes, new_edges))
    }

    /// Default JSON paste: clones nodes with fresh IDs offset by `offset`, remaps internal edges,
    /// and selects the newly inserted nodes.
    pub fn paste_default(&mut self, payload: &str, offset: Vec2) -> Result<Vec<NodeId>, String> {
        let (nodes, edges) = self.prepare_paste_default(payload, offset)?;
        let created: Vec<NodeId> = nodes.iter().map(|n| n.id.clone()).collect();
        for node in nodes {
            self.nodes.insert(node.id.clone(), node);
        }
        for edge in edges {
            self.edges.insert(edge.id.clone(), edge);
        }
        self.selection.clear();
        for id in &created {
            self.selection.nodes.insert(id.clone());
        }
        Ok(created)
    }
}
