# `flow-engine`

Portable, fast, sandboxed Rust execution engine for **Format 3 Flow** graphs — designed to run identically across **desktop (`flow-studio`)**, **backend services**, **CLI**, **Minecraft mods (C-ABI / JNI / Panama)**, and **browser Web Workers (`wasm32-wasip1`)**.

## Architecture

- **Format 3 Parser & Contract Extractor (`src/doc.rs`)**: Parses Format 3 documents, `interface` layout manifests (`section` / `field` / inline `FlowField`), both `function generate(...)` (bag & positional) and simple `input.*` script conventions, and static TypeScript `Inputs`/`Outputs` contracts via `oxc_parser`.
- **Two-Pass Input Validator (`src/validate.rs`)**: Order-independent coercion before `when` visibility rules, skipping hidden fields, normalizing block IDs & palettes, and checking bounds/integer/enum/set/username/vec3/file constraints.
- **Pure-Rust TypeScript Compiler (`src/ts.rs`)**: Uses `oxc` (`oxc_parser` + `oxc_semantic` + `oxc_transformer` + `oxc_codegen`) with FNV-64 hash caching (`~0.01 ms` warm).
- **Sandboxed QuickJS-NG Runtime + Whole-Run Safety Guard (`src/js/`, `src/error.rs`)**: Powered by `rquickjs` (`0.15`, QuickJS-NG) and a shared `RunGuard`:
  - **Whole-run deadline (`timeout_ms`)**: Enforced across the entire run — between DAG nodes, inside `repeat`/`map` loops, inside native preset loops, inside `Sim.step`/`Sim.settle`, and inside the QuickJS interrupt handler (cleanly aborts synchronous `while (true) {}`).
  - **Cooperative cancellation (`cancel: Option<Arc<AtomicBool>>`)**: Checked at the exact same points as the whole-run deadline, returning `ErrorCode::Cancelled`.
  - **Rust-side allocation & execution caps**: Enforced in addition to QuickJS's JS heap/stack limits (`max_blocks_per_build`, `max_grid_cells`, `max_artifact_bytes`, `max_total_host_bytes`, `max_asset_bytes`, `max_node_executions`), plus bounded schematic decoding via Nucleation's `read_bounded` / `DecodeLimits`.
  - **Machine-readable error codes (`FlowError` / `ErrorCode`)**: `timeout`, `cancelled`, `memory_limit`, `output_too_large`, `validation_error`, `script_error`, `compile_error`, `cycle_detected`, `limit_exceeded`, `asset_error`, `export_error`, `invalid_graph`.
  - **Zero ambient I/O**: `fetch`, `fs`, `process`, and `require` do not exist; external capabilities (`Blocks.skin`, `Schemati.*`, progress, logs) go exclusively through the pluggable `HostProviders` trait.
  - **Zero-copy `Arc<T>` host handles**: Copy-on-Write (`Arc::make_mut`) for `Build`, lazy `Float32Array` buffering for `Grid.get/set`, and native `TypedArray<u8>` transfers without base64 ping-pong.
- **Native Rust Fast-Path for All 22 Visual Presets (`src/presets.rs`)**: Unmodified visual presets (`shape-*`, `field-*`, `mat-*`, `grid-*`, `build-*`, `math-op`) execute directly on `nucleation` Rust structs with zero JS overhead (using `rayon` on large grids when `parallel` is enabled); editing any token of a preset's source code transparently falls back to QuickJS-NG.
- **Format 3 DAG Executor, Progress, Traces & Exporters (`src/engine.rs`, `src/export.rs`)**: Wave-grouped Kahn topological sort, cycle detection, per-node content-hash memoization, per-node `HostProviders::on_progress` updates (`"node X of Y: <label>"`), bounded `NodeTrace.value` previews (capped by `max_trace_value_bytes`), lazy `branch`, eager `switch`, `group`, `map`, `repeat`, `bundle`/`unbundle`, `asset`, and `export` (`schem`, `litematic`, `png`, `ngrd`, `mcfunction`, `json`, `txt`, `csv`, `bin`, `zip`).

