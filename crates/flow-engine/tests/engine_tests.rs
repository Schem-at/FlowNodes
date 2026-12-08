use base64::Engine as _;
use flow_engine::{
    encode_png, EngineOptions, ErrorCode, FlowDocument, FlowEngine, FlowValue, HostProviders,
    RgbaImage,
};
use nucleation::formats::schematic;
use nucleation::UniversalSchematic;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct MockProviders {
    progress_msgs: Mutex<Vec<(f64, String)>>,
}

impl MockProviders {
    fn new() -> Self {
        Self {
            progress_msgs: Mutex::new(Vec::new()),
        }
    }
}

impl HostProviders for MockProviders {
    fn on_progress(&self, percent: f64, message: &str) {
        if let Ok(mut g) = self.progress_msgs.lock() {
            g.push((percent, message.to_owned()));
        }
    }

    fn fetch_skin(&self, _username: &str) -> Result<RgbaImage, String> {
        let mut img = RgbaImage::new(64, 64);
        for y in 0..64 {
            for x in 0..64 {
                let idx = (y * 64 + x) * 4;
                img.data[idx] = 200;
                img.data[idx + 1] = 155;
                img.data[idx + 2] = 120;
                img.data[idx + 3] = 255;
            }
        }
        Ok(img)
    }
}

#[test]
fn sandbox_interrupts_infinite_loop_with_timeout_error_code() {
    let doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "spin", "type": "code", "data": { "label": "Spinner", "code": "while (true) {} return { x: 1 };" } },
            { "id": "out", "type": "output", "data": { "label": "result" } }
          ],
          "edges": [{ "source": "spin", "target": "out", "sourceHandle": "x" }]
        }"#,
    )
    .unwrap();

    let mut engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 80,
        ..Default::default()
    })
    .unwrap();

    let start = std::time::Instant::now();
    let err = engine.run(&doc, &Map::new()).unwrap_err();
    let elapsed = start.elapsed();
    assert_eq!(err.code, ErrorCode::Timeout, "expected Timeout, got {err}");
    assert!(
        elapsed.as_millis() < 2_000,
        "timeout took too long: {elapsed:?}"
    );
}

#[test]
fn whole_run_deadline_spans_multiple_nodes_and_repeat_loops() {
    // 10 iterations of a slow loop inside `repeat` must share ONE 120ms deadline (never reset per node).
    let doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "init", "type": "constant", "data": { "value": 0 } },
            { "id": "cnt", "type": "constant", "data": { "value": 500 } },
            {
              "id": "rep",
              "type": "repeat",
              "data": {
                "maxIterations": 500,
                "subgraph": {
                  "format": 3,
                  "nodes": [
                    { "id": "st", "type": "input", "data": { "name": "state" } },
                    { "id": "work", "type": "code", "data": { "code": "function generate(i: { state: number }) { let s = i.state; for (let k = 0; k < 200000; k++) s = (s + k) % 997; return { state: s }; }" } },
                    { "id": "so", "type": "output", "data": { "label": "state" } }
                  ],
                  "edges": [
                    { "source": "st", "target": "work", "targetHandle": "state" },
                    { "source": "work", "target": "so", "sourceHandle": "state" }
                  ]
                }
              }
            }
          ],
          "edges": [
            { "source": "init", "target": "rep", "targetHandle": "initial" },
            { "source": "cnt", "target": "rep", "targetHandle": "count" }
          ]
        }"#,
    )
    .unwrap();

    let mut engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 100,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();

    let start = std::time::Instant::now();
    let err = engine.run(&doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout, "expected Timeout, got {err}");
    assert!(
        start.elapsed().as_millis() < 2_000,
        "whole-run deadline did not trigger promptly: {:?}",
        start.elapsed()
    );
}

#[test]
fn cooperative_cancel_flag_stops_execution_immediately() {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(40));
        cancel_bg.store(true, Ordering::Relaxed);
    });

    let doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "spin", "type": "code", "data": { "code": "let x = 0; while (true) { x++; } return { x };" } }
          ],
          "edges": []
        }"#,
    )
    .unwrap();

    let mut engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 10_000,
        cancel: Some(cancel),
        ..Default::default()
    })
    .unwrap();

    let start = std::time::Instant::now();
    let err = engine.run(&doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled, "expected Cancelled, got {err}");
    assert!(
        start.elapsed().as_millis() < 2_000,
        "cancel took too long: {:?}",
        start.elapsed()
    );
}

#[test]
fn rust_allocation_caps_and_error_codes_are_enforced() {
    let mut engine = FlowEngine::with_options(EngineOptions {
        max_blocks_per_build: 10_000,
        max_grid_cells: 64 * 64,
        max_artifact_bytes: 32,
        max_asset_bytes: 64,
        max_node_executions: 5,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();

    // 1. Huge buildBox -> MemoryLimit (checked BEFORE allocating)
    let box_doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "a", "type": "code", "data": { "code": "const b = Build.create('huge'); b.box(0,0,0,200,200,200,'stone'); return { b };" } }
          ],
          "edges": []
        }"#,
    )
    .unwrap();
    let err = engine.run(&box_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "box cap: {err}");

    // 2. Huge Grid.create -> MemoryLimit
    let grid_doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "g", "type": "code", "data": { "code": "return { g: Grid.create(256, 256, 0) };" } }
          ],
          "edges": []
        }"#,
    )
    .unwrap();
    let err = engine.run(&grid_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "grid cap: {err}");

    // 3. Oversized export -> OutputTooLarge
    let exp_doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "txt", "type": "constant", "data": { "value": "this string is definitely longer than thirty-two bytes!" } },
            { "id": "e", "type": "export", "data": { "format": "txt", "label": "big" } }
          ],
          "edges": [{ "source": "txt", "target": "e" }]
        }"#,
    )
    .unwrap();
    let err = engine.run(&exp_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::OutputTooLarge, "artifact cap: {err}");

    // 4. Oversized asset -> AssetError
    let big_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 256]);
    let asset_doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "a", "type": "asset", "data": { "assetType": "binary", "base64": big_b64 } }
            ],
            "edges": []
        })
        .to_string(),
    )
    .unwrap();
    let err = engine.run(&asset_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::AssetError, "asset cap: {err}");

    // 5. Excess repeat iterations -> LimitExceeded
    let rep_doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "cnt", "type": "constant", "data": { "value": 20 } },
            {
              "id": "rep",
              "type": "repeat",
              "data": {
                "subgraph": {
                  "format": 3,
                  "nodes": [{ "id": "s", "type": "code", "data": { "code": "return { state: 1 };" } }],
                  "edges": []
                }
              }
            }
          ],
          "edges": [{ "source": "cnt", "target": "rep", "targetHandle": "count" }]
        }"#,
    )
    .unwrap();
    let err = engine.run(&rep_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::LimitExceeded, "exec count cap: {err}");

    // 6. Input validation failure -> ValidationError
    let val_doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "n", "type": "input", "data": { "field": { "name": "size", "type": { "kind": "number", "max": 10 } } } }
          ],
          "edges": []
        }"#,
    )
    .unwrap();
    let mut bad_in = Map::new();
    bad_in.insert("size".to_owned(), json!(999));
    let err = engine.run(&val_doc, &bad_in).unwrap_err();
    assert_eq!(err.code, ErrorCode::ValidationError, "validation: {err}");
    assert!(!err.validation_issues.is_empty());
}

#[test]
fn trace_includes_bounded_node_values_and_per_node_progress() {
    let doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "n1", "type": "code", "data": { "label": "Make List", "code": "const arr = []; for (let i = 0; i < 200; i++) arr.push(i); return { list: arr, label: 'ok' };" } },
            { "id": "n2", "type": "code", "data": { "label": "Make Box", "code": "const b = Build.create('b'); b.box(0,0,0,1,1,1,'stone'); return { schematic: b };" } },
            { "id": "out", "type": "output", "data": { "label": "schematic" } }
          ],
          "edges": [
            { "source": "n1", "target": "n2", "sourceHandle": "label", "targetHandle": "tag" },
            { "source": "n2", "target": "out", "sourceHandle": "schematic" }
          ]
        }"#,
    )
    .unwrap();

    let providers = Arc::new(MockProviders::new());
    let mut engine = FlowEngine::with_options(EngineOptions {
        max_trace_value_bytes: 512,
        ..Default::default()
    })
    .unwrap();
    engine.set_providers(providers.clone());

    let res = engine.run(&doc, &Map::new()).unwrap();

    // Per-node trace values are present and size-bounded
    let t1 = &res.trace["n1"];
    let v1 = t1.value.as_ref().expect("n1 trace should contain value");
    let v1_json = serde_json::to_string(v1).unwrap();
    assert!(
        v1_json.contains("__truncated"),
        "200-element list should be truncated in trace summary: {v1_json}"
    );
    let t2 = &res.trace["n2"];
    let v2 = t2.value.as_ref().expect("n2 trace should contain value");
    assert_eq!(v2["schematic"]["blocks"], json!(8));

    // Per-node progress callbacks fired through HostProviders
    let events = providers.progress_msgs.lock().unwrap();
    assert!(
        events.iter().any(|(_, m)| m.contains("node 1 of 2")),
        "expected 'node 1 of 2' progress event, got: {events:?}"
    );
    assert!(
        events.iter().any(|(_, m)| m.contains("2 of 2")),
        "expected '2 of 2' progress event, got: {events:?}"
    );
}

