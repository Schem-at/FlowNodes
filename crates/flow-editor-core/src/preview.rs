//! Host-agnostic plug-in preview contract types.
//!
//! Turning blocks into something drawn is a capability supplied by the host:
//! - On the website / desktop, the host supplies FlowNodes' mesher (`MesherPreviewProvider`).
//! - In game, the host supplies Minecraft's own block renderer (world placement and/or
//!   offscreen image renders for node thumbnails and preview panels).
//!
//! Neither `flow-editor-core` nor `flow-editor-ui` links a 3D mesher.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

/// Stable identifier for a build handed from the editor to a preview provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BuildId(pub u64);

/// How the editor hands a build to a host preview provider.
#[derive(Clone, Debug)]
pub enum BuildSource {
    /// Path to an exported schematic artifact on disk (preferred in game so large
    /// builds are not copied across FFI boundaries).
    ArtifactPath { path: PathBuf, format: String },
    /// Raw encoded schematic bytes (`.litematic`, `.schem`, `.nbt`, etc.).
    Bytes {
        bytes: Arc<Vec<u8>>,
        format: String,
    },
    /// Opaque host-managed handle (e.g. a connector placement or runner artifact ID).
    HostHandle(String),
}

/// Top block entry in a build's palette breakdown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaletteStat {
    pub block_id: String,
    pub display_name: String,
    pub count: usize,
    pub rgb: [u8; 3],
}

impl PaletteStat {
    pub fn swatch_rgba(&self) -> u32 {
        ((self.rgb[0] as u32) << 24)
            | ((self.rgb[1] as u32) << 16)
            | ((self.rgb[2] as u32) << 8)
            | 0xff
    }
}

/// Lightweight build summary displayed in cards and inspectors independent of 3D rendering.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildSummary {
    pub dims: [i32; 3],
    pub min_y: i32,
    pub voxel_count: usize,
    pub unique_blocks: usize,
    pub palette_top: Vec<PaletteStat>,
}

impl BuildSummary {
    pub fn short_label(&self) -> String {
        format!(
            "{}×{}×{} • {} blocks",
            self.dims[0], self.dims[1], self.dims[2], self.voxel_count
        )
    }

    pub fn diag(&self) -> f32 {
        let dx = self.dims[0].max(1) as f32;
        let dy = self.dims[1].max(1) as f32;
        let dz = self.dims[2].max(1) as f32;
        (dx * dx + dy * dy + dz * dz).sqrt().max(1.0)
    }
}

/// Projection mode for offscreen / panel preview rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreviewProjection {
    #[default]
    Perspective,
    Orthographic,
}

/// Camera description passed from editor panels to a host `PreviewProvider`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewCamera {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub zoom: f32,
    pub pan: [f32; 3],
    pub projection: PreviewProjection,
    /// Optional Y-slice height limit (hide blocks above this Y when supported).
    pub y_slice: Option<i32>,
    pub show_grid: bool,
}

impl PreviewCamera {
    pub fn perspective() -> Self {
        Self {
            yaw_deg: 42.0,
            pitch_deg: 28.0,
            zoom: 1.05,
            pan: [0.0; 3],
            projection: PreviewProjection::Perspective,
            y_slice: None,
            show_grid: true,
        }
    }

    pub fn isometric() -> Self {
        Self {
            yaw_deg: 45.0,
            pitch_deg: 35.264,
            zoom: 1.05,
            pan: [0.0; 3],
            projection: PreviewProjection::Orthographic,
            y_slice: None,
            show_grid: true,
        }
    }

    pub fn front() -> Self {
        Self {
            yaw_deg: 0.0,
            pitch_deg: 8.0,
            zoom: 1.05,
            pan: [0.0; 3],
            projection: PreviewProjection::Perspective,
            y_slice: None,
            show_grid: true,
        }
    }

    pub fn top_down() -> Self {
        Self {
            yaw_deg: 0.0,
            pitch_deg: 85.0,
            zoom: 1.05,
            pan: [0.0; 3],
            projection: PreviewProjection::Orthographic,
            y_slice: None,
            show_grid: true,
        }
    }
}

impl Default for PreviewCamera {
    fn default() -> Self {
        Self::perspective()
    }
}

