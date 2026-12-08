//! Single-node focused editing & execution support for multi-node flows.
//!
//! Allows the user to work completely inside one code node (even in the middle of
//! a multi-node chain like `sunken-citadel`) with:
//! - That node's own inputs (live controls for wired input nodes, live arrived-value
//!   summaries for upstream nodes, and local test controls for unwired ports).
//! - That node's own outputs (full 3D/Image/Table/Number/Text/File viewers for every
//!   output port of the node — never waiting on or showing downstream flow outputs).
//! - For single-script flows, `is_multi_node_flow` is `false` so Code mode stays one
//!   coherent layout with zero extra chrome.

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{Map, Value, json};

use crate::flow_doc::{
    FlowDocument, FlowEdge, FlowField, FlowNode, FlowPosition, FlowType, extract_node_ports,
};
use crate::run_types::NodeTraceEntry;

/// Which scope the right-hand Run & Outputs panel currently displays and executes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RunScope {
    /// Run & inspect only the active code node (plus its upstream dependencies) and its own ports.
    Node,
    /// Run & inspect the entire flow's inputs and final outputs.
    #[default]
    Flow,
}

/// Returns `true` when the flow has more than one executable stage (e.g. `sunken-citadel`),
/// meaning single-node focus differs meaningfully from running the whole flow.
pub fn is_multi_node_flow(flow: &FlowDocument) -> bool {
    let exec_count = flow
        .nodes
        .iter()
        .filter(|n| {
            matches!(
                n.node_type.as_str(),
                "code" | "script" | "branch" | "switch" | "repeat" | "map" | "subflow"
            )
        })
        .count();
    exec_count > 1
}

/// Describes how one input port of a code node receives its value.
#[derive(Clone, Debug)]
pub enum NodeInputSlot {
    /// Fed directly by an `input` / `file_input` field node on the graph.
    WiredFromInputNode {
        port_name: String,
        port_type: FlowType,
        input_node_id: String,
        field: FlowField,
    },
    /// Fed by an upstream executable/constant node (e.g. `stage_terrain.terrain`).
    WiredFromUpstreamNode {
        port_name: String,
        port_type: FlowType,
        source_node_id: String,
        source_node_label: String,
        source_port: String,
    },
    /// No incoming edge on the graph — user can supply a local test value right beside the code.
    Unwired {
        port_name: String,
        port_type: FlowType,
        default_value: Option<Value>,
    },
}

impl NodeInputSlot {
    pub fn port_name(&self) -> &str {
        match self {
            NodeInputSlot::WiredFromInputNode { port_name, .. }
            | NodeInputSlot::WiredFromUpstreamNode { port_name, .. }
            | NodeInputSlot::Unwired { port_name, .. } => port_name,
        }
    }
}

