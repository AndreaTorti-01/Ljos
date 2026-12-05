//! The Ljós desktop application (egui on the same wgpu device as the pipeline).

mod export_ui;
mod panels;
mod theme;
mod view;
mod widgets;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Key, Modifiers, Pos2, Rect, Sense, Stroke, Vec2};
use eframe::egui_wgpu;
use egui_phosphor::regular as ph;

use crate::color::{OutputSpace, OutputTransform};
use crate::export::{self, ExportOptions};
use crate::film::FilmLut;
use crate::gpu::Gpu;
use crate::lens::LensCorrection;
use crate::library::{self, Photo, ThumbWorkers};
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
}

impl Default for Prefs {
    fn default() -> Self {
        Self { export: ExportOptions::default(), filmstrip_left: false, ui_zoom: 1.0 }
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
    WbPicker,
}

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
    l
}

pub struct LjosApp {
    ctx: egui::Context,
    gpu: Gpu,
    renderer: Renderer,
    photos: Vec<Photo>,
    thumbs: ThumbWorkers,
    current: Option<usize>,
    /// Scroll the filmstrip to the current photo (once, after the selection changes).
    scroll_to_current: bool,
    cache: Vec<(PathBuf, Arc<Source>)>,
    loading: HashSet<PathBuf>,
    load_tx: mpsc::Sender<PathBuf>,
    load_rx: mpsc::Receiver<Loaded>,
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
    /// Name of the detected monitor profile (None: sRGB assumed).
    display_name: Option<String>,
    film: Option<Arc<FilmLut>>,

    view: view::View,
    pub tool: Tool,
    angle_base: Option<Geometry>,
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
    logo: Option<egui::TextureHandle>,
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

