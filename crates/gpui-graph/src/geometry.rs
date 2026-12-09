use serde::{Deserialize, Serialize};

/// 2D point or vector in graph world space (or local canvas pixel space).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    pub fn length_sq(self) -> f32 {
        self.x * self.x + self.y * self.y
    }

    pub fn distance(self, other: Self) -> f32 {
        (self - other).length()
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            x: self.x + (other.x - self.x) * t,
            y: self.y + (other.y - self.y) * t,
        }
    }

    pub fn snap(self, grid: f32) -> Self {
        if grid <= 0.0 {
            return self;
        }
        Self {
            x: (self.x / grid).round() * grid,
            y: (self.y / grid).round() * grid,
        }
    }
}

impl std::ops::Add for Vec2 {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl std::ops::AddAssign for Vec2 {
    fn add_assign(&mut self, rhs: Self) {
        self.x += rhs.x;
        self.y += rhs.y;
    }
}

impl std::ops::Sub for Vec2 {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl std::ops::Mul<f32> for Vec2 {
    type Output = Self;
    fn mul(self, rhs: f32) -> Self {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

impl std::ops::Div<f32> for Vec2 {
    type Output = Self;
    fn div(self, rhs: f32) -> Self {
        Self::new(self.x / rhs, self.y / rhs)
    }
}

/// Axis-aligned rectangle in world or local pixel coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_points(a: Vec2, b: Vec2) -> Self {
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_x = a.x.max(b.x);
        let max_y = a.y.max(b.y);
        Self {
            x: min_x,
            y: min_y,
            w: max_x - min_x,
            h: max_y - min_y,
        }
    }

    pub fn min(self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }

    pub fn max(self) -> Vec2 {
        Vec2::new(self.x + self.w, self.y + self.h)
    }

    pub fn center(self) -> Vec2 {
        Vec2::new(self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    pub fn contains_point(self, p: Vec2) -> bool {
        p.x >= self.x && p.x <= self.x + self.w && p.y >= self.y && p.y <= self.y + self.h
    }

    pub fn intersects(self, other: Self) -> bool {
        self.x <= other.x + other.w
            && self.x + self.w >= other.x
            && self.y <= other.y + other.h
            && self.y + self.h >= other.y
    }

    pub fn expand(self, margin: f32) -> Self {
        Self {
            x: self.x - margin,
            y: self.y - margin,
            w: self.w + margin * 2.0,
            h: self.h + margin * 2.0,
        }
    }

    pub fn union(self, other: Self) -> Self {
        let min_x = self.x.min(other.x);
        let min_y = self.y.min(other.y);
        let max_x = (self.x + self.w).max(other.x + other.w);
        let max_y = (self.y + self.h).max(other.y + other.h);
        Self {
            x: min_x,
            y: min_y,
            w: max_x - min_x,
            h: max_y - min_y,
        }
    }
}

/// Horizontal edge anchored when an opened graph is wider than the canvas at `min_readable_zoom`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InitialFrameAnchor {
    /// Anchor the left (input/start) edge at padding.
    #[default]
    Start,
    /// Anchor the right (output/end) edge at padding, centered vertically, so compact panels
    /// open directly on the output and final build nodes while upstream nodes pan off-left.
    End,
}

/// Camera / viewport transform between graph world coordinates and canvas-local pixels.
///
/// Mapping: `screen = world * zoom + pan`
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub pan: Vec2,
    pub zoom: f32,
    pub min_zoom: f32,
    pub max_zoom: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            pan: Vec2::new(64.0, 64.0),
            zoom: 1.0,
            min_zoom: 0.15,
            max_zoom: 2.5,
        }
    }
}

impl Viewport {
    pub fn world_to_screen(&self, world: Vec2) -> Vec2 {
        Vec2::new(
            world.x * self.zoom + self.pan.x,
            world.y * self.zoom + self.pan.y,
        )
    }

    pub fn screen_to_world(&self, screen: Vec2) -> Vec2 {
        Vec2::new(
            (screen.x - self.pan.x) / self.zoom,
            (screen.y - self.pan.y) / self.zoom,
        )
    }

