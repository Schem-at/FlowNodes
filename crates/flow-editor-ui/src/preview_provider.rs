//! Pluggable preview provider trait and GPUI `RenderImage` conversion helpers.
//!
//! Turning blocks into something drawn is a capability supplied by the host:
//! - Website / desktop host supplies `MesherPreviewProvider` (wrapping `nucleation` +
//!   `schematic-mesher` + WebGL2/wgpu).
//! - In-game host supplies `MinecraftPreviewProvider` (world Litematica/WorldEdit placement
//!   and/or Minecraft offscreen panel renders).

use std::sync::Arc;

use flow_editor_core::preview::{
    BuildId, BuildSource, BuildSummary, PreviewCapabilities, PreviewError, PreviewPixelFormat,
    PreviewPixels, PreviewRequest,
};
use gpui::RenderImage;
use image::{Frame, RgbaImage};

/// Rendered offscreen preview frame ready to paint in a GPUI panel or graph node card.
#[derive(Clone)]
pub struct PreviewFrame {
    pub request_id: u64,
    pub width: u32,
    pub height: u32,
    pub image: Arc<RenderImage>,
}

/// Convert a tight BGRA8 buffer (`width * height * 4`) directly into a GPUI `Arc<RenderImage>`
/// with zero channel swapping.
pub fn bgra_to_render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 || bgra.len() != (width as usize * height as usize * 4) {
        return None;
    }
    let img = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

/// Convert a tight RGBA8 buffer (`width * height * 4`) into a GPUI `Arc<RenderImage>`.
///
/// GPUI's Metal/Blade/OpenGL `RenderImage` expects BGRA byte order, so we swap R and B once.
pub fn rgba_to_render_image(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 || rgba.len() != (width as usize * height as usize * 4) {
        return None;
    }
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    bgra_to_render_image(width, height, rgba)
}

/// Convert a [`PreviewPixels`] buffer into a GPUI [`RenderImage`].
pub fn pixels_to_render_image(pixels: PreviewPixels) -> Option<Arc<RenderImage>> {
    match pixels.format {
        PreviewPixelFormat::Bgra8 => bgra_to_render_image(pixels.width, pixels.height, pixels.data),
        PreviewPixelFormat::Rgba8 => rgba_to_render_image(pixels.width, pixels.height, pixels.data),
    }
}

/// Host-supplied plug-in capability for showing a build in the world and/or rendering it to an
/// image inside an editor panel.
pub trait PreviewProvider: Send + Sync {
    /// Advertise which preview capabilities this host supports so the editor hides unsupported
    /// controls cleanly.
    fn capabilities(&self) -> PreviewCapabilities;

    /// Register or replace a build with the host renderer, returning lightweight metadata.
    fn load_build(
        &self,
        _build_id: BuildId,
        _source: BuildSource,
    ) -> Result<BuildSummary, PreviewError> {
        Err(PreviewError::Unsupported)
    }

    /// Release GPU/mesh/offscreen resources held for `build_id`.
    fn release_build(&self, _build_id: BuildId) {}

    /// Display `build_id` in the live Minecraft world (Litematica placement / WorldEdit clipboard).
    fn show_in_world(&self, _build_id: BuildId) -> Result<(), PreviewError> {
        Err(PreviewError::Unsupported)
    }

    /// Render a build at the requested pixel size and camera for a node thumbnail or preview panel.
    ///
    /// Hosts that only preview in-world (such as Thin Slice 1) return `Err(PreviewError::Unsupported)`
    /// and the editor cleanly omits the picture slot.
    fn render_preview(&self, _request: PreviewRequest) -> Result<PreviewFrame, PreviewError> {
        Err(PreviewError::Unsupported)
    }
}

/// No-op preview provider used in headless tests or hosts without preview rendering.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopPreviewProvider;

impl PreviewProvider for NoopPreviewProvider {
    fn capabilities(&self) -> PreviewCapabilities {
        PreviewCapabilities::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_editor_core::preview::PreviewCamera;

    #[test]
    fn rgba_and_bgra_conversions_validate_dimensions() {
        assert!(rgba_to_render_image(0, 4, vec![]).is_none());
        assert!(bgra_to_render_image(2, 2, vec![0; 12]).is_none());
        let ok = rgba_to_render_image(2, 2, vec![255; 16]);
        assert!(ok.is_some());
        let ok_bgra = pixels_to_render_image(PreviewPixels {
            width: 2,
            height: 2,
            format: PreviewPixelFormat::Bgra8,
            data: vec![128; 16],
        });
        assert!(ok_bgra.is_some());
    }

    #[test]
    fn noop_provider_reports_unsupported_cleanly() {
        let p = NoopPreviewProvider;
        assert!(!p.capabilities().panel_images);
        assert!(!p.capabilities().world_preview);
        assert_eq!(
            p.render_preview(PreviewRequest::panel(
                BuildId(1),
                1,
                400,
                300,
                PreviewCamera::perspective(),
                false,
            ))
            .err(),
            Some(PreviewError::Unsupported)
        );
    }
}
