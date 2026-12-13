use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, Window, div, img, px, rgba,
};
use gpui_graph::{
    CanConnectFn, EdgeId, GraphEdge, GraphNode, GraphState, NodeBodyRenderer, NodeId, NodeKind,
    NodeStatus, PortEndpoint, PortId, PortSpec, SectionRow, SectionRowRenderer, Vec2,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use flow_editor_core::catalog::{PaletteChoice, catalog};
use flow_editor_core::flow_doc::{
    FlowDocument, FlowEdge, FlowField, FlowNode, FlowType, InterfaceItem, SECTION_HANDLE,
    extract_node_ports, is_field_visible, is_type_compatible, normalize_interface,
    section_object_type,
};
use flow_editor_core::run_types::NodeTraceEntry;
use crate::theme::*;

/// Lightweight run-time overlay fed into [`project_flow_to_graph_with_run`] so any host
/// (website mesher, desktop studio, or in-game Minecraft offscreen preview provider) can
/// supply per-node execution trace timings/statuses and rendered output thumbnails without
/// coupling `projection` to any specific runner or mesher.
#[derive(Clone, Default)]
pub struct GraphRunOverlay {
    pub trace: HashMap<String, NodeTraceEntry>,
    pub node_previews: HashMap<String, (Option<Arc<RenderImage>>, String)>,
}

/// User interaction triggered directly from an inline widget embedded inside a canvas node or section row.
#[derive(Clone, Debug)]
pub enum InlineNodeAction {
    SetValue { node_id: String, value: Value },
    PickFile { node_id: String },
    FocusInspector { node_id: String },
}

pub type InlineActionCallback = Rc<dyn Fn(InlineNodeAction, &mut Window, &mut App)>;

/// Snapshot of an input node's field & working value used to render interactive inline controls on the canvas.
#[derive(Clone, Debug)]
pub struct InlineFieldSnapshot {
    pub node_id: String,
    pub field: FlowField,
    pub effective_value: Option<Value>,
    pub is_overridden: bool,
    pub file_path: Option<String>,
    pub visible: bool,
}

/// Mapping between derived `Section` cards in `gpui-graph` and underlying member nodes in `FlowDocument`.
#[derive(Clone, Default)]
pub struct FlowProjectionMap {
    /// member_node_id -> (section_id, is_output_section)
    pub member_to_section: HashMap<String, (String, bool)>,
    /// section_id -> member_node_ids (in row order)
    pub section_members: HashMap<String, Vec<String>>,
    /// (graph_node_id, direction_is_output, graph_port_id) -> FlowType (for `can_connect` hook)
    pub port_types: HashMap<(String, bool, String), FlowType>,
    /// graph_node_id -> code snippet preview (for custom body slot)
    pub code_previews: HashMap<String, Vec<String>>,
    /// input/field node_id -> live field snapshot (powers inline interactive controls on canvas!)
    pub field_snapshots: HashMap<String, InlineFieldSnapshot>,
    /// constant node_id -> short value preview
    pub constant_previews: HashMap<String, String>,
    /// graph_node_id -> live output/preview thumbnail + summary for canvas cards
    pub viewer_previews: HashMap<String, (Option<Arc<RenderImage>>, String)>,
}

impl std::fmt::Debug for FlowProjectionMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlowProjectionMap")
            .field("sections", &self.section_members.len())
            .field("ports", &self.port_types.len())
            .finish()
    }
}

fn node_accent_rgba(node: &FlowNode) -> u32 {
    if let Some(cat) = node.preset_category() {
        return match cat {
            "Shapes" => PIGMENT_NATIVE,
            "Materials" => PIGMENT_BLOCK,
            "Terrain" => PIGMENT_GRID,
            "Builds" => PIGMENT_SCHEMATIC,
            _ => PIGMENT_SCHEMATIC,
        };
    }
    match node.node_type.as_str() {
        "input" | "file_input" => PIGMENT_NUMBER,
        "code" => PIGMENT_SCHEMATIC,
        "output" => PIGMENT_STRING,
        "preview" => PIGMENT_VEC3,
        "constant" => PIGMENT_ENUM,
        "bundle" | "unbundle" => PIGMENT_OBJECT,
        "switch" | "branch" => PIGMENT_BOOLEAN,
        "map" | "repeat" => PIGMENT_BLOCK,
        "group" => PIGMENT_LIST,
        "export" => PIGMENT_IMAGE,
        "asset" => PIGMENT_NATIVE,
        _ => PIGMENT_UNKNOWN,
    }
}

fn format_value_short(val: &Value) -> String {
    match val {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            if s.len() > 22 {
                format!("{}…", &s[..21])
            } else {
                s.clone()
            }
        }
        Value::Array(arr) => format!("[{} items]", arr.len()),
        Value::Object(obj) => {
            if let Some(preset) = obj.get("preset").and_then(|v| v.as_str()) {
                format!("preset:{preset}")
            } else {
                format!("{{{} keys}}", obj.len())
            }
        }
    }
}

/// Project a Flow format-3 document into a `gpui-graph` `GraphState` plus its bidirectional projection map.
pub fn project_flow_to_graph(flow: &FlowDocument) -> (GraphState, FlowProjectionMap) {
    project_flow_to_graph_with_run(flow, None)
}