/// Inspect every input port of `node_id` in order, classifying each as fed by an input node,
/// fed by an upstream node, or unwired.
pub fn inspect_node_inputs(flow: &FlowDocument, node_id: &str) -> Vec<NodeInputSlot> {
    let Some(node) = flow.find_node(node_id) else {
        return Vec::new();
    };
    let ports = extract_node_ports(node);

    // Map targetHandle -> first incoming edge
    let mut incoming_by_port: HashMap<String, &FlowEdge> = HashMap::new();
    let mut extra_ports: Vec<String> = Vec::new();
    for edge in &flow.edges {
        if edge.target != node_id {
            continue;
        }
        let handle = edge
            .target_handle
            .as_deref()
            .filter(|h| !h.is_empty())
            .unwrap_or("input")
            .to_owned();
        if !incoming_by_port.contains_key(&handle) {
            if !ports.inputs.iter().any(|p| p.id == handle) {
                extra_ports.push(handle.clone());
            }
            incoming_by_port.insert(handle, edge);
        }
    }

    let mut ordered: Vec<(String, FlowType)> = ports
        .inputs
        .into_iter()
        .map(|p| (p.id, p.flow_type))
        .collect();
    for handle in extra_ports {
        ordered.push((handle, FlowType::Unknown));
    }

    let mut slots = Vec::with_capacity(ordered.len());
    for (port_name, port_type) in ordered {
        if let Some(edge) = incoming_by_port.get(&port_name)
            && let Some(src) = flow.find_node(&edge.source)
        {
            if src.is_field_node()
                && let Some(field) = src.field()
            {
                slots.push(NodeInputSlot::WiredFromInputNode {
                    port_name,
                    port_type,
                    input_node_id: src.id.clone(),
                    field,
                });
            } else {
                let source_port = edge
                    .source_handle
                    .as_deref()
                    .filter(|h| !h.is_empty())
                    .unwrap_or("output")
                    .to_owned();
                slots.push(NodeInputSlot::WiredFromUpstreamNode {
                    port_name,
                    port_type,
                    source_node_id: src.id.clone(),
                    source_node_label: src.label(),
                    source_port,
                });
            }
        } else {
            let default_value = port_type.default_value().or_else(|| {
                // Check contract.inputs.<port>.default as fallback
                node.data
                    .get("contract")
                    .and_then(|c| c.get("inputs"))
                    .and_then(|ins| ins.get(&port_name))
                    .and_then(|spec| spec.get("default"))
                    .cloned()
            });
            slots.push(NodeInputSlot::Unwired {
                port_name,
                port_type,
                default_value,
            });
        }
    }
    slots
}

