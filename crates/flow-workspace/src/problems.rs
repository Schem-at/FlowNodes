//! Headless diagnostics / problems model shared between website and in-game hosts.

use crate::syntax::SyntaxDiagnostic;
use flow_editor_core::flow_doc::FlowDocument;
use flow_editor_core::run_types::RunStatus;
use serde::{Deserialize, Serialize};

/// Problem severity independent of UI or LSP types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceProblemSeverity {
    Error,
    Warning,
    Info,
}

/// Origin of a problem displayed in the Problems view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceProblemSource {
    Syntax,
    Runtime,
    Save,
    Workspace,
}

/// One structured problem tracked by [`crate::FlowWorkspace`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceProblem {
    pub id: String,
    pub severity: WorkspaceProblemSeverity,
    pub source: WorkspaceProblemSource,
    pub node_id: Option<String>,
    pub node_label: Option<String>,
    pub line_1: Option<usize>,
    pub col_1: Option<usize>,
    pub message: String,
    pub hint: Option<String>,
}

/// Convert syntax diagnostics from one code node into workspace problems.
pub fn problems_from_syntax(
    diags: &[SyntaxDiagnostic],
    node_id: Option<&str>,
    node_label: Option<&str>,
) -> Vec<WorkspaceProblem> {
    diags
        .iter()
        .enumerate()
        .map(|(idx, d)| WorkspaceProblem {
            id: format!("syntax:{}:{idx}", node_id.unwrap_or("script")),
            severity: WorkspaceProblemSeverity::Error,
            source: WorkspaceProblemSource::Syntax,
            node_id: node_id.map(str::to_owned),
            node_label: node_label.map(str::to_owned),
            line_1: Some(d.line_1),
            col_1: Some(d.col_1),
            message: d.message.clone(),
            hint: d.help.clone(),
        })
        .collect()
}

/// Extract a structured runtime problem from a failed [`RunStatus`], if any.
pub fn problem_from_run_status(
    status: &RunStatus,
    doc: &FlowDocument,
    fallback_node_id: Option<&str>,
) -> Option<WorkspaceProblem> {
    let RunStatus::Failed { message, location } = status else {
        return None;
    };
    let resolved_node_id = fallback_node_id.map(str::to_owned);
    let node_label = resolved_node_id
        .as_deref()
        .and_then(|nid| doc.find_node(nid))
        .map(|n| n.label());
    Some(WorkspaceProblem {
        id: format!(
            "runtime:{}",
            resolved_node_id.as_deref().unwrap_or("flow")
        ),
        severity: WorkspaceProblemSeverity::Error,
        source: WorkspaceProblemSource::Runtime,
        node_id: resolved_node_id,
        node_label,
        line_1: location.map(|(l, _)| l),
        col_1: location.map(|(_, c)| c),
        message: message.clone(),
        hint: None,
    })
}
