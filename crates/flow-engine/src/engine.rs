//! Format 3 DAG executor with wave-grouped Kahn topological sort, whole-run deadline,
//! cooperative cancellation, Rust-side allocation caps, per-node content-hash memoization,
//! per-node trace value previews, per-node progress events, and QuickJS-NG + native execution.

use crate::doc::{FlowDocument, FlowEdge, FlowNode};
use crate::error::{FlowError, RunGuard};
use crate::export::{
    decode_image_bytes_guarded, export_value_for_data_version, resolve_minecraft_data_version,
    validate_minecraft_data_version,
};
use crate::js::{JsRuntime, SandboxLimits};
use crate::presets::try_execute_native_preset;
use crate::providers::{DefaultHostProviders, HostProviders, LogEntry, ProgressEvent};
use crate::ts::TsCompilerCache;
use crate::validate::{validate_inputs, ValidationIssue};
use crate::value::{fnv_hash_str, fnv_mix, Fnv64, FlowValue};
use base64::Engine as _;
use indexmap::IndexMap;
use nucleation::formats::manager;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

/// Execution configuration and resource caps for `FlowEngine`.
#[derive(Clone, Debug)]
pub struct EngineOptions {
    /// Whole-run wall-clock deadline in milliseconds (default: 30,000 ms; 0 = unlimited).
    pub timeout_ms: u64,
    /// Hard QuickJS heap memory limit in bytes (default: 256 MiB).
    pub max_memory_bytes: usize,
    /// Hard QuickJS call stack size in bytes (default: 8 MiB).
    pub max_stack_bytes: usize,
    /// Maximum blocks permitted in a single `UniversalSchematic` build (default: 2,000,000).
    pub max_blocks_per_build: usize,
    /// Maximum sampling volume (the bounding box, in blocks) of one SDF voxelisation
    /// (default: 16,777,216, Nucleation's own default). Raising it also lets a voxelisation's
    /// bounding box exceed `max_blocks_per_build`; the blocks it produces are still counted.
    pub max_sdf_sample_volume: u64,
    /// Maximum cells permitted in a single `Grid2D` (`width * height`, default: `2048 * 2048`,
    /// matching `nucleation::grid::MAX_GRID_CELLS`; higher values are clamped to Nucleation's cap).
    pub max_grid_cells: usize,
    /// Maximum size of any single exported artifact in bytes (default: 16 MiB).
    pub max_artifact_bytes: usize,
    /// Maximum cumulative Rust-side host allocations per run in bytes (default: 128 MiB).
    pub max_total_host_bytes: usize,
    /// Maximum raw input/asset byte payload size (default: 16 MiB).
    pub max_asset_bytes: usize,
    /// Maximum node executions per run, including `repeat`/`map` subgraph iterations (default: 5,000).
    pub max_node_executions: usize,
    /// Maximum serialized JSON summary bytes stored per node in `NodeTrace.value` (default: 16 KiB).
    pub max_trace_value_bytes: usize,
    /// Cooperative cancellation flag checked between nodes, in `repeat`/`map`, native presets,
    /// simulation ticks, and the QuickJS interrupt handler.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Enable per-node content-hash memoization across runs (default: true).
    pub use_cache: bool,
    /// Enable native Rust fast-path for unmodified visual preset nodes (default: true).
    pub use_native_presets: bool,
    /// Validate inputs against the flow interface before running (default: true).
    pub validate_inputs: bool,
    /// Record per-node trace entries including bounded value summaries (default: true).
    pub trace: bool,
    /// Optional target Minecraft Java data version for exported schematics (e.g. `Some(4189)`
    /// for 1.21.4). When `None` (default), Nucleation's default canonical export is unchanged.
    pub target_data_version: Option<i32>,
}

impl EngineOptions {
    /// Set `target_data_version` from a Minecraft Java release string (e.g. `"1.21.4"`) or
    /// integer data version string (e.g. `"4189"`).
    pub fn with_target_mc_version(mut self, version: &str) -> Result<Self, FlowError> {
        self.target_data_version =
            Some(resolve_minecraft_data_version(version).map_err(FlowError::export)?);
        Ok(self)
    }
}

impl Default for EngineOptions {
    fn default() -> Self {
        let limits = SandboxLimits::default();
        Self {
            timeout_ms: limits.timeout_ms,
            max_memory_bytes: limits.max_memory_bytes,
            max_stack_bytes: limits.max_stack_bytes,
            max_blocks_per_build: 2_000_000,
            max_sdf_sample_volume: nucleation::sdf::MAX_SDF_SAMPLE_VOLUME,
            max_grid_cells: nucleation::grid::MAX_GRID_CELLS,
            max_artifact_bytes: 16 * 1024 * 1024,
            max_total_host_bytes: 128 * 1024 * 1024,
            max_asset_bytes: 16 * 1024 * 1024,
            max_node_executions: 5_000,
            max_trace_value_bytes: 16 * 1024,
            cancel: None,
            use_cache: true,
            use_native_presets: true,
            validate_inputs: true,
            trace: true,
            target_data_version: None,
        }
    }
}

/// Per-node execution trace telemetry (compatible with `flow-studio` live node previews).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeTrace {
    pub node_id: String,
    pub node_type: String,
    pub label: String,
    pub status: String,
    pub ms: f64,
    pub cached: bool,
    pub native_fast_path: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Summary timing & execution counters for a single flow run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunStats {
    pub total_ms: f64,
    pub compile_ms: f64,
    pub run_ms: f64,
    pub nodes_executed: usize,
    pub nodes_cached: usize,
    pub nodes_native: usize,
    pub wave_count: usize,
    pub host_bytes_used: usize,
}

/// Complete result returned by `FlowEngine::run`.
#[derive(Debug)]
pub struct ExecutionResult {
    pub outputs: IndexMap<String, FlowValue>,
    pub trace: IndexMap<String, NodeTrace>,
    pub stats: RunStats,
    pub logs: Vec<LogEntry>,
    pub progress: Vec<ProgressEvent>,
    pub validation_issues: Vec<ValidationIssue>,
}

