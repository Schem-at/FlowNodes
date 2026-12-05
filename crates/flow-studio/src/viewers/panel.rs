use gpui::prelude::FluentBuilder;
use gpui::{
    App, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, KeyUpEvent, ModifiersChangedEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent, Pixels, Point, Render, RenderImage,
    ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement, Styled, Window, canvas,
    div, img, px, rgba,
};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use crate::icons::{StudioIcon, icon};
use crate::theme::*;
use crate::viewers::ViewerData;
use crate::viewers::grid::GridColormap;
use crate::viewers::schematic::CameraState;

/// Events emitted by [`ViewerPanelView`] to coordinate immersive first-person mode with the
/// studio shell (e.g. expanding the viewport alongside a live Flow Inputs drawer).
#[derive(Clone, Debug)]
pub enum ViewerPanelEvent {
    EnterImmersive,
    ExitImmersive,
    /// A snapshot viewer drew through the shared WebGL view, which now holds its picture.
    SnapshotTaken,
}

/// Reusable interactive GPUI panel that renders any `ViewerData` (3D orbitable/first-person/sliceable
/// Schematic, Image, NGRD Heightmap, Table, JSON, Text, Animation, or File).
pub struct ViewerPanelView {
    title: String,
    data: Option<ViewerData>,
    // 3D Schematic state
    cam: CameraState,
    focus_handle: FocusHandle,
    held_keys: HashSet<String>,
    shift_held: bool,
    fp_loop_active: bool,
    immersive_mode: bool,
    #[cfg(not(target_arch = "wasm32"))]
    cached_schem_img: Option<Arc<RenderImage>>,
    orbit_drag: Option<(Point<Pixels>, f32, f32)>,
    pan_drag: Option<(Point<Pixels>, [f32; 3])>,
    viewport_bounds: Rc<RefCell<Bounds<Pixels>>>,
    expanded_3d: bool,
    #[cfg(target_arch = "wasm32")]
    webgl_blocked: bool,
    /// The 3D view was last laid out filling its panel, with nothing around it to scroll.
    fills_panel: std::cell::Cell<bool>,
    /// A second viewer beside the main one. In a browser there is one WebGL view for the whole
    /// editor and the main viewer owns it, so this one shows 3D as pictures taken through it.
    snapshot_3d: bool,
    #[cfg(target_arch = "wasm32")]
    snapshot: Option<(Arc<RenderImage>, u32, u32)>,
    #[cfg(target_arch = "wasm32")]
    snapshot_stale: bool,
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
    /// Remembers the previous schematic's title and max Y across `clear_data_preserving_view`
    /// so releasing old WASM memory before decoding the next run still keeps the orbit camera.
    last_schematic_key: Option<(String, i32)>,
}

impl EventEmitter<ViewerPanelEvent> for ViewerPanelView {}

