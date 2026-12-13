//! `flow-engine` — Portable, fast, sandboxed Rust execution engine for Format 3 Flow graphs.
//!
//! Powered by:
//! - **`oxc`** (`oxc_parser` + `oxc_transformer` + `oxc_codegen`) for pure-Rust TypeScript type-stripping
//!   and static contract extraction.
//! - **`rquickjs` (QuickJS-NG)** for confined, deterministic-timeout, memory-bounded JavaScript execution
//!   with zero ambient I/O.
//! - **Native Rust fast-paths** for all 22 visual preset nodes (`shape-*`, `field-*`, `mat-*`, `grid-*`,
//!   `build-*`, `math-op`) directly on `nucleation` Rust structs.
//! - **Whole-run deadline, cooperative cancellation, and Rust-side allocation caps** (`RunGuard`,
//!   `FlowError`, `ErrorCode`).

pub mod automation;
pub mod containers;
pub mod doc;
pub mod engine;
pub mod error;
pub mod export;
#[cfg(feature = "ffi")]
pub mod ffi;
pub mod graphics;
pub(crate) mod guarded;
pub mod js;
pub mod presets;
pub mod providers;
pub mod sim;
pub mod ts;
pub mod validate;
pub mod value;

pub use automation::{
    build_event_inputs, engine_version_string, run_event_document, run_event_script,
    wrap_script_document, AutomationRunReport, EXAMPLE_MEASURE_PISTON_DOOR,
    EXAMPLE_PALETTE_DENSITY, EXAMPLE_PALETTE_TAGGER, EXAMPLE_SIZE_LIMIT_CHECKER,
    EXAMPLE_VERIFICATION_GATE,
};
pub use doc::{
    BlockContract, BoundaryPort, FlowDocument, FlowEdge, FlowField, FlowInterface, FlowNode,
    FlowType,
};
pub use engine::{EngineOptions, ExecutionResult, FlowEngine, NodeTrace, RunStats};
pub use error::{ErrorCode, FlowError, RunGuard};
pub use export::{
    decode_image_bytes, encode_png, export_value, export_value_for_data_version,
    resolve_minecraft_data_version, resolve_palette_choice, validate_minecraft_data_version,
};
pub use providers::{DefaultHostProviders, HostProviders, LogEntry, ProgressEvent};
pub use validate::{is_field_visible, validate_inputs, ValidationIssue, ValidationResult};
pub use value::{decode_ngrd, encode_ngrd, normalize_block_id, Artifact, FlowValue, RgbaImage};