        let prefs = Prefs::load();
        ctx.set_zoom_factor(prefs.ui_zoom.clamp(0.75, 2.0));
        let mut status = String::new();
        let (display, display_name) = match crate::display_icc::detect() {
            Some(d) => match OutputTransform::from_icc_bytes(d.icc, &d.source) {
                Ok(t) => (t, Some(d.source)),
                Err(e) => {
                    status = format!("Monitor profile {} not usable ({e:#}); assuming sRGB", d.source);
                    (OutputTransform::standard(OutputSpace::Srgb), None)
                }
            },
            None => (OutputTransform::standard(OutputSpace::Srgb), None),
        };
        let mut renderer = Renderer::new();
        renderer.tile = renderer.tile.min(1024);
        let mut app = Self {
            gpu: gpu.clone(),
            renderer,
            photos: Vec::new(),
            thumbs,
            current: None,
            scroll_to_current: false,
            cache: Vec::new(),
            loading: HashSet::new(),
            load_tx,
            load_rx,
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
            display_name,
            prefs,
            film: None,
            view: view::View::default(),
            tool: Tool::None,
            angle_base: None,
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
            logo: theme::logo_texture(&ctx),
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

    /// Adds files/folders to the library (replacing it).
    pub fn open(&mut self, inputs: &[PathBuf]) {
        let paths = library::expand(inputs);
        if paths.is_empty() {
            return;
        }
        self.save_now();
        self.commit_history(true);
        self.photos = paths.into_iter().map(library::photo_for).collect();
        self.thumbs.request(self.photos.iter().map(|p| p.path.clone()));
        self.cache.clear();
        self.view.clear();
        self.current = None;
        self.select(0);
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
        self.angle_base = None;
        if self.tool == Tool::WbPicker {
            self.tool = Tool::None;
        }
        self.view.reset();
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

    fn receive_loads(&mut self) {
        while let Ok(l) = self.load_rx.try_recv() {
            self.loading.remove(&l.path);
            match l.result {
                Ok(src) => {
                    self.load_errors.remove(&l.path);
                    self.cache.push((l.path, Arc::new(src)));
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
                    log::error!("{}: {e}", l.path.display());
                    self.load_errors.insert(l.path, e);
                }
            }
        }
        while let Ok(t) = self.thumbs.rx.try_recv() {
            if let Some(p) = self.photos.iter_mut().find(|p| p.path == t.path) {
                match t.image {
                    Some(img) => {
                        p.thumb = Some(self.ctx.load_texture(format!("thumb:{}", p.path.display()), img, egui::TextureOptions::LINEAR))
                    }
                    None => p.thumb_failed = true,
                }
            }
        }
    }

    fn save_now(&mut self) {
        let Some(p) = self.current_photo() else { return };
        if self.settings != self.saved && !self.sidecar_locked {
            let path = p.path.clone();
            match xmp::write(&path, &self.settings, None) {
                Ok(()) => {
                    self.saved = self.settings.clone();
                    if let Some(i) = self.current {
                        self.photos[i].edited = true;
                    }
                }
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
        let settled = !self.ctx.input(|i| i.pointer.any_down()) && self.last_edit.elapsed() > Duration::from_millis(300);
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
        self.angle_base = None;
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

    /// Pastes the copied look onto this photo; its crop and rotation stay.
    pub fn paste_settings(&mut self, text: Option<&str>) {
        let from_text = text
            .and_then(|t| t.strip_prefix("ljos-settings:"))
            .and_then(|j| serde_json::from_str::<Settings>(j).ok());
        let Some(mut s) = from_text.or_else(|| self.clipboard.clone()) else { return };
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

    pub fn toggle_reject(&mut self, i: usize) {
        let Some(p) = self.photos.get_mut(i) else { return };
        // Only xmp:Rating changes (-1 = rejected, as Lightroom writes it).
        let rating = if p.rejected { 0 } else { -1 };
        match xmp::write_rating(&p.path, rating) {
            Ok(()) => p.rejected = !p.rejected,
            Err(e) => self.set_status(format!("Saving sidecar: {e:#}")),
        }
    }

    pub fn move_rejected(&mut self) {
        self.save_now();
        self.commit_history(true);
        let cur_path = self.current_path();
        let mut moved = 0;
        let mut errors = Vec::new();
        self.photos.retain(|p| {
            if !p.rejected {
                return true;
            }
            match library::move_to_rejected(&p.path) {
                Ok(_) => {
                    moved += 1;
                    false
                }
                Err(e) => {
                    errors.push(format!("{e:#}"));
                    true
                }
            }
        });
        self.cache.retain(|(p, _)| p.exists());
        if errors.is_empty() {
            self.set_status(format!("Moved {moved} rejected photo(s) to \"{}\"", library::REJECTED_DIR));
        } else {
            self.set_status(format!("Moved {moved}; errors: {}", errors.join("; ")));
        }
        let idx = cur_path.and_then(|c| self.photos.iter().position(|p| p.path == c)).unwrap_or(0);
        self.current = None;
        self.view.clear();
        self.select(idx.min(self.photos.len().saturating_sub(1)));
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

    pub fn photo_paths(&self, include_rejected: bool) -> Vec<PathBuf> {
        self.photos.iter().filter(|p| include_rejected || !p.rejected).map(|p| p.path.clone()).collect()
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
            // Paste with an empty (or non-text) system clipboard sends no Paste event.
            if paste.is_none() && i.consume_key(Modifiers::COMMAND, Key::V) {
                paste = Some(None);
            }
            (undo, redo)
        });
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
        let (left, right, x, z, c, esc) = ctx.input(|i| {
            (
                plain(i, Key::ArrowLeft),
                plain(i, Key::ArrowRight),
                plain(i, Key::X),
                plain(i, Key::Z),
                plain(i, Key::C),
                i.key_pressed(Key::Escape),
            )
        });
        if let Some(i) = self.current {
            if right && i + 1 < self.photos.len() {
                self.select(i + 1);
            }
            if left && i > 0 {
                self.select(i - 1);
            }
            if x {
                self.toggle_reject(i);
            }
        }
        if z {
            self.view.toggle_fit_100(None);
        }
        if c {
            self.toggle_crop();
        }
        if esc {
            self.tool = Tool::None;
        }
    }

    pub fn toggle_crop(&mut self) {
        self.tool = if self.tool == Tool::Crop { Tool::None } else { Tool::Crop };
        if self.tool == Tool::Crop {
            self.view.reset();
        }
    }

    // ---- Chrome ------------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            if let Some(l) = &self.logo {
                ui.add(egui::Image::new(l).fit_to_exact_size(Vec2::splat(26.0)));
            }
            ui.label(egui::RichText::new("Ljós").font(egui::FontId::new(21.0, theme::brand())).color(theme::ACCENT));
            ui.add_space(14.0);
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
            let n_rej = self.photos.iter().filter(|p| p.rejected).count();
            let tip = format!(
                "Move {n_rej} rejected photo(s) and their sidecars into the \"{}\" subfolder (nothing is deleted).\nReject with X or right-click.",
                library::REJECTED_DIR
            );
            if ui.add_enabled_ui(n_rej > 0, |ui| widgets::icon_button(ui, ph::TRAY_ARROW_DOWN, &tip)).inner.clicked() {
                self.move_rejected();
            }
            ui.add_space(10.0);
            ui.separator();
            if ui.add_enabled_ui(self.can_undo(), |ui| widgets::icon_button(ui, ph::ARROW_U_UP_LEFT, "Undo (Ctrl+Z)")).inner.clicked() {
                self.undo();
            }
            if ui.add_enabled_ui(self.can_redo(), |ui| widgets::icon_button(ui, ph::ARROW_U_UP_RIGHT, "Redo (Ctrl+Shift+Z)")).inner.clicked() {
                self.redo();
            }
            ui.separator();
            if ui.add_enabled_ui(self.current.is_some(), |ui| widgets::icon_button(ui, ph::COPY, "Copy settings (Ctrl+C)")).inner.clicked() {
                self.copy_settings();
            }
            let can_paste = self.has_clipboard() && self.current.is_some();
            if ui
                .add_enabled_ui(can_paste, |ui| widgets::icon_button(ui, ph::CLIPBOARD_TEXT, "Paste settings (Ctrl+V); the crop stays"))
                .inner
                .clicked()
            {
                self.paste_settings(None);
            }
            ui.separator();
            let fit = self.view.fit;
            if widgets::icon_toggle(ui, fit, ph::CORNERS_OUT, "Fit (Z)").clicked() {
                self.view.reset();
            }
            if widgets::icon_toggle(ui, !fit && (self.view.zoom - 1.0).abs() < 1e-3, ph::MAGNIFYING_GLASS_PLUS, "100% (Z, or click the photo)")
                .clicked()
            {
                self.view.set_100(None);
            }
            if self.source().is_some() {
                ui.label(egui::RichText::new(format!("{:.0}%", self.view.zoom * 100.0)).color(theme::TEXT_WEAK).size(11.5));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                self.export.button(ui);
                ui.add_space(8.0);
                let z = self.prefs.ui_zoom > 1.01;
                if widgets::icon_toggle(ui, z, ph::TEXT_AA, "Larger interface").clicked() {
                    self.prefs.ui_zoom = if z { 1.0 } else { 1.25 };
                    ui.ctx().set_zoom_factor(self.prefs.ui_zoom);
                    self.prefs.save();
                }
                let left = self.prefs.filmstrip_left;
                let (icon, tip) = if left { (ph::ROWS, "Filmstrip at the bottom") } else { (ph::COLUMNS, "Filmstrip on the left") };
                if widgets::icon_button(ui, icon, tip).clicked() {
                    self.prefs.filmstrip_left = !left;
                    self.scroll_to_current = true;
                    self.prefs.save();
                }
                let mon = match &self.display_name {
                    Some(n) => format!("Monitor profile: {n}"),
                    None => "No monitor profile found: the preview assumes sRGB".into(),
                };
                ui.label(egui::RichText::new(ph::MONITOR).size(15.0).color(theme::TEXT_WEAK)).on_hover_text(mon);
            });
        });
    }