    pub fn world_rect_to_screen(&self, rect: Rect) -> Rect {
        let min = self.world_to_screen(rect.min());
        Rect::new(min.x, min.y, rect.w * self.zoom, rect.h * self.zoom)
    }

    /// World-space rectangle currently visible inside a canvas of size `(width, height)`.
    pub fn visible_world_rect(&self, canvas_w: f32, canvas_h: f32) -> Rect {
        let min = self.screen_to_world(Vec2::ZERO);
        let max = self.screen_to_world(Vec2::new(canvas_w, canvas_h));
        Rect::from_points(min, max)
    }

    /// Zoom around a focal point in canvas-local pixel coordinates so the world point
    /// under the cursor stays stationary.
    pub fn zoom_at(&mut self, screen_focal: Vec2, factor: f32) {
        let before = self.screen_to_world(screen_focal);
        let new_zoom = (self.zoom * factor).clamp(self.min_zoom, self.max_zoom);
        self.zoom = new_zoom;
        self.pan = Vec2::new(
            screen_focal.x - before.x * self.zoom,
            screen_focal.y - before.y * self.zoom,
        );
    }

    /// Frame a graph for reading when it opens: fit it if that keeps it legible, otherwise show
    /// its start (left edge, and top if it is too tall) at `min_readable_zoom`.
    pub fn frame_for_reading(
        &mut self,
        world_bounds: Rect,
        canvas_w: f32,
        canvas_h: f32,
        padding: f32,
        min_readable_zoom: f32,
    ) {
        self.frame_for_reading_aligned(
            world_bounds,
            canvas_w,
            canvas_h,
            padding,
            min_readable_zoom,
            InitialFrameAnchor::Start,
            None,
        );
    }

    /// Frame a graph for reading with a configurable horizontal anchor (`Start` or `End`) and an
    /// optional vertical focus coordinate (used when centering the output end vertically).
    #[allow(clippy::too_many_arguments)]
    pub fn frame_for_reading_aligned(
        &mut self,
        world_bounds: Rect,
        canvas_w: f32,
        canvas_h: f32,
        padding: f32,
        min_readable_zoom: f32,
        anchor: InitialFrameAnchor,
        vertical_focus_y: Option<f32>,
    ) {
        if canvas_w <= padding * 2.0 || canvas_h <= padding * 2.0 {
            return;
        }
        let avail_w = canvas_w - padding * 2.0;
        let avail_h = canvas_h - padding * 2.0;
        let bw = world_bounds.w.max(1.0);
        let bh = world_bounds.h.max(1.0);
        let fit = (avail_w / bw).min(avail_h / bh);
        let zoom = fit
            .clamp(min_readable_zoom, 1.0)
            .clamp(self.min_zoom, self.max_zoom);
        self.zoom = zoom;
        let center = world_bounds.center();
        let x = if bw * zoom > avail_w {
            match anchor {
                InitialFrameAnchor::Start => padding - world_bounds.x * zoom,
                InitialFrameAnchor::End => {
                    (canvas_w - padding) - (world_bounds.x + world_bounds.w) * zoom
                }
            }
        } else {
            canvas_w * 0.5 - center.x * zoom
        };
        let y = if let Some(focus_y) = vertical_focus_y {
            canvas_h * 0.5 - focus_y * zoom
        } else if bh * zoom > avail_h {
            match anchor {
                InitialFrameAnchor::Start => padding - world_bounds.y * zoom,
                InitialFrameAnchor::End => canvas_h * 0.5 - center.y * zoom,
            }
        } else {
            canvas_h * 0.5 - center.y * zoom
        };
        self.pan = Vec2::new(x, y);
    }

