//! Embedded QuickJS-NG runtime (`rquickjs`) with deterministic timeout interrupts,
//! memory & stack limits, compiled function caching, and zero-copy `FlowValue` marshaling.

pub(crate) mod host;

use crate::error::{FlowError, RunGuard};
use crate::providers::HostProviders;
use crate::ts::CompiledNodeCode;
use crate::value::{fnv_hash_str, Artifact, FlowValue, RgbaImage};
use base64::Engine as _;
use host::{install_host_bindings, HostStore};
use indexmap::IndexMap;
use rquickjs::context::EvalOptions;
use rquickjs::{
    Array, CatchResultExt, CaughtError, Context, Ctx, Function, Object, Promise, Runtime,
    TypedArray, Value as JsValue,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const PRELUDE_JS: &str = include_str!("prelude.js");

/// Resource limits for the QuickJS-NG sandbox.
#[derive(Clone, Debug)]
pub struct SandboxLimits {
    /// Per-execution wall-clock timeout in milliseconds (default: 30,000 ms).
    pub timeout_ms: u64,
    /// Hard JS heap memory limit in bytes (default: 256 MiB).
    pub max_memory_bytes: usize,
    /// Max JS call stack size in bytes (default: 8 MiB).
    pub max_stack_bytes: usize,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            timeout_ms: 30_000,
            max_memory_bytes: 256 * 1024 * 1024,
            max_stack_bytes: 8 * 1024 * 1024,
        }
    }
}

/// Persistent warm QuickJS-NG runtime that executes Format 3 `code` nodes.
pub struct JsRuntime {
    runtime: Runtime,
    context: Context,
    store: Rc<RefCell<HostStore>>,
    active_guard: Arc<Mutex<Arc<RunGuard>>>,
}

impl JsRuntime {
    pub fn new(providers: Arc<dyn HostProviders>, limits: &SandboxLimits) -> Result<Self, FlowError> {
        let runtime = Runtime::new()
            .map_err(|e| FlowError::script(format!("QuickJS init failed: {e}")))?;
        runtime.set_memory_limit(limits.max_memory_bytes);
        runtime.set_max_stack_size(limits.max_stack_bytes);

        let default_guard = Arc::new(RunGuard::unlimited());
        let active_guard = Arc::new(Mutex::new(Arc::clone(&default_guard)));
        {
            let ag = Arc::clone(&active_guard);
            runtime.set_interrupt_handler(Some(Box::new(move || {
                if let Ok(guard) = ag.try_lock() {
                    return guard.should_interrupt();
                }
                false
            })));
        }

        let context = Context::full(&runtime)
            .map_err(|e| FlowError::script(format!("QuickJS context failed: {e}")))?;
        let store = Rc::new(RefCell::new(HostStore::new(providers, default_guard)));

        context.with(|ctx| -> Result<(), FlowError> {
            install_host_bindings(&ctx, Rc::clone(&store))
                .catch(&ctx)
                .map_err(|e| FlowError::script(format_caught_error("installing host bindings", e, None)))?;
            let mut prelude_opts = EvalOptions::default();
            prelude_opts.filename = Some("prelude.js".to_owned());
            ctx.eval_with_options::<(), _>(PRELUDE_JS, prelude_opts)
                .catch(&ctx)
                .map_err(|e| FlowError::script(format_caught_error("evaluating Flow prelude", e, None)))?;
            Ok(())
        })?;

        Ok(Self {
            runtime,
            context,
            store,
            active_guard,
        })
    }

    pub fn set_limits(&self, max_memory_bytes: usize, max_stack_bytes: usize) {
        self.runtime.set_memory_limit(max_memory_bytes);
        self.runtime.set_max_stack_size(max_stack_bytes);
    }

    pub fn set_providers(&self, providers: Arc<dyn HostProviders>) {
        self.store.borrow_mut().providers = providers;
    }

