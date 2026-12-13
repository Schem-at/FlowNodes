//! Integration tests for community automations, `input.event`, `effects` builder,
//! plain-JSON `input.file` runs with no schematic output, and the local dry-run harness.

use base64::Engine as _;
use flow_engine::{
    export_value, FlowEngine, FlowValue, EXAMPLE_PALETTE_DENSITY, EXAMPLE_PALETTE_TAGGER,
    EXAMPLE_SIZE_LIMIT_CHECKER, EXAMPLE_VERIFICATION_GATE,
};
use nucleation::formats::litematic::{from_litematic, to_litematic};
use nucleation::formats::schematic::to_schematic;
use nucleation::{BlockState, UniversalSchematic};
use std::sync::Arc;
use serde_json::{json, Value};

fn make_schem_bytes(blocks: &[(i32, i32, i32, &str)]) -> Vec<u8> {
    let mut s = UniversalSchematic::new("TestBuild".to_owned());
    for &(x, y, z, id) in blocks {
        s.set_block(x, y, z, &BlockState::new(id));
    }
    to_schematic(&s).expect("encode .schem")
}

#[test]
fn plain_json_script_with_input_file_needs_no_schematic_output() {
    let mut engine = FlowEngine::new().expect("engine");
    let bytes = make_schem_bytes(&[
        (0, 0, 0, "minecraft:stone"),
        (1, 0, 0, "minecraft:stone"),
        (0, 1, 0, "minecraft:oak_planks"),
    ]);
    let code = r#"
const file = input.file('file');
if (!file) return { refused: 'missing file' };
const b = Build.fromBytes(file);
const m = Blocks.measure(b);
return { dimensions: m.dimensions, block_count: m.block_count };
"#;
    let report = engine.run_event_script(code, &json!({ "type": "manual" }), Some(("mini.schem", &bytes)));
    assert!(report.ok, "expected ok, got error={:?} refused={:?}", report.error, report.refused);
    assert!(report.effects.is_empty());
    assert_eq!(report.data.get("block_count"), Some(&json!(3)));
    assert_eq!(report.data.get("dimensions"), Some(&json!([2, 2, 1])));
}

#[test]
fn size_limit_checker_passes_and_fails_cleanly() {
    let mut engine = FlowEngine::new().expect("engine");
    let small = make_schem_bytes(&[
        (0, 0, 0, "minecraft:stone_bricks"),
        (3, 2, 3, "minecraft:stone_bricks"),
    ]);
    let event = json!({
        "type": "item.uploaded",
        "item": { "id": "sub_1", "kind": "schematic", "title": "Mini Arch" },
        "tags": ["competition"],
        "fields": {},
        "actor": { "id": "u_1", "username": "Alex", "role": "member" },
        "definitions": { "tags": {}, "fields": { "max_dimension": 8, "max_blocks": 100 } }
    });

    let ok_rep = engine.run_event_script(EXAMPLE_SIZE_LIMIT_CHECKER, &event, Some(("mini.schem", &small)));
    assert!(ok_rep.ok, "err={:?}", ok_rep.error);
    assert_eq!(ok_rep.data.get("within_limits"), Some(&json!(true)));
    assert!(ok_rep.effects.iter().any(|e| e["type"] == "add_tag" && e["tag"] == "within-limits"));
    assert!(ok_rep.effects.iter().any(|e| e["type"] == "sign_off" && e["action"] == "size-check" && e["approved"] == true));
    assert!(ok_rep.effects.iter().any(|e| e["type"] == "set_field" && e["field"] == "block_count" && e["value"] == 2 && e["measured"] == true));

    // Oversized against tight max_dimension = 2
    let tight_event = json!({
        "type": "item.uploaded",
        "item": { "id": "sub_2", "kind": "schematic", "title": "Too Wide" },
        "definitions": { "fields": { "max_dimension": 2, "max_blocks": 100 } }
    });
    let fail_rep = engine.run_event_script(EXAMPLE_SIZE_LIMIT_CHECKER, &tight_event, Some(("wide.schem", &small)));
    assert!(fail_rep.ok);
    assert_eq!(fail_rep.data.get("within_limits"), Some(&json!(false)));
    assert!(fail_rep.effects.iter().any(|e| e["type"] == "add_tag" && e["tag"] == "over-limit"));
    assert!(fail_rep.effects.iter().any(|e| e["type"] == "note" && e["visibility"] == "owner"));
}

