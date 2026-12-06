//! Export: the top-bar button, the export window and the background export thread.
//!
//! The window covers most of the app: the controls on the right, and on the left the
//! photo as the exported file will look (rendered at export size, encoded with the
//! chosen options and decoded again), zoomable to judge the quality, with a filmstrip
//! to pick which photo the preview shows. One photo is previewed at a time.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Vec2};
use egui_phosphor::regular as ph;

use super::{Prefs, strip, theme, widgets::Slider};
use crate::color::{OutputSpace, OutputTransform};
use crate::export::{self, ExportOptions, Format, Image16};
use crate::film::FilmLut;
use crate::gpu::Gpu;
use crate::lens::LensCorrection;
use crate::library::Photo;
use crate::raw::PhotoMeta;
use crate::render::{self, Renderer, Source};
use crate::settings::{FilmProfile, Settings};
use crate::xmp;

struct Job {
    total: usize,
    done: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    errors: mpsc::Receiver<String>,
}

struct Conflict {
    paths: Vec<PathBuf>,
    targets: Vec<PathBuf>,
    move_rejected: bool,
    existing: Vec<PathBuf>,
}

/// An export to start: the photos and their output paths, whether existing files are
/// replaced, and whether the rejected photos are moved into `Rejected/` first.
pub struct Request {
    pub paths: Vec<PathBuf>,
    pub targets: Vec<PathBuf>,
    pub replace: bool,
    pub move_rejected: bool,
}

/// What the window needs from the app.
pub struct Current<'a> {
    pub path: Option<PathBuf>,
    pub settings: &'a Settings,
    pub src: Option<Arc<Source>>,
    pub film: Option<Arc<FilmLut>>,
    /// Every photo of the filmstrip.
    pub photos: &'a [Photo],
    /// Photos not marked as rejected.
    pub all: Vec<PathBuf>,
    /// How many are marked as rejected.
    pub rejected: usize,
    /// The monitor's transform: the preview is converted to it.
    pub display: Arc<OutputTransform>,
}

/// Width of the controls column (at least; it grows to its widest row).
const CONTROLS_W: f32 = 330.0;
/// Side of the preview's texture tiles (GPUs take textures of 8192 px and more, but
/// not every one; 45 MP and larger exports are split).
const TILE: u32 = 2048;

fn human(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", b / 1e3)
    }
}

// ---- Preview ----

/// What the rendered image depends on.
#[derive(Clone, PartialEq)]
struct RenderKey {
    path: PathBuf,
    settings: Settings,
    space: OutputSpace,
    long_edge: u32,
}

/// What the preview depends on: the rendered image and how it is encoded.
#[derive(Clone, PartialEq)]
struct PreviewKey {
    render: RenderKey,
    format: Format,
    quality: u8,
    full_chroma: bool,
    progressive: bool,
}

impl PreviewKey {
    fn new(path: PathBuf, settings: Settings, o: &ExportOptions) -> Self {
        Self {
            render: RenderKey { path, settings, space: o.space, long_edge: o.long_edge },
            format: o.format,
            quality: o.quality,
            full_chroma: o.full_chroma,
            progressive: o.progressive,
        }
    }

    fn options(&self) -> ExportOptions {
        ExportOptions {
            format: self.format,
            quality: self.quality,
            full_chroma: self.full_chroma,
            progressive: self.progressive,
            space: self.render.space,
            long_edge: self.render.long_edge,
            ..Default::default()
        }
    }
}

struct PreviewJob {
    key: PreviewKey,
    /// The photo's source when the app has it (the photo being edited).
    src: Option<Arc<Source>>,
    film: Option<Arc<FilmLut>>,
    display: Arc<OutputTransform>,
}

enum ToWorker {
    Preview(Box<PreviewJob>),
    /// The window closed: drop what is held.
    Clear,
}

/// A finished preview.
struct Shown {
    key: PreviewKey,
    w: u32,
    h: u32,
    /// Size of the file this photo exports to.
    bytes: u64,
    tiles: Vec<(Rect, egui::TextureHandle)>,
}

enum FromWorker {
    Done(Box<Shown>),
    /// Uncropped-by-resize size and metadata of the photo (sent once its source is ready).
    Photo { path: PathBuf, full: (u32, u32), meta: Box<PhotoMeta> },
    Failed(PreviewKey, String),
}

struct Preview {
    tx: Option<mpsc::Sender<ToWorker>>,
    rx: Option<mpsc::Receiver<FromWorker>>,
    /// Last key sent to the worker, and a newer one waiting for the inputs to settle.
    sent: Option<PreviewKey>,
    pending: Option<(PreviewKey, Instant)>,
    shown: Option<Shown>,
    error: Option<(PreviewKey, String)>,
    /// Full size and metadata of photos the worker has opened.
    info: Option<(PathBuf, (u32, u32), PhotoMeta)>,
    /// Points per image pixel and the image point at the view's center; `None` = fit.
    view: Option<(f32, Pos2)>,
}

impl Preview {
    fn new() -> Self {
        Self { tx: None, rx: None, sent: None, pending: None, shown: None, error: None, info: None, view: None }
    }
}

pub struct ExportUi {
    gpu: Gpu,
    open: bool,
    job: Option<Job>,
    /// What the user asked for this frame.
    request: Option<Request>,
    /// Files that would be written over: the user chooses first.
    conflict: Option<Conflict>,
    /// The photo the preview shows (`None`: the photo being edited) and its settings.
    sample: Option<(PathBuf, Settings)>,
    scroll_strip: bool,
    preview: Preview,
    /// Width of the controls column (measured the frame before).
    controls_w: f32,
}

