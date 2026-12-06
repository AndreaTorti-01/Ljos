//! Export: the top-bar button, the export dialog (a modal window, with an estimate of
//! the file size) and the background export thread.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use egui_phosphor::regular as ph;

use super::{Prefs, theme, widgets::Slider};
use crate::color::{OutputSpace, OutputTransform};
use crate::export::{self, ExportOptions, Format};
use crate::film::FilmLut;
use crate::gpu::Gpu;
use crate::lens::LensCorrection;
use crate::render::{self, Renderer, Source};
use crate::settings::{FilmProfile, Settings};
use crate::xmp;

struct Job {
    total: usize,
    done: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    errors: mpsc::Receiver<String>,
}

#[derive(Clone, PartialEq)]
struct EstKey {
    path: PathBuf,
    settings: Settings,
    opts: ExportOptions,
}

#[derive(Default)]
struct Estimate {
    /// Key of the last estimate requested (shown, or running).
    key: Option<EstKey>,
    /// What the inputs were when they last changed, and when.
    pending: Option<(EstKey, Instant)>,
    rx: Option<mpsc::Receiver<Result<u64, String>>>,
    value: Option<Result<u64, String>>,
}

pub struct ExportUi {
    gpu: Gpu,
    open: bool,
    job: Option<Job>,
    /// What the user asked for this frame.
    request: Option<Request>,
    /// Files that would be written over: the user chooses first.
    conflict: Option<Conflict>,
    est: Estimate,
}

struct Conflict {
    paths: Vec<PathBuf>,
    move_rejected: bool,
    existing: Vec<PathBuf>,
}

/// An export to start: the photos, whether existing files are replaced, and whether
/// the rejected photos are moved into `Rejected/` first.
pub struct Request {
    pub paths: Vec<PathBuf>,
    pub replace: bool,
    pub move_rejected: bool,
}

/// What the dialog needs from the app.
pub struct Current<'a> {
    pub path: Option<PathBuf>,
    pub settings: &'a Settings,
    pub src: Option<Arc<Source>>,
    pub lens: Option<LensCorrection>,
    pub film: Option<Arc<FilmLut>>,
    /// Photos not marked as rejected.
    pub all: Vec<PathBuf>,
    /// How many are marked as rejected.
    pub rejected: usize,
}

/// Width of the dialog's content.
const WIDTH: f32 = 360.0;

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

impl ExportUi {
    pub fn new(gpu: Gpu) -> Self {
        Self { gpu, open: false, job: None, request: None, conflict: None, est: Estimate::default() }
    }

