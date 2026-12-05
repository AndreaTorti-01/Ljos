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

use super::{LjosApp, Tool, theme, widgets};
use crate::geometry;
use crate::render::{self, Quality, RenderOpts, Source, Target};
use crate::settings::{Geometry, MaskShape, Settings, WbMode};

/// What a layer shows (any difference means it must be rendered again).
#[derive(Clone, PartialEq)]
struct ContentKey {
    path: std::path::PathBuf,
    settings: Settings,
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
    CropHandle { hx: i32, hy: i32, base: Geometry },
    CropMove { base: Geometry, start: [f32; 2] },
    CropRotate { base: Geometry, start_angle: f32 },
    /// Mask handle: index of the mask, which handle, shape at drag start.
    Mask { idx: usize, handle: u8, base: MaskShape, start: [f32; 2] },
}

pub struct View {
    pub fit: bool,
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
    pub hist: Option<Box<[u32; 1024]>>,
    hist_key: Option<ContentKey>,
    drag: Option<Drag>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            fit: true,
            zoom: 1.0,
            center: Vec2::splat(0.5),
            moved: Instant::now(),
            fit_zoom: 1.0,
            detail: None,
            base: None,
            job: None,
            hist: None,
            hist_key: None,
            drag: None,
        }
    }
}

impl View {
    /// Back to fit (new photo, crop tool).
    pub fn reset(&mut self) {
        self.fit = true;
        self.center = Vec2::splat(0.5);
        self.moved = Instant::now();
        self.drag = None;
    }

    /// Forgets the renders (library changed).
    pub fn clear(&mut self) {
        self.reset();
        self.job = None;
        self.hist = None;
        self.hist_key = None;
    }

    /// 100 % around a frame point (0..1), or the center.
    pub fn set_100(&mut self, at: Option<Vec2>) {
        if let Some(a) = at {
            self.center = a;
        } else if self.fit {
            self.center = Vec2::splat(0.5);
        }
        self.fit = false;
        self.zoom = 1.0;
        self.moved = Instant::now();
    }

