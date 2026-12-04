//! The Ljós desktop application (egui on the same wgpu device as the pipeline).

mod panels;
mod widgets;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Key, Pos2, Rect, Sense, Stroke, Vec2};
use eframe::egui_wgpu;

use crate::color::{OutputSpace, OutputTransform};
use crate::export::{self, ExportOptions};
use crate::film::FilmLut;
use crate::geometry;
use crate::gpu::Gpu;
use crate::lens::LensCorrection;
use crate::library::{self, Photo, ThumbWorkers};
use crate::render::{self, RenderOpts, Renderer, Source, Target};
use crate::settings::{Geometry, MaskShape, Settings, WbMode};
use crate::xmp;

const CACHE_SOURCES: usize = 3;

/// Persistent app preferences (display profile, export options).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub display: OutputSpace,
    /// ICC profile of the monitor; overrides `display` when set.
    pub display_icc: Option<PathBuf>,
    pub export: ExportOptions,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { display: OutputSpace::Srgb, display_icc: None, export: ExportOptions::default() }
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

/// What is being dragged on the canvas.
#[derive(Clone, Debug)]
enum Drag {
    Pan,
    CropHandle { hx: i32, hy: i32, base: Geometry },
    CropMove { base: Geometry, start: [f32; 2] },
    CropRotate { base: Geometry, start_angle: f32 },
    /// Mask handle: index of the mask, which handle, settings at drag start.
    Mask { idx: usize, handle: u8, base: MaskShape, start: [f32; 2] },
}

struct Loaded {
    path: PathBuf,
    result: Result<Source, String>,
}

/// Key identifying what is currently displayed.
#[derive(Clone, PartialEq)]
struct RenderKey {
    path: PathBuf,
    settings: Settings,
    scale: f32,
    display: u64,
    overlay: (u32, u32),
}

/// The displayed render and how it maps to the image.
struct Shown {
    tex: egui::TextureId,
    w: u32,
    h: u32,
    work_to_ori: [[f32; 3]; 2],
}

pub struct ExportJob {
    pub total: usize,
    pub done: Arc<AtomicUsize>,
    pub cancel: Arc<AtomicBool>,
    pub errors: mpsc::Receiver<String>,
}

pub struct LjosApp {
    ctx: egui::Context,
    gpu: Gpu,
    renderer: Renderer,
    photos: Vec<Photo>,
    thumbs: ThumbWorkers,
    current: Option<usize>,
    cache: Vec<(PathBuf, Arc<Source>)>,
    loading: HashSet<PathBuf>,
    load_tx: mpsc::Sender<PathBuf>,
    load_rx: mpsc::Receiver<Loaded>,
    load_errors: std::collections::HashMap<PathBuf, String>,

    pub settings: Settings,
    saved: Settings,
    last_edit: Instant,
    lens: Option<LensCorrection>,
    lens_key: (PathBuf, String),

    pub prefs: Prefs,
    display: Arc<OutputTransform>,
    display_id: u64,
    film: Option<Arc<FilmLut>>,

    fit: bool,
    /// Center of the view in normalized work coordinates (1:1 mode).
    center: Vec2,
    pub tool: Tool,
    drag: Option<Drag>,
    angle_base: Option<Geometry>,
    /// The current sidecar could not be read: do not overwrite it.
    sidecar_locked: bool,
    pub selected_mask: Option<usize>,
    pub show_mask_overlay: bool,
    pub hsl_overlay: Option<usize>,
    shown: Option<Shown>,
    shown_key: Option<RenderKey>,
    pub status: String,
    pub export_job: Option<ExportJob>,
    render_ms: f32,
}