#[test]
fn palette_tagger_detects_families_and_banned_blocks() {
    let mut engine = FlowEngine::new().expect("engine");
    let build = make_schem_bytes(&[
        (0, 0, 0, "minecraft:stone_bricks"),
        (1, 0, 0, "minecraft:stone_bricks"),
        (2, 0, 0, "minecraft:redstone_wire"),
        (3, 0, 0, "minecraft:command_block"),
    ]);
    let event = json!({
        "type": "item.uploaded",
        "item": { "id": "item_9", "kind": "schematic", "title": "Suspicious Contraption" },
        "tags": []
    });

    let rep = engine.run_event_script(EXAMPLE_PALETTE_TAGGER, &event, Some(("cb.schem", &build)));
    assert!(rep.ok, "err={:?}", rep.error);
    assert!(rep.effects.iter().any(|e| e["type"] == "add_tag" && e["tag"] == "redstone"));
    assert!(rep.effects.iter().any(|e| e["type"] == "add_tag" && e["tag"] == "stonework"));
    assert!(rep.effects.iter().any(|e| e["type"] == "add_tag" && e["tag"] == "contains-banned-blocks"));
    assert!(rep.effects.iter().any(|e| e["type"] == "fire_event" && e["event"] == "needs-review"));
    assert!(rep.effects.iter().any(|e| e["type"] == "note" && e["visibility"] == "staff"));
}

#[test]
fn verification_gate_signs_off_and_fires_custom_event() {
    let mut engine = FlowEngine::new().expect("engine");
    let event = json!({
        "type": "field.changed",
        "item": { "id": "door_7", "kind": "schematic", "title": "Instant 3x3" },
        "tags": ["doors"],
        "fields": { "open_ticks": 4, "close_ticks": 4, "repeatable": true }
    });
    let rep = engine.run_event_script(EXAMPLE_VERIFICATION_GATE, &event, None);
    assert!(rep.ok, "err={:?}", rep.error);
    assert_eq!(rep.data.get("ready"), Some(&json!(true)));
    assert!(rep.effects.iter().any(|e| e["type"] == "add_tag" && e["tag"] == "instant"));
    assert!(rep.effects.iter().any(|e| e["type"] == "sign_off" && e["action"] == "verify"));
    assert!(rep.effects.iter().any(|e| e["type"] == "fire_event" && e["event"] == "door-verified"));

    // Non-repeatable door flags not-repeatable and does NOT sign off
    let bad = json!({
        "type": "field.changed",
        "item": { "id": "door_8", "kind": "schematic", "title": "Flaky Door" },
        "fields": { "open_ticks": 8, "close_ticks": 10, "repeatable": false }
    });
    let bad_rep = engine.run_event_script(EXAMPLE_VERIFICATION_GATE, &bad, None);
    assert!(bad_rep.ok);
    assert!(bad_rep.effects.iter().any(|e| e["type"] == "add_tag" && e["tag"] == "not-repeatable"));
    assert!(!bad_rep.effects.iter().any(|e| e["type"] == "sign_off"));
}

#[test]
fn effects_builder_is_isolated_per_run_and_fails_closed() {
    let mut engine = FlowEngine::new().expect("engine");

    // Run 1 queues a tag
    let r1 = engine.run_event_script(
        "effects.addTag('first'); return { effects };",
        &json!({ "type": "manual" }),
        None,
    );
    assert!(r1.ok);
    assert_eq!(r1.effects.len(), 1);

    // Run 2 starts completely empty (no bleed from Run 1)
    let r2 = engine.run_event_script(
        "return { effects, count: effects.size() };",
        &json!({ "type": "manual" }),
        None,
    );
    assert!(r2.ok);
    assert_eq!(r2.effects.len(), 0);
    assert_eq!(r2.data.get("count"), Some(&json!(0)));

    // Refused run fails closed: drops all previously queued effects
    let r3 = engine.run_event_script(
        "effects.addTag('should-drop'); return { effects, refused: 'Unsupported entity' };",
        &json!({ "type": "manual" }),
        None,
    );
    assert!(!r3.ok);
    assert!(r3.effects.is_empty());
    assert_eq!(r3.refused.as_deref(), Some("Unsupported entity"));

    // Invalid effect call throws and fails closed
    let r4 = engine.run_event_script(
        "effects.addTag(''); return { effects };",
        &json!({ "type": "manual" }),
        None,
    );
    assert!(!r4.ok);
    assert!(r4.effects.is_empty());
    assert!(r4.error.is_some());
}

