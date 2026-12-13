use anyhow::{Result, bail};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

use crate::pigments::*;

pub const FLOW_FORMAT: u32 = 3;
pub const SECTION_HANDLE: &str = "section";

fn deserialize_null_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Top-level Flow format-3 document.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowDocument {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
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

    /// Map of `field.name -> effective_value` for all input nodes (used to evaluate `when` conditions).
    pub fn effective_input_values(&self) -> HashMap<String, Value> {
        let mut values = HashMap::new();
        for node in &self.nodes {
            if node.is_field_node()
                && let Some(field) = node.field()
                && let Some(val) = node.effective_value()
            {
                values.insert(field.name, val);
            }
        }
        values
    }

    /// Generate a fresh unique node ID with the given prefix.
    pub fn next_node_id(&self, prefix: &str) -> String {
        let taken: HashSet<&str> = self.nodes.iter().map(|n| n.id.as_str()).collect();
        if !taken.contains(prefix) {
            return prefix.to_owned();
        }
        let mut n = 2usize;
        loop {
            let cand = format!("{prefix}_{n}");
            if !taken.contains(cand.as_str()) {
                return cand;
            }
            n += 1;
        }
    }

    /// Generate a fresh unique valid field identifier (`^[A-Za-z_][A-Za-z0-9_]*$`).
    pub fn next_field_name(&self, prefix: &str) -> String {
        let taken: HashSet<String> = self
            .nodes
            .iter()
            .filter_map(|n| n.field().map(|f| f.name))
            .collect();
        if !taken.contains(prefix) && is_valid_field_name(prefix) {
            return prefix.to_owned();
        }
        let mut n = 2usize;
        loop {
            let cand = format!("{prefix}_{n}");
            if !taken.contains(&cand) {
                return cand;
            }
            n += 1;
        }
    }
}

/// Validate a Flow format-3 field name (`^[A-Za-z_][A-Za-z0-9_]*$`).
pub fn is_valid_field_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Validate `candidate` as a field name for `node_id` (checks identifier syntax & uniqueness).
pub fn validate_field_name(
    doc: &FlowDocument,
    node_id: &str,
    candidate: &str,
) -> std::result::Result<(), String> {
    if !is_valid_field_name(candidate) {
        return Err("Name must match ^[A-Za-z_][A-Za-z0-9_]*$ (letters, digits, underscores)".to_owned());
    }
    for n in &doc.nodes {
        if n.id != node_id
            && n.is_field_node()
            && let Some(f) = n.field()
            && f.name == candidate
        {
            return Err(format!("Duplicate field name \"{candidate}\" (already used by node \"{}\")", n.id));
        }
    }
    Ok(())
}

/// Evaluate `field.when` (`{ field, is?, not? }`) against effective input values.
pub fn is_field_visible(field: &FlowField, values: &HashMap<String, Value>) -> bool {
    let Some(when) = &field.when else {
        return true;
    };
    if when.field.is_empty() {
        return true;
    }
    let current = values.get(&when.field);
    if let Some(not_val) = &when.not
        && current == Some(not_val)
    {
        return false;
    }
    if let Some(is_val) = &when.is
        && current != Some(is_val)
    {
        return false;
    }
    true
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

    pub fn preset_id(&self) -> Option<&str> {
        self.data.get("preset").and_then(|v| v.as_str())
    }

    pub fn preset_category(&self) -> Option<&str> {
        self.data.get("presetCategory").and_then(|v| v.as_str())
    }

    pub fn is_preset_node(&self) -> bool {
        self.preset_id().is_some()
    }

    pub fn code_input_default(&self, port_name: &str) -> Option<Value> {
        self.data
            .get("contract")
            .and_then(|c| c.get("inputs"))
            .and_then(|i| i.get(port_name))
            .and_then(|p| p.get("default"))
            .cloned()
            .or_else(|| {
                extract_node_ports(self)
                    .inputs
                    .into_iter()
                    .find(|p| p.id == port_name)
                    .and_then(|p| p.flow_type.default_value())
            })
    }

    pub fn set_code_input_default(&mut self, port_name: &str, value: Value) -> bool {
        let Some(port_obj) = self
            .data
            .get_mut("contract")
            .and_then(|c| c.get_mut("inputs"))
            .and_then(|i| i.get_mut(port_name))
            .and_then(|p| p.as_object_mut())
        else {
            return false;
        };
        port_obj.insert("default".to_owned(), value);
        true
    }

    pub fn set_code(&mut self, code: String) {
        if let Some(obj) = self.data.as_object_mut() {
            obj.insert("code".to_owned(), Value::String(code));
        }
    }

    pub fn set_label(&mut self, label: String) {
        if let Some(obj) = self.data.as_object_mut() {
            obj.insert("label".to_owned(), Value::String(label));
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

    /// True if `data.value` is currently set and differs from `field.type.default`.
    pub fn is_overridden(&self) -> bool {
        let Some(val) = self.data.get("value") else {
            return false;
        };
        if val.is_null() {
            return false;
        }
        let default = self.field().and_then(|f| f.field_type.default_value());
        default.as_ref() != Some(val)
    }

    /// Remove the editor-only canvas working value so the field falls back to `field.type.default`.
    pub fn reset_to_default(&mut self) {
        if let Some(obj) = self.data.as_object_mut() {
            obj.remove("value");
        }
    }

    /// Promote the current working `data.value` into `data.field.type.default` and clear `data.value`.
    pub fn set_canvas_value_as_default(&mut self) -> bool {
        let Some(val) = self.data.get("value").cloned() else {
            return false;
        };
        if val.is_null() {
            return false;
        }
        if let Some(obj) = self.data.as_object_mut()
            && let Some(field_obj) = obj.get_mut("field").and_then(|v| v.as_object_mut())
            && let Some(type_obj) = field_obj.get_mut("type").and_then(|v| v.as_object_mut())
        {
            type_obj.insert("default".to_owned(), val);
            obj.remove("value");
            return true;
        }
        false
    }

    /// Replace `data.field` with an updated `FlowField`.
    pub fn set_field(&mut self, field: &FlowField) {
        if let Ok(val) = serde_json::to_value(field)
            && let Some(obj) = self.data.as_object_mut()
        {
            obj.insert("field".to_owned(), val);
        }
    }

    /// Optional local file path attached to a `file` / `schematic` / `image` input node.
    pub fn input_file_path(&self) -> Option<&str> {
        self.data.get("filePath").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
    }

    pub fn set_input_file_path(&mut self, path: Option<String>) {
        if let Some(obj) = self.data.as_object_mut() {
            match path {
                Some(p) => {
                    obj.insert("filePath".to_owned(), Value::String(p));
                }
                None => {
                    obj.remove("filePath");
                }
            }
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

    /// Signature desaturated studio pigment (`0xRRGGBBAA`) for ports and wires carrying this type.
    pub fn color_rgba(&self) -> u32 {
        use crate::pigments::*;
        match self {
            FlowType::Number { .. } => PIGMENT_NUMBER,
            FlowType::String { .. } | FlowType::Username { .. } => PIGMENT_STRING,
            FlowType::Boolean { .. } => PIGMENT_BOOLEAN,
            FlowType::Enum { .. } | FlowType::Set { .. } => PIGMENT_ENUM,
            FlowType::Block { .. } | FlowType::Palette { .. } => PIGMENT_BLOCK,
            FlowType::Schematic { .. } => PIGMENT_SCHEMATIC,
            FlowType::Image { .. } | FlowType::File { .. } => PIGMENT_IMAGE,
            FlowType::Native { .. } | FlowType::Animation {} | FlowType::Simulation {} => {
                PIGMENT_NATIVE
            }
            FlowType::Vec3 { .. } | FlowType::Chart {} => PIGMENT_VEC3,
            FlowType::List { .. } => PIGMENT_LIST,
            FlowType::Object { .. } => PIGMENT_OBJECT,
            FlowType::Unknown => PIGMENT_UNKNOWN,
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

/// Rename a section in `flow.interface`.
pub fn rename_section(flow: &mut FlowDocument, section_id: &str, new_label: String) -> bool {
    let mut iface = normalize_interface(flow);
    let mut changed = false;
    for item in iface.inputs.iter_mut().chain(iface.outputs.iter_mut()) {
        if let InterfaceItem::Section { section } = item
            && section.id == section_id
        {
            section.label = if new_label.trim().is_empty() {
                "Group".to_owned()
            } else {
                new_label.clone()
            };
            changed = true;
        }
    }
    if changed {
        flow.interface = Some(iface);
    }
    changed
}

/// Toggle `bundle: "zip"` on an output section.
pub fn toggle_output_section_bundle(flow: &mut FlowDocument, section_id: &str) -> Option<bool> {
    let mut iface = normalize_interface(flow);
    let mut next_state = None;
    for item in &mut iface.outputs {
        if let InterfaceItem::Section { section } = item
            && section.id == section_id
        {
            let next = section.bundle.as_deref() != Some("zip");
            section.bundle = if next { Some("zip".to_owned()) } else { None };
            next_state = Some(next);
        }
    }
    if next_state.is_some() {
        flow.interface = Some(iface);
    }
    next_state
}

/// Reorder top-level items in `interface.inputs` or `interface.outputs` by delta (-1 up, +1 down).
pub fn reorder_interface_item(
    flow: &mut FlowDocument,
    kind: InterfaceKind,
    index: usize,
    delta: isize,
) -> bool {
    let mut iface = normalize_interface(flow);
    let list = match kind {
        InterfaceKind::Inputs => &mut iface.inputs,
        InterfaceKind::Outputs => &mut iface.outputs,
    };
    let new_idx = index as isize + delta;
    if index >= list.len() || new_idx < 0 || (new_idx as usize) >= list.len() {
        return false;
    }
    list.swap(index, new_idx as usize);
    flow.interface = Some(iface);
    true
}

/// Reorder member fields inside a section by delta (-1 up, +1 down).
pub fn reorder_section_member(
    flow: &mut FlowDocument,
    section_id: &str,
    member_index: usize,
    delta: isize,
) -> bool {
    let mut iface = normalize_interface(flow);
    let mut changed = false;
    for item in iface.inputs.iter_mut().chain(iface.outputs.iter_mut()) {
        if let InterfaceItem::Section { section } = item
            && section.id == section_id
        {
            let new_idx = member_index as isize + delta;
            if member_index < section.items.len()
                && new_idx >= 0
                && (new_idx as usize) < section.items.len()
            {
                section.items.swap(member_index, new_idx as usize);
                changed = true;
            }
        }
    }
    if changed {
        flow.interface = Some(iface);
    }
    changed
}

/// Templates supported by the Add-Node palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeTemplate {
    // 3D Shapes & SDF
    ShapeSphere,
    ShapeBox,
    ShapeCylinder,
    ShapeTorus,
    FieldTransform,
    FieldBoolean,
    FieldShell,
    FieldDisplace,
    FieldVoxelize,
    // Materials & Paint
    MatSolid,
    MatWeighted,
    MatGradient,
    // Terrain & Grids
    GridNoise,
    GridLandform,
    GridErode,
    GridFilter,
    GridCombine,
    GridToTerrain,
    // Builds & Math
    BuildPaste,
    BuildTransform,
    BuildReplace,
    MathOp,
    // Inputs
    InputNumber,
    InputString,
    InputBoolean,
    InputEnum,
    InputSet,
    InputVec3,
    InputBlock,
    InputPalette,
    InputFile,
    // Logic & Code
    Code,
    Constant,
    Branch,
    Switch,
    Repeat,
    // Data
    Bundle,
    Unbundle,
    // Outputs
    Output,
    Preview,
    Export,
}

/// Category grouping for the searchable Add-Node palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeCategory {
    Shapes,
    Materials,
    Terrain,
    Builds,
    Inputs,
    Compute,
    Data,
    Outputs,
}

impl NodeCategory {
    pub const ALL: &'static [NodeCategory] = &[
        NodeCategory::Shapes,
        NodeCategory::Materials,
        NodeCategory::Terrain,
        NodeCategory::Builds,
        NodeCategory::Inputs,
        NodeCategory::Compute,
        NodeCategory::Data,
        NodeCategory::Outputs,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NodeCategory::Shapes => "3D Shapes & SDF",
            NodeCategory::Materials => "Materials & Paint",
            NodeCategory::Terrain => "Terrain & Grids",
            NodeCategory::Builds => "Builds & Math",
            NodeCategory::Inputs => "Inputs",
            NodeCategory::Compute => "Code & Logic",
            NodeCategory::Data => "Data & Objects",
            NodeCategory::Outputs => "Outputs & Media",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            NodeCategory::Shapes => "Shapes",
            NodeCategory::Materials => "Materials",
            NodeCategory::Terrain => "Terrain",
            NodeCategory::Builds => "Builds",
            NodeCategory::Inputs => "Inputs",
            NodeCategory::Compute => "Logic",
            NodeCategory::Data => "Data",
            NodeCategory::Outputs => "Outputs",
        }
    }
}

/// Rich catalog metadata for each template in the Add-Node palette.
#[derive(Clone, Copy, Debug)]
pub struct NodeTemplateMeta {
    pub template: NodeTemplate,
    pub label: &'static str,
    pub category: NodeCategory,
    pub description: &'static str,
    pub accent_rgba: u32,
}

impl NodeTemplate {
    pub const CATALOG: &'static [NodeTemplateMeta] = &[
        // 3D Shapes & SDF
        NodeTemplateMeta {
            template: NodeTemplate::ShapeSphere,
            label: "Sphere",
            category: NodeCategory::Shapes,
            description: "3D sphere SDF primitive",
            accent_rgba: PIGMENT_NATIVE,
        },
        NodeTemplateMeta {
            template: NodeTemplate::ShapeBox,
            label: "Box",
            category: NodeCategory::Shapes,
            description: "3D box or rounded cuboid SDF",
            accent_rgba: PIGMENT_NATIVE,
        },
        NodeTemplateMeta {
            template: NodeTemplate::ShapeCylinder,
            label: "Cylinder",
            category: NodeCategory::Shapes,
            description: "Vertical 3D cylinder / pillar SDF",
            accent_rgba: PIGMENT_NATIVE,
        },
        NodeTemplateMeta {
            template: NodeTemplate::ShapeTorus,
            label: "Torus (Ring)",
            category: NodeCategory::Shapes,
            description: "3D donut / archway ring SDF",
            accent_rgba: PIGMENT_NATIVE,
        },
        NodeTemplateMeta {
            template: NodeTemplate::FieldTransform,
            label: "Transform Shape",
            category: NodeCategory::Shapes,
            description: "Move, rotate, or scale any 3D shape",
            accent_rgba: PIGMENT_VEC3,
        },
        NodeTemplateMeta {
            template: NodeTemplate::FieldBoolean,
            label: "Boolean Combine",
            category: NodeCategory::Shapes,
            description: "Union, smooth blend, subtract, or intersect two shapes",
            accent_rgba: PIGMENT_NATIVE,
        },
        NodeTemplateMeta {
            template: NodeTemplate::FieldShell,
            label: "Hollow / Shell",
            category: NodeCategory::Shapes,
            description: "Hollow out a shape with configurable wall thickness",
            accent_rgba: PIGMENT_NATIVE,
        },
        NodeTemplateMeta {
            template: NodeTemplate::FieldDisplace,
            label: "Noise Displace",
            category: NodeCategory::Shapes,
            description: "Carve organic rock/cloud turbulence into a shape",
            accent_rgba: PIGMENT_NATIVE,
        },
        NodeTemplateMeta {
            template: NodeTemplate::FieldVoxelize,
            label: "Voxelize Shape",
            category: NodeCategory::Shapes,
            description: "Convert a 3D Field into a Minecraft Schematic",
            accent_rgba: PIGMENT_SCHEMATIC,
        },
        // Materials & Paint
        NodeTemplateMeta {
            template: NodeTemplate::MatSolid,
            label: "Solid Material",
            category: NodeCategory::Materials,
            description: "Single Minecraft block fill material",
            accent_rgba: PIGMENT_BLOCK,
        },
        NodeTemplateMeta {
            template: NodeTemplate::MatWeighted,
            label: "Block Mix",
            category: NodeCategory::Materials,
            description: "Textured weighted blend of up to 3 blocks",
            accent_rgba: PIGMENT_BLOCK,
        },
        NodeTemplateMeta {
            template: NodeTemplate::MatGradient,
            label: "Color Gradient",
            category: NodeCategory::Materials,
            description: "Perceptual Oklab color gradient across X, Y, or Z",
            accent_rgba: PIGMENT_IMAGE,
        },
        // Terrain & Grids
        NodeTemplateMeta {
            template: NodeTemplate::GridNoise,
            label: "Perlin Noise Grid",
            category: NodeCategory::Terrain,
            description: "Generate a 2D procedural elevation or moisture grid",
            accent_rgba: PIGMENT_GRID,
        },
        NodeTemplateMeta {
            template: NodeTemplate::GridLandform,
            label: "Shape Landform",
            category: NodeCategory::Terrain,
            description: "Sculpt island, alpine, volcano, or canyon silhouettes",
            accent_rgba: PIGMENT_GRID,
        },
        NodeTemplateMeta {
            template: NodeTemplate::GridErode,
            label: "Thermal Erosion",
            category: NodeCategory::Terrain,
            description: "Weather slopes and carve realistic ridges",
            accent_rgba: PIGMENT_GRID,
        },
        NodeTemplateMeta {
            template: NodeTemplate::GridFilter,
            label: "Terrace & Smooth",
            category: NodeCategory::Terrain,
            description: "Apply stepped plateaus and Gaussian smoothing",
            accent_rgba: PIGMENT_GRID,
        },
        NodeTemplateMeta {
            template: NodeTemplate::GridCombine,
            label: "Combine Grids",
            category: NodeCategory::Terrain,
            description: "Blend, add, subtract, multiply, min, or max two grids",
            accent_rgba: PIGMENT_GRID,
        },
        NodeTemplateMeta {
            template: NodeTemplate::GridToTerrain,
            label: "Terrain to Schematic",
            category: NodeCategory::Terrain,
            description: "Extrude elevation & moisture grids into 3D biomes + map",
            accent_rgba: PIGMENT_SCHEMATIC,
        },
        // Builds & Math
        NodeTemplateMeta {
            template: NodeTemplate::BuildPaste,
            label: "Combine Builds",
            category: NodeCategory::Builds,
            description: "Paste one schematic onto another at an X/Y/Z offset",
            accent_rgba: PIGMENT_SCHEMATIC,
        },
        NodeTemplateMeta {
            template: NodeTemplate::BuildTransform,
            label: "Rotate / Flip Build",
            category: NodeCategory::Builds,
            description: "Rotate around Y or mirror a schematic along X / Z",
            accent_rgba: PIGMENT_SCHEMATIC,
        },
        NodeTemplateMeta {
            template: NodeTemplate::BuildReplace,
            label: "Replace Block",
            category: NodeCategory::Builds,
            description: "Swap one Minecraft block for another in a schematic",
            accent_rgba: PIGMENT_BLOCK,
        },
        NodeTemplateMeta {
            template: NodeTemplate::MathOp,
            label: "Math",
            category: NodeCategory::Builds,
            description: "Add, subtract, multiply, divide, min, or max two numbers",
            accent_rgba: PIGMENT_NUMBER,
        },
        // Inputs
        NodeTemplateMeta {
            template: NodeTemplate::InputNumber,
            label: "Number Slider",
            category: NodeCategory::Inputs,
            description: "Numeric input with min, max, step & slider",
            accent_rgba: PIGMENT_NUMBER,
        },
        NodeTemplateMeta {
            template: NodeTemplate::InputBoolean,
            label: "Toggle",
            category: NodeCategory::Inputs,
            description: "Boolean on/off switch",
            accent_rgba: PIGMENT_BOOLEAN,
        },
        NodeTemplateMeta {
            template: NodeTemplate::InputString,
            label: "Text",
            category: NodeCategory::Inputs,
            description: "Single or multiline text field",
            accent_rgba: PIGMENT_STRING,
        },
        NodeTemplateMeta {
            template: NodeTemplate::InputBlock,
            label: "Minecraft Block",
            category: NodeCategory::Inputs,
            description: "Searchable Minecraft block picker",
            accent_rgba: PIGMENT_BLOCK,
        },
        NodeTemplateMeta {
            template: NodeTemplate::InputPalette,
            label: "Block Palette",
            category: NodeCategory::Inputs,
            description: "Block preset with color swatches",
            accent_rgba: PIGMENT_BLOCK,
        },
        NodeTemplateMeta {
            template: NodeTemplate::InputEnum,
            label: "Dropdown (Enum)",
            category: NodeCategory::Inputs,
            description: "Single-choice list of options",
            accent_rgba: PIGMENT_ENUM,
        },
        NodeTemplateMeta {
            template: NodeTemplate::InputSet,
            label: "Multi-Select (Set)",
            category: NodeCategory::Inputs,
            description: "Toggleable option chips",
            accent_rgba: PIGMENT_ENUM,
        },
        NodeTemplateMeta {
            template: NodeTemplate::InputVec3,
            label: "Vector 3 (X/Y/Z)",
            category: NodeCategory::Inputs,
            description: "3D coordinate triple [x, y, z]",
            accent_rgba: PIGMENT_VEC3,
        },
        NodeTemplateMeta {
            template: NodeTemplate::InputFile,
            label: "File / Schematic",
            category: NodeCategory::Inputs,
            description: "Upload .schem, .litematic, or image",
            accent_rgba: PIGMENT_IMAGE,
        },
        // Code & Logic
        NodeTemplateMeta {
            template: NodeTemplate::Code,
            label: "Code Script",
            category: NodeCategory::Compute,
            description: "Custom TypeScript / Psychoscript compute node",
            accent_rgba: PIGMENT_SCHEMATIC,
        },
        NodeTemplateMeta {
            template: NodeTemplate::Constant,
            label: "Constant",
            category: NodeCategory::Compute,
            description: "Fixed number, string, or JSON value",
            accent_rgba: PIGMENT_ENUM,
        },
        NodeTemplateMeta {
            template: NodeTemplate::Branch,
            label: "Branch (If / Else)",
            category: NodeCategory::Compute,
            description: "Conditional execution gate",
            accent_rgba: PIGMENT_BOOLEAN,
        },
        NodeTemplateMeta {
            template: NodeTemplate::Switch,
            label: "Switch",
            category: NodeCategory::Compute,
            description: "Select between true/false inputs",
            accent_rgba: PIGMENT_BOOLEAN,
        },
        NodeTemplateMeta {
            template: NodeTemplate::Repeat,
            label: "Repeat",
            category: NodeCategory::Compute,
            description: "Run an iterative loop N times",
            accent_rgba: PIGMENT_BLOCK,
        },
        // Data & Objects
        NodeTemplateMeta {
            template: NodeTemplate::Bundle,
            label: "Bundle Object",
            category: NodeCategory::Data,
            description: "Pack named inputs into one object",
            accent_rgba: PIGMENT_OBJECT,
        },
        NodeTemplateMeta {
            template: NodeTemplate::Unbundle,
            label: "Unbundle Object",
            category: NodeCategory::Data,
            description: "Extract named fields from an object",
            accent_rgba: PIGMENT_OBJECT,
        },
        // Outputs & Media
        NodeTemplateMeta {
            template: NodeTemplate::Output,
            label: "Output",
            category: NodeCategory::Outputs,
            description: "Expose final schematic, image, or data",
            accent_rgba: PIGMENT_STRING,
        },
        NodeTemplateMeta {
            template: NodeTemplate::Preview,
            label: "Preview Viewer",
            category: NodeCategory::Outputs,
            description: "Inspect intermediate results inline",
            accent_rgba: PIGMENT_VEC3,
        },
        NodeTemplateMeta {
            template: NodeTemplate::Export,
            label: "Export (.schem)",
            category: NodeCategory::Outputs,
            description: "Serialize schematic to downloadable file",
            accent_rgba: PIGMENT_IMAGE,
        },
    ];
}

/// Selectable port type tags for Code / Output / Preview / Constant nodes.
pub const PORT_TYPE_OPTIONS: &[(&str, &str)] = &[
    ("number", "number"),
    ("string", "string"),
    ("boolean", "bool"),
    ("block", "block"),
    ("palette", "palette"),
    ("schematic", "schematic"),
    ("field", "Field"),
    ("grid", "Grid"),
    ("image", "image"),
    ("vec3", "vec3"),
    ("object", "object"),
    ("list", "list"),
    ("file", "file"),
    ("unknown", "any"),
];

pub fn flow_type_from_port_tag(tag: &str) -> FlowType {
    match tag {
        "field" | "Field" => FlowType::Native {
            class_name: "Field".to_owned(),
        },
        "grid" | "Grid" => FlowType::Native {
            class_name: "Grid".to_owned(),
        },
        "list" => FlowType::List {
            of: Box::new(FlowType::Unknown),
            length: None,
            default: None,
        },
        other => FlowType::from_legacy_tag(other),
    }
}

pub fn port_tag_for_flow_type(ft: &FlowType) -> &'static str {
    match ft {
        FlowType::Number { .. } => "number",
        FlowType::String { .. } | FlowType::Username { .. } => "string",
        FlowType::Boolean { .. } => "boolean",
        FlowType::Block { .. } => "block",
        FlowType::Palette { .. } => "palette",
        FlowType::Schematic { .. } => "schematic",
        FlowType::Native { class_name } if class_name == "Field" => "field",
        FlowType::Native { class_name } if class_name == "Grid" => "grid",
        FlowType::Image { .. } => "image",
        FlowType::Vec3 { .. } => "vec3",
        FlowType::Object { .. } => "object",
        FlowType::List { .. } => "list",
        FlowType::File { .. } => "file",
        _ => "unknown",
    }
}

pub fn next_port_type_tag(current: &str) -> &'static str {
    let idx = PORT_TYPE_OPTIONS
        .iter()
        .position(|(tag, _)| *tag == current)
        .unwrap_or(PORT_TYPE_OPTIONS.len() - 1);
    PORT_TYPE_OPTIONS[(idx + 1) % PORT_TYPE_OPTIONS.len()].0
}