impl ExecutionResult {
    /// Convert outputs and telemetry to a clean JSON summary (safe for CLI/HTTP/FFI).
    pub fn to_json_summary(&self) -> Value {
        let mut outs = Map::new();
        for (k, v) in &self.outputs {
            outs.insert(k.clone(), v.to_json_summary());
        }
        serde_json::json!({
            "outputs": outs,
            "stats": self.stats,
            "trace": self.trace,
            "logs": self.logs,
            "progress": self.progress,
            "validation_issues": self.validation_issues,
        })
    }
}

/// Bounded per-node memoization cache keyed by deterministic content hash.
struct MemoCache {
    entries: HashMap<u64, MemoEntry>,
    order: VecDeque<u64>,
    total_weight: usize,
    max_entries: usize,
    max_weight: usize,
}

struct MemoEntry {
    outputs: IndexMap<String, FlowValue>,
    weight: usize,
}

impl MemoCache {
    fn new(max_entries: usize, max_weight: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            total_weight: 0,
            max_entries,
            max_weight,
        }
    }

    fn get(&self, key: u64) -> Option<&IndexMap<String, FlowValue>> {
        self.entries.get(&key).map(|e| &e.outputs)
    }

    fn insert(&mut self, key: u64, outputs: IndexMap<String, FlowValue>) {
        if self.entries.contains_key(&key) {
            return;
        }
        let weight: usize = outputs.values().map(FlowValue::approx_weight).sum();
        if weight > self.max_weight {
            return;
        }
        while (self.entries.len() >= self.max_entries || self.total_weight + weight > self.max_weight)
            && !self.order.is_empty()
        {
            if let Some(oldest) = self.order.pop_front()
                && let Some(removed) = self.entries.remove(&oldest)
            {
                self.total_weight = self.total_weight.saturating_sub(removed.weight);
            }
        }
        self.total_weight += weight;
        self.order.push_back(key);
        self.entries.insert(key, MemoEntry { outputs, weight });
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_weight = 0;
    }
}

/// Reusable, thread-local Flow execution engine holding a warm QuickJS-NG runtime,
/// TypeScript compiler cache, and per-node content-hash memoization cache.
pub struct FlowEngine {
    js: JsRuntime,
    ts_cache: TsCompilerCache,
    memo: MemoCache,
    default_providers: Arc<DefaultHostProviders>,
    active_providers: Arc<dyn HostProviders>,
    options: EngineOptions,
}

impl FlowEngine {
    /// Create a new `FlowEngine` with default options and offline `DefaultHostProviders`.
    pub fn new() -> Result<Self, FlowError> {
        Self::with_options(EngineOptions::default())
    }

    /// Create a new `FlowEngine` with custom resource limits & options.
    pub fn with_options(options: EngineOptions) -> Result<Self, FlowError> {
        let default_providers = Arc::new(DefaultHostProviders::new());
        let active_providers: Arc<dyn HostProviders> = default_providers.clone();
        let limits = SandboxLimits {
            timeout_ms: options.timeout_ms,
            max_memory_bytes: options.max_memory_bytes,
            max_stack_bytes: options.max_stack_bytes,
        };
        let js = JsRuntime::new(Arc::clone(&active_providers), &limits)?;
        #[cfg(target_arch = "wasm32")]
        let memo = MemoCache::new(24, 1_500_000);
        #[cfg(not(target_arch = "wasm32"))]
        let memo = MemoCache::new(128, 4_000_000);
        Ok(Self {
            js,
            ts_cache: TsCompilerCache::new(),
            memo,
            default_providers,
            active_providers,
            options,
        })
    }

    /// Install a custom `HostProviders` implementation (e.g., HTTP skin fetcher, Schemati API, progress listener).
    pub fn set_providers(&mut self, providers: Arc<dyn HostProviders>) {
        self.active_providers = Arc::clone(&providers);
        self.js.set_providers(providers);
    }

    /// Update engine options (also updates QuickJS heap & stack limits immediately).
    pub fn set_options(&mut self, options: EngineOptions) {
        self.js
            .set_limits(options.max_memory_bytes, options.max_stack_bytes);
        self.options = options;
    }

    /// Clear the per-node memoization cache.
    pub fn clear_cache(&mut self) {
        self.memo.clear();
    }

    /// Run a Format 3 flow document against a community event JSON and optional item file
    /// using the fail-closed automation harness.
    pub fn run_event(
        &mut self,
        doc: &FlowDocument,
        event: &Value,
        item_file: Option<(&str, &[u8])>,
    ) -> crate::automation::AutomationRunReport {
        crate::automation::run_event_document(self, doc, event, item_file)
    }

    /// Run raw JS/TS automation script code against a community event JSON and optional item file.
    pub fn run_event_script(
        &mut self,
        code: &str,
        event: &Value,
        item_file: Option<(&str, &[u8])>,
    ) -> crate::automation::AutomationRunReport {
        crate::automation::run_event_script(self, code, event, item_file)
    }

    fn make_run_guard(&self) -> Arc<RunGuard> {
        Arc::new(
            RunGuard::new(
                self.options.timeout_ms,
                self.options.cancel.clone(),
                self.options.max_blocks_per_build,
                self.options.max_grid_cells,
                self.options.max_artifact_bytes,
                self.options.max_total_host_bytes,
                self.options.max_asset_bytes,
                self.options.max_node_executions,
            )
            .with_sdf_sample_volume(self.options.max_sdf_sample_volume)
            .with_target_data_version(self.options.target_data_version),
        )
    }

    fn validate_options(&self) -> Result<(), FlowError> {
        if let Some(dv) = self.options.target_data_version {
            validate_minecraft_data_version(dv).map_err(FlowError::export)?;
        }
        Ok(())
    }

