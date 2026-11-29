use crate::geometry::{Rect, Vec2};
use crate::ids::{EdgeId, FrameId, NodeId};
use crate::model::{FrameNode, GraphEdge, GraphNode, GraphState, NodeKind};

/// Reversible graph mutation command for the undo/redo stack.
#[derive(Clone, Debug)]
pub enum GraphCommand {
    MoveNodes {
        moves: Vec<(NodeId, Vec2, Vec2)>,
    },
    AddNode {
        node: GraphNode,
    },
    RemoveNodes {
        nodes: Vec<GraphNode>,
        removed_edges: Vec<GraphEdge>,
    },
    AddEdge {
        edge: GraphEdge,
    },
    RemoveEdges {
        edges: Vec<GraphEdge>,
    },
    AddFrame {
        frame: FrameNode,
    },
    RemoveFrames {
        frames: Vec<FrameNode>,
    },
    UpdateFrameRect {
        id: FrameId,
        old_rect: Rect,
        new_rect: Rect,
        moved_nodes: Vec<(NodeId, Vec2, Vec2)>,
    },
    ToggleSectionCollapsed {
        node_id: NodeId,
        collapsed: bool,
    },
    ResizeNode {
        node_id: NodeId,
        old_width: f32,
        old_body_height: f32,
        new_width: f32,
        new_body_height: f32,
    },
    Batch {
        label: String,
        commands: Vec<GraphCommand>,
    },
}

impl GraphCommand {
    pub fn apply(&self, graph: &mut GraphState) {
        match self {
            GraphCommand::MoveNodes { moves } => {
                for (id, _, new_pos) in moves {
                    if let Some(node) = graph.nodes.get_mut(id) {
                        node.position = *new_pos;
                    }
                }
            }
            GraphCommand::AddNode { node } => {
                graph.nodes.insert(node.id.clone(), node.clone());
            }
            GraphCommand::RemoveNodes {
                nodes,
                removed_edges,
            } => {
                for e in removed_edges {
                    graph.edges.shift_remove(&e.id);
                    graph.selection.edges.remove(&e.id);
                }
                for n in nodes {
                    graph.nodes.shift_remove(&n.id);
                    graph.selection.nodes.remove(&n.id);
                }
            }
            GraphCommand::AddEdge { edge } => {
                graph.edges.insert(edge.id.clone(), edge.clone());
            }
            GraphCommand::RemoveEdges { edges } => {
                for e in edges {
                    graph.edges.shift_remove(&e.id);
                    graph.selection.edges.remove(&e.id);
                }
            }
            GraphCommand::AddFrame { frame } => {
                graph.frames.insert(frame.id.clone(), frame.clone());
            }
            GraphCommand::RemoveFrames { frames } => {
                for f in frames {
                    graph.frames.shift_remove(&f.id);
                    graph.selection.frames.remove(&f.id);
                }
            }
            GraphCommand::UpdateFrameRect {
                id,
                new_rect,
                moved_nodes,
                ..
            } => {
                if let Some(frame) = graph.frames.get_mut(id) {
                    frame.rect = *new_rect;
                }
                for (nid, _, new_pos) in moved_nodes {
                    if let Some(node) = graph.nodes.get_mut(nid) {
                        node.position = *new_pos;
                    }
                }
            }
            GraphCommand::ToggleSectionCollapsed { node_id, collapsed } => {
                if let Some(node) = graph.nodes.get_mut(node_id)
                    && let NodeKind::Section { collapsed: c, .. } = &mut node.kind
                {
                    *c = *collapsed;
                }
            }
            GraphCommand::ResizeNode {
                node_id,
                new_width,
                new_body_height,
                ..
            } => {
                if let Some(node) = graph.nodes.get_mut(node_id) {
                    node.width = *new_width;
                    if let NodeKind::Standard { body_height, .. } = &mut node.kind {
                        *body_height = *new_body_height;
                    }
                }
            }
            GraphCommand::Batch { commands, .. } => {
                for cmd in commands {
                    cmd.apply(graph);
                }
            }
        }
    }

