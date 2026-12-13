//! Integration tests for full `Sim` parity, region watchers, `Measure.*` helpers,
//! and the `"Measure a piston door"` library script on synthetic doors and the external corpus.

use flow_engine::{FlowEngine, EXAMPLE_MEASURE_PISTON_DOOR};
use nucleation::formats::schematic::to_schematic;
use nucleation::{BlockState, Entity, NbtValue, UniversalSchematic};
use serde_json::{json, Value};

fn build_to_schem(s: &UniversalSchematic) -> Vec<u8> {
    to_schematic(s).expect("encode .schem")
}

/// Synthetic 1x2 sticky piston door (starts open, closes when lever flipped ON, reopens when OFF).
fn synthetic_1x2_door(sticky: bool) -> UniversalSchematic {
    let piston = if sticky {
        "minecraft:sticky_piston[facing=east,extended=false]"
    } else {
        "minecraft:piston[facing=east,extended=false]"
    };
    let mut s = UniversalSchematic::new("Door1x2".to_owned());
    // Floor
    for x in 0..=4 {
        s.set_block(x, 0, 0, &BlockState::new("minecraft:stone"));
    }
    // Solid support block at (0,1,0) with lever on its west/top -> powers (0,2,0) & (1,1,0) & (1,2,0):
    // Put solid block at (0,1,0), lever at (0,2,0) [face=floor] -> strongly powers (0,1,0) which powers piston (1,1,0),
    // AND lever at (0,2,0) directly powers piston (1,2,0)! Both y=1 and y=2 pistons extend and retract cleanly!
    s.set_block(0, 1, 0, &BlockState::new("minecraft:stone"));
    let _ = s.set_block_from_string(0, 2, 0, "minecraft:lever[face=floor,facing=east,powered=false]");
    let _ = s.set_block_from_string(1, 1, 0, piston);
    let _ = s.set_block_from_string(1, 2, 0, piston);
    s.set_block(2, 1, 0, &BlockState::new("minecraft:quartz_block"));
    s.set_block(2, 2, 0, &BlockState::new("minecraft:quartz_block"));
    // Far frame wall at x=4
    s.set_block(4, 1, 0, &BlockState::new("minecraft:stone_bricks"));
    s.set_block(4, 2, 0, &BlockState::new("minecraft:stone_bricks"));
    s
}

/// Synthetic 2x2 double-sided sticky piston door (starts open, closes into a 2x2 quartz wall at x=3..4, y=1..2).
fn synthetic_2x2_door() -> UniversalSchematic {
    let mut s = UniversalSchematic::new("Door2x2".to_owned());
    // Base floor
    for x in 0..=7 {
        for z in 0..=2 {
            s.set_block(x, 0, z, &BlockState::new("minecraft:smooth_stone"));
        }
    }
    // Left side: pistons at x=1 pushing east -> quartz at x=2 -> moves into x=3
    for y in 1..=2 {
        let _ = s.set_block_from_string(1, y, 1, "minecraft:sticky_piston[facing=east,extended=false]");
        s.set_block(2, y, 1, &BlockState::new("minecraft:quartz_block"));
    }
    // Right side: pistons at x=6 pushing west -> quartz at x=5 -> moves into x=4
    for y in 1..=2 {
        let _ = s.set_block_from_string(6, y, 1, "minecraft:sticky_piston[facing=west,extended=false]");
        s.set_block(5, y, 1, &BlockState::new("minecraft:quartz_block"));
    }
    // Clean overhead vanilla 2x2 lintel at y=3 (z=1, x=1..6):
    // Redstone dust runs along y=4 from x=1..6 with lever at (3,4,1).
    // Dust at (1,4,1) powers block (1,3,1) -> powers top piston (1,2,1) and QC-powers bottom piston (1,1,1)!
    // Dust at (6,4,1) powers block (6,3,1) -> powers top piston (6,2,1) and QC-powers bottom piston (6,1,1)!
    for x in 1..=6 {
        s.set_block(x, 3, 1, &BlockState::new("minecraft:smooth_stone"));
        if x == 3 {
            let _ = s.set_block_from_string(x, 4, 1, "minecraft:lever[face=floor,facing=east,powered=false]");
        } else {
            let _ = s.set_block_from_string(x, 4, 1, "minecraft:redstone_wire");
        }
    }
    s
}

