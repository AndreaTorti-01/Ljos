//! The filmstrip: a row (or column) of thumbnails, used by the main window and the
//! export window.

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as ph;

use super::theme;
use crate::library::{Mark, Photo};

/// What the user did in the strip this frame.
#[derive(Default)]
pub struct StripOut {
    /// A photo clicked, with the modifiers held.
    pub clicked: Option<(usize, egui::Modifiers)>,
    pub secondary_clicked: Option<usize>,
    /// Photos on screen still waiting for their thumbnail, in strip order.
    pub missing: Vec<usize>,
}

/// Scroll position kept in thumbnails rather than points, so that resizing the strip
/// (which resizes every thumbnail) leaves the same thumbnail at its start edge.
#[derive(Clone, Copy, Default)]
struct Anchor {
    pitch: f32,
    cells: f32,
}

/// Draws the photos `shown` (indices into `photos`) in the whole of `ui`. `current` is
/// outlined, and so, more faintly, are the others `selected` (by index into `photos`);
/// `scroll_to` scrolls the current one into view.
#[allow(clippy::too_many_arguments)]
pub fn strip(
    ui: &mut egui::Ui,
    id_salt: &str,
    photos: &[Photo],
    shown: &[usize],
    current: Option<usize>,
    selected: &[bool],
    vertical: bool,
    scroll_to: bool,
) -> StripOut {
    let mut out = StripOut::default();
    let gap = ui.spacing().item_spacing;
    // The scroll bar has its own room beside the thumbnails.
    let bar = super::widgets::bar_room(ui);
    let (cell, pitch) = if vertical {
        let w = ui.available_width() - 4.0 - bar;
        (Vec2::new(w, w / 1.5), w / 1.5 + gap.y)
    } else {
        let h = ui.available_height() - 6.0 - bar;
        (Vec2::new(h * 1.5, h), h * 1.5 + gap.x)
    };
    let id = ui.scope_id().with(id_salt).with(vertical);
    let anchor: Option<Anchor> = ui.ctx().data(|d| d.get_temp(id));
    let mut area = super::widgets::scroll_area(if vertical { egui::ScrollArea::vertical() } else { egui::ScrollArea::horizontal() });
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
            for &i in shown {
                let p = &photos[i];
                let (rect, resp) = ui.allocate_exact_size(cell, Sense::click());
                let sel = selected.get(i).copied().unwrap_or(false);
                if scroll_to && Some(i) == current {
                    resp.scroll_to_me(Some(egui::Align::Center));
                }
                if ui.is_rect_visible(rect) {
                    if p.thumb.is_none() && !p.thumb_failed {
                        out.missing.push(i);
                    }
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, 5.0, if sel { Color32::from_gray(52) } else { Color32::from_gray(30) });
                    let inner = rect.shrink(4.0);
                    if let Some(t) = &p.thumb {
                        let ts = t.resolution_vec2();
                        let s = (inner.width() / ts.x).min(inner.height() / ts.y);
                        let r = Rect::from_center_size(inner.center(), ts * s);
                        let tint = if p.mark == Mark::Rejected { Color32::from_gray(80) } else { Color32::WHITE };
                        painter.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
                        if p.reframed {
                            reframe_badge(&painter, r);
                        }
                    } else if p.thumb_failed {
                        painter.text(inner.center(), egui::Align2::CENTER_CENTER, ph::WARNING, egui::FontId::proportional(18.0), theme::TEXT_WEAK);
                    }
                    // State badge in the corner: green check (done), red cross (rejected).
                    let badge = match p.mark {
                        Mark::Done => Some((ph::CHECK, theme::DONE)),
                        Mark::Rejected => Some((ph::X, theme::REJECTED)),
                        Mark::Todo => None,
                    };
                    if let Some((icon, color)) = badge {
                        let r = (inner.height() * 0.13).clamp(7.0, 11.0);
                        let c = inner.right_top() + Vec2::new(-r - 1.0, r + 1.0);
                        painter.circle_filled(c, r, color);
                        painter.text(c, egui::Align2::CENTER_CENTER, icon, egui::FontId::proportional(r * 1.4), Color32::from_gray(18));
                    }
                    if Some(i) == current {
                        painter.rect_stroke(rect, 5.0, Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Inside);
                    } else if sel {
                        painter.rect_stroke(rect, 5.0, Stroke::new(1.5, theme::ACCENT_DIM), egui::StrokeKind::Inside);
                    } else if resp.hovered() {
                        painter.rect_stroke(rect, 5.0, Stroke::new(1.0, theme::ACCENT_DIM), egui::StrokeKind::Inside);
                    }
                }
                super::widgets::mark(ui, &format!("{id_salt}:{}", p.name), rect);
                let resp = resp.on_hover_text(&p.name);
                if resp.clicked() {
                    out.clicked = Some((i, ui.input(|i| i.modifiers)));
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

/// Crop, straighten or perspective is used: a crop mark with a turn arrow, on a dark
/// disc in the thumbnail's bottom-left corner. (The thumbnail is the camera's preview,
/// so it doesn't show the new frame.)
fn reframe_badge(painter: &egui::Painter, thumb: Rect) {
    let r = (thumb.height() * 0.13).clamp(7.0, 11.0);
    let c = thumb.left_bottom() + Vec2::new(r + 3.0, -r - 3.0);
    painter.circle_filled(c, r, Color32::from_black_alpha(170));
    let ink = Color32::from_gray(235);
    painter.text(c + Vec2::new(-0.08 * r, 0.08 * r), egui::Align2::CENTER_CENTER, ph::CROP, egui::FontId::proportional(r * 1.2), ink);
    // A short arc with an arrowhead at its end, around the top right.
    let (a0, a1) = (-std::f32::consts::PI * 0.42, std::f32::consts::PI * 0.02);
    let rad = r * 0.72;
    let pts: Vec<Pos2> = (0..=8).map(|i| a0 + (a1 - a0) * i as f32 / 8.0).map(|a| c + Vec2::new(a.cos(), a.sin()) * rad).collect();
    let end = pts[8];
    painter.add(egui::Shape::line(pts, Stroke::new(1.2, ink)));
    let dir = Vec2::new(-a1.sin(), a1.cos());
    let n = Vec2::new(-dir.y, dir.x);
    let s = r * 0.22;
    painter.add(egui::Shape::convex_polygon(vec![end + dir * s * 1.4, end + n * s, end - n * s], ink, Stroke::NONE));
}
