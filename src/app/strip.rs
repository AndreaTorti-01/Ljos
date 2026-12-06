//! The filmstrip: a row (or column) of thumbnails, used by the main window and the
//! export window.

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as ph;

use super::theme;
use crate::library::Photo;

/// What the user did in the strip this frame.
#[derive(Default)]
pub struct StripOut {
    pub clicked: Option<usize>,
    pub secondary_clicked: Option<usize>,
}

/// Scroll position kept in thumbnails rather than points, so that resizing the strip
/// (which resizes every thumbnail) leaves the same thumbnail at its start edge.
#[derive(Clone, Copy, Default)]
struct Anchor {
    pitch: f32,
    cells: f32,
}

/// Draws the strip in the whole of `ui`. `selected` is outlined; `scroll_to` scrolls it
/// into view.
pub fn strip(ui: &mut egui::Ui, id_salt: &str, photos: &[Photo], selected: Option<usize>, vertical: bool, scroll_to: bool) -> StripOut {
    let mut out = StripOut::default();
    let gap = ui.spacing().item_spacing;
    let (cell, pitch) = if vertical {
        let w = ui.available_width() - 4.0;
        (Vec2::new(w, w / 1.5), w / 1.5 + gap.y)
    } else {
        let h = ui.available_height() - 6.0;
        (Vec2::new(h * 1.5, h), h * 1.5 + gap.x)
    };
    let id = ui.scope_id().with(id_salt).with(vertical);
    let anchor: Option<Anchor> = ui.ctx().data(|d| d.get_temp(id));
    let mut area = if vertical { egui::ScrollArea::vertical() } else { egui::ScrollArea::horizontal() };
    area = area.id_salt(id_salt).auto_shrink([false, false]);
    if let Some(a) = anchor
        && (a.pitch - pitch).abs() > 0.01
        && !scroll_to
    {
        let off = a.cells * pitch;
        area = if vertical { area.vertical_scroll_offset(off) } else { area.horizontal_scroll_offset(off) };
    }
    if !vertical && ui.rect_contains_pointer(ui.max_rect()) {
        // A vertical wheel scrolls the horizontal strip too.
        ui.input_mut(|i| {
            if i.smooth_scroll_delta.x == 0.0 {
                i.smooth_scroll_delta.x = i.smooth_scroll_delta.y;
                i.smooth_scroll_delta.y = 0.0;
            }
        });
    }
    let r = area.show(ui, |ui| {
        let mut body = |ui: &mut egui::Ui| {
            for (i, p) in photos.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(cell, Sense::click());
                if scroll_to && Some(i) == selected {
                    resp.scroll_to_me(Some(egui::Align::Center));
                }
                if ui.is_rect_visible(rect) {
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, 5.0, Color32::from_gray(30));
                    let inner = rect.shrink(4.0);
                    if let Some(t) = &p.thumb {
                        let ts = t.resolution_vec2();
                        let s = (inner.width() / ts.x).min(inner.height() / ts.y);
                        let r = Rect::from_center_size(inner.center(), ts * s);
                        let tint = if p.rejected { Color32::from_gray(70) } else { Color32::WHITE };
                        painter.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
                    } else if p.thumb_failed {
                        painter.text(inner.center(), egui::Align2::CENTER_CENTER, ph::WARNING, egui::FontId::proportional(18.0), theme::TEXT_WEAK);
                    }
                    if p.rejected {
                        painter.text(inner.center(), egui::Align2::CENTER_CENTER, ph::PROHIBIT, egui::FontId::proportional(28.0), Color32::from_rgb(225, 70, 55));
                    }
                    if p.edited {
                        painter.circle_filled(rect.right_top() + Vec2::new(-8.0, 8.0), 3.0, theme::ACCENT);
                    }
                    if Some(i) == selected {
                        painter.rect_stroke(rect, 5.0, Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Inside);
                    } else if resp.hovered() {
                        painter.rect_stroke(rect, 5.0, Stroke::new(1.0, theme::ACCENT_DIM), egui::StrokeKind::Inside);
                    }
                }
                super::widgets::mark(ui, &format!("{id_salt}:{}", p.name), rect);
                let resp = resp.on_hover_text(&p.name);
                if resp.clicked() {
                    out.clicked = Some(i);
                }
                if resp.secondary_clicked() {
                    out.secondary_clicked = Some(i);
                }
            }
        };
        if vertical {
            ui.vertical(|ui| body(ui));
        } else {
            ui.horizontal(|ui| body(ui));
        }
    });
    let off = if vertical { r.state.clamped_offset().y } else { r.state.clamped_offset().x };
    ui.ctx().data_mut(|d| d.insert_temp(id, Anchor { pitch, cells: off / pitch }));
    out
}
