# FlowNodes

A GPU-accelerated visual node-graph workspace and portable Rust execution engine for **Format 3 Flow** procedural Minecraft builds (`Apache-2.0 OR MIT`).

Built from three cleanly separated crates:

| Crate | Purpose | Targets |
|---|---|---|
| [`crates/gpui-graph`](crates/gpui-graph) | Reusable, Flow-agnostic GPU node-graph canvas built on [GPUI](https://gpui.rs) | macOS, Linux, Windows, `wasm32-unknown-unknown` (WebGL2) |
| [`crates/flow-engine`](crates/flow-engine) | Portable, sandboxed Rust Flow Format 3 execution engine (`oxc` + QuickJS-NG + native Nucleation fast-paths) | macOS, Linux, Windows, iOS/Android, C-ABI FFI (Minecraft mods / backend), `wasm32-wasip1` (WASI) |
| [`crates/flow-studio`](crates/flow-studio) | Visual Format 3 node editor, inline Parameters Inspector, TypeScript editor, and 3D/2D interactive viewers | Desktop (GPUI + `wgpu`) & Web (`gpui_web` + WebGL2) |

---

## Highlights

### `flow-engine` — Fast, Portable Execution Engine ([README](crates/flow-engine/README.md))
- **Pure-Rust TypeScript compiler (`oxc`)**: Strips TypeScript annotations and extracts static `Inputs`/`Outputs` contracts for both `function generate(inputs)` and simple `input.*` script bodies with hash caching (`~0.01 ms` warm).
- **Sandboxed QuickJS-NG (`rquickjs 0.15`)**: Deterministic wall-clock timeout interrupts (cleanly aborts infinite `while (true) {}` loops), hard JS heap/stack limits, zero ambient I/O (`fetch`/`fs`/`process`/`require` absent), and pluggable `HostProviders` for external capabilities (`Blocks.skin`, `Schemati.*`, progress, logs).
- **Native Rust fast-path for all 22 visual preset nodes**: Unmodified visual presets (`shape-*`, `field-*`, `mat-*`, `grid-*`, `build-*`, `math-op`) bypass JS completely and execute directly on `nucleation` Rust structs (with optional `rayon` parallelism); editing any token of a preset's source code transparently falls back to QuickJS-NG.
- **Full Format 3 DAG runtime**: Wave-grouped Kahn topological sort, cycle detection, per-node content-hash memoization, lazy `branch`, eager `switch`, `group`, `map`, `repeat`, `bundle`/`unbundle`, `asset`, and `export` (`schem`, `litematic`, `png`, `ngrd`, `mcfunction`, `json`, `txt`, `csv`, `bin`, `zip`).
- **Complete Nucleation & Flow scripting surface**: `Build`/`world` (CoW `Arc::make_mut` + palette-index caching + `setBarrelSignal`/`setBlockEntity`/`fillExpr`), `Field` SDFs, `Grid` (lazy `Float32Array` buffer), `Material`, `Palette`, `Sim` (vanilla-accurate `mc-tick`), `BuildAnimation`, `Image`, `Blocks` (pixel art, 3D GLB/OBJ voxelizer, geo footprint extrusion), `Bytes`, `Table`, `Mcfunction`, `Random`, `Easing`, `Calculator`.
- **CLI & C-ABI FFI**: Ships `flow-run` CLI + `cdylib`/`staticlib` C-ABI (`flow_engine_run_json` / `flow_engine_free_string`) for embedding into Minecraft mods (JNI/Panama) or backend services.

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

### `gpui-graph` — Reusable GPUI Canvas
- Infinite GPU canvas with smooth pan/zoom, adaptive dot grid, viewport culling, snap-to-grid, bounded undo/redo `CommandStack`, marquee selection, and copy/paste hooks.
- GPU cubic Bezier wires with hit-testing, magnetic port snapping, wire-cut gesture, double-click Reroute insertion, Frames/backdrops, collapsible Section cards, and custom `AnyElement` node bodies.

---

## Quick Start

```bash
# Run the full test suite (includes all 18 Format 3 reference flows in flow-engine)
cargo test --workspace

# Run a Format 3 flow from the CLI (release mode)
cargo run --release -p flow-engine --bin flow-run -- /path/to/flow.json --inputs '{"size": 64}' --trace

# Benchmark a flow (uncached, 5 runs)
cargo run --release -p flow-engine --bin flow-run -- /path/to/flow.json --no-cache --bench 5

# Launch Flow Studio desktop editor
cargo run -p flow-studio -- /path/to/flow.json

# Verify minimal portable build (no rayon/CLI/FFI — suitable for wasm32-wasip1)
cargo check -p flow-engine --no-default-features

# Build Flow Studio for browser WASM (WebGL2)
cargo check -p flow-studio --target wasm32-unknown-unknown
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
