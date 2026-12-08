//! Custom widgets: the editing slider (main / secondary, Alt views), the
//! histogram, the color grading wheel and canvas handles.

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2, epaint::Mesh};

use super::theme;

// ---- Panel width: as wide as its widest row, nothing ever cut ----
//
// During a frame every row reports how far right its natural content reaches; the
// panel takes that width the next frame (redrawn at once, so the change is not seen).
// Slider labels share one column, as wide as the longest label.

/// Length of a slider track (fixed: the track shows the value, it needn't be long).
pub const TRACK_W: f32 = 112.0;
/// Width of a slider's value box.
pub const VALUE_W: f32 = 62.0;

#[derive(Clone, Copy, Default)]
struct Fit {
    /// Left edge of the panel's content.
    left: f32,
    /// Widest row so far this frame.
    need: f32,
    /// Widest slider label so far this frame, and the column width used (last frame's).
    label: f32,
    label_col: f32,
}

fn fit_id() -> egui::Id {
    egui::Id::unique("ljos_panel_fit")
}

fn with_fit<R>(ctx: &egui::Context, f: impl FnOnce(&mut Fit) -> R) -> R {
    ctx.data_mut(|d| f(d.get_temp_mut_or_default::<Fit>(fit_id())))
}

/// Starts measuring the panel's rows (call at the top of the panel's content).
pub fn fit_begin(ui: &egui::Ui) {
    let left = ui.max_rect().left();
    ui.ctx().data_mut(|d| d.remove::<SliderIds>(egui::Id::unique("ljos_slider_ids")));
    with_fit(ui.ctx(), |f| {
        f.left = left;
        f.need = 0.0;
        f.label = 0.0;
    });
}

/// Ends the measurement: the content width the panel needs. Also catches any row that
/// was wider than the panel without reporting it. Asks for the frame to be redrawn when
/// the label column changes.
pub fn fit_end(ui: &egui::Ui) -> f32 {
    let (used, room) = (ui.min_rect(), ui.max_rect());
    // (No context call inside `with_fit`: it holds the context's lock.)
    let (need, relayout) = with_fit(ui.ctx(), |f| {
        // Rows that fill the width end at the edge; only a wider one counts.
        if used.right() > room.right() + 0.5 {
            log::debug!("panel row wider than the panel: {:.0} > {:.0}", used.right() - f.left, room.width());
            f.need = f.need.max(used.right() - f.left);
        }
        let label = f.label.ceil();
        let changed = (label - f.label_col).abs() > 0.5;
        if changed {
            f.label_col = label;
        }
        (f.need.ceil(), changed)
    });
    if relayout {
        ui.ctx().request_discard("slider label column");
    }
    need
}

/// A row's natural content reaches `right` (screen x).
pub fn need_to(ui: &egui::Ui, right: f32) {
    with_fit(ui.ctx(), |f| f.need = f.need.max(right - f.left));
}

/// A row needs `w` from the panel's left edge.
pub fn need(ui: &egui::Ui, w: f32) {
    with_fit(ui.ctx(), |f| f.need = f.need.max(w));
}

/// Width of the slider label column (the longest label seen).
pub fn label_col(ui: &egui::Ui) -> f32 {
    with_fit(ui.ctx(), |f| f.label_col).max(40.0)
}

/// Rows seen this frame per slider identity (to tell apart two "Detail" sliders).
#[derive(Clone, Default)]
struct SliderIds(std::collections::HashMap<egui::Id, u32>);

/// A slider's id from what it is (label, range) and its rank among identical ones, not from its position: rows appearing above it ("Custom", an HSL point) don't
/// change it.
fn slider_id(ui: &egui::Ui, label: &str, lo: f32, hi: f32, secondary: bool) -> egui::Id {
    let base = egui::Id::unique(("ljos_slider", label, lo.to_bits(), hi.to_bits(), secondary));
    let n = ui.ctx().data_mut(|d| {
        let m = d.get_temp_mut_or_default::<SliderIds>(egui::Id::unique("ljos_slider_ids"));
        let c = m.0.entry(base).or_insert(0);
        *c += 1;
        *c
    });
    base.with(n)
}

/// Width of a slider row (label column, track, value box).
pub fn slider_row_w(ui: &egui::Ui) -> f32 {
    label_col(ui) + 2.0 * ui.spacing().item_spacing.x + TRACK_W + VALUE_W
}

/// Width of `text` in `font`, on one line.
pub fn text_w(ui: &egui::Ui, text: &str, font: FontId) -> f32 {
    ui.painter().layout_no_wrap(text.to_string(), font, Color32::WHITE).size().x
}

/// A label for the slider column: reports its width and takes the column's width.
pub fn column_label(ui: &mut egui::Ui, text: &str, font: FontId, color: Color32, indent: f32) -> egui::Response {
    let w = text_w(ui, text, font.clone());
    with_fit(ui.ctx(), |f| f.label = f.label.max(w + indent));
    let lw = (label_col(ui) - indent).max(w);
    ui.allocate_ui_with_layout(Vec2::new(lw, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_size(Vec2::new(lw, 18.0));
        ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(color)).sense(Sense::click()).selectable(false).extend())
    })
    .inner
}

