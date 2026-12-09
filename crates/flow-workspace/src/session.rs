//! Headless session driver and declarative JSON scenario runner.
//!
//! [`WorkspaceSession`] binds a [`FlowWorkspace`] to [`WorkspaceStore`], [`WorkspaceRunner`],
//! and [`WorkspacePreview`] (real or fake). [`run_scenario`] / [`run_scenario_json`] execute a
//! declarative list of user steps and assertions so any bug report becomes a fast unit test
//! without writing Rust boilerplate.

use crate::hosts::{
    DocumentFormat, FakePreview, FakeRunner, FakeStore, FilePickKind, RunOutcome, RunSubmission,
    SaveAck, StoredDocument, WorkspacePreview, WorkspaceRunner, WorkspaceStore,
};
use crate::workspace::{FlowWorkspace, WorkspaceCommand, WorkspaceEvent};
use flow_editor_core::flow_doc::{FlowPosition, NodeTemplate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Complete headless editing session combining [`FlowWorkspace`] with host implementations.
pub struct WorkspaceSession<S, R, P> {
    pub workspace: FlowWorkspace,
    pub store: S,
    pub runner: R,
    pub preview: P,
    pub events_log: Vec<WorkspaceEvent>,
}

impl WorkspaceSession<FakeStore, FakeRunner, FakePreview> {
    /// Create a session wired to in-memory fakes for unit testing.
    pub fn with_fakes() -> Self {
        Self::new(
            FakeStore::default(),
            FakeRunner::default(),
            FakePreview::default(),
        )
    }
}

impl<S: WorkspaceStore, R: WorkspaceRunner, P: WorkspacePreview> WorkspaceSession<S, R, P> {
    pub fn new(store: S, runner: R, preview: P) -> Self {
        Self {
            workspace: FlowWorkspace::empty(),
            store,
            runner,
            preview,
            events_log: Vec::new(),
        }
    }

    /// Load a document by ID from the store into the workspace.
    pub fn open(&mut self, doc_id: &str) -> Result<Vec<WorkspaceEvent>, String> {
        let doc = self.store.load(doc_id)?;
        Ok(self.dispatch(WorkspaceCommand::LoadDocument {
            id: doc.id,
            title: doc.title,
            format: doc.format,
            revision: doc.revision,
            content: doc.content,
            active_code_node_id: doc.active_code_node_id,
        }))
    }

    /// Reload the currently open document from the store into a brand-new [`FlowWorkspace`] to
    /// prove saved state survives a full page reload or panel reopen.
    pub fn reload_fresh(&mut self) -> Result<Vec<WorkspaceEvent>, String> {
        let doc_id = self.workspace.file_id.clone();
        self.workspace = FlowWorkspace::empty();
        self.open(&doc_id)
    }

    /// Ask the host store to pick a file and apply it to `node_id`.
    pub fn pick_file_for_input(
        &mut self,
        node_id: &str,
        kind: FilePickKind,
    ) -> Result<Vec<WorkspaceEvent>, String> {
        let picked = self.store.pick_file(kind)?;
        if let Some(file) = picked {
            Ok(self.dispatch(WorkspaceCommand::SetInputFile {
                node_id: node_id.to_string(),
                file_path: Some(file.path),
            }))
        } else {
            Ok(Vec::new())
        }
    }

    /// Dispatch a command through the workspace and automatically fulfill emitted host effects
    /// (`SaveRequested` -> `store.save`, `RunRequested` -> `runner.start_run`, `PreviewUpdated`
    /// -> `preview.notify_preview`).
    pub fn dispatch(&mut self, cmd: WorkspaceCommand) -> Vec<WorkspaceEvent> {
        let mut all_events = self.workspace.dispatch(cmd);
        let mut idx = 0;
        while idx < all_events.len() {
            let ev = all_events[idx].clone();
            idx += 1;
            match ev {
                WorkspaceEvent::SaveRequested(payload) => match self.store.save(&payload) {
                    Ok(SaveAck::Saved { revision }) => {
                        let follow = self.workspace.dispatch(WorkspaceCommand::MarkSaved {
                            content: payload.content,
                            revision,
                        });
                        all_events.extend(follow);
                    }
                    Ok(SaveAck::Pending) => {}
                    Err(err) => {
                        let follow = self.workspace.dispatch(WorkspaceCommand::MarkSaveFailed(err));
                        all_events.extend(follow);
                    }
                },
                WorkspaceEvent::RunRequested(req) => match self.runner.start_run(&req) {
                    Ok(RunSubmission::Completed(outcome)) => {
                        let follow = self
                            .workspace
                            .dispatch(WorkspaceCommand::ApplyRunOutcome(outcome));
                        all_events.extend(follow);
                    }
                    Ok(RunSubmission::Pending { .. }) => {}
                    Err(err) => {
                        let follow = self.workspace.dispatch(WorkspaceCommand::ApplyRunOutcome(
                            RunOutcome {
                                status: flow_editor_core::run_types::RunStatus::Failed {
                                    message: err,
                                    location: None,
                                },
                                error_node_id: None,
                                preview_summary: None,
                            },
                        ));
                        all_events.extend(follow);
                    }
                },
                WorkspaceEvent::PreviewUpdated(update) => {
                    self.preview.notify_preview(update);
                }
                _ => {}
            }
        }
        self.events_log.extend(all_events.clone());
        all_events
    }
}

// ============================================================================
// Declarative Scenario / Script Format for Zero-Boilerplate Bug Repro Tests
// ============================================================================

/// A declarative editing session: initial stored document + steps + assertions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionScenario {
    pub name: String,
    pub initial_doc: StoredDocument,
    pub steps: Vec<ScenarioStep>,
}

