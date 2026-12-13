//! C-ABI FFI surface for embedding `flow-engine` inside Minecraft mods (JNI / Java Panama),
//! backend helpers, or C/C++ hosts.
//!
//! All strings are UTF-8 NUL-terminated; returned strings must be freed with `flow_engine_free_string`.

use crate::doc::FlowDocument;
use crate::engine::{EngineOptions, FlowEngine};
use crate::error::{ErrorCode, FlowError};
use crate::export::{
    export_value, export_value_for_data_version, resolve_minecraft_data_version,
    validate_minecraft_data_version,
};
use crate::value::FlowValue;
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

type FfiLimitsKey = (usize, u64, usize, usize, usize, usize, usize, Option<i32>);

struct CachedFfiEngine {
    flow_id: Option<String>,
    limits_key: FfiLimitsKey,
    engine: FlowEngine,
}

fn limits_key_for(opts: &EngineOptions) -> FfiLimitsKey {
    (
        opts.max_blocks_per_build,
        opts.max_sdf_sample_volume,
        opts.max_grid_cells,
        opts.max_total_host_bytes,
        opts.max_memory_bytes,
        opts.max_stack_bytes,
        opts.max_node_executions,
        opts.target_data_version,
    )
}

thread_local! {
    static FFI_ENGINE: RefCell<Option<CachedFfiEngine>> = const { RefCell::new(None) };
}

#[derive(Debug, Default, Deserialize)]
struct FfiOptions {
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    max_memory_bytes: Option<usize>,
    #[serde(default)]
    max_stack_bytes: Option<usize>,
    #[serde(default)]
    max_blocks_per_build: Option<usize>,
    #[serde(default)]
    max_sdf_sample_volume: Option<u64>,
    #[serde(default)]
    max_grid_cells: Option<usize>,
    #[serde(default)]
    max_artifact_bytes: Option<usize>,
    #[serde(default)]
    max_total_host_bytes: Option<usize>,
    #[serde(default)]
    max_asset_bytes: Option<usize>,
    #[serde(default)]
    max_node_executions: Option<usize>,
    #[serde(default)]
    max_trace_value_bytes: Option<usize>,
    #[serde(default)]
    use_cache: Option<bool>,
    #[serde(default)]
    use_native_presets: Option<bool>,
    #[serde(default)]
    validate_inputs: Option<bool>,
    #[serde(default)]
    trace: Option<bool>,
    /// Target Minecraft Java data version integer for exported schematics (e.g. `4189` for 1.21.4).
    #[serde(default)]
    target_data_version: Option<i32>,
    /// Target Minecraft Java release string for exported schematics (e.g. `"1.21.4"`).
    /// Used when `target_data_version` is omitted.
    #[serde(default)]
    target_mc_version: Option<String>,
    /// When true, encode output schematics (`.schem`), images (`.png`), grids (`.ngrd`),
    /// raw bytes, and artifacts as base64 in the top-level `"artifacts"` map.
    #[serde(default)]
    include_artifacts: bool,
}

impl FfiOptions {
    fn to_engine_options(&self) -> Result<EngineOptions, FlowError> {
        let mut opts = EngineOptions::default();
        if let Some(v) = self.timeout_ms {
            opts.timeout_ms = v;
        }
        if let Some(v) = self.max_memory_bytes {
            opts.max_memory_bytes = v;
        }
        if let Some(v) = self.max_stack_bytes {
            opts.max_stack_bytes = v;
        }
        if let Some(v) = self.max_blocks_per_build {
            opts.max_blocks_per_build = v;
        }
        if let Some(v) = self.max_sdf_sample_volume {
            opts.max_sdf_sample_volume = v;
        }
        if let Some(v) = self.max_grid_cells {
            opts.max_grid_cells = v;
        }
        if let Some(v) = self.max_artifact_bytes {
            opts.max_artifact_bytes = v;
        }
        if let Some(v) = self.max_total_host_bytes {
            opts.max_total_host_bytes = v;
        }
        if let Some(v) = self.max_asset_bytes {
            opts.max_asset_bytes = v;
        }
        if let Some(v) = self.max_node_executions {
            opts.max_node_executions = v;
        }
        if let Some(v) = self.max_trace_value_bytes {
            opts.max_trace_value_bytes = v;
        }
        if let Some(v) = self.use_cache {
            opts.use_cache = v;
        }
        if let Some(v) = self.use_native_presets {
            opts.use_native_presets = v;
        }
        if let Some(v) = self.validate_inputs {
            opts.validate_inputs = v;
        }
        if let Some(v) = self.trace {
            opts.trace = v;
        }
        if let Some(dv) = self.target_data_version {
            opts.target_data_version =
                Some(validate_minecraft_data_version(dv).map_err(FlowError::export)?);
        } else if let Some(ref ver) = self.target_mc_version {
            opts.target_data_version =
                Some(resolve_minecraft_data_version(ver).map_err(FlowError::export)?);
        }
        Ok(opts)
    }
}

