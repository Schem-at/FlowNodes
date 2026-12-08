//! Platform Host Abstraction for `flow-studio` (Native Desktop + Web `gpui_web` WASM).
//!
//! - On native targets (`not(target_arch = "wasm32")`), wraps local filesystem I/O, sample
//!   discovery, and the CLI runner.
//! - On WebAssembly (`target_arch = "wasm32"`), implements the exact `window.__FLOW_BRIDGE__`
//!   JS ↔ WASM contract (`window.parent.__FLOW_BRIDGE__ ?? window.__FLOW_BRIDGE__`) so
//!   `flow-studio` embeds seamlessly inside the Flow web SPA iframe.

use serde_json::{Map, Value};
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::sync::Arc;

use crate::bundle::load_flow_bytes;
use crate::flow_doc::FlowDocument;

#[derive(Clone, Debug)]
pub struct SampleEntry {
    pub id: String,
    pub name: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct InitialContext {
    pub flow: FlowDocument,
    pub active_sample_id: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub source_path: Option<PathBuf>,
    pub flow_id: Option<String>,
    pub can_edit: Option<bool>,
    pub samples: Vec<SampleEntry>,
    pub status: Option<String>,
    /// Optional URL for Minecraft texture resource pack zip (defaults to `"/pack.zip"`; empty string disables fetch).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub resource_pack_url: Option<String>,
    /// Optional host theme mode (`"dark"` or `"light"`).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub theme: Option<String>,
    /// Optional host color overrides map (`{ bgApp: "#...", bgPanel: "#...", ... }`).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub theme_colors: Option<Map<String, Value>>,
}

/// Maximum size of a user-picked input file in the browser editor.
/// Checked on the JS `Uint8Array` length *before* copying bytes into WASM memory,
/// matching `flow-engine`'s default `max_asset_bytes` (16 MiB).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const MAX_PICKED_FILE_BYTES: usize = 16 * 1024 * 1024;

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Clone, Debug)]
pub struct FileInputPayload {
    pub field_name: String,
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Clone, Debug)]
pub struct PickedFile {
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Clone, Debug)]
pub struct SaveOutcome {
    pub ok: bool,
    pub flow_id: Option<String>,
    pub mode: Option<String>,
    pub message: String,
}

pub fn is_web() -> bool {
    cfg!(target_arch = "wasm32")
}

/// Collect all non-file field inputs from `flow` into a JSON object string `{ [fieldName]: value }`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn collect_inputs_json(flow: &FlowDocument) -> String {
    let mut map = Map::new();
    for node in &flow.nodes {
        if node.is_field_node()
            && let Some(field) = node.field()
            && node.input_file_path().is_none()
            && let Some(val) = node.effective_value()
        {
            map.insert(field.name, val);
        }
    }
    serde_json::to_string(&Value::Object(map)).unwrap_or_else(|_| "{}".to_owned())
}

