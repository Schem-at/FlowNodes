use serde_json::Value;
use std::collections::BTreeSet;

use crate::viewers::ViewerData;

/// Classify a JSON value into the richest structured viewer (`Table`, `Animation`, or `Json`).
pub fn viewer_from_json(value: &Value) -> ViewerData {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());

    // 1. Detect animation frame sequence (`{ frames: [...] }` or array of frame objects with `timeMs`/`blocks`)
    if let Some(frames) = value.get("frames").and_then(|v| v.as_array())
        && !frames.is_empty()
    {
        return ViewerData::Animation {
            frames: frames.clone(),
            summary: format!("{} animation frames", frames.len()),
        };
    }

    // 2. Detect homogeneous array of objects -> Table viewer
    if let Some(arr) = value.as_array()
        && !arr.is_empty()
        && arr.iter().all(|item| item.is_object())
    {
        let mut col_set = BTreeSet::new();
        for item in arr {
            if let Some(obj) = item.as_object() {
                for k in obj.keys() {
                    col_set.insert(k.clone());
                }
            }
        }
        if !col_set.is_empty() && col_set.len() <= 16 {
            let columns: Vec<String> = col_set.into_iter().collect();
            let rows: Vec<Vec<String>> = arr
                .iter()
                .take(200)
                .map(|item| {
                    let obj = item.as_object().unwrap();
                    columns
                        .iter()
                        .map(|c| match obj.get(c) {
                            None | Some(Value::Null) => "—".to_owned(),
                            Some(Value::String(s)) => s.clone(),
                            Some(other) => other.to_string(),
                        })
                        .collect()
                })
                .collect();
            return ViewerData::Table {
                columns,
                rows,
                raw_json: pretty,
            };
        }
    }

    // 3. Formatted JSON / scalar summary
    let summary = match value {
        Value::Object(map) => {
            let keys: Vec<&str> = map.keys().take(3).map(|s| s.as_str()).collect();
            format!("{{ {} }} ({} keys)", keys.join(", "), map.len())
        }
        Value::Array(arr) => format!("Array[{}]", arr.len()),
        Value::String(s) => format!("\"{}\"", s.chars().take(28).collect::<String>()),
        other => other.to_string(),
    };

    ViewerData::Json { pretty, summary }
}
