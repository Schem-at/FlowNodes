//! Single source of truth for the Flow / Nucleation scripting API surface and guides.
//!
//! Consumed by:
//! - `flow-engine` integration tests, which introspect the live QuickJS-NG runtime and fail
//!   if any exposed global/method/property is undocumented or any documented entry is missing,
//!   and execute every runnable example against `FlowEngine`.
//! - `flow-studio` code intelligence (autocomplete, hover documentation, signature help).
//! - `flow-studio` in-editor searchable Reference & Guides modal.

pub mod guides;
pub mod search;
pub mod spec_data;

pub use guides::{GuideBlock, GuideDoc, GuideSection, SCRIPT_GUIDES};
pub use search::{ReferenceHit, SearchHitKind, search_reference};
pub use spec_data::{API_SPECS, EXPRESSION_LANGUAGE_DOC, RUN_LIMITS};

/// Logical category grouping in the in-editor reference sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApiCategory {
    Build,
    Field,
    Material,
    Grid,
    Image,
    Blocks,
    Palette,
    Sim,
    Animation,
    Mcfunction,
    Inputs,
    Outputs,
    Helpers,
    Expressions,
}

impl ApiCategory {
    pub const ALL: &'static [Self] = &[
        Self::Build,
        Self::Field,
        Self::Material,
        Self::Grid,
        Self::Image,
        Self::Blocks,
        Self::Palette,
        Self::Sim,
        Self::Animation,
        Self::Mcfunction,
        Self::Inputs,
        Self::Outputs,
        Self::Helpers,
        Self::Expressions,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Field => "Field (SDF)",
            Self::Material => "Material",
            Self::Grid => "Grid",
            Self::Image => "Image",
            Self::Blocks => "Blocks",
            Self::Palette => "Palette",
            Self::Sim => "Sim",
            Self::Animation => "Animation",
            Self::Mcfunction => "Mcfunction",
            Self::Inputs => "Inputs",
            Self::Outputs => "Outputs",
            Self::Helpers => "Helpers",
            Self::Expressions => "Expr & Limits",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Field => "Field",
            Self::Material => "Material",
            Self::Grid => "Grid",
            Self::Image => "Image",
            Self::Blocks => "Blocks",
            Self::Palette => "Palette",
            Self::Sim => "Sim",
            Self::Animation => "Anim",
            Self::Mcfunction => "Mcfunc",
            Self::Inputs => "input.*",
            Self::Outputs => "Outputs",
            Self::Helpers => "Helpers",
            Self::Expressions => "Expr/Limits",
        }
    }
}

/// Kind of symbol represented by an [`ApiSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiEntryKind {
    Class,
    Module,
    StaticMethod,
    Method,
    Property,
    Constant,
    Function,
    InputHelper,
    Topic,
}

impl ApiEntryKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Class => "cls",
            Self::Module => "mod",
            Self::StaticMethod => "fn",
            Self::Method => "fn",
            Self::Property => "prop",
            Self::Constant => "const",
            Self::Function => "fn",
            Self::InputHelper => "in",
            Self::Topic => "doc",
        }
    }
}

/// How an entry's example is verified by `flow-engine`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExampleVerify {
    /// Complete script runnable standalone in `FlowEngine`.
    Standalone,
    /// Expression or statement wrapped in `(prefix, suffix)` to execute in `FlowEngine`.
    Wrapped {
        prefix: &'static str,
        suffix: &'static str,
    },
    /// Runs with `MockProviders` enabled (for `Blocks.skin`, `Schemati.*`).
    WithMockProviders,
    /// Informational topic (no direct JS execution).
    None,
}

/// Parameter metadata for a function/method signature.
#[derive(Clone, Copy, Debug)]
pub struct ParamSpec {
    pub name: &'static str,
    pub type_str: &'static str,
    pub default: Option<&'static str>,
    pub doc: &'static str,
}

/// Option property metadata for an options bag parameter (`opts = {}`).
#[derive(Clone, Copy, Debug)]
pub struct OptionSpec {
    pub name: &'static str,
    pub type_str: &'static str,
    pub default: Option<&'static str>,
    pub doc: &'static str,
}

