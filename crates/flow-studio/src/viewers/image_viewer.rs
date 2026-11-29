use anyhow::{Result, anyhow};
use gpui::RenderImage;
use std::sync::Arc;

use crate::viewers::rgba_to_render_image;

pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub format_label: String,
    pub byte_len: usize,
    pub raw_bytes: Arc<Vec<u8>>,
    pub render_image: Arc<RenderImage>,
}

impl DecodedImage {
    pub fn from_bytes(bytes: &[u8], ext_hint: &str) -> Result<Self> {
        let dyn_img = image::load_from_memory(bytes)
            .map_err(|e| anyhow!("Failed to decode image: {e}"))?;
        let rgba = dyn_img.to_rgba8();
        let (width, height) = rgba.dimensions();
        let render_image = rgba_to_render_image(width, height, rgba.into_raw())
            .ok_or_else(|| anyhow!("Empty image dimensions"))?;
        let format_label = if ext_hint.is_empty() {
            "IMG".to_owned()
        } else {
            ext_hint.to_uppercase()
        };
        Ok(Self {
            width,
            height,
            format_label,
            byte_len: bytes.len(),
            raw_bytes: Arc::new(bytes.to_vec()),
            render_image,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageEncoder, RgbaImage};

    #[test]
    fn decodes_png_into_render_image() {
        let mut img = RgbaImage::new(8, 6);
        for p in img.pixels_mut() {
            *p = image::Rgba([40, 180, 250, 255]);
        }
        let mut png_bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png_bytes)
            .write_image(&img, 8, 6, image::ExtendedColorType::Rgba8)
            .unwrap();

        let decoded = DecodedImage::from_bytes(&png_bytes, "png").unwrap();
        assert_eq!(decoded.width, 8);
        assert_eq!(decoded.height, 6);
        assert_eq!(decoded.format_label, "PNG");
    }
}