/// What preview features a host supports; the editor hides unsupported controls cleanly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewCapabilities {
    /// Host can place/update the build in the live Minecraft world (Litematica / WorldEdit).
    pub world_preview: bool,
    /// Host can render offscreen images for node thumbnails and preview panels.
    pub panel_images: bool,
    /// Host supports interactive orbit drag inside a panel (coalesced ~15–20 Hz or live canvas).
    pub interactive_orbit: bool,
    /// Host supports Y-layer slicing (`PreviewCamera::y_slice`).
    pub y_slice: bool,
    /// Host supports first-person fly-through inside a preview panel (website/desktop).
    pub first_person: bool,
}

/// Pixel byte order of an offscreen rendered preview frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreviewPixelFormat {
    /// Native GPUI `RenderImage` order (zero byte-swap on upload).
    Bgra8,
    /// Standard RGBA8 (editor swaps R/B once when wrapping into `RenderImage`).
    Rgba8,
}

/// Request from the editor to render a build at a target size and camera.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewRequest {
    pub build_id: BuildId,
    /// Monotonic request ID for latest-request-wins cancellation on orbit/resize.
    pub request_id: u64,
    pub width: u32,
    pub height: u32,
    pub camera: PreviewCamera,
    /// True during interactive drag so a host may render a faster half-res draft.
    pub draft: bool,
}

impl PreviewRequest {
    /// Standard node-card thumbnail request (`240×150` logical, scaled up to `480×300`).
    pub fn node_thumbnail(build_id: BuildId, request_id: u64, scale_factor: f32) -> Self {
        let scale = scale_factor.clamp(1.0, 2.0);
        Self {
            build_id,
            request_id,
            width: ((240.0 * scale).round() as u32).clamp(120, 480),
            height: ((150.0 * scale).round() as u32).clamp(75, 300),
            camera: PreviewCamera::isometric(),
            draft: false,
        }
    }

    /// Standard output / inspect panel request, clamped to `[320×200 .. 1280×800]`.
    pub fn panel(
        build_id: BuildId,
        request_id: u64,
        width: u32,
        height: u32,
        camera: PreviewCamera,
        draft: bool,
    ) -> Self {
        Self {
            build_id,
            request_id,
            width: width.clamp(320, 1280),
            height: height.clamp(200, 800),
            camera,
            draft,
        }
    }
}

/// Raw pixel buffer returned by a host preview provider.
#[derive(Clone, Debug)]
pub struct PreviewPixels {
    pub width: u32,
    pub height: u32,
    pub format: PreviewPixelFormat,
    pub data: Vec<u8>,
}

impl PreviewPixels {
    pub fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.data.len() == (self.width as usize) * (self.height as usize) * 4
    }
}

/// Errors returned by a host preview provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewError {
    /// This host does not implement offscreen panel images (or world preview).
    Unsupported,
    /// The request was superseded by a newer camera/resize request.
    Cancelled,
    /// Build ID was not loaded or has already been released.
    NotFound(BuildId),
    /// Host-side render or decode failure.
    Failed(String),
}

impl std::fmt::Display for PreviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => write!(f, "preview operation unsupported by host"),
            Self::Cancelled => write!(f, "preview request cancelled"),
            Self::NotFound(id) => write!(f, "preview build {} not found", id.0),
            Self::Failed(msg) => write!(f, "preview failed: {msg}"),
        }
    }
}

impl std::error::Error for PreviewError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_requests_clamp_to_contract_bounds() {
        let thumb_1x = PreviewRequest::node_thumbnail(BuildId(1), 1, 1.0);
        assert_eq!((thumb_1x.width, thumb_1x.height), (240, 150));

        let thumb_hi = PreviewRequest::node_thumbnail(BuildId(1), 2, 3.0);
        assert_eq!((thumb_hi.width, thumb_hi.height), (480, 300));

        let small = PreviewRequest::panel(BuildId(1), 3, 50, 40, PreviewCamera::perspective(), false);
        assert_eq!((small.width, small.height), (320, 200));

        let huge =
            PreviewRequest::panel(BuildId(1), 4, 4000, 3000, PreviewCamera::perspective(), false);
        assert_eq!((huge.width, huge.height), (1280, 800));
    }
}