    /// Execute a compiled Format 3 code node under the shared whole-run `RunGuard`.
    pub fn execute_node(
        &self,
        node_label: &str,
        compiled: &CompiledNodeCode,
        inputs: &IndexMap<String, FlowValue>,
        guard: Arc<RunGuard>,
    ) -> Result<IndexMap<String, FlowValue>, FlowError> {
        guard.check()?;
        {
            let mut st = self.store.borrow_mut();
            st.clear_handles();
            st.guard = Arc::clone(&guard);
        }
        if let Ok(mut ag) = self.active_guard.lock() {
            *ag = Arc::clone(&guard);
        }

        let fn_key = format!("fn_{:016x}", fnv_hash_str(&compiled.entry_js));
        let result = self.context.with(|ctx| -> Result<IndexMap<String, FlowValue>, FlowError> {
            let cache: Object<'_> = ctx
                .globals()
                .get("__flowFnCache")
                .catch(&ctx)
                .map_err(|e| self.classify_caught(&guard, node_label, e, Some(compiled)))?;

            let entry_fn: Function<'_> = match cache.get::<_, JsValue<'_>>(&fn_key) {
                Ok(v) if v.is_function() => v.into_function().unwrap(),
                _ => {
                    let mut script_opts = EvalOptions::default();
                    script_opts.filename = Some("script.js".to_owned());
                    let f: Function<'_> = ctx
                        .eval_with_options(compiled.entry_js.as_str(), script_opts)
                        .catch(&ctx)
                        .map_err(|e| self.classify_caught(&guard, node_label, e, Some(compiled)))?;
                    let _ = cache.set(&fn_key, f.clone());
                    f
                }
            };

            let js_inputs = Object::new(ctx.clone())
                .catch(&ctx)
                .map_err(|e| self.classify_caught(&guard, node_label, e, Some(compiled)))?;
            for (k, v) in inputs {
                let jv = flow_to_js(&ctx, v, &self.store)
                    .catch(&ctx)
                    .map_err(|e| self.classify_caught(&guard, node_label, e, Some(compiled)))?;
                js_inputs
                    .set(k.as_str(), jv)
                    .catch(&ctx)
                    .map_err(|e| self.classify_caught(&guard, node_label, e, Some(compiled)))?;
            }

            let ret: JsValue<'_> = entry_fn
                .call((js_inputs,))
                .catch(&ctx)
                .map_err(|e| self.classify_caught(&guard, node_label, e, Some(compiled)))?;

            let resolved: JsValue<'_> = if let Some(promise) = ret.as_promise().cloned() {
                drive_promise(&ctx, promise, Some(compiled))
                    .map_err(|e| self.classify_msg(&guard, node_label, e))?
            } else {
                ret
            };

            let out_val = js_to_flow(&resolved, &self.store)
                .catch(&ctx)
                .map_err(|e| self.classify_caught(&guard, node_label, e, Some(compiled)))?;

            match out_val {
                FlowValue::Object(map) => Ok(map),
                other => {
                    let mut map = IndexMap::with_capacity(1);
                    map.insert("output".to_owned(), other);
                    Ok(map)
                }
            }
        });

        let idle = Arc::new(RunGuard::unlimited());
        if let Ok(mut ag) = self.active_guard.lock() {
            *ag = Arc::clone(&idle);
        }
        {
            let mut st = self.store.borrow_mut();
            st.clear_handles();
            st.guard = idle;
        }
        self.runtime.run_gc();

        if result.is_ok() {
            guard.check()?;
        }
        result
    }

    fn classify_caught(
        &self,
        guard: &RunGuard,
        node_label: &str,
        err: CaughtError<'_>,
        compiled: Option<&CompiledNodeCode>,
    ) -> FlowError {
        if let Some(tripped) = guard.take_tripped() {
            return tripped;
        }
        let msg = format_caught_error(node_label, err, compiled);
        classify_message_error(msg)
    }

    fn classify_msg(&self, guard: &RunGuard, node_label: &str, msg: String) -> FlowError {
        if let Some(tripped) = guard.take_tripped() {
            return tripped;
        }
        classify_message_error(format!("{node_label}: {msg}"))
    }
}

