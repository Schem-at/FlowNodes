# `flow-engine`

Portable, fast, sandboxed Rust execution engine for **Format 3 Flow** graphs — designed to run identically across **desktop (`flow-studio`)**, **backend services**, **CLI**, **Minecraft mods (C-ABI / JNI / Panama)**, and **`wasm32-wasip1` (WASI)** browser workers.

## Architecture

- **Format 3 Parser & Contract Extractor (`src/doc.rs`)**: Parses Format 3 documents, `interface` layout manifests (`section` / `field` / inline `FlowField`), both `function generate(...)` (bag & positional) and simple `input.*` script conventions, and static TypeScript `Inputs`/`Outputs` contracts via `oxc_parser`.
- **Two-Pass Input Validator (`src/validate.rs`)**: Order-independent coercion before `when` visibility rules, skipping hidden fields, normalizing block IDs & palettes, and checking bounds/integer/enum/set/username/vec3/file constraints.
- **Pure-Rust TypeScript Compiler (`src/ts.rs`)**: Uses `oxc` (`oxc_parser` + `oxc_semantic` + `oxc_transformer` + `oxc_codegen`) with FNV-64 hash caching (`~0.01 ms` warm).
- **Sandboxed QuickJS-NG Runtime (`src/js/`)**: Powered by `rquickjs` (`0.15`, QuickJS-NG) with:
  - Deterministic wall-clock timeout interrupt handler (cleanly aborts synchronous `while (true) {}`).
  - Hard JS heap memory limit (256 MiB default) and stack limit (8 MiB default).
  - Zero ambient I/O (`fetch`, `fs`, `process`, `require` do not exist); external capabilities (`Blocks.skin`, `Schemati.*`, progress, logs) go exclusively through the pluggable `HostProviders` trait.
  - Zero-copy `Arc<T>` host handles with Copy-on-Write (`Arc::make_mut`) for `Build`, lazy `Float32Array` buffering for `Grid.get/set`, and native `TypedArray<u8>` transfers without base64 ping-pong.
- **Native Rust Fast-Path for All 22 Visual Presets (`src/presets.rs`)**: Unmodified visual presets (`shape-*`, `field-*`, `mat-*`, `grid-*`, `build-*`, `math-op`) execute directly on `nucleation` Rust structs with zero JS overhead (using `rayon` on large grids when `parallel` is enabled); editing any token of a preset's source code transparently falls back to QuickJS-NG.
- **Format 3 DAG Executor & Exporters (`src/engine.rs`, `src/export.rs`)**: Wave-grouped Kahn topological sort, cycle detection, per-node content-hash memoization (`MemoCache` with block-count weight budget), lazy `branch`, eager `switch`, `group`, `map`, `repeat`, `bundle`/`unbundle`, `asset`, and `export` (`schem`, `litematic`, `png`, `ngrd`, `mcfunction`, `json`, `txt`, `csv`, `bin`, `zip`).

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
| `ffi` | yes | Exports `flow_engine_run_json` / `flow_engine_free_string` C-ABI symbols (`cdylib` / `staticlib`). |

## Usage

### CLI (`flow-run`)

```bash
# Execute a flow and save schematics/images/artifacts to ./out
cargo run --release -p flow-engine --bin flow-run -- \
  path/to/flow.json --inputs '{"size": 128}' --out-dir ./out --trace

# Benchmark uncached execution (5 iterations)
cargo run --release -p flow-engine --bin flow-run -- \
  path/to/flow.json --no-cache --bench 5

# Minimal portable library check (suitable for wasm32-wasip1 WASI)
cargo check -p flow-engine --no-default-features
```

### Rust API

```rust
use flow_engine::{EngineOptions, FlowDocument, FlowEngine};
use serde_json::Map;

let doc = FlowDocument::from_json_str(flow_json)?;
let mut engine = FlowEngine::with_options(EngineOptions {
    timeout_ms: 10_000,
    use_cache: true,
    use_native_presets: true,
    ..Default::default()
})?;

let result = engine.run(&doc, &Map::new())?;
println!(
    "Executed {} nodes ({} native, {} cached) in {:.2} ms",
    result.stats.nodes_executed,
    result.stats.nodes_native,
    result.stats.nodes_cached,
    result.stats.total_ms,
);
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
void  flow_engine_free_string(char* ptr);
```
