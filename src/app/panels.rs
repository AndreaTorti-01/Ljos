//! The editing panel on the right: histogram, presets, then the controls in sections
//! separated by rules (no headers, nothing collapses). Main sliders are larger;
//! secondary ones (refinements of the slider above) are smaller and indented.
//!
//! Order: white balance, tone, presence, detail, effects, color grading, HSL, lens.
//!
//! With the Kodak Gold 200 preset, the controls that stay free (white balance, exposure,
//! sharpening, noise reduction, vignette, grain, lens corrections) come first. Below
//! them, a rule with a lock separates the controls that would leave the look; they are
//! locked until the lock is clicked, which frees them all at once.
//!
//! Holding Alt over a control shows what it affects: clipping for exposure, highlights,
//! whites (highlights) and shadows, blacks (shadows); luminance for sharpening and
//! noise reduction, the edge mask for sharpening masking; the selected range for HSL
//! points; the mask for mask controls.

use eframe::egui::{self, Rect, RichText, Sense, Vec2};
use egui_phosphor::regular as ph;

use super::widgets::{self, Slider, SliderOut};
use super::{LjosApp, Tool, theme};
use crate::settings::{FilmProfile, HslPoint, Mask, MaskShape, Preset, WbMode, MAX_HSL_POINTS, MAX_MASKS};

/// Overlay modes (see `RenderOpts::overlay`).
const HIGHLIGHTS: (u32, u32) = (3, 0);
const SHADOWS: (u32, u32) = (4, 0);
const LUMINANCE: (u32, u32) = (5, 0);
const EDGES: (u32, u32) = (6, 0);

/// Collects the Alt view requested by the hovered control.
struct Alt {
    held: bool,
    req: Option<(u32, u32)>,
}

impl Alt {
    fn on(&mut self, o: &SliderOut, mode: (u32, u32)) {
        if self.held && o.hot {
            self.req = Some(mode);
        }
    }
}

pub fn edit_panels(app: &mut LjosApp, ui: &mut egui::Ui) {
    let mut alt = Alt { held: ui.input(|i| i.modifiers.alt), req: None };
    ui.add_space(2.0);
    histogram(app, ui);
    widgets::rule(ui);
    presets(app, ui);
    widgets::rule(ui);
    white_balance(app, ui);
    widgets::rule(ui);
    if film(app) {
        // The controls that stay free with the film look come first; the ones that
        // would leave it follow, under a lock that frees them all at once.
        exposure(app, ui, &mut alt);
        widgets::rule(ui);
        detail(app, ui, &mut alt);
        widgets::rule(ui);
        vignette_grain(app, ui);
        widgets::rule(ui);
        optics(app, ui);
        film_lock(app, ui);
        tone(app, ui, &mut alt);
        widgets::rule(ui);
        presence(app, ui);
        widgets::rule(ui);
        glow(app, ui);
        widgets::rule(ui);
        grading(app, ui);
        widgets::rule(ui);
        hsl(app, ui, &mut alt);
    } else {
        exposure(app, ui, &mut alt);
        tone(app, ui, &mut alt);
        widgets::rule(ui);
        presence(app, ui);
        widgets::rule(ui);
        detail(app, ui, &mut alt);
        widgets::rule(ui);
        vignette_grain(app, ui);
        ui.add_space(4.0);
        glow(app, ui);
        widgets::rule(ui);
        grading(app, ui);
        widgets::rule(ui);
        hsl(app, ui, &mut alt);
        widgets::rule(ui);
        optics(app, ui);
    }
    // Room below the last row, so it scrolls fully into view.
    ui.add_space(48.0);
    app.alt_view = alt.req;
}

/// The film look is on (the layout puts its free controls first).
fn film(app: &LjosApp) -> bool {
    app.settings.film != FilmProfile::None
}

/// The controls that would leave the film look are locked (the lock was not opened).
fn locked(app: &LjosApp) -> bool {
    film(app) && !app.settings.film_unlocked
}

const LOCK_TIP_CLOSED: &str = "Locked: these controls would leave the film look. Click to unlock them all.";
const LOCK_TIP_OPEN: &str = "Unlocked: these controls change the film look. Click to lock them all again.";

/// The rule between the film look's free and locked controls, with its lock.
fn film_lock(app: &mut LjosApp, ui: &mut egui::Ui) {
    let tip = if app.settings.film_unlocked { LOCK_TIP_OPEN } else { LOCK_TIP_CLOSED };
    if widgets::lock_rule(ui, !app.settings.film_unlocked, tip).clicked() {
        app.settings.film_unlocked = !app.settings.film_unlocked;
    }
}

