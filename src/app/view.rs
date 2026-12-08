//! The photo canvas: view (fit / zoom / pan), progressive rendering of what is visible,
//! and the on-image tools (crop, masks, white-balance eyedropper).
//!
//! Rendering. The pipeline renders the visible part of the photo at the displayed
//! scale `ps = min(zoom, 1)`, so a slider move only recomputes what is on screen.
//! While the user interacts, a quick render (processed at the display scale from the
//! mip chain) is shown; once things settle, a full-quality render (processed at full
//! resolution, then Lanczos-downscaled in linear light, exactly what an export of that
//! size contains) replaces it tile by tile in the background. Above 100 % the pixels
//! are magnified with nearest-neighbour filtering. When zoomed in, a whole-frame
//! render at the fit scale stays underneath, so panning never shows empty areas.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CursorIcon, Pos2, Rect, Sense, Stroke, Vec2};

use super::crop_tool::CropMode;
use super::{LjosApp, Tool, theme, widgets};
use crate::render::{self, Quality, RenderOpts, Source, Target};
use crate::settings::{Geometry, MaskShape, Settings, WbMode};

/// Long edge of the render the histogram is computed from.
const HIST_LONG: f32 = 512.0;

/// The resize cursor for a drag along a screen direction.
fn resize_cursor(d: Vec2) -> CursorIcon {
    let a = d.y.atan2(d.x).to_degrees().rem_euclid(180.0);
    match a {
        a if !(22.5..157.5).contains(&a) => CursorIcon::ResizeHorizontal,
        a if a < 67.5 => CursorIcon::ResizeNwSe,
        a if a < 112.5 => CursorIcon::ResizeVertical,
        _ => CursorIcon::ResizeNeSw,
    }
}

/// What a layer shows (any difference means it must be rendered again).
#[derive(Clone, PartialEq)]
struct ContentKey {
    path: std::path::PathBuf,
    settings: Settings,
    /// The speckle removal of the source image (it is demosaiced again when it changes).
    speckles: u32,
    display: u64,
    overlay: (u32, u32),
}

/// A rendered piece of the photo registered as an egui texture.
struct Layer {
    id: egui::TextureId,
    _tex: wgpu::Texture,
    view: wgpu::TextureView,
    key: ContentKey,
    /// Output px per full-resolution px.
    ps: f32,
    /// Whole frame at `ps`.
    frame: (u32, u32),
    /// The rendered rectangle (x, y, w, h) of the frame at `ps`.
    rect: [u32; 4],
    quality: Quality,
    filter: wgpu::FilterMode,
    /// The content generation the layer was rendered for (see `View::epoch`).
    epoch: u64,
}

impl Layer {
    fn covers(&self, r: [u32; 4]) -> bool {
        let a = self.rect;
        a[0] <= r[0] && a[1] <= r[1] && a[0] + a[2] >= r[0] + r[2] && a[1] + a[3] >= r[1] + r[3]
    }
    fn whole(&self) -> bool {
        self.rect == [0, 0, self.frame.0, self.frame.1]
    }
}

/// Screen <-> image mapping of the current frame.
pub struct FrameMap {
    /// The whole (cropped) frame on screen.
    pub img: Rect,
    w1: f32,
    h1: f32,
    w2o: [[f32; 3]; 2],
}

impl FrameMap {
    /// Screen position -> oriented px.
    pub fn to_ori(&self, pos: Pos2) -> [f32; 2] {
        let u = (pos - self.img.min) / self.img.size();
        render::apply_affine(&self.w2o, [u.x * self.w1, u.y * self.h1])
    }
    /// Oriented px -> screen position.
    pub fn to_screen(&self, p: [f32; 2]) -> Pos2 {
        let w = render::apply_affine(&render::invert_affine(&self.w2o), p);
        self.img.min + Vec2::new(w[0] / self.w1 * self.img.width(), w[1] / self.h1 * self.img.height())
    }
}

/// What is being dragged on the canvas.
#[derive(Clone, Debug)]
enum Drag {
    Pan,
    /// Mask handle: index of the mask, which handle, shape at drag start.
    Mask { idx: usize, handle: u8, base: MaskShape, start: [f32; 2] },
    /// Rectangle of a picker (white balance, HSL), from the press point.
    Pick { start: Pos2 },
    /// Perspective guide `idx`: one end (0, 1), or the whole guide (2) from `base`,
    /// grabbed at `start` (oriented px).
    Guide { idx: usize, end: u8, base: [f32; 4], start: [f32; 2] },
    /// A new perspective guide from `start` (oriented px).
    NewGuide { start: [f32; 2] },
}

/// The perspective tool's example lines on a photo without guides (normalized sensor
/// coordinates, like `Geometry::guides`): two verticals and two horizontals around the
/// middle, upright so that they change nothing until moved. Symmetric, so any
/// orientation shows the same layout.
pub const STARTER_GUIDES: [[f32; 4]; 4] = [[0.27, 0.32, 0.27, 0.68], [0.73, 0.32, 0.73, 0.68], [0.32, 0.27, 0.68, 0.27], [0.32, 0.73, 0.68, 0.73]];
/// Guide colors: vertical, horizontal.
const GUIDE_V: Color32 = Color32::from_rgb(110, 185, 255);
const GUIDE_H: Color32 = Color32::from_rgb(255, 170, 70);

/// GPU time the UI thread may wait for render tiles in one frame. Past it, the frame is
/// drawn and the work goes on in the next ones, so the controls never wait for a render.
const FRAME_BUDGET: Duration = Duration::from_millis(8);

/// Whether the job's last submission is done on the GPU, waiting at most `wait`.
fn gpu_done(gpu: &crate::gpu::Gpu, job: &render::Job, wait: Duration) -> bool {
    job.submitted.clone().is_none_or(|i| gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(i), timeout: Some(wait) }).is_ok())
}

/// A quick render for a layer.
struct Quick {
    job: render::Job,
    src: Arc<Source>,
    key: ContentKey,
    /// For the detail layer (else the whole-frame layer underneath).
    detail: bool,
    quality: Quality,
    /// The rectangle asked for (the job's own is clamped to the frame).
    want: [u32; 4],
    /// The content generation it renders.
    epoch: u64,
}

struct HistJob {
    key: ContentKey,
    buf: wgpu::Buffer,
    /// 0 pending, 1 mapped, 2 failed.
    state: Arc<std::sync::atomic::AtomicU8>,
}

pub struct View {
    pub fit: bool,
    /// Soft proof on a white page: white around the photo, and a zoom below fit
    /// (`framed`) that leaves a white border.
    pub proof: bool,
    /// The zoom that fits the photo inside the white border (soft proof only).
    pub framed: bool,
    /// Physical screen px per full-resolution image px.
    pub zoom: f32,
    /// Point of the frame (0..1) at the center of the canvas when zoomed.
    center: Vec2,
    /// Last zoom or pan change: re-rendering waits until the view stops moving.
    moved: Instant,
    fit_zoom: f32,
    detail: Option<Layer>,
    /// Whole frame at the fit scale, drawn under `detail` when zoomed in.
    base: Option<Layer>,
    job: Option<(render::Job, Arc<Source>, ContentKey)>,
    /// Quick render on its way to a layer, advanced a few tiles per frame.
    quick: Option<Quick>,
    pub hist: Option<Box<[u32; 1024]>>,
    hist_key: Option<ContentKey>,
    /// Histogram being computed on the GPU (read when its buffer is mapped).
    hist_job: Option<HistJob>,
    /// Small whole-frame renders for the histogram (own pool: other sizes than the view).
    hist_renderer: render::Renderer,
    drag: Option<Drag>,
    /// Content generation: goes up whenever what the canvas should show changes (an
    /// edit, an overlay, another photo). Only the layers of the newest generation among
    /// those kept are drawn, so a stale layer never shows next to or over a fresh one.
    epoch: u64,
    epoch_key: Option<ContentKey>,
    /// Since when the newest content doesn't cover the view (older content fills in).
    partial_since: Option<Instant>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            fit: true,
            proof: false,
            framed: false,
            zoom: 1.0,
            center: Vec2::splat(0.5),
            moved: Instant::now(),
            fit_zoom: 1.0,
            detail: None,
            base: None,
            job: None,
            quick: None,
            hist: None,
            hist_job: None,
            hist_key: None,
            hist_renderer: render::Renderer::new(),
            drag: None,
            epoch: 0,
            epoch_key: None,
            partial_since: None,
        }
    }
}