impl Focusable for ViewerPanelView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ViewerPanelView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            title: String::new(),
            data: None,
            cam: CameraState::perspective(16),
            focus_handle: cx.focus_handle(),
            held_keys: HashSet::new(),
            shift_held: false,
            fp_loop_active: false,
            immersive_mode: false,
            #[cfg(not(target_arch = "wasm32"))]
            cached_schem_img: None,
            orbit_drag: None,
            pan_drag: None,
            viewport_bounds: Rc::new(RefCell::new(Bounds::default())),
            expanded_3d: false,
            #[cfg(target_arch = "wasm32")]
            webgl_blocked: false,
            fills_panel: std::cell::Cell::new(false),
            snapshot_3d: false,
            #[cfg(target_arch = "wasm32")]
            snapshot: None,
            #[cfg(target_arch = "wasm32")]
            snapshot_stale: true,
            image_fit: true,
            grid_cmap: GridColormap::Terrain,
            cached_grid_img: None,
            anim_frame: 0,
            hex_page: 0,
            note: None,
            last_schematic_key: None,
        }
    }

    /// A viewer that can sit beside the main one (see `snapshot_3d`).
    pub fn new_snapshot(cx: &mut Context<Self>) -> Self {
        let mut viewer = Self::new(cx);
        viewer.snapshot_3d = true;
        viewer
    }

    /// Takes the 3D picture again when the camera, the data or the size changed.
    #[cfg(target_arch = "wasm32")]
    fn refresh_snapshot(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(ViewerData::Schematic(model)) = &self.data else {
            return;
        };
        let bounds = *self.viewport_bounds.borrow();
        let scale = window.scale_factor().clamp(1.0, 2.0);
        let w: f32 = bounds.size.width.into();
        let h: f32 = bounds.size.height.into();
        // Before the first layout the size is unknown; the next frame takes it again.
        let (w, h) = if w > 8.0 && h > 8.0 { (w, h) } else { (560.0, 320.0) };
        let (pw, ph) = ((w * scale) as u32, (h * scale) as u32);
        let sized = self
            .snapshot
            .as_ref()
            .is_some_and(|(_, sw, sh)| *sw == pw && *sh == ph);
        if sized && !self.snapshot_stale {
            return;
        }
        if let Some(image) = model.render_snapshot(&self.cam, pw, ph) {
            self.snapshot = Some((image, pw, ph));
        }
        self.snapshot_stale = false;
        cx.emit(ViewerPanelEvent::SnapshotTaken);
        if !sized {
            cx.notify();
        }
    }

    pub fn has_schematic(&self) -> bool {
        matches!(self.data, Some(ViewerData::Schematic(_)))
    }

    pub fn schematic_summary(&self) -> Option<(String, String)> {
        match &self.data {
            Some(d @ ViewerData::Schematic(_)) => Some((self.title.clone(), d.short_summary())),
            _ => None,
        }
    }

    pub fn set_immersive_mode(&mut self, immersive: bool, cx: &mut Context<Self>) {
        self.immersive_mode = immersive;
        if !immersive {
            self.held_keys.clear();
            self.shift_held = false;
        }
        cx.notify();
    }

    pub fn enter_first_person(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ViewerData::Schematic(model)) = &self.data {
            if !self.cam.first_person {
                self.cam
                    .enter_first_person(model.center, model.min_y, model.dims);
            }
            self.orbit_drag = None;
            self.pan_drag = None;
            window.focus(&self.focus_handle, cx);
            self.rerender_schematic();
            cx.notify();
        }
    }

    pub fn reset_first_person(&mut self, cx: &mut Context<Self>) {
        if let Some(ViewerData::Schematic(model)) = &self.data {
            self.cam
                .enter_first_person(model.center, model.min_y, model.dims);
            self.rerender_schematic();
            cx.notify();
        }
    }

    pub fn exit_first_person(&mut self, cx: &mut Context<Self>) {
        self.held_keys.clear();
        self.shift_held = false;
        self.orbit_drag = None;
        self.pan_drag = None;
        self.cam.exit_first_person();
        self.rerender_schematic();
        cx.notify();
    }

    #[cfg(target_arch = "wasm32")]
    pub fn set_webgl_blocked(&mut self, blocked: bool) {
        self.webgl_blocked = blocked;
        if blocked {
            crate::viewers::webgl_viewport::hide();
        }
    }

    /// Drop the currently held `ViewerData` (freeing WASM memory before decoding a new run)
    /// while remembering the schematic's title and max Y so `set_data_with_options(..., true)`
    /// preserves the user's orbit camera, zoom, projection, and Y-slice.
    pub fn clear_data_preserving_view(&mut self) {
        if let Some(ViewerData::Schematic(m)) = &self.data {
            self.last_schematic_key = Some((self.title.clone(), m.dims[1].saturating_sub(1).max(0)));
        }
        self.data = None;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.cached_schem_img = None;
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.snapshot = None;
            self.snapshot_stale = true;
            if !self.snapshot_3d {
                crate::viewers::webgl_viewport::hide();
            }
        }
        self.cached_grid_img = None;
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
        let prev_schematic = match &self.data {
            Some(ViewerData::Schematic(m)) => {
                Some((self.title.as_str(), m.dims[1].saturating_sub(1).max(0)))
            }
            None => self
                .last_schematic_key
                .as_ref()
                .map(|(t, my)| (t.as_str(), *my)),
            _ => None,
        };
        let same_schematic = preserve_view
            && matches!(data, Some(ViewerData::Schematic(_)))
            && prev_schematic.is_some_and(|(t, _)| t == title);
        let prev_max_y = prev_schematic.map_or(0, |(_, my)| my);
        self.last_schematic_key = None;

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
                    self.held_keys.clear();
                    self.shift_held = false;
                    self.cam = CameraState::perspective(max_y);
                    if self.immersive_mode {
                        self.cam
                            .enter_first_person(model.center, model.min_y, model.dims);
                    }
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
                if !self.snapshot_3d {
                    crate::viewers::webgl_viewport::hide();
                }
                self.cached_grid_img = None;
            }
        }
        self.data = data;
        #[cfg(target_arch = "wasm32")]
        {
            self.snapshot_stale = true;
        }
        cx.notify();
    }

    fn rerender_schematic(&mut self) {
        if let Some(ViewerData::Schematic(model)) = &self.data {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.cached_schem_img = model.render_image(&self.cam);
            }
            #[cfg(target_arch = "wasm32")]
            if self.snapshot_3d {
                self.snapshot_stale = true;
            } else {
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

    fn handle_orbit_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
        if self.cam.first_person {
            self.pan_drag = None;
            self.orbit_drag = Some((event.position, self.cam.yaw_deg, self.cam.pitch_deg));
            cx.notify();
            return;
        }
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
            if self.snapshot_3d {
                cx.notify();
            }
            #[cfg(target_arch = "wasm32")]
            let _ = cx;
        } else if let Some((start, start_yaw, start_pitch)) = self.orbit_drag {
            let dx: f32 = (event.position.x - start.x).into();
            let dy: f32 = (event.position.y - start.y).into();
            if self.cam.first_person {
                self.cam.yaw_deg = start_yaw + dx * 0.28;
                self.cam.pitch_deg = (start_pitch - dy * 0.24).clamp(-88.0, 88.0);
            } else {
                self.cam.yaw_deg = start_yaw - dx * 0.55;
                self.cam.pitch_deg = (start_pitch + dy * 0.45).clamp(-85.0, 88.0);
            }
            self.rerender_schematic();
            #[cfg(not(target_arch = "wasm32"))]
            cx.notify();
            #[cfg(target_arch = "wasm32")]
            if self.snapshot_3d {
                cx.notify();
            }
            #[cfg(target_arch = "wasm32")]
            let _ = cx;
        }
    }

    fn handle_orbit_up(&mut self, _event: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if self.orbit_drag.take().is_some() | self.pan_drag.take().is_some() {
            cx.notify();
        }
    }

    fn handle_orbit_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The 3D view takes the wheel once it has been clicked, when it fills its panel, or with
        // Cmd/Ctrl held (which is also how a pinch arrives). Otherwise the scroll belongs to
        // whatever is around it, so a panel or the canvas does not stop under the pointer.
        let wanted = self.fills_panel.get()
            || self.cam.first_person
            || self.immersive_mode
            || event.modifiers.platform
            || event.modifiers.control
            || self.focus_handle.is_focused(window);
        if !wanted {
            return;
        }
        cx.stop_propagation();
        if self.cam.first_person {
            let dy = match event.delta {
                ScrollDelta::Pixels(p) => {
                    let y: f32 = p.y.into();
                    (y * 0.003).clamp(-0.25, 0.25)
                }
                ScrollDelta::Lines(l) => (l.y * 0.12).clamp(-0.25, 0.25),
            };
            self.cam.adjust_fp_speed(1.0 + dy);
            cx.notify();
            return;
        }
        let dy = match event.delta {
            ScrollDelta::Pixels(p) => {
                let y: f32 = p.y.into();
                (y * 0.004).clamp(-0.35, 0.35)
            }
            ScrollDelta::Lines(l) => (l.y * 0.14).clamp(-0.35, 0.35),
        };
        self.cam.zoom = (self.cam.zoom * (1.0 + dy)).clamp(0.25, 12.0);
        self.rerender_schematic();
        #[cfg(not(target_arch = "wasm32"))]
        cx.notify();
        #[cfg(target_arch = "wasm32")]
        if self.snapshot_3d {
            cx.notify();
        }
        #[cfg(target_arch = "wasm32")]
        let _ = cx;
    }

    fn handle_orbit_pinch(
        &mut self,
        event: &PinchEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let factor = (1.0 + event.delta).clamp(0.7, 1.45);
        if self.cam.first_person {
            self.cam.adjust_fp_speed(factor);
            cx.notify();
        } else {
            self.cam.zoom = (self.cam.zoom * factor).clamp(0.25, 12.0);
            self.rerender_schematic();
            #[cfg(not(target_arch = "wasm32"))]
            cx.notify();
            #[cfg(target_arch = "wasm32")]
            if self.snapshot_3d {
                cx.notify();
            }
        }
    }

    fn fp_move_axes(&self) -> (f32, f32, f32) {
        let mut fwd = 0.0f32;
        let mut right = 0.0f32;
        let mut up = 0.0f32;
        if self.held_keys.contains("w") || self.held_keys.contains("up") {
            fwd += 1.0;
        }
        if self.held_keys.contains("s") || self.held_keys.contains("down") {
            fwd -= 1.0;
        }
        if self.held_keys.contains("d") || self.held_keys.contains("right") {
            right += 1.0;
        }
        if self.held_keys.contains("a") || self.held_keys.contains("left") {
            right -= 1.0;
        }
        if self.held_keys.contains("space") || self.held_keys.contains("e") {
            up += 1.0;
        }
        if self.shift_held || self.held_keys.contains("q") || self.held_keys.contains("c") {
            up -= 1.0;
        }
        (fwd, right, up)
    }

    fn is_fp_move_key(key: &str) -> bool {
        matches!(
            key,
            "w" | "a" | "s" | "d" | "q" | "e" | "c" | "space" | "up" | "down" | "left" | "right"
        )
    }

    fn ensure_fp_movement_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fp_loop_active || !self.cam.first_person {
            return;
        }
        self.fp_loop_active = true;
        cx.spawn_in(window, async move |this, cx| {
            let mut frame_count: u32 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update_in(cx, |panel, window, cx| {
                        if !panel.cam.first_person || !panel.focus_handle.is_focused(window) {
                            panel.held_keys.clear();
                            panel.shift_held = false;
                            panel.fp_loop_active = false;
                            cx.notify();
                            return false;
                        }
                        let (fwd, right, up) = panel.fp_move_axes();
                        if fwd == 0.0 && right == 0.0 && up == 0.0 {
                            panel.fp_loop_active = false;
                            cx.notify();
                            return false;
                        }
                        panel.cam.fp_move(fwd, right, up, 1.0 / 60.0);
                        panel.rerender_schematic();
                        frame_count = frame_count.wrapping_add(1);
                        #[cfg(not(target_arch = "wasm32"))]
                        cx.notify();
                        #[cfg(target_arch = "wasm32")]
                        {
                            if frame_count.is_multiple_of(6) {
                                cx.notify();
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        if key == "escape" {
            if self.immersive_mode {
                self.held_keys.clear();
                self.shift_held = false;
                cx.stop_propagation();
                cx.emit(ViewerPanelEvent::ExitImmersive);
                return;
            }
            if self.cam.first_person {
                cx.stop_propagation();
                self.exit_first_person(cx);
                return;
            }
        }
        if !self.cam.first_person {
            return;
        }
        if event.keystroke.modifiers.platform || event.keystroke.modifiers.control {
            return;
        }
        if key == "r" {
            cx.stop_propagation();
            self.reset_first_person(cx);
            return;
        }
        if Self::is_fp_move_key(&key) {
            cx.stop_propagation();
            let newly_pressed = self.held_keys.insert(key);
            if newly_pressed {
                let (fwd, right, up) = self.fp_move_axes();
                if fwd != 0.0 || right != 0.0 || up != 0.0 {
                    self.cam.fp_move(fwd, right, up, 1.0 / 60.0);
                    self.rerender_schematic();
                    #[cfg(not(target_arch = "wasm32"))]
                    cx.notify();
                    #[cfg(target_arch = "wasm32")]
                    if self.snapshot_3d {
                        cx.notify();
                    }
                }
            }
            self.ensure_fp_movement_loop(window, cx);
        }
    }

    fn handle_key_up(&mut self, event: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        if self.held_keys.remove(&key) && self.cam.first_person {
            cx.stop_propagation();
        }
    }

    fn handle_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shift_held = event.modifiers.shift;
        if self.shift_held && self.cam.first_person && self.focus_handle.is_focused(window) {
            self.ensure_fp_movement_loop(window, cx);
        }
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
    fn build_3d_viewport(
        &self,
        model: &Arc<crate::viewers::schematic::SchematicModel>,
        full_height: bool,
        is_focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        self.fills_panel.set(full_height);
        let bounds_ref = self.viewport_bounds.clone();
        #[cfg(target_arch = "wasm32")]
        let model_for_gl = model.clone();
        #[cfg(target_arch = "wasm32")]
        let cam_for_gl = self.cam;
        #[cfg(target_arch = "wasm32")]
        let snapshot_3d = self.snapshot_3d;
        #[cfg(target_arch = "wasm32")]
        let gl_blocked = self.webgl_blocked;
        #[cfg(target_arch = "wasm32")]
        let min_y_clip = if full_height { 36.0 } else { 72.0 };

        let border_col = if self.cam.first_person && is_focused {
            rgba(accent())
        } else if self.cam.first_person {
            rgba(border_active())
        } else {
            rgba(border_subtle())
        };

        #[allow(unused_mut)]
        let mut viewport_div = div()
            .id("schem-3d-viewport")
            .track_focus(&self.focus_handle)
            .relative()
            .w_full()
            .when(full_height, |s| s.flex_1().min_h(px(0.0)))
            .when(!full_height, |s| {
                let h = if self.expanded_3d { 480.0 } else { 320.0 };
                s.h(px(h)).rounded(px(6.0))
            })
            .overflow_hidden()
            .bg(rgba(bg_inset()))
            .border_1()
            .border_color(border_col)
            .cursor_grab()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_orbit_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_orbit_down))
            .on_mouse_move(cx.listener(Self::handle_orbit_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_orbit_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::handle_orbit_up))
            .on_scroll(cx.listener(Self::handle_orbit_scroll))
            .on_pinch(cx.listener(Self::handle_orbit_pinch))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_key_up(cx.listener(Self::handle_key_up))
            .on_modifiers_changed(cx.listener(Self::handle_modifiers_changed))
            .child(
                canvas(
                    move |bounds, _window, _app| {
                        *bounds_ref.borrow_mut() = bounds;
                        #[cfg(target_arch = "wasm32")]
                        if !snapshot_3d {
                            let mask = _window.content_mask().bounds;
                            crate::viewers::webgl_viewport::clip_to(
                                mask.origin.x.into(),
                                mask.origin.y.into(),
                                (mask.origin.x + mask.size.width).into(),
                                (mask.origin.y + mask.size.height).into(),
                            );
                            if gl_blocked || _app.has_active_drag() {
                                crate::viewers::webgl_viewport::hide();
                            } else {
                                let x: f32 = bounds.origin.x.into();
                                let y: f32 = bounds.origin.y.into();
                                let w: f32 = bounds.size.width.into();
                                let h: f32 = bounds.size.height.into();
                                if w > 8.0 && h > 8.0 && y >= min_y_clip {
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
                    {
                        // An orbit or pan that began here follows the pointer outside the view
                        // and ends wherever the button comes up.
                        let dragging = self.orbit_drag.is_some() || self.pan_drag.is_some();
                        let view = cx.entity().clone();
                        move |_, _, window: &mut Window, _: &mut App| {
                            if !dragging {
                                return;
                            }
                            let moved = view.clone();
                            window.on_mouse_event(
                                move |event: &MouseMoveEvent, phase, window, cx| {
                                    if phase == gpui::DispatchPhase::Capture {
                                        moved.update(cx, |this, cx| {
                                            if event.pressed_button.is_none() {
                                                if this.orbit_drag.take().is_some()
                                                    | this.pan_drag.take().is_some()
                                                {
                                                    cx.notify();
                                                }
                                            } else {
                                                this.handle_orbit_move(event, window, cx);
                                            }
                                        });
                                    }
                                },
                            );
                            let released = view.clone();
                            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    released
                                        .update(cx, |this, cx| this.handle_orbit_up(event, window, cx));
                                }
                            });
                        }
                    },
                )
                .absolute()
                .size_full(),
            );

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = model;
            viewport_div = viewport_div
                .children(self.cached_schem_img.clone().map(|ri| img(ri).w_full().h_full()));
        }
        #[cfg(target_arch = "wasm32")]
        if self.snapshot_3d {
            viewport_div = viewport_div.children(
                self.snapshot
                    .as_ref()
                    .map(|(image, _, _)| img(image.clone()).w_full().h_full()),
            );
        }

        viewport_div
    }

    fn render_immersive_schematic(
        &self,
        model: Arc<crate::viewers::schematic::SchematicModel>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let max_y = model.dims[1].saturating_sub(1).max(0);
        let cur_y = self.cam.y_slice.clamp(0, max_y);
        let is_fp = self.cam.first_person;
        let is_focused = self.focus_handle.is_focused(window);
        let model_for_save = model.clone();

        let viewport_div = self.build_3d_viewport(&model, true, is_focused, cx);

        let coord_readout = if is_fp {
            format!(
                "XYZ {:.1}, {:.1}, {:.1}",
                self.cam.fp_pos[0], self.cam.fp_pos[1], self.cam.fp_pos[2]
            )
        } else {
            format!(
                "Orbit {:.0}°/{:.0}° • {:.2}x",
                self.cam.yaw_deg.rem_euclid(360.0),
                self.cam.pitch_deg,
                self.cam.zoom
            )
        };

        // Top HUD bar (sits ABOVE the WebGL2 viewport so it never collides with the DOM canvas)
        let hud_top = div()
            .h(px(36.0))
            .px_3()
            .bg(rgba(bg_panel()))
            .border_b_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        // Segmented First Person / Orbit camera switcher
                        div()
                            .p(px(2.0))
                            .rounded(px(6.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("fp-mode-walk")
                                    .px_2()
                                    .py(px(3.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(if is_fp {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(0x00000000)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_xs()
                                    .font_weight(if is_fp {
                                        gpui::FontWeight::SEMIBOLD
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(if is_fp {
                                        rgba(accent_invert_text())
                                    } else {
                                        rgba(text_secondary())
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.enter_first_person(window, cx);
                                    }))
                                    .child(icon(
                                        StudioIcon::Eye,
                                        12.0,
                                        if is_fp { accent_invert_text() } else { text_muted() },
                                    ))
                                    .child("First Person"),
                            )
                            .child(
                                div()
                                    .id("fp-mode-orbit")
                                    .px_2()
                                    .py(px(3.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(if !is_fp {
                                        rgba(accent_invert_bg())
                                    } else {
                                        rgba(0x00000000)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_xs()
                                    .font_weight(if !is_fp {
                                        gpui::FontWeight::SEMIBOLD
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(if !is_fp {
                                        rgba(accent_invert_text())
                                    } else {
                                        rgba(text_secondary())
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.exit_first_person(cx);
                                    }))
                                    .child(icon(
                                        StudioIcon::Compass,
                                        12.0,
                                        if !is_fp { accent_invert_text() } else { text_muted() },
                                    ))
                                    .child("Orbit"),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_xs()
                            .text_color(rgba(text_muted()))
                            .child(coord_readout),
                    )
                    .when(is_fp, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(mini_btn(
                                    "fp-speed-dec",
                                    "−",
                                    cx.listener(|this, _, _, cx| {
                                        this.cam.adjust_fp_speed(0.75);
                                        cx.notify();
                                    }),
                                ))
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_xs()
                                        .text_color(rgba(text_secondary()))
                                        .child(format!("{:.0} blk/s", self.cam.fp_speed)),
                                )
                                .child(mini_btn(
                                    "fp-speed-inc",
                                    "+",
                                    cx.listener(|this, _, _, cx| {
                                        this.cam.adjust_fp_speed(1.33);
                                        cx.notify();
                                    }),
                                )),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when(is_fp, |el| {
                        el.child(mini_btn(
                            "fp-reset-spawn",
                            "Reset Spawn",
                            cx.listener(|this, _, window, cx| {
                                this.reset_first_person(cx);
                                window.focus(&this.focus_handle, cx);
                            }),
                        ))
                    })
                    .child(mini_btn(
                        "fp-grid",
                        if self.cam.show_grid { "Grid: ON" } else { "Grid" },
                        cx.listener(|this, _, _, cx| {
                            this.cam.show_grid = !this.cam.show_grid;
                            this.rerender_schematic();
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_xs()
                                    .text_color(rgba(text_muted()))
                                    .child(format!("Y {cur_y}/{max_y}")),
                            )
                            .child(mini_btn(
                                "fp-yslice-dec",
                                "−",
                                cx.listener(move |this, _, _, cx| {
                                    this.cam.y_slice = (this.cam.y_slice - 1).clamp(0, max_y);
                                    this.rerender_schematic();
                                    cx.notify();
                                }),
                            ))
                            .child(mini_btn(
                                "fp-yslice-inc",
                                "+",
                                cx.listener(move |this, _, _, cx| {
                                    this.cam.y_slice = (this.cam.y_slice + 1).clamp(0, max_y);
                                    this.rerender_schematic();
                                    cx.notify();
                                }),
                            ))
                            .child(mini_btn(
                                "fp-yslice-all",
                                "All",
                                cx.listener(move |this, _, _, cx| {
                                    this.cam.y_slice = max_y;
                                    this.rerender_schematic();
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(mini_btn(
                        "fp-export-schem",
                        "Save .schem",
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
            );

        // Bottom control hint bar (sits BELOW the WebGL2 viewport)
        let hud_bottom = div()
            .h(px(28.0))
            .px_3()
            .bg(rgba(bg_panel()))
            .border_t_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .items_center()
            .justify_between()
            .text_xs()
            .child(
                div()
                    .text_color(rgba(text_muted()))
                    .child(if is_fp {
                        "WASD: fly • Space/E: up • Shift/Q: down • Drag: look • Scroll: speed • R: spawn • Esc: exit"
                    } else {
                        "Drag: orbit • Shift/Right-Drag: pan • Scroll: zoom • Esc: exit"
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(is_fp, |el| {
                        el.child(
                            div()
                                .id("fp-focus-pill")
                                .px_2()
                                .py(px(1.0))
                                .rounded(px(999.0))
                                .cursor_pointer()
                                .bg(if is_focused {
                                    rgba(semantic_ok_bg())
                                } else {
                                    rgba(bg_surface())
                                })
                                .border_1()
                                .border_color(if is_focused {
                                    rgba(semantic_ok_border())
                                } else {
                                    rgba(border_control())
                                })
                                .text_color(if is_focused {
                                    rgba(semantic_ok())
                                } else {
                                    rgba(text_secondary())
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    cx.notify();
                                }))
                                .child(if is_focused {
                                    "● WASD Active"
                                } else {
                                    "Click viewport to fly"
                                }),
                        )
                    })
                    .children(self.note.as_ref().map(|n| {
                        div()
                            .text_color(rgba(text_secondary()))
                            .child(n.clone())
                    })),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(hud_top)
            .child(viewport_div)
            .child(hud_bottom)
    }
}

impl Render for ViewerPanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_arch = "wasm32")]
        if self.snapshot_3d {
            self.refresh_snapshot(window, cx);
        }
        let Some(data) = self.data.clone() else {
            #[cfg(target_arch = "wasm32")]
            if !self.snapshot_3d {
                crate::viewers::webgl_viewport::hide();
            }
            return div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(rgba(text_muted()))
                .child("Run the script or select an output node to inspect schematics, images, grids, and structured data.");
        };

        if self.immersive_mode
            && let ViewerData::Schematic(model) = &data
        {
            return self.render_immersive_schematic(model.clone(), window, cx);
        }

        let header = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(text_primary()))
                                    .child(self.title.to_uppercase()),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(rgba(bg_inset()))
                                    .text_size(px(10.5))
                                    .text_color(rgba(text_muted()))
                                    .child(data.kind_label()),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(rgba(text_muted()))
                            .child(data.short_summary()),
                    ),
            )
            .child(dashed_rule(border_subtle()));

        let body = match data {
            ViewerData::Schematic(model) => {
                let max_y = model.dims[1].saturating_sub(1).max(0);
                let cur_y = self.cam.y_slice.clamp(0, max_y);
                let is_fp = self.cam.first_person;
                let is_focused = self.focus_handle.is_focused(window);

                let model_for_save = model.clone();
                // Rexdr "Levels at the Playhead" inspired proportional Block Breakdown rows
                // mapped onto OpenSchematic Artisan hairlines (no per-row bordered boxes).
                let max_count = model.palette_top.first().map_or(1, |s| s.count.max(1));
                let mut palette_rows: Vec<gpui::AnyElement> = Vec::new();
                for (row_idx, stat) in model.palette_top.iter().take(8).enumerate() {
                    if row_idx > 0 {
                        palette_rows.push(dashed_rule(border_subtle()));
                    }
                    let pct = if model.voxel_count > 0 {
                        (stat.count as f32 / model.voxel_count as f32) * 100.0
                    } else {
                        0.0
                    };
                    let fill_frac = (stat.count as f32 / max_count as f32).clamp(0.03, 1.0);
                    palette_rows.push(
                        div()
                            .h(px(30.0))
                            .px(px(2.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .text_size(px(11.5))
                            .child(
                                div()
                                    .w(px(124.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .w(px(8.0))
                                            .h(px(8.0))
                                            .flex_shrink_0()
                                            .rounded(px(2.0))
                                            .bg(rgba(stat.swatch_rgba())),
                                    )
                                    .child(
                                        div()
                                            .text_color(rgba(text_primary()))
                                            .truncate()
                                            .child(stat.display_name.clone()),
                                    ),
                            )
                            .child(
                                // Proportional level bar (surface-strong track + block swatch fill)
                                div()
                                    .flex_1()
                                    .h(px(5.0))
                                    .rounded(px(2.0))
                                    .bg(rgba(slider_track()))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(fill_frac))
                                            .rounded(px(2.0))
                                            .bg(rgba(stat.swatch_rgba())),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(84.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_end()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.0))
                                    .text_color(rgba(text_muted()))
                                    .child(format!("{} {:>3.0}%", stat.count, pct)),
                            )
                            .into_any_element(),
                    );
                }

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
                            .h(px(5.0))
                            .cursor_pointer()
                            .bg(if filled {
                                rgba(slider_fill())
                            } else {
                                rgba(slider_track())
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cam.y_slice = target_y.clamp(0, max_y);
                                this.rerender_schematic();
                                cx.notify();
                            }))
                    })
                    .collect();

                let viewport_div = self.build_3d_viewport(&model, false, is_focused, cx);
                let is_3d = !is_fp && !self.cam.orthographic;
                let is_iso = !is_fp && self.cam.orthographic && (self.cam.pitch_deg - 35.264).abs() < 5.0;
                let is_front = !is_fp && self.cam.orthographic && self.cam.pitch_deg.abs() < 5.0;
                let is_top = !is_fp && self.cam.orthographic && self.cam.pitch_deg > 75.0;

                let seg_cam_btn = |id: &'static str,
                                   label: &'static str,
                                   active: bool,
                                   on_click: Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App)>| {
                    div()
                        .id(id)
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .bg(if active {
                            rgba(accent_invert_bg())
                        } else {
                            rgba(0x00000000)
                        })
                        .hover(move |s| {
                            if active {
                                s.bg(rgba(accent_invert_bg()))
                            } else {
                                s.text_color(rgba(text_primary()))
                            }
                        })
                        .text_size(px(11.5))
                        .font_weight(if active {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::NORMAL
                        })
                        .text_color(if active {
                            rgba(accent_invert_text())
                        } else {
                            rgba(text_secondary())
                        })
                        .on_click(move |ev, win, app| on_click(ev, win, app))
                        .child(label)
                };

                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .pt_2()
                    .child(viewport_div)
                    .child(
                        // View Segmented control (3D | Iso | Front | Top) + Grid chip + First Person / Save
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .p(px(2.0))
                                            .rounded(px(6.0))
                                            .bg(rgba(bg_inset()))
                                            .flex()
                                            .items_center()
                                            .gap(px(2.0))
                                            .child(seg_cam_btn(
                                                "cam-persp",
                                                "3D",
                                                is_3d,
                                                Box::new(cx.listener(move |this, _, _, cx| {
                                                    this.cam = CameraState::perspective(max_y);
                                                    this.rerender_schematic();
                                                    cx.notify();
                                                })),
                                            ))
                                            .child(seg_cam_btn(
                                                "cam-iso",
                                                "Iso",
                                                is_iso,
                                                Box::new(cx.listener(move |this, _, _, cx| {
                                                    this.cam = CameraState::isometric(max_y);
                                                    this.rerender_schematic();
                                                    cx.notify();
                                                })),
                                            ))
                                            .child(seg_cam_btn(
                                                "cam-front",
                                                "Front",
                                                is_front,
                                                Box::new(cx.listener(move |this, _, _, cx| {
                                                    this.cam = CameraState::front(max_y);
                                                    this.rerender_schematic();
                                                    cx.notify();
                                                })),
                                            ))
                                            .child(seg_cam_btn(
                                                "cam-top",
                                                "Top",
                                                is_top,
                                                Box::new(cx.listener(move |this, _, _, cx| {
                                                    this.cam = CameraState::top_down(max_y);
                                                    this.rerender_schematic();
                                                    cx.notify();
                                                })),
                                            )),
                                    )
                                    .child(chip_btn(
                                        "cam-grid",
                                        "Grid",
                                        self.cam.show_grid,
                                        cx.listener(move |this, _, _, cx| {
                                            this.cam.show_grid = !this.cam.show_grid;
                                            this.rerender_schematic();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(chip_btn(
                                        "cam-fp-inline",
                                        "Walk",
                                        is_fp,
                                        cx.listener(move |this, _, window, cx| {
                                            if this.cam.first_person {
                                                this.exit_first_person(cx);
                                            } else {
                                                this.enter_first_person(window, cx);
                                            }
                                        }),
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .id("cam-enter-fp-studio")
                                            .h(px(28.0))
                                            .px(px(8.0))
                                            .rounded(px(6.0))
                                            .cursor_pointer()
                                            .bg(rgba(bg_panel()))
                                            .border_1()
                                            .border_color(rgba(border_subtle()))
                                            .hover(|s| s.border_color(rgba(border_active())))
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .text_size(px(11.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgba(text_primary()))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.enter_first_person(window, cx);
                                                cx.emit(ViewerPanelEvent::EnterImmersive);
                                            }))
                                            .child(icon(StudioIcon::Eye, 12.0, text_secondary()))
                                            .child("First Person"),
                                    )
                                    .child(mini_btn(
                                        "cam-expand",
                                        if self.expanded_3d { "Compact" } else { "Expand" },
                                        cx.listener(|this, _, _, cx| {
                                            this.expanded_3d = !this.expanded_3d;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mini_btn(
                                        "btn-export-schem",
                                        "Save .schem",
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
                            ),
                    )
                    .child(dashed_rule(border_subtle()))
                    .child(
                        // Flat Y-Layer Slice control (no redundant inner box)
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(rgba(text_muted()))
                                                    .child("LAYER SLICE"),
                                            )
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(11.5))
                                                    .text_color(rgba(text_primary()))
                                                    .child(format!("{cur_y} / {max_y}")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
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
                                    .rounded(px(2.0))
                                    .overflow_hidden()
                                    .flex()
                                    .flex_row()
                                    .gap(px(1.5))
                                    .children(y_segs),
                            ),
                    )
                    .children(model.preview_note().map(|msg| {
                        div()
                            .px_2()
                            .py_1()
                            .rounded(px(4.0))
                            .bg(rgba(bg_inset()))
                            .text_size(px(11.5))
                            .text_color(rgba(text_secondary()))
                            .child(msg)
                    }))
                    .child(dashed_rule(border_subtle()))
                    .child(
                        // Block Breakdown deck header (uppercase label left, tabular dimensions right)
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgba(text_muted()))
                                            .child("BLOCKS"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(rgba(text_muted()))
                                            .child(format!("{}", model.unique_blocks)),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.0))
                                    .text_color(rgba(text_muted()))
                                    .child(format!(
                                        "{}×{}×{} · {} voxels",
                                        model.dims[0],
                                        model.dims[1],
                                        model.dims[2],
                                        model.voxel_count
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .children(palette_rows),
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
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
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
                            .text_color(rgba(text_muted()))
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
                                rgba(bg_surface_active())
                            } else {
                                rgba(bg_surface())
                            })
                            .border_1()
                            .border_color(if active {
                                rgba(border_active())
                            } else {
                                rgba(border_control())
                            })
                            .text_xs()
                            .text_color(if active {
                                rgba(text_primary())
                            } else {
                                rgba(text_secondary())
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
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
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
                            .text_color(rgba(text_muted()))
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
                            .text_color(rgba(text_secondary()))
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
                            .border_color(rgba(border_subtle()))
                            .children(r.iter().map(|cell| {
                                div()
                                    .flex_1()
                                    .px_1p5()
                                    .py_0p5()
                                    .text_color(rgba(text_primary()))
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
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .font_family(FONT_MONO)
                            .text_xs()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .bg(rgba(bg_surface()))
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
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .font_family(FONT_MONO)
                            .text_xs()
                            .text_color(rgba(text_primary()))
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
                                    .text_color(rgba(text_muted()))
                                    .child(format!("{:>3}", i + 1)),
                            )
                            .child(
                                div()
                                    .text_color(rgba(text_primary()))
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
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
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
                                    .text_color(rgba(text_secondary()))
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
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .font_family(FONT_MONO)
                            .text_xs()
                            .text_color(rgba(text_primary()))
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
                decode_note,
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
                                    text_muted()
                                } else if (0x20..=0x7E).contains(&b) {
                                    text_primary()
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
                                    .text_color(rgba(text_muted()))
                                    .child(format!("{addr:06X}")),
                            )
                            .child(div().flex().items_center().gap(px(2.0)).children(byte_cells))
                            .child(
                                div()
                                    .pl_2()
                                    .border_l_1()
                                    .border_color(rgba(border_subtle()))
                                    .text_color(rgba(text_secondary()))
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
                    .children(decode_note.as_ref().map(|msg| {
                        div()
                            .px_2p5()
                            .py_1p5()
                            .rounded(px(6.0))
                            .bg(rgba(0x4220_06E0))
                            .border_1()
                            .border_color(rgba(0xB453_09CC))
                            .text_xs()
                            .text_color(rgba(0xFDE6_8AFF))
                            .child(msg.clone())
                    }))
                    .child(
                        div()
                            .px_2p5()
                            .py_2()
                            .rounded(px(6.0))
                            .bg(rgba(bg_surface()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(div().text_color(rgba(text_primary())).child(filename))
                                    .child(
                                        div().text_color(rgba(text_muted())).child(format!(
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
                                .child(div().text_color(rgba(text_muted())).child(format!(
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
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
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
                    .text_color(rgba(text_secondary()))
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
        .h(px(28.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .bg(rgba(bg_panel()))
        .hover(|s| s.border_color(rgba(border_active())))
        .border_1()
        .border_color(rgba(border_subtle()))
        .flex()
        .items_center()
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgba(text_primary()))
        .on_click(on_click)
        .child(label)
}

fn chip_btn(
    id: &'static str,
    label: &'static str,
    pressed: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(28.0))
        .px(px(9.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .border_1()
        .bg(if pressed {
            rgba(accent_invert_bg())
        } else {
            rgba(bg_panel())
        })
        .border_color(if pressed {
            rgba(accent_invert_bg())
        } else {
            rgba(border_subtle())
        })
        .hover(move |s| {
            if pressed {
                s.bg(rgba(accent_invert_bg()))
            } else {
                s.border_color(rgba(border_active()))
            }
        })
        .flex()
        .items_center()
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(if pressed {
            rgba(accent_invert_text())
        } else {
            rgba(text_secondary())
        })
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
