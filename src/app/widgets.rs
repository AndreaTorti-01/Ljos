//! Small custom widgets: reset-able sliders and the color grading wheel.

use eframe::egui::{self, Color32, Pos2, Sense, Shape, Stroke, Vec2, epaint::Mesh};

/// Slider with a label; double-click on the label resets to `default`.
/// Returns (changed, response) of the slider.
pub fn slider(ui: &mut egui::Ui, label: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>, default: f32) -> egui::Response {
    ui.horizontal(|ui| {
        let lab = ui.add_sized([96.0, 18.0], egui::Label::new(label).sense(Sense::click()));
        let lab = lab.on_hover_text("Double-click to reset");
        let mut r = ui.add(egui::Slider::new(v, range).clamping(egui::SliderClamping::Always));
        if lab.double_clicked() {
            *v = default;
            r.mark_changed();
        }
        r
    })
    .inner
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
                mesh.colored_vertex(p, hue_color(a, t, 0.72));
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
        if fine {
            // Shift: only saturation changes.
            *sat = (d.length() / r * 100.0).clamp(0.0, 100.0);
        } else {
            *hue = (-d.y).atan2(d.x).to_degrees().rem_euclid(360.0);
            *sat = (d.length() / r * 100.0).clamp(0.0, 100.0);
        }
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