/// Construct a synthetic Format-3 sub-flow focused on `target_node_id`:
/// - Keeps only `target_node_id` and its transitive upstream ancestors (skipping downstream stages).
/// - Wires synthetic `input` nodes for any unwired port overrides on `target_node_id`.
/// - Exposes every declared output port of `target_node_id` as a top-level `output` sink so the
///   engine exports full 3D schematics, images, tables, numbers, text, and files for THAT node.
/// - Preserves `flow.id` so `flow-engine`'s content-hashed upstream `MemoCache` reuses unchanged
///   upstream stages automatically across edits and across `This Node` ↔ `Full Flow` switches.
pub fn build_node_focused_flow(
    flow: &FlowDocument,
    target_node_id: &str,
    unwired_overrides: &HashMap<(String, String), Value>,
) -> Option<FlowDocument> {
    let target = flow.find_node(target_node_id)?;

    // 1. BFS backward to collect target + all transitive upstream ancestors.
    let mut keep_ids: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    keep_ids.insert(target_node_id.to_owned());
    queue.push_back(target_node_id.to_owned());

    while let Some(cur) = queue.pop_front() {
        for edge in &flow.edges {
            if edge.target == cur && keep_ids.insert(edge.source.clone()) {
                queue.push_back(edge.source.clone());
            }
        }
    }

    // 2. Keep ancestor nodes (excluding any original output/export/preview sinks) & internal edges.
    let mut nodes: Vec<FlowNode> = flow
        .nodes
        .iter()
        .filter(|n| {
            keep_ids.contains(&n.id)
                && !matches!(n.node_type.as_str(), "output" | "export" | "preview")
        })
        .cloned()
        .collect();
    let kept_node_set: HashSet<String> = nodes.iter().map(|n| n.id.clone()).collect();
    let mut edges: Vec<FlowEdge> = flow
        .edges
        .iter()
        .filter(|e| kept_node_set.contains(&e.source) && kept_node_set.contains(&e.target))
        .cloned()
        .collect();

    // 3. Inject synthetic `input` nodes for any unwired or locally overridden ports on `target_node_id`.
    let slots = inspect_node_inputs(flow, target_node_id);
    for (idx, slot) in slots.iter().enumerate() {
        match slot {
            NodeInputSlot::Unwired {
                port_name,
                port_type,
                default_value,
            } => {
                let override_val = unwired_overrides
                    .get(&(target_node_id.to_owned(), port_name.clone()))
                    .cloned()
                    .or_else(|| default_value.clone());
                let Some(val) = override_val else {
                    continue;
                };
                inject_synthetic_input_node(
                    &mut nodes,
                    &mut edges,
                    &format!("__focus_in_{idx}_{port_name}"),
                    &format!("__focus_edge_in_{idx}_{port_name}"),
                    target,
                    idx,
                    port_name,
                    port_type,
                    val,
                );
            }
            NodeInputSlot::WiredFromUpstreamNode {
                port_name,
                port_type,
                ..
            } => {
                if let Some(val) = unwired_overrides
                    .get(&(target_node_id.to_owned(), port_name.clone()))
                    .cloned()
                {
                    edges.retain(|e| {
                        !(e.target == target_node_id
                            && e.target_handle.as_deref().unwrap_or("input") == port_name.as_str())
                    });
                    inject_synthetic_input_node(
                        &mut nodes,
                        &mut edges,
                        &format!("__focus_ov_{idx}_{port_name}"),
                        &format!("__focus_edge_ov_{idx}_{port_name}"),
                        target,
                        idx,
                        port_name,
                        port_type,
                        val,
                    );
                }
            }
            NodeInputSlot::WiredFromInputNode { .. } => {}
        }
    }

    // Also wire any inline-code `input.*('name', ...)` overrides not yet present in `slots`.
    for (ov_idx, ((nid, port_name), val)) in unwired_overrides.iter().enumerate() {
        if nid != target_node_id {
            continue;
        }
        let already_wired = edges.iter().any(|e| {
            e.target == target_node_id
                && e.target_handle.as_deref().unwrap_or("input") == port_name.as_str()
        });
        if !already_wired {
            inject_synthetic_input_node(
                &mut nodes,
                &mut edges,
                &format!("__focus_extra_{ov_idx}_{port_name}"),
                &format!("__focus_edge_extra_{ov_idx}_{port_name}"),
                target,
                slots.len() + ov_idx,
                port_name,
                &FlowType::Unknown,
                val.clone(),
            );
        }
    }

    // 4. Attach synthetic `output` sink nodes for every declared output port of `target_node_id`.
    let ports = extract_node_ports(target);
    let output_ports: Vec<(String, String)> = if ports.outputs.is_empty() {
        vec![("output".to_owned(), "unknown".to_owned())]
    } else {
        ports
            .outputs
            .iter()
            .map(|p| (p.id.clone(), p.flow_type.display_name().to_owned()))
            .collect()
    };

    for (idx, (port_name, data_type)) in output_ports.into_iter().enumerate() {
        let out_id = format!("__focus_out_{idx}_{port_name}");
        nodes.push(FlowNode {
            id: out_id.clone(),
            node_type: "output".to_owned(),
            position: FlowPosition {
                x: target.position.x + 320.0,
                y: target.position.y + (idx as f64) * 90.0,
            },
            data: json!({
                "label": port_name,
                "dataType": data_type,
            }),
            extra: Map::new(),
        });
        edges.push(FlowEdge {
            id: format!("__focus_edge_out_{idx}_{port_name}"),
            source: target_node_id.to_owned(),
            target: out_id,
            source_handle: Some(port_name),
            target_handle: Some("value".to_owned()),
            extra: Map::new(),
        });
    }

    Some(FlowDocument {
        id: flow.id.clone(),
        name: format!("{} · {}", flow.name, target.label()),
        version: flow.version.clone(),
        format: flow.format,
        metadata: flow.metadata.clone(),
        nodes,
        edges,
        // Drop top-level interface so flow-engine validates only the ancestor inputs kept here.
        interface: None,
        extra: flow.extra.clone(),
    })
}

