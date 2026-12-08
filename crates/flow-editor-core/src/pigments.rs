//! OpenSchematic data-marker pigment constants (RGBA8 `0xRRGGBBAA`).
//!
//! Kept in `flow-editor-core` so flow documents and port types carry canonical colors
//! without depending on GPUI or any theme runtime.

pub const PIGMENT_NUMBER: u32 = 0xf0a800ff;    // data-2 amber (scalars, numbers, vec3)
pub const PIGMENT_STRING: u32 = 0xee9aabff;    // data-3 rose (strings, booleans, outputs)
pub const PIGMENT_BOOLEAN: u32 = 0xee9aabff;   // data-3 rose
pub const PIGMENT_ENUM: u32 = 0xf0a800ff;      // data-2 amber
pub const PIGMENT_BLOCK: u32 = 0xff9e85ff;     // data-5 salmon (3D / spatial / materials)
pub const PIGMENT_SCHEMATIC: u32 = 0xff9e85ff; // data-5 salmon (schematics, code/builds)
pub const PIGMENT_IMAGE: u32 = 0xff9e85ff;     // data-5 salmon (images, files)
pub const PIGMENT_GRID: u32 = 0xff9e85ff;      // data-5 salmon (terrain, grids)
pub const PIGMENT_NATIVE: u32 = 0xff9e85ff;    // data-5 salmon (SDF fields, native)
pub const PIGMENT_VEC3: u32 = 0xf0a800ff;      // data-2 amber
pub const PIGMENT_LIST: u32 = 0x8a8983ff;      // data-4 stone (structured collections)
pub const PIGMENT_OBJECT: u32 = 0x8a8983ff;    // data-4 stone (objects, bundles)
pub const PIGMENT_UNKNOWN: u32 = 0x75746eff;   // data-6 muted stone