fn ensure_code_contract(node: &mut FlowNode) -> Option<&mut Map<String, Value>> {
    // Migrate legacy `data.io` to `data.contract` if needed so edits stay canonical Format-3.
    if node.data.get("contract").is_none() {
        let existing = extract_node_ports(node);
        let mut inputs_map = Map::new();
        for p in existing.inputs {
            if let Ok(val) = serde_json::to_value(&p.flow_type) {
                inputs_map.insert(p.id, val);
            }
        }
        let mut outputs_map = Map::new();
        for p in existing.outputs {
            if let Ok(val) = serde_json::to_value(&p.flow_type) {
                outputs_map.insert(p.id, val);
            }
        }
        if let Some(obj) = node.data.as_object_mut() {
            obj.insert(
                "contract".to_owned(),
                serde_json::json!({ "inputs": inputs_map, "outputs": outputs_map }),
            );
            obj.remove("io");
        }
    }
    node.data.get_mut("contract")?.as_object_mut()
}

/// Add or update an input or output port on a `code` node.
pub fn set_code_node_port(node: &mut FlowNode, is_output: bool, name: &str, flow_type: FlowType) {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = if is_output { "outputs" } else { "inputs" };
    let Ok(ft_val) = serde_json::to_value(&flow_type) else {
        return;
    };
    if let Some(contract) = ensure_code_contract(node) {
        let bucket = contract
            .entry(key.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(map) = bucket.as_object_mut() {
            map.insert(trimmed.to_owned(), ft_val);
        }
    }
}

/// Remove a port from a `code` node and prune any edges attached to that handle.
pub fn remove_code_node_port(doc: &mut FlowDocument, node_id: &str, is_output: bool, name: &str) {
    let key = if is_output { "outputs" } else { "inputs" };
    if let Some(node) = doc.find_node_mut(node_id)
        && let Some(contract) = ensure_code_contract(node)
        && let Some(map) = contract.get_mut(key).and_then(|v| v.as_object_mut())
    {
        map.remove(name);
    }
    doc.edges.retain(|e| {
        if is_output {
            !(e.source == node_id && e.source_handle.as_deref() == Some(name))
        } else {
            !(e.target == node_id && e.target_handle.as_deref() == Some(name))
        }
    });
}

/// Parse `input.<method>('name')` and `return { key, ... }` from a code node's source
/// and upsert any discovered input/output ports into its `contract`.
fn infer_flow_type_from_input_method(method: &str) -> FlowType {
    match method {
        "slider" | "number" | "integer" | "int" | "float" => FlowType::Number {
            min: None,
            max: None,
            step: None,
            integer: None,
            default: None,
            widget: None,
        },
        "toggle" | "boolean" | "bool" => FlowType::Boolean { default: None },
        "string" | "text" | "textarea" | "enum" | "select" | "color" => FlowType::String {
            default: None,
            multiline: None,
            required: None,
        },
        "block" => FlowType::Block {
            default: None,
            tag: None,
            block_kind: None,
        },
        "palette" => FlowType::Palette {
            default: None,
            presets: None,
        },
        "field" => FlowType::Native {
            class_name: "Field".to_owned(),
        },
        "grid" => FlowType::Native {
            class_name: "Grid".to_owned(),
        },
        "build" | "schematic" => FlowType::Schematic { default: None },
        "image" => FlowType::Image { default: None },
        "vec3" => FlowType::Vec3 { default: None },
        "object" => flow_type_from_port_tag("object"),
        "list" | "array" => FlowType::List {
            of: Box::new(FlowType::Unknown),
            length: None,
            default: None,
        },
        "file" => FlowType::File {
            accept: None,
            max_bytes: None,
            default: None,
        },
        _ => FlowType::Unknown,
    }
}

fn infer_expr_flow_type(
    expr: &str,
    var_types: &HashMap<String, FlowType>,
    fallback_name: &str,
) -> FlowType {
    let e = expr.trim().trim_end_matches(';').trim();
    if e.is_empty() {
        return FlowType::Unknown;
    }
    if let Some(ft) = var_types.get(e) {
        return ft.clone();
    }
    if let Some(rest) = e.strip_prefix("input.") {
        let method: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let ft = infer_flow_type_from_input_method(&method);
        if !matches!(ft, FlowType::Unknown) {
            return ft;
        }
    }
    if e.starts_with('{') && e.ends_with('}') {
        return flow_type_from_port_tag("object");
    }
    if e.starts_with('[') && e.ends_with(']') {
        return FlowType::List {
            of: Box::new(FlowType::Unknown),
            length: None,
            default: None,
        };
    }
    if (e.starts_with('\'') && e.ends_with('\''))
        || (e.starts_with('"') && e.ends_with('"'))
        || (e.starts_with('`') && e.ends_with('`'))
    {
        return FlowType::String {
            default: None,
            multiline: None,
            required: None,
        };
    }
    if e == "true" || e == "false" {
        return FlowType::Boolean { default: None };
    }
    if e.parse::<f64>().is_ok()
        || e.starts_with("Math.")
        || e.ends_with(".blockCount()")
        || e.ends_with(".length")
    {
        return FlowType::Number {
            min: None,
            max: None,
            step: None,
            integer: None,
            default: None,
            widget: None,
        };
    }
    if e.starts_with("Table.toCsv(") {
        return FlowType::String {
            default: None,
            multiline: None,
            required: None,
        };
    }
    if e.starts_with("Blocks.materials(") || e.ends_with(".counts(") {
        return FlowType::List {
            of: Box::new(FlowType::Unknown),
            length: None,
            default: None,
        };
    }
    if e.starts_with("Build.")
        || e.starts_with("Schematic.")
        || e.starts_with("new Schematic")
        || e.contains(".voxelize(")
        || e.contains(".toTerrain(")
        || e.contains(".toBiomes(")
        || e.contains("Blocks.pixelArt(")
        || e.contains("Blocks.statue(")
    {
        return FlowType::Schematic { default: None };
    }
    if e.starts_with("Field.")
        || e.contains(".smoothUnion(")
        || e.contains(".smoothSubtract(")
        || e.contains(".smoothIntersect(")
        || e.contains(".translate(")
        || e.contains(".rotate")
    {
        return FlowType::Native {
            class_name: "Field".to_owned(),
        };
    }
    if e.starts_with("Grid.")
        || e.contains(".normalize(")
        || e.contains(".erode(")
        || e.contains(".terrace(")
    {
        return FlowType::Native {
            class_name: "Grid".to_owned(),
        };
    }
    if e.starts_with("Image.") || e.contains(".toImage(") {
        return FlowType::Image { default: None };
    }
    if e.starts_with("new Vec3") || e.starts_with("Vec3.") {
        return FlowType::Vec3 { default: None };
    }

    match fallback_name {
        "schematic" | "build" | "island" | "statue" => FlowType::Schematic { default: None },
        "field" => FlowType::Native {
            class_name: "Field".to_owned(),
        },
        "grid" | "heightmap" => FlowType::Native {
            class_name: "Grid".to_owned(),
        },
        "image" => FlowType::Image { default: None },
        _ => FlowType::Unknown,
    }
}

fn infer_script_var_flow_types(src: &str) -> HashMap<String, FlowType> {
    let mut map = HashMap::new();
    for line in src.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("const ")
            .or_else(|| trimmed.strip_prefix("let "))
            .or_else(|| trimmed.strip_prefix("var "));
        let Some(rest) = rest else { continue };
        let Some((lhs, rhs)) = rest.split_once('=') else {
            continue;
        };
        let var_name = lhs
            .trim()
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        if !is_valid_field_name(&var_name) {
            continue;
        }
        let ft = infer_expr_flow_type(rhs, &map, "");
        if !matches!(ft, FlowType::Unknown) {
            map.insert(var_name, ft);
        }
    }
    map
}

