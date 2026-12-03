# `flow-engine`

Portable, fast, sandboxed Rust execution engine for Format 3 Flow graphs — designed to run identically across **desktop (`flow-studio`)**, **backend services**, **CLI**, **Minecraft mods (C-ABI / JNI / Panama)**, and **`wasm32-wasip1` (WASI)** browser workers.

## Architecture

- **Pure-Rust TypeScript compiler (`src/ts.rs`)**: Uses `oxc` (`oxc_parser`, `oxc_semantic`, `oxc_transformer`, `oxc_codegen`) to strip TypeScript types and extract static `Inputs`/`Outputs` contracts for both `function generate(...)` nodes and simple `input.*` script bodies, with FNV-64 hash caching.
- **Sandboxed QuickJS-NG runtime (`src/js/`)**: Powered by `rquickjs` (`0.15`, QuickJS-NG) with:
  - Deterministic wall-clock timeout interrupt handler (cleanly aborts synchronous `while (true) {}`).
  - Hard JS heap memory limit (256 MiB default) and stack limit (8 MiB default).
  - Zero ambient I/O (`fetch`, `fs`, `process`, `require` do not exist); external capabilities (`Blocks.skin`, `Schemati.*`, logs, progress) go exclusively through the pluggable `HostProviders` trait.
  - Zero-copy `Arc<T>` host handles with Copy-on-Write (`Arc::make_mut`) for `Build`, lazy `Float32Array` buffering for `Grid.get/set`, and native `TypedArray<u8>` transfers without base64 ping-pong.
- **Native Rust fast-path for all 22 visual preset nodes (`src/presets.rs`)**: Unmodified visual presets (`shape-*`, `field-*`, `mat-*`, `grid-*`, `build-*`, `math-op`) execute directly on `nucleation` Rust structs with zero JS interpreter overhead; editing any token of a preset's source code transparently falls through to QuickJS-NG.
- **Format 3 DAG executor (`src/engine.rs`)**: Wave-grouped Kahn topological sort, cycle detection, per-node content-hash memoization (`MemoCache` with block-count weight budgeting), and full support for `input`, `file_input`, `constant`, `asset`, `code`/`script`, `output`, `preview`/`viewer`/`reroute`/`inspect`, `export` (`schem`, `litematic`, `png`, `ngrd`, `mcfunction`, `json`, `txt`, `csv`, `bin`, `zip`), `bundle`, `unbundle`, `switch`, lazy `branch`, `group`, `map`, and `repeat`.

## Feature Flags

| Feature | Default | Description |
|---------|---------|-------------|
| `parallel` | yes | Enables `rayon` parallelism inside native grid/preset paths (disable for `wasm32-wasip1`). |
| `cli` | yes | Builds the `flow-run` CLI binary. |
| `ffi` | yes | Exports `flow_engine_run_json` / `flow_engine_free_string` C-ABI symbols (`cdylib` / `staticlib`). |

```sh
# Minimal portable library (no rayon/CLI/FFI — suitable for wasm32-wasip1 WASI)
cargo check -p flow-engine --no-default-features

# CLI runner & benchmark harness
cargo run --release -p flow-engine --bin flow-run -- path/to/flow.json --inputs '{"size": 64}' --bench 5 --trace
```

## Embedding in Rust

```rust
use flow_engine::{FlowDocument, FlowEngine};
use serde_json::Map;

let doc = FlowDocument::from_json_str(flow_json)?;
let mut engine = FlowEngine::new()?;
let result = engine.run(&doc, &Map::new())?;
println!("Ran {} nodes in {:.2} ms", result.stats.nodes_executed, result.stats.total_ms);
```