/// Physical px per full-resolution px a view below 100 % is rendered at: the zoom,
/// rounded down to 1/4096 so that small changes don't re-render, and so that the
/// render's size never exceeds the canvas at fit.
fn render_scale(zoom: f32) -> f32 {
    (zoom.min(1.0) * 4096.0).floor().max(1.0) / 4096.0
}

/// Share of the canvas's shorter side left white around the photo in a soft proof.
const PROOF_BORDER: f32 = 0.06;

impl View {
    /// Back to the whole photo (new photo, crop tool, Z from a zoom): fit, or inside
    /// the white border in a soft proof.
    pub fn reset(&mut self) {
        self.fit = !self.proof;
        self.framed = self.proof;
        self.center = Vec2::splat(0.5);
        self.moved = Instant::now();
        self.drag = None;
    }

    /// Fit: the photo as large as the canvas allows, no border.
    pub fn fit(&mut self) {
        self.reset();
        self.fit = true;
        self.framed = false;
    }

    /// Soft proof on white on or off. Turning it on zooms out to leave a white border;
    /// turning it off goes back to fit from a zoom that showed the border.
    pub fn set_proof(&mut self, on: bool) {
        self.proof = on;
        if on {
            self.reset();
        } else if self.framed || self.zoom < self.fit_zoom {
            self.fit();
        }
    }

    /// Forgets the renders (library changed).
    pub fn clear(&mut self) {
        self.reset();
        self.job = None;
        self.quick = None;
        self.hist = None;
        self.hist_key = None;
        self.hist_job = None;
    }

    /// A photo moved (its state changed): its renders stay valid.
    pub fn rename(&mut self, from: &std::path::Path, to: &std::path::Path) {
        for l in [&mut self.detail, &mut self.base].into_iter().flatten() {
            if l.key.path == from {
                l.key.path = to.to_path_buf();
            }
        }
        if let Some(k) = &mut self.hist_key
            && k.path == from
        {
            k.path = to.to_path_buf();
        }
    }

    /// 100 % around a frame point (0..1), or the center.
    pub fn set_100(&mut self, at: Option<Vec2>) {
        if let Some(a) = at {
            self.center = a;
        } else if self.fit {
            self.center = Vec2::splat(0.5);
        }
        self.fit = false;
        self.framed = false;
        self.zoom = 1.0;
        self.moved = Instant::now();
    }

    /// Fit (or the soft proof's border) -> 100 % (around a frame point); any zoom ->
    /// back to the whole photo.
    pub fn toggle_fit_100(&mut self, at: Option<Vec2>) {
        if self.fit || self.framed {
            self.set_100(at);
        } else {
            self.reset();
        }
    }

    /// Keeps the frame covering the canvas when it is larger than it.
    fn clamp_center(&mut self, view: Vec2, img: Vec2) {
        for (c, (v, i)) in [(&mut self.center.x, (view.x, img.x)), (&mut self.center.y, (view.y, img.y))] {
            let half = v / (2.0 * i);
            *c = if half >= 0.5 { 0.5 } else { c.clamp(half, 1.0 - half) };
        }
    }
}

/// Output-px rectangle (at a scale) of a normalized frame rectangle, padded.
fn px_rect(u: Rect, zw: u32, zh: u32, pad: f32) -> [u32; 4] {
    let x0 = ((u.min.x * zw as f32) - pad).floor().max(0.0) as u32;
    let y0 = ((u.min.y * zh as f32) - pad).floor().max(0.0) as u32;
    let x1 = ((u.max.x * zw as f32) + pad).ceil().min(zw as f32) as u32;
    let y1 = ((u.max.y * zh as f32) + pad).ceil().min(zh as f32) as u32;
    [x0.min(zw - 1), y0.min(zh - 1), (x1.max(x0 + 1) - x0).min(zw), (y1.max(y0 + 1) - y0).min(zh)]
}

impl LjosApp {
    /// Render settings for display: the crop tool shows the whole, unrotated frame
    /// (perspective-corrected), the perspective tool the photo as shot, uncropped.
    fn display_settings(&self) -> Settings {
        let mut rs = self.settings.clone();
        if self.tool.geometric() {
            rs.geometry = Geometry { quarter_turns: rs.geometry.quarter_turns, guides: rs.geometry.guides.clone(), ..Geometry::default() };
        } else if self.tool == Tool::Perspective {
            rs.geometry = Geometry { quarter_turns: rs.geometry.quarter_turns, ..Geometry::default() };
        }
        rs
    }

    fn overlay(&self) -> (u32, u32) {
        if self.tool.whole() {
            return (0, 0);
        }
        if let Some(a) = self.alt_view {
            return a;
        }
        if let Some(i) = self.hsl_show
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
        let [sh, hi] = self.clip_show;
        if sh || hi {
            return (7, sh as u32 | (hi as u32) << 1);
        }
        (0, 0)
    }

    /// Mask overlay index of mask `i` (masks are numbered among the enabled ones).
    pub fn mask_overlay_index(&self, i: usize) -> Option<(u32, u32)> {
        let m = self.settings.masks.get(i)?;
        m.enabled.then(|| (1, self.settings.masks[..i].iter().filter(|m| m.enabled).count() as u32))
    }

    /// Renders `rect` of the frame at `ps` into a layer slot (texture ids are reused).
    #[allow(clippy::too_many_arguments)]
    /// Starts a quick render for a layer (see `advance_quick`).
    #[allow(clippy::too_many_arguments)]
    fn start_quick(&mut self, detail: bool, src: &Arc<Source>, rs: &Settings, key: &ContentKey, ps: f32, rect: [u32; 4], quality: Quality) {
        let film = self.film_lut();
        let opts = RenderOpts { scale: ps, quality, target: Target::Display, output: self.display.clone(), overlay: key.overlay, film };
        let job = self.renderer.begin(&self.gpu, src, rs, &opts, self.lens.as_ref(), Some(rect));
        self.view.quick = Some(Quick { job, src: src.clone(), key: key.clone(), detail, quality, want: rect, epoch: self.view.epoch });
    }