/// Execute a Format 3 flow JSON document with JSON inputs and a simple timeout.
/// Returns `{ "ok": true, "outputs": ..., "stats": ..., "trace": ... }`
/// or `{ "ok": false, "error_code": "...", "error": "...", "validation_issues": [...] }`.
///
/// # Safety
/// `flow_json` and `inputs_json` must be valid NUL-terminated UTF-8 strings (or `inputs_json` may be NULL).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flow_engine_run_json(
    flow_json: *const c_char,
    inputs_json: *const c_char,
    timeout_ms: u64,
) -> *mut c_char {
    let opts_json = if timeout_ms > 0 {
        format!("{{\"timeout_ms\":{timeout_ms}}}")
    } else {
        "{}".to_owned()
    };
    let opts_c = CString::new(opts_json).unwrap();
    unsafe { flow_engine_run_with_options_json(flow_json, inputs_json, opts_c.as_ptr()) }
}

/// Execute a Format 3 flow JSON document with full JSON options (all resource caps + optional base64 artifacts).
///
/// # Safety
/// All non-null pointers must be valid NUL-terminated UTF-8 strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flow_engine_run_with_options_json(
    flow_json: *const c_char,
    inputs_json: *const c_char,
    options_json: *const c_char,
) -> *mut c_char {
    let result = std::panic::catch_unwind(|| -> Result<String, FlowError> {
        if flow_json.is_null() {
            return Err(FlowError::invalid_graph("flow_json pointer is null"));
        }
        let flow_str = unsafe { CStr::from_ptr(flow_json) }
            .to_str()
            .map_err(|e| FlowError::invalid_graph(format!("invalid UTF-8 in flow_json: {e}")))?;
        let inputs_map: Map<String, Value> = if inputs_json.is_null() {
            Map::new()
        } else {
            let inp_str = unsafe { CStr::from_ptr(inputs_json) }
                .to_str()
                .map_err(|e| FlowError::invalid_graph(format!("invalid UTF-8 in inputs_json: {e}")))?;
            if inp_str.trim().is_empty() {
                Map::new()
            } else {
                serde_json::from_str(inp_str)
                    .map_err(|e| FlowError::invalid_graph(format!("invalid JSON in inputs_json: {e}")))?
            }
        };
        let ffi_opts: FfiOptions = if options_json.is_null() {
            FfiOptions::default()
        } else {
            let opt_str = unsafe { CStr::from_ptr(options_json) }
                .to_str()
                .map_err(|e| FlowError::invalid_graph(format!("invalid UTF-8 in options_json: {e}")))?;
            if opt_str.trim().is_empty() {
                FfiOptions::default()
            } else {
                serde_json::from_str(opt_str)
                    .map_err(|e| FlowError::invalid_graph(format!("invalid JSON in options_json: {e}")))?
            }
        };

        let doc = FlowDocument::from_json_str(flow_str)
            .map_err(|e| FlowError::invalid_graph(format!("invalid Flow document JSON: {e}")))?;
        let engine_opts = ffi_opts.to_engine_options()?;
        let max_art_bytes = engine_opts.max_artifact_bytes;
        let target_dv = engine_opts.target_data_version;
        let use_cache = engine_opts.use_cache;
        let doc_id = doc.id.clone();
        let limits_key = limits_key_for(&engine_opts);

        // Reuse the warm thread-local FlowEngine across sequential runs of the same flow & limits
        // so unchanged upstream stages hit the content-hashed MemoCache (0ms) and QuickJS stays warm.
        // Drop the cached instance if a run hits a timeout/memory limit so the worker stays healthy.
        let mut cached = FFI_ENGINE.with(|slot| slot.borrow_mut().take());
        let mut engine = match cached.take() {
            Some(mut entry) => {
                if !use_cache || entry.flow_id != doc_id || entry.limits_key != limits_key {
                    entry.engine.clear_cache();
                }
                entry.engine.set_options(engine_opts);
                entry.engine
            }
            None => FlowEngine::with_options(engine_opts)?,
        };
        let run_result = engine.run(&doc, &inputs_map);
        let res = match run_result {
            Ok(res) => {
                FFI_ENGINE.with(|slot| {
                    *slot.borrow_mut() = Some(CachedFfiEngine {
                        flow_id: doc_id,
                        limits_key,
                        engine,
                    });
                });
                res
            }
            Err(err) => {
                let keep_engine = !matches!(
                    err.code,
                    ErrorCode::Timeout | ErrorCode::MemoryLimit | ErrorCode::Cancelled
                );
                if keep_engine {
                    FFI_ENGINE.with(|slot| {
                        *slot.borrow_mut() = Some(CachedFfiEngine {
                            flow_id: doc_id,
                            limits_key,
                            engine,
                        });
                    });
                }
                return Err(err);
            }
        };

        let mut payload = res.to_json_summary();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("ok".to_owned(), Value::Bool(true));
            if ffi_opts.include_artifacts {
                let mut arts = Map::new();
                for (k, v) in &res.outputs {
                    match v {
                        FlowValue::Artifact(a) => {
                            if a.data.len() > max_art_bytes {
                                return Err(FlowError::output_too_large(format!(
                                    "Output '{k}' ({} bytes) exceeds max_artifact_bytes ({max_art_bytes})",
                                    a.data.len()
                                )));
                            }
                            arts.insert(
                                k.clone(),
                                serde_json::json!({
                                    "format": a.format,
                                    "filename": a.filename,
                                    "bytes": a.data.len(),
                                    "base64": a.base64,
                                }),
                            );
                        }
                        FlowValue::Schematic(_) => {
                            let art = export_value_for_data_version(v, "schem", k, target_dv)
                                .map_err(FlowError::export)?;
                            if art.data.len() > max_art_bytes {
                                return Err(FlowError::output_too_large(format!(
                                    "Output '{k}' ({} bytes) exceeds max_artifact_bytes ({max_art_bytes})",
                                    art.data.len()
                                )));
                            }
                            arts.insert(
                                k.clone(),
                                serde_json::json!({
                                    "format": art.format,
                                    "filename": art.filename,
                                    "bytes": art.data.len(),
                                    "base64": art.base64,
                                }),
                            );
                        }
                        FlowValue::Image(_) => {
                            let art = export_value(v, "png", k).map_err(FlowError::export)?;
                            if art.data.len() > max_art_bytes {
                                return Err(FlowError::output_too_large(format!(
                                    "Output '{k}' ({} bytes) exceeds max_artifact_bytes ({max_art_bytes})",
                                    art.data.len()
                                )));
                            }
                            arts.insert(
                                k.clone(),
                                serde_json::json!({
                                    "format": art.format,
                                    "filename": art.filename,
                                    "bytes": art.data.len(),
                                    "base64": art.base64,
                                }),
                            );
                        }
                        FlowValue::Grid(_) => {
                            let art = export_value(v, "ngrd", k).map_err(FlowError::export)?;
                            if art.data.len() > max_art_bytes {
                                return Err(FlowError::output_too_large(format!(
                                    "Output '{k}' ({} bytes) exceeds max_artifact_bytes ({max_art_bytes})",
                                    art.data.len()
                                )));
                            }
                            arts.insert(
                                k.clone(),
                                serde_json::json!({
                                    "format": art.format,
                                    "filename": art.filename,
                                    "bytes": art.data.len(),
                                    "base64": art.base64,
                                }),
                            );
                        }
                        FlowValue::Bytes(b) => {
                            if b.len() > max_art_bytes {
                                return Err(FlowError::output_too_large(format!(
                                    "Output '{k}' ({} bytes) exceeds max_artifact_bytes ({max_art_bytes})",
                                    b.len()
                                )));
                            }
                            arts.insert(
                                k.clone(),
                                serde_json::json!({
                                    "format": "bin",
                                    "filename": format!("{k}.bin"),
                                    "bytes": b.len(),
                                    "base64": base64::engine::general_purpose::STANDARD.encode(b.as_slice()),
                                }),
                            );
                        }
                        _ => {}
                    }
                }
                obj.insert("artifacts".to_owned(), Value::Object(arts));
            }
        }
        serde_json::to_string(&payload).map_err(|e| FlowError::export(e.to_string()))
    });

    into_c_string(result)
}

