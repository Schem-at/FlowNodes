//! Format 3 input validation & normalization (`validate_inputs`).
//!
//! Matches `@flow/core`'s two-pass validation semantics:
//! - Pass 1 (order-independent coercion BEFORE `when` checks): string numbers -> float;
//!   `0`/`1`/`"true"`/`"false"`/`"on"`/`"off"` -> bool.
//! - Pass 2 (interface order): default fallback -> `is_field_visible` (`when`) -> required
//!   check -> type, bounds, integer, enum, set, username, vec3, list, object, file, and
//!   palette normalization.

use crate::doc::{FieldWhen, FlowField, FlowType};
use crate::value::normalize_block_id;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub field: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct ValidationResult {
    pub ok: bool,
    pub values: Map<String, Value>,
    pub issues: Vec<ValidationIssue>,
}

/// Evaluate whether a field is visible given the current (coerced) input map.
pub fn is_field_visible(field: &FlowField, values: &Map<String, Value>) -> bool {
    let Some(when) = &field.when else {
        return true;
    };
    eval_when(when, values)
}

fn eval_when(when: &FieldWhen, values: &Map<String, Value>) -> bool {
    let actual = values.get(&when.field);
    if let Some(expected) = &when.is {
        match expected {
            Value::Array(arr) => {
                if !actual.is_some_and(|a| arr.iter().any(|e| json_eq_loose(a, e))) {
                    return false;
                }
            }
            _ => {
                if !actual.is_some_and(|a| json_eq_loose(a, expected)) {
                    return false;
                }
            }
        }
    }
    if let Some(forbidden) = &when.not {
        match forbidden {
            Value::Array(arr) => {
                if actual.is_some_and(|a| arr.iter().any(|e| json_eq_loose(a, e))) {
                    return false;
                }
            }
            _ => {
                if actual.is_some_and(|a| json_eq_loose(a, forbidden)) {
                    return false;
                }
            }
        }
    }
    true
}

fn json_eq_loose(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    if let (Some(na), Some(nb)) = (a.as_f64(), b.as_f64()) {
        return (na - nb).abs() < 1e-9;
    }
    false
}

/// Validate and normalize raw user inputs against a flow's `FlowField` interface.
pub fn validate_inputs(fields: &[FlowField], raw: &Map<String, Value>) -> ValidationResult {
    let mut values = raw.clone();
    let mut issues = Vec::new();

    // Pass 1: order-independent coercion BEFORE evaluating `when` visibility rules.
    for field in fields {
        if let Some(v) = values.get(&field.name).cloned() {
            let coerced = coerce_value(&field.field_type, v);
            values.insert(field.name.clone(), coerced);
        } else if let Some(def) = field_default(field) {
            values.insert(field.name.clone(), def);
        }
    }

    // Pass 2: validate each field in interface order, skipping hidden fields.
    for field in fields {
        let visible = is_field_visible(field, &values);
        if !visible {
            continue;
        }

        let current = values.get(&field.name).cloned();
        let val = match current {
            Some(v) if !v.is_null() => v,
            _ => match field_default(field) {
                Some(def) if !def.is_null() => {
                    values.insert(field.name.clone(), def.clone());
                    def
                }
                _ => {
                    if field.required.unwrap_or(false) {
                        issues.push(ValidationIssue {
                            field: field.name.clone(),
                            message: "is required".to_owned(),
                        });
                    }
                    continue;
                }
            },
        };

        let normalized = validate_typed_value(&field.name, &field.field_type, val, &mut issues);
        values.insert(field.name.clone(), normalized);
    }

    ValidationResult {
        ok: issues.is_empty(),
        values,
        issues,
    }
}

fn field_default(field: &FlowField) -> Option<Value> {
    if let Some(d) = &field.default
        && !d.is_null() {
            return Some(d.clone());
        }
    match &field.field_type {
        FlowType::Number { default, .. } => default.map(|n| serde_json::json!(n)),
        FlowType::String { default, .. } => default.clone().map(Value::String),
        FlowType::Boolean { default } => default.map(Value::Bool),
        FlowType::Enum { default, options, .. } => default.clone().or_else(|| options.first().cloned()),
        FlowType::Set { default, .. } => default.clone().map(|v| serde_json::json!(v)),
        FlowType::Block { default, .. } => default.clone().map(|b| Value::String(normalize_block_id(&b))),
        FlowType::Palette { default, .. } => default.clone(),
        FlowType::File { default, .. } => default.clone(),
        FlowType::Username { default } => default.clone().map(Value::String),
        FlowType::Vec3 { default } => default.map(|v| serde_json::json!([v[0], v[1], v[2]])),
        FlowType::List { default, .. } => default.clone().map(Value::Array),
        FlowType::Object { default, .. } => default.clone(),
        _ => None,
    }
}