    /// Advances the quick render within the frame budget: a tile is submitted only once
    /// the one before is done, so at most one tile is queued ahead of the UI's own
    /// drawing. Returns true when the render was finished (and shown) this frame.
    fn advance_quick(&mut self, wrs: &eframe::egui_wgpu::RenderState) -> bool {
        let t0 = Instant::now();
        loop {
            let Some(q) = &mut self.view.quick else { return false };
            if !gpu_done(&self.gpu, &q.job, FRAME_BUDGET.saturating_sub(t0.elapsed())) {
                // Still running: the next frame checks again.
                self.ctx.request_repaint();
                return false;
            }
            if q.job.done() {
                let q = self.view.quick.take().unwrap();
                let frame = render::output_size(&q.src, &q.job.settings, q.job.opts.scale);
                let (ps, rect) = (q.job.opts.scale, q.job.rect);
                self.set_layer(wrs, q.detail, q.job.texture, q.key, ps, frame, rect, q.quality, q.epoch);
                self.ctx.request_repaint();
                return true;
            }
            if t0.elapsed() >= FRAME_BUDGET {
                self.ctx.request_repaint();
                return false;
            }
            let (src, job) = (q.src.clone(), &mut q.job);
            self.renderer.step(&self.gpu, &src, job);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn set_layer(
        &mut self,
        wrs: &eframe::egui_wgpu::RenderState,
        detail: bool,
        tex: wgpu::Texture,
        key: ContentKey,
        ps: f32,
        frame: (u32, u32),
        rect: [u32; 4],
        quality: Quality,
        epoch: u64,
    ) {
        // egui composites in gamma space: it wants the already encoded values as they are.
        let view = tex.create_view(&wgpu::TextureViewDescriptor { usage: Some(wgpu::TextureUsages::TEXTURE_BINDING), ..Default::default() });
        let filter = wgpu::FilterMode::Linear;
        let slot = if detail { &mut self.view.detail } else { &mut self.view.base };
        let mut r = wrs.renderer.write();
        let id = match slot.take() {
            Some(old) => {
                r.update_egui_texture_from_wgpu_texture(&wrs.device, &view, filter, old.id);
                old.id
            }
            None => r.register_native_texture(&wrs.device, &view, filter),
        };
        *slot = Some(Layer { id, _tex: tex, view, key, ps, frame, rect, quality, filter, epoch });
    }

    /// Histogram of the photo as edited (crop included, no overlay), from a small
    /// quick render of the whole frame. It does not depend on the zoom or on the
    /// progressive refinement, so it follows every edit and never jumps after. The UI
    /// never waits for it: the result is read when the GPU is done, and the next one
    /// starts then, from the settings of that moment.
    fn update_histogram(&mut self, src: &Source, path: &std::path::Path) {
        use std::sync::atomic::Ordering;
        let _ = self.gpu.device.poll(wgpu::PollType::Poll);
        if let Some(h) = &self.view.hist_job {
            match h.state.load(Ordering::Acquire) {
                0 => {
                    self.ctx.request_repaint();
                    return;
                }
                1 => {
                    let h = self.view.hist_job.take().unwrap();
                    let data = h.buf.slice(..).get_mapped_range().map(|d| render::histogram_parse(&d));
                    h.buf.unmap();
                    match data {
                        Ok(d) => self.view.hist = Some(Box::new(d)),
                        Err(e) => log::warn!("histogram: {e}"),
                    }
                    self.view.hist_key = Some(h.key);
                    // The panel was drawn before the canvas this frame: show it next frame.
                    self.ctx.request_repaint();
                }
                _ => {
                    let h = self.view.hist_job.take().unwrap();
                    log::warn!("histogram: buffer mapping failed");
                    self.view.hist_key = Some(h.key);
                }
            }
        }
        let key = ContentKey { path: path.to_path_buf(), settings: self.settings.clone(), speckles: src.speckles.to_bits(), display: self.display_id, overlay: (0, 0) };
        if self.view.hist_key.as_ref() == Some(&key) {
            return;
        }
        let (w1, h1) = render::output_size(src, &self.settings, 1.0);
        let ps = (HIST_LONG / w1.max(h1) as f32).min(1.0);
        let film = self.film_lut();
        let opts = RenderOpts { scale: ps, quality: Quality::Fast, target: Target::Display, output: self.display.clone(), overlay: (0, 0), film };
        let gpu = self.gpu.clone();
        let (s, lens) = (self.settings.clone(), self.lens.clone());
        let r = &mut self.view.hist_renderer;
        match crate::catch(|| {
            let out = r.render(&gpu, src, &s, &opts, lens.as_ref(), None);
            Ok(render::histogram_submit(&gpu, &out.view, out.w, out.h))
        }) {
            Ok(buf) => {
                let state = Arc::new(std::sync::atomic::AtomicU8::new(0));
                let st = state.clone();
                buf.slice(..).map_async(wgpu::MapMode::Read, move |r| st.store(if r.is_ok() { 1 } else { 2 }, Ordering::Release));
                self.view.hist_job = Some(HistJob { key, buf, state });
                self.ctx.request_repaint();
            }
            Err(e) => {
                log::warn!("histogram: {e:#}");
                self.view.hist_key = Some(key);
            }
        }
    }

    /// Brings the layers up to date for the current view; called once per frame.
    #[allow(clippy::too_many_arguments)]
    fn schedule(&mut self, frame: &mut eframe::Frame, src: &Arc<Source>, rs: &Settings, key: ContentKey, img: Rect, canvas: Rect, ppp: f32) {
        let Some(wrs) = frame.wgpu_render_state() else { return };
        let wrs = wrs.clone();
        let ctx = self.ctx.clone();
        if self.view.epoch_key.as_ref() != Some(&key) {
            self.view.epoch += 1;
            self.view.epoch_key = Some(key.clone());
        }
        let ps = render_scale(self.view.zoom);
        let (zw, zh) = render::output_size(src, rs, ps);
        let want = if self.view.fit {
            [0, 0, zw, zh]
        } else {
            let vis = canvas.intersect(img);
            let u = Rect::from_min_max(
                ((vis.min - img.min) / img.size()).to_pos2(),
                ((vis.max - img.min) / img.size()).to_pos2(),
            );
            // A margin so that small pans need no new render.
            px_rect(u, zw, zh, 0.12 * canvas.width().max(canvas.height()) * ppp)
        };
        let since_edit = self.last_edit.elapsed();
        let interacting = ctx.input(|i| i.pointer.any_down()) || since_edit < Duration::from_millis(250);
        if since_edit < Duration::from_millis(250) {
            // Come back when the edit has settled, to start the full-quality render.
            ctx.request_repaint_after(Duration::from_millis(260) - since_edit);
        }
        let moving = self.view.moved.elapsed() < Duration::from_millis(140);
        let full_now = ps >= 0.999;

        // Leaving fit: the fit render becomes the whole-frame layer underneath. The old
        // layer underneath is dropped, not put on top: it may show an older edit.
        let fit_ps = render_scale(self.view.fit_zoom);
        // (In a soft proof the whole-frame render may be the one inside the border.)
        if !self.view.fit && !self.view.framed && self.view.detail.as_ref().is_some_and(|d| d.whole() && d.key.path == key.path && d.ps <= fit_ps + 1e-6 && (d.ps - ps).abs() > 1e-6) {
            let stale_base = self.view.base.as_ref().is_none_or(|b| b.key != key || !b.whole());
            if stale_base {
                let old = std::mem::replace(&mut self.view.base, self.view.detail.take());
                if let Some(l) = old {
                    wrs.renderer.write().free_texture(&l.id);
                }
            }
        }

        // Back at fit: the whole-frame layer kept underneath is the fit render.
        if self.view.fit
            && self.view.detail.as_ref().is_none_or(|d| !d.whole() || (d.ps - ps).abs() > 1e-6)
            && self.view.base.as_ref().is_some_and(|b| b.whole() && b.key == key && (b.ps - ps).abs() < 1e-6)
        {
            std::mem::swap(&mut self.view.detail, &mut self.view.base);
        }
        // A quick render keeps going through content changes (it is shown, then the next
        // one starts from the settings of that moment), so a slider drag shows a steady
        // stream of renders. A change of photo or view geometry makes it useless.
        let geom_ok = |q: &Quick| q.key.path == key.path && (q.job.opts.scale - ps).abs() < 1e-6 && q.want == want;
        if self.view.quick.as_ref().is_some_and(|q| q.detail && !geom_ok(q)) || self.view.quick.as_ref().is_some_and(|q| q.key.path != key.path) {
            self.view.quick = None;
        }
        if self.view.quick.is_some() && self.advance_quick(&wrs) {
            // One render per frame at most: the next starts on the next frame.
            return;
        }
        let d_content = self.view.detail.as_ref().is_some_and(|d| d.key == key);
        // Zoomed in, the whole-frame layer underneath shows around the detail while
        // panning: it is brought up to date (a quick, small render) before the slow
        // full-quality refinement.
        let base_stale = !self.view.fit && self.view.base.as_ref().is_none_or(|b| b.key != key || (b.ps - self.view.fit_zoom).abs() > 0.25 * self.view.fit_zoom);
        let d_geom = self.view.detail.as_ref().is_some_and(|d| (d.ps - ps).abs() < 1e-6 && d.covers(want));
        if !(d_content && d_geom) {
            // A view-only change waits for the view to stop moving (the old render is
            // shown scaled meanwhile).
            let wait = d_content && moving && self.view.detail.is_some();
            if wait {
                ctx.request_repaint_after(Duration::from_millis(60));
            } else if self.view.quick.is_none() {
                self.view.job = None;
                let q = if full_now { Quality::Full } else { Quality::Fast };
                self.start_quick(true, src, rs, &key, ps, want, q);
                self.advance_quick(&wrs);
            }
        } else if self.view.quick.is_none() && let Some((dps, rect)) = self.view.detail.as_ref().map(|d| (d.ps, d.rect))
            && self.view.detail.as_ref().is_some_and(|d| d.quality == Quality::Fast)
            && !interacting
            && !fast_preview()
            && !base_stale
            && self.view.job.as_ref().is_none_or(|(j, _, k)| *k != key || j.rect != rect || (j.opts.scale - dps).abs() > 1e-6)
        {
            // Settled: refine to full quality in the background, one tile per frame.
            let film = self.film_lut();
            let opts = RenderOpts { scale: dps, quality: Quality::Full, target: Target::Display, output: self.display.clone(), overlay: key.overlay, film };
            let job = self.renderer.begin(&self.gpu, src, rs, &opts, self.lens.as_ref(), Some(rect));
            self.view.job = Some((job, src.clone(), key.clone()));
            ctx.request_repaint();
        }

        // Advance the full-quality job, pausing while the user scrolls or drags something
        // (a tile can take a while on a slow GPU, and the frame waits for it).
        let busy = ctx.input(|i| i.pointer.any_down() || i.smooth_scroll_delta != Vec2::ZERO);
        if let Some((job, jsrc, jkey)) = &mut self.view.job {
            if *jkey != key || self.view.detail.as_ref().is_none_or(|d| d.rect != job.rect) {
                self.view.job = None;
            } else if busy {
                ctx.request_repaint_after(Duration::from_millis(100));
            } else if !gpu_done(&self.gpu, job, Duration::ZERO) {
                // One tile at a time on the GPU, so the UI's drawing never queues behind more.
                ctx.request_repaint_after(Duration::from_millis(15));
            } else if self.renderer.step(&self.gpu, jsrc, job) {
                let (job, jsrc, jkey) = self.view.job.take().unwrap();
                let frame = render::output_size(&jsrc, &job.settings, job.opts.scale);
                let (ps, rect) = (job.opts.scale, job.rect);
                // (The job is dropped as soon as the content changes: it is current.)
                let epoch = self.view.epoch;
                self.set_layer(&wrs, true, job.texture, jkey, ps, frame, rect, Quality::Full, epoch);
                self.renderer.pool.clear();
                ctx.request_repaint();
            } else {
                ctx.request_repaint();
            }
        }

        // Refresh the whole-frame layer under a zoomed view as soon as the detail shows
        // the edit (unless a drag is still producing edits): zooming out then finds the
        // whole photo already up to date. It doesn't depend on the view, so it needn't
        // wait for the view to stop moving.
        if !self.view.fit
            && self.view.job.is_none()
            && self.view.quick.is_none()
            && !ctx.input(|i| i.pointer.any_down())
            && d_content
            && base_stale
        {
            let (fw, fh) = render::output_size(src, rs, fit_ps);
            self.start_quick(false, src, rs, &key, fit_ps, [0, 0, fw, fh], Quality::Fast);
            self.advance_quick(&wrs);
        }
    }

    /// Work on the photo is under way or due: loading, a quick render, the full-quality
    /// refinement, the histogram (the test map's "render" state).
    pub(super) fn rendering(&self) -> bool {
        let v = &self.view;
        !self.loading.is_empty()
            || v.quick.is_some()
            || v.job.is_some()
            || v.hist_job.is_some()
            || (v.detail.as_ref().is_some_and(|d| d.quality == Quality::Fast) && !fast_preview())
            || self.last_edit.elapsed() < Duration::from_millis(300)
    }

    pub(super) fn canvas(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let avail = ui.available_rect_before_wrap();
        let ppp = ui.ctx().pixels_per_point();
        let resp = ui.allocate_rect(avail, Sense::click_and_drag());
        let proof = self.view.proof && self.current.is_some() && !self.tool.geometric();
        ui.painter().rect_filled(avail, 0.0, if proof { Color32::WHITE } else { theme::CANVAS });
        if self.opening() {
            // A folder is being read.
            let sp = Rect::from_center_size(avail.center(), Vec2::splat(28.0));
            ui.put(sp, egui::Spinner::new().size(28.0).color(theme::ACCENT));
            ui.painter().text(avail.center() + Vec2::new(0.0, 34.0), egui::Align2::CENTER_CENTER, "Reading the folder", egui::FontId::proportional(13.0), theme::TEXT_WEAK);
            widgets::mark_text(ui, "canvas:opening", sp, "opening");
            return;
        }
        if self.current.is_none() && !self.photos.is_empty() {
            // The filter hides every photo.
            let t = "No photos here. Choose another filter above the filmstrip.";
            ui.painter().text(avail.center(), egui::Align2::CENTER_CENTER, t, egui::FontId::proportional(14.0), theme::TEXT_WEAK);
            return;
        }
        if self.current.is_none() {
            let p = ui.painter();
            if let Some(l) = &self.logo {
                let r = Rect::from_center_size(avail.center() - Vec2::new(0.0, 40.0), Vec2::splat(120.0));
                p.image(l.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::from_white_alpha(200));
            }
            p.text(
                avail.center() + Vec2::new(0.0, 50.0),
                egui::Align2::CENTER_CENTER,
                format!("{}  Open a folder of raw photos", egui_phosphor::regular::FOLDER_OPEN),
                egui::FontId::proportional(15.0),
                theme::TEXT_WEAK,
            );
            if resp.clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                self.open(&[d]);
            }
            return;
        }
        let path = self.current_path().unwrap();
        if let Some(e) = self.load_errors.get(&path) {
            ui.painter().text(avail.center(), egui::Align2::CENTER_CENTER, format!("{}  {e}", egui_phosphor::regular::WARNING), egui::FontId::proportional(14.0), Color32::LIGHT_RED);
            return;
        }
        let margin = 0.0;
        let canvas = avail.shrink(margin);
        if canvas.width() < 16.0 || canvas.height() < 16.0 {
            return;
        }
        let Some(src) = self.source() else {
            // Loading: the thumbnail stands in.
            if let Some(t) = self.current_photo().and_then(|p| p.thumb.clone()) {
                let ts = t.resolution_vec2();
                let s = (canvas.width() / ts.x).min(canvas.height() / ts.y);
                let r = Rect::from_center_size(canvas.center(), ts * s);
                ui.painter().image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::from_gray(150));
            }
            let sp = Rect::from_center_size(canvas.center(), Vec2::splat(28.0));
            ui.put(sp, egui::Spinner::new().size(28.0).color(theme::ACCENT));
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            return;
        };
        self.update_lens(&src);
        if self.tool.geometric() {
            self.view.fit = true;
            self.view.framed = false;
        }
        let rs = self.display_settings();
        let (w1, h1) = render::output_size(&src, &rs, 1.0);
        let (w1f, h1f) = (w1 as f32, h1 as f32);

        // View: fit zoom, wheel zoom about the pointer, pan.
        let fit_zoom = ((canvas.width() * ppp / w1f).min(canvas.height() * ppp / h1f)).min(1.0);
        if (fit_zoom - self.view.fit_zoom).abs() > 1e-4 * fit_zoom {
            self.view.fit_zoom = fit_zoom;
            self.view.moved = Instant::now();
        }
        // Soft proof: the photo inside a white border; the zoom may go down to it.
        let proof_zoom = if self.view.proof {
            let c = canvas.shrink(PROOF_BORDER * canvas.width().min(canvas.height()));
            ((c.width() * ppp / w1f).min(c.height() * ppp / h1f)).min(fit_zoom)
        } else {
            fit_zoom
        };
        if !self.view.proof {
            self.view.framed = false;
        }
        if self.view.fit {
            self.view.zoom = fit_zoom;
            self.view.center = Vec2::splat(0.5);
        } else if self.view.framed {
            self.view.zoom = proof_zoom;
            self.view.center = Vec2::splat(0.5);
        }
        let img_size = |z: f32| Vec2::new(w1f, h1f) * z / ppp;
        if resp.hovered() && !self.tool.geometric() {
            let (scroll, zd, pos) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.pointer.hover_pos()));
            let f = zd * (scroll * 0.0035).exp();
            if (f - 1.0).abs() > 1e-4
                && let Some(pos) = pos
            {
                let size0 = img_size(self.view.zoom);
                let min0 = canvas.center() - self.view.center * size0;
                let u = (pos - min0) / size0;
                let z = (self.view.zoom * f).clamp(proof_zoom, 16.0);
                if z <= proof_zoom * 1.0001 {
                    self.view.reset();
                } else {
                    let size1 = img_size(z);
                    let min1 = pos - u * size1;
                    self.view.fit = false;
                    self.view.framed = false;
                    self.view.zoom = z;
                    self.view.center = (canvas.center() - min1) / size1;
                    self.view.moved = Instant::now();
                }
                ui.ctx().input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            }
        }
        // Below 100 % the render is drawn pixel for pixel: the frame is exactly the
        // render's size (a fraction of a pixel off would resample it, softly).
        let size = if self.view.zoom < 1.0 {
            let (zw, zh) = render::output_size(&src, &rs, render_scale(self.view.zoom));
            Vec2::new(zw as f32, zh as f32) / ppp
        } else {
            img_size(self.view.zoom)
        };
        self.view.clamp_center(canvas.size(), size);
        let mut min = canvas.center() - self.view.center * size;
        // Whole physical pixels: 1:1 renders stay sharp.
        min = Pos2::new((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        let img = Rect::from_min_size(min, size);

        let key = ContentKey { path: path.clone(), settings: rs.clone(), speckles: src.speckles.to_bits(), display: self.display_id, overlay: self.overlay() };
        self.schedule(frame, &src, &rs, key.clone(), img, canvas, ppp);
        self.update_histogram(&src, &path);

        // Crop and straighten: the tool draws the whole photo turned under an upright
        // crop (no re-render while turning) and edits the geometry.
        if self.tool.geometric() {
            let layer = self.view.detail.as_ref().filter(|d| d.key == key && d.whole()).map(|d| d.id);
            match layer {
                Some(id) => {
                    let (ow, oh) = src.oriented_size(self.settings.geometry.quarter_turns);
                    let mode = if self.tool == Tool::Straighten { CropMode::Straighten } else { CropMode::Crop };
                    self.crop.show(ui, &resp, avail, id, ow as f32, oh as f32, mode, &mut self.settings.geometry);
                }
                None => {
                    let sp = Rect::from_center_size(canvas.center(), Vec2::splat(28.0));
                    ui.put(sp, egui::Spinner::new().size(28.0).color(theme::ACCENT));
                }
            }
            return;
        }

        // Draw: whole frame underneath when zoomed, then the detailed render.
        let painter = ui.painter_at(avail);
        let nearest = self.view.zoom > 1.0001;
        let wrs = frame.wgpu_render_state().cloned();
        // The newest content kept is drawn, and only it while it covers the visible part
        // of the photo: an older edit never shows next to or over a newer one. When it
        // doesn't (zoomed in, edited, zoomed out before the whole photo was rendered
        // again), the older whole photo fills in underneath, never a lone rectangle; if
        // that lasts, the photo dims and a spinner shows until the new render covers it.
        let screen_rect = |l: &Layer| {
            let (fw, fh) = (l.frame.0 as f32, l.frame.1 as f32);
            Rect::from_min_size(
                img.min + Vec2::new(l.rect[0] as f32 / fw * img.width(), l.rect[1] as f32 / fh * img.height()),
                Vec2::new(l.rect[2] as f32 / fw * img.width(), l.rect[3] as f32 / fh * img.height()),
            )
        };
        let usable = |l: &Layer, detail: bool| l.key.path == path && (detail || l.whole());
        let newest = [(&self.view.base, false), (&self.view.detail, true)]
            .into_iter()
            .filter_map(|(l, d)| l.as_ref().filter(|l| usable(l, d)))
            .max_by_key(|l| l.epoch)
            .map(|l| l.key.clone());
        let vis = canvas.intersect(img);
        let covered = [(&self.view.base, false), (&self.view.detail, true)]
            .into_iter()
            .filter_map(|(l, d)| l.as_ref().filter(|l| usable(l, d) && newest.as_ref() == Some(&l.key)))
            .any(|l| screen_rect(l).expand(0.5).contains_rect(vis));
        let partial = if covered {
            self.view.partial_since = None;
            false
        } else {
            let since = *self.view.partial_since.get_or_insert_with(Instant::now);
            ui.ctx().request_repaint_after(Duration::from_millis(50));
            since.elapsed() > Duration::from_millis(200)
        };
        let dim = ui.ctx().animate_bool_with_time(egui::Id::unique("canvas dim"), partial, 0.15);
        let tint = Color32::from_gray((255.0 - 85.0 * dim).round() as u8);
        for detail in [false, true] {
            let slot = if detail { &mut self.view.detail } else { &mut self.view.base };
            let Some(l) = slot else { continue };
            // The whole-frame layer stays underneath at any zoom: zooming out never
            // shows only the piece that was rendered for the zoomed view.
            if !usable(l, detail) || (covered && newest.as_ref() != Some(&l.key)) {
                continue;
            }
            // An older detail never goes over the newest whole photo.
            if !covered && detail && newest.as_ref() != Some(&l.key) {
                continue;
            }
            let filter = if nearest && detail && l.ps >= 0.999 { wgpu::FilterMode::Nearest } else { wgpu::FilterMode::Linear };
            if filter != l.filter
                && let Some(wrs) = &wrs
            {
                wrs.renderer.write().update_egui_texture_from_wgpu_texture(&wrs.device, &l.view, filter, l.id);
                l.filter = filter;
            }
            let r = screen_rect(l);
            painter.image(l.id, r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
        }
        if partial {
            let sp = Rect::from_center_size(canvas.center(), Vec2::splat(28.0));
            ui.put(sp, egui::Spinner::new().size(28.0).color(theme::ACCENT));
        }
        if self.view.detail.as_ref().is_none_or(|d| d.key.path != path) {
            return;
        }

        let map = FrameMap { img, w1: w1f, h1: h1f, w2o: render::out_to_ori_affine(&src, &rs, w1, h1) };
        let (ow, oh) = src.oriented_size(self.settings.geometry.quarter_turns);
        let (ow, oh) = (ow as f32, oh as f32);
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());

        match self.tool {
            Tool::Crop | Tool::Straighten => {}
            Tool::Perspective => self.guides_overlay(ui, &resp, &painter, &map, &src),
            Tool::WbPicker | Tool::HslPicker => {
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                }
                let origin = ui.input(|i| i.pointer.press_origin());
                if resp.drag_started()
                    && let Some(o) = origin
                {
                    self.view.drag = Some(Drag::Pick { start: o });
                }
                let mut picked = None;
                if let Some(Drag::Pick { start }) = self.view.drag.clone()
                    && let Some(pos) = pointer
                {
                    let r = Rect::from_two_pos(start, pos).intersect(img);
                    painter.rect_filled(r, 0.0, Color32::from_white_alpha(18));
                    painter.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::BLACK), egui::StrokeKind::Outside);
                    painter.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::WHITE), egui::StrokeKind::Inside);
                    if resp.drag_stopped() {
                        picked = Some(r);
                    }
                } else if let Some(pos) = pointer {
                    painter.circle_stroke(pos, 7.0, Stroke::new(1.5, Color32::WHITE));
                    painter.circle_stroke(pos, 8.5, Stroke::new(1.0, Color32::BLACK));
                }
                if resp.clicked()
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    picked = Some(Rect::from_center_size(pos, Vec2::splat(9.0)).intersect(img));
                }
                if let Some(r) = picked.filter(|r| r.is_positive()) {
                    if self.tool == Tool::WbPicker {
                        self.pick_white(&src, &map, r);
                    } else {
                        let u = Rect::from_min_max(((r.min - img.min) / img.size()).to_pos2(), ((r.max - img.min) / img.size()).to_pos2());
                        self.pick_hsl(&src, u);
                    }
                }
            }
            Tool::None => {
                let mask_hit = self.mask_overlay(ui, &resp, &painter, &map, ow, oh);
                if !mask_hit {
                    let pannable = size.x > canvas.width() + 0.5 || size.y > canvas.height() + 0.5;
                    if pannable && resp.hovered() {
                        ui.ctx().set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
                    }
                    // Click: fit <-> 100 % around the clicked point; drag pans.
                    if resp.clicked()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        let u = (pos - img.min) / img.size();
                        self.view.toggle_fit_100(Some(Vec2::new(u.x.clamp(0.0, 1.0), u.y.clamp(0.0, 1.0))));
                    }
                    if resp.drag_started() && pannable {
                        self.view.drag = Some(Drag::Pan);
                    }
                    if matches!(self.view.drag, Some(Drag::Pan)) && resp.dragged() {
                        self.view.center -= resp.drag_delta() / img.size();
                        self.view.moved = Instant::now();
                    }
                }
            }
        }
        if resp.drag_stopped() {
            self.view.drag = None;
        }
    }

    /// Perspective tool: draws the guides on the uncorrected photo and edits them (drag
    /// to draw, drag an end or the line to move it, double-click or Delete to remove).
    /// A photo without guides starts with four example lines (`guide_hints`), which become
    /// guides when dragged; the correction and its crop show once the tool is closed.
    fn guides_overlay(&mut self, ui: &mut egui::Ui, resp: &egui::Response, painter: &egui::Painter, map: &FrameMap, src: &Source) {
        let (ow, oh) = src.oriented_size(self.settings.geometry.quarter_turns);
        let (ow, oh) = (ow as f32, oh as f32);
        let path = self.current_path();
        if self.guide_hints_for != path {
            self.guide_hints_for = path;
            self.guide_hints = if self.settings.geometry.guides.is_empty() { STARTER_GUIDES.to_vec() } else { Vec::new() };
        }
        // Guides, then the example lines, in oriented px.
        let oriented = |app: &Self| -> (Vec<[f32; 4]>, usize) {
            let mut s = app.settings.clone();
            let n = s.geometry.guides.len();
            s.geometry.guides.extend_from_slice(&app.guide_hints);
            (render::guides_oriented(src, &s).iter().map(|g| g.map(|x| x as f32)).collect(), n)
        };
        let (guides, nreal) = oriented(self);
        let clamp = |p: [f32; 2]| [p[0].clamp(0.0, ow), p[1].clamp(0.0, oh)];

        // Hit test: an end within 9 px, else the line within 6 px.
        let hit = |pos: Pos2| -> Option<(usize, u8)> {
            let mut best: Option<(usize, u8, f32)> = None;
            for (i, g) in guides.iter().enumerate() {
                let (a, b) = (map.to_screen([g[0], g[1]]), map.to_screen([g[2], g[3]]));
                for (e, p) in [(0u8, a), (1u8, b)] {
                    let d = p.distance(pos);
                    if d < 9.0 && best.is_none_or(|x| x.2 > d) {
                        best = Some((i, e, d));
                    }
                }
                if best.is_none() {
                    let ab = b - a;
                    let t = ((pos - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
                    let d = (a + ab * t).distance(pos);
                    if d < 6.0 {
                        best = Some((i, 2, d + 9.0));
                    }
                }
            }
            best.map(|(i, e, _)| (i, e))
        };
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());
        let origin = ui.input(|i| i.pointer.press_origin());
        if resp.drag_started()
            && let Some(o) = origin
        {
            let start = clamp(map.to_ori(o));
            self.view.drag = match hit(o) {
                Some((hi, end)) => {
                    // Dragging an example line makes it a guide (the last one).
                    let idx = if hi >= nreal {
                        let h = self.guide_hints.remove(hi - nreal);
                        self.settings.geometry.guides.push(h);
                        self.settings.geometry.guides.len() - 1
                    } else {
                        hi
                    };
                    Some(Drag::Guide { idx, end, base: guides[hi], start })
                }
                None if nreal < 4 => Some(Drag::NewGuide { start }),
                None => None,
            };
        }
        let mut new_line = None;
        if let Some(pos) = pointer
            && resp.dragged()
        {
            let q = clamp(map.to_ori(pos));
            match self.view.drag.clone() {
                Some(Drag::Guide { idx, end, base, start }) if idx < self.settings.geometry.guides.len() => {
                    let mut g = base;
                    match end {
                        0 => (g[0], g[1]) = (q[0], q[1]),
                        1 => (g[2], g[3]) = (q[0], q[1]),
                        _ => {
                            // Move the whole line, keeping both ends on the photo.
                            let (mut dx, mut dy) = (q[0] - start[0], q[1] - start[1]);
                            dx = dx.clamp(-g[0].min(g[2]), ow - g[0].max(g[2]));
                            dy = dy.clamp(-g[1].min(g[3]), oh - g[1].max(g[3]));
                            g = [g[0] + dx, g[1] + dy, g[2] + dx, g[3] + dy];
                        }
                    }
                    self.settings.geometry.guides[idx] = render::guide_from_oriented(src, &self.settings, g);
                }
                Some(Drag::NewGuide { start }) => new_line = Some([start[0], start[1], q[0], q[1]]),
                _ => {}
            }
        }
        if resp.drag_stopped()
            && let (Some(Drag::NewGuide { start }), Some(pos)) = (self.view.drag.clone(), pointer)
        {
            let q = clamp(map.to_ori(pos));
            if map.to_screen(start).distance(map.to_screen(q)) > 12.0 {
                let g = [start[0], start[1], q[0], q[1]];
                self.settings.geometry.guides.push(render::guide_from_oriented(src, &self.settings, g));
                // A drawn line replaces an example line of its kind; never more than four.
                let vertical = crate::perspective::is_vertical(g.map(|x| x as f64));
                if let Some(i) = self.guide_hints.iter().position(|h| crate::perspective::is_vertical(h.map(|x| x as f64)) == vertical) {
                    self.guide_hints.remove(i);
                }
                let room = 4usize.saturating_sub(self.settings.geometry.guides.len());
                self.guide_hints.truncate(room);
            }
        }
        // Remove: double-click a line, or Delete / Backspace over it.
        let hovered = pointer.and_then(hit);
        let del = ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace));
        if let Some((i, _)) = hovered
            && (resp.double_clicked() || (del && resp.hovered()))
            && self.view.drag.is_none()
        {
            if i < nreal {
                self.settings.geometry.guides.remove(i);
            } else if i - nreal < self.guide_hints.len() {
                self.guide_hints.remove(i - nreal);
            }
        }
        if resp.hovered() || resp.dragged() {
            let icon = match (&self.view.drag, hovered) {
                (Some(Drag::Guide { end: 2, .. }), _) if resp.dragged() => CursorIcon::Grabbing,
                (Some(Drag::Guide { .. }), _) if resp.dragged() => CursorIcon::Crosshair,
                (_, Some((_, 2))) => CursorIcon::Grab,
                (_, Some(_)) => CursorIcon::Move,
                _ => CursorIcon::Crosshair,
            };
            ui.ctx().set_cursor_icon(icon);
        }

        // Vertical guides blue, horizontal orange. A kind with fewer than two guides is
        // not used yet, so it is drawn faint; example lines are dashed.
        let (guides, nreal) = oriented(self);
        let vert = |g: &[f32; 4]| crate::perspective::is_vertical(g.map(|x| x as f64));
        let nv = guides[..nreal].iter().filter(|g| vert(g)).count();
        let nh = nreal - nv;
        let draw = |g: [f32; 4], used: bool, hint: bool, active: bool| {
            let (a, b) = (map.to_screen([g[0], g[1]]), map.to_screen([g[2], g[3]]));
            let col = if vert(&g) { GUIDE_V } else { GUIDE_H };
            let col = if used { col } else { col.gamma_multiply(0.6) };
            let shadow = Stroke::new(3.0, Color32::from_black_alpha(140));
            if hint {
                painter.extend(egui::Shape::dashed_line(&[a, b], shadow, 7.0, 5.0));
                painter.extend(egui::Shape::dashed_line(&[a, b], Stroke::new(1.5, col), 7.0, 5.0));
            } else {
                painter.line_segment([a, b], shadow);
                painter.line_segment([a, b], Stroke::new(1.5, col));
            }
            widgets::handle(painter, a, active);
            widgets::handle(painter, b, active);
        };
        for (i, g) in guides.iter().enumerate() {
            let used = i < nreal && if vert(g) { nv >= 2 } else { nh >= 2 };
            draw(*g, used, i >= nreal, hovered.is_some_and(|h| h.0 == i));
        }
        if let Some(g) = new_line {
            draw(g, true, false, true);
        }
        for (i, g) in guides.iter().enumerate() {
            widgets::mark(ui, &format!("guide:{i}"), Rect::from_two_pos(map.to_screen([g[0], g[1]]), map.to_screen([g[2], g[3]])));
        }
    }

    /// Draws and edits the selected mask. Returns true if the pointer interacts with it.
    fn mask_overlay(&mut self, ui: &mut egui::Ui, resp: &egui::Response, painter: &egui::Painter, map: &FrameMap, ow: f32, oh: f32) -> bool {
        let Some(idx) = self.selected_mask else { return false };
        let Some(m) = self.settings.masks.get(idx) else { return false };
        let long = ow.max(oh);
        let to_s = |x: f32, y: f32| map.to_screen([x * long, y * long]);
        let shape = m.shape.clone();
        let mut pts: Vec<(u8, Pos2)> = Vec::new();
        let line = Stroke::new(1.5, Color32::WHITE);
        let faint = Stroke::new(1.0, Color32::from_white_alpha(150));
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
                painter.add(egui::Shape::dashed_line(&ell(inner), faint, 4.0, 4.0));
                pts.push((0, to_s(*cx, *cy)));
                pts.push((1, to_s(cx + c * rx, cy + s * rx)));
                pts.push((2, to_s(cx - s * ry, cy + c * ry)));
            }
            MaskShape::Linear { x0, y0, x1, y1 } => {
                let (a, b) = (to_s(*x0, *y0), to_s(*x1, *y1));
                let d = (b - a).normalized().rot90() * 4000.0;
                // Guide lines span the photo only.
                let pc = painter.with_clip_rect(map.img.intersect(painter.clip_rect()));
                pc.line_segment([a - d, a + d], line);
                pc.line_segment([b - d, b + d], faint);
                painter.line_segment([a, b], faint);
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
        // Cursors: move for the center, a resize arrow along the handle's direction.
        let cursor_for = |h: u8| -> CursorIcon {
            let at = |k: u8| pts.iter().find(|(q, _)| *q == k).map(|(_, p)| *p).unwrap_or_default();
            match (&shape, h) {
                (_, 0) => CursorIcon::Move,
                (MaskShape::Radial { .. }, k) => resize_cursor(at(k) - at(0)),
                (MaskShape::Linear { .. }, _) => resize_cursor(at(2) - at(1)),
            }
        };
        match &self.view.drag {
            Some(Drag::Mask { idx: di, handle, .. }) if *di == idx => ui.ctx().set_cursor_icon(cursor_for(*handle)),
            None => {
                if let Some(h) = hover {
                    ui.ctx().set_cursor_icon(cursor_for(h));
                }
            }
            _ => {}
        }
        // Grab by where the button went down (the drag is recognized a few px later).
        let origin = ui.input(|i| i.pointer.press_origin());
        let grabbed = origin.and_then(|q| pts.iter().find(|(_, p)| q.distance(*p) < 14.0).map(|(h, _)| *h));
        if resp.drag_started()
            && let Some(h) = grabbed
            && let Some(pos) = origin
        {
            let o = map.to_ori(pos);
            self.view.drag = Some(Drag::Mask { idx, handle: h, base: shape.clone(), start: [o[0] / long, o[1] / long] });
        }
        if let Some(Drag::Mask { idx: di, handle, base, start }) = self.view.drag.clone()
            && di == idx
        {
            if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let o = map.to_ori(pos);
                let p = [o[0] / long, o[1] / long];
                let (dx, dy) = (p[0] - start[0], p[1] - start[1]);
                let new = match (base, handle) {
                    (MaskShape::Radial { cx, cy, rx, ry, angle, feather, invert }, 0) => MaskShape::Radial { cx: cx + dx, cy: cy + dy, rx, ry, angle, feather, invert },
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
                    (MaskShape::Linear { x0, y0, x1, y1 }, 0) => MaskShape::Linear { x0: x0 + dx, y0: y0 + dy, x1: x1 + dx, y1: y1 + dy },
                    (MaskShape::Linear { x1, y1, .. }, 1) => MaskShape::Linear { x0: p[0], y0: p[1], x1, y1 },
                    (MaskShape::Linear { x0, y0, .. }, _) => MaskShape::Linear { x0, y0, x1: p[0], y1: p[1] },
                };
                self.settings.masks[idx].shape = new;
            }
            return true;
        }
        hover.is_some()
    }
}