/// Project a Flow format-3 document enriched with live trace timings, node execution statuses,
/// inline input controls, conditional `when` dimming, block swatches, and output/preview thumbnails.
pub fn project_flow_to_graph_with_run(
    flow: &FlowDocument,
    last_run: Option<&GraphRunOverlay>,
) -> (GraphState, FlowProjectionMap) {
    let mut graph = GraphState::new();
    let mut map = FlowProjectionMap::default();
    let iface = normalize_interface(flow);
    let effective_vals = flow.effective_input_values();
    let nodes_by_id: HashMap<&str, &FlowNode> =
        flow.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut folded_members: HashSet<String> = HashSet::new();

    // Capture live snapshots of all field nodes so both Section rows and standalone Input nodes
    // render interactive inline controls directly on the canvas.
    for node in &flow.nodes {
        if node.is_field_node()
            && let Some(field) = node.field()
        {
            let visible = is_field_visible(&field, &effective_vals);
            map.field_snapshots.insert(
                node.id.clone(),
                InlineFieldSnapshot {
                    node_id: node.id.clone(),
                    field,
                    effective_value: node.effective_value(),
                    is_overridden: node.is_overridden(),
                    file_path: node.input_file_path().map(|s| s.to_owned()),
                    visible,
                },
            );
        }
    }

    // 1. Derived Input Section cards
    for item in &iface.inputs {
        if let InterfaceItem::Section { section } = item {
            let mut rows = Vec::new();
            let mut member_ids = Vec::new();
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;

            for field_ref in &section.items {
                let Some(node) = nodes_by_id.get(field_ref.field.as_str()) else {
                    continue;
                };
                folded_members.insert(node.id.clone());
                member_ids.push(node.id.clone());
                map.member_to_section
                    .insert(node.id.clone(), (section.id.clone(), false));

                min_x = min_x.min(node.position.x as f32);
                min_y = min_y.min(node.position.y as f32);

                let field = node.field();
                let ft = field
                    .as_ref()
                    .map(|f| f.field_type.clone())
                    .unwrap_or(FlowType::Unknown);
                let val_preview = node.effective_value().map(|v| format_value_short(&v));
                let type_badge = Some(ft.display_name());
                let port = PortSpec::output(node.id.clone(), node.label())
                    .with_type(ft.display_name(), ft.color_rgba());

                map.port_types
                    .insert((section.id.clone(), true, node.id.clone()), ft);

                rows.push(SectionRow {
                    id: node.id.clone(),
                    label: node.label(),
                    value_preview: val_preview,
                    type_badge,
                    input_port: None,
                    output_port: Some(port),
                });
            }

            if rows.is_empty() {
                continue;
            }

            let header_port = if section.emit_object == Some(true) {
                let obj_type = section_object_type(flow, section);
                let color = obj_type.color_rgba();
                map.port_types
                    .insert((section.id.clone(), true, SECTION_HANDLE.to_owned()), obj_type);
                Some(PortSpec::output(SECTION_HANDLE, "{ }").with_type("object", color))
            } else {
                None
            };

            let pos = if min_x.is_finite() && min_y.is_finite() {
                Vec2::new(min_x, min_y)
            } else {
                Vec2::new(20.0, 20.0)
            };

            map.section_members.insert(section.id.clone(), member_ids);
            graph.add_node(GraphNode {
                id: NodeId::new(section.id.clone()),
                title: section.label.clone(),
                position: pos,
                width: 332.0,
                kind: NodeKind::Section {
                    description: section.description.clone(),
                    collapsed: section.collapsed.unwrap_or(false),
                    accent_rgba: Some(PIGMENT_NUMBER),
                    header_port,
                    rows,
                },
                inputs: Vec::new(),
                outputs: Vec::new(),
                status: Default::default(),
                status_ms: None,
                dimmed: false,
            });
        }
    }

    // 2. Derived Output Section cards
    for item in &iface.outputs {
        if let InterfaceItem::Section { section } = item {
            let mut rows = Vec::new();
            let mut member_ids = Vec::new();
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;

            for field_ref in &section.items {
                let Some(node) = nodes_by_id.get(field_ref.field.as_str()) else {
                    continue;
                };
                folded_members.insert(node.id.clone());
                member_ids.push(node.id.clone());
                map.member_to_section
                    .insert(node.id.clone(), (section.id.clone(), true));

                min_x = min_x.min(node.position.x as f32);
                min_y = min_y.min(node.position.y as f32);

                let ports = extract_node_ports(node);
                let ft = ports
                    .inputs
                    .first()
                    .map(|p| p.flow_type.clone())
                    .unwrap_or(FlowType::Unknown);
                let port = PortSpec::input(node.id.clone(), node.label())
                    .with_type(ft.display_name(), ft.color_rgba());

                map.port_types
                    .insert((section.id.clone(), false, node.id.clone()), ft.clone());

                rows.push(SectionRow {
                    id: node.id.clone(),
                    label: node.label(),
                    value_preview: section.bundle.clone(),
                    type_badge: Some(ft.display_name()),
                    input_port: Some(port),
                    output_port: None,
                });
            }

            if rows.is_empty() {
                continue;
            }

            let pos = if min_x.is_finite() && min_y.is_finite() {
                Vec2::new(min_x, min_y)
            } else {
                Vec2::new(900.0, 20.0)
            };

            map.section_members.insert(section.id.clone(), member_ids);
            graph.add_node(GraphNode {
                id: NodeId::new(section.id.clone()),
                title: section.label.clone(),
                position: pos,
                width: 260.0,
                kind: NodeKind::Section {
                    description: section.description.clone(),
                    collapsed: section.collapsed.unwrap_or(false),
                    accent_rgba: Some(PIGMENT_STRING),
                    header_port: None,
                    rows,
                },
                inputs: Vec::new(),
                outputs: Vec::new(),
                status: Default::default(),
                status_ms: None,
                dimmed: false,
            });
        }
    }

    // 3. Regular (non-folded) canonical Flow nodes
    for node in &flow.nodes {
        if folded_members.contains(&node.id) {
            continue;
        }
        let ports = extract_node_ports(node);
        let inputs: Vec<PortSpec> = ports
            .inputs
            .iter()
            .map(|p| {
                map.port_types
                    .insert((node.id.clone(), false, p.id.clone()), p.flow_type.clone());
                PortSpec::input(p.id.clone(), p.label.clone())
                    .with_type(p.flow_type.display_name(), p.flow_type.color_rgba())
            })
            .collect();
        let outputs: Vec<PortSpec> = ports
            .outputs
            .iter()
            .map(|p| {
                map.port_types
                    .insert((node.id.clone(), true, p.id.clone()), p.flow_type.clone());
                PortSpec::output(p.id.clone(), p.label.clone())
                    .with_type(p.flow_type.display_name(), p.flow_type.color_rgba())
            })
            .collect();

        let (width, body_height, body_interactive, subtitle) = match node.node_type.as_str() {
            "code" => {
                if node.is_preset_node() {
                    let wired_handles: HashSet<&str> = flow
                        .edges
                        .iter()
                        .filter(|e| e.target == node.id)
                        .filter_map(|e| e.target_handle.as_deref())
                        .collect();
                    let summary: Vec<String> = ports
                        .inputs
                        .iter()
                        .filter(|p| !wired_handles.contains(p.id.as_str()))
                        .filter_map(|p| {
                            let val = node.code_input_default(&p.id)?;
                            let short = match &val {
                                Value::String(s) => s
                                    .strip_prefix("minecraft:")
                                    .unwrap_or(s)
                                    .to_owned(),
                                _ => format_value_short(&val),
                            };
                            Some(format!("{}: {}", p.label, short))
                        })
                        .take(3)
                        .collect();
                    let h = if summary.is_empty() {
                        0.0
                    } else {
                        (summary.len() as f32 * 15.0 + 14.0).min(64.0)
                    };
                    map.code_previews.insert(node.id.clone(), summary);
                    (254.0, h, false, None)
                } else {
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
                    let h = if preview.is_empty() { 0.0 } else { 78.0 };
                    map.code_previews.insert(node.id.clone(), preview);
                    (310.0, h, false, None)
                }
            }
            "input" | "file_input" => {
                // Standalone input node with live interactive control right inside its body!
                (286.0, 44.0, true, None)
            }
            "output" | "preview" | "export" => {
                if let Some((thumb, summary)) =
                    last_run.and_then(|r| r.node_previews.get(&node.id))
                {
                    let h = if thumb.is_some() { 164.0 } else { 32.0 };
                    map.viewer_previews
                        .insert(node.id.clone(), (thumb.clone(), summary.clone()));
                    (264.0, h, false, None)
                } else if node.node_type == "export" {
                    let fmt = node
                        .data
                        .get("format")
                        .and_then(|v| v.as_str())
                        .unwrap_or("schem");
                    (230.0, 24.0, false, Some(format!("Format: .{fmt}")))
                } else {
                    (220.0, 0.0, false, None)
                }
            }
            "constant" => {
                let preview = node
                    .data
                    .get("value")
                    .map(format_value_short)
                    .unwrap_or_else(|| "const".to_owned());
                map.constant_previews.insert(node.id.clone(), preview);
                (220.0, 26.0, false, None)
            }
            "group" | "map" | "branch" | "repeat" => (
                260.0,
                24.0,
                false,
                Some(format!("Subgraph ({})", node.node_type)),
            ),
            _ => (240.0, 0.0, false, None),
        };

        let dimmed = node
            .field()
            .is_some_and(|f| !is_field_visible(&f, &effective_vals));

        let (status, status_ms) = if let Some(entry) = last_run.and_then(|r| r.trace.get(&node.id))
        {
            let st = match entry.status.as_str() {
                "ok" => NodeStatus::Ok,
                "error" => NodeStatus::Error,
                "pruned" | "skipped" => NodeStatus::Pruned,
                _ => NodeStatus::Ok,
            };
            (st, (entry.ms > 0.01).then_some(entry.ms))
        } else {
            (NodeStatus::Idle, None)
        };

        graph.add_node(GraphNode {
            id: NodeId::new(node.id.clone()),
            title: node.label(),
            position: Vec2::new(node.position.x as f32, node.position.y as f32),
            width,
            kind: NodeKind::Standard {
                subtitle,
                badge: Some(
                    node.preset_category()
                        .unwrap_or(&node.node_type)
                        .to_owned(),
                ),
                accent_rgba: Some(node_accent_rgba(node)),
                body_height,
                body_interactive,
                resizable: matches!(node.node_type.as_str(), "output" | "preview" | "export"),
            },
            inputs,
            outputs,
            status,
            status_ms,
            dimmed,
        });
    }

    // 4. Project edges (rewiring folded member nodes onto their derived section card rows,
    //    and resolving single-port handle aliases such as `output` node `targetHandle: "value"`).
    for edge in &flow.edges {
        let (src_node, mut src_port) =
            if let Some((sec_id, false)) = map.member_to_section.get(&edge.source) {
                (sec_id.clone(), edge.source.clone())
            } else {
                (
                    edge.source.clone(),
                    edge.source_handle
                        .clone()
                        .unwrap_or_else(|| "output".to_owned()),
                )
            };

        let (dst_node, mut dst_port) =
            if let Some((sec_id, true)) = map.member_to_section.get(&edge.target) {
                (sec_id.clone(), edge.target.clone())
            } else {
                (
                    edge.target.clone(),
                    edge.target_handle
                        .clone()
                        .unwrap_or_else(|| "input".to_owned()),
                )
            };

        if let Some(gnode) = graph.nodes.get(&NodeId::new(&src_node))
            && !gnode.outputs.iter().any(|p| p.id.as_str() == src_port)
            && gnode.outputs.len() == 1
        {
            src_port = gnode.outputs[0].id.as_str().to_owned();
        }
        if let Some(gnode) = graph.nodes.get(&NodeId::new(&dst_node))
            && !gnode.inputs.iter().any(|p| p.id.as_str() == dst_port)
            && gnode.inputs.len() == 1
        {
            dst_port = gnode.inputs[0].id.as_str().to_owned();
        }

        // Keep wires neutral hairline line-work; port sockets carry the type colour markers.
        let g_edge = GraphEdge::new(
            EdgeId::new(edge.id.clone()),
            PortEndpoint::new(NodeId::new(src_node), PortId::new(src_port)),
            PortEndpoint::new(NodeId::new(dst_node), PortId::new(dst_port)),
        );
        graph.add_edge(g_edge);
    }

    (graph, map)
}

