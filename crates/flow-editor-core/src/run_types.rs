//! Execution trace, timing, and diagnostic data types shared between hosts and editor views.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunStats {
    #[serde(default, rename = "compileMs")]
    pub compile_ms: f64,
    #[serde(default, rename = "runMs")]
    pub run_ms: f64,
    #[serde(default, rename = "totalMs")]
    pub total_ms: f64,
    #[serde(default, rename = "nodeCount")]
    pub node_count: usize,
    #[serde(default)]
    pub hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunLogEntry {
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeTraceEntry {
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub ms: f64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub cached: bool,
    #[serde(default)]
    pub error: Option<String>,
}

/// Exact 0-based line + 1-based column + message for a parse or runtime error in a script.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptLineError {
    pub line_0: usize,
    pub col_1: usize,
    pub message: String,
}

/// Lifecycle state of an active or completed host script run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunStatus {
    #[default]
    Idle,
    Running,
    Succeeded {
        summary: String,
    },
    Failed {
        message: String,
        /// Optional 1-based `(line, col)` parsed from the runtime/parse error for click-to-jump.
        location: Option<(usize, usize)>,
    },
}
