//! The Ljós desktop application (egui on the same wgpu device as the pipeline).

mod batch;
mod crop_tool;
mod export_ui;
mod panels;
mod start;
mod strip;
mod theme;
mod view;
mod widgets;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Key, Modifiers, Pos2, Rect, Stroke, Vec2};
use eframe::egui_wgpu;
use egui_phosphor::regular as ph;

use crate::color::{OutputSpace, OutputTransform};
use crate::export::{self, ExportOptions};
use crate::film::FilmLut;
use crate::gpu::Gpu;
use crate::lens::LensCorrection;
use crate::library::{self, Mark, Photo, Scope, ThumbWorkers};
use crate::render::{self, Renderer, Source};
use crate::settings::{FilmProfile, Geometry, Preset, Settings};
use crate::xmp;

const CACHE_SOURCES: usize = 3;
const HISTORY_LEN: usize = 200;

/// Persistent app preferences.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub export: ExportOptions,
    /// Filmstrip on the left side instead of at the bottom.
    pub filmstrip_left: bool,
    /// Interface zoom (1 = normal).
    pub ui_zoom: f32,
    /// Filmstrip height at the bottom and width on the left (points; resizable).
    pub filmstrip_h: f32,
    pub filmstrip_w: f32,
    /// Filmstrip side in the export window; `None`: as in the main window.
    pub export_strip_left: Option<bool>,
    /// Scroll bars of the panels and filmstrips: always shown, or never.
    pub scroll_bars: bool,
    /// What was opened (folders and files opened together), newest first.
    pub recent: Vec<Vec<PathBuf>>,
}

/// Filmstrip size limits: small enough to recognize a photo, large enough to compare a
/// few, never more than a third of a 1080 px tall window.
const FILMSTRIP_H: (f32, f32) = (96.0, 280.0);
const FILMSTRIP_W: (f32, f32) = (100.0, 360.0);

impl Default for Prefs {
    fn default() -> Self {
        Self { export: ExportOptions::default(), filmstrip_left: true, ui_zoom: 1.0, filmstrip_h: 124.0, filmstrip_w: 150.0, export_strip_left: None, scroll_bars: true, recent: Vec::new() }
    }
}

fn config_path() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }?;
    Some(base.join("ljos").join("prefs.json"))
}