impl LjosApp {
    /// White balance from the neutral average of a screen rectangle of the photo.
    fn pick_white(&mut self, src: &Source, map: &FrameMap, r: Rect) {
        let n = 12;
        let mut acc = [0.0f64; 3];
        let mut k = 0;
        for j in 0..n {
            for i in 0..n {
                let pos = Pos2::new(r.left() + r.width() * (i as f32 + 0.5) / n as f32, r.top() + r.height() * (j as f32 + 0.5) / n as f32);
                let sp = render::ori_to_sensor(src, &self.settings, map.to_ori(pos));
                if let Some(v) = src.sample_neutral(sp[0], sp[1], 1) {
                    for c in 0..3 {
                        acc[c] += v[c];
                    }
                    k += 1;
                }
                if r.width() < 10.0 && r.height() < 10.0 {
                    break;
                }
            }
            if r.width() < 10.0 && r.height() < 10.0 {
                break;
            }
        }
        if k == 0 {
            self.set_status("White balance: pick a neutral area that is neither clipped nor black");
            return;
        }
        let xy = src.xy_for_neutral([acc[0] / k as f64, acc[1] / k as f64, acc[2] / k as f64]);
        let (t, tint) = crate::color::xy_to_temp_tint(xy);
        let b = &mut self.settings.basic;
        b.wb_mode = WbMode::Custom;
        b.temperature = (t.round() as f32).clamp(1900.0, 50000.0);
        b.tint = (tint.round() as f32).clamp(-150.0, 150.0);
        self.tool = Tool::None;
    }