fn histogram(app: &mut LjosApp, ui: &mut egui::Ui) {
    widgets::histogram(ui, app.view.hist.as_deref(), 86.0, &mut app.clip_show);
    let Some(src) = app.source() else { return };
    let m = &src.meta;
    let mut parts = Vec::new();
    if let Some(iso) = m.iso {
        parts.push(format!("ISO {iso}"));
    }
    if let Some(f) = m.focal_length {
        parts.push(format!("{f:.0} mm"));
    }
    if let Some(a) = m.fnumber {
        parts.push(format!("ƒ/{a:.1}"));
    }
    if let Some((n, d)) = m.exposure_time {
        parts.push(if n >= d { format!("{:.1} s", n as f32 / d as f32) } else { format!("1/{:.0} s", d as f32 / n as f32) });
    }
    ui.vertical_centered(|ui| {
        let r = ui.label(RichText::new(parts.join("   ")).size(11.0).color(theme::TEXT_WEAK));
        widgets::need(ui, r.rect.width());
        let name = app.current_photo().map(|p| p.name.clone()).unwrap_or_default();
        r.on_hover_text(format!("{name}\n{} {}\n{}\n{} × {} px", m.make, m.model, m.lens, src.w, src.h));
    });
}

fn presets(app: &mut LjosApp, ui: &mut egui::Ui) {
    let src = app.source();
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for p in Preset::CHOOSABLE {
            let (icon, label, tip) = match p {
                Preset::Reset => (ph::ARROW_COUNTER_CLOCKWISE, "Reset", "Camera default: as-shot white balance, everything else at zero"),
                Preset::Auto => (ph::MAGIC_WAND, "Auto", "Clean starting point: auto white balance, tone and noise reduction, lens and chromatic aberration corrections"),
                _ => (ph::FILM_STRIP, "Gold 200", "Kodak Gold 200 (from datasheet data): film tones and grain, auto white balance, lens corrections.\nThe controls that would leave the look are locked; Reset or Auto unlock them."),
            };
            let on = app.settings.preset == p;
            let text = RichText::new(format!("{icon} {label}")).size(12.5);
            let b = ui.add(egui::Button::selectable(on, text)).on_hover_text(tip);
            widgets::mark_text(ui, &format!("preset:{label}"), b.rect, if on { "selected" } else { "" });
            if b.clicked() && app.targets().len() > 1 {
                // Several photos selected: all of them, once confirmed.
                app.ask_batch(p, false);
            } else if b.clicked() {
                app.settings = crate::presets::apply(p, src.as_deref(), &app.settings);
                app.preset_applied = true;
                app.selected_hsl = None;
                app.hsl_show = None;
            }
        }
        if app.settings.preset == Preset::Custom {
            ui.add_space(2.0);
            ui.label(RichText::new("Custom").italics().size(12.0).color(theme::ACCENT))
                .on_hover_text("Edited by hand: choose a preset to start over");
        }
    });
    widgets::need_to(ui, row.response.rect.right());
}