    pub fn undo(&self, graph: &mut GraphState) {
        match self {
            GraphCommand::MoveNodes { moves } => {
                for (id, old_pos, _) in moves {
                    if let Some(node) = graph.nodes.get_mut(id) {
                        node.position = *old_pos;
                    }
                }
            }
            GraphCommand::AddNode { node } => {
                graph.nodes.shift_remove(&node.id);
                graph.selection.nodes.remove(&node.id);
            }
            GraphCommand::RemoveNodes {
                nodes,
                removed_edges,
            } => {
                for n in nodes {
                    graph.nodes.insert(n.id.clone(), n.clone());
                }
                for e in removed_edges {
                    graph.edges.insert(e.id.clone(), e.clone());
                }
            }
            GraphCommand::AddEdge { edge } => {
                graph.edges.shift_remove(&edge.id);
                graph.selection.edges.remove(&edge.id);
            }
            GraphCommand::RemoveEdges { edges } => {
                for e in edges {
                    graph.edges.insert(e.id.clone(), e.clone());
                }
            }
            GraphCommand::AddFrame { frame } => {
                graph.frames.shift_remove(&frame.id);
                graph.selection.frames.remove(&frame.id);
            }
            GraphCommand::RemoveFrames { frames } => {
                for f in frames {
                    graph.frames.insert(f.id.clone(), f.clone());
                }
            }
            GraphCommand::UpdateFrameRect {
                id,
                old_rect,
                moved_nodes,
                ..
            } => {
                if let Some(frame) = graph.frames.get_mut(id) {
                    frame.rect = *old_rect;
                }
                for (nid, old_pos, _) in moved_nodes {
                    if let Some(node) = graph.nodes.get_mut(nid) {
                        node.position = *old_pos;
                    }
                }
            }
            GraphCommand::ToggleSectionCollapsed { node_id, collapsed } => {
                if let Some(node) = graph.nodes.get_mut(node_id)
                    && let NodeKind::Section { collapsed: c, .. } = &mut node.kind
                {
                    *c = !*collapsed;
                }
            }
            GraphCommand::ResizeNode {
                node_id,
                old_width,
                old_body_height,
                ..
            } => {
                if let Some(node) = graph.nodes.get_mut(node_id) {
                    node.width = *old_width;
                    if let NodeKind::Standard { body_height, .. } = &mut node.kind {
                        *body_height = *old_body_height;
                    }
                }
            }
            GraphCommand::Batch { commands, .. } => {
                for cmd in commands.iter().rev() {
                    cmd.undo(graph);
                }
            }
        }
    }
}

/// Bounded undo/redo stack for graph mutations.
#[derive(Clone, Debug)]
pub struct CommandStack {
    undo_stack: Vec<GraphCommand>,
    redo_stack: Vec<GraphCommand>,
    max_depth: usize,
}

impl Default for CommandStack {
    fn default() -> Self {
        Self::new(200)
    }
}

