//! C-ABI FFI surface for embedding `flow-engine` inside Minecraft mods (JNI / Java Panama),
//! PHP/Python/Go backends, or C/C++ hosts.
//!
//! All strings are UTF-8 NUL-terminated; returned strings must be freed with `flow_engine_free_string`.

use crate::doc::FlowDocument;
use crate::engine::{EngineOptions, FlowEngine};
use serde_json::{Map, Value};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

/// Execute a Format 3 flow JSON document with JSON inputs and return a JSON response string:
/// `{ "ok": true, "outputs": ..., "stats": ..., "trace": ... }` or `{ "ok": false, "error": "..." }`.
///
/// # Safety
/// `flow_json` and `inputs_json` must be valid NUL-terminated UTF-8 strings (or `inputs_json` may be NULL).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flow_engine_run_json(
    flow_json: *const c_char,
    inputs_json: *const c_char,
    timeout_ms: u64,
) -> *mut c_char {
    let result = std::panic::catch_unwind(|| -> Result<String, String> {
        if flow_json.is_null() {
            return Err("flow_json pointer is null".to_owned());
        }
        let flow_str = unsafe { CStr::from_ptr(flow_json) }
            .to_str()
            .map_err(|e| format!("invalid UTF-8 in flow_json: {e}"))?;
        let inputs_map: Map<String, Value> = if inputs_json.is_null() {
            Map::new()
        } else {
            let inp_str = unsafe { CStr::from_ptr(inputs_json) }
                .to_str()
                .map_err(|e| format!("invalid UTF-8 in inputs_json: {e}"))?;
            if inp_str.trim().is_empty() {
                Map::new()
            } else {
                serde_json::from_str(inp_str)
                    .map_err(|e| format!("invalid JSON in inputs_json: {e}"))?
            }
        };

        let doc = FlowDocument::from_json_str(flow_str)
            .map_err(|e| format!("invalid Flow document JSON: {e}"))?;
        let mut opts = EngineOptions::default();
        if timeout_ms > 0 {
            opts.timeout_ms = timeout_ms;
        }
        let mut engine = FlowEngine::with_options(opts)?;
        let res = engine.run(&doc, &inputs_map)?;
        let mut payload = res.to_json_summary();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("ok".to_owned(), Value::Bool(true));
        }
        serde_json::to_string(&payload).map_err(|e| e.to_string())
    });

    let json_str = match result {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => serde_json::json!({ "ok": false, "error": err }).to_string(),
        Err(_) => serde_json::json!({ "ok": false, "error": "internal panic in flow_engine_run_json" }).to_string(),
    };

    CString::new(json_str)
        .unwrap_or_else(|_| CString::new("{\"ok\":false,\"error\":\"null byte in output\"}").unwrap())
        .into_raw()
}

/// Free a string previously returned by `flow_engine_run_json`.
///
/// # Safety
/// `ptr` must be either NULL or a pointer previously returned by `flow_engine_run_json`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flow_engine_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}
