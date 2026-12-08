//! `flow-run` — Fast native CLI runner & benchmark harness for Format 3 Flow documents.
//!
//! Usage:
//!   flow-run <flow.json> [--inputs '{"size": 64}'] [--out-dir ./out] [--bench N] [--no-cache] [--no-native-presets] [--trace]

use flow_engine::{
    export_value, export_value_for_data_version, resolve_minecraft_data_version, EngineOptions,
    FlowDocument, FlowEngine, FlowValue,
};
use serde_json::{Map, Value};
use std::path::PathBuf;

fn main() {
    if let Err(err) = run_cli() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run_cli() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "Usage: flow-run <flow.json> [--inputs '{{...}}'] [--out-dir <dir>] [--mc-version <ver>] [--data-version <int>] [--bench <N>] [--no-cache] [--no-native-presets] [--timeout-ms <ms>] [--trace]"
        );
        return Ok(());
    }

    let mut flow_path: Option<PathBuf> = None;
    let mut inputs_json = String::from("{}");
    let mut out_dir: Option<PathBuf> = None;
    let mut bench_iters: usize = 1;
    let mut show_trace = false;
    let mut opts = EngineOptions::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--inputs" | "-i" => {
                i += 1;
                inputs_json = args
                    .get(i)
                    .cloned()
                    .ok_or_else(|| "--inputs requires a JSON object argument".to_owned())?;
            }
            "--out-dir" | "-o" => {
                i += 1;
                out_dir = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| "--out-dir requires a directory path".to_owned())?,
                ));
            }
            "--bench" => {
                i += 1;
                bench_iters = args
                    .get(i)
                    .ok_or_else(|| "--bench requires an iteration count".to_owned())?
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --bench count: {e}"))?
                    .max(1);
            }
            "--timeout-ms" => {
                i += 1;
                opts.timeout_ms = args
                    .get(i)
                    .ok_or_else(|| "--timeout-ms requires milliseconds".to_owned())?
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --timeout-ms: {e}"))?;
            }
            "--mc-version" => {
                i += 1;
                let ver = args
                    .get(i)
                    .ok_or_else(|| "--mc-version requires a Minecraft version (e.g. 1.21.4)".to_owned())?;
                opts.target_data_version = Some(resolve_minecraft_data_version(ver)?);
            }
            "--data-version" => {
                i += 1;
                let dv = args
                    .get(i)
                    .ok_or_else(|| "--data-version requires an integer data version".to_owned())?
                    .parse::<i32>()
                    .map_err(|e| format!("invalid --data-version: {e}"))?;
                opts.target_data_version = Some(dv);
            }
            "--no-cache" => opts.use_cache = false,
            "--no-native-presets" => opts.use_native_presets = false,
            "--no-validate" => opts.validate_inputs = false,
            "--trace" => show_trace = true,
            arg if !arg.starts_with('-') && flow_path.is_none() => {
                flow_path = Some(PathBuf::from(arg));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    let flow_path = flow_path.ok_or_else(|| "missing <flow.json> path".to_owned())?;
    let flow_str = std::fs::read_to_string(&flow_path)
        .map_err(|e| format!("reading {}: {e}", flow_path.display()))?;
    let doc = FlowDocument::from_json_str(&flow_str)
        .map_err(|e| format!("parsing {}: {e}", flow_path.display()))?;
    let inputs: Map<String, Value> = serde_json::from_str(&inputs_json)
        .map_err(|e| format!("parsing --inputs JSON: {e}"))?;

    let mut engine = FlowEngine::with_options(opts.clone()).map_err(|e| e.to_string())?;
    let mut last_result = None;
    let mut timings = Vec::with_capacity(bench_iters);

    for iter in 0..bench_iters {
        if bench_iters > 1 && !opts.use_cache {
            engine.clear_cache();
        }
        let res = engine.run(&doc, &inputs).map_err(|e| e.to_string())?;
        timings.push(res.stats.total_ms);
        if iter + 1 == bench_iters {
            last_result = Some(res);
        }
    }

    let res = last_result.unwrap();
    let name = doc.name.as_deref().unwrap_or("Flow");
    println!(
        "{name}: {:.2} ms total ({} nodes, {} native, {} cached, compile {:.2} ms)",
        res.stats.total_ms,
        res.stats.nodes_executed,
        res.stats.nodes_native,
        res.stats.nodes_cached,
        res.stats.compile_ms
    );

    if bench_iters > 1 {
        let min = timings.iter().copied().fold(f64::INFINITY, f64::min);
        let max = timings.iter().copied().fold(0.0f64, f64::max);
        let avg = timings.iter().sum::<f64>() / timings.len() as f64;
        println!(
            "  bench ({bench_iters} runs): min={min:.2} ms  avg={avg:.2} ms  max={max:.2} ms"
        );
    }

    for (k, v) in &res.outputs {
        println!("  output[{k}]: {}", v.to_json_summary());
    }

    if show_trace {
        println!("  trace:");
        for (_, t) in &res.trace {
            let tag = if t.cached {
                "cached"
            } else if t.native_fast_path {
                "native"
            } else {
                "js"
            };
            println!(
                "    - {:20} ({:8}) {:6.2} ms [{}]",
                t.node_id, t.node_type, t.ms, tag
            );
        }
    }

    if let Some(dir) = out_dir {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("creating {}: {e}", dir.display()))?;
        for (k, v) in &res.outputs {
            let safe = k.replace(['/', '\\', ' '], "_");
            match v {
                FlowValue::Schematic(_) => {
                    let art =
                        export_value_for_data_version(v, "schem", &safe, opts.target_data_version)?;
                    std::fs::write(dir.join(&art.filename), &art.data)
                        .map_err(|e| e.to_string())?;
                }
                FlowValue::Image(_) => {
                    let art = export_value(v, "png", &safe)?;
                    std::fs::write(dir.join(&art.filename), &art.data)
                        .map_err(|e| e.to_string())?;
                }
                FlowValue::Artifact(a) => {
                    std::fs::write(dir.join(&a.filename), &a.data)
                        .map_err(|e| e.to_string())?;
                }
                _ => {
                    let json = serde_json::to_string_pretty(&v.to_json_summary())
                        .unwrap_or_default();
                    std::fs::write(dir.join(format!("{safe}.json")), json)
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        println!("  wrote outputs to {}", dir.display());
    }

    Ok(())
}
