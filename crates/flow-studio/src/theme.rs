//! Centralized neutral studio design tokens for `flow-studio` with runtime Dark / Light
//! switching and optional host-supplied hex color overrides.

use gpui::rgba;
use gpui_graph::GraphTheme;
use serde_json::{Map, Value};
use std::sync::RwLock;

// --- Typography ---
pub const FONT_SANS: &str = "Geist";
pub const FONT_MONO: &str = "Geist Mono";

// --- Desaturated Studio Pigments (port/wire types & subtle node accents — legible in both dark & light) ---
pub const PIGMENT_NUMBER: u32 = 0x5688b5ff;
pub const PIGMENT_STRING: u32 = 0x4f916aff;
pub const PIGMENT_BOOLEAN: u32 = 0xa86079ff;
pub const PIGMENT_ENUM: u32 = 0xb58a43ff;
pub const PIGMENT_BLOCK: u32 = 0xb57347ff;
pub const PIGMENT_SCHEMATIC: u32 = 0x826fb0ff;
pub const PIGMENT_IMAGE: u32 = 0x478c88ff;
pub const PIGMENT_GRID: u32 = 0x3b9686ff;
pub const PIGMENT_NATIVE: u32 = 0x8f6aa8ff;
pub const PIGMENT_VEC3: u32 = 0x607bb5ff;
pub const PIGMENT_LIST: u32 = 0x6771abff;
pub const PIGMENT_OBJECT: u32 = 0xa89247ff;
pub const PIGMENT_UNKNOWN: u32 = 0x767682ff;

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

/// Complete runtime palette for `flow-studio` chrome and canvas surfaces.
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
    pub canvas_bg: Option<u32>,
    pub canvas_grid: Option<u32>,
    pub node_bg: Option<u32>,
    pub node_border: Option<u32>,
    pub viewport_3d_bg_srgb: [u8; 3],
    pub viewport_3d_grid_srgb: [u8; 3],
}

impl StudioPalette {
    pub const fn dark() -> Self {
        Self {
            mode: StudioThemeMode::Dark,
            bg_app: 0x0e0e10ff,
            bg_panel: 0x131315ff,
            bg_surface: 0x1a1a1dff,
            bg_surface_hover: 0x222226ff,
            bg_surface_active: 0x2b2b30ff,
            bg_inset: 0x0c0c0eff,
            bg_overlay: 0x151518f5,
            bg_hud: 0x111113cc,
            border_subtle: 0x232327ff,
            border_control: 0x303036ff,
            border_strong: 0x46464eff,
            border_active: 0x52525cff,
            text_primary: 0xececefff,
            text_secondary: 0xa1a1aaff,
            text_muted: 0x6e6e77ff,
            text_disabled: 0x4a4a52ff,
            accent_invert_bg: 0xe8e8ecff,
            accent_invert_text: 0x111112ff,
            tab_active_indicator: 0xd4d4d8ff,
            slider_track: 0x242429ff,
            slider_fill: 0xb4b4bcff,
            switch_off_track: 0x26262bff,
            switch_on_track: 0x4ea877ff,
            switch_knob: 0xececefff,
            semantic_run_bg: 0x256d4cff,
            semantic_run_hover: 0x2e825bff,
            semantic_run_text: 0xf2fbf6ff,
            semantic_ok: 0x4ea877ff,
            semantic_warn: 0xc99a4eff,
            semantic_err: 0xd16969ff,
            semantic_err_bg: 0x2c1a1aff,
            semantic_err_border: 0x5c3030ff,
            semantic_err_text: 0xe8b4b4ff,
            semantic_ok_bg: 0x17241dff,
            semantic_ok_border: 0x2b4a39ff,
            semantic_modified: 0xc99a4eff,
            canvas_bg: None,
            canvas_grid: None,
            node_bg: None,
            node_border: None,
            viewport_3d_bg_srgb: [17, 17, 19],
            viewport_3d_grid_srgb: [42, 42, 48],
        }
    }