impl Prefs {
    fn load() -> Self {
        config_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    fn save(&self) {
        if let Some(p) = config_path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            if let Ok(s) = serde_json::to_string_pretty(self) {
                let _ = export::write_atomic(&p, s.as_bytes());
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    None,
    Crop,
    Straighten,
    /// Perspective guides, drawn on the uncorrected photo.
    Perspective,
    WbPicker,
    HslPicker,
}

impl Tool {
    /// The crop and straighten tools show the whole, uncropped photo.
    pub fn geometric(self) -> bool {
        matches!(self, Tool::Crop | Tool::Straighten)
    }
    /// Tools that show the whole photo, without the crop.
    pub fn whole(self) -> bool {
        self.geometric() || self == Tool::Perspective
    }
}

/// Width of the controls panel before its rows are first measured.
pub const PANEL_W: f32 = 340.0;

struct Loaded {
    path: PathBuf,
    result: Result<Source, String>,
}

/// Undo/redo stacks of one photo.
#[derive(Default)]
struct History {
    undo: Vec<Settings>,
    redo: Vec<Settings>,
}

/// The settings that define the look (what presets set): everything except the crop,
/// rotation, masks and a manual lens choice.
fn look(s: &Settings) -> Settings {
    let mut l = s.clone();
    l.geometry = Geometry::default();
    l.masks.clear();
    l.optics.lens_override.clear();
    l.preset = Preset::Custom;
    // Opening the lock changes nothing in the picture.
    l.film_unlocked = false;
    l
}

/// The look without the controls that stay free with a film profile (white balance,
/// exposure, detail, lens, vignette, grain): what the film look's lock protects.
fn film_look(s: &Settings) -> Settings {
    let mut l = look(s);
    let d = Settings::default();
    let b = &mut l.basic;
    (b.wb_mode, b.temperature, b.tint, b.exposure) = (d.basic.wb_mode, d.basic.temperature, d.basic.tint, d.basic.exposure);
    l.detail = d.detail.clone();
    l.optics = d.optics.clone();
    let (e, de) = (&mut l.effects, &d.effects);
    (e.vignette_amount, e.vignette_midpoint, e.vignette_roundness, e.vignette_feather, e.vignette_highlights) =
        (de.vignette_amount, de.vignette_midpoint, de.vignette_roundness, de.vignette_feather, de.vignette_highlights);
    (e.grain_amount, e.grain_size, e.grain_roughness, e.grain_color) = (de.grain_amount, de.grain_size, de.grain_roughness, de.grain_color);
    l
}

/// What the preview is converted for.
enum Monitor {
    /// A detected profile: its description (or where it came from) and its source.
    Profile { label: String, source: String },
    /// No profile found: sRGB is assumed.
    None,
    /// A profile was found but can't be used (the reason).
    Unusable(String),
}

pub struct LjosApp {
    ctx: egui::Context,
    gpu: Gpu,
    renderer: Renderer,
    photos: Vec<Photo>,
    thumbs: ThumbWorkers,
    /// The filmstrip's on-screen photos still waiting for thumbnails (last frame).
    thumbs_on_screen: Vec<PathBuf>,
    current: Option<usize>,
    /// Other selected photos (Ctrl/Shift+click); the current one is always selected.
    selection: HashSet<PathBuf>,
    /// Only photos in this state are shown; `None`: all.
    filter: Option<Mark>,
    /// The folders and files the library holds, rescanned every few seconds so that
    /// files moved by hand show up where they are.
    scope: Scope,
    scanner: library::Scanner,
    /// Generation of the last scan request sent, and the first one whose result is
    /// still valid (a photo moved by Ljós makes older results stale).
    scan_sent: u64,
    scan_valid_from: u64,
    /// Generation of the last scan result received.
    scan_done: u64,
    last_scan: Instant,
    /// A library being opened: its scope and scan generation, until the scan arrives.
    opening: Option<(u64, Scope)>,
    /// Paths of photos that moved, to their new path (for loads and thumbnails in flight).
    moved: HashMap<PathBuf, PathBuf>,
    /// A preset or paste running on many photos.
    batch: Option<batch::Job>,
    /// A batch waiting for the user's confirmation.
    confirm: Option<(batch::Op, Vec<PathBuf>, usize)>,
    /// Clipping shown on the photo (shadows, highlights), from the histogram's corners.
    pub clip_show: [bool; 2],
    /// The pointer is kept inside the window during a drag.
    cursor_grabbed: bool,
    /// Scroll the filmstrip to the current photo (once, after the selection changes).
    scroll_to_current: bool,
    cache: Vec<(PathBuf, Arc<Source>)>,
    loading: HashSet<PathBuf>,
    load_tx: mpsc::Sender<PathBuf>,
    load_rx: mpsc::Receiver<Loaded>,
    /// Demosaicing again with another speckle removal: requests, results, and the
    /// photo in progress.
    dev_tx: mpsc::Sender<(PathBuf, Arc<Source>, f32)>,
    dev_rx: mpsc::Receiver<Loaded>,
    developing: Option<PathBuf>,
    load_errors: HashMap<PathBuf, String>,

    pub settings: Settings,
    saved: Settings,
    last_edit: Instant,
    /// Last committed state of the undo history.
    hist_base: Settings,
    history: HashMap<PathBuf, History>,
    clipboard: Option<Settings>,
    lens: Option<LensCorrection>,
    lens_key: (PathBuf, String),

    pub prefs: Prefs,
    display: Arc<OutputTransform>,
    display_id: u64,
    film: Option<Arc<FilmLut>>,

    view: view::View,
    pub tool: Tool,
    /// The crop and straighten tool (its view and drag state).
    crop: crop_tool::CropTool,
    /// The perspective tool's example lines (not yet guides), and the photo they were
    /// set up for (`None`: set them up again).
    pub guide_hints: Vec<[f32; 4]>,
    pub guide_hints_for: Option<PathBuf>,
    /// Width of the centered tool group of the top bar (measured the frame before).
    tools_w: f32,
    /// Width of the controls panel: its widest row (see `widgets::fit_end`).
    panel_w: f32,
    /// Widths of the top bar's left and right groups (measured the frame before).
    left_w: f32,
    right_w: f32,
    /// The top bar is on two rows this frame (decided once, for its height and layout).
    top_two: bool,
    /// The window's minimum size last sent, in points.
    min_size: Vec2,
    /// The current sidecar could not be read: do not overwrite it.
    sidecar_locked: bool,
    pub selected_mask: Option<usize>,
    pub selected_hsl: Option<usize>,
    /// HSL point whose range is shown on the photo.
    pub hsl_show: Option<usize>,
    pub show_mask_overlay: bool,
    /// Overlay of the hovered control while Alt is held (mode, index).
    pub alt_view: Option<(u32, u32)>,
    /// A preset was applied this frame (the look changed but is not "Custom").
    pub preset_applied: bool,
    /// Counts jumps of `settings` that are not edits (photo switch, undo, redo, paste).
    jumps: u64,
    status: String,
    status_time: Instant,
    export: export_ui::ExportUi,
    recent_check: start::RecentCheck,
    /// The monitor profile in use, for the top bar's indicator.
    monitor: Monitor,
    grain: egui::TextureHandle,
}

impl LjosApp {
    pub fn new(cc: &eframe::CreationContext<'_>, inputs: Vec<PathBuf>) -> anyhow::Result<Self> {
        let rs = cc.wgpu_render_state.as_ref().ok_or_else(|| anyhow::anyhow!("wgpu renderer required"))?;
        let gpu = Gpu::from_device(rs.device.clone(), rs.queue.clone())?;
        let ctx = cc.egui_ctx.clone();
        theme::setup(&ctx);
        let thumbs = ThumbWorkers::new(3, ctx.clone());

        // Decode + upload thread (raw decode on CPU, demosaic on the GPU).
        let (load_tx, jobs) = mpsc::channel::<PathBuf>();
        let (done_tx, load_rx) = mpsc::channel();
        {
            let gpu = gpu.clone();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("loader".into())
                .spawn(move || {
                    for path in jobs {
                        let result = crate::catch(|| crate::raw::decode(&path).and_then(|r| render::load_source(&gpu, &r)))
                            .map_err(|e| format!("{e:#}"));
                        if done_tx.send(Loaded { path, result }).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })?;
        }

        // Demosaics a loaded photo again when its speckle removal changes.
        let (dev_tx, dev_jobs) = mpsc::channel::<(PathBuf, Arc<Source>, f32)>();
        let (dev_done, dev_rx) = mpsc::channel();
        {
            let gpu = gpu.clone();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("developer".into())
                .spawn(move || {
                    for (path, src, speckles) in dev_jobs {
                        let result = crate::catch(|| Ok(src.with_speckles(&gpu, speckles))).map_err(|e| format!("{e:#}"));
                        drop(src);
                        if dev_done.send(Loaded { path, result }).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })?;
        }

        let prefs = Prefs::load();
        ctx.set_zoom_factor(prefs.ui_zoom.clamp(0.75, 2.0));
        widgets::set_scroll_bars(prefs.scroll_bars);
        let mut status = String::new();
        let (display, display_name, monitor) = match crate::display_icc::detect() {
            Some(d) => {
                let desc = crate::color::icc_description(&d.icc);
                match OutputTransform::from_icc_bytes(d.icc, &d.source) {
                    Ok(t) => {
                        let label = desc.unwrap_or_else(|| d.source.clone());
                        (t, Some(d.source.clone()), Monitor::Profile { label, source: d.source })
                    }
                    Err(e) => {
                        let why = format!("The monitor profile ({}) can't be used: {e:#}. The preview assumes sRGB.", d.source);
                        status = why.clone();
                        (OutputTransform::standard(OutputSpace::Srgb), None, Monitor::Unusable(why))
                    }
                }
            }
            None => (OutputTransform::standard(OutputSpace::Srgb), None, Monitor::None),
        };
        match &display_name {
            Some(n) => log::info!("monitor profile: {n}"),
            None => log::info!("no monitor profile found: the preview assumes sRGB"),
        }
        let mut renderer = Renderer::new();
        renderer.tile = renderer.tile.min(1024);
        let mut app = Self {
            gpu: gpu.clone(),
            renderer,
            photos: Vec::new(),
            thumbs,
            thumbs_on_screen: Vec::new(),
            current: None,
            selection: HashSet::new(),
            filter: None,
            scope: Scope::default(),
            scanner: library::Scanner::new(ctx.clone()),
            scan_sent: 0,
            scan_valid_from: 0,
            scan_done: 0,
            last_scan: Instant::now(),
            opening: None,
            moved: HashMap::new(),
            batch: None,
            confirm: None,
            clip_show: [false; 2],
            cursor_grabbed: false,
            scroll_to_current: false,
            cache: Vec::new(),
            loading: HashSet::new(),
            load_tx,
            load_rx,
            dev_tx,
            dev_rx,
            developing: None,
            load_errors: Default::default(),
            settings: Settings::default(),
            saved: Settings::default(),
            last_edit: Instant::now(),
            hist_base: Settings::default(),
            history: HashMap::new(),
            clipboard: None,
            lens: None,
            lens_key: (PathBuf::new(), String::from("\u{0}")),
            display: Arc::new(display),
            display_id: 1,
            prefs,
            film: None,
            view: view::View::default(),
            tool: Tool::None,
            guide_hints: Vec::new(),
            guide_hints_for: None,
            tools_w: 0.0,
            panel_w: PANEL_W,
            top_two: false,
            min_size: Vec2::ZERO,
            left_w: 0.0,
            right_w: 0.0,
            crop: crop_tool::CropTool::new(),
            sidecar_locked: false,
            selected_mask: None,
            selected_hsl: None,
            hsl_show: None,
            show_mask_overlay: false,
            alt_view: None,
            preset_applied: false,
            jumps: 0,
            status,
            status_time: Instant::now(),
            export: export_ui::ExportUi::new(gpu),
            recent_check: start::RecentCheck::default(),
            monitor,
            grain: theme::grain_texture(&ctx),
            ctx,
        };
        app.open(&inputs);
        Ok(app)
    }

    pub fn set_status(&mut self, s: impl Into<String>) {
        self.status = s.into();
        self.status_time = Instant::now();
    }

    /// Opens files and folders (replacing the library). The folders are read in the
    /// background; the library changes when the scan arrives.
    pub fn open(&mut self, inputs: &[PathBuf]) {
        // Absolute paths: exports go next to the raw, whatever the working directory.
        let inputs: Vec<PathBuf> = inputs.iter().map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone())).collect();
        let scope = Scope::of(&inputs);
        if scope.is_empty() {
            if !inputs.is_empty() {
                self.set_status("No raw photos there");
            }
            return;
        }
        let g = self.request_scan(scope.clone());
        self.opening = Some((g, scope));
    }

    /// Whether a library is being opened (the window shows a spinner meanwhile).
    pub fn opening(&self) -> bool {
        self.opening.is_some()
    }

    fn request_scan(&mut self, scope: Scope) -> u64 {
        self.scan_sent += 1;
        self.scanner.request(self.scan_sent, scope);
        self.scan_sent
    }

    /// Takes in folder scans, and asks for a new one every two seconds.
    fn receive_scans(&mut self) {
        while let Ok((g, paths)) = self.scanner.rx.try_recv() {
            self.scan_done = g;
            self.last_scan = Instant::now();
            if let Some((og, _)) = &self.opening {
                if g == *og {
                    let (_, scope) = self.opening.take().unwrap();
                    if paths.is_empty() {
                        self.set_status("No raw photos there");
                    } else {
                        self.add_recent(&scope);
                        self.replace_library(scope, paths);
                    }
                }
                continue;
            }
            if g >= self.scan_valid_from {
                self.apply_scan(paths);
            }
        }
        let pending = self.scan_done < self.scan_sent;
        let due = self.last_scan.elapsed() > Duration::from_secs(2);
        if !pending && due && self.opening.is_none() && !self.scope.is_empty() {
            self.request_scan(self.scope.clone());
        } else if !self.scope.is_empty() {
            self.ctx.request_repaint_after(Duration::from_secs(2));
        }
    }

    fn replace_library(&mut self, scope: Scope, paths: Vec<PathBuf>) {
        self.save_now();
        self.commit_history(true);
        self.scope = scope;
        self.photos = paths.into_iter().map(Photo::new).collect();
        self.thumbs.clear();
        self.thumbs.request(self.photos.iter().map(|p| p.path.clone()));
        self.cache.clear();
        self.view.clear();
        self.moved.clear();
        self.load_errors.clear();
        self.selection.clear();
        self.filter = None;
        self.current = None;
        self.select(0);
    }

    /// Brings the library in line with a scan: photos moved by hand keep their edits
    /// and thumbnails, new ones are added, missing ones leave.
    fn apply_scan(&mut self, paths: Vec<PathBuf>) {
        if paths.len() == self.photos.len() && paths.iter().zip(&self.photos).all(|(a, b)| *a == b.path) {
            return;
        }
        let cur = self.current_path();
        let cur_idx = self.current.unwrap_or(0);
        let mut old: HashMap<PathBuf, Photo> = self.photos.drain(..).map(|p| (p.path.clone(), p)).collect();
        let by_id: HashMap<_, PathBuf> = old.keys().map(|p| (library::identity(p), p.clone())).collect();
        let now: HashSet<&PathBuf> = paths.iter().collect();
        let (mut renames, mut added) = (Vec::new(), Vec::new());
        for p in &paths {
            if let Some(ph) = old.remove(p) {
                self.photos.push(ph);
                continue;
            }
            let was = by_id.get(&library::identity(p)).filter(|q| !now.contains(q)).and_then(|q| old.remove(q));
            match was {
                Some(mut ph) => {
                    renames.push((ph.path.clone(), p.clone()));
                    ph.path = p.clone();
                    ph.mark = Mark::of(p);
                    self.photos.push(ph);
                }
                None => {
                    added.push(p.clone());
                    self.photos.push(Photo::new(p.clone()));
                }
            }
        }
        for (a, b) in &renames {
            self.rename_path(a, b);
        }
        for gone in old.keys() {
            self.cache.retain(|(p, _)| p != gone);
            self.selection.remove(gone);
            self.load_errors.remove(gone);
        }
        self.thumbs.request(added);
        let cur = cur.map(|c| self.translate(&c));
        self.current = cur.as_ref().and_then(|c| self.photos.iter().position(|p| &p.path == c));
        if let Some(c) = cur
            && self.current.is_none()
        {
            // The photo being edited was moved away or deleted: its unsaved edits have
            // no file to go to.
            self.saved = self.settings.clone();
            self.set_status(format!("{} is no longer in the folder", c.file_name().unwrap_or_default().to_string_lossy()));
            self.view.clear();
            self.select_near(cur_idx);
        }
    }

    /// Records that a photo moved from `a` to `b` (its state changed).
    fn rename_path(&mut self, a: &std::path::Path, b: &std::path::Path) {
        for (p, _) in &mut self.cache {
            if p == a {
                *p = b.to_path_buf();
            }
        }
        if let Some(h) = self.history.remove(a) {
            self.history.insert(b.to_path_buf(), h);
        }
        self.loading.remove(a);
        self.load_errors.remove(a);
        if self.selection.remove(a) {
            self.selection.insert(b.to_path_buf());
        }
        self.view.rename(a, b);
        self.moved.insert(a.to_path_buf(), b.to_path_buf());
    }

    /// Where a photo is now, following its moves.
    fn translate(&self, p: &std::path::Path) -> PathBuf {
        let mut p = p.to_path_buf();
        for _ in 0..16 {
            match self.moved.get(&p) {
                Some(q) => p = q.clone(),
                None => break,
            }
        }
        p
    }

    // ---- Filter and selection ------------------------------------------------------

    pub fn visible(&self, i: usize) -> bool {
        self.photos.get(i).is_some_and(|p| self.filter.is_none_or(|m| p.mark == m))
    }

    /// The photos the filmstrip shows.
    pub fn shown(&self) -> Vec<usize> {
        (0..self.photos.len()).filter(|&i| self.visible(i)).collect()
    }

    pub fn is_selected(&self, i: usize) -> bool {
        Some(i) == self.current || self.photos.get(i).is_some_and(|p| self.selection.contains(&p.path))
    }

    /// What the marks, presets and paste act on: the selected photos that are shown.
    pub fn targets(&self) -> Vec<usize> {
        (0..self.photos.len()).filter(|&i| self.visible(i) && self.is_selected(i)).collect()
    }

    pub fn set_filter(&mut self, f: Option<Mark>) {
        self.filter = f;
        self.selection.clear();
        self.scroll_to_current = true;
        if self.current.is_none_or(|i| !self.visible(i)) {
            self.select_near(self.current.unwrap_or(0));
        }
    }

    /// Selects the shown photo nearest to index `i` (after it first), or none.
    fn select_near(&mut self, i: usize) {
        let shown = self.shown();
        let j = shown.iter().find(|&&j| j >= i).or(shown.last()).copied();
        match j {
            Some(j) => self.select(j),
            None => {
                self.save_now();
                self.commit_history(true);
                self.current = None;
            }
        }
    }

    /// A click in the filmstrip: plain selects one photo, Ctrl adds or removes one,
    /// Shift selects a range from the current photo.
    fn strip_click(&mut self, i: usize, m: Modifiers) {
        let Some(path) = self.photos.get(i).map(|p| p.path.clone()) else { return };
        if m.shift && let Some(c) = self.current {
            if !m.command {
                self.selection.clear();
            }
            let (a, b) = (c.min(i), c.max(i));
            for j in a..=b {
                if self.visible(j) {
                    self.selection.insert(self.photos[j].path.clone());
                }
            }
        } else if m.command {
            if self.is_selected(i) {
                if self.targets().len() > 1 {
                    self.selection.remove(&path);
                    if self.current == Some(i) {
                        let next = self.targets().into_iter().find(|&j| j != i);
                        if let Some(j) = next {
                            self.select(j);
                        }
                    }
                }
            } else {
                if let Some(c) = self.current_path() {
                    self.selection.insert(c);
                }
                self.selection.insert(path);
                self.select(i);
            }
        } else {
            self.selection.clear();
            self.select(i);
        }
    }

    pub fn select_all(&mut self) {
        self.selection = self.shown().into_iter().map(|i| self.photos[i].path.clone()).collect();
    }

    // ---- Marks ---------------------------------------------------------------------

    /// Marks the selected photos `mark`, or back to "to do" if they all are already.
    pub fn toggle_mark(&mut self, mark: Mark) {
        let t = self.targets();
        self.toggle_mark_on(&t, mark);
    }

    fn toggle_mark_on(&mut self, t: &[usize], mark: Mark) {
        if t.is_empty() {
            return;
        }
        let to = if t.iter().all(|&i| self.photos[i].mark == mark) { Mark::Todo } else { mark };
        self.set_marks(t, to);
    }

    /// Moves photos into the folder of state `to`, with their sidecars.
    fn set_marks(&mut self, idx: &[usize], to: Mark) {
        // The current photo's edits go with it.
        self.save_now();
        let cur = self.current_path();
        let last = idx.iter().copied().max().unwrap_or(0);
        let mut errors = Vec::new();
        for &i in idx {
            let old = self.photos[i].path.clone();
            if self.photos[i].mark == to {
                continue;
            }
            match library::move_to(&old, to) {
                Ok(new) => {
                    let p = &mut self.photos[i];
                    p.name = new.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    p.path = new.clone();
                    p.mark = to;
                    self.rename_path(&old, &new);
                }
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        // Scans sent before these moves would put the photos back.
        self.scan_valid_from = self.scan_sent + 1;
        self.photos.sort_by(|a, b| a.path.file_name().cmp(&b.path.file_name()).then_with(|| a.path.cmp(&b.path)));
        let cur = cur.map(|c| self.translate(&c));
        self.current = cur.and_then(|c| self.photos.iter().position(|p| p.path == c));
        if !errors.is_empty() {
            self.set_status(format!("Not moved: {}", errors.join("; ")));
        }
        // A photo the filter now hides leaves the filmstrip: on to the next one.
        if self.current.is_some_and(|i| !self.visible(i)) {
            self.selection.clear();
            self.select_near(last + 1);
            self.scroll_to_current = true;
        }
    }

    pub fn current_photo(&self) -> Option<&Photo> {
        self.current.and_then(|i| self.photos.get(i))
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.current_photo().map(|p| p.path.clone())
    }

    pub fn source(&self) -> Option<Arc<Source>> {
        let p = &self.current_photo()?.path;
        self.cache.iter().find(|(q, _)| q == p).map(|(_, s)| s.clone())
    }

    fn select(&mut self, i: usize) {
        if i >= self.photos.len() {
            self.current = None;
            return;
        }
        if self.current == Some(i) {
            return;
        }
        self.save_now();
        self.commit_history(true);
        self.current = Some(i);
        self.jumps += 1;
        self.scroll_to_current = true;
        let path = self.photos[i].path.clone();
        // A sidecar we cannot read (corrupt, or from a newer version) is never overwritten.
        self.settings = match xmp::read(&path) {
            Ok(s) => {
                self.sidecar_locked = false;
                s.unwrap_or_default()
            }
            Err(e) => {
                self.sidecar_locked = true;
                self.set_status(format!("Sidecar not readable, edits will not be saved: {e:#}"));
                Default::default()
            }
        };
        self.saved = self.settings.clone();
        self.hist_base = self.settings.clone();
        self.selected_mask = None;
        self.selected_hsl = None;
        self.hsl_show = None;
        if matches!(self.tool, Tool::WbPicker | Tool::HslPicker) {
            self.tool = Tool::None;
        }
        self.view.reset();
        self.crop.reset();
        self.thumbs.prioritize(&path);
        // Load the current photo first, then its neighbours.
        let mut want = vec![i];
        if i + 1 < self.photos.len() {
            want.push(i + 1);
        }
        if i > 0 {
            want.push(i - 1);
        }
        for j in want {
            let p = self.photos[j].path.clone();
            if !self.cache.iter().any(|(q, _)| *q == p) && !self.loading.contains(&p) {
                self.loading.insert(p.clone());
                let _ = self.load_tx.send(p);
            }
        }
    }

    /// Asks for the current photo's source if nothing has it yet (after a move, say).
    fn ensure_loaded(&mut self) {
        let Some(p) = self.current_path() else { return };
        if !self.cache.iter().any(|(q, _)| *q == p) && !self.loading.contains(&p) && !self.load_errors.contains_key(&p) {
            self.loading.insert(p.clone());
            let _ = self.load_tx.send(p);
        }
    }

    /// Demosaics the current photo again when its speckle removal changed (one at a
    /// time; the preview keeps the old image until the new one is in).
    fn ensure_developed(&mut self) {
        if self.developing.is_some() {
            return;
        }
        let (Some(p), Some(src)) = (self.current_path(), self.source()) else { return };
        let want = self.settings.detail.speckles;
        if src.speckles != want {
            self.developing = Some(p.clone());
            let _ = self.dev_tx.send((p, src, want));
        }
    }

    fn receive_loads(&mut self) {
        while let Ok(l) = self.dev_rx.try_recv() {
            self.developing = None;
            let path = self.translate(&l.path);
            match l.result {
                Ok(src) => {
                    if let Some(e) = self.cache.iter_mut().find(|(p, _)| *p == path) {
                        e.1 = Arc::new(src);
                    }
                }
                Err(e) => {
                    log::error!("{}: {e}", path.display());
                    self.set_status(format!("Speckle removal failed: {e}"));
                }
            }
        }
        while let Ok(l) = self.load_rx.try_recv() {
            let path = self.translate(&l.path);
            let moved = path != l.path;
            self.loading.remove(&l.path);
            self.loading.remove(&path);
            match l.result {
                // The file moved while it was read: read it again where it is.
                Err(_) if moved => {}
                Ok(src) => {
                    self.load_errors.remove(&path);
                    self.cache.retain(|(p, _)| *p != path);
                    self.cache.push((path, Arc::new(src)));
                    // Evict the source farthest from the current photo.
                    while self.cache.len() > CACHE_SOURCES {
                        let cur = self.current.unwrap_or(0) as i64;
                        let dist = |p: &PathBuf| {
                            self.photos.iter().position(|q| &q.path == p).map(|j| (j as i64 - cur).abs()).unwrap_or(i64::MAX)
                        };
                        let (k, _) = self.cache.iter().enumerate().max_by_key(|(_, (p, _))| dist(p)).unwrap();
                        self.cache.remove(k);
                    }
                }
                Err(e) => {
                    log::error!("{}: {e}", path.display());
                    self.load_errors.insert(path, e);
                }
            }
        }
        while let Ok(t) = self.thumbs.rx.try_recv() {
            let path = self.translate(&t.path);
            let moved = path != t.path;
            if let Some(p) = self.photos.iter_mut().find(|p| p.path == path) {
                p.reframed = t.reframed;
                match t.image {
                    Some(img) => p.thumb = Some(self.ctx.load_texture(format!("thumb:{}", p.path.display()), img, egui::TextureOptions::LINEAR)),
                    None if moved => self.thumbs.request([path]),
                    None => p.thumb_failed = true,
                }
            }
        }
    }

    fn save_now(&mut self) {
        let Some(p) = self.current_photo() else { return };
        // A raw moved away by hand: no sidecar next to nothing (the next scan finds it).
        if self.settings != self.saved && !self.sidecar_locked && p.path.exists() {
            let path = p.path.clone();
            match xmp::write(&path, &self.settings, None) {
                Ok(()) => self.saved = self.settings.clone(),
                Err(e) => self.set_status(format!("Saving sidecar: {e:#}")),
            }
        }
    }

    // ---- Undo / redo -------------------------------------------------------------

    /// Records the current settings as an undo step if they changed and the edit has
    /// settled (no button held, a short pause), or right away with `force`.
    fn commit_history(&mut self, force: bool) {
        if self.settings == self.hist_base {
            return;
        }
        let settled = !self.ctx.input(|i| i.pointer.any_down()) && !self.crop.dragging() && self.last_edit.elapsed() > Duration::from_millis(300);
        if !force && !settled {
            return;
        }
        let Some(path) = self.current_path() else { return };
        let h = self.history.entry(path).or_default();
        h.undo.push(std::mem::replace(&mut self.hist_base, self.settings.clone()));
        if h.undo.len() > HISTORY_LEN {
            h.undo.remove(0);
        }
        h.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        self.settings != self.hist_base || self.current_path().and_then(|p| self.history.get(&p)).is_some_and(|h| !h.undo.is_empty())
    }

    pub fn can_redo(&self) -> bool {
        self.current_path().and_then(|p| self.history.get(&p)).is_some_and(|h| !h.redo.is_empty())
    }

    pub fn undo(&mut self) {
        self.commit_history(true);
        let Some(path) = self.current_path() else { return };
        let h = self.history.entry(path).or_default();
        if let Some(prev) = h.undo.pop() {
            h.redo.push(std::mem::replace(&mut self.settings, prev));
            self.hist_base = self.settings.clone();
            self.after_history_jump();
        }
    }

    pub fn redo(&mut self) {
        self.commit_history(true);
        let Some(path) = self.current_path() else { return };
        let h = self.history.entry(path).or_default();
        if let Some(next) = h.redo.pop() {
            h.undo.push(std::mem::replace(&mut self.settings, next));
            self.hist_base = self.settings.clone();
            self.after_history_jump();
        }
    }

    fn after_history_jump(&mut self) {
        self.jumps += 1;
        self.last_edit = Instant::now();
        if self.selected_mask.is_some_and(|i| i >= self.settings.masks.len()) {
            self.selected_mask = None;
        }
        if self.selected_hsl.is_some_and(|i| i >= self.settings.hsl.len()) {
            self.selected_hsl = None;
        }
        if self.hsl_show.is_some_and(|i| i >= self.settings.hsl.len()) {
            self.hsl_show = None;
        }
    }

    // ---- Copy / paste ------------------------------------------------------------

    pub fn copy_settings(&mut self) {
        self.clipboard = Some(self.settings.clone());
        // Also as text, so settings can be pasted in another Ljós window.
        if let Ok(j) = serde_json::to_string(&self.settings) {
            self.ctx.copy_text(format!("ljos-settings:{j}"));
        }
    }

    /// Pastes the copied look onto the selected photos; their crop and rotation stay.
    pub fn paste_settings(&mut self, text: Option<&str>) {
        let from_text = text
            .and_then(|t| t.strip_prefix("ljos-settings:"))
            .and_then(|j| serde_json::from_str::<Settings>(j).ok());
        let Some(mut s) = from_text.or_else(|| self.clipboard.clone()) else { return };
        let t = self.targets();
        if t.len() > 1 {
            let paths = t.iter().map(|&i| self.photos[i].path.clone()).collect();
            self.start_batch(batch::Op::Paste(Box::new(s)), paths);
            return;
        }
        s.geometry = self.settings.geometry.clone();
        // The lens choice describes the photo, not the look.
        s.optics.lens_override = self.settings.optics.lens_override.clone();
        if s != self.settings {
            self.commit_history(true);
            self.settings = s;
            self.preset_applied = true;
            self.after_history_jump();
        }
    }

    pub fn has_clipboard(&self) -> bool {
        self.clipboard.is_some()
    }

    // ---- Library -----------------------------------------------------------------

    // ---- Batches -------------------------------------------------------------------

    /// Asks to apply a preset to the selected photos, or with `all`, to every photo the
    /// filmstrip shows (rejected ones left out unless the filter shows only them).
    pub fn ask_batch(&mut self, p: Preset, all: bool) {
        let idx = if all { self.shown() } else { self.targets() };
        let keep_rejected = !all || self.filter == Some(Mark::Rejected);
        let (paths, skipped): (Vec<_>, Vec<_>) = idx.iter().partition(|&&i| keep_rejected || self.photos[i].mark != Mark::Rejected);
        let paths = paths.into_iter().map(|&i| self.photos[i].path.clone()).collect();
        self.confirm = Some((batch::Op::Preset(p), paths, skipped.len()));
    }

    fn start_batch(&mut self, op: batch::Op, paths: Vec<PathBuf>) {
        if self.batch.is_some() {
            self.set_status("Wait for the running batch to finish, or stop it");
            return;
        }
        if paths.is_empty() {
            return;
        }
        // The worker reads the sidecars: the current edits first.
        self.save_now();
        self.commit_history(true);
        self.batch = Some(batch::start(self.gpu.clone(), op, paths, self.ctx.clone()));
    }

    /// Takes in what the batch finished: the current photo shows its new settings,
    /// and each photo's undo history gets its old ones.
    fn receive_batch(&mut self) {
        let Some(job) = &self.batch else { return };
        let mut results = Vec::new();
        while let Ok(r) = job.rx.try_recv() {
            results.push(r);
        }
        let finished = job.finished();
        let (label, total) = (job.label, job.total);
        let mut errors = Vec::new();
        for r in results {
            let d = match r {
                Ok(d) => d,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            let path = self.translate(&d.path);
            if self.current_path().as_ref() == Some(&path) {
                self.commit_history(true);
                if self.settings != d.new {
                    let h = self.history.entry(path).or_default();
                    h.undo.push(std::mem::replace(&mut self.hist_base, d.new.clone()));
                    h.redo.clear();
                    // Not marked saved: the autosave writes it again, in case it wrote
                    // older settings while the worker was busy.
                    self.settings = d.new;
                    self.after_history_jump();
                }
            } else if d.old != d.new {
                let h = self.history.entry(path).or_default();
                h.undo.push(d.old);
                h.redo.clear();
            }
        }
        if !errors.is_empty() {
            self.set_status(errors.join("\n"));
        }
        if finished {
            self.batch = None;
            if errors.is_empty() {
                self.set_status(format!("Applied {label} to {total} photo(s)"));
            }
        }
    }

    /// The confirmation of a batch preset.
    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some((op, paths, skipped)) = &self.confirm else { return };
        let n = paths.len();
        let plural = if n == 1 { "photo" } else { "photos" };
        let mut answer = None;
        let frame = egui::Frame::popup(&ctx.global_style()).fill(theme::PANEL).inner_margin(egui::Margin::same(16)).corner_radius(10);
        let m = egui::Modal::new(egui::Id::unique("batch confirm")).backdrop_color(Color32::from_black_alpha(160)).frame(frame).show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.label(egui::RichText::new(format!("Apply {} to {n} {plural}?", op.label())).size(15.0).color(theme::TEXT));
            ui.add_space(8.0);
            let weak = |ui: &mut egui::Ui, t: &str| {
                ui.label(egui::RichText::new(t).color(theme::TEXT_WEAK));
            };
            weak(ui, "Their looks are replaced. Crop, rotation and masks stay.");
            if op.decodes() {
                weak(ui, "Every raw is read again to measure it, so this takes a while. It runs in the background: you can keep working.");
            }
            if *skipped > 0 {
                weak(ui, &format!("{skipped} rejected {} left out.", if *skipped == 1 { "photo is" } else { "photos are" }));
            }
            weak(ui, "Undo on a photo brings back its look, while Ljós stays open.");
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let b = egui::Button::new(egui::RichText::new(format!("Apply to {n} {plural}")).color(Color32::from_rgb(30, 22, 12))).fill(theme::ACCENT).corner_radius(6);
                let r = ui.add_enabled(n > 0, b);
                widgets::mark(ui, "button:Apply", r.rect);
                if r.clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
            widgets::mark(ui, "dialog:batch", ui.min_rect());
        });
        if m.should_close() && answer.is_none() {
            answer = Some(false);
        }
        if let Some(yes) = answer {
            let (op, paths, _) = self.confirm.take().unwrap();
            if yes {
                self.start_batch(op, paths);
            }
        }
    }

    fn update_lens(&mut self, src: &Source) {
        let key = (self.current_path().unwrap_or_default(), self.settings.optics.lens_override.clone());
        if key != self.lens_key {
            self.lens = LensCorrection::for_photo(&src.meta, &self.settings.optics.lens_override);
            self.lens_key = key;
        }
    }

    pub fn lens(&self) -> Option<&LensCorrection> {
        self.lens.as_ref()
    }

    pub fn film_lut(&mut self) -> Option<Arc<FilmLut>> {
        if self.settings.film == FilmProfile::None {
            return None;
        }
        Some(self.film.get_or_insert_with(crate::film::gold200).clone())
    }

    pub fn grain_texture(&self) -> &egui::TextureHandle {
        &self.grain
    }

    // ---- Input -------------------------------------------------------------------

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let mut copy = false;
        let mut all = false;
        let mut paste: Option<Option<String>> = None;
        let (undo, redo) = ctx.input_mut(|i| {
            for e in &i.events {
                match e {
                    egui::Event::Copy => copy = true,
                    egui::Event::Paste(t) => paste = Some(Some(t.clone())),
                    _ => {}
                }
            }
            let redo = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y);
            let undo = i.consume_key(Modifiers::COMMAND, Key::Z);
            if i.consume_key(Modifiers::COMMAND, Key::A) {
                all = true;
            }
            // Paste with an empty (or non-text) system clipboard sends no Paste event.
            if paste.is_none() && i.consume_key(Modifiers::COMMAND, Key::V) {
                paste = Some(None);
            }
            (undo, redo)
        });
        if all {
            self.select_all();
        }
        if undo {
            self.undo();
        }
        if redo {
            self.redo();
        }
        if copy {
            self.copy_settings();
        }
        if let Some(t) = paste {
            self.paste_settings(t.as_deref());
        }
        let plain = |i: &egui::InputState, k: Key| i.key_pressed(k) && !i.modifiers.command && !i.modifiers.alt;
        let (left, right, x, z, c, st, esc) = ctx.input(|i| {
            (
                plain(i, Key::ArrowLeft),
                plain(i, Key::ArrowRight),
                plain(i, Key::X),
                plain(i, Key::Z),
                plain(i, Key::C),
                plain(i, Key::S),
                i.key_pressed(Key::Escape) || i.key_pressed(Key::Enter),
            )
        });
        let (v, j, pk) = ctx.input(|i| (plain(i, Key::V), plain(i, Key::J), plain(i, Key::P)));
        if self.current.is_some() && pk {
            self.set_tool(if self.tool == Tool::Perspective { Tool::None } else { Tool::Perspective });
        }
        if let Some(i) = self.current {
            let shown = self.shown();
            let k = shown.iter().position(|&j| j == i);
            let next = if right { k.and_then(|k| shown.get(k + 1)) } else if left { k.and_then(|k| k.checked_sub(1)).and_then(|k| shown.get(k)) } else { None };
            if let Some(&n) = next {
                self.selection.clear();
                self.select(n);
            }
            if x {
                self.toggle_mark(Mark::Rejected);
            }
            if v {
                self.toggle_mark(Mark::Done);
            }
        }
        if j {
            let on = !(self.clip_show[0] && self.clip_show[1]);
            self.clip_show = [on, on];
        }
        if z {
            self.view.toggle_fit_100(None);
        }
        if self.current.is_some() && c {
            self.set_tool(if self.tool == Tool::Crop { Tool::None } else { Tool::Crop });
        }
        if self.current.is_some() && st {
            self.set_tool(if self.tool == Tool::Straighten { Tool::None } else { Tool::Straighten });
        }
        if esc {
            self.set_tool(Tool::None);
        }
    }

    pub fn set_tool(&mut self, t: Tool) {
        if (t.whole() || self.tool.whole()) && t != self.tool {
            self.view.reset();
        }
        if t != self.tool {
            self.crop.reset();
            self.guide_hints_for = None;
        }
        self.tool = t;
    }

    /// Selects a mask (its controls replace the editing panel), or none.
    pub fn select_mask(&mut self, i: Option<usize>) {
        self.selected_mask = i;
        if i.is_some() {
            self.export.close();
            if self.tool.whole() {
                self.tool = Tool::None;
            }
        }
    }

    // ---- Chrome ------------------------------------------------------------------

    /// Whether the top bar needs two rows: the centered tools would touch the left or
    /// right group (widths measured the frame before).
    /// The smallest window in which nothing overlaps or is cut: the top bar on two rows,
    /// the panels at their widths with room for the photo, the export window's
    /// controls beside its preview. In points (the interface zoom included).
    fn min_window(&self, margin: f32) -> Vec2 {
        const CANVAS: f32 = 240.0;
        let top = (self.left_w + self.right_w + 16.0).max(self.tools_w) + margin;
        let has = self.current.is_some();
        let strip = !self.photos.is_empty();
        let left = if strip && self.prefs.filmstrip_left { FILMSTRIP_W.0 } else { 0.0 };
        let body = if has { self.panel_w } else { 0.0 } + left + CANVAS;
        let export = if self.export.is_open() { self.export.min_width() } else { 0.0 };
        let w = top.max(body).max(export).max(640.0);
        let bottom = if strip && !self.prefs.filmstrip_left { FILMSTRIP_H.0 } else { 0.0 };
        let h = (80.0 + bottom + CANVAS).max(480.0);
        Vec2::new(w.ceil(), h.ceil())
    }

    fn top_two_rows(&self, width: f32) -> bool {
        let gap = 16.0;
        self.current.is_some() && self.tools_w * 0.5 + self.left_w.max(self.right_w) + gap > width * 0.5
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        // One rhythm: icon squares 2 px apart, groups split by `bar_gap`, every
        // control as tall as an icon square.
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.spacing_mut().interact_size.y = widgets::ICON_BOX;
        let full = ui.max_rect();
        // Too narrow for one row: the centered tools go to a second row.
        let two = self.top_two;
        let (bar, tools_row) = if two {
            let h = full.height() * 0.5;
            (Rect::from_min_size(full.min, Vec2::new(full.width(), h)), Rect::from_min_size(full.min + Vec2::new(0.0, h), Vec2::new(full.width(), h)))
        } else {
            (full, full)
        };
        let has = self.current.is_some();
        let row = |l: egui::Layout| egui::UiBuilder::new().max_rect(bar).layout(l);
        // Left: library, history, clipboard, view.
        let lw = ui.scope_builder(row(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            ui.add_space(6.0);
            if widgets::icon_button(ui, ph::FOLDER_OPEN, "Open a folder").clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                self.open(&[d]);
            }
            if widgets::icon_button(ui, ph::FILE_PLUS, "Open raw files").clicked()
                && let Some(f) = rfd::FileDialog::new().add_filter("Raw photos", crate::raw::RAW_EXTENSIONS).pick_files()
            {
                self.open(&f);
            }
            if !has {
                return;
            }
            widgets::bar_gap(ui);
            self.mark_buttons(ui);
            widgets::bar_gap(ui);
            if ui.add_enabled_ui(self.can_undo(), |ui| widgets::icon_button(ui, ph::ARROW_U_UP_LEFT, "Undo (Ctrl+Z)")).inner.clicked() {
                self.undo();
            }
            if ui.add_enabled_ui(self.can_redo(), |ui| widgets::icon_button(ui, ph::ARROW_U_UP_RIGHT, "Redo (Ctrl+Shift+Z)")).inner.clicked() {
                self.redo();
            }
            widgets::bar_gap(ui);
            if widgets::icon_button(ui, ph::COPY, "Copy settings (Ctrl+C)").clicked() {
                self.copy_settings();
            }
            if ui
                .add_enabled_ui(self.has_clipboard(), |ui| widgets::icon_button(ui, ph::CLIPBOARD_TEXT, "Paste settings (Ctrl+V); the crop stays"))
                .inner
                .clicked()
            {
                self.paste_settings(None);
            }
            widgets::bar_gap(ui);
            let fit = self.view.fit;
            if widgets::icon_toggle(ui, fit, ph::CORNERS_OUT, "Fit (Z)").clicked() {
                self.view.fit();
            }
            if widgets::icon_toggle(ui, !fit && (self.view.zoom - 1.0).abs() < 1e-3, ph::MAGNIFYING_GLASS_PLUS, "100% (Z, or click the photo)")
                .clicked()
            {
                self.view.set_100(None);
            }
            if self.source().is_some() {
                // As wide as "100%" at least, so the bar doesn't shift as the zoom changes.
                let font = egui::FontId::proportional(11.5);
                let w = widgets::text_w(ui, "100%", font.clone());
                ui.add_space(4.0);
                ui.allocate_ui_with_layout(Vec2::new(w, widgets::ICON_BOX), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_width(w);
                    ui.label(egui::RichText::new(format!("{:.0}%", self.view.zoom * 100.0)).font(font).color(theme::TEXT_WEAK));
                });
            }
        })
        .response
        .rect
        .width();
        // Right: export and interface options.
        let rw = ui.scope_builder(row(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            ui.add_space(6.0);
            if has {
                self.export.button(ui);
                widgets::bar_gap(ui);
                let on = self.view.proof;
                if widgets::icon_toggle(ui, on, ph::NOTE_BLANK, "Soft proof on white: the photo on a white page, with a white border").clicked() {
                    self.view.set_proof(!on);
                }
                widgets::bar_gap(ui);
            }
            self.interface_menu(ui);
            widgets::bar_gap(ui);
            ui.add_space(4.0);
            self.monitor_indicator(ui);
        })
        .response
        .rect
        .width();
        if (lw - self.left_w).abs() > 0.5 || (rw - self.right_w).abs() > 0.5 {
            self.left_w = lw;
            self.right_w = rw;
            ui.ctx().request_discard("top bar width");
        }
        // Center: crop and straighten, masks.
        if has && self.source().is_some() {
            let r = Rect::from_center_size(tools_row.center(), Vec2::new(self.tools_w.max(10.0), tools_row.height()));
            let w = ui
                .scope_builder(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                    panels::geometry_bar(self, ui);
                    widgets::bar_gap(ui);
                    panels::mask_bar(self, ui);
                    ui.min_rect().width()
                })
                .inner;
            if (w - self.tools_w).abs() > 0.5 {
                self.tools_w = w;
                ui.ctx().request_discard("top bar width");
            }
        }
    }

    /// The interface options, in a menu: their own toggles in the top bar were three
    /// icons for rarely changed settings.
    fn interface_menu(&mut self, ui: &mut egui::Ui) {
        let r = widgets::icon_button(ui, ph::GEAR_SIX, "Interface options");
        egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            let mut large = self.prefs.ui_zoom > 1.01;
            let c = ui.checkbox(&mut large, "Larger interface");
            widgets::mark(ui, "check:Larger interface", c.rect);
            if c.changed() {
                self.prefs.ui_zoom = if large { 1.25 } else { 1.0 };
                ui.ctx().set_zoom_factor(self.prefs.ui_zoom);
                self.prefs.save();
            }
            let mut horizontal = !self.prefs.filmstrip_left;
            let c = ui.checkbox(&mut horizontal, "Horizontal filmstrip");
            widgets::mark(ui, "check:Horizontal filmstrip", c.rect);
            if c.changed() {
                self.prefs.filmstrip_left = !horizontal;
                self.scroll_to_current = true;
                self.prefs.save();
            }
            let c = ui.checkbox(&mut self.prefs.scroll_bars, "Show scroll bars");
            widgets::mark(ui, "check:Show scroll bars", c.rect);
            if c.changed() {
                widgets::set_scroll_bars(self.prefs.scroll_bars);
                self.prefs.save();
            }
        });
    }

    /// Done and rejected toggles for the selected photos.
    fn mark_buttons(&mut self, ui: &mut egui::Ui) {
        let t = self.targets();
        let n = t.len();
        let marks: Vec<Mark> = t.iter().map(|&i| self.photos[i].mark).collect();
        let all = |m: Mark| n > 0 && marks.iter().all(|&k| k == m);
        let which = if n > 1 { format!("the {n} selected photos") } else { "this photo".to_string() };
        let items = [
            (Mark::Done, ph::CHECK, theme::DONE, "Done", "V", library::DONE_DIR),
            (Mark::Rejected, ph::X, theme::REJECTED, "Rejected", "X", library::REJECTED_DIR),
        ];
        for (m, icon, color, word, key, dir) in items {
            let on = all(m);
            let tip = if on {
                format!("{word}: click to put {which} back to do ({key})")
            } else {
                format!("Mark {which} {} ({key}).\nThe files and their sidecars move into the \"{dir}\" subfolder.", word.to_lowercase())
            };
            let r = widgets::mark_toggle(ui, on, icon, color, &tip);
            widgets::mark(ui, &format!("button:{word}"), r.rect);
            if r.clicked() {
                self.toggle_mark(m);
            }
        }
    }

    /// The monitor color space the preview is converted for, or a discreet warning.
    fn monitor_indicator(&self, ui: &mut egui::Ui) {
        let (text, color, tip) = match &self.monitor {
            Monitor::Profile { label, source } => {
                // Nothing is cut: a long profile name is replaced by a shorter word (the
                // tooltip has it all).
                let short = if label.chars().count() > 24 { "Monitor profile".to_string() } else { label.clone() };
                (format!("{} {short}", ph::MONITOR), theme::TEXT_WEAK, format!("Monitor profile: {label}\nFrom: {source}\nThe preview is converted to it."))
            }
            Monitor::None => (
                format!("{} sRGB", ph::WARNING_CIRCLE),
                Color32::from_rgb(196, 150, 80),
                "No monitor profile found: the preview assumes an sRGB monitor.\nSet a profile for this monitor in the system's color settings, then restart Ljós.".to_string(),
            ),
            Monitor::Unusable(why) => (format!("{} sRGB", ph::WARNING_CIRCLE), Color32::from_rgb(196, 150, 80), why.clone()),
        };
        let r = ui.add(egui::Label::new(egui::RichText::new(&text).size(11.5).color(color)).selectable(false)).on_hover_text(tip);
        widgets::mark_text(ui, "monitor", r.rect, &text);
    }

    fn filmstrip(&mut self, ui: &mut egui::Ui, vertical: bool) {
        self.strip_header(ui, vertical);
        let scroll = std::mem::take(&mut self.scroll_to_current);
        let shown = self.shown();
        let sel: Vec<bool> = (0..self.photos.len()).map(|i| self.is_selected(i)).collect();
        let out = strip::strip(ui, "filmstrip", &self.photos, &shown, self.current, &sel, vertical, scroll);
        // The thumbnails on screen are made first; the queue is reordered only when that
        // set changes.
        let missing: Vec<PathBuf> = out.missing.iter().map(|&i| self.photos[i].path.clone()).collect();
        if missing != self.thumbs_on_screen {
            self.thumbs.prioritize_all(&missing);
            self.thumbs_on_screen = missing;
        }
        if let Some((i, m)) = out.clicked {
            self.strip_click(i, m);
            // The user picked it: it is already in view.
            self.scroll_to_current = false;
        }
        if let Some(i) = out.secondary_clicked {
            // Right-click rejects that photo (or the selection it belongs to).
            let t = if self.is_selected(i) { self.targets() } else { vec![i] };
            self.toggle_mark_on(&t, Mark::Rejected);
        }
    }

    /// Above the filmstrip: the state filter with its counts, how many photos are
    /// selected, presets for all of them, and a running batch.
    fn strip_header(&mut self, ui: &mut egui::Ui, compact: bool) {
        let count = |m: Mark| self.photos.iter().filter(|p| p.mark == m).count();
        let (todo, done, rej) = (count(Mark::Todo), count(Mark::Done), count(Mark::Rejected));
        let mut filter = self.filter;
        let mut ask = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let chips = [
                (None, "", "All", self.photos.len(), theme::TEXT_WEAK),
                (Some(Mark::Todo), ph::CIRCLE, "To do", todo, theme::TEXT_WEAK),
                (Some(Mark::Done), ph::CHECK, "Done", done, theme::DONE),
                (Some(Mark::Rejected), ph::X, "Rejected", rej, theme::REJECTED),
            ];
            for (m, icon, word, n, color) in chips {
                let on = filter == m;
                let mut text = egui::text::LayoutJob::default();
                let font = egui::FontId::proportional(11.5);
                if !icon.is_empty() {
                    text.append(&format!("{icon} "), 0.0, egui::TextFormat::simple(font.clone(), color));
                }
                let label = if compact && m.is_some() { format!("{n}") } else { format!("{word} {n}") };
                text.append(&label, 0.0, egui::TextFormat::simple(font, if on { theme::TEXT } else { theme::TEXT_WEAK }));
                let tip = match m {
                    None => "Show every photo".to_string(),
                    Some(Mark::Todo) => format!("{n} to do: neither done nor rejected. Show only these."),
                    Some(Mark::Done) => format!("{n} done (in \"{}\"). Show only these.", library::DONE_DIR),
                    Some(Mark::Rejected) => format!("{n} rejected (in \"{}\"). Show only these.", library::REJECTED_DIR),
                };
                let b = ui.add(egui::Button::selectable(on, text)).on_hover_text(tip);
                widgets::mark(ui, &format!("filter:{word}"), b.rect);
                if b.clicked() {
                    filter = m;
                }
            }
            ui.add_space(10.0);
            let shown = self.shown().len();
            let sel = self.targets().len();
            // The count only matters once more than one photo is selected.
            if sel > 1 {
                let text = if compact { format!("{sel}/{shown}") } else { format!("{sel} of {shown} selected") };
                let r = ui.label(egui::RichText::new(&text).size(11.0).color(theme::TEXT_WEAK)).on_hover_text("Ctrl+click adds or removes a photo, Shift+click selects a range, Ctrl+A selects all");
                widgets::mark_text(ui, "selection", r.rect, &text);
                ui.add_space(6.0);
            }
            if let Some(job) = &self.batch {
                let (d, t) = job.progress();
                ui.add(egui::ProgressBar::new(d as f32 / t.max(1) as f32).desired_width(70.0).desired_height(6.0))
                    .on_hover_text(format!("Applying {} to {t} photos: {d} done", job.label));
                if widgets::icon_button(ui, ph::X, "Stop").clicked() {
                    job.cancel();
                }
                ui.ctx().request_repaint_after(Duration::from_millis(200));
            } else {
                let r = ui.menu_button(egui::RichText::new(format!("{} {}", ph::STACK, ph::CARET_DOWN)).size(12.0), |ui| {
                    ui.label(egui::RichText::new("Apply to every photo shown").size(11.0).color(theme::TEXT_WEAK));
                    for p in Preset::CHOOSABLE {
                        if ui.button(p.name()).clicked() {
                            ask = Some(p);
                        }
                    }
                });
                r.response.on_hover_text("Apply a preset to every photo in the filmstrip");
            }
        });
        if filter != self.filter {
            self.set_filter(filter);
        }
        if let Some(p) = ask {
            self.ask_batch(p, true);
        }
    }

    fn export_window(&mut self, ctx: &egui::Context) {
        let film_lut = self.film_lut();
        let cur = export_ui::Current {
            path: self.current_path(),
            settings: &self.settings,
            src: self.source(),
            film: film_lut,
            photos: &self.photos,
            shown: self.shown(),
            selected: {
                let t = self.targets();
                if t.len() > 1 { t.iter().map(|&i| self.photos[i].path.clone()).collect() } else { Vec::new() }
            },
            done: self.photos.iter().filter(|p| p.mark == Mark::Done).map(|p| p.path.clone()).collect(),
            todo: self.photos.iter().filter(|p| p.mark == Mark::Todo).count(),
            rejected: self.photos.iter().filter(|p| p.mark == Mark::Rejected).count(),
            display: self.display.clone(),
        };
        self.export.window(ctx, &mut self.prefs, cur);
    }

    fn toast(&mut self, ui: &egui::Ui, rect: Rect) {
        if self.status.is_empty() {
            return;
        }
        let age = self.status_time.elapsed().as_secs_f32();
        if age > 6.0 {
            self.status.clear();
            return;
        }
        ui.ctx().request_repaint_after(Duration::from_millis(250));
        let font = egui::FontId::proportional(12.5);
        let galley = ui.painter().layout(self.status.clone(), font, theme::TEXT, rect.width() - 60.0);
        let at = Pos2::new(rect.left() + 16.0, rect.bottom() - 16.0 - galley.size().y);
        let bg = Rect::from_min_size(at, galley.size()).expand2(Vec2::new(10.0, 7.0));
        let p = ui.painter();
        p.rect_filled(bg, 8.0, Color32::from_rgba_unmultiplied(20, 20, 22, 225));
        p.rect_stroke(bg, 8.0, Stroke::new(1.0, theme::ACCENT_DIM), egui::StrokeKind::Inside);
        p.galley(at, galley, theme::TEXT);
    }
}

