//! The editing panels on the right side.

use eframe::egui::{self, CollapsingHeader, RichText};

use super::widgets::{self, slider};
use super::{LjosApp, Tool};
use crate::color::OutputSpace;
use crate::export::Format;
use crate::geometry;
use crate::settings::{FilmProfile, HslPoint, LocalAdjust, Mask, MaskShape, Settings, WbMode, MAX_HSL_POINTS, MAX_MASKS};

fn header(title: &str, open: bool) -> CollapsingHeader<'_> {
    CollapsingHeader::new(RichText::new(title).strong()).default_open(open)
}

pub fn edit_panels(app: &mut LjosApp, ui: &mut egui::Ui) {
    let before = app.settings.clone();
    ui.add_space(4.0);
    profile(app, ui);
    basic(app, ui);
    hsl(app, ui);
    grading(app, ui);
    detail(app, ui);
    optics(app, ui);
    effects(app, ui);
    geometry_panel(app, ui);
    masks(app, ui);
    export_panel(app, ui);
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui.button("Reset all").on_hover_text("Reset every setting of this photo").clicked() {
            app.settings = Settings::default();
            app.selected_mask = None;
            app.hsl_overlay = None;
        }
    });
    if app.settings != before {
        app.edited();
    }
}

fn profile(app: &mut LjosApp, ui: &mut egui::Ui) {
    header("Profile", true).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label("Film");
            let s = &mut app.settings;
            let name = |f: FilmProfile| match f {
                FilmProfile::None => "None (reference)",
                FilmProfile::KodakGold200 => "Kodak Gold 200",
            };
            let old = s.film;
            egui::ComboBox::from_id_salt("film").selected_text(name(s.film)).show_ui(ui, |ui| {
                for f in [FilmProfile::None, FilmProfile::KodakGold200] {
                    ui.selectable_value(&mut s.film, f, name(f));
                }
            });
            if s.film != old {
                crate::film::apply_profile_effects(old, s.film, &mut s.effects);
            }
        });
        if app.settings.film == FilmProfile::KodakGold200 {
            ui.weak("Simulated from Kodak datasheet data (spektrafilm): film + Portra Endura print. Replaces the tone curve; sets grain and glow (halation).");
        }
    });
}

