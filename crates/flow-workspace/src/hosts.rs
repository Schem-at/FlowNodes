//! Host traits and in-memory fakes for headless workspace sessions and tests.
//!
//! Each real host (website `flow-studio` or in-game `openschematic-connector`) implements only
//! the genuinely host-specific edges:
//! - [`WorkspaceStore`]: loading/saving documents and picking local/site files.
//! - [`WorkspaceRunner`]: running a flow (site API vs local `flow-runner` / `flow-engine`).
//! - [`WorkspacePreview`]: receiving preview state updates (mesher vs Minecraft renderer).

use flow_editor_core::flow_doc::FlowDocument;
use flow_editor_core::preview::BuildSummary;
use flow_editor_core::run_types::RunStatus;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};

/// On-disk / wire representation of an open document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentFormat {
    /// Canonical v3 `.flow.json` document (website + in-game `.flow.json`).
    #[default]
    FlowJson,
    /// Standalone single-file TypeScript script (in-game `.ts` files).
    TypeScript,
}

/// A document loaded from a [`WorkspaceStore`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredDocument {
    pub id: String,
    pub title: String,
    pub format: DocumentFormat,
    pub revision: i64,
    pub content: String,
    pub active_code_node_id: Option<String>,
}

/// Serialized save request produced by [`crate::FlowWorkspace`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavePayload {
    pub doc_id: String,
    pub title: String,
    pub format: DocumentFormat,
    /// Canonical `.flow.json` text (when `format == FlowJson`) or TypeScript source (`TypeScript`).
    pub content: String,
    /// Always-canonical `.flow.json` representation of the synced workspace document, even when
    /// saving a standalone `.ts` file, so hosts and tests can inspect synced inputs/ports directly.
    pub flow_json: String,
}

/// Result of submitting a save to a [`WorkspaceStore`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SaveAck {
    /// Host completed the save synchronously and optionally advanced the revision.
    Saved { revision: Option<i64> },
    /// Host queued an asynchronous save (e.g. website HTTP `POST/PUT` or Kotlin FFI disk write)
    /// and will later dispatch `MarkSaved` or `MarkSaveFailed`.
    Pending,
}

/// What kind of file a file-input control is asking the host to pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilePickKind {
    Schematic,
    Image,
    Any,
}

/// File chosen by a host file picker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickedFile {
    /// Display filename or host path stored on the `file_input` node.
    pub path: String,
}

/// Host storage boundary (website HTTP API, desktop disk, or connector Kotlin FFI).
pub trait WorkspaceStore {
    fn load(&mut self, doc_id: &str) -> Result<StoredDocument, String>;
    fn save(&mut self, payload: &SavePayload) -> Result<SaveAck, String>;
    fn pick_file(&mut self, _kind: FilePickKind) -> Result<Option<PickedFile>, String> {
        Ok(None)
    }
}

/// Snapshot handed to a [`WorkspaceRunner`] when the user triggers a run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunRequest {
    pub doc_id: String,
    pub document: FlowDocument,
    pub active_code_node_id: Option<String>,
    /// Current effective input values keyed by input node ID.
    pub input_values: BTreeMap<String, Value>,
}

/// Result of a completed flow execution fed back into [`crate::FlowWorkspace`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOutcome {
    pub status: RunStatus,
    pub error_node_id: Option<String>,
    pub preview_summary: Option<BuildSummary>,
}

/// Immediate return value from [`WorkspaceRunner::start_run`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunSubmission {
    Completed(RunOutcome),
    Pending { run_id: u64 },
}

/// Host execution boundary (site server runner, local `flow-engine`, or game `flow-runner`).
pub trait WorkspaceRunner {
    fn start_run(&mut self, req: &RunRequest) -> Result<RunSubmission, String>;
    fn cancel_run(&mut self, _run_id: u64) {}
}

/// Headless preview state transition emitted by [`crate::FlowWorkspace`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewUpdate {
    pub stale: bool,
    pub reason: Option<String>,
    pub summary: Option<BuildSummary>,
}

/// Host preview boundary (mesher on website/desktop, Minecraft renderer in game).
pub trait WorkspacePreview {
    fn notify_preview(&mut self, update: PreviewUpdate);
}

// ============================================================================
// In-memory Fakes for Millisecond Headless Tests
// ============================================================================

