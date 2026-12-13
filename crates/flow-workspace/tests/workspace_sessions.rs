use flow_workspace::flow_editor_core::flow_doc::{FlowDocument, FlowPosition, NodeTemplate};
use flow_workspace::flow_editor_core::run_types::RunStatus;
use flow_workspace::{
    DocumentFormat, FakePreview, FakeRunner, FakeStore, FilePickKind, FlowWorkspace, PickedFile,
    RunOutcome, StoredDocument, WorkspaceCommand, WorkspaceEvent, WorkspaceProblemSource,
    WorkspaceSession, run_scenario_json, stored_flow_json,
};
use serde_json::json;

fn starter_pillar_json() -> String {
    let doc = FlowDocument::from_json_str(
        r#"{
          "format": 3,
          "name": "Lantern Pillar",
          "nodes": [
            {
              "id": "in_height",
              "type": "input",
              "position": { "x": 40, "y": 40 },
              "data": {
                "label": "Pillar height",
                "value": 10,
                "field": {
                  "name": "height",
                  "type": { "kind": "number", "integer": true, "min": 4, "max": 24, "default": 10 }
                }
              }
            },
            {
              "id": "in_radius",
              "type": "input",
              "position": { "x": 40, "y": 140 },
              "data": {
                "label": "Base radius",
                "value": 3,
                "field": {
                  "name": "radius",
                  "type": { "kind": "number", "integer": true, "min": 2, "max": 6, "default": 3 }
                }
              }
            },
            {
              "id": "in_material",
              "type": "input",
              "position": { "x": 40, "y": 240 },
              "data": {
                "label": "Pillar block",
                "value": "minecraft:stone_bricks",
                "field": {
                  "name": "material",
                  "type": { "kind": "block", "default": "minecraft:stone_bricks" }
                }
              }
            },
            {
              "id": "build",
              "type": "code",
              "position": { "x": 360, "y": 100 },
              "data": {
                "label": "Build pillar",
                "code": "const height = input.slider('height', { min: 4, max: 24, default: 10 });\nconst r = input.slider('radius', { min: 2, max: 6, default: 3 });\nconst stone = input.block('material', 'minecraft:stone_bricks');\nconst b = Build.create('Lantern Pillar');\nreturn { schematic: b };",
                "contract": {
                  "inputs": { "height": { "type": "int" }, "radius": { "type": "int" }, "material": { "type": "block" } },
                  "outputs": { "schematic": { "type": "schematic" } }
                }
              }
            },
            {
              "id": "out",
              "type": "output",
              "position": { "x": 720, "y": 120 },
              "data": { "label": "Schematic", "portName": "schematic", "portType": "schematic" }
            }
          ],
          "edges": [
            { "id": "e1", "source": "in_height", "sourceHandle": "value", "target": "build", "targetHandle": "height" },
            { "id": "e2", "source": "in_radius", "sourceHandle": "value", "target": "build", "targetHandle": "radius" },
            { "id": "e3", "source": "in_material", "sourceHandle": "value", "target": "build", "targetHandle": "material" },
            { "id": "e4", "source": "build", "sourceHandle": "schematic", "target": "out", "targetHandle": "schematic" }
          ]
        }"#,
    )
    .expect("starter pillar JSON must parse");
    doc.to_json_pretty().unwrap()
}