/// One user action or state assertion inside a [`SessionScenario`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ScenarioStep {
    EditCode {
        source: String,
        #[serde(default)]
        sync_now: bool,
    },
    FlushSync,
    SetInput {
        name: String,
        value: Value,
    },
    SetInputFile {
        name: String,
        path: Option<String>,
    },
    ResetInputs,
    AddNode {
        template: String,
        x: f64,
        y: f64,
    },
    Undo,
    Redo,
    Save,
    Run,
    Reload,
    Assert(ScenarioExpect),
}

/// Declarative assertions checked against the live [`FlowWorkspace`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScenarioExpect {
    pub dirty: Option<bool>,
    pub input_names: Option<Vec<String>>,
    /// Map of input name -> expected type tag (`"int"`, `"float"`, `"block"`, `"schematic"`, etc.).
    pub input_types: Option<std::collections::BTreeMap<String, String>>,
    /// Map of input name -> expected current value.
    pub input_values: Option<std::collections::BTreeMap<String, Value>>,
    /// Map of input name -> expected `file` path on `file_input`.
    pub input_files: Option<std::collections::BTreeMap<String, Option<String>>>,
    pub min_syntax_errors: Option<usize>,
    pub syntax_errors: Option<usize>,
    pub saved_count: Option<usize>,
    pub code_contains: Option<String>,
    pub preview_stale: Option<bool>,
    pub waiting_prompt: Option<Option<String>>,
    pub run_count: Option<usize>,
}

/// Execute a JSON-encoded [`SessionScenario`] against in-memory fakes.
pub fn run_scenario_json(json_str: &str) -> Result<WorkspaceSession<FakeStore, FakeRunner, FakePreview>, String> {
    let scenario: SessionScenario =
        serde_json::from_str(json_str).map_err(|e| format!("invalid scenario JSON: {e}"))?;
    run_scenario(&scenario)
}