/// An editing slider: label (double-click resets), track, value box.
/// Main sliders are larger and brighter; secondary ones (refinements) are smaller and
/// indented, so the two read apart at a glance. The mouse wheel never changes a value:
/// over the panel it only scrolls.
///
/// Dragging is relative, from the current value wherever the track is pressed: the
/// pointer hides and each mouse count (raw motion from the OS, unaccelerated) moves the
/// value by one step, the smallest change the value box shows. On release the pointer
/// reappears on the handle. The value box is not dragged: a click types a value.
pub struct Slider<'a> {
    label: &'a str,
    v: &'a mut f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    secondary: bool,
    decimals: usize,
    suffix: &'a str,
    locked: bool,
    logarithmic: bool,
    fine: bool,
}

pub struct SliderOut {
    pub resp: egui::Response,
    /// The label was double-clicked (the value went back to its default).
    pub reset: bool,
    /// The row is hovered or dragged (for Alt views).
    pub hot: bool,
}

/// State of a track drag (egui temp memory, keyed by the track's id).
#[derive(Clone, Copy)]
struct TrackDrag {
    /// Value when the button went down.
    start: f32,
    /// Steps moved since then (fractional with pointer deltas), clamped to the range.
    steps: f64,
    /// Raw motion events arrived: count only those from now on.
    raw: bool,
    /// The pointer moved (and is hidden).
    moved: bool,
}

/// Drags count pointer motion instead of raw mouse counts (`LJOS_POINTER_DRAG=1`): Xvfb
/// loses raw motion events from xdotool, so the headless tests set it (tools/ui.sh).
fn pointer_only() -> bool {
    static P: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *P.get_or_init(|| std::env::var_os("LJOS_POINTER_DRAG").is_some_and(|v| v == "1"))
}

/// Step of a slider: one unit of the last shown decimal.
pub fn slider_step(decimals: usize) -> f64 {
    10f64.powi(-(decimals as i32))
}

/// Mouse counts across the whole temperature slider (2000–50000 K, 1 K per count at
/// 2000 K): the pace `Slider::fine` sliders move at.
pub fn temperature_counts() -> f64 {
    (50000f64 / 2000.0).ln() / (1.0 + 1.0 / 2000.0f64).ln()
}

/// Value after `steps` counts from `start`, on the `grid` of shown values. Linear
/// sliders move by `step` per count; logarithmic ones by a constant ratio, the one that
/// is one `step` at the low end of the range.
fn stepped(start: f32, steps: f64, lo: f32, hi: f32, step: f64, grid: f64, log: bool) -> f32 {
    let v = if log {
        start as f64 * (1.0 + step / lo as f64).powf(steps)
    } else {
        start as f64 + steps * step
    };
    let v = (v / grid).round() * grid;
    (v as f32).clamp(lo, hi)
}

/// Step counts that keep the value inside the range, from `start`.
fn step_limits(start: f32, lo: f32, hi: f32, step: f64, log: bool) -> (f64, f64) {
    if log {
        let r = (1.0 + step / lo as f64).ln();
        (((lo / start) as f64).ln() / r, ((hi / start) as f64).ln() / r)
    } else {
        ((lo - start) as f64 / step, (hi - start) as f64 / step)
    }
}

/// The track: rail, fill up to the handle, handle. Returns the response and whether
/// the value changed.
#[allow(clippy::too_many_arguments)]
pub fn track(ui: &mut egui::Ui, id: egui::Id, v: &mut f32, lo: f32, hi: f32, step: f64, grid: f64, log: bool, width: f32, rail_h: f32, fill: Color32) -> (egui::Response, bool) {
    let h = ui.spacing().interact_size.y;
    // A stable id: the drag state must survive rows appearing above it mid-drag.
    let (_, rect) = ui.allocate_space(Vec2::new(width, h));
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    let radius = h / 2.5;
    let x0 = rect.left() + radius;
    let x1 = rect.right() - radius;
    let frac = |v: f32| -> f32 {
        let t = if log { (v / lo).ln() / (hi / lo).ln() } else { (v - lo) / (hi - lo) };
        t.clamp(0.0, 1.0)
    };
    let id = resp.id;
    let ctx = ui.ctx().clone();
    let mut changed = false;
    let down = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
    let mut state: Option<TrackDrag> = ctx.data(|d| d.get_temp(id));
    if state.is_some() || down {
    }
    if down {
        let mut st = state.unwrap_or(TrackDrag { start: *v, steps: 0.0, raw: false, moved: false });
        let first = state.is_none();
        let (raw, ptr) = ui.input(|i| {
            // On the press frame, only the motion after the press counts (a slow frame
            // can hold the press and the first moves together).
            let mut after = !first;
            let mut raw = None::<f32>;
            for e in &i.events {
                match e {
                    egui::Event::PointerButton { pressed: true, button: egui::PointerButton::Primary, .. } => after = true,
                    egui::Event::MouseMoved(d) if after && !pointer_only() => *raw.get_or_insert(0.0) += d.x,
                    _ => {}
                }
            }
            let ptr = if first {
                match (i.pointer.interact_pos(), i.pointer.press_origin()) {
                    (Some(p), Some(o)) => p.x - o.x,
                    _ => 0.0,
                }
            } else {
                i.pointer.delta().x
            };
            (raw, ptr * i.pixels_per_point)
        });
        {
            let d = match raw {
                Some(r) => {
                    st.raw = true;
                    r as f64
                }
                None if st.raw => 0.0,
                None => ptr as f64,
            };
            if d != 0.0 {
                st.moved = true;
                let (a, b) = step_limits(st.start, lo, hi, step, log);
                st.steps = (st.steps + d).clamp(a.min(b), a.max(b));
                let nv = stepped(st.start, st.steps, lo, hi, step, grid, log);
                if nv != *v {
                    *v = nv;
                    changed = true;
                }
            }
        }
        if st.moved {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        ctx.data_mut(|d| d.insert_temp(id, st));
        state = Some(st);
    } else if let Some(st) = state.take() {
        log::debug!("track drag end: {} steps (raw {}), {} -> {}", st.steps, st.raw, st.start, *v);
        ctx.data_mut(|d| d.remove::<TrackDrag>(id));
        if st.moved {
            // Bring the pointer back where the handle now is.
            let at = Pos2::new(x0 + frac(*v) * (x1 - x0), rect.center().y);
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(at));
        }
    }
    if ui.is_rect_visible(rect) {
        let vis = ui.visuals();
        let rail = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), rail_h));
        let cr = vis.widgets.inactive.corner_radius;
        let p = ui.painter();
        p.rect_filled(rail, cr, Color32::from_rgb(52, 52, 57));
        let cx = x0 + frac(*v) * (x1 - x0);
        if vis.slider_trailing_fill {
            let f = Rect::from_min_max(rail.min, Pos2::new(cx.max(rail.left()), rail.max.y));
            p.rect_filled(f, cr, fill);
        }
        let wv = if state.is_some() { &vis.widgets.active } else { ui.style().interact(&resp) };
        p.circle(Pos2::new(cx, rect.center().y), radius + wv.expansion, wv.bg_fill, wv.fg_stroke);
    }
    (resp, changed)
}

