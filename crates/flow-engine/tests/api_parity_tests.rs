//! Automated single-source-of-truth parity & example execution tests for `flow-api-spec`.
//!
//! 1. `runtime_surface_matches_api_spec_exactly`: Introspects the live QuickJS-NG engine
//!    (globals, class statics, class prototypes, namespace modules, and `input.*`) and fails
//!    if ANY symbol exposed by `flow-engine` is missing from `flow-api-spec` OR if `flow-api-spec`
//!    documents ANY symbol that does not exist at runtime.
//! 2. `every_api_spec_example_executes_successfully`: Runs every `ApiSpec.example` inside
//!    `FlowEngine` and fails if any example throws or returns an error.
//! 3. `every_runnable_guide_snippet_executes_successfully`: Runs every runnable code block
//!    from `flow_api_spec::SCRIPT_GUIDES` inside `FlowEngine`.

use flow_api_spec::{
    API_SPECS, ExampleVerify, GuideBlock, SCRIPT_GUIDES, documented_runtime_keys, search_reference,
};
use flow_engine::{EngineOptions, FlowDocument, FlowEngine, FlowValue, HostProviders, RgbaImage};
use nucleation::{BlockState, UniversalSchematic};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

struct MockOnlineProviders;

impl HostProviders for MockOnlineProviders {
    fn fetch_skin(&self, _username: &str) -> Result<RgbaImage, String> {
        let mut img = RgbaImage::new(64, 64);
        for px in img.data.chunks_exact_mut(4) {
            px[0] = 200;
            px[1] = 155;
            px[2] = 120;
            px[3] = 255;
        }
        Ok(img)
    }

    fn schemati_search(&self, _opts: &Value) -> Result<Value, String> {
        Ok(json!([{ "shortId": "demo", "name": "Demo Tower" }]))
    }

    fn schemati_get_schematic(
        &self,
        _id_or_slug: &str,
        _opts: &Value,
    ) -> Result<UniversalSchematic, String> {
        let mut s = UniversalSchematic::new("Demo".to_owned());
        s.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
        Ok(s)
    }

    fn schemati_get_schematic_data(
        &self,
        id_or_slug: &str,
        _opts: &Value,
    ) -> Result<Value, String> {
        Ok(json!({ "shortId": id_or_slug, "name": "Demo", "blocks": 1 }))
    }

    fn schemati_get_tags(&self) -> Result<Value, String> {
        Ok(json!(["architecture", "redstone", "terrain"]))
    }

    fn schemati_upload_schematic(
        &self,
        _schem: &UniversalSchematic,
        _opts: &Value,
    ) -> Result<Value, String> {
        Ok(json!({ "shortId": "uploaded123", "ok": true }))
    }

    fn schemati_load_schematic(
        &self,
        id_or_slug: &str,
    ) -> Result<(UniversalSchematic, String), String> {
        let mut s = UniversalSchematic::new(id_or_slug.to_owned());
        s.set_block(0, 0, 0, &BlockState::new("minecraft:gold_block"));
        Ok((s, id_or_slug.to_owned()))
    }
}

fn single_code_doc_with_handle(code: &str, handle: Option<&str>) -> FlowDocument {
    let mut edge = json!({ "source": "c", "target": "out" });
    if let Some(h) = handle {
        edge["sourceHandle"] = json!(h);
    }
    let doc = json!({
        "format": 3,
        "nodes": [
            { "id": "c", "type": "code", "data": { "label": "SpecTest", "code": code } },
            { "id": "out", "type": "output", "data": { "label": "result" } }
        ],
        "edges": [edge]
    });
    FlowDocument::from_json_str(&doc.to_string()).expect("valid synthetic FlowDocument")
}

fn single_code_doc(code: &str) -> FlowDocument {
    single_code_doc_with_handle(code, None)
}

