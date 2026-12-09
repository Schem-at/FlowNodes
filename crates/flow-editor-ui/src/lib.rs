//! Embeddable GPUI script & flow editor views and host plug-in traits.
//!
//! Designed to live in two homes from the same codebase:
//! 1. **Website / desktop (`flow-studio`)**: supplies `WebBridgeHost` + `MesherPreviewProvider`
//!    + `PackIconProvider` (with `features = ["graph"]`).
//! 2. **In-game (`panel-lib` / connector)**: registers plain GPUI views (taking their size from
//!    the parent, opening no windows, respecting `cx.theme()` / `ScopedTheme`, never linking a
//!    3D mesher or `flow-engine`/QuickJS) via `panel_host::register_view`.

pub mod code_editor;
pub mod code_view;
pub mod completion_popup;
pub mod container_composer;
#[cfg(feature = "graph")]
pub mod graph_view;
pub mod host;
pub mod icon_provider;
pub mod icons;
pub mod inline_values;
pub mod inputs_view;
pub mod palette_composer;
pub mod preview_provider;
pub mod problems_view;
#[cfg(feature = "graph")]
pub mod projection;
pub mod reference_modal;
pub mod reference_view;
pub mod theme;

pub use flow_api_spec;
pub use flow_editor_core;
pub use flow_workspace;

pub use code_editor::{
    ScriptInputsSyncStatus, script_syntax_error_count, sync_script_inputs_if_valid,
};
pub use code_view::{FlowCodeEditorEvent, FlowCodeEditorOptions, FlowCodeEditorView};
#[cfg(feature = "graph")]
pub use graph_view::{FlowGraphEvent, FlowGraphOptions, FlowGraphView};
pub use host::{CallbackEditorHost, FlowEditorHost, NoopEditorHost};
pub use icon_provider::{
    IconProvider, SwatchIconProvider, render_block_thumbnail, render_block_thumbnail_with,
    render_item_thumbnail, render_item_thumbnail_with, set_default_icon_provider,
    with_icon_provider,
};
pub use icons::{StudioAssets, StudioIcon};
pub use inputs_view::{FlowInputsEvent, FlowInputsOptions, FlowInputsView, InputFieldRow};
pub use preview_provider::{
    NoopPreviewProvider, PreviewFrame, PreviewProvider, bgra_to_render_image,
    pixels_to_render_image, rgba_to_render_image,
};
pub use problems_view::{
    FlowProblemsEvent, FlowProblemsView, ProblemFilter, ProblemItem, ProblemSeverity,
    filter_and_sort_problems, problem_from_run_status, problems_from_diagnostics,
};
pub use reference_view::{FlowReferenceEvent, FlowReferenceView};
pub use theme::{StudioPalette, StudioThemeMode, with_palette};