    /// Fit -> 100 % (around a frame point); any zoom -> fit.
    pub fn toggle_fit_100(&mut self, at: Option<Vec2>) {
        if self.fit {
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

/// Dims the area between the outer rectangle and the (convex) crop quad. Both are
/// merged by angle around the crop center into one triangle fan, so nothing is covered
/// twice whatever the rotation (separate quads per side overlap once the crop turns).
fn dim_outside(painter: &egui::Painter, outer: [Pos2; 4], inner: [Pos2; 4], color: Color32) {
    painter.add(egui::Shape::mesh(dim_mesh(outer, inner, color)));
}

fn dim_mesh(outer: [Pos2; 4], inner: [Pos2; 4], color: Color32) -> egui::epaint::Mesh {
    let c = inner.iter().fold(Vec2::ZERO, |a, p| a + p.to_vec2()) / 4.0;
    let ang = |p: Pos2| (p.y - c.y).atan2(p.x - c.x);
    let mut pts: Vec<(f32, bool, u32)> = Vec::with_capacity(8);
    for i in 0..4u32 {
        pts.push((ang(outer[i as usize]), true, i));
        pts.push((ang(inner[i as usize]), false, 4 + i));
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut mesh = egui::epaint::Mesh::default();
    for p in outer.iter().chain(inner.iter()) {
        mesh.colored_vertex(*p, color);
    }
    let mut o = pts.iter().rev().find(|p| p.1).unwrap().2;
    let mut i = pts.iter().rev().find(|p| !p.1).unwrap().2;
    for &(_, is_outer, k) in &pts {
        // Each step advances along one polygon: triangle (outer, next, inner).
        mesh.add_triangle(o, k, i);
        if is_outer {
            o = k;
        } else {
            i = k;
        }
    }
    mesh
}

impl LjosApp {
    /// Render settings for display: the crop tool shows the whole, unrotated frame.
    fn display_settings(&self) -> Settings {
        let mut rs = self.settings.clone();
        if self.tool == Tool::Crop {
            rs.geometry = Geometry { quarter_turns: rs.geometry.quarter_turns, ..Geometry::default() };
        }
        rs
    }

    fn overlay(&self) -> (u32, u32) {
        if self.tool == Tool::Crop {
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
        (0, 0)
    }

    /// Mask overlay index of mask `i` (masks are numbered among the enabled ones).
    pub fn mask_overlay_index(&self, i: usize) -> Option<(u32, u32)> {
        let m = self.settings.masks.get(i)?;
        m.enabled.then(|| (1, self.settings.masks[..i].iter().filter(|m| m.enabled).count() as u32))
    }

    /// Renders `rect` of the frame at `ps` into a layer slot (texture ids are reused).
    #[allow(clippy::too_many_arguments)]
    fn render_into(
        &mut self,
        wrs: &eframe::egui_wgpu::RenderState,
        detail: bool,
        src: &Source,
        rs: &Settings,
        key: &ContentKey,
        ps: f32,
        rect: [u32; 4],
        quality: Quality,
    ) {
        let film = self.film_lut();
        let opts = RenderOpts { scale: ps, quality, target: Target::Display, output: self.display.clone(), overlay: key.overlay, film };
        let out = self.renderer.render(&self.gpu, src, rs, &opts, self.lens.as_ref(), Some(rect));
        let frame = render::output_size(src, rs, ps);
        let rect = [rect[0].min(frame.0 - 1), rect[1].min(frame.1 - 1), out.w, out.h];
        self.set_layer(wrs, detail, out.texture, key.clone(), ps, frame, rect, quality);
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
        *slot = Some(Layer { id, _tex: tex, view, key, ps, frame, rect, quality, filter });
    }

    /// Histogram of a whole-frame layer.
    fn update_histogram(&mut self, detail: bool) {
        let l = if detail { &self.view.detail } else { &self.view.base };
        let Some(l) = l else { return };
        // Overlays (Alt views, masks) and the uncropped crop-tool frame are not the photo.
        if !l.whole() || l.key.overlay != (0, 0) || self.tool == Tool::Crop || self.view.hist_key.as_ref() == Some(&l.key) && l.quality == Quality::Fast {
            return;
        }
        let (gpu, view, w, h) = (&self.gpu, &l.view, l.rect[2], l.rect[3]);
        match crate::catch(|| Ok(render::histogram(gpu, view, w, h))) {
            Ok(h) => self.view.hist = Some(Box::new(h)),
            Err(e) => log::warn!("histogram: {e:#}"),
        }
        self.view.hist_key = Some(l.key.clone());
    }

    /// Brings the layers up to date for the current view; called once per frame.
    #[allow(clippy::too_many_arguments)]
    fn schedule(&mut self, frame: &mut eframe::Frame, src: &Arc<Source>, rs: &Settings, key: ContentKey, img: Rect, canvas: Rect, ppp: f32) {
        let Some(wrs) = frame.wgpu_render_state() else { return };
        let wrs = wrs.clone();
        let ctx = self.ctx.clone();
        let ps = (self.view.zoom.min(1.0) * 4096.0).round() / 4096.0;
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

        // Leaving fit: the fit render becomes the whole-frame layer underneath.
        let fit_ps = (self.view.fit_zoom.min(1.0) * 4096.0).round() / 4096.0;
        if !self.view.fit && self.view.detail.as_ref().is_some_and(|d| d.whole() && d.key.path == key.path && (d.ps - fit_ps).abs() < 1e-6) {
            let stale_base = self.view.base.as_ref().is_none_or(|b| b.key != key || !b.whole());
            if stale_base {
                std::mem::swap(&mut self.view.detail, &mut self.view.base);
            }
        }

        let d_content = self.view.detail.as_ref().is_some_and(|d| d.key == key);
        let d_geom = self.view.detail.as_ref().is_some_and(|d| (d.ps - ps).abs() < 1e-6 && d.covers(want));
        if !(d_content && d_geom) {
            // A view-only change waits for the view to stop moving (the old render is
            // shown scaled meanwhile).
            let wait = d_content && moving && self.view.detail.is_some();
            if wait {
                ctx.request_repaint_after(Duration::from_millis(60));
            } else {
                self.view.job = None;
                let q = if full_now { Quality::Full } else { Quality::Fast };
                self.render_into(&wrs, true, src, rs, &key, ps, want, q);
                if self.view.fit {
                    self.update_histogram(true);
                }
                ctx.request_repaint();
            }
        } else if let Some((dps, rect)) = self.view.detail.as_ref().map(|d| (d.ps, d.rect))
            && self.view.detail.as_ref().is_some_and(|d| d.quality == Quality::Fast)
            && !interacting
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
            } else if self.renderer.step(&self.gpu, jsrc, job) {
                let (job, jsrc, jkey) = self.view.job.take().unwrap();
                let frame = render::output_size(&jsrc, &job.settings, job.opts.scale);
                let (ps, rect) = (job.opts.scale, job.rect);
                self.set_layer(&wrs, true, job.texture, jkey, ps, frame, rect, Quality::Full);
                if self.view.fit {
                    self.update_histogram(true);
                }
                self.renderer.pool.clear();
                ctx.request_repaint();
            } else {
                ctx.request_repaint();
            }
        }

        // Refresh the whole-frame layer under a zoomed view once things are quiet.
        if !self.view.fit
            && self.view.job.is_none()
            && !interacting
            && !moving
            && d_content
            && self.view.base.as_ref().is_none_or(|b| b.key != key || (b.ps - self.view.fit_zoom).abs() > 0.25 * self.view.fit_zoom)
        {
            let (fw, fh) = render::output_size(src, rs, fit_ps);
            self.render_into(&wrs, false, src, rs, &key, fit_ps, [0, 0, fw, fh], Quality::Fast);
            self.update_histogram(false);
            ctx.request_repaint();
        }
    }

    pub(super) fn canvas(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let avail = ui.available_rect_before_wrap();
        let ppp = ui.ctx().pixels_per_point();
        let resp = ui.allocate_rect(avail, Sense::click_and_drag());
        ui.painter().rect_filled(avail, 0.0, theme::CANVAS);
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
        let margin = if self.tool == Tool::Crop { 28.0 } else { 0.0 };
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
        if self.tool == Tool::Crop {
            self.view.fit = true;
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
        if self.view.fit {
            self.view.zoom = fit_zoom;
            self.view.center = Vec2::splat(0.5);
        }
        let img_size = |z: f32| Vec2::new(w1f, h1f) * z / ppp;
        if resp.hovered() && self.tool != Tool::Crop {
            let (scroll, zd, pos) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.pointer.hover_pos()));
            let f = zd * (scroll * 0.0035).exp();
            if (f - 1.0).abs() > 1e-4
                && let Some(pos) = pos
            {
                let size0 = img_size(self.view.zoom);
                let min0 = canvas.center() - self.view.center * size0;
                let u = (pos - min0) / size0;
                let z = (self.view.zoom * f).clamp(fit_zoom, 16.0);
                if z <= fit_zoom * 1.0001 {
                    self.view.reset();
                } else {
                    let size1 = img_size(z);
                    let min1 = pos - u * size1;
                    self.view.fit = false;
                    self.view.zoom = z;
                    self.view.center = (canvas.center() - min1) / size1;
                    self.view.moved = Instant::now();
                }
                ui.ctx().input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            }
        }
        let size = img_size(self.view.zoom);
        self.view.clamp_center(canvas.size(), size);
        let mut min = canvas.center() - self.view.center * size;
        // Whole physical pixels: 1:1 renders stay sharp.
        min = Pos2::new((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        let img = Rect::from_min_size(min, size);

        let key = ContentKey { path: path.clone(), settings: rs.clone(), display: self.display_id, overlay: self.overlay() };
        self.schedule(frame, &src, &rs, key, img, canvas, ppp);

        // Draw: whole frame underneath when zoomed, then the detailed render.
        let painter = ui.painter_at(avail);
        let nearest = self.view.zoom > 1.0001;
        let wrs = frame.wgpu_render_state().cloned();
        for detail in [false, true] {
            let slot = if detail { &mut self.view.detail } else { &mut self.view.base };
            let Some(l) = slot else { continue };
            if l.key.path != path || (!detail && self.view.fit) {
                continue;
            }
            let filter = if nearest && detail && l.ps >= 0.999 { wgpu::FilterMode::Nearest } else { wgpu::FilterMode::Linear };
            if filter != l.filter
                && let Some(wrs) = &wrs
            {
                wrs.renderer.write().update_egui_texture_from_wgpu_texture(&wrs.device, &l.view, filter, l.id);
                l.filter = filter;
            }
            let (fw, fh) = (l.frame.0 as f32, l.frame.1 as f32);
            let r = Rect::from_min_size(
                img.min + Vec2::new(l.rect[0] as f32 / fw * img.width(), l.rect[1] as f32 / fh * img.height()),
                Vec2::new(l.rect[2] as f32 / fw * img.width(), l.rect[3] as f32 / fh * img.height()),
            );
            painter.image(l.id, r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        if self.view.detail.as_ref().is_none_or(|d| d.key.path != path) {
            return;
        }

        let map = FrameMap { img, w1: w1f, h1: h1f, w2o: render::out_to_ori_affine(&src, &rs, w1, h1) };
        let (ow, oh) = src.oriented_size(self.settings.geometry.quarter_turns);
        let (ow, oh) = (ow as f32, oh as f32);
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());

        match self.tool {
            Tool::Crop => self.crop_overlay(ui, &resp, &painter, &map, ow, oh, pointer),
            Tool::WbPicker => {
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                }
                if let Some(pos) = pointer {
                    painter.circle_stroke(pos, 7.0, Stroke::new(1.5, Color32::WHITE));
                    painter.circle_stroke(pos, 8.5, Stroke::new(1.0, Color32::BLACK));
                }
                if resp.clicked()
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    let o = map.to_ori(pos);
                    let sp = render::ori_to_sensor(&src, &self.settings, o);
                    match src.sample_neutral(sp[0], sp[1], 2) {
                        Some(n) => {
                            let xy = src.xy_for_neutral(n);
                            let (t, tint) = crate::color::xy_to_temp_tint(xy);
                            let b = &mut self.settings.basic;
                            b.wb_mode = WbMode::Custom;
                            b.temperature = t.round() as f32;
                            b.tint = tint.round() as f32;
                            self.tool = Tool::None;
                        }
                        None => self.set_status("White balance: pick a neutral area that is neither clipped nor black"),
                    }
                }
            }
            Tool::None => {
                let mask_hit = self.mask_overlay(ui, &resp, &painter, &map, ow, oh);
                if !mask_hit {
                    if !self.view.fit && resp.hovered() {
                        ui.ctx().set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
                    }
                    // Click: fit <-> 100 % around the clicked point; drag pans.
                    if resp.clicked()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        let u = (pos - img.min) / img.size();
                        self.view.toggle_fit_100(Some(Vec2::new(u.x.clamp(0.0, 1.0), u.y.clamp(0.0, 1.0))));
                    }
                    if resp.drag_started() && !self.view.fit {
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

    #[allow(clippy::too_many_arguments)]
    fn crop_overlay(&mut self, ui: &mut egui::Ui, resp: &egui::Response, painter: &egui::Painter, map: &FrameMap, ow: f32, oh: f32, pointer: Option<Pos2>) {
        // What a drag grabs is decided where the button went down, not where the drag
        // was recognized (that can be far away on a slow frame).
        let origin = ui.input(|i| i.pointer.press_origin());
        let g = self.settings.geometry.clone();
        let corners = geometry::corners(&g, ow, oh).map(|p| map.to_screen(p));
        let img = map.img;
        dim_outside(painter, [img.left_top(), img.right_top(), img.right_bottom(), img.left_bottom()], corners, Color32::from_black_alpha(150));
        painter.add(egui::Shape::closed_line(corners.to_vec(), Stroke::new(1.5, Color32::WHITE)));
        // Rule-of-thirds grid.
        let thin = Stroke::new(0.7, Color32::from_white_alpha(110));
        for k in 1..3 {
            let t = k as f32 / 3.0;
            painter.line_segment([corners[0].lerp(corners[1], t), corners[3].lerp(corners[2], t)], thin);
            painter.line_segment([corners[0].lerp(corners[3], t), corners[1].lerp(corners[2], t)], thin);
        }
        let handles = [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)];
        let hpos = |hx: i32, hy: i32| -> [f32; 2] { geometry::from_local(&g, ow, oh, [hx as f32 * g.crop_w * ow * 0.5, hy as f32 * g.crop_h * oh * 0.5]) };
        let mut grabbed = None;
        let mut best = 14.0f32;
        for &(hx, hy) in &handles {
            let sp = map.to_screen(hpos(hx, hy));
            let active = match &self.view.drag {
                Some(Drag::CropHandle { hx: ax, hy: ay, .. }) => (*ax, *ay) == (hx, hy),
                _ => self.view.drag.is_none() && pointer.is_some_and(|p| p.distance(sp) < 14.0),
            };
            if let Some(d) = origin.map(|p| p.distance(sp))
                && d < best
            {
                best = d;
                grabbed = Some((hx, hy));
            }
            widgets::handle(painter, sp, active);
        }
        let inside = |o: [f32; 2]| {
            let l = geometry::to_local(&g, ow, oh, o);
            l[0].abs() <= g.crop_w * ow * 0.5 && l[1].abs() <= g.crop_h * oh * 0.5
        };
        if self.view.drag.is_none()
            && let Some(p) = pointer
        {
            let icon = if (0..8).any(|k| map.to_screen(hpos(handles[k].0, handles[k].1)).distance(p) < 14.0) {
                CursorIcon::Crosshair
            } else if inside(map.to_ori(p)) {
                CursorIcon::Move
            } else {
                CursorIcon::Alias
            };
            ui.ctx().set_cursor_icon(icon);
        }
        let px_per_ori = img.width() / ow;
        if resp.drag_started()
            && let Some(pos) = origin.or(resp.interact_pointer_pos())
        {
            let o = map.to_ori(pos);
            self.view.drag = Some(if let Some((hx, hy)) = grabbed {
                Drag::CropHandle { hx, hy, base: g.clone() }
            } else if inside(o) {
                Drag::CropMove { base: g.clone(), start: o }
            } else {
                let c = [g.crop_cx * ow, g.crop_cy * oh];
                Drag::CropRotate { base: g.clone(), start_angle: (o[1] - c[1]).atan2(o[0] - c[0]).to_degrees() }
            });
        }
        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let o = map.to_ori(pos);
            let min_px = 24.0 / px_per_ori;
            let new = match &self.view.drag {
                Some(Drag::CropHandle { hx, hy, base }) => Some(geometry::drag_handle(base, *hx, *hy, geometry::to_local(base, ow, oh, o), ow, oh, min_px)),
                Some(Drag::CropMove { base, start }) => Some(geometry::translate(base, o[0] - start[0], o[1] - start[1], ow, oh)),
                Some(Drag::CropRotate { base, start_angle }) => {
                    let c = [base.crop_cx * ow, base.crop_cy * oh];
                    let a = (o[1] - c[1]).atan2(o[0] - c[0]).to_degrees();
                    let mut d = a - start_angle;
                    if d > 180.0 {
                        d -= 360.0;
                    } else if d < -180.0 {
                        d += 360.0;
                    }
                    Some(geometry::straighten(base, (base.angle + d).clamp(-45.0, 45.0), ow, oh))
                }
                _ => None,
            };
            if let Some(n) = new {
                self.settings.geometry = n;
            }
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
        if hover.is_some() && self.view.drag.is_none() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn px_rect_clamps() {
        let r = px_rect(Rect::from_min_max(Pos2::new(-0.1, 0.2), Pos2::new(0.5, 1.3)), 1000, 500, 10.0);
        assert_eq!(r, [0, 90, 510, 410]);
    }

    /// The dimmed area is the rectangle minus the crop, covered once, at any angle and
    /// also when a crop corner touches the border.
    #[test]
    fn dim_mesh_covers_once() {
        let area = |m: &egui::epaint::Mesh| -> f32 {
            m.indices
                .chunks(3)
                .map(|t| {
                    let (a, b, c) = (m.vertices[t[0] as usize].pos, m.vertices[t[1] as usize].pos, m.vertices[t[2] as usize].pos);
                    ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs() / 2.0
                })
                .sum()
        };
        let outer = [Pos2::new(0.0, 0.0), Pos2::new(600.0, 0.0), Pos2::new(600.0, 400.0), Pos2::new(0.0, 400.0)];
        for (deg, cx, cy, hw, hh) in [(0.0f32, 300.0, 200.0, 150.0, 100.0), (12.0, 300.0, 200.0, 200.0, 120.0), (-30.0, 250.0, 180.0, 160.0, 90.0), (40.0, 300.0, 200.0, 120.0, 60.0)] {
            let (s, c) = deg.to_radians().sin_cos();
            let inner = [[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]].map(|[x, y]| Pos2::new(cx + c * x - s * y, cy + s * x + c * y));
            let m = dim_mesh(outer, inner, Color32::BLACK);
            let want = 600.0 * 400.0 - 4.0 * hw * hh;
            assert!((area(&m) - want).abs() < 1e-2 * want, "{deg}°: {} vs {want}", area(&m));
        }
        // A straightened crop inscribed in the frame (corners on the border).
        let g = geometry::straighten(&Geometry::default(), 10.0, 600.0, 400.0);
        let inner = geometry::corners(&g, 600.0, 400.0).map(|p| Pos2::new(p[0], p[1]));
        let m = dim_mesh(outer, inner, Color32::BLACK);
        let want = 600.0 * 400.0 - g.crop_w * 600.0 * g.crop_h * 400.0;
        assert!((area(&m) - want).abs() < 1e-2 * want, "{} vs {want}", area(&m));
    }
}