#[test]
fn sandbox_has_zero_ambient_io() {
    let doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            {
              "id": "probe",
              "type": "code",
              "data": {
                "code": "return { hasFetch: typeof fetch !== 'undefined', hasProcess: typeof process !== 'undefined', hasRequire: typeof require !== 'undefined', hasFs: typeof fs !== 'undefined' };"
              }
            }
          ],
          "edges": []
        }"#,
    )
    .unwrap();

    let mut engine = FlowEngine::new().unwrap();
    let res = engine.run(&doc, &Map::new()).unwrap();
    assert_eq!(res.outputs["hasFetch"].as_bool(), Some(false));
    assert_eq!(res.outputs["hasProcess"].as_bool(), Some(false));
    assert_eq!(res.outputs["hasRequire"].as_bool(), Some(false));
    assert_eq!(res.outputs["hasFs"].as_bool(), Some(false));
}

#[test]
fn cycle_detection_returns_cycle_error_code() {
    let doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "a", "type": "code", "data": { "code": "return { x: 1 };" } },
            { "id": "b", "type": "code", "data": { "code": "return { x: 2 };" } }
          ],
          "edges": [
            { "source": "a", "target": "b" },
            { "source": "b", "target": "a" }
          ]
        }"#,
    )
    .unwrap();
    let mut engine = FlowEngine::new().unwrap();
    let err = engine.run(&doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::CycleDetected, "got: {err}");
}

#[test]
fn control_flow_lazy_branch_switch_repeat_map_bundle_export_zip() {
    let branch_doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "flag", "type": "constant", "data": { "value": true } },
            {
              "id": "br",
              "type": "branch",
              "data": {
                "thenSubgraph": {
                  "format": 3,
                  "nodes": [{ "id": "t", "type": "code", "data": { "code": "return { output: 42 };" } }],
                  "edges": []
                },
                "elseSubgraph": {
                  "format": 3,
                  "nodes": [{ "id": "e", "type": "code", "data": { "code": "throw new Error('should never run');" } }],
                  "edges": []
                }
              }
            },
            { "id": "out", "type": "output", "data": { "label": "answer" } }
          ],
          "edges": [
            { "source": "flag", "target": "br", "targetHandle": "condition" },
            { "source": "br", "target": "out", "sourceHandle": "output" }
          ]
        }"#,
    )
    .unwrap();
    let mut engine = FlowEngine::new().unwrap();
    let res = engine.run(&branch_doc, &Map::new()).unwrap();
    assert_eq!(res.outputs["answer"].as_f64(), Some(42.0));

    let pipe_doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "init", "type": "constant", "data": { "value": 1 } },
            { "id": "iters", "type": "constant", "data": { "value": 4 } },
            {
              "id": "rep",
              "type": "repeat",
              "data": {
                "subgraph": {
                  "format": 3,
                  "nodes": [
                    { "id": "st", "type": "input", "data": { "name": "state" } },
                    { "id": "step", "type": "code", "data": { "code": "function generate(inputs: { state: number }) { return { state: inputs.state * 2 }; }" } },
                    { "id": "so", "type": "output", "data": { "label": "state" } }
                  ],
                  "edges": [
                    { "source": "st", "target": "step", "targetHandle": "state" },
                    { "source": "step", "target": "so", "sourceHandle": "state" }
                  ]
                }
              }
            },
            { "id": "arr", "type": "constant", "data": { "value": [10, 20, 30] } },
            {
              "id": "mp",
              "type": "map",
              "data": {
                "resultPort": "result",
                "subgraph": {
                  "format": 3,
                  "nodes": [
                    { "id": "it", "type": "input", "data": { "name": "item" } },
                    { "id": "add", "type": "code", "data": { "code": "function generate(inputs: { item: number }) { return { result: inputs.item + 1 }; }" } },
                    { "id": "ro", "type": "output", "data": { "label": "result" } }
                  ],
                  "edges": [
                    { "source": "it", "target": "add", "targetHandle": "item" },
                    { "source": "add", "target": "ro", "sourceHandle": "result" }
                  ]
                }
              }
            },
            { "id": "pack", "type": "bundle", "data": {} },
            { "id": "unpack", "type": "unbundle", "data": {} },
            { "id": "zipout", "type": "export", "data": { "label": "archive", "format": "zip" } },
            { "id": "pow_out", "type": "output", "data": { "label": "pow2" } },
            { "id": "map_out", "type": "output", "data": { "label": "mapped" } }
          ],
          "edges": [
            { "source": "init", "target": "rep", "targetHandle": "initial" },
            { "source": "iters", "target": "rep", "targetHandle": "count" },
            { "source": "arr", "target": "mp", "targetHandle": "list" },
            { "source": "rep", "target": "pack", "sourceHandle": "state", "targetHandle": "pow2" },
            { "source": "mp", "target": "pack", "sourceHandle": "results", "targetHandle": "mapped" },
            { "source": "pack", "target": "unpack", "sourceHandle": "bundle" },
            { "source": "pack", "target": "zipout", "sourceHandle": "bundle" },
            { "source": "unpack", "target": "pow_out", "sourceHandle": "pow2" },
            { "source": "unpack", "target": "map_out", "sourceHandle": "mapped" }
          ]
        }"#,
    )
    .unwrap();
    let res2 = engine.run(&pipe_doc, &Map::new()).unwrap();
    assert_eq!(res2.outputs["pow2"].as_f64(), Some(16.0));
    match &res2.outputs["mapped"] {
        FlowValue::List(items) => {
            let nums: Vec<f64> = items.iter().filter_map(FlowValue::as_f64).collect();
            assert_eq!(nums, vec![11.0, 21.0, 31.0]);
        }
        other => panic!("expected mapped list, got {other:?}"),
    }
    match &res2.outputs["archive"] {
        FlowValue::Artifact(art) => {
            assert_eq!(art.format, "zip");
            assert!(art.data.starts_with(b"PK\x03\x04"), "valid ZIP header");
        }
        other => panic!("expected zip artifact, got {other:?}"),
    }
}

#[test]
fn native_preset_fast_path_and_custom_code_fallback_and_memoization() {
    let sphere_code = "type Inputs = { radius: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  return { field: Field.sphere(Math.max(1, inputs.radius)) };\n}";
    let vox_code = "type Inputs = { field: Field; material: Material; block: string };\ntype Outputs = { schematic: Build; blocks: number };\nfunction generate(inputs: Inputs): Outputs {\n  const mat = inputs.material || Material.solid(inputs.block || 'minecraft:stone_bricks');\n  const schematic = inputs.field.voxelize(mat, { name: 'Shape' });\n  return { schematic, blocks: schematic.blockCount() };\n}";

    let doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                {
                    "id": "r",
                    "type": "input",
                    "data": { "field": { "name": "radius", "type": { "kind": "number", "default": 6 } } }
                },
                {
                    "id": "s",
                    "type": "code",
                    "data": { "presetId": "shape-sphere", "code": sphere_code }
                },
                {
                    "id": "v",
                    "type": "code",
                    "data": { "presetId": "field-voxelize", "code": vox_code }
                },
                { "id": "out", "type": "output", "data": { "label": "schematic" } }
            ],
            "edges": [
                { "source": "r", "target": "s", "targetHandle": "radius" },
                { "source": "s", "target": "v", "sourceHandle": "field", "targetHandle": "field" },
                { "source": "v", "target": "out", "sourceHandle": "schematic" }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let mut engine = FlowEngine::new().unwrap();
    let res1 = engine.run(&doc, &Map::new()).unwrap();
    assert_eq!(res1.stats.nodes_native, 2, "both presets run natively in Rust");
    assert_eq!(res1.stats.nodes_cached, 0);
    let blocks1 = res1.outputs["schematic"].as_schematic().unwrap().total_blocks();
    assert!(blocks1 > 500, "sphere should have > 500 blocks, got {blocks1}");

    let res2 = engine.run(&doc, &Map::new()).unwrap();
    assert_eq!(res2.stats.nodes_cached, 2, "both nodes should be memoized");
    assert_eq!(
        res2.outputs["schematic"].as_schematic().unwrap().total_blocks(),
        blocks1
    );

    let mut edited_doc = doc.clone();
    edited_doc.nodes[1].data["code"] =
        Value::String(format!("// user customized!\n{sphere_code}"));
    engine.clear_cache();
    let res3 = engine.run(&edited_doc, &Map::new()).unwrap();
    assert_eq!(
        res3.stats.nodes_native, 1,
        "edited node runs in QuickJS-NG, unedited voxelize stays native"
    );
    assert_eq!(
        res3.outputs["schematic"].as_schematic().unwrap().total_blocks(),
        blocks1,
        "QuickJS-NG and native preset produce identical geometry"
    );
}