fn classify_message_error(msg: String) -> FlowError {
    let lower = msg.to_lowercase();
    if lower.contains("out of memory") || lower.contains("memory limit") {
        FlowError::memory_limit(msg)
    } else if lower.contains("interrupted") || lower.contains("timed out") {
        FlowError::timeout(msg)
    } else {
        FlowError::script(msg)
    }
}

fn drive_promise<'js>(
    ctx: &Ctx<'js>,
    promise: Promise<'js>,
    compiled: Option<&CompiledNodeCode>,
) -> Result<JsValue<'js>, String> {
    promise
        .finish::<JsValue<'js>>()
        .catch(ctx)
        .map_err(|e| format_caught_error("runtime", e, compiled))
}

/// Extract `(line, col)` from a QuickJS stack frame mentioning `script.js:LINE:COL`.
fn extract_script_frame_location(stack: &str) -> Option<(u32, u32)> {
    for line in stack.lines() {
        let Some(idx) = line.find("script.js:") else {
            continue;
        };
        let rest = &line[idx + "script.js:".len()..];
        let mut parts = rest.split(':');
        let line_digits: String = parts
            .next()?
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let ln = line_digits.parse::<u32>().ok()?;
        let col = parts
            .next()
            .map(|c| {
                c.chars()
                    .take_while(|ch| ch.is_ascii_digit())
                    .collect::<String>()
            })
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1);
        if ln > 0 {
            return Some((ln, col.max(1)));
        }
    }
    None
}

fn format_caught_error(
    context_label: &str,
    err: CaughtError<'_>,
    compiled: Option<&CompiledNodeCode>,
) -> String {
    match err {
        CaughtError::Error(e) => format!("{context_label}: {e}"),
        CaughtError::Exception(ex) => {
            let msg = ex.message().unwrap_or_else(|| format!("{ex:?}"));
            if let Some(stack) = ex.stack() {
                if let Some((gen_line, gen_col)) = extract_script_frame_location(&stack) {
                    if let Some((user_line, user_col)) =
                        compiled.and_then(|c| c.map_generated_location(gen_line, gen_col))
                    {
                        return format!(
                            "{context_label}: {msg} (line {user_line}, col {user_col})"
                        );
                    }
                    return format!("{context_label}: {msg} (line {gen_line}, col {gen_col})");
                }
                if let Some(first_frame) = stack.lines().next().filter(|l| !l.trim().is_empty()) {
                    return format!("{context_label}: {msg} ({})", first_frame.trim());
                }
            }
            format!("{context_label}: {msg}")
        }
        CaughtError::Value(v) => {
            let s = v
                .as_string()
                .and_then(|s| s.to_string().ok())
                .unwrap_or_else(|| format!("{v:?}"));
            format!("{context_label}: {s}")
        }
    }
}

// ── Value Marshaling (FlowValue <-> rquickjs::Value) ────────────────────────