impl<'a> Slider<'a> {
    pub fn new(label: &'a str, v: &'a mut f32, range: std::ops::RangeInclusive<f32>, default: f32) -> Self {
        Self { label, v, range, default, secondary: false, decimals: 0, suffix: "", locked: false, logarithmic: false, fine: false }
    }
    pub fn secondary(mut self) -> Self {
        self.secondary = true;
        self
    }
    pub fn decimals(mut self, d: usize) -> Self {
        self.decimals = d;
        self
    }
    pub fn suffix(mut self, s: &'a str) -> Self {
        self.suffix = s;
        self
    }
    pub fn locked(mut self, l: bool) -> Self {
        self.locked = l;
        self
    }
    pub fn logarithmic(mut self) -> Self {
        self.logarithmic = true;
        self
    }
    /// Drags at the temperature slider's pace (the whole range in about 6400 counts),
    /// finer than one shown step per count.
    pub fn fine(mut self) -> Self {
        self.fine = true;
        self
    }

    pub fn show(self, ui: &mut egui::Ui) -> SliderOut {
        let Slider { label, v, range, default, secondary, decimals, suffix, locked, logarithmic, fine } = self;
        let (lo, hi) = (*range.start(), *range.end());
        let grid = slider_step(decimals);
        let step = if fine { (hi - lo) as f64 / temperature_counts() } else { grid };
        let r = ui.add_enabled_ui(!locked, |ui| {
            ui.horizontal(|ui| {
                let (font, color) = if secondary {
                    (FontId::proportional(11.0), theme::TEXT_WEAK)
                } else {
                    (FontId::proportional(12.5), theme::TEXT)
                };
                // Secondary rows are indented; their labels end at the same column.
                let indent = if secondary { 10.0 } else { 0.0 };
                if secondary {
                    ui.add_space(10.0);
                }
                let lab = column_label(ui, label, font, color, indent);
                let mut changed = false;
                let mut reset = lab.double_clicked();
                if reset {
                    *v = default;
                    changed = true;
                }
                let lab_hover = lab.hovered();
                lab.on_hover_text("Double-click to reset");
                // Track.
                let w = TRACK_W;
                let fill = if secondary { Color32::from_rgb(92, 76, 56) } else { ui.visuals().selection.bg_fill };
                let id = slider_id(ui, label, lo, hi, secondary);
                let (mut resp, moved) = track(ui, id, v, lo, hi, step, grid, logarithmic, w, if secondary { 3.0 } else { 5.0 }, fill);
                changed |= moved;
                let track_hover = resp.hovered();
                if resp.double_clicked() {
                    *v = default;
                    reset = true;
                    changed = true;
                }
                // Value box: click to type a value (no dragging).
                let num = ui
                    .push_id(id.with("value"), |ui| {
                        ui.add_sized([VALUE_W, 18.0], egui::DragValue::new(v).range(range.clone()).fixed_decimals(decimals).suffix(suffix).speed(0.0))
                    })
                    .inner;
                if num.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                }
                let hot = lab_hover || track_hover || num.hovered() || resp.is_pointer_button_down_on() || num.has_focus();
                need_to(ui, num.rect.right());
                mark(ui, &format!("slider:{label}"), resp.rect);
                mark_text(ui, &format!("value:{label}"), num.rect, &format!("{:.*}", decimals, *v));
                let num = num.on_hover_text("Click to type a value. Double-click the slider or its name to reset.");
                changed |= num.changed();
                resp = resp.union(num);
                if changed {
                    resp.mark_changed();
                }
                (resp, hot, reset)
            })
            .inner
        });
        let (resp, hot, reset) = r.inner;
        SliderOut { resp, hot: hot && !locked, reset }
    }
}

