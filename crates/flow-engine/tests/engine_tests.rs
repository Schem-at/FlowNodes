use base64::Engine as _;
use flow_engine::{
    encode_png, EngineOptions, FlowDocument, FlowEngine, FlowValue, HostProviders, RgbaImage,
};
use nucleation::formats::schematic;
use nucleation::UniversalSchematic;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::Arc;

struct MockProviders;

impl HostProviders for MockProviders {
    fn fetch_skin(&self, _username: &str) -> Result<RgbaImage, String> {
        // Synthetic 64x64 Minecraft Steve-layout skin with opaque skin/shirt/pants colors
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
fn sandbox_interrupts_infinite_loop_deterministically() {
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
    assert!(
        err.to_lowercase().contains("timed out") || err.to_lowercase().contains("interrupted"),
        "expected timeout error, got: {err}"
    );
    assert!(
        elapsed.as_millis() < 2_000,
        "timeout took too long: {elapsed:?}"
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
fn cycle_detection_returns_clean_error() {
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
    assert!(err.to_lowercase().contains("cycle"), "got: {err}");
}

#[test]
fn control_flow_lazy_branch_switch_repeat_map_bundle_export_zip() {
    // 1. Lazy branch (untaken branch throws — must NOT execute!)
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

    // 2. Repeat + Map + Bundle + Unbundle + Switch + Export ZIP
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

    // Second run with same inputs hits memoization cache for both nodes!
    let res2 = engine.run(&doc, &Map::new()).unwrap();
    assert_eq!(res2.stats.nodes_cached, 2, "both nodes should be memoized");
    assert_eq!(
        res2.outputs["schematic"].as_schematic().unwrap().total_blocks(),
        blocks1
    );

    // Editing preset code transparently falls back to QuickJS-NG and produces the exact same block count!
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
fn c_abi_ffi_executes_flow_and_returns_valid_json() {
    use std::ffi::{CStr, CString};

    let flow_json = CString::new(
        r#"{
          "format": 3,
          "nodes": [
            { "id": "a", "type": "code", "data": { "code": "const b = Build.create('hi'); b.box(0,0,0,2,2,2,'stone'); return { build: b, count: b.blockCount() };" } },
            { "id": "o", "type": "output", "data": { "label": "count" } }
          ],
          "edges": [{ "source": "a", "target": "o", "sourceHandle": "count" }]
        }"#,
    )
    .unwrap();
    let inputs_json = CString::new("{}").unwrap();

    unsafe {
        let ptr = flow_engine::ffi::flow_engine_run_json(
            flow_json.as_ptr(),
            inputs_json.as_ptr(),
            5_000,
        );
        assert!(!ptr.is_null());
        let text = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
        flow_engine::ffi::flow_engine_free_string(ptr);
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["ok"], Value::Bool(true));
        assert_eq!(parsed["outputs"]["count"], json!(27.0));
    }
}

#[test]
fn execute_all_18_reference_format3_flows() {
    let flows_root = Path::new("/Users/harrison/Documents/code/schemati/flow/flows");
    if !flows_root.exists() {
        eprintln!("Skipping 18-flow suite: {} not found", flows_root.display());
        return;
    }

    // Prepare synthetic file inputs for the 3 file-input flows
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
    engine.set_providers(Arc::new(MockProviders));

    let mut failures = Vec::new();
    println!("\n=== Executing all {} Format 3 reference flows ===", cases.len());
    for (rel_path, inp_val) in cases {
        let full = flows_root.join(rel_path);
        let raw = std::fs::read_to_string(&full)
            .unwrap_or_else(|e| panic!("failed reading {}: {e}", full.display()));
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
                assert!(
                    !res.outputs.is_empty(),
                    "{rel_path} produced zero outputs"
                );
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