#[test]
fn owner_bug_repro_script_mode_schematic_input_syncs_saves_and_reloads() {
    let mut session = WorkspaceSession::with_fakes();
    session.store.insert(stored_flow_json(
        "flow-1",
        "Lantern Pillar",
        &starter_pillar_json(),
    ));
    session.open("flow-1").unwrap();

    assert!(!session.workspace.is_dirty());
    assert_eq!(session.workspace.input_summaries().len(), 3);

    // Owner's exact repro: replace script with `const value = input.schematic("value");`
    let new_code = [
        "const value = input.schematic(\"value\");",
        "const b = Build.create(\"Wrapper\");",
        "if (value) b.paste(value, 0, 0, 0);",
        "return { schematic: b };",
    ]
    .join("\n");

    session.dispatch(WorkspaceCommand::EditCode {
        node_id: None,
        source: new_code.clone(),
        sync_now: false,
    });
    assert!(session.workspace.is_dirty());

    // Simulate debounce timer firing while typing (no Run required).
    let events = session.dispatch(WorkspaceCommand::FlushScriptSync);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, WorkspaceEvent::InputsChanged(_))),
        "expected InputsChanged event after debounced sync"
    );

    let inputs = session.workspace.input_summaries();
    assert_eq!(inputs.len(), 1, "old height/radius/material must disappear");
    assert_eq!(inputs[0].name, "value");
    assert_eq!(inputs[0].node_type, "file_input");
    assert_eq!(inputs[0].field_type.display_name(), "schematic");
    assert!(session.workspace.syntax_problems().is_empty());

    // Pick a schematic file via the host store and save.
    session
        .store
        .next_picked_files
        .push_back(Some(PickedFile {
            path: "schematics/castle.litematic".into(),
        }));
    let value_node_id = inputs[0].node_id.clone();
    session
        .pick_file_for_input(&value_node_id, FilePickKind::Schematic)
        .unwrap();

    session.dispatch(WorkspaceCommand::RequestSave);
    assert!(!session.workspace.is_dirty(), "save clears dirty state");
    assert_eq!(session.store.saved_payloads.len(), 1);

    let saved_doc = session
        .store
        .last_saved_flow_document()
        .expect("saved flow JSON must parse");
    let saved_fields: Vec<String> = saved_doc
        .nodes
        .iter()
        .filter(|n| n.is_field_node())
        .filter_map(|n| n.field().map(|f| f.name))
        .collect();
    assert_eq!(saved_fields, vec!["value"]);

    // Full reload into a brand-new workspace proves persistence across page reloads.
    session.reload_fresh().unwrap();
    assert!(!session.workspace.is_dirty());
    assert_eq!(session.workspace.active_code_source(), Some(new_code.as_str()));
    let reloaded_inputs = session.workspace.input_summaries();
    assert_eq!(reloaded_inputs.len(), 1);
    assert_eq!(reloaded_inputs[0].name, "value");
    assert_eq!(reloaded_inputs[0].field_type.display_name(), "schematic");
    assert_eq!(
        reloaded_inputs[0].file.as_deref(),
        Some("schematics/castle.litematic")
    );
}

#[test]
fn save_auto_flushes_pending_script_sync_even_before_debounce() {
    let mut session = WorkspaceSession::with_fakes();
    session.store.insert(stored_flow_json(
        "flow-fast-save",
        "Lantern Pillar",
        &starter_pillar_json(),
    ));
    session.open("flow-fast-save").unwrap();

    // User edits code and immediately presses Cmd+S before debounce fires.
    session.dispatch(WorkspaceCommand::EditCode {
        node_id: None,
        source: "const value = input.schematic(\"value\");\nreturn { schematic: Build.create('X') };"
            .into(),
        sync_now: false,
    });
    assert!(session.workspace.has_pending_script_sync());

    session.dispatch(WorkspaceCommand::RequestSave);
    assert!(!session.workspace.has_pending_script_sync());
    assert!(!session.workspace.is_dirty());

    let saved_doc = session.store.last_saved_flow_document().unwrap();
    let field_names: Vec<String> = saved_doc
        .nodes
        .iter()
        .filter_map(|n| n.field().map(|f| f.name))
        .collect();
    assert_eq!(field_names, vec!["value"]);
}