/// Histogram (R, G, B and luminance, 256 bins each), drawn as smooth curves resampled
/// to the widget's width.
/// The histogram, with Camera Raw's clipping indicators in its top corners: each is lit
/// in the color of the channels clipped at black (left) or white (right); a click shows
/// that clipping on the photo (`clip`: shadows, highlights).
pub fn histogram(ui: &mut egui::Ui, hist: Option<&[u32; 1024]>, height: f32, clip: &mut [bool; 2]) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 6.0, Color32::from_rgb(18, 18, 20));
    for k in 1..4 {
        let x = rect.left() + rect.width() * k as f32 / 4.0;
        p.line_segment([Pos2::new(x, rect.top() + 3.0), Pos2::new(x, rect.bottom() - 3.0)], Stroke::new(1.0, Color32::from_white_alpha(10)));
    }
    if let Some(h) = hist {
        histogram_curves(&p, rect, h);
    }
    clip_toggles(ui, &p, rect, hist, clip);
}

/// The clipping toggles in the histogram's top corners: lit in the colors of the
/// channels at 0 or 255. When on, that half of the histogram's border lights up in the
/// overlay's color (left: shadows, blue; right: highlights, red).
fn clip_toggles(ui: &mut egui::Ui, p: &egui::Painter, rect: Rect, hist: Option<&[u32; 1024]>, clip: &mut [bool; 2]) {
    for (side, bin) in [(0usize, 0usize), (1, 255)] {
        let lit = |c: usize| hist.is_some_and(|h| h[c * 256 + bin] > 0);
        let (r, g, b) = (lit(0), lit(1), lit(2));
        let s: f32 = 9.0;
        let (corner, dx) = if side == 0 { (rect.left_top() + Vec2::new(4.0, 4.0), s) } else { (rect.right_top() + Vec2::new(-4.0, 4.0), -s) };
        let hit = Rect::from_two_pos(corner - Vec2::new(dx.signum() * 3.0, 3.0), corner + Vec2::new(dx + dx.signum() * 3.0, s + 3.0));
        let what = if side == 0 { "shadow" } else { "highlight" };
        let on = clip[side];
        let resp = ui.interact(hit, ui.scope_id().with(("clip", side)), Sense::click()).on_hover_text(if on {
            format!("Showing {what} clipping on the photo. Click to hide it (J: both).")
        } else {
            format!("Show {what} clipping on the photo (J: both).
Lit when a channel is clipped; its color says which.")
        });
        mark_text(ui, &format!("clip:{what}s"), hit, if on { "on" } else { "off" });
        if resp.clicked() {
            clip[side] = !clip[side];
        }
        let on = clip[side];
        // The overlay's colors (pipeline.wgsl, overlay 7), a little lighter.
        let color = if side == 0 { Color32::from_rgb(40, 110, 255) } else { Color32::from_rgb(240, 50, 40) };
        if on {
            half_border(p, rect, 6.0, side, color);
        }
        let fill = if r || g || b {
            Color32::from_rgb(if r { 235 } else { 40 }, if g { 235 } else { 40 }, if b { 235 } else { 40 })
        } else {
            Color32::from_gray(60)
        };
        let tri = vec![corner, corner + Vec2::new(dx, 0.0), corner + Vec2::new(0.0, s)];
        let stroke = if on { Stroke::new(1.5, Color32::WHITE) } else if resp.hovered() { Stroke::new(1.0, Color32::from_white_alpha(180)) } else { Stroke::NONE };
        p.add(Shape::convex_polygon(tri, fill, stroke));
    }
}

/// Half of a rounded rectangle's outline (`side` 0: left, 1: right), inside it, in
/// `color` with a soft inner glow. It is brightest along the side and fades out toward
/// the top and bottom centers, so with both halves lit they meet as one frame.
fn half_border(p: &egui::Painter, rect: Rect, radius: f32, side: usize, color: Color32) {
    use std::f32::consts::FRAC_PI_2;
    let r = rect.shrink(1.25);
    let rad = (radius - 1.25).max(0.0);
    let (cx, x0) = (r.center().x, r.left());
    let mut pts: Vec<Pos2> = Vec::new();
    let n = 24;
    // Left half, from the top center around to the bottom center.
    for i in 0..n {
        pts.push(Pos2::new(cx + (x0 + rad - cx) * i as f32 / n as f32, r.top()));
    }
    for i in 0..=8 {
        let a = -FRAC_PI_2 - FRAC_PI_2 * i as f32 / 8.0;
        pts.push(Pos2::new(x0 + rad + rad * a.cos(), r.top() + rad + rad * a.sin()));
    }
    for i in 0..=8 {
        let a = 2.0 * FRAC_PI_2 - FRAC_PI_2 * i as f32 / 8.0;
        pts.push(Pos2::new(x0 + rad + rad * a.cos(), r.bottom() - rad + rad * a.sin()));
    }
    for i in 1..=n {
        pts.push(Pos2::new(x0 + rad + (cx - x0 - rad) * i as f32 / n as f32, r.bottom()));
    }
    if side == 1 {
        for q in &mut pts {
            q.x = 2.0 * cx - q.x;
        }
    }
    let fade = |q: Pos2| {
        let d = ((q.x - cx).abs() / (cx - x0).max(1.0)).clamp(0.0, 1.0);
        let t = ((d - 0.15) / 0.7).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    // A strip along the path; each point is offset along its own normal (no seams).
    let strip = |width: f32, alpha: f32| {
        let mut mesh = Mesh::default();
        for i in 0..pts.len() {
            let (a, b) = (pts[i.saturating_sub(1)], pts[(i + 1).min(pts.len() - 1)]);
            let t = (b - a).normalized();
            let nrm = Vec2::new(-t.y, t.x) * (width / 2.0);
            let c = color.gamma_multiply(alpha * fade(pts[i]));
            mesh.colored_vertex(pts[i] - nrm, c);
            mesh.colored_vertex(pts[i] + nrm, c);
            if i > 0 {
                let k = (2 * i) as u32;
                mesh.add_triangle(k - 2, k - 1, k);
                mesh.add_triangle(k - 1, k + 1, k);
            }
        }
        p.add(Shape::mesh(mesh));
    };
    strip(6.0, 0.22);
    strip(1.5, 1.0);
}

/// The histogram's channel areas and luminance line.
fn histogram_curves(p: &egui::Painter, rect: Rect, h: &[u32; 1024]) {
    // Gaussian smoothing over bins (σ = 1.2 bins), then a robust scale.
    let smooth = |c: usize| -> Vec<f32> {
        let src = &h[c * 256..(c + 1) * 256];
        let k: Vec<f32> = (-4i32..=4).map(|i| (-(i * i) as f32 / (2.0 * 1.44)).exp()).collect();
        (0..256)
            .map(|i| {
                let (mut a, mut ws) = (0.0, 0.0);
                for (j, kw) in k.iter().enumerate() {
                    let q = i + j as i32 - 4;
                    if (0..256).contains(&q) {
                        a += kw * src[q as usize] as f32;
                        ws += kw;
                    }
                }
                a / ws
            })
            .collect()
    };
    let chans: Vec<Vec<f32>> = (0..4).map(smooth).collect();
    let mut peak: Vec<f32> = chans[..3].iter().flat_map(|c| c[2..254].iter().copied()).collect();
    peak.sort_by(|a, b| a.total_cmp(b));
    let top = peak[(peak.len() as f32 * 0.995) as usize].max(1.0) * 1.08;
    let inner = rect.shrink2(Vec2::new(2.0, 3.0));
    let n = inner.width().max(2.0) as usize;
    let at = |c: &[f32], x: f32| -> f32 {
        // Cubic (Catmull-Rom) interpolation between bins.
        let f = x * 255.0;
        let i = f.floor() as i32;
        let t = f - i as f32;
        let g = |k: i32| c[k.clamp(0, 255) as usize];
        let (p0, p1, p2, p3) = (g(i - 1), g(i), g(i + 1), g(i + 2));
        let v = p1 + 0.5 * t * (p2 - p0 + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3 + t * (3.0 * (p1 - p2) + p3 - p0)));
        (v / top).clamp(0.0, 1.0)
    };
    let colors = [
        Color32::from_rgba_unmultiplied(235, 70, 60, 95),
        Color32::from_rgba_unmultiplied(80, 210, 90, 85),
        Color32::from_rgba_unmultiplied(70, 130, 255, 105),
    ];
    for (c, col) in chans[..3].iter().zip(colors) {
        let mut mesh = Mesh::default();
        for i in 0..=n {
            let x = i as f32 / n as f32;
            let y = at(c, x);
            let px = inner.left() + x * inner.width();
            mesh.colored_vertex(Pos2::new(px, inner.bottom()), col);
            mesh.colored_vertex(Pos2::new(px, inner.bottom() - y * inner.height()), col);
            if i > 0 {
                let b = (2 * i) as u32;
                mesh.add_triangle(b - 2, b - 1, b);
                mesh.add_triangle(b - 1, b + 1, b);
            }
        }
        p.add(Shape::mesh(mesh));
    }
    let line: Vec<Pos2> = (0..=n)
        .map(|i| {
            let x = i as f32 / n as f32;
            Pos2::new(inner.left() + x * inner.width(), inner.bottom() - at(&chans[3], x) * inner.height())
        })
        .collect();
    p.add(Shape::line(line, Stroke::new(1.2, Color32::from_white_alpha(150))));
}

/// sRGB (gamma-encoded, 0..1) for an OkLab color, clipped.
pub fn oklab_to_srgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    let r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let bl = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;
    let enc = |x: f32| {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
    };
    [enc(r), enc(g), enc(bl)]
}