#[cfg(feature = "ffi")]
#[test]
fn ffi_event_harness_runs_end_to_end() {
    use flow_engine::ffi::{flow_engine_free_string, flow_engine_run_event_json};
    use std::ffi::{CStr, CString};

    let bytes = make_schem_bytes(&[(0, 0, 0, "minecraft:oak_planks")]);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let flow = CString::new(EXAMPLE_SIZE_LIMIT_CHECKER).unwrap();
    let event = CString::new(json!({ "type": "item.uploaded" }).to_string()).unwrap();
    let fname = CString::new("box.schem").unwrap();
    let fb64 = CString::new(b64).unwrap();

    let ptr = unsafe {
        flow_engine_run_event_json(
            flow.as_ptr(),
            event.as_ptr(),
            fname.as_ptr(),
            fb64.as_ptr(),
            std::ptr::null(),
        )
    };
    let raw = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
    unsafe { flow_engine_free_string(ptr) };

    let parsed: Value = serde_json::from_str(&raw).expect("valid report JSON");
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["data"]["block_count"], 1);
    assert!(parsed["effects"].as_array().unwrap().len() >= 6);
}

#[test]
fn blocks_measure_and_summary_cover_all_litematic_regions() {
    let mut schem = UniversalSchematic::new("MultiRegionTest".to_owned());
    let stone = BlockState::new("minecraft:stone");
    let glass = BlockState::new("minecraft:glass");
    // Region 1 (default): (0,0,0) .. (2,1,2) -> 3x2x3 on its own
    schem.set_block(0, 0, 0, &stone);
    schem.set_block(2, 1, 2, &stone);
    // Region 2 (other): (10,50,20) .. (12,51,22) -> whole schematic is 13x52x23
    schem
        .create_schematic_region("UpperWing")
        .expect("create second region");
    schem.set_block_in_region("UpperWing", 10, 50, 20, &glass);
    schem.set_block_in_region("UpperWing", 12, 51, 22, &glass);

    let litematic_bytes = to_litematic(&schem).expect("encode multi-region .litematic");
    let decoded = from_litematic(&litematic_bytes).expect("decode multi-region .litematic");

    // FlowValue summary and export metadata must report whole-schematic bounds.
    let fv = FlowValue::Schematic(Arc::new(decoded));
    assert_eq!(fv.to_json_summary()["dimensions"], json!([13, 52, 23]));
    let artifact = export_value(&fv, "litematic", "multi").expect("export litematic");
    assert_eq!(artifact.metadata["dimensions"], json!([13, 52, 23]));

    // JS Blocks.measure must match a .schem round-trip without needing the workaround.
    let mut engine = FlowEngine::new().expect("engine");
    let code = r#"
const b = Build.fromBytes(input.file('file'));
const direct = Blocks.measure(b);
const roundtrip = Blocks.measure(Build.fromBytes(Blocks.export(b, 'schem')));
return {
  direct_dims: direct.dimensions,
  roundtrip_dims: roundtrip.dimensions,
  block_count: direct.block_count,
};
"#;
    let report = engine.run_event_script(
        code,
        &json!({ "type": "manual" }),
        Some(("multi.litematic", &litematic_bytes)),
    );
    assert!(report.ok, "unexpected error: {:?}", report.error);
    assert_eq!(report.data["direct_dims"], json!([13, 52, 23]));
    assert_eq!(report.data["roundtrip_dims"], json!([13, 52, 23]));
    assert_eq!(report.data["block_count"], 4);

    // Regression check against Nucleation's real multi-region sample when present.
    let trencher_path = std::path::Path::new(
        "/Volumes/dock_m2/code/Nucleation/tests/samples/trencher.litematic",
    );
    if trencher_path.exists() {
        let trencher_bytes = std::fs::read(trencher_path).expect("read trencher.litematic");
        let rep = engine.run_event_script(
            code,
            &json!({ "type": "manual" }),
            Some(("trencher.litematic", &trencher_bytes)),
        );
        assert!(rep.ok, "trencher failed: {:?}", rep.error);
        assert_eq!(rep.data["direct_dims"], json!([15, 378, 21]));
        assert_eq!(rep.data["roundtrip_dims"], json!([15, 378, 21]));
        assert_eq!(rep.data["block_count"], 4191);
    }
}