impl LjosApp {
    pub fn new(cc: &eframe::CreationContext<'_>, inputs: Vec<PathBuf>) -> anyhow::Result<Self> {
        let rs = cc.wgpu_render_state.as_ref().ok_or_else(|| anyhow::anyhow!("wgpu renderer required"))?;
        let gpu = Gpu::from_device(rs.device.clone(), rs.queue.clone())?;
        let ctx = cc.egui_ctx.clone();
        let thumbs = ThumbWorkers::new(3, ctx.clone());
        let ctx = cc.egui_ctx.clone();

        // Decode + upload thread (raw decode on CPU, demosaic on the GPU).
        let (load_tx, jobs) = mpsc::channel::<PathBuf>();
        let (done_tx, load_rx) = mpsc::channel();
        {
            let gpu = gpu.clone();
            let ctx = cc.egui_ctx.clone();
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
        let mut app = Self {
            ctx,
            gpu,
            renderer: Renderer::new(),
            photos: Vec::new(),
            thumbs,
            current: None,
            cache: Vec::new(),
            loading: HashSet::new(),
            load_tx,
            load_rx,
            load_errors: Default::default(),
            settings: Settings::default(),
            saved: Settings::default(),
            last_edit: Instant::now(),
            lens: None,
            lens_key: (PathBuf::new(), String::from("\u{0}")),
            display: Arc::new(OutputTransform::standard(OutputSpace::Srgb)),
            display_id: 0,
            prefs,
            film: None,
            fit: true,
            center: Vec2::splat(0.5),
            tool: Tool::None,
            drag: None,
            angle_base: None,
            sidecar_locked: false,
            selected_mask: None,
            show_mask_overlay: false,
            hsl_overlay: None,
            shown: None,
            shown_key: None,
            status: String::new(),
            export_job: None,
            render_ms: 0.0,
        };
        app.apply_display_prefs();
        app.open(&inputs);
        Ok(app)
    }

    pub fn apply_display_prefs(&mut self) {
        let t = match &self.prefs.display_icc {
            Some(p) => match OutputTransform::from_icc_file(p) {
                Ok(t) => t,
                Err(e) => {
                    self.status = format!("Display profile: {e:#}");
                    self.prefs.display_icc = None;
                    OutputTransform::standard(self.prefs.display)
                }
            },
            None => OutputTransform::standard(self.prefs.display),
        };
        self.display = Arc::new(t);
        self.display_id += 1;
    }

    /// Adds files/folders to the library (replacing it).
    pub fn open(&mut self, inputs: &[PathBuf]) {
        let paths = library::expand(inputs);
        if paths.is_empty() {
            return;
        }
        self.save_now();
        self.photos = paths.into_iter().map(library::photo_for).collect();
        self.thumbs.request(self.photos.iter().map(|p| p.path.clone()));
        self.cache.clear();
        self.shown = None;
        self.shown_key = None;
        self.select(0);
    }

    pub fn current_photo(&self) -> Option<&Photo> {
        self.current.and_then(|i| self.photos.get(i))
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
        self.save_now();
        self.current = Some(i);
        let path = self.photos[i].path.clone();
        // A sidecar we cannot read (corrupt, or from a newer version) is never overwritten.
        self.settings = match xmp::read(&path) {
            Ok(s) => {
                self.sidecar_locked = false;
                s.unwrap_or_default()
            }
            Err(e) => {
                self.sidecar_locked = true;
                self.status = format!("Sidecar not readable, edits will not be saved: {e:#}");
                Default::default()
            }
        };
        self.saved = self.settings.clone();
        self.selected_mask = None;
        self.hsl_overlay = None;
        self.drag = None;
        self.angle_base = None;
        if self.tool == Tool::WbPicker {
            self.tool = Tool::None;
        }
        self.fit = true;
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
                        p.thumb = Some(self.ctx.load_texture(
                            format!("thumb:{}", p.path.display()),
                            img,
                            egui::TextureOptions::LINEAR,
                        ))
                    }
                    None => p.thumb_failed = true,
                }
            }
        }
    }

    /// Marks the settings as edited (sidecar written after a short pause).
    pub fn edited(&mut self) {
        self.last_edit = Instant::now();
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
                Err(e) => self.status = format!("Saving sidecar: {e:#}"),
            }
        }
    }

    pub fn toggle_reject(&mut self, i: usize) {
        let Some(p) = self.photos.get_mut(i) else { return };
        // Only xmp:Rating changes (-1 = rejected, as Lightroom writes it).
        let rating = if p.rejected { 0 } else { -1 };
        match xmp::write_rating(&p.path, rating) {
            Ok(()) => p.rejected = !p.rejected,
            Err(e) => self.status = format!("Saving sidecar: {e:#}"),
        }
    }

    pub fn move_rejected(&mut self) {
        self.save_now();
        let cur_path = self.current_photo().map(|p| p.path.clone());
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
        self.status = if errors.is_empty() {
            format!("Moved {moved} rejected photo(s) to the \"{}\" subfolder", library::REJECTED_DIR)
        } else {
            format!("Moved {moved}; errors: {}", errors.join("; "))
        };
        let idx = cur_path.and_then(|c| self.photos.iter().position(|p| p.path == c)).unwrap_or(0);
        self.current = None;
        self.shown_key = None;
        self.select(idx.min(self.photos.len().saturating_sub(1)));
    }

    fn update_lens(&mut self, src: &Source) {
        let key = (self.current_photo().map(|p| p.path.clone()).unwrap_or_default(), self.settings.optics.lens_override.clone());
        if key != self.lens_key {
            self.lens = LensCorrection::for_photo(&src.meta, &self.settings.optics.lens_override);
            self.lens_key = key;
        }
    }

    pub fn lens(&self) -> Option<&LensCorrection> {
        self.lens.as_ref()
    }

    /// Render settings for display: the crop tool shows the whole, unrotated frame.
    fn display_settings(&self) -> Settings {
        let mut rs = self.settings.clone();
        if self.tool == Tool::Crop {
            rs.geometry = Geometry { quarter_turns: rs.geometry.quarter_turns, ..Geometry::default() };
        }
        rs
    }

    fn overlay(&self) -> (u32, u32) {
        if let Some(i) = self.hsl_overlay
            && i < self.settings.hsl.len()
        {
            return (2, i as u32);
        }
        if self.show_mask_overlay
            && let Some(i) = self.selected_mask
            && self.settings.masks.get(i).is_some_and(|m| m.enabled)
        {
            let gi = self.settings.masks[..i].iter().filter(|m| m.enabled).count();
            return (1, gi as u32);
        }
        (0, 0)
    }

    /// Renders if anything changed; returns the displayed image info.
    fn ensure_render(&mut self, frame: &mut eframe::Frame, view_px: Vec2) {
        let Some(src) = self.source() else { return };
        let Some(path) = self.current_photo().map(|p| p.path.clone()) else { return };
        self.update_lens(&src);
        let rs = self.display_settings();
        let (fw, fh) = render::output_size(&src, &rs, 1.0);
        let scale = if self.fit {
            (view_px.x / fw as f32).min(view_px.y / fh as f32).min(1.0)
        } else {
            1.0
        };
        // Quantize so tiny layout changes do not re-render.
        let scale = (scale * 256.0).floor().max(1.0) / 256.0;
        let key = RenderKey { path, settings: rs.clone(), scale, display: self.display_id, overlay: self.overlay() };
        if self.shown_key.as_ref() == Some(&key) {
            return;
        }
        let Some(wrs) = frame.wgpu_render_state() else { return };
        let t0 = Instant::now();
        if rs.film == crate::settings::FilmProfile::KodakGold200 && self.film.is_none() {
            self.film = Some(crate::film::gold200());
        }
        let opts = RenderOpts {
            scale,
            target: Target::Display,
            output: self.display.clone(),
            overlay: key.overlay,
            film: if rs.film == crate::settings::FilmProfile::None { None } else { self.film.clone() },
        };
        let mut enc = self.gpu.encoder();
        let out = self.renderer.render(&self.gpu, &mut enc, &src, &rs, &opts, self.lens.as_ref());
        self.gpu.queue.submit([enc.finish()]);
        // egui composites in gamma space: it wants the already encoded values as is.
        let view = out.texture.create_view(&wgpu::TextureViewDescriptor {
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        });
        let mut r = wrs.renderer.write();
        let filter = wgpu::FilterMode::Linear;
        let tex = match &self.shown {
            Some(s) => {
                r.update_egui_texture_from_wgpu_texture(&wrs.device, &view, filter, s.tex);
                s.tex
            }
            None => r.register_native_texture(&wrs.device, &view, filter),
        };
        drop(r);
        let work_to_ori = render::out_to_ori_affine(&src, &rs, out.w, out.h);
        self.shown = Some(Shown { tex, w: out.w, h: out.h, work_to_ori });
        self.shown_key = Some(key);
        self.render_ms = t0.elapsed().as_secs_f32() * 1000.0;
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let (left, right, x, z, c, esc) = ctx.input(|i| {
            (
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::X),
                i.key_pressed(Key::Z),
                i.key_pressed(Key::C),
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
            self.fit = !self.fit;
            self.center = Vec2::splat(0.5);
        }
        if c {
            self.tool = if self.tool == Tool::Crop { Tool::None } else { Tool::Crop };
        }
        if esc {
            self.tool = Tool::None;
        }
    }

    fn filmstrip(&mut self, ui: &mut egui::Ui) {
        let h = ui.available_height() - 6.0;
        let mut clicked = None;
        let mut reject_click = None;
        egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, p) in self.photos.iter().enumerate() {
                    let size = Vec2::new(h * 1.5, h);
                    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                    if Some(i) == self.current {
                        resp.scroll_to_me(None);
                    }
                    if ui.is_rect_visible(rect) {
                        let painter = ui.painter_at(rect);
                        painter.rect_filled(rect, 2.0, Color32::from_gray(28));
                        let inner = rect.shrink(3.0);
                        if let Some(t) = &p.thumb {
                            let ts = t.resolution_vec2();
                            let s = (inner.width() / ts.x).min(inner.height() / ts.y);
                            let r = Rect::from_center_size(inner.center(), ts * s);
                            let tint = if p.rejected { Color32::from_gray(70) } else { Color32::WHITE };
                            painter.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
                        } else {
                            painter.text(inner.center(), egui::Align2::CENTER_CENTER, &p.name, egui::FontId::proportional(10.0), Color32::GRAY);
                        }
                        if p.rejected {
                            let s = Stroke::new(3.0, Color32::from_rgb(220, 50, 40));
                            let r = inner.shrink(inner.height() * 0.3);
                            painter.line_segment([r.left_top(), r.right_bottom()], s);
                            painter.line_segment([r.right_top(), r.left_bottom()], s);
                        }
                        if p.edited {
                            painter.circle_filled(rect.right_top() + Vec2::new(-7.0, 7.0), 3.0, Color32::from_rgb(240, 180, 60));
                        }
                        if Some(i) == self.current {
                            painter.rect_stroke(rect, 2.0, Stroke::new(2.0, Color32::from_rgb(90, 160, 255)), egui::StrokeKind::Inside);
                        }
                    }
                    let resp = resp.on_hover_text(format!("{}{}", p.name, if p.rejected { " (rejected)" } else { "" }));
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                    if resp.secondary_clicked() {
                        reject_click = Some(i);
                    }
                }
            });
        });
        if let Some(i) = clicked {
            self.select(i);
        }
        if let Some(i) = reject_click {
            self.toggle_reject(i);
        }
    }

    /// Screen position -> oriented px of the displayed render.
    fn screen_to_ori(&self, img: Rect, pos: Pos2) -> Option<[f32; 2]> {
        let s = self.shown.as_ref()?;
        let wx = (pos.x - img.min.x) / img.width() * s.w as f32;
        let wy = (pos.y - img.min.y) / img.height() * s.h as f32;
        Some(render::apply_affine(&s.work_to_ori, [wx, wy]))
    }

    fn ori_to_screen(&self, img: Rect, p: [f32; 2]) -> Pos2 {
        let s = self.shown.as_ref().unwrap();
        let inv = render::invert_affine(&s.work_to_ori);
        let w = render::apply_affine(&inv, p);
        Pos2::new(img.min.x + w[0] / s.w as f32 * img.width(), img.min.y + w[1] / s.h as f32 * img.height())
    }

    fn canvas(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let avail = ui.available_rect_before_wrap();
        let ppp = ui.ctx().pixels_per_point();
        let (resp_rect, resp) = (avail, ui.allocate_rect(avail, Sense::click_and_drag()));
        ui.painter().rect_filled(resp_rect, 0.0, Color32::from_gray(38));
        if self.current.is_none() {
            ui.painter().text(
                avail.center(),
                egui::Align2::CENTER_CENTER,
                "Open a folder of raw photos (or pass files/folders on the command line)",
                egui::FontId::proportional(16.0),
                Color32::GRAY,
            );
            return;
        }
        let path = self.current_photo().unwrap().path.clone();
        if let Some(e) = self.load_errors.get(&path) {
            ui.painter().text(avail.center(), egui::Align2::CENTER_CENTER, format!("Cannot open: {e}"), egui::FontId::proportional(14.0), Color32::LIGHT_RED);
            return;
        }
        let margin = if self.tool == Tool::Crop { 24.0 } else { 8.0 };
        let view = avail.shrink(margin);
        self.ensure_render(frame, view.size() * ppp);
        let Some(src) = self.source() else {
            ui.painter().text(avail.center(), egui::Align2::CENTER_CENTER, "Loading…", egui::FontId::proportional(16.0), Color32::GRAY);
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            return;
        };
        let Some(sh) = &self.shown else { return };
        if self.shown_key.as_ref().map(|k| &k.path) != Some(&path) {
            return;
        }
        let size = Vec2::new(sh.w as f32, sh.h as f32) / ppp;
        let img = if self.fit {
            Rect::from_center_size(view.center(), size)
        } else {
            let tl = view.center() - Vec2::new(self.center.x * size.x, self.center.y * size.y);
            Rect::from_min_size(tl, size)
        };
        let painter = ui.painter_at(avail);
        painter.image(sh.tex, img, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);

        let (ow, oh) = src.oriented_size(self.settings.geometry.quarter_turns);
        let (ow, oh) = (ow as f32, oh as f32);
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());

        match self.tool {
            Tool::Crop => self.crop_overlay(ui, &resp, &painter, img, ow, oh, pointer),
            Tool::WbPicker => {
                if let Some(pos) = pointer {
                    painter.circle_stroke(pos, 8.0, Stroke::new(1.5, Color32::WHITE));
                }
                if resp.clicked()
                    && let Some(pos) = resp.interact_pointer_pos()
                    && let Some(o) = self.screen_to_ori(img, pos)
                {
                    let sp = render::ori_to_sensor(&src, &self.settings, o);
                    match src.sample_neutral(sp[0], sp[1], 2) {
                        Some(n) => {
                            let xy = src.xy_for_neutral(n);
                            let (t, tint) = crate::color::xy_to_temp_tint(xy);
                            let b = &mut self.settings.basic;
                            b.wb_mode = WbMode::Custom;
                            b.temperature = t.round() as f32;
                            b.tint = tint.round() as f32;
                            self.edited();
                            self.tool = Tool::None;
                        }
                        None => self.status = "White balance: pick a non-clipped, non-black area".into(),
                    }
                }
            }
            Tool::None => {
                let mask_hit = self.mask_overlay(ui, &resp, &painter, img, ow, oh);
                if !mask_hit {
                    // Click toggles fit / 100% around the clicked point; drag pans at 100%.
                    if resp.clicked()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        if self.fit {
                            let u = (pos - img.min) / img.size();
                            self.center = Vec2::new(u.x.clamp(0.0, 1.0), u.y.clamp(0.0, 1.0));
                        }
                        self.fit = !self.fit;
                    }
                    if resp.drag_started() && !self.fit {
                        self.drag = Some(Drag::Pan);
                    }
                    if matches!(self.drag, Some(Drag::Pan)) && resp.dragged() {
                        let d = resp.drag_delta() / img.size();
                        self.center = (self.center - d).clamp(Vec2::ZERO, Vec2::splat(1.0));
                    }
                }
            }
        }
        if resp.drag_stopped() {
            self.drag = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn crop_overlay(
        &mut self,
        ui: &mut egui::Ui,
        resp: &egui::Response,
        painter: &egui::Painter,
        img: Rect,
        ow: f32,
        oh: f32,
        pointer: Option<Pos2>,
    ) {
        // What a drag grabs is decided where the button went down, not where the drag
        // was recognized (that can be far away on a slow frame).
        let origin = ui.input(|i| i.pointer.press_origin());
        let g = self.settings.geometry.clone();
        let corners = geometry::corners(&g, ow, oh).map(|p| self.ori_to_screen(img, p));
        // Dim outside the crop.
        let outer = [img.left_top(), img.right_top(), img.right_bottom(), img.left_bottom()];
        let mut mesh = egui::epaint::Mesh::default();
        let dim = Color32::from_black_alpha(150);
        for p in outer.iter().chain(corners.iter()) {
            mesh.colored_vertex(*p, dim);
        }
        for i in 0..4u32 {
            let j = (i + 1) % 4;
            mesh.add_triangle(i, j, 4 + j);
            mesh.add_triangle(i, 4 + j, 4 + i);
        }
        painter.add(egui::Shape::mesh(mesh));
        let white = Stroke::new(1.5, Color32::WHITE);
        painter.add(egui::Shape::closed_line(corners.to_vec(), white));
        // Rule-of-thirds grid.
        let thin = Stroke::new(0.7, Color32::from_white_alpha(110));
        for k in 1..3 {
            let t = k as f32 / 3.0;
            painter.line_segment([corners[0].lerp(corners[1], t), corners[3].lerp(corners[2], t)], thin);
            painter.line_segment([corners[0].lerp(corners[3], t), corners[1].lerp(corners[2], t)], thin);
        }
        let handles: Vec<(i32, i32)> = vec![(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)];
        let hpos = |hx: i32, hy: i32| -> [f32; 2] {
            geometry::from_local(&g, ow, oh, [hx as f32 * g.crop_w * ow * 0.5, hy as f32 * g.crop_h * oh * 0.5])
        };
        let mut grabbed = None;
        let mut best = 14.0f32;
        for &(hx, hy) in &handles {
            let sp = self.ori_to_screen(img, hpos(hx, hy));
            let active = match &self.drag {
                Some(Drag::CropHandle { hx: ax, hy: ay, .. }) => (*ax, *ay) == (hx, hy),
                _ => self.drag.is_none() && pointer.is_some_and(|p| p.distance(sp) < 14.0),
            };
            if let Some(d) = origin.map(|p| p.distance(sp))
                && d < best
            {
                best = d;
                grabbed = Some((hx, hy));
            }
            widgets::handle(painter, sp, active);
        }
        let px_per_ori = img.width() / ow;
        if resp.drag_started()
            && let Some(pos) = origin.or(resp.interact_pointer_pos())
            && let Some(o) = self.screen_to_ori(img, pos)
        {
            let inside = {
                let l = geometry::to_local(&g, ow, oh, o);
                l[0].abs() <= g.crop_w * ow * 0.5 && l[1].abs() <= g.crop_h * oh * 0.5
            };
            self.drag = Some(if let Some((hx, hy)) = grabbed {
                Drag::CropHandle { hx, hy, base: g.clone() }
            } else if inside {
                Drag::CropMove { base: g.clone(), start: o }
            } else {
                let c = [g.crop_cx * ow, g.crop_cy * oh];
                Drag::CropRotate { base: g.clone(), start_angle: (o[1] - c[1]).atan2(o[0] - c[0]).to_degrees() }
            });
        }
        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
            && let Some(o) = self.screen_to_ori(img, pos)
        {
            let min_px = 24.0 / px_per_ori;
            let new = match &self.drag {
                Some(Drag::CropHandle { hx, hy, base }) => {
                    Some(geometry::drag_handle(base, *hx, *hy, geometry::to_local(base, ow, oh, o), ow, oh, min_px))
                }
                Some(Drag::CropMove { base, start }) => Some(geometry::translate(base, o[0] - start[0], o[1] - start[1], ow, oh)),
                Some(Drag::CropRotate { base, start_angle }) => {
                    let c = [base.crop_cx * ow, base.crop_cy * oh];
                    let a = (o[1] - c[1]).atan2(o[0] - c[0]).to_degrees();
                    let angle = (base.angle + a - start_angle).clamp(-45.0, 45.0);
                    Some(geometry::straighten(base, angle, ow, oh))
                }
                _ => None,
            };
            if let Some(n) = new {
                self.settings.geometry = n;
                self.edited();
            }
        }
    }

    /// Draws and edits the selected mask. Returns true if the pointer interacts with it.
    fn mask_overlay(&mut self, ui: &mut egui::Ui, resp: &egui::Response, painter: &egui::Painter, img: Rect, ow: f32, oh: f32) -> bool {
        let Some(idx) = self.selected_mask else { return false };
        let Some(m) = self.settings.masks.get(idx) else { return false };
        let long = ow.max(oh);
        let to_s = |x: f32, y: f32| self.ori_to_screen(img, [x * long, y * long]);
        let shape = m.shape.clone();
        let mut pts: Vec<(u8, Pos2)> = Vec::new();
        let line = Stroke::new(1.5, Color32::WHITE);
        match &shape {
            MaskShape::Radial { cx, cy, rx, ry, angle, feather, .. } => {
                let (s, c) = angle.to_radians().sin_cos();
                let ell = |k: f32| -> Vec<Pos2> {
                    (0..=64)
                        .map(|i| {
                            let t = i as f32 / 64.0 * std::f32::consts::TAU;
                            let (x, y) = (rx * k * t.cos(), ry * k * t.sin());
                            to_s(cx + c * x - s * y, cy + s * x + c * y)
                        })
                        .collect()
                };
                painter.add(egui::Shape::line(ell(1.0), line));
                let inner = 1.0 - feather / 100.0 * 0.95;
                painter.add(egui::Shape::dashed_line(&ell(inner), Stroke::new(1.0, Color32::from_white_alpha(150)), 4.0, 4.0));
                pts.push((0, to_s(*cx, *cy)));
                pts.push((1, to_s(cx + c * rx, cy + s * rx)));
                pts.push((2, to_s(cx - s * ry, cy + c * ry)));
            }
            MaskShape::Linear { x0, y0, x1, y1 } => {
                let (a, b) = (to_s(*x0, *y0), to_s(*x1, *y1));
                let d = (b - a).normalized().rot90() * 4000.0;
                // Guide lines span the photo only.
                let pc = painter.with_clip_rect(img.intersect(painter.clip_rect()));
                pc.line_segment([a - d, a + d], line);
                pc.line_segment([b - d, b + d], Stroke::new(1.0, Color32::from_white_alpha(150)));
                painter.line_segment([a, b], Stroke::new(1.0, Color32::from_white_alpha(150)));
                pts.push((0, a.lerp(b, 0.5)));
                pts.push((1, a));
                pts.push((2, b));
            }
        }
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());
        let mut hover = None;
        for (h, p) in &pts {
            let near = pointer.is_some_and(|q| q.distance(*p) < 12.0);
            if near && hover.is_none() {
                hover = Some(*h);
            }
            widgets::handle(painter, *p, near);
        }
        // Grab by where the button went down (the drag is recognized a few px later).
        let origin = ui.input(|i| i.pointer.press_origin());
        let grabbed = origin.and_then(|q| pts.iter().find(|(_, p)| q.distance(*p) < 14.0).map(|(h, _)| *h));
        if resp.drag_started()
            && let Some(h) = grabbed
            && let Some(pos) = origin
            && let Some(o) = self.screen_to_ori(img, pos)
        {
            self.drag = Some(Drag::Mask { idx, handle: h, base: shape.clone(), start: [o[0] / long, o[1] / long] });
        }
        if let Some(Drag::Mask { idx: di, handle, base, start }) = self.drag.clone()
            && di == idx
        {
            if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
                && let Some(o) = self.screen_to_ori(img, pos)
            {
                let p = [o[0] / long, o[1] / long];
                let (dx, dy) = (p[0] - start[0], p[1] - start[1]);
                let new = match (base, handle) {
                    (MaskShape::Radial { cx, cy, rx, ry, angle, feather, invert }, 0) => {
                        MaskShape::Radial { cx: cx + dx, cy: cy + dy, rx, ry, angle, feather, invert }
                    }
                    (MaskShape::Radial { cx, cy, ry, feather, invert, .. }, 1) => {
                        let (vx, vy) = (p[0] - cx, p[1] - cy);
                        let rx = (vx * vx + vy * vy).sqrt().max(0.005);
                        let angle = vy.atan2(vx).to_degrees();
                        MaskShape::Radial { cx, cy, rx, ry, angle, feather, invert }
                    }
                    (MaskShape::Radial { cx, cy, rx, angle, feather, invert, .. }, _) => {
                        let (s, c) = angle.to_radians().sin_cos();
                        let (vx, vy) = (p[0] - cx, p[1] - cy);
                        let ry = (-s * vx + c * vy).abs().max(0.005);
                        MaskShape::Radial { cx, cy, rx, ry, angle, feather, invert }
                    }
                    (MaskShape::Linear { x0, y0, x1, y1 }, 0) => {
                        MaskShape::Linear { x0: x0 + dx, y0: y0 + dy, x1: x1 + dx, y1: y1 + dy }
                    }
                    (MaskShape::Linear { x1, y1, .. }, 1) => MaskShape::Linear { x0: p[0], y0: p[1], x1, y1 },
                    (MaskShape::Linear { x0, y0, .. }, _) => MaskShape::Linear { x0, y0, x1: p[0], y1: p[1] },
                };
                self.settings.masks[idx].shape = new;
                self.edited();
            }
            return true;
        }
        hover.is_some()
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Open folder…").clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                self.open(&[d]);
            }
            if ui.button("Open files…").clicked()
                && let Some(f) = rfd::FileDialog::new()
                    .add_filter("Raw photos", crate::raw::RAW_EXTENSIONS)
                    .pick_files()
            {
                self.open(&f);
            }
            ui.separator();
            let n_rej = self.photos.iter().filter(|p| p.rejected).count();
            if ui
                .add_enabled(n_rej > 0, egui::Button::new(format!("Move {n_rej} rejected to \"{}\"", library::REJECTED_DIR)))
                .on_hover_text("Moves rejected raw files and their sidecars into a subfolder (nothing is deleted). Reject with X or right-click.")
                .clicked()
            {
                self.move_rejected();
            }
            ui.separator();
            ui.selectable_value(&mut self.fit, true, "Fit");
            if ui.selectable_value(&mut self.fit, false, "100%").clicked() {
                self.center = Vec2::splat(0.5);
            }
            ui.separator();
            ui.label("Display:");
            let label = if let Some(p) = &self.prefs.display_icc {
                p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            } else {
                self.prefs.display.name().to_string()
            };
            let mut changed = false;
            egui::ComboBox::from_id_salt("display").selected_text(label).show_ui(ui, |ui| {
                for s in [OutputSpace::Srgb, OutputSpace::DisplayP3, OutputSpace::AdobeRgb] {
                    if ui.selectable_label(self.prefs.display_icc.is_none() && self.prefs.display == s, s.name()).clicked() {
                        self.prefs.display = s;
                        self.prefs.display_icc = None;
                        changed = true;
                    }
                }
                if ui.button("Monitor ICC profile…").clicked()
                    && let Some(f) = rfd::FileDialog::new().add_filter("ICC profile", &["icc", "icm"]).pick_file()
                {
                    self.prefs.display_icc = Some(f);
                    changed = true;
                }
            });
            if changed {
                self.apply_display_prefs();
                self.prefs.save();
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let (Some(p), Some(src)) = (self.current_photo(), self.source()) {
                let m = &src.meta;
                let mut parts = vec![p.name.clone(), format!("{} {}", m.make, m.model)];
                if !m.lens.is_empty() {
                    parts.push(m.lens.clone());
                }
                if let Some(f) = m.focal_length {
                    parts.push(format!("{f:.0} mm"));
                }
                if let Some(a) = m.fnumber {
                    parts.push(format!("f/{a:.1}"));
                }
                if let Some((n, d)) = m.exposure_time {
                    parts.push(if n >= d { format!("{:.1}s", n as f32 / d as f32) } else { format!("1/{:.0}s", d as f32 / n as f32) });
                }
                if let Some(iso) = m.iso {
                    parts.push(format!("ISO {iso}"));
                }
                parts.push(format!("{}×{}", src.w, src.h));
                ui.label(parts.join("  ·  "));
                ui.separator();
                ui.weak(format!("render {:.0} ms", self.render_ms));
            } else if let Some(p) = self.current_photo() {
                ui.label(&p.name);
            }
            if !self.status.is_empty() {
                ui.separator();
                ui.colored_label(Color32::from_rgb(240, 200, 120), &self.status);
            }
            if let Some(job) = &self.export_job {
                ui.separator();
                let d = job.done.load(Ordering::Relaxed);
                ui.add(egui::ProgressBar::new(d as f32 / job.total.max(1) as f32).desired_width(160.0).text(format!("Export {d}/{}", job.total)));
            }
        });
    }

    fn poll_export(&mut self) {
        if let Some(job) = &self.export_job {
            while let Ok(e) = job.errors.try_recv() {
                self.status = e;
            }
            if job.done.load(Ordering::Relaxed) >= job.total {
                if self.status.is_empty() {
                    self.status = format!("Exported {} photo(s)", job.total);
                }
                self.export_job = None;
            }
        }
    }

    /// Starts a background export of the given photos (current settings are saved first).
    pub fn start_export(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        self.save_now();
        if paths.is_empty() || self.export_job.is_some() {
            return;
        }
        let done = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (etx, erx) = mpsc::channel();
        let total = paths.len();
        let gpu = self.gpu.clone();
        let opts = self.prefs.export.clone();
        let film = self.film.clone();
        let (d2, c2, ctx) = (done.clone(), cancel.clone(), ctx.clone());
        self.status.clear();
        std::thread::spawn(move || {
            let mut renderer = Renderer::new();
            let output = Arc::new(OutputTransform::standard(opts.space));
            for p in paths {
                if c2.load(Ordering::Relaxed) {
                    break;
                }
                if let Err(e) = crate::catch(|| export_one(&gpu, &mut renderer, &p, &opts, &output, film.clone())) {
                    let _ = etx.send(format!("{}: {e:#}", p.display()));
                }
                d2.fetch_add(1, Ordering::Relaxed);
                ctx.request_repaint();
            }
            d2.store(total, Ordering::Relaxed);
            ctx.request_repaint();
        });
        self.export_job = Some(ExportJob { total, done, cancel, errors: erx });
    }

    pub fn photo_paths(&self, include_rejected: bool) -> Vec<PathBuf> {
        self.photos.iter().filter(|p| include_rejected || !p.rejected).map(|p| p.path.clone()).collect()
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.current_photo().map(|p| p.path.clone())
    }
}

