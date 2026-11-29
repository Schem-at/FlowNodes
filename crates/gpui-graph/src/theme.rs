use gpui::{Hsla, rgba};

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
    pub grid_spacing: f32,
}

impl Default for GraphTheme {
    fn default() -> Self {
        Self::dark()
    }
}

impl GraphTheme {
    pub fn dark() -> Self {
        Self {
            canvas_bg: rgba(0x111318ff).into(),
            grid_dot: rgba(0x2b3140ff).into(),
            grid_dot_major: rgba(0x3f475cff).into(),
            node_bg: rgba(0x1a1e27ee).into(),
            node_header_bg: rgba(0x232938ff).into(),
            node_border: rgba(0x323a4dff).into(),
            node_selected_border: rgba(0x60a5faff).into(),
            node_text: rgba(0xe5e7ebff).into(),
            node_muted_text: rgba(0x94a3b8ff).into(),
            wire_default: rgba(0x7c8ea6ff).into(),
            wire_selected: rgba(0x60a5faff).into(),
            wire_invalid: rgba(0xf87171ff).into(),
            wire_cut_line: rgba(0xef4444ee).into(),
            port_default: rgba(0x94a3b8ff).into(),
            port_ring: rgba(0x0f1218ff).into(),
            marquee_fill: rgba(0x3b82f626).into(),
            marquee_border: rgba(0x60a5facc).into(),
            frame_bg: rgba(0x1e253655).into(),
            frame_border: rgba(0x47556988).into(),
            reroute_fill: rgba(0x334155ff).into(),
            grid_spacing: 24.0,
        }
    }
}
