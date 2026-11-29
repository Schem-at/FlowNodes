use anyhow::Context;
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::flow_doc::FlowDocument;

const DEFAULT_FLOW_CLI: &str =
    "/Users/harrison/Documents/code/schemati/flow/packages/runtime/dist/flow-cli.mjs";
const DEFAULT_NUCLEATION_BUNDLE: &str =
    "/Users/harrison/Documents/code/schemati/flow/packages/runtime/dist/nucleation/index.bundle.mjs";

#[derive(Clone, Debug, Default, Deserialize)]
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

#[derive(Clone, Debug, Deserialize)]
pub struct RunLogEntry {
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct FlowRunResult {
    pub success: bool,
    pub runner_label: String,
    pub stats: Option<RunStats>,
    pub outputs_pretty: String,
    pub logs: Vec<String>,
    pub error: Option<String>,
}

#[derive(Deserialize)]
struct CliJsonPayload {
    #[serde(default)]
    outputs: Value,
    #[serde(default)]
    stats: Option<RunStats>,
    #[serde(default)]
    logs: Vec<RunLogEntry>,
}

fn find_flow_cli() -> Option<(PathBuf, Option<PathBuf>)> {
    if let Ok(custom) = std::env::var("FLOW_CLI_PATH") {
        let p = PathBuf::from(custom);
        if p.exists() {
            let nuc = p.parent().map(|d| d.join("nucleation/index.bundle.mjs")).filter(|n| n.exists());
            return Some((p, nuc));
        }
    }
    let default_cli = PathBuf::from(DEFAULT_FLOW_CLI);
    if default_cli.exists() {
        let nuc = PathBuf::from(DEFAULT_NUCLEATION_BUNDLE);
        return Some((default_cli, nuc.exists().then_some(nuc)));
    }
    None
}

fn value_to_cli_arg(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Run a `FlowDocument` synchronously via `@flow/runtime` (`flow-cli.mjs`) or `nucleation flow`.
/// Intended to be invoked on a background thread so the GPUI UI stays smooth.
pub fn run_flow_sync(flow: &FlowDocument) -> FlowRunResult {
    let temp_path = std::env::temp_dir().join(format!(
        "flow-studio-{}.json",
        if flow.id.is_empty() { "graph" } else { &flow.id }
    ));

    let json = match flow.to_json_pretty() {
        Ok(s) => s,
        Err(e) => {
            return FlowRunResult {
                success: false,
                runner_label: "serialize".to_owned(),
                error: Some(format!("Failed to serialize flow: {e}")),
                ..Default::default()
            };
        }
    };
    if let Err(e) = std::fs::write(&temp_path, &json) {
        return FlowRunResult {
            success: false,
            runner_label: "io".to_owned(),
            error: Some(format!("Failed to write temp flow {}: {e}", temp_path.display())),
            ..Default::default()
        };
    }

    // Collect canvas input overrides as `-i name=value`
    let mut input_args: Vec<String> = Vec::new();
    for node in &flow.nodes {
        if node.is_field_node()
            && let Some(field) = node.field()
            && let Some(val) = node.effective_value()
        {
            input_args.push("-i".to_owned());
            input_args.push(format!("{}={}", field.name, value_to_cli_arg(&val)));
        }
    }

    run_flow_file_sync(&temp_path, &input_args)
}

pub fn run_flow_file_sync(path: &Path, extra_args: &[String]) -> FlowRunResult {
    if let Some((cli_path, nuc_path)) = find_flow_cli() {
        let mut cmd = Command::new("node");
        cmd.arg(&cli_path).arg(path).arg("--json");
        if let Some(nuc) = nuc_path {
            cmd.arg("--nucleation").arg(nuc);
        }
        for arg in extra_args {
            cmd.arg(arg);
        }
        execute_command(cmd, "@flow/runtime (flow-cli.mjs)")
    } else {
        let mut cmd = Command::new("nucleation");
        cmd.arg("flow").arg(path).arg("--json");
        for arg in extra_args {
            cmd.arg(arg);
        }
        execute_command(cmd, "nucleation flow")
    }
}

fn execute_command(mut cmd: Command, label: &str) -> FlowRunResult {
    let output = match cmd.output().with_context(|| format!("failed to spawn {label}")) {
        Ok(o) => o,
        Err(e) => {
            return FlowRunResult {
                success: false,
                runner_label: label.to_owned(),
                error: Some(e.to_string()),
                ..Default::default()
            };
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();

    let mut logs: Vec<String> = stderr
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.to_owned())
        .collect();

    if let Ok(payload) = serde_json::from_str::<CliJsonPayload>(&stdout) {
        for entry in payload.logs {
            logs.push(format!("[{}] {}", entry.level, entry.message));
        }
        let outputs_pretty =
            serde_json::to_string_pretty(&payload.outputs).unwrap_or_else(|_| stdout.clone());
        return FlowRunResult {
            success: output.status.success(),
            runner_label: label.to_owned(),
            stats: payload.stats,
            outputs_pretty,
            logs,
            error: if output.status.success() {
                None
            } else {
                Some(if stderr.is_empty() {
                    format!("Runner exited with {}", output.status)
                } else {
                    stderr
                })
            },
        };
    }

    // Non-JSON response (often an error message from flow-cli.mjs)
    let err_msg = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout.clone()
    } else {
        format!("Runner exited with {}", output.status)
    };

    FlowRunResult {
        success: false,
        runner_label: label.to_owned(),
        stats: None,
        outputs_pretty: stdout,
        logs,
        error: Some(err_msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::load_flow_bytes;

    #[test]
    fn runs_sdf_playground_via_flow_cli_with_stats_and_outputs() {
        let sdf_path = Path::new("/Users/harrison/Documents/code/schemati/flow/flows/sdf-playground.json");
        if !sdf_path.exists() || find_flow_cli().is_none() {
            return;
        }
        let bytes = std::fs::read(sdf_path).unwrap();
        let doc = load_flow_bytes(&bytes).unwrap();
        let res = run_flow_sync(&doc);
        assert!(res.success, "expected success, got error: {:?}", res.error);
        let stats = res.stats.expect("expected stats");
        assert!(stats.total_ms > 0.0);
        assert_eq!(stats.node_count, 6);
        assert!(res.outputs_pretty.contains("schematic"));
    }
}
