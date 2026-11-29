use anyhow::{Result, bail};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

pub const FLOW_FORMAT: u32 = 3;
pub const SECTION_HANDLE: &str = "section";

/// Top-level Flow format-3 document.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowDocument {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    pub format: u32,
    #[serde(default)]
    pub metadata: Option<Value>,
    #[serde(default)]
    pub nodes: Vec<FlowNode>,
    #[serde(default)]
    pub edges: Vec<FlowEdge>,
    #[serde(default, rename = "interface")]
    pub interface: Option<FlowInterface>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl FlowDocument {
    /// Parse a format-3 JSON document, strictly checking `format == 3`.
    pub fn from_json_str(json: &str) -> Result<Self> {
        let raw: Value = serde_json::from_str(json)?;
        let found = raw.get("format");
        if found.and_then(|v| v.as_u64()) != Some(FLOW_FORMAT as u64) {
            let found_str = match found {
                Some(v) => v.to_string(),
                None => "none".to_owned(),
            };
            bail!(
                "Unsupported flow format: found {found_str}, expected {FLOW_FORMAT}. Flows saved in an older format must be ported."
            );
        }
        let doc: FlowDocument = serde_json::from_value(raw)?;
        Ok(doc)
    }

    pub fn to_json_pretty(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn normalized_interface(&self) -> FlowInterface {
        normalize_interface(self)
    }

    pub fn find_node(&self, id: &str) -> Option<&FlowNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn find_node_mut(&mut self, id: &str) -> Option<&mut FlowNode> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn description(&self) -> Option<&str> {
        self.metadata
            .as_ref()
            .and_then(|m| m.get("description"))
            .and_then(|v| v.as_str())
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct FlowPosition {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowNode {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    #[serde(default)]
    pub position: FlowPosition,
    #[serde(default)]
    pub data: Value,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl FlowNode {
    pub fn is_field_node(&self) -> bool {
        (self.node_type == "input" || self.node_type == "file_input")
            && !self
                .data
                .get("isConstant")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
    }

    pub fn is_output_node(&self) -> bool {
        self.node_type == "output"
    }

    pub fn field(&self) -> Option<FlowField> {
        self.data
            .get("field")
            .and_then(|v| serde_json::from_value::<FlowField>(v.clone()).ok())
    }

    pub fn label(&self) -> String {
        if let Some(f) = self.field() {
            return f.display_label().to_owned();
        }
        if let Some(lbl) = self.data.get("label").and_then(|v| v.as_str())
            && !lbl.is_empty()
        {
            return lbl.to_owned();
        }
        self.id.clone()
    }

    pub fn code(&self) -> Option<&str> {
        self.data.get("code").and_then(|v| v.as_str())
    }

    pub fn set_code(&mut self, code: String) {
        if let Some(obj) = self.data.as_object_mut() {
            obj.insert("code".to_owned(), Value::String(code));
        }
    }

    pub fn effective_value(&self) -> Option<Value> {
        if let Some(v) = self.data.get("value")
            && !v.is_null()
        {
            return Some(v.clone());
        }
        self.field().and_then(|f| f.field_type.default_value())
    }

    pub fn set_canvas_value(&mut self, value: Value) {
        if let Some(obj) = self.data.as_object_mut() {
            obj.insert("value".to_owned(), value);
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    #[serde(default, rename = "sourceHandle", skip_serializing_if = "Option::is_none")]
    pub source_handle: Option<String>,
    #[serde(default, rename = "targetHandle", skip_serializing_if = "Option::is_none")]
    pub target_handle: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FieldCondition {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowField {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub field_type: FlowType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advanced: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<FieldCondition>,
}

impl FlowField {
    pub fn display_label(&self) -> &str {
        self.label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }
}

/// Canonical Flow format-3 type descriptor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum FlowType {
    Number {
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
        #[serde(default)]
        step: Option<f64>,
        #[serde(default)]
        integer: Option<bool>,
        #[serde(default)]
        default: Option<f64>,
        #[serde(default)]
        widget: Option<String>,
    },
    String {
        #[serde(default)]
        default: Option<String>,
        #[serde(default)]
        multiline: Option<bool>,
        #[serde(default)]
        required: Option<bool>,
    },
    Boolean {
        #[serde(default)]
        default: Option<bool>,
    },
    Enum {
        #[serde(default)]
        options: Vec<Value>,
        #[serde(default)]
        labels: Option<IndexMap<String, String>>,
        #[serde(default)]
        default: Option<Value>,
    },
    Palette {
        #[serde(default)]
        default: Option<Value>,
        #[serde(default)]
        presets: Option<Vec<String>>,
    },
    Username {
        #[serde(default)]
        default: Option<String>,
    },
    File {
        #[serde(default)]
        accept: Option<Vec<String>>,
        #[serde(default, rename = "maxBytes")]
        max_bytes: Option<u64>,
        #[serde(default)]
        default: Option<Value>,
    },
    Set {
        #[serde(default)]
        options: Vec<String>,
        #[serde(default)]
        labels: Option<IndexMap<String, String>>,
        #[serde(default)]
        default: Option<Vec<String>>,
    },
    Native {
        #[serde(rename = "className", default)]
        class_name: String,
    },
    Animation {},
    Simulation {},
    Chart {},
    Block {
        #[serde(default)]
        default: Option<String>,
        #[serde(default)]
        tag: Option<String>,
        #[serde(default, rename = "blockKind")]
        block_kind: Option<String>,
    },
    Schematic {
        #[serde(default)]
        default: Option<Value>,
    },
    Image {
        #[serde(default)]
        default: Option<Value>,
    },
    Vec3 {
        #[serde(default)]
        default: Option<[f64; 3]>,
    },
    List {
        of: Box<FlowType>,
        #[serde(default)]
        default: Option<Vec<Value>>,
        #[serde(default)]
        length: Option<usize>,
    },
    Object {
        #[serde(default)]
        fields: IndexMap<String, FlowType>,
    },
    #[serde(other)]
    Unknown,
}

impl FlowType {
    pub fn from_legacy_tag(tag: &str) -> Self {
        match tag {
            "number" => FlowType::Number {
                min: None,
                max: None,
                step: None,
                integer: None,
                default: None,
                widget: None,
            },
            "string" => FlowType::String {
                default: None,
                multiline: None,
                required: None,
            },
            "boolean" => FlowType::Boolean { default: None },
            "schematic" => FlowType::Schematic { default: None },
            "image" => FlowType::Image { default: None },
            "block" => FlowType::Block {
                default: None,
                tag: None,
                block_kind: None,
            },
            "palette" => FlowType::Palette {
                default: None,
                presets: None,
            },
            "animation" => FlowType::Animation {},
            "simulation" => FlowType::Simulation {},
            "chart" => FlowType::Chart {},
            "object" => FlowType::Object {
                fields: IndexMap::new(),
            },
            _ => FlowType::Unknown,
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            FlowType::Number { integer: Some(true), .. } => "int".to_owned(),
            FlowType::Number { .. } => "number".to_owned(),
            FlowType::String { .. } => "string".to_owned(),
            FlowType::Boolean { .. } => "bool".to_owned(),
            FlowType::Enum { .. } => "enum".to_owned(),
            FlowType::Palette { .. } => "palette".to_owned(),
            FlowType::Username { .. } => "username".to_owned(),
            FlowType::File { .. } => "file".to_owned(),
            FlowType::Set { .. } => "set".to_owned(),
            FlowType::Native { class_name } => {
                if class_name.is_empty() {
                    "native".to_owned()
                } else {
                    class_name.clone()
                }
            }
            FlowType::Animation {} => "animation".to_owned(),
            FlowType::Simulation {} => "simulation".to_owned(),
            FlowType::Chart {} => "chart".to_owned(),
            FlowType::Block { .. } => "block".to_owned(),
            FlowType::Schematic { .. } => "schematic".to_owned(),
            FlowType::Image { .. } => "image".to_owned(),
            FlowType::Vec3 { .. } => "vec3".to_owned(),
            FlowType::List { of, .. } => format!("{}[]", of.display_name()),
            FlowType::Object { .. } => "object".to_owned(),
            FlowType::Unknown => "any".to_owned(),
        }
    }

    /// Signature color (`0xRRGGBBAA`) for ports and wires carrying this type.
    pub fn color_rgba(&self) -> u32 {
        match self {
            FlowType::Number { .. } => 0x38bdf8ff,      // Sky blue
            FlowType::String { .. } | FlowType::Username { .. } => 0x34d399ff, // Emerald
            FlowType::Boolean { .. } => 0xf472b6ff,     // Pink
            FlowType::Enum { .. } | FlowType::Set { .. } => 0xfbbf24ff, // Amber
            FlowType::Block { .. } | FlowType::Palette { .. } => 0xfb923cff, // Orange
            FlowType::Schematic { .. } => 0xa78bfaff,   // Violet
            FlowType::Image { .. } | FlowType::File { .. } => 0x2dd4bfff, // Teal
            FlowType::Native { .. } | FlowType::Animation {} | FlowType::Simulation {} => {
                0xc084fcff // Purple
            }
            FlowType::Vec3 { .. } | FlowType::Chart {} => 0x60a5faff, // Blue
            FlowType::List { .. } => 0x818cf8ff,        // Indigo
            FlowType::Object { .. } => 0xfacc15ff,      // Gold
            FlowType::Unknown => 0x94a3b8ff,            // Slate
        }
    }

    pub fn default_value(&self) -> Option<Value> {
        match self {
            FlowType::Number { default, min, .. } => {
                let n = default.or(*min).unwrap_or(0.0);
                serde_json::Number::from_f64(n).map(Value::Number)
            }
            FlowType::String { default, .. } | FlowType::Username { default } => {
                Some(Value::String(default.clone().unwrap_or_default()))
            }
            FlowType::Boolean { default } => Some(Value::Bool(default.unwrap_or(false))),
            FlowType::Enum { default, options, .. } => {
                default.clone().or_else(|| options.first().cloned())
            }
            FlowType::Block { default, .. } => Some(Value::String(
                default
                    .clone()
                    .unwrap_or_else(|| "minecraft:stone".to_owned()),
            )),
            FlowType::Set { default, .. } => Some(Value::Array(
                default
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            )),
            FlowType::Palette { default, .. } => default.clone().or_else(|| {
                Some(serde_json::json!({
                    "preset": "solid",
                    "include": [],
                    "exclude": [],
                    "replace": {}
                }))
            }),
            FlowType::Vec3 { default } => {
                let [x, y, z] = default.unwrap_or([0.0, 0.0, 0.0]);
                Some(serde_json::json!([x, y, z]))
            }
            _ => None,
        }
    }
}

/// Port type compatibility matching `@flow/core`'s `isTypeCompatible`.
pub fn is_type_compatible(source: &FlowType, target: &FlowType) -> bool {
    if matches!(source, FlowType::Unknown) || matches!(target, FlowType::Unknown) {
        return true;
    }
    if matches!(source, FlowType::Enum { .. }) && matches!(target, FlowType::String { .. }) {
        return true;
    }
    if matches!(source, FlowType::String { .. }) && matches!(target, FlowType::Block { .. }) {
        return true;
    }
    if matches!(source, FlowType::Block { .. }) && matches!(target, FlowType::String { .. }) {
        return true;
    }
    if matches!(source, FlowType::Username { .. }) && matches!(target, FlowType::String { .. }) {
        return true;
    }
    if matches!(source, FlowType::File { .. })
        && matches!(target, FlowType::Image { .. } | FlowType::Schematic { .. })
    {
        return true;
    }
    match (source, target) {
        (FlowType::Number { .. }, FlowType::Number { .. }) => true,
        (FlowType::String { .. }, FlowType::String { .. }) => true,
        (FlowType::Boolean { .. }, FlowType::Boolean { .. }) => true,
        (FlowType::Enum { .. }, FlowType::Enum { .. }) => true,
        (FlowType::Palette { .. }, FlowType::Palette { .. }) => true,
        (FlowType::Username { .. }, FlowType::Username { .. }) => true,
        (FlowType::File { .. }, FlowType::File { .. }) => true,
        (FlowType::Set { .. }, FlowType::Set { .. }) => true,
        (FlowType::Native { class_name: a }, FlowType::Native { class_name: b }) => a == b,
        (FlowType::Animation {}, FlowType::Animation {}) => true,
        (FlowType::Simulation {}, FlowType::Simulation {}) => true,
        (FlowType::Chart {}, FlowType::Chart {}) => true,
        (FlowType::Block { .. }, FlowType::Block { .. }) => true,
        (FlowType::Schematic { .. }, FlowType::Schematic { .. }) => true,
        (FlowType::Image { .. }, FlowType::Image { .. }) => true,
        (FlowType::Vec3 { .. }, FlowType::Vec3 { .. }) => true,
        (FlowType::List { of: a, .. }, FlowType::List { of: b, .. }) => is_type_compatible(a, b),
        (FlowType::Object { fields: sf }, FlowType::Object { fields: tf }) => {
            tf.iter().all(|(k, tv)| {
                sf.get(k)
                    .is_some_and(|sv| is_type_compatible(sv, tv))
            })
        }
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FieldRef {
    pub field: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlowSection {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advanced: Option<bool>,
    #[serde(default, rename = "emitObject", skip_serializing_if = "Option::is_none")]
    pub emit_object: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<String>,
    #[serde(default)]
    pub items: Vec<FieldRef>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InterfaceItem {
    Section { section: FlowSection },
    Field(FieldRef),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlowInterface {
    #[serde(default = "default_interface_version")]
    pub version: u32,
    #[serde(default)]
    pub inputs: Vec<InterfaceItem>,
    #[serde(default)]
    pub outputs: Vec<InterfaceItem>,
}

fn default_interface_version() -> u32 {
    1
}

impl Default for FlowInterface {
    fn default() -> Self {
        Self {
            version: 1,
            inputs: Vec::new(),
            outputs: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterfaceKind {
    Inputs,
    Outputs,
}

/// Normalize `flow.interface` against `flow.nodes` (mirrors `@flow/core`'s `normalizeInterface`):
/// drops stale references, deduplicates, drops colliding or empty sections, and appends unlisted nodes.
pub fn normalize_interface(flow: &FlowDocument) -> FlowInterface {
    let node_ids: HashSet<&str> = flow.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut section_ids: HashSet<String> = HashSet::new();

    let eligible_inputs: Vec<&FlowNode> = flow.nodes.iter().filter(|n| n.is_field_node()).collect();
    let eligible_outputs: Vec<&FlowNode> =
        flow.nodes.iter().filter(|n| n.is_output_node()).collect();

    let raw_inputs = flow
        .interface
        .as_ref()
        .map(|i| i.inputs.as_slice())
        .unwrap_or(&[]);
    let raw_outputs = flow
        .interface
        .as_ref()
        .map(|i| i.outputs.as_slice())
        .unwrap_or(&[]);

    FlowInterface {
        version: 1,
        inputs: normalize_items(
            raw_inputs,
            &eligible_inputs,
            &node_ids,
            &mut section_ids,
            InterfaceKind::Inputs,
        ),
        outputs: normalize_items(
            raw_outputs,
            &eligible_outputs,
            &node_ids,
            &mut section_ids,
            InterfaceKind::Outputs,
        ),
    }
}

fn normalize_items(
    raw_items: &[InterfaceItem],
    eligible: &[&FlowNode],
    node_ids: &HashSet<&str>,
    section_ids: &mut HashSet<String>,
    kind: InterfaceKind,
) -> Vec<InterfaceItem> {
    let eligible_ids: HashSet<&str> = eligible.iter().map(|n| n.id.as_str()).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    for item in raw_items {
        match item {
            InterfaceItem::Field(r) => {
                if eligible_ids.contains(r.field.as_str()) && seen.insert(r.field.clone()) {
                    out.push(InterfaceItem::Field(r.clone()));
                }
            }
            InterfaceItem::Section { section } => {
                if section.id.is_empty()
                    || node_ids.contains(section.id.as_str())
                    || section_ids.contains(&section.id)
                {
                    continue;
                }
                let mut items = Vec::new();
                for r in &section.items {
                    if eligible_ids.contains(r.field.as_str()) && seen.insert(r.field.clone()) {
                        items.push(r.clone());
                    }
                }
                if items.is_empty() {
                    continue;
                }
                section_ids.insert(section.id.clone());
                let mut cleaned = section.clone();
                if cleaned.label.is_empty() {
                    cleaned.label = "Group".to_owned();
                }
                cleaned.items = items;
                if kind != InterfaceKind::Inputs {
                    cleaned.emit_object = None;
                }
                if kind != InterfaceKind::Outputs {
                    cleaned.bundle = None;
                }
                out.push(InterfaceItem::Section { section: cleaned });
            }
        }
    }

    for node in eligible {
        if seen.insert(node.id.clone()) {
            out.push(InterfaceItem::Field(FieldRef {
                field: node.id.clone(),
            }));
        }
    }

    out
}

/// Compute the `{ kind: 'object', fields: ... }` type for a section's `emitObject` header port.
pub fn section_object_type(flow: &FlowDocument, section: &FlowSection) -> FlowType {
    let by_id: HashMap<&str, &FlowNode> = flow.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut fields = IndexMap::new();
    for item in &section.items {
        if let Some(node) = by_id.get(item.field.as_str())
            && let Some(f) = node.field()
        {
            fields.insert(f.name, f.field_type);
        }
    }
    FlowType::Object { fields }
}

/// Merge input or output node IDs into a new section in `flow.interface`.
pub fn merge_fields(flow: &FlowDocument, node_ids: &[String], label: &str) -> Result<FlowInterface> {
    let iface = normalize_interface(flow);
    let wanted: HashSet<&str> = node_ids.iter().map(|s| s.as_str()).collect();
    if wanted.is_empty() {
        bail!("Select at least one input or output node to merge.");
    }

    let in_inputs = |id: &str| {
        iface.inputs.iter().any(|item| match item {
            InterfaceItem::Field(r) => r.field == id,
            InterfaceItem::Section { section } => section.items.iter().any(|r| r.field == id),
        })
    };
    let in_outputs = |id: &str| {
        iface.outputs.iter().any(|item| match item {
            InterfaceItem::Field(r) => r.field == id,
            InterfaceItem::Section { section } => section.items.iter().any(|r| r.field == id),
        })
    };

    let all_inputs = wanted.iter().all(|id| in_inputs(id));
    let all_outputs = wanted.iter().all(|id| in_outputs(id));
    let kind = if all_inputs {
        InterfaceKind::Inputs
    } else if all_outputs {
        InterfaceKind::Outputs
    } else {
        bail!("Only input nodes alone or output nodes alone can be merged into a section.");
    };

    let list = match kind {
        InterfaceKind::Inputs => &iface.inputs,
        InterfaceKind::Outputs => &iface.outputs,
    };

    let mut ordered = Vec::new();
    let mut insert_at: Option<usize> = None;
    for (idx, item) in list.iter().enumerate() {
        match item {
            InterfaceItem::Field(r) => {
                if wanted.contains(r.field.as_str()) {
                    ordered.push(r.field.clone());
                    if insert_at.is_none() {
                        insert_at = Some(idx);
                    }
                }
            }
            InterfaceItem::Section { section } => {
                for r in &section.items {
                    if wanted.contains(r.field.as_str()) {
                        ordered.push(r.field.clone());
                        if insert_at.is_none() {
                            insert_at = Some(idx);
                        }
                    }
                }
            }
        }
    }

    let mut rest = Vec::new();
    let mut position = 0;
    for (idx, item) in list.iter().enumerate() {
        match item {
            InterfaceItem::Field(r) => {
                if !wanted.contains(r.field.as_str()) {
                    rest.push(item.clone());
                }
            }
            InterfaceItem::Section { section } => {
                let kept: Vec<FieldRef> = section
                    .items
                    .iter()
                    .filter(|r| !wanted.contains(r.field.as_str()))
                    .cloned()
                    .collect();
                if !kept.is_empty() {
                    let mut s = section.clone();
                    s.items = kept;
                    rest.push(InterfaceItem::Section { section: s });
                } else if flow.edges.iter().any(|e| e.source == section.id) {
                    bail!(
                        "Section \"{}\" still has wires from its object port. Remove them first.",
                        section.label
                    );
                }
            }
        }
        if insert_at == Some(idx) {
            position = rest.len();
        }
    }

    // Generate unique section id that collides with neither nodes nor sections.
    let mut taken: HashSet<String> = flow.nodes.iter().map(|n| n.id.clone()).collect();
    for item in iface.inputs.iter().chain(iface.outputs.iter()) {
        if let InterfaceItem::Section { section } = item {
            taken.insert(section.id.clone());
        }
    }
    let mut n = 1usize;
    let new_id = loop {
        let cand = format!("section_{n}");
        if !taken.contains(&cand) {
            break cand;
        }
        n += 1;
    };

    let section = FlowSection {
        id: new_id,
        label: if label.is_empty() {
            "Group".to_owned()
        } else {
            label.to_owned()
        },
        description: None,
        columns: None,
        collapsed: None,
        advanced: None,
        emit_object: None,
        bundle: None,
        items: ordered.into_iter().map(|field| FieldRef { field }).collect(),
    };
    rest.insert(position, InterfaceItem::Section { section });

    let mut updated = iface;
    match kind {
        InterfaceKind::Inputs => updated.inputs = rest,
        InterfaceKind::Outputs => updated.outputs = rest,
    }
    Ok(updated)
}

/// Dissolve a section back into individual top-level field references.
/// Refuses when the section's `emitObject` port is wired so edges are never silently dropped.
pub fn unmerge_section(flow: &FlowDocument, section_id: &str) -> Result<FlowInterface> {
    let mut iface = normalize_interface(flow);
    let wired_count = flow
        .edges
        .iter()
        .filter(|e| e.source == section_id)
        .count();
    if wired_count > 0 {
        bail!(
            "Section \"{section_id}\" still has {wired_count} wire(s) from its object port. Remove them before unmerging."
        );
    }

    let dissolve = |items: Vec<InterfaceItem>| -> (Vec<InterfaceItem>, bool) {
        let mut found = false;
        let mut out = Vec::new();
        for item in items {
            match item {
                InterfaceItem::Section { section } if section.id == section_id => {
                    found = true;
                    for r in section.items {
                        out.push(InterfaceItem::Field(r));
                    }
                }
                other => out.push(other),
            }
        }
        (out, found)
    };

    let (new_inputs, found_in) = dissolve(iface.inputs);
    iface.inputs = new_inputs;
    if found_in {
        return Ok(iface);
    }
    let (new_outputs, found_out) = dissolve(iface.outputs);
    iface.outputs = new_outputs;
    if found_out {
        return Ok(iface);
    }
    bail!("No section with id \"{section_id}\" found.");
}

/// Extracted typed ports for any canonical Flow format-3 node.
#[derive(Clone, Debug)]
pub struct NodePortDef {
    pub id: String,
    pub label: String,
    pub flow_type: FlowType,
}

#[derive(Clone, Debug, Default)]
pub struct NodePorts {
    pub inputs: Vec<NodePortDef>,
    pub outputs: Vec<NodePortDef>,
}

/// Extract canonical input/output ports for every Flow format-3 node type:
/// `input`, `file_input`, `code`, `output`, `constant`, `bundle`, `unbundle`,
/// `group`, `switch`, `map`, `branch`, `repeat`, `export`, `asset`.
pub fn extract_node_ports(node: &FlowNode) -> NodePorts {
    let mut ports = NodePorts::default();
    match node.node_type.as_str() {
        "input" | "file_input" => {
            let ft = node
                .field()
                .map(|f| f.field_type)
                .unwrap_or(FlowType::Unknown);
            let label = node
                .field()
                .map(|f| f.name)
                .unwrap_or_else(|| "output".to_owned());
            ports.outputs.push(NodePortDef {
                id: "output".to_owned(),
                label,
                flow_type: ft,
            });
        }
        "output" => {
            let ft = node
                .data
                .get("fieldType")
                .and_then(|v| serde_json::from_value::<FlowType>(v.clone()).ok())
                .or_else(|| {
                    node.data
                        .get("dataType")
                        .and_then(|v| v.as_str())
                        .map(FlowType::from_legacy_tag)
                })
                .unwrap_or(FlowType::Unknown);
            ports.inputs.push(NodePortDef {
                id: "input".to_owned(),
                label: node.label(),
                flow_type: ft,
            });
        }
        "code" => {
            if let Some(contract) = node.data.get("contract") {
                if let Some(inputs) = contract.get("inputs").and_then(|v| v.as_object()) {
                    for (k, v) in inputs {
                        let ft = serde_json::from_value::<FlowType>(v.clone())
                            .unwrap_or(FlowType::Unknown);
                        ports.inputs.push(NodePortDef {
                            id: k.clone(),
                            label: k.clone(),
                            flow_type: ft,
                        });
                    }
                }
                if let Some(outputs) = contract.get("outputs").and_then(|v| v.as_object()) {
                    for (k, v) in outputs {
                        let ft = serde_json::from_value::<FlowType>(v.clone())
                            .unwrap_or(FlowType::Unknown);
                        ports.outputs.push(NodePortDef {
                            id: k.clone(),
                            label: k.clone(),
                            flow_type: ft,
                        });
                    }
                }
            } else if let Some(io) = node.data.get("io") {
                if let Some(inputs) = io.get("inputs").and_then(|v| v.as_object()) {
                    for (k, v) in inputs {
                        let tag = v.get("type").and_then(|t| t.as_str()).unwrap_or("unknown");
                        ports.inputs.push(NodePortDef {
                            id: k.clone(),
                            label: k.clone(),
                            flow_type: FlowType::from_legacy_tag(tag),
                        });
                    }
                }
                if let Some(outputs) = io.get("outputs").and_then(|v| v.as_object()) {
                    for (k, v) in outputs {
                        let tag = v.get("type").and_then(|t| t.as_str()).unwrap_or("unknown");
                        ports.outputs.push(NodePortDef {
                            id: k.clone(),
                            label: k.clone(),
                            flow_type: FlowType::from_legacy_tag(tag),
                        });
                    }
                }
            }
        }
        "constant" => {
            let ft = node
                .data
                .get("fieldType")
                .and_then(|v| serde_json::from_value::<FlowType>(v.clone()).ok())
                .or_else(|| {
                    node.data
                        .get("dataType")
                        .and_then(|v| v.as_str())
                        .map(FlowType::from_legacy_tag)
                })
                .unwrap_or(FlowType::Unknown);
            ports.outputs.push(NodePortDef {
                id: "output".to_owned(),
                label: "value".to_owned(),
                flow_type: ft,
            });
        }
        "bundle" => {
            let mut fields = IndexMap::new();
            if let Some(keys) = node.data.get("fields").and_then(|v| v.as_array()) {
                for item in keys {
                    if let Some(name) = item
                        .as_str()
                        .or_else(|| item.get("name").and_then(|v| v.as_str()))
                    {
                        fields.insert(name.to_owned(), FlowType::Unknown);
                        ports.inputs.push(NodePortDef {
                            id: name.to_owned(),
                            label: name.to_owned(),
                            flow_type: FlowType::Unknown,
                        });
                    }
                }
            }
            ports.outputs.push(NodePortDef {
                id: "object".to_owned(),
                label: "object".to_owned(),
                flow_type: FlowType::Object { fields },
            });
        }
        "unbundle" => {
            ports.inputs.push(NodePortDef {
                id: "object".to_owned(),
                label: "object".to_owned(),
                flow_type: FlowType::Object {
                    fields: IndexMap::new(),
                },
            });
            if let Some(keys) = node.data.get("fields").and_then(|v| v.as_array()) {
                for item in keys {
                    if let Some(name) = item
                        .as_str()
                        .or_else(|| item.get("name").and_then(|v| v.as_str()))
                    {
                        ports.outputs.push(NodePortDef {
                            id: name.to_owned(),
                            label: name.to_owned(),
                            flow_type: FlowType::Unknown,
                        });
                    }
                }
            }
        }
        "switch" => {
            ports.inputs.push(NodePortDef {
                id: "condition".to_owned(),
                label: "condition".to_owned(),
                flow_type: FlowType::Boolean { default: None },
            });
            ports.inputs.push(NodePortDef {
                id: "true".to_owned(),
                label: "if true".to_owned(),
                flow_type: FlowType::Unknown,
            });
            ports.inputs.push(NodePortDef {
                id: "false".to_owned(),
                label: "if false".to_owned(),
                flow_type: FlowType::Unknown,
            });
            ports.outputs.push(NodePortDef {
                id: "output".to_owned(),
                label: "output".to_owned(),
                flow_type: FlowType::Unknown,
            });
        }
        "branch" => {
            ports.inputs.push(NodePortDef {
                id: "condition".to_owned(),
                label: "condition".to_owned(),
                flow_type: FlowType::Boolean { default: None },
            });
            ports.inputs.push(NodePortDef {
                id: "input".to_owned(),
                label: "input".to_owned(),
                flow_type: FlowType::Unknown,
            });
            ports.outputs.push(NodePortDef {
                id: "output".to_owned(),
                label: "output".to_owned(),
                flow_type: FlowType::Unknown,
            });
        }
        "map" => {
            ports.inputs.push(NodePortDef {
                id: "items".to_owned(),
                label: "items".to_owned(),
                flow_type: FlowType::List {
                    of: Box::new(FlowType::Unknown),
                    default: None,
                    length: None,
                },
            });
            ports.outputs.push(NodePortDef {
                id: "results".to_owned(),
                label: "results".to_owned(),
                flow_type: FlowType::List {
                    of: Box::new(FlowType::Unknown),
                    default: None,
                    length: None,
                },
            });
        }
        "repeat" => {
            ports.inputs.push(NodePortDef {
                id: "count".to_owned(),
                label: "count".to_owned(),
                flow_type: FlowType::Number {
                    min: Some(0.0),
                    max: None,
                    step: Some(1.0),
                    integer: Some(true),
                    default: Some(1.0),
                    widget: None,
                },
            });
            ports.inputs.push(NodePortDef {
                id: "initial".to_owned(),
                label: "initial".to_owned(),
                flow_type: FlowType::Unknown,
            });
            ports.outputs.push(NodePortDef {
                id: "output".to_owned(),
                label: "output".to_owned(),
                flow_type: FlowType::Unknown,
            });
        }
        "group" => {
            if let Some(arr) = node.data.get("inputs").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(name) = item
                        .get("name")
                        .or_else(|| item.get("id"))
                        .and_then(|v| v.as_str())
                    {
                        ports.inputs.push(NodePortDef {
                            id: name.to_owned(),
                            label: name.to_owned(),
                            flow_type: FlowType::Unknown,
                        });
                    }
                }
            }
            if let Some(arr) = node.data.get("outputs").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(name) = item
                        .get("name")
                        .or_else(|| item.get("id"))
                        .and_then(|v| v.as_str())
                    {
                        ports.outputs.push(NodePortDef {
                            id: name.to_owned(),
                            label: name.to_owned(),
                            flow_type: FlowType::Unknown,
                        });
                    }
                }
            }
        }
        "export" => {
            ports.inputs.push(NodePortDef {
                id: "input".to_owned(),
                label: "schematic".to_owned(),
                flow_type: FlowType::Schematic { default: None },
            });
            ports.outputs.push(NodePortDef {
                id: "file".to_owned(),
                label: "file".to_owned(),
                flow_type: FlowType::File {
                    accept: None,
                    max_bytes: None,
                    default: None,
                },
            });
        }
        "asset" => {
            let kind = node
                .data
                .get("assetKind")
                .and_then(|v| v.as_str())
                .unwrap_or("file");
            let ft = match kind {
                "image" => FlowType::Image { default: None },
                "schematic" => FlowType::Schematic { default: None },
                _ => FlowType::File {
                    accept: None,
                    max_bytes: None,
                    default: None,
                },
            };
            ports.outputs.push(NodePortDef {
                id: "output".to_owned(),
                label: kind.to_owned(),
                flow_type: ft,
            });
        }
        _ => {
            // Fallback for any future node type
            ports.inputs.push(NodePortDef {
                id: "input".to_owned(),
                label: "input".to_owned(),
                flow_type: FlowType::Unknown,
            });
            ports.outputs.push(NodePortDef {
                id: "output".to_owned(),
                label: "output".to_owned(),
                flow_type: FlowType::Unknown,
            });
        }
    }
    ports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_format_3_documents() {
        let err = FlowDocument::from_json_str(r#"{"format": 2, "nodes": [], "edges": []}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("2") && err.contains("3"), "unexpected err: {err}");

        let err2 = FlowDocument::from_json_str(r#"{"nodes": [], "edges": []}"#)
            .unwrap_err()
            .to_string();
        assert!(err2.contains("none") && err2.contains("3"), "unexpected err: {err2}");
    }

    #[test]
    fn merge_unmerge_and_emit_object_safety() {
        let json = r#"{
            "id": "demo",
            "name": "Demo",
            "format": 3,
            "nodes": [
                { "id": "w", "type": "input", "position": { "x": 0, "y": 0 }, "data": { "field": { "name": "width", "type": { "kind": "number", "default": 8 } } } },
                { "id": "h", "type": "input", "position": { "x": 0, "y": 100 }, "data": { "field": { "name": "height", "type": { "kind": "number", "default": 4 } } } },
                { "id": "c", "type": "code", "position": { "x": 300, "y": 0 }, "data": { "label": "Gen", "code": "", "contract": { "inputs": { "dims": { "kind": "object", "fields": { "width": { "kind": "number" } } } }, "outputs": {} } } }
            ],
            "edges": []
        }"#;
        let mut doc = FlowDocument::from_json_str(json).unwrap();

        // Merge w & h into a section
        let merged = merge_fields(&doc, &["w".to_owned(), "h".to_owned()], "Dimensions").unwrap();
        assert_eq!(merged.inputs.len(), 1);
        let sec_id = match &merged.inputs[0] {
            InterfaceItem::Section { section } => {
                assert_eq!(section.label, "Dimensions");
                assert_eq!(section.items.len(), 2);
                section.id.clone()
            }
            _ => panic!("expected section"),
        };
        doc.interface = Some(merged);

        // Compute section_object_type and check compatibility with code node's object input
        if let InterfaceItem::Section { section } = &doc.normalized_interface().inputs[0] {
            let obj_ty = section_object_type(&doc, section);
            let target_ty = FlowType::Object {
                fields: IndexMap::from([(
                    "width".to_owned(),
                    FlowType::Number {
                        min: None,
                        max: None,
                        step: None,
                        integer: None,
                        default: None,
                        widget: None,
                    },
                )]),
            };
            assert!(is_type_compatible(&obj_ty, &target_ty));
        }

        // Wiring section's emitObject port blocks unmerge
        doc.edges.push(FlowEdge {
            id: "e_obj".to_owned(),
            source: sec_id.clone(),
            target: "c".to_owned(),
            source_handle: Some(SECTION_HANDLE.to_owned()),
            target_handle: Some("dims".to_owned()),
            extra: Default::default(),
        });
        assert!(unmerge_section(&doc, &sec_id).is_err());

        // Removing the object wire allows clean unmerge
        doc.edges.clear();
        let unmerged = unmerge_section(&doc, &sec_id).unwrap();
        assert_eq!(unmerged.inputs.len(), 2);
    }

    #[test]
    fn extracts_ports_for_all_canonical_node_types() {
        let canonical = [
            ("input", serde_json::json!({ "field": { "name": "x", "type": { "kind": "number" } } }), 0, 1),
            ("file_input", serde_json::json!({ "field": { "name": "f", "type": { "kind": "file" } } }), 0, 1),
            ("code", serde_json::json!({ "contract": { "inputs": { "a": { "kind": "number" } }, "outputs": { "b": { "kind": "string" } } } }), 1, 1),
            ("output", serde_json::json!({ "label": "out", "dataType": "schematic" }), 1, 0),
            ("constant", serde_json::json!({ "dataType": "number", "value": 42 }), 0, 1),
            ("bundle", serde_json::json!({ "fields": ["a", "b"] }), 2, 1),
            ("unbundle", serde_json::json!({ "fields": ["a", "b"] }), 1, 2),
            ("group", serde_json::json!({ "inputs": [{"name": "in1"}], "outputs": [{"name": "out1"}] }), 1, 1),
            ("switch", serde_json::json!({}), 3, 1),
            ("map", serde_json::json!({}), 1, 1),
            ("branch", serde_json::json!({}), 2, 1),
            ("repeat", serde_json::json!({}), 2, 1),
            ("export", serde_json::json!({ "format": "schem" }), 1, 1),
            ("asset", serde_json::json!({ "assetKind": "image", "format": "png", "base64": "" }), 0, 1),
        ];

        for (ty, data, exp_in, exp_out) in canonical {
            let node = FlowNode {
                id: format!("n_{ty}"),
                node_type: ty.to_owned(),
                position: FlowPosition::default(),
                data,
                extra: Default::default(),
            };
            let ports = extract_node_ports(&node);
            assert_eq!(ports.inputs.len(), exp_in, "inputs mismatch for {ty}");
            assert_eq!(ports.outputs.len(), exp_out, "outputs mismatch for {ty}");
        }
    }
}