#[test]
fn sim_settle_modes_origin_checkpoint_changes_events_and_watchers() {
    let mut engine = FlowEngine::new().expect("engine");

    // 1. Placement vs InWorld settle mode semantics + origin + checkpoint/restore + watchers
    let code = r#"
const b = Build.create('Circuit');
b.box(0, 0, 0, 3, 0, 0, 'minecraft:stone');
b.set(0, 1, 0, 'minecraft:redstone_block');
b.set(1, 1, 0, 'minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]');
b.set(2, 1, 0, 'minecraft:redstone_lamp[lit=false]');

// InWorld preserves the saved state without settling it
const simInWorld = Sim.from(b, { settle: 'in-world', origin: [100, 64, -200], seed: 42 });
const lampInWorld = simInWorld.get(2, 1, 0);

// Placement runs onPlace + ordered settle
const simPlaced = Sim.from(b, { settle: 'placement', origin: [100, 64, -200], seed: 42 });
simPlaced.step(4);
const lampPlaced = simPlaced.get(2, 1, 0);

// Lever + sticky piston with watcher, checkpoint/restore, changes, events, updates
const d = Build.create('MiniPiston');
d.box(0, 0, 0, 3, 0, 0, 'minecraft:stone');
d.set(0, 1, 0, 'minecraft:lever[face=floor,facing=east,powered=false]');
d.set(1, 1, 0, 'minecraft:sticky_piston[facing=east,extended=false]');
d.set(2, 1, 0, 'minecraft:quartz_block');

const sim = Sim.from(d, { settle: 'placement', origin: [12, 70, -8] }).recordUpdates(true);
const cp = sim.checkpoint();
const w = sim.watch([3, 1, 0, 3, 1, 0]);
sim.use(0, 1, 0);
sim.settle(20);
const samples = w.samples();
const changesCount = sim.changesCount();
const events = sim.events();
const updatesCount = sim.updatesCount();
const probes = sim.probes([[2, 1, 0], [3, 1, 0]]);
const snapLen = sim.snapshot().length;

// Restore checkpoint: lever returns to unpowered, cell (3,1,0) back to air
sim.restore(cp);
const restoredLever = sim.get(0, 1, 0);
const restoredCell = sim.get(3, 1, 0);

return {
  inWorldOrigin: simInWorld.origin(),
  inWorldMode: simInWorld.settleMode(),
  lampInWorld,
  lampPlaced,
  watcherSamples: samples.length,
  sawMovingOrSolid: samples.some((s) => s.moving > 0 || s.allSolid),
  endedSolid: samples[samples.length - 1].allSolid,
  changesCount,
  eventsLen: events.length,
  updatesCount,
  probes,
  snapLen,
  restoredLever,
  restoredCell,
  entities: sim.entities(),
  quiescent: sim.quiescent(),
};
"#;
    let rep = engine.run_event_script(code, &json!({}), None);
    assert!(rep.ok, "err={:?} refused={:?}", rep.error, rep.refused);
    assert_eq!(rep.data["inWorldOrigin"], json!([100, 64, -200]));
    assert_eq!(rep.data["inWorldMode"], json!("in-world"));
    assert!(rep.data["lampInWorld"].as_str().unwrap().contains("lit=false"));
    assert!(rep.data["lampPlaced"].as_str().unwrap().contains("lit=true"));
    assert!(rep.data["watcherSamples"].as_u64().unwrap() >= 3);
    assert_eq!(rep.data["endedSolid"], json!(true));
    assert!(rep.data["changesCount"].as_u64().unwrap() > 0);
    assert!(rep.data["eventsLen"].as_u64().unwrap() > 0);
    assert!(rep.data["updatesCount"].as_u64().unwrap() > 0);
    assert_eq!(rep.data["probes"][1], json!("minecraft:quartz_block"));
    assert!(rep.data["restoredLever"].as_str().unwrap().contains("powered=false"));
    assert_eq!(rep.data["restoredCell"], json!("minecraft:air"));
    assert_eq!(rep.data["quiescent"], json!(true));
}