/// Parse `input.<type>('name')` calls and `return { ... }` entries from a Code node's source,
/// adding any missing ports AND updating existing port types when the code infers a concrete
/// One `input.<method>(...)` declaration extracted from a script's source code.
#[derive(Clone, Debug, PartialEq)]
pub struct DeclaredScriptInput {
    pub name: String,
    pub label: Option<String>,
    pub description: Option<String>,
    pub field_type: FlowType,
    pub required: Option<bool>,
    pub is_file_node: bool,
}

/// Summary of reconciling a single-script flow's inputs against its code source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptInputsSyncResult {
    pub changed: bool,
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub removed: Vec<String>,
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn title_case_field_name(name: &str) -> String {
    name.split('_')
        .filter(|s| !s.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Split top-level comma-separated argument slices inside `args_src` (respecting nested brackets and strings).
fn split_top_level_args(args_src: &str) -> Vec<&str> {
    let bytes = args_src.as_bytes();
    let len = bytes.len();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = (depth - 1).max(0),
            b',' if depth == 0 => {
                parts.push(args_src[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = args_src[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn parse_js_string_literal(raw: &str) -> Option<String> {
    let t = raw.trim();
    let bytes = t.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let q = bytes[0];
    if !matches!(q, b'\'' | b'"') || bytes[bytes.len() - 1] != q {
        return None;
    }
    let mut out = String::with_capacity(bytes.len() - 2);
    let inner = &t[1..t.len() - 1];
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => break,
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

fn parse_js_number_literal(raw: &str) -> Option<f64> {
    raw.trim().replace('_', "").parse::<f64>().ok()
}

fn parse_js_bool_literal(raw: &str) -> Option<bool> {
    match raw.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn parse_js_string_array(raw: &str) -> Option<Vec<String>> {
    let t = raw.trim();
    let inner = t.strip_prefix('[')?.strip_suffix(']')?;
    let mut out = Vec::new();
    for item in split_top_level_args(inner) {
        if let Some(s) = parse_js_string_literal(item) {
            out.push(s);
        }
    }
    Some(out)
}

fn parse_js_value_array(raw: &str) -> Option<Vec<Value>> {
    let t = raw.trim();
    let inner = t.strip_prefix('[')?.strip_suffix(']')?;
    let mut out = Vec::new();
    for item in split_top_level_args(inner) {
        if let Some(s) = parse_js_string_literal(item) {
            out.push(Value::String(s));
        } else if let Some(b) = parse_js_bool_literal(item) {
            out.push(Value::Bool(b));
        } else if let Some(n) = parse_js_number_literal(item) {
            if (n - n.round()).abs() < 1e-9 {
                out.push(Value::from(n.round() as i64));
            } else if let Some(num) = serde_json::Number::from_f64(n) {
                out.push(Value::Number(num));
            }
        }
    }
    Some(out)
}

/// Parse top-level `key: value` entries of a JS object literal `{ ... }` into raw value slices.
fn parse_js_object_props(raw: &str) -> HashMap<String, &str> {
    let mut props = HashMap::new();
    let t = raw.trim();
    let Some(inner) = t.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return props;
    };
    for entry in split_top_level_args(inner) {
        let bytes = entry.as_bytes();
        let mut quote: Option<u8> = None;
        let mut colon_idx = None;
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
            } else if matches!(b, b'\'' | b'"') {
                quote = Some(b);
            } else if b == b':' {
                colon_idx = Some(i);
                break;
            }
            i += 1;
        }
        if let Some(ci) = colon_idx {
            let k_raw = entry[..ci].trim();
            let k = parse_js_string_literal(k_raw).unwrap_or_else(|| k_raw.to_owned());
            let v_raw = entry[ci + 1..].trim();
            if !k.is_empty() && !v_raw.is_empty() {
                props.insert(k, v_raw);
            }
        }
    }
    props
}

fn normalize_mc_block_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains(':') {
        trimmed.to_owned()
    } else {
        format!("minecraft:{trimmed}")
    }
}

fn build_declared_input(method: &str, name: String, args: &[&str]) -> DeclaredScriptInput {
    let arg1 = args.get(1).copied().unwrap_or("");
    let arg2 = args.get(2).copied().unwrap_or("");
    let opts = if arg1.trim_start().starts_with('{') {
        parse_js_object_props(arg1)
    } else if arg2.trim_start().starts_with('{') {
        parse_js_object_props(arg2)
    } else {
        HashMap::new()
    };

    let label = opts.get("label").and_then(|v| parse_js_string_literal(v));
    let description = opts
        .get("description")
        .and_then(|v| parse_js_string_literal(v));
    let required = opts
        .get("required")
        .and_then(|v| parse_js_bool_literal(v));

    let is_whole = |v: f64| (v - v.round()).abs() < 1e-6;

    let (field_type, is_file_node) = match method {
        "slider" | "number" | "int" | "float" => {
            let min = opts.get("min").and_then(|v| parse_js_number_literal(v));
            let max = opts.get("max").and_then(|v| parse_js_number_literal(v));
            let step = opts
                .get("step")
                .and_then(|v| parse_js_number_literal(v))
                .or_else(|| if method == "float" { Some(0.1) } else { Some(1.0) });
            let default = opts
                .get("default")
                .and_then(|v| parse_js_number_literal(v))
                .or_else(|| parse_js_number_literal(arg1))
                .or(min)
                .or_else(|| if method == "slider" { Some(10.0) } else { Some(0.0) });
            let integer = opts
                .get("integer")
                .and_then(|v| parse_js_bool_literal(v))
                .or_else(|| match method {
                    "int" => Some(true),
                    "float" => Some(false),
                    _ => {
                        let s_int = step.is_none_or(is_whole);
                        let d_int = default.is_none_or(is_whole);
                        let lo_int = min.is_none_or(is_whole);
                        let hi_int = max.is_none_or(is_whole);
                        Some(s_int && d_int && lo_int && hi_int)
                    }
                });
            let widget = opts
                .get("widget")
                .and_then(|v| parse_js_string_literal(v))
                .or_else(|| {
                    if method == "slider" || (min.is_some() && max.is_some()) {
                        Some("slider".to_owned())
                    } else {
                        None
                    }
                });
            (
                FlowType::Number {
                    min,
                    max,
                    step,
                    integer,
                    default,
                    widget,
                },
                false,
            )
        }
        "toggle" | "bool" | "boolean" => {
            let default = opts
                .get("default")
                .and_then(|v| parse_js_bool_literal(v))
                .or_else(|| parse_js_bool_literal(arg1))
                .or(Some(false));
            (FlowType::Boolean { default }, false)
        }
        "text" | "string" => {
            let default = opts
                .get("default")
                .and_then(|v| parse_js_string_literal(v))
                .or_else(|| parse_js_string_literal(arg1));
            let multiline = opts
                .get("multiline")
                .and_then(|v| parse_js_bool_literal(v));
            let required = opts
                .get("required")
                .and_then(|v| parse_js_bool_literal(v));
            (
                FlowType::String {
                    default,
                    multiline,
                    required,
                },
                false,
            )
        }
        "username" => {
            let default = opts
                .get("default")
                .and_then(|v| parse_js_string_literal(v))
                .or_else(|| parse_js_string_literal(arg1));
            (FlowType::Username { default }, false)
        }
        "choice" | "select" => {
            let options = opts
                .get("options")
                .and_then(|v| parse_js_value_array(v))
                .or_else(|| parse_js_value_array(arg1))
                .unwrap_or_default();
            let default = opts
                .get("default")
                .and_then(|v| {
                    parse_js_string_literal(v)
                        .map(Value::String)
                        .or_else(|| parse_js_bool_literal(v).map(Value::Bool))
                        .or_else(|| parse_js_number_literal(v).map(Value::from))
                })
                .or_else(|| {
                    parse_js_string_literal(arg2)
                        .map(Value::String)
                        .or_else(|| parse_js_bool_literal(arg2).map(Value::Bool))
                        .or_else(|| parse_js_number_literal(arg2).map(Value::from))
                })
                .or_else(|| options.first().cloned());
            (
                FlowType::Enum {
                    options,
                    labels: None,
                    default,
                },
                false,
            )
        }
        "set" => {
            let options = opts
                .get("options")
                .and_then(|v| parse_js_string_array(v))
                .or_else(|| parse_js_string_array(arg1))
                .unwrap_or_default();
            let default = opts
                .get("default")
                .and_then(|v| parse_js_string_array(v))
                .or_else(|| parse_js_string_array(arg2));
            (
                FlowType::Set {
                    options,
                    labels: None,
                    default,
                },
                false,
            )
        }
        "block" => {
            let default = opts
                .get("default")
                .and_then(|v| parse_js_string_literal(v))
                .or_else(|| parse_js_string_literal(arg1))
                .map(|s| normalize_mc_block_id(&s))
                .or_else(|| Some("minecraft:stone".to_owned()));
            let tag = opts.get("tag").and_then(|v| parse_js_string_literal(v));
            let block_kind = opts
                .get("blockKind")
                .or_else(|| opts.get("block_kind"))
                .and_then(|v| parse_js_string_literal(v));
            (
                FlowType::Block {
                    default,
                    tag,
                    block_kind,
                },
                false,
            )
        }
        "palette" => {
            let preset = opts
                .get("preset")
                .and_then(|v| parse_js_string_literal(v))
                .or_else(|| parse_js_string_literal(arg1))
                .unwrap_or_else(|| "solid".to_owned());
            let presets = opts
                .get("presets")
                .and_then(|v| parse_js_string_array(v));
            (
                FlowType::Palette {
                    default: Some(serde_json::json!({
                        "preset": preset,
                        "include": [],
                        "exclude": [],
                        "replace": {}
                    })),
                    presets,
                },
                false,
            )
        }
        "vec3" => {
            let default = opts
                .get("default")
                .or_else(|| (!arg1.is_empty()).then_some(&arg1))
                .and_then(|raw| {
                    let inner = raw.trim().strip_prefix('[')?.strip_suffix(']')?;
                    let nums: Vec<f64> = split_top_level_args(inner)
                        .into_iter()
                        .filter_map(parse_js_number_literal)
                        .collect();
                    (nums.len() == 3).then_some([nums[0], nums[1], nums[2]])
                })
                .or(Some([0.0, 0.0, 0.0]));
            (FlowType::Vec3 { default }, false)
        }
        "schematic" | "build" => (FlowType::Schematic { default: None }, true),
        "image" => (FlowType::Image { default: None }, true),
        "file" => {
            let accept = opts.get("accept").and_then(|v| {
                parse_js_string_array(v).or_else(|| {
                    parse_js_string_literal(v)
                        .map(|s| s.split(',').map(|p| p.trim().to_owned()).collect())
                })
            });
            (
                FlowType::File {
                    accept,
                    max_bytes: None,
                    default: None,
                },
                true,
            )
        }
        other => (infer_flow_type_from_input_method(other), false),
    };

    DeclaredScriptInput {
        name,
        label,
        description,
        field_type,
        required,
        is_file_node,
    }
}

/// Extract all `input.<method>('name', ...)` declarations from `src` in source order, skipping
/// line/block comments and string/template literals.
pub fn parse_script_input_declarations(src: &str) -> Vec<DeclaredScriptInput> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out: Vec<DeclaredScriptInput> = Vec::new();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        if matches!(b, b'\'' | b'"' | b'`') {
            quote = Some(b);
            i += 1;
            continue;
        }

        if src[i..].starts_with("input.")
            && (i == 0 || (!is_ident_byte(bytes[i - 1]) && bytes[i - 1] != b'.'))
        {
            let m_start = i + 6;
            let mut m_end = m_start;
            while m_end < len && (bytes[m_end].is_ascii_alphanumeric() || bytes[m_end] == b'_') {
                m_end += 1;
            }
            let method = &src[m_start..m_end];
            let mut p = m_end;
            while p < len && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if !method.is_empty() && p < len && bytes[p] == b'(' {
                // Find balanced closing `)`
                let args_start = p + 1;
                let mut depth = 1i32;
                let mut inner_q: Option<u8> = None;
                let mut k = args_start;
                while k < len && depth > 0 {
                    let cb = bytes[k];
                    if let Some(q) = inner_q {
                        if cb == b'\\' && k + 1 < len {
                            k += 2;
                            continue;
                        }
                        if cb == q {
                            inner_q = None;
                        }
                        k += 1;
                        continue;
                    }
                    match cb {
                        b'\'' | b'"' | b'`' => inner_q = Some(cb),
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    k += 1;
                }
                if depth == 0 {
                    let args_str = &src[args_start..k - 1];
                    let args = split_top_level_args(args_str);
                    if let Some(first) = args.first()
                        && let Some(name) = parse_js_string_literal(first)
                        && is_valid_field_name(&name)
                        && !out.iter().any(|d| d.name == name)
                    {
                        out.push(build_declared_input(method, name, &args));
                    }
                    i = k;
                    continue;
                }
            }
        }
        i += 1;
    }

    out
}

/// Extract legacy `inputs.<name>` identifier references (skipping comments and strings) so
/// classic `function generate(inputs)` single-script flows keep their existing input nodes.
fn collect_legacy_inputs_refs(src: &str) -> HashSet<String> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut refs = HashSet::new();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        if matches!(b, b'\'' | b'"' | b'`') {
            quote = Some(b);
            i += 1;
            continue;
        }
        if src[i..].starts_with("inputs.")
            && (i == 0 || (!is_ident_byte(bytes[i - 1]) && bytes[i - 1] != b'.'))
        {
            let start = i + 7;
            let mut end = start;
            while end < len && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let name = &src[start..end];
            if is_valid_field_name(name) {
                refs.insert(name.to_owned());
            }
            i = end;
            continue;
        }
        i += 1;
    }
    refs
}

fn retain_compatible_value(val: &Value, new_type: &FlowType) -> Option<Value> {
    if val.is_null() {
        return None;
    }
    match new_type {
        FlowType::Number {
            min,
            max,
            integer,
            ..
        } => {
            let mut n = val.as_f64()?;
            if let Some(lo) = min {
                n = n.max(*lo);
            }
            if let Some(hi) = max {
                n = n.min(*hi);
            }
            if *integer == Some(true) {
                Some(Value::from(n.round() as i64))
            } else {
                serde_json::Number::from_f64(n).map(Value::Number)
            }
        }
        FlowType::Boolean { .. } => val.as_bool().map(Value::Bool),
        FlowType::String { .. } | FlowType::Username { .. } | FlowType::Block { .. } => {
            val.as_str().map(|s| Value::String(s.to_owned()))
        }
        FlowType::Enum { options, .. } => {
            if options.is_empty() || options.iter().any(|o| o == val) {
                Some(val.clone())
            } else {
                None
            }
        }
        FlowType::Set { options, .. } => {
            let arr = val.as_array()?;
            let kept: Vec<Value> = arr
                .iter()
                .filter(|v| {
                    v.as_str()
                        .is_some_and(|s| options.is_empty() || options.iter().any(|o| o == s))
                })
                .cloned()
                .collect();
            Some(Value::Array(kept))
        }
        FlowType::Vec3 { .. } => val.as_array().filter(|a| a.len() == 3).map(|_| val.clone()),
        FlowType::Palette { .. } => {
            if val.is_object() || val.is_string() {
                Some(val.clone())
            } else {
                None
            }
        }
        FlowType::File { .. } | FlowType::Schematic { .. } | FlowType::Image { .. } => {
            Some(val.clone())
        }
        _ => Some(val.clone()),
    }
}

/// Synchronize a single-script [`FlowDocument`]'s input nodes, wires, contract ports, and
/// `interface` directly from `code_node_id`'s `input.<kind>(...)` declarations.
///
/// - For single-script flows (`!is_multi_node_flow(doc)`), the code's `input.*(...)` calls are
///   authoritative: adding, renaming, removing, or changing the kind of an input updates the
///   flow's `input`/`file_input` nodes, edges, `contract.inputs`, and `interface` in place.
/// - User-set working values (`data.value` / `data.inputFilePath`) are preserved for inputs whose
///   name and kind survive; values for removed or kind-changed inputs are cleared.
/// - For multi-node flows, only updates `code_node_id`'s own `contract` ports additively/by-kind
///   without removing upstream-wired graph nodes.
pub fn sync_script_inputs_from_source(
    doc: &mut FlowDocument,
    code_node_id: &str,
) -> ScriptInputsSyncResult {
    let Some(code_node_snap) = doc.find_node(code_node_id).cloned() else {
        return ScriptInputsSyncResult::default();
    };
    if code_node_snap.node_type != "code" {
        return ScriptInputsSyncResult::default();
    }
    let Some(src) = code_node_snap.code().map(str::to_owned) else {
        return ScriptInputsSyncResult::default();
    };

    if crate::node_focus::is_multi_node_flow(doc) {
        let mut res = ScriptInputsSyncResult::default();
        if let Some(n) = doc.find_node_mut(code_node_id) {
            let (si, so) = sync_code_node_ports_from_source(n);
            res.changed = si > 0 || so > 0;
        }
        return res;
    }

    let before_json = serde_json::to_string(&(&doc.nodes, &doc.edges, &doc.interface)).ok();
    let declared = parse_script_input_declarations(&src);
    let legacy_refs = collect_legacy_inputs_refs(&src);

    // Index existing non-constant field nodes by field name.
    let mut existing_by_name: HashMap<String, FlowNode> = HashMap::new();
    let mut existing_order: Vec<String> = Vec::new();
    for node in &doc.nodes {
        if node.is_field_node()
            && let Some(f) = node.field()
            && !existing_by_name.contains_key(&f.name)
        {
            existing_order.push(f.name.clone());
            existing_by_name.insert(f.name, node.clone());
        }
    }

    let mut result = ScriptInputsSyncResult::default();
    let mut desired_nodes: Vec<FlowNode> = Vec::new();
    let mut desired_contract: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut active_names: HashSet<String> = HashSet::new();

    let code_pos = code_node_snap.position;
    let mut next_new_idx = 0usize;

    // 1. Reconcile every explicit `input.<kind>(...)` declaration in source order.
    for decl in &declared {
        active_names.insert(decl.name.clone());
        let expected_node_type = if decl.is_file_node {
            "file_input"
        } else {
            "input"
        };

        let node = if let Some(mut prev_node) = existing_by_name.remove(&decl.name) {
            let prev_field = prev_node.field();
            let prev_tag = prev_field
                .as_ref()
                .map(|f| port_tag_for_flow_type(&f.field_type))
                .unwrap_or("unknown");
            let new_tag = port_tag_for_flow_type(&decl.field_type);
            let same_kind = prev_tag == new_tag;

            let label = decl.label.clone().or_else(|| {
                if same_kind {
                    prev_field.as_ref().and_then(|f| f.label.clone())
                } else {
                    Some(title_case_field_name(&decl.name))
                }
            });
            let description = decl.description.clone().or_else(|| {
                if same_kind {
                    prev_field.as_ref().and_then(|f| f.description.clone())
                } else {
                    None
                }
            });

            let new_field = FlowField {
                name: decl.name.clone(),
                label,
                description,
                field_type: decl.field_type.clone(),
                required: decl
                    .required
                    .or_else(|| prev_field.as_ref().and_then(|f| f.required))
                    .or(Some(true)),
                advanced: prev_field.as_ref().and_then(|f| f.advanced),
                width: prev_field.as_ref().and_then(|f| f.width.clone()),
                widget: prev_field.as_ref().and_then(|f| f.widget.clone()),
                when: prev_field.as_ref().and_then(|f| f.when.clone()),
            };

            let prev_fv = prev_field.as_ref().and_then(|f| serde_json::to_value(f).ok());
            let new_fv = serde_json::to_value(&new_field).ok();
            let field_changed = prev_fv != new_fv
                || prev_node.node_type != expected_node_type;
            prev_node.node_type = expected_node_type.to_owned();

            if let Some(obj) = prev_node.data.as_object_mut() {
                if let Ok(fv) = serde_json::to_value(&new_field) {
                    obj.insert("field".to_owned(), fv);
                }
                if !same_kind {
                    // Drop incompatible working values / file attachments from previous kind.
                    obj.remove("value");
                    obj.remove("inputFilePath");
                    obj.remove("file");
                } else if let Some(prev_val) = obj.get("value").cloned() {
                    match retain_compatible_value(&prev_val, &decl.field_type) {
                        Some(kept) => {
                            obj.insert("value".to_owned(), kept);
                        }
                        None => {
                            obj.remove("value");
                        }
                    }
                }
            }
            if field_changed {
                result.updated.push(decl.name.clone());
            }
            prev_node
        } else {
            // Fresh input node positioned cleanly to the left of the code node.
            let taken_ids: HashSet<String> = doc
                .nodes
                .iter()
                .filter(|n| !n.is_field_node())
                .map(|n| n.id.clone())
                .chain(desired_nodes.iter().map(|n| n.id.clone()))
                .collect();
            let mut id = decl.name.clone();
            if taken_ids.contains(&id) {
                let mut n = 2usize;
                loop {
                    let cand = format!("{}_{n}", decl.name);
                    if !taken_ids.contains(&cand) {
                        id = cand;
                        break;
                    }
                    n += 1;
                }
            }
            let pos = FlowPosition {
                x: (code_pos.x - 320.0).max(20.0),
                y: code_pos.y + (next_new_idx as f64) * 130.0,
            };
            next_new_idx += 1;
            let field = FlowField {
                name: decl.name.clone(),
                label: decl
                    .label
                    .clone()
                    .or_else(|| Some(title_case_field_name(&decl.name))),
                description: decl.description.clone(),
                field_type: decl.field_type.clone(),
                required: decl.required.or(Some(true)),
                advanced: None,
                width: None,
                widget: None,
                when: None,
            };
            result.added.push(decl.name.clone());
            FlowNode {
                id,
                node_type: expected_node_type.to_owned(),
                position: pos,
                data: serde_json::json!({ "field": field }),
                extra: Default::default(),
            }
        };

        if let Ok(port_val) = serde_json::to_value(&decl.field_type) {
            desired_contract.insert(decl.name.clone(), port_val);
        }
        desired_nodes.push(node);
    }

    // 2. Preserve legacy `inputs.<name>` field nodes when the script references them directly.
    for prev_name in existing_order {
        if active_names.contains(&prev_name) {
            continue;
        }
        if legacy_refs.contains(&prev_name)
            && let Some(prev_node) = existing_by_name.remove(&prev_name)
        {
            if let Some(f) = prev_node.field()
                && let Ok(port_val) = serde_json::to_value(&f.field_type)
            {
                desired_contract.insert(prev_name.clone(), port_val);
            }
            active_names.insert(prev_name);
            desired_nodes.push(prev_node);
        }
    }

    // 3. Any remaining old field nodes are no longer declared in code -> remove them.
    let mut removed_node_ids: HashSet<String> = HashSet::new();
    for (name, old_node) in existing_by_name {
        result.removed.push(name);
        removed_node_ids.insert(old_node.id);
    }

    // Rebuild `doc.nodes`: desired field nodes followed by all non-field nodes (preserving order).
    let non_field_nodes: Vec<FlowNode> = doc
        .nodes
        .drain(..)
        .filter(|n| !n.is_field_node())
        .collect();
    doc.nodes = desired_nodes;
    doc.nodes.extend(non_field_nodes);

    // Update the code node's `data.contract.inputs` to match the exact active set of inputs.
    if let Some(cnode) = doc.find_node_mut(code_node_id) {
        if let Some(obj) = cnode.data.as_object_mut() {
            let contract = obj
                .entry("contract".to_owned())
                .or_insert_with(|| serde_json::json!({ "inputs": {}, "outputs": {} }));
            if let Some(c_obj) = contract.as_object_mut() {
                c_obj.insert("inputs".to_owned(), Value::Object(desired_contract));
            }
        }
        // Also keep output ports synced from `return { ... }`
        let _ = sync_code_node_outputs_only(cnode);
    }

    // Reconcile edges into `code_node_id`: drop edges from removed input nodes or stale input ports,
    // and ensure every active field node is wired into `(code_node_id, field.name)`.
    let active_field_nodes: Vec<(String, String)> = doc
        .nodes
        .iter()
        .filter(|n| n.is_field_node())
        .filter_map(|n| n.field().map(|f| (n.id.clone(), f.name)))
        .collect();
    let active_field_ids: HashSet<&str> = active_field_nodes
        .iter()
        .map(|(id, _)| id.as_str())
        .collect();

    doc.edges.retain(|e| {
        if removed_node_ids.contains(&e.source) || removed_node_ids.contains(&e.target) {
            return false;
        }
        if e.target == code_node_id && !active_field_ids.contains(e.source.as_str()) {
            // Keep non-field edges (e.g. from constants or assets), drop stale field edges
            if let Some(th) = e.target_handle.as_deref()
                && !active_names.contains(th)
            {
                return false;
            }
        }
        true
    });

    for (in_id, field_name) in &active_field_nodes {
        let already_wired = doc.edges.iter().any(|e| {
            e.source == *in_id
                && e.target == code_node_id
                && e.target_handle.as_deref() == Some(field_name.as_str())
        });
        if !already_wired {
            doc.edges.push(FlowEdge {
                id: format!("{in_id}-output-{code_node_id}-{field_name}"),
                source: in_id.clone(),
                target: code_node_id.to_owned(),
                source_handle: Some("output".to_owned()),
                target_handle: Some(field_name.clone()),
                extra: Default::default(),
            });
        }
    }

    // Normalize `doc.interface` so removed fields & empty sections vanish and new inputs appear.
    if doc.interface.is_some() {
        doc.interface = Some(doc.normalized_interface());
    }

    let after_json = serde_json::to_string(&(&doc.nodes, &doc.edges, &doc.interface)).ok();
    result.changed = before_json != after_json;
    result
}

fn sync_code_node_outputs_only(node: &mut FlowNode) -> usize {
    let Some(src) = node.code().map(|s| s.to_owned()) else {
        return 0;
    };
    let existing = extract_stored_code_ports(node);
    let existing_out: HashMap<String, FlowType> = existing
        .outputs
        .into_iter()
        .map(|p| (p.id, p.flow_type))
        .collect();
    let var_types = infer_script_var_flow_types(&src);
    let discovered_out = discover_return_outputs(&src, &var_types);
    let mut synced_out = 0usize;
    for (name, ft) in discovered_out {
        match existing_out.get(&name) {
            None => {
                set_code_node_port(node, true, &name, ft);
                synced_out += 1;
            }
            Some(prev) => {
                let new_tag = port_tag_for_flow_type(&ft);
                let prev_tag = port_tag_for_flow_type(prev);
                if new_tag != "unknown" && new_tag != prev_tag {
                    set_code_node_port(node, true, &name, ft);
                    synced_out += 1;
                }
            }
        }
    }
    synced_out
}

/// Find the byte index of the last top-level `return {` statement outside comments and strings
/// (falling back to depth-1 `return {` for `function generate(...) { ... return { ... }; }`).
fn find_last_return_object_brace(src: &str) -> Option<usize> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut brace_depth = 0i32;
    let mut best_top: Option<usize> = None;
    let mut best_nested: Option<usize> = None;

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        if matches!(b, b'\'' | b'"' | b'`') {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if b == b'}' {
            brace_depth = (brace_depth - 1).max(0);
            i += 1;
            continue;
        }
        if (brace_depth == 0 || brace_depth == 1)
            && src[i..].starts_with("return")
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && (i + 6 == len || !is_ident_byte(bytes[i + 6]))
        {
            let mut p = i + 6;
            while p < len && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p < len && bytes[p] == b'{' {
                if brace_depth == 0 {
                    best_top = Some(p);
                } else {
                    best_nested = Some(p);
                }
            }
            i += 6;
            continue;
        }
        i += 1;
    }
    best_top.or(best_nested)
}

fn is_valid_output_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && !key.starts_with('.')
        && !key.ends_with('.')
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

fn discover_return_outputs(
    src: &str,
    var_types: &HashMap<String, FlowType>,
) -> Vec<(String, FlowType)> {
    let mut discovered_out: Vec<(String, FlowType)> = Vec::new();
    let Some(open_brace) = find_last_return_object_brace(src) else {
        return discovered_out;
    };
    let after_brace = &src[open_brace + 1..];
    let bytes = after_brace.as_bytes();
    let len = bytes.len();
    let mut depth = 1i32;
    let mut end_idx = len;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => quote = Some(b),
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    end_idx = i;
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }

    let body = &after_brace[..end_idx];
    let entries = split_top_level_args(body);
    for entry in entries {
        let trimmed = entry.trim();
        if trimmed.is_empty() || trimmed.starts_with("...") {
            continue;
        }
        let (raw_key, expr) = if let Some((k, v)) = trimmed.split_once(':') {
            (k.trim(), v.trim())
        } else {
            (trimmed, trimmed)
        };
        let key = parse_js_string_literal(raw_key).unwrap_or_else(|| raw_key.to_owned());
        if is_valid_output_key(&key) && !discovered_out.iter().any(|(k, _)| k == &key) {
            let inferred = infer_expr_flow_type(expr, var_types, &key);
            discovered_out.push((key, inferred));
        }
    }
    discovered_out
}

