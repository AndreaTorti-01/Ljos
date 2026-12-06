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
    with_fit(ui.ctx(), |f| {
        // Rows that fill the width end at the edge; only a wider one counts.
        if used.right() > room.right() + 0.5 {
            log::debug!("panel row wider than the panel: {:.0} > {:.0}", used.right() - f.left, room.width());
            f.need = f.need.max(used.right() - f.left);
        }
        let label = f.label.ceil();
        if (label - f.label_col).abs() > 0.5 {
            f.label_col = label;
            ui.ctx().request_discard("slider label column");
        }
        f.need.ceil()
    })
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
fn track(ui: &mut egui::Ui, v: &mut f32, lo: f32, hi: f32, step: f64, grid: f64, log: bool, width: f32, rail_h: f32, fill: Color32) -> (egui::Response, bool) {
    let h = ui.spacing().interact_size.y;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, h), Sense::click_and_drag());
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
    if down {
        let mut st = state.unwrap_or(TrackDrag { start: *v, steps: 0.0, raw: false, moved: false });
        let (raw, ptr) = ui.input(|i| {
            let raw: f32 = i.events.iter().filter_map(|e| if let egui::Event::MouseMoved(d) = e { Some(d.x) } else { None }).sum();
            let any_raw = i.events.iter().any(|e| matches!(e, egui::Event::MouseMoved(_)));
            (any_raw.then_some(raw), i.pointer.delta().x * i.pixels_per_point)
        });
        if state.is_some() {
            // The press frame itself moves nothing.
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
        p.rect_filled(rail, cr, vis.widgets.inactive.bg_fill);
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
                let indent = if secondary { 10.0 + ui.spacing().item_spacing.x } else { 0.0 };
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
                let (mut resp, moved) = track(ui, v, lo, hi, step, grid, logarithmic, w, if secondary { 3.0 } else { 5.0 }, fill);
                changed |= moved;
                let track_hover = resp.hovered();
                if resp.double_clicked() {
                    *v = default;
                    reset = true;
                    changed = true;
                }
                // Value box: click to type a value (no dragging).
                let num = ui.add_sized(
                    [VALUE_W, 18.0],
                    egui::DragValue::new(v).range(range.clone()).fixed_decimals(decimals).suffix(suffix).speed(0.0),
                );
                if num.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                }
                let hot = lab_hover || track_hover || num.hovered() || resp.is_pointer_button_down_on() || num.has_focus();
                need_to(ui, num.rect.right());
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
pub fn histogram(ui: &mut egui::Ui, hist: Option<&[u32; 1024]>, height: f32) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 6.0, Color32::from_rgb(18, 18, 20));
    for k in 1..4 {
        let x = rect.left() + rect.width() * k as f32 / 4.0;
        p.line_segment([Pos2::new(x, rect.top() + 3.0), Pos2::new(x, rect.bottom() - 3.0)], Stroke::new(1.0, Color32::from_white_alpha(10)));
    }
    let Some(h) = hist else { return };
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
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// Icon button (Phosphor glyph) with a tooltip.
pub fn icon_button(ui: &mut egui::Ui, icon: &str, tip: &str) -> egui::Response {
    ui.add(egui::Button::new(egui::RichText::new(icon).size(16.0))).on_hover_text(tip)
}

/// Toggleable icon button.
pub fn icon_toggle(ui: &mut egui::Ui, on: bool, icon: &str, tip: &str) -> egui::Response {
    ui.add(egui::Button::selectable(on, egui::RichText::new(icon).size(16.0))).on_hover_text(tip)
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