pub fn color32(c: [f32; 3]) -> Color32 {
    Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
}

/// Display color of an OkLab hue (degrees) at a chroma fraction (0..1) and lightness.
pub fn hue_color(hue_deg: f32, sat: f32, l: f32) -> Color32 {
    let h = hue_deg.to_radians();
    let c = 0.13 * sat;
    color32(oklab_to_srgb(l, c * h.cos(), c * h.sin()))
}

/// Color wheel: angle = OkLab hue, radius = saturation (0..100). Screen y points down,
/// so hue increases counter-clockwise as on a standard color wheel.
pub fn color_wheel(ui: &mut egui::Ui, hue: &mut f32, sat: &mut f32, size: f32) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click_and_drag());
    let c = rect.center();
    let r = size * 0.5 - 4.0;
    let enabled = ui.is_enabled();
    if ui.is_rect_visible(rect) {
        let mut mesh = Mesh::default();
        let segs = 72;
        let rings = 6;
        for ring in 0..=rings {
            let t = ring as f32 / rings as f32;
            for k in 0..=segs {
                let a = k as f32 / segs as f32 * 360.0;
                let rad = a.to_radians();
                let p = c + Vec2::new(rad.cos(), -rad.sin()) * r * t;
                let col = hue_color(a, t, 0.72);
                mesh.colored_vertex(p, if enabled { col } else { col.gamma_multiply(0.35) });
            }
        }
        let row = segs + 1;
        for ring in 0..rings {
            for k in 0..segs {
                let i0 = (ring * row + k) as u32;
                let i1 = i0 + 1;
                let i2 = i0 + row as u32;
                let i3 = i2 + 1;
                mesh.add_triangle(i0, i1, i2);
                mesh.add_triangle(i1, i3, i2);
            }
        }
        let p = ui.painter();
        p.add(Shape::mesh(mesh));
        p.circle_stroke(c, r, Stroke::new(1.0, Color32::from_gray(60)));
        let rad = hue.to_radians();
        let hp = c + Vec2::new(rad.cos(), -rad.sin()) * r * (*sat / 100.0);
        p.circle_stroke(hp, 5.0, Stroke::new(2.0, Color32::WHITE));
        p.circle_stroke(hp, 6.5, Stroke::new(1.0, Color32::BLACK));
    }
    if let Some(pos) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        let d: Vec2 = pos - c;
        let fine = ui.input(|i| i.modifiers.shift);
        if !fine {
            *hue = (-d.y).atan2(d.x).to_degrees().rem_euclid(360.0);
        }
        *sat = (d.length() / r * 100.0).clamp(0.0, 100.0);
        resp.mark_changed();
    }
    if resp.double_clicked() {
        *sat = 0.0;
        resp.mark_changed();
    }
    resp.on_hover_text("Drag to set hue and saturation. Shift: saturation only. Double-click: reset.")
}