/// Detect whether `src` invokes `input.event(...)` outside comments and string literals,
/// returning the port name (`"event"` for zero-arg calls or the string literal first arg).
fn detect_input_event_port(src: &str) -> Option<String> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        if matches!(b, b'\'' | b'"' | b'`') {
            quote = Some(b);
            i += 1;
            continue;
        }
        if src[i..].starts_with("input.event")
            && (i == 0 || (!is_ident_byte(bytes[i - 1]) && bytes[i - 1] != b'.'))
        {
            let mut p = i + "input.event".len();
            while p < len && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p < len && bytes[p] == b'(' {
                let mut k = p + 1;
                let mut depth = 1i32;
                let mut inner_q: Option<u8> = None;
                while k < len && depth > 0 {
                    let cb = bytes[k];
                    if let Some(q) = inner_q {
                        if cb == b'\\' && k + 1 < len {
                            k += 2;
                            continue;
                        }
                        if cb == q {
                            inner_q = None;
                        }
                        k += 1;
                        continue;
                    }
                    match cb {
                        b'\'' | b'"' | b'`' => inner_q = Some(cb),
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    k += 1;
                }
                if depth == 0 {
                    let args_str = &src[p + 1..k - 1];
                    let args = split_top_level_args(args_str);
                    if let Some(first) = args.first()
                        && let Some(name) = parse_js_string_literal(first)
                        && is_valid_field_name(&name)
                    {
                        return Some(name);
                    }
                    return Some("event".to_owned());
                }
            }
        }
        i += 1;
    }
    None
}