fn flow_to_js<'js>(
    ctx: &Ctx<'js>,
    val: &FlowValue,
    store: &Rc<RefCell<HostStore>>,
) -> rquickjs::Result<JsValue<'js>> {
    match val {
        FlowValue::Null => Ok(JsValue::new_null(ctx.clone())),
        FlowValue::Bool(b) => Ok(JsValue::new_bool(ctx.clone(), *b)),
        FlowValue::Number(n) => Ok(JsValue::new_float(ctx.clone(), *n)),
        FlowValue::String(s) => Ok(rquickjs::String::from_str(ctx.clone(), s)?.into_value()),
        FlowValue::Bytes(bytes) => {
            let ta = TypedArray::new(ctx.clone(), bytes.as_slice())?;
            Ok(ta.into_value())
        }
        FlowValue::Schematic(s) => {
            let id = store.borrow_mut().insert_schematic(Arc::clone(s));
            wrap_handle(ctx, "build", &id)
        }
        FlowValue::Grid(g) => {
            let id = store.borrow_mut().insert_grid(Arc::clone(g));
            wrap_handle(ctx, "grid", &id)
        }
        FlowValue::Field(f) => {
            let id = store.borrow_mut().insert_field(Arc::clone(f));
            wrap_handle(ctx, "field", &id)
        }
        FlowValue::Material(m) => {
            let id = store.borrow_mut().insert_material(Arc::clone(m));
            wrap_handle(ctx, "material", &id)
        }
        FlowValue::Palette(p) => {
            let id = store.borrow_mut().insert_palette(Arc::clone(p));
            wrap_handle(ctx, "palette", &id)
        }
        FlowValue::Simulation(s) => {
            let id = store.borrow_mut().insert_sim(Arc::clone(s));
            wrap_handle(ctx, "sim", &id)
        }
        FlowValue::Animation(a) => {
            let id = store.borrow_mut().insert_animation(Arc::clone(a));
            wrap_handle(ctx, "animation", &id)
        }
        FlowValue::Image(img) => {
            let make_img: Function<'js> = ctx.globals().get("__makeImage")?;
            let ta = TypedArray::new(ctx.clone(), img.data.as_slice())?;
            make_img.call((img.width, img.height, ta))
        }
        FlowValue::Artifact(art) => {
            let obj = Object::new(ctx.clone())?;
            obj.set("format", art.format.as_str())?;
            obj.set("filename", art.filename.as_str())?;
            obj.set("data", TypedArray::new(ctx.clone(), art.data.as_slice())?)?;
            obj.set("base64", art.base64.as_str())?;
            Ok(obj.into_value())
        }
        FlowValue::List(items) => {
            let arr = Array::new(ctx.clone())?;
            for (i, item) in items.iter().enumerate() {
                arr.set(i, flow_to_js(ctx, item, store)?)?;
            }
            Ok(arr.into_value())
        }
        FlowValue::Object(map) => {
            let obj = Object::new(ctx.clone())?;
            for (k, v) in map {
                obj.set(k.as_str(), flow_to_js(ctx, v, store)?)?;
            }
            Ok(obj.into_value())
        }
    }
}

fn wrap_handle<'js>(ctx: &Ctx<'js>, kind: &str, id: &str) -> rquickjs::Result<JsValue<'js>> {
    let wrap: Function<'js> = ctx.globals().get("__wrapHandle")?;
    wrap.call((kind, id))
}

fn js_to_flow<'js>(
    val: &JsValue<'js>,
    store: &Rc<RefCell<HostStore>>,
) -> rquickjs::Result<FlowValue> {
    js_to_flow_depth(val, store, 0)
}