impl ExportUi {
    pub fn new(gpu: Gpu) -> Self {
        Self {
            gpu,
            open: false,
            job: None,
            request: None,
            conflict: None,
            sample: None,
            scroll_strip: false,
            preview: Preview::new(),
            controls_w: CONTROLS_W,
        }
    }

    /// The top-bar button (and the progress of a running export).
    pub fn button(&mut self, ui: &mut egui::Ui) {
        let b = egui::Button::new(RichText::new(format!("{}  Export", ph::EXPORT)).size(13.0).color(Color32::from_rgb(30, 22, 12)))
            .fill(theme::ACCENT)
            .corner_radius(7);
        let r = ui.add(b).on_hover_text("Export (JPEG, TIFF, PNG)");
        super::widgets::mark(ui, "button:Export", r.rect);
        if r.clicked() {
            if self.open {
                self.close();
            } else {
                self.open = true;
                self.sample = None;
                self.scroll_strip = true;
                self.preview.view = None;
            }
            self.conflict = None;
        }
        if let Some(j) = &self.job {
            let d = j.done.load(Ordering::Relaxed);
            if ui.add(egui::Button::new(RichText::new(ph::X).size(14.0)).frame(false)).on_hover_text("Cancel the export").clicked() {
                j.cancel.store(true, Ordering::Relaxed);
            }
            ui.add(egui::ProgressBar::new(d as f32 / j.total.max(1) as f32).desired_width(90.0).desired_height(6.0))
                .on_hover_text(format!("Exporting {d} of {}", j.total));
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
    }

    /// The export the user asked for this frame.
    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }

    /// Messages for the status toast: errors, or completion.
    pub fn poll(&mut self) -> Option<String> {
        let j = self.job.as_ref()?;
        let mut msg = None;
        while let Ok(e) = j.errors.try_recv() {
            msg = Some(e);
        }
        if j.done.load(Ordering::Relaxed) >= j.total {
            let cancelled = j.cancel.load(Ordering::Relaxed);
            if msg.is_none() {
                msg = Some(if cancelled { "Export cancelled".into() } else { format!("Exported {} photo(s)", j.total) });
            }
            self.job = None;
        }
        msg
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
        self.conflict = None;
    }

    /// Frees the preview once the window is closed.
    pub fn idle(&mut self) {
        if self.open {
            return;
        }
        let p = &mut self.preview;
        if p.shown.is_some() || p.sent.is_some() || p.pending.is_some() {
            p.shown = None;
            p.sent = None;
            p.pending = None;
            p.error = None;
            p.info = None;
            if let Some(tx) = &p.tx {
                let _ = tx.send(ToWorker::Clear);
            }
        }
    }

