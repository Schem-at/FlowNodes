# FlowNodes (`gpui-graph` + `flow-studio`)

A standalone, reusable GPU-accelerated node-graph library built on [GPUI](https://gpui.rs) (`Apache-2.0 OR MIT`), paired with **Flow Studio** — a Flow format-3 editor and runner powered by `gpui-graph` and `gpui-component`.

## Workspace Layout

- `crates/gpui-graph` — Flow-agnostic, reusable GPUI node-graph engine (pure Rust + `gpui` + `serde`, zero native OS dependencies so it remains `gpui_web` / WASM-compatible):
  - Infinite GPU canvas with smooth pan/zoom, adaptive dot grid, viewport culling, and snap-to-grid.
  - Generic graph state (`NodeId`, `PortId`, `EdgeId`, `FrameId`) + bounded undo/redo `CommandStack`.
  - Pluggable `can_connect(src, dst)` hook + DAG cycle helper (`would_create_cycle`), multi-select, Shift-click, marquee box selection, multi-node drag-move, and copy/paste hooks.
  - GPU cubic Bezier wires with hit-testing, magnetic port snapping, live drag-to-connect, wire-cut gesture (`Alt+Left-drag` or `Shift+Right-drag`), double-click wire reroute insertion, and per-type edge colors.
  - Built-in primitives: resizable/draggable **Frames/backdrops**, **Reroute** dots, multi-row collapsible **Section** cards (per-row ports + optional header port), and an `AnyElement` body slot for custom node widgets.
- `crates/flow-studio` — Flow format-3 editor & runner on `gpui-graph` + `gpui-component`:
  - Strict format-3 `.json` and `.flow` PKZIP STORE bundle parser & exporter (`format: 3`, `flow.interface`, `nodes`, `edges`, asset extraction/re-embedding).
  - Projects `flow.interface` sections into derived collapsible `Section` cards with per-row ports, `emitObject` header ports, and safe Merge / Unmerge edits.
  - Supports all canonical Flow node types (`input`, `file_input`, `code`, `output`, `constant`, `bundle`, `unbundle`, `group`, `switch`, `map`, `branch`, `repeat`, `export`, `asset`).
  - Embedded `gpui-component` TypeScript/Psychoscript code editor with live sync, full Format-3 **Tool Form** & **Field Authoring** backed natively by `nucleation::blockpedia` (searchable block picker with RGB swatches, all 12 palette presets, `default` vs working value, live `when` conditions, Add-Node palette), interactive **Multi-Type Data Viewers** (orbitable & Y-sliceable 3D voxel schematic viewer, image viewer, NGRD heightmap viewer, table/JSON/text/animation/file viewers), and async execution (`--out-dir --trace --json` + debounced Auto-run) via `@flow/runtime` (`flow-cli.mjs`) or `nucleation flow`.

## Running

```bash
# Run all workspace tests
cargo test --workspace

# Launch Flow Studio (defaults to build-animation.json, or pass any format-3 .json / .flow path)
cargo run -p flow-studio -- /path/to/flow.json
```

## Controls

| Gesture | Action |
|---|---|
| Scroll / Middle-drag / Right-drag / `Space`+Drag | Pan canvas |
| `Cmd/Ctrl` + Scroll (or mouse wheel) | Zoom around cursor |
| Drag from any port | Live cubic Bezier wire with magnetic port snapping |
| `Alt` + Left-drag (or `Shift` + Right-drag) | Wire-cut gesture (severs crossed wires) |
| Double-click a wire | Insert a Reroute dot |
| Drag empty canvas | Marquee box selection (`Shift` to add) |
| `Cmd/Ctrl+Z` / `Shift+Cmd/Ctrl+Z` | Undo / Redo |
| `Cmd/Ctrl+C` / `Cmd/Ctrl+V` | Copy / Paste selection |
| `Delete` / `Backspace` | Delete selected nodes, edges, or frames |
| `F` / `G` | Fit graph to viewport / Toggle snap-to-grid |