impl CommandStack {
    pub fn new(max_depth: usize) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_depth: max_depth.max(1),
        }
    }

    /// Execute `cmd` on `graph` and record it on the undo stack.
    pub fn execute(&mut self, cmd: GraphCommand, graph: &mut GraphState) {
        cmd.apply(graph);
        self.push_applied(cmd);
    }

    /// Record a command that has already been applied interactively (e.g. end of a drag).
    pub fn push_applied(&mut self, cmd: GraphCommand) {
        self.redo_stack.clear();
        self.undo_stack.push(cmd);
        if self.undo_stack.len() > self.max_depth {
            self.undo_stack.remove(0);
        }
    }

    pub fn undo(&mut self, graph: &mut GraphState) -> bool {
        let Some(cmd) = self.undo_stack.pop() else {
            return false;
        };
        cmd.undo(graph);
        self.redo_stack.push(cmd);
        true
    }

    pub fn redo(&mut self, graph: &mut GraphState) -> bool {
        let Some(cmd) = self.redo_stack.pop() else {
            return false;
        };
        cmd.apply(graph);
        self.undo_stack.push(cmd);
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    /// Helper: build a command deleting the currently selected nodes, edges, and frames.
    pub fn build_delete_selection(graph: &GraphState) -> Option<GraphCommand> {
        let mut commands = Vec::new();

        if !graph.selection.nodes.is_empty() {
            let nodes: Vec<GraphNode> = graph
                .nodes
                .values()
                .filter(|n| graph.selection.nodes.contains(&n.id))
                .cloned()
                .collect();
            let removed_edges: Vec<GraphEdge> = graph
                .edges
                .values()
                .filter(|e| {
                    graph.selection.nodes.contains(&e.source.node)
                        || graph.selection.nodes.contains(&e.target.node)
                })
                .cloned()
                .collect();
            if !nodes.is_empty() {
                commands.push(GraphCommand::RemoveNodes {
                    nodes,
                    removed_edges,
                });
            }
        }

        let extra_edges: Vec<GraphEdge> = graph
            .edges
            .values()
            .filter(|e| {
                graph.selection.edges.contains(&e.id)
                    && !graph.selection.nodes.contains(&e.source.node)
                    && !graph.selection.nodes.contains(&e.target.node)
            })
            .cloned()
            .collect();
        if !extra_edges.is_empty() {
            commands.push(GraphCommand::RemoveEdges { edges: extra_edges });
        }

        let frames: Vec<FrameNode> = graph
            .frames
            .values()
            .filter(|f| graph.selection.frames.contains(&f.id))
            .cloned()
            .collect();
        if !frames.is_empty() {
            commands.push(GraphCommand::RemoveFrames { frames });
        }

        match commands.len() {
            0 => None,
            1 => commands.pop(),
            _ => Some(GraphCommand::Batch {
                label: "Delete selection".to_owned(),
                commands,
            }),
        }
    }

    /// Helper: build an undoable command splitting an edge by inserting a Reroute dot at `world_pos`.
    pub fn build_insert_reroute_on_edge(
        graph: &GraphState,
        edge_id: &EdgeId,
        world_pos: Vec2,
    ) -> Option<(NodeId, GraphCommand)> {
        let edge = graph.edges.get(edge_id)?.clone();
        let reroute_id = graph.next_node_id("reroute");
        let pos = Vec2::new(
            world_pos.x - crate::model::REROUTE_RADIUS,
            world_pos.y - crate::model::REROUTE_RADIUS,
        );
        let reroute_node = GraphNode::reroute(reroute_id.clone(), pos, edge.color_rgba);

        let e1_src = edge.source.clone();
        let e1_dst = crate::model::PortEndpoint::new(reroute_id.clone(), "in");
        let mut e1 = GraphEdge::new(graph.next_edge_id(&e1_src, &e1_dst), e1_src, e1_dst);
        e1.color_rgba = edge.color_rgba;

        let e2_src = crate::model::PortEndpoint::new(reroute_id.clone(), "out");
        let e2_dst = edge.target.clone();
        let mut e2 = GraphEdge::new(graph.next_edge_id(&e2_src, &e2_dst), e2_src, e2_dst);
        e2.color_rgba = edge.color_rgba;

        let cmd = GraphCommand::Batch {
            label: "Insert reroute".to_owned(),
            commands: vec![
                GraphCommand::RemoveEdges { edges: vec![edge] },
                GraphCommand::AddNode { node: reroute_node },
                GraphCommand::AddEdge { edge: e1 },
                GraphCommand::AddEdge { edge: e2 },
            ],
        };
        Some((reroute_id, cmd))
    }

    /// Helper: build a command removing specific edges by ID.
    pub fn build_remove_edges(graph: &GraphState, ids: &[EdgeId]) -> Option<GraphCommand> {
        let edges: Vec<GraphEdge> = ids
            .iter()
            .filter_map(|id| graph.edges.get(id).cloned())
            .collect();
        if edges.is_empty() {
            None
        } else {
            Some(GraphCommand::RemoveEdges { edges })
        }
    }
}