/// Parse a TypeScript `type Inputs = { ... }` / `interface Inputs { ... }` (or `Outputs`) block
/// from `src` when present (matching `flow-engine/src/doc.rs` Convention A).
fn parse_ts_contract_block(src: &str, type_name: &str) -> Vec<NodePortDef> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        if matches!(b, b'\'' | b'"' | b'`') {
            quote = Some(b);
            i += 1;
            continue;
        }

        let kw = if src[i..].starts_with("type")
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && i + 4 < len
            && bytes[i + 4].is_ascii_whitespace()
        {
            Some(4)
        } else if src[i..].starts_with("interface")
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && i + 9 < len
            && bytes[i + 9].is_ascii_whitespace()
        {
            Some(9)
        } else {
            None
        };

        if let Some(kw_len) = kw {
            let mut p = i + kw_len;
            while p < len && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if src[p..].starts_with(type_name)
                && (p + type_name.len() == len || !is_ident_byte(bytes[p + type_name.len()]))
            {
                p += type_name.len();
                while p < len && bytes[p].is_ascii_whitespace() {
                    p += 1;
                }
                if p < len && bytes[p] == b'=' {
                    p += 1;
                    while p < len && bytes[p].is_ascii_whitespace() {
                        p += 1;
                    }
                }
                if p < len && bytes[p] == b'{' {
                    let body_start = p + 1;
                    let mut depth = 1i32;
                    let mut k = body_start;
                    while k < len && depth > 0 {
                        match bytes[k] {
                            b'{' => depth += 1,
                            b'}' => depth -= 1,
                            _ => {}
                        }
                        k += 1;
                    }
                    if depth == 0 {
                        let body = &src[body_start..k - 1];
                        for raw_entry in body.split([';', '\n']) {
                            let entry = raw_entry.trim().trim_end_matches(',');
                            if entry.is_empty() || entry.starts_with("//") {
                                continue;
                            }
                            let Some((raw_k, raw_ty)) = entry.split_once(':') else {
                                continue;
                            };
                            let key = raw_k.trim().trim_end_matches('?').trim();
                            let key = parse_js_string_literal(key).unwrap_or_else(|| key.to_owned());
                            if !is_valid_output_key(&key) || out.iter().any(|p: &NodePortDef| p.id == key) {
                                continue;
                            }
                            let ft = ts_type_name_to_flow_type(raw_ty.trim());
                            out.push(NodePortDef {
                                id: key.clone(),
                                label: key,
                                flow_type: ft,
                            });
                        }
                        return out;
                    }
                }
            }
        }
        i += 1;
    }
    out
}

fn ts_type_name_to_flow_type(ty: &str) -> FlowType {
    match ty {
        "number" => FlowType::Number {
            min: None,
            max: None,
            step: None,
            integer: None,
            default: None,
            widget: None,
        },
        "Slider" => FlowType::Number {
            min: None,
            max: None,
            step: None,
            integer: None,
            default: None,
            widget: Some("slider".to_owned()),
        },
        "string" | "TextField" => FlowType::String {
            default: None,
            multiline: None,
            required: None,
        },
        "boolean" | "Toggle" => FlowType::Boolean { default: None },
        "Build" | "Schematic" => FlowType::Schematic { default: None },
        "Image" => FlowType::Image { default: None },
        "Field" | "RustField" => FlowType::Native {
            class_name: "Field".to_owned(),
        },
        "Grid" | "Grid2D" | "RustGrid" => FlowType::Native {
            class_name: "Grid".to_owned(),
        },
        "Material" => FlowType::Native {
            class_name: "Material".to_owned(),
        },
        "Palette" => FlowType::Palette {
            default: None,
            presets: None,
        },
        "Block" => FlowType::Block {
            default: None,
            tag: None,
            block_kind: None,
        },
        "Vec3" => FlowType::Vec3 { default: None },
        "File" => FlowType::File {
            accept: None,
            max_bytes: None,
            default: None,
        },
        _ => FlowType::Unknown,
    }
}

/// Derive read-only input/output ports from a code node's JS/TS source without mutating the node,
/// matching `flow-engine/src/doc.rs::extract_script_contract` + `discover_return_outputs`.
pub fn derive_code_node_ports_from_source(src: &str) -> NodePorts {
    let mut ports = NodePorts::default();

    // Convention A: `type Inputs = { ... }` / `interface Inputs { ... }`
    let ts_inputs = parse_ts_contract_block(src, "Inputs");
    if !ts_inputs.is_empty() {
        ports.inputs = ts_inputs;
    } else {
        // Convention B: `input.<kind>('name', ...)` + `input.event(...)`
        for decl in parse_script_input_declarations(src) {
            if !ports.inputs.iter().any(|p| p.id == decl.name) {
                ports.inputs.push(NodePortDef {
                    id: decl.name.clone(),
                    label: decl.name,
                    flow_type: decl.field_type,
                });
            }
        }
        if let Some(ev_name) = detect_input_event_port(src)
            && !ports.inputs.iter().any(|p| p.id == ev_name)
        {
            ports.inputs.push(NodePortDef {
                id: ev_name.clone(),
                label: ev_name,
                flow_type: flow_type_from_port_tag("object"),
            });
        }
    }

    // Outputs: Convention A (`type Outputs = { ... }`) or final top-level `return { ... }`
    let ts_outputs = parse_ts_contract_block(src, "Outputs");
    if !ts_outputs.is_empty() {
        ports.outputs = ts_outputs;
    } else {
        let var_types = infer_script_var_flow_types(src);
        for (name, ft) in discover_return_outputs(src, &var_types) {
            ports.outputs.push(NodePortDef {
                id: name.clone(),
                label: name,
                flow_type: ft,
            });
        }
    }

    ports
}

/// type that differs from the current contract.
///
/// Returns `(inputs_synced, outputs_synced)`.
pub fn sync_code_node_ports_from_source(node: &mut FlowNode) -> (usize, usize) {
    let Some(src) = node.code().map(|s| s.to_owned()) else {
        return (0, 0);
    };
    let existing = extract_stored_code_ports(node);
    let existing_in: HashMap<String, FlowType> = existing
        .inputs
        .into_iter()
        .map(|p| (p.id, p.flow_type))
        .collect();

    let discovered_in = parse_script_input_declarations(&src);
    let mut synced_in = 0usize;
    for decl in discovered_in {
        match existing_in.get(&decl.name) {
            None => {
                set_code_node_port(node, false, &decl.name, decl.field_type);
                synced_in += 1;
            }
            Some(prev) => {
                let new_tag = port_tag_for_flow_type(&decl.field_type);
                let prev_tag = port_tag_for_flow_type(prev);
                if new_tag != "unknown" && new_tag != prev_tag {
                    set_code_node_port(node, false, &decl.name, decl.field_type);
                    synced_in += 1;
                }
            }
        }
    }
    let synced_out = sync_code_node_outputs_only(node);
    (synced_in, synced_out)
}