fn white_balance(app: &mut LjosApp, ui: &mut egui::Ui) {
    let src = app.source();
    ui.horizontal(|ui| {
        let b = &mut app.settings.basic;
        let label = |m: WbMode| match m {
            WbMode::AsShot => "As shot",
            WbMode::Auto => "Auto",
            WbMode::Daylight => "Daylight",
            WbMode::Tungsten => "Tungsten",
            WbMode::Fluorescent => "Fluorescent",
            WbMode::LedWarm => "Warm white LED",
            WbMode::LedCool => "Cool white LED",
            WbMode::Sodium => "Sodium lamp",
            // D50, D65 and D75 are turned into Custom when a sidecar is read.
            WbMode::Custom | WbMode::D50 | WbMode::D65 | WbMode::D75 => "Custom",
        };
        let tip = |m: WbMode| match m {
            WbMode::AsShot => "As set in the camera",
            WbMode::Auto => "Estimated from the photo",
            WbMode::Daylight => "CIE illuminant D55: daylight, 5503 K",
            WbMode::Tungsten => "CIE illuminant A: incandescent and halogen bulbs, 2856 K",
            WbMode::Fluorescent => "CIE illuminant FL11: tri-band fluorescent tubes and bulbs, 4000 K",
            WbMode::LedWarm => "CIE illuminant LED-B2: white LED, 2998 K",
            WbMode::LedCool => "CIE illuminant LED-B3: white LED, 4103 K",
            WbMode::Sodium => "CIE illuminant HP1: high-pressure sodium street lights, 1959 K",
            _ => "",
        };
        widgets::column_label(ui, "White balance", egui::FontId::proportional(12.5), theme::TEXT, 0.0);
        // Custom is where the sliders and the eyedropper lead, not a choice.
        let modes = [WbMode::AsShot, WbMode::Auto, WbMode::Daylight, WbMode::Tungsten, WbMode::Fluorescent, WbMode::LedWarm, WbMode::LedCool, WbMode::Sodium];
        // As wide as the longest choice, so none is cut.
        let font = egui::TextStyle::Button.resolve(ui.style());
        let longest = modes.iter().map(|&m| widgets::text_w(ui, label(m), font.clone())).fold(0.0, f32::max);
        let w = longest + 2.0 * ui.spacing().button_padding.x + ui.spacing().icon_width + ui.spacing().icon_spacing + 4.0;
        // Tall enough for every choice: none is cut or scrolled.
        let combo = egui::ComboBox::from_id_salt("wb").width(w).height(f32::INFINITY).selected_text(label(b.wb_mode)).show_ui(ui, |ui| {
            for m in modes {
                let r = ui.selectable_value(&mut b.wb_mode, m, label(m)).on_hover_text(tip(m));
                widgets::mark(ui, &format!("item:{}", label(m)), r.rect);
            }
        });
        widgets::mark_text(ui, "combo:white balance", combo.response.rect, label(b.wb_mode));
        // The eyedropper sits at the right edge: room for it after the menu.
        widgets::need_to(ui, combo.response.rect.right() + ui.spacing().item_spacing.x + 30.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let picking = app.tool == Tool::WbPicker;
            if widgets::icon_toggle(ui, picking, ph::EYEDROPPER, "White balance picker: click a neutral spot, or drag a rectangle over a neutral area")
                .clicked()
            {
                app.tool = if picking { Tool::None } else { Tool::WbPicker };
            }
        });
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
    // Double-clicking a label goes back to the as-shot white balance.
    // From 1900 K: the sodium lamp (1959 K) is shown without being clamped, which
    // would switch to Custom.
    let r1 = Slider::new("Temperature", &mut t, 1900.0..=50000.0, t0).logarithmic().suffix(" K").show(ui);
    let r2 = Slider::new("Tint", &mut tint, -150.0..=150.0, ti0).show(ui);
    if r1.reset || r2.reset {
        app.settings.basic.wb_mode = WbMode::AsShot;
    } else if (r1.resp.changed() || r2.resp.changed()) && ((t - t0).abs() >= 1.0 || (tint - ti0).abs() >= 1.0) {
        // Sliders may re-round the value on their own; only real moves switch to Custom.
        let b = &mut app.settings.basic;
        b.wb_mode = WbMode::Custom;
        b.temperature = t.round();
        b.tint = tint.round();
    }
}

fn exposure(app: &mut LjosApp, ui: &mut egui::Ui, alt: &mut Alt) {
    let b = &mut app.settings.basic;
    let o = Slider::new("Exposure", &mut b.exposure, -5.0..=5.0, 0.0).decimals(2).fine().show(ui);
    alt.on(&o, HIGHLIGHTS);
}

fn tone(app: &mut LjosApp, ui: &mut egui::Ui, alt: &mut Alt) {
    let lock = locked(app);
    let b = &mut app.settings.basic;
    Slider::new("Contrast", &mut b.contrast, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui);
    let o = Slider::new("Highlights", &mut b.highlights, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui);
    alt.on(&o, HIGHLIGHTS);
    let o = Slider::new("Shadows", &mut b.shadows, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui);
    alt.on(&o, SHADOWS);
    let o = Slider::new("Whites", &mut b.whites, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui);
    alt.on(&o, HIGHLIGHTS);
    let o = Slider::new("Blacks", &mut b.blacks, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui);
    alt.on(&o, SHADOWS);
}

fn presence(app: &mut LjosApp, ui: &mut egui::Ui) {
    let lock = locked(app);
    let b = &mut app.settings.basic;
    Slider::new("Texture", &mut b.texture, -100.0..=100.0, 0.0).locked(lock).show(ui);
    Slider::new("Clarity", &mut b.clarity, -100.0..=100.0, 0.0).locked(lock).show(ui);
    Slider::new("Dehaze", &mut b.dehaze, -100.0..=100.0, 0.0).locked(lock).show(ui);
    Slider::new("Vibrance", &mut b.vibrance, -100.0..=100.0, 0.0).locked(lock).show(ui);
    Slider::new("Saturation", &mut b.saturation, -100.0..=100.0, 0.0).locked(lock).show(ui);
}

fn hsl_swatch(p: &HslPoint) -> egui::Color32 {
    let h = p.hue.to_radians();
    widgets::color32(widgets::oklab_to_srgb(p.lum, 0.25 * p.sat * h.cos(), 0.25 * p.sat * h.sin()))
}

fn hsl(app: &mut LjosApp, ui: &mut egui::Ui, alt: &mut Alt) {
    let lock = locked(app);
    ui.add_enabled_ui(!lock, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("HSL").color(theme::TEXT)).on_hover_text("Color adjustments on ranges of hue, saturation and lightness");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let room = app.settings.hsl.len() < MAX_HSL_POINTS;
                if ui.add_enabled_ui(room, |ui| widgets::icon_button(ui, ph::PLUS, "Add a color point")).inner.clicked() {
                    app.settings.hsl.push(HslPoint::default());
                    app.selected_hsl = Some(app.settings.hsl.len() - 1);
                }
                let picking = app.tool == Tool::HslPicker;
                let tip = "Color picker: drag a rectangle over the colors to adjust. A new point covers them, fading out smoothly around them.";
                if ui.add_enabled_ui(room || picking, |ui| widgets::icon_toggle(ui, picking, ph::EYEDROPPER, tip)).inner.clicked() {
                    app.tool = if picking { Tool::None } else { Tool::HslPicker };
                }
            });
        });
        let mut remove = None;
        for i in 0..app.settings.hsl.len() {
            let sel = app.selected_hsl == Some(i);
            ui.horizontal(|ui| {
                let p = &mut app.settings.hsl[i];
                let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 7.0, hsl_swatch(p));
                ui.checkbox(&mut p.enabled, "");
                if ui.selectable_label(sel, format!("Point {}", i + 1)).clicked() {
                    app.selected_hsl = if sel { None } else { Some(i) };
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, ph::X, "Remove").clicked() {
                        remove = Some(i);
                    }
                    let showing = app.hsl_show == Some(i);
                    if widgets::icon_toggle(ui, showing, ph::EYE, "Show the affected colors (or hold Alt over its sliders)").clicked() {
                        app.hsl_show = if showing { None } else { Some(i) };
                    }
                });
            });
        }
        if let Some(i) = remove {
            app.settings.hsl.remove(i);
            app.selected_hsl = None;
            app.hsl_show = None;
        }
        if let Some(i) = app.selected_hsl
            && let Some(p) = app.settings.hsl.get_mut(i)
        {
            let d = HslPoint::default();
            let mode = (2, i as u32);
            let mut s = |o: SliderOut| alt.on(&o, mode);
            s(Slider::new("Hue shift", &mut p.d_hue, -60.0..=60.0, 0.0).suffix("°").show(ui));
            s(Slider::new("Saturation", &mut p.d_sat, -100.0..=100.0, 0.0).show(ui));
            s(Slider::new("Lightness", &mut p.d_lum, -100.0..=100.0, 0.0).show(ui));
            s(Slider::new("Hue", &mut p.hue, 0.0..=360.0, d.hue).suffix("°").secondary().show(ui));
            s(Slider::new("Hue range", &mut p.q_hue, 2.0..=120.0, d.q_hue).suffix("°").secondary().show(ui));
            s(Slider::new("Chroma", &mut p.sat, 0.0..=1.0, d.sat).decimals(2).secondary().show(ui));
            s(Slider::new("Chroma range", &mut p.q_sat, 0.02..=1.0, d.q_sat).decimals(2).secondary().show(ui));
            s(Slider::new("Light", &mut p.lum, 0.0..=1.0, d.lum).decimals(2).secondary().show(ui));
            s(Slider::new("Light range", &mut p.q_lum, 0.02..=1.0, d.q_lum).decimals(2).secondary().show(ui));
        }
    });
}