## Safety Limits & Defaults (`EngineOptions`)

| Field | Default | Error Code on Exceed |
|---|---|---|
| `timeout_ms` | `30_000` (30 s whole-run deadline) | `timeout` |
| `cancel` | `None` (`Option<Arc<AtomicBool>>`) | `cancelled` |
| `max_memory_bytes` | `256 MiB` (QuickJS JS heap) | `memory_limit` |
| `max_stack_bytes` | `8 MiB` (QuickJS stack) | `script_error` / `memory_limit` |
| `max_blocks_per_build` | `2_000_000` blocks | `memory_limit` |
| `max_grid_cells` | `16_777_216` (`4096 × 4096`) | `memory_limit` |
| `max_artifact_bytes` | `16 MiB` per output / artifact | `output_too_large` |
| `max_total_host_bytes` | `128 MiB` cumulative Rust host allocations | `memory_limit` |
| `max_asset_bytes` | `16 MiB` per embedded asset (`read_bounded`) | `asset_error` |
| `max_node_executions` | `5_000` total node executions (incl. `repeat`/`map`) | `limit_exceeded` |
| `max_trace_value_bytes` | `16 KiB` per `NodeTrace.value` preview summary | *(truncated safely)* |

## Release Benchmarks (`flow-run --no-cache`)

| Flow | Output | Native Presets | QuickJS-NG Only |
|---|---|---:|---:|
| `island-cabin-builder.json` | 12,979 blocks | — | **0.83 ms** |
| `procedural-island-nodes.json` (`size=64`) | 36,905 blocks (6/6 presets) | **1.37 ms** | 3.38 ms |
| `sdf-playground.json` | 12,736 blocks | — | **2.58 ms** |
| `floating-sanctuary-nodes.json` | 9,195 blocks (8/11 presets) | **4.25 ms** | 4.33 ms |
| `gpu-barrel-rom.json` | 607 blocks + 92 NBT barrels + `.litematic` | — | **6.74 ms** |
| `sculpted-archway-nodes.json` | 8,627 blocks (10/11 presets) | **8.72 ms** | 8.75 ms |
| `terrain-data-pipeline.json` (`size=64`) | 45,148 blocks + biome stats + CSV | — | **17.60 ms** |
| `procedural-island-nodes.json` (`size=334`) | **1,007,109 blocks** (6/6 presets) | **34.80 ms** | 83.36 ms |
| `terrain-data-pipeline.json` (`size=256`) | 690,887 blocks | — | **240.15 ms** |
| `terrain-data-pipeline.json` (`size=334`) | **1,246,558 blocks** | — | **390.46 ms** |
| `terrain-data-pipeline.json` (`size=528`) | **2,987,195 blocks** | — | **984.68 ms** |

## Feature Flags

| Feature | Default | Description |
|---|---|---|
| `parallel` | yes | Enables `rayon` parallelism inside native grid/preset paths (disable for `wasm32-wasip1`). |
| `cli` | yes | Builds the `flow-run` CLI binary. |
| `ffi` | yes | Exports the C-ABI / WASI FFI symbols (`cdylib` / `staticlib`). |

## Usage

### CLI (`flow-run`)

```bash
# Execute a flow and save schematics/images/artifacts to ./out
cargo run --release -p flow-engine --bin flow-run -- \
  path/to/flow.json --inputs '{"size": 128}' --out-dir ./out --trace

# Benchmark uncached execution (5 iterations)
cargo run --release -p flow-engine --bin flow-run -- \
  path/to/flow.json --no-cache --bench 5

# Minimal portable library check (no rayon/CLI/FFI)
cargo check -p flow-engine --no-default-features
```

### Rust API