#[cfg(feature = "ffi")]
#[test]
fn c_abi_ffi_supports_options_artifacts_error_codes_and_interface_inspect() {
    use std::ffi::{CStr, CString};

    let flow_json = CString::new(
        r#"{
          "format": 3,
          "name": "FFI Box",
          "nodes": [
            { "id": "sz", "type": "input", "data": { "field": { "name": "size", "type": { "kind": "number", "default": 2, "max": 10 } } } },
            { "id": "a", "type": "code", "data": { "code": "function generate(i: { size: number }) { const b = Build.create('hi'); b.box(0,0,0,i.size,i.size,i.size,'stone'); return { build: b, count: b.blockCount() }; }" } },
            { "id": "o_b", "type": "output", "data": { "label": "build" } },
            { "id": "o_c", "type": "output", "data": { "label": "count" } }
          ],
          "edges": [
            { "source": "sz", "target": "a", "targetHandle": "size" },
            { "source": "a", "target": "o_b", "sourceHandle": "build" },
            { "source": "a", "target": "o_c", "sourceHandle": "count" }
          ]
        }"#,
    )
    .unwrap();
    let inputs_json = CString::new("{}").unwrap();
    let opts_json = CString::new(r#"{"timeout_ms":5000,"include_artifacts":true}"#).unwrap();

    unsafe {
        // 1. Inspect interface without running
        let inspect_ptr = flow_engine::ffi::flow_engine_inspect_interface_json(flow_json.as_ptr());
        let inspect_text = CStr::from_ptr(inspect_ptr).to_str().unwrap().to_owned();
        flow_engine::ffi::flow_engine_free_string(inspect_ptr);
        let inspect_val: Value = serde_json::from_str(&inspect_text).unwrap();
        assert_eq!(inspect_val["ok"], Value::Bool(true));
        assert_eq!(inspect_val["inputs"][0]["name"], json!("size"));

        // 2. Run with options + artifact base64 output
        let ptr = flow_engine::ffi::flow_engine_run_with_options_json(
            flow_json.as_ptr(),
            inputs_json.as_ptr(),
            opts_json.as_ptr(),
        );
        let text = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
        flow_engine::ffi::flow_engine_free_string(ptr);
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["ok"], Value::Bool(true));
        assert_eq!(parsed["outputs"]["count"], json!(27.0));
        assert_eq!(parsed["artifacts"]["build"]["format"], json!("schem"));
        assert!(!parsed["artifacts"]["build"]["base64"].as_str().unwrap().is_empty());

        // 3. Cap failure returns structured error_code
        let tiny_opts = CString::new(r#"{"max_blocks_per_build":5}"#).unwrap();
        let err_ptr = flow_engine::ffi::flow_engine_run_with_options_json(
            flow_json.as_ptr(),
            inputs_json.as_ptr(),
            tiny_opts.as_ptr(),
        );
        let err_text = CStr::from_ptr(err_ptr).to_str().unwrap().to_owned();
        flow_engine::ffi::flow_engine_free_string(err_ptr);
        let err_val: Value = serde_json::from_str(&err_text).unwrap();
        assert_eq!(err_val["ok"], Value::Bool(false));
        assert_eq!(err_val["error_code"], json!("memory_limit"));
    }
}

#[test]
fn execute_all_18_vendored_reference_format3_flows() {
    let flows_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/flows");
    assert!(
        flows_root.exists(),
        "Vendored reference flows directory missing at {}",
        flows_root.display()
    );

    let mut sample_img = RgbaImage::new(16, 16);
    for y in 0..16 {
        for x in 0..16 {
            let i = (y * 16 + x) * 4;
            sample_img.data[i] = (x * 16) as u8;
            sample_img.data[i + 1] = (y * 16) as u8;
            sample_img.data[i + 2] = 180;
            sample_img.data[i + 3] = 255;
        }
    }
    let png_b64 = base64::engine::general_purpose::STANDARD.encode(encode_png(&sample_img).unwrap());

    let mut sample_schem = UniversalSchematic::new("sample".to_owned());
    sample_schem.fill_cuboid_str((0, 0, 0), (3, 3, 3), "minecraft:stone_bricks");
    let schem_b64 = base64::engine::general_purpose::STANDARD
        .encode(schematic::to_schematic(&sample_schem).unwrap());

    let cube_obj = "\
v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 0 0 1\nv 1 0 1\nv 1 1 1\nv 0 1 1\n\
f 1 2 3 4\nf 5 8 7 6\nf 1 5 6 2\nf 2 6 7 3\nf 3 7 8 4\nf 5 1 4 8\n";
    let obj_b64 = base64::engine::general_purpose::STANDARD.encode(cube_obj.as_bytes());

    let cases: &[(&str, Value)] = &[
        ("build-animation.json", json!({})),
        ("building-footprints.json", json!({})),
        ("circuit-lab.json", json!({})),
        ("island-cabin-builder.json", json!({})),
        ("sdf-playground.json", json!({})),
        ("skin-statue.json", json!({ "username": "Notch" })),
        (
            "image-to-schematic.json",
            json!({
                "file": { "name": "test.png", "base64": png_b64, "mimeType": "image/png" },
                "width": 16
            }),
        ),
        (
            "model-to-schematic.json",
            json!({
                "file": { "name": "cube.obj", "base64": obj_b64 },
                "size": 12
            }),
        ),
        (
            "internal/transform.json",
            json!({
                "file": { "name": "sample.schem", "base64": schem_b64 },
                "schematic": { "name": "sample.schem", "base64": schem_b64 }
            }),
        ),
        ("examples/floating-sanctuary-nodes.json", json!({})),
        ("examples/gpu-barrel-rom.json", json!({})),
        ("examples/input-output-kitchen-sink.json", json!({})),
        ("examples/palette-gradient-studio.json", json!({})),
        ("examples/procedural-island-nodes.json", json!({})),
        ("examples/redstone-signal-analyzer.json", json!({})),
        ("examples/sculpted-archway-nodes.json", json!({})),
        ("examples/terrain-data-pipeline.json", json!({ "size": 64 })),
        ("examples/voxel-dataviz-charts.json", json!({})),
    ];

    let mut engine = FlowEngine::with_options(EngineOptions {
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    engine.set_providers(Arc::new(MockProviders::new()));

    let mut failures = Vec::new();
    println!("\n=== Executing all {} vendored Format 3 reference flows ===", cases.len());
    for (rel_path, inp_val) in cases {
        let full = flows_root.join(rel_path);
        let raw = std::fs::read_to_string(&full)
            .unwrap_or_else(|e| panic!("failed reading vendored fixture {}: {e}", full.display()));
        let doc = FlowDocument::from_json_str(&raw)
            .unwrap_or_else(|e| panic!("failed parsing {}: {e}", full.display()));
        let inputs = inp_val.as_object().cloned().unwrap_or_default();

        match engine.run(&doc, &inputs) {
            Ok(res) => {
                let mut block_info = String::new();
                for (k, v) in &res.outputs {
                    if let FlowValue::Schematic(s) = v {
                        block_info.push_str(&format!(" {k}={}blk", s.total_blocks()));
                    } else if let FlowValue::Artifact(a) = v {
                        block_info.push_str(&format!(" {k}={}({}B)", a.format, a.data.len()));
                    }
                }
                println!(
                    "  [PASS] {:44} {:7.2} ms  nodes={:<2} native={:<2}{}",
                    rel_path,
                    res.stats.total_ms,
                    res.stats.nodes_executed,
                    res.stats.nodes_native,
                    block_info
                );
                assert!(!res.outputs.is_empty(), "{rel_path} produced zero outputs");
                assert!(!res.trace.is_empty(), "{rel_path} produced empty trace");
            }
            Err(err) => {
                println!("  [FAIL] {:44} -> {}", rel_path, err);
                failures.push(format!("{rel_path}: {err}"));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "{} of {} reference flows failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

/// The sphere-and-box smooth union at radius 121: its bounding box is past Nucleation's default
/// sampling limit, and it fills 12,297,456 blocks.
fn large_sdf_union() -> FlowDocument {
    FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "a", "type": "code", "data": { "code": "const r = 121; const f = Field.sphere(r).smoothUnion(Field.box(r * 0.8, r * 0.8, r * 0.8, 1).translate(r, 0, 0), 4); const s = f.voxelize(Material.solid('minecraft:stone'), { name: 'big' }); return { blocks: s.blockCount() };" } }
          ],
          "edges": []
        }"#,
    )
    .unwrap()
}

#[test]
fn sdf_sampling_limit_defaults_to_nucleations_and_can_be_raised() {
    let mut engine = FlowEngine::with_options(EngineOptions {
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = engine.run(&large_sdf_union(), &Map::new()).unwrap_err();
    assert!(
        err.to_string().contains("SDF sampling volume 22403150 exceeds limit 16777216"),
        "default limit: {err}"
    );

    let mut engine = FlowEngine::with_options(EngineOptions {
        max_sdf_sample_volume: 128_000_000,
        max_blocks_per_build: 20_000_000,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let run = engine.run(&large_sdf_union(), &Map::new()).expect("raised limit runs it");
    let blocks = format!("{:?}", run.outputs);
    // True geometric block count of the sphere + translated box smooth union (tiled voxelization
    // avoids Nucleation 06f02b8's partial-edge-chunk air->stone bug on >16M chunked regions).
    assert!(blocks.contains("12297456"), "12.3 million blocks: {blocks}");
}

#[test]
fn block_cap_still_stops_a_large_sdf_build_under_a_raised_sampling_limit() {
    let mut engine = FlowEngine::with_options(EngineOptions {
        max_sdf_sample_volume: 128_000_000,
        max_blocks_per_build: 1_000_000,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = engine.run(&large_sdf_union(), &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "block cap: {err}");
    assert!(
        err.to_string().contains("exceeds max_blocks_per_build (1000000)"),
        "block cap: {err}"
    );
}

#[test]
fn build_from_bytes_accepts_a_large_sdf_build_produced_under_the_same_limits() {
    // 12.3M stone smooth union has a 22.4M bounding-box volume (> 13M max_blocks_per_build,
    // <= 128M max_sdf_sample_volume). A run with those caps must be able to read back
    // any .schem it is allowed to produce.
    let produce_doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "a", "type": "code", "data": { "code": "const r = 121; const f = Field.sphere(r).smoothUnion(Field.box(r * 0.8, r * 0.8, r * 0.8, 1).translate(r, 0, 0), 4); return { s: f.voxelize(Material.solid('minecraft:stone'), { name: 'big' }) };" } },
            { "id": "e", "type": "export", "data": { "format": "schem", "label": "out" } }
          ],
          "edges": [{ "source": "a", "sourceHandle": "s", "target": "e" }]
        }"#,
    )
    .unwrap();

    let opts = EngineOptions {
        max_sdf_sample_volume: 128_000_000,
        max_blocks_per_build: 13_000_000,
        use_cache: false,
        ..Default::default()
    };
    let mut engine = FlowEngine::with_options(opts.clone()).unwrap();
    let res = engine.run(&produce_doc, &Map::new()).expect("produce 12.8M .schem");
    let schem_bytes = match res.outputs.values().next() {
        Some(FlowValue::Artifact(a)) => a.data.clone(),
        other => panic!("expected artifact output, got {other:?}"),
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&schem_bytes);

    let read_doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "src", "type": "asset", "data": { "assetType": "binary", "base64": b64 } },
                { "id": "r", "type": "code", "data": { "code": "const b = Build.fromBytes(inputs.raw, 'schem'); return { blocks: b.blockCount() };" } }
            ],
            "edges": [{ "source": "src", "target": "r", "targetHandle": "raw" }]
        })
        .to_string(),
    )
    .unwrap();
    let mut engine2 = FlowEngine::with_options(opts).unwrap();
    let read_res = engine2
        .run(&read_doc, &Map::new())
        .expect("Build.fromBytes must read back a 12.3M build under the same limits");
    assert_eq!(read_res.outputs["blocks"].as_f64(), Some(12297456.0));
}