fn basic(app: &mut LjosApp, ui: &mut egui::Ui) {
    let src = app.source();
    header("Basic", true).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label("White balance");
            let b = &mut app.settings.basic;
            let label = |m: WbMode| match m {
                WbMode::AsShot => "As Shot",
                WbMode::Auto => "Auto",
                WbMode::Custom => "Custom",
            };
            let old = b.wb_mode;
            egui::ComboBox::from_id_salt("wb").selected_text(label(b.wb_mode)).show_ui(ui, |ui| {
                for m in [WbMode::AsShot, WbMode::Auto, WbMode::Custom] {
                    ui.selectable_value(&mut b.wb_mode, m, label(m));
                }
            });
            if b.wb_mode == WbMode::Custom && old != WbMode::Custom
                && let Some(src) = &src
            {
                let mut tmp = app.settings.clone();
                tmp.basic.wb_mode = old;
                let (t, tint) = src.temp_tint(&tmp);
                app.settings.basic.temperature = t.round() as f32;
                app.settings.basic.tint = tint.round() as f32;
            }
            let picking = app.tool == Tool::WbPicker;
            if ui.selectable_label(picking, "Pick").on_hover_text("Click a neutral area in the photo").clicked() {
                app.tool = if picking { Tool::None } else { Tool::WbPicker };
            }
        });
        // Temperature / tint show the effective values; moving them switches to Custom.
        let (t0, ti0) = match (&src, app.settings.basic.wb_mode) {
            (_, WbMode::Custom) | (None, _) => (app.settings.basic.temperature, app.settings.basic.tint),
            (Some(src), _) => {
                let (t, ti) = src.temp_tint(&app.settings);
                (t as f32, ti as f32)
            }
        };
        let (t0, ti0) = (t0.round(), ti0.round());
        let (mut t, mut tint) = (t0, ti0);
        // Double-clicking either label goes back to the as-shot white balance.
        let mut reset = false;
        let r1 = ui
            .horizontal(|ui| {
                let lab = ui.add_sized([96.0, 18.0], egui::Label::new("Temperature").sense(egui::Sense::click()));
                reset |= lab.on_hover_text("Double-click to reset").double_clicked();
                ui.add(egui::Slider::new(&mut t, 2000.0..=50000.0).logarithmic(true).suffix(" K").max_decimals(0))
            })
            .inner;
        let r2 = ui
            .horizontal(|ui| {
                let lab = ui.add_sized([96.0, 18.0], egui::Label::new("Tint").sense(egui::Sense::click()));
                reset |= lab.on_hover_text("Double-click to reset").double_clicked();
                ui.add(egui::Slider::new(&mut tint, -150.0..=150.0).clamping(egui::SliderClamping::Always))
            })
            .inner;
        if reset {
            app.settings.basic.wb_mode = WbMode::AsShot;
        } else if (r1.changed() || r2.changed()) && ((t - t0).abs() >= 1.0 || (tint - ti0).abs() >= 1.0) {
            // Sliders may re-round the value on their own; only real moves switch to Custom.
            let b = &mut app.settings.basic;
            b.wb_mode = WbMode::Custom;
            b.temperature = t.round();
            b.tint = tint.round();
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Tone").weak());
            if ui.button("Auto").on_hover_text("Automatic exposure, contrast and tone").clicked()
                && let Some(src) = &src
            {
                crate::auto::auto_tone(src, &mut app.settings);
            }
        });
        let b = &mut app.settings.basic;
        let r = ui
            .horizontal(|ui| {
                let lab = ui.add_sized([96.0, 18.0], egui::Label::new("Exposure").sense(egui::Sense::click()));
                let mut r = ui.add(egui::Slider::new(&mut b.exposure, -5.0..=5.0).step_by(0.01).fixed_decimals(2));
                if lab.double_clicked() {
                    b.exposure = 0.0;
                    r.mark_changed();
                }
                r
            })
            .inner;
        let _ = r;
        slider(ui, "Contrast", &mut b.contrast, -100.0..=100.0, 0.0);
        slider(ui, "Highlights", &mut b.highlights, -100.0..=100.0, 0.0);
        slider(ui, "Shadows", &mut b.shadows, -100.0..=100.0, 0.0);
        slider(ui, "Whites", &mut b.whites, -100.0..=100.0, 0.0);
        slider(ui, "Blacks", &mut b.blacks, -100.0..=100.0, 0.0);
        ui.separator();
        slider(ui, "Texture", &mut b.texture, -100.0..=100.0, 0.0);
        slider(ui, "Clarity", &mut b.clarity, -100.0..=100.0, 0.0);
        slider(ui, "Dehaze", &mut b.dehaze, -100.0..=100.0, 0.0);
    });
}

