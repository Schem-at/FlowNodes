use gpui::{IntoElement, ParentElement, RenderImage, Styled, div, img, px, rgba};
use gpui_graph::{
    CanConnectFn, EdgeId, GraphEdge, GraphNode, GraphState, NodeBodyRenderer, NodeId, NodeKind,
    NodeStatus, PortEndpoint, PortId, PortSpec, SectionRow, Vec2,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::catalog::catalog;
use crate::flow_doc::{
    FlowDocument, FlowEdge, FlowNode, FlowType, InterfaceItem, SECTION_HANDLE, extract_node_ports,
    is_field_visible, is_type_compatible, normalize_interface, section_object_type,
};
use crate::runner::FlowRunResult;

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
    /// graph_node_id -> (value_preview, optional block swatch RGBA, is_overridden)
    pub value_previews: HashMap<String, (String, Option<u32>, bool)>,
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

fn node_accent_rgba(node_type: &str) -> u32 {
    match node_type {
        "input" | "file_input" => 0x38bdf8ff, // Sky
        "code" => 0xa78bfaff,                 // Violet
        "output" => 0x34d399ff,               // Emerald
        "constant" => 0xfbbf24ff,             // Amber
        "bundle" | "unbundle" => 0xfacc15ff,  // Gold
        "switch" | "branch" => 0xf472b6ff,    // Pink
        "map" | "repeat" => 0xfb923cff,       // Orange
        "group" => 0x818cf8ff,                // Indigo
        "export" => 0x2dd4bfff,               // Teal
        "asset" => 0x60a5faff,                // Blue
        _ => 0x94a3b8ff,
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
#[cfg(test)]
pub fn project_flow_to_graph(flow: &FlowDocument) -> (GraphState, FlowProjectionMap) {
    project_flow_to_graph_with_run(flow, None)
}

/// Project a Flow format-3 document enriched with live trace timings, node execution statuses,
/// conditional `when` dimming, block swatches, and inline output/preview thumbnails.
pub fn project_flow_to_graph_with_run(
    flow: &FlowDocument,
    last_run: Option<&FlowRunResult>,
) -> (GraphState, FlowProjectionMap) {
    let mut graph = GraphState::new();
    let mut map = FlowProjectionMap::default();
    let iface = normalize_interface(flow);
    let effective_vals = flow.effective_input_values();
    let nodes_by_id: HashMap<&str, &FlowNode> =
        flow.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut folded_members: HashSet<String> = HashSet::new();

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
                width: 270.0,
                kind: NodeKind::Section {
                    description: section.description.clone(),
                    collapsed: section.collapsed.unwrap_or(false),
                    accent_rgba: Some(0x38bdf8ff),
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
                width: 250.0,
                kind: NodeKind::Section {
                    description: section.description.clone(),
                    collapsed: section.collapsed.unwrap_or(false),
                    accent_rgba: Some(0x34d399ff),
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

        let (width, body_height, subtitle) = match node.node_type.as_str() {
            "code" => {
                let preview: Vec<String> = node
                    .code()
                    .unwrap_or("")
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .take(4)
                    .map(|l| {
                        let trimmed = l.trim_end();
                        if trimmed.len() > 42 {
                            format!("{}…", &trimmed[..41])
                        } else {
                            trimmed.to_owned()
                        }
                    })
                    .collect();
                let h = if preview.is_empty() { 0.0 } else { 68.0 };
                map.code_previews.insert(node.id.clone(), preview);
                (310.0, h, None)
            }
            "input" | "file_input" => {
                let swatch = node.field().and_then(|f| {
                    if matches!(f.field_type, FlowType::Block { .. }) {
                        node.effective_value()
                            .and_then(|v| v.as_str().map(|s| s.to_owned()))
                            .map(|id| {
                                let [r, g, b] = catalog().block_rgb(&id);
                                ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff
                            })
                    } else {
                        None
                    }
                });
                let preview = if let Some(fp) = node.input_file_path() {
                    let fname = std::path::Path::new(fp)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(fp);
                    Some(format!("file: {fname}"))
                } else {
                    node.effective_value().map(|v| format_value_short(&v))
                };
                if let Some(p) = preview {
                    map.value_previews
                        .insert(node.id.clone(), (p, swatch, node.is_overridden()));
                    (250.0, 28.0, None)
                } else {
                    (230.0, 0.0, None)
                }
            }
            "output" | "preview" | "export" => {
                if let Some(viewer) = last_run.and_then(|r| r.node_viewers.get(&node.id)) {
                    let thumb = viewer.thumbnail();
                    let summary = viewer.short_summary();
                    let h = if thumb.is_some() { 148.0 } else { 32.0 };
                    map.viewer_previews.insert(node.id.clone(), (thumb, summary));
                    (250.0, h, None)
                } else if node.node_type == "export" {
                    let fmt = node
                        .data
                        .get("format")
                        .and_then(|v| v.as_str())
                        .unwrap_or("schem");
                    (230.0, 24.0, Some(format!("Format: .{fmt}")))
                } else {
                    (220.0, 0.0, None)
                }
            }
            "constant" => {
                let preview = node
                    .data
                    .get("value")
                    .map(format_value_short)
                    .unwrap_or_else(|| "const".to_owned());
                map.value_previews
                    .insert(node.id.clone(), (preview, None, false));
                (220.0, 24.0, None)
            }
            "group" | "map" | "branch" | "repeat" => (
                260.0,
                24.0,
                Some(format!("Subgraph ({})", node.node_type)),
            ),
            _ => (240.0, 0.0, None),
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
                badge: Some(node.node_type.clone()),
                accent_rgba: Some(node_accent_rgba(&node.node_type)),
                body_height,
                body_interactive: false,
                resizable: matches!(node.node_type.as_str(), "output" | "preview" | "export"),
            },
            inputs,
            outputs,
            status,
            status_ms,
            dimmed,
        });
    }

    // 4. Project edges (rewiring folded member nodes onto their derived section card rows)
    for edge in &flow.edges {
        let (src_node, src_port) =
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

        let (dst_node, dst_port) =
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

        let color_rgba = map
            .port_types
            .get(&(src_node.clone(), true, src_port.clone()))
            .map(|t| t.color_rgba());

        let mut g_edge = GraphEdge::new(
            EdgeId::new(edge.id.clone()),
            PortEndpoint::new(NodeId::new(src_node), PortId::new(src_port)),
            PortEndpoint::new(NodeId::new(dst_node), PortId::new(dst_port)),
        );
        g_edge.color_rgba = color_rgba;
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
    // 1. Update node positions (preserving member offsets for folded sections)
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

    // 2. Remove flow nodes that were deleted on the canvas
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

    // 3. Reconstruct flow edges from live graph edges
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
        // Reroute nodes accept any type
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

/// Build the custom `AnyElement` body-slot renderer for Flow nodes (code preview blocks & value pills).
pub fn build_flow_body_renderer(map: Arc<FlowProjectionMap>) -> NodeBodyRenderer {
    Arc::new(move |node, _graph, zoom, _window| {
        let id = node.id.as_str();
        if let Some(lines) = map.code_previews.get(id)
            && !lines.is_empty()
        {
            let font_sz = (9.5 * zoom).round().clamp(7.0, 16.0);
            let mut box_el = div()
                .w_full()
                .h_full()
                .p(px((5.0 * zoom).max(2.0)))
                .rounded(px((5.0 * zoom).max(2.0)))
                .bg(rgba(0x0d1017ee))
                .border_1()
                .border_color(rgba(0x283044aa))
                .flex()
                .flex_col()
                .gap(px((1.5 * zoom).max(0.5)))
                .overflow_hidden();
            for line in lines {
                box_el = box_el.child(
                    div()
                        .text_size(px(font_sz))
                        .text_color(rgba(0xc4b5fdff))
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
                .rounded(px((5.0 * zoom).max(2.0)))
                .bg(rgba(0x0b0e15ee))
                .border_1()
                .border_color(rgba(0x2d3852aa))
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
                    .text_size(px(font_sz))
                    .text_color(rgba(0x93c5fdff))
                    .truncate()
                    .child(summary.clone()),
            );
            return Some(container.into_any_element());
        }
        if let Some((val, swatch, overridden)) = map.value_previews.get(id) {
            let font_sz = (10.5 * zoom).round().clamp(7.0, 18.0);
            let dot_sz = (10.0 * zoom).clamp(6.0, 16.0);
            let mut row = div()
                .w_full()
                .h_full()
                .px(px((6.0 * zoom).max(2.0)))
                .rounded(px((4.0 * zoom).max(2.0)))
                .bg(rgba(0x0f172add))
                .border_1()
                .border_color(if *overridden {
                    rgba(0x38bdf8bb)
                } else {
                    rgba(0x334155aa)
                })
                .flex()
                .items_center()
                .gap(px((5.0 * zoom).max(2.0)));
            if let Some(sw) = swatch {
                row = row.child(
                    div()
                        .w(px(dot_sz))
                        .h(px(dot_sz))
                        .rounded(px(2.0))
                        .bg(rgba(*sw)),
                );
            }
            row = row.child(
                div()
                    .flex_1()
                    .text_size(px(font_sz))
                    .text_color(rgba(0xe2e8f0ff))
                    .truncate()
                    .child(val.clone()),
            );
            if *overridden {
                row = row.child(
                    div()
                        .w(px((6.0 * zoom).clamp(4.0, 9.0)))
                        .h(px((6.0 * zoom).clamp(4.0, 9.0)))
                        .rounded_full()
                        .bg(rgba(0x38bdf8ff)),
                );
            }
            return Some(row.into_any_element());
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::load_flow_bytes;

    #[test]
    fn projects_all_reference_format_3_flows_with_valid_edge_endpoints() {
        let dir = std::path::Path::new("/Users/harrison/Documents/code/schemati/flow/flows");
        if !dir.exists() {
            return;
        }
        let mut checked = 0usize;
        for entry in std::fs::read_dir(dir).unwrap() {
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

            // Round-trip sync back to FlowDocument preserves edge count and handles
            sync_graph_to_flow(&graph, &map, &mut flow);
            assert_eq!(flow.edges.len(), original_edge_count);
            checked += 1;
        }
        assert!(checked >= 8, "expected at least 8 sample flows, checked {checked}");
    }
}