#[allow(clippy::too_many_arguments)]
fn inject_synthetic_input_node(
    nodes: &mut Vec<FlowNode>,
    edges: &mut Vec<FlowEdge>,
    synth_id: &str,
    edge_id: &str,
    target: &FlowNode,
    idx: usize,
    port_name: &str,
    port_type: &FlowType,
    val: Value,
) {
    let synth_field_name = format!("__focus_{port_name}");
    let mut field_type_json =
        serde_json::to_value(port_type).unwrap_or_else(|_| json!({ "kind": "string" }));
    if let Some(obj) = field_type_json.as_object_mut() {
        if matches!(
            obj.get("kind").and_then(|v| v.as_str()),
            None | Some("unknown" | "any" | "schematic" | "image" | "grid" | "object")
        ) {
            let kind = if val.is_number() {
                "number"
            } else if val.is_boolean() {
                "boolean"
            } else if val.is_array() {
                "vec3"
            } else if val.is_object() && val.get("preset").is_some() {
                "palette"
            } else {
                "string"
            };
            obj.insert("kind".to_owned(), Value::String(kind.to_owned()));
        }
        obj.insert("default".to_owned(), val.clone());
    }
    nodes.push(FlowNode {
        id: synth_id.to_owned(),
        node_type: "input".to_owned(),
        position: FlowPosition {
            x: target.position.x - 240.0,
            y: target.position.y + (idx as f64) * 60.0,
        },
        data: json!({
            "field": {
                "name": synth_field_name,
                "label": port_name,
                "type": field_type_json,
            },
            "value": val,
        }),
        extra: Map::new(),
    });
    edges.push(FlowEdge {
        id: edge_id.to_owned(),
        source: synth_id.to_owned(),
        target: target.id.clone(),
        source_handle: Some("output".to_owned()),
        target_handle: Some(port_name.to_owned()),
        extra: Map::new(),
    });
}

/// Clone `flow` and inject synthetic input nodes for any local inline-code input overrides
/// (used in `Full Flow` runs for single-script or multi-node inline input edits).
pub fn apply_port_overrides_to_flow(
    flow: &FlowDocument,
    overrides: &HashMap<(String, String), Value>,
) -> FlowDocument {
    if overrides.is_empty() {
        return flow.clone();
    }
    let mut cloned = flow.clone();
    for (idx, ((node_id, port_name), val)) in overrides.iter().enumerate() {
        let Some(target) = flow.find_node(node_id) else {
            continue;
        };
        cloned.edges.retain(|e| {
            !(e.target == *node_id
                && e.target_handle.as_deref().unwrap_or("input") == port_name.as_str())
        });
        inject_synthetic_input_node(
            &mut cloned.nodes,
            &mut cloned.edges,
            &format!("__ov_in_{idx}_{port_name}"),
            &format!("__ov_edge_{idx}_{port_name}"),
            target,
            idx,
            port_name,
            &FlowType::Unknown,
            val.clone(),
        );
    }
    cloned
}

/// Extract a concise human-readable summary for a single upstream output port from `trace`.
pub fn format_upstream_port_summary(
    trace_entry: Option<&NodeTraceEntry>,
    source_port: &str,
) -> Option<String> {
    let entry = trace_entry?;
    if let Some(err) = entry.error.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!("Error: {err}"));
    }
    let root = &entry.value;
    if root.is_null() {
        return None;
    }
    // Multi-port trace values are JSON objects keyed by output port name (`{ terrain: ..., deckY: 13 }`).
    let port_val = if let Some(obj) = root.as_object() {
        obj.get(source_port)
            .or_else(|| if obj.len() == 1 { obj.values().next() } else { None })
            .unwrap_or(root)
    } else {
        root
    };
    Some(summarize_trace_value(port_val))
}

