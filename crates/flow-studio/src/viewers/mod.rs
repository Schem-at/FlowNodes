pub mod data;
pub mod grid;
pub mod image_viewer;
pub mod panel;
pub mod schematic;
#[cfg(target_arch = "wasm32")]
pub mod webgl_viewport;

use anyhow::Result;
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use serde_json::Value;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::sync::Arc;

use crate::viewers::grid::DecodedGrid;
use crate::viewers::image_viewer::DecodedImage;
use crate::viewers::schematic::SchematicModel;

/// Convert a tight RGBA8 buffer (`width * height * 4`) into a GPUI `Arc<RenderImage>`.
///
/// GPUI's Metal/Blade `RenderImage` expects BGRA byte order, so we swap R and B channels here once.
pub fn rgba_to_render_image(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 || rgba.len() != (width as usize * height as usize * 4) {
        return None;
    }
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2); // RGBA -> BGRA
    }
    let img = RgbaImage::from_raw(width, height, rgba)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

/// Typed, pre-decoded live viewer payload for flow outputs, trace nodes, and file inputs.
#[derive(Clone)]
pub enum ViewerData {
    Schematic(Arc<SchematicModel>),
    Image(Arc<DecodedImage>),
    Grid2D(Arc<DecodedGrid>),
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
        raw_json: String,
    },
    Json {
        pretty: String,
        summary: String,
    },
    Text {
        content: String,
        format: String,
        line_count: usize,
        raw_bytes: Arc<Vec<u8>>,
    },
    Animation {
        frames: Vec<Value>,
        summary: String,
    },
    File {
        filename: String,
        format: String,
        byte_len: usize,
        raw_bytes: Arc<Vec<u8>>,
    },
}

impl std::fmt::Debug for ViewerData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.short_summary())
    }
}

impl ViewerData {
    pub fn kind_label(&self) -> &'static str {
        match self {
            ViewerData::Schematic(_) => "3D Schematic",
            ViewerData::Image(_) => "Image",
            ViewerData::Grid2D(_) => "Heightmap / Grid2D",
            ViewerData::Table { .. } => "Table",
            ViewerData::Json { .. } => "JSON",
            ViewerData::Text { .. } => "Text",
            ViewerData::Animation { .. } => "Animation",
            ViewerData::File { format, .. } => {
                if matches!(format.as_str(), "bin" | "rom" | "hex" | "dat") {
                    "Binary / Hex"
                } else {
                    "File"
                }
            }
        }
    }

    pub fn short_summary(&self) -> String {
        match self {
            ViewerData::Schematic(s) => format!(
                "{}×{}×{} • {} blocks",
                s.dims[0], s.dims[1], s.dims[2], s.voxel_count
            ),
            ViewerData::Image(img) => {
                format!("{}×{} {}", img.width, img.height, img.format_label)
            }
            ViewerData::Grid2D(g) => format!(
                "{}×{} grid [{:.2}..{:.2}]",
                g.width, g.height, g.min_val, g.max_val
            ),
            ViewerData::Table { columns, rows, .. } => {
                format!("{} rows × {} cols", rows.len(), columns.len())
            }
            ViewerData::Json { summary, .. } => summary.clone(),
            ViewerData::Text {
                format, line_count, ..
            } => format!("{line_count} lines ({format})"),
            ViewerData::Animation { summary, .. } => summary.clone(),
            ViewerData::File {
                filename,
                format,
                byte_len,
                ..
            } => format!("{filename} ({format}, {:.1} KiB)", *byte_len as f64 / 1024.0),
        }
    }

    pub fn thumbnail(&self) -> Option<Arc<RenderImage>> {
        match self {
            ViewerData::Schematic(s) => s.thumbnail.clone(),
            ViewerData::Image(img) => Some(img.render_image.clone()),
            ViewerData::Grid2D(g) => g.thumbnail.clone(),
            _ => None,
        }
    }
}

/// Decode an artifact file from disk into a typed `ViewerData` (intended to run off the UI thread).
#[cfg(not(target_arch = "wasm32"))]
pub fn decode_artifact_file(path: &Path, format_hint: Option<&str>) -> Result<ViewerData> {
    let bytes = std::fs::read(path)?;
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("artifact")
        .to_owned();
    let ext = format_hint
        .map(|s| s.trim_start_matches('.').to_lowercase())
        .or_else(|| {
            path.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_lowercase())
        })
        .unwrap_or_default();

    decode_artifact_bytes(&bytes, &filename, &ext)
}

/// Decode raw artifact bytes into `ViewerData` based on magic bytes and format/extension.
pub fn decode_artifact_bytes(bytes: &[u8], filename: &str, ext: &str) -> Result<ViewerData> {
    // 1. NGRD binary Grid2D
    if ((bytes.len() >= 12 && &bytes[0..4] == b"NGRD") || ext == "ngrd")
        && let Ok(grid) = DecodedGrid::from_bytes(bytes)
    {
        return Ok(ViewerData::Grid2D(Arc::new(grid)));
    }

    // 2. Minecraft Schematic formats via native `nucleation::formats`
    if matches!(
        ext,
        "schem" | "litematic" | "mcstructure" | "nbt" | "schematic" | "snapshot" | "snbt"
    ) {
        let model = SchematicModel::from_bytes_with_hint(bytes, ext)?;
        return Ok(ViewerData::Schematic(Arc::new(model)));
    }

    // 3. Images
    if matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "gif")
        && let Ok(img) = DecodedImage::from_bytes(bytes, ext)
    {
        return Ok(ViewerData::Image(Arc::new(img)));
    }

    // 4. JSON / Table / Animation
    if ext == "json"
        && let Ok(val) = serde_json::from_slice::<Value>(bytes)
    {
        return Ok(data::viewer_from_json(&val));
    }

    // 5. Text / Mcfunction / Scripts
    if matches!(ext, "mcfunction" | "txt" | "md" | "ts" | "js" | "csv" | "log")
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        let line_count = text.lines().count();
        return Ok(ViewerData::Text {
            content: text.to_owned(),
            format: ext.to_owned(),
            line_count,
            raw_bytes: Arc::new(bytes.to_vec()),
        });
    }

    // 6. Fallback: try image or schematic auto-detection on unknown extensions
    if let Ok(img) = DecodedImage::from_bytes(bytes, ext) {
        return Ok(ViewerData::Image(Arc::new(img)));
    }
    if let Ok(model) = SchematicModel::from_bytes(bytes) {
        return Ok(ViewerData::Schematic(Arc::new(model)));
    }

    Ok(ViewerData::File {
        filename: filename.to_owned(),
        format: if ext.is_empty() {
            "bin".to_owned()
        } else {
            ext.to_owned()
        },
        byte_len: bytes.len(),
        raw_bytes: Arc::new(bytes.to_vec()),
    })
}