#[test]
fn unwired_simple_script_respects_input_helper_defaults() {
    let script = r#"
const base = 7;
return {
  size: input.slider('size', { min: 2, max: 20, step: 1, default: 6 }),
  shorthand: input.slider('shorthand', 12),
  bare: input.slider('bare'),
  dynamic: input.slider('dynamic', { default: base * 3 }),
  offset: input.number('offset', { default: -2.5 }),
  count: input.int('count', 4),
  label: input.text('label', { default: 'tower' }),
  hollow: input.toggle('hollow', { default: true }),
  shape: input.choice('shape', ['cube', 'arch'], 'arch'),
  mode: input.choice('mode', { options: ['a', 'b'], default: 'b' }),
  wall: input.block('wall', 'oak_planks'),
  roof: input.block('roof', { default: 'deepslate_tiles' }),
  pos: input.vec3('pos', [1, 2, 3]),
  player: input.username('player', 'Alex'),
  palPreset: input.palette('pal', { preset: 'wool' }).preset,
};
"#;

    let unwired = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "a", "type": "code", "data": { "code": script } }
            ],
            "edges": []
        })
        .to_string(),
    )
    .unwrap();

    // Static contract extraction keeps literal defaults & metadata
    let contract = unwired.nodes[0].code_contract();
    assert_eq!(
        contract.inputs["size"].explicit_default_json_value(),
        Some(json!(6.0))
    );
    assert_eq!(
        contract.inputs["offset"].explicit_default_json_value(),
        Some(json!(-2.5))
    );
    assert_eq!(
        contract.inputs["hollow"].explicit_default_json_value(),
        Some(json!(true))
    );
    assert_eq!(
        contract.inputs["shape"].explicit_default_json_value(),
        Some(json!("arch"))
    );
    assert_eq!(
        contract.inputs["wall"].explicit_default_json_value(),
        Some(json!("oak_planks"))
    );
    assert_eq!(
        contract.inputs["dynamic"].explicit_default_json_value(),
        None
    );

    let mut engine = FlowEngine::new().unwrap();
    let res = engine.run(&unwired, &Map::new()).unwrap();
    assert_eq!(res.outputs["size"].as_f64(), Some(6.0));
    assert_eq!(res.outputs["shorthand"].as_f64(), Some(12.0));
    assert_eq!(res.outputs["bare"].as_f64(), Some(10.0));
    assert_eq!(res.outputs["dynamic"].as_f64(), Some(21.0));
    assert_eq!(res.outputs["offset"].as_f64(), Some(-2.5));
    assert_eq!(res.outputs["count"].as_f64(), Some(4.0));
    assert_eq!(res.outputs["label"].as_str(), Some("tower"));
    assert_eq!(res.outputs["hollow"].as_bool(), Some(true));
    assert_eq!(res.outputs["shape"].as_str(), Some("arch"));
    assert_eq!(res.outputs["mode"].as_str(), Some("b"));
    assert_eq!(res.outputs["wall"].as_str(), Some("minecraft:oak_planks"));
    assert_eq!(
        res.outputs["roof"].as_str(),
        Some("minecraft:deepslate_tiles")
    );
    assert_eq!(res.outputs["pos"].to_json_summary(), json!([1.0, 2.0, 3.0]));
    assert_eq!(res.outputs["player"].as_str(), Some("Alex"));
    assert_eq!(res.outputs["palPreset"].as_str(), Some("wool"));

    // Wired input node still overrides the script default
    let wired = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "in_sz", "type": "input", "data": { "field": { "name": "size", "type": { "kind": "number", "default": 9 } } } },
                { "id": "a", "type": "code", "data": { "code": script } }
            ],
            "edges": [
                { "source": "in_sz", "target": "a", "targetHandle": "size" }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let wired_res = engine.run(&wired, &Map::new()).unwrap();
    assert_eq!(wired_res.outputs["size"].as_f64(), Some(9.0));
    assert_eq!(wired_res.outputs["hollow"].as_bool(), Some(true));
}