#[test]
fn unsupported_entity_is_refused_with_nucleation_message_never_dropped() {
    let mut engine = FlowEngine::new().expect("engine");
    let mut s = synthetic_1x2_door(true);
    // Attach an unsupported entity (`minecraft:creeper`) — Nucleation refuses rather than dropping it.
    let mut creeper = Entity::new("minecraft:creeper".to_owned(), (2.5, 1.0, 0.5));
    creeper.nbt.insert("NoAI".to_owned(), NbtValue::Byte(0));
    s.add_entity(creeper);
    let bytes = build_to_schem(&s);

    let rep = engine.run_event_script(
        EXAMPLE_MEASURE_PISTON_DOOR,
        &json!({ "type": "item.uploaded", "fields": { "settle": "placement" } }),
        Some(("creeper_door.schem", &bytes)),
    );
    assert!(!rep.ok, "expected refusal, got ok=true data={:?}", rep.data);
    assert!(rep.effects.is_empty(), "refused run must emit zero effects");
    let reason = rep.refused.expect("expected refusal reason");
    assert!(
        reason.contains("minecraft:creeper") && reason.contains("cannot simulate"),
        "expected exact Nucleation refusal message, got: {reason}"
    );
}

#[test]
fn block_entity_audit_flags_missing_comparator_nbt() {
    let mut engine = FlowEngine::new().expect("engine");
    let code = r#"
const b = Build.create('NoBE');
b.set(0, 0, 0, 'minecraft:comparator[facing=north,mode=compare,powered=false]');
b.set(1, 0, 0, 'minecraft:barrel[facing=up]');
const missing = Sim.blockEntityAudit(b);

const bOk = Build.create('WithBE');
bOk.setBarrelSignal(0, 0, 0, 7, 'up');
const clean = Sim.blockEntityAudit(bOk);
return { missing, clean };
"#;
    let rep = engine.run_event_script(code, &json!({}), None);
    assert!(rep.ok, "err={:?}", rep.error);
    assert_eq!(rep.data["missing"]["missing_total"], json!(2));
    assert!(!rep.data["missing"]["summary"].as_str().unwrap().is_empty());
    assert_eq!(rep.data["clean"]["missing_total"], json!(0));
    assert_eq!(rep.data["clean"]["summary"], json!(""));
}