    /// The export window over a darkened app. Nothing else takes clicks while it is
    /// open; the X button or Esc closes it, a click outside does nothing.
    pub fn window(&mut self, ctx: &egui::Context, prefs: &mut Prefs, cur: Current<'_>) {
        if !self.open {
            return;
        }
        let screen = ctx.content_rect();
        let size = (screen.size() * 0.95).floor();
        let margin = 14.0;
        let frame = egui::Frame::popup(&ctx.global_style()).fill(theme::PANEL).inner_margin(egui::Margin::same(margin as i8)).corner_radius(10);
        let inner = size - Vec2::splat(2.0 * margin);
        // Middle, not the default Foreground: a click inside the dialog moves it to the
        // top of its order, and it would then cover its own combo and menu popups.
        let id = egui::Id::unique("export dialog");
        let m = egui::Modal::new(id).area(egui::Modal::default_area(id).order(egui::Order::Middle)).backdrop_color(Color32::from_black_alpha(160)).frame(frame).show(ctx, |ui| {
            ui.set_min_size(inner);
            ui.set_max_size(inner);
            self.contents(ui, prefs, cur);
            super::widgets::mark(ui, "dialog:export", ui.min_rect());
        });
        // Esc closes an open popup first (egui does), the window only then.
        if m.is_top_modal && !m.any_popup_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !ctx.egui_wants_keyboard_input() {
            self.close();
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui, prefs: &mut Prefs, cur: Current<'_>) {
        // The previewed photo: the one being edited unless another was picked.
        if self.sample.as_ref().is_some_and(|(p, _)| !cur.photos.iter().any(|q| &q.path == p)) {
            self.sample = None;
        }
        let (sample_path, sample_settings, sample_src) = match &self.sample {
            Some((p, s)) if Some(p) != cur.path.as_ref() => (Some(p.clone()), s.clone(), None),
            _ => (cur.path.clone(), cur.settings.clone(), cur.src.clone()),
        };
        let strip_left = prefs.export_strip_left.unwrap_or(prefs.filmstrip_left);

        // Header: title, view buttons, filmstrip side, close.
        let mut zoom_to: Option<Option<f32>> = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Export").size(16.0).color(theme::TEXT));
            ui.add_space(12.0);
            if let Some(name) = sample_path.as_ref().and_then(|p| p.file_name()) {
                ui.label(RichText::new(name.to_string_lossy()).color(theme::TEXT_WEAK));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if super::widgets::icon_button(ui, ph::X, "Close").clicked() {
                    self.close();
                }
                if cur.photos.len() > 1 {
                    let (icon, tip) = if strip_left { (ph::ROWS, "Filmstrip at the bottom") } else { (ph::COLUMNS, "Filmstrip on the left") };
                    if super::widgets::icon_button(ui, icon, tip).clicked() {
                        prefs.export_strip_left = Some(!strip_left);
                        self.scroll_strip = true;
                        prefs.save();
                    }
                }
                ui.add_space(8.0);
                let one = ui.add(egui::Button::selectable(self.preview.view.is_some_and(|(s, _)| (s * ui.ctx().pixels_per_point() - 1.0).abs() < 1e-3), "100%"));
                let one = one.on_hover_text("Actual pixels: one pixel of the file on one pixel of the screen");
                super::widgets::mark(ui, "button:100%", one.rect);
                if one.clicked() {
                    zoom_to = Some(Some(1.0 / ui.ctx().pixels_per_point()));
                }
                let fit = ui.add(egui::Button::selectable(self.preview.view.is_none(), "Fit")).on_hover_text("The whole photo");
                super::widgets::mark(ui, "button:Fit", fit.rect);
                if fit.clicked() {
                    zoom_to = Some(None);
                }
            });
        });
        super::widgets::rule(ui);

        let body = ui.available_rect_before_wrap();
        ui.allocate_rect(body, Sense::hover());
        let gap = 14.0;
        let controls = Rect::from_min_max(Pos2::new(body.right() - self.controls_w, body.top()), body.max);
        let left = Rect::from_min_max(body.min, Pos2::new(controls.left() - gap, body.bottom()));

        // Filmstrip and preview.
        let mut canvas = left;
        if cur.photos.len() > 1 {
            let strip_rect = if strip_left {
                // The main window's size, within a share of the window that leaves the
                // preview most of the room.
                let w = prefs.filmstrip_w.clamp(super::FILMSTRIP_W.0, super::FILMSTRIP_W.1).min(left.width() * 0.2).max(super::FILMSTRIP_W.0);
                canvas.min.x += w + gap;
                Rect::from_min_size(left.min, Vec2::new(w, left.height()))
            } else {
                let h = prefs.filmstrip_h.clamp(super::FILMSTRIP_H.0, super::FILMSTRIP_H.1).min(left.height() * 0.2).max(super::FILMSTRIP_H.0);
                canvas.max.y -= h + gap;
                Rect::from_min_max(Pos2::new(left.left(), left.bottom() - h), left.max)
            };
            let selected = sample_path.as_ref().and_then(|p| cur.photos.iter().position(|q| &q.path == p));
            let scroll = std::mem::take(&mut self.scroll_strip);
            let out = ui
                .scope_builder(egui::UiBuilder::new().max_rect(strip_rect), |ui| {
                    super::widgets::mark(ui, "export:filmstrip", strip_rect);
                    strip::strip(ui, "export strip", cur.photos, selected, strip_left, scroll)
                })
                .inner;
            if let Some(i) = out.clicked {
                let p = cur.photos[i].path.clone();
                if Some(&p) != cur.path.as_ref() {
                    let s = xmp::read(&p).ok().flatten().unwrap_or_default();
                    self.sample = Some((p, s));
                } else {
                    self.sample = None;
                }
                self.preview.view = None;
            }
        }
        if let Some(z) = zoom_to {
            self.preview.view = z.map(|s| (s, self.preview.shown.as_ref().map_or(Pos2::ZERO, |sh| Pos2::new(sh.w as f32 / 2.0, sh.h as f32 / 2.0))));
        }

        // Controls.
        let e = &mut prefs.export;
        let mut changed = false;
        let mut want: Option<(Vec<PathBuf>, bool)> = None;
        let used = ui
            .scope_builder(egui::UiBuilder::new().max_rect(controls).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                egui::ScrollArea::vertical().id_salt("export controls").auto_shrink([false, false]).show(ui, |ui| {
                    changed |= self.options(ui, e, &cur, sample_path.as_deref(), &sample_settings, sample_src.as_deref());
                    super::widgets::rule(ui);
                    self.size_row(ui);
                    ui.add_space(10.0);
                    want = self.actions(ui, e, &cur, sample_path.as_ref());
                    ui.min_rect().width()
                })
                .inner
            })
            .inner;
        let need = used.max(CONTROLS_W).ceil();
        if (need - self.controls_w).abs() > 0.5 {
            self.controls_w = need;
            ui.ctx().request_discard("export controls width");
        }
        if changed {
            self.conflict = None;
        }
        if let Some((paths, move_rejected)) = want {
            let targets = export::plan_paths(&paths, e);
            let existing: Vec<PathBuf> = targets.iter().filter(|p| p.exists()).cloned().collect();
            if existing.is_empty() {
                self.request = Some(Request { paths, targets, replace: false, move_rejected });
            } else {
                self.conflict = Some(Conflict { paths, targets, move_rejected, existing });
            }
        }

        // The preview of the sampled photo.
        if let Some(path) = sample_path {
            let key = PreviewKey::new(path, sample_settings, e);
            self.request_preview(ui.ctx(), key.clone(), sample_src, &cur);
            self.canvas(ui, canvas, &key, cur.photos);
        }
    }

    /// Format, color space, size, JPEG options, folder and name. Returns whether an
    /// option changed.
    fn options(&mut self, ui: &mut egui::Ui, e: &mut ExportOptions, cur: &Current<'_>, sample: Option<&Path>, s: &Settings, src: Option<&Source>) -> bool {
        let mut changed = false;
        let full = self.full_size(sample, s, src);
        let meta = self.sample_meta(sample, src);
        egui::Grid::new("export").num_columns(2).spacing([10.0, 9.0]).show(ui, |ui| {
            ui.label(RichText::new("Format").color(theme::TEXT_WEAK));
            ui.horizontal(|ui| {
                for (f, n) in [(Format::Jpeg, "JPEG"), (Format::Tiff16, "TIFF 16"), (Format::Png16, "PNG 16")] {
                    let r = ui.selectable_value(&mut e.format, f, n);
                    super::widgets::mark(ui, &format!("format:{n}"), r.rect);
                    changed |= r.changed();
                }
            });
            ui.end_row();
            // 8-bit JPEG has too few levels for ProPhoto's wide gamut: it bands.
            if e.format == Format::Jpeg && e.space == OutputSpace::ProPhoto {
                e.space = OutputSpace::Srgb;
                changed = true;
            }
            ui.label(RichText::new("Color space").color(theme::TEXT_WEAK));
            let r = egui::ComboBox::from_id_salt("space").width(150.0).selected_text(e.space.name()).show_ui(ui, |ui| {
                for sp in OutputSpace::ALL {
                    if sp == OutputSpace::ProPhoto && e.format == Format::Jpeg {
                        continue;
                    }
                    let it = ui.selectable_value(&mut e.space, sp, sp.name());
                    super::widgets::mark(ui, &format!("item:{}", sp.name()), it.rect);
                    changed |= it.changed();
                }
            });
            super::widgets::mark_text(ui, "combo:space", r.response.rect, e.space.name());
            if r.response.clicked() {
                log::debug!("color space combo clicked, open: {}", r.inner.is_some());
            }
            ui.end_row();

            // Size: long and short edge, linked by the photo's aspect, never above the
            // full size.
            if let Some((fw, fh)) = full {
                let (fl, fs) = (fw.max(fh), fw.min(fh).max(1));
                let long = if e.long_edge == 0 { fl } else { e.long_edge.min(fl) };
                let short = ((long as f64 * fs as f64 / fl as f64).round() as u32).max(1);
                let set_long = |v: u32, e: &mut ExportOptions| {
                    let v = v.clamp(16, fl);
                    e.long_edge = if v >= fl { 0 } else { v };
                };
                ui.label(RichText::new("Long edge").color(theme::TEXT_WEAK));
                ui.horizontal(|ui| {
                    let mut l = long;
                    let r = ui.add(egui::DragValue::new(&mut l).range(16..=fl).speed(0.0).suffix(" px").update_while_editing(false));
                    super::widgets::mark_text(ui, "value:Long edge", r.rect, &l.to_string());
                    if r.changed() {
                        set_long(l, e);
                        changed = true;
                    }
                    if e.long_edge != 0 {
                        if ui.small_button(ph::ARROWS_OUT).on_hover_text(format!("Full size ({fw} × {fh})")).clicked() {
                            e.long_edge = 0;
                            changed = true;
                        }
                    } else {
                        ui.label(RichText::new("full size").color(theme::TEXT_WEAK).size(11.0));
                    }
                });
                ui.end_row();
                ui.label(RichText::new("Short edge").color(theme::TEXT_WEAK));
                let mut sv = short;
                let r = ui.add(egui::DragValue::new(&mut sv).range(1..=fs).speed(0.0).suffix(" px").update_while_editing(false));
                let r = r.on_hover_text("Changing one edge changes the other: the photo keeps its shape. Neither goes above the full size.");
                super::widgets::mark_text(ui, "value:Short edge", r.rect, &sv.to_string());
                if r.changed() {
                    set_long((sv as f64 * fl as f64 / fs as f64).round() as u32, e);
                    changed = true;
                }
                ui.end_row();
            } else {
                // Unknown until the photo is read: keep the rows, so nothing below jumps.
                for n in ["Long edge", "Short edge"] {
                    ui.label(RichText::new(n).color(theme::TEXT_WEAK));
                    ui.add_sized([40.0, ui.spacing().interact_size.y], egui::Label::new(RichText::new("…").color(theme::TEXT_WEAK)));
                    ui.end_row();
                }
            }
        });
        if e.format == Format::Jpeg {
            ui.add_space(6.0);
            let mut q = e.quality as f32;
            if Slider::new("Quality", &mut q, 1.0..=100.0, 90.0).slow(4.0).show(ui).resp.changed() {
                e.quality = q.round() as u8;
                changed = true;
            }
            ui.add_space(4.0);
            egui::Grid::new("export jpeg").num_columns(2).spacing([10.0, 9.0]).show(ui, |ui| {
                ui.label(RichText::new("Color").color(theme::TEXT_WEAK));
                ui.horizontal(|ui| {
                    let a = ui.selectable_value(&mut e.full_chroma, false, "Optimized color").on_hover_text(
                        "Color at half the resolution of brightness (4:2:0), as cameras and phones save: smaller files. Fine edges of saturated colors can bleed a little.",
                    );
                    let b = ui
                        .selectable_value(&mut e.full_chroma, true, "Full color")
                        .on_hover_text("Color at full resolution (4:4:4): sharp edges between saturated colors, files about 20 % larger.");
                    super::widgets::mark(ui, "button:Optimized color", a.rect);
                    super::widgets::mark(ui, "button:Full color", b.rect);
                    changed |= a.changed() || b.changed();
                });
                ui.end_row();
                ui.label(RichText::new("Loading").color(theme::TEXT_WEAK));
                ui.horizontal(|ui| {
                    let a = ui
                        .selectable_value(&mut e.progressive, false, "Baseline")
                        .on_hover_text("Loads top to bottom. Opens everywhere, including photo frames, TVs and older devices.");
                    let b = ui
                        .selectable_value(&mut e.progressive, true, "Progressive")
                        .on_hover_text("Loads blurry first, then sharpens: nicer on slow web pages, files a few percent smaller. Some older devices don't open it.");
                    super::widgets::mark(ui, "button:Baseline", a.rect);
                    super::widgets::mark(ui, "button:Progressive", b.rect);
                    changed |= a.changed() || b.changed();
                });
                ui.end_row();
            });
        }
        super::widgets::rule(ui);
        egui::Grid::new("export files").num_columns(2).spacing([10.0, 9.0]).show(ui, |ui| {
            ui.label(RichText::new("Folder").color(theme::TEXT_WEAK));
            ui.horizontal(|ui| {
                let txt = if e.folder.as_os_str().is_empty() {
                    "Next to the raw".to_string()
                } else {
                    e.folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| e.folder.display().to_string())
                };
                let r = ui.add(egui::Button::new(format!("{}  {txt}", ph::FOLDER))).on_hover_text("Choose the folder");
                let r = if e.folder.as_os_str().is_empty() { r } else { r.on_hover_text(e.folder.display().to_string()) };
                if r.clicked()
                    && let Some(d) = rfd::FileDialog::new().pick_folder()
                {
                    e.folder = d;
                    changed = true;
                }
                if !e.folder.as_os_str().is_empty() && ui.small_button(ph::X).on_hover_text("Next to the raw file").clicked() {
                    e.folder = Default::default();
                    changed = true;
                }
            });
            ui.end_row();
            ui.label(RichText::new("Name").color(theme::TEXT_WEAK));
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut e.name).desired_width(150.0).clip_text(false).hint_text(export::NAME_DEFAULT));
                super::widgets::mark_text(ui, "edit:Name", r.rect, &e.name);
                changed |= r.changed();
                let tokens = export::NAME_TOKENS.iter().map(|(t, w)| format!("{t}  {w}")).collect::<Vec<_>>().join("\n");
                let m = ui.menu_button(ph::PLUS, |ui| {
                    for (t, what) in export::NAME_TOKENS {
                        let r = ui.button(format!("{t}   {what}"));
                        super::widgets::mark(ui, &format!("item:{t}"), r.rect);
                        if r.clicked() {
                            if !e.name.is_empty() && !e.name.ends_with(['_', '-', ' ']) {
                                e.name.push('_');
                            }
                            e.name.push_str(t);
                            changed = true;
                            ui.close();
                        }
                    }
                });
                let mr = m.response.on_hover_text(format!("Add to the name:\n{tokens}"));
                super::widgets::mark(ui, "button:Add to the name", mr.rect);
                if e.name != export::NAME_DEFAULT {
                    let r = ui.small_button(ph::ARROW_COUNTER_CLOCKWISE).on_hover_text("The raw's name");
                    super::widgets::mark(ui, "button:The raw's name", r.rect);
                    if r.clicked() {
                        e.name = export::NAME_DEFAULT.into();
                        changed = true;
                    }
                }
            });
            ui.end_row();
            // An example: the previewed photo as the first of the batch.
            if let Some(p) = sample {
                ui.label("");
                let n = cur.all.len().max(1);
                let stem = export::file_name(&e.name, p, meta.as_ref().and_then(|m| m.date_time.as_deref()), 1, n);
                let r = ui.label(RichText::new(format!("{stem}.{}", e.format.extension())).color(theme::TEXT_WEAK).size(11.5));
                super::widgets::mark_text(ui, "name:example", r.rect, &format!("{stem}.{}", e.format.extension()));
                ui.end_row();
            }
        });
        changed
    }

    /// Full size of the previewed photo (crop applied, not resized), when known.
    fn full_size(&self, sample: Option<&Path>, s: &Settings, src: Option<&Source>) -> Option<(u32, u32)> {
        if let Some(src) = src {
            return Some(render::output_size(src, s, 1.0));
        }
        match &self.preview.info {
            Some((p, full, _)) if Some(p.as_path()) == sample => Some(*full),
            _ => None,
        }
    }

    fn sample_meta(&self, sample: Option<&Path>, src: Option<&Source>) -> Option<PhotoMeta> {
        if let Some(src) = src {
            return Some(src.meta.clone());
        }
        match &self.preview.info {
            Some((p, _, m)) if Some(p.as_path()) == sample => Some(m.clone()),
            _ => None,
        }
    }

    /// Pixel size and file size of the previewed photo.
    fn size_row(&self, ui: &mut egui::Ui) {
        let p = &self.preview;
        let fresh = p.shown.as_ref().is_some_and(|s| Some(&s.key) == p.sent.as_ref()) && p.pending.is_none();
        // Another photo's numbers would mislead while this one is made.
        let same = p.shown.as_ref().is_some_and(|s| p.sent.as_ref().is_none_or(|k| k.render.path == s.key.render.path && k.format == s.key.format));
        ui.horizontal(|ui| {
            if let Some(s) = p.shown.as_ref().filter(|_| same) {
                ui.label(RichText::new(format!("{} × {} px", s.w, s.h)).color(theme::TEXT_WEAK));
                ui.add_space(10.0);
                let t = RichText::new(human(s.bytes)).size(14.0);
                let t = if fresh { t.color(theme::ACCENT) } else { t.color(theme::TEXT_WEAK) };
                let r = ui.label(t).on_hover_text("Size of this photo's file");
                super::widgets::mark_text(ui, "export:size", r.rect, &if fresh { s.bytes.to_string() } else { "busy".into() });
            }
            if let Some((_, err)) = &p.error {
                ui.label(RichText::new(ph::WARNING).color(Color32::LIGHT_RED)).on_hover_text(err);
            } else if !fresh {
                ui.add(egui::Spinner::new().size(12.0));
            }
        });
    }

    /// Export buttons, the replace prompt and the progress. Returns the photos to export
    /// and whether the rejected ones move.
    fn actions(&mut self, ui: &mut egui::Ui, e: &ExportOptions, cur: &Current<'_>, sample: Option<&PathBuf>) -> Option<(Vec<PathBuf>, bool)> {
        let busy = self.job.is_some();
        if let Some(c) = &self.conflict {
            let n = c.existing.len();
            let names: Vec<String> = c.existing.iter().take(3).filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
            let more = if n > 3 { format!(" and {} more", n - 3) } else { String::new() };
            let what = if n == 1 { "already exists" } else { "already exist" };
            ui.label(RichText::new(format!("{}{more} {what}.", names.join(", "))).color(theme::ACCENT));
            ui.add_space(2.0);
            let mut choice = None;
            ui.horizontal(|ui| {
                if ui.button("Replace").on_hover_text("Write over the existing files").clicked() {
                    choice = Some(true);
                }
                if ui.button("Keep both").on_hover_text("Export under a new name (name-1, name-2, …)").clicked() {
                    choice = Some(false);
                }
                if ui.button("Cancel").clicked() {
                    self.conflict = None;
                }
            });
            if let Some(replace) = choice {
                let c = self.conflict.take().unwrap();
                self.request = Some(Request { paths: c.paths, targets: c.targets, replace, move_rejected: c.move_rejected });
            }
            return None;
        }
        let _ = e;
        let mut want = None;
        let n = cur.all.len();
        ui.horizontal(|ui| {
            let r = ui.add_enabled(!busy && sample.is_some(), egui::Button::new(format!("{}  This photo", ph::IMAGE))).on_hover_text("The photo in the preview");
            super::widgets::mark(ui, "button:This photo", r.rect);
            if r.clicked()
                && let Some(p) = sample
            {
                want = Some((vec![p.clone()], false));
            }
            if n > 1 {
                let tip = if cur.rejected > 0 { "Every photo not marked as rejected" } else { "Every photo in the filmstrip" };
                let r = ui.add_enabled(!busy, egui::Button::new(format!("{}  All {n}", ph::IMAGES))).on_hover_text(tip);
                super::widgets::mark(ui, "button:All", r.rect);
                if r.clicked() {
                    want = Some((cur.all.clone(), false));
                }
            }
        });
        // Export the keepers and move the rejected photos out of the folder, in one go.
        if cur.rejected > 0 && n > 0 {
            ui.add_space(10.0);
            egui::Frame::new().fill(Color32::from_white_alpha(8)).corner_radius(8).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                let plural = |k: usize| if k == 1 { "photo" } else { "photos" };
                let line = |ui: &mut egui::Ui, icon: &str, count: String, what: &str| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icon).size(15.0).color(theme::ACCENT));
                        ui.label(RichText::new(count).color(theme::TEXT).strong());
                        ui.label(RichText::new(what).color(theme::TEXT_WEAK));
                    });
                };
                line(ui, ph::EXPORT, format!("{n} {}", plural(n)), "exported");
                let r = cur.rejected;
                line(ui, ph::TRAY_ARROW_DOWN, format!("{r} rejected"), "moved into the Rejected folder");
                ui.label(RichText::new("Nothing is deleted. Sidecars move with their photos.").size(11.0).color(theme::TEXT_WEAK));
                ui.add_space(4.0);
                let b = egui::Button::new(RichText::new("Export and move").color(Color32::from_rgb(30, 22, 12))).fill(theme::ACCENT).corner_radius(6);
                let r = ui.add_enabled(!busy, b);
                super::widgets::mark(ui, "button:Export and move", r.rect);
                if r.clicked() {
                    want = Some((cur.all.clone(), true));
                }
            });
        }
        if let Some(j) = &self.job {
            ui.add_space(8.0);
            let d = j.done.load(Ordering::Relaxed);
            ui.horizontal(|ui| {
                ui.add(egui::ProgressBar::new(d as f32 / j.total.max(1) as f32).desired_width(200.0).desired_height(8.0))
                    .on_hover_text(format!("Exporting {d} of {}", j.total));
                if super::widgets::icon_button(ui, ph::X, "Cancel the export").clicked() {
                    j.cancel.store(true, Ordering::Relaxed);
                }
            });
        }
        want
    }

    /// Sends the preview to the worker once the inputs have settled (0.3 s), and takes
    /// in what the worker finished.
    fn request_preview(&mut self, ctx: &egui::Context, key: PreviewKey, src: Option<Arc<Source>>, cur: &Current<'_>) {
        let p = &mut self.preview;
        if p.tx.is_none() {
            let (tx, rx) = spawn_worker(self.gpu.clone(), ctx.clone());
            p.tx = Some(tx);
            p.rx = Some(rx);
        }
        while let Some(m) = p.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match m {
                FromWorker::Done(s) => {
                    if p.view.is_some() && p.shown.as_ref().is_some_and(|o| o.key.render.path != s.key.render.path || (o.w, o.h) != (s.w, s.h)) {
                        p.view = None;
                    }
                    p.error = None;
                    p.shown = Some(*s);
                }
                FromWorker::Photo { path, full, meta } => p.info = Some((path, full, *meta)),
                FromWorker::Failed(k, e) => p.error = Some((k, e)),
            }
        }
        if p.sent.as_ref() == Some(&key) {
            p.pending = None;
        } else {
            let first = p.sent.is_none() || p.sent.as_ref().is_some_and(|s| s.render.path != key.render.path);
            match &p.pending {
                Some((k, _)) if *k == key => {}
                _ => p.pending = Some((key.clone(), Instant::now())),
            }
            if let Some((k, t)) = &p.pending
                && (first || t.elapsed() > Duration::from_millis(300))
            {
                let job = PreviewJob { key: k.clone(), src, film: cur.film.clone(), display: cur.display.clone() };
                if let Some(tx) = &p.tx {
                    let _ = tx.send(ToWorker::Preview(Box::new(job)));
                }
                p.sent = Some(k.clone());
                p.pending = None;
                p.error = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if p.shown.as_ref().map(|s| &s.key) != p.sent.as_ref() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    /// The preview: fit, or zoomed (wheel, double-click for 100 %) and dragged.
    fn canvas(&mut self, ui: &mut egui::Ui, rect: Rect, key: &PreviewKey, photos: &[Photo]) {
        let resp = ui.interact(rect, ui.scope_id().with("export preview"), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6.0, Color32::from_gray(18));
        let p = &mut self.preview;
        let busy = p.shown.as_ref().map(|s| &s.key) != Some(key) && p.error.as_ref().is_none_or(|(k, _)| k != key);
        let state = if busy { "busy".to_string() } else if let Some(s) = &p.shown { format!("{}x{}", s.w, s.h) } else { "error".into() };
        super::widgets::mark_text(ui, "export:preview", rect, &state);
        // Show the last preview of this photo while a new one is made; else its thumbnail.
        let shown = p.shown.as_ref().filter(|s| s.key.render.path == key.render.path);
        let Some(s) = shown else {
            if let Some(t) = photos.iter().find(|q| q.path == key.render.path).and_then(|q| q.thumb.as_ref()) {
                let ts = t.resolution_vec2();
                let k = (rect.width() / ts.x).min(rect.height() / ts.y);
                let r = Rect::from_center_size(rect.center(), ts * k);
                painter.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::from_gray(120));
            }
            if busy {
                spinner(ui, rect);
            } else if let Some((_, e)) = &p.error {
                painter.text(rect.center(), egui::Align2::CENTER_CENTER, format!("{}  {e}", ph::WARNING), egui::FontId::proportional(13.0), Color32::LIGHT_RED);
            }
            return;
        };
        let img = Vec2::new(s.w as f32, s.h as f32);
        let fit = (rect.width() / img.x).min(rect.height() / img.y);
        let max = 8.0 / ui.ctx().pixels_per_point();
        // Zoom with the wheel around the pointer; double-click: fit <-> 100 %.
        let (mut scale, mut center) = p.view.unwrap_or((fit, Pos2::new(img.x / 2.0, img.y / 2.0)));
        if let Some(pos) = resp.hover_pos() {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            let z = ui.input(|i| i.zoom_delta());
            let f = (dy / 300.0).exp() * z;
            if (f - 1.0).abs() > 1e-4 {
                let at = center + (pos - rect.center()) / scale;
                let ns = (scale * f).clamp(fit, max.max(fit));
                center = at - (pos - rect.center()) / ns;
                scale = ns;
                p.view = if (ns - fit).abs() < 1e-4 { None } else { Some((ns, center)) };
            }
            if resp.double_clicked() {
                if p.view.is_some() {
                    p.view = None;
                    scale = fit;
                    center = Pos2::new(img.x / 2.0, img.y / 2.0);
                } else {
                    let at = center + (pos - rect.center()) / scale;
                    scale = (1.0 / ui.ctx().pixels_per_point()).max(fit);
                    center = at - (pos - rect.center()) / scale;
                    p.view = Some((scale, center));
                }
            }
        }
        if resp.dragged() && p.view.is_some() {
            center -= resp.drag_delta() / scale;
        }
        // Keep the photo over the canvas where it is larger than it.
        let half = rect.size() / (2.0 * scale);
        let clamp = |c: f32, h: f32, n: f32| if h * 2.0 >= n { n / 2.0 } else { c.clamp(h, n - h) };
        center = Pos2::new(clamp(center.x, half.x, img.x), clamp(center.y, half.y, img.y));
        if let Some(v) = &mut p.view {
            *v = (scale, center);
            ui.ctx().set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        }
        let origin = rect.center() - center.to_vec2() * scale;
        for (r, t) in &s.tiles {
            let sr = Rect::from_min_max(origin + r.min.to_vec2() * scale, origin + r.max.to_vec2() * scale);
            if sr.intersects(rect) {
                painter.image(t.id(), sr, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
        }
        let pct = (scale * ui.ctx().pixels_per_point() * 100.0).round();
        let label = format!("{pct:.0} %");
        let g = painter.layout_no_wrap(label, egui::FontId::proportional(11.5), theme::TEXT);
        let at = rect.right_bottom() - g.size() - Vec2::splat(10.0);
        painter.rect_filled(Rect::from_min_size(at, g.size()).expand2(Vec2::new(6.0, 3.0)), 4.0, Color32::from_black_alpha(150));
        painter.galley(at, g, theme::TEXT);
        if busy {
            spinner(ui, rect);
        }
    }

    /// Starts a background export of the given photos (their sidecars are read) to the
    /// given paths.
    pub fn start(&mut self, paths: Vec<PathBuf>, targets: Vec<PathBuf>, replace: bool, opts: &ExportOptions, film: Arc<FilmLut>, ctx: &egui::Context) {
        if paths.is_empty() || self.job.is_some() || paths.len() != targets.len() {
            return;
        }
        let done = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (etx, erx) = mpsc::channel();
        let total = paths.len();
        let gpu = self.gpu.clone();
        let opts = opts.clone();
        let (d2, c2, ctx) = (done.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut renderer = Renderer::new();
            let output = Arc::new(OutputTransform::standard(opts.space));
            for (p, t) in paths.iter().zip(&targets) {
                if c2.load(Ordering::Relaxed) {
                    break;
                }
                match crate::catch(|| export_one(&gpu, &mut renderer, p, t, &opts, &output, film.clone(), replace, &c2)) {
                    Err(e) if e.is::<export::Cancelled>() => break,
                    Err(e) => {
                        let _ = etx.send(format!("{}: {e:#}", p.display()));
                    }
                    Ok(()) => {}
                }
                d2.fetch_add(1, Ordering::Relaxed);
                ctx.request_repaint();
            }
            d2.store(total, Ordering::Relaxed);
            ctx.request_repaint();
        });
        self.job = Some(Job { total, done, cancel, errors: erx });
    }
}

fn spinner(ui: &mut egui::Ui, rect: Rect) {
    let r = Rect::from_center_size(rect.center(), Vec2::splat(28.0));
    ui.put(r, egui::Spinner::new().size(28.0).color(theme::ACCENT));
}

/// The preview thread: renders the photo at export size (kept while only the encoding
/// changes), encodes it as the file would be, decodes it, converts it for the monitor
/// and uploads it in tiles. Only the newest request counts.
fn spawn_worker(gpu: Gpu, ctx: egui::Context) -> (mpsc::Sender<ToWorker>, mpsc::Receiver<FromWorker>) {
    let (tx, rx) = mpsc::channel::<ToWorker>();
    let (otx, orx) = mpsc::channel::<FromWorker>();
    std::thread::Builder::new()
        .name("export preview".into())
        .spawn(move || {
            let mut renderer = Renderer::new();
            // The photo opened from disk (not the one being edited), and the last render.
            let mut opened: Option<(PathBuf, Arc<Source>)> = None;
            let mut rendered: Option<(RenderKey, Arc<Image16>, PhotoMeta)> = None;
            let latest = |first: ToWorker| {
                let mut m = first;
                while let Ok(n) = rx.try_recv() {
                    m = n;
                }
                m
            };
            while let Ok(m) = rx.recv() {
                let job = match latest(m) {
                    ToWorker::Clear => {
                        opened = None;
                        rendered = None;
                        renderer.pool.clear();
                        continue;
                    }
                    ToWorker::Preview(j) => j,
                };
                let key = job.key.clone();
                let r = crate::catch(|| -> anyhow::Result<()> {
                    if rendered.as_ref().map(|r| &r.0) != Some(&key.render) {
                        let rk = &key.render;
                        let src = match &job.src {
                            Some(s) => s.clone(),
                            None => match &opened {
                                Some((p, s)) if p == &rk.path => s.clone(),
                                _ => {
                                    opened = None;
                                    let raw = crate::raw::decode(&rk.path)?;
                                    let s = Arc::new(render::load_source(&gpu, &raw)?);
                                    opened = Some((rk.path.clone(), s.clone()));
                                    s
                                }
                            },
                        };
                        let full = render::output_size(&src, &rk.settings, 1.0);
                        let _ = otx.send(FromWorker::Photo { path: rk.path.clone(), full, meta: Box::new(src.meta.clone()) });
                        ctx.request_repaint();
                        let lens = LensCorrection::for_photo(&src.meta, &rk.settings.optics.lens_override);
                        let film = if rk.settings.film == FilmProfile::None { None } else { job.film.clone() };
                        let out = Arc::new(OutputTransform::standard(rk.space));
                        rendered = None;
                        let img = export::render_image(&gpu, &mut renderer, &src, &rk.settings, out, film, lens.as_ref(), rk.long_edge, None)?;
                        rendered = Some((rk.clone(), Arc::new(img), src.meta.clone()));
                    }
                    let (_, img, meta) = rendered.as_ref().unwrap();
                    let o = key.options();
                    let out = OutputTransform::standard(o.space);
                    let bytes = export::encode(img, &o, &out, meta)?;
                    // What a viewer shows: the decoded JPEG, or the 16-bit file at 8 bits.
                    let mut rgba = match o.format {
                        Format::Jpeg => image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)?.into_rgba8().into_raw(),
                        _ => img.to_rgb8().chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
                    };
                    crate::color::convert_rgba8(&mut rgba, &out, &job.display);
                    let tiles = upload_tiles(&ctx, &rgba, img.w, img.h);
                    let _ = otx.send(FromWorker::Done(Box::new(Shown { key: key.clone(), w: img.w, h: img.h, bytes: bytes.len() as u64, tiles })));
                    Ok(())
                });
                if let Err(e) = r {
                    let _ = otx.send(FromWorker::Failed(key, format!("{e:#}")));
                }
                ctx.request_repaint();
            }
        })
        .expect("export preview thread");
    (tx, orx)
}