fn hsl(app: &mut LjosApp, ui: &mut egui::Ui) {
    header("HSL points", false).show(ui, |ui| {
        ui.horizontal(|ui| {
            if ui.add_enabled(app.settings.hsl.len() < MAX_HSL_POINTS, egui::Button::new("+ Add point")).clicked() {
                app.settings.hsl.push(HslPoint::default());
            }
            if ui.add_enabled(!app.settings.hsl.is_empty(), egui::Button::new("Remove all")).clicked() {
                app.settings.hsl.clear();
                app.hsl_overlay = None;
            }
        });
        let mut remove = None;
        for i in 0..app.settings.hsl.len() {
            let p = &mut app.settings.hsl[i];
            let id = ui.make_persistent_id(("hslpt", i));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
                .show_header(ui, |ui| {
                    let sw = widgets::color32(widgets::oklab_to_srgb(
                        p.lum,
                        0.25 * p.sat * p.hue.to_radians().cos(),
                        0.25 * p.sat * p.hue.to_radians().sin(),
                    ));
                    let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    ui.painter().rect_filled(r, 3.0, sw);
                    ui.checkbox(&mut p.enabled, format!("Point {}", i + 1));
                    let showing = app.hsl_overlay == Some(i);
                    if ui.selectable_label(showing, "Show").on_hover_text("Show the affected area").clicked() {
                        app.hsl_overlay = if showing { None } else { Some(i) };
                    }
                    if ui.button("×").on_hover_text("Remove point").clicked() {
                        remove = Some(i);
                    }
                })
                .body(|ui| {
                    let p = &mut app.settings.hsl[i];
                    let d = HslPoint::default();
                    ui.label(RichText::new("Center").weak());
                    slider(ui, "Hue", &mut p.hue, 0.0..=360.0, d.hue);
                    slider(ui, "Saturation", &mut p.sat, 0.0..=1.0, d.sat);
                    slider(ui, "Lightness", &mut p.lum, 0.0..=1.0, d.lum);
                    ui.label(RichText::new("Width (gaussian)").weak());
                    slider(ui, "Hue width", &mut p.q_hue, 2.0..=120.0, d.q_hue);
                    slider(ui, "Sat width", &mut p.q_sat, 0.02..=1.0, d.q_sat);
                    slider(ui, "Light width", &mut p.q_lum, 0.02..=1.0, d.q_lum);
                    ui.label(RichText::new("Adjustment").weak());
                    slider(ui, "Δ Hue", &mut p.d_hue, -60.0..=60.0, 0.0);
                    slider(ui, "Δ Saturation", &mut p.d_sat, -100.0..=100.0, 0.0);
                    slider(ui, "Δ Lightness", &mut p.d_lum, -100.0..=100.0, 0.0);
                });
        }
        if let Some(i) = remove {
            app.settings.hsl.remove(i);
            app.hsl_overlay = None;
        }
    });
}

fn grading(app: &mut LjosApp, ui: &mut egui::Ui) {
    header("Color grading", false).show(ui, |ui| {
        let g = &mut app.settings.grading;
        ui.columns(3, |cols| {
            for (ui, (name, w)) in cols.iter_mut().zip([("Shadows", &mut g.shadows), ("Midtones", &mut g.midtones), ("Highlights", &mut g.highlights)]) {
                ui.vertical_centered(|ui| {
                    ui.label(name);
                    let size = (ui.available_width() - 4.0).clamp(60.0, 110.0);
                    widgets::color_wheel(ui, &mut w.hue, &mut w.sat, size);
                    ui.add(egui::DragValue::new(&mut w.lum).range(-100.0..=100.0).prefix("Lum "));
                    ui.weak(format!("{:.0}° {:.0}", w.hue, w.sat));
                });
            }
        });
        slider(ui, "Blending", &mut g.blending, 0.0..=100.0, 50.0);
        slider(ui, "Balance", &mut g.balance, -100.0..=100.0, 0.0);
    });
}

fn detail(app: &mut LjosApp, ui: &mut egui::Ui) {
    header("Detail", false).show(ui, |ui| {
        let d = &mut app.settings.detail;
        let def = crate::settings::Detail::default();
        ui.label(RichText::new("Sharpening").weak());
        slider(ui, "Amount", &mut d.sharpen_amount, 0.0..=150.0, def.sharpen_amount);
        slider(ui, "Radius", &mut d.sharpen_radius, 0.5..=3.0, def.sharpen_radius);
        slider(ui, "Detail", &mut d.sharpen_detail, 0.0..=100.0, def.sharpen_detail);
        slider(ui, "Masking", &mut d.sharpen_masking, 0.0..=100.0, def.sharpen_masking);
        ui.label(RichText::new("Noise reduction").weak());
        slider(ui, "Luminance", &mut d.nr_luma, 0.0..=100.0, def.nr_luma);
        slider(ui, "Lum. detail", &mut d.nr_luma_detail, 0.0..=100.0, def.nr_luma_detail);
        slider(ui, "Color", &mut d.nr_chroma, 0.0..=100.0, def.nr_chroma);
        slider(ui, "Color detail", &mut d.nr_chroma_detail, 0.0..=100.0, def.nr_chroma_detail);
        ui.weak("Inspect noise reduction and sharpening at 100% (Z).");
    });
}