#[test]
fn blocks_info_exposes_blockpedia_facts() {
    let mut engine = FlowEngine::new().expect("engine");
    let code = r#"
return {
  stone: Blocks.info('stone'),
  glass: Blocks.info('minecraft:glass'),
  slab: Blocks.info('oak_slab'),
  piston: Blocks.info('minecraft:piston[facing=up,extended=false]'),
  unknown: Blocks.info('modded:mystery_block'),
};
"#;
    let report = engine.run_event_script(code, &json!({ "type": "manual" }), None);
    assert!(report.ok, "unexpected error: {:?}", report.error);
    assert_eq!(report.data["stone"]["id"], "minecraft:stone");
    assert_eq!(report.data["stone"]["full_cube"], true);
    assert_eq!(report.data["stone"]["transparent"], false);
    assert_eq!(report.data["glass"]["full_cube"], true);
    assert_eq!(report.data["glass"]["transparent"], true);
    assert_eq!(report.data["slab"]["full_cube"], false);
    assert_eq!(report.data["piston"]["id"], "minecraft:piston");
    assert_eq!(report.data["unknown"], Value::Null);

    // Also verify bulk `b.counts({ facts: true })`.
    let bulk_code = r#"
const b = Build.create('Bulk');
b.box(0, 0, 0, 1, 0, 0, 'minecraft:stone');
b.set(0, 1, 0, 'minecraft:glass');
return { rows: b.counts({ facts: true }) };
"#;
    let bulk = engine.run_event_script(bulk_code, &json!({ "type": "manual" }), None);
    assert!(bulk.ok, "bulk counts failed: {:?}", bulk.error);
    let rows = bulk.data["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["block"], "minecraft:stone");
    assert_eq!(rows[0]["count"], 2);
    assert_eq!(rows[0]["facts"]["full_cube"], true);
    assert_eq!(rows[0]["facts"]["transparent"], false);
    assert_eq!(rows[1]["block"], "minecraft:glass");
    assert_eq!(rows[1]["facts"]["full_cube"], true);
    assert_eq!(rows[1]["facts"]["transparent"], true);
}

#[test]
fn example_palette_density_classifies_blocks_and_measures_multi_region() {
    let mut engine = FlowEngine::new().expect("engine");
    // 3x2x2 = 12 volume: 4 stone (solid), 2 glass + 2 oak_slab + 1 torch (5 transparent), 3 air
    let bytes = make_schem_bytes(&[
        (0, 0, 0, "minecraft:stone"),
        (1, 0, 0, "minecraft:stone"),
        (2, 0, 0, "minecraft:stone"),
        (0, 0, 1, "minecraft:stone"),
        (1, 0, 1, "minecraft:glass"),
        (2, 0, 1, "minecraft:glass"),
        (0, 1, 0, "minecraft:oak_slab"),
        (1, 1, 0, "minecraft:oak_slab"),
        (2, 1, 1, "minecraft:torch"),
    ]);
    let report = engine.run_event_script(
        EXAMPLE_PALETTE_DENSITY,
        &json!({ "type": "item.uploaded" }),
        Some(("sample.schem", &bytes)),
    );
    assert!(report.ok, "unexpected error: {:?}", report.error);
    assert_eq!(report.data["width"], 3);
    assert_eq!(report.data["height"], 2);
    assert_eq!(report.data["length"], 2);
    assert_eq!(report.data["volume"], 12);
    assert_eq!(report.data["blocks"], 9);
    assert_eq!(report.data["palette_size"], 4);
    assert_eq!(report.data["solid_blocks"], 4);
    assert_eq!(report.data["transparent_blocks"], 5);
    assert_eq!(report.data["air_blocks"], 3);
    assert_eq!(report.data["density_percent"], 75);
    assert!(report.effects.iter().any(|e| {
        e["type"] == "set_field" && e["field"] == "density_percent" && e["value"] == 75
    }));

    // Verify EXAMPLE_PALETTE_DENSITY directly on multi-region trencher.litematic when present.
    let trencher_path = std::path::Path::new(
        "/Volumes/dock_m2/code/Nucleation/tests/samples/trencher.litematic",
    );
    if trencher_path.exists() {
        let trencher_bytes = std::fs::read(trencher_path).expect("read trencher.litematic");
        let rep = engine.run_event_script(
            EXAMPLE_PALETTE_DENSITY,
            &json!({ "type": "item.uploaded" }),
            Some(("trencher.litematic", &trencher_bytes)),
        );
        assert!(rep.ok, "trencher palette-density failed: {:?}", rep.error);
        assert_eq!(rep.data["width"], 15);
        assert_eq!(rep.data["height"], 378);
        assert_eq!(rep.data["length"], 21);
        assert_eq!(rep.data["volume"], 15 * 378 * 21);
        assert_eq!(rep.data["blocks"], 4191);
        let solid = rep.data["solid_blocks"].as_u64().unwrap();
        let transparent = rep.data["transparent_blocks"].as_u64().unwrap();
        let air = rep.data["air_blocks"].as_u64().unwrap();
        assert_eq!(solid + transparent, 4191);
        assert!(solid > 0 && transparent > 0);
        assert_eq!(air, (15 * 378 * 21) - 4191);
    }
}

#[test]
fn build_bounds_and_normalize_handle_offsets_multi_region_and_entities() {
    let mut schem = UniversalSchematic::new("ShiftedMulti".to_owned());
    let stone = BlockState::new("minecraft:stone");
    let glass = BlockState::new("minecraft:glass");
    schem.set_block(-5, 10, 4, &stone);
    schem.set_block(-3, 11, 6, &stone);
    schem.create_schematic_region("Wing").expect("second region");
    schem.set_block_in_region("Wing", 5, 20, 14, &glass);
    schem.add_entity(nucleation::Entity::new("minecraft:creeper".into(), (-4.5, 11.0, 5.5)));

    let litematic_bytes = to_litematic(&schem).expect("encode .litematic");
    let mut engine = FlowEngine::new().expect("engine");
    let code = r#"
const empty = Build.create('Empty');
const emptyBounds = empty.bounds();

const b = Build.fromBytes(input.file('file'));
const before = b.bounds();
b.normalize();
const after = b.bounds();
const m = Blocks.measure(b);
return { emptyBounds, before, after, dims: m.dimensions };
"#;
    let rep = engine.run_event_script(
        code,
        &json!({ "type": "manual" }),
        Some(("shifted.litematic", &litematic_bytes)),
    );
    assert!(rep.ok, "bounds/normalize failed: {:?}", rep.error);
    assert_eq!(rep.data["emptyBounds"]["empty"], true);
    assert_eq!(rep.data["before"]["empty"], false);
    assert_eq!(rep.data["before"]["size"], json!([11, 11, 11]));
    assert_eq!(rep.data["after"]["min"], json!([0, 0, 0]));
    assert_eq!(rep.data["after"]["max"], json!([10, 10, 10]));
    assert_eq!(rep.data["after"]["size"], json!([11, 11, 11]));
    assert_eq!(rep.data["dims"], json!([11, 11, 11]));
}

#[test]
fn image_text_and_procedural_block_icons_render_cleanly() {
    let mut engine = FlowEngine::new().expect("engine");
    let code = r#"
const measured = Image.measureText('Materials — 1,620 items', { size: 16 });
const img = Image.create(240, 48).fill(20, 22, 27, 255);
img.drawBlock(8, 12, 24, 'minecraft:sticky_piston');
img.text(40, 14, 'Sticky Piston × 64', { size: 14, color: '#f4f4f5' });

// Count non-background pixels in the icon region and the text region.
const isBg = (px) => px[0] === 20 && px[1] === 22 && px[2] === 27;
let iconPixels = 0;
for (let y = 12; y < 36; y++) {
  for (let x = 8; x < 32; x++) {
    if (!isBg(img.getPixel(x, y))) iconPixels++;
  }
}
let textPixels = 0;
for (let y = 10; y < 36; y++) {
  for (let x = 40; x < 230; x++) {
    if (!isBg(img.getPixel(x, y))) textPixels++;
  }
}
const icon = Blocks.icon('minecraft:observer', 32);
const airIcon = Blocks.icon('minecraft:air', 16);
const fallbackIcon = Blocks.icon('modded:unknown_cube', 24);
return {
  measured,
  iconPixels,
  textPixels,
  iconSize: [icon.width, icon.height],
  airAlpha: airIcon.getPixel(8, 8)[3],
  fallbackAlpha: fallbackIcon.getPixel(12, 12)[3],
};
"#;
    let rep = engine.run_event_script(code, &json!({ "type": "manual" }), None);
    assert!(rep.ok, "text/icon failed: {:?}", rep.error);
    assert!(rep.data["measured"]["width"].as_f64().unwrap() > 100.0);
    assert!(rep.data["measured"]["height"].as_f64().unwrap() >= 14.0);
    assert!(rep.data["iconPixels"].as_u64().unwrap() > 150, "procedural icon should paint pixels");
    assert!(rep.data["textPixels"].as_u64().unwrap() > 150, "text should paint anti-aliased glyphs");
    assert_eq!(rep.data["iconSize"], json!([32, 32]));
    assert_eq!(rep.data["airAlpha"], 0);
    assert!(rep.data["fallbackAlpha"].as_u64().unwrap() > 0);
}

#[test]
fn dynamic_project_file_inputs_are_visible_to_script_nodes() {
    use base64::Engine as _;
    use flow_engine::FlowDocument;

    let sample_path = std::path::Path::new("/Volumes/dock_m2/code/Nucleation/tests/samples/3x3.litematic");
    if !sample_path.exists() {
        return;
    }
    let bytes = std::fs::read(sample_path).expect("read sample");
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);

    let doc_json = json!({
        "format": 3,
        "id": "project-input-test",
        "name": "Project Input Test",
        "version": "1.0.0",
        "nodes": [{
            "id": "main",
            "type": "code",
            "position": { "x": 0, "y": 0 },
            "data": {
                "code": r#"
const project = input.any('project');
const entry = project.items[0];
const file = input.file(entry.input);
if (!file) throw new Error('missing dynamic file ' + entry.input);
const b = Build.fromBytes(file).normalize();
return { name: file.name, size: b.bounds().size };
"#
            }
        }],
        "edges": []
    });
    let doc = FlowDocument::from_json_str(&doc_json.to_string()).expect("parse doc");
    let mut external = serde_json::Map::new();
    external.insert(
        "project".into(),
        json!({ "id": "p1", "items": [{ "item_type": "schematic", "input": "project_abc123" }] }),
    );
    external.insert(
        "project_abc123".into(),
        json!({ "name": "3x3.litematic", "base64": b64, "mimeType": "application/octet-stream" }),
    );

    let mut engine = FlowEngine::new().expect("engine");
    let res = engine.run(&doc, &external).expect("run");
    assert!(matches!(res.outputs.get("name"), Some(flow_engine::FlowValue::String(s)) if s == "3x3.litematic"));
    assert!(matches!(res.outputs.get("size"), Some(flow_engine::FlowValue::List(v)) if v.len() == 3));
}

