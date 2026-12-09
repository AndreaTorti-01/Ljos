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

use super::{Prefs, strip, theme};
use crate::color::{OutputSpace, OutputTransform};
use crate::export::{self, ExportOptions, Format, Image16, Preset, TiffCompression};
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
    existing: Vec<PathBuf>,
}

/// An export to start: the photos and their output paths, and whether existing files
/// are replaced.
pub struct Request {
    pub paths: Vec<PathBuf>,
    pub targets: Vec<PathBuf>,
    pub replace: bool,
    /// The previewed photo's file, already encoded: written as it is when the photo's
    /// sidecar and the options are still those it was made with.
    ready: Option<Ready>,
}

struct Ready {
    path: PathBuf,
    settings: Settings,
    enc: ExportOptions,
    bytes: Arc<Vec<u8>>,
}

/// What the window needs from the app.
pub struct Current<'a> {
    pub path: Option<PathBuf>,
    pub settings: &'a Settings,
    pub src: Option<Arc<Source>>,
    pub film: Option<Arc<FilmLut>>,
    /// Every photo of the library.
    pub photos: &'a [Photo],
    /// The ones the filmstrip shows (indices into `photos`).
    pub shown: Vec<usize>,
    /// The selected photos, when more than one is.
    pub selected: Vec<PathBuf>,
    /// Photos marked done: what a batch export takes.
    pub done: Vec<PathBuf>,
    /// How many are to do and rejected (left out of the batch).
    pub todo: usize,
    pub rejected: usize,
    /// The monitor's transform: the preview is converted to it.
    pub display: Arc<OutputTransform>,
}

/// Width of the controls column (at least; it grows to its widest row).
const CONTROLS_W: f32 = 330.0;
/// Width of the edge fields and of the name field.
const EDGE_W: f32 = 52.0;
const NAME_W: f32 = 150.0;
/// Every row label of the options, for the width of their column.
const LABELS: [&str; 8] = ["Format", "Color space", "Quality", "Color", "Loading", "Compression", "Size", "Folder"];

/// A number field in pixels: typed, applied on Enter or when it loses focus. Returns
/// the typed value then.
fn px_field(ui: &mut egui::Ui, name: &str, value: u32, tip: &str) -> Option<u32> {
    let id = egui::Id::unique(("export px", name));
    let mut text = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| value.to_string());
    let r = ui.add(egui::TextEdit::singleline(&mut text).id(id).desired_width(EDGE_W).align(egui::Align2::RIGHT_CENTER)).on_hover_text(tip);
    super::widgets::mark_text(ui, &format!("value:{name}"), r.rect, &value.to_string());
    if r.has_focus() {
        text.retain(|c| c.is_ascii_digit());
        ui.data_mut(|d| d.insert_temp(id, text));
        return None;
    }
    ui.data_mut(|d| d.remove::<String>(id));
    if r.lost_focus() { text.parse::<u32>().ok().filter(|&v| v != value) } else { None }
}

/// What a preset is for, under the presets and in their tooltips (none for Custom).
fn about(p: Preset) -> &'static str {
    match p {
        Preset::Digital => "For storing and sharing on phones, computers and the web.",
        Preset::Print => "For printing at home or at a print shop.",
        Preset::Editing => "For more editing in another program, such as Photoshop. Large files, not for sharing.",
        Preset::Custom => "",
    }
}

fn format_name(f: Format) -> &'static str {
    match f {
        Format::Jpeg => "JPEG",
        Format::Tiff16 => "TIFF 16",
        Format::Png16 => "PNG 16",
    }
}

fn format_tip(f: Format) -> &'static str {
    match f {
        Format::Jpeg => "8-bit and lossy: small files that open everywhere.",
        Format::Tiff16 => "16-bit and lossless: every tone kept, large files.",
        Format::Png16 => "16-bit and lossless, always compressed.",
    }
}

fn space_name(sp: OutputSpace) -> &'static str {
    match sp {
        OutputSpace::Srgb => "sRGB",
        OutputSpace::DisplayP3 => "Display P3",
        OutputSpace::AdobeRgb => "Adobe RGB",
        OutputSpace::ProPhoto => "ProPhoto",
    }
}

fn space_tip(sp: OutputSpace, offered: bool) -> &'static str {
    if !offered {
        return "16-bit formats only: 8-bit JPEG bands in ProPhoto's wide gamut.";
    }
    match sp {
        OutputSpace::Srgb => "What screens and the web assume: right everywhere.",
        OutputSpace::DisplayP3 => "The gamut of recent iPhones, iPads and Macs: deeper reds and greens than sRGB, where the viewer reads the profile.",
        OutputSpace::AdobeRgb => "Adobe RGB (1998): greens and cyans that sRGB clips and good printers reach.",
        OutputSpace::ProPhoto => "ProPhoto RGB: every color a camera records. For more editing, not for viewing.",
    }
}

/// A short account of an export's encoding, for tooltips.
fn summary(o: &ExportOptions) -> String {
    let space = space_name(o.space);
    match o.format {
        Format::Jpeg => format!(
            "JPEG at quality {}, {} color, {}, {space}",
            o.quality,
            if o.full_chroma { "full" } else { "optimized" },
            if o.progressive { "progressive" } else { "baseline" }
        ),
        Format::Tiff16 => format!("TIFF 16 {}, {space}", if o.tiff_compression == TiffCompression::Deflate { "with ZIP" } else { "uncompressed" }),
        Format::Png16 => format!("PNG 16, {space}"),
    }
}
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
    /// The options that make the file (folder and name left out).
    enc: ExportOptions,
}

/// The options that change the file's bytes.
fn encoding(o: &ExportOptions) -> ExportOptions {
    ExportOptions { folder: PathBuf::new(), name: String::new(), preset: Preset::Custom, ..o.clone() }
}

impl PreviewKey {
    fn new(path: PathBuf, settings: Settings, o: &ExportOptions) -> Self {
        Self { render: RenderKey { path, settings, space: o.space, long_edge: o.long_edge }, enc: encoding(o) }
    }
}