/// Add a named field key to a `bundle` or `unbundle` node.
pub fn add_bundle_field(node: &mut FlowNode, name: &str) {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(obj) = node.data.as_object_mut() {
        let entry = obj
            .entry("fields".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = entry.as_array_mut() {
            let exists = arr.iter().any(|v| {
                v.as_str() == Some(trimmed)
                    || v.get("name").and_then(|n| n.as_str()) == Some(trimmed)
            });
            if !exists {
                arr.push(Value::String(trimmed.to_owned()));
            }
        }
    }
}

/// Remove a named field key from a `bundle` or `unbundle` node and prune dangling edges.
pub fn remove_bundle_field(doc: &mut FlowDocument, node_id: &str, name: &str) {
    let is_bundle = doc
        .find_node(node_id)
        .is_some_and(|n| n.node_type == "bundle");
    if let Some(node) = doc.find_node_mut(node_id)
        && let Some(arr) = node.data.get_mut("fields").and_then(|v| v.as_array_mut())
    {
        arr.retain(|v| {
            v.as_str() != Some(name) && v.get("name").and_then(|n| n.as_str()) != Some(name)
        });
    }
    doc.edges.retain(|e| {
        if is_bundle {
            !(e.target == node_id && e.target_handle.as_deref() == Some(name))
        } else {
            !(e.source == node_id && e.source_handle.as_deref() == Some(name))
        }
    });
}

/// Update `data.dataType` and `data.fieldType` on `output`, `preview`, or `constant` nodes.
pub fn set_node_data_type(node: &mut FlowNode, tag: &str) {
    let ft = flow_type_from_port_tag(tag);
    if let Some(obj) = node.data.as_object_mut() {
        obj.insert("dataType".to_owned(), Value::String(tag.to_owned()));
        if let Ok(v) = serde_json::to_value(&ft) {
            obj.insert("fieldType".to_owned(), v);
        }
    }
}

/// Instantiate a new canonical Format-3 `FlowNode` at `(x, y)` with collision-free ID and field name.
pub fn create_node_from_template(
    doc: &FlowDocument,
    template: NodeTemplate,
    x: f64,
    y: f64,
) -> FlowNode {
    let pos = FlowPosition { x, y };
    let make_input = |prefix: &str, label: &str, ftype: FlowType, node_type: &str| {
        let name = doc.next_field_name(prefix);
        let id = doc.next_node_id(&name);
        let field = FlowField {
            name,
            label: Some(label.to_owned()),
            description: None,
            field_type: ftype,
            required: Some(true),
            advanced: None,
            width: None,
            widget: None,
            when: None,
        };
        FlowNode {
            id,
            node_type: node_type.to_owned(),
            position: pos,
            data: serde_json::json!({ "field": field }),
            extra: Default::default(),
        }
    };

    let make_preset = |prefix: &str,
                       preset: &str,
                       category: &str,
                       label: &str,
                       code: &str,
                       inputs: Value,
                       outputs: Value| {
        FlowNode {
            id: doc.next_node_id(prefix),
            node_type: "code".to_owned(),
            position: pos,
            data: serde_json::json!({
                "label": label,
                "preset": preset,
                "presetCategory": category,
                "code": code,
                "contract": {
                    "inputs": inputs,
                    "outputs": outputs
                }
            }),
            extra: Default::default(),
        }
    };

    match template {
        // ── 3D Shapes & SDF ─────────────────────────────────────────────────
        NodeTemplate::ShapeSphere => make_preset(
            "sphere",
            "shape-sphere",
            "Shapes",
            "Sphere",
            "type Inputs = { radius: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: Field.sphere(Math.max(1, inputs.radius)) };\n}",
            serde_json::json!({
                "radius": { "kind": "number", "min": 1, "max": 48, "step": 1, "widget": "slider", "default": 12 }
            }),
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" }
            }),
        ),
        NodeTemplate::ShapeBox => make_preset(
            "box",
            "shape-box",
            "Shapes",
            "Box",
            "type Inputs = { width: number; height: number; depth: number; round: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: Field.box(Math.max(1, inputs.width) / 2, Math.max(1, inputs.height) / 2, Math.max(1, inputs.depth) / 2, Math.max(0, inputs.round)) };\n}",
            serde_json::json!({
                "width": { "kind": "number", "min": 2, "max": 64, "step": 1, "widget": "slider", "default": 16 },
                "height": { "kind": "number", "min": 2, "max": 64, "step": 1, "widget": "slider", "default": 16 },
                "depth": { "kind": "number", "min": 2, "max": 64, "step": 1, "widget": "slider", "default": 16 },
                "round": { "kind": "number", "min": 0, "max": 8, "step": 0.5, "widget": "slider", "default": 0 }
            }),
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" }
            }),
        ),
        NodeTemplate::ShapeCylinder => make_preset(
            "cyl",
            "shape-cylinder",
            "Shapes",
            "Cylinder",
            "type Inputs = { radius: number; height: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: Field.cylinder(Math.max(1, inputs.radius), Math.max(1, inputs.height) / 2) };\n}",
            serde_json::json!({
                "radius": { "kind": "number", "min": 1, "max": 32, "step": 1, "widget": "slider", "default": 8 },
                "height": { "kind": "number", "min": 2, "max": 64, "step": 1, "widget": "slider", "default": 20 }
            }),
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" }
            }),
        ),
        NodeTemplate::ShapeTorus => make_preset(
            "torus",
            "shape-torus",
            "Shapes",
            "Torus (Ring)",
            "type Inputs = { major_r: number; minor_r: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: Field.torus(Math.max(2, inputs.major_r), Math.max(1, inputs.minor_r)) };\n}",
            serde_json::json!({
                "major_r": { "kind": "number", "min": 4, "max": 36, "step": 1, "widget": "slider", "default": 12 },
                "minor_r": { "kind": "number", "min": 1, "max": 12, "step": 0.5, "widget": "slider", "default": 4 }
            }),
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" }
            }),
        ),
        NodeTemplate::FieldTransform => make_preset(
            "xform",
            "field-transform",
            "Shapes",
            "Transform Shape",
            "type Inputs = { field: Field; x: number; y: number; z: number; rot_x: number; rot_y: number; scale: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  let f = inputs.field;\n  if (inputs.scale !== 1 && inputs.scale > 0) f = f.scale(inputs.scale);\n  if (inputs.rot_x !== 0 || inputs.rot_y !== 0) f = f.rotate(inputs.rot_x, inputs.rot_y, 0);\n  if (inputs.x !== 0 || inputs.y !== 0 || inputs.z !== 0) f = f.translate(inputs.x, inputs.y, inputs.z);\n  return { field: f };\n}",
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" },
                "x": { "kind": "number", "min": -48, "max": 48, "step": 1, "widget": "slider", "default": 0 },
                "y": { "kind": "number", "min": -48, "max": 48, "step": 1, "widget": "slider", "default": 0 },
                "z": { "kind": "number", "min": -48, "max": 48, "step": 1, "widget": "slider", "default": 0 },
                "rot_x": { "kind": "number", "min": -180, "max": 180, "step": 15, "widget": "slider", "default": 0 },
                "rot_y": { "kind": "number", "min": -180, "max": 180, "step": 15, "widget": "slider", "default": 0 },
                "scale": { "kind": "number", "min": 0.25, "max": 3, "step": 0.25, "widget": "slider", "default": 1 }
            }),
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" }
            }),
        ),
        NodeTemplate::FieldBoolean => make_preset(
            "bool",
            "field-boolean",
            "Shapes",
            "Boolean Combine",
            "type Inputs = { a: Field; b: Field; op: 'smooth_union' | 'union' | 'subtract' | 'intersect'; blend: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  if (inputs.op === 'union') return { field: inputs.a.union(inputs.b) };\n  if (inputs.op === 'subtract') return { field: inputs.a.subtract(inputs.b) };\n  if (inputs.op === 'intersect') return { field: inputs.a.intersect(inputs.b) };\n  return { field: inputs.a.smoothUnion(inputs.b, Math.max(0.1, inputs.blend)) };\n}",
            serde_json::json!({
                "a": { "kind": "native", "className": "Field" },
                "b": { "kind": "native", "className": "Field" },
                "op": { "kind": "enum", "options": ["smooth_union", "union", "subtract", "intersect"], "default": "smooth_union" },
                "blend": { "kind": "number", "min": 0.5, "max": 12, "step": 0.5, "widget": "slider", "default": 3 }
            }),
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" }
            }),
        ),
        NodeTemplate::FieldShell => make_preset(
            "shell",
            "field-shell",
            "Shapes",
            "Hollow / Shell",
            "type Inputs = { field: Field; thickness: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: inputs.field.shell(Math.max(0.5, inputs.thickness)) };\n}",
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" },
                "thickness": { "kind": "number", "min": 1, "max": 8, "step": 0.5, "widget": "slider", "default": 2 }
            }),
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" }
            }),
        ),
        NodeTemplate::FieldDisplace => make_preset(
            "displace",
            "field-displace",
            "Shapes",
            "Noise Displace",
            "type Inputs = { field: Field; scale: number; strength: number; seed: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  if (inputs.strength <= 0) return { field: inputs.field };\n  const noise = Field.perlin3(Math.max(0.01, inputs.scale), Math.round(inputs.seed), 3);\n  return { field: inputs.field.displace(noise, inputs.strength) };\n}",
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" },
                "scale": { "kind": "number", "min": 0.02, "max": 0.25, "step": 0.01, "widget": "slider", "default": 0.08 },
                "strength": { "kind": "number", "min": 0, "max": 12, "step": 0.5, "widget": "slider", "default": 3 },
                "seed": { "kind": "number", "min": 1, "max": 9999, "step": 1, "default": 42 }
            }),
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" }
            }),
        ),
        NodeTemplate::FieldVoxelize => make_preset(
            "voxelize",
            "field-voxelize",
            "Shapes",
            "Voxelize Shape",
            "type Inputs = { field: Field; material: Material; block: string };\ntype Outputs = { schematic: Build; blocks: number };\nfunction generate(inputs: Inputs): Outputs {\n  const mat = inputs.material || Material.solid(inputs.block || 'minecraft:stone_bricks');\n  const schematic = inputs.field.voxelize(mat, { name: 'Shape' });\n  return { schematic, blocks: schematic.blockCount() };\n}",
            serde_json::json!({
                "field": { "kind": "native", "className": "Field" },
                "material": { "kind": "native", "className": "Material" },
                "block": { "kind": "block", "default": "minecraft:stone_bricks" }
            }),
            serde_json::json!({
                "schematic": { "kind": "schematic" },
                "blocks": { "kind": "number" }
            }),
        ),
        // ── Materials & Paint ───────────────────────────────────────────────
        NodeTemplate::MatSolid => make_preset(
            "mat",
            "mat-solid",
            "Materials",
            "Solid Material",
            "type Inputs = { block: string };\ntype Outputs = { material: Material };\nfunction generate(inputs: Inputs): Outputs {\n  return { material: Material.solid(inputs.block || 'minecraft:quartz_block') };\n}",
            serde_json::json!({
                "block": { "kind": "block", "default": "minecraft:quartz_block" }
            }),
            serde_json::json!({
                "material": { "kind": "native", "className": "Material" }
            }),
        ),
        NodeTemplate::MatWeighted => make_preset(
            "mix",
            "mat-weighted",
            "Materials",
            "Block Mix",
            "type Inputs = { primary: string; secondary: string; accent: string; mix: number; seed: number };\ntype Outputs = { material: Material };\nfunction generate(inputs: Inputs): Outputs {\n  const m = Math.max(0, Math.min(1, inputs.mix));\n  return { material: Material.weighted([inputs.primary, inputs.secondary, inputs.accent], [1 - m, m * 0.65, m * 0.35], Math.round(inputs.seed)) };\n}",
            serde_json::json!({
                "primary": { "kind": "block", "default": "minecraft:stone_bricks" },
                "secondary": { "kind": "block", "default": "minecraft:mossy_stone_bricks" },
                "accent": { "kind": "block", "default": "minecraft:cracked_stone_bricks" },
                "mix": { "kind": "number", "min": 0, "max": 1, "step": 0.05, "widget": "slider", "default": 0.35 },
                "seed": { "kind": "number", "min": 1, "max": 999, "step": 1, "default": 17 }
            }),
            serde_json::json!({
                "material": { "kind": "native", "className": "Material" }
            }),
        ),
        NodeTemplate::MatGradient => make_preset(
            "grad",
            "mat-gradient",
            "Materials",
            "Color Gradient",
            "type Inputs = { color_a: string; color_b: string; family: 'concrete' | 'terracotta' | 'wool' | 'stone' | 'wood'; axis: 'y' | 'x' | 'z'; span: number; dither: boolean };\ntype Outputs = { material: Material };\nfunction generate(inputs: Inputs): Outputs {\n  const s = Math.max(2, inputs.span);\n  return { material: Material.oklabGradient(inputs.color_a, inputs.color_b, { family: inputs.family, axis: inputs.axis, min: -s, max: s, dither: inputs.dither }) };\n}",
            serde_json::json!({
                "color_a": { "kind": "string", "default": "#38bdf8" },
                "color_b": { "kind": "string", "default": "#1e3a8a" },
                "family": { "kind": "enum", "options": ["concrete", "terracotta", "wool", "stone", "wood"], "default": "concrete" },
                "axis": { "kind": "enum", "options": ["y", "x", "z"], "default": "y" },
                "span": { "kind": "number", "min": 4, "max": 64, "step": 2, "widget": "slider", "default": 18 },
                "dither": { "kind": "boolean", "default": true }
            }),
            serde_json::json!({
                "material": { "kind": "native", "className": "Material" }
            }),
        ),
        // ── Terrain & Grids ─────────────────────────────────────────────────
        NodeTemplate::GridNoise => make_preset(
            "noise",
            "grid-noise",
            "Terrain",
            "Perlin Noise Grid",
            "type Inputs = { size: number; scale: number; octaves: number; seed: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  const s = Math.max(16, Math.round(inputs.size));\n  const grid = Grid.fromField(Field.perlin2(Math.max(0.005, inputs.scale), Math.round(inputs.seed), Math.max(1, Math.round(inputs.octaves))), s, s).normalize();\n  return { grid };\n}",
            serde_json::json!({
                "size": { "kind": "number", "min": 16, "max": 256, "step": 8, "widget": "slider", "default": 64 },
                "scale": { "kind": "number", "min": 0.01, "max": 0.15, "step": 0.005, "widget": "slider", "default": 0.045 },
                "octaves": { "kind": "number", "min": 1, "max": 6, "step": 1, "widget": "slider", "default": 4 },
                "seed": { "kind": "number", "min": 1, "max": 9999, "step": 1, "default": 42 }
            }),
            serde_json::json!({
                "grid": { "kind": "native", "className": "Grid2D" }
            }),
        ),
        NodeTemplate::GridLandform => make_preset(
            "landform",
            "grid-landform",
            "Terrain",
            "Shape Landform",
            "type Inputs = { grid: RustGrid; shape: 'island' | 'alpine' | 'volcano' | 'canyon'; strength: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  const w = inputs.grid.width, h = inputs.grid.height;\n  const out = Grid.create(w, h, 0);\n  const hx = (w - 1) / 2, hz = (h - 1) / 2;\n  const k = Math.max(0, Math.min(1, inputs.strength));\n  for (let z = 0; z < h; z++) {\n    for (let x = 0; x < w; x++) {\n      const nx = (x - hx) / hx, nz = (z - hz) / hz;\n      const r = Math.hypot(nx, nz);\n      const v = inputs.grid.get(x, z);\n      let s = v;\n      if (inputs.shape === 'island') s = Math.max(0, v * (1.15 - r * 0.9));\n      else if (inputs.shape === 'volcano') {\n        const cone = Math.max(0, 1 - r * 0.95);\n        const crater = r < 0.28 ? (0.28 - r) * 2.1 : 0;\n        s = Math.max(0, Math.min(1, cone * 0.85 + v * 0.25 - crater));\n      } else if (inputs.shape === 'canyon') {\n        const ridge = Math.abs(Math.sin(nx * 2.2 + v * 1.4));\n        s = Math.max(0, Math.min(1, 0.22 + ridge * 0.65 + v * 0.2));\n      } else {\n        s = Math.max(0, Math.min(1, v * 0.78 + Math.max(0, 1 - r * 0.65) * 0.34));\n      }\n      out.set(x, z, v * (1 - k) + s * k);\n    }\n  }\n  return { grid: out.normalize() };\n}",
            serde_json::json!({
                "grid": { "kind": "native", "className": "Grid2D" },
                "shape": { "kind": "enum", "options": ["island", "alpine", "volcano", "canyon"], "default": "island" },
                "strength": { "kind": "number", "min": 0, "max": 1, "step": 0.05, "widget": "slider", "default": 0.85 }
            }),
            serde_json::json!({
                "grid": { "kind": "native", "className": "Grid2D" }
            }),
        ),
        NodeTemplate::GridErode => make_preset(
            "erode",
            "grid-erode",
            "Terrain",
            "Thermal Erosion",
            "type Inputs = { grid: RustGrid; iterations: number; talus: number; rate: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  const iters = Math.max(0, Math.round(inputs.iterations));\n  if (iters === 0) return { grid: inputs.grid };\n  return { grid: inputs.grid.erode(iters, inputs.talus, inputs.rate).normalize() };\n}",
            serde_json::json!({
                "grid": { "kind": "native", "className": "Grid2D" },
                "iterations": { "kind": "number", "min": 0, "max": 50, "step": 1, "widget": "slider", "default": 18 },
                "talus": { "kind": "number", "min": 0.01, "max": 0.12, "step": 0.005, "widget": "slider", "default": 0.03 },
                "rate": { "kind": "number", "min": 0.05, "max": 0.6, "step": 0.05, "widget": "slider", "default": 0.25 }
            }),
            serde_json::json!({
                "grid": { "kind": "native", "className": "Grid2D" }
            }),
        ),
        NodeTemplate::GridFilter => make_preset(
            "filter",
            "grid-filter",
            "Terrain",
            "Terrace & Smooth",
            "type Inputs = { grid: RustGrid; terrace_steps: number; blur: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  let g = inputs.grid;\n  if (inputs.blur > 0) g = g.blur(Math.round(inputs.blur));\n  if (inputs.terrace_steps > 1) g = g.terrace(Math.round(inputs.terrace_steps));\n  return { grid: g.normalize() };\n}",
            serde_json::json!({
                "grid": { "kind": "native", "className": "Grid2D" },
                "terrace_steps": { "kind": "number", "min": 0, "max": 24, "step": 1, "widget": "slider", "default": 0 },
                "blur": { "kind": "number", "min": 0, "max": 6, "step": 1, "widget": "slider", "default": 0 }
            }),
            serde_json::json!({
                "grid": { "kind": "native", "className": "Grid2D" }
            }),
        ),
        NodeTemplate::GridCombine => make_preset(
            "gcomb",
            "grid-combine",
            "Terrain",
            "Combine Grids",
            "type Inputs = { a: RustGrid; b: RustGrid; op: 'lerp' | 'add' | 'sub' | 'mul' | 'min' | 'max'; factor: number };\ntype Outputs = { grid: RustGrid };\nfunction generate(inputs: Inputs): Outputs {\n  let g = inputs.a;\n  if (inputs.op === 'add') g = inputs.a.add(inputs.b);\n  else if (inputs.op === 'sub') g = inputs.a.sub(inputs.b);\n  else if (inputs.op === 'mul') g = inputs.a.mul(inputs.b);\n  else if (inputs.op === 'min') g = inputs.a.min(inputs.b);\n  else if (inputs.op === 'max') g = inputs.a.max(inputs.b);\n  else g = inputs.a.lerp(inputs.b, inputs.factor);\n  return { grid: g.normalize() };\n}",
            serde_json::json!({
                "a": { "kind": "native", "className": "Grid2D" },
                "b": { "kind": "native", "className": "Grid2D" },
                "op": { "kind": "enum", "options": ["lerp", "add", "sub", "mul", "min", "max"], "default": "lerp" },
                "factor": { "kind": "number", "min": 0, "max": 1, "step": 0.05, "widget": "slider", "default": 0.5 }
            }),
            serde_json::json!({
                "grid": { "kind": "native", "className": "Grid2D" }
            }),
        ),
        NodeTemplate::GridToTerrain => make_preset(
            "terrain",
            "grid-to-terrain",
            "Terrain",
            "Terrain to Schematic",
            "type Inputs = { elevation: RustGrid; moisture: RustGrid; amplitude: number; sea_level: number; snow_line: number; surface: string; rock: string };\ntype Outputs = { schematic: Build; map: Image };\nfunction generate(inputs: Inputs): Outputs {\n  const moist = inputs.moisture || Grid.create(inputs.elevation.width, inputs.elevation.height, 0.4);\n  const amp = Math.max(4, Math.round(inputs.amplitude));\n  const waterY = Math.round(inputs.sea_level * amp);\n  const schematic = inputs.elevation.toBiomes(moist, {\n    amplitude: amp,\n    waterY,\n    biomes: [\n      { max_elev: inputs.sea_level + 0.06, surface: 'minecraft:sand', subsurface: 'minecraft:sandstone', deep: inputs.rock },\n      { min_elev: inputs.snow_line, surface: 'minecraft:snow_block', subsurface: inputs.rock, deep: 'minecraft:deepslate' },\n      { min_elev: inputs.snow_line - 0.14, surface: inputs.rock, subsurface: inputs.rock, deep: 'minecraft:deepslate' },\n      { min_moist: 0.56, surface: 'minecraft:moss_block', subsurface: 'minecraft:dirt', deep: inputs.rock },\n      { surface: inputs.surface, subsurface: 'minecraft:dirt', deep: inputs.rock },\n    ],\n  });\n  return { schematic, map: Image.fromField(inputs.elevation, 'terrain') };\n}",
            serde_json::json!({
                "elevation": { "kind": "native", "className": "Grid2D" },
                "moisture": { "kind": "native", "className": "Grid2D" },
                "amplitude": { "kind": "number", "min": 4, "max": 48, "step": 2, "widget": "slider", "default": 20 },
                "sea_level": { "kind": "number", "min": 0, "max": 0.8, "step": 0.02, "widget": "slider", "default": 0.32 },
                "snow_line": { "kind": "number", "min": 0.4, "max": 1, "step": 0.02, "widget": "slider", "default": 0.78 },
                "surface": { "kind": "block", "default": "minecraft:grass_block" },
                "rock": { "kind": "block", "default": "minecraft:stone" }
            }),
            serde_json::json!({
                "schematic": { "kind": "schematic" },
                "map": { "kind": "image" }
            }),
        ),
        // ── Builds & Math ───────────────────────────────────────────────────
        NodeTemplate::BuildPaste => make_preset(
            "paste",
            "build-paste",
            "Builds",
            "Combine Builds",
            "type Inputs = { base: Build; overlay: Build; x: number; y: number; z: number };\ntype Outputs = { schematic: Build };\nfunction generate(inputs: Inputs): Outputs {\n  const out = Build.create('Combined');\n  if (inputs.base) out.paste(inputs.base, 0, 0, 0);\n  if (inputs.overlay) out.paste(inputs.overlay, Math.round(inputs.x), Math.round(inputs.y), Math.round(inputs.z));\n  return { schematic: out };\n}",
            serde_json::json!({
                "base": { "kind": "schematic" },
                "overlay": { "kind": "schematic" },
                "x": { "kind": "number", "min": -64, "max": 64, "step": 1, "widget": "slider", "default": 0 },
                "y": { "kind": "number", "min": -64, "max": 64, "step": 1, "widget": "slider", "default": 0 },
                "z": { "kind": "number", "min": -64, "max": 64, "step": 1, "widget": "slider", "default": 0 }
            }),
            serde_json::json!({
                "schematic": { "kind": "schematic" }
            }),
        ),
        NodeTemplate::BuildTransform => make_preset(
            "bxf",
            "build-transform",
            "Builds",
            "Rotate / Flip Build",
            "type Inputs = { schematic: Build; rotate_y: '0' | '90' | '180' | '270'; flip_x: boolean; flip_z: boolean };\ntype Outputs = { schematic: Build };\nfunction generate(inputs: Inputs): Outputs {\n  const out = Build.create('Transformed');\n  if (inputs.schematic) out.paste(inputs.schematic, 0, 0, 0);\n  const deg = Number(inputs.rotate_y) || 0;\n  if (deg !== 0) out.rotateY(deg);\n  if (inputs.flip_x) out.flipX();\n  if (inputs.flip_z) out.flipZ();\n  return { schematic: out };\n}",
            serde_json::json!({
                "schematic": { "kind": "schematic" },
                "rotate_y": { "kind": "enum", "options": ["0", "90", "180", "270"], "default": "0" },
                "flip_x": { "kind": "boolean", "default": false },
                "flip_z": { "kind": "boolean", "default": false }
            }),
            serde_json::json!({
                "schematic": { "kind": "schematic" }
            }),
        ),
        NodeTemplate::BuildReplace => make_preset(
            "replace",
            "build-replace",
            "Builds",
            "Replace Block",
            "type Inputs = { schematic: Build; from: string; to: string };\ntype Outputs = { schematic: Build };\nfunction generate(inputs: Inputs): Outputs {\n  const out = Build.create('Replaced');\n  if (inputs.schematic) {\n    out.paste(inputs.schematic, 0, 0, 0);\n    out.replace({ [inputs.from]: inputs.to });\n  }\n  return { schematic: out };\n}",
            serde_json::json!({
                "schematic": { "kind": "schematic" },
                "from": { "kind": "block", "default": "minecraft:stone" },
                "to": { "kind": "block", "default": "minecraft:deepslate_bricks" }
            }),
            serde_json::json!({
                "schematic": { "kind": "schematic" }
            }),
        ),
        NodeTemplate::MathOp => make_preset(
            "math",
            "math-op",
            "Builds",
            "Math",
            "type Inputs = { a: number; b: number; op: 'add' | 'sub' | 'mul' | 'div' | 'min' | 'max' };\ntype Outputs = { value: number };\nfunction generate(inputs: Inputs): Outputs {\n  const a = Number(inputs.a) || 0, b = Number(inputs.b) || 0;\n  if (inputs.op === 'sub') return { value: a - b };\n  if (inputs.op === 'mul') return { value: a * b };\n  if (inputs.op === 'div') return { value: b === 0 ? 0 : a / b };\n  if (inputs.op === 'min') return { value: Math.min(a, b) };\n  if (inputs.op === 'max') return { value: Math.max(a, b) };\n  return { value: a + b };\n}",
            serde_json::json!({
                "a": { "kind": "number", "min": -256, "max": 256, "step": 1, "default": 10 },
                "b": { "kind": "number", "min": -256, "max": 256, "step": 1, "default": 2 },
                "op": { "kind": "enum", "options": ["add", "sub", "mul", "div", "min", "max"], "default": "add" }
            }),
            serde_json::json!({
                "value": { "kind": "number" }
            }),
        ),
        NodeTemplate::InputNumber => make_input(
            "number",
            "Number",
            FlowType::Number {
                min: Some(0.0),
                max: Some(64.0),
                step: Some(1.0),
                integer: Some(true),
                default: Some(16.0),
                widget: Some("slider".to_owned()),
            },
            "input",
        ),
        NodeTemplate::InputString => make_input(
            "text",
            "Text",
            FlowType::String {
                default: Some("hello".to_owned()),
                multiline: None,
                required: None,
            },
            "input",
        ),
        NodeTemplate::InputBoolean => make_input(
            "enabled",
            "Enabled",
            FlowType::Boolean {
                default: Some(true),
            },
            "input",
        ),
        NodeTemplate::InputEnum => make_input(
            "mode",
            "Mode",
            FlowType::Enum {
                options: vec![
                    Value::String("fast".to_owned()),
                    Value::String("detailed".to_owned()),
                ],
                labels: None,
                default: Some(Value::String("fast".to_owned())),
            },
            "input",
        ),
        NodeTemplate::InputSet => make_input(
            "features",
            "Features",
            FlowType::Set {
                options: vec!["roof".to_owned(), "windows".to_owned(), "lanterns".to_owned()],
                labels: None,
                default: Some(vec!["roof".to_owned()]),
            },
            "input",
        ),
        NodeTemplate::InputVec3 => make_input(
            "offset",
            "Offset",
            FlowType::Vec3 {
                default: Some([0.0, 0.0, 0.0]),
            },
            "input",
        ),
        NodeTemplate::InputBlock => make_input(
            "block",
            "Block",
            FlowType::Block {
                default: Some("minecraft:stone_bricks".to_owned()),
                tag: None,
                block_kind: None,
            },
            "input",
        ),
        NodeTemplate::InputPalette => make_input(
            "palette",
            "Palette",
            FlowType::Palette {
                default: Some(serde_json::json!({
                    "preset": "solid",
                    "include": [],
                    "exclude": [],
                    "replace": {}
                })),
                presets: None,
            },
            "input",
        ),
        NodeTemplate::InputFile => make_input(
            "file",
            "Input File",
            FlowType::File {
                accept: Some(vec![".schem".to_owned(), ".litematic".to_owned(), ".png".to_owned()]),
                max_bytes: None,
                default: None,
            },
            "file_input",
        ),
        NodeTemplate::Code => FlowNode {
            id: doc.next_node_id("script"),
            node_type: "code".to_owned(),
            position: pos,
            data: serde_json::json!({
                "label": "Script",
                "code": "const value = input.number('value', { default: 16 });\nreturn { result: value * 2 };",
                "contract": {
                    "inputs": { "value": { "kind": "number" } },
                    "outputs": { "result": { "kind": "number" } }
                }
            }),
            extra: Default::default(),
        },
        NodeTemplate::Output => {
            let id = doc.next_node_id("out");
            FlowNode {
                id: id.clone(),
                node_type: "output".to_owned(),
                position: pos,
                data: serde_json::json!({ "label": id, "dataType": "schematic" }),
                extra: Default::default(),
            }
        }
        NodeTemplate::Preview => FlowNode {
            id: doc.next_node_id("preview"),
            node_type: "preview".to_owned(),
            position: pos,
            data: serde_json::json!({ "label": "Preview", "dataType": "unknown" }),
            extra: Default::default(),
        },
        NodeTemplate::Export => FlowNode {
            id: doc.next_node_id("export"),
            node_type: "export".to_owned(),
            position: pos,
            data: serde_json::json!({ "label": "Export", "format": "schem" }),
            extra: Default::default(),
        },
        NodeTemplate::Constant => FlowNode {
            id: doc.next_node_id("const"),
            node_type: "constant".to_owned(),
            position: pos,
            data: serde_json::json!({ "label": "Constant", "dataType": "number", "value": 1 }),
            extra: Default::default(),
        },
        NodeTemplate::Branch => FlowNode {
            id: doc.next_node_id("branch"),
            node_type: "branch".to_owned(),
            position: pos,
            data: serde_json::json!({ "label": "Branch" }),
            extra: Default::default(),
        },
        NodeTemplate::Switch => FlowNode {
            id: doc.next_node_id("switch"),
            node_type: "switch".to_owned(),
            position: pos,
            data: serde_json::json!({ "label": "Switch" }),
            extra: Default::default(),
        },
        NodeTemplate::Repeat => FlowNode {
            id: doc.next_node_id("repeat"),
            node_type: "repeat".to_owned(),
            position: pos,
            data: serde_json::json!({ "label": "Repeat" }),
            extra: Default::default(),
        },
        NodeTemplate::Bundle => FlowNode {
            id: doc.next_node_id("bundle"),
            node_type: "bundle".to_owned(),
            position: pos,
            data: serde_json::json!({ "label": "Bundle", "fields": ["a", "b"] }),
            extra: Default::default(),
        },
        NodeTemplate::Unbundle => FlowNode {
            id: doc.next_node_id("unbundle"),
            node_type: "unbundle".to_owned(),
            position: pos,
            data: serde_json::json!({ "label": "Unbundle", "fields": ["a", "b"] }),
            extra: Default::default(),
        },
    }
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