#[test]
fn volume_limit_error_reports_schematic_size_and_limit() {
    use flow_engine::EngineOptions;

    // 1. Tight cap on a tiny schematic (always runs, no external sample needed).
    let sample_small = std::path::Path::new("/Volumes/dock_m2/code/Nucleation/tests/samples/3x3.litematic");
    if sample_small.exists() {
        let bytes = std::fs::read(sample_small).expect("read 3x3");
        let opts = EngineOptions {
            max_blocks_per_build: 10,
            ..EngineOptions::default()
        };
        let mut engine = FlowEngine::with_options(opts).expect("engine");
        let rep = engine.run_event_script(
            "const b = Build.fromBytes(input.file('file')); return { n: b.blockCount() };",
            &json!({ "type": "manual" }),
            Some(("3x3.litematic", bytes.as_slice())),
        );
        assert!(!rep.ok, "expected volume limit refusal");
        let err = rep.error.unwrap_or_default();
        assert!(err.contains("volume limit exceeded"), "err={err}");
        assert!(err.contains("3×3×3") && err.contains("27 blocks"), "missing dims/vol: {err}");
        assert!(err.contains("limit is 10 blocks"), "missing limit: {err}");
    }

    // 2. Real oversized sample door_plot.litematic (301x75x589 = 13,296,675 > 2,000,000).
    let door_plot = std::path::Path::new("/Volumes/dock_m2/code/Nucleation/tests/samples/door_plot.litematic");
    if door_plot.exists() {
        let bytes = std::fs::read(door_plot).expect("read door_plot");
        let mut engine = FlowEngine::new().expect("engine");
        let rep = engine.run_event_script(
            "const b = Build.fromBytes(input.file('file')); return { n: b.blockCount() };",
            &json!({ "type": "manual" }),
            Some(("door_plot.litematic", bytes.as_slice())),
        );
        assert!(!rep.ok, "expected door_plot volume limit refusal");
        let err = rep.error.unwrap_or_default();
        assert!(err.contains("volume limit exceeded"), "err={err}");
        assert!(err.contains("301×75×589"), "missing dims: {err}");
        assert!(err.contains("13,296,675 blocks"), "missing volume: {err}");
        assert!(err.contains("limit is 2,000,000 blocks"), "missing limit: {err}");
    }
}

