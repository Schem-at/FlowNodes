use gpui::prelude::FluentBuilder;
use gpui::{
    Bounds, ClipboardItem, Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, ScrollDelta, ScrollEvent,
    SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, img, px, rgba,
    RenderImage,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use crate::theme::*;
use crate::viewers::ViewerData;
use crate::viewers::grid::GridColormap;
use crate::viewers::schematic::CameraState;

/// Reusable interactive GPUI panel that renders any `ViewerData` (3D orbitable/sliceable
/// Schematic, Image, NGRD Heightmap, Table, JSON, Text, Animation, or File).
pub struct ViewerPanelView {
    title: String,
    data: Option<ViewerData>,
    // 3D Schematic state
    cam: CameraState,
    #[cfg(not(target_arch = "wasm32"))]
    cached_schem_img: Option<Arc<RenderImage>>,
    orbit_drag: Option<(Point<Pixels>, f32, f32)>,
    pan_drag: Option<(Point<Pixels>, [f32; 3])>,
    viewport_bounds: Rc<RefCell<Bounds<Pixels>>>,
    expanded_3d: bool,
    #[cfg(target_arch = "wasm32")]
    webgl_blocked: bool,
    // Image state
    image_fit: bool,
    // Grid state
    grid_cmap: GridColormap,
    cached_grid_img: Option<Arc<RenderImage>>,
    // Animation state
    anim_frame: usize,
    // Hex viewer pagination (256 bytes / 16 rows per page)
    hex_page: usize,
    // Status feedback
    note: Option<String>,
}

impl ViewerPanelView {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            title: String::new(),
            data: None,
            cam: CameraState::perspective(16),
            #[cfg(not(target_arch = "wasm32"))]
            cached_schem_img: None,
            orbit_drag: None,
            pan_drag: None,
            viewport_bounds: Rc::new(RefCell::new(Bounds::default())),
            expanded_3d: false,
            #[cfg(target_arch = "wasm32")]
            webgl_blocked: false,
            image_fit: true,
            grid_cmap: GridColormap::Terrain,
            cached_grid_img: None,
            anim_frame: 0,
            hex_page: 0,
            note: None,
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn set_webgl_blocked(&mut self, blocked: bool) {
        self.webgl_blocked = blocked;
        if blocked {
            crate::viewers::webgl_viewport::hide();
        }
    }

    pub fn set_data(&mut self, title: String, data: Option<ViewerData>, cx: &mut Context<Self>) {
        self.set_data_with_options(title, data, false, cx);
    }

    /// Update the active viewer payload in-place. When `preserve_view` is true and the
    /// viewer kind/key matches, preserves the user's 3D orbit camera, zoom, projection,
    /// grid toggle, and Y-slice so live Auto-run updates morph the output seamlessly.
    pub fn set_data_with_options(
        &mut self,
        title: String,
        data: Option<ViewerData>,
        preserve_view: bool,
        cx: &mut Context<Self>,
    ) {
        let same_schematic = preserve_view
            && self.title == title
            && matches!(self.data, Some(ViewerData::Schematic(_)))
            && matches!(data, Some(ViewerData::Schematic(_)));
        let prev_max_y = match &self.data {
            Some(ViewerData::Schematic(m)) => m.dims[1].saturating_sub(1).max(0),
            _ => 0,
        };

        self.title = title;
        self.note = None;
        if !preserve_view {
            self.hex_page = 0;
        }

        match &data {
            Some(ViewerData::Schematic(model)) => {
                let max_y = model.dims[1].saturating_sub(1).max(0);
                if same_schematic {
                    if self.cam.y_slice >= prev_max_y {
                        self.cam.y_slice = max_y;
                    } else {
                        self.cam.y_slice = self.cam.y_slice.clamp(0, max_y);
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.cached_schem_img = model
                            .render_image(&self.cam)
                            .or_else(|| model.thumbnail.clone());
                    }
                } else {
                    self.orbit_drag = None;
                    self.pan_drag = None;
                    self.cam = CameraState::perspective(max_y);
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.cached_schem_img = model
                            .thumbnail
                            .clone()
                            .or_else(|| model.render_image(&self.cam));
                    }
                }
                self.cached_grid_img = None;
            }
            Some(ViewerData::Grid2D(grid)) => {
                self.orbit_drag = None;
                self.pan_drag = None;
                self.cached_grid_img = grid.render_image(self.grid_cmap);
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.cached_schem_img = None;
                }
                #[cfg(target_arch = "wasm32")]
                crate::viewers::webgl_viewport::hide();
            }
            _ => {
                self.orbit_drag = None;
                self.pan_drag = None;
                self.anim_frame = 0;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.cached_schem_img = None;
                }
                #[cfg(target_arch = "wasm32")]
                crate::viewers::webgl_viewport::hide();
                self.cached_grid_img = None;
            }
        }
        self.data = data;
        cx.notify();
    }

    fn rerender_schematic(&mut self) {
        if let Some(ViewerData::Schematic(model)) = &self.data {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.cached_schem_img = model.render_image(&self.cam);
            }
            #[cfg(target_arch = "wasm32")]
            {
                if !self.webgl_blocked {
                    let b = *self.viewport_bounds.borrow();
                    let x: f32 = b.origin.x.into();
                    let y: f32 = b.origin.y.into();
                    let w: f32 = b.size.width.into();
                    let h: f32 = b.size.height.into();
                    if w > 8.0 && h > 8.0 {
                        model.render_webgl_viewport(&self.cam, (x + 1.0, y + 1.0, w - 2.0, h - 2.0));
                    }
                }
            }
        }
    }

    fn handle_orbit_down(&mut self, event: &MouseDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if event.button == MouseButton::Right
            || (event.button == MouseButton::Left && event.modifiers.shift)
        {
            self.orbit_drag = None;
            self.pan_drag = Some((event.position, self.cam.pan));
            cx.notify();
        } else if event.button == MouseButton::Left {
            self.pan_drag = None;
            self.orbit_drag = Some((event.position, self.cam.yaw_deg, self.cam.pitch_deg));
            cx.notify();
        }
    }

    fn handle_orbit_move(&mut self, event: &MouseMoveEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if let Some((start, start_pan)) = self.pan_drag {
            let dx: f32 = (event.position.x - start.x).into();
            let dy: f32 = (event.position.y - start.y).into();
            let diag = match &self.data {
                Some(ViewerData::Schematic(m)) => m.diag(),
                _ => 24.0,
            };
            self.cam.pan = start_pan;
            self.cam.pan_by_screen_delta(dx, dy, diag);
            self.rerender_schematic();
            #[cfg(not(target_arch = "wasm32"))]
            cx.notify();
            #[cfg(target_arch = "wasm32")]
            let _ = cx;
        } else if let Some((start, start_yaw, start_pitch)) = self.orbit_drag {
            let dx: f32 = (event.position.x - start.x).into();
            let dy: f32 = (event.position.y - start.y).into();
            self.cam.yaw_deg = start_yaw - dx * 0.55;
            self.cam.pitch_deg = (start_pitch + dy * 0.45).clamp(-85.0, 88.0);
            self.rerender_schematic();
            #[cfg(not(target_arch = "wasm32"))]
            cx.notify();
            #[cfg(target_arch = "wasm32")]
            let _ = cx;
        }
    }

    fn handle_orbit_up(&mut self, _event: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if self.orbit_drag.take().is_some() || self.pan_drag.take().is_some() {
            cx.notify();
        }
    }

    fn handle_orbit_scroll(
        &mut self,
        event: &ScrollEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dy = match event.delta {
            ScrollDelta::Pixels(p) => {
                let y: f32 = p.y.into();
                y * 0.004
            }
            ScrollDelta::Lines(l) => l.y * 0.12,
        };
        self.cam.zoom = (self.cam.zoom * (1.0 + dy)).clamp(0.35, 6.0);
        self.rerender_schematic();
        #[cfg(not(target_arch = "wasm32"))]
        cx.notify();
        #[cfg(target_arch = "wasm32")]
        let _ = cx;
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn prompt_save_bytes(&mut self, suggested_name: String, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&dir, Some(&suggested_name));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = receiver.await {
                let res = std::fs::write(&path, &bytes);
                let _ = this.update(cx, |panel, cx| {
                    match res {
                        Ok(()) => {
                            panel.note = Some(format!(
                                "Saved {} ({:.1} KiB)",
                                path.display(),
                                bytes.len() as f64 / 1024.0
                            ));
                        }
                        Err(e) => {
                            panel.note = Some(format!("Save error: {e}"));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    #[cfg(target_arch = "wasm32")]
    fn prompt_save_bytes(&mut self, suggested_name: String, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let kib = bytes.len() as f64 / 1024.0;
        crate::host::download_file(&suggested_name, &bytes);
        self.note = Some(format!("Downloaded {suggested_name} ({kib:.1} KiB)"));
        cx.notify();
    }
}

impl Render for ViewerPanelView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(data) = self.data.clone() else {
            return div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(rgba(TEXT_MUTED))
                .child("Run the flow or select an output/preview node to inspect schematics, images, grids, and structured data.");
        };

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .pb_2()
            .border_b_1()
            .border_color(rgba(BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgba(TEXT_PRIMARY))
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(3.0))
                            .bg(rgba(BG_SURFACE))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .text_xs()
                            .text_color(rgba(TEXT_SECONDARY))
                            .child(data.kind_label()),
                    ),
            )
            .child(
                div()
                    .font_family(FONT_MONO)
                    .text_xs()
                    .text_color(rgba(TEXT_MUTED))
                    .child(data.short_summary()),
            );

        let body = match data {
            ViewerData::Schematic(model) => {
                let max_y = model.dims[1].saturating_sub(1).max(0);
                let cur_y = self.cam.y_slice.clamp(0, max_y);
                let bounds_ref = self.viewport_bounds.clone();

                let model_for_save = model.clone();
                let palette_chips: Vec<_> = model
                    .palette_top
                    .iter()
                    .take(8)
                    .map(|stat| {
                        let pct = if model.voxel_count > 0 {
                            (stat.count as f32 / model.voxel_count as f32) * 100.0
                        } else {
                            0.0
                        };
                        div()
                            .px_2()
                            .py_1()
                            .rounded(px(4.0))
                            .bg(rgba(BG_SURFACE))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .w(px(10.0))
                                            .h(px(10.0))
                                            .rounded(px(2.0))
                                            .bg(rgba(stat.swatch_rgba())),
                                    )
                                    .child(
                                        div()
                                            .text_color(rgba(TEXT_PRIMARY))
                                            .truncate()
                                            .child(stat.display_name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_color(rgba(TEXT_MUTED))
                                    .child(format!("{} ({:.0}%)", stat.count, pct)),
                            )
                    })
                    .collect();

                let viewport_h = if self.expanded_3d { 480.0 } else { 320.0 };
                #[cfg(target_arch = "wasm32")]
                let model_for_gl = model.clone();
                #[cfg(target_arch = "wasm32")]
                let cam_for_gl = self.cam;
                #[cfg(target_arch = "wasm32")]
                let gl_blocked = self.webgl_blocked;

                // Interactive clickable 16-segment Y-layer scrubber
                let seg_count = 16usize;
                let y_segs: Vec<_> = (0..seg_count)
                    .map(|i| {
                        let target_y = if max_y == 0 {
                            0
                        } else {
                            ((i as f32 / (seg_count - 1) as f32) * max_y as f32).round() as i32
                        };
                        let filled = cur_y >= target_y;
                        div()
                            .id(SharedString::from(format!("yslice-seg-{i}")))
                            .flex_1()
                            .h(px(6.0))
                            .cursor_pointer()
                            .bg(if filled {
                                rgba(SLIDER_FILL)
                            } else {
                                rgba(SLIDER_TRACK)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cam.y_slice = target_y.clamp(0, max_y);
                                this.rerender_schematic();
                                cx.notify();
                            }))
                    })
                    .collect();

                #[allow(unused_mut)]
                let mut viewport_div = div()
                    .id("schem-3d-viewport")
                    .relative()
                    .w_full()
                    .h(px(viewport_h))
                    .rounded(px(6.0))
                    .overflow_hidden()
                    .bg(rgba(BG_INSET))
                    .border_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .cursor_grab()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_orbit_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_orbit_down))
                    .on_mouse_move(cx.listener(Self::handle_orbit_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_orbit_up))
                    .on_mouse_up(MouseButton::Right, cx.listener(Self::handle_orbit_up))
                    .on_scroll(cx.listener(Self::handle_orbit_scroll))
                    .child(
                        canvas(
                            move |bounds, _, _app| {
                                *bounds_ref.borrow_mut() = bounds;
                                #[cfg(target_arch = "wasm32")]
                                {
                                    if gl_blocked || _app.has_active_drag() {
                                        crate::viewers::webgl_viewport::hide();
                                    } else {
                                        let x: f32 = bounds.origin.x.into();
                                        let y: f32 = bounds.origin.y.into();
                                        let w: f32 = bounds.size.width.into();
                                        let h: f32 = bounds.size.height.into();
                                        if w > 8.0 && h > 8.0 && y >= 72.0 {
                                            model_for_gl.render_webgl_viewport(
                                                &cam_for_gl,
                                                (x + 1.0, y + 1.0, w - 2.0, h - 2.0),
                                            );
                                        } else {
                                            crate::viewers::webgl_viewport::hide();
                                        }
                                    }
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    );

                #[cfg(not(target_arch = "wasm32"))]
                {
                    viewport_div = viewport_div
                        .children(self.cached_schem_img.clone().map(|ri| img(ri).w_full().h_full()));
                }

                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_2()
                    .child(viewport_div)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(rgba(TEXT_MUTED))
                            .child("Drag: orbit • Shift/Right-Drag: pan • Scroll: zoom")
                            .child(mini_btn(
                                "cam-expand",
                                if self.expanded_3d { "Compact" } else { "Expand" },
                                cx.listener(|this, _, _, cx| {
                                    this.expanded_3d = !this.expanded_3d;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        // Camera Presets + Export .schem button
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(mini_btn(
                                        "cam-persp",
                                        "3D",
                                        cx.listener(move |this, _, _, cx| {
                                            this.cam = CameraState::perspective(max_y);
                                            this.rerender_schematic();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mini_btn(
                                        "cam-iso",
                                        "Iso",
                                        cx.listener(move |this, _, _, cx| {
                                            this.cam = CameraState::isometric(max_y);
                                            this.rerender_schematic();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mini_btn(
                                        "cam-front",
                                        "Front",
                                        cx.listener(move |this, _, _, cx| {
                                            this.cam = CameraState::front(max_y);
                                            this.rerender_schematic();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mini_btn(
                                        "cam-top",
                                        "Top",
                                        cx.listener(move |this, _, _, cx| {
                                            this.cam = CameraState::top_down(max_y);
                                            this.rerender_schematic();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mini_btn(
                                        "cam-grid",
                                        if self.cam.show_grid { "Grid: ON" } else { "Grid" },
                                        cx.listener(move |this, _, _, cx| {
                                            this.cam.show_grid = !this.cam.show_grid;
                                            this.rerender_schematic();
                                            cx.notify();
                                        }),
                                    )),
                            )
                            .child(mini_btn(
                                "btn-export-schem",
                                "Save .schem...",
                                cx.listener(move |this, _, _, cx| {
                                    match model_for_save.export_schem_bytes() {
                                        Ok(bytes) => {
                                            let name = format!(
                                                "{}.schem",
                                                if this.title.is_empty() {
                                                    "output"
                                                } else {
                                                    &this.title
                                                }
                                            );
                                            this.prompt_save_bytes(name, bytes, cx);
                                        }
                                        Err(e) => {
                                            this.note = Some(format!("Export error: {e}"));
                                            cx.notify();
                                        }
                                    }
                                }),
                            )),
                    )
                    .child(
                        // Interactive Y-Layer Slice Bar
                        div()
                            .p_2()
                            .rounded(px(6.0))
                            .bg(rgba(BG_SURFACE))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_xs()
                                    .child(
                                        div()
                                            .text_color(rgba(TEXT_SECONDARY))
                                            .child(format!("Y-Layer Slice: {cur_y} / {max_y}")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(mini_btn(
                                                "yslice-dec",
                                                "−",
                                                cx.listener(move |this, _, _, cx| {
                                                    this.cam.y_slice =
                                                        (this.cam.y_slice - 1).clamp(0, max_y);
                                                    this.rerender_schematic();
                                                    cx.notify();
                                                }),
                                            ))
                                            .child(mini_btn(
                                                "yslice-inc",
                                                "+",
                                                cx.listener(move |this, _, _, cx| {
                                                    this.cam.y_slice =
                                                        (this.cam.y_slice + 1).clamp(0, max_y);
                                                    this.rerender_schematic();
                                                    cx.notify();
                                                }),
                                            ))
                                            .child(mini_btn(
                                                "yslice-all",
                                                "All",
                                                cx.listener(move |this, _, _, cx| {
                                                    this.cam.y_slice = max_y;
                                                    this.rerender_schematic();
                                                    cx.notify();
                                                }),
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .rounded_full()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_row()
                                    .gap(px(1.0))
                                    .children(y_segs),
                            ),
                    )
                    .child(
                        // Stats + Top-N Block Palette Breakdown
                        div()
                            .text_xs()
                            .text_color(rgba(TEXT_MUTED))
                            .child(format!(
                                "Dims: {}×{}×{}  •  Voxels: {}  •  Unique blocks: {}",
                                model.dims[0],
                                model.dims[1],
                                model.dims[2],
                                model.voxel_count,
                                model.unique_blocks
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(palette_chips),
                    )
                    .into_any_element()
            }
            ViewerData::Image(decoded) => {
                let raw = decoded.raw_bytes.clone();
                let ext = decoded.format_label.to_lowercase();
                let img_w = if self.image_fit {
                    None
                } else {
                    Some(px(decoded.width as f32))
                };
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(mini_btn(
                                "img-fit-toggle",
                                if self.image_fit { "Mode: Fit" } else { "Mode: 1:1" },
                                cx.listener(|this, _, _, cx| {
                                    this.image_fit = !this.image_fit;
                                    cx.notify();
                                }),
                            ))
                            .child(mini_btn(
                                "img-save",
                                "Save Image...",
                                cx.listener(move |this, _, _, cx| {
                                    let name = format!("output.{ext}");
                                    this.prompt_save_bytes(name, (*raw).clone(), cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(280.0))
                            .rounded(px(6.0))
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if let Some(w) = img_w {
                                img(decoded.render_image.clone())
                                    .w(w)
                                    .h(px(decoded.height as f32))
                            } else {
                                img(decoded.render_image.clone()).w_full().h_full()
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(TEXT_MUTED))
                            .child(format!(
                                "{}×{} px  •  {}  •  {:.1} KiB",
                                decoded.width,
                                decoded.height,
                                decoded.format_label,
                                decoded.byte_len as f64 / 1024.0
                            )),
                    )
                    .into_any_element()
            }
            ViewerData::Grid2D(grid) => {
                let grid_cmaps = [
                    GridColormap::Terrain,
                    GridColormap::Viridis,
                    GridColormap::Grayscale,
                ];
                let cmap_btns: Vec<_> = grid_cmaps
                    .into_iter()
                    .map(|cm| {
                        let g = grid.clone();
                        let active = self.grid_cmap == cm;
                        div()
                            .id(SharedString::from(format!("cmap-{}", cm.label())))
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(if active {
                                rgba(BG_SURFACE_ACTIVE)
                            } else {
                                rgba(BG_SURFACE)
                            })
                            .border_1()
                            .border_color(if active {
                                rgba(BORDER_ACTIVE)
                            } else {
                                rgba(BORDER_CONTROL)
                            })
                            .text_xs()
                            .text_color(if active {
                                rgba(TEXT_PRIMARY)
                            } else {
                                rgba(TEXT_SECONDARY)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.grid_cmap = cm;
                                this.cached_grid_img = g.render_image(cm);
                                cx.notify();
                            }))
                            .child(cm.label())
                    })
                    .collect();

                let raw_ngrd = grid.raw_bytes.clone();
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().flex().items_center().gap_1().children(cmap_btns))
                            .child(mini_btn(
                                "grid-save",
                                "Save .ngrd...",
                                cx.listener(move |this, _, _, cx| {
                                    this.prompt_save_bytes(
                                        "heightmap.ngrd".to_owned(),
                                        (*raw_ngrd).clone(),
                                        cx,
                                    );
                                }),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(250.0))
                            .rounded(px(6.0))
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .overflow_hidden()
                            .children(
                                self.cached_grid_img
                                    .clone()
                                    .or_else(|| grid.thumbnail.clone())
                                    .map(|ri| img(ri).w_full().h_full()),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_xs()
                            .text_color(rgba(TEXT_MUTED))
                            .child(format!(
                                "{}×{}  •  min: {:.3}  •  max: {:.3}  •  mean: {:.3}",
                                grid.width, grid.height, grid.min_val, grid.max_val, grid.mean_val
                            )),
                    )
                    .into_any_element()
            }
            ViewerData::Table {
                columns,
                rows,
                raw_json,
            } => {
                let copy_str = raw_json.clone();
                let hdr_cells: Vec<_> = columns
                    .iter()
                    .map(|c| {
                        div()
                            .flex_1()
                            .px_1p5()
                            .py_1()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgba(TEXT_SECONDARY))
                            .truncate()
                            .child(c.clone())
                    })
                    .collect();
                let row_els: Vec<_> = rows
                    .iter()
                    .take(25)
                    .map(|r| {
                        div()
                            .flex()
                            .flex_row()
                            .border_t_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .children(r.iter().map(|cell| {
                                div()
                                    .flex_1()
                                    .px_1p5()
                                    .py_0p5()
                                    .text_color(rgba(TEXT_PRIMARY))
                                    .truncate()
                                    .child(cell.clone())
                            }))
                    })
                    .collect();
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_2()
                    .child(mini_btn(
                        "table-copy-json",
                        "Copy JSON",
                        cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_str.clone()));
                            this.note = Some("Copied table JSON to clipboard".to_owned());
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .rounded(px(6.0))
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .font_family(FONT_MONO)
                            .text_xs()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .bg(rgba(BG_SURFACE))
                                    .children(hdr_cells),
                            )
                            .children(row_els),
                    )
                    .into_any_element()
            }
            ViewerData::Json { pretty, .. } => {
                let copy_str = pretty.clone();
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_2()
                    .child(mini_btn(
                        "json-copy-btn",
                        "Copy JSON",
                        cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_str.clone()));
                            this.note = Some("Copied JSON to clipboard".to_owned());
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .p_2()
                            .rounded(px(6.0))
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .font_family(FONT_MONO)
                            .text_xs()
                            .text_color(rgba(TEXT_PRIMARY))
                            .overflow_hidden()
                            .child(pretty),
                    )
                    .into_any_element()
            }
            ViewerData::Text {
                content,
                format,
                raw_bytes,
                ..
            } => {
                let copy_str = content.clone();
                let save_bytes = raw_bytes.clone();
                let ext = format.clone();
                let numbered: Vec<_> = content
                    .lines()
                    .take(60)
                    .enumerate()
                    .map(|(i, line)| {
                        div()
                            .flex()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .w(px(26.0))
                                    .text_color(rgba(TEXT_MUTED))
                                    .child(format!("{:>3}", i + 1)),
                            )
                            .child(
                                div()
                                    .text_color(rgba(TEXT_PRIMARY))
                                    .truncate()
                                    .child(line.to_owned()),
                            )
                    })
                    .collect();
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(mini_btn(
                                "text-copy",
                                "Copy",
                                cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_str.clone(),
                                    ));
                                    this.note = Some("Copied text to clipboard".to_owned());
                                    cx.notify();
                                }),
                            ))
                            .child(mini_btn(
                                "text-save",
                                "Save As...",
                                cx.listener(move |this, _, _, cx| {
                                    this.prompt_save_bytes(
                                        format!("output.{ext}"),
                                        (*save_bytes).clone(),
                                        cx,
                                    );
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .p_2()
                            .rounded(px(6.0))
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .font_family(FONT_MONO)
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .children(numbered),
                    )
                    .into_any_element()
            }
            ViewerData::Animation { frames, .. } => {
                let total = frames.len().max(1);
                let idx = self.anim_frame.min(total - 1);
                let frame_json = serde_json::to_string_pretty(&frames[idx]).unwrap_or_default();
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgba(TEXT_SECONDARY))
                                    .child(format!("Frame {} / {}", idx + 1, total)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .child(mini_btn(
                                        "anim-prev",
                                        "← Prev",
                                        cx.listener(move |this, _, _, cx| {
                                            this.anim_frame = this.anim_frame.saturating_sub(1);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mini_btn(
                                        "anim-next",
                                        "Next →",
                                        cx.listener(move |this, _, _, cx| {
                                            this.anim_frame = (this.anim_frame + 1) % total;
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .p_2()
                            .rounded(px(6.0))
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .font_family(FONT_MONO)
                            .text_xs()
                            .text_color(rgba(TEXT_PRIMARY))
                            .overflow_hidden()
                            .child(frame_json),
                    )
                    .into_any_element()
            }
            ViewerData::File {
                filename,
                format,
                byte_len,
                raw_bytes,
            } => {
                const PAGE_BYTES: usize = 256;
                const ROW_BYTES: usize = 16;
                let fname = filename.clone();
                let bytes = raw_bytes.clone();
                let bytes_for_hex = raw_bytes.clone();
                let bytes_for_dump = raw_bytes.clone();
                let total_pages = byte_len.div_ceil(PAGE_BYTES).max(1);
                let page = self.hex_page.min(total_pages - 1);
                let start = page * PAGE_BYTES;
                let end = (start + PAGE_BYTES).min(raw_bytes.len());
                let slice = &raw_bytes[start..end];

                let hex_rows: Vec<_> = slice
                    .chunks(ROW_BYTES)
                    .enumerate()
                    .map(|(row_idx, chunk)| {
                        let addr = start + row_idx * ROW_BYTES;
                        let mut byte_cells = Vec::with_capacity(ROW_BYTES + 1);
                        let mut ascii = String::with_capacity(ROW_BYTES);
                        for i in 0..ROW_BYTES {
                            if i == 8 {
                                byte_cells.push(div().w(px(6.0)));
                            }
                            if let Some(&b) = chunk.get(i) {
                                let col = if b == 0 {
                                    TEXT_MUTED
                                } else if (0x20..=0x7E).contains(&b) {
                                    TEXT_PRIMARY
                                } else {
                                    0xD4A8_5CFF
                                };
                                byte_cells.push(
                                    div()
                                        .w(px(17.0))
                                        .text_color(rgba(col))
                                        .child(format!("{b:02X}")),
                                );
                                ascii.push(if (0x20..=0x7E).contains(&b) {
                                    b as char
                                } else {
                                    '.'
                                });
                            } else {
                                byte_cells.push(div().w(px(17.0)).child("  "));
                                ascii.push(' ');
                            }
                        }
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py(px(1.5))
                            .when(row_idx % 2 == 1, |el| el.bg(rgba(0xFFFFFF05)))
                            .child(
                                div()
                                    .w(px(58.0))
                                    .flex_shrink_0()
                                    .text_color(rgba(TEXT_MUTED))
                                    .child(format!("{addr:06X}")),
                            )
                            .child(div().flex().items_center().gap(px(2.0)).children(byte_cells))
                            .child(
                                div()
                                    .pl_2()
                                    .border_l_1()
                                    .border_color(rgba(BORDER_SUBTLE))
                                    .text_color(rgba(TEXT_SECONDARY))
                                    .child(ascii),
                            )
                    })
                    .collect();

                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .px_2p5()
                            .py_2()
                            .rounded(px(6.0))
                            .bg(rgba(BG_SURFACE))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(div().text_color(rgba(TEXT_PRIMARY)).child(filename))
                                    .child(
                                        div().text_color(rgba(TEXT_MUTED)).child(format!(
                                            ".{format}  •  {byte_len} B ({} nibbles)",
                                            byte_len * 2
                                        )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(mini_btn(
                                        "hex-copy-raw",
                                        "Copy Hex",
                                        cx.listener(move |this, _, _, cx| {
                                            let hex: String = bytes_for_hex
                                                .iter()
                                                .map(|b| format!("{b:02X}"))
                                                .collect::<Vec<_>>()
                                                .join(" ");
                                            cx.write_to_clipboard(ClipboardItem::new_string(hex));
                                            this.note =
                                                Some("Copied hex bytes to clipboard".to_owned());
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mini_btn(
                                        "hex-copy-dump",
                                        "Copy Dump",
                                        cx.listener(move |this, _, _, cx| {
                                            let dump = format_hex_dump(&bytes_for_dump);
                                            cx.write_to_clipboard(ClipboardItem::new_string(dump));
                                            this.note =
                                                Some("Copied hex dump to clipboard".to_owned());
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mini_btn(
                                        "file-save-as",
                                        "Save As...",
                                        cx.listener(move |this, _, _, cx| {
                                            this.prompt_save_bytes(
                                                fname.clone(),
                                                (*bytes).clone(),
                                                cx,
                                            );
                                        }),
                                    )),
                            ),
                    )
                    .when(total_pages > 1, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .child(div().text_color(rgba(TEXT_MUTED)).child(format!(
                                    "Offset 0x{start:06X}–0x{:06X}  (page {} / {total_pages})",
                                    end.saturating_sub(1),
                                    page + 1
                                )))
                                .child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .child(mini_btn(
                                            "hex-prev-page",
                                            "← Prev",
                                            cx.listener(move |this, _, _, cx| {
                                                this.hex_page = this.hex_page.saturating_sub(1);
                                                cx.notify();
                                            }),
                                        ))
                                        .child(mini_btn(
                                            "hex-next-page",
                                            "Next →",
                                            cx.listener(move |this, _, _, cx| {
                                                this.hex_page =
                                                    (this.hex_page + 1).min(total_pages - 1);
                                                cx.notify();
                                            }),
                                        )),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .py_1p5()
                            .rounded(px(6.0))
                            .bg(rgba(BG_INSET))
                            .border_1()
                            .border_color(rgba(BORDER_SUBTLE))
                            .font_family(FONT_MONO)
                            .text_xs()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .children(hex_rows),
                    )
                    .into_any_element()
            }
        };

        div()
            .flex_1()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(body)
            .children(self.note.as_ref().map(|n| {
                div()
                    .pt_1()
                    .text_xs()
                    .text_color(rgba(TEXT_SECONDARY))
                    .child(n.clone())
            }))
    }
}

fn mini_btn(
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded(px(4.0))
        .cursor_pointer()
        .bg(rgba(BG_SURFACE))
        .hover(|s| s.bg(rgba(BG_SURFACE_HOVER)))
        .border_1()
        .border_color(rgba(BORDER_CONTROL))
        .text_xs()
        .text_color(rgba(TEXT_PRIMARY))
        .on_click(on_click)
        .child(label)
}

fn format_hex_dump(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (row_idx, chunk) in bytes.chunks(16).enumerate() {
        let addr = row_idx * 16;
        out.push_str(&format!("{addr:06X}  "));
        for i in 0..16 {
            if i == 8 {
                out.push(' ');
            }
            if let Some(&b) = chunk.get(i) {
                out.push_str(&format!("{b:02X} "));
            } else {
                out.push_str("   ");
            }
        }
        out.push_str(" |");
        for &b in chunk {
            out.push(if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            });
        }
        out.push_str("|\n");
    }
    out
}