    /// Fit a world bounding rectangle cleanly inside `(canvas_w, canvas_h)` with pixel padding.
    pub fn fit_rect(&mut self, world_bounds: Rect, canvas_w: f32, canvas_h: f32, padding: f32) {
        if canvas_w <= padding * 2.0 || canvas_h <= padding * 2.0 {
            return;
        }
        let avail_w = (canvas_w - padding * 2.0).max(1.0);
        let avail_h = (canvas_h - padding * 2.0).max(1.0);
        let bw = world_bounds.w.max(1.0);
        let bh = world_bounds.h.max(1.0);
        let zoom = (avail_w / bw)
            .min(avail_h / bh)
            .clamp(self.min_zoom, 1.0_f32.min(self.max_zoom));
        self.zoom = zoom;
        let center = world_bounds.center();
        self.pan = Vec2::new(
            canvas_w * 0.5 - center.x * zoom,
            canvas_h * 0.5 - center.y * zoom,
        );
    }
}

/// Cubic Bezier wire curve with horizontal node-graph tangents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubicBezier {
    pub p0: Vec2,
    pub p1: Vec2,
    pub p2: Vec2,
    pub p3: Vec2,
}

impl CubicBezier {
    /// Construct a horizontal S-curve wire between an output port `from` and input port `to`.
    pub fn wire(from: Vec2, to: Vec2) -> Self {
        let dx = (to.x - from.x).abs();
        let dy = (to.y - from.y).abs();
        // When routing backwards (to.x < from.x), add extra loop tension so the wire clears nodes nicely.
        let handle = if to.x >= from.x {
            (dx * 0.5).clamp(40.0, 260.0)
        } else {
            (dx * 0.45 + dy * 0.25 + 60.0).clamp(70.0, 320.0)
        };
        Self {
            p0: from,
            p1: Vec2::new(from.x + handle, from.y),
            p2: Vec2::new(to.x - handle, to.y),
            p3: to,
        }
    }

    pub fn eval(&self, t: f32) -> Vec2 {
        let u = 1.0 - t;
        let tt = t * t;
        let uu = u * u;
        let uuu = uu * u;
        let ttt = tt * t;
        Vec2::new(
            uuu * self.p0.x + 3.0 * uu * t * self.p1.x + 3.0 * u * tt * self.p2.x + ttt * self.p3.x,
            uuu * self.p0.y + 3.0 * uu * t * self.p1.y + 3.0 * u * tt * self.p2.y + ttt * self.p3.y,
        )
    }

    /// Coarse bounding box of the control polygon (guaranteed to contain the curve).
    pub fn control_bounds(&self) -> Rect {
        let min_x = self.p0.x.min(self.p1.x).min(self.p2.x).min(self.p3.x);
        let min_y = self.p0.y.min(self.p1.y).min(self.p2.y).min(self.p3.y);
        let max_x = self.p0.x.max(self.p1.x).max(self.p2.x).max(self.p3.x);
        let max_y = self.p0.y.max(self.p1.y).max(self.p2.y).max(self.p3.y);
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }

    /// Approximate minimum Euclidean distance from point `p` to this cubic Bezier curve.
    pub fn distance_to_point(&self, p: Vec2, samples: usize) -> f32 {
        let n = samples.max(4);
        let mut prev = self.p0;
        let mut min_d_sq = f32::INFINITY;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let cur = self.eval(t);
            let d_sq = point_to_segment_dist_sq(p, prev, cur);
            if d_sq < min_d_sq {
                min_d_sq = d_sq;
            }
            prev = cur;
        }
        min_d_sq.sqrt()
    }

    /// Check whether a line segment `a..b` (e.g. from a wire-cut gesture) crosses this Bezier curve.
    pub fn intersects_segment(&self, a: Vec2, b: Vec2, samples: usize) -> bool {
        let seg_bounds = Rect::from_points(a, b);
        if !self.control_bounds().intersects(seg_bounds) {
            return false;
        }
        let n = samples.max(8);
        let mut prev = self.p0;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let cur = self.eval(t);
            if segments_intersect(a, b, prev, cur) {
                return true;
            }
            prev = cur;
        }
        false
    }
}

pub fn point_to_segment_dist_sq(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq <= 1e-6 {
        return (p - a).length_sq();
    }
    let ap = p - a;
    let t = ((ap.x * ab.x + ap.y * ab.y) / len_sq).clamp(0.0, 1.0);
    let proj = Vec2::new(a.x + ab.x * t, a.y + ab.y * t);
    (p - proj).length_sq()
}