#[test]
fn preserves_surviving_values_drops_removed_and_clears_incompatible_kind_changes() {
    let mut session = WorkspaceSession::with_fakes();
    session.store.insert(stored_flow_json(
        "flow-2",
        "Lantern Pillar",
        &starter_pillar_json(),
    ));
    session.open("flow-2").unwrap();

    // User customizes height and material values.
    session.dispatch(WorkspaceCommand::SetInputValue {
        node_id: "in_height".into(),
        value: json!(18),
    });
    session.dispatch(WorkspaceCommand::SetInputValue {
        node_id: "in_material".into(),
        value: json!("minecraft:deepslate_bricks"),
    });

    // Keep height, rename radius -> width, change material from block -> int slider, add roof toggle.
    let edited = [
        "const h = input.slider('height', { min: 4, max: 30, default: 10 });",
        "const w = input.slider('width', { min: 2, max: 12, default: 5 });",
        "const m = input.slider('material', { min: 1, max: 5, default: 2 });",
        "const roof = input.toggle('roof', true);",
        "return { schematic: Build.create('Updated') };",
    ]
    .join("\n");

    session.dispatch(WorkspaceCommand::EditCode {
        node_id: None,
        source: edited,
        sync_now: true,
    });

    let inputs = session.workspace.input_summaries();
    let names: Vec<&str> = inputs.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, vec!["height", "width", "material", "roof"]);

    let by_name = |n: &str| inputs.iter().find(|i| i.name == n).unwrap();
    assert_eq!(
        by_name("height").value.as_f64(),
        Some(18.0),
        "surviving value preserved"
    );
    assert_eq!(
        by_name("width").value.as_f64(),
        Some(5.0),
        "renamed input gets new default"
    );
    assert_eq!(
        by_name("material").field_type.display_name(),
        "int",
        "kind changed from block to int"
    );
    assert_eq!(
        by_name("material").value.as_f64(),
        Some(2.0),
        "incompatible string value cleared to int default"
    );
    assert_eq!(by_name("roof").field_type.display_name(), "bool");
    assert_eq!(by_name("roof").value, json!(true));
}

#[test]
fn parse_error_preserves_last_good_inputs_and_reports_syntax_problem() {
    let mut session = WorkspaceSession::with_fakes();
    session.store.insert(stored_flow_json(
        "flow-3",
        "Lantern Pillar",
        &starter_pillar_json(),
    ));
    session.open("flow-3").unwrap();

    // User types broken syntax mid-edit.
    session.dispatch(WorkspaceCommand::EditCode {
        node_id: None,
        source: "const value = input.schematic(\"value\"\nreturn { schematic: Build.create('X') };"
            .into(),
        sync_now: true,
    });

    let names: Vec<String> = session
        .workspace
        .input_summaries()
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(
        names,
        vec!["height", "radius", "material"],
        "last good inputs must stay intact while code does not parse"
    );
    let problems = session.workspace.all_problems();
    assert!(
        problems
            .iter()
            .any(|p| p.source == WorkspaceProblemSource::Syntax && p.line_1.is_some()),
        "expected structured syntax problem with line number, got {problems:?}"
    );

    // Completing the syntax recovers cleanly.
    session.dispatch(WorkspaceCommand::EditCode {
        node_id: None,
        source: "const value = input.schematic(\"value\");\nreturn { schematic: Build.create('X') };"
            .into(),
        sync_now: true,
    });
    assert!(session.workspace.syntax_problems().is_empty());
    let names_after: Vec<String> = session
        .workspace
        .input_summaries()
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names_after, vec!["value"]);
}

#[test]
fn standalone_ts_and_async_save_lifecycle_match_ingame_host() {
    let mut store = FakeStore::default();
    store.async_mode = true;
    store.insert(StoredDocument {
        id: "scripts/pillar.ts".into(),
        title: "pillar.ts".into(),
        format: DocumentFormat::TypeScript,
        revision: 1,
        content: "const height = input.slider('height', { min: 4, max: 20, default: 8 });\nreturn { schematic: Build.create('P') };".into(),
        active_code_node_id: None,
    });

    let mut session = WorkspaceSession::new(store, FakeRunner::default(), FakePreview::default());
    session.open("scripts/pillar.ts").unwrap();
    assert_eq!(session.workspace.input_summaries().len(), 1);
    assert_eq!(session.workspace.input_summaries()[0].name, "height");
    assert!(!session.workspace.is_dirty());

    session.dispatch(WorkspaceCommand::EditCode {
        node_id: None,
        source: "const value = input.schematic('value');\nreturn { schematic: Build.create('P') };"
            .into(),
        sync_now: true,
    });
    assert_eq!(session.workspace.input_summaries()[0].name, "value");
    assert_eq!(
        session.workspace.input_summaries()[0].field_type.display_name(),
        "schematic"
    );
    assert!(session.workspace.is_dirty());

    // Async save stays dirty until host confirms MarkSaved.
    session.dispatch(WorkspaceCommand::RequestSave);
    assert!(session.workspace.is_save_in_flight());
    assert!(session.workspace.is_dirty());

    // Simulated host failure keeps dirty and surfaces Save problem.
    session.dispatch(WorkspaceCommand::MarkSaveFailed("disk full".into()));
    assert!(!session.workspace.is_save_in_flight());
    assert!(session.workspace.is_dirty());
    assert!(
        session
            .workspace
            .all_problems()
            .iter()
            .any(|p| p.source == WorkspaceProblemSource::Save)
    );

    // Retry and confirm save.
    let saved_content = session.workspace.serialize_content();
    session.dispatch(WorkspaceCommand::RequestSave);
    session.dispatch(WorkspaceCommand::MarkSaved {
        content: saved_content,
        revision: Some(2),
    });
    assert!(!session.workspace.is_dirty());
    assert!(session.workspace.save_error().is_none());
}