#[test]
fn runtime_surface_matches_api_spec_exactly() {
    // Introspect the live QuickJS-NG sandbox by inspecting every Flow-defined global,
    // class static, class prototype member, module property, and `input.*` helper.
    let inspect_script = r##"
const pairs = [];
const push = (recv, name) => pairs.push(recv + "::" + name);

// Built-in ES standard globals that are NOT part of the Flow scripting API
const ES_BUILTINS = new Set([
  "globalThis", "Object", "Function", "Array", "Number", "Boolean", "String",
  "Symbol", "BigInt", "Math", "Date", "RegExp", "Error", "EvalError",
  "RangeError", "ReferenceError", "SyntaxError", "TypeError", "URIError",
  "AggregateError", "InternalError", "JSON", "Promise", "Proxy", "Reflect",
  "Map", "Set", "WeakMap", "WeakSet", "ArrayBuffer", "SharedArrayBuffer",
  "DataView", "Atomics", "Int8Array", "Uint8Array", "Uint8ClampedArray",
  "Int16Array", "Uint16Array", "Int32Array", "Uint32Array", "Float16Array",
  "Float32Array", "Float64Array", "BigInt64Array", "BigUint64Array",
  "WeakRef", "FinalizationRegistry", "Iterator", "DisposableStack",
  "AsyncDisposableStack", "SuppressedError",
  "eval", "isFinite", "isNaN", "parseFloat", "parseInt",
  "decodeURI", "decodeURIComponent", "encodeURI", "encodeURIComponent",
  "escape", "unescape", "Infinity", "NaN", "undefined",
  "DOMException", "atob", "btoa", "performance", "queueMicrotask"
]);

const CLASS_NAMES = [
  "Build", "Grid", "Field", "Material", "Palette",
  "Sim", "SimWatcher", "BuildAnimation", "Image", "McfunctionBuilder", "EffectsBuilder"
];

const MODULE_NAMES = [
  "Blocks", "Calculator", "Random", "Easing", "Table",
  "Bytes", "Progress", "Logger", "Schemati", "Mcfunction", "Effects", "Measure", "world"
];

// 1. Top-level globals defined by prelude.js (lexical const/class/function + globalThis)
const globalCandidates = new Set();
for (const k of Object.getOwnPropertyNames(globalThis)) {
  if (ES_BUILTINS.has(k) || k.startsWith("__")) continue;
  globalCandidates.add(k);
}
for (const name of [...CLASS_NAMES, ...MODULE_NAMES, "console", "preview", "ask", "progress", "input", "effects"]) {
  try {
    if (eval("typeof " + name) !== "undefined") globalCandidates.add(name);
  } catch (_) {}
}
for (const g of globalCandidates) push("global", g);

// 2. Class statics & prototypes
for (const clsName of CLASS_NAMES) {
  const cls = eval(clsName);
  for (const k of Object.getOwnPropertyNames(cls)) {
    if (k === "length" || k === "name" || k === "prototype" || k.startsWith("_")) continue;
    push(clsName, k);
  }
  for (const k of Object.getOwnPropertyNames(cls.prototype)) {
    if (k === "constructor" || k.startsWith("_")) continue;
    push(clsName + "#", k);
  }
}

// Instance own properties on Image (width, height, data)
const sampleImg = Image.create(1, 1);
for (const k of Object.getOwnPropertyNames(sampleImg)) {
  if (!k.startsWith("_")) push("Image#", k);
}

// 3. Namespace modules
for (const modName of MODULE_NAMES) {
  const mod = eval(modName);
  for (const k of Object.getOwnPropertyNames(mod)) {
    if (k.startsWith("_")) continue;
    push(modName, k);
  }
}

// 4. input.* helpers
for (const k of Object.getOwnPropertyNames(input)) {
  if (k.startsWith("_")) continue;
  push("input", k);
}

return { pairs };
"##;

    let mut engine = FlowEngine::new().expect("engine init");
    let res = engine
        .run(&single_code_doc_with_handle(inspect_script, Some("pairs")), &Map::new())
        .expect("introspection script failed");

    let pairs_list = res
        .outputs
        .get("result")
        .or_else(|| res.outputs.get("pairs"))
        .expect("missing pairs output");

    let live_set: BTreeSet<(String, String)> = match pairs_list {
        FlowValue::List(items) => items
            .iter()
            .map(|v| match v {
                FlowValue::String(s) => {
                    let (r, n) = s.split_once("::").expect("recv::name");
                    (r.to_owned(), n.to_owned())
                }
                other => panic!("expected string pair, got {other:?}"),
            })
            .collect(),
        other => panic!("unexpected pairs value: {other:?}"),
    };

    let mut spec_set: BTreeSet<(String, String)> = BTreeSet::new();
    let mut dupes = Vec::new();
    for (r, n) in documented_runtime_keys() {
        let key = (r.to_owned(), n.to_owned());
        if !spec_set.insert(key.clone()) {
            dupes.push(key);
        }
    }
    assert!(dupes.is_empty(), "Duplicate keys in API_SPECS: {dupes:?}");

    // Check unique IDs as well
    let mut ids = BTreeSet::new();
    for spec in API_SPECS {
        assert!(ids.insert(spec.id), "Duplicate ApiSpec id: {}", spec.id);
    }

    let undocumented: Vec<_> = live_set.difference(&spec_set).cloned().collect();
    let phantom: Vec<_> = spec_set.difference(&live_set).cloned().collect();

    assert!(
        undocumented.is_empty() && phantom.is_empty(),
        "API spec / live runtime mismatch!\n  Exposed in runtime but UNDOCUMENTED in flow-api-spec ({}): {:#?}\n  Documented in flow-api-spec but MISSING at runtime ({}): {:#?}",
        undocumented.len(),
        undocumented,
        phantom.len(),
        phantom
    );
}