```rust
use flow_engine::{EngineOptions, FlowDocument, FlowEngine};
use serde_json::Map;
use std::sync::{Arc, atomic::AtomicBool};

let doc = FlowDocument::from_json_str(flow_json)?;
let cancel = Arc::new(AtomicBool::new(false));
let mut engine = FlowEngine::with_options(EngineOptions {
    timeout_ms: 10_000,
    cancel: Some(cancel),
    trace: true,
    use_cache: true,
    use_native_presets: true,
    ..Default::default()
})?;

match engine.run(&doc, &Map::new()) {
    Ok(result) => println!(
        "Executed {} nodes ({} native, {} cached) in {:.2} ms",
        result.stats.nodes_executed,
        result.stats.nodes_native,
        result.stats.nodes_cached,
        result.stats.total_ms,
    ),
    Err(err) => eprintln!("Failed [{}]: {}", err.code, err.message),
}
```

### Custom `HostProviders`

```rust
use flow_engine::{FlowEngine, HostProviders, RgbaImage};
use std::sync::Arc;

struct MyHost;
impl HostProviders for MyHost {
    fn on_progress(&self, percent: f64, message: &str) {
        println!("[{percent:.0}%] {message}");
    }
    fn fetch_skin(&self, username: &str) -> Result<RgbaImage, String> {
        // Fetch & decode player skin via your host's HTTP client
        Err(format!("skin lookup for {username} not configured"))
    }
}

let mut engine = FlowEngine::new()?;
engine.set_providers(Arc::new(MyHost));
```

### C-ABI FFI (`ffi` feature)

```c
char* flow_engine_run_json(const char* flow_json, const char* inputs_json, uint64_t timeout_ms);
char* flow_engine_run_with_options_json(const char* flow_json, const char* inputs_json, const char* options_json);
char* flow_engine_inspect_interface_json(const char* flow_json);
void  flow_engine_free_string(char* ptr);

// Guest buffer helpers (used by WASM/WASI hosts):
uint8_t* flow_engine_alloc(size_t len);
void     flow_engine_dealloc(uint8_t* ptr, size_t len);
```

`options_json` accepts any subset of `EngineOptions` fields (`timeout_ms`, `max_memory_bytes`, `max_stack_bytes`, `max_blocks_per_build`, `max_grid_cells`, `max_artifact_bytes`, `max_total_host_bytes`, `max_asset_bytes`, `max_node_executions`, `max_trace_value_bytes`, `use_cache`, `use_native_presets`, `validate_inputs`, `trace`) plus `"include_artifacts": true` to return base64-encoded `.schem` / `.png` / `.ngrd` / `.bin` / artifact payloads in `"artifacts"`. Failed runs return `{ "ok": false, "error_code": "...", "error": "...", "node_id": ..., "validation_issues": [...] }`.

### Browser Web Worker (`wasm32-wasip1`)

`flow-engine` compiles cleanly to a standalone `wasm32-wasip1` reactor module (~5.1 MB raw / **2.06 MiB gzipped** with `wasm-opt -Oz`):

```bash
rustup target add wasm32-wasip1
./scripts/build-engine-wasi.sh ./dist
# -> ./dist/flow_engine.wasm
```

(`rquickjs-sys` automatically downloads `wasi-sdk` into Cargo's `OUT_DIR` if `WASI_SDK` is not set.)

**What the host page must provide:**
- Serve `flow_engine.wasm` with `Content-Type: application/wasm`.
- Spawn a dedicated Web Worker using the zero-dependency reference loader in [`web/flow-engine-worker.js`](web/flow-engine-worker.js) (or any WASI preview1 shim such as `@bjorn3/browser_wasi_shim`).
- **No COOP/COEP headers or `SharedArrayBuffer` are required.** The module imports only 11 `wasi_snapshot_preview1` functions (`clock_time_get`, `random_get`, `environ_sizes_get`, `environ_get`, `fd_write`, `fd_close`, `fd_seek`, `fd_fdstat_get`, `fd_prestat_get`, `fd_prestat_dir_name`, `proc_exit`).
- Verified browser-compatible WASM execution times (`wasm-release` + `wasm-opt -Oz`): `procedural-island-nodes.json` in **9.9 ms**, `gpu-barrel-rom.json` in **35.7 ms**, `island-cabin-builder.json` in **45.4 ms**, and `while (true) {}` with `timeout_ms: 50` aborted in **53.5 ms** (`error_code: "timeout"`).