/// Execute a [`SessionScenario`] against in-memory fakes and fail with step-indexed diagnostics.
pub fn run_scenario(
    scenario: &SessionScenario,
) -> Result<WorkspaceSession<FakeStore, FakeRunner, FakePreview>, String> {
    let mut session = WorkspaceSession::with_fakes();
    session.store.insert(scenario.initial_doc.clone());
    session.open(&scenario.initial_doc.id)?;

    for (step_idx, step) in scenario.steps.iter().enumerate() {
        match step {
            ScenarioStep::EditCode { source, sync_now } => {
                session.dispatch(WorkspaceCommand::EditCode {
                    node_id: None,
                    source: source.clone(),
                    sync_now: *sync_now,
                });
            }
            ScenarioStep::FlushSync => {
                session.dispatch(WorkspaceCommand::FlushScriptSync);
            }
            ScenarioStep::SetInput { name, value } => {
                let node_id = find_input_node_id(&session.workspace, name).ok_or_else(|| {
                    format!(
                        "scenario '{}' step {step_idx}: input '{name}' not found",
                        scenario.name
                    )
                })?;
                session.dispatch(WorkspaceCommand::SetInputValue {
                    node_id,
                    value: value.clone(),
                });
            }
            ScenarioStep::SetInputFile { name, path } => {
                let node_id = find_input_node_id(&session.workspace, name).ok_or_else(|| {
                    format!(
                        "scenario '{}' step {step_idx}: input '{name}' not found",
                        scenario.name
                    )
                })?;
                session.dispatch(WorkspaceCommand::SetInputFile {
                    node_id,
                    file_path: path.clone(),
                });
            }
            ScenarioStep::ResetInputs => {
                session.dispatch(WorkspaceCommand::ResetInputs);
            }
            ScenarioStep::AddNode { template, x, y } => {
                let tpl = parse_template_name(template).ok_or_else(|| {
                    format!(
                        "scenario '{}' step {step_idx}: unknown template '{template}'",
                        scenario.name
                    )
                })?;
                session.dispatch(WorkspaceCommand::AddTemplateNode {
                    template: tpl,
                    position: FlowPosition { x: *x, y: *y },
                });
            }
            ScenarioStep::Undo => {
                session.dispatch(WorkspaceCommand::Undo);
            }
            ScenarioStep::Redo => {
                session.dispatch(WorkspaceCommand::Redo);
            }
            ScenarioStep::Save => {
                session.dispatch(WorkspaceCommand::RequestSave);
            }
            ScenarioStep::Run => {
                session.dispatch(WorkspaceCommand::RequestRun);
            }
            ScenarioStep::Reload => {
                session.reload_fresh()?;
            }
            ScenarioStep::Assert(expect) => {
                verify_expect(&scenario.name, step_idx, &session, expect)?;
            }
        }
    }
    Ok(session)
}

fn find_input_node_id(ws: &FlowWorkspace, name: &str) -> Option<String> {
    ws.input_summaries()
        .into_iter()
        .find(|i| i.name == name)
        .map(|i| i.node_id)
}

fn parse_template_name(name: &str) -> Option<NodeTemplate> {
    match name {
        "code" => Some(NodeTemplate::Code),
        "input_number" | "input_int" | "input_float" => Some(NodeTemplate::InputNumber),
        "input_block" => Some(NodeTemplate::InputBlock),
        "input_boolean" => Some(NodeTemplate::InputBoolean),
        "input_string" => Some(NodeTemplate::InputString),
        "input_enum" | "input_choice" => Some(NodeTemplate::InputEnum),
        "input_file" | "input_schematic" => Some(NodeTemplate::InputFile),
        "output" | "output_schematic" => Some(NodeTemplate::Output),
        _ => None,
    }
}