fn grading(app: &mut LjosApp, ui: &mut egui::Ui) {
    let lock = locked(app);
    ui.add_enabled_ui(!lock, |ui| {
        let g = &mut app.settings.grading;
        ui.columns(3, |cols| {
            for (ui, (name, w)) in cols.iter_mut().zip([("Shadows", &mut g.shadows), ("Midtones", &mut g.midtones), ("Highlights", &mut g.highlights)]) {
                ui.vertical_centered(|ui| {
                    let size = (ui.available_width() - 4.0).clamp(60.0, 104.0);
                    widgets::color_wheel(ui, &mut w.hue, &mut w.sat, size).on_hover_text(format!("{name} color"));
                    ui.add(egui::DragValue::new(&mut w.lum).range(-100.0..=100.0).speed(0.5).fixed_decimals(0))
                        .on_hover_text(format!("{name} luminance"));
                });
            }
        });
        Slider::new("Blending", &mut g.blending, 0.0..=100.0, 50.0).secondary().show(ui);
        Slider::new("Balance", &mut g.balance, -100.0..=100.0, 0.0).secondary().show(ui);
    });
}

fn detail(app: &mut LjosApp, ui: &mut egui::Ui, alt: &mut Alt) {
    let d = &mut app.settings.detail;
    let def = crate::settings::Detail::default();
    let o = Slider::new("Sharpening", &mut d.sharpen_amount, 0.0..=150.0, def.sharpen_amount).show(ui);
    alt.on(&o, LUMINANCE);
    let o = Slider::new("Radius", &mut d.sharpen_radius, 0.5..=3.0, def.sharpen_radius).decimals(1).secondary().show(ui);
    alt.on(&o, LUMINANCE);
    let o = Slider::new("Detail", &mut d.sharpen_detail, 0.0..=100.0, def.sharpen_detail).secondary().show(ui);
    alt.on(&o, LUMINANCE);
    let o = Slider::new("Masking", &mut d.sharpen_masking, 0.0..=100.0, def.sharpen_masking).secondary().show(ui);
    alt.on(&o, EDGES);
    ui.add_space(4.0);
    let o = Slider::new("Noise", &mut d.nr_luma, 0.0..=100.0, def.nr_luma).show(ui);
    alt.on(&o, LUMINANCE);
    let o = Slider::new("Detail", &mut d.nr_luma_detail, 0.0..=100.0, def.nr_luma_detail).secondary().show(ui);
    alt.on(&o, LUMINANCE);
    Slider::new("Color noise", &mut d.nr_chroma, 0.0..=100.0, def.nr_chroma).show(ui);
    Slider::new("Detail", &mut d.nr_chroma_detail, 0.0..=100.0, def.nr_chroma_detail).secondary().show(ui);
    ui.add_space(4.0);
    Slider::new("Speckles", &mut d.speckles, 0.0..=100.0, def.speckles)
        .show(ui)
        .resp
        .on_hover_text("Removes isolated bright and dark pixels (hot pixels, high-ISO speckles) from the raw data, before demosaicing.");
    Slider::new("Shadow cast", &mut d.shadow_cast, 0.0..=100.0, def.shadow_cast)
        .show(ui)
        .resp
        .on_hover_text("Removes the color cast, often magenta, that sensor noise leaves in the darkest areas of night and high-ISO photos.\nAt 100 the correction is the one the measured noise predicts.");
}

