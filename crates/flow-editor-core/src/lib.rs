//! UI-agnostic core models and contracts for the modular FlowNodes editor.
//!
//! This crate intentionally has **zero** GPUI, **zero** mesher (`schematic-mesher`/`wgpu`),
//! and **zero** script-engine (`flow-engine`/QuickJS) dependencies so it can be shared cleanly
//! across the website editor, desktop studio, and in-game `panel-lib` host.

pub mod bundle;
#[cfg(feature = "catalog")]
pub mod catalog;
pub mod flow_doc;
pub mod host;
#[cfg(feature = "catalog")]
pub mod item_catalog;
pub mod node_focus;
pub mod pigments;
pub mod preview;
pub mod run_types;
pub mod snippets;

pub use flow_api_spec;