/// Handle drawn on the canvas.
pub fn handle(p: &egui::Painter, at: Pos2, active: bool) {
    p.circle_filled(at, if active { 6.0 } else { 5.0 }, Color32::from_black_alpha(140));
    p.circle_stroke(at, if active { 6.0 } else { 5.0 }, Stroke::new(1.5, Color32::WHITE));
}

/// Thin horizontal rule between panel sections.
pub fn rule(ui: &mut egui::Ui) {
    ui.add_space(5.0);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    ui.painter().line_segment([r.left_center(), r.right_center()], Stroke::new(1.0, Color32::from_white_alpha(28)));
    ui.add_space(5.0);
}

/// A rule with a lock in the middle (the film look's locked controls are below it).
/// Clicking the lock toggles it.
pub fn lock_rule(ui: &mut egui::Ui, closed: bool, tip: &str) -> egui::Response {
    use egui_phosphor::regular as ph;
    ui.add_space(4.0);
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
    let c = r.center();
    let icon = if closed { ph::LOCK_SIMPLE } else { ph::LOCK_SIMPLE_OPEN };
    let col = if resp.hovered() { theme::TEXT } else if closed { theme::ACCENT } else { theme::TEXT_WEAK };
    let p = ui.painter();
    let line = Stroke::new(1.0, Color32::from_white_alpha(if closed { 40 } else { 28 }));
    let gap = 15.0;
    p.line_segment([Pos2::new(r.left(), c.y), Pos2::new(c.x - gap, c.y)], line);
    p.line_segment([Pos2::new(c.x + gap, c.y), Pos2::new(r.right(), c.y)], line);
    if resp.hovered() {
        p.circle_filled(c, 12.0, Color32::from_white_alpha(14));
    }
    p.text(c, egui::Align2::CENTER_CENTER, icon, FontId::proportional(16.0), col);
    ui.add_space(4.0);
    mark_text(ui, "lock", r, if closed { "closed" } else { "open" });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// One line of text in `rect` (vertically centered, from its left edge). When it is
/// longer than the rect, its end fades out over the last `fade` points instead of
/// being cut. Returns whether it didn't fit.
pub fn faded_text(ui: &egui::Ui, rect: Rect, text: &str, font: FontId, color: Color32, fade: f32) -> bool {
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let pos = Pos2::new(rect.left(), rect.center().y - galley.size().y * 0.5);
    let long = galley.size().x > rect.width();
    if !long {
        ui.painter().galley(pos, galley, color);
        return false;
    }
    // Scale each glyph vertex's alpha by its distance from the right edge: a smooth
    // ramp across glyphs (the vertex colors are interpolated).
    let mut g = (*galley).clone();
    let end = rect.right();
    for row in &mut g.rows {
        let x0 = pos.x + row.pos.x;
        let r = std::sync::Arc::make_mut(&mut row.row);
        for v in &mut r.visuals.mesh.vertices {
            let t = ((end - (x0 + v.pos.x)) / fade).clamp(0.0, 1.0);
            v.color = v.color.gamma_multiply(t * t * (3.0 - 2.0 * t));
        }
    }
    ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())).galley(pos, std::sync::Arc::new(g), color);
    true
}

// ---- Scroll bars of the main window's panels and filmstrips ----

