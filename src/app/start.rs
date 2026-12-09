//! The start screen (nothing open): open a folder or files, or something opened before.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CursorIcon, FontId, Rect, Sense, Vec2};
use egui_phosphor::regular as ph;

use super::{LjosApp, theme, widgets};
use crate::library::{DONE_DIR, REJECTED_DIR};

/// How many recent entries are kept.
const RECENT_LEN: usize = 10;
/// Width of the start screen's column.
const COLUMN: f32 = 460.0;
const ROW_H: f32 = 40.0;

/// Whether what a recent entry opened is still there, checked again every few seconds
/// while the start screen shows (a disk may be plugged in meanwhile).
#[derive(Default)]
pub struct RecentCheck {
    at: Option<Instant>,
    found: Vec<bool>,
}

/// Whether a path of a recent entry is still there: a folder, or a raw in its folder or
/// moved to the done or rejected subfolder since.
fn found(p: &Path) -> bool {
    if !crate::raw::is_raw_path(p) {
        return p.is_dir();
    }
    let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else { return false };
    p.is_file() || dir.join(DONE_DIR).join(name).is_file() || dir.join(REJECTED_DIR).join(name).is_file()
}

/// The entry's name and where it is.
fn describe(entry: &[PathBuf]) -> (String, String, &'static str) {
    let name = |p: &Path| p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
    let place = |p: &Path| p.parent().map_or_else(String::new, |d| d.display().to_string());
    match entry {
        [one] if !crate::raw::is_raw_path(one) => (name(one), place(one), ph::FOLDER),
        [one] => (name(one), place(one), ph::IMAGE),
        many => {
            let files = many.iter().filter(|p| crate::raw::is_raw_path(p)).count();
            let folders = many.len() - files;
            let t = match (folders, files) {
                (0, n) => format!("{n} photos"),
                (n, 0) => format!("{n} folders"),
                (d, f) => format!("{d} {} and {f} {}", if d == 1 { "folder" } else { "folders" }, if f == 1 { "photo" } else { "photos" }),
            };
            let first = many.first().map(|p| place(p)).unwrap_or_default();
            let same = many.iter().all(|p| place(p) == first);
            (t, if same { first } else { "Several places".into() }, if folders > 0 { ph::FOLDERS } else { ph::IMAGES })
        }
    }
}