/// Format a compact 1-line preview of any `flow-engine` trace value JSON summary.
pub fn summarize_trace_value(v: &Value) -> String {
    match v {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            if s.len() > 36 {
                format!("\"{}…\"", &s[..35])
            } else {
                format!("\"{s}\"")
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                "[] (empty)".to_owned()
            } else if arr.iter().all(|x| x.is_string() || x.is_number() || x.is_boolean())
                && arr.len() <= 4
            {
                let items: Vec<String> = arr
                    .iter()
                    .map(|x| match x {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .collect();
                format!("[{}]", items.join(", "))
            } else {
                format!("{} rows/items", arr.len())
            }
        }
        Value::Object(obj) => {
            // Recognize flow-engine's typed summaries (`__type`, `kind`, or `type`)
            let kind = obj
                .get("__type")
                .or_else(|| obj.get("kind"))
                .or_else(|| obj.get("type"))
                .and_then(|k| k.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            match kind.as_str() {
                "schematic" | "build" => {
                    let dim_arr = obj.get("dimensions").and_then(|d| d.as_array());
                    let w = obj
                        .get("width")
                        .and_then(|x| x.as_u64())
                        .or_else(|| dim_arr.and_then(|a| a.first()).and_then(|x| x.as_u64()));
                    let h = obj
                        .get("height")
                        .and_then(|x| x.as_u64())
                        .or_else(|| dim_arr.and_then(|a| a.get(1)).and_then(|x| x.as_u64()));
                    let l = obj
                        .get("length")
                        .and_then(|x| x.as_u64())
                        .or_else(|| dim_arr.and_then(|a| a.get(2)).and_then(|x| x.as_u64()));
                    let blocks = obj
                        .get("blocks")
                        .or_else(|| obj.get("blockCount"))
                        .or_else(|| obj.get("block_count"))
                        .and_then(|x| x.as_u64());
                    match (w, h, l, blocks) {
                        (Some(w), Some(h), Some(l), Some(b)) => {
                            format!("Build {w}×{h}×{l} · {b} blocks")
                        }
                        (Some(w), Some(h), Some(l), None) => format!("Build {w}×{h}×{l}"),
                        _ => "3D Build".to_owned(),
                    }
                }
                "image" => {
                    let w = obj.get("width").and_then(|x| x.as_u64()).unwrap_or(0);
                    let h = obj.get("height").and_then(|x| x.as_u64()).unwrap_or(0);
                    if w > 0 && h > 0 {
                        format!("Image {w}×{h}")
                    } else {
                        "Image".to_owned()
                    }
                }
                "grid" => {
                    let w = obj.get("width").and_then(|x| x.as_u64()).unwrap_or(0);
                    let h = obj.get("height").and_then(|x| x.as_u64()).unwrap_or(0);
                    if w > 0 && h > 0 {
                        format!("Grid {w}×{h}")
                    } else {
                        "Grid".to_owned()
                    }
                }
                "file" | "artifact" | "bytes" => {
                    let fname = obj
                        .get("filename")
                        .and_then(|x| x.as_str())
                        .unwrap_or("file");
                    let bytes = obj
                        .get("bytes")
                        .or_else(|| obj.get("byteLength"))
                        .and_then(|x| x.as_u64());
                    match bytes {
                        Some(b) => format!("{fname} ({b} B)"),
                        None => fname.to_owned(),
                    }
                }
                _ => {
                    if let Some(dim) = obj.get("dimensions").and_then(|d| d.as_array())
                        && dim.len() == 3
                    {
                        let blocks = obj
                            .get("blockCount")
                            .or_else(|| obj.get("blocks"))
                            .and_then(|x| x.as_u64());
                        return match blocks {
                            Some(b) => format!("Build {}×{}×{} · {b} blocks", dim[0], dim[1], dim[2]),
                            None => format!("Build {}×{}×{}", dim[0], dim[1], dim[2]),
                        };
                    }
                    let keys: Vec<&str> = obj.keys().take(3).map(String::as_str).collect();
                    if keys.is_empty() {
                        "{}".to_owned()
                    } else if obj.len() > 3 {
                        format!("{{ {}, … ({}) }}", keys.join(", "), obj.len())
                    } else {
                        format!("{{ {} }}", keys.join(", "))
                    }
                }
            }
        }
    }
}

/// Build a synthetic `FlowField` descriptor for rendering an interactive control for an unwired port.
pub fn field_for_unwired_port(
    port_name: &str,
    port_type: &FlowType,
    default_value: Option<Value>,
) -> FlowField {
    let field_type = match port_type {
        FlowType::Number { .. }
        | FlowType::String { .. }
        | FlowType::Boolean { .. }
        | FlowType::Enum { .. }
        | FlowType::Block { .. }
        | FlowType::Palette { .. }
        | FlowType::Set { .. }
        | FlowType::Vec3 { .. } => port_type.clone(),
        _ => match default_value.as_ref() {
            Some(Value::Number(n)) => FlowType::Number {
                min: None,
                max: None,
                step: None,
                integer: Some(n.is_i64() || n.is_u64()),
                default: n.as_f64(),
                widget: None,
            },
            Some(Value::Bool(b)) => FlowType::Boolean { default: Some(*b) },
            Some(Value::String(s)) => FlowType::String {
                default: Some(s.clone()),
                multiline: None,
                required: None,
            },
            _ => FlowType::String {
                default: None,
                multiline: None,
                required: None,
            },
        },
    };
    FlowField {
        name: port_name.to_owned(),
        label: Some(port_name.to_owned()),
        description: Some("Unwired port — set a local test value for this node.".to_owned()),
        field_type,
        required: None,
        advanced: None,
        width: None,
        widget: None,
        when: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn multi_stage_sample() -> FlowDocument {
        let json = r##"{
          "format": 3,
          "id": "test-chain",
          "name": "Test Chain",
          "nodes": [
            {
              "id": "in_size",
              "type": "input",
              "data": { "field": { "name": "size", "type": { "kind": "number", "default": 5 } } }
            },
            {
              "id": "in_color",
              "type": "input",
              "data": { "field": { "name": "color", "type": { "kind": "string", "default": "#0ea5e9" } } }
            },
            {
              "id": "stage_a",
              "type": "code",
              "data": {
                "label": "Stage A",
                "code": "type Inputs = { size: number };\ntype Outputs = { base: Build; deckY: number };\nfunction generate(inputs: Inputs): Outputs {\n  const b = Build.create('Base');\n  b.box(0, 0, 0, inputs.size, 0, inputs.size, 'minecraft:stone_bricks');\n  return { base: b, deckY: 2 };\n}",
                "contract": {
                  "inputs": { "size": { "kind": "number", "default": 5 } },
                  "outputs": { "base": { "kind": "schematic" }, "deckY": { "kind": "number" } }
                }
              }
            },
            {
              "id": "stage_b",
              "type": "code",
              "data": {
                "label": "Stage B",
                "code": "type Inputs = { color: string; extra: number };\ntype Outputs = { dome: Build; tag: string };\nfunction generate(inputs: Inputs): Outputs {\n  const b = Build.create('Dome');\n  b.set(0, 0, 0, 'minecraft:gold_block');\n  return { dome: b, tag: inputs.color + ':' + (inputs.extra ?? 0) };\n}",
                "contract": {
                  "inputs": { "color": { "kind": "string" }, "extra": { "kind": "number", "default": 3 } },
                  "outputs": { "dome": { "kind": "schematic" }, "tag": { "kind": "string" } }
                }
              }
            },
            {
              "id": "stage_c",
              "type": "code",
              "data": {
                "label": "Stage C",
                "code": "type Inputs = { base: Build; dome: Build; deckY: number };\ntype Outputs = { finalBuild: Build };\nfunction generate(inputs: Inputs): Outputs {\n  const out = Build.create('Merged');\n  out.paste(inputs.base, 0, 0, 0);\n  out.paste(inputs.dome, 0, inputs.deckY, 0);\n  return { finalBuild: out };\n}",
                "contract": {
                  "inputs": { "base": { "kind": "schematic" }, "dome": { "kind": "schematic" }, "deckY": { "kind": "number" } },
                  "outputs": { "finalBuild": { "kind": "schematic" } }
                }
              }
            },
            {
              "id": "out_final",
              "type": "output",
              "data": { "label": "finalBuild", "dataType": "schematic" }
            }
          ],
          "edges": [
            { "id": "e1", "source": "in_size", "sourceHandle": "output", "target": "stage_a", "targetHandle": "size" },
            { "id": "e2", "source": "in_color", "sourceHandle": "output", "target": "stage_b", "targetHandle": "color" },
            { "id": "e3", "source": "stage_a", "sourceHandle": "base", "target": "stage_c", "targetHandle": "base" },
            { "id": "e4", "source": "stage_a", "sourceHandle": "deckY", "target": "stage_c", "targetHandle": "deckY" },
            { "id": "e5", "source": "stage_b", "sourceHandle": "dome", "target": "stage_c", "targetHandle": "dome" },
            { "id": "e6", "source": "stage_c", "sourceHandle": "finalBuild", "target": "out_final", "targetHandle": "value" }
          ]
        }"##;
        FlowDocument::from_json_str(json).unwrap()
    }

    #[test]
    fn classifies_wired_input_upstream_and_unwired_ports() {
        let flow = multi_stage_sample();
        assert!(is_multi_node_flow(&flow));

        let b_slots = inspect_node_inputs(&flow, "stage_b");
        assert_eq!(b_slots.len(), 2);
        assert!(matches!(
            &b_slots[0],
            NodeInputSlot::WiredFromInputNode { port_name, input_node_id, .. }
                if port_name == "color" && input_node_id == "in_color"
        ));
        assert!(matches!(
            &b_slots[1],
            NodeInputSlot::Unwired { port_name, .. } if port_name == "extra"
        ));

        let c_slots = inspect_node_inputs(&flow, "stage_c");
        assert_eq!(c_slots.len(), 3);
        assert!(matches!(
            &c_slots[0],
            NodeInputSlot::WiredFromUpstreamNode { port_name, source_node_id, source_port, .. }
                if port_name == "base" && source_node_id == "stage_a" && source_port == "base"
        ));
    }

    #[test]
    fn focused_subflow_excludes_downstream_and_wires_unwired_overrides_and_node_outputs() {
        let flow = multi_stage_sample();
        let mut overrides = HashMap::new();
        overrides.insert(("stage_b".to_owned(), "extra".to_owned()), json!(42));

        let focused = build_node_focused_flow(&flow, "stage_b", &overrides).unwrap();
        // Should contain in_color, stage_b, synthetic unwired input, and 2 outputs (dome, tag),
        // and MUST NOT contain stage_a, stage_c, or out_final!
        assert_eq!(focused.id, flow.id, "must preserve flow id for MemoCache reuse");
        assert!(focused.find_node("stage_b").is_some());
        assert!(focused.find_node("in_color").is_some());
        assert!(focused.find_node("stage_a").is_none());
        assert!(focused.find_node("stage_c").is_none());
        assert!(focused.find_node("out_final").is_none());

        // Synthetic unwired input node carries the override value and connects to stage_b.extra
        let synth_in = focused
            .nodes
            .iter()
            .find(|n| n.id.starts_with("__focus_in_") && n.effective_value() == Some(json!(42)))
            .expect("unwired override input node");
        assert!(focused.edges.iter().any(|e| {
            e.source == synth_in.id
                && e.target == "stage_b"
                && e.target_handle.as_deref() == Some("extra")
        }));

        // Synthetic output sinks expose ONLY stage_b's own output ports (dome, tag)
        let out_labels: Vec<String> = focused
            .nodes
            .iter()
            .filter(|n| n.node_type == "output")
            .map(|n| n.label())
            .collect();
        assert_eq!(out_labels, vec!["dome", "tag"]);

        // Serializes cleanly back to valid Format-3 JSON
        let roundtrip = FlowDocument::from_json_str(&focused.to_json_pretty().unwrap()).unwrap();
        assert_eq!(roundtrip.nodes.len(), focused.nodes.len());
    }
}