/// Run a Format 3 flow JSON document (or raw JS/TS script when `flow_json` does not start
/// with `{`) against a community event JSON payload and optional base64 item file, returning
/// the fail-closed [`crate::AutomationRunReport`] as JSON (used by the site's dry-run & live
/// automation runner).
///
/// # Safety
/// `flow_json` and `event_json` must be valid NUL-terminated UTF-8 strings.
/// `file_name`, `file_base64`, and `options_json` may be NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flow_engine_run_event_json(
    flow_json: *const c_char,
    event_json: *const c_char,
    file_name: *const c_char,
    file_base64: *const c_char,
    options_json: *const c_char,
) -> *mut c_char {
    let result = std::panic::catch_unwind(|| -> Result<String, FlowError> {
        if flow_json.is_null() {
            return Err(FlowError::invalid_graph("flow_json pointer is null"));
        }
        let flow_str = unsafe { CStr::from_ptr(flow_json) }
            .to_str()
            .map_err(|e| FlowError::invalid_graph(format!("invalid UTF-8 in flow_json: {e}")))?;
        let event_str = if event_json.is_null() {
            "{}"
        } else {
            unsafe { CStr::from_ptr(event_json) }
                .to_str()
                .map_err(|e| FlowError::invalid_graph(format!("invalid UTF-8 in event_json: {e}")))?
        };
        let ffi_opts: FfiOptions = if options_json.is_null() {
            FfiOptions::default()
        } else {
            let opt_str = unsafe { CStr::from_ptr(options_json) }
                .to_str()
                .map_err(|e| {
                    FlowError::invalid_graph(format!("invalid UTF-8 in options_json: {e}"))
                })?;
            if opt_str.trim().is_empty() {
                FfiOptions::default()
            } else {
                serde_json::from_str(opt_str).map_err(|e| {
                    FlowError::invalid_graph(format!("invalid options_json: {e}"))
                })?
            }
        };

        let doc = if flow_str.trim_start().starts_with('{') {
            FlowDocument::from_json_str(flow_str)
                .map_err(|e| FlowError::invalid_graph(format!("invalid Flow document JSON: {e}")))?
        } else {
            crate::automation::wrap_script_document("Automation", flow_str)
        };
        let event_val: Value = serde_json::from_str(event_str)
            .map_err(|e| FlowError::invalid_graph(format!("invalid event_json: {e}")))?;

        let decoded_file = if !file_base64.is_null() {
            let b64 = unsafe { CStr::from_ptr(file_base64) }
                .to_str()
                .map_err(|e| FlowError::invalid_graph(format!("invalid UTF-8 in file_base64: {e}")))?;
            if b64.trim().is_empty() {
                None
            } else {
                let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(clean)
                    .map_err(|e| FlowError::invalid_graph(format!("invalid file_base64: {e}")))?;
                let name = if file_name.is_null() {
                    "item.bin".to_owned()
                } else {
                    unsafe { CStr::from_ptr(file_name) }
                        .to_str()
                        .unwrap_or("item.bin")
                        .to_owned()
                };
                Some((name, bytes))
            }
        } else {
            None
        };

        let engine_opts = ffi_opts.to_engine_options()?;
        let mut engine = FlowEngine::with_options(engine_opts)?;
        let file_ref = decoded_file.as_ref().map(|(n, b)| (n.as_str(), b.as_slice()));
        let report = engine.run_event(&doc, &event_val, file_ref);
        serde_json::to_string(&report).map_err(|e| FlowError::export(e.to_string()))
    });

    into_c_string(result)
}

