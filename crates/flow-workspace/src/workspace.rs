//! Headless shared editor workspace state machine.
//!
//! Owns one open [`FlowDocument`], active code node, selection, parse-gated script-to-inputs/ports
//! synchronization, dirty tracking, undo/redo history, syntax/runtime/save problems, preview
//! staleness, and monotonic change-generation counters for reactive views.

use crate::hosts::{DocumentFormat, PreviewUpdate, RunOutcome, RunRequest, SavePayload};
use crate::problems::{
    WorkspaceProblem, WorkspaceProblemSeverity, WorkspaceProblemSource, problem_from_run_status,
    problems_from_syntax,
};
use crate::syntax::{
    ScriptInputsSyncStatus, parse_script_diagnostics, sync_script_inputs_if_valid,
};
use flow_editor_core::flow_doc::{
    FLOW_FORMAT, FlowDocument, FlowEdge, FlowNode, FlowPosition, FlowType, InterfaceItem,
    NodeTemplate, ScriptInputsSyncResult, create_node_from_template, is_field_visible,
};
use flow_editor_core::host::ScriptDocument;
use flow_editor_core::preview::BuildSummary;
use flow_editor_core::run_types::RunStatus;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_UNDO_HISTORY: usize = 64;

/// Monotonic counters incremented whenever a slice of workspace state changes, so views only
/// reconcile the slice that actually mutated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceGenerations {
    pub load_gen: u64,
    pub graph_gen: u64,
    pub inputs_gen: u64,
    pub code_reload_gen: u64,
    pub problems_gen: u64,
    pub run_gen: u64,
    pub save_gen: u64,
    pub dirty_gen: u64,
}

/// Request to focus a specific 1-based line/column in a code node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JumpTarget {
    pub seq: u64,
    pub node_id: Option<String>,
    pub line_1: usize,
    pub col_1: usize,
}

/// Compact summary of one input node exposed to views and tests.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceInputSummary {
    pub node_id: String,
    pub node_type: String,
    pub name: String,
    pub label: String,
    pub field_type: FlowType,
    pub value: Value,
    pub file: Option<String>,
}

/// A visible required input that has no value yet, causing the workspace to wait quietly
/// instead of running and failing with a red validation error.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MissingRequiredInput {
    pub node_id: String,
    pub name: String,
    pub label: String,
    pub field_type: FlowType,
    /// Human-friendly prompt shown quietly (e.g. `"Choose a schematic for value"`).
    pub prompt: String,
}

/// Snapshot stored on undo/redo stacks.
#[derive(Clone, Debug)]
struct UndoSnapshot {
    document: FlowDocument,
    active_code_node_id: Option<String>,
    selected_node_ids: Vec<String>,
}

/// Commands accepted by [`FlowWorkspace::dispatch`].
#[derive(Clone, Debug)]
pub enum WorkspaceCommand {
    /// Load a serialized document (`.flow.json` or `.ts`) from a host store.
    LoadDocument {
        id: String,
        title: String,
        format: DocumentFormat,
        revision: i64,
        content: String,
        active_code_node_id: Option<String>,
    },
    /// Load an already-parsed [`FlowDocument`] (e.g. website sample or host-supplied flow).
    LoadFlowDocument {
        id: String,
        title: String,
        revision: i64,
        document: FlowDocument,
        active_code_node_id: Option<String>,
    },
    /// Update a code node's TypeScript source. When `sync_now` is false, the caller schedules a
    /// debounced [`WorkspaceCommand::FlushScriptSync`] (and Save/Run also flush automatically).
    EditCode {
        node_id: Option<String>,
        source: String,
        sync_now: bool,
    },
    /// Run parse-gated `input.<kind>(...)` synchronization on the active code node.
    FlushScriptSync,
    /// Set a field input node's current value.
    SetInputValue { node_id: String, value: Value },
    /// Set or clear a `file_input` node's chosen schematic/image/file path.
    SetInputFile {
        node_id: String,
        file_path: Option<String>,
    },
    /// Reset all input nodes back to their defaults (and clear `file_input` files).
    ResetInputs,
    /// Replace the document after a graph canvas mutation (move, connect, delete, duplicate).
    ReplaceGraphDocument(FlowDocument),
    /// Insert a new node from a canonical template at the given canvas position.
    AddTemplateNode {
        template: NodeTemplate,
        position: FlowPosition,
    },
    /// Remove a node and its incident wires/interface references.
    DeleteNode { node_id: String },
    /// Update the set of selected node IDs.
    SelectNodes(Vec<String>),
    /// Activate a code node in the code editor.
    SelectCodeNode(String),
    /// Undo the previous document mutation.
    Undo,
    /// Redo a previously undone mutation.
    Redo,
    /// Flush pending parse-valid script sync and emit [`WorkspaceEvent::SaveRequested`].
    RequestSave,
    /// Confirm an async or sync save completed cleanly.
    MarkSaved {
        content: String,
        revision: Option<i64>,
    },
    /// Record a host save failure, keeping the workspace dirty and reporting a problem.
    MarkSaveFailed(String),
    /// Flush pending parse-valid script sync and emit [`WorkspaceEvent::RunRequested`].
    RequestRun,
    /// Apply a completed run outcome (status, optional error node, optional build summary).
    ApplyRunOutcome(RunOutcome),
    /// Apply raw run status updates from hosts that stream status outside [`RunOutcome`].
    ApplyRunStatus {
        status: RunStatus,
        error_node_id: Option<String>,
    },
    /// Request jumping the code editor to a problem location.
    JumpToProblem {
        node_id: Option<String>,
        line_1: usize,
        col_1: usize,
    },
}