fn optics(app: &mut LjosApp, ui: &mut egui::Ui) {
    let src = app.source();
    header("Optics", false).show(ui, |ui| {
        let o = &mut app.settings.optics;
        ui.checkbox(&mut o.enable_profile, "Enable lens profile corrections");
        ui.checkbox(&mut o.remove_ca, "Remove chromatic aberration");
        if let Some(src) = &src {
            let cam = crate::lens::find_camera(&src.meta.make, &src.meta.model);
            let current = match app.lens.as_ref() {
                Some(l) => l.lens.clone(),
                None => "No profile".into(),
            };
            ui.horizontal(|ui| {
                ui.label("Lens");
                egui::ComboBox::from_id_salt("lens").width(230.0).height(320.0).selected_text(&current).show_ui(ui, |ui| {
                    if ui.selectable_label(o.lens_override.is_empty(), "Automatic (from EXIF)").clicked() {
                        o.lens_override.clear();
                    }
                    for (_, l) in crate::lens::lens_candidates(&src.meta, cam).into_iter().take(40) {
                        let name = l.display_name();
                        if ui.selectable_label(o.lens_override == l.model, &name).clicked() {
                            o.lens_override = l.model.clone();
                        }
                    }
                });
            });
            match (cam, app.lens.as_ref()) {
                (None, _) => {
                    ui.weak(format!("Camera {} {} is not in the lens database.", src.meta.make, src.meta.model));
                }
                (_, Some(l)) => {
                    let mut has = vec![];
                    if l.distortion.is_some() {
                        has.push("distortion");
                    }
                    if l.tca.is_some() {
                        has.push("chromatic aberration");
                    }
                    if l.vignetting.is_some() {
                        has.push("vignetting");
                    }
                    ui.weak(format!("Profile: {}", has.join(", ")));
                }
                _ => {}
            }
        }
        let o = &mut app.settings.optics;
        slider(ui, "Distortion", &mut o.distortion, 0.0..=200.0, 100.0);
        slider(ui, "Vignetting", &mut o.vignetting, 0.0..=200.0, 100.0);
        ui.weak("Lens data: lensfun database (CC BY-SA 3.0).");
    });
}

fn effects(app: &mut LjosApp, ui: &mut egui::Ui) {
    header("Effects", false).show(ui, |ui| {
        let e = &mut app.settings.effects;
        let d = crate::settings::Effects::default();
        ui.label(RichText::new("Post-crop vignette").weak());
        slider(ui, "Amount", &mut e.vignette_amount, -100.0..=100.0, 0.0);
        slider(ui, "Midpoint", &mut e.vignette_midpoint, 0.0..=100.0, d.vignette_midpoint);
        slider(ui, "Roundness", &mut e.vignette_roundness, -100.0..=100.0, 0.0);
        slider(ui, "Feather", &mut e.vignette_feather, 0.0..=100.0, d.vignette_feather);
        slider(ui, "Highlights", &mut e.vignette_highlights, 0.0..=100.0, 0.0);
        ui.label(RichText::new("Grain").weak());
        slider(ui, "Amount", &mut e.grain_amount, 0.0..=100.0, 0.0);
        slider(ui, "Size", &mut e.grain_size, 0.0..=100.0, d.grain_size);
        slider(ui, "Roughness", &mut e.grain_roughness, 0.0..=100.0, d.grain_roughness);
        slider(ui, "Color", &mut e.grain_color, 0.0..=100.0, d.grain_color);
        ui.label(RichText::new("Glow").weak());
        slider(ui, "Amount", &mut e.glow_amount, 0.0..=100.0, 0.0);
        slider(ui, "Size", &mut e.glow_size, 0.0..=100.0, d.glow_size);
        slider(ui, "Threshold", &mut e.glow_threshold, 0.0..=100.0, d.glow_threshold);
        slider(ui, "Warmth", &mut e.glow_warmth, 0.0..=100.0, d.glow_warmth);
    });
}