fn optics(app: &mut LjosApp, ui: &mut egui::Ui) {
    let src = app.source();
    let lens_name = app.lens().map(|l| l.lens.clone());
    let mut tip = String::from("Lens data: lensfun database (CC BY-SA 3.0)");
    if let Some(l) = app.lens() {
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
        tip = format!("Profile corrects {}.\n{tip}", has.join(", "));
    }
    let o = &mut app.settings.optics;
    if let Some(src) = &src {
        let cam = crate::lens::find_camera(&src.meta.make, &src.meta.model);
        let auto = o.lens_override.is_empty();
        // What Auto found: the matched profile, or why there is none.
        let detected = match (&lens_name, cam) {
            (Some(l), _) => l.clone(),
            (None, None) => format!("{} {}: not in the lens database", src.meta.make, src.meta.model),
            (None, Some(_)) if !src.meta.lens.trim().is_empty() => format!("{}: no lens profile", src.meta.lens.trim()),
            (None, Some(_)) => "No lens profile".into(),
        };
        let current = if auto { "Auto".to_string() } else { lens_name.clone().unwrap_or_else(|| o.lens_override.clone()) };
        let tip = format!("{}\n{tip}", if auto { &detected } else { &current });
        // A fixed width, as long as a slider row: a long name never widens the panel;
        // its end fades out and the tooltip has it whole.
        let label_w = 40.0;
        let gap = ui.spacing().item_spacing.x;
        let w = widgets::slider_row_w(ui) - label_w - gap;
        let font = egui::TextStyle::Button.resolve(ui.style());
        ui.horizontal(|ui| {
            ui.add_sized([label_w, 18.0], egui::Label::new(RichText::new("Lens").color(theme::TEXT)));
            let r = egui::ComboBox::from_id_salt("lens")
                .width(w)
                .height(320.0)
                .selected_text(" ")
                .show_ui(ui, |ui| {
                    let r = ui.selectable_label(auto, "Auto").on_hover_text("The lens recorded in the photo's EXIF");
                    widgets::mark(ui, "item:Auto", r.rect);
                    if r.clicked() {
                        o.lens_override.clear();
                    }
                    for (_, l) in crate::lens::lens_candidates(&src.meta, cam).into_iter().take(40) {
                        let name = l.display_name();
                        let r = ui.selectable_label(o.lens_override == l.model, &name);
                        widgets::mark(ui, &format!("item:{name}"), r.rect);
                        if r.clicked() {
                            o.lens_override = l.model.clone();
                        }
                    }
                })
                .response;
            // The text, painted over the menu button up to its arrow.
            let pad = ui.spacing().button_padding.x;
            let text_r = Rect::from_min_max(
                egui::pos2(r.rect.left() + pad, r.rect.top()),
                egui::pos2(r.rect.right() - pad - ui.spacing().icon_width - gap, r.rect.bottom()),
            );
            widgets::faded_text(ui, text_r, &current, font.clone(), ui.visuals().widgets.inactive.text_color(), 24.0);
            widgets::mark_text(ui, "combo:lens", r.rect, &current);
            r.on_hover_text(&tip);
        });
        if auto {
            // The detected lens, under the menu, in grey.
            let h = ui.text_style_height(&egui::TextStyle::Small) + 2.0;
            let (row, resp) = ui.allocate_exact_size(Vec2::new(label_w + gap + w, h), Sense::hover());
            let r = Rect::from_min_max(egui::pos2(row.left() + label_w + gap + ui.spacing().button_padding.x, row.top()), row.right_bottom());
            widgets::faded_text(ui, r, &detected, egui::FontId::proportional(11.0), theme::TEXT_WEAK, 24.0);
            resp.on_hover_text(&tip);
            widgets::mark_text(ui, "lens:detected", r, &detected);
        }
    }
    let r = ui.checkbox(&mut o.enable_profile, "Lens corrections").on_hover_text("Distortion and vignetting from the lens profile");
    widgets::need_to(ui, r.rect.right());
    widgets::mark(ui, "check:Lens corrections", r.rect);
    let r = ui.checkbox(&mut o.remove_ca, "Remove chromatic aberration").on_hover_text("Color fringes along high-contrast edges, from the lens profile");
    widgets::need_to(ui, r.rect.right());
    widgets::mark(ui, "check:Remove chromatic aberration", r.rect);
}