    /// A new HSL point covering the colors inside `u` (normalized frame rectangle), as
    /// the HSL stage sees them: a quick render without HSL points and without the
    /// stages after it, in linear ProPhoto, read back and converted to OkLCh.
    fn pick_hsl(&mut self, src: &Source, u: Rect) {
        if self.settings.hsl.len() >= crate::settings::MAX_HSL_POINTS {
            self.tool = Tool::None;
            return;
        }
        let mut s = self.settings.clone();
        s.hsl.clear();
        s.grading = Default::default();
        s.effects = Default::default();
        s.detail.sharpen_amount = 0.0;
        s.film = crate::settings::FilmProfile::None;
        let (w1, h1) = render::output_size(src, &s, 1.0);
        let ps = (900.0 / w1.max(h1) as f32).min(1.0);
        let (fw, fh) = render::output_size(src, &s, ps);
        let rect = px_rect(u, fw, fh, 0.0);
        let linear = crate::color::OutputTransform {
            matrix: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            trc_lut: (0..crate::color::TRC_LUT_SIZE).map(crate::color::lut_linear).collect(),
            icc: Vec::new(),
            name: "linear ProPhoto".into(),
        };
        let opts = RenderOpts { scale: ps, quality: Quality::Fast, target: Target::Export, output: Arc::new(linear), overlay: (0, 0), film: None };
        let gpu = self.gpu.clone();
        let lens = self.lens.clone();
        let r = &mut self.view.hist_renderer;
        let px = crate::catch(|| {
            let out = r.render(&gpu, src, &s, &opts, lens.as_ref(), Some(rect));
            let bytes = gpu.read_texture(&out.texture, 8);
            Ok(bytes
                .chunks_exact(8)
                .map(|p| [0, 1, 2].map(|c| u16::from_le_bytes([p[2 * c], p[2 * c + 1]]) as f32 / 65535.0))
                .collect::<Vec<[f32; 3]>>())
        });
        match px {
            Ok(px) if !px.is_empty() => {
                let p = hsl_point_for(&px);
                self.settings.hsl.push(p);
                self.selected_hsl = Some(self.settings.hsl.len() - 1);
                self.tool = Tool::None;
            }
            Ok(_) => {}
            Err(e) => self.set_status(format!("Color picker: {e:#}")),
        }
    }
}