const ASPECTS: [(&str, f32); 9] = [
    ("Free", 0.0),
    ("Original", -1.0),
    ("1 : 1", 1.0),
    ("4 : 5", 0.8),
    ("5 : 4", 1.25),
    ("2 : 3", 2.0 / 3.0),
    ("3 : 2", 1.5),
    ("9 : 16", 9.0 / 16.0),
    ("16 : 9", 16.0 / 9.0),
];

/// Quarter turn of the whole edit: geometry and masks follow the picture.
fn rotate_quarter(s: &mut Settings, clockwise: bool, ow: f32, oh: f32) {
    let g = &mut s.geometry;
    g.quarter_turns = (g.quarter_turns + if clockwise { 1 } else { 3 }) % 4;
    let (cx, cy) = (g.crop_cx, g.crop_cy);
    (g.crop_cx, g.crop_cy) = if clockwise { (1.0 - cy, cx) } else { (cy, 1.0 - cx) };
    std::mem::swap(&mut g.crop_w, &mut g.crop_h);
    if g.aspect > 0.0 {
        g.aspect = 1.0 / g.aspect;
    }
    let long = ow.max(oh);
    let (w, h) = (ow / long, oh / long);
    let rot = |x: f32, y: f32| if clockwise { (h - y, x) } else { (y, w - x) };
    for m in &mut s.masks {
        match &mut m.shape {
            MaskShape::Radial { cx, cy, angle, .. } => {
                (*cx, *cy) = rot(*cx, *cy);
                *angle += if clockwise { 90.0 } else { -90.0 };
            }
            MaskShape::Linear { x0, y0, x1, y1 } => {
                (*x0, *y0) = rot(*x0, *y0);
                (*x1, *y1) = rot(*x1, *y1);
            }
        }
    }
}

fn geometry_panel(app: &mut LjosApp, ui: &mut egui::Ui) {
    let Some(src) = app.source() else { return };
    let (ow, oh) = src.oriented_size(app.settings.geometry.quarter_turns);
    let (ow, oh) = (ow as f32, oh as f32);
    header("Crop & rotate", false).show(ui, |ui| {
        ui.horizontal(|ui| {
            let on = app.tool == Tool::Crop;
            if ui.selectable_label(on, "Crop tool (C)").clicked() {
                app.tool = if on { Tool::None } else { Tool::Crop };
            }
            if ui.button("Reset crop").clicked() {
                let q = app.settings.geometry.quarter_turns;
                app.settings.geometry = crate::settings::Geometry { quarter_turns: q, ..Default::default() };
            }
        });
        ui.horizontal(|ui| {
            ui.label("Rotate 90°");
            if ui.button("Left").clicked() {
                rotate_quarter(&mut app.settings, false, ow, oh);
            }
            if ui.button("Right").clicked() {
                rotate_quarter(&mut app.settings, true, ow, oh);
            }
        });
        let g = &mut app.settings.geometry;
        let cur = ASPECTS
            .iter()
            .find(|(_, a)| (*a > 0.0 && (g.aspect - a).abs() < 1e-3) || (*a == 0.0 && g.aspect == 0.0))
            .map(|(n, _)| n.to_string())
            .unwrap_or_else(|| if (g.aspect - ow / oh).abs() < 1e-3 { "Original".into() } else { format!("{:.3}", g.aspect) });
        ui.horizontal(|ui| {
            ui.label("Aspect");
            egui::ComboBox::from_id_salt("aspect").selected_text(cur).show_ui(ui, |ui| {
                for (name, a) in ASPECTS {
                    if ui.selectable_label(false, name).clicked() {
                        let a = if a < 0.0 { ow / oh } else { a };
                        geometry::set_aspect(g, a, ow, oh);
                    }
                }
            });
        });
        let mut angle = g.angle;
        let r = ui
            .horizontal(|ui| {
                let lab = ui.add_sized([96.0, 18.0], egui::Label::new("Straighten").sense(egui::Sense::click()));
                let mut r = ui.add(egui::Slider::new(&mut angle, -45.0..=45.0).step_by(0.05).suffix("°"));
                if lab.double_clicked() {
                    angle = 0.0;
                    r.mark_changed();
                }
                r
            })
            .inner;
        if r.changed() {
            let base = app.angle_base.get_or_insert_with(|| g.clone()).clone();
            *g = geometry::straighten(&base, angle, ow, oh);
        }
        if !r.dragged() && !r.has_focus() {
            app.angle_base = None;
        }
        ui.weak("Straightening shrinks the crop to stay inside the photo. In the crop tool, drag outside the frame to rotate.");
    });
}