#[test]
fn field_transform_preset_rotates_by_degrees_in_native_and_js() {
    let xform_code = "type Inputs = { field: Field; x: number; y: number; z: number; rot_x: number; rot_y: number; scale: number };\ntype Outputs = { field: Field };\nfunction generate(inputs: Inputs): Outputs {\n  let f = inputs.field;\n  if (inputs.scale !== 1 && inputs.scale > 0) f = f.scale(inputs.scale);\n  if (inputs.rot_x !== 0 || inputs.rot_y !== 0) f = f.rotate(inputs.rot_x, inputs.rot_y, 0);\n  if (inputs.x !== 0 || inputs.y !== 0 || inputs.z !== 0) f = f.translate(inputs.x, inputs.y, inputs.z);\n  return { field: f };\n}";
    let vox_code = "type Inputs = { field: Field; material: Material; block: string };\ntype Outputs = { schematic: Build; blocks: number };\nfunction generate(inputs: Inputs): Outputs {\n  const mat = inputs.material || Material.solid(inputs.block || 'minecraft:stone_bricks');\n  const schematic = inputs.field.voxelize(mat, { name: 'Shape' });\n  return { schematic, blocks: schematic.blockCount() };\n}";

    let doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                {
                    "id": "cyl",
                    "type": "code",
                    "data": { "code": "return { field: Field.cylinder(3, 12) };" }
                },
                {
                    "id": "xf",
                    "type": "code",
                    "data": {
                        "presetId": "field-transform",
                        "code": xform_code,
                        "defaults": { "rot_x": 90, "rot_y": 0, "scale": 1, "x": 0, "y": 0, "z": 0 }
                    }
                },
                {
                    "id": "vox",
                    "type": "code",
                    "data": { "presetId": "field-voxelize", "code": vox_code }
                },
                { "id": "out", "type": "output", "data": { "label": "schematic" } }
            ],
            "edges": [
                { "source": "cyl", "sourceHandle": "field", "target": "xf", "targetHandle": "field" },
                { "source": "xf", "sourceHandle": "field", "target": "vox", "targetHandle": "field" },
                { "source": "vox", "sourceHandle": "schematic", "target": "out" }
            ]
        })
        .to_string(),
    )
    .unwrap();

    // Native preset fast-path
    let mut native_engine = FlowEngine::with_options(EngineOptions {
        use_native_presets: true,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let native_res = native_engine.run(&doc, &Map::new()).unwrap();
    assert_eq!(native_res.stats.nodes_native, 2);
    let native_schem = native_res.outputs["schematic"].as_schematic().unwrap();
    let (nx, ny, nz) = native_schem.get_tight_dimensions();
    assert!(
        nz > ny * 2 && nz >= 20,
        "90-degree rot_x should lay the tall cylinder along Z, got dims=({nx}, {ny}, {nz})"
    );

    // QuickJS fallback must match native preset identically
    let mut js_engine = FlowEngine::with_options(EngineOptions {
        use_native_presets: false,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let js_res = js_engine.run(&doc, &Map::new()).unwrap();
    assert_eq!(js_res.stats.nodes_native, 0);
    let js_schem = js_res.outputs["schematic"].as_schematic().unwrap();
    assert_eq!(js_schem.get_tight_dimensions(), (nx, ny, nz));
    assert_eq!(js_schem.total_blocks(), native_schem.total_blocks());
}

#[test]
fn export_mcstructure_encodes_bedrock_structure_bytes() {
    let doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                {
                    "id": "b",
                    "type": "code",
                    "data": {
                        "code": "const b = Build.create('tower'); b.box(0,0,0,2,3,2,'minecraft:stone_bricks'); return { build: b, jsExport: Blocks.export(b, 'mcstructure'), schemExport: Blocks.export(b, 'schem') };"
                    }
                },
                { "id": "exp_mc", "type": "export", "data": { "format": "mcstructure", "label": "node_mc" } },
                { "id": "exp_sc", "type": "export", "data": { "format": "schem", "label": "node_sc" } },
                { "id": "out_js", "type": "output", "data": { "label": "js_mc" } },
                { "id": "out_sc", "type": "output", "data": { "label": "js_sc" } }
            ],
            "edges": [
                { "source": "b", "sourceHandle": "build", "target": "exp_mc" },
                { "source": "b", "sourceHandle": "build", "target": "exp_sc" },
                { "source": "b", "sourceHandle": "jsExport", "target": "out_js" },
                { "source": "b", "sourceHandle": "schemExport", "target": "out_sc" }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let mut engine = FlowEngine::new().unwrap();
    let res = engine.run(&doc, &Map::new()).unwrap();

    let node_mc = match &res.outputs["node_mc"] {
        FlowValue::Artifact(a) => a,
        other => panic!("expected mcstructure artifact, got {other:?}"),
    };
    let node_sc = match &res.outputs["node_sc"] {
        FlowValue::Artifact(a) => a,
        other => panic!("expected schem artifact, got {other:?}"),
    };
    let js_mc = match &res.outputs["js_mc"] {
        FlowValue::Artifact(a) => a,
        other => panic!("expected JS mcstructure artifact, got {other:?}"),
    };

    assert_eq!(node_mc.format, "mcstructure");
    assert!(node_mc.filename.ends_with(".mcstructure"));
    assert_eq!(js_mc.format, "mcstructure");
    assert_eq!(node_mc.data, js_mc.data, "export node and Blocks.export must match");
    assert_ne!(
        node_mc.data, node_sc.data,
        ".mcstructure bytes must not fall back to .schem encoding"
    );

    let decoded = nucleation::formats::mcstructure::from_mcstructure(&node_mc.data)
        .expect("exported .mcstructure bytes must round-trip via Nucleation");
    assert_eq!(decoded.total_blocks(), 36);
    assert_eq!(decoded.get_tight_dimensions(), (3, 4, 3));
}

#[test]
fn field_smooth_union_zero_performs_hard_union_and_rejects_negative() {
    let doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                {
                    "id": "a",
                    "type": "code",
                    "data": {
                        "code": "const s = Field.sphere(5); const b = Field.box(4, 4, 4, 0).translate(5, 0, 0); const mat = Material.solid('minecraft:stone'); return { hard: s.union(b).voxelize(mat).blockCount(), zero: s.smoothUnion(b, 0).voxelize(mat).blockCount(), smooth: s.smoothUnion(b, 3).voxelize(mat).blockCount() };"
                    }
                }
            ],
            "edges": []
        })
        .to_string(),
    )
    .unwrap();

    let mut engine = FlowEngine::new().unwrap();
    let res = engine.run(&doc, &Map::new()).unwrap();
    let hard = res.outputs["hard"].as_f64().unwrap();
    let zero = res.outputs["zero"].as_f64().unwrap();
    let smooth = res.outputs["smooth"].as_f64().unwrap();
    assert_eq!(zero, hard, "smoothUnion(b, 0) must match hard union(b)");
    assert!(smooth > hard, "smoothUnion(b, 3) should blend extra fillet voxels");

    let bad = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                {
                    "id": "a",
                    "type": "code",
                    "data": { "code": "return Field.sphere(4).smoothUnion(Field.sphere(4), -1);" }
                }
            ],
            "edges": []
        })
        .to_string(),
    )
    .unwrap();
    let err = engine.run(&bad, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::ScriptError);
    assert!(err.to_string().contains("blend k must be finite and >= 0"), "{err}");
}

#[test]
fn max_grid_cells_defaults_to_and_caps_at_nucleation_limit() {
    assert_eq!(
        EngineOptions::default().max_grid_cells,
        nucleation::grid::MAX_GRID_CELLS
    );

    let oversize_grid = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                {
                    "id": "g",
                    "type": "code",
                    "data": { "code": "return { g: Grid.create(2049, 2049, 0) };" }
                }
            ],
            "edges": []
        })
        .to_string(),
    )
    .unwrap();

    // Default options reject 2049x2049 cleanly with MemoryLimit
    let mut default_engine = FlowEngine::new().unwrap();
    let err1 = default_engine.run(&oversize_grid, &Map::new()).unwrap_err();
    assert_eq!(err1.code, ErrorCode::MemoryLimit, "{err1}");
    assert!(
        err1.to_string()
            .contains(&format!("max_grid_cells ({})", nucleation::grid::MAX_GRID_CELLS)),
        "{err1}"
    );

    // Explicitly raising max_grid_cells above Nucleation's hard cap still returns MemoryLimit
    let mut raised_engine = FlowEngine::with_options(EngineOptions {
        max_grid_cells: 4096 * 4096,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err2 = raised_engine.run(&oversize_grid, &Map::new()).unwrap_err();
    assert_eq!(err2.code, ErrorCode::MemoryLimit, "{err2}");
}

#[test]
fn ffi_reuses_upstream_memo_cache_when_only_downstream_node_changes() {
    use std::ffi::{CStr, CString};

    let make_flow = |mult: i32| {
        json!({
            "format": 3,
            "id": "ffi-upstream-reuse",
            "nodes": [
                {
                    "id": "up",
                    "type": "code",
                    "data": { "code": "return { base: 21 };" }
                },
                {
                    "id": "down",
                    "type": "code",
                    "data": { "code": format!("function generate(inputs) {{ return {{ out: inputs.base * {mult} }}; }}") }
                },
                {
                    "id": "sink",
                    "type": "output",
                    "data": { "label": "out", "dataType": "number" }
                }
            ],
            "edges": [
                { "id": "e1", "source": "up", "sourceHandle": "base", "target": "down", "targetHandle": "base" },
                { "id": "e2", "source": "down", "sourceHandle": "out", "target": "sink", "targetHandle": "value" }
            ]
        })
        .to_string()
    };

    let run = |flow_str: &str| -> Value {
        let f = CString::new(flow_str).unwrap();
        let i = CString::new("{}").unwrap();
        let o = CString::new(r#"{"trace":true}"#).unwrap();
        unsafe {
            let ptr = flow_engine::ffi::flow_engine_run_with_options_json(
                f.as_ptr(),
                i.as_ptr(),
                o.as_ptr(),
            );
            let txt = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
            flow_engine::ffi::flow_engine_free_string(ptr);
            serde_json::from_str(&txt).unwrap()
        }
    };

    let r1 = run(&make_flow(2));
    assert_eq!(r1["ok"], Value::Bool(true));
    assert_eq!(r1["outputs"]["out"], json!(42.0));
    assert_eq!(r1["trace"]["up"]["cached"], Value::Bool(false));

    // Edit ONLY downstream node `down`: upstream `up` must be reused from the FFI MemoCache!
    let r2 = run(&make_flow(3));
    assert_eq!(r2["ok"], Value::Bool(true));
    assert_eq!(r2["outputs"]["out"], json!(63.0));
    assert_eq!(r2["trace"]["up"]["cached"], Value::Bool(true));
    assert_eq!(r2["trace"]["down"]["cached"], Value::Bool(false));
}

#[test]
fn palette_blocks_sorted_and_gradient_helpers() {
    let script = r#"
const wool = Palette.wool();
const allWool = wool.blocks();
const idsAlias = wool.ids();
const darkToLight = wool.sorted('lightness');
const lightToDark = wool.sorted('light_to_dark');
const byHue = wool.sorted('hue');
const blockGrad = Palette.gradient('minecraft:black_wool', 'minecraft:white_wool', 5, 'wool');
const hexGrad = Palette.concrete().gradient('#0ea5e9', '#f59e0b', 6);
return {
  woolCount: allWool.length,
  aliasMatch: allWool.length === idsAlias.length,
  darkest: darkToLight[0],
  lightest: darkToLight[darkToLight.length - 1],
  reversedFirst: lightToDark[0],
  hueCount: byHue.length,
  blockGrad,
  hexGradCount: hexGrad.length,
};
"#;
    let doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "p", "type": "code", "data": { "code": script } }
            ],
            "edges": []
        })
        .to_string(),
    )
    .unwrap();
    let mut engine = FlowEngine::new().unwrap();
    let res = engine.run(&doc, &Map::new()).expect("palette helpers run");
    assert_eq!(res.outputs["woolCount"].as_f64(), Some(16.0));
    assert_eq!(res.outputs["aliasMatch"].as_bool(), Some(true));
    assert_eq!(res.outputs["darkest"].as_str(), Some("minecraft:black_wool"));
    assert_eq!(res.outputs["lightest"].as_str(), Some("minecraft:white_wool"));
    assert_eq!(
        res.outputs["reversedFirst"].as_str(),
        Some("minecraft:white_wool")
    );
    assert_eq!(res.outputs["hueCount"].as_f64(), Some(16.0));
    let bg = res.outputs["blockGrad"].to_json_summary();
    let arr = bg.as_array().expect("blockGrad array");
    assert_eq!(arr.len(), 5);
    assert_eq!(arr[0], json!("minecraft:black_wool"));
    assert_eq!(arr[4], json!("minecraft:white_wool"));
    assert_eq!(res.outputs["hexGradCount"].as_f64(), Some(6.0));
}

