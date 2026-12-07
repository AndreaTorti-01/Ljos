//! Interactive crop and straighten tool: draws the photo turned under an upright crop
//! box and edits `Geometry` from pointer drags. The math lives in `crate::crop`.
//!
//! View model: the oriented photo is drawn as a textured quad turned by −angle, so the
//! crop rectangle is upright on screen and its local frame is the screen frame scaled by
//! `k`. A `View` is that scale plus the screen position of the image center. When idle
//! the view fits the whole turned photo in the canvas; during a drag it is frozen (and
//! while rotating it is pinned to the crop center, so the box stays put and the photo
//! turns beneath it). After a rotation it eases back to the fit. In crop mode only the
//! knob above the box rotates; a press outside the box does nothing.
//!
//! Every drag result is computed from the state captured when the button went down and
//! the current pointer position, so slow frames (big pointer jumps) give the same result
//! as a smooth drag.

use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2, epaint::Mesh, pos2, vec2};

use super::theme;
use crate::crop::{self, Crop, Handle, V2, v2};
use crate::settings::Geometry;

/// Space kept around the turned photo, screen px.
const MARGIN: f32 = 28.0;
/// Height of the angle ruler (straighten mode), at the top of the canvas.
const RULER_H: f32 = 54.0;
/// Hit distance of corner handles and edges, screen px.
const HANDLE_HIT: f32 = 13.0;
const EDGE_HIT: f32 = 9.0;
/// Rotation knob: stem length and knob radius.
const KNOB_STEM: f32 = 16.0;
const KNOB_R: f32 = 5.5;
/// Smallest crop side, screen px at the drag's zoom.
const MIN_SIDE_SCREEN: f64 = 24.0;
/// Ruler sensitivity, degrees per screen px (Shift: 10× finer).
const DEG_PER_PX: f64 = 0.04;
/// Re-fit animation after a rotation.
const ANIM_SECS: f64 = 0.25;
/// Straighten lines shorter than this (screen px) are ignored.
const MIN_LINE: f32 = 10.0;
/// Cells of the fine grid along the crop's long side (the short side gets as many as
/// keep them about square). Fixed: turning or resizing never changes the count.
const FINE_GRID: f32 = 24.0;

const DIM: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 153);
const OUTLINE: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 110);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CropMode {
    Crop,
    Straighten,
}

/// What a press grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grab {
    Move,
    Handle(Handle),
    /// Outside the crop box: nothing.
    Nothing,
    /// The knob above the box: rotates around the crop center.
    Knob,
    Ruler,
    Line,
}

impl Grab {
    fn rotates(self) -> bool {
        matches!(self, Grab::Knob | Grab::Ruler | Grab::Line)
    }
}

/// Screen transform: image px → screen is `t + k·R(−angle)·(p − image center)`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    k: f32,
    t: Pos2,
}

#[derive(Clone, Debug)]
struct Drag {
    grab: Grab,
    start: Crop,
    press: Pos2,
    view: View,
    /// Screen position of the crop center at the press; the rotation pivot.
    pivot: Pos2,
    /// Ruler: angle and pointer x the current sensitivity is measured from (rebased when
    /// Shift changes).
    base_angle: f64,
    base_x: f32,
    shift: bool,
    /// The pointer has left the press position: from now on the drag writes `g`.
    moved: bool,
    /// Current pointer position.
    pos: Pos2,
}

struct Anim {
    from: View,
    t0: f64,
}

pub struct CropTool {
    view: Option<View>,
    anim: Option<Anim>,
    drag: Option<Drag>,
    dims: (f32, f32),
    mode: Option<CropMode>,
    /// After a reset with the button held, ignore that press until it is released.
    wait_release: bool,
}

impl Default for CropTool {
    fn default() -> Self {
        Self::new()
    }
}

/// Maps between image px and the screen for one frame.
#[derive(Clone, Copy)]
struct Xf {
    view: View,
    sin: f32,
    cos: f32,
    w: f32,
    h: f32,
}

impl Xf {
    fn new(view: View, angle_deg: f32, w: f32, h: f32) -> Xf {
        let (sin, cos) = angle_deg.to_radians().sin_cos();
        Xf { view, sin, cos, w, h }
    }
    fn to_screen(self, p: V2) -> Pos2 {
        let (dx, dy) = (p.x as f32 - self.w / 2.0, p.y as f32 - self.h / 2.0);
        self.view.t + self.view.k * vec2(self.cos * dx + self.sin * dy, -self.sin * dx + self.cos * dy)
    }
    fn to_image(self, q: Pos2) -> V2 {
        let e = (q - self.view.t) / self.view.k;
        v2((self.cos * e.x - self.sin * e.y + self.w / 2.0) as f64, (self.sin * e.x + self.cos * e.y + self.h / 2.0) as f64)
    }
    /// The crop box on screen (upright).
    fn crop_rect(&self, c: &Crop) -> Rect {
        let center = self.to_screen(c.center());
        Rect::from_center_size(center, vec2(2.0 * c.hw as f32, 2.0 * c.hh as f32) * self.view.k)
    }
    fn photo_quad(&self) -> [Pos2; 4] {
        let (w, h) = (self.w as f64, self.h as f64);
        [self.to_screen(v2(0.0, 0.0)), self.to_screen(v2(w, 0.0)), self.to_screen(v2(w, h)), self.to_screen(v2(0.0, h))]
    }
}