    /// Execute a Format 3 `FlowDocument` with JSON inputs.
    pub fn run(
        &mut self,
        doc: &FlowDocument,
        raw_inputs: &Map<String, Value>,
    ) -> Result<ExecutionResult, FlowError> {
        let total_start = Instant::now();
        self.validate_options()?;
        let _ = self.default_providers.take_logs();
        let _ = self.default_providers.take_progress();
        let guard = self.make_run_guard();
        guard.check()?;

        let iface_fields = doc.normalized_inputs();
        let (validated_json, validation_issues) =
            if self.options.validate_inputs && !iface_fields.is_empty() {
                let v = validate_inputs(&iface_fields, raw_inputs);
                if !v.ok {
                    return Err(FlowError::validation(v.issues));
                }
                (v.values, v.issues)
            } else {
                (raw_inputs.clone(), Vec::new())
            };

        let mut external_inputs = IndexMap::with_capacity(validated_json.len());
        for (k, v) in validated_json {
            external_inputs.insert(k, FlowValue::from_json(v));
        }

        let mut trace = IndexMap::new();
        let mut stats = RunStats::default();
        let mut pointer_tokens: HashMap<usize, u64> = HashMap::new();

        let run_start = Instant::now();
        let mut outputs = self.execute_graph(
            doc,
            &external_inputs,
            &guard,
            &mut trace,
            &mut stats,
            &mut pointer_tokens,
            0,
        )?;
        if let Some(dv) = self.options.target_data_version {
            convert_outputs_for_data_version(&mut outputs, dv, &guard)?;
        }
        stats.run_ms = run_start.elapsed().as_secs_f64() * 1000.0;
        stats.total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
        stats.host_bytes_used = guard.host_bytes_used();

        Ok(ExecutionResult {
            outputs,
            trace,
            stats,
            logs: self.default_providers.take_logs(),
            progress: self.default_providers.take_progress(),
            validation_issues,
        })
    }