/// OkLab of a linear ProPhoto color.
fn pp_to_oklab(c: [f32; 3]) -> [f32; 3] {
    let m = crate::color::prophoto_to_lsrgb();
    let s = [0, 1, 2].map(|i| (m[i][0] * c[0] as f64 + m[i][1] * c[1] as f64 + m[i][2] * c[2] as f64) as f32);
    let l = 0.412_221_46 * s[0] + 0.536_332_55 * s[1] + 0.051_445_995 * s[2];
    let mm = 0.211_903_5 * s[0] + 0.680_699_5 * s[1] + 0.107_396_96 * s[2];
    let ss = 0.088_302_46 * s[0] + 0.281_718_85 * s[1] + 0.629_978_7 * s[2];
    let (l, mm, ss) = (l.max(0.0).cbrt(), mm.max(0.0).cbrt(), ss.max(0.0).cbrt());
    [
        0.210_454_26 * l + 0.793_617_8 * mm - 0.004_072_047 * ss,
        1.977_998_5 * l - 2.428_592_2 * mm + 0.450_593_7 * ss,
        0.025_904_037 * l + 0.782_771_77 * mm - 0.808_675_77 * ss,
    ]
}

/// An HSL point centered on a set of colors (linear ProPhoto), wide enough to cover
/// them: the point's Gaussian then falls off smoothly beyond them. Units as in the
/// shader: hue in degrees of OkLab, "saturation" = OkLCh chroma / 0.25, lightness = L.
fn hsl_point_for(px: &[[f32; 3]]) -> crate::settings::HslPoint {
    let n = px.len() as f32;
    let labs: Vec<[f32; 3]> = px.iter().map(|&c| pp_to_oklab(c)).collect();
    let (mut sl, mut sc, mut sa, mut sb) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for l in &labs {
        let c = (l[1] * l[1] + l[2] * l[2]).sqrt();
        sl += l[0];
        sc += c / 0.25;
        // Hue: chroma-weighted unit vectors (neutrals have no hue).
        if c > 1e-5 {
            sa += l[1];
            sb += l[2];
        }
    }
    let (ml, mc) = (sl / n, sc / n);
    let csum: f32 = labs.iter().map(|l| (l[1] * l[1] + l[2] * l[2]).sqrt()).sum::<f32>().max(1e-6);
    let hue = sb.atan2(sa).to_degrees().rem_euclid(360.0);
    // Circular spread of the hue: R = |Σ c·(cos h, sin h)| / Σ c.
    let r = ((sa * sa + sb * sb).sqrt() / csum).clamp(1e-4, 1.0);
    let hue_sd = (-2.0 * r.ln()).sqrt().to_degrees();
    let sd = |f: &dyn Fn(&[f32; 3]) -> f32, m: f32| (labs.iter().map(|l| (f(l) - m).powi(2)).sum::<f32>() / n).sqrt();
    let c_sd = sd(&|l| (l[1] * l[1] + l[2] * l[2]).sqrt() / 0.25, mc);
    let l_sd = sd(&|l| l[0], ml);
    crate::settings::HslPoint {
        enabled: true,
        hue,
        sat: mc.clamp(0.0, 1.0),
        lum: ml.clamp(0.0, 1.0),
        q_hue: (1.5 * hue_sd + 8.0).clamp(8.0, 120.0),
        q_sat: (1.5 * c_sd + 0.08).clamp(0.08, 1.0),
        q_lum: (1.5 * l_sd + 0.08).clamp(0.08, 1.0),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn px_rect_clamps() {
        let r = px_rect(Rect::from_min_max(Pos2::new(-0.1, 0.2), Pos2::new(0.5, 1.3)), 1000, 500, 10.0);
        assert_eq!(r, [0, 90, 510, 410]);
    }
}

/// `LJOS_FAST_PREVIEW=1` (headless UI tests): the preview stays at quick quality, with
/// no full-quality refinement. On lavapipe that refinement takes seconds per edit and
/// holds frames, and layout checks don't need it.
fn fast_preview() -> bool {
    static F: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *F.get_or_init(|| std::env::var_os("LJOS_FAST_PREVIEW").is_some_and(|v| v == "1"))
}