/// The view that fits the whole photo turned by −angle in `area`.
fn fit_view(area: Rect, angle_deg: f32, w: f32, h: f32) -> View {
    let (s, c) = angle_deg.to_radians().sin_cos();
    let (bw, bh) = (w * c.abs() + h * s.abs(), w * s.abs() + h * c.abs());
    let aw = (area.width() - 2.0 * MARGIN).max(16.0);
    let ah = (area.height() - 2.0 * MARGIN).max(16.0);
    View { k: (aw / bw).min(ah / bh).max(1e-6), t: area.center() }
}

/// The view pinned so that the crop center is at `pivot` (rotation drags).
fn pinned_view(k: f32, pivot: Pos2, center: V2, angle_deg: f32, w: f32, h: f32) -> View {
    let probe = Xf::new(View { k, t: Pos2::ZERO }, angle_deg, w, h);
    let at = probe.to_screen(center);
    View { k, t: pivot - at.to_vec2() }
}

fn ease(p: f64) -> f32 {
    let p = p.clamp(0.0, 1.0);
    (1.0 - (1.0 - p).powi(3)) as f32
}

fn lerp_view(a: View, b: View, p: f32) -> View {
    View { k: a.k + (b.k - a.k) * p, t: a.t + (b.t - a.t) * p }
}

/// Signed angle (radians, clockwise positive on screen) from `a` to `b`.
fn screen_angle(a: Vec2, b: Vec2) -> f64 {
    let cross = (a.x * b.y - a.y * b.x) as f64;
    let dot = (a.x * b.x + a.y * b.y) as f64;
    cross.atan2(dot)
}

pub fn format_angle(a: f32) -> String {
    let a = (a * 100.0).round() / 100.0;
    if a < 0.0 { format!("\u{2212}{:.2}°", -a) } else { format!("{:.2}°", a.abs()) }
}

impl CropTool {
    pub fn new() -> Self {
        Self { view: None, anim: None, drag: None, dims: (0.0, 0.0), mode: None, wait_release: false }
    }

    /// Forget view and drag state (new photo, tool left).
    pub fn reset(&mut self) {
        *self = Self { wait_release: true, ..Self::new() };
    }

    /// A drag is in progress.
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The system cursor is hidden for a drag (the knob's rotation cursor is drawn).
    pub fn hides_cursor(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.grab == Grab::Knob)
    }

    /// Area the photo is fitted in, and the ruler (straighten mode).
    fn layout(canvas: Rect, mode: CropMode) -> (Rect, Option<Rect>) {
        match mode {
            CropMode::Crop => (canvas, None),
            CropMode::Straighten => {
                let ruler = Rect::from_min_max(canvas.min, pos2(canvas.right(), canvas.top() + RULER_H));
                (Rect::from_min_max(pos2(canvas.left(), ruler.bottom()), canvas.max), Some(ruler))
            }
        }
    }

    /// What a press at `p` grabs.
    fn hit(p: Pos2, r: Rect, ruler: Option<Rect>, mode: CropMode) -> Grab {
        match mode {
            CropMode::Straighten => {
                if ruler.is_some_and(|ru| ru.contains(p)) {
                    Grab::Ruler
                } else {
                    Grab::Line
                }
            }
            CropMode::Crop => {
                let knob = pos2(r.center().x, r.top() - KNOB_STEM - KNOB_R);
                if p.distance(knob) <= KNOB_R + 6.0 {
                    return Grab::Knob;
                }
                for dx in [-1i8, 1] {
                    for dy in [-1i8, 1] {
                        let c = pos2(if dx < 0 { r.left() } else { r.right() }, if dy < 0 { r.top() } else { r.bottom() });
                        if (p.x - c.x).abs() <= HANDLE_HIT && (p.y - c.y).abs() <= HANDLE_HIT {
                            return Grab::Handle((dx, dy));
                        }
                    }
                }
                let in_y = p.y >= r.top() && p.y <= r.bottom();
                let in_x = p.x >= r.left() && p.x <= r.right();
                // Edges grab along their whole length; edge midpoints also within HANDLE_HIT.
                let mid_hit = |d: f32, along: f32, half: f32| d <= HANDLE_HIT && along.abs() <= half.max(HANDLE_HIT);
                if in_y && (p.x - r.left()).abs() <= EDGE_HIT || mid_hit((p.x - r.left()).abs(), p.y - r.center().y, 10.0) {
                    return Grab::Handle((-1, 0));
                }
                if in_y && (p.x - r.right()).abs() <= EDGE_HIT || mid_hit((p.x - r.right()).abs(), p.y - r.center().y, 10.0) {
                    return Grab::Handle((1, 0));
                }
                if in_x && (p.y - r.top()).abs() <= EDGE_HIT || mid_hit((p.y - r.top()).abs(), p.x - r.center().x, 10.0) {
                    return Grab::Handle((0, -1));
                }
                if in_x && (p.y - r.bottom()).abs() <= EDGE_HIT || mid_hit((p.y - r.bottom()).abs(), p.x - r.center().x, 10.0) {
                    return Grab::Handle((0, 1));
                }
                if r.contains(p) { Grab::Move } else { Grab::Nothing }
            }
        }
    }