fn verify_expect(
    name: &str,
    step_idx: usize,
    session: &WorkspaceSession<FakeStore, FakeRunner, FakePreview>,
    expect: &ScenarioExpect,
) -> Result<(), String> {
    let ws = &session.workspace;
    let inputs = ws.input_summaries();

    if let Some(expected_dirty) = expect.dirty
        && ws.is_dirty() != expected_dirty
    {
        return Err(format!(
            "scenario '{name}' step {step_idx}: expected dirty={expected_dirty}, got {}",
            ws.is_dirty()
        ));
    }
    if let Some(expected_names) = &expect.input_names {
        let actual: Vec<String> = inputs.iter().map(|i| i.name.clone()).collect();
        if &actual != expected_names {
            return Err(format!(
                "scenario '{name}' step {step_idx}: expected inputs {expected_names:?}, got {actual:?}"
            ));
        }
    }
    if let Some(expected_types) = &expect.input_types {
        for (inp_name, want_tag) in expected_types {
            let found = inputs.iter().find(|i| &i.name == inp_name).ok_or_else(|| {
                format!("scenario '{name}' step {step_idx}: input '{inp_name}' missing")
            })?;
            let actual_tag = found.field_type.display_name();
            if actual_tag != *want_tag {
                return Err(format!(
                    "scenario '{name}' step {step_idx}: input '{inp_name}' expected type '{want_tag}', got '{actual_tag}'"
                ));
            }
        }
    }
    if let Some(expected_values) = &expect.input_values {
        for (inp_name, want_val) in expected_values {
            let found = inputs.iter().find(|i| &i.name == inp_name).ok_or_else(|| {
                format!("scenario '{name}' step {step_idx}: input '{inp_name}' missing")
            })?;
            if &found.value != want_val {
                return Err(format!(
                    "scenario '{name}' step {step_idx}: input '{inp_name}' expected value {want_val}, got {}",
                    found.value
                ));
            }
        }
    }
    if let Some(expected_files) = &expect.input_files {
        for (inp_name, want_file) in expected_files {
            let found = inputs.iter().find(|i| &i.name == inp_name).ok_or_else(|| {
                format!("scenario '{name}' step {step_idx}: input '{inp_name}' missing")
            })?;
            if &found.file != want_file {
                return Err(format!(
                    "scenario '{name}' step {step_idx}: input '{inp_name}' expected file {want_file:?}, got {:?}",
                    found.file
                ));
            }
        }
    }
    if let Some(min_err) = expect.min_syntax_errors
        && ws.syntax_problems().len() < min_err
    {
        return Err(format!(
            "scenario '{name}' step {step_idx}: expected >= {min_err} syntax errors, got {}",
            ws.syntax_problems().len()
        ));
    }
    if let Some(exact_err) = expect.syntax_errors
        && ws.syntax_problems().len() != exact_err
    {
        return Err(format!(
            "scenario '{name}' step {step_idx}: expected {exact_err} syntax errors, got {} ({:?})",
            ws.syntax_problems().len(),
            ws.syntax_problems()
        ));
    }
    if let Some(saved_count) = expect.saved_count
        && session.store.saved_payloads.len() != saved_count
    {
        return Err(format!(
            "scenario '{name}' step {step_idx}: expected {saved_count} saves, got {}",
            session.store.saved_payloads.len()
        ));
    }
    if let Some(needle) = &expect.code_contains {
        let code = ws.active_code_source().unwrap_or("");
        if !code.contains(needle) {
            return Err(format!(
                "scenario '{name}' step {step_idx}: expected active code to contain {needle:?}"
            ));
        }
    }
    if let Some(stale) = expect.preview_stale
        && ws.is_preview_stale() != stale
    {
        return Err(format!(
            "scenario '{name}' step {step_idx}: expected preview_stale={stale}, got {}",
            ws.is_preview_stale()
        ));
    }
    if let Some(expected_prompt) = &expect.waiting_prompt {
        let actual = ws.waiting_prompt();
        if &actual != expected_prompt {
            return Err(format!(
                "scenario '{name}' step {step_idx}: expected waiting_prompt={expected_prompt:?}, got {actual:?}"
            ));
        }
    }
    if let Some(expected_runs) = expect.run_count
        && session.runner.requests.len() != expected_runs
    {
        return Err(format!(
            "scenario '{name}' step {step_idx}: expected {expected_runs} runs, got {}",
            session.runner.requests.len()
        ));
    }
    Ok(())
}

/// Helper to create a [`StoredDocument`] from a `.flow.json` document.
pub fn stored_flow_json(id: &str, title: &str, json_content: &str) -> StoredDocument {
    StoredDocument {
        id: id.to_string(),
        title: title.to_string(),
        format: DocumentFormat::FlowJson,
        revision: 0,
        content: json_content.to_string(),
        active_code_node_id: None,
    }
}