#[test]
fn undo_redo_run_and_stale_preview_tracking() {
    let mut session = WorkspaceSession::with_fakes();
    session.store.insert(stored_flow_json(
        "flow-undo",
        "Lantern Pillar",
        &starter_pillar_json(),
    ));
    session.open("flow-undo").unwrap();

    // First run populates a fresh preview summary.
    session.dispatch(WorkspaceCommand::RequestRun);
    assert!(!session.workspace.is_preview_stale());
    assert!(session.workspace.last_good_preview().is_some());

    // Editing code marks the prior preview stale.
    session.dispatch(WorkspaceCommand::EditCode {
        node_id: None,
        source: "const size = input.slider('size', { min: 1, max: 10, default: 4 });\nreturn { schematic: Build.create('S') };".into(),
        sync_now: true,
    });
    assert!(session.workspace.is_preview_stale());
    assert_eq!(session.workspace.input_summaries()[0].name, "size");

    // Undo restores previous code & inputs cleanly.
    assert!(session.workspace.can_undo());
    session.dispatch(WorkspaceCommand::Undo);
    let names: Vec<String> = session
        .workspace
        .input_summaries()
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names, vec!["height", "radius", "material"]);
    assert!(!session.workspace.is_dirty());

    // Redo re-applies the edit.
    assert!(session.workspace.can_redo());
    session.dispatch(WorkspaceCommand::Redo);
    assert_eq!(session.workspace.input_summaries()[0].name, "size");

    // Failed run keeps last good preview marked stale and exposes runtime problem.
    session.runner.queue_outcome(RunOutcome {
        status: RunStatus::Failed {
            message: "ReferenceError: foo is not defined".into(),
            location: Some((2, 1)),
        },
        error_node_id: Some("build".into()),
        preview_summary: None,
    });
    session.dispatch(WorkspaceCommand::RequestRun);
    assert!(session.workspace.is_preview_stale());
    assert!(
        session
            .workspace
            .all_problems()
            .iter()
            .any(|p| p.source == WorkspaceProblemSource::Runtime && p.line_1 == Some(2))
    );
}

#[test]
fn graph_node_add_and_delete_update_workspace_and_dirty_state() {
    let doc = FlowDocument::from_json_str(&starter_pillar_json()).unwrap();
    let mut ws = FlowWorkspace::from_flow_document("g1", "Graph", doc);
    let initial_count = ws.document().nodes.len();

    ws.dispatch(WorkspaceCommand::AddTemplateNode {
        template: NodeTemplate::InputFile,
        position: FlowPosition { x: 80.0, y: 360.0 },
    });
    assert_eq!(ws.document().nodes.len(), initial_count + 1);
    assert!(ws.is_dirty());

    let added_id = ws.selected_node_ids[0].clone();
    ws.dispatch(WorkspaceCommand::DeleteNode { node_id: added_id });
    assert_eq!(ws.document().nodes.len(), initial_count);
}