fn coerce_value(ty: &FlowType, v: Value) -> Value {
    match ty {
        FlowType::Number { .. } => match &v {
            Value::String(s) => {
                if let Ok(n) = s.trim().parse::<f64>()
                    && n.is_finite() {
                        return serde_json::json!(n);
                    }
                v
            }
            _ => v,
        },
        FlowType::Boolean { .. } => match &v {
            Value::Number(n) => {
                if let Some(f) = n.as_f64() {
                    if f == 0.0 {
                        return Value::Bool(false);
                    }
                    if f == 1.0 {
                        return Value::Bool(true);
                    }
                }
                v
            }
            Value::String(s) => match s.trim().to_lowercase().as_str() {
                "true" | "1" | "on" => Value::Bool(true),
                "false" | "0" | "off" => Value::Bool(false),
                _ => v,
            },
            _ => v,
        },
        _ => v,
    }
}

fn validate_typed_value(
    name: &str,
    ty: &FlowType,
    val: Value,
    issues: &mut Vec<ValidationIssue>,
) -> Value {
    match ty {
        FlowType::Number {
            min, max, integer, ..
        } => {
            let Some(n) = val.as_f64().filter(|n| n.is_finite()) else {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be a finite number".to_owned(),
                });
                return val;
            };
            if integer.unwrap_or(false) && n.fract() != 0.0 {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be an integer".to_owned(),
                });
            }
            if let Some(lo) = min
                && n < *lo {
                    issues.push(ValidationIssue {
                        field: name.to_owned(),
                        message: format!("must be >= {lo}"),
                    });
                }
            if let Some(hi) = max
                && n > *hi {
                    issues.push(ValidationIssue {
                        field: name.to_owned(),
                        message: format!("must be <= {hi}"),
                    });
                }
            serde_json::json!(n)
        }
        FlowType::String { required, .. } => match val {
            Value::String(s) => {
                if required.unwrap_or(false) && s.trim().is_empty() {
                    issues.push(ValidationIssue {
                        field: name.to_owned(),
                        message: "must not be empty".to_owned(),
                    });
                }
                Value::String(s)
            }
            other => {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be a string".to_owned(),
                });
                other
            }
        },
        FlowType::Boolean { .. } => {
            if !val.is_boolean() {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be a boolean".to_owned(),
                });
            }
            val
        }
        FlowType::Enum { options, .. } => {
            if !options.is_empty() && !options.iter().any(|o| json_eq_loose(&val, o)) {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: format!("must be one of {:?}", options),
                });
            }
            val
        }
        FlowType::Set { options, .. } => match &val {
            Value::Array(items) => {
                for item in items {
                    let ok = item
                        .as_str()
                        .is_some_and(|s| options.is_empty() || options.iter().any(|o| o == s));
                    if !ok {
                        issues.push(ValidationIssue {
                            field: name.to_owned(),
                            message: format!("contains invalid option {item}"),
                        });
                    }
                }
                val
            }
            _ => {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be an array of options".to_owned(),
                });
                val
            }
        },
        FlowType::Block { .. } => match val {
            Value::String(s) => Value::String(normalize_block_id(&s)),
            other => {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be a block ID string".to_owned(),
                });
                other
            }
        },
        FlowType::Palette { .. } => match val {
            Value::String(preset) => serde_json::json!({
                "preset": preset,
                "include": [],
                "exclude": [],
                "replace": {}
            }),
            Value::Object(mut map) => {
                if !map.contains_key("preset") {
                    map.insert("preset".to_owned(), Value::String("solid".to_owned()));
                }
                if !map.contains_key("include") {
                    map.insert("include".to_owned(), Value::Array(Vec::new()));
                }
                if !map.contains_key("exclude") {
                    map.insert("exclude".to_owned(), Value::Array(Vec::new()));
                }
                if !map.contains_key("replace") {
                    map.insert("replace".to_owned(), Value::Object(Map::new()));
                }
                Value::Object(map)
            }
            other => {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be a palette object or preset name".to_owned(),
                });
                other
            }
        },
        FlowType::Username { .. } => match &val {
            Value::String(s) => {
                let trimmed = s.trim();
                let valid = trimmed.is_empty()
                    || ((3..=16).contains(&trimmed.len())
                        && trimmed
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_'));
                if !valid {
                    issues.push(ValidationIssue {
                        field: name.to_owned(),
                        message: "must be a valid 3-16 character Minecraft username".to_owned(),
                    });
                }
                Value::String(trimmed.to_owned())
            }
            _ => {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be a string username".to_owned(),
                });
                val
            }
        },
        FlowType::Vec3 { .. } => match &val {
            Value::Array(arr)
                if arr.len() == 3 && arr.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)) =>
            {
                val
            }
            Value::Object(obj)
                if obj.get("x").and_then(Value::as_f64).is_some()
                    && obj.get("y").and_then(Value::as_f64).is_some()
                    && obj.get("z").and_then(Value::as_f64).is_some() =>
            {
                serde_json::json!([
                    obj["x"].as_f64().unwrap(),
                    obj["y"].as_f64().unwrap(),
                    obj["z"].as_f64().unwrap(),
                ])
            }
            _ => {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be a [x, y, z] vector of 3 finite numbers".to_owned(),
                });
                val
            }
        },
        FlowType::File { max_bytes, .. } => {
            if let Some(limit) = max_bytes
                && let Some(size) = val.get("size").and_then(Value::as_u64)
                    && size > *limit {
                        issues.push(ValidationIssue {
                            field: name.to_owned(),
                            message: format!("exceeds maximum size of {limit} bytes"),
                        });
                    }
            val
        }
        FlowType::List { of, .. } => match val {
            Value::Array(items) => {
                if let Some(elem_ty) = of {
                    Value::Array(
                        items
                            .into_iter()
                            .enumerate()
                            .map(|(i, item)| {
                                validate_typed_value(
                                    &format!("{name}[{i}]"),
                                    elem_ty,
                                    item,
                                    issues,
                                )
                            })
                            .collect(),
                    )
                } else {
                    Value::Array(items)
                }
            }
            other => {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be a list".to_owned(),
                });
                other
            }
        },
        FlowType::Object { fields, .. } => match val {
            Value::Object(mut map) => {
                for (k, sub_ty) in fields {
                    if let Some(sub_v) = map.remove(k) {
                        let norm =
                            validate_typed_value(&format!("{name}.{k}"), sub_ty, sub_v, issues);
                        map.insert(k.clone(), norm);
                    }
                }
                Value::Object(map)
            }
            other => {
                issues.push(ValidationIssue {
                    field: name.to_owned(),
                    message: "must be an object".to_owned(),
                });
                other
            }
        },
        _ => val,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coerces_before_when_and_skips_hidden_validation() {
        let fields = vec![
            FlowField {
                name: "advanced".to_owned(),
                label: None,
                description: None,
                field_type: FlowType::Boolean {
                    default: Some(false),
                },
                required: None,
                default: Some(Value::Bool(false)),
                group: None,
                when: None,
            },
            FlowField {
                name: "detail".to_owned(),
                label: None,
                description: None,
                field_type: FlowType::Number {
                    min: Some(1.0),
                    max: Some(10.0),
                    step: None,
                    integer: Some(true),
                    default: None,
                    widget: None,
                },
                required: Some(true),
                default: None,
                group: None,
                when: Some(FieldWhen {
                    field: "advanced".to_owned(),
                    is: Some(Value::Bool(true)),
                    not: None,
                }),
            },
        ];

        // Hidden field (`advanced = "false"`) skips required validation.
        let mut raw = Map::new();
        raw.insert("advanced".to_owned(), Value::String("false".to_owned()));
        let res = validate_inputs(&fields, &raw);
        assert!(res.ok, "issues: {:?}", res.issues);
        assert_eq!(res.values["advanced"], Value::Bool(false));

        // Visible field (`advanced = "1"`) enforces bounds & integer coercion.
        let mut raw2 = Map::new();
        raw2.insert("advanced".to_owned(), Value::String("1".to_owned()));
        raw2.insert("detail".to_owned(), Value::String("7".to_owned()));
        let res2 = validate_inputs(&fields, &raw2);
        assert!(res2.ok, "issues: {:?}", res2.issues);
        assert_eq!(res2.values["advanced"], Value::Bool(true));
        assert_eq!(res2.values["detail"], serde_json::json!(7.0));
    }
}
