use anyhow::{Result, bail};
use gpui::RenderImage;
use std::sync::Arc;

use crate::viewers::rgba_to_render_image;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridColormap {
    Terrain,
    Viridis,
    Grayscale,
}

impl GridColormap {
    pub fn label(self) -> &'static str {
        match self {
            GridColormap::Terrain => "Terrain",
            GridColormap::Viridis => "Viridis",
            GridColormap::Grayscale => "Grayscale",
        }
    }

    pub fn sample(self, t: f32) -> [u8; 3] {
        let t = t.clamp(0.0, 1.0);
        match self {
            GridColormap::Grayscale => {
                let v = (t * 255.0).round() as u8;
                [v, v, v]
            }
            GridColormap::Viridis => lerp_stops(
                t,
                &[
                    (0.0, [68, 1, 84]),
                    (0.25, [59, 82, 139]),
                    (0.50, [33, 145, 140]),
                    (0.75, [94, 201, 98]),
                    (1.0, [253, 231, 37]),
                ],
            ),
            GridColormap::Terrain => lerp_stops(
                t,
                &[
                    (0.0, [20, 62, 128]),
                    (0.22, [38, 118, 168]),
                    (0.32, [214, 198, 134]),
                    (0.55, [76, 152, 74]),
                    (0.78, [126, 118, 108]),
                    (1.0, [242, 246, 250]),
                ],
            ),
        }
    }
}

fn lerp_stops(t: f32, stops: &[(f32, [u8; 3])]) -> [u8; 3] {
    for w in stops.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = if (t1 - t0).abs() < 1e-6 {
                0.0
            } else {
                ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
            };
            return [
                (c0[0] as f32 + (c1[0] as f32 - c0[0] as f32) * f).round() as u8,
                (c0[1] as f32 + (c1[1] as f32 - c0[1] as f32) * f).round() as u8,
                (c0[2] as f32 + (c1[2] as f32 - c0[2] as f32) * f).round() as u8,
            ];
        }
    }
    stops.last().map(|s| s.1).unwrap_or([0, 0, 0])
}

/// Decoded `NGRD` float32 2D grid / heightmap.
pub struct DecodedGrid {
    pub width: u32,
    pub height: u32,
    pub samples: Vec<f32>,
    pub min_val: f32,
    pub max_val: f32,
    pub mean_val: f32,
    pub raw_bytes: Arc<Vec<u8>>,
    pub thumbnail: Option<Arc<RenderImage>>,
}

impl DecodedGrid {
    /// Parse Flow/Nucleation `"NGRD"` binary format:
    /// `[0..4]: "NGRD", [4..8]: width u32 LE, [8..12]: height u32 LE, [12..]: f32 LE samples`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 12 || &bytes[0..4] != b"NGRD" {
            bail!("Invalid NGRD header");
        }
        let width = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let height = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let count = width as usize * height as usize;
        if bytes.len() < 12 + count * 4 {
            bail!("Truncated NGRD payload for {width}x{height} grid");
        }

        let mut samples = Vec::with_capacity(count);
        let mut min_val = f32::INFINITY;
        let mut max_val = f32::NEG_INFINITY;
        let mut sum = 0.0f64;
        let mut finite = 0usize;

        for i in 0..count {
            let off = 12 + i * 4;
            let v = f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
            if v.is_finite() {
                min_val = min_val.min(v);
                max_val = max_val.max(v);
                sum += v as f64;
                finite += 1;
            }
            samples.push(v);
        }
        if finite == 0 {
            min_val = 0.0;
            max_val = 1.0;
        }
        let mean_val = if finite > 0 {
            (sum / finite as f64) as f32
        } else {
            0.0
        };

        let mut grid = Self {
            width,
            height,
            samples,
            min_val,
            max_val,
            mean_val,
            raw_bytes: Arc::new(bytes.to_vec()),
            thumbnail: None,
        };
        grid.thumbnail = grid.render_image(GridColormap::Terrain);
        Ok(grid)
    }

    pub fn render_image(&self, cmap: GridColormap) -> Option<Arc<RenderImage>> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        let range = (self.max_val - self.min_val).max(1e-6);
        let mut rgba = Vec::with_capacity(self.samples.len() * 4);
        for &v in &self.samples {
            let [r, g, b] = if v.is_finite() {
                cmap.sample((v - self.min_val) / range)
            } else {
                [24, 24, 32]
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        rgba_to_render_image(self.width, self.height, rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_and_colormaps_ngrd_heightmap() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"NGRD");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        for i in 0..12 {
            bytes.extend_from_slice(&(i as f32 * 2.0).to_le_bytes());
        }
        let grid = DecodedGrid::from_bytes(&bytes).unwrap();
        assert_eq!(grid.width, 4);
        assert_eq!(grid.height, 3);
        assert!((grid.min_val - 0.0).abs() < 1e-5);
        assert!((grid.max_val - 22.0).abs() < 1e-5);
        assert!(grid.thumbnail.is_some());
        assert!(grid.render_image(GridColormap::Viridis).is_some());
    }
}