/// Sync positions, edges, and collapsed section flags from the live `GraphState` back into `FlowDocument`.
pub fn sync_graph_to_flow(
    graph: &GraphState,
    map: &FlowProjectionMap,
    flow: &mut FlowDocument,
) {
    for node in &mut flow.nodes {
        if let Some(gnode) = graph.nodes.get(&NodeId::new(&node.id)) {
            node.position.x = gnode.position.x as f64;
            node.position.y = gnode.position.y as f64;
        }
    }
    for (sec_id, members) in &map.section_members {
        if let Some(sec_node) = graph.nodes.get(&NodeId::new(sec_id)) {
            for (idx, mid) in members.iter().enumerate() {
                if let Some(mnode) = flow.find_node_mut(mid) {
                    mnode.position.x = sec_node.position.x as f64;
                    mnode.position.y = sec_node.position.y as f64 + (idx as f64 * 120.0);
                }
            }
            if let Some(iface) = &mut flow.interface {
                let collapsed = sec_node.is_collapsed_section();
                for item in iface.inputs.iter_mut().chain(iface.outputs.iter_mut()) {
                    if let InterfaceItem::Section { section } = item
                        && section.id == *sec_id
                    {
                        section.collapsed = if collapsed { Some(true) } else { None };
                    }
                }
            }
        }
    }

    let prev_node_count = flow.nodes.len();
    let live_ids: HashSet<&str> = graph.nodes.keys().map(|id| id.as_str()).collect();
    flow.nodes.retain(|n| {
        if live_ids.contains(n.id.as_str()) {
            return true;
        }
        if let Some((sec_id, _)) = map.member_to_section.get(&n.id) {
            return live_ids.contains(sec_id.as_str());
        }
        false
    });
    if flow.nodes.len() != prev_node_count && flow.interface.is_some() {
        flow.interface = Some(flow.normalized_interface());
    }

    let mut new_edges = Vec::with_capacity(graph.edges.len());
    for gedge in graph.edges.values() {
        let src_node_id = gedge.source.node.as_str();
        let src_port_id = gedge.source.port.as_str();
        let (flow_src, flow_src_handle) = if map.section_members.contains_key(src_node_id) {
            if src_port_id == SECTION_HANDLE {
                (src_node_id.to_owned(), Some(SECTION_HANDLE.to_owned()))
            } else {
                (src_port_id.to_owned(), Some("output".to_owned()))
            }
        } else {
            (src_node_id.to_owned(), Some(src_port_id.to_owned()))
        };

        let dst_node_id = gedge.target.node.as_str();
        let dst_port_id = gedge.target.port.as_str();
        let (flow_dst, flow_dst_handle) = if map.section_members.contains_key(dst_node_id) {
            (dst_port_id.to_owned(), Some("input".to_owned()))
        } else {
            (dst_node_id.to_owned(), Some(dst_port_id.to_owned()))
        };

        new_edges.push(FlowEdge {
            id: gedge.id.as_str().to_owned(),
            source: flow_src,
            target: flow_dst,
            source_handle: flow_src_handle,
            target_handle: flow_dst_handle,
            extra: Default::default(),
        });
    }
    flow.edges = new_edges;
}