/// Events emitted by [`FlowWorkspace::dispatch`] for views and host adapters.
#[derive(Clone, Debug)]
pub enum WorkspaceEvent {
    DocumentLoaded,
    DocumentChanged,
    InputsChanged(ScriptInputsSyncResult),
    ProblemsChanged,
    DirtyChanged(bool),
    SaveRequested(SavePayload),
    SaveSucceeded { revision: Option<i64> },
    SaveFailed(String),
    RunRequested(RunRequest),
    /// Run was deferred cleanly because one or more required inputs have no value yet.
    RunWaitingForInputs(Vec<MissingRequiredInput>),
    RunFinished(RunStatus),
    PreviewUpdated(PreviewUpdate),
    CodeNodeActivated { node_id: String },
    JumpRequested(JumpTarget),
}

/// Shared headless editor workspace.
pub struct FlowWorkspace {
    pub file_id: String,
    pub title: String,
    pub format: DocumentFormat,
    pub revision: i64,
    pub document: FlowDocument,
    pub active_code_node_id: Option<String>,
    pub selected_node_ids: Vec<String>,
    saved_content: String,
    dirty: bool,
    save_in_flight: bool,
    save_error: Option<String>,
    pending_script_sync: bool,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
    pub run_status: RunStatus,
    pub run_error_node_id: Option<String>,
    syntax_problems: Vec<WorkspaceProblem>,
    preview_stale: bool,
    last_good_preview: Option<BuildSummary>,
    jump_target: Option<JumpTarget>,
    jump_seq: u64,
    generations: WorkspaceGenerations,
}

impl Default for FlowWorkspace {
    fn default() -> Self {
        Self::empty()
    }
}

impl FlowWorkspace {
    /// Construct an empty single-script workspace.
    pub fn empty() -> Self {
        let document = synthetic_ts_document("Script", "");
        let mut ws = Self {
            file_id: String::new(),
            title: "Script".into(),
            format: DocumentFormat::TypeScript,
            revision: 0,
            document,
            active_code_node_id: Some("main".into()),
            selected_node_ids: Vec::new(),
            saved_content: String::new(),
            dirty: false,
            save_in_flight: false,
            save_error: None,
            pending_script_sync: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            run_status: RunStatus::Idle,
            run_error_node_id: None,
            syntax_problems: Vec::new(),
            preview_stale: false,
            last_good_preview: None,
            jump_target: None,
            jump_seq: 0,
            generations: WorkspaceGenerations::default(),
        };
        ws.saved_content = ws.serialize_content();
        ws
    }

    /// Construct a workspace already loaded with a [`FlowDocument`].
    pub fn from_flow_document(
        id: impl Into<String>,
        title: impl Into<String>,
        document: FlowDocument,
    ) -> Self {
        let mut ws = Self::empty();
        let _ = ws.dispatch(WorkspaceCommand::LoadFlowDocument {
            id: id.into(),
            title: title.into(),
            revision: 0,
            document,
            active_code_node_id: None,
        });
        ws
    }