/// Built-in Format-3 starter flow used when running `/studio/index.html` standalone
/// without `window.parent.__FLOW_BRIDGE__`, or if initial load fails.
pub fn builtin_starter_flow() -> FlowDocument {
    const STARTER_JSON: &str = r##"{
  "format": 3,
  "id": "starter-sphere",
  "name": "Starter Sphere",
  "meta": {
    "description": "Minimal starter Flow format-3 graph (standalone fallback)."
  },
  "interface": {
    "inputs": [
      {
        "section": {
          "id": "sec-settings",
          "label": "Settings",
          "items": [
            { "field": "in-radius" },
            { "field": "in-block" }
          ]
        }
      }
    ],
    "outputs": [
      { "field": "out-schematic" }
    ]
  },
  "nodes": [
    {
      "id": "in-radius",
      "type": "input",
      "position": { "x": 60, "y": 140 },
      "data": {
        "field": {
          "name": "radius",
          "label": "Sphere radius",
          "type": {
            "kind": "number",
            "min": 4,
            "max": 24,
            "step": 1,
            "integer": true,
            "default": 10,
            "widget": "slider"
          }
        }
      }
    },
    {
      "id": "in-block",
      "type": "input",
      "position": { "x": 60, "y": 240 },
      "data": {
        "field": {
          "name": "block",
          "label": "Block",
          "type": {
            "kind": "block",
            "default": "minecraft:light_blue_concrete"
          }
        }
      }
    },
    {
      "id": "code-build",
      "type": "code",
      "position": { "x": 420, "y": 160 },
      "data": {
        "label": "Build sphere",
        "inputs": [
          { "name": "radius", "type": { "kind": "number" } },
          { "name": "block", "type": { "kind": "block" } }
        ],
        "outputs": [
          { "name": "schematic", "type": { "kind": "schematic" } }
        ],
        "code": "const r = Number(radius ?? 10);\nconst s = new Schematic(r * 2 + 1, r * 2 + 1, r * 2 + 1);\nconst blk = String(block || 'minecraft:light_blue_concrete');\nfor (let x = -r; x <= r; x++) {\n  for (let y = -r; y <= r; y++) {\n    for (let z = -r; z <= r; z++) {\n      if (x*x + y*y + z*z <= r*r) s.setBlock(x + r, y + r, z + r, blk);\n    }\n  }\n}\nreturn { schematic: s };"
      }
    },
    {
      "id": "out-schematic",
      "type": "output",
      "position": { "x": 760, "y": 170 },
      "data": {
        "label": "schematic",
        "field": {
          "name": "schematic",
          "label": "schematic",
          "type": { "kind": "schematic" }
        }
      }
    }
  ],
  "edges": [
    {
      "id": "e-rad",
      "source": "in-radius",
      "sourceHandle": "value",
      "target": "code-build",
      "targetHandle": "radius"
    },
    {
      "id": "e-blk",
      "source": "in-block",
      "sourceHandle": "value",
      "target": "code-build",
      "targetHandle": "block"
    },
    {
      "id": "e-out",
      "source": "code-build",
      "sourceHandle": "schematic",
      "target": "out-schematic",
      "targetHandle": "value"
    }
  ]
}"##;
    load_flow_bytes(STARTER_JSON.as_bytes()).expect("built-in starter flow must be valid format-3")
}