/// Build the Flow type-checking `can_connect` hook for `gpui-graph`.
pub fn build_flow_can_connect_hook(map: Arc<FlowProjectionMap>) -> CanConnectFn {
    Arc::new(move |graph, src, dst| {
        if src.node == dst.node {
            return Err("Cannot connect a node to itself".to_owned());
        }
        let src_is_reroute = graph
            .nodes
            .get(&src.node)
            .is_some_and(|n| matches!(n.kind, NodeKind::Reroute { .. }));
        let dst_is_reroute = graph
            .nodes
            .get(&dst.node)
            .is_some_and(|n| matches!(n.kind, NodeKind::Reroute { .. }));
        if src_is_reroute || dst_is_reroute {
            return Ok(());
        }
        let src_ty = map
            .port_types
            .get(&(src.node.as_str().to_owned(), true, src.port.as_str().to_owned()));
        let dst_ty = map
            .port_types
            .get(&(dst.node.as_str().to_owned(), false, dst.port.as_str().to_owned()));
        if let (Some(s), Some(d)) = (src_ty, dst_ty)
            && !is_type_compatible(s, d)
        {
            return Err(format!(
                "Type mismatch: {} → {}",
                s.display_name(),
                d.display_name()
            ));
        }
        Ok(())
    })
}