    /// Execute one command and return the ordered events produced.
    pub fn dispatch(&mut self, cmd: WorkspaceCommand) -> Vec<WorkspaceEvent> {
        let mut events = Vec::new();
        match cmd {
            WorkspaceCommand::LoadDocument {
                id,
                title,
                format,
                revision,
                content,
                active_code_node_id,
            } => {
                let document = match format {
                    DocumentFormat::FlowJson => FlowDocument::from_json_str(&content)
                        .unwrap_or_else(|_| synthetic_ts_document(&title, "")),
                    DocumentFormat::TypeScript => synthetic_ts_document(&title, &content),
                };
                self.install_loaded_document(
                    id,
                    title,
                    format,
                    revision,
                    document,
                    active_code_node_id,
                    &mut events,
                );
            }
            WorkspaceCommand::LoadFlowDocument {
                id,
                title,
                revision,
                document,
                active_code_node_id,
            } => {
                self.install_loaded_document(
                    id,
                    title,
                    DocumentFormat::FlowJson,
                    revision,
                    document,
                    active_code_node_id,
                    &mut events,
                );
            }
            WorkspaceCommand::EditCode {
                node_id,
                source,
                sync_now,
            } => {
                let target_id = node_id.or_else(|| self.active_code_node_id.clone());
                let Some(nid) = target_id else {
                    return events;
                };
                let changed = self
                    .document
                    .find_node(&nid)
                    .and_then(|n| n.code())
                    .map(|cur| cur != source)
                    .unwrap_or(false);
                if !changed {
                    if sync_now && self.pending_script_sync {
                        self.flush_script_sync_inner(&mut events);
                    }
                    return events;
                }
                self.push_undo_snapshot();
                if let Some(node) = self.document.find_node_mut(&nid) {
                    node.set_code(source);
                }
                self.active_code_node_id = Some(nid);
                self.pending_script_sync = true;
                self.generations.graph_gen += 1;
                self.recompute_syntax_problems(&mut events);
                self.mark_preview_stale_if_present("code edited", &mut events);

                if sync_now {
                    self.flush_script_sync_inner(&mut events);
                }
                self.recompute_dirty(&mut events);
                events.push(WorkspaceEvent::DocumentChanged);
            }
            WorkspaceCommand::FlushScriptSync => {
                self.flush_script_sync_inner(&mut events);
                self.recompute_dirty(&mut events);
            }
            WorkspaceCommand::SetInputValue { node_id, value } => {
                let changed = self
                    .document
                    .find_node(&node_id)
                    .and_then(|n| n.data.get("value"))
                    .map(|cur| cur != &value)
                    .unwrap_or(true);
                if !changed {
                    return events;
                }
                self.push_undo_snapshot();
                if let Some(node) = self.document.find_node_mut(&node_id) {
                    node.data["value"] = value;
                }
                self.generations.graph_gen += 1;
                self.generations.inputs_gen += 1;
                self.mark_preview_stale_if_present("input updated", &mut events);
                self.recompute_dirty(&mut events);
                events.push(WorkspaceEvent::DocumentChanged);
            }
            WorkspaceCommand::SetInputFile { node_id, file_path } => {
                let Some(node) = self.document.find_node(&node_id) else {
                    return events;
                };
                let cur_file = node.data.get("file").and_then(Value::as_str);
                if cur_file == file_path.as_deref() {
                    return events;
                }
                self.push_undo_snapshot();
                if let Some(node) = self.document.find_node_mut(&node_id) {
                    if let Some(path) = file_path {
                        let basename = path
                            .rsplit(['/', '\\'])
                            .next()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&path)
                            .to_string();
                        node.data["file"] = Value::String(path);
                        node.data["value"] = Value::String(basename);
                    } else if let Some(obj) = node.data.as_object_mut() {
                        obj.remove("file");
                        obj.insert("value".into(), Value::String(String::new()));
                    }
                }
                self.generations.graph_gen += 1;
                self.generations.inputs_gen += 1;
                self.mark_preview_stale_if_present("file input updated", &mut events);
                self.recompute_dirty(&mut events);
                events.push(WorkspaceEvent::DocumentChanged);
            }
            WorkspaceCommand::ResetInputs => {
                self.push_undo_snapshot();
                let mut any_changed = false;
                for node in &mut self.document.nodes {
                    if !node.is_field_node() {
                        continue;
                    }
                    let is_file_node = node.node_type == "file_input"
                        || node.field().is_some_and(|f| {
                            matches!(
                                f.field_type,
                                FlowType::File { .. }
                                    | FlowType::Schematic { .. }
                                    | FlowType::Image { .. }
                            )
                        });
                    if is_file_node {
                        if let Some(obj) = node.data.as_object_mut() {
                            if obj.remove("file").is_some() {
                                any_changed = true;
                            }
                            if obj.get("value").and_then(Value::as_str) != Some("") {
                                obj.insert("value".into(), Value::String(String::new()));
                                any_changed = true;
                            }
                        }
                    } else if let Some(field) = node.field() {
                        let def = field.field_type.default_value().unwrap_or(Value::Null);
                        if node.data.get("value") != Some(&def) {
                            node.data["value"] = def;
                            any_changed = true;
                        }
                    }
                }
                if !any_changed {
                    self.undo_stack.pop();
                    return events;
                }
                self.generations.graph_gen += 1;
                self.generations.inputs_gen += 1;
                self.mark_preview_stale_if_present("inputs reset", &mut events);
                self.recompute_dirty(&mut events);
                events.push(WorkspaceEvent::DocumentChanged);
            }
            WorkspaceCommand::ReplaceGraphDocument(new_doc) => {
                self.push_undo_snapshot();
                let prev_code = self.active_code_source().map(str::to_owned);
                self.document = new_doc;
                if self
                    .active_code_node_id
                    .as_deref()
                    .and_then(|nid| self.document.find_node(nid))
                    .is_none()
                {
                    self.active_code_node_id = first_code_node_id(&self.document);
                }
                self.generations.graph_gen += 1;
                self.generations.inputs_gen += 1;
                if self.active_code_source() != prev_code.as_deref() {
                    self.generations.code_reload_gen += 1;
                }
                self.recompute_syntax_problems(&mut events);
                self.mark_preview_stale_if_present("graph updated", &mut events);
                self.recompute_dirty(&mut events);
                events.push(WorkspaceEvent::DocumentChanged);
            }
            WorkspaceCommand::AddTemplateNode { template, position } => {
                self.push_undo_snapshot();
                let node =
                    create_node_from_template(&self.document, template, position.x, position.y);
                let new_id = node.id.clone();
                let is_code = node.node_type == "code";
                let is_field = node.is_field_node();
                self.document.nodes.push(node);
                if is_field && self.document.interface.is_some() {
                    self.document.interface = Some(self.document.normalized_interface());
                }
                self.selected_node_ids = vec![new_id.clone()];
                self.generations.graph_gen += 1;
                if is_field {
                    self.generations.inputs_gen += 1;
                }
                if is_code {
                    self.active_code_node_id = Some(new_id.clone());
                    self.generations.code_reload_gen += 1;
                    self.recompute_syntax_problems(&mut events);
                    events.push(WorkspaceEvent::CodeNodeActivated { node_id: new_id });
                }
                self.recompute_dirty(&mut events);
                events.push(WorkspaceEvent::DocumentChanged);
            }
            WorkspaceCommand::DeleteNode { node_id } => {
                if self.document.find_node(&node_id).is_none() {
                    return events;
                }
                self.push_undo_snapshot();
                self.document.nodes.retain(|n| n.id != node_id);
                self.document
                    .edges
                    .retain(|e| e.source != node_id && e.target != node_id);
                if self.document.interface.is_some() {
                    self.document.interface = Some(self.document.normalized_interface());
                }
                self.selected_node_ids.retain(|id| id != &node_id);
                if self.active_code_node_id.as_deref() == Some(node_id.as_str()) {
                    self.active_code_node_id = first_code_node_id(&self.document);
                    self.generations.code_reload_gen += 1;
                    if let Some(next_id) = self.active_code_node_id.clone() {
                        events.push(WorkspaceEvent::CodeNodeActivated { node_id: next_id });
                    }
                }
                self.generations.graph_gen += 1;
                self.generations.inputs_gen += 1;
                self.recompute_syntax_problems(&mut events);
                self.recompute_dirty(&mut events);
                events.push(WorkspaceEvent::DocumentChanged);
            }
            WorkspaceCommand::SelectNodes(ids) => {
                self.selected_node_ids = ids;
                if self.selected_node_ids.len() == 1 {
                    let only = self.selected_node_ids[0].clone();
                    if self
                        .document
                        .find_node(&only)
                        .is_some_and(|n| n.node_type == "code")
                        && self.active_code_node_id.as_deref() != Some(only.as_str())
                    {
                        self.active_code_node_id = Some(only.clone());
                        self.generations.code_reload_gen += 1;
                        self.recompute_syntax_problems(&mut events);
                        events.push(WorkspaceEvent::CodeNodeActivated { node_id: only });
                    }
                }
            }
            WorkspaceCommand::SelectCodeNode(node_id) => {
                if self
                    .document
                    .find_node(&node_id)
                    .is_some_and(|n| n.node_type == "code")
                    && self.active_code_node_id.as_deref() != Some(node_id.as_str())
                {
                    self.active_code_node_id = Some(node_id.clone());
                    self.generations.code_reload_gen += 1;
                    self.recompute_syntax_problems(&mut events);
                    events.push(WorkspaceEvent::CodeNodeActivated { node_id });
                }
            }
            WorkspaceCommand::Undo => {
                let Some(prev) = self.undo_stack.pop() else {
                    return events;
                };
                self.redo_stack.push(self.snapshot());
                self.restore_snapshot(prev, &mut events);
            }
            WorkspaceCommand::Redo => {
                let Some(next) = self.redo_stack.pop() else {
                    return events;
                };
                self.undo_stack.push(self.snapshot());
                self.restore_snapshot(next, &mut events);
            }
            WorkspaceCommand::RequestSave => {
                // Always reconcile pending parse-valid script inputs before producing the save
                // payload so Save can never persist stale ports/input nodes.
                if self.pending_script_sync {
                    self.flush_script_sync_inner(&mut events);
                }
                self.save_in_flight = true;
                self.save_error = None;
                let payload = self.build_save_payload();
                events.push(WorkspaceEvent::SaveRequested(payload));
            }
            WorkspaceCommand::MarkSaved { content, revision } => {
                self.save_in_flight = false;
                self.save_error = None;
                self.saved_content = content;
                if let Some(rev) = revision {
                    self.revision = rev;
                }
                self.generations.save_gen += 1;
                self.recompute_dirty(&mut events);
                events.push(WorkspaceEvent::SaveSucceeded { revision });
            }
            WorkspaceCommand::MarkSaveFailed(err) => {
                self.save_in_flight = false;
                self.save_error = Some(err.clone());
                self.generations.problems_gen += 1;
                events.push(WorkspaceEvent::ProblemsChanged);
                events.push(WorkspaceEvent::SaveFailed(err));
            }
            WorkspaceCommand::RequestRun => {
                if self.pending_script_sync {
                    self.flush_script_sync_inner(&mut events);
                }
                let missing = self.missing_required_inputs();
                if !missing.is_empty() {
                    self.run_status = RunStatus::Idle;
                    self.run_error_node_id = None;
                    self.generations.run_gen += 1;
                    self.generations.problems_gen += 1;
                    events.push(WorkspaceEvent::ProblemsChanged);
                    events.push(WorkspaceEvent::RunWaitingForInputs(missing));
                    return events;
                }
                self.run_status = RunStatus::Running;
                self.run_error_node_id = None;
                self.generations.run_gen += 1;
                self.generations.problems_gen += 1;
                events.push(WorkspaceEvent::ProblemsChanged);
                let req = self.build_run_request();
                events.push(WorkspaceEvent::RunRequested(req));
            }
            WorkspaceCommand::ApplyRunOutcome(outcome) => {
                self.apply_run_status_inner(
                    outcome.status,
                    outcome.error_node_id,
                    outcome.preview_summary,
                    &mut events,
                );
            }
            WorkspaceCommand::ApplyRunStatus {
                status,
                error_node_id,
            } => {
                self.apply_run_status_inner(status, error_node_id, None, &mut events);
            }
            WorkspaceCommand::JumpToProblem {
                node_id,
                line_1,
                col_1,
            } => {
                if let Some(nid) = node_id.as_deref()
                    && self
                        .document
                        .find_node(nid)
                        .is_some_and(|n| n.node_type == "code")
                    && self.active_code_node_id.as_deref() != Some(nid)
                {
                    self.active_code_node_id = Some(nid.to_string());
                    self.generations.code_reload_gen += 1;
                    self.recompute_syntax_problems(&mut events);
                    events.push(WorkspaceEvent::CodeNodeActivated {
                        node_id: nid.to_string(),
                    });
                }
                self.jump_seq += 1;
                let target = JumpTarget {
                    seq: self.jump_seq,
                    node_id,
                    line_1: line_1.max(1),
                    col_1: col_1.max(1),
                };
                self.jump_target = Some(target.clone());
                events.push(WorkspaceEvent::JumpRequested(target));
            }
        }
        events
    }

    // ========================================================================
    // Read Accessors
    // ========================================================================

    pub fn document(&self) -> &FlowDocument {
        &self.document
    }

    pub fn generations(&self) -> WorkspaceGenerations {
        self.generations
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn is_save_in_flight(&self) -> bool {
        self.save_in_flight
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn has_pending_script_sync(&self) -> bool {
        self.pending_script_sync
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn is_preview_stale(&self) -> bool {
        self.preview_stale
    }

    pub fn last_good_preview(&self) -> Option<&BuildSummary> {
        self.last_good_preview.as_ref()
    }

    pub fn jump_target(&self) -> Option<&JumpTarget> {
        self.jump_target.as_ref()
    }

    pub fn active_code_source(&self) -> Option<&str> {
        self.active_code_node_id
            .as_deref()
            .and_then(|nid| self.document.find_node(nid))
            .and_then(|n| n.code())
    }

    /// Build a [`ScriptDocument`] for the active code node (for `FlowCodeEditorView`).
    pub fn active_script_document(&self) -> ScriptDocument {
        let code_node = self
            .active_code_node_id
            .as_deref()
            .and_then(|nid| self.document.find_node(nid));
        match code_node {
            Some(node) => {
                let subtitle = if self.format == DocumentFormat::FlowJson {
                    Some(format!("{} • {}", self.title, node.id))
                } else {
                    Some(self.file_id.clone())
                };
                ScriptDocument {
                    id: format!("{}::{}", self.file_id, node.id),
                    title: if self.format == DocumentFormat::FlowJson {
                        node.label().to_string()
                    } else {
                        self.title.clone()
                    },
                    source: node.code().unwrap_or("").to_string(),
                    subtitle,
                }
            }
            None => ScriptDocument {
                id: self.file_id.clone(),
                title: self.title.clone(),
                source: String::new(),
                subtitle: Some("No code node in flow".into()),
            },
        }
    }

    /// Ordered summaries of all declared inputs in the current document.
    pub fn input_summaries(&self) -> Vec<WorkspaceInputSummary> {
        let mut out = Vec::new();
        for node in &self.document.nodes {
            if !node.is_field_node() {
                continue;
            }
            let Some(field) = node.field() else {
                continue;
            };
            let value = node
                .data
                .get("value")
                .cloned()
                .unwrap_or_else(|| field.field_type.default_value().unwrap_or(Value::Null));
            let file = node
                .data
                .get("file")
                .and_then(Value::as_str)
                .map(str::to_owned);
            out.push(WorkspaceInputSummary {
                node_id: node.id.clone(),
                node_type: node.node_type.clone(),
                name: field.name.clone(),
                label: field
                    .label
                    .clone()
                    .unwrap_or_else(|| node.label().to_string()),
                field_type: field.field_type,
                value,
                file,
            });
        }
        out
    }

    /// Visible required inputs that currently have no value/file attached.
    ///
    /// Both the website and in-game hosts use this rule so an unset required input (such as a
    /// freshly declared `input.schematic("value")`) enters a quiet waiting state instead of
    /// firing an auto-run that fails with red validation errors.
    pub fn missing_required_inputs(&self) -> Vec<MissingRequiredInput> {
        let iface = self.document.normalized_interface();
        let eff_vals = self.document.effective_input_values();
        let mut ordered_ids: Vec<String> = Vec::new();
        for item in &iface.inputs {
            match item {
                InterfaceItem::Field(r) => ordered_ids.push(r.field.clone()),
                InterfaceItem::Section { section } => {
                    for r in &section.items {
                        ordered_ids.push(r.field.clone());
                    }
                }
            }
        }
        // Fallback for any field node not referenced in interface.
        for node in &self.document.nodes {
            if node.is_field_node() && !ordered_ids.iter().any(|id| id == &node.id) {
                ordered_ids.push(node.id.clone());
            }
        }

        let mut missing = Vec::new();
        for node_id in ordered_ids {
            let Some(node) = self.document.find_node(&node_id) else {
                continue;
            };
            if !node.is_field_node() {
                continue;
            }
            let Some(field) = node.field() else {
                continue;
            };
            if !is_field_visible(&field, &eff_vals) {
                continue;
            }
            let is_required = field.required.unwrap_or(false)
                || matches!(field.field_type, FlowType::String { required: Some(true), .. });
            if !is_required {
                continue;
            }
            if is_input_node_unset(node, &field.field_type) {
                let prompt = missing_required_prompt(&field.name, &field.field_type);
                missing.push(MissingRequiredInput {
                    node_id: node.id.clone(),
                    name: field.name.clone(),
                    label: field
                        .label
                        .clone()
                        .unwrap_or_else(|| node.label()),
                    field_type: field.field_type,
                    prompt,
                });
            }
        }
        missing
    }

    /// Quiet, user-facing waiting prompt when required inputs are unset (e.g.
    /// `"Choose a schematic for value"`), or `None` when the workspace is ready to run.
    pub fn waiting_prompt(&self) -> Option<String> {
        let missing = self.missing_required_inputs();
        match missing.len() {
            0 => None,
            1 => Some(missing[0].prompt.clone()),
            n => Some(format!("{} (+{} more)", missing[0].prompt, n - 1)),
        }
    }

    /// All active problems (runtime error + save error + syntax errors).
    pub fn all_problems(&self) -> Vec<WorkspaceProblem> {
        let mut out = Vec::new();
        if let Some(p) = problem_from_run_status(
            &self.run_status,
            &self.document,
            self.run_error_node_id
                .as_deref()
                .or(self.active_code_node_id.as_deref()),
        ) {
            out.push(p);
        }
        if let Some(err) = &self.save_error {
            out.push(WorkspaceProblem {
                id: "save:error".into(),
                severity: WorkspaceProblemSeverity::Error,
                source: WorkspaceProblemSource::Save,
                node_id: None,
                node_label: None,
                line_1: None,
                col_1: None,
                message: format!("Save failed: {err}"),
                hint: None,
            });
        }
        out.extend(self.syntax_problems.iter().cloned());
        out
    }

    pub fn syntax_problems(&self) -> &[WorkspaceProblem] {
        &self.syntax_problems
    }

    /// Serialize the current document in its native format (`.flow.json` or `.ts`).
    pub fn serialize_content(&self) -> String {
        match self.format {
            DocumentFormat::FlowJson => self.serialize_flow_json(),
            DocumentFormat::TypeScript => self.active_code_source().unwrap_or("").to_string(),
        }
    }

    /// Always serialize the canonical v3 `.flow.json` representation.
    pub fn serialize_flow_json(&self) -> String {
        self.document
            .to_json_pretty()
            .unwrap_or_else(|_| "{}".into())
    }

    pub fn build_save_payload(&self) -> SavePayload {
        let flow_json = self.serialize_flow_json();
        let content = match self.format {
            DocumentFormat::FlowJson => flow_json.clone(),
            DocumentFormat::TypeScript => self.active_code_source().unwrap_or("").to_string(),
        };
        SavePayload {
            doc_id: self.file_id.clone(),
            title: self.title.clone(),
            format: self.format,
            content,
            flow_json,
        }
    }

    pub fn build_run_request(&self) -> RunRequest {
        let mut input_values = BTreeMap::new();
        for inp in self.input_summaries() {
            if let Some(file) = inp.file {
                input_values.insert(inp.node_id, Value::String(file));
            } else {
                input_values.insert(inp.node_id, inp.value);
            }
        }
        RunRequest {
            doc_id: self.file_id.clone(),
            document: self.document.clone(),
            active_code_node_id: self.active_code_node_id.clone(),
            input_values,
        }
    }

    // ========================================================================
    // Internal Helpers
    // ========================================================================

    #[allow(clippy::too_many_arguments)]
    fn install_loaded_document(
        &mut self,
        id: String,
        title: String,
        format: DocumentFormat,
        revision: i64,
        document: FlowDocument,
        requested_active_code: Option<String>,
        events: &mut Vec<WorkspaceEvent>,
    ) {
        let active_code_node_id = requested_active_code
            .filter(|nid| document.find_node(nid).is_some_and(|n| n.node_type == "code"))
            .or_else(|| first_code_node_id(&document));

        self.file_id = id;
        self.title = title;
        self.format = format;
        self.revision = revision;
        self.document = document;
        self.active_code_node_id = active_code_node_id;
        self.selected_node_ids.clear();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.save_in_flight = false;
        self.save_error = None;
        self.pending_script_sync = false;
        self.run_status = RunStatus::Idle;
        self.run_error_node_id = None;
        self.preview_stale = false;
        self.last_good_preview = None;
        self.saved_content = self.serialize_content();
        let was_dirty = self.dirty;
        self.dirty = false;

        self.generations.load_gen += 1;
        self.generations.graph_gen += 1;
        self.generations.inputs_gen += 1;
        self.generations.code_reload_gen += 1;
        self.generations.save_gen += 1;
        if was_dirty {
            self.generations.dirty_gen += 1;
            events.push(WorkspaceEvent::DirtyChanged(false));
        }
        self.recompute_syntax_problems(events);
        events.push(WorkspaceEvent::DocumentLoaded);
    }

    fn flush_script_sync_inner(&mut self, events: &mut Vec<WorkspaceEvent>) {
        self.pending_script_sync = false;
        let Some(nid) = self.active_code_node_id.clone() else {
            return;
        };
        match sync_script_inputs_if_valid(&mut self.document, &nid) {
            ScriptInputsSyncStatus::Synced(res) => {
                if res.changed {
                    self.generations.graph_gen += 1;
                    self.generations.inputs_gen += 1;
                    events.push(WorkspaceEvent::InputsChanged(res));
                }
            }
            ScriptInputsSyncStatus::ParseError { .. } | ScriptInputsSyncStatus::Skipped => {
                // Last good inputs are preserved untouched; syntax_problems already reports errors.
            }
        }
    }

    fn recompute_syntax_problems(&mut self, events: &mut Vec<WorkspaceEvent>) {
        let Some(nid) = self.active_code_node_id.as_deref() else {
            if !self.syntax_problems.is_empty() {
                self.syntax_problems.clear();
                self.generations.problems_gen += 1;
                events.push(WorkspaceEvent::ProblemsChanged);
            }
            return;
        };
        let Some(node) = self.document.find_node(nid) else {
            return;
        };
        let src = node.code().unwrap_or("");
        let diags = parse_script_diagnostics(src);
        let lbl = node.label();
        let next = problems_from_syntax(&diags, Some(nid), Some(lbl.as_str()));
        if next != self.syntax_problems {
            self.syntax_problems = next;
            self.generations.problems_gen += 1;
            events.push(WorkspaceEvent::ProblemsChanged);
        }
    }

    fn apply_run_status_inner(
        &mut self,
        status: RunStatus,
        error_node_id: Option<String>,
        preview_summary: Option<BuildSummary>,
        events: &mut Vec<WorkspaceEvent>,
    ) {
        self.run_status = status.clone();
        self.run_error_node_id = error_node_id;
        self.generations.run_gen += 1;
        self.generations.problems_gen += 1;
        events.push(WorkspaceEvent::ProblemsChanged);

        match &status {
            RunStatus::Succeeded { .. } => {
                if let Some(summary) = preview_summary {
                    self.last_good_preview = Some(summary);
                }
                self.preview_stale = false;
                events.push(WorkspaceEvent::PreviewUpdated(PreviewUpdate {
                    stale: false,
                    reason: None,
                    summary: self.last_good_preview.clone(),
                }));
            }
            RunStatus::Failed { message, .. } => {
                if self.last_good_preview.is_some() {
                    self.preview_stale = true;
                    events.push(WorkspaceEvent::PreviewUpdated(PreviewUpdate {
                        stale: true,
                        reason: Some(message.clone()),
                        summary: self.last_good_preview.clone(),
                    }));
                }
            }
            RunStatus::Idle | RunStatus::Running => {}
        }

        events.push(WorkspaceEvent::RunFinished(status));
    }

    fn mark_preview_stale_if_present(&mut self, reason: &str, events: &mut Vec<WorkspaceEvent>) {
        if self.last_good_preview.is_some() && !self.preview_stale {
            self.preview_stale = true;
            events.push(WorkspaceEvent::PreviewUpdated(PreviewUpdate {
                stale: true,
                reason: Some(reason.to_string()),
                summary: self.last_good_preview.clone(),
            }));
        }
    }

    fn recompute_dirty(&mut self, events: &mut Vec<WorkspaceEvent>) {
        let now_dirty = self.serialize_content() != self.saved_content;
        if now_dirty != self.dirty {
            self.dirty = now_dirty;
            self.generations.dirty_gen += 1;
            events.push(WorkspaceEvent::DirtyChanged(now_dirty));
        }
    }

    fn snapshot(&self) -> UndoSnapshot {
        UndoSnapshot {
            document: self.document.clone(),
            active_code_node_id: self.active_code_node_id.clone(),
            selected_node_ids: self.selected_node_ids.clone(),
        }
    }

    fn push_undo_snapshot(&mut self) {
        self.undo_stack.push(self.snapshot());
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn restore_snapshot(&mut self, snap: UndoSnapshot, events: &mut Vec<WorkspaceEvent>) {
        self.document = snap.document;
        self.active_code_node_id = snap.active_code_node_id;
        self.selected_node_ids = snap.selected_node_ids;
        self.pending_script_sync = false;
        self.generations.graph_gen += 1;
        self.generations.inputs_gen += 1;
        self.generations.code_reload_gen += 1;
        self.recompute_syntax_problems(events);
        self.recompute_dirty(events);
        events.push(WorkspaceEvent::DocumentChanged);
    }
}

fn is_input_node_unset(node: &FlowNode, field_type: &FlowType) -> bool {
    let is_file_kind = node.node_type == "file_input"
        || matches!(
            field_type,
            FlowType::Schematic { .. } | FlowType::Image { .. } | FlowType::File { .. }
        );
    if is_file_kind {
        let has_file_path = node
            .input_file_path()
            .is_some_and(|p| !p.trim().is_empty());
        if has_file_path {
            return false;
        }
        let has_value = match node.effective_value() {
            Some(Value::String(s)) => !s.trim().is_empty(),
            Some(Value::Object(map)) => !map.is_empty(),
            Some(Value::Array(arr)) => !arr.is_empty(),
            Some(Value::Null) | None => false,
            Some(_) => true,
        };
        return !has_value;
    }

    match node.effective_value() {
        None | Some(Value::Null) => true,
        Some(Value::String(s))
            if matches!(
                field_type,
                FlowType::String { .. }
                    | FlowType::Username { .. }
                    | FlowType::Block { .. }
                    | FlowType::Enum { .. }
            ) =>
        {
            s.trim().is_empty()
        }
        Some(_) => false,
    }
}

fn missing_required_prompt(name: &str, field_type: &FlowType) -> String {
    match field_type {
        FlowType::Schematic { .. } => format!("Choose a schematic for {name}"),
        FlowType::Image { .. } => format!("Choose an image for {name}"),
        FlowType::File { .. } => format!("Choose a file for {name}"),
        FlowType::Block { .. } => format!("Choose a block for {name}"),
        FlowType::Palette { .. } => format!("Choose a palette for {name}"),
        FlowType::Enum { .. } => format!("Choose an option for {name}"),
        FlowType::String { .. } | FlowType::Username { .. } => format!("Enter a value for {name}"),
        _ => format!("Set a value for {name}"),
    }
}

/// First code node ID in a [`FlowDocument`], if any.
pub fn first_code_node_id(doc: &FlowDocument) -> Option<String> {
    doc.nodes
        .iter()
        .find(|n| n.node_type == "code")
        .map(|n| n.id.clone())
}

/// Build a canonical single-script [`FlowDocument`] for a standalone `.ts` file, immediately
/// syncing any valid `input.<kind>(...)` declarations into input nodes and contract ports.
pub fn synthetic_ts_document(title: &str, source: &str) -> FlowDocument {
    let mut doc = FlowDocument {
        id: title.to_lowercase().replace(' ', "-"),
        name: title.to_string(),
        version: None,
        format: FLOW_FORMAT,
        metadata: None,
        nodes: vec![
            FlowNode {
                id: "main".into(),
                node_type: "code".into(),
                position: FlowPosition { x: 260.0, y: 120.0 },
                data: json!({
                    "label": title,
                    "code": source,
                    "contract": {
                        "inputs": {},
                        "outputs": { "schematic": { "type": "schematic" } }
                    }
                }),
                extra: Default::default(),
            },
            FlowNode {
                id: "out".into(),
                node_type: "output".into(),
                position: FlowPosition { x: 640.0, y: 140.0 },
                data: json!({
                    "label": "Schematic",
                    "portName": "schematic",
                    "portType": "schematic",
                }),
                extra: Default::default(),
            },
        ],
        edges: vec![FlowEdge {
            id: "e-main-out".into(),
            source: "main".into(),
            source_handle: Some("schematic".into()),
            target: "out".into(),
            target_handle: Some("schematic".into()),
            extra: Default::default(),
        }],
        interface: None,
        extra: Default::default(),
    };
    let _ = sync_script_inputs_if_valid(&mut doc, "main");
    doc
}
