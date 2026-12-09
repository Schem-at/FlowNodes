//! Host-agnostic document and capability data types for embeddable editor views.

use serde::{Deserialize, Serialize};

/// A single editable script document handed to `FlowCodeEditorView` (e.g. a local script file
/// in game, or a single code node inside a flow).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptDocument {
    /// Stable host identifier (file path, script slug, or node ID).
    pub id: String,
    /// Display title shown in the editor header (e.g. `"pillar.ts"` or `"Build pillar"`).
    pub title: String,
    /// Full TypeScript / Psychoscript source text.
    pub source: String,
    /// Optional subtle subtitle (e.g. relative file path or node kind).
    pub subtitle: Option<String>,
}

/// Capabilities advertised by the host embedding the editor (website vs desktop vs game).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCapabilities {
    /// Host supports saving the document (`Cmd/Ctrl+S` + Save button).
    pub can_save: bool,
    /// Host supports running the script (`Cmd/Ctrl+Enter` + Run button).
    pub can_run: bool,
    /// Host supports opening external documentation URLs.
    pub can_open_url: bool,
    /// Label for the primary Run action (e.g. `"Run"` or `"Run in World"`).
    pub in_world_preview: bool,
    /// When `true`, `FlowEditorHost::save_script` only queues an asynchronous save (e.g. across
    /// FFI to Kotlin/disk). The editor shows `"Saving…"` and keeps the dirty indicator until the
    /// host confirms completion via `mark_saved` / `mark_saved_source` or reports failure via
    /// `mark_save_failed`.
    #[serde(default)]
    pub async_save: bool,
}

impl Default for HostCapabilities {
    fn default() -> Self {
        Self {
            can_save: true,
            can_run: true,
            can_open_url: false,
            in_world_preview: false,
            async_save: false,
        }
    }
}