    fn cursor(grab: Grab) -> CursorIcon {
        match grab {
            Grab::Move => CursorIcon::Move,
            Grab::Handle((dx, dy)) => match (dx, dy) {
                (-1, -1) | (1, 1) => CursorIcon::ResizeNwSe,
                (1, -1) | (-1, 1) => CursorIcon::ResizeNeSw,
                (_, 0) => CursorIcon::ResizeHorizontal,
                _ => CursorIcon::ResizeVertical,
            },
            Grab::Nothing => CursorIcon::Default,
            // Drawn by `rotate_cursor`: no system cursor turns.
            Grab::Knob => CursorIcon::None,
            Grab::Ruler => CursorIcon::ResizeHorizontal,
            Grab::Line => CursorIcon::Crosshair,
        }
    }

    /// One frame: draws the photo and the overlay inside `canvas` and edits `g`.
    /// `resp` is a Sense::click_and_drag() response covering `canvas`.
    /// `image` is a texture of the WHOLE oriented, unrotated, uncropped photo (UV (0,0)-(1,1) = image px (0,0)-(ow,oh)).
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, ui: &mut egui::Ui, resp: &egui::Response, canvas: egui::Rect, image: egui::TextureId, ow: f32, oh: f32, mode: CropMode, g: &mut Geometry) {
        let painter = ui.painter_at(canvas);
        painter.rect_filled(canvas, 0.0, theme::CANVAS);
        if !(ow > 0.0 && oh > 0.0 && canvas.width() > 1.0 && canvas.height() > 1.0) {
            return;
        }
        let (w, h) = (ow as f64, oh as f64);
        if self.dims != (ow, oh) {
            self.reset();
            self.dims = (ow, oh);
        }
        let (now, latest, origin, down, shift, double) = ui.input(|i| {
            (i.time, i.pointer.latest_pos(), i.pointer.press_origin(), i.pointer.primary_down(), i.modifiers.shift, i.pointer.button_double_clicked(egui::PointerButton::Primary))
        });
        let (area, ruler) = Self::layout(canvas, mode);
        if !down {
            self.wait_release = false;
        }

        // Settled view (fit, possibly easing in).
        if self.mode != Some(mode) {
            if self.mode.is_some()
                && let Some(v) = self.view
            {
                self.anim = Some(Anim { from: v, t0: now });
            }
            self.mode = Some(mode);
            if self.drag.take().is_some() {
                self.wait_release = true;
            }
        }
        if self.drag.is_none() {
            // `g` may have changed from outside (undo, aspect combo, sidecar).
            crop::normalize(g, w, h);
        }
        let settled = |anim: &Option<Anim>, angle: f32| -> (View, bool) {
            let target = fit_view(area, angle, ow, oh);
            match anim {
                Some(a) if now - a.t0 < ANIM_SECS => (lerp_view(a.from, target, ease((now - a.t0) / ANIM_SECS)), true),
                _ => (target, false),
            }
        };
        let (idle_view, _) = settled(&self.anim, g.angle);

        // Press: decide what is grabbed where the button went down.
        if self.drag.is_none()
            && down
            && !self.wait_release
            && resp.is_pointer_button_down_on()
            && let Some(o) = origin
            && canvas.contains(o)
        {
            let view = self.view.unwrap_or(idle_view);
            let xf = Xf::new(view, g.angle, ow, oh);
            let start = Crop::from_geometry(g, w, h);
            let r = xf.crop_rect(&start);
            let grab = Self::hit(o, r, ruler, mode);
            self.anim = None;
            self.drag = Some(Drag { grab, start, press: o, view, pivot: r.center(), base_angle: start.angle.to_degrees(), base_x: o.x, shift, moved: false, pos: o });
        }

        // Drag update, from the start state and the current pointer only.
        let mut line_result = None;
        if let Some(d) = &mut self.drag {
            let p = latest.unwrap_or(d.pos);
            d.pos = p;
            if p.distance(d.press) > 0.5 {
                d.moved = true;
            }
            let k = d.view.k as f64;
            let delta = v2(((p.x - d.press.x) as f64) / k, ((p.y - d.press.y) as f64) / k);
            let new = match d.grab {
                Grab::Move => Some(crop::move_by(&d.start, delta, w, h)),
                Grab::Handle(hd) => {
                    let min = (MIN_SIDE_SCREEN / k).max(1.0).min(w.min(h) / 4.0);
                    let target = d.start.handle_pos(hd) + delta;
                    Some(crop::resize(&d.start, hd, target, g.aspect as f64, min, w, h))
                }
                Grab::Nothing => None,
                Grab::Knob => {
                    let a = screen_angle(d.press - d.pivot, p - d.pivot);
                    Some(crop::rotate(&d.start, d.start.angle.to_degrees() - a.to_degrees(), w, h))
                }
                Grab::Ruler => {
                    let sens = |s: bool| if s { DEG_PER_PX / 10.0 } else { DEG_PER_PX };
                    if shift != d.shift {
                        // Rebase so that changing the sensitivity doesn't jump.
                        d.base_angle -= (p.x - d.base_x) as f64 * sens(d.shift);
                        d.base_x = p.x;
                        d.shift = shift;
                    }
                    let a = (d.base_angle - (p.x - d.base_x) as f64 * sens(d.shift)).clamp(-crop::MAX_ANGLE, crop::MAX_ANGLE);
                    Some(crop::rotate(&d.start, a, w, h))
                }
                Grab::Line => None,
            };
            if d.moved
                && let Some(c) = new
            {
                c.write(g, w, h);
            }
            if !down {
                if d.grab == Grab::Line && d.press.distance(p) >= MIN_LINE {
                    let xf = Xf::new(d.view, d.start.angle.to_degrees() as f32, ow, oh);
                    line_result = crop::angle_from_line(xf.to_image(d.press), xf.to_image(p));
                }
                if let Some(a) = line_result {
                    crop::rotate(&d.start, a, w, h).write(g, w, h);
                }
                // Hand over to the idle view, easing from where the drag left the photo.
                let end_view = if d.grab.rotates() { pinned_view(d.view.k, d.pivot, d.start.center(), g.angle, ow, oh) } else { d.view };
                self.anim = Some(Anim { from: end_view, t0: now });
                self.drag = None;
            }
        }

        // Double-click on the ruler: level.
        if double
            && mode == CropMode::Straighten
            && resp.hovered()
            && let (Some(ru), Some(o)) = (ruler, latest)
            && ru.contains(o)
            && g.angle != 0.0
        {
            let start = Crop::from_geometry(g, w, h);
            if let Some(v) = self.view {
                self.anim = Some(Anim { from: v, t0: now });
            }
            crop::rotate(&start, 0.0, w, h).write(g, w, h);
        }

        // The view for this frame.
        let view = match &self.drag {
            Some(d) if d.grab.rotates() => pinned_view(d.view.k, d.pivot, d.start.center(), g.angle, ow, oh),
            Some(d) => d.view,
            None => {
                let (v, animating) = settled(&self.anim, g.angle);
                if animating {
                    ui.ctx().request_repaint();
                } else {
                    self.anim = None;
                }
                v
            }
        };
        self.view = Some(view);
        let xf = Xf::new(view, g.angle, ow, oh);
        let c = Crop::from_geometry(g, w, h);
        let r = xf.crop_rect(&c);

        // Hover and cursor.
        let hover_grab = latest.filter(|p| resp.hovered() && canvas.contains(*p)).map(|p| Self::hit(p, r, ruler, mode));
        let active = self.drag.as_ref().map(|d| d.grab);
        if let Some(gr) = active.or(hover_grab) {
            ui.ctx().set_cursor_icon(Self::cursor(gr));
        }
        let hot = active.or(hover_grab);

        // Photo, then the dimmed surround.
        let quad = xf.photo_quad();
        let mut mesh = Mesh::with_texture(image);
        let uvs = [pos2(0.0, 0.0), pos2(1.0, 0.0), pos2(1.0, 1.0), pos2(0.0, 1.0)];
        for (p, uv) in quad.iter().zip(uvs) {
            mesh.vertices.push(egui::epaint::Vertex { pos: *p, uv, color: Color32::WHITE });
        }
        mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
        painter.add(mesh);
        painter.add(dim_mesh(&quad, r));

        // Grid.
        let rotating = active.is_some_and(|a| matches!(a, Grab::Knob | Grab::Ruler));
        if mode == CropMode::Straighten || rotating {
            let alpha = if rotating { 60 } else { 38 };
            fine_grid(&painter, r, Color32::from_white_alpha(alpha));
        } else {
            let st = Stroke::new(1.0, Color32::from_white_alpha(90));
            for i in 1..3 {
                let x = r.left() + r.width() * i as f32 / 3.0;
                let y = r.top() + r.height() * i as f32 / 3.0;
                painter.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], st);
                painter.line_segment([pos2(r.left(), y), pos2(r.right(), y)], st);
            }
        }

        // Border.
        painter.rect_stroke(r, 0.0, Stroke::new(3.5, OUTLINE), StrokeKind::Middle);
        painter.rect_stroke(r, 0.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Middle);

        if mode == CropMode::Crop {
            draw_handles(&painter, r, hot);
        }

        // Angle label while rotating.
        if rotating {
            label(&painter, pos2(r.center().x, r.top() + 14.0), Align2::CENTER_TOP, &format_angle(g.angle), false);
        }

        // Straighten line in progress.
        if let Some(d) = &self.drag
            && d.grab == Grab::Line
        {
            let (a, b) = (d.press, d.pos);
            painter.line_segment([a, b], Stroke::new(4.0, OUTLINE));
            painter.line_segment([a, b], Stroke::new(1.5, theme::ACCENT));
            painter.circle_filled(a, 3.0, theme::ACCENT);
            if a.distance(b) >= MIN_LINE {
                let xf0 = Xf::new(d.view, d.start.angle.to_degrees() as f32, ow, oh);
                if let Some(ang) = crop::angle_from_line(xf0.to_image(a), xf0.to_image(b)) {
                    label(&painter, b + vec2(12.0, 12.0), Align2::LEFT_TOP, &format_angle(ang as f32), false);
                }
            }
        }

        if let Some(ru) = ruler {
            draw_ruler(&painter, ru, g.angle, active == Some(Grab::Ruler) || hover_grab == Some(Grab::Ruler));
        }
        if active.or(hover_grab) == Some(Grab::Knob)
            && let Some(p) = latest
        {
            rotate_cursor(&ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("rotate cursor"))), p);
        }
    }
}