/// How the preview is wanted: fitting a canvas (in physical pixels), at a scale below
/// 100 % (physical pixels per file pixel), or at the file's own pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
enum ViewReq {
    Fit(u32, u32),
    Scale(f32),
    Full,
}

impl ViewReq {
    /// Size of the downscaled layer of a `w` × `h` file; `None`: the file's pixels.
    fn size(self, w: u32, h: u32) -> Option<(u32, u32)> {
        let s = match self {
            ViewReq::Fit(cw, ch) => (cw as f32 / w as f32).min(ch as f32 / h as f32),
            ViewReq::Scale(s) => s,
            ViewReq::Full => return None,
        };
        if s >= 0.9999 {
            return None;
        }
        Some((((w as f32 * s).round() as u32).max(1), ((h as f32 * s).round() as u32).max(1)))
    }
}

struct PreviewJob {
    key: PreviewKey,
    /// The photo's source when the app has it (the photo being edited).
    src: Option<Arc<Source>>,
    film: Option<Arc<FilmLut>>,
    display: Arc<OutputTransform>,
    view: ViewReq,
}

enum ToWorker {
    Preview(Box<PreviewJob>),
    /// Another layer of the finished preview (the zoom changed).
    View(Box<PreviewKey>, ViewReq),
    /// The window closed: drop what is held.
    Clear,
}

type Tiles = Vec<(Rect, egui::TextureHandle)>;

/// What is drawn of a preview: the file downscaled to a size (as the editor downscales
/// its view: Lanczos-3 in linear light, drawn pixel for pixel), or its own pixels.
enum Layer {
    Scaled(u32, u32, Tiles),
    Full(Tiles),
}

/// A finished preview.
struct Shown {
    key: PreviewKey,
    w: u32,
    h: u32,
    /// The file this photo exports to.
    file: Arc<Vec<u8>>,
    scaled: Option<(u32, u32, Tiles)>,
    full: Option<Tiles>,
}

impl Shown {
    fn set(&mut self, l: Layer) {
        match l {
            Layer::Scaled(w, h, t) => self.scaled = Some((w, h, t)),
            Layer::Full(t) => self.full = Some(t),
        }
    }

    fn has(&self, v: ViewReq) -> bool {
        match v.size(self.w, self.h) {
            Some(sz) => self.scaled.as_ref().is_some_and(|(w, h, _)| (*w, *h) == sz),
            None => self.full.is_some(),
        }
    }
}

enum FromWorker {
    Done(Box<Shown>),
    Layer(Box<PreviewKey>, Layer),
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
    /// The layer the view wants, since when (it is asked for once the zoom settles), and
    /// the last one asked for.
    want: Option<(ViewReq, Instant)>,
    view_sent: Option<(PreviewKey, ViewReq)>,
    /// When the window opened: work starts after its opening animation.
    opened: Instant,
}

