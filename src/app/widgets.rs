//! Custom widgets: the editing slider (main / secondary, wheel, Alt views), the
//! histogram, the color grading wheel and canvas handles.

use eframe::egui::{self, Color32, FontId, Pos2, Sense, Shape, Stroke, Vec2, epaint::Mesh};

use super::theme;

/// Mouse-wheel notches this frame (positive = up / away from the user).
pub fn wheel_notches(ui: &egui::Ui) -> f32 {
    ui.input(|i| {
        i.events
            .iter()
            .map(|e| match e {
                egui::Event::MouseWheel { unit, delta, .. } => match unit {
                    egui::MouseWheelUnit::Line => delta.y,
                    egui::MouseWheelUnit::Point => delta.y / 50.0,
                    egui::MouseWheelUnit::Page => delta.y * 10.0,
                },
                _ => 0.0,
            })
            .sum()
    })
}

/// Keeps scroll areas from also scrolling on a wheel event a widget used.
pub fn consume_scroll(ui: &egui::Ui) {
    ui.ctx().input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(WHEEL_USED), true));
}

const WHEEL_USED: &str = "ljos-wheel-used";
const PANEL_SCROLL: &str = "ljos-panel-scroll";

/// Call before the panel's widgets: resets the per-frame "a slider used the wheel" flag.
pub fn wheel_frame_start(ui: &egui::Ui) {
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(WHEEL_USED), false));
}

/// Call after the panel's widgets: a wheel event no slider took scrolled the panel.
/// For a moment afterwards the wheel keeps scrolling even when a slider passes under
/// the pointer, instead of editing it.
pub fn wheel_frame_end(ui: &egui::Ui) {
    let used = ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::unique(WHEEL_USED)).unwrap_or(false));
    if !used && wheel_notches(ui) != 0.0 {
        let t = ui.input(|i| i.time);
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(PANEL_SCROLL), t));
    }
}

/// Whether the wheel may edit a slider now (the panel is not being scrolled).
fn wheel_edits(ui: &egui::Ui) -> bool {
    let last = ui.ctx().data(|d| d.get_temp::<f64>(egui::Id::unique(PANEL_SCROLL)).unwrap_or(f64::NEG_INFINITY));
    ui.input(|i| i.time) - last > 0.6
}

/// An editing slider: label (double-click resets), track, value box.
/// Main sliders are larger and brighter; secondary ones (refinements) are smaller and
/// indented, so the two read apart at a glance. The wheel moves the value: coarse over
/// the track, fine over the number.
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
}

pub struct SliderOut {
    pub resp: egui::Response,
    /// The label was double-clicked (the value went back to its default).
    pub reset: bool,
    /// The row is hovered or dragged (for Alt views).
    pub hot: bool,
}

impl<'a> Slider<'a> {
    pub fn new(label: &'a str, v: &'a mut f32, range: std::ops::RangeInclusive<f32>, default: f32) -> Self {
        Self { label, v, range, default, secondary: false, decimals: 0, suffix: "", locked: false, logarithmic: false }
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

    pub fn show(self, ui: &mut egui::Ui) -> SliderOut {
        let Slider { label, v, range, default, secondary, decimals, suffix, locked, logarithmic } = self;
        let (lo, hi) = (*range.start(), *range.end());
        let span = hi - lo;
        let fine = if decimals >= 2 { 0.01 } else if decimals == 1 { 0.1 } else { (span / 1000.0).max(1.0).round() };
        let coarse = if logarithmic { 0.0 } else { (span / 100.0).max(fine) };
        let r = ui.add_enabled_ui(!locked, |ui| {
            ui.horizontal(|ui| {
                let label_w = 92.0;
                let (font, color) = if secondary {
                    (FontId::proportional(11.0), theme::TEXT_WEAK)
                } else {
                    (FontId::proportional(12.5), theme::TEXT)
                };
                if secondary {
                    ui.add_space(10.0);
                }
                let lw = if secondary { label_w - 10.0 - ui.spacing().item_spacing.x } else { label_w };
                let lab = ui
                    .allocate_ui_with_layout(Vec2::new(lw, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_size(Vec2::new(lw, 18.0));
                        ui.add(egui::Label::new(egui::RichText::new(label).font(font.clone()).color(color)).sense(Sense::click()).truncate())
                    })
                    .inner;
                let mut changed = false;
                let reset = lab.double_clicked();
                if reset {
                    *v = default;
                    changed = true;
                }
                let lab_hover = lab.hovered();
                lab.on_hover_text("Double-click to reset");
                // Track.
                let mut resp = ui
                    .scope(|ui| {
                        let w = (ui.available_width() - 62.0).max(60.0);
                        let s = ui.spacing_mut();
                        s.slider_rail_height = if secondary { 3.0 } else { 5.0 };
                        s.slider_width = w;
                        if secondary {
                            ui.visuals_mut().selection.bg_fill = Color32::from_rgb(92, 76, 56);
                        }
                        let mut sl = egui::Slider::new(v, range.clone()).show_value(false).clamping(egui::SliderClamping::Always);
                        if logarithmic {
                            sl = sl.logarithmic(true);
                        }
                        ui.add(sl)
                    })
                    .inner;
                let track_hover = resp.hovered();
                let wheel_ok = wheel_edits(ui);
                if track_hover && coarse > 0.0 && wheel_ok {
                    let n = wheel_notches(ui);
                    if n != 0.0 {
                        *v = (*v + n * coarse).clamp(lo, hi);
                        changed = true;
                        consume_scroll(ui);
                    }
                }
                // Value box: fine wheel steps.
                let num = ui.add_sized(
                    [54.0, 18.0],
                    egui::DragValue::new(v)
                        .range(range.clone())
                        .fixed_decimals(decimals)
                        .suffix(suffix)
                        .speed((span / 400.0).max(fine * 0.5)),
                );
                if num.hovered() && wheel_ok {
                    let n = wheel_notches(ui);
                    if n != 0.0 {
                        *v = (*v + n.signum() * n.abs().max(1.0).round() * fine).clamp(lo, hi);
                        changed = true;
                        consume_scroll(ui);
                    }
                }
                let hot = lab_hover || track_hover || num.hovered() || resp.dragged() || num.dragged();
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

/// Icon button (Phosphor glyph) with a tooltip.
pub fn icon_button(ui: &mut egui::Ui, icon: &str, tip: &str) -> egui::Response {
    ui.add(egui::Button::new(egui::RichText::new(icon).size(16.0))).on_hover_text(tip)
}

/// Toggleable icon button.
pub fn icon_toggle(ui: &mut egui::Ui, on: bool, icon: &str, tip: &str) -> egui::Response {
    ui.add(egui::Button::selectable(on, egui::RichText::new(icon).size(16.0))).on_hover_text(tip)
}