    /// Execute a Format 3 `FlowDocument` with typed `FlowValue` inputs.
    pub fn run_typed(
        &mut self,
        doc: &FlowDocument,
        inputs: &IndexMap<String, FlowValue>,
    ) -> Result<ExecutionResult, FlowError> {
        let total_start = Instant::now();
        self.validate_options()?;
        let _ = self.default_providers.take_logs();
        let _ = self.default_providers.take_progress();
        let guard = self.make_run_guard();
        guard.check()?;

        let mut trace = IndexMap::new();
        let mut stats = RunStats::default();
        let mut pointer_tokens: HashMap<usize, u64> = HashMap::new();

        let run_start = Instant::now();
        let mut outputs = self.execute_graph(
            doc,
            inputs,
            &guard,
            &mut trace,
            &mut stats,
            &mut pointer_tokens,
            0,
        )?;
        if let Some(dv) = self.options.target_data_version {
            convert_outputs_for_data_version(&mut outputs, dv, &guard)?;
        }
        stats.run_ms = run_start.elapsed().as_secs_f64() * 1000.0;
        stats.total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
        stats.host_bytes_used = guard.host_bytes_used();

        Ok(ExecutionResult {
            outputs,
            trace,
            stats,
            logs: self.default_providers.take_logs(),
            progress: self.default_providers.take_progress(),
            validation_issues: Vec::new(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_graph(
        &mut self,
        doc: &FlowDocument,
        external_inputs: &IndexMap<String, FlowValue>,
        guard: &Arc<RunGuard>,
        trace: &mut IndexMap<String, NodeTrace>,
        stats: &mut RunStats,
        pointer_tokens: &mut HashMap<usize, u64>,
        depth: usize,
    ) -> Result<IndexMap<String, FlowValue>, FlowError> {
        guard.check()?;
        if depth > 16 {
            return Err(FlowError::limit_exceeded(
                "Subgraph nesting depth limit (16) exceeded",
            ));
        }

        let waves = topo_sort_waves(&doc.nodes, &doc.edges)?;
        if depth == 0 {
            stats.wave_count = waves.len();
        }

        let node_map: HashMap<&str, &FlowNode> =
            doc.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut incoming: HashMap<&str, Vec<&FlowEdge>> = HashMap::new();
        let mut outgoing_count: HashMap<&str, usize> = HashMap::new();
        for e in &doc.edges {
            incoming.entry(e.target.as_str()).or_default().push(e);
            *outgoing_count.entry(e.source.as_str()).or_insert(0) += 1;
        }

        // Count top-level executable nodes for per-node progress reporting ("node X of Y").
        let total_progress_nodes = if depth == 0 {
            doc.nodes
                .iter()
                .filter(|n| is_executable_node_type(n.node_type.as_str()))
                .count()
        } else {
            0
        };
        let mut completed_progress_nodes = 0usize;

        let mut node_outputs: HashMap<String, IndexMap<String, FlowValue>> = HashMap::new();

        for wave in waves {
            for node_id in wave {
                guard.check()?;
                let Some(&node) = node_map.get(node_id.as_str()) else {
                    continue;
                };
                let ntype = node.node_type.as_str();
                if matches!(ntype, "frame" | "comment") {
                    continue;
                }

                let is_exec = is_executable_node_type(ntype);
                if is_exec {
                    guard.record_node_execution()?;
                    if depth == 0 && total_progress_nodes > 0 {
                        let step_num = completed_progress_nodes + 1;
                        let pct = ((completed_progress_nodes as f64) / (total_progress_nodes as f64))
                            * 100.0;
                        self.active_providers.on_progress(
                            pct,
                            &format!(
                                "node {step_num} of {total_progress_nodes}: {}",
                                node.label()
                            ),
                        );
                    }
                }

                let t0 = Instant::now();
                let mut cached = false;
                let mut native_fast_path = false;

                let result_ports: Result<IndexMap<String, FlowValue>, FlowError> = match ntype {
                    "input" | "file_input" => {
                        let val = eval_input_node(node, external_inputs);
                        let mut m = IndexMap::with_capacity(2);
                        m.insert("value".to_owned(), val.clone());
                        m.insert("output".to_owned(), val);
                        Ok(m)
                    }
                    "constant" => {
                        let val = node
                            .data_val("value")
                            .cloned()
                            .map(FlowValue::from_json)
                            .unwrap_or(FlowValue::Null);
                        let mut m = IndexMap::with_capacity(2);
                        m.insert("value".to_owned(), val.clone());
                        m.insert("output".to_owned(), val);
                        Ok(m)
                    }
                    "asset" => eval_asset_node(node, guard),
                    "preview" | "viewer" | "reroute" | "inspect" => {
                        let val = resolve_first_input(node, &incoming, &node_map, &node_outputs)
                            .unwrap_or(FlowValue::Null);
                        let mut m = IndexMap::with_capacity(2);
                        m.insert("value".to_owned(), val.clone());
                        m.insert("output".to_owned(), val);
                        Ok(m)
                    }
                    "output" => {
                        let val = resolve_first_input(node, &incoming, &node_map, &node_outputs)
                            .unwrap_or(FlowValue::Null);
                        let mut m = IndexMap::with_capacity(1);
                        m.insert("value".to_owned(), val);
                        Ok(m)
                    }
                    "bundle" => {
                        let in_map = gather_node_inputs(node, &incoming, &node_map, &node_outputs);
                        let obj = FlowValue::Object(in_map);
                        let mut m = IndexMap::with_capacity(2);
                        m.insert("bundle".to_owned(), obj.clone());
                        m.insert("output".to_owned(), obj);
                        Ok(m)
                    }
                    "unbundle" => {
                        let src = resolve_first_input(node, &incoming, &node_map, &node_outputs)
                            .unwrap_or(FlowValue::Null);
                        match src {
                            FlowValue::Object(map) => Ok(map),
                            other => {
                                let mut m = IndexMap::with_capacity(1);
                                m.insert("output".to_owned(), other);
                                Ok(m)
                            }
                        }
                    }
                    "switch" => {
                        let in_map = gather_node_inputs(node, &incoming, &node_map, &node_outputs);
                        let sel = in_map
                            .get("selector")
                            .and_then(FlowValue::as_f64)
                            .unwrap_or(0.0)
                            .floor() as i64;
                        let case_count = node
                            .data_f64("caseCount")
                            .map(|n| n.max(0.0) as i64)
                            .unwrap_or(2);
                        let chosen = if sel >= 0 && sel < case_count {
                            in_map
                                .get(&format!("case{sel}"))
                                .or_else(|| in_map.get("default"))
                                .cloned()
                                .unwrap_or(FlowValue::Null)
                        } else {
                            in_map.get("default").cloned().unwrap_or(FlowValue::Null)
                        };
                        let mut m = IndexMap::with_capacity(2);
                        m.insert("output".to_owned(), chosen.clone());
                        m.insert("value".to_owned(), chosen);
                        Ok(m)
                    }
                    "branch" => {
                        let in_map = gather_node_inputs(node, &incoming, &node_map, &node_outputs);
                        let cond = in_map
                            .get("condition")
                            .or_else(|| in_map.get("cond"))
                            .is_some_and(FlowValue::is_truthy);
                        let sub_key = if cond { "thenSubgraph" } else { "elseSubgraph" };
                        if let Some(subdoc) = node.subgraph(sub_key) {
                            self.execute_graph(
                                &subdoc,
                                &in_map,
                                guard,
                                trace,
                                stats,
                                pointer_tokens,
                                depth + 1,
                            )
                        } else {
                            let key = if cond { "then" } else { "else" };
                            let v = in_map.get(key).cloned().unwrap_or(FlowValue::Null);
                            let mut m = IndexMap::with_capacity(1);
                            m.insert("output".to_owned(), v);
                            Ok(m)
                        }
                    }
                    "group" => {
                        let in_map = gather_node_inputs(node, &incoming, &node_map, &node_outputs);
                        let Some(subdoc) = node.subgraph("subgraph") else {
                            return Err(FlowError::invalid_graph(format!(
                                "group node '{}' missing subgraph",
                                node.id
                            )));
                        };
                        let mut sub_inputs = in_map.clone();
                        for bp in node.boundary_ports("groupInputs") {
                            if !sub_inputs.contains_key(&bp.name)
                                && let Some(def) = bp.default
                            {
                                sub_inputs.insert(bp.name, FlowValue::from_json(def));
                            }
                        }
                        let sub_out = self.execute_graph(
                            &subdoc,
                            &sub_inputs,
                            guard,
                            trace,
                            stats,
                            pointer_tokens,
                            depth + 1,
                        )?;
                        let group_outs = node.boundary_ports("groupOutputs");
                        if group_outs.is_empty() {
                            Ok(sub_out)
                        } else {
                            let mut mapped = IndexMap::new();
                            for bp in group_outs {
                                let v = sub_out
                                    .get(&bp.name)
                                    .or_else(|| bp.port.as_deref().and_then(|p| sub_out.get(p)))
                                    .cloned()
                                    .unwrap_or(FlowValue::Null);
                                mapped.insert(bp.name, v);
                            }
                            Ok(mapped)
                        }
                    }
                    "map" => {
                        let in_map = gather_node_inputs(node, &incoming, &node_map, &node_outputs);
                        let Some(subdoc) = node.subgraph("subgraph") else {
                            return Err(FlowError::invalid_graph(format!(
                                "map node '{}' missing subgraph",
                                node.id
                            )));
                        };
                        let result_port = node.data_str("resultPort").unwrap_or("result");
                        let list = match in_map.get("list").or_else(|| in_map.get("items")) {
                            Some(FlowValue::List(items)) => items.clone(),
                            _ => Vec::new(),
                        };
                        let mut results = Vec::with_capacity(list.len());
                        for (idx, item) in list.into_iter().enumerate() {
                            guard.check()?;
                            let mut iter_in = in_map.clone();
                            iter_in.insert("item".to_owned(), item);
                            iter_in.insert("index".to_owned(), FlowValue::Number(idx as f64));
                            let sub_out = self.execute_graph(
                                &subdoc,
                                &iter_in,
                                guard,
                                trace,
                                stats,
                                pointer_tokens,
                                depth + 1,
                            )?;
                            let val = sub_out
                                .get(result_port)
                                .or_else(|| sub_out.get("output"))
                                .or_else(|| sub_out.values().next())
                                .cloned()
                                .unwrap_or(FlowValue::Null);
                            results.push(val);
                        }
                        let mut m = IndexMap::with_capacity(2);
                        m.insert("results".to_owned(), FlowValue::List(results.clone()));
                        m.insert("output".to_owned(), FlowValue::List(results));
                        Ok(m)
                    }
                    "repeat" => {
                        let in_map = gather_node_inputs(node, &incoming, &node_map, &node_outputs);
                        let Some(subdoc) = node.subgraph("subgraph") else {
                            return Err(FlowError::invalid_graph(format!(
                                "repeat node '{}' missing subgraph",
                                node.id
                            )));
                        };
                        let default_count = node.data_f64("defaultCount").unwrap_or(3.0);
                        let max_iters = node
                            .data_f64("maxIterations")
                            .unwrap_or(1000.0)
                            .clamp(1.0, 10_000.0) as usize;
                        let count = in_map
                            .get("count")
                            .and_then(FlowValue::as_f64)
                            .unwrap_or(default_count)
                            .max(0.0)
                            .floor() as usize;
                        let iters = count.min(max_iters);
                        let mut state = in_map
                            .get("initial")
                            .or_else(|| in_map.get("state"))
                            .cloned()
                            .unwrap_or(FlowValue::Null);
                        for i in 0..iters {
                            guard.check()?;
                            let mut iter_in = in_map.clone();
                            iter_in.insert("state".to_owned(), state);
                            iter_in.insert("index".to_owned(), FlowValue::Number(i as f64));
                            let sub_out = self.execute_graph(
                                &subdoc,
                                &iter_in,
                                guard,
                                trace,
                                stats,
                                pointer_tokens,
                                depth + 1,
                            )?;
                            state = sub_out
                                .get("state")
                                .or_else(|| sub_out.get("output"))
                                .or_else(|| sub_out.values().next())
                                .cloned()
                                .unwrap_or(FlowValue::Null);
                        }
                        let mut m = IndexMap::with_capacity(2);
                        m.insert("state".to_owned(), state.clone());
                        m.insert("output".to_owned(), state);
                        Ok(m)
                    }
                    "export" => {
                        let val = resolve_first_input(node, &incoming, &node_map, &node_outputs)
                            .unwrap_or(FlowValue::Null);
                        let fmt = node.data_str("format").unwrap_or("schem");
                        let stem = node
                            .data_str("filename")
                            .or_else(|| node.data_str("label"))
                            .unwrap_or(&node.id);
                        let target_dv = match self.options.target_data_version {
                            Some(dv) => Some(dv),
                            None => node_target_data_version(node)?,
                        };
                        let art = export_value_for_data_version(&val, fmt, stem, target_dv)
                            .map_err(FlowError::export)?;
                        guard.check_artifact_bytes(art.data.len())?;
                        guard.reserve_host_bytes(art.data.len())?;
                        let mut m = IndexMap::with_capacity(2);
                        m.insert("file".to_owned(), FlowValue::Artifact(Arc::new(art.clone())));
                        m.insert("output".to_owned(), FlowValue::Artifact(Arc::new(art)));
                        Ok(m)
                    }
                    "code" | "script" => {
                        let mut in_map = gather_node_inputs(node, &incoming, &node_map, &node_outputs);
                        // Supply unwired external inputs (e.g. `event`, `file`, or contracted inputs)
                        // when no explicit edge overrides them, so single-node measurement and
                        // automation scripts need zero boilerplate input nodes.
                        let wired_ports: HashSet<&str> = incoming
                            .get(node.id.as_str())
                            .map(|edges| {
                                edges
                                    .iter()
                                    .map(|e| {
                                        e.target_handle
                                            .as_deref()
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or("input")
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        for (k, v) in external_inputs {
                            if !wired_ports.contains(k.as_str()) {
                                in_map.insert(k.clone(), v.clone());
                            }
                        }
                        let code = node
                            .data_str("code")
                            .or_else(|| node.data_str("script"))
                            .unwrap_or("");
                        let non_det = code.contains("Math.random")
                            || code.contains("Date.now")
                            || code.contains("Schemati.");

                        let cache_key = if self.options.use_cache && !non_det {
                            compute_node_cache_key(
                                &node.id,
                                code,
                                &in_map,
                                pointer_tokens,
                                self.options.target_data_version,
                            )
                        } else {
                            None
                        };

                        if let Some(key) = cache_key {
                            if let Some(hit) = self.memo.get(key) {
                                cached = true;
                                stats.nodes_cached += 1;
                                let cloned = hit.clone();
                                register_port_tokens(key, &cloned, pointer_tokens);
                                Ok(cloned)
                            } else {
                                let res = self.exec_code_node(
                                    node,
                                    code,
                                    &in_map,
                                    guard,
                                    &mut native_fast_path,
                                    stats,
                                );
                                if let Ok(ref out) = res {
                                    register_port_tokens(key, out, pointer_tokens);
                                    self.memo.insert(key, out.clone());
                                }
                                res
                            }
                        } else {
                            self.exec_code_node(
                                node,
                                code,
                                &in_map,
                                guard,
                                &mut native_fast_path,
                                stats,
                            )
                        }
                    }
                    other => Err(FlowError::invalid_graph(format!(
                        "Unsupported Flow node type '{other}' (node '{}')",
                        node.id
                    ))),
                };

                let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                match result_ports {
                    Ok(ports) => {
                        if is_exec {
                            stats.nodes_executed += 1;
                            if native_fast_path {
                                stats.nodes_native += 1;
                            }
                            if depth == 0 && total_progress_nodes > 0 {
                                completed_progress_nodes += 1;
                                let pct = ((completed_progress_nodes as f64)
                                    / (total_progress_nodes as f64))
                                    * 100.0;
                                self.active_providers.on_progress(
                                    pct,
                                    &format!(
                                        "completed node {completed_progress_nodes} of {total_progress_nodes}: {}",
                                        node.label()
                                    ),
                                );
                            }
                        }
                        if depth == 0 && self.options.trace {
                            let val_summary = summarize_node_ports(
                                ntype,
                                &ports,
                                self.options.max_trace_value_bytes,
                            );
                            trace.insert(
                                node.id.clone(),
                                NodeTrace {
                                    node_id: node.id.clone(),
                                    node_type: node.node_type.clone(),
                                    label: node.label(),
                                    status: "ok".to_owned(),
                                    ms: elapsed_ms,
                                    cached,
                                    native_fast_path,
                                    value: Some(val_summary),
                                    error: None,
                                },
                            );
                        }
                        node_outputs.insert(node.id.clone(), ports);
                    }
                    Err(err) => {
                        let err = err.with_node(&node.id, &node.label());
                        if depth == 0 && self.options.trace {
                            trace.insert(
                                node.id.clone(),
                                NodeTrace {
                                    node_id: node.id.clone(),
                                    node_type: node.node_type.clone(),
                                    label: node.label(),
                                    status: "error".to_owned(),
                                    ms: elapsed_ms,
                                    cached,
                                    native_fast_path,
                                    value: None,
                                    error: Some(err.message.clone()),
                                },
                            );
                        }
                        return Err(err);
                    }
                }
            }
        }

        // Collect flow outputs:
        // 1. Explicit `output` nodes + terminal `export` nodes (export nodes with no outgoing edges).
        // 2. If neither exists, expose outputs of terminal executable nodes.
        let mut final_outputs = IndexMap::new();
        let mut used_keys: HashSet<String> = HashSet::new();

        let has_sinks = doc.nodes.iter().any(|n| {
            n.node_type == "output"
                || (n.node_type == "export"
                    && outgoing_count.get(n.id.as_str()).copied().unwrap_or(0) == 0)
        });

        if has_sinks {
            for node in &doc.nodes {
                if node.node_type == "output" {
                    let base = node
                        .data_str("label")
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("output");
                    let key = dedupe_key(base, &mut used_keys);
                    let val = node_outputs
                        .get(&node.id)
                        .and_then(|m| m.get("value"))
                        .cloned()
                        .unwrap_or(FlowValue::Null);
                    final_outputs.insert(key, val);
                } else if node.node_type == "export"
                    && outgoing_count.get(node.id.as_str()).copied().unwrap_or(0) == 0
                {
                    let base = node
                        .data_str("label")
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&node.id);
                    let key = dedupe_key(base, &mut used_keys);
                    let val = node_outputs
                        .get(&node.id)
                        .and_then(|m| m.get("file").or_else(|| m.get("output")))
                        .cloned()
                        .unwrap_or(FlowValue::Null);
                    final_outputs.insert(key, val);
                }
            }
        } else {
            for node in &doc.nodes {
                if !matches!(
                    node.node_type.as_str(),
                    "code" | "script" | "group" | "branch" | "switch" | "map" | "repeat"
                ) {
                    continue;
                }
                if outgoing_count.get(node.id.as_str()).copied().unwrap_or(0) > 0 {
                    continue;
                }
                if let Some(ports) = node_outputs.get(&node.id) {
                    for (k, v) in ports {
                        let key = dedupe_key(k, &mut used_keys);
                        final_outputs.insert(key, v.clone());
                    }
                }
            }
        }

        Ok(final_outputs)
    }

    fn exec_code_node(
        &mut self,
        node: &FlowNode,
        code: &str,
        inputs: &IndexMap<String, FlowValue>,
        guard: &Arc<RunGuard>,
        native_fast_path: &mut bool,
        stats: &mut RunStats,
    ) -> Result<IndexMap<String, FlowValue>, FlowError> {
        guard.check()?;
        if self.options.use_native_presets
            && let Some(native_out) = try_execute_native_preset(node, inputs, guard)?
        {
            *native_fast_path = true;
            return Ok(native_out);
        }
        let ct0 = Instant::now();
        let compiled = self
            .ts_cache
            .compile_node(code)
            .map_err(FlowError::compile)?;
        stats.compile_ms += ct0.elapsed().as_secs_f64() * 1000.0;
        self.js
            .execute_node(&node.label(), &compiled, inputs, Arc::clone(guard))
    }
}

fn is_executable_node_type(ntype: &str) -> bool {
    matches!(
        ntype,
        "code"
            | "script"
            | "export"
            | "bundle"
            | "unbundle"
            | "switch"
            | "branch"
            | "group"
            | "map"
            | "repeat"
            | "asset"
    )
}

fn summarize_node_ports(
    ntype: &str,
    ports: &IndexMap<String, FlowValue>,
    max_bytes: usize,
) -> Value {
    if matches!(
        ntype,
        "input"
            | "file_input"
            | "constant"
            | "asset"
            | "preview"
            | "viewer"
            | "reroute"
            | "inspect"
            | "output"
            | "switch"
            | "export"
    ) {
        if let Some(v) = ports
            .get("file")
            .or_else(|| ports.get("value"))
            .or_else(|| ports.get("output"))
            .or_else(|| ports.values().next())
        {
            return v.to_bounded_json_summary(max_bytes);
        }
        return Value::Null;
    }
    if ports.len() == 1
        && let Some((k, v)) = ports.iter().next()
        && matches!(k.as_str(), "output" | "value")
    {
        return v.to_bounded_json_summary(max_bytes);
    }
    FlowValue::Object(ports.clone()).to_bounded_json_summary(max_bytes)
}

fn eval_input_node(node: &FlowNode, external_inputs: &IndexMap<String, FlowValue>) -> FlowValue {
    let field = node.as_input_field();
    let is_const = node.data_bool("isConstant").unwrap_or(false);
    if is_const {
        if let Some(v) = node.data_val("value").filter(|v| !v.is_null()) {
            return FlowValue::from_json(v.clone());
        }
    } else if let Some(ref f) = field {
        if let Some(v) = external_inputs.get(&f.name) {
            return v.clone();
        }
        if let Some(v) = external_inputs.get(&node.id) {
            return v.clone();
        }
    }
    if let Some(v) = node.data_val("value").filter(|v| !v.is_null()) {
        return FlowValue::from_json(v.clone());
    }
    if let Some(f) = field {
        if let Some(d) = f.default.filter(|v| !v.is_null()) {
            return FlowValue::from_json(d);
        }
        return FlowValue::from_json(f.field_type.default_json_value());
    }
    FlowValue::Null
}

fn eval_asset_node(
    node: &FlowNode,
    guard: &RunGuard,
) -> Result<IndexMap<String, FlowValue>, FlowError> {
    guard.check()?;
    let b64 = node
        .data_str("base64")
        .or_else(|| node.data_str("data"))
        .unwrap_or("");
    let est_bytes = (b64.len() / 4).saturating_mul(3);
    guard.check_asset_bytes(est_bytes)?;

    let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(clean)
        .map_err(|e| FlowError::asset(format!("asset base64 decode failed: {e}")))?;
    if bytes.len() > guard.max_asset_bytes {
        return Err(guard.trip(FlowError::asset(format!(
            "Decoded asset ({} bytes) exceeds max_asset_bytes ({})",
            bytes.len(),
            guard.max_asset_bytes
        ))));
    }

    let kind = node
        .data_str("assetType")
        .or_else(|| node.data_str("kind"))
        .unwrap_or("binary")
        .to_lowercase();
    let val = match kind.as_str() {
        "schematic" | "schem" | "litematic" => {
            let mgr = manager::get_manager();
            let lock = mgr
                .lock()
                .map_err(|e| FlowError::asset(format!("format manager lock poisoned: {e}")))?;
            let limits = guard.decode_limits();
            let schem = lock
                .read_bounded(&bytes, &limits)
                .map_err(|e| {
                    FlowError::asset(format!(
                        "bounded schematic decode failed: {}",
                        crate::error::format_schematic_decode_error(&e, &bytes, &limits)
                    ))
                })?;
            guard.check_and_charge_schematic(&schem)?;
            FlowValue::Schematic(Arc::new(schem))
        }
        "image" | "png" => {
            let img = decode_image_bytes_guarded(&bytes, None, guard, false)?;
            if (img.width as usize).saturating_mul(img.height as usize) > guard.max_grid_cells {
                return Err(guard.trip(FlowError::memory_limit(format!(
                    "Image size {}x{} exceeds max_grid_cells ({})",
                    img.width, img.height, guard.max_grid_cells
                ))));
            }
            FlowValue::Image(Arc::new(img))
        }
        _ => FlowValue::Bytes(Arc::new(bytes)),
    };
    let mut m = IndexMap::with_capacity(2);
    m.insert("value".to_owned(), val.clone());
    m.insert("output".to_owned(), val);
    Ok(m)
}

fn gather_node_inputs(
    node: &FlowNode,
    incoming: &HashMap<&str, Vec<&FlowEdge>>,
    node_map: &HashMap<&str, &FlowNode>,
    node_outputs: &HashMap<String, IndexMap<String, FlowValue>>,
) -> IndexMap<String, FlowValue> {
    let mut out = IndexMap::new();
    let contract = node.code_contract();
    let is_simple_script = node
        .data_str("code")
        .or_else(|| node.data_str("script"))
        .is_some_and(|src| {
            matches!(
                crate::doc::detect_code_entry(src),
                crate::doc::CodeEntryKind::SimpleScript
            )
        });

    for (name, ty) in &contract.inputs {
        let def = if is_simple_script {
            ty.explicit_default_json_value().unwrap_or(Value::Null)
        } else {
            ty.default_json_value()
        };
        if !def.is_null() {
            out.insert(name.clone(), FlowValue::from_json(def));
        }
    }
    for bag_key in ["defaults", "params", "values"] {
        if let Some(obj) = node.data_val(bag_key).and_then(Value::as_object) {
            for (k, v) in obj {
                if !v.is_null() {
                    out.insert(k.clone(), FlowValue::from_json(v.clone()));
                }
            }
        }
    }

    if let Some(edges) = incoming.get(node.id.as_str()) {
        for edge in edges {
            let target_port = edge
                .target_handle
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("input");
            if let Some(val) = resolve_edge_value(edge, incoming, node_map, node_outputs, 0) {
                out.insert(target_port.to_owned(), val);
            }
        }
    }

    out
}

fn resolve_first_input(
    node: &FlowNode,
    incoming: &HashMap<&str, Vec<&FlowEdge>>,
    node_map: &HashMap<&str, &FlowNode>,
    node_outputs: &HashMap<String, IndexMap<String, FlowValue>>,
) -> Option<FlowValue> {
    let edges = incoming.get(node.id.as_str())?;
    let edge = edges.first()?;
    resolve_edge_value(edge, incoming, node_map, node_outputs, 0)
}

fn resolve_edge_value(
    edge: &FlowEdge,
    incoming: &HashMap<&str, Vec<&FlowEdge>>,
    node_map: &HashMap<&str, &FlowNode>,
    node_outputs: &HashMap<String, IndexMap<String, FlowValue>>,
    hops: usize,
) -> Option<FlowValue> {
    if hops > 32 {
        return None;
    }
    if let Some(src_node) = node_map.get(edge.source.as_str())
        && matches!(
            src_node.node_type.as_str(),
            "preview" | "viewer" | "reroute" | "inspect"
        )
        && let Some(up_edge) = incoming
            .get(src_node.id.as_str())
            .and_then(|list| list.first())
    {
        return resolve_edge_value(up_edge, incoming, node_map, node_outputs, hops + 1);
    }
    let ports = node_outputs.get(&edge.source)?;
    if let Some(handle) = edge.source_handle.as_deref().filter(|s| !s.is_empty())
        && let Some(v) = ports.get(handle)
    {
        return Some(v.clone());
    }
    ports
        .get("output")
        .or_else(|| ports.get("value"))
        .or_else(|| ports.values().next())
        .cloned()
}

/// Wave-grouped Kahn topological sort over all nodes in the graph.
/// Returns `Err(FlowError { code: ErrorCode::CycleDetected, .. })` if a cycle is detected.
pub fn topo_sort_waves(
    nodes: &[FlowNode],
    edges: &[FlowEdge],
) -> Result<Vec<Vec<String>>, FlowError> {
    let mut in_degree: HashMap<&str, usize> = HashMap::with_capacity(nodes.len());
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::with_capacity(nodes.len());

    for n in nodes {
        in_degree.insert(n.id.as_str(), 0);
        adj.entry(n.id.as_str()).or_default();
    }

    for e in edges {
        if in_degree.contains_key(e.source.as_str()) && in_degree.contains_key(e.target.as_str()) {
            adj.entry(e.source.as_str())
                .or_default()
                .push(e.target.as_str());
            *in_degree.get_mut(e.target.as_str()).unwrap() += 1;
        }
    }

    let mut waves = Vec::new();
    let mut ready: Vec<String> = nodes
        .iter()
        .filter(|n| in_degree.get(n.id.as_str()).copied().unwrap_or(0) == 0)
        .map(|n| n.id.clone())
        .collect();

    let mut visited = 0usize;
    while !ready.is_empty() {
        let current_wave = std::mem::take(&mut ready);
        visited += current_wave.len();
        for id in &current_wave {
            if let Some(neighbors) = adj.get(id.as_str()) {
                for &nbr in neighbors {
                    let deg = in_degree.get_mut(nbr).unwrap();
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.push(nbr.to_owned());
                    }
                }
            }
        }
        waves.push(current_wave);
    }

    if visited != nodes.len() {
        return Err(FlowError::cycle("Flow graph contains a cycle"));
    }
    Ok(waves)
}

fn node_target_data_version(node: &FlowNode) -> Result<Option<i32>, FlowError> {
    if let Some(v) = node.data_val("dataVersion").and_then(Value::as_i64) {
        let dv = i32::try_from(v).map_err(|_| {
            FlowError::export(format!("invalid Minecraft data version {v}"))
        })?;
        return validate_minecraft_data_version(dv)
            .map(Some)
            .map_err(FlowError::export);
    }
    if let Some(s) = node.data_str("mcVersion").filter(|s| !s.trim().is_empty()) {
        return resolve_minecraft_data_version(s)
            .map(Some)
            .map_err(FlowError::export);
    }
    Ok(None)
}

fn convert_outputs_for_data_version(
    outputs: &mut IndexMap<String, FlowValue>,
    target_dv: i32,
    guard: &RunGuard,
) -> Result<(), FlowError> {
    for val in outputs.values_mut() {
        convert_flow_value_for_data_version(val, target_dv, guard)?;
    }
    Ok(())
}

fn convert_flow_value_for_data_version(
    val: &mut FlowValue,
    target_dv: i32,
    guard: &RunGuard,
) -> Result<(), FlowError> {
    match val {
        FlowValue::Schematic(s) => {
            guard.check()?;
            if s.metadata.mc_version != Some(target_dv)
                || s.metadata.source_data_version != Some(target_dv)
            {
                let mut converted = (**s).clone();
                crate::containers::convert_schematic_for_data_version(&mut converted, target_dv);
                *s = Arc::new(converted);
            }
        }
        FlowValue::List(items) => {
            for item in items {
                convert_flow_value_for_data_version(item, target_dv, guard)?;
            }
        }
        FlowValue::Object(map) => {
            for item in map.values_mut() {
                convert_flow_value_for_data_version(item, target_dv, guard)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn compute_node_cache_key(
    node_id: &str,
    code: &str,
    inputs: &IndexMap<String, FlowValue>,
    pointer_tokens: &HashMap<usize, u64>,
    target_data_version: Option<i32>,
) -> Option<u64> {
    let mut h = Fnv64::new();
    h.write_u64(fnv_hash_str(node_id));
    h.write_u64(fnv_hash_str(code));
    if let Some(dv) = target_data_version {
        h.write_u64(0x6461_7461_5f76_6572);
        h.write_u64(dv as i64 as u64);
    }
    let mut keys: Vec<&String> = inputs.keys().collect();
    keys.sort();
    for k in keys {
        h.write_u64(fnv_hash_str(k));
        let fp = inputs[k].fingerprint(pointer_tokens)?;
        h.write_u64(fp);
    }
    Some(h.finish())
}

fn register_port_tokens(
    base_key: u64,
    outputs: &IndexMap<String, FlowValue>,
    pointer_tokens: &mut HashMap<usize, u64>,
) {
    for (k, v) in outputs {
        let tok = fnv_mix(base_key, fnv_hash_str(k));
        v.register_tokens(tok, pointer_tokens);
    }
}

fn dedupe_key(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut i = 2usize;
    loop {
        let candidate = format!("{base}_{i}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        i += 1;
    }
}