// ---------------------------------------------------------------------------
// Native Desktop Host Implementation
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
fn native_sample_flows_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FLOW_SAMPLES_DIR") {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    for rel in ["crates/flow-engine/tests/fixtures/flows", "flows"] {
        let p = PathBuf::from(rel);
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
pub fn discover_native_samples() -> Vec<SampleEntry> {
    let Some(dir) = native_sample_flows_dir() else {
        return Vec::new();
    };
    let preferred = [
        "sdf-playground.json",
        "island-cabin-builder.json",
        "build-animation.json",
        "circuit-lab.json",
        "skin-statue.json",
    ];
    let mut out = Vec::new();
    for name in preferred {
        let p = dir.join(name);
        if p.exists() {
            let short = name.trim_end_matches(".json").to_owned();
            out.push(SampleEntry {
                id: short.clone(),
                name: short,
                path: Some(p),
            });
        }
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
pub fn load_native_initial_context(initial_path: PathBuf) -> InitialContext {
    let samples = discover_native_samples();
    let flow = std::fs::read(&initial_path)
        .ok()
        .and_then(|bytes| load_flow_bytes(&bytes).ok())
        .unwrap_or_else(builtin_starter_flow);

    let active_sample_id = samples
        .iter()
        .find(|s| s.path.as_ref() == Some(&initial_path))
        .map(|s| s.id.clone());

    InitialContext {
        flow,
        active_sample_id,
        source_path: Some(initial_path),
        flow_id: None,
        can_edit: Some(true),
        samples,
        status: None,
        resource_pack_url: None,
        theme: None,
        theme_colors: None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_native_export(flow: &FlowDocument, as_bundle: bool) -> Result<String, String> {
    let exports_dir = std::env::var_os("FLOW_EXPORTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::current_dir()
                .unwrap_or_else(|_| std::env::temp_dir())
                .join("exports")
        });
    let _ = std::fs::create_dir_all(&exports_dir);
    let stem = if flow.id.is_empty() { "flow" } else { &flow.id };
    let dest = if as_bundle {
        exports_dir.join(format!("{stem}.flow"))
    } else {
        exports_dir.join(format!("{stem}.json"))
    };

    let bytes = if as_bundle {
        crate::bundle::pack_flow_bundle(flow)
            .and_then(|b| {
                std::fs::write(&dest, &b)?;
                Ok(b.len())
            })
            .map_err(|e| e.to_string())?
    } else {
        flow.to_json_pretty()
            .and_then(|text| {
                std::fs::write(&dest, text.as_bytes())?;
                Ok(text.len())
            })
            .map_err(|e| e.to_string())?
    };

    Ok(format!(
        "Saved {} ({:.1} KiB)",
        dest.display(),
        bytes as f64 / 1024.0
    ))
}

// ---------------------------------------------------------------------------
// WebAssembly (`window.__FLOW_BRIDGE__`) Host Implementation
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
mod web_bridge {
    use super::*;
    use crate::runner::{FlowRunResult, NodeTraceEntry, RunStats, map_viewers_to_nodes};
    use crate::viewers::{data::viewer_from_json, decode_artifact_bytes};
    use indexmap::IndexMap;
    use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
    use std::collections::HashMap;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;
    use wasm_bindgen_futures::JsFuture;

    fn get_bridge() -> Option<Object> {
        let win = web_sys::window()?;
        let key = JsValue::from_str("__FLOW_BRIDGE__");
        // Prefer window.__FLOW_BRIDGE__ (realm-localized adapter injected by studio/index.html)
        if let Ok(val) = Reflect::get(&win, &key)
            && val.is_object()
            && !val.is_null()
            && !val.is_undefined()
        {
            return val.dyn_into::<Object>().ok();
        }
        // Fallback to window.parent.__FLOW_BRIDGE__
        if let Ok(Some(parent)) = win.parent()
            && let Ok(val) = Reflect::get(&parent, &key)
            && val.is_object()
            && !val.is_null()
            && !val.is_undefined()
        {
            return val.dyn_into::<Object>().ok();
        }
        None
    }

    pub fn has_bridge() -> bool {
        get_bridge().is_some()
    }

    fn call_method(obj: &Object, name: &str, args: &[JsValue]) -> Result<JsValue, String> {
        let prop = Reflect::get(obj, &JsValue::from_str(name))
            .map_err(|e| format!("bridge.{name} lookup failed: {e:?}"))?;
        let func: Function = prop
            .dyn_into()
            .map_err(|_| format!("bridge.{name} is not a function"))?;
        let js_args = Array::new();
        for a in args {
            js_args.push(a);
        }
        Reflect::apply(&func, obj, &js_args)
            .map_err(|e| format!("bridge.{name} threw: {e:?}"))
    }

    async fn call_async(obj: &Object, name: &str, args: &[JsValue]) -> Result<JsValue, String> {
        let val = call_method(obj, name, args)?;
        if let Ok(promise) = val.clone().dyn_into::<Promise>() {
            JsFuture::from(promise)
                .await
                .map_err(|e| format!("bridge.{name} rejected: {e:?}"))
        } else {
            Ok(val)
        }
    }

    fn prop_str(obj: &JsValue, key: &str) -> Option<String> {
        let v = Reflect::get(obj, &JsValue::from_str(key)).ok()?;
        v.as_string()
    }

    fn prop_bool(obj: &JsValue, key: &str) -> Option<bool> {
        let v = Reflect::get(obj, &JsValue::from_str(key)).ok()?;
        v.as_bool()
    }

    fn prop_bytes(obj: &JsValue, key: &str) -> Option<Vec<u8>> {
        let v = Reflect::get(obj, &JsValue::from_str(key)).ok()?;
        let arr: Uint8Array = v.dyn_into().ok()?;
        Some(arr.to_vec())
    }

    pub async fn get_initial_context() -> InitialContext {
        let Some(bridge) = get_bridge() else {
            return InitialContext {
                flow: builtin_starter_flow(),
                active_sample_id: None,
                flow_id: None,
                can_edit: Some(true),
                samples: Vec::new(),
                status: Some("Standalone mode (no parent __FLOW_BRIDGE__)".to_owned()),
                resource_pack_url: Some("/pack.zip".to_owned()),
                theme: None,
                theme_colors: None,
            };
        };

        let Ok(ctx_val) = call_async(&bridge, "getInitialContext", &[]).await else {
            return InitialContext {
                flow: builtin_starter_flow(),
                active_sample_id: None,
                flow_id: None,
                can_edit: Some(true),
                samples: Vec::new(),
                status: Some("Failed to load initial context — using starter flow".to_owned()),
                resource_pack_url: Some("/pack.zip".to_owned()),
                theme: None,
                theme_colors: None,
            };
        };

        let flow = prop_str(&ctx_val, "flowJson")
            .and_then(|s| load_flow_bytes(s.as_bytes()).ok())
            .unwrap_or_else(builtin_starter_flow);

        let flow_id = prop_str(&ctx_val, "flowId").filter(|s| !s.is_empty());
        let can_edit = prop_bool(&ctx_val, "canEdit");
        let status = prop_str(&ctx_val, "status").filter(|s| !s.is_empty());
        let resource_pack_url = prop_str(&ctx_val, "resourcePackUrl");
        let theme = prop_str(&ctx_val, "theme").filter(|s| !s.is_empty());
        let theme_colors = Reflect::get(&ctx_val, &JsValue::from_str("themeColors"))
            .ok()
            .filter(|v| v.is_object() && !v.is_null() && !v.is_undefined())
            .and_then(|v| js_sys::JSON::stringify(&v).ok())
            .and_then(|s| s.as_string())
            .and_then(|s| serde_json::from_str::<Map<String, Value>>(&s).ok());

        let mut samples = Vec::new();
        if let Ok(samples_val) = Reflect::get(&ctx_val, &JsValue::from_str("samples"))
            && let Ok(arr) = samples_val.dyn_into::<Array>()
        {
            for item in arr.iter() {
                if let Some(id) = prop_str(&item, "id") {
                    let name = prop_str(&item, "name").unwrap_or_else(|| id.clone());
                    samples.push(SampleEntry { id, name });
                }
            }
        }

        let active_sample_id = samples
            .iter()
            .find(|s| (!flow.id.is_empty() && s.id == flow.id) || s.name == flow.name)
            .map(|s| s.id.clone());

        InitialContext {
            flow,
            active_sample_id,
            flow_id,
            can_edit,
            samples,
            status,
            resource_pack_url,
            theme,
            theme_colors,
        }
    }

    pub async fn load_sample(sample_id: &str) -> Result<FlowDocument, String> {
        let bridge = get_bridge().ok_or_else(|| "Flow bridge unavailable".to_owned())?;
        let val = call_async(&bridge, "loadSample", &[JsValue::from_str(sample_id)]).await?;
        let json = val
            .as_string()
            .ok_or_else(|| "loadSample did not return a JSON string".to_owned())?;
        load_flow_bytes(json.as_bytes()).map_err(|e| format!("Invalid sample JSON: {e}"))
    }

    fn parse_trace_json(trace_json: &str) -> HashMap<String, NodeTraceEntry> {
        if let Ok(map) = serde_json::from_str::<HashMap<String, NodeTraceEntry>>(trace_json) {
            return map;
        }
        // Also accept array form: [{ id/nodeId, value, ms, status, error }]
        let mut out = HashMap::new();
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trace_json) {
            for item in arr {
                let id = item
                    .get("id")
                    .or_else(|| item.get("nodeId"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_owned());
                if let Some(id) = id
                    && let Ok(entry) = serde_json::from_value::<NodeTraceEntry>(item)
                {
                    out.insert(id, entry);
                }
            }
        }
        out
    }

    /// Raw JS answer returned by `bridge.runFlow`, held briefly until the studio
    /// drops the previous run's WASM/GPU memory and calls [`decode_run_result`].
    pub enum RawWebRun {
        Ready(JsValue),
        EarlyFailure(FlowRunResult),
    }

    impl RawWebRun {
        /// True only when the run succeeded and should replace the previous run's
        /// viewers. Failed runs keep the last good 3D viewer intact on screen.
        pub fn should_release_previous(&self) -> bool {
            match self {
                RawWebRun::Ready(v) => prop_bool(v, "success").unwrap_or(false),
                RawWebRun::EarlyFailure(_) => false,
            }
        }
    }

    pub async fn run_flow_raw(
        flow: &FlowDocument,
        inputs_json: &str,
        file_inputs: &[FileInputPayload],
        generation: u64,
    ) -> RawWebRun {
        let Some(bridge) = get_bridge() else {
            return RawWebRun::EarlyFailure(FlowRunResult {
                generation,
                success: false,
                runner_label: "web-bridge".to_owned(),
                error: Some("Flow bridge is not attached (running standalone).".to_owned()),
                ..Default::default()
            });
        };

        let flow_json = match flow.to_json_pretty() {
            Ok(s) => s,
            Err(e) => {
                return RawWebRun::EarlyFailure(FlowRunResult {
                    generation,
                    success: false,
                    runner_label: "serialize".to_owned(),
                    error: Some(format!("Failed to serialize flow: {e}")),
                    ..Default::default()
                });
            }
        };

        let js_files = Array::new();
        for f in file_inputs {
            let entry = Object::new();
            let _ = Reflect::set(
                &entry,
                &JsValue::from_str("fieldName"),
                &JsValue::from_str(&f.field_name),
            );
            let _ = Reflect::set(
                &entry,
                &JsValue::from_str("name"),
                &JsValue::from_str(&f.name),
            );
            let bytes = Uint8Array::from(f.bytes.as_slice());
            let _ = Reflect::set(&entry, &JsValue::from_str("bytes"), &bytes);
            js_files.push(&entry);
        }

        match call_async(
            &bridge,
            "runFlow",
            &[
                JsValue::from_str(&flow_json),
                JsValue::from_str(inputs_json),
                js_files.into(),
            ],
        )
        .await
        {
            Ok(v) => RawWebRun::Ready(v),
            Err(err) => RawWebRun::EarlyFailure(FlowRunResult {
                generation,
                success: false,
                runner_label: "@flow/core (browser)".to_owned(),
                error: Some(err),
                ..Default::default()
            }),
        }
    }

    pub fn decode_run_result(
        flow: &FlowDocument,
        raw: RawWebRun,
        generation: u64,
    ) -> FlowRunResult {
        let res_val = match raw {
            RawWebRun::Ready(v) => v,
            RawWebRun::EarlyFailure(res) => return res,
        };

        let success = prop_bool(&res_val, "success").unwrap_or(false);
        let runner_label =
            prop_str(&res_val, "runnerLabel").unwrap_or_else(|| "@flow/core (browser)".to_owned());
        let error = prop_str(&res_val, "error").filter(|s| !s.is_empty());

        let stats = prop_str(&res_val, "statsJson")
            .and_then(|s| serde_json::from_str::<RunStats>(&s).ok());
        let trace = prop_str(&res_val, "traceJson")
            .map(|s| parse_trace_json(&s))
            .unwrap_or_default();

        let mut logs = Vec::new();
        if let Ok(logs_val) = Reflect::get(&res_val, &JsValue::from_str("logs"))
            && let Ok(arr) = logs_val.dyn_into::<Array>()
        {
            for item in arr.iter() {
                if let Some(line) = item.as_string() {
                    logs.push(line);
                }
            }
        }

        let mut output_viewers = IndexMap::new();
        if let Ok(arts_val) = Reflect::get(&res_val, &JsValue::from_str("artifacts"))
            && let Ok(arr) = arts_val.dyn_into::<Array>()
        {
            for item in arr.iter() {
                let Some(key) = prop_str(&item, "key") else {
                    continue;
                };
                let format = prop_str(&item, "format")
                    .unwrap_or_default()
                    .trim_start_matches('.')
                    .to_lowercase();
                let filename = prop_str(&item, "filename").unwrap_or_else(|| {
                    if format.is_empty() {
                        key.clone()
                    } else {
                        format!("{key}.{format}")
                    }
                });
                let Some(bytes) = prop_bytes(&item, "bytes") else {
                    continue;
                };
                match decode_artifact_bytes(&bytes, &filename, &format) {
                    Ok(viewer) => {
                        output_viewers.insert(key, viewer);
                    }
                    Err(e) => {
                        let msg = format!("Could not preview {filename}: {e}");
                        logs.push(format!("[viewer-warn] {msg}"));
                        output_viewers.insert(
                            key,
                            crate::viewers::ViewerData::File {
                                filename: filename.clone(),
                                format: if format.is_empty() {
                                    "bin".to_owned()
                                } else {
                                    format.clone()
                                },
                                byte_len: bytes.len(),
                                raw_bytes: std::sync::Arc::new(bytes),
                                decode_note: Some(msg),
                            },
                        );
                        continue;
                    }
                }
                drop(bytes);
            }
        }

        let outputs_json = prop_str(&res_val, "outputsJson").unwrap_or_else(|| "{}".to_owned());
        let outputs_pretty = match serde_json::from_str::<Value>(&outputs_json) {
            Ok(val) => {
                if let Some(obj) = val.as_object() {
                    for (k, v) in obj {
                        if !output_viewers.contains_key(k) {
                            output_viewers.insert(k.clone(), viewer_from_json(v));
                        }
                    }
                }
                serde_json::to_string_pretty(&val).unwrap_or(outputs_json)
            }
            Err(_) => outputs_json,
        };

        let mut run_res = FlowRunResult {
            generation,
            success,
            runner_label,
            stats,
            outputs_pretty,
            logs,
            error,
            run_scope: crate::node_focus::RunScope::Flow,
            focused_node_id: None,
            output_viewers,
            node_viewers: HashMap::new(),
            trace,
        };
        map_viewers_to_nodes(flow, &mut run_res);
        run_res
    }

    pub async fn save_flow(flow_json: &str) -> SaveOutcome {
        let Some(bridge) = get_bridge() else {
            return SaveOutcome {
                ok: false,
                flow_id: None,
                mode: None,
                message: "Cannot save to API: no parent __FLOW_BRIDGE__".to_owned(),
            };
        };
        match call_async(&bridge, "saveFlow", &[JsValue::from_str(flow_json)]).await {
            Ok(val) => SaveOutcome {
                ok: prop_bool(&val, "ok").unwrap_or(false),
                flow_id: prop_str(&val, "flowId").filter(|s| !s.is_empty()),
                mode: prop_str(&val, "mode").filter(|s| !s.is_empty()),
                message: prop_str(&val, "message")
                    .unwrap_or_else(|| "Flow save completed".to_owned()),
            },
            Err(err) => SaveOutcome {
                ok: false,
                flow_id: None,
                mode: None,
                message: err,
            },
        }
    }

    pub async fn pick_file(accept: &str) -> Result<Option<PickedFile>, String> {
        let bridge = get_bridge().ok_or_else(|| "Flow bridge unavailable".to_owned())?;
        let val = call_async(&bridge, "pickFile", &[JsValue::from_str(accept)]).await?;
        if val.is_null() || val.is_undefined() {
            return Ok(None);
        }
        let name = prop_str(&val, "name").unwrap_or_else(|| "upload.bin".to_owned());
        let arr = Reflect::get(&val, &JsValue::from_str("bytes"))
            .ok()
            .and_then(|v| v.dyn_into::<Uint8Array>().ok())
            .ok_or_else(|| "pickFile returned object without Uint8Array bytes".to_owned())?;
        let byte_len = arr.byte_length() as usize;
        if byte_len > super::MAX_PICKED_FILE_BYTES {
            return Err(format!(
                "File '{name}' ({:.1} MiB) exceeds the {} MiB input file limit",
                byte_len as f64 / (1024.0 * 1024.0),
                super::MAX_PICKED_FILE_BYTES / (1024 * 1024)
            ));
        }
        Ok(Some(PickedFile {
            name,
            bytes: super::Arc::new(arr.to_vec()),
        }))
    }

    pub fn download_file(filename: &str, bytes: &[u8]) {
        if let Some(bridge) = get_bridge() {
            let arr = Uint8Array::from(bytes);
            let _ = call_method(
                &bridge,
                "downloadFile",
                &[JsValue::from_str(filename), arr.into()],
            );
        }
    }

    pub fn navigate(path: &str) {
        if let Some(bridge) = get_bridge() {
            let _ = call_method(&bridge, "navigate", &[JsValue::from_str(path)]);
        }
    }

    pub fn open_docs() {
        if let Some(bridge) = get_bridge() {
            let _ = call_method(&bridge, "openDocs", &[]);
        }
    }

    pub fn notify_flow_meta_changed(name: &str, dirty: bool) {
        if let Some(bridge) = get_bridge() {
            let meta = Object::new();
            let _ = Reflect::set(&meta, &JsValue::from_str("name"), &JsValue::from_str(name));
            let _ = Reflect::set(
                &meta,
                &JsValue::from_str("dirty"),
                &JsValue::from_bool(dirty),
            );
            let _ = call_method(&bridge, "onFlowMetaChanged", &[meta.into()]);
        }
    }
}

/// Fetch and decode a host docs PNG image lazily on WASM. Returns `None` if offline or non-PNG.
#[cfg(target_arch = "wasm32")]
pub async fn fetch_doc_image_web(
    path: String,
) -> Option<(std::sync::Arc<gpui::RenderImage>, u32, u32)> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    let win = web_sys::window()?;
    let resp_val = JsFuture::from(win.fetch_with_str(&path)).await.ok()?;
    let resp = resp_val.dyn_into::<web_sys::Response>().ok()?;
    if !resp.ok() {
        return None;
    }
    let buf_promise = resp.array_buffer().ok()?;
    let buf = JsFuture::from(buf_promise).await.ok()?;
    let bytes = js_sys::Uint8Array::new(&buf).to_vec();
    crate::reference_modal::decode_doc_image_bytes(&bytes)
}

#[cfg(target_arch = "wasm32")]
pub use web_bridge::{
    decode_run_result as web_decode_run_result, download_file,
    get_initial_context as web_get_initial_context, has_bridge,
    load_sample as web_load_sample, navigate, notify_flow_meta_changed, open_docs,
    pick_file as web_pick_file, run_flow_raw as web_run_flow_raw, save_flow as web_save_flow,
};
