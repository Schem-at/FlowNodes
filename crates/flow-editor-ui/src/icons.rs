//! Embedded crisp Lucide-style vector SVG icons for Flow Studio.
//!
//! Registered with GPUI via [`StudioAssets`] on both native macOS and `wasm32` web so every
//! icon renders via `resvg` at full HiDPI sharpness with zero external asset files or tofu glyphs.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString, Styled, Svg, px, rgba, svg};

/// All studio UI vector icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StudioIcon {
    Undo,
    Redo,
    Plus,
    Fit,
    Snap,
    Play,
    Sparkles,
    LayoutTabbed,
    LayoutSplit,
    LayoutStudio,
    Grip,
    Close,
    Maximize,
    Minimize,
    Save,
    Download,
    ArrowLeft,
    ChevronDown,
    ChevronUp,
    Layers,
    Sliders,
    Terminal,
    ExternalLink,
    Book,
    Merge,
    Wand,
    WrapText,
    Lightbulb,
    Code,
    Eye,
    Compass,
    PanelRight,
    Search,
    Hash,
}

impl StudioIcon {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Undo => "studio/undo.svg",
            Self::Redo => "studio/redo.svg",
            Self::Plus => "studio/plus.svg",
            Self::Fit => "studio/fit.svg",
            Self::Snap => "studio/snap.svg",
            Self::Play => "studio/play.svg",
            Self::Sparkles => "studio/sparkles.svg",
            Self::LayoutTabbed => "studio/layout-tabbed.svg",
            Self::LayoutSplit => "studio/layout-split.svg",
            Self::LayoutStudio => "studio/layout-studio.svg",
            Self::Grip => "studio/grip.svg",
            Self::Close => "studio/close.svg",
            Self::Maximize => "studio/maximize.svg",
            Self::Minimize => "studio/minimize.svg",
            Self::Save => "studio/save.svg",
            Self::Download => "studio/download.svg",
            Self::ArrowLeft => "studio/arrow-left.svg",
            Self::ChevronDown => "studio/chevron-down.svg",
            Self::ChevronUp => "studio/chevron-up.svg",
            Self::Layers => "studio/layers.svg",
            Self::Sliders => "studio/sliders.svg",
            Self::Terminal => "studio/terminal.svg",
            Self::ExternalLink => "studio/external-link.svg",
            Self::Book => "studio/book.svg",
            Self::Merge => "studio/merge.svg",
            Self::Wand => "studio/wand.svg",
            Self::WrapText => "studio/wrap-text.svg",
            Self::Lightbulb => "studio/lightbulb.svg",
            Self::Code => "studio/code.svg",
            Self::Eye => "studio/eye.svg",
            Self::Compass => "studio/compass.svg",
            Self::PanelRight => "studio/panel-right.svg",
            Self::Search => "studio/search.svg",
            Self::Hash => "studio/hash.svg",
        }
    }

    pub const fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Undo => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7v6h6"/><path d="M21 17a9 9 0 0 0-9-9 9 9 0 0 0-6 2.3L3 13"/></svg>"##,
            Self::Redo => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 7v6h-6"/><path d="M3 17a9 9 0 0 1 9-9 9 9 0 0 1 6 2.3l3 2.7"/></svg>"##,
            Self::Plus => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14"/><path d="M5 12h14"/></svg>"##,
            Self::Fit => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7V5a2 2 0 0 1 2-2h2"/><path d="M17 3h2a2 2 0 0 1 2 2v2"/><path d="M21 17v2a2 2 0 0 1-2 2h-2"/><path d="M7 21H5a2 2 0 0 1-2-2v-2"/><circle cx="12" cy="12" r="2.2" fill="#ffffff" stroke="none"/></svg>"##,
            Self::Snap => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/></svg>"##,
            Self::Play => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff"><path d="M7 5.25a1.25 1.25 0 0 1 1.9-1.07l11 6.75a1.25 1.25 0 0 1 0 2.14l-11 6.75A1.25 1.25 0 0 1 7 18.75V5.25Z"/></svg>"##,
            Self::Sparkles => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M13 2 3 14h9l-1 8 10-12h-9l1-8Z"/></svg>"##,
            Self::LayoutTabbed => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M15 4v16"/></svg>"##,
            Self::LayoutSplit => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M14 4v16"/><path d="M14 12h7"/></svg>"##,
            Self::LayoutStudio => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M15 4v16"/><path d="M3 13h12"/></svg>"##,
            Self::Grip => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff"><circle cx="9" cy="6" r="1.6"/><circle cx="15" cy="6" r="1.6"/><circle cx="9" cy="12" r="1.6"/><circle cx="15" cy="12" r="1.6"/><circle cx="9" cy="18" r="1.6"/><circle cx="15" cy="18" r="1.6"/></svg>"##,
            Self::Close => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>"##,
            Self::Maximize => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6"/><path d="M9 21H3v-6"/><path d="m21 3-7 7"/><path d="m3 21 7-7"/></svg>"##,
            Self::Minimize => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 14h6v6"/><path d="M20 10h-6V4"/><path d="m14 10 7-7"/><path d="m3 21 7-7"/></svg>"##,
            Self::Save => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2Z"/><path d="M17 21v-8H7v8"/><path d="M7 3v5h8"/></svg>"##,
            Self::Download => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="m7 10 5 5 5-5"/><path d="M12 15V3"/></svg>"##,
            Self::ArrowLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m12 19-7-7 7-7"/><path d="M19 12H5"/></svg>"##,
            Self::ChevronDown => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"##,
            Self::ChevronUp => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m18 15-6-6-6 6"/></svg>"##,
            Self::Layers => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m12 2 9 5-9 5-9-5 9-5Z"/><path d="m3 12 9 5 9-5"/><path d="m3 17 9 5 9-5"/></svg>"##,
            Self::Sliders => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 21v-7"/><path d="M4 10V3"/><path d="M12 21v-9"/><path d="M12 8V3"/><path d="M20 21v-5"/><path d="M20 12V3"/><path d="M2 14h4"/><path d="M10 8h4"/><path d="M18 16h4"/></svg>"##,
            Self::Terminal => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="m8 10 3 2-3 2"/><path d="M13 14h3"/></svg>"##,
            Self::ExternalLink => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/></svg>"##,
            Self::Book => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 4h7a4 4 0 0 1 4 4v13a3 3 0 0 0-3-3H2Z"/><path d="M22 4h-7a4 4 0 0 0-4 4v13a3 3 0 0 1 3-3h8Z"/></svg>"##,
            Self::Merge => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="8" height="8" rx="1.5"/><rect x="13" y="13" width="8" height="8" rx="1.5"/><path d="M11 7h4a2 2 0 0 1 2 2v4"/><path d="M7 11v4a2 2 0 0 0 2 2h4"/></svg>"##,
            Self::Wand => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m15 4 5 5L8 21l-5-5L15 4Z"/><path d="m12 7 5 5"/><path d="M5 3v4"/><path d="M3 5h4"/><path d="M19 15v4"/><path d="M17 17h4"/></svg>"##,
            Self::WrapText => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M3 12h15a3 3 0 1 1 0 6h-4"/><path d="m16 16-2 2 2 2"/><path d="M3 18h7"/></svg>"##,
            Self::Lightbulb => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/></svg>"##,
            Self::Code => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m16 18 6-6-6-6"/><path d="m8 6-6 6 6 6"/></svg>"##,
            Self::Eye => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0"/><circle cx="12" cy="12" r="3"/></svg>"##,
            Self::Compass => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><polygon points="16.24 7.76 14.12 14.12 7.76 16.24 9.88 9.88 16.24 7.76"/></svg>"##,
            Self::PanelRight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M15 3v18"/></svg>"##,
            Self::Search => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7"/><path d="m21 21-4.3-4.3"/></svg>"##,
            Self::Hash => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="4" x2="20" y1="9" y2="9"/><line x1="4" x2="20" y1="15" y2="15"/><line x1="10" x2="8" y1="3" y2="21"/><line x1="16" x2="14" y1="3" y2="21"/></svg>"##,
        }
    }

    pub const ALL: [Self; 34] = [
        Self::Undo,
        Self::Redo,
        Self::Plus,
        Self::Fit,
        Self::Snap,
        Self::Play,
        Self::Sparkles,
        Self::LayoutTabbed,
        Self::LayoutSplit,
        Self::LayoutStudio,
        Self::Grip,
        Self::Close,
        Self::Maximize,
        Self::Minimize,
        Self::Save,
        Self::Download,
        Self::ArrowLeft,
        Self::ChevronDown,
        Self::ChevronUp,
        Self::Layers,
        Self::Sliders,
        Self::Terminal,
        Self::ExternalLink,
        Self::Book,
        Self::Merge,
        Self::Wand,
        Self::WrapText,
        Self::Lightbulb,
        Self::Code,
        Self::Eye,
        Self::Compass,
        Self::PanelRight,
        Self::Search,
        Self::Hash,
    ];
}

/// Returns `true` if the host `Application` registered [`StudioAssets`] (or serves `"studio/*.svg"`).
pub fn has_studio_assets(cx: &gpui::App) -> bool {
    cx.asset_source()
        .load(StudioIcon::Code.path())
        .ok()
        .flatten()
        .is_some()
}

/// Render a crisp vector SVG icon at `size_px` tinted with `color`.
pub fn icon(which: StudioIcon, size_px: f32, color: u32) -> Svg {
    svg()
        .path(which.path())
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(rgba(color))
}

/// Zero-dependency embedded GPUI asset source serving Flow Studio's vector icons.
pub struct StudioAssets;

impl AssetSource for StudioAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        for ic in StudioIcon::ALL {
            if ic.path() == path {
                return Ok(Some(Cow::Borrowed(ic.svg_bytes())));
            }
        }
        Ok(None)
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(StudioIcon::ALL
            .iter()
            .map(|ic| SharedString::from(ic.path()))
            .collect())
    }
}