#[test]
fn declarative_json_scenario_reproduces_owner_bug_without_rust_boilerplate() {
    let scenario = json!({
        "name": "owner-script-mode-schematic-input",
        "initial_doc": {
            "id": "pillar",
            "title": "Lantern Pillar",
            "format": "flow_json",
            "revision": 0,
            "content": starter_pillar_json(),
            "active_code_node_id": null
        },
        "steps": [
            { "op": "assert", "dirty": false, "input_names": ["height", "radius", "material"] },
            { "op": "edit_code", "source": "const value = input.schematic(\"value\");\nconst b = Build.create('W');\nreturn { schematic: b };", "sync_now": false },
            { "op": "flush_sync" },
            {
                "op": "assert",
                "dirty": true,
                "syntax_errors": 0,
                "input_names": ["value"],
                "input_types": { "value": "schematic" }
            },
            { "op": "set_input_file", "name": "value", "path": "tower.schem" },
            { "op": "save" },
            { "op": "assert", "dirty": false, "saved_count": 1 },
            { "op": "reload" },
            {
                "op": "assert",
                "dirty": false,
                "input_names": ["value"],
                "input_types": { "value": "schematic" },
                "input_files": { "value": "tower.schem" },
                "code_contains": "input.schematic(\"value\")"
            }
        ]
    });

    run_scenario_json(&scenario.to_string()).expect("declarative scenario must pass");
}

#[test]
fn reloads_server_persisted_flow_json_with_null_id_and_schematic_file_input() {
    // OpenSchematic persists newly-created flows with `"id": null` at the document root.
    let server_json = r#"{
      "id": null,
      "name": "New script",
      "format": 3,
      "nodes": [
        {
          "id": "value",
          "type": "file_input",
          "position": { "x": 100, "y": 140 },
          "data": {
            "field": {
              "name": "value",
              "label": "Value",
              "type": { "kind": "schematic", "default": null },
              "required": true
            }
          }
        },
        {
          "id": "build",
          "type": "code",
          "position": { "x": 420, "y": 140 },
          "data": {
            "label": "Build pillar",
            "code": "const value = input.schematic(\"value\");\nreturn { schematic: Build.create('W') };",
            "contract": {
              "inputs": { "value": { "kind": "schematic", "default": null } },
              "outputs": { "schematic": { "kind": "schematic" } }
            }
          }
        },
        {
          "id": "out-schematic",
          "type": "output",
          "position": { "x": 960, "y": 180 },
          "data": { "label": "schematic", "dataType": "schematic" }
        }
      ],
      "edges": [
        { "id": "e1", "source": "value", "sourceHandle": "output", "target": "build", "targetHandle": "value" },
        { "id": "e2", "source": "build", "sourceHandle": "schematic", "target": "out-schematic", "targetHandle": "input" }
      ],
      "interface": { "inputs": [{ "field": "value" }], "outputs": [{ "field": "out-schematic" }], "version": 1 }
    }"#;

    let mut session = WorkspaceSession::with_fakes();
    session.store.insert(stored_flow_json(
        "hpyS5Xaz5vs",
        "New script",
        server_json,
    ));
    session.open("hpyS5Xaz5vs").unwrap();

    assert_eq!(session.workspace.document().name, "New script");
    assert_eq!(session.workspace.input_summaries().len(), 1);
    assert_eq!(session.workspace.input_summaries()[0].name, "value");
    assert_eq!(
        session.workspace.input_summaries()[0].field_type.display_name(),
        "schematic"
    );
    assert!(
        session
            .workspace
            .active_code_source()
            .unwrap()
            .contains("input.schematic(\"value\")")
    );
}

#[test]
fn unset_required_input_waits_quietly_without_running_or_reporting_errors() {
    let mut session = WorkspaceSession::with_fakes();
    session.store.insert(stored_flow_json(
        "flow-wait",
        "Lantern Pillar",
        &starter_pillar_json(),
    ));
    session.open("flow-wait").unwrap();

    // Edit code to require a schematic input with nothing chosen yet.
    session.dispatch(WorkspaceCommand::EditCode {
        node_id: None,
        source: [
            "const value = input.schematic(\"value\");",
            "const b = Build.create(\"Wrapper\");",
            "if (value) b.paste(value, 0, 0, 0);",
            "return { schematic: b };",
        ]
        .join("\n"),
        sync_now: true,
    });

    let missing = session.workspace.missing_required_inputs();
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].name, "value");
    assert_eq!(missing[0].prompt, "Choose a schematic for value");
    assert_eq!(
        session.workspace.waiting_prompt().as_deref(),
        Some("Choose a schematic for value")
    );

    // Requesting a run must NOT call the runner and must NOT produce any red error / problem.
    let events = session.dispatch(WorkspaceCommand::RequestRun);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, WorkspaceEvent::RunWaitingForInputs(m) if m.len() == 1)),
        "expected RunWaitingForInputs event, got {events:?}"
    );
    assert!(
        session.runner.requests.is_empty(),
        "runner must not be called while a required input is unset"
    );
    assert!(
        session.workspace.all_problems().is_empty(),
        "unset required input must not appear as a red error problem"
    );
    assert_eq!(session.workspace.run_status, RunStatus::Idle);

    // Once the user picks a schematic file, waiting clears and RequestRun runs normally.
    let node_id = missing[0].node_id.clone();
    session.dispatch(WorkspaceCommand::SetInputFile {
        node_id,
        file_path: Some("castle.litematic".into()),
    });
    assert!(session.workspace.missing_required_inputs().is_empty());
    assert_eq!(session.workspace.waiting_prompt(), None);

    session.dispatch(WorkspaceCommand::RequestRun);
    assert_eq!(session.runner.requests.len(), 1);
    assert!(matches!(
        session.workspace.run_status,
        RunStatus::Succeeded { .. }
    ));
}

