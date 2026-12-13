//! Format 3 Flow Document schema, interface normalization, and static TypeScript contract extraction.

use indexmap::IndexMap;
use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Argument, BindingPattern, CallExpression, Declaration, Expression, FunctionBody,
    ObjectPropertyKind, PropertyKey, Statement, TSInterfaceDeclaration, TSType, TSTypeAliasDeclaration,
    TSTypeLiteral, TSTypeName, TSSignature, UnaryOperator,
};
use oxc_parser::Parser;
use oxc_span::SourceType;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// A Format 3 Flow document.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowDocument {
    #[serde(default = "default_format")]
    pub format: u32,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub metadata: Option<Value>,
    #[serde(default)]
    pub nodes: Vec<FlowNode>,
    #[serde(default)]
    pub edges: Vec<FlowEdge>,
    #[serde(default)]
    pub interface: Option<FlowInterface>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_format() -> u32 {
    3
}

impl FlowDocument {
    pub fn from_json_str(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    /// Return the normalized public input fields (respecting `interface.inputs` layout order
    /// when present, and supplementing with any remaining non-constant `input`/`file_input` nodes).
    pub fn normalized_inputs(&self) -> Vec<FlowField> {
        let mut by_name: HashMap<String, FlowField> = HashMap::new();
        let mut node_order: Vec<String> = Vec::new();
        for node in &self.nodes {
            if !matches!(node.node_type.as_str(), "input" | "file_input") {
                continue;
            }
            if node.data_bool("isConstant").unwrap_or(false) {
                continue;
            }
            if let Some(field) = node.as_input_field()
                && !by_name.contains_key(&field.name) {
                    node_order.push(field.name.clone());
                    by_name.insert(field.name.clone(), field);
                }
        }

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(iface) = &self.interface {
            collect_interface_fields(&iface.inputs, &by_name, &mut seen, &mut out);
        }
        for name in node_order {
            if seen.insert(name.clone())
                && let Some(f) = by_name.get(&name) {
                    out.push(f.clone());
                }
        }
        out
    }

    pub fn node_by_id(&self, id: &str) -> Option<&FlowNode> {
        self.nodes.iter().find(|n| n.id == id)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FlowInterface {
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub inputs: Vec<Value>,
    #[serde(default)]
    pub outputs: Vec<Value>,
}

fn collect_interface_fields(
    items: &[Value],
    by_name: &HashMap<String, FlowField>,
    seen: &mut HashSet<String>,
    out: &mut Vec<FlowField>,
) {
    for item in items {
        if let Some(sec) = item.get("section") {
            if let Some(sub) = sec.get("items").and_then(Value::as_array) {
                collect_interface_fields(sub, by_name, seen, out);
            }
            continue;
        }
        if let Some(name) = item.get("field").and_then(Value::as_str) {
            if seen.insert(name.to_owned())
                && let Some(f) = by_name.get(name) {
                    out.push(f.clone());
                }
            continue;
        }
        if let Ok(f) = serde_json::from_value::<FlowField>(item.clone())
            && !f.name.is_empty() && seen.insert(f.name.clone()) {
                out.push(f);
            }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowNode {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    #[serde(default)]
    pub position: Option<Value>,
    #[serde(default)]
    pub data: Value,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl FlowNode {
    pub fn label(&self) -> String {
        self.data_str("label")
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.id.clone())
    }

    pub fn data_str(&self, key: &str) -> Option<&str> {
        self.data.get(key).and_then(|v| v.as_str())
    }

    pub fn data_bool(&self, key: &str) -> Option<bool> {
        self.data.get(key).and_then(|v| v.as_bool())
    }

    pub fn data_f64(&self, key: &str) -> Option<f64> {
        self.data.get(key).and_then(|v| v.as_f64())
    }

    pub fn data_val(&self, key: &str) -> Option<&Value> {
        self.data.get(key)
    }

    /// Extract the `FlowField` from an `input` or `file_input` node.
    pub fn as_input_field(&self) -> Option<FlowField> {
        if let Some(raw_field) = self.data.get("field")
            && let Ok(mut f) = serde_json::from_value::<FlowField>(raw_field.clone()) {
                if f.name.is_empty() {
                    f.name = self.id.clone();
                }
                return Some(f);
            }
        let name = self
            .data_str("name")
            .or_else(|| self.data_str("label"))
            .unwrap_or(&self.id)
            .to_owned();
        let ftype = if self.node_type == "file_input" {
            FlowType::File {
                accept: None,
                max_bytes: None,
                default: None,
            }
        } else if let Some(dt) = self.data_str("dataType") {
            flow_type_from_legacy_str(dt, self.data.get("value"))
        } else {
            FlowType::Unknown
        };
        Some(FlowField {
            name,
            label: self.data_str("label").map(ToOwned::to_owned),
            description: None,
            field_type: ftype,
            required: None,
            default: self.data.get("value").cloned(),
            group: None,
            when: None,
        })
    }

    /// Extract explicit or parsed `BlockContract` for a `code` / `script` node.
    pub fn code_contract(&self) -> BlockContract {
        if let Some(raw) = self.data.get("contract")
            && let Ok(c) = serde_json::from_value::<BlockContract>(raw.clone())
                && (!c.inputs.is_empty() || !c.outputs.is_empty()) {
                    return c;
                }
        if let Some(code) = self.data_str("code").or_else(|| self.data_str("script")) {
            return extract_script_contract(code);
        }
        BlockContract::default()
    }

    /// Extract subgraph (for `group`, `map`, `repeat`, or `branch` branches).
    pub fn subgraph(&self, key: &str) -> Option<FlowDocument> {
        let raw = self.data.get(key)?;
        serde_json::from_value::<FlowDocument>(raw.clone()).ok()
    }

    /// Extract boundary ports list (e.g. `groupInputs`, `groupOutputs`).
    pub fn boundary_ports(&self, key: &str) -> Vec<BoundaryPort> {
        self.data
            .get(key)
            .and_then(|v| serde_json::from_value::<Vec<BoundaryPort>>(v.clone()).ok())
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowEdge {
    #[serde(default)]
    pub id: Option<String>,
    pub source: String,
    pub target: String,
    #[serde(rename = "sourceHandle", default)]
    pub source_handle: Option<String>,
    #[serde(rename = "targetHandle", default)]
    pub target_handle: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoundaryPort {
    pub name: String,
    #[serde(default, alias = "internalNodeId")]
    pub node_id: Option<String>,
    #[serde(default, alias = "internalPort")]
    pub port: Option<String>,
    #[serde(default, rename = "type")]
    pub port_type: Option<FlowType>,
    #[serde(default)]
    pub default: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FieldWhen {
    pub field: String,
    #[serde(default)]
    pub is: Option<Value>,
    #[serde(default)]
    pub not: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowField {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "type", default)]
    pub field_type: FlowType,
    #[serde(default)]
    pub required: Option<bool>,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub when: Option<FieldWhen>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BlockContract {
    #[serde(default)]
    pub inputs: IndexMap<String, FlowType>,
    #[serde(default)]
    pub outputs: IndexMap<String, FlowType>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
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
        labels: Option<HashMap<String, String>>,
        #[serde(default)]
        default: Option<Value>,
    },
    Set {
        #[serde(default)]
        options: Vec<String>,
        #[serde(default)]
        labels: Option<HashMap<String, String>>,
        #[serde(default)]
        default: Option<Vec<String>>,
    },
    Block {
        #[serde(default)]
        default: Option<String>,
        #[serde(default)]
        tag: Option<String>,
        #[serde(default, rename = "blockKind")]
        block_kind: Option<String>,
    },
    Palette {
        #[serde(default)]
        default: Option<Value>,
        #[serde(default)]
        presets: Option<Vec<String>>,
    },
    File {
        #[serde(default)]
        accept: Option<Vec<String>>,
        #[serde(default, rename = "maxBytes")]
        max_bytes: Option<u64>,
        #[serde(default)]
        default: Option<Value>,
    },
    Username {
        #[serde(default)]
        default: Option<String>,
    },
    Vec3 {
        #[serde(default)]
        default: Option<[f64; 3]>,
    },
    List {
        #[serde(default)]
        of: Option<Box<FlowType>>,
        #[serde(default)]
        default: Option<Vec<Value>>,
    },
    Object {
        #[serde(default)]
        fields: IndexMap<String, FlowType>,
        #[serde(default)]
        default: Option<Value>,
    },
    Schematic,
    Image,
    Simulation,
    Animation,
    Native {
        #[serde(default, rename = "className")]
        class_name: Option<String>,
    },
    Binary,
    #[default]
    #[serde(other)]
    Unknown,
}

impl FlowType {
    /// Explicit default configured on this type, without synthesizing a fallback zero/false/stone.
    pub fn explicit_default_json_value(&self) -> Option<Value> {
        match self {
            FlowType::Number { default, .. } => default.map(|n| serde_json::json!(n)),
            FlowType::String { default, .. } => default.clone().map(Value::String),
            FlowType::Boolean { default } => default.map(Value::Bool),
            FlowType::Enum { default, .. } => default.clone(),
            FlowType::Set { default, .. } => default.clone().map(|v| serde_json::json!(v)),
            FlowType::Block { default, .. } => default.clone().map(Value::String),
            FlowType::Palette { default, .. } => default.clone(),
            FlowType::File { default, .. } => default.clone(),
            FlowType::Username { default } => default.clone().map(Value::String),
            FlowType::Vec3 { default } => default.map(|v| serde_json::json!([v[0], v[1], v[2]])),
            FlowType::List { default, .. } => default.clone().map(Value::Array),
            FlowType::Object { default, .. } => default.clone(),
            _ => None,
        }
    }

    /// Default fallback value for an unconnected input port of this type.
    pub fn default_json_value(&self) -> Value {
        match self {
            FlowType::Number { default, min, .. } => {
                let n = default.or(*min).unwrap_or(0.0);
                serde_json::json!(n)
            }
            FlowType::String { default, .. } => Value::String(default.clone().unwrap_or_default()),
            FlowType::Boolean { default } => Value::Bool(default.unwrap_or(false)),
            FlowType::Enum {
                options, default, ..
            } => default
                .clone()
                .or_else(|| options.first().cloned())
                .unwrap_or(Value::Null),
            FlowType::Set { default, .. } => {
                serde_json::json!(default.clone().unwrap_or_default())
            }
            FlowType::Block { default, .. } => Value::String(
                default
                    .clone()
                    .unwrap_or_else(|| "minecraft:stone".to_owned()),
            ),
            FlowType::Palette { default, .. } => default.clone().unwrap_or_else(|| {
                serde_json::json!({
                    "preset": "solid",
                    "include": [],
                    "exclude": [],
                    "replace": {}
                })
            }),
            FlowType::File { default, .. } => default.clone().unwrap_or(Value::Null),
            FlowType::Username { default } => Value::String(default.clone().unwrap_or_default()),
            FlowType::Vec3 { default } => {
                let v = default.unwrap_or([0.0, 0.0, 0.0]);
                serde_json::json!([v[0], v[1], v[2]])
            }
            FlowType::List { default, .. } => {
                Value::Array(default.clone().unwrap_or_default())
            }
            FlowType::Object { default, .. } => {
                default.clone().unwrap_or_else(|| Value::Object(Map::new()))
            }
            _ => Value::Null,
        }
    }
}

fn flow_type_from_legacy_str(dt: &str, value: Option<&Value>) -> FlowType {
    match dt.to_lowercase().as_str() {
        "number" | "int" | "float" => FlowType::Number {
            min: None,
            max: None,
            step: None,
            integer: Some(dt.eq_ignore_ascii_case("int")),
            default: value.and_then(|v| v.as_f64()),
            widget: None,
        },
        "string" | "text" => FlowType::String {
            default: value.and_then(|v| v.as_str()).map(ToOwned::to_owned),
            multiline: None,
            required: None,
        },
        "boolean" | "bool" => FlowType::Boolean {
            default: value.and_then(|v| v.as_bool()),
        },
        "block" => FlowType::Block {
            default: value.and_then(|v| v.as_str()).map(ToOwned::to_owned),
            tag: None,
            block_kind: None,
        },
        "palette" => FlowType::Palette {
            default: value.cloned(),
            presets: None,
        },
        "file" => FlowType::File {
            accept: None,
            max_bytes: None,
            default: value.cloned(),
        },
        "schematic" | "build" => FlowType::Schematic,
        "image" => FlowType::Image,
        _ => FlowType::Unknown,
    }
}

/// Calling convention detected in a Format 3 `code`/`script` node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeEntryKind {
    /// `function generate(inputs)` — single object-bag parameter (or 0 params).
    GenerateBag { is_async: bool },
    /// `function generate(a, b, c)` — positional parameters mapped by name.
    GeneratePositional { params: Vec<String>, is_async: bool },
    /// Simple script body with `input.*` helpers and top-level `return`.
    SimpleScript,
}

/// Detect whether a `code` node defines `function generate(...)` (bag vs positional) or is a simple script.
pub fn detect_code_entry(source: &str) -> CodeEntryKind {
    let allocator = Allocator::default();
    let source_type = SourceType::ts();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    for stmt in &parsed.program.body {
        let func = match stmt {
            Statement::FunctionDeclaration(f) => Some(f.as_ref()),
            Statement::ExportDefaultDeclaration(e) => match &e.declaration {
                oxc_ast::ast::ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                    Some(f.as_ref())
                }
                _ => None,
            },
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::FunctionDeclaration(f) => Some(f.as_ref()),
                _ => None,
            },
            _ => None,
        };
        if let Some(f) = func {
            let is_generate = f
                .id
                .as_ref()
                .is_some_and(|id| id.name.as_str() == "generate");
            if is_generate {
                let param_names: Vec<String> = f
                    .params
                    .items
                    .iter()
                    .filter_map(|p| match &p.pattern {
                        BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                        BindingPattern::AssignmentPattern(a) => match &a.left {
                            BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect();
                if param_names.is_empty() {
                    return CodeEntryKind::GenerateBag {
                        is_async: f.r#async,
                    };
                }
                if param_names.len() == 1 {
                    let first = param_names[0].as_str();
                    // Check if typed as `Inputs` or named `inputs`/`input`/`args`/`params`
                    let is_bag_type = f.params.items[0].type_annotation.as_ref().is_some_and(|ta| {
                        matches!(&ta.type_annotation, TSType::TSTypeReference(r) if matches!(&r.type_name, TSTypeName::IdentifierReference(id) if id.name.as_str() == "Inputs"))
                            || matches!(&ta.type_annotation, TSType::TSTypeLiteral(_))
                    });
                    if is_bag_type
                        || matches!(first, "inputs" | "input" | "params" | "args" | "props")
                        || matches!(
                            f.params.items[0].pattern,
                            BindingPattern::ObjectPattern(_)
                        )
                    {
                        return CodeEntryKind::GenerateBag {
                            is_async: f.r#async,
                        };
                    }
                    return CodeEntryKind::GeneratePositional {
                        params: param_names,
                        is_async: f.r#async,
                    };
                }
                return CodeEntryKind::GeneratePositional {
                    params: param_names,
                    is_async: f.r#async,
                };
            }
        }
    }
    CodeEntryKind::SimpleScript
}

/// Extract a static `BlockContract` from a TypeScript/JavaScript code node using `oxc_parser`.
pub fn extract_script_contract(source: &str) -> BlockContract {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    let mut contract = BlockContract::default();

    // Convention A: `type Inputs = { ... }` / `interface Inputs { ... }` and `Outputs`.
    for stmt in &parsed.program.body {
        match stmt {
            Statement::TSTypeAliasDeclaration(decl) => {
                extract_type_alias(decl, &mut contract);
            }
            Statement::TSInterfaceDeclaration(decl) => {
                extract_interface(decl, &mut contract);
            }
            Statement::ExportDeclaration(exp) => match &exp.declaration {
                Declaration::TSTypeAliasDeclaration(decl) => {
                    extract_type_alias(decl, &mut contract);
                }
                Declaration::TSInterfaceDeclaration(decl) => {
                    extract_interface(decl, &mut contract);
                }
                _ => {}
            },
            _ => {}
        }
    }

    // Convention B: scan `input.<kind>(name, ...)` calls if no Inputs type was declared.
    if contract.inputs.is_empty() {
        scan_input_calls(&parsed.program.body, &mut contract.inputs);
    }

    contract
}

fn extract_type_alias(decl: &TSTypeAliasDeclaration<'_>, contract: &mut BlockContract) {
    let name = decl.id.name.as_str();
    if let TSType::TSTypeLiteral(lit) = &decl.type_annotation {
        if name == "Inputs" {
            extract_type_literal_fields(lit, &mut contract.inputs);
        } else if name == "Outputs" {
            extract_type_literal_fields(lit, &mut contract.outputs);
        }
    }
}

fn extract_interface(decl: &TSInterfaceDeclaration<'_>, contract: &mut BlockContract) {
    let name = decl.id.name.as_str();
    let target = if name == "Inputs" {
        &mut contract.inputs
    } else if name == "Outputs" {
        &mut contract.outputs
    } else {
        return;
    };
    for sig in &decl.body.body {
        if let TSSignature::TSPropertySignature(prop) = sig
            && let Some(key) = prop_key_name(&prop.key) {
                let ft = prop
                    .type_annotation
                    .as_ref()
                    .map(|ta| ts_type_to_flow_type(&ta.type_annotation))
                    .unwrap_or(FlowType::Unknown);
                target.insert(key, ft);
            }
    }
}

fn extract_type_literal_fields(
    lit: &TSTypeLiteral<'_>,
    target: &mut IndexMap<String, FlowType>,
) {
    for sig in &lit.members {
        if let TSSignature::TSPropertySignature(prop) = sig
            && let Some(key) = prop_key_name(&prop.key) {
                let ft = prop
                    .type_annotation
                    .as_ref()
                    .map(|ta| ts_type_to_flow_type(&ta.type_annotation))
                    .unwrap_or(FlowType::Unknown);
                target.insert(key, ft);
            }
    }
}

fn prop_key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StringLiteral(s) => Some(s.value.display().to_string()),
        _ => None,
    }
}

fn ts_type_to_flow_type(ty: &TSType<'_>) -> FlowType {
    match ty {
        TSType::TSNumberKeyword(_) => FlowType::Number {
            min: None,
            max: None,
            step: None,
            integer: None,
            default: None,
            widget: None,
        },
        TSType::TSStringKeyword(_) => FlowType::String {
            default: None,
            multiline: None,
            required: None,
        },
        TSType::TSBooleanKeyword(_) => FlowType::Boolean { default: None },
        TSType::TSTypeReference(r) => {
            if let TSTypeName::IdentifierReference(id) = &r.type_name {
                match id.name.as_str() {
                    "Build" | "Schematic" => FlowType::Schematic,
                    "Image" => FlowType::Image,
                    "Field" | "RustField" => FlowType::Native {
                        class_name: Some("Field".to_owned()),
                    },
                    "Grid" | "Grid2D" | "RustGrid" => FlowType::Native {
                        class_name: Some("Grid2D".to_owned()),
                    },
                    "Material" => FlowType::Native {
                        class_name: Some("Material".to_owned()),
                    },
                    "Palette" => FlowType::Palette {
                        default: None,
                        presets: None,
                    },
                    "Sim" | "Simulation" => FlowType::Simulation,
                    "BuildAnimation" | "Animation" => FlowType::Animation,
                    "Block" => FlowType::Block {
                        default: None,
                        tag: None,
                        block_kind: None,
                    },
                    "Slider" => FlowType::Number {
                        min: None,
                        max: None,
                        step: None,
                        integer: None,
                        default: None,
                        widget: Some("slider".to_owned()),
                    },
                    "Toggle" => FlowType::Boolean { default: None },
                    "TextField" => FlowType::String {
                        default: None,
                        multiline: None,
                        required: None,
                    },
                    _ => FlowType::Unknown,
                }
            } else {
                FlowType::Unknown
            }
        }
        TSType::TSUnionType(u) => {
            let mut opts = Vec::new();
            for item in &u.types {
                if let TSType::TSLiteralType(lit) = item {
                    match &lit.literal {
                        oxc_ast::ast::TSLiteral::StringLiteral(s) => {
                            opts.push(Value::String(s.value.display().to_string()));
                        }
                        oxc_ast::ast::TSLiteral::NumericLiteral(n) => {
                            opts.push(serde_json::json!(n.value));
                        }
                        _ => {}
                    }
                }
            }
            if !opts.is_empty() {
                let default = opts.first().cloned();
                FlowType::Enum {
                    options: opts,
                    labels: None,
                    default,
                }
            } else {
                FlowType::Unknown
            }
        }
        _ => FlowType::Unknown,
    }
}

fn scan_input_calls(stmts: &[Statement<'_>], out: &mut IndexMap<String, FlowType>) {
    for stmt in stmts {
        match stmt {
            Statement::VariableDeclaration(decl) => {
                for d in &decl.declarations {
                    if let Some(init) = &d.init {
                        scan_expr_for_input(init, out);
                    }
                }
            }
            Statement::ExpressionStatement(e) => scan_expr_for_input(&e.expression, out),
            Statement::ReturnStatement(r) => {
                if let Some(arg) = &r.argument {
                    scan_expr_for_input(arg, out);
                }
            }
            Statement::BlockStatement(b) => scan_input_calls(&b.body, out),
            Statement::IfStatement(i) => {
                scan_expr_for_input(&i.test, out);
                scan_input_calls(std::slice::from_ref(&i.consequent), out);
                if let Some(alt) = &i.alternate {
                    scan_input_calls(std::slice::from_ref(alt), out);
                }
            }
            Statement::FunctionDeclaration(f) => {
                if let Some(body) = &f.body {
                    scan_fn_body(body, out);
                }
            }
            _ => {}
        }
    }
}

fn scan_fn_body(body: &FunctionBody<'_>, out: &mut IndexMap<String, FlowType>) {
    scan_input_calls(&body.statements, out);
}

fn scan_expr_for_input(expr: &Expression<'_>, out: &mut IndexMap<String, FlowType>) {
    if let Expression::CallExpression(call) = expr {
        try_record_input_call(call, out);
        for arg in &call.arguments {
            if let Some(e) = arg.as_expression() {
                scan_expr_for_input(e, out);
            }
        }
    } else if let Expression::AwaitExpression(a) = expr {
        scan_expr_for_input(&a.argument, out);
    } else if let Expression::ParenthesizedExpression(p) = expr {
        scan_expr_for_input(&p.expression, out);
    } else if let Expression::BinaryExpression(b) = expr {
        scan_expr_for_input(&b.left, out);
        scan_expr_for_input(&b.right, out);
    } else if let Expression::LogicalExpression(l) = expr {
        scan_expr_for_input(&l.left, out);
        scan_expr_for_input(&l.right, out);
    } else if let Expression::ConditionalExpression(c) = expr {
        scan_expr_for_input(&c.test, out);
        scan_expr_for_input(&c.consequent, out);
        scan_expr_for_input(&c.alternate, out);
    } else if let Expression::ArrayExpression(a) = expr {
        for elem in &a.elements {
            if let Some(e) = elem.as_expression() {
                scan_expr_for_input(e, out);
            }
        }
    } else if let Expression::ObjectExpression(o) = expr {
        for prop in &o.properties {
            if let ObjectPropertyKind::ObjectProperty(p) = prop {
                scan_expr_for_input(&p.value, out);
            }
        }
    }
}

fn expr_to_json(expr: &Expression<'_>) -> Option<Value> {
    match expr {
        Expression::NumericLiteral(n) => Some(serde_json::json!(n.value)),
        Expression::UnaryExpression(u) => match (&u.operator, &u.argument) {
            (UnaryOperator::UnaryNegation, Expression::NumericLiteral(n)) => {
                Some(serde_json::json!(-n.value))
            }
            (UnaryOperator::UnaryPlus, Expression::NumericLiteral(n)) => {
                Some(serde_json::json!(n.value))
            }
            _ => None,
        },
        Expression::StringLiteral(s) => Some(Value::String(s.value.display().to_string())),
        Expression::TemplateLiteral(t) if t.expressions.is_empty() => {
            let mut s = String::new();
            for q in &t.quasis {
                if let Some(cooked) = &q.value.cooked {
                    s.push_str(&cooked.display().to_string());
                } else {
                    s.push_str(q.value.raw.as_str());
                }
            }
            Some(Value::String(s))
        }
        Expression::BooleanLiteral(b) => Some(Value::Bool(b.value)),
        Expression::NullLiteral(_) => Some(Value::Null),
        Expression::ParenthesizedExpression(p) => expr_to_json(&p.expression),
        Expression::ArrayExpression(a) => {
            let mut items = Vec::with_capacity(a.elements.len());
            for elem in &a.elements {
                let e = elem.as_expression()?;
                items.push(expr_to_json(e)?);
            }
            Some(Value::Array(items))
        }
        Expression::ObjectExpression(o) => {
            let mut map = Map::new();
            for prop in &o.properties {
                if let ObjectPropertyKind::ObjectProperty(p) = prop
                    && let Some(key) = prop_key_name(&p.key)
                    && let Some(val) = expr_to_json(&p.value)
                {
                    map.insert(key, val);
                }
            }
            Some(Value::Object(map))
        }
        _ => None,
    }
}

fn arg_to_json(arg: Option<&Argument<'_>>) -> Option<Value> {
    arg?.as_expression().and_then(expr_to_json)
}

fn arg_opt_prop(arg: Option<&Argument<'_>>, key: &str) -> Option<Value> {
    let Expression::ObjectExpression(o) = arg?.as_expression()? else {
        return None;
    };
    for prop in &o.properties {
        if let ObjectPropertyKind::ObjectProperty(p) = prop
            && prop_key_name(&p.key).as_deref() == Some(key)
        {
            return expr_to_json(&p.value);
        }
    }
    None
}

fn json_to_vec3(v: &Value) -> Option<[f64; 3]> {
    let arr = v.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?])
}

fn try_record_input_call(call: &CallExpression<'_>, out: &mut IndexMap<String, FlowType>) {
    let Expression::StaticMemberExpression(mem) = &call.callee else {
        return;
    };
    let Expression::Identifier(obj) = &mem.object else {
        return;
    };
    if obj.name.as_str() != "input" {
        return;
    }
    let method = mem.property.name.as_str();
    if method == "event" {
        let first = call.arguments.first();
        let (name, default) = match first {
            Some(Argument::StringLiteral(name_lit)) => (
                name_lit.value.display().to_string(),
                arg_to_json(call.arguments.get(1)),
            ),
            Some(_) => ("event".to_owned(), arg_to_json(first)),
            None => ("event".to_owned(), None),
        };
        if !out.contains_key(&name) {
            out.insert(
                name,
                FlowType::Object {
                    fields: IndexMap::new(),
                    default,
                },
            );
        }
        return;
    }
    let Some(first_arg) = call.arguments.first() else {
        return;
    };
    let Argument::StringLiteral(name_lit) = first_arg else {
        return;
    };
    let name = name_lit.value.display().to_string();
    if out.contains_key(&name) {
        return;
    }
    let second = call.arguments.get(1);
    let third = call.arguments.get(2);
    let ft = match method {
        "slider" => {
            let min = arg_opt_prop(second, "min").and_then(|v| v.as_f64());
            let max = arg_opt_prop(second, "max").and_then(|v| v.as_f64());
            let step = arg_opt_prop(second, "step").and_then(|v| v.as_f64());
            let integer = arg_opt_prop(second, "integer").and_then(|v| v.as_bool());
            let default = arg_opt_prop(second, "default")
                .and_then(|v| v.as_f64())
                .or_else(|| arg_to_json(second).and_then(|v| v.as_f64()));
            FlowType::Number {
                min,
                max,
                step,
                integer,
                default,
                widget: Some("slider".to_owned()),
            }
        }
        "number" | "int" | "float" => {
            let min = arg_opt_prop(second, "min").and_then(|v| v.as_f64());
            let max = arg_opt_prop(second, "max").and_then(|v| v.as_f64());
            let step = arg_opt_prop(second, "step").and_then(|v| v.as_f64());
            let integer = if method == "int" {
                Some(true)
            } else {
                arg_opt_prop(second, "integer").and_then(|v| v.as_bool())
            };
            let default = arg_opt_prop(second, "default")
                .and_then(|v| v.as_f64())
                .or_else(|| arg_to_json(second).and_then(|v| v.as_f64()));
            FlowType::Number {
                min,
                max,
                step,
                integer,
                default,
                widget: None,
            }
        }
        "text" | "string" => {
            let default = arg_opt_prop(second, "default")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .or_else(|| arg_to_json(second).and_then(|v| v.as_str().map(ToOwned::to_owned)));
            let multiline = arg_opt_prop(second, "multiline").and_then(|v| v.as_bool());
            let required = arg_opt_prop(second, "required").and_then(|v| v.as_bool());
            FlowType::String {
                default,
                multiline,
                required,
            }
        }
        "toggle" | "bool" | "boolean" => {
            let default = arg_opt_prop(second, "default")
                .and_then(|v| v.as_bool())
                .or_else(|| arg_to_json(second).and_then(|v| v.as_bool()));
            FlowType::Boolean { default }
        }
        "choice" | "select" | "enum" => {
            let options = arg_to_json(second)
                .and_then(|v| v.as_array().cloned())
                .or_else(|| arg_opt_prop(second, "options").and_then(|v| v.as_array().cloned()))
                .unwrap_or_default();
            let default = arg_to_json(third)
                .or_else(|| arg_opt_prop(second, "default"))
                .filter(|v| !v.is_null());
            FlowType::Enum {
                options,
                labels: None,
                default,
            }
        }
        "block" => {
            let default = arg_opt_prop(second, "default")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .or_else(|| arg_to_json(second).and_then(|v| v.as_str().map(ToOwned::to_owned)));
            let tag = arg_opt_prop(second, "tag").and_then(|v| v.as_str().map(ToOwned::to_owned));
            let block_kind = arg_opt_prop(second, "blockKind")
                .or_else(|| arg_opt_prop(second, "block_kind"))
                .and_then(|v| v.as_str().map(ToOwned::to_owned));
            FlowType::Block {
                default,
                tag,
                block_kind,
            }
        }
        "palette" => {
            let default = arg_opt_prop(second, "default").or_else(|| {
                arg_opt_prop(second, "preset")
                    .and_then(|v| v.as_str().map(ToOwned::to_owned))
                    .map(|preset| {
                        serde_json::json!({
                            "preset": preset,
                            "include": [],
                            "exclude": [],
                            "replace": {}
                        })
                    })
            });
            FlowType::Palette {
                default,
                presets: None,
            }
        }
        "file" => {
            let accept = arg_opt_prop(second, "accept").and_then(|v| {
                v.as_array().map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                        .collect()
                })
            });
            let max_bytes = arg_opt_prop(second, "maxBytes")
                .or_else(|| arg_opt_prop(second, "max_bytes"))
                .and_then(|v| v.as_u64());
            FlowType::File {
                accept,
                max_bytes,
                default: None,
            }
        }
        "username" => {
            let default = arg_opt_prop(second, "default")
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .or_else(|| arg_to_json(second).and_then(|v| v.as_str().map(ToOwned::to_owned)));
            FlowType::Username { default }
        }
        "vec3" => {
            let default = arg_opt_prop(second, "default")
                .and_then(|v| json_to_vec3(&v))
                .or_else(|| arg_to_json(second).and_then(|v| json_to_vec3(&v)));
            FlowType::Vec3 { default }
        }
        "build" | "schematic" => FlowType::Schematic,
        "grid" => FlowType::Native {
            class_name: Some("Grid2D".to_owned()),
        },
        "field" => FlowType::Native {
            class_name: Some("Field".to_owned()),
        },
        "image" => FlowType::Image,
        _ => FlowType::Unknown,
    };
    out.insert(name, ft);
}