/// The rotation cursor: an arc over the pointer, symmetric left to right, with an
/// arrowhead at each end, white on a dark outline.
fn rotate_cursor(painter: &egui::Painter, at: Pos2) {
    use std::f32::consts::PI;
    let r = 10.0;
    let c = at + vec2(0.0, 4.0);
    let (a0, a1) = (-PI * 0.8, -PI * 0.2);
    let arc: Vec<Pos2> = (0..=12).map(|i| a0 + (a1 - a0) * i as f32 / 12.0).map(|a| c + vec2(a.cos(), a.sin()) * r).collect();
    let head = |tip: Pos2, dir: Vec2| {
        let n = vec2(-dir.y, dir.x);
        vec![tip + dir * 4.5, tip + n * 4.0, tip - n * 4.0]
    };
    // Tangents at the ends, pointing away from the arc.
    let h0 = head(arc[0], vec2(a0.sin(), -a0.cos()));
    let h1 = head(arc[12], vec2(-a1.sin(), a1.cos()));
    for (w, col) in [(4.0, Color32::from_black_alpha(200)), (1.6, Color32::WHITE)] {
        painter.add(egui::Shape::line(arc.clone(), Stroke::new(w, col)));
        let st = if w > 2.0 { Stroke::new(2.0, col) } else { Stroke::NONE };
        let fill = if w > 2.0 { Color32::from_black_alpha(200) } else { Color32::WHITE };
        painter.add(egui::Shape::convex_polygon(h0.clone(), fill, st));
        painter.add(egui::Shape::convex_polygon(h1.clone(), fill, st));
    }
}