#[test]
fn measure_piston_door_script_on_synthetic_1x2_2x2_and_non_repeatable_doors() {
    let mut engine = FlowEngine::new().expect("engine");

    // 1. 1x2 sticky piston door
    let door_1x2 = build_to_schem(&synthetic_1x2_door(true));
    let r1 = engine.run_event_script(
        EXAMPLE_MEASURE_PISTON_DOOR,
        &json!({ "type": "item.uploaded", "fields": { "settle": "placement", "cycles": 2 } }),
        Some(("door_1x2.schem", &door_1x2)),
    );
    assert!(r1.ok, "1x2 door failed: err={:?} refused={:?}", r1.error, r1.refused);
    assert_eq!(r1.data["doorway"], json!("1x2"));
    assert_eq!(r1.data["doorway_box"]["w"], json!(1));
    assert_eq!(r1.data["doorway_box"]["h"], json!(2));
    assert_eq!(r1.data["repeatable"], json!(true));
    assert!(r1.data["open_ticks"].as_u64().unwrap() > 0);
    assert!(r1.data["close_ticks"].as_u64().unwrap() > 0);
    assert!(r1.effects.iter().any(|e| e["type"] == "set_field" && e["field"] == "open_ticks"));
    assert!(r1.effects.iter().any(|e| e["type"] == "set_field" && e["field"] == "doorway" && e["value"] == "1x2"));

    // 2. 2x2 double-sided sticky piston door
    let door_2x2 = build_to_schem(&synthetic_2x2_door());
    let r2 = engine.run_event_script(
        EXAMPLE_MEASURE_PISTON_DOOR,
        &json!({ "type": "item.uploaded", "fields": { "settle": "placement", "cycles": 2 } }),
        Some(("door_2x2.schem", &door_2x2)),
    );
    assert!(r2.ok, "2x2 door failed: err={:?} refused={:?}", r2.error, r2.refused);
    assert_eq!(r2.data["doorway"], json!("2x2"));
    assert_eq!(r2.data["doorway_box"]["w"], json!(2));
    assert_eq!(r2.data["doorway_box"]["h"], json!(2));
    assert_eq!(r2.data["repeatable"], json!(true));
    assert!(r2.data["open_ticks"].as_u64().unwrap() > 0);
    assert!(r2.data["close_ticks"].as_u64().unwrap() > 0);
    assert_eq!(r2.data["engine"]["name"], json!("mc-tick"));

    // 3. Broken 1x2 door (regular pistons push quartz blocks open and can NEVER pull them closed):
    //    must refuse cleanly with "didn't close within N ticks" and emit NO open_ticks or effects.
    let broken = build_to_schem(&synthetic_1x2_door(false));
    let r3 = engine.run_event_script(
        EXAMPLE_MEASURE_PISTON_DOOR,
        &json!({ "type": "item.uploaded", "fields": { "settle": "placement", "closeBudget": 60, "cycles": 2 } }),
        Some(("door_broken.schem", &broken)),
    );
    assert!(!r3.ok, "door that never closes must refuse, got data={:?}", r3.data);
    assert!(r3.effects.is_empty(), "refused door must emit zero effects");
    assert!(r3.data.get("open_ticks").is_none(), "must not emit open_ticks after failed close");
    assert!(r3.data.get("close_ticks").is_none(), "must not emit close_ticks after failed close");
    assert!(
        r3.refused.as_deref().unwrap_or("").contains("didn't close within 60 ticks"),
        "unexpected refusal: {:?}",
        r3.refused
    );

    // 3b. Non-repeatable 1x2 door (sticky pistons open & close, but a copper bulb adjacent to the
    //     strongly powered lever support block flips lit state across the cycle so the mechanism
    //     does not return to its initial state).
    let mut non_rep = synthetic_1x2_door(true);
    non_rep.set_block(0, 1, 1, &BlockState::new("minecraft:copper_bulb"));
    let non_rep_bytes = build_to_schem(&non_rep);
    let r3b = engine.run_event_script(
        EXAMPLE_MEASURE_PISTON_DOOR,
        &json!({ "type": "item.uploaded", "fields": { "settle": "placement", "cycles": 2 } }),
        Some(("door_non_repeatable.schem", &non_rep_bytes)),
    );
    assert!(
        r3b.ok,
        "non-repeatable door with valid open/close should measure repeatable=false, err={:?} refused={:?}",
        r3b.error,
        r3b.refused
    );
    assert!(r3b.data["open_ticks"].as_u64().unwrap() > 0);
    assert!(r3b.data["close_ticks"].as_u64().unwrap() > 0);
    assert_eq!(r3b.data["repeatable"], json!(false));
    assert!(r3b.effects.iter().any(|e| e["type"] == "add_tag" && e["tag"] == "not-repeatable"));

    // 4. Build with no lever/button refuses cleanly
    let mut bare = UniversalSchematic::new("NoLever".to_owned());
    bare.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
    let bare_bytes = build_to_schem(&bare);
    let r4 = engine.run_event_script(
        EXAMPLE_MEASURE_PISTON_DOOR,
        &json!({ "type": "item.uploaded" }),
        Some(("bare.schem", &bare_bytes)),
    );
    assert!(!r4.ok);
    assert!(r4.effects.is_empty());
    assert!(r4.refused.as_deref().unwrap().contains("No lever or button"));
}

