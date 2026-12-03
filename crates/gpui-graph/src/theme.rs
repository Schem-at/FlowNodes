use gpui::{Hsla, SharedString, rgba};

/// Visual palette and layout tokens for `gpui-graph`.
#[derive(Clone, Debug)]
pub struct GraphTheme {
    pub canvas_bg: Hsla,
    pub grid_dot: Hsla,
    pub grid_dot_major: Hsla,
    pub node_bg: Hsla,
    pub node_header_bg: Hsla,
    pub node_border: Hsla,
    pub node_selected_border: Hsla,
    pub node_text: Hsla,
    pub node_muted_text: Hsla,
    pub wire_default: Hsla,
    pub wire_selected: Hsla,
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
    /// Understated neutral charcoal studio theme (Zed / Linear / Houdini craft aesthetic).
    pub fn dark() -> Self {
        Self {
            canvas_bg: rgba(0x111112ff).into(),
            grid_dot: rgba(0x222226ff).into(),
            grid_dot_major: rgba(0x303036ff).into(),
            node_bg: rgba(0x18181af4).into(),
            node_header_bg: rgba(0x1f1f22ff).into(),
            node_border: rgba(0x2a2a2eff).into(),
            node_selected_border: rgba(0xd4d4d8ff).into(),
            node_text: rgba(0xececefff).into(),
            node_muted_text: rgba(0x8a8a93ff).into(),
            wire_default: rgba(0x5e5e66ff).into(),
            wire_selected: rgba(0xe4e4e7ff).into(),
            wire_invalid: rgba(0xd16969ff).into(),
            wire_cut_line: rgba(0xd16969ee).into(),
            port_default: rgba(0x787882ff).into(),
            port_ring: rgba(0x141416ff).into(),
            marquee_fill: rgba(0xffffff0e).into(),
            marquee_border: rgba(0xa1a1aa80).into(),
            frame_bg: rgba(0x1a1a1d55).into(),
            frame_border: rgba(0x32323888).into(),
            reroute_fill: rgba(0x2a2a2fff).into(),
            status_ok: rgba(0x4ea877ff).into(),
            status_running: rgba(0xc99a4eff).into(),
            status_error: rgba(0xd16969ff).into(),
            status_pruned: rgba(0x5c5c64ff).into(),
            grid_spacing: 24.0,
            font_family: None,
            mono_font_family: None,
        }
    }

    /// Clean neutral daylight studio theme matching OpenSchematic / Linear light surfaces.
    pub fn light() -> Self {
        Self {
            canvas_bg: rgba(0xf4f4f6ff).into(),
            grid_dot: rgba(0xdcdcdeff).into(),
            grid_dot_major: rgba(0xc4c4caff).into(),
            node_bg: rgba(0xffffffff).into(),
            node_header_bg: rgba(0xf7f7f9ff).into(),
            node_border: rgba(0xdedee4ff).into(),
            node_selected_border: rgba(0x18181bff).into(),
            node_text: rgba(0x18181bff).into(),
            node_muted_text: rgba(0x6b6b76ff).into(),
            wire_default: rgba(0x8e8e98ff).into(),
            wire_selected: rgba(0x18181bff).into(),
            wire_invalid: rgba(0xc94a4aff).into(),
            wire_cut_line: rgba(0xc94a4aee).into(),
            port_default: rgba(0x7a7a85ff).into(),
            port_ring: rgba(0xffffffff).into(),
            marquee_fill: rgba(0x18181b10).into(),
            marquee_border: rgba(0x52525b88).into(),
            frame_bg: rgba(0xeaeaef66).into(),
            frame_border: rgba(0xcacad2aa).into(),
            reroute_fill: rgba(0xe6e6ecff).into(),
            status_ok: rgba(0x2a8558ff).into(),
            status_running: rgba(0xb57d2bff).into(),
            status_error: rgba(0xc94a4aff).into(),
            status_pruned: rgba(0x9a9aa4ff).into(),
            grid_spacing: 24.0,
            font_family: None,
            mono_font_family: None,
        }
    }
}