#[test]
fn target_minecraft_version_controls_litematic_and_schem_exports_and_default_is_unchanged() {
    use flow_engine::{export_value, export_value_for_data_version, resolve_minecraft_data_version};
    use nucleation::formats::{litematic, schematic};
    use quartz_nbt::{io as nbt_io, NbtCompound, NbtList, NbtTag};
    use std::io::Cursor;

    fn read_gz_nbt(bytes: &[u8]) -> NbtCompound {
        nbt_io::read_nbt(&mut Cursor::new(bytes), nbt_io::Flavor::GzCompressed)
            .expect("valid gzipped NBT")
            .0
    }

    // Version string & integer parsing.
    assert_eq!(resolve_minecraft_data_version("1.21.4").unwrap(), 4189);
    assert_eq!(resolve_minecraft_data_version("1.21.11").unwrap(), 4671);
    assert_eq!(resolve_minecraft_data_version("1.20.4").unwrap(), 3700);
    assert_eq!(resolve_minecraft_data_version("1.12.2").unwrap(), 1343);
    assert_eq!(resolve_minecraft_data_version("v1.21.1").unwrap(), 3955);
    assert_eq!(resolve_minecraft_data_version("4189").unwrap(), 4189);
    assert_eq!(
        resolve_minecraft_data_version("latest").unwrap(),
        nucleation::dataconverter::CANONICAL_DATA_VERSION
    );
    assert!(resolve_minecraft_data_version("1.99.9").is_err());
    assert!(resolve_minecraft_data_version("0").is_err());
    assert!(resolve_minecraft_data_version("").is_err());

    let script = r#"
const b = Build.create("version_test");
b.set(0, 0, 0, "minecraft:oak_stairs[facing=north,half=bottom]");
b.setContainer(1, 0, 0, "minecraft:chest[facing=east]", [
  { slot: 0, id: "minecraft:diamond", count: 16 },
]);
b.setSign(2, 0, 0, ["Line 1", "Line 2"]);
return { build: b };
"#;
    let export_doc = |fmt: &str| {
        FlowDocument::from_json_str(
            &json!({
                "format": 3,
                "nodes": [
                    { "id": "c", "type": "code", "data": { "code": script } },
                    { "id": "e", "type": "export", "data": { "format": fmt, "label": "out" } }
                ],
                "edges": [{ "source": "c", "sourceHandle": "build", "target": "e" }]
            })
            .to_string(),
        )
        .unwrap()
    };

    // 1. Default unchanged: target_data_version = None stamps canonical data version on .litematic.
    let mut default_engine = FlowEngine::new().unwrap();
    let def_res = default_engine
        .run(&export_doc("litematic"), &Map::new())
        .unwrap();
    let FlowValue::Artifact(def_art) = &def_res.outputs["out"] else {
        panic!("expected artifact");
    };
    let def_nbt = read_gz_nbt(&def_art.data);
    assert_eq!(
        def_nbt.get::<_, i32>("MinecraftDataVersion").unwrap(),
        nucleation::dataconverter::CANONICAL_DATA_VERSION
    );

    // 2. Targeting 1.21.4 (4189) produces a valid 1.21.4 .litematic (Version 7, SubVersion 1,
    //    MinecraftDataVersion 4189, pre-26.3 Name/Properties palette keys) with zero future-version mismatch.
    let opts_1214 = EngineOptions::default()
        .with_target_mc_version("1.21.4")
        .unwrap();
    let mut engine = FlowEngine::with_options(opts_1214.clone()).unwrap();
    let res_lit = engine.run(&export_doc("litematic"), &Map::new()).unwrap();
    let FlowValue::Artifact(lit_art) = &res_lit.outputs["out"] else {
        panic!("expected litematic artifact");
    };
    let lit_nbt = read_gz_nbt(&lit_art.data);
    assert_eq!(lit_nbt.get::<_, i32>("MinecraftDataVersion").unwrap(), 4189);
    assert_eq!(lit_nbt.get::<_, i32>("Version").unwrap(), 7);
    assert_eq!(lit_nbt.get::<_, i32>("SubVersion").unwrap(), 1);
    let regions = lit_nbt.get::<_, &NbtCompound>("Regions").unwrap();
    let main_region = regions
        .inner()
        .values()
        .next()
        .and_then(|t| match t {
            NbtTag::Compound(c) => Some(c),
            _ => None,
        })
        .expect("Main region compound");
    let palette = main_region.get::<_, &NbtList>("BlockStatePalette").unwrap();
    let first_entry = match palette.as_ref().first().unwrap() {
        NbtTag::Compound(c) => c,
        other => panic!("expected palette compound, got {other:?}"),
    };
    assert!(
        first_entry.contains_key("Name"),
        "1.21.4 palette must use 'Name', not 26.3 'id': {first_entry:?}"
    );
    assert!(!first_entry.contains_key("id"));
    let parsed_lit = litematic::from_litematic(&lit_art.data).expect("reparse 1.21.4 .litematic");
    assert_eq!(parsed_lit.metadata.source_data_version, Some(4189));
    assert_eq!(parsed_lit.total_blocks(), 3);

    // 3. Same engine targeting 1.21.4 for .schem stamps DataVersion = 4189.
    let res_schem = engine.run(&export_doc("schem"), &Map::new()).unwrap();
    let FlowValue::Artifact(schem_art) = &res_schem.outputs["out"] else {
        panic!("expected schem artifact");
    };
    let schem_nbt = read_gz_nbt(&schem_art.data);
    let inner_schem = schem_nbt.get::<_, &NbtCompound>("Schematic").unwrap();
    assert_eq!(inner_schem.get::<_, i32>("DataVersion").unwrap(), 4189);
    let parsed_schem = schematic::from_schematic(&schem_art.data).expect("reparse 1.21.4 .schem");
    assert_eq!(parsed_schem.metadata.source_data_version, Some(4189));
    assert_eq!(parsed_schem.total_blocks(), 3);

    // 4. Targeting 1.20.4 (3700) downgrades to Version 6 + SubVersion 1 + pre-1.20.5 item stack schema,
    //    AND switching target_data_version on a cached FlowEngine invalidates the old version cleanly.
    let opts_1204 = EngineOptions::default()
        .with_target_mc_version("1.20.4")
        .unwrap();
    engine.set_options(opts_1204);
    let res_1204 = engine.run(&export_doc("litematic"), &Map::new()).unwrap();
    let FlowValue::Artifact(lit_1204) = &res_1204.outputs["out"] else {
        panic!("expected 1.20.4 litematic artifact");
    };
    let nbt_1204 = read_gz_nbt(&lit_1204.data);
    assert_eq!(nbt_1204.get::<_, i32>("MinecraftDataVersion").unwrap(), 3700);
    assert_eq!(nbt_1204.get::<_, i32>("Version").unwrap(), 6);
    assert_eq!(nbt_1204.get::<_, i32>("SubVersion").unwrap(), 1);
    let parsed_1204 = litematic::from_litematic(&lit_1204.data).expect("reparse 1.20.4 .litematic");
    assert_eq!(parsed_1204.metadata.source_data_version, Some(3700));
    assert_eq!(parsed_1204.total_blocks(), 3);

    // 5. Direct schematic return (no export node) + Build.export("litematic") in JS both honor target_data_version.
    let direct_doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                {
                    "id": "c",
                    "type": "code",
                    "data": {
                        "code": "const b = Build.create('direct'); b.set(0, 0, 0, 'minecraft:stone'); return { build: b, exported: Blocks.export(b, 'litematic') };"
                    }
                }
            ],
            "edges": []
        })
        .to_string(),
    )
    .unwrap();
    let mut direct_engine = FlowEngine::with_options(EngineOptions {
        target_data_version: Some(4671), // 1.21.11
        ..Default::default()
    })
    .unwrap();
    let direct_res = direct_engine.run(&direct_doc, &Map::new()).unwrap();
    // Exporting the returned FlowValue::Schematic directly (even via plain export_value / Nucleation)
    // already carries data version 4671!
    let via_plain = export_value(&direct_res.outputs["build"], "litematic", "direct").unwrap();
    assert_eq!(
        read_gz_nbt(&via_plain.data)
            .get::<_, i32>("MinecraftDataVersion")
            .unwrap(),
        4671
    );
    // And explicit export_value_for_data_version can also target another version on the fly.
    let via_override =
        export_value_for_data_version(&direct_res.outputs["build"], "litematic", "direct", Some(3955))
            .unwrap();
    assert_eq!(
        read_gz_nbt(&via_override.data)
            .get::<_, i32>("MinecraftDataVersion")
            .unwrap(),
        3955
    );
    // And JS `Blocks.export(b, 'litematic')` honored the run's target_data_version = 4671.
    let js_bytes = match &direct_res.outputs["exported"] {
        FlowValue::Artifact(a) => a.data.clone(),
        FlowValue::Object(exp_obj) => {
            let b64 = exp_obj["base64"].as_str().expect("base64 string");
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .expect("valid base64")
        }
        other => panic!("expected exported artifact/object from Blocks.export, got {other:?}"),
    };
    assert_eq!(
        read_gz_nbt(&js_bytes)
            .get::<_, i32>("MinecraftDataVersion")
            .unwrap(),
        4671
    );

    // 6. C-ABI FFI accepts `target_mc_version` and `target_data_version`.
    #[cfg(feature = "ffi")]
    {
        use std::ffi::{CStr, CString};
        let flow_c = CString::new(
            json!({
                "format": 3,
                "nodes": [
                    { "id": "c", "type": "code", "data": { "code": script } },
                    { "id": "e", "type": "export", "data": { "format": "litematic", "label": "out" } }
                ],
                "edges": [{ "source": "c", "sourceHandle": "build", "target": "e" }]
            })
            .to_string(),
        )
        .unwrap();
        let inp_c = CString::new("{}").unwrap();
        let opt_c = CString::new(
            json!({ "target_mc_version": "1.21.4", "include_artifacts": true }).to_string(),
        )
        .unwrap();
        let ptr = unsafe {
            flow_engine::ffi::flow_engine_run_with_options_json(
                flow_c.as_ptr(),
                inp_c.as_ptr(),
                opt_c.as_ptr(),
            )
        };
        let raw = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
        unsafe { flow_engine::ffi::flow_engine_free_string(ptr) };
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["ok"], Value::Bool(true), "ffi response: {parsed}");
        let b64 = parsed["artifacts"]["out"]["base64"].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        assert_eq!(
            read_gz_nbt(&bytes)
                .get::<_, i32>("MinecraftDataVersion")
                .unwrap(),
            4189
        );
    }

    // 7. Invalid target_data_version returns an error.
    let mut bad_engine = FlowEngine::with_options(EngineOptions {
        target_data_version: Some(12),
        ..Default::default()
    })
    .unwrap();
    assert!(bad_engine.run(&direct_doc, &Map::new()).is_err());
}

