//! Centralized OpenSchematic Artisan design tokens for `flow-studio` with runtime
//! Dark / Light switching and host-supplied hex color overrides.

use gpui::{AnyElement, Hsla, IntoElement as _, PathBuilder, Styled as _, canvas, point, px, rgba};
#[cfg(feature = "graph")]
use gpui_graph::GraphTheme;
use serde_json::{Map, Value};
use std::cell::Cell;
use std::sync::RwLock;

// --- Typography (Open Mono everywhere, matching openschematic.org) ---
pub const FONT_SANS: &str = "OpenMono";
pub const FONT_MONO: &str = "OpenMono";

// --- OpenSchematic Data Markers (re-exported from flow-editor-core) ---
pub use flow_editor_core::pigments::{
    PIGMENT_BLOCK, PIGMENT_BOOLEAN, PIGMENT_ENUM, PIGMENT_GRID, PIGMENT_IMAGE, PIGMENT_LIST,
    PIGMENT_NATIVE, PIGMENT_NUMBER, PIGMENT_OBJECT, PIGMENT_SCHEMATIC, PIGMENT_STRING,
    PIGMENT_UNKNOWN, PIGMENT_VEC3,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioThemeMode {
    Dark,
    Light,
}

impl StudioThemeMode {
    pub fn parse(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("light") {
            Self::Light
        } else {
            Self::Dark
        }
    }
}

/// Complete runtime palette for `flow-studio` chrome and canvas surfaces, aligned
/// with `openschematic/resources/css/theme.css` in both Light and Dark modes.
#[derive(Clone, Copy, Debug)]
pub struct StudioPalette {
    pub mode: StudioThemeMode,
    pub bg_app: u32,
    pub bg_panel: u32,
    pub bg_surface: u32,
    pub bg_surface_hover: u32,
    pub bg_surface_active: u32,
    pub bg_inset: u32,
    pub bg_overlay: u32,
    pub bg_hud: u32,
    pub border_subtle: u32,
    pub border_control: u32,
    pub border_strong: u32,
    pub border_active: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    pub text_muted: u32,
    pub text_disabled: u32,
    pub accent: u32,
    pub accent_ink: u32,
    pub accent_soft: u32,
    pub accent_invert_bg: u32,
    pub accent_invert_text: u32,
    pub tab_active_indicator: u32,
    pub slider_track: u32,
    pub slider_fill: u32,
    pub switch_off_track: u32,
    pub switch_on_track: u32,
    pub switch_knob: u32,
    pub semantic_run_bg: u32,
    pub semantic_run_hover: u32,
    pub semantic_run_text: u32,
    pub semantic_ok: u32,
    pub semantic_warn: u32,
    pub semantic_err: u32,
    pub semantic_err_bg: u32,
    pub semantic_err_border: u32,
    pub semantic_err_text: u32,
    pub semantic_ok_bg: u32,
    pub semantic_ok_border: u32,
    pub semantic_modified: u32,
    pub dot: u32,
    pub dot_subtle: u32,
    pub scrim: u32,
    pub data_1: u32,
    pub data_2: u32,
    pub data_3: u32,
    pub data_4: u32,
    pub data_5: u32,
    pub data_6: u32,
    pub canvas_bg: Option<u32>,
    pub canvas_grid: Option<u32>,
    pub node_bg: Option<u32>,
    pub node_border: Option<u32>,
    pub viewport_3d_bg_srgb: [u8; 3],
    pub viewport_3d_grid_srgb: [u8; 3],
    pub viewport_3d_accent_srgb: [u8; 3],
}

impl StudioPalette {
    /// OpenSchematic Artisan Dark (`[data-theme='dark']` in `theme.css`).
    pub const fn dark() -> Self {
        Self {
            mode: StudioThemeMode::Dark,
            bg_app: 0x0a0a0aff,            // --color-page
            bg_panel: 0x161615ff,          // --color-surface
            bg_surface: 0x1f1f1dff,        // --color-surface-muted
            bg_surface_hover: 0x2a2a27ff,  // --color-surface-strong
            bg_surface_active: 0x2a2a27ff, // --color-surface-strong
            bg_inset: 0x1f1f1dff,          // --color-surface-muted (tone-only well)
            bg_overlay: 0x161615ff,        // --color-surface
            bg_hud: 0x161615ee,            // --color-surface
            border_subtle: 0x2a2a27ff,     // --color-hairline
            border_control: 0x2a2a27ff,    // --color-hairline
            border_strong: 0x3e3e3aff,     // --color-hairline-strong
            border_active: 0xededecff,     // --color-ink
            text_primary: 0xededecff,      // --color-ink
            text_secondary: 0xa1a09aff,    // --color-muted
            text_muted: 0x8a8983ff,        // --color-faint
            text_disabled: 0x5c5b57ff,
            accent: 0xff4d26ff,            // --color-accent
            accent_ink: 0xff6a4dff,        // --color-accent-ink
            accent_soft: 0x2a120cff,       // --color-accent-soft
            accent_invert_bg: 0xededecff,  // --color-ink
            accent_invert_text: 0x0a0a0aff,// --color-page
            tab_active_indicator: 0xff4d26ff,
            slider_track: 0x2a2a27ff,      // --color-surface-strong
            slider_fill: 0xededecff,       // --color-ink
            switch_off_track: 0x2a2a27ff,  // --color-surface-strong
            switch_on_track: 0xededecff,   // --color-ink (never green)
            switch_knob: 0x0a0a0aff,       // --color-page
            semantic_run_bg: 0xe02c00ff,   // --color-accent-solid
            semantic_run_hover: 0xc22500ff,// --color-accent-solid-hover
            semantic_run_text: 0xffffffff, // --color-on-accent
            semantic_ok: 0x6fcf9aff,       // --color-positive
            semantic_warn: 0xf8b803ff,     // --color-data-2
            semantic_err: 0xff7b6bff,      // --color-negative
            semantic_err_bg: 0x2a120cff,   // --color-accent-soft
            semantic_err_border: 0xff7b6bff,
            semantic_err_text: 0xff7b6bff,
            semantic_ok_bg: 0x161615ff,    // plain surface (no green flood)
            semantic_ok_border: 0x2a2a27ff,
            semantic_modified: 0xff4d26ff, // --color-accent (unsaved dot)
            dot: 0x4a4a46ff,               // --color-dot
            dot_subtle: 0xededec14,        // rgb(237 237 236 / 0.08)
            scrim: 0x0000009e,             // rgb(0 0 0 / 0.62)
            data_1: 0xff4d26ff,
            data_2: 0xf8b803ff,
            data_3: 0xf0acb8ff,
            data_4: 0xa1a09aff,
            data_5: 0xff9e85ff,
            data_6: 0x75746eff,
            canvas_bg: None,
            canvas_grid: None,
            node_bg: None,
            node_border: None,
            viewport_3d_bg_srgb: [31, 31, 29],     // --color-surface-muted (#1f1f1d)
            viewport_3d_grid_srgb: [74, 74, 70],   // --color-dot (#4a4a46)
            viewport_3d_accent_srgb: [255, 77, 38],// --color-accent (#ff4d26)
        }
    }

    /// OpenSchematic Artisan Light (`@theme` in `theme.css`).
    pub const fn light() -> Self {
        Self {
            mode: StudioThemeMode::Light,
            bg_app: 0xfdfdfcff,            // --color-page
            bg_panel: 0xffffffff,          // --color-surface
            bg_surface: 0xf7f7f5ff,        // --color-surface-muted
            bg_surface_hover: 0xeeeeecff,  // --color-surface-strong
            bg_surface_active: 0xeeeeecff, // --color-surface-strong
            bg_inset: 0xf7f7f5ff,          // --color-surface-muted (tone-only well)
            bg_overlay: 0xffffffff,        // --color-surface
            bg_hud: 0xfffffff2,            // --color-surface
            border_subtle: 0xe3e3e0ff,     // --color-hairline
            border_control: 0xe3e3e0ff,    // --color-hairline
            border_strong: 0xcfcfcaff,     // --color-hairline-strong
            border_active: 0x1b1b18ff,     // --color-ink
            text_primary: 0x1b1b18ff,      // --color-ink
            text_secondary: 0x5f5e5bff,    // --color-muted
            text_muted: 0x706f6cff,        // --color-faint
            text_disabled: 0xa1a09aff,
            accent: 0xf53003ff,            // --color-accent
            accent_ink: 0xc92a05ff,        // --color-accent-ink
            accent_soft: 0xfff1ecff,       // --color-accent-soft
            accent_invert_bg: 0x1b1b18ff,  // --color-ink
            accent_invert_text: 0xfdfdfcff,// --color-page
            tab_active_indicator: 0xf53003ff,
            slider_track: 0xeeeeecff,      // --color-surface-strong
            slider_fill: 0x1b1b18ff,       // --color-ink
            switch_off_track: 0xeeeeecff,  // --color-surface-strong
            switch_on_track: 0x1b1b18ff,   // --color-ink
            switch_knob: 0xfdfdfcff,       // --color-page
            semantic_run_bg: 0xe02c00ff,   // --color-accent-solid
            semantic_run_hover: 0xc22500ff,// --color-accent-solid-hover
            semantic_run_text: 0xffffffff, // --color-on-accent
            semantic_ok: 0x1a6e44ff,       // --color-positive
            semantic_warn: 0xf0a800ff,     // --color-data-2
            semantic_err: 0xb42318ff,      // --color-negative
            semantic_err_bg: 0xfff1ecff,   // --color-accent-soft
            semantic_err_border: 0xb42318ff,
            semantic_err_text: 0xb42318ff,
            semantic_ok_bg: 0xffffffff,    // plain surface
            semantic_ok_border: 0xe3e3e0ff,
            semantic_modified: 0xf53003ff, // --color-accent
            dot: 0xc9c9c4ff,               // --color-dot
            dot_subtle: 0x1b1b1817,        // rgb(27 27 24 / 0.09)
            scrim: 0x1b1b185c,             // rgb(27 27 24 / 0.36)
            data_1: 0xf53003ff,
            data_2: 0xf0a800ff,
            data_3: 0xee9aabff,
            data_4: 0x706f6cff,
            data_5: 0xff9e85ff,
            data_6: 0xcfcfcaff,
            canvas_bg: None,
            canvas_grid: None,
            node_bg: None,
            node_border: None,
            viewport_3d_bg_srgb: [247, 247, 245], // --color-surface-muted (#f7f7f5)
            viewport_3d_grid_srgb: [201, 201, 196],// --color-dot (#c9c9c4)
            viewport_3d_accent_srgb: [245, 48, 3], // --color-accent (#f53003)
        }
    }

    /// Apply optional host-supplied `#rrggbb` / `#rrggbbaa` color overrides.
    pub fn apply_overrides(&mut self, overrides: &Map<String, Value>) {
        let get = |k: &str| overrides.get(k).and_then(Value::as_str).and_then(parse_hex_rgba);
        if let Some(c) = get("bgApp") { self.bg_app = c; }
        if let Some(c) = get("bgPanel") { self.bg_panel = c; }
        if let Some(c) = get("bgSurface") {
            self.bg_surface = c;
            self.bg_inset = c;
            self.viewport_3d_bg_srgb = [(c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8];
        }
        if let Some(c) = get("bgSurfaceHover") {
            self.bg_surface_hover = c;
            self.slider_track = c;
            self.switch_off_track = c;
        }
        if let Some(c) = get("bgSurfaceActive") { self.bg_surface_active = c; }
        // Keep wells recessed (`surface-muted`) even if an older host sends `bgInset == bgApp`.
        if let Some(c) = get("bgInset") && c != self.bg_app {
            self.bg_inset = c;
            self.viewport_3d_bg_srgb = [(c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8];
        }
        if let Some(c) = get("bgOverlay") { self.bg_overlay = c; }
        if let Some(c) = get("borderSubtle") {
            self.border_subtle = c;
            self.border_control = c;
            self.semantic_ok_border = c;
        }
        if let Some(c) = get("borderControl") { self.border_strong = c; }
        if let Some(c) = get("borderStrong") { self.border_strong = c; }
        if let Some(c) = get("borderActive") { self.border_active = c; }
        if let Some(c) = get("textPrimary") {
            self.text_primary = c;
            self.slider_fill = c;
            self.switch_on_track = c;
            // Recompute dot_subtle from ink unless explicitly overridden.
            let alpha = match self.mode {
                StudioThemeMode::Dark => 0x14,
                StudioThemeMode::Light => 0x17,
            };
            self.dot_subtle = (c & 0xffffff00) | alpha;
        }
        if let Some(c) = get("textSecondary") { self.text_secondary = c; }
        if let Some(c) = get("textMuted") { self.text_muted = c; }
        if let Some(c) = get("accentInvertBg") { self.accent_invert_bg = c; }
        if let Some(c) = get("accentInvertText") {
            self.accent_invert_text = c;
            self.switch_knob = c;
        }
        if let Some(c) = get("tabActiveIndicator") {
            self.tab_active_indicator = c;
            self.accent = c;
            self.semantic_modified = c;
            self.viewport_3d_accent_srgb = [(c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8];
        }
        if let Some(c) = get("accent") {
            self.accent = c;
            self.tab_active_indicator = c;
            self.semantic_modified = c;
            self.viewport_3d_accent_srgb = [(c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8];
        }
        if let Some(c) = get("accentSolid").or_else(|| get("semanticRunBg")) {
            self.semantic_run_bg = c;
        }
        if let Some(c) = get("accentSolidHover").or_else(|| get("semanticRunHover")) {
            self.semantic_run_hover = c;
        }
        if let Some(c) = get("onAccent") { self.semantic_run_text = c; }
        if let Some(c) = get("accentInk") { self.accent_ink = c; }
        if let Some(c) = get("accentSoft") {
            self.accent_soft = c;
            self.semantic_err_bg = c;
        }
        if let Some(c) = get("positive") { self.semantic_ok = c; }
        if let Some(c) = get("negative") {
            self.semantic_err = c;
            self.semantic_err_border = c;
            self.semantic_err_text = c;
        }
        if let Some(c) = get("data1") { self.data_1 = c; }
        if let Some(c) = get("data2") {
            self.data_2 = c;
            self.semantic_warn = c;
        }
        if let Some(c) = get("data3") { self.data_3 = c; }
        if let Some(c) = get("data4") { self.data_4 = c; }
        if let Some(c) = get("data5") { self.data_5 = c; }
        if let Some(c) = get("data6") { self.data_6 = c; }
        if let Some(c) = get("dotSubtle") { self.dot_subtle = c; }
        if let Some(c) = get("scrim") { self.scrim = c; }
        if let Some(c) = get("canvasBg") { self.canvas_bg = Some(c); }
        if let Some(c) = get("canvasGrid") {
            self.dot = c;
            self.viewport_3d_grid_srgb = [(c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8];
        }
        if let Some(c) = get("nodeBg") {
            self.node_bg = Some(c);
            self.bg_hud = (c & 0xffffff00) | 0xf0;
            self.semantic_ok_bg = c;
        }
        if let Some(c) = get("nodeBorder") { self.node_border = Some(c); }
    }

    /// Derive a [`StudioPalette`] from the active GPUI `gpui_component::Theme` (for example,
    /// `panel-lib`'s `ScopedTheme` in OpenSchematic Dark or Light mode) without mutating global
    /// application theme state.
    pub fn from_gpui_theme(theme: &gpui_component::Theme) -> Self {
        let mut pal = if theme.is_dark() {
            Self::dark()
        } else {
            Self::light()
        };
        let to_u32 = |c: Hsla| -> Option<u32> {
            let rgb = c.to_rgb();
            if rgb.a <= 0.001 {
                return None;
            }
            let r = (rgb.r.clamp(0.0, 1.0) * 255.0).round() as u32;
            let g = (rgb.g.clamp(0.0, 1.0) * 255.0).round() as u32;
            let b = (rgb.b.clamp(0.0, 1.0) * 255.0).round() as u32;
            let a = (rgb.a.clamp(0.0, 1.0) * 255.0).round() as u32;
            Some((r << 24) | (g << 16) | (b << 8) | a)
        };
        if let Some(bg) = to_u32(theme.background) {
            pal.bg_panel = bg;
            pal.bg_overlay = bg;
        }
        if let Some(sec) = to_u32(theme.secondary) {
            pal.bg_surface = sec;
            pal.bg_inset = sec;
        }
        if let Some(hov) = to_u32(theme.secondary_hover) {
            pal.bg_surface_hover = hov;
        }
        if let Some(act) = to_u32(theme.secondary_active) {
            pal.bg_surface_active = act;
        }
        if let Some(pop) = to_u32(theme.popover) {
            pal.bg_overlay = pop;
        }
        if let Some(bdr) = to_u32(theme.border) {
            pal.border_subtle = bdr;
            pal.border_control = bdr;
        }
        if let Some(fg) = to_u32(theme.foreground) {
            pal.text_primary = fg;
        }
        if let Some(mf) = to_u32(theme.muted_foreground) {
            pal.text_muted = mf;
        }
        if let Some(acc) = to_u32(theme.primary) {
            pal.accent = acc;
            pal.accent_ink = acc;
        }
        if let Some(ok) = to_u32(theme.success) {
            pal.semantic_ok = ok;
        }
        if let Some(warn) = to_u32(theme.warning) {
            pal.semantic_warn = warn;
        }
        if let Some(err) = to_u32(theme.danger) {
            pal.semantic_err = err;
            pal.semantic_err_border = err;
        }
        pal
    }

    #[cfg(feature = "graph")]
    pub fn to_graph_theme(&self) -> GraphTheme {
        let mut gt = match self.mode {
            StudioThemeMode::Dark => GraphTheme::dark(),
            StudioThemeMode::Light => GraphTheme::light(),
        };
        gt.canvas_bg = rgba(self.canvas_bg.unwrap_or(self.bg_app)).into();
        gt.grid_dot = rgba(self.dot_subtle).into();
        gt.grid_dot_major = rgba(self.dot_subtle).into();
        gt.node_bg = rgba(self.node_bg.unwrap_or(self.bg_panel)).into();
        gt.node_header_bg = gt.node_bg;
        // Artisan tiles use 1px `hairline` at rest and `hairline-strong` on hover.
        gt.node_border = rgba(self.border_subtle).into();
        gt.node_hover_border = rgba(self.node_border.unwrap_or(self.border_strong)).into();
        gt.node_selected_border = rgba(self.text_primary).into();
        gt.node_text = rgba(self.text_primary).into();
        gt.node_muted_text = rgba(self.text_muted).into();
        gt.well_bg = rgba(self.bg_inset).into();
        gt.well_border = rgba(self.border_strong).into();
        gt.hud_bg = rgba(self.bg_hud).into();
        gt.error_bg = rgba(self.semantic_err_bg).into();
        gt.error_text = rgba(self.semantic_err_text).into();
        gt.wire_default = rgba(self.border_strong).into();
        gt.wire_selected = rgba(self.text_primary).into();
        gt.wire_live = rgba(self.accent).into();
        gt.wire_invalid = rgba(self.semantic_err).into();
        gt.wire_cut_line = rgba(self.semantic_err).into();
        gt.port_default = rgba(self.text_muted).into();
        gt.port_ring = rgba(self.node_bg.unwrap_or(self.bg_panel)).into();
        gt.status_ok = rgba(self.semantic_ok).into();
        gt.status_running = rgba(self.accent).into();
        gt.status_error = rgba(self.semantic_err).into();
        gt.status_pruned = rgba(self.data_6).into();
        gt.grid_spacing = 18.0;
        gt.font_family = Some(FONT_SANS.into());
        gt.mono_font_family = Some(FONT_MONO.into());
        gt
    }
}

pub fn parse_hex_rgba(raw: &str) -> Option<u32> {
    let s = raw.trim().trim_start_matches('#');
    match s.len() {
        6 => {
            let rgb = u32::from_str_radix(s, 16).ok()?;
            Some((rgb << 8) | 0xff)
        }
        8 => u32::from_str_radix(s, 16).ok(),
        _ => None,
    }
}

static ACTIVE_PALETTE: RwLock<StudioPalette> = RwLock::new(StudioPalette::dark());

thread_local! {
    static SCOPED_PALETTE: Cell<Option<StudioPalette>> = const { Cell::new(None) };
}

/// Scope a specific [`StudioPalette`] for the duration of `f` (e.g. inside an embeddable
/// view's `render` method), allowing multiple panels with different `ScopedTheme`s to render
/// concurrently without mutating global app state.
pub fn with_palette<R>(pal: StudioPalette, f: impl FnOnce() -> R) -> R {
    SCOPED_PALETTE.with(|cell| {
        let prev = cell.replace(Some(pal));
        struct Reset<'a>(&'a Cell<Option<StudioPalette>>, Option<StudioPalette>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.replace(self.1);
            }
        }
        let _guard = Reset(cell, prev);
        f()
    })
}

pub fn current_palette() -> StudioPalette {
    if let Some(scoped) = SCOPED_PALETTE.with(|cell| cell.get()) {
        return scoped;
    }
    ACTIVE_PALETTE
        .read()
        .map(|g| *g)
        .unwrap_or_else(|_| StudioPalette::dark())
}

pub fn set_theme(mode: StudioThemeMode, overrides: Option<&Map<String, Value>>) -> StudioPalette {
    let mut pal = match mode {
        StudioThemeMode::Dark => StudioPalette::dark(),
        StudioThemeMode::Light => StudioPalette::light(),
    };
    if let Some(map) = overrides {
        pal.apply_overrides(map);
    }
    if let Ok(mut g) = ACTIVE_PALETTE.write() {
        *g = pal;
    }
    pal
}

/// Build a `gpui_component` syntax & editor highlight theme matched to the active
/// OpenSchematic Artisan palette (both Dark and Light modes).
pub fn build_highlight_theme(
    pal: &StudioPalette,
) -> std::sync::Arc<gpui_component::highlighter::HighlightTheme> {
    let base = match pal.mode {
        StudioThemeMode::Dark => gpui_component::highlighter::HighlightTheme::default_dark(),
        StudioThemeMode::Light => gpui_component::highlighter::HighlightTheme::default_light(),
    };
    let mut ht = (*base).clone();
    ht.style.editor_background = Some(rgba(pal.bg_panel).into());
    ht.style.editor_gutter_background = Some(rgba(pal.bg_panel).into());
    ht.style.editor_active_line = Some(rgba(pal.bg_surface).into());
    ht.style.editor_foreground = Some(rgba(pal.text_primary).into());
    ht.style.editor_line_number = Some(rgba(pal.text_muted).into());
    ht.style.editor_active_line_number = Some(rgba(pal.text_primary).into());
    std::sync::Arc::new(ht)
}

/// Render an OpenSchematic 1px dashed horizontal divider rule inside a tile/panel.
pub fn dashed_rule(color_rgba: u32) -> AnyElement {
    let color: gpui::Hsla = rgba(color_rgba).into();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let y = bounds.origin.y + bounds.size.height * 0.5;
            let mut stroke = PathBuilder::stroke(px(1.0)).dash_array(&[px(4.0), px(3.0)]);
            stroke.move_to(point(bounds.origin.x, y));
            stroke.line_to(point(bounds.origin.x + bounds.size.width, y));
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w_full()
    .h(px(1.0))
    .flex_shrink_0()
    .into_any_element()
}

// Dynamic getters for all chrome tokens
pub fn bg_app() -> u32 { current_palette().bg_app }
pub fn bg_panel() -> u32 { current_palette().bg_panel }
pub fn bg_surface() -> u32 { current_palette().bg_surface }
pub fn bg_surface_hover() -> u32 { current_palette().bg_surface_hover }
pub fn bg_surface_active() -> u32 { current_palette().bg_surface_active }
pub fn bg_inset() -> u32 { current_palette().bg_inset }
pub fn bg_overlay() -> u32 { current_palette().bg_overlay }
pub fn bg_hud() -> u32 { current_palette().bg_hud }
pub fn border_subtle() -> u32 { current_palette().border_subtle }
pub fn border_control() -> u32 { current_palette().border_control }
pub fn border_strong() -> u32 { current_palette().border_strong }
pub fn border_active() -> u32 { current_palette().border_active }
pub fn text_primary() -> u32 { current_palette().text_primary }
pub fn text_secondary() -> u32 { current_palette().text_secondary }
pub fn text_muted() -> u32 { current_palette().text_muted }
pub fn text_disabled() -> u32 { current_palette().text_disabled }
pub fn accent() -> u32 { current_palette().accent }
pub fn accent_ink() -> u32 { current_palette().accent_ink }
pub fn accent_soft() -> u32 { current_palette().accent_soft }
pub fn accent_invert_bg() -> u32 { current_palette().accent_invert_bg }
pub fn accent_invert_text() -> u32 { current_palette().accent_invert_text }
pub fn tab_active_indicator() -> u32 { current_palette().tab_active_indicator }
pub fn slider_track() -> u32 { current_palette().slider_track }
pub fn slider_fill() -> u32 { current_palette().slider_fill }
pub fn switch_off_track() -> u32 { current_palette().switch_off_track }
pub fn switch_on_track() -> u32 { current_palette().switch_on_track }
pub fn switch_knob() -> u32 { current_palette().switch_knob }
pub fn semantic_run_bg() -> u32 { current_palette().semantic_run_bg }
pub fn semantic_run_hover() -> u32 { current_palette().semantic_run_hover }
pub fn semantic_run_text() -> u32 { current_palette().semantic_run_text }
pub fn semantic_ok() -> u32 { current_palette().semantic_ok }
pub fn semantic_warn() -> u32 { current_palette().semantic_warn }
pub fn semantic_err() -> u32 { current_palette().semantic_err }
pub fn semantic_err_bg() -> u32 { current_palette().semantic_err_bg }
pub fn semantic_err_border() -> u32 { current_palette().semantic_err_border }
pub fn semantic_err_text() -> u32 { current_palette().semantic_err_text }
pub fn semantic_ok_bg() -> u32 { current_palette().semantic_ok_bg }
pub fn semantic_ok_border() -> u32 { current_palette().semantic_ok_border }
pub fn semantic_modified() -> u32 { current_palette().semantic_modified }
pub fn dot_color() -> u32 { current_palette().dot }
pub fn scrim_color() -> u32 { current_palette().scrim }

#[cfg(target_arch = "wasm32")]
pub fn viewport_3d_bg_srgb() -> [u8; 3] {
    current_palette().viewport_3d_bg_srgb
}

#[cfg(target_arch = "wasm32")]
pub fn viewport_3d_grid_srgb() -> [u8; 3] {
    current_palette().viewport_3d_grid_srgb
}

#[cfg(target_arch = "wasm32")]
pub fn viewport_3d_accent_srgb() -> [u8; 3] {
    current_palette().viewport_3d_accent_srgb
}

#[cfg(not(target_arch = "wasm32"))]
pub fn viewport_3d_bg_linear() -> [f32; 4] {
    let [r, g, b] = current_palette().viewport_3d_bg_srgb;
    let to_lin = |c: u8| ((c as f32) / 255.0).powf(2.2);
    [to_lin(r), to_lin(g), to_lin(b), 1.0]
}

#[cfg(not(target_arch = "wasm32"))]
pub fn viewport_3d_grid_linear() -> [f32; 4] {
    let [r, g, b] = current_palette().viewport_3d_grid_srgb;
    let to_lin = |c: u8| ((c as f32) / 255.0).powf(2.2);
    [to_lin(r), to_lin(g), to_lin(b), 0.45]
}