/// `text` shortened from the start, at a path separator where it can be, to fit `w`.
fn fit_path(ui: &egui::Ui, text: &str, font: &FontId, w: f32) -> String {
    let width = |s: &str| ui.fonts_mut(|f| f.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x);
    if width(text) <= w {
        return text.to_string();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let sep = |c: char| c == '/' || c == '\\';
    // Cut points: after each separator first, then anywhere.
    let cuts = chars.iter().filter(|(_, c)| sep(*c)).map(|(i, _)| *i).chain(chars.iter().map(|(i, _)| *i));
    for i in cuts {
        let s = format!("…{}", &text[i..]);
        if width(&s) <= w {
            return s;
        }
    }
    "…".into()
}

impl LjosApp {
    /// Puts what was just opened first in the recent list.
    pub(super) fn add_recent(&mut self, scope: &crate::library::Scope) {
        let entry: Vec<PathBuf> = scope.folders.iter().chain(&scope.files).cloned().collect();
        if entry.is_empty() {
            return;
        }
        let r = &mut self.prefs.recent;
        r.retain(|e| *e != entry);
        r.insert(0, entry);
        r.truncate(RECENT_LEN);
        self.recent_check = RecentCheck::default();
        self.prefs.save();
    }

    /// The start screen: open a folder or files, and the recent list.
    pub(super) fn start_screen(&mut self, ui: &mut egui::Ui, avail: Rect) {
        let rc = &mut self.recent_check;
        if rc.at.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) || rc.found.len() != self.prefs.recent.len() {
            rc.found = self.prefs.recent.iter().map(|e| e.iter().any(|p| found(p))).collect();
            rc.at = Some(Instant::now());
        }
        ui.ctx().request_repaint_after(Duration::from_secs(3));
        let w = COLUMN.min(avail.width() - 32.0).max(200.0);
        let n = self.prefs.recent.len();
        let buttons_h = 36.0;
        let list_h = if n == 0 { 0.0 } else { 28.0 + 8.0 + n as f32 * ROW_H };
        let total = buttons_h + if n == 0 { 0.0 } else { 28.0 } + list_h;
        let top = (avail.center().y - total / 2.0).max(avail.top() + 16.0);
        let col = Rect::from_min_size(egui::pos2(avail.center().x - w / 2.0, top), Vec2::new(w, total));
        let mut open: Option<Vec<PathBuf>> = None;
        let mut remove = None;
        let mut missing = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(col).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
            // Two buttons side by side, as wide as the column together.
            let gap = 8.0;
            let bw = (w - gap) / 2.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let b = |ui: &mut egui::Ui, icon: &str, text: &str| {
                    let t = egui::RichText::new(format!("{icon}  {text}")).size(14.0);
                    ui.add_sized([bw, buttons_h], egui::Button::new(t).corner_radius(6.0))
                };
                let r = b(ui, ph::FOLDER_OPEN, "Open a folder");
                widgets::mark(ui, "start:folder", r.rect);
                if r.clicked()
                    && let Some(d) = rfd::FileDialog::new().pick_folder()
                {
                    open = Some(vec![d]);
                }
                let r = b(ui, ph::FILE_PLUS, "Open raw files");
                widgets::mark(ui, "start:files", r.rect);
                if r.clicked()
                    && let Some(f) = rfd::FileDialog::new().add_filter("Raw photos", crate::raw::RAW_EXTENSIONS).pick_files()
                {
                    open = Some(f);
                }
            });
            if n == 0 {
                return;
            }
            ui.add_space(28.0);
            ui.label(egui::RichText::new("Recent").size(12.0).color(theme::TEXT_WEAK));
            ui.add_space(8.0);
            let name_font = FontId::proportional(13.5);
            let place_font = FontId::proportional(11.5);
            for (i, entry) in self.prefs.recent.iter().enumerate() {
                let here = self.recent_check.found.get(i).copied().unwrap_or(true);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::click());
                let x_rect = Rect::from_center_size(egui::pos2(rect.right() - 18.0, rect.center().y), Vec2::splat(22.0));
                let over_x = resp.hover_pos().is_some_and(|p| x_rect.contains(p));
                let p = ui.painter_at(rect);
                if resp.hovered() {
                    p.rect_filled(rect, 6.0, Color32::from_white_alpha(10));
                    if !over_x {
                        ui.ctx().set_cursor_icon(if here { CursorIcon::PointingHand } else { CursorIcon::NotAllowed });
                    }
                }
                let (title, place, icon) = describe(entry);
                let (strong, weak) = if here { (theme::TEXT, theme::TEXT_WEAK) } else { (theme::TEXT_WEAK, Color32::from_gray(96)) };
                let text_x = rect.left() + 36.0;
                let text_w = x_rect.left() - 8.0 - text_x;
                p.text(egui::pos2(rect.left() + 12.0, rect.center().y), egui::Align2::LEFT_CENTER, icon, FontId::proportional(16.0), weak);
                let title_s = fit_path(ui, &title, &name_font, text_w);
                p.text(egui::pos2(text_x, rect.top() + 4.0), egui::Align2::LEFT_TOP, &title_s, name_font.clone(), strong);
                let place_full = if here { place.clone() } else { format!("Not found. {place}") };
                let place_s = fit_path(ui, &place_full, &place_font, text_w);
                p.text(egui::pos2(text_x, rect.bottom() - 4.0), egui::Align2::LEFT_BOTTOM, &place_s, place_font.clone(), weak);
                if resp.hovered() {
                    let c = if over_x { theme::TEXT } else { theme::TEXT_WEAK };
                    p.text(x_rect.center(), egui::Align2::CENTER_CENTER, ph::X, FontId::proportional(13.0), c);
                }
                widgets::mark_text(ui, &format!("start:recent:{i}"), rect, if here { "found" } else { "missing" });
                let tip = entry.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
                let resp = if over_x {
                    resp.on_hover_text("Remove from the list")
                } else if here {
                    resp.on_hover_text(tip)
                } else {
                    resp.on_hover_text(format!("Not found: moved, renamed or on a disk that isn't connected.\n{tip}"))
                };
                if resp.clicked() {
                    if over_x {
                        remove = Some(i);
                    } else if here {
                        open = Some(entry.clone());
                    } else {
                        missing = Some(i);
                    }
                }
            }
        });
        if let Some(i) = remove {
            self.prefs.recent.remove(i);
            self.recent_check = RecentCheck::default();
            self.prefs.save();
        }
        if let Some(i) = missing {
            // Checked again now: it may have come back since the last check.
            if self.prefs.recent[i].iter().any(|p| found(p)) {
                open = Some(self.prefs.recent[i].clone());
            } else {
                self.set_status("Not found: it was moved, renamed or is on a disk that isn't connected");
            }
        }
        if let Some(paths) = open {
            // Only what is still there (some photos of a group may be gone).
            let paths: Vec<PathBuf> = paths.into_iter().filter(|p| found(p)).collect();
            self.open(&paths);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_entries() {
        let f = PathBuf::from("/photos/2026/Osaka");
        assert_eq!(describe(std::slice::from_ref(&f)).0, "Osaka");
        let a = PathBuf::from("/photos/a.NEF");
        let b = PathBuf::from("/photos/b.NEF");
        let (t, place, _) = describe(&[a.clone(), b]);
        assert_eq!(t, "2 photos");
        assert_eq!(place, Path::new("/photos").display().to_string());
        assert_eq!(describe(&[f, a]).0, "1 folder and 1 photo");
    }

    #[test]
    fn missing_paths_are_not_found() {
        let d = std::env::temp_dir().join(format!("ljos-recent-{}", std::process::id()));
        std::fs::create_dir_all(d.join(DONE_DIR)).unwrap();
        assert!(found(&d));
        assert!(!found(&d.join("gone")));
        // A photo marked done since it was opened is still there.
        std::fs::write(d.join(DONE_DIR).join("x.NEF"), b"").unwrap();
        assert!(found(&d.join("x.NEF")));
        assert!(!found(&d.join("y.NEF")));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