static SHOW_BARS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Shows the panels' scroll bars always, or never (the wheel still scrolls).
pub fn set_scroll_bars(on: bool) {
    SHOW_BARS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn scroll_bars() -> bool {
    SHOW_BARS.load(std::sync::atomic::Ordering::Relaxed)
}

/// A panel's scroll area with its scroll bar always shown, or never.
pub fn scroll_area(area: egui::ScrollArea) -> egui::ScrollArea {
    use egui::scroll_area::ScrollBarVisibility as V;
    area.scroll_bar_visibility(if scroll_bars() { V::AlwaysVisible } else { V::AlwaysHidden })
}

/// The room a panel's scroll bar takes beside its content.
pub fn bar_room(ui: &egui::Ui) -> f32 {
    if scroll_bars() { ui.spacing().scroll.allocated_width() } else { 0.0 }
}

/// Side of an icon button: every icon button, toggle and mark has this square.
pub const ICON_BOX: f32 = 26.0;

/// The one look of icon buttons: no frame at rest, a frame on hover, the selection's
/// fill when on (or `fill_on`, with a dark icon). `color` tints the icon when off.
fn icon_box(ui: &mut egui::Ui, on: bool, icon: &str, color: Option<Color32>, fill_on: Option<Color32>, tip: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(ICON_BOX), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, tip_name(tip)));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let hot = r.hovered() || r.has_focus();
        let (bg, stroke) = if on {
            match fill_on {
                Some(f) => (f, Stroke::NONE),
                None => (v.selection.bg_fill, v.selection.stroke),
            }
        } else if r.is_pointer_button_down_on() {
            (v.widgets.active.weak_bg_fill, v.widgets.active.bg_stroke)
        } else if hot {
            (v.widgets.hovered.weak_bg_fill, v.widgets.hovered.bg_stroke)
        } else {
            (Color32::TRANSPARENT, Stroke::NONE)
        };
        ui.painter().rect(rect, 6, bg, stroke, egui::StrokeKind::Inside);
        let fg = match (on, fill_on, color) {
            (true, Some(_), _) => Color32::from_gray(18),
            (_, _, Some(c)) => c,
            _ => theme::TEXT,
        };
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, icon, FontId::proportional(16.0), fg);
    }
    let r = r.on_hover_text(tip);
    mark(ui, &format!("button:{}", tip_name(tip)), r.rect);
    r
}

/// Icon button (Phosphor glyph) with a tooltip.
pub fn icon_button(ui: &mut egui::Ui, icon: &str, tip: &str) -> egui::Response {
    icon_box(ui, false, icon, None, None, tip)
}

/// Toggleable icon button.
pub fn icon_toggle(ui: &mut egui::Ui, on: bool, icon: &str, tip: &str) -> egui::Response {
    icon_box(ui, on, icon, None, None, tip)
}

/// A tool toggle that also says whether the tool's edit is used on the photo: a short
/// faint accent line under the icon.
pub fn tool_toggle(ui: &mut egui::Ui, on: bool, used: bool, icon: &str, tip: &str) -> egui::Response {
    let r = icon_toggle(ui, on, icon, tip);
    if used {
        let y = r.rect.bottom() - 2.5;
        let half = r.rect.width() * 0.22;
        let col = super::theme::ACCENT.gamma_multiply(0.7);
        ui.painter().line_segment([egui::pos2(r.rect.center().x - half, y), egui::pos2(r.rect.center().x + half, y)], Stroke::new(2.0, col));
    }
    r
}

/// A photo-state toggle: the icon in its color, or filled with it when on.
pub fn mark_toggle(ui: &mut egui::Ui, on: bool, icon: &str, color: Color32, tip: &str) -> egui::Response {
    icon_box(ui, on, icon, Some(color), Some(color), tip)
}

/// The gap between two groups of a toolbar: a short thin line with equal room on
/// both sides.
pub fn bar_gap(ui: &mut egui::Ui) {
    ui.add_space(5.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(1.0, 16.0), Sense::hover());
    ui.painter().line_segment([r.center_top(), r.center_bottom()], Stroke::new(1.0, Color32::from_white_alpha(34)));
    ui.add_space(5.0);
}

/// One segment of a `segmented` control.
pub struct Segment<'a> {
    pub label: &'a str,
    pub tip: &'a str,
    pub on: bool,
    pub enabled: bool,
}

impl<'a> Segment<'a> {
    pub fn new(label: &'a str, tip: &'a str, on: bool) -> Self {
        Self { label, tip, on, enabled: true }
    }
    pub fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }
}

/// Natural width of a `segmented` control.
pub fn segmented_w(ui: &egui::Ui, segs: &[Segment<'_>]) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    segs.iter().map(|s| text_w(ui, s.label, font.clone()) + 2.0 * SEG_PAD).sum()
}

const SEG_PAD: f32 = 10.0;

/// A row of mutually exclusive choices in one frame; the chosen one is filled. Segments
/// are as wide as their text, or all as wide as the widest when `width` (the whole
/// control's, at least its natural one) is given. Returns the clicked segment.
pub fn segmented(ui: &mut egui::Ui, segs: &[Segment<'_>], width: Option<f32>) -> Option<usize> {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let pad = SEG_PAD;
    let h = ui.spacing().interact_size.y + 2.0;
    let natural: Vec<f32> = segs.iter().map(|s| text_w(ui, s.label, font.clone()) + 2.0 * pad).collect();
    let widths: Vec<f32> = match width {
        Some(w) => {
            let each = natural.iter().cloned().fold(0.0, f32::max).max(w / segs.len() as f32);
            vec![each; segs.len()]
        }
        None => natural,
    };
    let total: f32 = widths.iter().sum();
    let base = ui.next_auto_id();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, h), Sense::hover());
    let v = ui.visuals().clone();
    ui.painter().rect_filled(rect, 6, v.widgets.inactive.weak_bg_fill);
    let mut clicked = None;
    let mut x = rect.left();
    for (i, (s, w)) in segs.iter().zip(&widths).enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(*w, h));
        x += w;
        let id = base.with(i);
        let resp = ui.interact(r, id, if s.enabled { Sense::click() } else { Sense::hover() });
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, s.enabled, s.on, s.label));
        let hot = s.enabled && resp.hovered();
        let inner = r.shrink(2.0);
        if s.on {
            ui.painter().rect(inner, 5, v.selection.bg_fill, v.selection.stroke, egui::StrokeKind::Inside);
        } else if hot {
            ui.painter().rect(inner, 5, v.widgets.hovered.weak_bg_fill, Stroke::NONE, egui::StrokeKind::Inside);
        }
        let color = if !s.enabled {
            theme::TEXT_WEAK.gamma_multiply(0.5)
        } else if s.on || hot {
            theme::TEXT
        } else {
            theme::TEXT_WEAK
        };
        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, s.label, font.clone(), color);
        mark(ui, &format!("button:{}", s.label), r);
        let resp = if s.tip.is_empty() { resp } else { resp.on_hover_text(s.tip) };
        if resp.clicked() && !s.on {
            clicked = Some(i);
        }
    }
    clicked
}