    fn filmstrip(&mut self, ui: &mut egui::Ui, vertical: bool) {
        let mut clicked = None;
        let mut reject_click = None;
        let scroll = std::mem::take(&mut self.scroll_to_current);
        let (cell, area) = if vertical {
            let w = ui.available_width() - 4.0;
            (Vec2::new(w, w / 1.5), egui::ScrollArea::vertical())
        } else {
            let h = ui.available_height() - 6.0;
            (Vec2::new(h * 1.5, h), egui::ScrollArea::horizontal())
        };
        area.auto_shrink([false, false]).show(ui, |ui| {
            let mut body = |ui: &mut egui::Ui| {
                for (i, p) in self.photos.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(cell, Sense::click());
                    if scroll && Some(i) == self.current {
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
                        if Some(i) == self.current {
                            painter.rect_stroke(rect, 5.0, Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Inside);
                        } else if resp.hovered() {
                            painter.rect_stroke(rect, 5.0, Stroke::new(1.0, theme::ACCENT_DIM), egui::StrokeKind::Inside);
                        }
                    }
                    let resp = resp.on_hover_text(&p.name);
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                    if resp.secondary_clicked() {
                        reject_click = Some(i);
                    }
                }
            };
            if vertical {
                ui.vertical(|ui| body(ui));
            } else {
                ui.horizontal(|ui| body(ui));
            }
        });
        if let Some(i) = clicked {
            self.select(i);
            // The user picked it: it is already in view.
            self.scroll_to_current = false;
        }
        if let Some(i) = reject_click {
            self.toggle_reject(i);
        }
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
        self.receive_loads();
        if let Some(msg) = self.export.poll() {
            self.set_status(msg);
        }
        self.handle_keys(&ctx);
        let before = self.settings.clone();
        let jumps = self.jumps;
        self.preset_applied = false;