#[test]
fn every_api_spec_example_executes_successfully() {
    let mut offline_engine = FlowEngine::with_options(EngineOptions {
        use_cache: false,
        ..Default::default()
    })
    .expect("offline engine");

    let mut online_engine = FlowEngine::with_options(EngineOptions {
        use_cache: false,
        ..Default::default()
    })
    .expect("online engine");
    online_engine.set_providers(Arc::new(MockOnlineProviders));

    let mut executed = 0usize;
    let mut failures = Vec::new();

    for spec in API_SPECS {
        let code = match spec.verify {
            ExampleVerify::None => continue,
            ExampleVerify::Standalone | ExampleVerify::WithMockProviders => {
                assert!(
                    !spec.example.trim().is_empty(),
                    "ApiSpec {} has empty example",
                    spec.id
                );
                spec.example.to_owned()
            }
            ExampleVerify::Wrapped { prefix, suffix } => {
                format!("{prefix}\n{}\n{suffix}", spec.example)
            }
        };

        executed += 1;
        let doc = single_code_doc(&code);
        let engine = match spec.verify {
            ExampleVerify::WithMockProviders => &mut online_engine,
            _ => &mut offline_engine,
        };
        if let Err(err) = engine.run(&doc, &Map::new()) {
            failures.push(format!("{} -> {}", spec.id, err));
        }
    }

    assert!(
        executed >= 150,
        "Expected >= 150 runnable API examples, only ran {executed}"
    );
    assert!(
        failures.is_empty(),
        "{} API spec example(s) failed to execute:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn every_runnable_guide_snippet_executes_successfully() {
    let mut engine = FlowEngine::with_options(EngineOptions {
        use_cache: false,
        ..Default::default()
    })
    .expect("engine");

    let mut executed = 0usize;
    let mut failures = Vec::new();

    for guide in SCRIPT_GUIDES {
        for sec in guide.sections {
            for blk in sec.blocks {
                if let GuideBlock::Code {
                    label,
                    code,
                    runnable: true,
                } = blk
                {
                    executed += 1;
                    let doc = single_code_doc(code);
                    if let Err(err) = engine.run(&doc, &Map::new()) {
                        failures.push(format!("{} / {} ({}) -> {}", guide.slug, sec.id, label, err));
                    }
                }
            }
        }
    }

    assert!(
        executed >= 10,
        "Expected >= 10 runnable guide snippets, ran {executed}"
    );
    assert!(
        failures.is_empty(),
        "{} guide snippet(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn plain_language_intent_search_finds_expected_entries() {
    for (query, expected_id) in [
        ("hollow", "Build#.hollowBox"),
        ("gradient", "Material.oklabGradient"),
        ("rotate", "Build#.rotateY"),
        ("erode", "Grid#.erode"),
        ("dither", "Blocks.pixelArt"),
        ("chest", "Build#.setChest"),
        ("nbt", "Build#.setBlockEntity"),
        ("comparator", "Build#.setContainerSignal"),
        ("jukebox", "Build#.setJukebox"),
        ("shopping list", "Build#.counts"),
        ("smu", "Field#.smoothUnion"),
    ] {
        let hits = search_reference(query, None, true, true);
        let top5: Vec<String> = hits
            .iter()
            .take(6)
            .map(|h| match h.kind {
                flow_api_spec::SearchHitKind::Api(s) => s.id.to_owned(),
                flow_api_spec::SearchHitKind::Guide { guide, .. } => guide.slug.to_owned(),
            })
            .collect();
        assert!(
            top5.iter().any(|id| id == expected_id),
            "Search for {query:?} did not surface {expected_id:?} in top 6; got {top5:?}"
        );
    }
}