/// Clips a convex polygon to `x ≤ v` (`keep_le`) or `x ≥ v` (axis 0), or the same on y
/// (axis 1). The cut coordinate is set exactly, so pieces cut on the same line share
/// their boundary with no gap or overlap.
fn clip_axis(poly: &[Pos2], axis: usize, v: f32, keep_le: bool) -> Vec<Pos2> {
    let co = |p: Pos2| if axis == 0 { p.x } else { p.y };
    let inside = |p: Pos2| if keep_le { co(p) <= v } else { co(p) >= v };
    let mut out = Vec::with_capacity(poly.len() + 2);
    for i in 0..poly.len() {
        let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
        if inside(p) {
            out.push(p);
        }
        if inside(p) != inside(q) {
            let t = (v - co(p)) / (co(q) - co(p));
            let mut x = p + (q - p) * t;
            if axis == 0 {
                x.x = v;
            } else {
                x.y = v;
            }
            out.push(x);
        }
    }
    out
}

/// The photo quad minus the crop rectangle, as four disjoint convex pieces (above,
/// below, left and right of the crop), in one mesh: nothing is covered twice.
fn dim_mesh(quad: &[Pos2; 4], r: Rect) -> Mesh {
    let mut mesh = Mesh::default();
    let above = clip_axis(quad, 1, r.top(), true);
    let below = clip_axis(quad, 1, r.bottom(), false);
    let band = clip_axis(&clip_axis(quad, 1, r.top(), false), 1, r.bottom(), true);
    let left = clip_axis(&band, 0, r.left(), true);
    let right = clip_axis(&band, 0, r.right(), false);
    for piece in [above, below, left, right] {
        if piece.len() < 3 {
            continue;
        }
        let base = mesh.vertices.len() as u32;
        for p in &piece {
            mesh.colored_vertex(*p, DIM);
        }
        for i in 1..piece.len() as u32 - 1 {
            mesh.add_triangle(base, base + i, base + i + 1);
        }
    }
    mesh
}

fn fine_grid(painter: &egui::Painter, r: Rect, color: Color32) {
    let st = Stroke::new(1.0, color);
    let long = r.width().max(r.height()).max(1.0);
    let n = |side: f32| (FINE_GRID * side / long).round().max(2.0) as i32;
    let (nx, ny) = (n(r.width()), n(r.height()));
    for i in 1..nx {
        let x = r.left() + r.width() * i as f32 / nx as f32;
        painter.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], st);
    }
    for i in 1..ny {
        let y = r.top() + r.height() * i as f32 / ny as f32;
        painter.line_segment([pos2(r.left(), y), pos2(r.right(), y)], st);
    }
}

/// A polyline drawn white (or accent) over a dark outline.
fn outlined(painter: &egui::Painter, pts: Vec<Pos2>, width: f32, color: Color32) {
    painter.line(pts.clone(), Stroke::new(width + 2.0, OUTLINE));
    painter.line(pts, Stroke::new(width, color));
}