/// In-memory [`WorkspaceStore`] fake supporting sync saves, async-pending saves, scripted save
/// errors, file picking, and full reload verification.
#[derive(Clone, Debug, Default)]
pub struct FakeStore {
    pub docs: BTreeMap<String, StoredDocument>,
    pub saved_payloads: Vec<SavePayload>,
    pub async_mode: bool,
    pub next_save_error: Option<String>,
    pub next_picked_files: VecDeque<Option<PickedFile>>,
}

impl FakeStore {
    pub fn with_document(mut self, doc: StoredDocument) -> Self {
        self.docs.insert(doc.id.clone(), doc);
        self
    }

    pub fn insert(&mut self, doc: StoredDocument) {
        self.docs.insert(doc.id.clone(), doc);
    }

    pub fn last_saved(&self) -> Option<&SavePayload> {
        self.saved_payloads.last()
    }

    pub fn last_saved_flow_document(&self) -> Option<FlowDocument> {
        self.last_saved()
            .and_then(|p| FlowDocument::from_json_str(&p.flow_json).ok())
    }
}

impl WorkspaceStore for FakeStore {
    fn load(&mut self, doc_id: &str) -> Result<StoredDocument, String> {
        self.docs
            .get(doc_id)
            .cloned()
            .ok_or_else(|| format!("document '{doc_id}' not found in FakeStore"))
    }

    fn save(&mut self, payload: &SavePayload) -> Result<SaveAck, String> {
        if let Some(err) = self.next_save_error.take() {
            return Err(err);
        }
        self.saved_payloads.push(payload.clone());
        if self.async_mode {
            return Ok(SaveAck::Pending);
        }
        let next_rev = self
            .docs
            .get(&payload.doc_id)
            .map(|d| d.revision + 1)
            .unwrap_or(1);
        self.docs.insert(
            payload.doc_id.clone(),
            StoredDocument {
                id: payload.doc_id.clone(),
                title: payload.title.clone(),
                format: payload.format,
                revision: next_rev,
                content: payload.content.clone(),
                active_code_node_id: None,
            },
        );
        Ok(SaveAck::Saved {
            revision: Some(next_rev),
        })
    }

    fn pick_file(&mut self, _kind: FilePickKind) -> Result<Option<PickedFile>, String> {
        Ok(self.next_picked_files.pop_front().flatten())
    }
}

/// In-memory [`WorkspaceRunner`] fake recording every run request and replaying scripted outcomes.
#[derive(Clone, Debug, Default)]
pub struct FakeRunner {
    pub requests: Vec<RunRequest>,
    pub scripted_outcomes: VecDeque<RunOutcome>,
    pub async_mode: bool,
    next_run_id: u64,
    pub cancelled_runs: Vec<u64>,
}

impl FakeRunner {
    pub fn queue_outcome(&mut self, outcome: RunOutcome) {
        self.scripted_outcomes.push_back(outcome);
    }
}

impl WorkspaceRunner for FakeRunner {
    fn start_run(&mut self, req: &RunRequest) -> Result<RunSubmission, String> {
        self.requests.push(req.clone());
        if self.async_mode {
            self.next_run_id += 1;
            return Ok(RunSubmission::Pending {
                run_id: self.next_run_id,
            });
        }
        let outcome = self.scripted_outcomes.pop_front().unwrap_or(RunOutcome {
            status: RunStatus::Succeeded {
                summary: format!("Ran {} nodes in 5.0ms", req.document.nodes.len()),
            },
            error_node_id: None,
            preview_summary: Some(BuildSummary {
                dims: [7, 15, 7],
                min_y: 0,
                voxel_count: 195,
                unique_blocks: 5,
                palette_top: Vec::new(),
            }),
        });
        Ok(RunSubmission::Completed(outcome))
    }

    fn cancel_run(&mut self, run_id: u64) {
        self.cancelled_runs.push(run_id);
    }
}

/// In-memory [`WorkspacePreview`] fake recording all preview state transitions.
#[derive(Clone, Debug, Default)]
pub struct FakePreview {
    pub updates: Vec<PreviewUpdate>,
}

impl FakePreview {
    pub fn latest(&self) -> Option<&PreviewUpdate> {
        self.updates.last()
    }
}

impl WorkspacePreview for FakePreview {
    fn notify_preview(&mut self, update: PreviewUpdate) {
        self.updates.push(update);
    }
}