/// Uploads an RGBA image as textures of at most `TILE` px, with their rectangles in
/// image pixels. Pixels stay sharp when enlarged; mipmaps keep the fit view smooth.
fn upload_tiles(ctx: &egui::Context, rgba: &[u8], w: u32, h: u32) -> Vec<(Rect, egui::TextureHandle)> {
    let opts = egui::TextureOptions {
        magnification: egui::TextureFilter::Nearest,
        minification: egui::TextureFilter::Linear,
        mipmap_mode: Some(egui::TextureFilter::Linear),
        ..egui::TextureOptions::LINEAR
    };
    let mut out = Vec::new();
    for ty in (0..h).step_by(TILE as usize) {
        for tx in (0..w).step_by(TILE as usize) {
            let (tw, th) = (TILE.min(w - tx), TILE.min(h - ty));
            let mut px = Vec::with_capacity((tw * th * 4) as usize);
            for y in ty..ty + th {
                let s = ((y * w + tx) * 4) as usize;
                px.extend_from_slice(&rgba[s..s + (tw * 4) as usize]);
            }
            let img = egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &px);
            let t = ctx.load_texture(format!("export preview {tx} {ty}"), img, opts);
            out.push((Rect::from_min_size(Pos2::new(tx as f32, ty as f32), Vec2::new(tw as f32, th as f32)), t));
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn export_one(gpu: &Gpu, r: &mut Renderer, path: &Path, target: &Path, o: &ExportOptions, output: &Arc<OutputTransform>, film: Arc<FilmLut>, replace: bool, cancel: &AtomicBool) -> anyhow::Result<()> {
    let s = xmp::read(path)?.unwrap_or_default();
    let raw = crate::raw::decode(path)?;
    let src = render::load_source(gpu, &raw)?;
    drop(raw);
    let lens = LensCorrection::for_photo(&src.meta, &s.optics.lens_override);
    let film = (s.film != FilmProfile::None).then_some(film);
    let img = export::render_image(gpu, r, &src, &s, output.clone(), film, lens.as_ref(), o.long_edge, Some(cancel))?;
    if replace {
        export::save_replace(target, &img, o, output, &src.meta)?;
    } else {
        export::save_new(target, &img, o, output, &src.meta)?;
    }
    Ok(())
}