fn draw_handles(painter: &egui::Painter, r: Rect, hot: Option<Grab>) {
    let color = |g: Grab| if hot == Some(g) { theme::ACCENT } else { Color32::WHITE };
    // Corner brackets, sitting on the border and pointing out.
    let len = 16f32.min(r.width() / 3.0).min(r.height() / 3.0).max(6.0);
    for dx in [-1i8, 1] {
        for dy in [-1i8, 1] {
            let c = pos2(if dx < 0 { r.left() } else { r.right() }, if dy < 0 { r.top() } else { r.bottom() });
            let o = vec2(dx as f32, dy as f32) * 1.5;
            let p = c + o;
            outlined(painter, vec![p - vec2(dx as f32 * len, 0.0), p, p - vec2(0.0, dy as f32 * len)], 3.0, color(Grab::Handle((dx, dy))));
        }
    }
    // Edge bars at the midpoints.
    let bar = 18f32.min(r.width() / 4.0).min(r.height() / 4.0).max(6.0) / 2.0;
    let m = r.center();
    for (hd, a, b) in [
        ((0i8, -1i8), pos2(m.x - bar, r.top() - 1.5), pos2(m.x + bar, r.top() - 1.5)),
        ((0, 1), pos2(m.x - bar, r.bottom() + 1.5), pos2(m.x + bar, r.bottom() + 1.5)),
        ((-1, 0), pos2(r.left() - 1.5, m.y - bar), pos2(r.left() - 1.5, m.y + bar)),
        ((1, 0), pos2(r.right() + 1.5, m.y - bar), pos2(r.right() + 1.5, m.y + bar)),
    ] {
        outlined(painter, vec![a, b], 3.0, color(Grab::Handle(hd)));
    }
    // Rotation knob on a stem above the top edge.
    let kc = pos2(m.x, r.top() - KNOB_STEM - KNOB_R);
    let kcol = color(Grab::Knob);
    let stem = [pos2(m.x, r.top() - 3.0), pos2(m.x, kc.y + KNOB_R)];
    painter.line_segment(stem, Stroke::new(3.0, OUTLINE));
    painter.line_segment(stem, Stroke::new(1.0, kcol));
    painter.circle(kc, KNOB_R, kcol, Stroke::new(1.0, OUTLINE));
}

fn label(painter: &egui::Painter, pos: Pos2, anchor: Align2, text: &str, strong: bool) -> Rect {
    let font = FontId::proportional(if strong { 13.0 } else { 12.0 });
    let galley = painter.layout_no_wrap(text.to_owned(), font, Color32::WHITE);
    let rect = anchor.anchor_size(pos, galley.size()).expand2(vec2(7.0, 3.0));
    let rect = anchor.anchor_size(pos, rect.size());
    painter.rect_filled(rect, 9.0, Color32::from_black_alpha(170));
    painter.galley(rect.min + vec2(7.0, 3.0), galley, Color32::WHITE);
    rect
}