pub fn segments_intersect(a1: Vec2, a2: Vec2, b1: Vec2, b2: Vec2) -> bool {
    fn cross(o: Vec2, a: Vec2, b: Vec2) -> f32 {
        (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
    }
    fn on_seg(p: Vec2, q: Vec2, r: Vec2) -> bool {
        q.x <= p.x.max(r.x) + 1e-4
            && q.x >= p.x.min(r.x) - 1e-4
            && q.y <= p.y.max(r.y) + 1e-4
            && q.y >= p.y.min(r.y) - 1e-4
    }

    let d1 = cross(a1, a2, b1);
    let d2 = cross(a1, a2, b2);
    let d3 = cross(b1, b2, a1);
    let d4 = cross(b1, b2, a2);

    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    if d1.abs() < 1e-5 && on_seg(a1, b1, a2) {
        return true;
    }
    if d2.abs() < 1e-5 && on_seg(a1, b2, a2) {
        return true;
    }
    if d3.abs() < 1e-5 && on_seg(b1, a1, b2) {
        return true;
    }
    if d4.abs() < 1e-5 && on_seg(b1, a2, b2) {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_graph_opens_at_its_start_and_stays_readable() {
        let mut viewport = Viewport::default();
        // 2200 wide in an 800 wide canvas would fit at about 31%.
        viewport.frame_for_reading(Rect::new(12.0, 12.0, 2200.0, 500.0), 800.0, 600.0, 56.0, 0.65);

        assert_eq!(viewport.zoom, 0.65);
        // Its left edge sits at the padding; it is centred vertically.
        assert!((viewport.world_to_screen(Vec2::new(12.0, 0.0)).x - 56.0).abs() < 0.01);
        assert!((viewport.world_to_screen(Vec2::new(0.0, 262.0)).y - 300.0).abs() < 0.01);
    }

    #[test]
    fn a_small_graph_opens_centred_at_full_size() {
        let mut viewport = Viewport::default();
        viewport.frame_for_reading(Rect::new(0.0, 0.0, 300.0, 200.0), 800.0, 600.0, 56.0, 0.65);

        assert_eq!(viewport.zoom, 1.0);
        let centre = viewport.world_to_screen(Vec2::new(150.0, 100.0));
        assert!((centre.x - 400.0).abs() < 0.01 && (centre.y - 300.0).abs() < 0.01);
    }

    #[test]
    fn zooming_keeps_the_point_under_the_cursor() {
        let mut viewport = Viewport::default();
        let cursor = Vec2::new(250.0, 120.0);
        let before = viewport.screen_to_world(cursor);
        viewport.zoom_at(cursor, 1.15);
        let after = viewport.screen_to_world(cursor);

        assert!((before.x - after.x).abs() < 0.01 && (before.y - after.y).abs() < 0.01);
    }

    #[test]
    fn compact_panel_opens_readable_centered_on_output_end() {
        let mut viewport = Viewport::default();
        // 6-node Watchtower-sized graph (~1200 x 380) in a 540 x 620 720p right dock.
        let bounds = Rect::new(20.0, 40.0, 1200.0, 380.0);
        viewport.frame_for_reading_aligned(
            bounds,
            540.0,
            620.0,
            44.0,
            0.80,
            InitialFrameAnchor::End,
            None,
        );

        assert!((viewport.zoom - 0.80).abs() < 1e-4);
        // Right (output) edge sits cleanly at canvas_w - padding (496 px), upstream pans off-left.
        let right_edge_screen = viewport.world_to_screen(Vec2::new(bounds.x + bounds.w, 0.0)).x;
        assert!((right_edge_screen - (540.0 - 44.0)).abs() < 0.01);
        // Vertically dead-centered in the 620 px canvas (310 px).
        let mid_y_screen = viewport.world_to_screen(Vec2::new(0.0, bounds.center().y)).y;
        assert!((mid_y_screen - 310.0).abs() < 0.01);
    }
}