#[test]
fn door_corpus_runs_without_panics_and_reports_refusals_cleanly() {
    let root = std::path::Path::new("/Volumes/dock_m2/code/door-corpus");
    if !root.exists() {
        return; // External third-party corpus; never committed.
    }
    let mut files = Vec::new();
    for category in ["Regular", "Glass", "Center glass"] {
        let dir = root.join(category);
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                if entry.path().is_file() {
                    files.push(entry.path());
                }
            }
        }
    }
    files.sort();
    assert!(!files.is_empty(), "expected corpus files under {}", root.display());

    let mut engine = FlowEngine::new().expect("engine");
    for path in files {
        let bytes = std::fs::read(&path).expect("read corpus file");
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("door.zip");
        // Raw world ZIPs are currently refused cleanly until world-zip cropping lands on combined rev;
        // verify zero panics and structured refused/ok JSON.
        let rep = engine.run_event_script(
            EXAMPLE_MEASURE_PISTON_DOOR,
            &json!({ "type": "item.uploaded", "item": { "id": name, "kind": "world", "title": name } }),
            Some((name, &bytes)),
        );
        let serialized: Value = serde_json::to_value(&rep).expect("serialize report");
        assert!(serialized.is_object());
        assert!(
            rep.ok || rep.refused.is_some(),
            "corpus file {name} produced unexpected hard error without refusal: {:?}",
            rep.error
        );
    }
}