/// Inspect a Format 3 flow JSON document and return its normalized input interface & metadata
/// without executing any nodes.
///
/// # Safety
/// `flow_json` must be a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flow_engine_inspect_interface_json(
    flow_json: *const c_char,
) -> *mut c_char {
    let result = std::panic::catch_unwind(|| -> Result<String, FlowError> {
        if flow_json.is_null() {
            return Err(FlowError::invalid_graph("flow_json pointer is null"));
        }
        let flow_str = unsafe { CStr::from_ptr(flow_json) }
            .to_str()
            .map_err(|e| FlowError::invalid_graph(format!("invalid UTF-8 in flow_json: {e}")))?;
        let doc = FlowDocument::from_json_str(flow_str)
            .map_err(|e| FlowError::invalid_graph(format!("invalid Flow document JSON: {e}")))?;
        let inputs = doc.normalized_inputs();
        serde_json::to_string(&serde_json::json!({
            "ok": true,
            "id": doc.id,
            "name": doc.name,
            "version": doc.version,
            "format": doc.format,
            "inputs": inputs,
        }))
        .map_err(|e| FlowError::export(e.to_string()))
    });

    into_c_string(result)
}

fn into_c_string(result: std::thread::Result<Result<String, FlowError>>) -> *mut c_char {
    let json_str = match result {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => serde_json::json!({
            "ok": false,
            "error_code": err.code.as_str(),
            "error": err.message,
            "node_id": err.node_id,
            "validation_issues": err.validation_issues,
        })
        .to_string(),
        Err(_) => serde_json::json!({
            "ok": false,
            "error_code": ErrorCode::ScriptError.as_str(),
            "error": "internal panic in flow_engine FFI",
        })
        .to_string(),
    };

    CString::new(json_str)
        .unwrap_or_else(|_| {
            CString::new("{\"ok\":false,\"error_code\":\"export_error\",\"error\":\"null byte in output\"}")
                .unwrap()
        })
        .into_raw()
}

/// Free a string previously returned by any `flow_engine_*` FFI function.
///
/// # Safety
/// `ptr` must be either NULL or a pointer previously returned by `flow_engine_*`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flow_engine_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}

/// Allocate `len` bytes in guest memory (primarily for WebAssembly / WASI hosts passing
/// UTF-8 NUL-terminated JSON buffers into `flow_engine_*`). Must be paired with
/// `flow_engine_dealloc(ptr, len)`.
#[unsafe(no_mangle)]
pub extern "C" fn flow_engine_alloc(len: usize) -> *mut u8 {
    let layout = match std::alloc::Layout::from_size_align(len.max(1), 1) {
        Ok(l) => l,
        Err(_) => return std::ptr::null_mut(),
    };
    unsafe { std::alloc::alloc(layout) }
}

/// Free a buffer previously allocated by `flow_engine_alloc(len)`.
///
/// # Safety
/// `ptr` must have been returned by `flow_engine_alloc(len)` with the exact same `len`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flow_engine_dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    if let Ok(layout) = std::alloc::Layout::from_size_align(len.max(1), 1) {
        unsafe { std::alloc::dealloc(ptr, layout) };
    }
}