// ---- Widget map for headless tests (LJOS_UI_DUMP) ----
//
// With `LJOS_UI_DUMP=<file>`, every frame's named widgets are written to the file as
// `name<TAB>x<TAB>y<TAB>w<TAB>h<TAB>text` lines in physical pixels (window coordinates;
// text is a slider's value), so test
// scripts click on "slider:Exposure" instead of guessing coordinates
// (tools/ui.sh, docs/testing.md). Off otherwise: `mark` then does nothing.

fn dump_path() -> Option<&'static std::path::PathBuf> {
    static P: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    P.get_or_init(|| std::env::var_os("LJOS_UI_DUMP").map(Into::into)).as_ref()
}

#[derive(Clone, Default)]
struct Marks(Vec<(String, Rect, String)>);

/// The short name of a tooltip: its first line, up to a period or colon.
fn tip_name(tip: &str) -> &str {
    let l = tip.lines().next().unwrap_or("");
    l.split(['.', ':', '(']).next().unwrap_or(l).trim()
}

/// Names a widget's rectangle for the test map (repeated names get " #2", " #3"…).
pub fn mark(ui: &egui::Ui, name: &str, rect: Rect) {
    mark_text(ui, name, rect, "");
}

/// `mark` with a text (a slider's value) as a last column.
pub fn mark_text(ui: &egui::Ui, name: &str, rect: Rect, text: &str) {
    if dump_path().is_none() || !ui.is_rect_visible(rect) {
        return;
    }
    let rect = rect.intersect(ui.clip_rect());
    ui.ctx().data_mut(|d| {
        let m = d.get_temp_mut_or_default::<Marks>(egui::Id::unique("ljos_marks"));
        let n = m.0.iter().filter(|(k, _, _)| k == name || k.starts_with(&format!("{name} #"))).count();
        let key = if n == 0 { name.to_string() } else { format!("{name} #{}", n + 1) };
        m.0.push((key, rect, text.to_string()));
    });
}

/// A state line in the map (no rectangle), e.g. "render<TAB>busy".
pub fn mark_state(ctx: &egui::Context, name: &str, text: &str) {
    if dump_path().is_none() {
        return;
    }
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Marks>(egui::Id::unique("ljos_marks")).0.push((name.to_string(), Rect::ZERO, text.to_string())));
}

/// Writes the frame's map (call once at the end of a frame).
pub fn dump_marks(ctx: &egui::Context) {
    let Some(path) = dump_path() else { return };
    let marks = ctx.data_mut(|d| std::mem::take(&mut d.get_temp_mut_or_default::<Marks>(egui::Id::unique("ljos_marks")).0));
    let ppp = ctx.pixels_per_point();
    let mut out = String::new();
    for (k, r, t) in marks {
        out.push_str(&format!("{k}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{t}\n", r.min.x * ppp, r.min.y * ppp, r.width() * ppp, r.height() * ppp));
    }
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let mut last = LAST.lock().unwrap();
    if *last != out {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, &out).and_then(|_| std::fs::rename(&tmp, path)).is_ok() {
            *last = out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_steps() {
        assert_eq!(slider_step(0), 1.0);
        assert!((slider_step(2) - 0.01).abs() < 1e-12);
        // One count = one step; the result stays on the step grid and in the range.
        assert_eq!(stepped(10.0, 3.0, 0.0, 100.0, 1.0, 1.0, false), 13.0);
        assert_eq!(stepped(0.37, -1.0, -5.0, 5.0, 0.01, 0.01, false), 0.36);
        assert_eq!(stepped(99.0, 5.0, 0.0, 100.0, 1.0, 1.0, false), 100.0);
        // Logarithmic: one step at the low end is one unit.
        assert_eq!(stepped(2000.0, 1.0, 2000.0, 50000.0, 1.0, 1.0, true), 2001.0);
        let (a, b) = step_limits(5000.0, 2000.0, 50000.0, 1.0, true);
        assert_eq!(stepped(5000.0, a, 2000.0, 50000.0, 1.0, 1.0, true), 2000.0);
        assert_eq!(stepped(5000.0, b, 2000.0, 50000.0, 1.0, 1.0, true), 50000.0);
        let (a, b) = step_limits(20.0, 0.0, 100.0, 1.0, false);
        assert_eq!((a, b), (-20.0, 80.0));
        // Fine: -100..100 at the temperature's pace, shown to 0.1.
        let n = temperature_counts();
        assert!((6400.0..6500.0).contains(&n));
        let step = 200.0 / n;
        assert_eq!(stepped(0.0, 10.0, -100.0, 100.0, step, 0.1, false), 0.3);
        assert_eq!(stepped(0.0, n, -100.0, 100.0, step, 0.1, false), 100.0);
    }
}
