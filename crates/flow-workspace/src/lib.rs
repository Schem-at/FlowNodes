//! Headless shared editor workspace for OpenSchematic FlowNodes.
//!
//! Plain Rust with **zero** GPUI, **zero** `flow-engine`/QuickJS, **zero** 3D mesher, and
//! **zero** Nucleation/image codecs (`zune-jpeg`). Both the website (`flow-studio`) and the
//! in-game editor (`openschematic-connector`) drive this workspace through thin host traits so
//! editing semantics, script-to-inputs sync, dirty state, undo/redo, diagnostics, and save
//! payloads behave identically everywhere and can be tested headlessly in milliseconds.

pub mod hosts;
pub mod problems;
pub mod session;
pub mod syntax;
pub mod workspace;

pub use flow_editor_core;

pub use hosts::{
    DocumentFormat, FakePreview, FakeRunner, FakeStore, FilePickKind, PickedFile, PreviewUpdate,
    RunOutcome, RunRequest, RunSubmission, SaveAck, SavePayload, StoredDocument, WorkspacePreview,
    WorkspaceRunner, WorkspaceStore,
};
pub use problems::{
    WorkspaceProblem, WorkspaceProblemSeverity, WorkspaceProblemSource, problem_from_run_status,
    problems_from_syntax,
};
pub use session::{
    ScenarioExpect, ScenarioStep, SessionScenario, WorkspaceSession, run_scenario,
    run_scenario_json, stored_flow_json,
};
pub use syntax::{
    ScriptInputsSyncStatus, SyntaxDiagnostic, parse_script_diagnostics, script_syntax_error_count,
    sync_script_inputs_if_valid,
};
pub use workspace::{
    FlowWorkspace, JumpTarget, MissingRequiredInput, WorkspaceCommand, WorkspaceEvent,
    WorkspaceGenerations, WorkspaceInputSummary, first_code_node_id, synthetic_ts_document,
};