#[test]
fn real_99_and_209_litematica_exports_match_verified_timings() {
    use nucleation::formats::{litematic, world};

    let root = std::path::Path::new("/Volumes/dock_m2/code/door-corpus/Regular");
    if !root.exists() {
        return; // External third-party corpus; never committed.
    }

    let mut engine = FlowEngine::with_options(flow_engine::EngineOptions {
        timeout_ms: 60_000,
        ..flow_engine::EngineOptions::default()
    })
    .expect("engine");

    // 1. 99 4x4 v5 -> Litematica export -> expected 101 open / 46 close, 4x4, repeatable=true
    let p99 = root.join("99 4x4 v5 [1.19+]_");
    if p99.exists() {
        let zip = std::fs::read(&p99).expect("read 99 zip");
        let crop = world::from_world_zip_bounded(&zip, 29, 12, -86, 39, 20, -85).expect("crop 99");
        let litematic_bytes = litematic::to_litematic(&crop).expect("export 99 litematic");

        let rep = engine.run_event_script(
            EXAMPLE_MEASURE_PISTON_DOOR,
            &json!({ "type": "item.uploaded" }),
            Some(("99_4x4.litematic", &litematic_bytes)),
        );
        eprintln!("99_4x4 result: ok={} refused={:?} err={:?} data={}", rep.ok, rep.refused, rep.error, Value::Object(rep.data.clone()));
        assert!(rep.ok, "99 failed: err={:?} refused={:?}", rep.error, rep.refused);
        assert_eq!(rep.data["open_ticks"], json!(101));
        assert_eq!(rep.data["close_ticks"], json!(46));
        assert_eq!(rep.data["doorway"], json!("4x4"));
        assert_eq!(rep.data["doorway_box"]["w"], json!(4));
        assert_eq!(rep.data["doorway_box"]["h"], json!(4));
        assert_eq!(rep.data["repeatable"], json!(true));
        assert_eq!(rep.data["engine"]["known_origin"], json!(true));
        assert_eq!(rep.data["engine"]["origin"], json!([29, 12, -86]));
    }

    // 2. 209 5x5 variants -> Litematica exports -> expected 3745 open / 47 close, 5x5, repeatable=true
    for (label, file, [x, y, z, u, v, w]) in [
        ("209_1.20.2", "209 5x5 [1.20.2+]", [-10, -3, 18, 10, 9, 22]),
        ("209_1.20.1", "209 5x5 [1.19.4 - 1.20.1]", [-10, -3, 18, 10, 9, 22]),
        ("209_24w33a", "209 5x5 [24w33a].zip", [2, -3, 67, 6, 9, 87]),
    ] {
        let path = root.join(file);
        if !path.exists() {
            continue;
        }
        let zip = std::fs::read(&path).expect("read 209 zip");
        let crop = world::from_world_zip_bounded(&zip, x, y, z, u, v, w).expect("crop 209");
        let litematic_bytes = litematic::to_litematic(&crop).expect("export 209 litematic");

        let rep = engine.run_event_script(
            EXAMPLE_MEASURE_PISTON_DOOR,
            &json!({ "type": "item.uploaded", "fields": { "seed": 8 } }),
            Some((&format!("{label}.litematic"), &litematic_bytes)),
        );
        eprintln!("{label} result: ok={} refused={:?} err={:?} data={}", rep.ok, rep.refused, rep.error, Value::Object(rep.data.clone()));
        assert!(rep.ok, "{label} failed: err={:?} refused={:?}", rep.error, rep.refused);
        assert_eq!(rep.data["open_ticks"], json!(3745), "{label} open_ticks");
        assert_eq!(rep.data["close_ticks"], json!(47), "{label} close_ticks");
        assert_eq!(rep.data["doorway"], json!("5x5"), "{label} doorway");
        assert_eq!(rep.data["doorway_box"]["w"], json!(5), "{label} doorway_box.w");
        assert_eq!(rep.data["doorway_box"]["h"], json!(5), "{label} doorway_box.h");
        assert_eq!(rep.data["repeatable"], json!(true), "{label} repeatable");
        assert_eq!(rep.data["engine"]["known_origin"], json!(true), "{label} known_origin");
    }

    // 3. End-to-end check through the site's release `flow-runner` subprocess when built locally.
    let runner = std::path::Path::new(
        "/Volumes/dock_m2/code/openschematic/flow-runner/target/release/flow-runner",
    );
    let flow_doc_path =
        std::path::Path::new("/Volumes/dock_m2/code/example-scripts/measure-piston-door.flow.json");
    if runner.exists() && flow_doc_path.exists() {
        use base64::Engine as _;
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(flow_doc_path).expect("read measure-piston-door.flow.json"),
        )
        .expect("parse flow doc");
        let tmp_dir = std::env::temp_dir().join("flow_runner_door_verify");
        let _ = std::fs::create_dir_all(&tmp_dir);

        let run_via_runner = |label: &str, bytes: &[u8], event: Value| -> Value {
            let req = json!({
                "document": doc,
                "inputs": {
                    "file": {
                        "name": format!("{label}.litematic"),
                        "base64": base64::engine::general_purpose::STANDARD.encode(bytes),
                        "mimeType": "application/octet-stream",
                    },
                    "event": event,
                },
                "timeout_ms": 60000,
                "max_memory_mb": 256,
            });
            let mut child = Command::new(runner)
                .arg(&tmp_dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn flow-runner");
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(req.to_string().as_bytes())
                .expect("write request");
            let out = child.wait_with_output().expect("wait flow-runner");
            assert!(out.status.success(), "flow-runner exited non-zero: {}", String::from_utf8_lossy(&out.stderr));
            serde_json::from_slice(&out.stdout).expect("parse flow-runner JSON")
        };

        let get_out = |resp: &Value, name: &str| -> Value {
            resp["outputs"]
                .as_array()
                .and_then(|arr| arr.iter().find(|o| o["name"] == name))
                .map(|o| o["value"].clone())
                .unwrap_or(Value::Null)
        };

        if p99.exists() {
            let zip = std::fs::read(&p99).unwrap();
            let crop = world::from_world_zip_bounded(&zip, 29, 12, -86, 39, 20, -85).unwrap();
            let litematic_bytes = litematic::to_litematic(&crop).unwrap();
            let resp = run_via_runner("99_4x4", &litematic_bytes, json!({ "type": "item.uploaded" }));
            eprintln!("FLOW-RUNNER 99_4x4: total_ms={} open={} close={} doorway={} repeatable={}",
                resp["stats"]["total_ms"], get_out(&resp, "open_ticks"), get_out(&resp, "close_ticks"),
                get_out(&resp, "doorway"), get_out(&resp, "repeatable"));
            assert_eq!(resp["ok"], json!(true));
            assert_eq!(get_out(&resp, "open_ticks"), json!(101.0));
            assert_eq!(get_out(&resp, "close_ticks"), json!(46.0));
            assert_eq!(get_out(&resp, "repeatable"), json!(true));
        }

        let p209 = root.join("209 5x5 [1.20.2+]");
        if p209.exists() {
            let zip = std::fs::read(&p209).unwrap();
            let crop = world::from_world_zip_bounded(&zip, -10, -3, 18, 10, 9, 22).unwrap();
            let litematic_bytes = litematic::to_litematic(&crop).unwrap();
            let resp = run_via_runner(
                "209_1.20.2",
                &litematic_bytes,
                json!({ "type": "item.uploaded", "fields": { "seed": 8 } }),
            );
            eprintln!("FLOW-RUNNER 209_1.20.2: total_ms={} open={} close={} doorway={} repeatable={}",
                resp["stats"]["total_ms"], get_out(&resp, "open_ticks"), get_out(&resp, "close_ticks"),
                get_out(&resp, "doorway"), get_out(&resp, "repeatable"));
            assert_eq!(resp["ok"], json!(true));
            assert_eq!(get_out(&resp, "open_ticks"), json!(3745.0));
            assert_eq!(get_out(&resp, "close_ticks"), json!(47.0));
            assert_eq!(get_out(&resp, "repeatable"), json!(true));
        }

        let p308 = root.join("308 6x6 [1.21+]");
        if p308.exists() {
            let zip = std::fs::read(&p308).unwrap();
            let resp = run_via_runner("308_6x6", &zip, json!({ "type": "item.uploaded" }));
            eprintln!("FLOW-RUNNER 308_6x6 refusal: ok={} refused={}", resp["ok"], get_out(&resp, "refused"));
            assert_eq!(resp["ok"], json!(true));
            assert!(get_out(&resp, "refused").is_string());
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

/// Local regression check against the ten corpus crops cut for Squids (outside any repo;
/// skips cleanly when the scratchpad directory is absent). Verifies every door matches the
/// verified table in `codex-nucleation-round2-report.md` or refuses cleanly with zero timings.
#[test]
fn squid_doors_scratchpad_matches_verified_table_without_wrong_numbers() {
    let dir = std::path::Path::new(
        "/private/tmp/claude-501/-Users-harrison-code/8fab8f49-aca8-450c-b074-50d31f2c2c39/scratchpad/squid-doors",
    );
    if !dir.exists() {
        return; // Local-only scratchpad corpus; never committed.
    }

    let mut engine = FlowEngine::with_options(flow_engine::EngineOptions {
        timeout_ms: 60_000,
        ..flow_engine::EngineOptions::default()
    })
    .expect("engine");

    // 1. Verified doors: exact open_ticks, close_ticks, and doorway dimensions.
    for (filename, exp_open, exp_close, exp_w, exp_h) in [
        ("99 4x4 v5.litematic", 101u64, 46u64, 4u64, 4u64),
        ("209 5x5.litematic", 3745, 47, 5, 5),
        ("312b 5x5 glass.litematic", 82_442, 154, 5, 5),
        ("432 8x8 center glass.litematic", 151_240, 197, 8, 8),
        ("493 9x9 center glass.litematic", 208_164, 221, 9, 9),
        ("608 10x10 v2.litematic", 296_444, 593, 10, 10),
    ] {
        let path = dir.join(filename);
        if !path.exists() {
            continue;
        }
        let bytes = std::fs::read(&path).expect("read door litematic");
        let t0 = std::time::Instant::now();
        let rep = engine.run_event_script(
            EXAMPLE_MEASURE_PISTON_DOOR,
            &json!({ "type": "item.uploaded" }),
            Some((filename, bytes.as_slice())),
        );
        let elapsed_ms = t0.elapsed().as_millis();
        eprintln!(
            "[squid-doors] {filename}: {elapsed_ms} ms ok={} open={} close={} doorway={} repeatable={}",
            rep.ok, rep.data["open_ticks"], rep.data["close_ticks"], rep.data["doorway"], rep.data["repeatable"]
        );
        assert!(rep.ok, "{filename} failed: err={:?} refused={:?}", rep.error, rep.refused);
        assert_eq!(rep.data["open_ticks"], json!(exp_open), "{filename} open_ticks");
        assert_eq!(rep.data["close_ticks"], json!(exp_close), "{filename} close_ticks");
        assert_eq!(rep.data["doorway"], json!(format!("{exp_w}x{exp_h}")), "{filename} doorway");
        assert_eq!(rep.data["doorway_box"]["w"], json!(exp_w), "{filename} doorway_box.w");
        assert_eq!(rep.data["doorway_box"]["h"], json!(exp_h), "{filename} doorway_box.h");
    }

    // 2. Expected refusals: must refuse cleanly with zero timings and zero effects.
    for (filename, expected_substring) in [
        ("364b 6x6 glass.litematic", "falling concrete powder"),
        ("322 6x6 center glass.litematic", "creaking"),
        ("375 7x7 center glass.litematic", "overlaps another cart"),
        ("888 11x11.litematic", "chicken"),
    ] {
        let path = dir.join(filename);
        if !path.exists() {
            continue;
        }
        let bytes = std::fs::read(&path).expect("read refused litematic");
        let rep = engine.run_event_script(
            EXAMPLE_MEASURE_PISTON_DOOR,
            &json!({ "type": "item.uploaded" }),
            Some((filename, bytes.as_slice())),
        );
        assert!(!rep.ok, "{filename} should refuse");
        assert!(rep.effects.is_empty(), "{filename} must emit zero effects");
        assert!(rep.data.get("open_ticks").is_none(), "{filename} must not emit open_ticks");
        assert!(rep.data.get("close_ticks").is_none(), "{filename} must not emit close_ticks");
        let reason = rep.refused.as_deref().unwrap_or("");
        assert!(
            reason.contains(expected_substring),
            "{filename} refusal did not contain {expected_substring:?}: {reason}"
        );
    }

    // 3. Budget exhaustion guard: 312b with openBudget=1000 must refuse and emit NO close_ticks.
    let p312b = dir.join("312b 5x5 glass.litematic");
    if p312b.exists() {
        let bytes = std::fs::read(&p312b).expect("read 312b");
        let rep = engine.run_event_script(
            EXAMPLE_MEASURE_PISTON_DOOR,
            &json!({ "type": "item.uploaded", "fields": { "openBudget": 1000 } }),
            Some(("312b 5x5 glass.litematic", bytes.as_slice())),
        );
        assert!(!rep.ok, "312b with openBudget=1000 must refuse");
        assert!(rep.effects.is_empty());
        assert!(rep.data.get("close_ticks").is_none(), "must not emit close_ticks on failed open");
        assert!(
            rep.refused.as_deref().unwrap_or("").contains("didn't open within 1000 ticks"),
            "unexpected refusal: {:?}",
            rep.refused
        );
    }
}
