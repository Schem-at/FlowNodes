#[cfg(not(target_arch = "wasm32"))]
use anyhow::Context;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::process::Command;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicU64, Ordering};

use crate::flow_doc::FlowDocument;
use crate::viewers::{ViewerData, data::viewer_from_json};
#[cfg(not(target_arch = "wasm32"))]
use crate::viewers::decode_artifact_file;

#[cfg(not(target_arch = "wasm32"))]
const DEFAULT_FLOW_CLI: &str =
    "/Users/harrison/Documents/code/schemati/flow/packages/runtime/dist/flow-cli.mjs";
#[cfg(not(target_arch = "wasm32"))]
const DEFAULT_NUCLEATION_BUNDLE: &str =
    "/Users/harrison/Documents/code/schemati/flow/packages/runtime/dist/nucleation/index.bundle.mjs";

#[cfg(not(target_arch = "wasm32"))]
static RUN_COUNTER: AtomicU64 = AtomicU64::new(1);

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

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, Deserialize)]
pub struct WrittenArtifact {
    pub key: String,
    pub path: String,
    #[serde(default)]
    pub format: String,
    #[allow(dead_code)]
    #[serde(default, rename = "byteLength")]
    pub byte_length: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NodeTraceEntry {
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub ms: f64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub cached: bool,
    #[allow(dead_code)]
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct FlowRunResult {
    pub generation: u64,
    pub success: bool,
    pub runner_label: String,
    pub stats: Option<RunStats>,
    #[allow(dead_code)]
    pub outputs_pretty: String,
    pub logs: Vec<String>,
    pub error: Option<String>,
    /// Which scope produced this run (`Node` vs `Flow`) and which node was focused, if any.
    pub run_scope: crate::node_focus::RunScope,
    pub focused_node_id: Option<String>,
    /// Decoded typed viewers keyed by output key (`"schematic"`, `"definition"`, etc.).
    pub output_viewers: IndexMap<String, ViewerData>,
    /// Decoded viewers mapped to canvas node IDs (matching output/preview nodes & traced nodes).
    pub node_viewers: HashMap<String, ViewerData>,
    /// Per-node execution traces (`ms`, `status`, `value`).
    pub trace: HashMap<String, NodeTraceEntry>,
    /// Temp directory containing this run's exported artifacts (native only).
    #[cfg(not(target_arch = "wasm32"))]
    pub out_dir: Option<PathBuf>,
}

/// Map decoded output viewers onto matching output / preview / export canvas node IDs,
/// and populate traced JSON values for non-output nodes.
pub fn map_viewers_to_nodes(flow: &FlowDocument, res: &mut FlowRunResult) {
    if !res.success {
        return;
    }
    for node in &flow.nodes {
        if matches!(node.node_type.as_str(), "output" | "preview" | "export") {
            let label = node.label();
            let stripped = node.id.strip_prefix("out-").unwrap_or(&node.id);
            if let Some(viewer) = res
                .output_viewers
                .get(&label)
                .or_else(|| res.output_viewers.get(stripped))
                .or_else(|| res.output_viewers.get(&node.id))
            {
                res.node_viewers.insert(node.id.clone(), viewer.clone());
            }
        }
    }
    for (node_id, entry) in &res.trace {
        if !res.node_viewers.contains_key(node_id) && !entry.value.is_null() {
            res.node_viewers
                .insert(node_id.clone(), viewer_from_json(&entry.value));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Deserialize)]
struct CliJsonPayload {
    #[serde(default)]
    outputs: Value,
    #[serde(default)]
    written: Vec<WrittenArtifact>,
    #[serde(default)]
    stats: Option<RunStats>,
    #[serde(default)]
    logs: Vec<RunLogEntry>,
    #[serde(default)]
    trace: HashMap<String, NodeTraceEntry>,
}

#[cfg(not(target_arch = "wasm32"))]
fn find_flow_cli() -> Option<(PathBuf, Option<PathBuf>)> {
    if let Ok(custom) = std::env::var("FLOW_CLI_PATH") {
        let p = PathBuf::from(custom);
        if p.exists() {
            let nuc = p
                .parent()
                .map(|d| d.join("nucleation/index.bundle.mjs"))
                .filter(|n| n.exists());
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

#[cfg(not(target_arch = "wasm32"))]
fn value_to_cli_arg(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Execute `flow` synchronously off the UI thread with `--out-dir`, `--trace`, and `--json`,
/// then decode every produced binary/JSON artifact into ready-to-display `ViewerData` (including
/// 3D `SchematicModel` + pre-rendered thumbnail `Arc<RenderImage>`).
#[cfg(not(target_arch = "wasm32"))]
pub fn run_flow_sync(flow: &FlowDocument, generation: u64) -> FlowRunResult {
    let run_seq = RUN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stem = if flow.id.is_empty() { "graph" } else { &flow.id };
    let run_dir = std::env::temp_dir().join(format!(
        "flow-studio-run-{}-{}-{}",
        std::process::id(),
        stem,
        run_seq
    ));
    let out_dir = run_dir.join("out");
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        return FlowRunResult {
            generation,
            success: false,
            runner_label: "io".to_owned(),
            error: Some(format!("Failed to create run dir: {e}")),
            ..Default::default()
        };
    }

    let flow_path = run_dir.join(format!("{stem}.json"));
    let json = match flow.to_json_pretty() {
        Ok(s) => s,
        Err(e) => {
            return FlowRunResult {
                generation,
                success: false,
                runner_label: "serialize".to_owned(),
                error: Some(format!("Failed to serialize flow: {e}")),
                ..Default::default()
            };
        }
    };
    if let Err(e) = std::fs::write(&flow_path, &json) {
        return FlowRunResult {
            generation,
            success: false,
            runner_label: "io".to_owned(),
            error: Some(format!("Failed to write temp flow: {e}")),
            ..Default::default()
        };
    }

    // Forward typed inputs: file paths via `--input-file name=/path`, scalars/JSON via `-i name=value`.
    let mut input_args: Vec<String> = Vec::new();
    for node in &flow.nodes {
        if node.is_field_node()
            && let Some(field) = node.field()
        {
            if let Some(fp) = node.input_file_path() {
                input_args.push("--input-file".to_owned());
                input_args.push(format!("{}={}", field.name, fp));
            } else if let Some(val) = node.effective_value() {
                input_args.push("-i".to_owned());
                input_args.push(format!("{}={}", field.name, value_to_cli_arg(&val)));
            }
        }
    }

    let mut res = run_flow_file_sync(&flow_path, &out_dir, &input_args, generation);
    map_viewers_to_nodes(flow, &mut res);
    res
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run_flow_file_sync(
    path: &Path,
    out_dir: &Path,
    extra_args: &[String],
    generation: u64,
) -> FlowRunResult {
    let mut result = if let Some((cli_path, nuc_path)) = find_flow_cli() {
        let mut cmd = Command::new("node");
        cmd.arg(&cli_path)
            .arg(path)
            .arg("--out-dir")
            .arg(out_dir)
            .arg("--trace")
            .arg("--json");
        if let Some(nuc) = nuc_path {
            cmd.arg("--nucleation").arg(nuc);
        }
        for arg in extra_args {
            cmd.arg(arg);
        }
        execute_command(cmd, "@flow/runtime (flow-cli.mjs)", generation)
    } else {
        let mut cmd = Command::new("nucleation");
        cmd.arg("flow")
            .arg(path)
            .arg("--out-dir")
            .arg(out_dir)
            .arg("--trace")
            .arg("--json");
        for arg in extra_args {
            cmd.arg(arg);
        }
        execute_command(cmd, "nucleation flow", generation)
    };
    result.out_dir = Some(out_dir.to_path_buf());
    result
}

#[cfg(not(target_arch = "wasm32"))]
fn execute_command(mut cmd: Command, label: &str, generation: u64) -> FlowRunResult {
    let output = match cmd.output().with_context(|| format!("failed to spawn {label}")) {
        Ok(o) => o,
        Err(e) => {
            return FlowRunResult {
                generation,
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

        let mut output_viewers = IndexMap::new();
        for art in &payload.written {
            let p = Path::new(&art.path);
            let hint = if art.format.is_empty() {
                None
            } else {
                Some(art.format.as_str())
            };
            match decode_artifact_file(p, hint) {
                Ok(viewer) => {
                    output_viewers.insert(art.key.clone(), viewer);
                }
                Err(err) => {
                    logs.push(format!("[viewer-warn] failed to decode {}: {err}", art.path));
                }
            }
        }
        if let Some(obj) = payload.outputs.as_object() {
            for (k, v) in obj {
                if !output_viewers.contains_key(k) {
                    output_viewers.insert(k.clone(), viewer_from_json(v));
                }
            }
        }

        let outputs_pretty =
            serde_json::to_string_pretty(&payload.outputs).unwrap_or_else(|_| stdout.clone());
        return FlowRunResult {
            generation,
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
            output_viewers,
            node_viewers: HashMap::new(),
            trace: payload.trace,
            run_scope: crate::node_focus::RunScope::Flow,
            focused_node_id: None,
            out_dir: None,
        };
    }

    let err_msg = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout.clone()
    } else {
        format!("Runner exited with {}", output.status)
    };

    FlowRunResult {
        generation,
        success: false,
        runner_label: label.to_owned(),
        stats: None,
        outputs_pretty: stdout,
        logs,
        error: Some(err_msg),
        ..Default::default()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::bundle::load_flow_bytes;

    #[test]
    fn runs_sdf_playground_with_out_dir_trace_and_decodes_3d_schematic() {
        let sdf_path =
            Path::new("/Users/harrison/Documents/code/schemati/flow/flows/sdf-playground.json");
        if !sdf_path.exists() || find_flow_cli().is_none() {
            return;
        }
        let bytes = std::fs::read(sdf_path).unwrap();
        let doc = load_flow_bytes(&bytes).unwrap();
        let res = run_flow_sync(&doc, 1);
        assert!(res.success, "expected success, got error: {:?}", res.error);
        let stats = res.stats.expect("expected stats");
        assert!(stats.total_ms > 0.0);
        assert_eq!(stats.node_count, 6);
        assert!(!res.trace.is_empty(), "expected per-node trace timings");

        match res.output_viewers.get("schematic") {
            Some(ViewerData::Schematic(model)) => {
                assert!(model.voxel_count > 1000);
                assert!(model.thumbnail.is_some());
            }
            other => panic!("expected decoded Schematic viewer, got {other:?}"),
        }
    }

    #[test]
    fn runs_island_cabin_builder_and_decodes_3d_schematic() {
        let path = Path::new(
            "/Users/harrison/Documents/code/schemati/flow/flows/island-cabin-builder.json",
        );
        if !path.exists() || find_flow_cli().is_none() {
            return;
        }
        let bytes = std::fs::read(path).unwrap();
        let doc = load_flow_bytes(&bytes).unwrap();
        let res = run_flow_sync(&doc, 2);
        assert!(res.success, "expected success, got error: {:?}", res.error);
        match res.output_viewers.get("schematic") {
            Some(ViewerData::Schematic(model)) => {
                assert!(model.voxel_count > 500);
                assert!(model.unique_blocks >= 3);
                assert!(model.thumbnail.is_some());
            }
            other => panic!("expected decoded Schematic viewer, got {other:?}"),
        }
    }
}