fn masks(app: &mut LjosApp, ui: &mut egui::Ui) {
    let Some(src) = app.source() else { return };
    let (ow, oh) = src.oriented_size(app.settings.geometry.quarter_turns);
    let long = ow.max(oh) as f32;
    header("Masks", false).show(ui, |ui| {
        let g = &app.settings.geometry;
        let (cx, cy) = (g.crop_cx * ow as f32 / long, g.crop_cy * oh as f32 / long);
        let size = (g.crop_w * ow as f32).min(g.crop_h * oh as f32) / long;
        ui.horizontal(|ui| {
            let can = app.settings.masks.len() < MAX_MASKS;
            if ui.add_enabled(can, egui::Button::new("+ Radial")).clicked() {
                let n = app.settings.masks.len() + 1;
                app.settings.masks.push(Mask {
                    name: format!("Radial {n}"),
                    shape: MaskShape::Radial { cx, cy, rx: size * 0.3, ry: size * 0.22, angle: 0.0, feather: 50.0, invert: false },
                    ..Default::default()
                });
                app.selected_mask = Some(app.settings.masks.len() - 1);
            }
            if ui.add_enabled(can, egui::Button::new("+ Linear")).clicked() {
                let n = app.settings.masks.len() + 1;
                let top = cy - g.crop_h * oh as f32 / long * 0.5;
                app.settings.masks.push(Mask {
                    name: format!("Linear {n}"),
                    shape: MaskShape::Linear { x0: cx, y0: top, x1: cx, y1: top + size * 0.4 },
                    ..Default::default()
                });
                app.selected_mask = Some(app.settings.masks.len() - 1);
            }
            ui.checkbox(&mut app.show_mask_overlay, "Overlay");
        });
        let mut remove = None;
        for i in 0..app.settings.masks.len() {
            let sel = app.selected_mask == Some(i);
            ui.horizontal(|ui| {
                let m = &mut app.settings.masks[i];
                ui.checkbox(&mut m.enabled, "");
                if ui.selectable_label(sel, &m.name).clicked() {
                    app.selected_mask = if sel { None } else { Some(i) };
                }
                if ui.small_button("×").on_hover_text("Remove mask").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            app.settings.masks.remove(i);
            app.selected_mask = None;
        }
        if let Some(i) = app.selected_mask
            && let Some(m) = app.settings.masks.get_mut(i)
        {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut m.name);
            });
            if let MaskShape::Radial { feather, invert, .. } = &mut m.shape {
                slider(ui, "Feather", feather, 0.0..=100.0, 50.0);
                ui.checkbox(invert, "Invert (adjust outside)");
            }
            ui.weak("Drag the handles on the photo to move and resize.");
            let a: &mut LocalAdjust = &mut m.adjust;
            slider(ui, "Temperature", &mut a.temperature, -100.0..=100.0, 0.0);
            slider(ui, "Tint", &mut a.tint, -100.0..=100.0, 0.0);
            ui.horizontal(|ui| {
                let lab = ui.add_sized([96.0, 18.0], egui::Label::new("Exposure").sense(egui::Sense::click()));
                if lab.on_hover_text("Double-click to reset").double_clicked() {
                    a.exposure = 0.0;
                }
                ui.add(egui::Slider::new(&mut a.exposure, -4.0..=4.0).step_by(0.01));
            });
            slider(ui, "Contrast", &mut a.contrast, -100.0..=100.0, 0.0);
            slider(ui, "Highlights", &mut a.highlights, -100.0..=100.0, 0.0);
            slider(ui, "Shadows", &mut a.shadows, -100.0..=100.0, 0.0);
            slider(ui, "Whites", &mut a.whites, -100.0..=100.0, 0.0);
            slider(ui, "Blacks", &mut a.blacks, -100.0..=100.0, 0.0);
            slider(ui, "Texture", &mut a.texture, -100.0..=100.0, 0.0);
            slider(ui, "Clarity", &mut a.clarity, -100.0..=100.0, 0.0);
            slider(ui, "Dehaze", &mut a.dehaze, -100.0..=100.0, 0.0);
            slider(ui, "Saturation", &mut a.saturation, -100.0..=100.0, 0.0);
        }
    });
}