#[test]
fn blocks_materials_maps_placed_blocks_to_survival_items_and_stack_sizes() {
    let mut engine = FlowEngine::new().expect("engine");
    let code = r#"
const b = Build.create('MaterialsTest');
b.set(0, 0, 0, 'minecraft:redstone_wire[power=15]');
b.set(1, 0, 0, 'minecraft:redstone_wire[power=0]');
b.set(2, 0, 0, 'minecraft:redstone_wall_torch[facing=east]');
b.set(3, 0, 0, 'minecraft:redstone_torch');
b.set(4, 0, 0, 'minecraft:tripwire[attached=true]');
b.set(5, 0, 0, 'minecraft:oak_slab[type=double]');
b.set(6, 0, 0, 'minecraft:oak_door[half=lower,facing=north]');
b.set(6, 1, 0, 'minecraft:oak_door[half=upper,facing=north]');
b.set(7, 0, 0, 'minecraft:piston_head[facing=up]');
b.set(8, 0, 0, 'minecraft:moving_piston[facing=up]');
b.set(9, 0, 0, 'minecraft:oak_sign[rotation=0]');

const mats = Blocks.materials(b);
const byItem = Object.fromEntries(mats.map((m) => [m.item, m]));
const redstoneIcon = Blocks.icon('minecraft:redstone', 24);
const stringIcon = Blocks.icon('minecraft:string', 24);
const nonEmpty = (img) => {
  let n = 0;
  for (let i = 3; i < img.data.length; i += 4) if (img.data[i] > 0) n++;
  return n;
};
return {
  items: mats.map((m) => m.item),
  byItem,
  redstoneIconPixels: nonEmpty(redstoneIcon),
  stringIconPixels: nonEmpty(stringIcon),
};
"#;
    let rep = engine.run_event_script(code, &json!({ "type": "manual" }), None);
    assert!(rep.ok, "Blocks.materials failed: {:?}", rep.error);

    let by = &rep.data["byItem"];
    assert_eq!(by["minecraft:redstone"]["count"], 2);
    assert_eq!(by["minecraft:redstone"]["stack_size"], 64);
    assert_eq!(by["minecraft:redstone"]["stacks"], 1);
    assert_eq!(by["minecraft:redstone"]["facts"]["id"], "minecraft:redstone_wire");
    assert!(by["minecraft:redstone"]["facts"]["color"].is_array());

    assert_eq!(by["minecraft:redstone_torch"]["count"], 2);
    assert_eq!(by["minecraft:string"]["count"], 1);
    assert_eq!(by["minecraft:string"]["facts"]["id"], "minecraft:tripwire");
    assert_eq!(by["minecraft:oak_slab"]["count"], 2);
    assert_eq!(by["minecraft:oak_door"]["count"], 1);
    assert_eq!(by["minecraft:oak_sign"]["count"], 1);
    assert_eq!(by["minecraft:oak_sign"]["stack_size"], 16);

    assert!(by.get("minecraft:piston_head").is_none());
    assert!(by.get("minecraft:moving_piston").is_none());
    assert!(by.get("minecraft:redstone_wire").is_none());
    assert!(by.get("minecraft:redstone_wall_torch").is_none());
    assert!(by.get("minecraft:tripwire").is_none());

    assert!(rep.data["redstoneIconPixels"].as_u64().unwrap() > 100);
    assert!(rep.data["stringIconPixels"].as_u64().unwrap() > 50);
}