fn export_one(gpu: &Gpu, r: &mut Renderer, path: &Path, o: &ExportOptions, output: &Arc<OutputTransform>, film: Option<Arc<FilmLut>>) -> anyhow::Result<()> {
    let s = xmp::read(path)?.unwrap_or_default();
    let raw = crate::raw::decode(path)?;
    let src = render::load_source(gpu, &raw)?;
    drop(raw);
    let lens = LensCorrection::for_photo(&src.meta, &s.optics.lens_override);
    let film = match s.film {
        crate::settings::FilmProfile::None => None,
        _ => Some(film.unwrap_or_else(crate::film::gold200)),
    };
    let img = export::render_image(gpu, r, &src, &s, output.clone(), film, lens.as_ref(), o.long_edge)?;
    let out = export::output_path(path, o);
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    export::save(&out, &img, o, output, &src.meta)
}

impl eframe::App for LjosApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive_loads();
        self.poll_export();
        self.handle_keys(&ctx);
        if self.settings != self.saved && self.last_edit.elapsed() > Duration::from_millis(700) {
            self.save_now();
        } else if self.settings != self.saved {
            ctx.request_repaint_after(Duration::from_millis(750));
        }

        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::bottom("filmstrip").resizable(true).default_size(110.0).size_range(70.0..=260.0).show(ui, |ui| self.filmstrip(ui));
        egui::Panel::right("edit").resizable(true).default_size(340.0).min_size(300.0).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| panels::edit_panels(self, ui));
        });
        egui::CentralPanel::no_frame().show(ui, |ui| self.canvas(ui, frame));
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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1500.0, 950.0]).with_title("Ljós"),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    eframe::run_native(
        "Ljós",
        options,
        Box::new(move |cc| Ok(Box::new(LjosApp::new(cc, inputs).map_err(|e| e.to_string())?))),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}