fn export_panel(app: &mut LjosApp, ui: &mut egui::Ui) {
    header("Export", false).show(ui, |ui| {
        let mut changed = false;
        let e = &mut app.prefs.export;
        ui.horizontal(|ui| {
            ui.label("Format");
            let name = |f: Format| match f {
                Format::Jpeg => "JPEG",
                Format::Tiff16 => "TIFF 16-bit",
                Format::Png16 => "PNG 16-bit",
            };
            egui::ComboBox::from_id_salt("fmt").selected_text(name(e.format)).show_ui(ui, |ui| {
                for f in [Format::Jpeg, Format::Tiff16, Format::Png16] {
                    changed |= ui.selectable_value(&mut e.format, f, name(f)).changed();
                }
            });
        });
        if e.format == Format::Jpeg {
            let mut q = e.quality as f32;
            if slider(ui, "Quality", &mut q, 50.0..=100.0, 92.0).changed() {
                e.quality = q as u8;
                changed = true;
            }
            changed |= ui.checkbox(&mut e.full_chroma, "Full chroma resolution (4:4:4)").changed();
        }
        ui.horizontal(|ui| {
            ui.label("Color space");
            egui::ComboBox::from_id_salt("space").selected_text(e.space.name()).show_ui(ui, |ui| {
                for s in OutputSpace::ALL {
                    changed |= ui.selectable_value(&mut e.space, s, s.name()).changed();
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label("Long edge");
            changed |= ui.add(egui::DragValue::new(&mut e.long_edge).range(0..=20000).suffix(" px")).changed();
            ui.weak("(0 = full size)");
        });
        ui.horizontal(|ui| {
            ui.label("Folder");
            let txt = if e.folder.as_os_str().is_empty() { "Next to the raw file".to_string() } else { e.folder.display().to_string() };
            if ui.button(txt).clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                e.folder = d;
                changed = true;
            }
            if !e.folder.as_os_str().is_empty() && ui.small_button("×").clicked() {
                e.folder = Default::default();
                changed = true;
            }
        });
        if changed {
            app.prefs.save();
        }
        let busy = app.export_job.is_some();
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy && app.current_path().is_some(), egui::Button::new("Export photo")).clicked()
                && let Some(p) = app.current_path()
            {
                app.start_export(vec![p], ui.ctx());
            }
            let all = app.photo_paths(false);
            if ui.add_enabled(!busy && !all.is_empty(), egui::Button::new(format!("Export all ({})", all.len()))).on_hover_text("All photos not marked as rejected").clicked() {
                app.start_export(all, ui.ctx());
            }
            if busy && ui.button("Cancel").clicked()
                && let Some(j) = &app.export_job
            {
                j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        });
    });
}
