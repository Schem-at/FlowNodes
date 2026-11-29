//! Centralized neutral studio design tokens for `flow-studio`.
//!
//! Avoids blue-tinted Tailwind slates and saturated neon pills in favor of a calm,
//! obsidian/charcoal craft palette with desaturated pigments reserved for semantic
//! meaning (port/wire types, execution status, and Minecraft block swatches).

// --- Neutral Chrome Surfaces ---
pub const BG_APP: u32 = 0x0e0e10ff;
pub const BG_PANEL: u32 = 0x131315ff;
pub const BG_SURFACE: u32 = 0x1a1a1dff;
pub const BG_SURFACE_HOVER: u32 = 0x222226ff;
pub const BG_SURFACE_ACTIVE: u32 = 0x2b2b30ff;
pub const BG_INSET: u32 = 0x0c0c0eff;
pub const BG_OVERLAY: u32 = 0x151518f5;
pub const BG_HUD: u32 = 0x111113cc;

// --- Hairline Borders ---
pub const BORDER_SUBTLE: u32 = 0x232327ff;
pub const BORDER_CONTROL: u32 = 0x303036ff;
pub const BORDER_STRONG: u32 = 0x46464eff;
pub const BORDER_ACTIVE: u32 = 0x52525cff;

// --- Typography ---
pub const FONT_SANS: &str = "Geist";
pub const FONT_MONO: &str = "Geist Mono";

pub const TEXT_PRIMARY: u32 = 0xececefff;
pub const TEXT_SECONDARY: u32 = 0xa1a1aaff;
pub const TEXT_MUTED: u32 = 0x6e6e77ff;
pub const TEXT_DISABLED: u32 = 0x4a4a52ff;

// --- Crisp Monochrome Primary / Inverted Controls ---
pub const ACCENT_INVERT_BG: u32 = 0xe8e8ecff;
pub const ACCENT_INVERT_TEXT: u32 = 0x111112ff;
pub const TAB_ACTIVE_INDICATOR: u32 = 0xd4d4d8ff;

// --- Sliders & Switches ---
pub const SLIDER_TRACK: u32 = 0x242429ff;
pub const SLIDER_FILL: u32 = 0xb4b4bcff;
pub const SWITCH_OFF_TRACK: u32 = 0x26262bff;
pub const SWITCH_ON_TRACK: u32 = 0x4ea877ff;
pub const SWITCH_KNOB: u32 = 0xececefff;

// --- Semantic Accents (restrained, never neon) ---
pub const SEMANTIC_RUN_BG: u32 = 0x256d4cff;
pub const SEMANTIC_RUN_HOVER: u32 = 0x2e825bff;
pub const SEMANTIC_RUN_TEXT: u32 = 0xf2fbf6ff;
pub const SEMANTIC_OK: u32 = 0x4ea877ff;
pub const SEMANTIC_WARN: u32 = 0xc99a4eff;
pub const SEMANTIC_ERR: u32 = 0xd16969ff;
pub const SEMANTIC_ERR_BG: u32 = 0x2c1a1aff;
pub const SEMANTIC_ERR_BORDER: u32 = 0x5c3030ff;
pub const SEMANTIC_ERR_TEXT: u32 = 0xe8b4b4ff;
pub const SEMANTIC_OK_BG: u32 = 0x17241dff;
pub const SEMANTIC_OK_BORDER: u32 = 0x2b4a39ff;
pub const SEMANTIC_MODIFIED: u32 = 0xc99a4eff;

// --- Desaturated Studio Pigments (port/wire types & subtle node accents) ---
pub const PIGMENT_NUMBER: u32 = 0x6e9bc2ff;
pub const PIGMENT_STRING: u32 = 0x6ba382ff;
pub const PIGMENT_BOOLEAN: u32 = 0xb8768cff;
pub const PIGMENT_ENUM: u32 = 0xc29b5bff;
pub const PIGMENT_BLOCK: u32 = 0xc2845bff;
pub const PIGMENT_SCHEMATIC: u32 = 0x9584bfff;
pub const PIGMENT_IMAGE: u32 = 0x5e9e9aff;
pub const PIGMENT_GRID: u32 = 0x4ea898ff;
pub const PIGMENT_NATIVE: u32 = 0x9f7db5ff;
pub const PIGMENT_VEC3: u32 = 0x768ec2ff;
pub const PIGMENT_LIST: u32 = 0x7b84b8ff;
pub const PIGMENT_OBJECT: u32 = 0xb8a45cff;
pub const PIGMENT_UNKNOWN: u32 = 0x7a7a84ff;

// --- 3D Schematic Studio Viewport Backdrop ---
#[cfg(not(target_arch = "wasm32"))]
pub const VIEWPORT_3D_BG_LINEAR: [f32; 4] = [0.0056, 0.0056, 0.0065, 1.0]; // ~#111113 in sRGB
#[cfg(not(target_arch = "wasm32"))]
pub const VIEWPORT_3D_GRID_LINEAR: [f32; 4] = [0.22, 0.22, 0.25, 0.42];
#[cfg(target_arch = "wasm32")]
pub const VIEWPORT_3D_BG_SRGB: [u8; 3] = [17, 17, 19]; // #111113
#[cfg(target_arch = "wasm32")]
pub const VIEWPORT_3D_GRID_SRGB: [u8; 3] = [42, 42, 48]; // #2a2a30
