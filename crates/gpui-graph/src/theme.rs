use gpui::{Hsla, SharedString, rgba};

/// Visual palette and layout tokens for `gpui-graph`.
///
/// Defaults match the OpenSchematic Artisan design system (flat tiles, 1px hairlines,
/// tone-only wells, 18px subtle dot grid, OpenMono typography, Laravel red accent).
#[derive(Clone, Debug)]
pub struct GraphTheme {
    pub canvas_bg: Hsla,
    pub grid_dot: Hsla,
    pub grid_dot_major: Hsla,
    pub node_bg: Hsla,
    pub node_header_bg: Hsla,
    pub node_border: Hsla,
    pub node_hover_border: Hsla,
    pub node_selected_border: Hsla,
    pub node_text: Hsla,
    pub node_muted_text: Hsla,
    pub well_bg: Hsla,
    pub well_border: Hsla,
    pub hud_bg: Hsla,
    pub error_bg: Hsla,
    pub error_text: Hsla,
    pub wire_default: Hsla,
    pub wire_selected: Hsla,
    pub wire_live: Hsla,
    pub wire_invalid: Hsla,
    pub wire_cut_line: Hsla,
    pub port_default: Hsla,
    pub port_ring: Hsla,
    pub marquee_fill: Hsla,
    pub marquee_border: Hsla,
    pub frame_bg: Hsla,
    pub frame_border: Hsla,
    pub reroute_fill: Hsla,
    pub status_ok: Hsla,
    pub status_running: Hsla,
    pub status_error: Hsla,
    pub status_pruned: Hsla,
    pub grid_spacing: f32,
    pub font_family: Option<SharedString>,
    pub mono_font_family: Option<SharedString>,
}

impl Default for GraphTheme {
    fn default() -> Self {
        Self::dark()
    }
}

impl GraphTheme {
    /// OpenSchematic Artisan dark theme (`#0a0a0a` page, `#161615` surface, `#2a2a27` hairline, `#ff4d26` accent).
    pub fn dark() -> Self {
        Self {
            canvas_bg: rgba(0x0a0a0aff).into(),
            grid_dot: rgba(0xededec14).into(),
            grid_dot_major: rgba(0xededec24).into(),
            node_bg: rgba(0x161615ff).into(),
            node_header_bg: rgba(0x161615ff).into(),
            node_border: rgba(0x2a2a27ff).into(),
            node_hover_border: rgba(0x3e3e3aff).into(),
            node_selected_border: rgba(0xededecff).into(),
            node_text: rgba(0xededecff).into(),
            node_muted_text: rgba(0x8a8983ff).into(),
            well_bg: rgba(0x1f1f1dff).into(),
            well_border: rgba(0x3e3e3aff).into(),
            hud_bg: rgba(0x161615ee).into(),
            error_bg: rgba(0x2a120cf5).into(),
            error_text: rgba(0xff7b6bff).into(),
            wire_default: rgba(0x3e3e3aff).into(),
            wire_selected: rgba(0xededecff).into(),
            wire_live: rgba(0xff4d26ff).into(),
            wire_invalid: rgba(0xff7b6bff).into(),
            wire_cut_line: rgba(0xff7b6bee).into(),
            port_default: rgba(0x8a8983ff).into(),
            port_ring: rgba(0x161615ff).into(),
            marquee_fill: rgba(0xededec0c).into(),
            marquee_border: rgba(0xededec66).into(),
            frame_bg: rgba(0x16161588).into(),
            frame_border: rgba(0x3e3e3aaa).into(),
            reroute_fill: rgba(0x3e3e3aff).into(),
            status_ok: rgba(0x6fcf9aff).into(),
            status_running: rgba(0xff4d26ff).into(),
            status_error: rgba(0xff7b6bff).into(),
            status_pruned: rgba(0x75746eff).into(),
            grid_spacing: 18.0,
            font_family: None,
            mono_font_family: None,
        }
    }

    /// OpenSchematic Artisan light theme (`#fdfdfc` page, `#ffffff` surface, `#e3e3e0` hairline, `#f53003` accent).
    pub fn light() -> Self {
        Self {
            canvas_bg: rgba(0xfdfdfcff).into(),
            grid_dot: rgba(0x1b1b1817).into(),
            grid_dot_major: rgba(0x1b1b1829).into(),
            node_bg: rgba(0xffffffff).into(),
            node_header_bg: rgba(0xffffffff).into(),
            node_border: rgba(0xe3e3e0ff).into(),
            node_hover_border: rgba(0xcfcfcaff).into(),
            node_selected_border: rgba(0x1b1b18ff).into(),
            node_text: rgba(0x1b1b18ff).into(),
            node_muted_text: rgba(0x706f6cff).into(),
            well_bg: rgba(0xf7f7f5ff).into(),
            well_border: rgba(0xcfcfcaff).into(),
            hud_bg: rgba(0xfffffff0).into(),
            error_bg: rgba(0xfff1ecf8).into(),
            error_text: rgba(0xb42318ff).into(),
            wire_default: rgba(0xcfcfcaff).into(),
            wire_selected: rgba(0x1b1b18ff).into(),
            wire_live: rgba(0xf53003ff).into(),
            wire_invalid: rgba(0xb42318ff).into(),
            wire_cut_line: rgba(0xb42318ee).into(),
            port_default: rgba(0x706f6cff).into(),
            port_ring: rgba(0xffffffff).into(),
            marquee_fill: rgba(0x1b1b180e).into(),
            marquee_border: rgba(0x1b1b1866).into(),
            frame_bg: rgba(0xf7f7f588).into(),
            frame_border: rgba(0xcfcfcaaa).into(),
            reroute_fill: rgba(0xcfcfcaff).into(),
            status_ok: rgba(0x1a6e44ff).into(),
            status_running: rgba(0xf53003ff).into(),
            status_error: rgba(0xb42318ff).into(),
            status_pruned: rgba(0xa1a09aff).into(),
            grid_spacing: 18.0,
            font_family: None,
            mono_font_family: None,
        }
    }
}