/// Render a compact, live interactive control for an input field directly on the GPUI canvas
/// (used inside BOTH standalone Input nodes AND Section card rows!).
fn render_inline_field_control(
    snap: &InlineFieldSnapshot,
    zoom: f32,
    id_prefix: &str,
    on_action: &InlineActionCallback,
) -> AnyElement {
    let z = zoom;
    let font_sm = (10.0 * z).round().clamp(7.0, 18.0);
    let font_xs = (9.0 * z).round().clamp(6.0, 15.0);
    let btn_px = (5.0 * z).max(2.0);
    let btn_py = (1.5 * z).max(1.0);
    let node_id = snap.node_id.clone();

    match &snap.field.field_type {
        FlowType::Number {
            min,
            max,
            step,
            integer,
            widget,
            ..
        } => {
            let cur = snap
                .effective_value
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

            let cb_dec = on_action.clone();
            let cb_inc = on_action.clone();
            let nid_dec = node_id.clone();
            let nid_inc = node_id.clone();

            let mut col = div().w_full().flex().flex_col().gap(px((2.5 * z).max(1.0))).child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px((3.0 * z).max(1.0)))
                    .child(
                        div()
                            .id(SharedString::from(format!("{id_prefix}-dec-{node_id}")))
                            .px(px(btn_px))
                            .py(px(btn_py))
                            .rounded(px((3.0 * z).max(2.0)))
                            .cursor_pointer()
                            .bg(rgba(bg_surface()))
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .border_1()
                            .border_color(rgba(border_control()))
                            .text_size(px(font_sm))
                            .text_color(rgba(text_secondary()))
                            .on_click(move |_, window, cx| {
                                cb_dec(
                                    InlineNodeAction::SetValue {
                                        node_id: nid_dec.clone(),
                                        value: clamp_val(cur - step_v),
                                    },
                                    window,
                                    cx,
                                );
                            })
                            .child("−"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .px(px((4.0 * z).max(2.0)))
                            .py(px(btn_py))
                            .rounded(px((3.0 * z).max(2.0)))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(if snap.is_overridden {
                                rgba(semantic_modified())
                            } else {
                                rgba(border_subtle())
                            })
                            .flex()
                            .justify_center()
                            .font_family(FONT_MONO)
                            .text_size(px(font_sm))
                            .text_color(rgba(text_primary()))
                            .child(if is_int {
                                format!("{}", cur.round() as i64)
                            } else {
                                format!("{cur:.1}")
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{id_prefix}-inc-{node_id}")))
                            .px(px(btn_px))
                            .py(px(btn_py))
                            .rounded(px((3.0 * z).max(2.0)))
                            .cursor_pointer()
                            .bg(rgba(bg_surface()))
                            .hover(|s| s.bg(rgba(bg_surface_hover())))
                            .border_1()
                            .border_color(rgba(border_control()))
                            .text_size(px(font_sm))
                            .text_color(rgba(text_secondary()))
                            .on_click(move |_, window, cx| {
                                cb_inc(
                                    InlineNodeAction::SetValue {
                                        node_id: nid_inc.clone(),
                                        value: clamp_val(cur + step_v),
                                    },
                                    window,
                                    cx,
                                );
                            })
                            .child("+"),
                    ),
            );

            // Live clickable slider bar right inside the node when min & max exist
            if let (Some(a), Some(b)) = (lo, hi)
                && b > a
                && widget.as_deref() != Some("input")
            {
                let stops = 8usize;
                let segs: Vec<_> = (0..=stops)
                    .map(|i| {
                        let frac = i as f64 / stops as f64;
                        let target = a + (b - a) * frac;
                        let filled = cur >= target - 1e-6;
                        let cb_s = on_action.clone();
                        let nid_s = node_id.clone();
                        div()
                            .id(SharedString::from(format!("{id_prefix}-sl-{node_id}-{i}")))
                            .flex_1()
                            .h(px((4.0 * z).clamp(2.5, 7.0)))
                            .cursor_pointer()
                            .bg(if filled {
                                rgba(slider_fill())
                            } else {
                                rgba(slider_track())
                            })
                            .on_click(move |_, window, cx| {
                                cb_s(
                                    InlineNodeAction::SetValue {
                                        node_id: nid_s.clone(),
                                        value: clamp_val(target),
                                    },
                                    window,
                                    cx,
                                );
                            })
                    })
                    .collect();
                col = col.child(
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
            col.into_any_element()
        }
        FlowType::Boolean { .. } => {
            let cur = snap
                .effective_value
                .as_ref()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let cb = on_action.clone();
            let nid = node_id.clone();
            let track_w = (26.0 * z).clamp(16.0, 42.0);
            let track_h = (14.0 * z).clamp(8.0, 22.0);
            let knob = (10.0 * z).clamp(6.0, 18.0);
            div()
                .id(SharedString::from(format!("{id_prefix}-bool-{node_id}")))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px((5.0 * z).max(2.0)))
                .on_click(move |_, window, cx| {
                    cb(
                        InlineNodeAction::SetValue {
                            node_id: nid.clone(),
                            value: Value::Bool(!cur),
                        },
                        window,
                        cx,
                    );
                })
                .child(
                    div()
                        .w(px(track_w))
                        .h(px(track_h))
                        .p(px((2.0 * z).max(1.0)))
                        .rounded_full()
                        .bg(if cur {
                            rgba(switch_on_track())
                        } else {
                            rgba(switch_off_track())
                        })
                        .flex()
                        .items_center()
                        .justify_start()
                        .when(cur, |el| el.justify_end())
                        .child(
                            div()
                                .w(px(knob))
                                .h(px(knob))
                                .rounded_full()
                                .bg(rgba(switch_knob())),
                        ),
                )
                .child(
                    div()
                        .text_size(px(font_xs))
                        .text_color(if cur {
                            rgba(text_primary())
                        } else {
                            rgba(text_muted())
                        })
                        .child(if cur { "On" } else { "Off" }),
                )
                .into_any_element()
        }
        FlowType::Enum { options, labels, .. } => {
            let cur_idx = options
                .iter()
                .position(|o| snap.effective_value.as_ref() == Some(o))
                .unwrap_or(0);
            let next_val = options
                .get((cur_idx + 1) % options.len().max(1))
                .cloned()
                .unwrap_or(Value::Null);
            let cur_key = options
                .get(cur_idx)
                .map(|o| match o {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            let cur_lbl = labels
                .as_ref()
                .and_then(|m| m.get(&cur_key))
                .cloned()
                .unwrap_or(cur_key);
            let cb = on_action.clone();
            let nid = node_id.clone();
            div()
                .id(SharedString::from(format!("{id_prefix}-enum-{node_id}")))
                .w_full()
                .px(px((5.0 * z).max(2.0)))
                .py(px((2.0 * z).max(1.0)))
                .rounded(px((4.0 * z).max(2.0)))
                .cursor_pointer()
                .bg(rgba(bg_inset()))
                .border_1()
                .border_color(rgba(border_control()))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(font_sm))
                .text_color(rgba(text_primary()))
                .on_click(move |_, window, cx| {
                    cb(
                        InlineNodeAction::SetValue {
                            node_id: nid.clone(),
                            value: next_val.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .child(div().truncate().child(cur_lbl))
                .child(div().text_color(rgba(text_muted())).child("↓"))
                .into_any_element()
        }
        FlowType::Block { .. } => {
            let cur_id = snap
                .effective_value
                .as_ref()
                .and_then(|v| v.as_str())
                .unwrap_or("minecraft:stone")
                .to_owned();
            let [r, g, b] = catalog().block_rgb(&cur_id);
            let sw = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff;
            let short = cur_id.strip_prefix("minecraft:").unwrap_or(&cur_id).to_owned();
            let cb = on_action.clone();
            let nid = node_id.clone();
            let dot = (10.0 * z).clamp(6.0, 16.0);
            div()
                .id(SharedString::from(format!("{id_prefix}-blk-{node_id}")))
                .w_full()
                .px(px((5.0 * z).max(2.0)))
                .py(px((2.0 * z).max(1.0)))
                .rounded(px((4.0 * z).max(2.0)))
                .cursor_pointer()
                .bg(rgba(bg_inset()))
                .border_1()
                .border_color(rgba(border_control()))
                .flex()
                .items_center()
                .gap(px((5.0 * z).max(2.0)))
                .on_click(move |_, window, cx| {
                    cb(
                        InlineNodeAction::FocusInspector {
                            node_id: nid.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .child(div().w(px(dot)).h(px(dot)).rounded(px(2.0)).bg(rgba(sw)))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(font_xs))
                        .text_color(rgba(text_primary()))
                        .truncate()
                        .child(short),
                )
                .into_any_element()
        }
        FlowType::Palette { .. } => {
            let choice: PaletteChoice = snap
                .effective_value
                .as_ref()
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let resolved = catalog().resolve_palette(&choice);
            let sw_sz = (8.0 * z).clamp(4.0, 12.0);
            let swatches: Vec<_> = resolved
                .iter()
                .take(8)
                .map(|blk| {
                    let [r, g, b] = catalog().block_rgb(blk);
                    let hex = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff;
                    div().w(px(sw_sz)).h(px(sw_sz)).rounded(px(1.5)).bg(rgba(hex))
                })
                .collect();
            let cb = on_action.clone();
            let nid = node_id.clone();
            div()
                .id(SharedString::from(format!("{id_prefix}-pal-{node_id}")))
                .w_full()
                .px(px((5.0 * z).max(2.0)))
                .py(px((2.0 * z).max(1.0)))
                .rounded(px((4.0 * z).max(2.0)))
                .cursor_pointer()
                .bg(rgba(bg_inset()))
                .border_1()
                .border_color(rgba(border_control()))
                .flex()
                .items_center()
                .justify_between()
                .gap(px((4.0 * z).max(2.0)))
                .on_click(move |_, window, cx| {
                    cb(
                        InlineNodeAction::FocusInspector {
                            node_id: nid.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .child(
                    div()
                        .text_size(px(font_xs))
                        .text_color(rgba(text_secondary()))
                        .child(choice.preset),
                )
                .child(div().flex().gap(px(1.5)).children(swatches))
                .into_any_element()
        }
        FlowType::File { .. } | FlowType::Schematic { .. } | FlowType::Image { .. } => {
            let label = snap
                .file_path
                .as_deref()
                .and_then(|p| std::path::Path::new(p).file_name()?.to_str())
                .unwrap_or("Choose file...")
                .to_owned();
            let cb = on_action.clone();
            let nid = node_id.clone();
            div()
                .id(SharedString::from(format!("{id_prefix}-file-{node_id}")))
                .w_full()
                .px(px((5.0 * z).max(2.0)))
                .py(px((2.0 * z).max(1.0)))
                .rounded(px((4.0 * z).max(2.0)))
                .cursor_pointer()
                .bg(rgba(bg_surface()))
                .border_1()
                .border_color(rgba(border_control()))
                .text_size(px(font_xs))
                .text_color(rgba(text_primary()))
                .truncate()
                .on_click(move |_, window, cx| {
                    cb(
                        InlineNodeAction::PickFile {
                            node_id: nid.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .child(label)
                .into_any_element()
        }
        _ => {
            let text = snap
                .effective_value
                .as_ref()
                .map(format_value_short)
                .unwrap_or_else(|| "edit...".to_owned());
            let cb = on_action.clone();
            let nid = node_id.clone();
            div()
                .id(SharedString::from(format!("{id_prefix}-val-{node_id}")))
                .w_full()
                .px(px((5.0 * z).max(2.0)))
                .py(px((2.0 * z).max(1.0)))
                .rounded(px((4.0 * z).max(2.0)))
                .cursor_pointer()
                .bg(rgba(bg_inset()))
                .border_1()
                .border_color(rgba(border_control()))
                .text_size(px(font_xs))
                .text_color(rgba(text_primary()))
                .truncate()
                .on_click(move |_, window, cx| {
                    cb(
                        InlineNodeAction::FocusInspector {
                            node_id: nid.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .child(text)
                .into_any_element()
        }
    }
}

trait DivWhenExt: Sized {
    fn when(self, cond: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if cond { f(self) } else { self }
    }
}
impl DivWhenExt for gpui::Div {}

/// Build the custom `AnyElement` body-slot renderer for Flow nodes:
/// - Standalone `input`/`file_input` nodes get live interactive controls directly on the canvas!
/// - `output`/`preview`/`export` nodes get live rendered thumbnails + summaries!
/// - `code` nodes get crisp syntax preview blocks!
pub fn build_flow_body_renderer(
    map: Arc<FlowProjectionMap>,
    on_action: InlineActionCallback,
) -> NodeBodyRenderer {
    Rc::new(move |node, _graph, zoom, _window| {
        let id = node.id.as_str();
        if let Some(snap) = map.field_snapshots.get(id) {
            return Some(
                div()
                    .w_full()
                    .h_full()
                    .flex()
                    .items_center()
                    .child(render_inline_field_control(snap, zoom, "node", &on_action))
                    .into_any_element(),
            );
        }
        if let Some(lines) = map.code_previews.get(id)
            && !lines.is_empty()
        {
            let font_sz = (9.5 * zoom).round().clamp(7.0, 16.0);
            let mut box_el = div()
                .w_full()
                .h_full()
                .p(px((5.0 * zoom).max(2.0)))
                .rounded(px((4.0 * zoom).max(2.0)))
                .bg(rgba(bg_inset()))
                .font_family(FONT_MONO)
                .flex()
                .flex_col()
                .justify_center()
                .gap(px((2.0 * zoom).max(0.5)))
                .overflow_hidden();
            for line in lines {
                box_el = box_el.child(
                    div()
                        .text_size(px(font_sz))
                        .text_color(rgba(text_secondary()))
                        .truncate()
                        .child(line.clone()),
                );
            }
            return Some(box_el.into_any_element());
        }
        if let Some((thumb, summary)) = map.viewer_previews.get(id) {
            let font_sz = (9.5 * zoom).round().clamp(7.0, 15.0);
            let mut container = div()
                .w_full()
                .h_full()
                .p(px((4.0 * zoom).max(2.0)))
                .rounded(px((4.0 * zoom).max(2.0)))
                .bg(rgba(bg_inset()))
                .flex()
                .flex_col()
                .gap(px((3.0 * zoom).max(1.0)))
                .overflow_hidden();
            if let Some(ri) = thumb.clone() {
                container = container.child(
                    div()
                        .flex_1()
                        .w_full()
                        .rounded(px((3.0 * zoom).max(1.0)))
                        .overflow_hidden()
                        .child(img(ri).w_full().h_full()),
                );
            }
            container = container.child(
                div()
                    .font_family(FONT_MONO)
                    .text_size(px(font_sz))
                    .text_color(rgba(text_secondary()))
                    .truncate()
                    .child(summary.clone()),
            );
            return Some(container.into_any_element());
        }
        if let Some(val) = map.constant_previews.get(id) {
            let font_sz = (10.5 * zoom).round().clamp(7.0, 18.0);
            return Some(
                div()
                    .w_full()
                    .h_full()
                    .px(px((6.0 * zoom).max(2.0)))
                    .rounded(px((4.0 * zoom).max(2.0)))
                    .bg(rgba(bg_inset()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .flex()
                    .items_center()
                    .font_family(FONT_MONO)
                    .text_size(px(font_sz))
                    .text_color(rgba(text_primary()))
                    .truncate()
                    .child(val.clone())
                    .into_any_element(),
            );
        }
        None
    })
}

/// Build the custom inline row renderer for `NodeKind::Section` cards so EVERY input field
/// inside a merged Section card (e.g. `Settings -> Sphere radius / Blend distance`) has its
/// live interactive slider, toggle, swatch, or selector RIGHT INSIDE the node on the canvas!
pub fn build_flow_section_row_renderer(
    map: Arc<FlowProjectionMap>,
    on_action: InlineActionCallback,
) -> SectionRowRenderer {
    Rc::new(move |_node, row, zoom, _window| {
        let snap = map.field_snapshots.get(&row.id)?;
        let font_lbl = (10.5 * zoom).round().clamp(7.0, 18.0);
        let mut container = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px((8.0 * zoom).max(3.0)))
            .child(
                div()
                    .w(px((122.0 * zoom).max(44.0)))
                    .text_size(px(font_lbl))
                    .text_color(rgba(text_primary()))
                    .truncate()
                    .child(row.label.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .child(render_inline_field_control(snap, zoom, "secrow", &on_action)),
            );
        if !snap.visible {
            container = container.opacity(0.4);
        }
        Some(container.into_any_element())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_editor_core::bundle::load_flow_bytes;

    #[test]
    fn projects_all_reference_format_3_flows_with_valid_edge_endpoints() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../flow-engine/tests/fixtures/flows");
        assert!(dir.is_dir(), "expected vendored fixtures at {}", dir.display());
        let mut checked = 0usize;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let mut flow = load_flow_bytes(&bytes)
                .unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
            let original_edge_count = flow.edges.len();
            let (graph, map) = project_flow_to_graph(&flow);

            assert_eq!(
                graph.edges.len(),
                original_edge_count,
                "edge count mismatch in {}",
                path.display()
            );
            for edge in graph.edges.values() {
                assert!(
                    graph.edge_endpoints(edge).is_some(),
                    "unresolved edge {:?} ({}:{} -> {}:{}) in {}",
                    edge.id,
                    edge.source.node,
                    edge.source.port,
                    edge.target.node,
                    edge.target.port,
                    path.display()
                );
            }

            sync_graph_to_flow(&graph, &map, &mut flow);
            assert_eq!(flow.edges.len(), original_edge_count);
            checked += 1;
        }
        assert!(checked >= 8, "expected at least 8 sample flows, checked {checked}");
    }

    #[test]
    fn sync_graph_to_flow_propagates_wire_and_node_deletions() {
        use flow_editor_core::flow_doc::{FlowEdge, NodeTemplate, create_node_from_template};
        use gpui_graph::CommandStack;

        let mut flow = FlowDocument {
            id: "test".into(),
            name: "Delete Test".into(),
            version: None,
            format: 3,
            metadata: None,
            nodes: Vec::new(),
            edges: Vec::new(),
            interface: None,
            extra: Default::default(),
        };
        let n_in = create_node_from_template(&flow, NodeTemplate::InputNumber, 0.0, 0.0);
        let in_id = n_in.id.clone();
        flow.nodes.push(n_in);
        let n_code = create_node_from_template(&flow, NodeTemplate::Code, 280.0, 0.0);
        let code_id = n_code.id.clone();
        flow.nodes.push(n_code);
        let n_out = create_node_from_template(&flow, NodeTemplate::Output, 560.0, 0.0);
        let out_id = n_out.id.clone();
        flow.nodes.push(n_out);
        flow.edges.push(FlowEdge {
            id: "e1".into(),
            source: in_id.clone(),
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

        // 1. Delete a single wire via gpui-graph CommandStack and sync back to FlowDocument.
        let (mut graph, map) = project_flow_to_graph(&flow);
        assert_eq!(graph.edges.len(), 2);
        let first_edge_id = graph.edges.keys().next().unwrap().clone();
        graph.selection.select_only_edge(first_edge_id);
        let cmd = CommandStack::build_delete_selection(&graph).expect("delete wire cmd");
        let mut stack = CommandStack::default();
        stack.execute(cmd, &mut graph);
        sync_graph_to_flow(&graph, &map, &mut flow);
        assert_eq!(flow.edges.len(), 1, "deleted wire must be removed from FlowDocument");
        assert_eq!(flow.nodes.len(), 3, "nodes must remain intact when deleting a wire");

        // 2. Delete a node via gpui-graph CommandStack and sync back (drops node, incident wire, and stale interface ref).
        let (mut graph2, map2) = project_flow_to_graph(&flow);
        graph2.selection.select_only_node(NodeId::new(&in_id));
        let cmd2 = CommandStack::build_delete_selection(&graph2).expect("delete node cmd");
        let mut stack2 = CommandStack::default();
        stack2.execute(cmd2, &mut graph2);
        sync_graph_to_flow(&graph2, &map2, &mut flow);
        assert!(flow.find_node(&in_id).is_none(), "deleted node must be removed");
        assert!(
            flow.edges.iter().all(|e| e.source != in_id && e.target != in_id),
            "incident edges must be removed when a node is deleted"
        );
        if let Some(iface) = &flow.interface {
            assert!(
                iface.inputs.is_empty(),
                "deleted input node must be pruned from flow.interface"
            );
        }
    }

    #[test]
    fn contractless_flow_edges_attach_to_derived_code_ports_and_output_handle_aliases() {
        // 1. Contract-less MaterialKit-style flow: `"input"` file node -> `{ code, label }` code node.
        let mk_flow = FlowDocument::from_json_str(
            r#"{
                "format": 3,
                "id": "materials-kit",
                "name": "Materials kit",
                "nodes": [
                    {
                        "id": "file",
                        "type": "input",
                        "position": { "x": 0, "y": 0 },
                        "data": { "field": { "name": "file", "label": "Schematic", "type": { "kind": "file" }, "required": true } }
                    },
                    {
                        "id": "kit",
                        "type": "code",
                        "position": { "x": 400, "y": 0 },
                        "data": {
                            "label": "Materials kit",
                            "code": "const file = input.file('file');\nconst kit = Build.create('Kit');\nreturn { kit, total_items: 1 };"
                        }
                    }
                ],
                "edges": [
                    { "id": "e1", "source": "file", "target": "kit", "sourceHandle": "output", "targetHandle": "file" }
                ]
            }"#,
        )
        .expect("parse mk_flow");

        let (graph, _map) = project_flow_to_graph(&mk_flow);
        assert_eq!(graph.edges.len(), 1);
        let edge = graph.edges.values().next().unwrap();
        let src_node = graph.nodes.get(&edge.source.node).expect("source node");
        let dst_node = graph.nodes.get(&edge.target.node).expect("target node");
        assert!(
            src_node.outputs.iter().any(|p| p.id == edge.source.port),
            "source port {:?} must exist on {:?}",
            edge.source.port,
            src_node.outputs
        );
        assert!(
            dst_node.inputs.iter().any(|p| p.id == edge.target.port),
            "target port {:?} must exist on {:?}",
            edge.target.port,
            dst_node.inputs
        );

        // 2. Starter Sphere (`bXO7xmGD9HI`) shape: `data.inputs`/`data.outputs` arrays and
        //    `output` node targeted via `targetHandle: "value"` instead of `"input"`.
        let sphere_flow = FlowDocument::from_json_str(
            r#"{
                "format": 3,
                "id": "starter-sphere",
                "name": "Starter Sphere",
                "nodes": [
                    {
                        "id": "in-radius",
                        "type": "input",
                        "position": { "x": 60, "y": 140 },
                        "data": { "field": { "name": "radius", "type": { "kind": "number", "default": 10 }, "label": "Sphere radius" } }
                    },
                    {
                        "id": "code-build",
                        "type": "code",
                        "position": { "x": 360, "y": 140 },
                        "data": {
                            "label": "Build sphere",
                            "code": "return { schematic: Build.create('S') };",
                            "inputs": [{ "name": "radius", "type": { "kind": "number" } }],
                            "outputs": [{ "name": "schematic", "type": { "kind": "schematic" } }]
                        }
                    },
                    {
                        "id": "out-schematic",
                        "type": "output",
                        "position": { "x": 760, "y": 170 },
                        "data": { "label": "schematic", "field": { "name": "schematic", "type": { "kind": "schematic" } } }
                    }
                ],
                "edges": [
                    { "id": "e-rad", "source": "in-radius", "target": "code-build", "sourceHandle": "output", "targetHandle": "radius" },
                    { "id": "e-out", "source": "code-build", "target": "out-schematic", "sourceHandle": "schematic", "targetHandle": "value" }
                ]
            }"#,
        )
        .expect("parse sphere_flow");

        let (sgraph, _smap) = project_flow_to_graph(&sphere_flow);
        assert_eq!(sgraph.edges.len(), 2);
        for edge in sgraph.edges.values() {
            let snode = sgraph.nodes.get(&edge.source.node).expect("src");
            let dnode = sgraph.nodes.get(&edge.target.node).expect("dst");
            assert!(
                snode.outputs.iter().any(|p| p.id == edge.source.port),
                "source port {:?} missing on {}",
                edge.source.port,
                edge.source.node
            );
            assert!(
                dnode.inputs.iter().any(|p| p.id == edge.target.port),
                "target port {:?} missing on {}",
                edge.target.port,
                edge.target.node
            );
        }
    }
}