    pub const fn light() -> Self {
        Self {
            mode: StudioThemeMode::Light,
            bg_app: 0xf4f4f6ff,
            bg_panel: 0xfafafbff,
            bg_surface: 0xffffffff,
            bg_surface_hover: 0xf0f0f4ff,
            bg_surface_active: 0xe6e6ecff,
            bg_inset: 0xeeeef2ff,
            bg_overlay: 0xfffffff5,
            bg_hud: 0xfafafbcc,
            border_subtle: 0xe4e4eaff,
            border_control: 0xd4d4dcff,
            border_strong: 0xbabac4ff,
            border_active: 0x71717aff,
            text_primary: 0x18181bff,
            text_secondary: 0x52525bff,
            text_muted: 0x71717aff,
            text_disabled: 0xa1a1aaff,
            accent_invert_bg: 0x18181bff,
            accent_invert_text: 0xfafafbff,
            tab_active_indicator: 0x18181bff,
            slider_track: 0xe2e2e8ff,
            slider_fill: 0x3f3f46ff,
            switch_off_track: 0xd4d4dcff,
            switch_on_track: 0x2a8558ff,
            switch_knob: 0xffffffff,
            semantic_run_bg: 0x1e6b47ff,
            semantic_run_hover: 0x258056ff,
            semantic_run_text: 0xf5fcf8ff,
            semantic_ok: 0x2a8558ff,
            semantic_warn: 0xb57d2bff,
            semantic_err: 0xc94a4aff,
            semantic_err_bg: 0xfdeeeeff,
            semantic_err_border: 0xf2bcbcff,
            semantic_err_text: 0x8c2323ff,
            semantic_ok_bg: 0xebf7f0ff,
            semantic_ok_border: 0xb4dfc6ff,
            semantic_modified: 0xb57d2bff,
            canvas_bg: None,
            canvas_grid: None,
            node_bg: None,
            node_border: None,
            viewport_3d_bg_srgb: [238, 239, 242],
            viewport_3d_grid_srgb: [204, 206, 214],
        }
    }

    /// Apply optional host-supplied `#rrggbb` / `#rrggbbaa` color overrides.
    pub fn apply_overrides(&mut self, overrides: &Map<String, Value>) {
        let get = |k: &str| overrides.get(k).and_then(Value::as_str).and_then(parse_hex_rgba);
        if let Some(c) = get("bgApp") { self.bg_app = c; }
        if let Some(c) = get("bgPanel") { self.bg_panel = c; }
        if let Some(c) = get("bgSurface") { self.bg_surface = c; }
        if let Some(c) = get("bgSurfaceHover") { self.bg_surface_hover = c; }
        if let Some(c) = get("bgSurfaceActive") { self.bg_surface_active = c; }
        if let Some(c) = get("bgInset") { self.bg_inset = c; }
        if let Some(c) = get("bgOverlay") { self.bg_overlay = c; }
        if let Some(c) = get("borderSubtle") { self.border_subtle = c; }
        if let Some(c) = get("borderControl") { self.border_control = c; }
        if let Some(c) = get("borderStrong") { self.border_strong = c; }
        if let Some(c) = get("borderActive") { self.border_active = c; }
        if let Some(c) = get("textPrimary") { self.text_primary = c; }
        if let Some(c) = get("textSecondary") { self.text_secondary = c; }
        if let Some(c) = get("textMuted") { self.text_muted = c; }
        if let Some(c) = get("accentInvertBg") { self.accent_invert_bg = c; }
        if let Some(c) = get("accentInvertText") { self.accent_invert_text = c; }
        if let Some(c) = get("tabActiveIndicator") { self.tab_active_indicator = c; }
        if let Some(c) = get("semanticRunBg") { self.semantic_run_bg = c; }
        if let Some(c) = get("semanticRunHover") { self.semantic_run_hover = c; }
        if let Some(c) = get("canvasBg") {
            self.canvas_bg = Some(c);
            self.viewport_3d_bg_srgb = [(c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8];
        }
        if let Some(c) = get("canvasGrid") { self.canvas_grid = Some(c); }
        if let Some(c) = get("nodeBg") { self.node_bg = Some(c); }
        if let Some(c) = get("nodeBorder") { self.node_border = Some(c); }
    }

    pub fn to_graph_theme(&self) -> GraphTheme {
        let mut gt = match self.mode {
            StudioThemeMode::Dark => GraphTheme::dark(),
            StudioThemeMode::Light => GraphTheme::light(),
        };
        if let Some(c) = self.canvas_bg {
            gt.canvas_bg = rgba(c).into();
        }
        if let Some(c) = self.canvas_grid {
            gt.grid_dot = rgba(c).into();
        }
        if let Some(c) = self.node_bg {
            gt.node_bg = rgba(c).into();
        }
        if let Some(c) = self.node_border {
            gt.node_border = rgba(c).into();
        }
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

pub fn current_palette() -> StudioPalette {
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

#[cfg(target_arch = "wasm32")]
pub fn viewport_3d_bg_srgb() -> [u8; 3] {
    current_palette().viewport_3d_bg_srgb
}

#[cfg(target_arch = "wasm32")]
pub fn viewport_3d_grid_srgb() -> [u8; 3] {
    current_palette().viewport_3d_grid_srgb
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
    [to_lin(r), to_lin(g), to_lin(b), 0.42]
}