#[test]
fn text_components_match_target_minecraft_version_across_signs_containers_lecterns_items_and_lore() {
    use quartz_nbt::{io as nbt_io, NbtCompound, NbtList, NbtTag};
    use std::io::Cursor;

    fn read_gz_nbt(bytes: &[u8]) -> NbtCompound {
        nbt_io::read_nbt(&mut Cursor::new(bytes), nbt_io::Flavor::GzCompressed)
            .expect("valid gzipped NBT")
            .0
    }

    fn find_litematic_be(root: &NbtCompound, x: i32, y: i32, z: i32) -> &NbtCompound {
        let regions = root.get::<_, &NbtCompound>("Regions").unwrap();
        let region = regions
            .inner()
            .values()
            .next()
            .and_then(|t| match t {
                NbtTag::Compound(c) => Some(c),
                _ => None,
            })
            .unwrap();
        let tes = region.get::<_, &NbtList>("TileEntities").unwrap();
        for tag in tes.as_ref() {
            if let NbtTag::Compound(c) = tag
                && c.get::<_, i32>("x").ok() == Some(x)
                && c.get::<_, i32>("y").ok() == Some(y)
                && c.get::<_, i32>("z").ok() == Some(z)
            {
                return c;
            }
        }
        panic!("missing litematic tile entity at ({x},{y},{z})");
    }

    fn find_litematic_entity(root: &NbtCompound) -> &NbtCompound {
        let regions = root.get::<_, &NbtCompound>("Regions").unwrap();
        let region = regions
            .inner()
            .values()
            .next()
            .and_then(|t| match t {
                NbtTag::Compound(c) => Some(c),
                _ => None,
            })
            .unwrap();
        let entities = region.get::<_, &NbtList>("Entities").unwrap();
        match entities.as_ref().first().expect("item frame entity") {
            NbtTag::Compound(c) => c,
            other => panic!("expected entity compound, got {other:?}"),
        }
    }

    fn find_schem_be(root: &NbtCompound, x: i32, y: i32, z: i32) -> &NbtCompound {
        let schem = root.get::<_, &NbtCompound>("Schematic").unwrap();
        let blocks = schem.get::<_, &NbtCompound>("Blocks").unwrap();
        let bes = blocks.get::<_, &NbtList>("BlockEntities").unwrap();
        for tag in bes.as_ref() {
            if let NbtTag::Compound(c) = tag
                && let Ok(pos) = c.get::<_, &[i32]>("Pos")
                && pos == [x, y, z]
            {
                return c.get::<_, &NbtCompound>("Data").unwrap();
            }
        }
        panic!("missing schem block entity at ({x},{y},{z})");
    }

    let script = r#"
const b = Build.create("text_versions");
b.setSign(0, 0, 0, ["Storage Bay", "Sig: 13"], {
  wood: "spruce",
  wall: true,
  backLines: ["Back Line"],
});
// Raw JSON-encoded sign text (legacy SNBT) must normalize to NBT components for 1.21.5+.
b.set(1, 0, 0, "minecraft:oak_sign[rotation=0]");
b.setBlockEntity(
  1, 0, 0,
  "minecraft:sign",
  '{front_text:{messages:["{\\"text\\":\\"Raw Plain\\"}","{\\"text\\":\\"Gold\\",\\"color\\":\\"gold\\",\\"bold\\":true}","",""],color:"black",has_glowing_text:0b},back_text:{messages:["","","",""],color:"black",has_glowing_text:0b},is_waxed:0b}'
);
b.setChest(2, 0, 0, [
  { slot: 0, id: "minecraft:compass", count: 1, name: "Home" },
], { facing: "north", name: "Treasure Chest" });
// Chest with item_name + lore components (some JSON, some plain).
b.set(3, 0, 0, "minecraft:chest[facing=north]");
b.setBlockEntity(
  3, 0, 0,
  "minecraft:chest",
  '{CustomName:"{\\"text\\":\\"Relic Box\\"}",Items:[{Slot:0b,id:"minecraft:diamond_sword",count:1,components:{"minecraft:item_name":"{\\"text\\":\\"Relic\\"}","minecraft:lore":["{\\"text\\":\\"Line A\\"}","{\\"text\\":\\"Rare\\",\\"color\\":\\"aqua\\"}"]}}]}'
);
b.setLectern(4, 0, 0, ["Welcome to Storage", "Page 2"], {
  title: "Manual",
  author: "Flow",
  facing: "north",
  page: 1,
});
b.setItemFrame(5, 0, 0, "minecraft:nether_star", {
  facing: "south",
  glowing: true,
  name: "Beacon Star",
});
return { build: b };
"#;
    let export_doc = |fmt: &str| {
        FlowDocument::from_json_str(
            &json!({
                "format": 3,
                "nodes": [
                    { "id": "c", "type": "code", "data": { "code": script } },
                    { "id": "e", "type": "export", "data": { "format": fmt, "label": "out" } }
                ],
                "edges": [{ "source": "c", "sourceHandle": "build", "target": "e" }]
            })
            .to_string(),
        )
        .unwrap()
    };

    // 1. Minecraft 1.21.5 (4325) & 1.21.11 (4671): native NBT text components everywhere.
    for ver in ["1.21.5", "1.21.11"] {
        let mut engine = FlowEngine::with_options(
            EngineOptions::default()
                .with_target_mc_version(ver)
                .unwrap(),
        )
        .unwrap();

        for fmt in ["litematic", "schem"] {
            let res = engine.run(&export_doc(fmt), &Map::new()).unwrap();
            let FlowValue::Artifact(art) = &res.outputs["out"] else {
                panic!("expected artifact");
            };
            let root = read_gz_nbt(&art.data);
            let get_be = |x| {
                if fmt == "litematic" {
                    find_litematic_be(&root, x, 0, 0)
                } else {
                    find_schem_be(&root, x, 0, 0)
                }
            };

            // Sign (0,0,0): plain NBT strings, NOT `{"text":...}`.
            let sign0 = get_be(0);
            let msgs0 = sign0
                .get::<_, &NbtCompound>("front_text")
                .unwrap()
                .get::<_, &NbtList>("messages")
                .unwrap();
            assert_eq!(msgs0.as_ref()[0], NbtTag::String("Storage Bay".to_owned()));
            assert_eq!(msgs0.as_ref()[1], NbtTag::String("Sig: 13".to_owned()));
            assert_eq!(msgs0.as_ref()[2], NbtTag::String(String::new()));

            // Raw JSON sign (1,0,0): mixed plain + styled lines homogenize to TAG_List<Compound>
            // so binary NBT stays strictly homogeneous for Minecraft 1.21.5+.
            let sign1 = get_be(1);
            let msgs1 = sign1
                .get::<_, &NbtCompound>("front_text")
                .unwrap()
                .get::<_, &NbtList>("messages")
                .unwrap();
            match &msgs1.as_ref()[0] {
                NbtTag::Compound(c) => {
                    assert_eq!(c.get::<_, &str>("text").unwrap(), "Raw Plain");
                }
                other => panic!("{ver}/{fmt}: expected homogenized Compound, got {other:?}"),
            }
            match &msgs1.as_ref()[1] {
                NbtTag::Compound(c) => {
                    assert_eq!(c.get::<_, &str>("text").unwrap(), "Gold");
                    assert_eq!(c.get::<_, &str>("color").unwrap(), "gold");
                    assert_eq!(c.get::<_, i8>("bold").unwrap(), 1);
                }
                other => panic!("{ver}/{fmt}: expected styled Compound, got {other:?}"),
            }

            // Chest (2,0,0): CustomName + item custom_name are plain NBT strings.
            let chest2 = get_be(2);
            assert_eq!(
                chest2.get::<_, &str>("CustomName").unwrap(),
                "Treasure Chest"
            );
            let items2 = chest2.get::<_, &NbtList>("Items").unwrap();
            let NbtTag::Compound(compass) = &items2.as_ref()[0] else {
                panic!("expected compass");
            };
            let comp2 = compass.get::<_, &NbtCompound>("components").unwrap();
            assert_eq!(
                comp2.get::<_, &str>("minecraft:custom_name").unwrap(),
                "Home"
            );

            // Relic chest (3,0,0): CustomName, item_name, and lore normalized to 1.21.5+ NBT.
            let chest3 = get_be(3);
            assert_eq!(chest3.get::<_, &str>("CustomName").unwrap(), "Relic Box");
            let items3 = chest3.get::<_, &NbtList>("Items").unwrap();
            let NbtTag::Compound(sword) = &items3.as_ref()[0] else {
                panic!("expected sword");
            };
            let comp3 = sword.get::<_, &NbtCompound>("components").unwrap();
            assert_eq!(
                comp3.get::<_, &str>("minecraft:item_name").unwrap(),
                "Relic"
            );
            let lore3 = comp3.get::<_, &NbtList>("minecraft:lore").unwrap();
            match &lore3.as_ref()[0] {
                NbtTag::Compound(c) => {
                    assert_eq!(c.get::<_, &str>("text").unwrap(), "Line A");
                }
                other => panic!("{ver}/{fmt}: expected homogenized lore Compound, got {other:?}"),
            }
            match &lore3.as_ref()[1] {
                NbtTag::Compound(c) => {
                    assert_eq!(c.get::<_, &str>("text").unwrap(), "Rare");
                    assert_eq!(c.get::<_, &str>("color").unwrap(), "aqua");
                }
                other => panic!("{ver}/{fmt}: expected lore Compound, got {other:?}"),
            }

            // Lectern (4,0,0): book pages[].raw is plain NBT string (title.raw remains plain string).
            let lectern = get_be(4);
            let book = lectern.get::<_, &NbtCompound>("Book").unwrap();
            let wbc = book
                .get::<_, &NbtCompound>("components")
                .unwrap()
                .get::<_, &NbtCompound>("minecraft:written_book_content")
                .unwrap();
            assert_eq!(
                wbc.get::<_, &NbtCompound>("title")
                    .unwrap()
                    .get::<_, &str>("raw")
                    .unwrap(),
                "Manual"
            );
            let pages = wbc.get::<_, &NbtList>("pages").unwrap();
            let NbtTag::Compound(p0) = &pages.as_ref()[0] else {
                panic!("expected page compound");
            };
            assert_eq!(p0.get::<_, &str>("raw").unwrap(), "Welcome to Storage");

            // Item frame entity in litematic: item custom_name is plain NBT string.
            if fmt == "litematic" {
                let frame = find_litematic_entity(&root);
                let item = frame.get::<_, &NbtCompound>("Item").unwrap();
                let comp = item.get::<_, &NbtCompound>("components").unwrap();
                assert_eq!(
                    comp.get::<_, &str>("minecraft:custom_name").unwrap(),
                    "Beacon Star"
                );
            }
        }
    }

    // 2. Minecraft 1.21.4 (4189): JSON-encoded strings everywhere.
    {
        let mut engine = FlowEngine::with_options(
            EngineOptions::default()
                .with_target_mc_version("1.21.4")
                .unwrap(),
        )
        .unwrap();
        let res = engine.run(&export_doc("litematic"), &Map::new()).unwrap();
        let FlowValue::Artifact(art) = &res.outputs["out"] else {
            panic!("expected artifact");
        };
        let root = read_gz_nbt(&art.data);

        let sign0 = find_litematic_be(&root, 0, 0, 0);
        let msgs0 = sign0
            .get::<_, &NbtCompound>("front_text")
            .unwrap()
            .get::<_, &NbtList>("messages")
            .unwrap();
        assert_eq!(
            msgs0.as_ref()[0],
            NbtTag::String(r#"{"text":"Storage Bay"}"#.to_owned())
        );

        let chest2 = find_litematic_be(&root, 2, 0, 0);
        assert_eq!(
            chest2.get::<_, &str>("CustomName").unwrap(),
            r#"{"text":"Treasure Chest"}"#
        );
        let items2 = chest2.get::<_, &NbtList>("Items").unwrap();
        let NbtTag::Compound(compass) = &items2.as_ref()[0] else {
            panic!("expected compass");
        };
        let comp2 = compass.get::<_, &NbtCompound>("components").unwrap();
        assert_eq!(
            comp2.get::<_, &str>("minecraft:custom_name").unwrap(),
            r#"{"text":"Home"}"#
        );

        let lectern = find_litematic_be(&root, 4, 0, 0);
        let wbc = lectern
            .get::<_, &NbtCompound>("Book")
            .unwrap()
            .get::<_, &NbtCompound>("components")
            .unwrap()
            .get::<_, &NbtCompound>("minecraft:written_book_content")
            .unwrap();
        // Title stays plain string, page raw becomes JSON string in 1.20.5-1.21.4.
        assert_eq!(
            wbc.get::<_, &NbtCompound>("title")
                .unwrap()
                .get::<_, &str>("raw")
                .unwrap(),
            "Manual"
        );
        let pages = wbc.get::<_, &NbtList>("pages").unwrap();
        let NbtTag::Compound(p0) = &pages.as_ref()[0] else {
            panic!("expected page compound");
        };
        assert_eq!(
            p0.get::<_, &str>("raw").unwrap(),
            r#"{"text":"Welcome to Storage"}"#
        );

        let frame = find_litematic_entity(&root);
        let comp = frame
            .get::<_, &NbtCompound>("Item")
            .unwrap()
            .get::<_, &NbtCompound>("components")
            .unwrap();
        assert_eq!(
            comp.get::<_, &str>("minecraft:custom_name").unwrap(),
            r#"{"text":"Beacon Star"}"#
        );
    }

    // 3. Minecraft 1.20.4 (3700): pre-component `tag` + JSON strings everywhere.
    {
        let mut engine = FlowEngine::with_options(
            EngineOptions::default()
                .with_target_mc_version("1.20.4")
                .unwrap(),
        )
        .unwrap();
        let res = engine.run(&export_doc("litematic"), &Map::new()).unwrap();
        let FlowValue::Artifact(art) = &res.outputs["out"] else {
            panic!("expected artifact");
        };
        let root = read_gz_nbt(&art.data);

        let chest2 = find_litematic_be(&root, 2, 0, 0);
        assert_eq!(
            chest2.get::<_, &str>("CustomName").unwrap(),
            r#"{"text":"Treasure Chest"}"#
        );
        let items2 = chest2.get::<_, &NbtList>("Items").unwrap();
        let NbtTag::Compound(compass) = &items2.as_ref()[0] else {
            panic!("expected compass");
        };
        assert_eq!(
            compass
                .get::<_, &NbtCompound>("tag")
                .unwrap()
                .get::<_, &NbtCompound>("display")
                .unwrap()
                .get::<_, &str>("Name")
                .unwrap(),
            r#"{"text":"Home"}"#
        );

        let chest3 = find_litematic_be(&root, 3, 0, 0);
        let items3 = chest3.get::<_, &NbtList>("Items").unwrap();
        let NbtTag::Compound(sword) = &items3.as_ref()[0] else {
            panic!("expected sword");
        };
        let lore3 = sword
            .get::<_, &NbtCompound>("tag")
            .unwrap()
            .get::<_, &NbtCompound>("display")
            .unwrap()
            .get::<_, &NbtList>("Lore")
            .unwrap();
        assert_eq!(
            lore3.as_ref()[0],
            NbtTag::String(r#"{"text":"Line A"}"#.to_owned())
        );

        let lectern = find_litematic_be(&root, 4, 0, 0);
        let book_pages = lectern
            .get::<_, &NbtCompound>("Book")
            .unwrap()
            .get::<_, &NbtCompound>("tag")
            .unwrap()
            .get::<_, &NbtList>("pages")
            .unwrap();
        assert_eq!(
            book_pages.as_ref()[0],
            NbtTag::String(r#"{"text":"Welcome to Storage"}"#.to_owned())
        );
    }
}
