# FlowNodes

A GPU-accelerated visual node-graph workspace and portable Rust execution engine for **Format 3 Flow** procedural Minecraft builds (`Apache-2.0 OR MIT`).

Built from three cleanly separated crates:

| Crate | Purpose | Targets |
|---|---|---|
| [`crates/gpui-graph`](crates/gpui-graph) | Reusable, Flow-agnostic GPU node-graph canvas built on [GPUI](https://gpui.rs) | macOS, Linux, Windows, `wasm32-unknown-unknown` (WebGL2) |
| [`crates/flow-engine`](crates/flow-engine) | Portable, sandboxed Rust Flow Format 3 execution engine (`oxc` + QuickJS-NG + native Nucleation fast-paths) | macOS, Linux, Windows, iOS/Android, C-ABI FFI (Minecraft mods / backend), `wasm32-wasip1` (browser Web Worker) |
| [`crates/flow-studio`](crates/flow-studio) | Visual Format 3 node editor, inline Parameters Inspector, TypeScript editor, and 3D/2D interactive viewers | Desktop (GPUI + `wgpu`) & Web (`gpui_web` + WebGL2) |

---

## Highlights

### `flow-engine` — Fast, Portable Execution Engine ([README](crates/flow-engine/README.md))
- **Pure-Rust TypeScript compiler (`oxc`)**: Strips TypeScript annotations and extracts static `Inputs`/`Outputs` contracts for both `function generate(inputs)` and simple `input.*` script bodies with hash caching (`~0.01 ms` warm).
- **Sandboxed QuickJS-NG (`rquickjs 0.15`) + Whole-Run Safety Guard**:
  - Single whole-run wall-clock deadline (`timeout_ms`) enforced between DAG nodes, inside `repeat`/`map`, inside native preset loops, inside `Sim.step`/`settle`, and inside QuickJS's interrupt handler.
  - Cooperative `Arc<AtomicBool>` cancellation (`EngineOptions::cancel`).
  - Rust-side host allocation & execution caps (`max_blocks_per_build`, `max_grid_cells`, `max_artifact_bytes`, `max_total_host_bytes`, `max_asset_bytes`, `max_node_executions`) + bounded schematic decoding (`DecodeLimits`).
  - Structured `FlowError` with machine-readable `ErrorCode` (`timeout`, `cancelled`, `memory_limit`, `output_too_large`, `validation_error`, `script_error`, `compile_error`, `cycle_detected`, `limit_exceeded`, `asset_error`, `export_error`, `invalid_graph`).
- **Native Rust fast-path for all 22 visual preset nodes**: Unmodified visual presets (`shape-*`, `field-*`, `mat-*`, `grid-*`, `build-*`, `math-op`) bypass JS completely and execute directly on `nucleation` Rust structs (with optional `rayon` parallelism); editing any token of a preset's source code transparently falls back to QuickJS-NG.
- **Full Format 3 DAG runtime**: Wave-grouped Kahn topological sort, cycle detection, per-node content-hash memoization, per-node progress callbacks, bounded `NodeTrace.value` previews, lazy `branch`, eager `switch`, `group`, `map`, `repeat`, `bundle`/`unbundle`, `asset`, and `export` (`schem`, `litematic`, `png`, `ngrd`, `mcfunction`, `json`, `txt`, `csv`, `bin`, `zip`).
- **CLI, C-ABI FFI & Browser WASI Worker**: Ships `flow-run` CLI, full C-ABI (`flow_engine_run_with_options_json`, `flow_engine_inspect_interface_json`, `flow_engine_run_json`, `flow_engine_alloc`/`dealloc`/`free_string`), and a `2.06 MiB` gzipped `wasm32-wasip1` module + zero-dependency reference worker ([`crates/flow-engine/web/flow-engine-worker.js`](crates/flow-engine/web/flow-engine-worker.js)).

#### Release Benchmarks (`flow-run --no-cache`)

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

### `flow-studio` — Visual Editor & 3D Explorer
- **Format 3 `.json` & `.flow` bundles**: Strict parser & PKZIP STORE bundle importer/exporter with `flow.interface` collapsible Section cards and Merge/Unmerge editing.
- **22 visual building-block nodes + Inline Parameters Inspector**: Build 3D SDF sculptures, procedural terrain, materials, and multi-stage schematics visually with live sliders, block pickers (backed by `nucleation::blockpedia` with RGB swatches & all 12 palette presets), and a **View / Edit Source Code** toggle for full TypeScript access.
- **Interactive 3D & 2D Data Viewers**: Orbitable & Y-sliceable 3D voxel schematic viewer with **First-Person Walkthrough + Live Inputs Explorer** mode, PNG image viewer, NGRD heightmap viewer, and table/JSON/text/animation/file inspectors.
- **Web Host Bridge (`window.__FLOW_BRIDGE__`)**:
  - `getInitialContext()` accepts `{ flowJson, flowId, canEdit, samples, status, resourcePackUrl, theme, themeColors }`:
    - `resourcePackUrl`: custom Minecraft resource pack zip URL (defaults to `"/pack.zip"`; `""` disables fetch).
    - `theme`: `"dark"` or `"light"` runtime theme (applies to studio chrome, `gpui-graph` canvas, and 3D viewport background).
    - `themeColors`: optional `#rrggbb` / `#rrggbbaa` token overrides (`bgApp`, `bgPanel`, `bgSurface`, `borderSubtle`, `textPrimary`, `canvasBg`, `canvasGrid`, `nodeBg`, `nodeBorder`, `semanticRunBg`, etc.).
    - `samples` + `loadSample(id)`: sample browser populated from host.
  - `set_flow_studio_theme(mode, overridesJson?)` (`#[wasm_bindgen]`): live Dark/Light & palette switching without reloading the iframe.

### `gpui-graph` — Reusable GPUI Canvas
- Infinite GPU canvas with smooth pan/zoom, adaptive dot grid, viewport culling, snap-to-grid, bounded undo/redo `CommandStack`, marquee selection, copy/paste hooks, and both `GraphTheme::dark()` and `GraphTheme::light()`.
- GPU cubic Bezier wires with hit-testing, magnetic port snapping, wire-cut gesture, double-click Reroute insertion, Frames/backdrops, collapsible Section cards, and custom `AnyElement` node bodies.

---

## Quick Start

```bash
# Run the full test suite (all 18 vendored Format 3 reference flows + safety/FFI/studio/graph tests)
cargo test --workspace

# Run a Format 3 flow from the CLI (release mode)
cargo run --release -p flow-engine --bin flow-run -- /path/to/flow.json --inputs '{"size": 64}' --trace

# Benchmark a flow (uncached, 5 runs)
cargo run --release -p flow-engine --bin flow-run -- /path/to/flow.json --no-cache --bench 5

# Launch Flow Studio desktop editor
cargo run -p flow-studio -- /path/to/flow.json

# Build Flow Studio for browser WASM (WebGL2)
./scripts/build-web.sh ./dist/studio

# Build flow-engine for browser Web Worker WASI (2.06 MiB gzipped)
./scripts/build-engine-wasi.sh ./dist/engine
```

---

## Flow Studio Controls

| Gesture | Action |
|---|---|
| Scroll / Middle-drag / Right-drag / `Space`+Drag | Pan canvas |
| `Cmd/Ctrl` + Scroll | Zoom around cursor |
| Drag from any port | Live cubic Bezier wire with magnetic port snapping |
| `Alt` + Left-drag (or `Shift` + Right-drag) | Wire-cut gesture (severs crossed wires) |
| Double-click a wire | Insert a Reroute dot |
| Drag empty canvas | Marquee box selection (`Shift` to add) |
| `Cmd/Ctrl+Z` / `Shift+Cmd/Ctrl+Z` | Undo / Redo |
| `Cmd/Ctrl+C` / `Cmd/Ctrl+V` | Copy / Paste selection |
| `Delete` / `Backspace` | Delete selected nodes, edges, or frames |
| `F` / `G` | Fit graph to viewport / Toggle snap-to-grid |
| `WASD` + Mouse (3D Viewer First-Person mode) | Fly through generated schematics with live parameter updates |