fn draw_ruler(painter: &egui::Painter, ru: Rect, angle: f32, hot: bool) {
    let ppd = (1.0 / DEG_PER_PX) as f32;
    let cx = ru.center().x;
    let base = ru.top() + 36.0;
    let half = (ru.width() / 2.0 - 12.0).max(1.0);
    for d in -45..=45 {
        let x = cx + (d as f32 - angle) * ppd;
        let off = (x - cx).abs();
        if off > half {
            continue;
        }
        let fade = 1.0 - (off / half).powi(2);
        let (len, a) = match d {
            _ if d % 10 == 0 => (12.0, 230.0),
            _ if d % 5 == 0 => (9.0, 190.0),
            _ => (5.0, 130.0),
        };
        let col = Color32::from_white_alpha((a * fade) as u8);
        painter.line_segment([pos2(x, base - len), pos2(x, base)], Stroke::new(1.0, col));
        if d % 10 == 0 {
            let t = if d < 0 { format!("\u{2212}{}°", -d) } else { format!("{d}°") };
            painter.text(pos2(x, base + 3.0), Align2::CENTER_TOP, t, FontId::proportional(10.5), col);
        }
    }
    let ind = if hot { theme::ACCENT } else { Color32::WHITE };
    painter.line_segment([pos2(cx, base - 16.0), pos2(cx, base + 1.0)], Stroke::new(2.0, ind));
    painter.text(pos2(cx, ru.top() + 3.0), Align2::CENTER_TOP, format_angle(angle), FontId::proportional(13.0), ind);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, Sense};

    const OW: f32 = 6000.0;
    const OH: f32 = 4000.0;

    struct H {
        ctx: egui::Context,
        tool: CropTool,
        g: Geometry,
        time: f64,
        mode: CropMode,
        shift: bool,
    }

    fn canvas() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 600.0))
    }

    impl H {
        fn new(mode: CropMode) -> H {
            let mut h = H { ctx: egui::Context::default(), tool: CropTool::new(), g: Geometry::default(), time: 0.0, mode, shift: false };
            h.frame(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
            h
        }
        fn frame_dt(&mut self, mut events: Vec<Event>, dt: f64) {
            let mods = if self.shift { Modifiers::SHIFT } else { Modifiers::NONE };
            events.insert(0, Event::ModifiersChanged(mods));
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            self.time += dt;
            let (tool, g, mode) = (&mut self.tool, &mut self.g, self.mode);
            let _ = self.ctx.run_ui(input, |ui| {
                let resp = ui.interact(canvas(), egui::Id::unique("crop"), Sense::click_and_drag());
                tool.show(ui, &resp, canvas(), egui::TextureId::Managed(0), OW, OH, mode, g);
            });
        }
        fn frame(&mut self, events: Vec<Event>) {
            self.frame_dt(events, 0.4);
        }
        fn btn(&self, p: Pos2, pressed: bool) -> Event {
            let modifiers = if self.shift { Modifiers::SHIFT } else { Modifiers::NONE };
            Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers }
        }
        /// Press at `a`, move through `path`, release at the last point.
        fn drag(&mut self, a: Pos2, path: &[Pos2]) {
            self.frame(vec![Event::PointerMoved(a)]);
            self.frame(vec![self.btn(a, true)]);
            for &p in path {
                self.frame(vec![Event::PointerMoved(p)]);
            }
            let end = *path.last().unwrap_or(&a);
            self.frame(vec![self.btn(end, false)]);
            assert!(!self.tool.dragging());
        }
        fn xf(&self) -> Xf {
            Xf::new(self.tool.view.unwrap(), self.g.angle, OW, OH)
        }
        fn crop(&self) -> Crop {
            Crop::from_geometry(&self.g, OW as f64, OH as f64)
        }
        fn rect(&self) -> Rect {
            self.xf().crop_rect(&self.crop())
        }
        fn inside(&self) {
            let c = self.crop();
            assert!(c.fits(OW as f64, OH as f64, 1e-3), "outside by {}: {:?}", c.violation(OW as f64, OH as f64), self.g);
        }
    }

    fn steps(a: Pos2, b: Pos2, n: usize) -> Vec<Pos2> {
        (1..=n).map(|i| a + (b - a) * (i as f32 / n as f32)).collect()
    }

    #[test]
    fn crop_tool_fits_photo_on_first_frame() {
        let h = H::new(CropMode::Crop);
        let r = h.rect();
        // 6000×4000 in 800×600 with 28 px margins: k = 744/6000.
        assert!((r.width() - 744.0).abs() < 0.01 && (r.center() - canvas().center()).length() < 0.01, "{r:?}");
    }

    #[test]
    fn crop_tool_corner_far_outside_follows_free_axis() {
        let mut h = H::new(CropMode::Crop);
        h.g.crop_w = 0.5;
        h.g.crop_h = 0.5;
        h.frame(vec![]);
        let r = h.rect();
        let k = h.tool.view.unwrap().k;
        let view0 = h.tool.view;
        // Bottom-right corner: far right, 30 px down.
        let a = r.right_bottom();
        let b = a + vec2(2000.0, 30.0);
        h.frame(vec![Event::PointerMoved(a)]);
        h.frame(vec![h.btn(a, true)]);
        h.frame(vec![Event::PointerMoved(b)]);
        assert!(h.tool.dragging());
        assert_eq!(h.tool.view, view0, "view still during the drag");
        h.frame(vec![h.btn(b, false)]);
        h.inside();
        let c = h.crop();
        let br = c.corners()[2];
        assert!((br.x - OW as f64).abs() < 0.01, "stopped at the right border: {br:?}");
        assert!((br.y - (3000.0 + 30.0 / k as f64)).abs() < 0.05, "followed the pointer down: {br:?}");
    }

    #[test]
    fn crop_tool_jump_equals_smooth_move() {
        let run = |path: Vec<Pos2>| {
            let mut h = H::new(CropMode::Crop);
            h.g = Geometry { angle: 8.0, crop_w: 0.4, crop_h: 0.4, ..Default::default() };
            h.frame(vec![]);
            let a = h.rect().center();
            let path: Vec<Pos2> = path.iter().map(|p| a + p.to_vec2()).collect();
            h.drag(a, &path);
            h.inside();
            h.g.clone()
        };
        let end = pos2(-900.0, 250.0);
        let jump = run(vec![end]);
        let smooth = run(steps(Pos2::ZERO, end, 40));
        assert_eq!(jump, smooth);
        // A wandering path ending at the same point also agrees.
        let wander = run(vec![pos2(500.0, -400.0), pos2(-50.0, 900.0), end]);
        assert_eq!(jump, wander);
    }

    #[test]
    fn crop_tool_knob_rotates() {
        let mut h = H::new(CropMode::Crop);
        h.frame(vec![]);
        let r = h.rect();
        let knob = pos2(r.center().x, r.top() - KNOB_STEM - KNOB_R);
        let center_before = r.center();
        h.frame(vec![Event::PointerMoved(knob)]);
        h.frame(vec![h.btn(knob, true)]);
        let to = knob + vec2(60.0, 0.0);
        h.frame(vec![Event::PointerMoved(to)]);
        // Clockwise drag turns the photo clockwise: angle decreases.
        let expect = -(60.0f64).atan2((knob.y - center_before.y).abs() as f64).to_degrees();
        assert!((h.g.angle as f64 - expect).abs() < 1e-3, "{} vs {expect}", h.g.angle);
        h.inside();
        // The crop box stays put on screen while rotating.
        assert!((h.rect().center() - center_before).length() < 0.01);
        // Back to the start: full size again.
        h.frame(vec![Event::PointerMoved(knob)]);
        assert!(h.g.angle.abs() < 1e-6 && (h.g.crop_w - 1.0).abs() < 1e-6);
        h.frame(vec![Event::PointerMoved(to), h.btn(to, false)]);
        h.inside();
        assert!(!h.tool.dragging());
        // The view eases back to the fit, then settles.
        for _ in 0..3 {
            h.frame(vec![]);
        }
        let fit = fit_view(canvas(), h.g.angle, OW, OH);
        assert_eq!(h.tool.view, Some(fit));
    }

    #[test]
    fn crop_tool_outside_drag_does_nothing() {
        let mut h = H::new(CropMode::Crop);
        h.g = Geometry { crop_cx: 0.3, crop_cy: 0.7, crop_w: 0.5, crop_h: 0.5, ..Default::default() };
        h.frame(vec![]);
        let before = h.g.clone();
        let r = h.rect();
        let a = pos2(canvas().right() - 5.0, r.center().y);
        let path = steps(a, pos2(a.x, canvas().bottom() - 5.0), 7);
        h.drag(a, &path);
        assert_eq!(h.g, before);
    }

    #[test]
    fn crop_tool_straighten_line() {
        let mut h = H::new(CropMode::Straighten);
        h.frame(vec![]);
        let c = h.rect().center();
        // A line rising 5° to the right (y down: negative slope) needs −5°.
        let t = 5f32.to_radians();
        let a = c - vec2(150.0 * t.cos(), -150.0 * t.sin());
        let b = c + vec2(150.0 * t.cos(), -150.0 * t.sin());
        h.drag(a, &steps(a, b, 3));
        assert!((h.g.angle + 5.0).abs() < 0.01, "{}", h.g.angle);
        h.inside();
        // Short lines do nothing.
        let before = h.g.clone();
        h.drag(c, &[c + vec2(6.0, 3.0)]);
        assert_eq!(h.g, before);
    }

    #[test]
    fn crop_tool_ruler() {
        let mut h = H::new(CropMode::Straighten);
        let ru = Rect::from_min_max(canvas().min, pos2(canvas().right(), canvas().top() + RULER_H));
        let a = ru.center();
        h.drag(a, &[a + vec2(-50.0, 7.0)]);
        assert!((h.g.angle - 2.0).abs() < 1e-4, "{}", h.g.angle);
        h.inside();
        // Shift is 10× finer.
        h.shift = true;
        h.drag(a, &[a + vec2(50.0, 0.0)]);
        assert!((h.g.angle - 1.8).abs() < 1e-4, "{}", h.g.angle);
        h.shift = false;
        // Double-click levels.
        h.frame(vec![Event::PointerMoved(a)]);
        for _ in 0..2 {
            h.frame_dt(vec![h.btn(a, true)], 0.05);
            h.frame_dt(vec![h.btn(a, false)], 0.05);
        }
        assert_eq!(h.g.angle, 0.0);
    }

    #[test]
    fn crop_tool_click_changes_nothing() {
        let mut h = H::new(CropMode::Crop);
        h.g = Geometry { angle: 3.0, crop_w: 0.5, crop_h: 0.6, crop_cx: 0.4, ..Default::default() };
        h.frame(vec![]);
        let before = h.g.clone();
        let r = h.rect();
        for p in [r.center(), r.left_top(), r.center_bottom(), pos2(canvas().left() + 4.0, canvas().top() + 4.0)] {
            h.drag(p, &[]);
            assert_eq!(h.g, before);
        }
    }

    #[test]
    fn crop_tool_aspect_lock_and_outside_changes() {
        let mut h = H::new(CropMode::Crop);
        // The app sets an aspect: the crop adopts it on the next frame.
        h.g.aspect = 1.0;
        h.frame(vec![]);
        let c = h.crop();
        assert!((c.aspect() - 1.0).abs() < 1e-3);
        let r = h.rect();
        h.drag(r.left_top(), &[r.left_top() + vec2(150.0, 40.0)]);
        h.inside();
        assert!((h.crop().aspect() - 1.0).abs() < 1e-3);
        // An invalid geometry from outside is repaired.
        h.g = Geometry { angle: 20.0, ..Default::default() };
        h.frame(vec![]);
        h.inside();
    }

    #[test]
    fn crop_tool_dim_pieces_do_not_overlap() {
        // Area of the dim pieces = photo area − crop area, at many angles.
        for i in 0..50 {
            let ang = -45.0 + 90.0 * i as f32 / 49.0;
            let view = fit_view(canvas(), ang, OW, OH);
            let xf = Xf::new(view, ang, OW, OH);
            let c = crop::rotate(&Crop::full(OW as f64, OH as f64), ang as f64, OW as f64, OH as f64);
            let r = xf.crop_rect(&c);
            let m = dim_mesh(&xf.photo_quad(), r);
            let area: f32 = m.indices.chunks(3).map(|t| {
                let (a, b, c) = (m.vertices[t[0] as usize].pos, m.vertices[t[1] as usize].pos, m.vertices[t[2] as usize].pos);
                ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs() / 2.0
            }).sum();
            let photo = OW * OH * view.k * view.k;
            let expect = photo - r.area();
            assert!((area - expect).abs() < 1e-3 * photo, "{ang}: {area} vs {expect}");
        }
    }

    #[test]
    fn crop_tool_format_angle() {
        assert_eq!(format_angle(-1.346), "\u{2212}1.35°");
        assert_eq!(format_angle(-0.001), "0.00°");
        assert_eq!(format_angle(2.0), "2.00°");
    }
}