    /// The top-bar button (and the progress of a running export).
    pub fn button(&mut self, ui: &mut egui::Ui) {
        let b = egui::Button::new(RichText::new(format!("{}  Export", ph::EXPORT)).size(13.0).color(egui::Color32::from_rgb(30, 22, 12)))
            .fill(theme::ACCENT)
            .corner_radius(7);
        let r = ui.add(b).on_hover_text("Export (JPEG, TIFF, PNG)");
        super::widgets::mark(ui, "button:Export", r.rect);
        if r.clicked() {
            self.open = !self.open;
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

    /// Forgets a running estimate when the panel is closed.
    pub fn idle(&mut self) {
        if !self.open && self.est.rx.take().is_some() {
            self.est.key = None;
            self.est.value = None;
        }
    }

    /// The export dialog, centered over a darkened window. Nothing else takes clicks
    /// while it is open; the X button or Esc closes it, a click outside does nothing.
    pub fn window(&mut self, ctx: &egui::Context, prefs: &mut Prefs, cur: Current<'_>) {
        if !self.open {
            return;
        }
        let frame = egui::Frame::popup(&ctx.global_style()).fill(theme::PANEL).inner_margin(egui::Margin::same(16)).corner_radius(10);
        let m = egui::Modal::new(egui::Id::unique("export dialog")).backdrop_color(egui::Color32::from_black_alpha(160)).frame(frame).show(ctx, |ui| {
            ui.set_width(WIDTH);
            self.contents(ui, prefs, cur);
            super::widgets::mark(ui, "dialog:export", ui.min_rect());
        });
        if m.is_top_modal && ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !ctx.egui_wants_keyboard_input() {
            self.close();
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui, prefs: &mut Prefs, cur: Current<'_>) {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Export").size(16.0).color(theme::TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if super::widgets::icon_button(ui, ph::X, "Close").clicked() {
                    self.close();
                }
            });
        });
        super::widgets::rule(ui);
        let e = &mut prefs.export;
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
            ui.label(RichText::new("Color space").color(theme::TEXT_WEAK));
            egui::ComboBox::from_id_salt("space").width(150.0).selected_text(e.space.name()).show_ui(ui, |ui| {
                for s in OutputSpace::ALL {
                    changed |= ui.selectable_value(&mut e.space, s, s.name()).changed();
                }
            });
            ui.end_row();
            ui.label(RichText::new("Long edge").color(theme::TEXT_WEAK));
            ui.horizontal(|ui| {
                let mut full = e.long_edge == 0;
                let r = ui.checkbox(&mut full, "Full size");
                super::widgets::mark(ui, "check:Full size", r.rect);
                if r.changed() {
                    e.long_edge = if full { 0 } else { 2048 };
                    changed = true;
                }
                if !full {
                    let r = ui.add(egui::DragValue::new(&mut e.long_edge).range(64..=20000).suffix(" px"));
                    super::widgets::mark_text(ui, "value:Long edge", r.rect, &e.long_edge.to_string());
                    changed |= r.changed();
                }
            });
            ui.end_row();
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
        });
        if e.format == Format::Jpeg {
            ui.add_space(4.0);
            let mut q = e.quality as f32;
            if Slider::new("Quality", &mut q, 50.0..=100.0, 92.0).show(ui).resp.changed() {
                e.quality = q.round() as u8;
                changed = true;
            }
            changed |= ui
                .checkbox(&mut e.full_chroma, "Full color resolution (4:4:4)")
                .on_hover_text("Off: 4:2:0 chroma subsampling, smaller files. Progressive with optimized Huffman tables either way.")
                .changed();
        }
        if changed {
            self.conflict = None;
        }
        super::widgets::rule(ui);
        self.estimate_row(ui, e, &cur);
        ui.add_space(10.0);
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
                self.request = Some(Request { paths: c.paths, replace, move_rejected: c.move_rejected });
            }
            return;
        }
        let mut want: Option<(Vec<PathBuf>, bool)> = None;
        let n = cur.all.len();
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy && cur.path.is_some(), egui::Button::new(format!("{}  This photo", ph::IMAGE))).clicked()
                && let Some(p) = &cur.path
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
            egui::Frame::new().fill(egui::Color32::from_white_alpha(8)).corner_radius(8).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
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
                let b = egui::Button::new(RichText::new("Export and move").color(egui::Color32::from_rgb(30, 22, 12))).fill(theme::ACCENT).corner_radius(6);
                let r = ui.add_enabled(!busy, b);
                super::widgets::mark(ui, "button:Export and move", r.rect);
                if r.clicked() {
                    want = Some((cur.all.clone(), true));
                }
            });
        }
        if let Some((paths, move_rejected)) = want {
            let existing: Vec<PathBuf> = paths.iter().map(|p| export::natural_path(p, e)).filter(|p| p.exists()).collect();
            if existing.is_empty() {
                self.request = Some(Request { paths, replace: false, move_rejected });
            } else {
                self.conflict = Some(Conflict { paths, move_rejected, existing });
            }
        }
        if let Some(j) = &self.job {
            ui.add_space(8.0);
            let d = j.done.load(Ordering::Relaxed);
            ui.horizontal(|ui| {
                ui.add(egui::ProgressBar::new(d as f32 / j.total.max(1) as f32).desired_width(ui.available_width() - 34.0).desired_height(8.0))
                    .on_hover_text(format!("Exporting {d} of {}", j.total));
                if super::widgets::icon_button(ui, ph::X, "Cancel the export").clicked() {
                    j.cancel.store(true, Ordering::Relaxed);
                }
            });
        }
    }

    /// Estimated file size of the current photo with these options (computed in the
    /// background once the options stop changing).
    fn estimate_row(&mut self, ui: &mut egui::Ui, o: &ExportOptions, cur: &Current<'_>) {
        let (Some(path), Some(src)) = (&cur.path, &cur.src) else { return };
        let (w, h, _) = export::export_size(src, cur.settings, o.long_edge);
        let key = EstKey { path: path.clone(), settings: cur.settings.clone(), opts: o.clone() };
        if let Some(rx) = &self.est.rx
            && let Ok(v) = rx.try_recv()
        {
            self.est.value = Some(v);
            self.est.rx = None;
        }
        if self.est.key.as_ref() != Some(&key) {
            match &self.est.pending {
                Some((k, _)) if *k == key => {}
                _ => self.est.pending = Some((key.clone(), Instant::now())),
            }
        }
        let fresh = self.est.key.as_ref() == Some(&key);
        if let Some((k, t)) = &self.est.pending
            && self.est.rx.is_none()
            && t.elapsed() > Duration::from_millis(400)
        {
            let k = k.clone();
            self.est.pending = None;
            self.est.key = Some(k.clone());
            let (tx, rx) = mpsc::channel();
            self.est.rx = Some(rx);
            let gpu = self.gpu.clone();
            let src = src.clone();
            let lens = cur.lens.clone();
            let film = if k.settings.film == FilmProfile::None { None } else { cur.film.clone() };
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let r = crate::catch(|| {
                    let mut renderer = Renderer::new();
                    let out = Arc::new(OutputTransform::standard(k.opts.space));
                    export::estimate_size(&gpu, &mut renderer, &src, &k.settings, &k.opts, out, film, lens.as_ref())
                })
                .map_err(|e| format!("{e:#}"));
                let _ = tx.send(r);
                ctx.request_repaint();
            });
        }
        let waiting = !fresh || self.est.rx.is_some();
        if waiting {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{w} × {h}")).color(theme::TEXT_WEAK));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                match &self.est.value {
                    Some(Ok(b)) => {
                        let t = RichText::new(format!("≈ {}", human(*b))).size(14.0);
                        let t = if waiting { t.color(theme::TEXT_WEAK) } else { t.color(theme::ACCENT) };
                        ui.label(t).on_hover_text("Estimated file size of this photo (a few patches are rendered and encoded)");
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(ph::WARNING).color(egui::Color32::LIGHT_RED)).on_hover_text(e);
                    }
                    None => {}
                }
                if waiting {
                    ui.add(egui::Spinner::new().size(12.0));
                }
            });
        });
    }

    /// Starts a background export of the given photos (their sidecars are read).
    pub fn start(&mut self, paths: Vec<PathBuf>, replace: bool, opts: &ExportOptions, film: Arc<FilmLut>, ctx: &egui::Context) {
        if paths.is_empty() || self.job.is_some() {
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
            for p in paths {
                if c2.load(Ordering::Relaxed) {
                    break;
                }
                if let Err(e) = crate::catch(|| export_one(&gpu, &mut renderer, &p, &opts, &output, film.clone(), replace)) {
                    let _ = etx.send(format!("{}: {e:#}", p.display()));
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

fn export_one(gpu: &Gpu, r: &mut Renderer, path: &Path, o: &ExportOptions, output: &Arc<OutputTransform>, film: Arc<FilmLut>, replace: bool) -> anyhow::Result<()> {
    let s = xmp::read(path)?.unwrap_or_default();
    let raw = crate::raw::decode(path)?;
    let src = render::load_source(gpu, &raw)?;
    drop(raw);
    let lens = LensCorrection::for_photo(&src.meta, &s.optics.lens_override);
    let film = (s.film != FilmProfile::None).then_some(film);
    let img = export::render_image(gpu, r, &src, &s, output.clone(), film, lens.as_ref(), o.long_edge)?;
    if replace {
        export::save_replace(path, &img, o, output, &src.meta)?;
    } else {
        export::save_new(path, &img, o, output, &src.meta)?;
    }
    Ok(())
}
