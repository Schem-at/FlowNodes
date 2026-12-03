//! `flow-engine` — Portable, fast, sandboxed Rust execution engine for Format 3 Flow graphs.
//!
//! Powered by:
//! - **`oxc`** (`oxc_parser` + `oxc_transformer` + `oxc_codegen`) for pure-Rust TypeScript type-stripping
//!   and static contract extraction.
//! - **`rquickjs` (QuickJS-NG)** for confined, deterministic-timeout, memory-bounded JavaScript execution
//!   with zero ambient I/O.
//! - **Native Rust fast-paths** for all 22 visual preset nodes (`shape-*`, `field-*`, `mat-*`, `grid-*`,
//!   `build-*`, `math-op`) directly on `nucleation` Rust structs.
//! - **Portable targets**: native macOS / Linux / Windows / iOS / Android, C-ABI FFI for Minecraft mods
//!   (JNI / Panama) & backend services, and `wasm32-wasip1` (WASI).

pub mod doc;
pub mod engine;
pub mod export;
#[cfg(feature = "ffi")]
pub mod ffi;
pub mod js;
pub mod presets;
pub mod providers;
pub mod sim;
pub mod ts;
pub mod validate;
pub mod value;

pub use doc::{BlockContract, BoundaryPort, FlowDocument, FlowEdge, FlowField, FlowInterface, FlowNode, FlowType};
pub use engine::{EngineOptions, ExecutionResult, FlowEngine, NodeTrace, RunStats};
pub use export::{decode_image_bytes, encode_png, export_value, resolve_palette_choice};
pub use providers::{DefaultHostProviders, HostProviders, LogEntry, ProgressEvent};
pub use validate::{is_field_visible, validate_inputs, ValidationIssue, ValidationResult};
pub use value::{decode_ngrd, encode_ngrd, normalize_block_id, Artifact, FlowValue, RgbaImage};