fn vignette_grain(app: &mut LjosApp, ui: &mut egui::Ui) {
    let film = film(app);
    let e = &mut app.settings.effects;
    let d = crate::settings::Effects::default();
    // Only a darkening vignette: the slider shows its strength, stored with Lightroom's
    // sign (negative = dark).
    let mut amount = (-e.vignette_amount).max(0.0);
    if Slider::new("Vignette", &mut amount, 0.0..=100.0, 0.0).show(ui).resp.changed() {
        e.vignette_amount = -amount;
    }
    Slider::new("Midpoint", &mut e.vignette_midpoint, 0.0..=100.0, d.vignette_midpoint).secondary().show(ui);
    Slider::new("Roundness", &mut e.vignette_roundness, -100.0..=100.0, 0.0).secondary().show(ui);
    Slider::new("Feather", &mut e.vignette_feather, 0.0..=100.0, d.vignette_feather).secondary().show(ui);
    Slider::new("Highlights", &mut e.vignette_highlights, 0.0..=100.0, 0.0).secondary().show(ui);
    ui.add_space(4.0);
    // Grain stays free with the film look (its starting values are the film's).
    let (gdef, cdef) = if film { (crate::film::KODAK_GOLD_200_GRAIN, crate::film::KODAK_GOLD_200_GRAIN_COLOR) } else { (0.0, d.grain_color) };
    Slider::new("Grain", &mut e.grain_amount, 0.0..=100.0, gdef).show(ui);
    Slider::new("Size", &mut e.grain_size, 0.0..=100.0, d.grain_size).secondary().show(ui);
    Slider::new("Roughness", &mut e.grain_roughness, 0.0..=100.0, d.grain_roughness).secondary().show(ui);
    Slider::new("Color", &mut e.grain_color, 0.0..=100.0, cdef).secondary().show(ui);
}