impl eframe::App for LjosApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive_scans();
        self.receive_loads();
        self.ensure_developed();
        // The open photo's filmstrip badge follows its edits.
        if let Some(i) = self.current
            && let Some(p) = self.photos.get_mut(i)
        {
            p.reframed = self.settings.geometry.reframed();
        }
        self.receive_batch();
        self.ensure_loaded();
        // A drag (slider, crop, pan) keeps the pointer inside the window. Not while the
        // crop knob turns the photo: its cursor is drawn and the system one hidden, and
        // Windows pins a hidden, confined cursor to the window's center.
        let dragging = (ctx.dragged_id().is_some() || self.crop.dragging()) && !self.crop.hides_cursor();
        if dragging != self.cursor_grabbed {
            self.cursor_grabbed = dragging;
            let g = if dragging { egui::CursorGrab::Confined } else { egui::CursorGrab::None };
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(g));
        }
        if let Some(msg) = self.export.poll() {
            self.set_status(msg);
        }
        // The export dialog is modal: no shortcuts behind it.
        if !self.export.is_open() && self.confirm.is_none() {
            self.handle_keys(&ctx);
        }
        let before = self.settings.clone();
        let jumps = self.jumps;
        self.preset_applied = false;

        // Decided here, from the width inside the bar's margins, and used by both the
        // bar's height and its layout, so the two always agree.
        let margin = egui::Frame::side_top_panel(&ctx.global_style()).inner_margin.sum().x;
        self.top_two = self.top_two_rows(ui.max_rect().width() - margin);
        let two = self.top_two;
        egui::Panel::top("top").exact_size(if two { 80.0 } else { 40.0 }).show(ui, |ui| self.top_bar(ui));
        let has = self.current.is_some();
        if !self.photos.is_empty() {
            // Resizable within limits; the size is kept in the preferences.
            if self.prefs.filmstrip_left {
                let (lo, hi) = FILMSTRIP_W;
                let r = egui::Panel::left("filmstrip left")
                    .resizable(true)
                    .default_size(self.prefs.filmstrip_w.clamp(lo, hi))
                    .size_range(lo..=hi)
                    .show(ui, |ui| self.filmstrip(ui, true));
                widgets::mark(ui, "filmstrip", r.response.rect);
                self.prefs.filmstrip_w = r.response.rect.width().round().clamp(lo, hi);
            } else {
                let (lo, hi) = FILMSTRIP_H;
                let r = egui::Panel::bottom("filmstrip bottom")
                    .resizable(true)
                    .default_size(self.prefs.filmstrip_h.clamp(lo, hi))
                    .size_range(lo..=hi)
                    .show(ui, |ui| self.filmstrip(ui, false));
                widgets::mark(ui, "filmstrip", r.response.rect);
                self.prefs.filmstrip_h = r.response.rect.height().round().clamp(lo, hi);
            }
        }
        if !has {
            self.export.close();
        }
        if self.selected_mask.is_some_and(|i| i >= self.settings.masks.len()) {
            self.selected_mask = None;
        }
        let film = self.settings.film != FilmProfile::None;
        let mut frame_panel = egui::Frame::side_top_panel(&ctx.global_style()).inner_margin(egui::Margin::symmetric(10, 6));
        let editing = self.selected_mask.is_none();
        if film && editing {
            frame_panel = frame_panel.fill(theme::FILM_PANEL);
        }
        if has {
            egui::Panel::right("edit").resizable(false).exact_size(self.panel_w).frame(frame_panel).show(ui, |ui| {
                if film && editing {
                    // Faint grain over the warm background: the film look is on.
                    let r = ui.max_rect().expand(10.0);
                    let n = self.grain.resolution_vec2();
                    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(r.width() / n.x, r.height() / n.y));
                    ui.painter().image(self.grain.id(), r, uv, Color32::WHITE);
                }
                let need = widgets::scroll_area(egui::ScrollArea::vertical())
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        widgets::fit_begin(ui);
                        widgets::mark(ui, "panel", ui.clip_rect());
                        if self.selected_mask.is_some() {
                            panels::mask_panel(self, ui);
                        } else {
                            panels::edit_panels(self, ui);
                        }
                        widgets::fit_end(ui)
                    })
                    .inner;
                // The panel is as wide as its widest row (plus margins and the scroll
                // bar); a change is redrawn at once.
                let w = need + 20.0 + widgets::bar_room(ui);
                if (w - self.panel_w).abs() > 0.5 {
                    self.panel_w = w;
                    ui.ctx().request_discard("panel width");
                }
            });
        }
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let rect = ui.max_rect();
            widgets::mark(ui, "canvas", rect);
            self.canvas(ui, frame);
            self.toast(ui, rect);
        });
        let min = self.min_window(margin);
        if (min - self.min_size).abs().max_elem() > 0.5 {
            self.min_size = min;
            log::debug!("minimum window size {:.0} x {:.0} points", min.x, min.y);
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min));
        }
        if has {
            self.export_window(&ctx);
        }
        self.confirm_window(&ctx);
        self.export.idle();
        if let Some(r) = self.export.take_request() {
            self.save_now();
            let film = self.film.get_or_insert_with(crate::film::gold200).clone();
            self.export.start(r, &self.prefs.export, film, &ctx);
        }

        // A photo switch, undo, redo or paste replaced the settings: not an edit.
        if self.settings != before && self.jumps == jumps {
            self.last_edit = Instant::now();
            // Leaving a preset by hand makes the look "Custom". With Kodak, only the
            // controls behind its lock leave it (the free ones are part of the look).
            let left = match self.settings.preset {
                Preset::Custom => false,
                Preset::KodakGold200 => film_look(&self.settings) != film_look(&before),
                _ => look(&self.settings) != look(&before),
            };
            if !self.preset_applied && left {
                self.settings.preset = Preset::Custom;
            }
        }
        widgets::mark_state(&ctx, "render", if self.rendering() { "busy" } else { "idle" });
        widgets::dump_marks(&ctx);
        self.commit_history(false);
        if self.settings != self.saved && self.last_edit.elapsed() > Duration::from_millis(700) {
            self.save_now();
        } else if self.settings != self.saved || self.settings != self.hist_base {
            ctx.request_repaint_after(Duration::from_millis(350));
        }
    }

    fn on_exit(&mut self) {
        self.save_now();
        self.prefs.save();
    }
}

/// wgpu setup for eframe: Ljós' limits/features on the adapter eframe picks.
pub fn wgpu_options() -> egui_wgpu::WgpuConfiguration {
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.device_descriptor = Arc::new(crate::gpu::device_descriptor);
    setup.power_preference = wgpu::PowerPreference::HighPerformance;
    egui_wgpu::WgpuConfiguration { wgpu_setup: egui_wgpu::WgpuSetup::CreateNew(setup), ..Default::default() }
}

pub fn run(inputs: Vec<PathBuf>) -> anyhow::Result<()> {
    // The minimum leaves room for the panel, a filmstrip and the photo.
    let mut viewport = egui::ViewportBuilder::default().with_inner_size([1500.0, 950.0]).with_min_inner_size([640.0, 480.0]).with_title("Ljós");
    if let Some(icon) = theme::icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    eframe::run_native("Ljós", options, Box::new(move |cc| Ok(Box::new(LjosApp::new(cc, inputs).map_err(|e| e.to_string())?))))
        .map_err(|e| anyhow::anyhow!("{e}"))
}