        egui::Panel::top("top").exact_size(40.0).show(ui, |ui| self.top_bar(ui));
        if self.prefs.filmstrip_left {
            egui::Panel::left("filmstrip").resizable(false).exact_size(150.0).show(ui, |ui| self.filmstrip(ui, true));
        } else {
            egui::Panel::bottom("filmstrip").resizable(false).exact_size(100.0).show(ui, |ui| self.filmstrip(ui, false));
        }
        let film = self.settings.film != FilmProfile::None;
        let mut frame_panel = egui::Frame::side_top_panel(&ctx.global_style()).inner_margin(egui::Margin::symmetric(10, 6));
        if film {
            frame_panel = frame_panel.fill(theme::FILM_PANEL);
        }
        egui::Panel::right("edit").resizable(true).default_size(330.0).min_size(290.0).frame(frame_panel).show(ui, |ui| {
            if film {
                // Faint grain over the warm background: the film look is on.
                let r = ui.max_rect().expand(10.0);
                let n = self.grain.resolution_vec2();
                let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(r.width() / n.x, r.height() / n.y));
                ui.painter().image(self.grain.id(), r, uv, Color32::WHITE);
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| panels::edit_panels(self, ui));
        });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let rect = ui.max_rect();
            self.canvas(ui, frame);
            self.toast(ui, rect);
        });
        let film_lut = self.film_lut();
        let cur = export_ui::Current {
            path: self.current_path(),
            settings: &self.settings,
            src: self.source(),
            lens: self.lens.clone(),
            film: film_lut,
            all: self.photo_paths(false),
        };
        self.export.window(&ctx, &mut self.prefs, cur);
        if let Some(paths) = self.export.take_request() {
            self.save_now();
            let film = self.film.get_or_insert_with(crate::film::gold200).clone();
            self.export.start(paths, &self.prefs.export, film, &ctx);
        }

        // A photo switch, undo, redo or paste replaced the settings: not an edit.
        if self.settings != before && self.jumps == jumps {
            self.last_edit = Instant::now();
            // Leaving a preset by hand makes the look "Custom" (Kodak locks its look).
            if !self.preset_applied
                && !matches!(self.settings.preset, Preset::Custom | Preset::KodakGold200)
                && look(&self.settings) != look(&before)
            {
                self.settings.preset = Preset::Custom;
            }
        }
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
    let mut viewport = egui::ViewportBuilder::default().with_inner_size([1500.0, 950.0]).with_title("Ljós");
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