impl Preview {
    fn new() -> Self {
        Self { tx: None, rx: None, sent: None, pending: None, shown: None, error: None, info: None, view: None, want: None, view_sent: None, opened: Instant::now() }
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
            .corner_radius(6);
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
                self.preview.opened = Instant::now();
            }
            self.conflict = None;
        }
        if let Some(j) = &self.job {
            let d = j.done.load(Ordering::Relaxed);
            if super::widgets::icon_button(ui, ph::X, "Cancel the export").clicked() {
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

    /// The narrowest app window that fits the export window: its controls beside a
    /// usable preview, within the window's share of the app and its margins.
    pub fn min_width(&self) -> f32 {
        (self.controls_w + 14.0 + 240.0 + 28.0) / 0.95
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
            p.want = None;
            p.view_sent = None;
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
                ui.spacing_mut().item_spacing.x = 2.0;
                if super::widgets::icon_button(ui, ph::X, "Close").clicked() {
                    self.close();
                }
                super::widgets::bar_gap(ui);
                if cur.shown.len() > 1 {
                    let (icon, tip) = if strip_left { (ph::ROWS, "Filmstrip at the bottom") } else { (ph::COLUMNS, "Filmstrip on the left") };
                    if super::widgets::icon_button(ui, icon, tip).clicked() {
                        prefs.export_strip_left = Some(!strip_left);
                        self.scroll_strip = true;
                        prefs.save();
                    }
                }
                // Back to the recommended options of this preset and format.
                let e = &mut prefs.export;
                let rec = e.preset.recommended(e);
                let tip = format!("Recommended settings: {}, full size, in the photo folder, under the raw's name", summary(&rec));
                if ui.add_enabled_ui(*e != rec, |ui| super::widgets::icon_button(ui, ph::ARROW_COUNTER_CLOCKWISE, &tip)).inner.clicked() {
                    *e = rec;
                    self.conflict = None;
                }
                super::widgets::bar_gap(ui);
                let ppp = ui.ctx().pixels_per_point();
                let one = self.preview.view.is_some_and(|(s, _)| (s * ppp - 1.0).abs() < 1e-3);
                let segs = [
                    super::widgets::Segment::new("Fit", "The whole photo", self.preview.view.is_none()),
                    super::widgets::Segment::new("100%", "Actual pixels: one pixel of the file on one pixel of the screen", one),
                ];
                match super::widgets::segmented(ui, &segs, None) {
                    Some(0) => zoom_to = Some(None),
                    Some(_) => zoom_to = Some(Some(1.0 / ppp)),
                    None => {}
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
        if cur.shown.len() > 1 {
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
                    let sel: Vec<bool> = (0..cur.photos.len()).map(|i| Some(i) == selected).collect();
                    strip::strip(ui, "export strip", cur.photos, &cur.shown, selected, &sel, strip_left, scroll)
                })
                .inner;
            if let Some((i, _)) = out.clicked {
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
        let mut want: Option<Vec<PathBuf>> = None;
        let used = ui
            .scope_builder(egui::UiBuilder::new().max_rect(controls).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                super::widgets::scroll_area(egui::ScrollArea::vertical()).id_salt("export controls").auto_shrink([false, false]).show(ui, |ui| {
                    changed |= self.options(ui, e, &cur, sample_path.as_deref(), &sample_settings, sample_src.as_deref());
                    super::widgets::rule(ui);
                    self.size_row(ui);
                    ui.add_space(10.0);
                    want = self.actions(ui, e, &cur, sample_path.as_ref());
                    ui.min_rect().width() + super::widgets::bar_room(ui)
                })
                .inner
            })
            .inner;
        // As wide as the widest row any preset shows (Custom's color spaces), so the
        // preview doesn't change size with the preset.
        let font = egui::TextStyle::Body.resolve(ui.style());
        let lw = LABELS.iter().map(|l| super::widgets::text_w(ui, l, font.clone())).fold(0.0, f32::max).ceil();
        let spaces: Vec<super::widgets::Segment> = OutputSpace::ALL.iter().map(|&sp| super::widgets::Segment::new(space_name(sp), "", false)).collect();
        let widest = lw + 6.0 + ui.spacing().item_spacing.x + super::widgets::segmented_w(ui, &spaces) + super::widgets::bar_room(ui);
        let need = used.max(CONTROLS_W).max(widest).ceil();
        if (need - self.controls_w).abs() > 0.5 {
            self.controls_w = need;
            ui.ctx().request_discard("export controls width");
        }
        if changed {
            self.conflict = None;
        }
        if let Some(paths) = want {
            let targets = export::plan_paths(&paths, e);
            let existing: Vec<PathBuf> = targets.iter().filter(|p| p.exists()).cloned().collect();
            if existing.is_empty() {
                self.request = Some(Request { paths, targets, replace: false, ready: self.ready() });
            } else {
                self.conflict = Some(Conflict { paths, targets, existing });
            }
        }

        // The preview of the sampled photo.
        if let Some(path) = sample_path {
            let key = PreviewKey::new(path, sample_settings, e);
            let ppp = ui.ctx().pixels_per_point();
            let want = match self.preview.view {
                None => ViewReq::Fit((canvas.width() * ppp).round() as u32, (canvas.height() * ppp).round() as u32),
                Some((s, _)) if s * ppp < 0.9999 => ViewReq::Scale(s * ppp),
                Some(_) => ViewReq::Full,
            };
            self.request_preview(ui.ctx(), key.clone(), sample_src, &cur, want);
            self.canvas(ui, canvas, &key, cur.photos);
        }
    }

    /// Preset, format, color space, size, JPEG options, folder and name. Returns
    /// whether an option changed.
    fn options(&mut self, ui: &mut egui::Ui, e: &mut ExportOptions, cur: &Current<'_>, sample: Option<&Path>, s: &Settings, src: Option<&Source>) -> bool {
        use super::widgets::{Segment, icon_button, mark, mark_text, segmented};
        let mut changed = false;
        let before = e.clone();
        e.preset.apply(e);
        changed |= *e != before;
        let full = self.full_size(sample, s, src);
        let meta = self.sample_meta(sample, src);

        // Presets: what the export is for. Custom has every option.
        let segs: Vec<Segment> = Preset::ALL.iter().map(|&p| Segment::new(p.name(), about(p), e.preset == p)).collect();
        if let Some(i) = segmented(ui, &segs, Some(ui.available_width())) {
            Preset::ALL[i].choose(e);
            changed = true;
        }
        if !about(e.preset).is_empty() {
            ui.add_space(6.0);
            let r = ui.add(egui::Label::new(RichText::new(about(e.preset)).size(11.5).color(theme::TEXT_WEAK)).wrap());
            mark_text(ui, "export:about", r.rect, about(e.preset));
        }
        ui.add_space(10.0);

        // Rows: a label column as wide as the longest label any preset shows, so
        // nothing moves when the preset changes.
        let font = egui::TextStyle::Body.resolve(ui.style());
        let lw = LABELS.iter().map(|l| super::widgets::text_w(ui, l, font.clone())).fold(0.0, f32::max).ceil();
        let row_h = ui.spacing().interact_size.y + 4.0;
        let row = |ui: &mut egui::Ui, label: &str, add: &mut dyn FnMut(&mut egui::Ui)| {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(Vec2::new(lw, row_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_size(Vec2::new(lw, row_h));
                    ui.label(RichText::new(label).color(theme::TEXT_WEAK));
                });
                ui.add_space(6.0);
                add(ui);
            });
            ui.add_space(3.0);
        };
        let p = e.preset;
        if p.formats().len() > 1 {
            row(ui, "Format", &mut |ui| {
                let segs: Vec<Segment> = p.formats().iter().map(|&f| Segment::new(format_name(f), format_tip(f), e.format == f)).collect();
                if let Some(i) = segmented(ui, &segs, None) {
                    e.format = p.formats()[i];
                    p.apply(e);
                    changed = true;
                }
            });
        }
        let spaces = p.spaces(e.format);
        if spaces.len() > 1 {
            // Custom shows every space; one the format can't hold is greyed out.
            let all: &[OutputSpace] = if p == Preset::Custom { &OutputSpace::ALL } else { spaces };
            row(ui, "Color space", &mut |ui| {
                let segs: Vec<Segment> = all.iter().map(|&sp| Segment::new(space_name(sp), space_tip(sp, spaces.contains(&sp)), e.space == sp).enabled(spaces.contains(&sp))).collect();
                if let Some(i) = segmented(ui, &segs, None) {
                    e.space = all[i];
                    changed = true;
                }
            });
        }
        if p == Preset::Custom && e.format == Format::Jpeg {
            row(ui, "Quality", &mut |ui| {
                let mut q = e.quality as f32;
                let id = egui::Id::unique("export quality");
                // Four mouse counts per quality step: a slow, precise drag.
                let (t, moved) = super::widgets::track(ui, id, &mut q, 1.0, 100.0, 0.25, 1.0, false, super::widgets::TRACK_W, 5.0, ui.visuals().selection.bg_fill);
                let mut reset = false;
                if t.double_clicked() {
                    q = 90.0;
                    reset = true;
                }
                mark(ui, "slider:Quality", t.rect);
                t.on_hover_text("Double-click for 90");
                let mut v = q.round() as u32;
                let n = ui.add_sized([super::widgets::VALUE_W, ui.spacing().interact_size.y], egui::DragValue::new(&mut v).range(1..=100).speed(0.0));
                mark_text(ui, "value:Quality", n.rect, &v.to_string());
                if n.changed() {
                    q = v as f32;
                }
                let q = q.round().clamp(1.0, 100.0) as u8;
                if (moved || reset || n.changed()) && q != e.quality {
                    e.quality = q;
                    changed = true;
                }
            });
            row(ui, "Color", &mut |ui| {
                let segs = [
                    Segment::new("Optimized", "Color at half the resolution of brightness (4:2:0), as cameras and phones save: smaller files. Fine edges of saturated colors can bleed a little.", !e.full_chroma),
                    Segment::new("Full", "Color at full resolution (4:4:4): sharp edges between saturated colors, files about 20 % larger.", e.full_chroma),
                ];
                if let Some(i) = segmented(ui, &segs, None) {
                    e.full_chroma = i == 1;
                    changed = true;
                }
            });
            row(ui, "Loading", &mut |ui| {
                let segs = [
                    Segment::new("Baseline", "Loads top to bottom. Opens everywhere, including photo frames, TVs and older devices.", !e.progressive),
                    Segment::new("Progressive", "Loads blurry first, then sharpens: nicer on slow web pages, files a few percent smaller. Some older devices don't open it.", e.progressive),
                ];
                if let Some(i) = segmented(ui, &segs, None) {
                    e.progressive = i == 1;
                    changed = true;
                }
            });
        }
        if p == Preset::Custom && e.format == Format::Tiff16 {
            row(ui, "Compression", &mut |ui| {
                let segs = [
                    Segment::new("ZIP", "Lossless (Deflate with prediction): smaller files, the same pixels. Opens in Photoshop, Lightroom, Affinity, GIMP and macOS.", e.tiff_compression == TiffCompression::Deflate),
                    Segment::new("None", "Uncompressed: larger files, for the rare program or print lab that can't read compressed TIFF.", e.tiff_compression == TiffCompression::None),
                ];
                if let Some(i) = segmented(ui, &segs, None) {
                    e.tiff_compression = if i == 0 { TiffCompression::Deflate } else { TiffCompression::None };
                    changed = true;
                }
            });
        }
        // Size (Custom only; the presets export at full size): long and short edge,
        // linked by the photo's aspect, never above the full size.
        if p == Preset::Custom {
            super::widgets::rule(ui);
            const TIP: &str = "Long and short edge. Changing one changes the other: the photo keeps its shape. Neither goes above the full size.";
            let unit = |ui: &mut egui::Ui| ui.label(RichText::new("px").color(theme::TEXT_WEAK));
            if let Some((fw, fh)) = full {
                let (fl, fs) = (fw.max(fh), fw.min(fh).max(1));
                let long = if e.long_edge == 0 { fl } else { e.long_edge.min(fl) };
                let short = ((long as f64 * fs as f64 / fl as f64).round() as u32).max(1);
                let set_long = |v: u32, e: &mut ExportOptions| {
                    let v = v.clamp(16, fl);
                    e.long_edge = if v >= fl { 0 } else { v };
                };
                row(ui, "Size", &mut |ui| {
                    if let Some(v) = px_field(ui, "Long edge", long, TIP) {
                        set_long(v, e);
                        changed = true;
                    }
                    unit(ui);
                    ui.label(RichText::new("×").color(theme::TEXT_WEAK));
                    if let Some(v) = px_field(ui, "Short edge", short, TIP) {
                        set_long((v.max(1) as f64 * fl as f64 / fs as f64).round() as u32, e);
                        changed = true;
                    }
                    unit(ui);
                });
            } else {
                // Unknown until the photo is read: keep the row, so nothing below jumps.
                row(ui, "Size", &mut |ui| {
                    ui.add_sized([EDGE_W, ui.spacing().interact_size.y], egui::Label::new(RichText::new("…").color(theme::TEXT_WEAK)));
                });
            }
        }
        super::widgets::rule(ui);

        // Where and under which name.
        row(ui, "Folder", &mut |ui| {
            let txt = if e.folder.as_os_str().is_empty() {
                "Photo folder".to_string()
            } else {
                e.folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| e.folder.display().to_string())
            };
            let tip = if e.folder.as_os_str().is_empty() {
                format!("The folder you opened the photos from, also for those in \"{}\" or \"{}\".\nClick to choose another folder", crate::library::DONE_DIR, crate::library::REJECTED_DIR)
            } else {
                format!("{}\nClick to choose another folder", e.folder.display())
            };
            let r = ui.add(egui::Button::new(format!("{}  {txt}", ph::FOLDER))).on_hover_text(tip);
            mark(ui, "button:Folder", r.rect);
            if r.clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                e.folder = d;
                changed = true;
            }
            if !e.folder.as_os_str().is_empty() && icon_button(ui, ph::X, "Back to the photo folder").clicked() {
                e.folder = Default::default();
                changed = true;
            }
        });
        row(ui, "Name", &mut |ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut e.name).desired_width(NAME_W).clip_text(false).hint_text(export::NAME_DEFAULT));
            mark_text(ui, "edit:Name", r.rect, &e.name);
            changed |= r.changed();
            let tokens = export::NAME_TOKENS.iter().map(|(t, w)| format!("{t}  {w}")).collect::<Vec<_>>().join("\n");
            let add = icon_button(ui, ph::PLUS, &format!("Add to the name:\n{tokens}"));
            egui::Popup::menu(&add).show(|ui| {
                for (t, what) in export::NAME_TOKENS {
                    let r = ui.button(format!("{t}   {what}"));
                    mark(ui, &format!("item:{t}"), r.rect);
                    if r.clicked() {
                        if !e.name.is_empty() && !e.name.ends_with(['_', '-', ' ']) {
                            e.name.push('_');
                        }
                        e.name.push_str(t);
                        changed = true;
                    }
                }
            });
        });
        // An example: the previewed photo as the first of the batch.
        if let Some(path) = sample {
            let n = cur.done.len().max(1);
            let stem = export::file_name(&e.name, path, meta.as_ref().and_then(|m| m.date_time.as_deref()), 1, n);
            let name = format!("{stem}.{}", e.format.extension());
            ui.horizontal(|ui| {
                ui.add_space(lw + 6.0 + ui.spacing().item_spacing.x);
                let r = ui.label(RichText::new(&name).color(theme::TEXT_WEAK).size(11.5));
                mark_text(ui, "name:example", r.rect, &name);
            });
        }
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
        let same = p.shown.as_ref().is_some_and(|s| p.sent.as_ref().is_none_or(|k| k.render.path == s.key.render.path && k.enc.format == s.key.enc.format));
        ui.horizontal(|ui| {
            if let Some(s) = p.shown.as_ref().filter(|_| same) {
                ui.label(RichText::new(format!("{} × {} px", s.w, s.h)).color(theme::TEXT_WEAK));
                ui.add_space(10.0);
                let t = RichText::new(human(s.file.len() as u64)).size(14.0);
                let t = if fresh { t.color(theme::ACCENT) } else { t.color(theme::TEXT_WEAK) };
                let r = ui.label(t).on_hover_text("Size of this photo's file");
                super::widgets::mark_text(ui, "export:size", r.rect, &if fresh { s.file.len().to_string() } else { "busy".into() });
            }
            if let Some((_, err)) = &p.error {
                ui.label(RichText::new(ph::WARNING).color(Color32::LIGHT_RED)).on_hover_text(err);
            } else if !fresh {
                ui.add(egui::Spinner::new().size(12.0));
            }
        });
    }

    /// Export buttons, the replace prompt and the progress. Returns the photos to export.
    fn actions(&mut self, ui: &mut egui::Ui, e: &ExportOptions, cur: &Current<'_>, sample: Option<&PathBuf>) -> Option<Vec<PathBuf>> {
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
                self.request = Some(Request { paths: c.paths, targets: c.targets, replace, ready: self.ready() });
            }
            return None;
        }
        let _ = e;
        let mut want = None;
        let n = cur.done.len();
        let k = cur.selected.len();
        ui.horizontal_wrapped(|ui| {
            let r = ui.add_enabled(!busy && sample.is_some(), egui::Button::new(format!("{}  This photo", ph::IMAGE))).on_hover_text("The photo in the preview");
            super::widgets::mark(ui, "button:This photo", r.rect);
            if r.clicked()
                && let Some(p) = sample
            {
                want = Some(vec![p.clone()]);
            }
            if k > 1 {
                let r = ui.add_enabled(!busy, egui::Button::new(format!("{}  {k} selected", ph::SELECTION_ALL))).on_hover_text("The photos selected in the filmstrip");
                super::widgets::mark(ui, "button:Selected", r.rect);
                if r.clicked() {
                    want = Some(cur.selected.clone());
                }
            }
            let b = egui::Button::new(RichText::new(format!("{}  {n} marked done", ph::CHECK)).color(Color32::from_rgb(30, 22, 12))).fill(theme::ACCENT).corner_radius(6);
            let r = ui.add_enabled(!busy && n > 0, b).on_hover_text("Every photo marked done: the ones in the done filter");
            super::widgets::mark(ui, "button:Done", r.rect);
            if r.clicked() {
                want = Some(cur.done.clone());
            }
        });
        // What the batch leaves out.
        ui.add_space(4.0);
        let mut note = "Only photos marked done are exported together.".to_string();
        let plural = |k: usize| if k == 1 { "photo" } else { "photos" };
        match (cur.todo, cur.rejected) {
            (0, 0) => {}
            (t, 0) => note.push_str(&format!(" {t} {} still to do.", plural(t))),
            (0, r) => note.push_str(&format!(" {r} rejected.")),
            (t, r) => note.push_str(&format!(" {t} {} still to do, {r} rejected.", plural(t))),
        }
        let r = ui.add(egui::Label::new(RichText::new(&note).size(11.0).color(theme::TEXT_WEAK)).wrap());
        super::widgets::mark_text(ui, "export:note", r.rect, &note);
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

    /// The finished preview's file, when it is the current one.
    fn ready(&self) -> Option<Ready> {
        let p = &self.preview;
        let s = p.shown.as_ref().filter(|s| Some(&s.key) == p.sent.as_ref() && p.pending.is_none())?;
        Some(Ready { path: s.key.render.path.clone(), settings: s.key.render.settings.clone(), enc: s.key.enc.clone(), bytes: s.file.clone() })
    }

    /// Sends the preview to the worker once the inputs have settled (0.3 s), and the
    /// layer the view needs once the zoom has settled (0.15 s); takes in what the
    /// worker finished. Nothing starts during the window's opening animation.
    fn request_preview(&mut self, ctx: &egui::Context, key: PreviewKey, src: Option<Arc<Source>>, cur: &Current<'_>, want: ViewReq) {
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
                FromWorker::Layer(k, l) => {
                    if let Some(s) = p.shown.as_mut().filter(|s| s.key == *k) {
                        s.set(l);
                    }
                }
                FromWorker::Photo { path, full, meta } => p.info = Some((path, full, *meta)),
                FromWorker::Failed(k, e) => p.error = Some((k, e)),
            }
        }
        let settle = ctx.global_style().animation_time + 0.05;
        let opening = p.opened.elapsed().as_secs_f32() < settle;
        if opening {
            ctx.request_repaint_after(Duration::from_secs_f32(settle));
        }
        if p.want.as_ref().is_none_or(|(w, _)| *w != want) {
            p.want = Some((want, Instant::now()));
        }
        if p.sent.as_ref() == Some(&key) {
            p.pending = None;
        } else if !opening {
            let first = p.sent.is_none() || p.sent.as_ref().is_some_and(|s| s.render.path != key.render.path);
            match &p.pending {
                Some((k, _)) if *k == key => {}
                _ => p.pending = Some((key.clone(), Instant::now())),
            }
            if let Some((k, t)) = &p.pending
                && (first || t.elapsed() > Duration::from_millis(300))
            {
                let job = PreviewJob { key: k.clone(), src, film: cur.film.clone(), display: cur.display.clone(), view: want };
                if let Some(tx) = &p.tx {
                    let _ = tx.send(ToWorker::Preview(Box::new(job)));
                }
                p.view_sent = Some((k.clone(), want));
                p.sent = Some(k.clone());
                p.pending = None;
                p.error = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        // The layer for the current zoom, once the zoom stops changing.
        if let Some(s) = p.shown.as_ref().filter(|s| s.key == key && !s.has(want))
            && p.view_sent.as_ref() != Some(&(key.clone(), want))
        {
            let since = p.want.as_ref().map_or(Duration::ZERO, |(_, t)| t.elapsed());
            if since >= Duration::from_millis(150) {
                if let Some(tx) = &p.tx {
                    let _ = tx.send(ToWorker::View(Box::new(s.key.clone()), want));
                }
                p.view_sent = Some((key.clone(), want));
            } else {
                ctx.request_repaint_after(Duration::from_millis(150) - since);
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
            // The hand only over the preview, and only where there is something to pan.
            let pannable = img.x * scale > rect.width() + 0.5 || img.y * scale > rect.height() + 0.5;
            if pannable && (resp.hovered() || resp.dragged()) {
                ui.ctx().set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            }
        }
        // Whole physical pixels, so that a layer drawn pixel for pixel stays sharp.
        let ppp = ui.ctx().pixels_per_point();
        let origin = rect.center() - center.to_vec2() * scale;
        let origin = Pos2::new((origin.x * ppp).round() / ppp, (origin.y * ppp).round() / ppp);
        let sphys = scale * ppp;
        // The downscaled layer made for this zoom, pixel for pixel (what the editor shows
        // at this size); else the file's pixels; else a downscaled layer stretched while
        // the right one is made.
        let empty: Tiles = Vec::new();
        // While a new version is made, the old one is dimmed a little (faded in and out),
        // so it doesn't pass for the current one.
        let dim = ui.ctx().animate_bool_with_time(ui.scope_id().with("export preview dim"), busy, 0.15);
        let tint = Color32::from_gray((255.0 - 85.0 * dim).round() as u8);
        let fits = |(lw, lh): (u32, u32)| (lw as f32 - img.x * sphys).abs() < 1.0 && (lh as f32 - img.y * sphys).abs() < 1.0;
        let (tiles, k): (&Tiles, f32) = match (&s.scaled, &s.full) {
            (Some((lw, lh, t)), _) if fits((*lw, *lh)) => (t, 1.0 / ppp),
            (_, Some(t)) => (t, scale),
            (Some((lw, _, t)), None) => (t, img.x * scale / *lw as f32),
            (None, None) => (&empty, scale),
        };
        for (r, t) in tiles {
            let sr = Rect::from_min_max(origin + r.min.to_vec2() * k, origin + r.max.to_vec2() * k);
            if sr.intersects(rect) {
                painter.image(t.id(), sr, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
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

    /// Starts a background export of the request's photos (their sidecars are read) to
    /// its paths.
    pub fn start(&mut self, r: Request, opts: &ExportOptions, film: Arc<FilmLut>, ctx: &egui::Context) {
        let Request { paths, targets, replace, ready } = r;
        if paths.is_empty() || self.job.is_some() || paths.len() != targets.len() {
            return;
        }
        let done = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (etx, erx) = mpsc::channel();
        let total = paths.len();
        let gpu = self.gpu.clone();
        let opts = opts.clone();
        // The previewed file is only good for these options.
        let ready = ready.filter(|r| r.enc == encoding(&opts));
        let (d2, c2, ctx) = (done.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || crate::in_background(move || {
            let mut renderer = Renderer::new();
            let output = Arc::new(OutputTransform::standard(opts.space));
            for (p, t) in paths.iter().zip(&targets) {
                if c2.load(Ordering::Relaxed) {
                    break;
                }
                let r = ready.as_ref().filter(|r| &r.path == p);
                match crate::catch(|| export_one(&gpu, &mut renderer, p, t, &opts, &output, film.clone(), replace, &c2, r)) {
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
        }));
        self.job = Some(Job { total, done, cancel, errors: erx });
    }
}

fn spinner(ui: &mut egui::Ui, rect: Rect) {
    let r = Rect::from_center_size(rect.center(), Vec2::splat(28.0));
    ui.put(r, egui::Spinner::new().size(28.0).color(theme::ACCENT));
}

/// What the worker keeps of the finished preview: the file's pixels (decoded JPEG, or
/// the 16-bit image of a TIFF or PNG) and the transforms to show them.
struct FilePixels {
    key: PreviewKey,
    w: u32,
    h: u32,
    px: FilePx,
    out: OutputTransform,
    display: Arc<OutputTransform>,
}

enum FilePx {
    Rgb8(Vec<u8>),
    Rgb16(Arc<Image16>),
}

impl FilePixels {
    /// The layer for a view, uploaded.
    fn layer(&self, ctx: &egui::Context, v: ViewReq) -> Layer {
        match v.size(self.w, self.h) {
            Some((lw, lh)) => {
                let rgba = match &self.px {
                    FilePx::Rgb8(px) => downscale(px, 255, self.w, self.h, lw, lh, &self.out, &self.display),
                    FilePx::Rgb16(img) => downscale(&img.px, 65535, self.w, self.h, lw, lh, &self.out, &self.display),
                };
                Layer::Scaled(lw, lh, upload_tiles(ctx, &rgba, lw, lh, false))
            }
            None => {
                let rgb = match &self.px {
                    FilePx::Rgb8(px) => std::borrow::Cow::Borrowed(px),
                    FilePx::Rgb16(img) => std::borrow::Cow::Owned(img.to_rgb8()),
                };
                let mut rgba: Vec<u8> = rgb.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
                crate::color::convert_rgba8(&mut rgba, &self.out, &self.display);
                Layer::Full(upload_tiles(ctx, &rgba, self.w, self.h, true))
            }
        }
    }
}

/// Downscales an encoded file (RGB, values up to `max`, in `from`'s encoding) to
/// `ow` × `oh` for the monitor, as the editor's view is downscaled: through linear
/// light in the monitor's primaries, with a separable Lanczos-3 (the same kernel, taps
/// and normalization as `ds_h`/`ds_v` in pipeline.wgsl), then encoded for the monitor
/// with the same ±1 LSB triangular dither. Returns RGBA.
#[allow(clippy::too_many_arguments)]
fn downscale<T: Copy + Into<u32> + Sync>(px: &[T], max: u32, w: u32, h: u32, ow: u32, oh: u32, from: &OutputTransform, to: &OutputTransform) -> Vec<u8> {
    use rayon::prelude::*;
    let decode = crate::color::decode_table(from, max as usize + 1);
    let m = crate::color::mul(&to.matrix, &crate::color::inverse(&from.matrix)).map(|r| r.map(|v| v as f32));
    let lanczos3 = |x: f32| -> f32 {
        let ax = x.abs();
        if ax < 1e-5 {
            return 1.0;
        }
        if ax >= 3.0 {
            return 0.0;
        }
        let pi = std::f32::consts::PI;
        3.0 * (pi * x).sin() * (pi * x / 3.0).sin() / (pi * pi * x * x)
    };
    // Taps of each output sample: first source index and normalized weights.
    let taps = |n: u32, on: u32| -> Vec<(usize, Vec<f32>)> {
        let s = n as f32 / on as f32;
        (0..on)
            .map(|i| {
                let c = (i as f32 + 0.5) * s;
                let x0 = ((c - 3.0 * s).floor() as i64).max(0) as usize;
                let x1 = ((c + 3.0 * s).ceil() as i64).min(n as i64 - 1) as usize;
                let mut wts: Vec<f32> = (x0..=x1).map(|x| lanczos3((x as f32 + 0.5 - c) / s)).collect();
                let sum: f32 = wts.iter().sum();
                wts.iter_mut().for_each(|v| *v /= sum.max(1e-6));
                (x0, wts)
            })
            .collect()
    };
    let (tx, ty) = (taps(w, ow), taps(h, oh));
    // Horizontal pass: each source row, in linear light, to the output width.
    let ow_ = ow as usize;
    let mut hrows = vec![0f32; h as usize * ow_ * 3];
    hrows.par_chunks_mut(ow_ * 3).enumerate().for_each(|(y, out)| {
        let src = &px[y * w as usize * 3..(y + 1) * w as usize * 3];
        let lin: Vec<f32> = src
            .chunks_exact(3)
            .flat_map(|p| {
                let l = [decode[p[0].into() as usize], decode[p[1].into() as usize], decode[p[2].into() as usize]];
                (0..3).map(move |c| (m[c][0] * l[0] + m[c][1] * l[1] + m[c][2] * l[2]).clamp(0.0, 1.0))
            })
            .collect();
        for (o, (x0, wts)) in out.chunks_exact_mut(3).zip(&tx) {
            let mut acc = [0f32; 3];
            for (k, wt) in wts.iter().enumerate() {
                let q = &lin[(x0 + k) * 3..(x0 + k) * 3 + 3];
                for c in 0..3 {
                    acc[c] += wt * q[c];
                }
            }
            o.copy_from_slice(&acc);
        }
    });
    // Vertical pass, then the monitor's encoding.
    let hash = |x: u32, y: u32, s: u32| {
        let mut v = x.wrapping_mul(0x8da6_b343) ^ y.wrapping_mul(0xd816_3841) ^ s.wrapping_mul(0xcb1a_b31f);
        v ^= v >> 16;
        v = v.wrapping_mul(0x7feb_352d);
        v ^= v >> 15;
        v = v.wrapping_mul(0x846c_a68b);
        v ^= v >> 16;
        (v >> 8) as f32 / (1u32 << 24) as f32
    };
    let mut out = vec![0u8; ow_ * oh as usize * 4];
    out.par_chunks_mut(ow_ * 4).enumerate().for_each(|(y, row)| {
        let (y0, wts) = &ty[y];
        for (x, o) in row.chunks_exact_mut(4).enumerate() {
            let mut acc = [0f32; 3];
            for (k, wt) in wts.iter().enumerate() {
                let q = &hrows[((y0 + k) * ow_ + x) * 3..((y0 + k) * ow_ + x) * 3 + 3];
                for c in 0..3 {
                    acc[c] += wt * q[c];
                }
            }
            let d = (hash(x as u32, y as u32, 77) + hash(x as u32, y as u32, 91) - 1.0) / 255.0;
            for c in 0..3 {
                o[c] = ((to.encode(acc[c]) + d) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            o[3] = 255;
        }
    });
    out
}

/// The preview thread: renders the photo at export size (kept while only the encoding
/// changes), encodes it as the file would be, decodes it, and uploads the layer the
/// view needs (downscaled for the monitor, or the file's pixels). Only the newest
/// request counts.
fn spawn_worker(gpu: Gpu, ctx: egui::Context) -> (mpsc::Sender<ToWorker>, mpsc::Receiver<FromWorker>) {
    let (tx, rx) = mpsc::channel::<ToWorker>();
    let (otx, orx) = mpsc::channel::<FromWorker>();
    std::thread::Builder::new()
        .name("export preview".into())
        .spawn(move || crate::in_background(move || {
            let mut renderer = Renderer::new();
            // The photo opened from disk (not the one being edited), the last render and
            // the last file.
            let mut opened: Option<(PathBuf, Arc<Source>)> = None;
            let mut rendered: Option<(RenderKey, Arc<Image16>, PhotoMeta)> = None;
            let mut file: Option<FilePixels> = None;
            while let Ok(first) = rx.recv() {
                // The newest preview, and the newest view asked for after it.
                let mut job: Option<Box<PreviewJob>> = None;
                let mut view: Option<(Box<PreviewKey>, ViewReq)> = None;
                let mut clear = false;
                for m in std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok())) {
                    match m {
                        ToWorker::Clear => {
                            clear = true;
                            job = None;
                            view = None;
                        }
                        ToWorker::Preview(j) => {
                            job = Some(j);
                            view = None;
                        }
                        ToWorker::View(k, v) => match &mut job {
                            Some(j) if j.key == *k => j.view = v,
                            _ => view = Some((k, v)),
                        },
                    }
                }
                if clear && job.is_none() && view.is_none() {
                    opened = None;
                    rendered = None;
                    file = None;
                    renderer.pool.clear();
                    continue;
                }
                if let Some(job) = job {
                    let key = job.key.clone();
                    // The old file's pixels go before the new ones are made.
                    drop(file.take());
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
                        let o = key.enc.clone();
                        let out = OutputTransform::standard(o.space);
                        let bytes = export::encode(img, &o, &out, meta)?;
                        // What a viewer shows: the decoded JPEG, or the 16-bit file.
                        let px = match o.format {
                            Format::Jpeg => FilePx::Rgb8(image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)?.into_rgb8().into_raw()),
                            _ => FilePx::Rgb16(img.clone()),
                        };
                        let f = FilePixels { key: key.clone(), w: img.w, h: img.h, px, out, display: job.display.clone() };
                        let mut shown = Shown { key: key.clone(), w: img.w, h: img.h, file: Arc::new(bytes), scaled: None, full: None };
                        shown.set(f.layer(&ctx, job.view));
                        file = Some(f);
                        let _ = otx.send(FromWorker::Done(Box::new(shown)));
                        Ok(())
                    });
                    if let Err(e) = r {
                        let _ = otx.send(FromWorker::Failed(key, format!("{e:#}")));
                    }
                    ctx.request_repaint();
                }
                if let Some((k, v)) = view
                    && let Some(f) = file.as_ref().filter(|f| f.key == *k)
                {
                    if let Ok(l) = crate::catch(|| Ok(f.layer(&ctx, v))) {
                        let _ = otx.send(FromWorker::Layer(k, l));
                    }
                    ctx.request_repaint();
                }
            }
        }))
        .expect("export preview thread");
    (tx, orx)
}

/// Uploads an RGBA image as textures of at most `TILE` px, with their rectangles in
/// image pixels. The file's own pixels (`mipmaps`) stay sharp when enlarged, with
/// mipmaps for the moments they are shown smaller; a downscaled layer is drawn pixel
/// for pixel, or stretched smoothly while the next one is made.
fn upload_tiles(ctx: &egui::Context, rgba: &[u8], w: u32, h: u32, mipmaps: bool) -> Tiles {
    let opts = if mipmaps {
        egui::TextureOptions {
            magnification: egui::TextureFilter::Nearest,
            minification: egui::TextureFilter::Linear,
            mipmap_mode: Some(egui::TextureFilter::Linear),
            ..egui::TextureOptions::LINEAR
        }
    } else {
        egui::TextureOptions::LINEAR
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
            let t = ctx.load_texture(format!("export preview {tx} {ty} {mipmaps}"), img, opts);
            out.push((Rect::from_min_size(Pos2::new(tx as f32, ty as f32), Vec2::new(tw as f32, th as f32)), t));
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn export_one(
    gpu: &Gpu,
    r: &mut Renderer,
    path: &Path,
    target: &Path,
    o: &ExportOptions,
    output: &Arc<OutputTransform>,
    film: Arc<FilmLut>,
    replace: bool,
    cancel: &AtomicBool,
    ready: Option<&Ready>,
) -> anyhow::Result<()> {
    let s = xmp::read(path)?.unwrap_or_default();
    // The previewed file, when the photo hasn't changed since.
    let data = match ready.filter(|r| r.settings == s) {
        Some(r) => r.bytes.clone(),
        None => {
            let raw = crate::raw::decode(path)?;
            let src = render::load_source(gpu, &raw)?;
            drop(raw);
            let lens = LensCorrection::for_photo(&src.meta, &s.optics.lens_override);
            let film = (s.film != FilmProfile::None).then_some(film);
            let img = export::render_image(gpu, r, &src, &s, output.clone(), film, lens.as_ref(), o.long_edge, Some(cancel))?;
            Arc::new(export::encode(&img, o, output, &src.meta)?)
        }
    };
    if replace {
        export::write_replace(target, &data)?;
    } else {
        export::write_new(target, &data)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_keeps_flat_colors_and_averages_in_linear_light() {
        let srgb = OutputTransform::standard(OutputSpace::Srgb);
        // A flat color comes through (within the ±1 dither).
        let (w, h) = (300u32, 200u32);
        let px: Vec<u8> = (0..w * h).flat_map(|_| [200u8, 120, 30]).collect();
        let out = downscale(&px, 255, w, h, 97, 65, &srgb, &srgb);
        assert_eq!(out.len(), 97 * 65 * 4);
        for p in out.chunks_exact(4) {
            for (c, v) in [200i32, 120, 30].iter().enumerate() {
                assert!((p[c] as i32 - v).abs() <= 1, "{p:?}");
            }
        }
        // A fine black and white checkerboard averages to half the light: sRGB 188, not 128.
        let px: Vec<u16> = (0..w * h).flat_map(|i| {
            let v = if ((i % w) + (i / w)) % 2 == 0 { 65535u16 } else { 0 };
            [v, v, v]
        }).collect();
        let out = downscale(&px, 65535, w, h, 50, 33, &srgb, &srgb);
        let mid = out.chunks_exact(4).nth(16 * 50 + 25).unwrap();
        assert!((mid[0] as i32 - 188).abs() <= 2, "{mid:?}");
    }

    #[test]
    fn view_sizes() {
        assert_eq!(ViewReq::Fit(1000, 1000).size(4000, 2000), Some((1000, 500)));
        assert_eq!(ViewReq::Fit(5000, 5000).size(4000, 2000), None);
        assert_eq!(ViewReq::Scale(0.5).size(4001, 3), Some((2001, 2)));
        assert_eq!(ViewReq::Full.size(10, 10), None);
    }
}