/// Read only the explicitly stored ports (`data.contract`, legacy `data.io`, or direct
/// `data.inputs`/`data.outputs`) of a `code` node, without falling back to source derivation.
fn extract_stored_code_ports(node: &FlowNode) -> NodePorts {
    let mut ports = NodePorts::default();
    let push_port_map_or_array = |val: &Value, target: &mut Vec<NodePortDef>| {
        if let Some(obj) = val.as_object() {
            for (k, v) in obj {
                let ft = serde_json::from_value::<FlowType>(v.clone())
                    .or_else(|_| {
                        v.get("type")
                            .and_then(|t| serde_json::from_value::<FlowType>(t.clone()).ok())
                            .ok_or(())
                    })
                    .unwrap_or_else(|_| {
                        v.get("type")
                            .and_then(|t| t.as_str())
                            .map(FlowType::from_legacy_tag)
                            .unwrap_or(FlowType::Unknown)
                    });
                target.push(NodePortDef {
                    id: k.clone(),
                    label: k.clone(),
                    flow_type: ft,
                });
            }
        } else if let Some(arr) = val.as_array() {
            for item in arr {
                let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let ft = item
                    .get("type")
                    .and_then(|t| {
                        serde_json::from_value::<FlowType>(t.clone())
                            .ok()
                            .or_else(|| t.as_str().map(FlowType::from_legacy_tag))
                    })
                    .unwrap_or(FlowType::Unknown);
                let label = item
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or(name)
                    .to_owned();
                target.push(NodePortDef {
                    id: name.to_owned(),
                    label,
                    flow_type: ft,
                });
            }
        }
    };

    if let Some(contract) = node.data.get("contract") {
        if let Some(inputs) = contract.get("inputs") {
            push_port_map_or_array(inputs, &mut ports.inputs);
        }
        if let Some(outputs) = contract.get("outputs") {
            push_port_map_or_array(outputs, &mut ports.outputs);
        }
    }
    if ports.inputs.is_empty()
        && ports.outputs.is_empty()
        && let Some(io) = node.data.get("io")
    {
        if let Some(inputs) = io.get("inputs") {
            push_port_map_or_array(inputs, &mut ports.inputs);
        }
        if let Some(outputs) = io.get("outputs") {
            push_port_map_or_array(outputs, &mut ports.outputs);
        }
    }
    if ports.inputs.is_empty() && ports.outputs.is_empty() {
        if let Some(inputs) = node.data.get("inputs") {
            push_port_map_or_array(inputs, &mut ports.inputs);
        }
        if let Some(outputs) = node.data.get("outputs") {
            push_port_map_or_array(outputs, &mut ports.outputs);
        }
    }
    ports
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
        "output" | "preview" => {
            let ft = node
                .data
                .get("fieldType")
                .and_then(|v| serde_json::from_value::<FlowType>(v.clone()).ok())
                .or_else(|| {
                    node.data
                        .get("field")
                        .and_then(|f| f.get("type"))
                        .and_then(|v| serde_json::from_value::<FlowType>(v.clone()).ok())
                })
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
            ports = extract_stored_code_ports(node);
            // Contract-less code nodes (e.g. agent-authored Format 3 flows with only `{ code, label }`):
            // derive ports read-only from the JS/TS source, matching `flow-engine/src/doc.rs`.
            if ports.inputs.is_empty()
                && ports.outputs.is_empty()
                && let Some(code) = node.code()
                && !code.trim().is_empty()
            {
                ports = derive_code_node_ports_from_source(code);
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

    #[test]
    fn field_semantics_default_vs_canvas_value_when_and_name_validation() {
        let json = r#"{
            "id": "sem",
            "name": "Semantics",
            "format": 3,
            "nodes": [
                { "id": "addTower", "type": "input", "position": { "x": 0, "y": 0 }, "data": { "field": { "name": "addTower", "type": { "kind": "boolean", "default": true } } } },
                { "id": "towerHeight", "type": "input", "position": { "x": 0, "y": 100 }, "data": { "field": { "name": "towerHeight", "type": { "kind": "number", "min": 4, "max": 24, "default": 12 }, "when": { "field": "addTower", "is": true } } } }
            ],
            "edges": []
        }"#;
        let mut doc = FlowDocument::from_json_str(json).unwrap();

        // Name validation
        assert!(validate_field_name(&doc, "towerHeight", "tower_height_2").is_ok());
        assert!(validate_field_name(&doc, "towerHeight", "123bad").is_err());
        assert!(validate_field_name(&doc, "towerHeight", "bad-name").is_err());
        assert!(validate_field_name(&doc, "towerHeight", "addTower").is_err()); // duplicate!

        // Default vs canvasValue & `when` conditional visibility
        let vals = doc.effective_input_values();
        assert!(is_field_visible(&doc.find_node("towerHeight").unwrap().field().unwrap(), &vals));
        assert!(!doc.find_node("towerHeight").unwrap().is_overridden());

        doc.find_node_mut("addTower")
            .unwrap()
            .set_canvas_value(Value::Bool(false));
        assert!(doc.find_node("addTower").unwrap().is_overridden());
        let vals2 = doc.effective_input_values();
        assert!(!is_field_visible(&doc.find_node("towerHeight").unwrap().field().unwrap(), &vals2));

        // Promote canvas value to default
        assert!(doc.find_node_mut("addTower").unwrap().set_canvas_value_as_default());
        assert!(!doc.find_node("addTower").unwrap().is_overridden());
        assert_eq!(doc.find_node("addTower").unwrap().effective_value(), Some(Value::Bool(false)));

        // Add-Node template factory
        let new_block = create_node_from_template(&doc, NodeTemplate::InputBlock, 40.0, 200.0);
        assert_eq!(new_block.node_type, "input");
        assert!(matches!(new_block.field().unwrap().field_type, FlowType::Block { .. }));
    }

    #[test]
    fn code_node_port_authoring_and_source_sync() {
        let mut doc = FlowDocument {
            id: "ports".into(),
            name: "Ports".into(),
            format: 3,
            version: None,
            metadata: None,
            interface: None,
            nodes: vec![FlowNode {
                id: "c1".into(),
                node_type: "code".into(),
                position: FlowPosition::default(),
                data: serde_json::json!({
                    "label": "Sculpt",
                    "code": "const r = input.slider('radius', { min: 2, max: 32 });\nconst f = input.field('shape');\nreturn { schematic, summary: { blocks: 10 } };",
                    "contract": { "inputs": {}, "outputs": {} }
                }),
                extra: Default::default(),
            }],
            edges: vec![],
            extra: Default::default(),
        };

        let (added_in, added_out) = sync_code_node_ports_from_source(doc.find_node_mut("c1").unwrap());
        assert_eq!((added_in, added_out), (2, 2));
        let ports = extract_node_ports(doc.find_node("c1").unwrap());
        assert_eq!(ports.inputs.len(), 2);
        assert_eq!(ports.outputs.len(), 2);
        assert!(ports.inputs.iter().any(|p| p.id == "radius" && matches!(p.flow_type, FlowType::Number { .. })));
        assert!(ports.inputs.iter().any(|p| p.id == "shape" && matches!(p.flow_type, FlowType::Native { ref class_name } if class_name == "Field")));
        assert!(ports.outputs.iter().any(|p| p.id == "schematic" && matches!(p.flow_type, FlowType::Schematic { .. })));
        assert!(ports.outputs.iter().any(|p| p.id == "summary" && matches!(p.flow_type, FlowType::Object { .. })));

        // Re-syncing updates existing port types when code changes
        set_code_node_port(
            doc.find_node_mut("c1").unwrap(),
            true,
            "summary",
            flow_type_from_port_tag("field"),
        );
        doc.find_node_mut("c1").unwrap().data["code"] = serde_json::json!(
            "const r = input.string('radius');\nconst f = input.field('shape');\nreturn { schematic, summary: { blocks: 10 } };"
        );
        let (upd_in, upd_out) = sync_code_node_ports_from_source(doc.find_node_mut("c1").unwrap());
        assert_eq!((upd_in, upd_out), (1, 1));
        let ports_after = extract_node_ports(doc.find_node("c1").unwrap());
        assert!(ports_after.inputs.iter().any(|p| p.id == "radius" && matches!(p.flow_type, FlowType::String { .. })));
        assert!(ports_after.outputs.iter().any(|p| p.id == "summary" && matches!(p.flow_type, FlowType::Object { .. })));

        // Manual edit + remove prunes edges
        set_code_node_port(doc.find_node_mut("c1").unwrap(), false, "extra", flow_type_from_port_tag("block"));
        doc.edges.push(FlowEdge {
            id: "e1".into(),
            source: "in1".into(),
            source_handle: Some("output".into()),
            target: "c1".into(),
            target_handle: Some("extra".into()),
            extra: Default::default(),
        });
        remove_code_node_port(&mut doc, "c1", false, "extra");
        assert!(doc.edges.is_empty());
        assert!(!extract_node_ports(doc.find_node("c1").unwrap()).inputs.iter().any(|p| p.id == "extra"));
    }

    #[test]
    fn script_mode_sync_handles_add_rename_remove_kind_change_and_preserves_values() {
        // Start with a starter-pillar-style single-script flow containing 3 inputs + section interface
        let mut doc = FlowDocument {
            id: "pillar".into(),
            name: "Pillar".into(),
            format: 3,
            version: None,
            metadata: None,
            interface: Some(FlowInterface {
                version: 1,
                inputs: vec![InterfaceItem::Section {
                    section: FlowSection {
                        id: "sec-main".into(),
                        label: "Pillar Settings".into(),
                        description: None,
                        columns: None,
                        collapsed: None,
                        advanced: None,
                        emit_object: None,
                        bundle: None,
                        items: vec![
                            FieldRef { field: "height".into() },
                            FieldRef { field: "radius".into() },
                            FieldRef { field: "material".into() },
                        ],
                    },
                }],
                outputs: vec![InterfaceItem::Field(FieldRef { field: "out".into() })],
            }),
            nodes: vec![
                FlowNode {
                    id: "height".into(),
                    node_type: "input".into(),
                    position: FlowPosition { x: 40.0, y: 40.0 },
                    data: serde_json::json!({
                        "field": { "name": "height", "label": "Pillar height", "type": { "kind": "number", "min": 4, "max": 24, "step": 1, "integer": true, "default": 10 } },
                        "value": 18
                    }),
                    extra: Default::default(),
                },
                FlowNode {
                    id: "radius".into(),
                    node_type: "input".into(),
                    position: FlowPosition { x: 40.0, y: 160.0 },
                    data: serde_json::json!({
                        "field": { "name": "radius", "type": { "kind": "number", "min": 2, "max": 6, "default": 3 } },
                        "value": 5
                    }),
                    extra: Default::default(),
                },
                FlowNode {
                    id: "material".into(),
                    node_type: "input".into(),
                    position: FlowPosition { x: 40.0, y: 280.0 },
                    data: serde_json::json!({
                        "field": { "name": "material", "type": { "kind": "block", "default": "minecraft:stone_bricks" } },
                        "value": "minecraft:deepslate_bricks"
                    }),
                    extra: Default::default(),
                },
                FlowNode {
                    id: "build".into(),
                    node_type: "code".into(),
                    position: FlowPosition { x: 380.0, y: 100.0 },
                    data: serde_json::json!({
                        "label": "Build pillar",
                        "code": "const h = input.slider('height', { min: 4, max: 24, default: 10 });\nconst r = input.slider('radius', { min: 2, max: 6, default: 3 });\nconst m = input.block('material', 'minecraft:stone_bricks');\nreturn { schematic: Build.create('P') };",
                        "contract": { "inputs": { "height": { "kind": "number" }, "radius": { "kind": "number" }, "material": { "kind": "block" } }, "outputs": { "schematic": { "kind": "schematic" } } }
                    }),
                    extra: Default::default(),
                },
                FlowNode {
                    id: "out".into(),
                    node_type: "output".into(),
                    position: FlowPosition { x: 760.0, y: 100.0 },
                    data: serde_json::json!({ "label": "Schematic" }),
                    extra: Default::default(),
                },
            ],
            edges: vec![
                FlowEdge { id: "e-h".into(), source: "height".into(), target: "build".into(), source_handle: Some("output".into()), target_handle: Some("height".into()), extra: Default::default() },
                FlowEdge { id: "e-r".into(), source: "radius".into(), target: "build".into(), source_handle: Some("output".into()), target_handle: Some("radius".into()), extra: Default::default() },
                FlowEdge { id: "e-m".into(), source: "material".into(), target: "build".into(), source_handle: Some("output".into()), target_handle: Some("material".into()), extra: Default::default() },
                FlowEdge { id: "e-o".into(), source: "build".into(), target: "out".into(), source_handle: Some("schematic".into()), target_handle: Some("input".into()), extra: Default::default() },
            ],
            extra: Default::default(),
        };

        // 1. Keep `height` (with user value 18), rename `radius` -> `width`, remove `material`,
        //    add `value = input.schematic("value")`, and ignore commented-out input.
        doc.find_node_mut("build").unwrap().set_code(
            "// const fake = input.slider('fake', { min: 1, max: 5 });\nconst h = input.slider('height', { min: 4, max: 32, default: 10 });\nconst w = input.slider('width', { min: 2, max: 12, default: 4 });\nconst value = input.schematic(\"value\");\nreturn { schematic: Build.create('P') };".to_owned(),
        );
        let res = sync_script_inputs_from_source(&mut doc, "build");
        assert!(res.changed);
        assert!(res.added.contains(&"width".to_owned()));
        assert!(res.added.contains(&"value".to_owned()));
        assert!(res.removed.contains(&"radius".to_owned()));
        assert!(res.removed.contains(&"material".to_owned()));

        // Surviving `height` keeps user's value 18 & label, gets updated max=32.
        let h_node = doc.find_node("height").expect("height kept");
        assert_eq!(h_node.effective_value(), Some(serde_json::json!(18)));
        assert_eq!(h_node.field().unwrap().label.as_deref(), Some("Pillar height"));
        assert!(matches!(h_node.field().unwrap().field_type, FlowType::Number { max: Some(32.0), .. }));

        // Removed inputs + their edges + values are completely gone.
        assert!(doc.find_node("radius").is_none());
        assert!(doc.find_node("material").is_none());
        assert!(doc.find_node("fake").is_none());
        assert!(doc.edges.iter().all(|e| e.source != "radius" && e.source != "material"));

        // New `value` schematic input is a `file_input` node with FlowType::Schematic, wired to `build`.
        let v_node = doc.find_node("value").expect("value schematic node added");
        assert_eq!(v_node.node_type, "file_input");
        assert!(matches!(v_node.field().unwrap().field_type, FlowType::Schematic { .. }));
        assert!(doc.edges.iter().any(|e| e.source == "value" && e.target == "build" && e.target_handle.as_deref() == Some("value")));

        // 2. Changing kind of existing `height` from slider -> schematic drops old number value 18.
        doc.find_node_mut("build").unwrap().set_code(
            "const value = input.schematic(\"height\");\nreturn { schematic: Build.create('P') };".to_owned(),
        );
        let res2 = sync_script_inputs_from_source(&mut doc, "build");
        assert!(res2.changed);
        let h_as_schem = doc.find_node("height").expect("height node updated in place");
        assert_eq!(h_as_schem.node_type, "file_input");
        assert!(matches!(h_as_schem.field().unwrap().field_type, FlowType::Schematic { .. }));
        assert_eq!(h_as_schem.effective_value(), None, "incompatible number value must be cleared on kind change");

        // 3. Re-running with identical code is idempotent (`changed == false`) and round-trips JSON.
        let res3 = sync_script_inputs_from_source(&mut doc, "build");
        assert!(!res3.changed);
        let saved_json = doc.to_json_pretty().unwrap();
        let reloaded = FlowDocument::from_json_str(&saved_json).unwrap();
        assert_eq!(reloaded.nodes.iter().filter(|n| n.is_field_node()).count(), 1);
        assert!(matches!(reloaded.find_node("height").unwrap().field().unwrap().field_type, FlowType::Schematic { .. }));
    }

    #[test]
    fn contractless_code_nodes_derive_ports_from_source_without_mutating_node() {
        // 1. Agent-authored single-script flow (like MaterialKit / MeasureDoor): `{ code, label }` only,
        //    plus `"input"` (not `"file_input"`) with `type: { kind: "file" }`.
        let doc = FlowDocument::from_json_str(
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
                            "code": "const ev = input.event();\nconst file = input.file('file');\nconst kit = Build.create('Kit');\nconst chart = Image.create(10, 10);\nreturn { kit, chart, 'materials.csv': Table.toCsv([]), total_items: 42 };"
                        }
                    }
                ],
                "edges": [
                    { "id": "e1", "source": "file", "target": "kit", "sourceHandle": "output", "targetHandle": "file" }
                ]
            }"#,
        )
        .expect("parse contract-less doc");

        let file_node = doc.find_node("file").unwrap();
        let file_ports = extract_node_ports(file_node);
        assert_eq!(file_ports.outputs.len(), 1);
        assert_eq!(file_ports.outputs[0].id, "output");
        assert!(matches!(file_ports.outputs[0].flow_type, FlowType::File { .. }));

        let kit_node = doc.find_node("kit").unwrap();
        assert!(kit_node.data.get("contract").is_none(), "read-only open must not add contract");
        let kit_ports = extract_node_ports(kit_node);
        let in_ids: Vec<&str> = kit_ports.inputs.iter().map(|p| p.id.as_str()).collect();
        let out_ids: Vec<&str> = kit_ports.outputs.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(in_ids, vec!["file", "event"]);
        assert!(matches!(kit_ports.inputs[0].flow_type, FlowType::File { .. }));
        assert_eq!(out_ids, vec!["kit", "chart", "materials.csv", "total_items"]);
        assert!(matches!(kit_ports.outputs[0].flow_type, FlowType::Schematic { .. }));
        assert!(matches!(kit_ports.outputs[1].flow_type, FlowType::Image { .. }));
        assert!(matches!(kit_ports.outputs[2].flow_type, FlowType::String { .. }));

        // 2. Direct `data.inputs` / `data.outputs` arrays (Starter Sphere `bXO7xmGD9HI` shape)
        //    and `output` node with `data.field.type`.
        let sphere_doc = FlowDocument::from_json_str(
            r#"{
                "format": 3,
                "id": "starter-sphere",
                "name": "Starter Sphere",
                "nodes": [
                    {
                        "id": "code-build",
                        "type": "code",
                        "position": { "x": 300, "y": 0 },
                        "data": {
                            "label": "Build sphere",
                            "code": "const r = Number(radius ?? 10); return { schematic: Build.create('S') };",
                            "inputs": [
                                { "name": "radius", "type": { "kind": "number" } },
                                { "name": "block", "type": { "kind": "block" } }
                            ],
                            "outputs": [
                                { "name": "schematic", "type": { "kind": "schematic" } }
                            ]
                        }
                    },
                    {
                        "id": "out-schematic",
                        "type": "output",
                        "position": { "x": 640, "y": 0 },
                        "data": { "label": "schematic", "field": { "name": "schematic", "type": { "kind": "schematic" } } }
                    }
                ],
                "edges": [
                    { "id": "e-out", "source": "code-build", "target": "out-schematic", "sourceHandle": "schematic", "targetHandle": "value" }
                ]
            }"#,
        )
        .expect("parse starter sphere");
        let sp_ports = extract_node_ports(sphere_doc.find_node("code-build").unwrap());
        assert_eq!(
            sp_ports.inputs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["radius", "block"]
        );
        assert_eq!(
            sp_ports.outputs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["schematic"]
        );
        let out_ports = extract_node_ports(sphere_doc.find_node("out-schematic").unwrap());
        assert_eq!(out_ports.inputs.len(), 1);
        assert!(matches!(out_ports.inputs[0].flow_type, FlowType::Schematic { .. }));
    }
}