#[test]
fn optional_unset_schematic_input_does_not_block_run() {
    let mut session = WorkspaceSession::with_fakes();
    session.store.insert(stored_flow_json(
        "flow-opt",
        "Lantern Pillar",
        &starter_pillar_json(),
    ));
    session.open("flow-opt").unwrap();

    session.dispatch(WorkspaceCommand::EditCode {
        node_id: None,
        source: [
            "const value = input.schematic(\"value\", { required: false });",
            "return { schematic: Build.create(\"Wrapper\") };",
        ]
        .join("\n"),
        sync_now: true,
    });

    assert!(session.workspace.missing_required_inputs().is_empty());
    assert_eq!(session.workspace.waiting_prompt(), None);
    session.dispatch(WorkspaceCommand::RequestRun);
    assert_eq!(session.runner.requests.len(), 1);
}

#[test]
fn opening_contractless_flow_preserves_document_cleanly_and_handles_input_file_reset() {
    let raw = r#"{
        "format": 3,
        "id": "materials-kit",
        "name": "Materials kit",
        "nodes": [
            {
                "id": "file",
                "type": "input",
                "position": { "x": 0, "y": 0 },
                "data": { "field": { "name": "file", "label": "Schematic", "type": { "kind": "file" }, "required": true } }
            },
            {
                "id": "kit",
                "type": "code",
                "position": { "x": 400, "y": 0 },
                "data": {
                    "label": "Materials kit",
                    "code": "const file = input.file('file');\nreturn { kit: Build.create('Kit') };"
                }
            }
        ],
        "edges": [
            { "id": "e1", "source": "file", "target": "kit", "sourceHandle": "output", "targetHandle": "file" }
        ]
    }"#;
    let doc = FlowDocument::from_json_str(raw).expect("parse contract-less doc");
    let before = serde_json::to_value(&doc).unwrap();
    let mut session = WorkspaceSession::with_fakes();
    session
        .store
        .insert(stored_flow_json("materials-kit", "Materials kit", raw));
    session.open("materials-kit").unwrap();

    // Opening must NEVER mutate the stored document or mark it dirty (automations pin revisions).
    assert!(
        !session.workspace.is_dirty(),
        "opening contract-less flow must not mark dirty"
    );
    assert!(
        session
            .workspace
            .document
            .find_node("kit")
            .unwrap()
            .data
            .get("contract")
            .is_none(),
        "opening must not synthesize stored data.contract"
    );
    assert_eq!(
        serde_json::to_value(&session.workspace.document).unwrap(),
        before
    );

    // Derived ports are immediately available for graph wiring & inspection.
    let ports = flow_workspace::flow_editor_core::flow_doc::extract_node_ports(
        session.workspace.document.find_node("kit").unwrap(),
    );
    assert!(ports.inputs.iter().any(|p| p.id == "file"));
    assert!(ports.outputs.iter().any(|p| p.id == "kit"));

    // Setting and resetting a file on a `"type": "input"` file node behaves identically to `"file_input"`.
    session.dispatch(WorkspaceCommand::SetInputFile {
        node_id: "file".into(),
        file_path: Some("demo.schem".into()),
    });
    assert!(session.workspace.missing_required_inputs().is_empty());
    session.dispatch(WorkspaceCommand::ResetInputs);
    assert_eq!(session.workspace.missing_required_inputs().len(), 1);
}