fn glow(app: &mut LjosApp, ui: &mut egui::Ui) {
    let lock = locked(app);
    let e = &mut app.settings.effects;
    let d = crate::settings::Effects::default();
    Slider::new("Glow", &mut e.glow_amount, 0.0..=100.0, 0.0).locked(lock).show(ui);
    Slider::new("Size", &mut e.glow_size, 0.0..=100.0, d.glow_size).secondary().locked(lock).show(ui);
    Slider::new("Threshold", &mut e.glow_threshold, 0.0..=100.0, d.glow_threshold).secondary().locked(lock).show(ui);
    Slider::new("Warmth", &mut e.glow_warmth, 0.0..=100.0, d.glow_warmth).secondary().locked(lock).show(ui);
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

/// Top bar: crop and straighten tools, quarter turns, aspect, crop reset.
pub fn geometry_bar(app: &mut LjosApp, ui: &mut egui::Ui) {
    let Some(src) = app.source() else { return };
    let (ow, oh) = src.oriented_size(app.settings.geometry.quarter_turns);
    let (ow, oh) = (ow as f32, oh as f32);
    let g = &app.settings.geometry;
    let used = (g.cropped(ow, oh), g.straightened(), g.perspective_used());
    let on = app.tool == Tool::Crop;
    if widgets::tool_toggle(ui, on, used.0, ph::CROP, "Crop (C).\nDrag the knob above the frame to rotate.").clicked() {
        app.set_tool(if on { Tool::None } else { Tool::Crop });
    }
    let on = app.tool == Tool::Straighten;
    if widgets::tool_toggle(ui, on, used.1, ph::ANGLE, "Straighten (S).\nDraw a line along the horizon, or drag the dial below the photo.").clicked() {
        app.set_tool(if on { Tool::None } else { Tool::Straighten });
    }
    let on = app.tool == Tool::Perspective;
    if widgets::tool_toggle(
        ui,
        on,
        used.2,
        ph::PERSPECTIVE,
        "Perspective (P).
Lay the blue lines along edges that should be vertical and the orange ones along edges that should be horizontal. Two of a kind are enough.
Drag an end or a line to move it, or draw a new one. Double-click a line or press Delete to remove it.",
    )
    .clicked()
    {
        app.set_tool(if on { Tool::None } else { Tool::Perspective });
    }
    if widgets::icon_button(ui, ph::ARROW_ARC_LEFT, "Rotate left").clicked() {
        app.settings.rotate_quarter(false, ow, oh);
    }
    if widgets::icon_button(ui, ph::ARROW_ARC_RIGHT, "Rotate right").clicked() {
        app.settings.rotate_quarter(true, ow, oh);
    }
    let g = &mut app.settings.geometry;
    let cur = ASPECTS
        .iter()
        .find(|(_, a)| (*a > 0.0 && (g.aspect - a).abs() < 1e-3) || (*a == 0.0 && g.aspect == 0.0))
        .map(|(n, _)| n.to_string())
        .unwrap_or_else(|| if (g.aspect - ow / oh).abs() < 1e-3 { "Original".into() } else { format!("{:.3}", g.aspect) });
    egui::ComboBox::from_id_salt("aspect").width(76.0).selected_text(cur).show_ui(ui, |ui| {
        for (name, a) in ASPECTS {
            if ui.selectable_label(false, name).clicked() {
                let a = if a < 0.0 { ow / oh } else { a };
                g.aspect = a;
                if a > 0.0 {
                    let (w, h) = (ow as f64, oh as f64);
                    crate::crop::set_aspect(&crate::crop::Crop::from_geometry(g, w, h), a as f64, w, h).write(g, w, h);
                }
            }
        }
    })
    .response
    .on_hover_text("Aspect ratio");
    // In the perspective tool, the reset removes the guides; elsewhere it resets the
    // crop and the angle and keeps them.
    let g = &app.settings.geometry;
    let guides = app.tool == Tool::Perspective;
    let plain = crate::settings::Geometry { quarter_turns: g.quarter_turns, guides: g.guides.clone(), ..Default::default() };
    let edited = if guides { !g.guides.is_empty() } else { *g != plain };
    let tip = if guides { "Remove the perspective guides" } else { "Reset the crop and the angle" };
    if ui.add_enabled_ui(edited, |ui| widgets::icon_button(ui, ph::ARROW_COUNTER_CLOCKWISE, tip)).inner.clicked() {
        if guides {
            app.settings.geometry.guides.clear();
            app.guide_hints_for = None;
        } else {
            app.settings.geometry = plain;
        }
    }
}

/// Top bar: add a mask, and one chip per mask (selecting one shows its controls in
/// place of the editing panel).
pub fn mask_bar(app: &mut LjosApp, ui: &mut egui::Ui) {
    let Some(src) = app.source() else { return };
    let (ow, oh) = src.oriented_size(app.settings.geometry.quarter_turns);
    let long = ow.max(oh) as f32;
    let g = app.settings.geometry.clone();
    let (cx, cy) = (g.crop_cx * ow as f32 / long, g.crop_cy * oh as f32 / long);
    let size = (g.crop_w * ow as f32).min(g.crop_h * oh as f32) / long;
    let can = app.settings.masks.len() < MAX_MASKS;
    if ui.add_enabled_ui(can, |ui| widgets::icon_button(ui, ph::CIRCLE_DASHED, "Add a radial mask")).inner.clicked() {
        let n = app.settings.masks.len() + 1;
        app.settings.masks.push(Mask {
            name: format!("Radial {n}"),
            shape: MaskShape::Radial { cx, cy, rx: size * 0.3, ry: size * 0.22, angle: 0.0, feather: 50.0, invert: false },
            ..Default::default()
        });
        app.select_mask(Some(app.settings.masks.len() - 1));
    }
    if ui.add_enabled_ui(can, |ui| widgets::icon_button(ui, ph::GRADIENT, "Add a linear mask")).inner.clicked() {
        let n = app.settings.masks.len() + 1;
        let top = cy - g.crop_h * oh as f32 / long * 0.5;
        app.settings.masks.push(Mask {
            name: format!("Linear {n}"),
            shape: MaskShape::Linear { x0: cx, y0: top, x1: cx, y1: top + size * 0.4 },
            ..Default::default()
        });
        app.select_mask(Some(app.settings.masks.len() - 1));
    }
    let n = app.settings.masks.len();
    // Chips stay compact; past a few masks, the rest are in a menu.
    const CHIPS: usize = 6;
    let chip = |app: &mut LjosApp, ui: &mut egui::Ui, i: usize| {
        let m = &app.settings.masks[i];
        let icon = match m.shape {
            MaskShape::Radial { .. } => ph::CIRCLE_DASHED,
            MaskShape::Linear { .. } => ph::GRADIENT,
        };
        let sel = app.selected_mask == Some(i);
        let mut text = RichText::new(format!("{icon} {}", i + 1)).size(13.0);
        if !m.enabled {
            text = text.color(theme::TEXT_WEAK).strikethrough();
        }
        let tip = format!("{}{}", m.name, if m.enabled { "" } else { " (off)" });
        if ui.add(egui::Button::selectable(sel, text)).on_hover_text(tip).clicked() {
            app.select_mask(if sel { None } else { Some(i) });
        }
    };
    if n > 0 {
        ui.add_space(2.0);
    }
    for i in 0..n.min(CHIPS) {
        chip(app, ui, i);
    }
    if n > CHIPS {
        ui.menu_button(RichText::new(format!("+{}", n - CHIPS)).size(12.5), |ui| {
            for i in CHIPS..n {
                let name = app.settings.masks[i].name.clone();
                if ui.selectable_label(app.selected_mask == Some(i), name).clicked() {
                    app.select_mask(Some(i));
                    ui.close();
                }
            }
        });
    }
}

/// Controls of the selected mask, shown in place of the editing panel.
pub fn mask_panel(app: &mut LjosApp, ui: &mut egui::Ui) {
    let Some(i) = app.selected_mask else { return };
    if i >= app.settings.masks.len() {
        app.select_mask(None);
        return;
    }
    let is_film = film(app);
    let mut unlocked = app.settings.film_unlocked;
    let mut alt = Alt { held: ui.input(|i| i.modifiers.alt), req: None };
    let mode = app.mask_overlay_index(i).unwrap_or((0, 0));
    let mut remove = false;
    let mut back = false;
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        if widgets::icon_button(ui, ph::ARROW_LEFT, "Back to the controls").clicked() {
            back = true;
        }
        let m = &mut app.settings.masks[i];
        let icon = match m.shape {
            MaskShape::Radial { .. } => ph::CIRCLE_DASHED,
            MaskShape::Linear { .. } => ph::GRADIENT,
        };
        ui.label(RichText::new(icon).size(16.0).color(theme::ACCENT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, ph::TRASH, "Delete this mask").clicked() {
                remove = true;
            }
            let on = app.show_mask_overlay;
            if widgets::icon_toggle(ui, on, ph::EYE, "Show the mask on the photo (or hold Alt over a slider)").clicked() {
                app.show_mask_overlay = !on;
            }
            let m = &mut app.settings.masks[i];
            let (ic, tip) = if m.enabled { (ph::TOGGLE_RIGHT, "On: click to turn the mask off") } else { (ph::TOGGLE_LEFT, "Off: click to turn the mask on") };
            if widgets::icon_toggle(ui, m.enabled, ic, tip).clicked() {
                m.enabled = !m.enabled;
            }
            ui.add(egui::TextEdit::singleline(&mut m.name).desired_width(ui.available_width() - 4.0));
        });
    });
    if back {
        app.select_mask(None);
        return;
    }
    if remove {
        app.settings.masks.remove(i);
        app.select_mask(None);
        return;
    }
    widgets::rule(ui);
    let m = &mut app.settings.masks[i];
    let mut s = |o: SliderOut| alt.on(&o, mode);
    if let MaskShape::Radial { feather, invert, .. } = &mut m.shape {
        s(Slider::new("Feather", feather, 0.0..=100.0, 50.0).show(ui));
        ui.checkbox(invert, "Invert");
        widgets::rule(ui);
    }
    let a = &mut m.adjust;
    s(Slider::new("Temperature", &mut a.temperature, -100.0..=100.0, 0.0).show(ui));
    s(Slider::new("Tint", &mut a.tint, -100.0..=100.0, 0.0).show(ui));
    widgets::rule(ui);
    s(Slider::new("Exposure", &mut a.exposure, -4.0..=4.0, 0.0).decimals(2).fine().show(ui));
    if is_film {
        let tip = if unlocked { LOCK_TIP_OPEN } else { LOCK_TIP_CLOSED };
        if widgets::lock_rule(ui, !unlocked, tip).clicked() {
            unlocked = !unlocked;
        }
    }
    let lock = is_film && !unlocked;
    s(Slider::new("Contrast", &mut a.contrast, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui));
    s(Slider::new("Highlights", &mut a.highlights, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui));
    s(Slider::new("Shadows", &mut a.shadows, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui));
    s(Slider::new("Whites", &mut a.whites, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui));
    s(Slider::new("Blacks", &mut a.blacks, -100.0..=100.0, 0.0).decimals(1).fine().locked(lock).show(ui));
    widgets::rule(ui);
    s(Slider::new("Texture", &mut a.texture, -100.0..=100.0, 0.0).locked(lock).show(ui));
    s(Slider::new("Clarity", &mut a.clarity, -100.0..=100.0, 0.0).locked(lock).show(ui));
    s(Slider::new("Dehaze", &mut a.dehaze, -100.0..=100.0, 0.0).locked(lock).show(ui));
    s(Slider::new("Saturation", &mut a.saturation, -100.0..=100.0, 0.0).locked(lock).show(ui));
    app.settings.film_unlocked = unlocked;
    app.alt_view = alt.req;
}