fn js_to_flow_depth<'js>(
    val: &JsValue<'js>,
    store: &Rc<RefCell<HostStore>>,
    depth: usize,
) -> rquickjs::Result<FlowValue> {
    if depth > 24 || val.is_null() || val.is_undefined() {
        return Ok(FlowValue::Null);
    }
    if let Some(b) = val.as_bool() {
        return Ok(FlowValue::Bool(b));
    }
    if let Some(i) = val.as_int() {
        return Ok(FlowValue::Number(i as f64));
    }
    if let Some(f) = val.as_float() {
        return Ok(FlowValue::Number(f));
    }
    if let Some(s) = val.as_string() {
        return Ok(FlowValue::String(s.to_string()?));
    }
    if let Some(arr) = val.as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for i in 0..arr.len() {
            let item: JsValue<'js> = arr.get(i)?;
            out.push(js_to_flow_depth(&item, store, depth + 1)?);
        }
        return Ok(FlowValue::List(out));
    }
    if let Some(obj) = val.as_object() {
        // TypedArray<u8> -> FlowValue::Bytes
        if let Ok(ta) = TypedArray::<u8>::from_object(obj.clone()) {
            let bytes = unsafe { ta.as_bytes() }.unwrap_or(&[]).to_vec();
            return Ok(FlowValue::Bytes(Arc::new(bytes)));
        }
        // TypedArray<f32> -> FlowValue::List(numbers)
        if let Ok(ta) = TypedArray::<f32>::from_object(obj.clone()) {
            let nums = unsafe { ta.as_slice() }
                .iter()
                .map(|&v| FlowValue::Number(v as f64))
                .collect();
            return Ok(FlowValue::List(nums));
        }

        // Domain handle instance (`Build`, `Grid`, `Field`, `Material`, `Palette`, `Sim`, `BuildAnimation`)
        if let (Ok(kind), Ok(id)) = (
            obj.get::<_, String>("__handleKind"),
            obj.get::<_, String>("__handleId"),
        ) {
            let guard = store.borrow();
            match kind.as_str() {
                "build" => {
                    if let Some(entry) = guard.schematics.get(&id) {
                        return Ok(FlowValue::Schematic(Arc::clone(&entry.schem)));
                    }
                }
                "grid" => {
                    if let Some(g) = guard.grids.get(&id) {
                        return Ok(FlowValue::Grid(Arc::clone(g)));
                    }
                }
                "field" => {
                    if let Some(f) = guard.fields.get(&id) {
                        return Ok(FlowValue::Field(Arc::clone(f)));
                    }
                }
                "material" => {
                    if let Some(m) = guard.materials.get(&id) {
                        return Ok(FlowValue::Material(Arc::clone(m)));
                    }
                }
                "palette" => {
                    if let Some(p) = guard.palettes.get(&id) {
                        return Ok(FlowValue::Palette(Arc::clone(p)));
                    }
                }
                "sim" => {
                    if let Some(s) = guard.sims.get(&id) {
                        return Ok(FlowValue::Simulation(Arc::clone(s)));
                    }
                }
                "animation" => {
                    if let Some(a) = guard.animations.get(&id) {
                        return Ok(FlowValue::Animation(Arc::clone(a)));
                    }
                }
                _ => {}
            }
        }

        // Pixel Image (`Image` class or `{ width, height, data: Uint8Array }`)
        if let (Ok(w), Ok(h), Ok(data_val)) = (
            obj.get::<_, u32>("width"),
            obj.get::<_, u32>("height"),
            obj.get::<_, JsValue<'js>>("data"),
        )
            && let Some(data_obj) = data_val.as_object()
                && let Ok(ta) = TypedArray::<u8>::from_object(data_obj.clone()) {
                    let bytes = unsafe { ta.as_bytes() }.unwrap_or(&[]).to_vec();
                    if w > 0 && h > 0 && bytes.len() == (w as usize) * (h as usize) * 4 {
                        return Ok(FlowValue::Image(Arc::new(RgbaImage::from_rgba(w, h, bytes))));
                    }
                }

        // Export artifact `{ format, filename?, data: Uint8Array | base64 }`
        if let Ok(fmt) = obj.get::<_, String>("format") {
            let has_data = obj.contains_key("data").unwrap_or(false);
            let has_b64 = obj.contains_key("base64").unwrap_or(false);
            if has_data || has_b64 {
                let filename = obj
                    .get::<_, String>("filename")
                    .unwrap_or_else(|_| format!("output.{fmt}"));
                let data_bytes = if let Ok(dv) = obj.get::<_, JsValue<'js>>("data") {
                    if let Some(ta) = dv
                        .as_object()
                        .and_then(|o| TypedArray::<u8>::from_object(o.clone()).ok())
                    {
                        unsafe { ta.as_bytes() }.unwrap_or(&[]).to_vec()
                    } else if let Some(s) = dv.as_string() {
                        base64::engine::general_purpose::STANDARD
                            .decode(s.to_string()?.trim())
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    }
                } else if let Ok(b64) = obj.get::<_, String>("base64") {
                    base64::engine::general_purpose::STANDARD
                        .decode(b64.trim())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let base64 = obj
                    .get::<_, String>("base64")
                    .unwrap_or_else(|_| base64::engine::general_purpose::STANDARD.encode(&data_bytes));
                return Ok(FlowValue::Artifact(Arc::new(Artifact {
                    format: fmt,
                    filename,
                    data: data_bytes,
                    base64,
                    metadata: serde_json::Value::Null,
                })));
            }
        }

        // Plain JS object -> IndexMap<String, FlowValue>
        let mut map = IndexMap::new();
        for prop in obj.props::<String, JsValue<'js>>() {
            let (k, v) = prop?;
            if k.starts_with("__") {
                continue;
            }
            map.insert(k, js_to_flow_depth(&v, store, depth + 1)?);
        }
        return Ok(FlowValue::Object(map));
    }
    Ok(FlowValue::Null)
}