/// Complete specification of one scripting API symbol, method, property, or topic.
#[derive(Clone, Copy, Debug)]
pub struct ApiSpec {
    /// Stable unique identifier (e.g. `"Field.smoothUnion"`, `"Build#.hollowBox"`, `"input.slider"`).
    pub id: &'static str,
    /// Runtime receiver key used for parity checks and completion lookup:
    /// - `"global"` for top-level classes/modules/functions (`Build`, `Field`, `preview`, …)
    /// - `"Build"` for static members on `Build` (`Build.create`)
    /// - `"Build#"` for instance members on `Build.prototype` (`b.hollowBox`)
    /// - `"input"` for `input.*` helpers
    /// - `"topic"` for non-JS conceptual entries (Outputs, Expression Language, Run Limits)
    pub receiver: &'static str,
    /// Exact JavaScript property/symbol name (e.g. `"smoothUnion"`, `"hollowBox"`, `"slider"`).
    pub name: &'static str,
    pub category: ApiCategory,
    pub kind: ApiEntryKind,
    /// Full TypeScript signature shown in hover, signature help, and the reference header.
    pub signature: &'static str,
    /// Concise one-line summary shown in completion rows and search results.
    pub summary: &'static str,
    /// Detailed usage notes, units, coordinate conventions, and tips.
    pub details: &'static str,
    pub params: &'static [ParamSpec],
    pub options: &'static [OptionSpec],
    pub returns: &'static str,
    /// Failure modes, validation errors, or browser caps (empty string if infallible).
    pub errors: &'static str,
    /// Clean insertion snippet when clicking "Insert call" or accepting completion.
    pub insert: &'static str,
    /// Plain-language intent keywords for fuzzy search (e.g. `"hollow"`, `"carve"`, `"rotate"`).
    pub keywords: &'static [&'static str],
    /// Short runnable example script.
    pub example: &'static str,
    pub verify: ExampleVerify,
    /// Optional Minecraft block IDs to render visual block thumbnails beside the entry.
    pub blocks: &'static [&'static str],
    /// Optional RGBA hex colour swatches (`0xRRGGBBFF`) to show beside colour/gradient entries.
    pub swatches: &'static [u32],
    /// Optional docs image path served by the host (e.g. `"/docs/scripts/ref-primitives.png"`).
    pub doc_image: Option<&'static str>,
}

impl ApiSpec {
    /// Human-readable display title (e.g. `"Field.smoothUnion"`, `"b.hollowBox"`, `"input.slider"`).
    pub fn display_title(&self) -> String {
        match self.receiver {
            "global" | "topic" => self.name.to_owned(),
            "Build#" => format!("b.{}", self.name),
            "Field#" => format!("f.{}", self.name),
            "Grid#" => format!("g.{}", self.name),
            "Image#" => format!("img.{}", self.name),
            "Palette#" => format!("pal.{}", self.name),
            "Sim#" => format!("sim.{}", self.name),
            "SimWatcher#" => format!("watcher.{}", self.name),
            "BuildAnimation#" => format!("anim.{}", self.name),
            "McfunctionBuilder#" => format!("mc.{}", self.name),
            "EffectsBuilder#" => format!("effects.{}", self.name),
            other => format!("{other}.{}", self.name),
        }
    }

    /// Runtime parity key `(receiver, name)` for every entry backed by the live JS runtime.
    pub fn runtime_key(&self) -> Option<(&'static str, &'static str)> {
        if self.receiver == "topic" {
            None
        } else {
            Some((self.receiver, self.name))
        }
    }
}

/// Return all runtime `(receiver, name)` pairs documented in [`API_SPECS`].
pub fn documented_runtime_keys() -> Vec<(&'static str, &'static str)> {
    API_SPECS.iter().filter_map(ApiSpec::runtime_key).collect()
}

/// Look up all members belonging to a receiver (e.g. `"Field"`, `"Field#"`, `"input"`, `"global"`).
pub fn members_for_receiver(receiver: &str) -> Vec<&'static ApiSpec> {
    API_SPECS
        .iter()
        .filter(|s| s.receiver == receiver)
        .collect()
}

/// Look up an entry by exact `id`.
pub fn find_by_id(id: &str) -> Option<&'static ApiSpec> {
    API_SPECS.iter().find(|s| s.id == id)
}

/// Look up the best matching API entry for a symbol under the editor caret (e.g. `"smoothUnion"`,
/// `"Field.sphere"`, `"input.slider"`, `"Build"`).
pub fn find_for_symbol(symbol: &str) -> Option<&'static ApiSpec> {
    let q = symbol.trim();
    if q.is_empty() {
        return None;
    }
    if let Some(exact) = API_SPECS.iter().find(|s| s.id.eq_ignore_ascii_case(q)) {
        return Some(exact);
    }
    if let Some((recv, mem)) = q.split_once('.') {
        if let Some(hit) = API_SPECS.iter().find(|s| {
            (s.receiver.eq_ignore_ascii_case(recv)
                || s.receiver.trim_end_matches('#').eq_ignore_ascii_case(recv))
                && s.name.eq_ignore_ascii_case(mem)
        }) {
            return Some(hit);
        }
    }
    if let Some(global) = API_SPECS
        .iter()
        .find(|s| s.receiver == "global" && s.name.eq_ignore_ascii_case(q))
    {
        return Some(global);
    }
    API_SPECS
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(q))
}
