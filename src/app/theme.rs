//! Look of the application: fonts (Manrope for the interface, Marcellus for the
//! wordmark, Phosphor icons), colors, and the lion logo.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, TextStyle};

/// Warm gold accent (the light of the logo).
pub const ACCENT: Color32 = Color32::from_rgb(236, 168, 64);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(150, 104, 40);
pub const PANEL: Color32 = Color32::from_rgb(27, 27, 29);
pub const CANVAS: Color32 = Color32::from_rgb(20, 20, 22);
pub const TEXT: Color32 = Color32::from_rgb(222, 220, 216);
pub const TEXT_WEAK: Color32 = Color32::from_rgb(140, 138, 134);
/// Photo states: done (green check) and rejected (red cross).
pub const DONE: Color32 = Color32::from_rgb(92, 196, 112);
pub const REJECTED: Color32 = Color32::from_rgb(228, 76, 62);
/// Panel background while a film look is active.
pub const FILM_PANEL: Color32 = Color32::from_rgb(33, 29, 25);

pub const LOGO_PNG: &[u8] = include_bytes!("../../assets/logo-256.png");

pub fn brand() -> FontFamily {
    FontFamily::Name("brand".into())
}

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn setup(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let font = |b: &'static [u8]| Arc::new(FontData::from_static(b));
    fonts.font_data.insert("manrope".into(), font(include_bytes!("../../assets/fonts/Manrope-600.ttf")));
    fonts.font_data.insert("manrope-bold".into(), font(include_bytes!("../../assets/fonts/Manrope-700.ttf")));
    fonts.font_data.insert("marcellus".into(), font(include_bytes!("../../assets/fonts/Marcellus-400.ttf")));
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "manrope".into());
    let rest = prop.clone();
    fonts.families.insert(bold(), std::iter::once("manrope-bold".to_string()).chain(rest.iter().skip(1).cloned()).collect());
    fonts.families.insert(brand(), std::iter::once("marcellus".to_string()).chain(rest.iter().cloned()).collect());
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);

    ctx.global_style_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::new(10.5, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(12.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(12.5, FontFamily::Proportional)),
            (TextStyle::Heading, FontId::new(17.0, brand())),
            (TextStyle::Monospace, FontId::new(12.0, FontFamily::Monospace)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(6.0, 5.0);
        style.spacing.button_padding = egui::vec2(7.0, 3.0);
        style.spacing.slider_width = 150.0;
        style.spacing.interact_size.y = 20.0;
        // Solid scroll bars: they take their own room beside the content (floating ones
        // are drawn over it and widen on hover), always at full width.
        style.spacing.scroll = egui::style::ScrollStyle::solid();
        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = Color32::from_rgb(32, 32, 35);
        v.extreme_bg_color = Color32::from_rgb(16, 16, 18);
        v.faint_bg_color = Color32::from_rgb(34, 34, 37);
        v.override_text_color = None;
        v.selection.bg_fill = Color32::from_rgb(118, 84, 34);
        v.selection.stroke = egui::Stroke::new(1.0, ACCENT);
        v.hyperlink_color = ACCENT;
        let r = egui::CornerRadius::same(6);
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = r;
        }
        v.widgets.noninteractive.fg_stroke.color = TEXT;
        v.widgets.inactive.fg_stroke.color = TEXT;
        v.widgets.inactive.weak_bg_fill = Color32::from_rgb(40, 40, 44);
        // (bg_fill is the scroll bars' handle and the checkboxes' box: lighter at each
        // step of the interaction.)
        v.widgets.inactive.bg_fill = Color32::from_rgb(88, 88, 94);
        v.widgets.hovered.bg_fill = Color32::from_rgb(118, 116, 112);
        v.widgets.active.bg_fill = Color32::from_rgb(140, 134, 124);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(54, 52, 50);
        v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, ACCENT_DIM);
        v.widgets.active.weak_bg_fill = Color32::from_rgb(70, 58, 40);
        v.widgets.active.bg_stroke = egui::Stroke::new(1.0, ACCENT);
        v.window_corner_radius = egui::CornerRadius::same(10);
        v.menu_corner_radius = egui::CornerRadius::same(8);
        v.slider_trailing_fill = true;
    });
}

/// The logo as an egui texture (with mipmaps, it is shown small).
pub fn logo_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(LOGO_PNG).ok()?.to_rgba8();
    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
    let opts = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
    Some(ctx.load_texture("logo", ci, opts))
}

/// Window icon from the logo.
pub fn icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(LOGO_PNG).ok()?.to_rgba8();
    Some(egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() })
}

/// A small static noise tile for the film-mode panel background.
pub fn grain_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let n = 128usize;
    let mut st = 0x2545_F491u32;
    let px: Vec<Color32> = (0..n * n)
        .map(|_| {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            let v = (st >> 24) as u8;
            Color32::from_rgba_unmultiplied(255, 232, 196, v / 24)
        })
        .collect();
    let opts = egui::TextureOptions { wrap_mode: egui::TextureWrapMode::Repeat, ..egui::TextureOptions::NEAREST };
    ctx.load_texture("grain", egui::ColorImage::new([n, n], px), opts)
}
