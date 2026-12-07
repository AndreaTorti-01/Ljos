//! Rendering orchestration: loads a raw onto the GPU (demosaic once) and runs the
//! per-edit pipeline at any scale.

use crate::color::{self, CameraColor, Mat3, OutputTransform};
use crate::gpu::{Binds, Gpu};
use crate::lens::LensCorrection;
use crate::raw::{PhotoMeta, RawData, RawLayout};
use crate::settings::{MaskShape, Settings, WbMode};
use crate::tone;
use anyhow::Result;
use bytemuck::{Pod, Zeroable};
use std::collections::HashMap;
use wgpu::TextureFormat as F;

pub const NOISE_LEVELS: usize = 12;
const LUMA_LEVELS: f32 = 5.0;
const CHROMA_LEVELS: f32 = 8.0;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default, Debug)]
pub struct GpuParams {
    pub out_size: [f32; 4],
    pub src_size: [f32; 4],
    pub out_to_ori0: [f32; 4],
    pub out_to_ori1: [f32; 4],
    pub ori_to_src0: [f32; 4],
    pub ori_to_src1: [f32; 4],
    pub ori_size: [f32; 4],
    pub cam0: [f32; 4],
    pub cam1: [f32; 4],
    pub cam2: [f32; 4],
    pub wb_k: [f32; 4],
    pub lens_flags: [f32; 4],
    pub lens_norm: [f32; 4],
    pub lens_dist: [f32; 4],
    pub lens_tca0: [f32; 4],
    pub lens_tca1: [f32; 4],
    pub lens_vig: [f32; 4],
    pub lens_vig_norm: [f32; 4],
    pub basic0: [f32; 4],
    pub basic1: [f32; 4],
    pub basic2: [f32; 4],
    pub sharpen: [f32; 4],
    pub grade_s: [f32; 4],
    pub grade_m: [f32; 4],
    pub grade_h: [f32; 4],
    pub grade_x: [f32; 4],
    pub vignette: [f32; 4],
    pub vignette2: [f32; 4],
    pub grain: [f32; 4],
    pub glow: [f32; 4],
    pub out_mat0: [f32; 4],
    pub out_mat1: [f32; 4],
    pub out_mat2: [f32; 4],
    pub counts: [u32; 4],
    pub flags: [u32; 4],
    pub region: [f32; 4],
    pub basic3: [f32; 4],
    pub persp0: [f32; 4],
    pub persp1: [f32; 4],
    pub persp2: [f32; 4],
    pub shadow: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct GpuMask {
    geo0: [f32; 4],
    geo1: [f32; 4],
    adj0: [f32; 4],
    adj1: [f32; 4],
    adj2: [f32; 4],
    wb0: [f32; 4],
    wb1: [f32; 4],
    wb2: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct GpuHsl {
    center: [f32; 4],
    q: [f32; 4],
    d: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct PassParams {
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
    d: [f32; 4],
    i: [i32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct DemParams {
    size: [u32; 4],
    pat: [u32; 4],
    black: [f32; 4],
    white: [f32; 4],
    pre: [f32; 4],
    imp: [f32; 4],
}

fn row(m: &Mat3, i: usize) -> [f32; 4] {
    [m[i][0] as f32, m[i][1] as f32, m[i][2] as f32, 0.0]
}

/// Small CPU copy of the demosaiced image (sensor orientation, pre-multiplied camera RGB).
pub struct Proxy {
    pub w: u32,
    pub h: u32,
    pub px: Vec<[f32; 3]>,
}

/// A photo resident on the GPU, demosaiced, with a mip chain.
pub struct Source {
    pub tex: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub w: u32,
    pub h: u32,
    pub mips: u32,
    pub camera: CameraColor,
    pub as_shot_xy: [f64; 2],
    pub auto_xy: [f64; 2],
    /// Noise sigma per wavelet level at full resolution: (luma, chroma).
    pub noise: [[f32; 2]; NOISE_LEVELS],
    pub meta: PhotoMeta,
    pub turns: u8,
    /// Camera orientation mirrors horizontally (before `turns`).
    pub flip: bool,
    pub proxy: Proxy,
    /// The speckle removal this image was demosaiced with (`Detail::speckles`).
    pub speckles: f32,
    /// Read noise per color, as a fraction of the raw range (`RawData::dark_noise`).
    pub read_noise: [f32; 3],
    /// Focal length in px, from EXIF and the camera's crop factor.
    pub focal_px: Option<f64>,
    raw: std::sync::Arc<RawKeep>,
}

/// The raw samples on the GPU and their levels, kept to demosaic again when the
/// speckle removal changes.
struct RawKeep {
    buf: wgpu::Buffer,
    dp: DemParams,
    layout: RawLayout,
}

impl Source {
    /// Oriented size for the given extra quarter turns.
    pub fn oriented_size(&self, extra_turns: u8) -> (u32, u32) {
        if (self.turns + extra_turns) % 2 == 1 { (self.h, self.w) } else { (self.w, self.h) }
    }

    pub fn total_turns(&self, extra: u8) -> u8 {
        (self.turns + extra) % 4
    }

    /// White point for the settings' WB mode.
    pub fn white_xy(&self, s: &Settings) -> [f64; 2] {
        match s.basic.wb_mode {
            WbMode::AsShot => self.as_shot_xy,
            WbMode::Auto => self.auto_xy,
            WbMode::Custom => color::temp_tint_to_xy(s.basic.temperature as f64, s.basic.tint as f64),
            m => m.illuminant_xy().expect("fixed illuminant"),
        }
    }

    /// Temperature/tint corresponding to the settings' white point.
    pub fn temp_tint(&self, s: &Settings) -> (f64, f64) {
        color::xy_to_temp_tint(self.white_xy(s))
    }

    /// Camera neutral (pre-multiplied space) at a sensor-space point of the proxy, averaged.
    pub fn sample_neutral(&self, sx: f32, sy: f32, radius: i32) -> Option<[f64; 3]> {
        let p = &self.proxy;
        let cx = (sx / self.w as f32 * p.w as f32) as i32;
        let cy = (sy / self.h as f32 * p.h as f32) as i32;
        let mut acc = [0.0f64; 3];
        let mut n = 0;
        for y in cy - radius..=cy + radius {
            for x in cx - radius..=cx + radius {
                if x >= 0 && y >= 0 && (x as u32) < p.w && (y as u32) < p.h {
                    let v = p.px[(y as u32 * p.w + x as u32) as usize];
                    for c in 0..3 {
                        acc[c] += v[c] as f64;
                    }
                    n += 1;
                }
            }
        }
        if n == 0 || acc.iter().any(|v| *v <= 0.0) {
            return None;
        }
        Some([acc[0] / n as f64, acc[1] / n as f64, acc[2] / n as f64])
    }

    /// White point that makes a pre-multiplied camera color neutral.
    pub fn xy_for_neutral(&self, pre: [f64; 3]) -> [f64; 2] {
        let pm = self.camera.pre_mul;
        let raw = [pre[0] / pm[0], pre[1] / pm[1], pre[2] / pm[2]];
        let m = raw[0].max(raw[1]).max(raw[2]);
        self.camera.neutral_to_xy([raw[0] / m, raw[1] / m, raw[2] / m])
    }
}

/// ROAD threshold (in noise sigmas) of the speckle removal for `Detail::speckles`
/// (0..100; 0 = off). An isolated pixel A sigmas off scores about 4·A, so the slider
/// goes from outliers of 12 σ to outliers of 2.5 σ.
pub fn speckle_threshold(amount: f32) -> f32 {
    if amount <= 0.0 {
        return 0.0;
    }
    48.0 * (10.0f32 / 48.0).powf(amount.min(100.0) / 100.0)
}

/// Demosaics the raw samples into a new rgba16f texture with its mip chain.
fn develop(gpu: &Gpu, keep: &RawKeep, w: u32, h: u32, speckles: f32, read_noise: [f32; 3]) -> (wgpu::Texture, u32) {
    let mips = (w.max(h) as f32 / 48.0).log2().floor().max(0.0) as u32 + 1;
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("source"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: F::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let level_view = |l: u32| {
        tex.create_view(&wgpu::TextureViewDescriptor { base_mip_level: l, mip_level_count: Some(1), ..Default::default() })
    };
    let mut dp = keep.dp;
    let t = speckle_threshold(speckles);
    if t > 0.0 {
        // Noise floor per color in the pre-multiplied mosaic: the read noise, at least
        // one raw step.
        let mut fl = [0.0f32; 3];
        let range = (dp.white[0] - dp.black[0]).max(1.0);
        for c in 0..3 {
            fl[c] = read_noise[c].max(1.0 / range) * dp.pre[c];
        }
        dp.imp = [t, fl[0], fl[1], fl[2]];
    }
    let level0 = level_view(0);
    let mut enc = gpu.encoder();
    match keep.layout {
        RawLayout::Bayer(_) => {
            let ub = gpu.uniform(&dp);
            let t = |n: &str, f| gpu.tex(n, w, h, f);
            let cfa = t("cfa", F::R32Float);
            let vh = t("vh", F::R32Float);
            let gr = t("green", F::R32Float);
            let pq = t("pq", F::R32Float);
            let rgb1 = t("rgb1", F::Rgba32Float);
            let v = |t: &wgpu::Texture| t.create_view(&Default::default());
            let (cfa_v, vh_v, gr_v, pq_v, rgb1_v) = (v(&cfa), v(&vh), v(&gr), v(&pq), v(&rgb1));
            let base = || Binds::new().buf(0, &ub);
            gpu.dispatch(&mut enc, "prep", &base().buf(1, &keep.buf).view(7, &cfa_v), w, h);
            let cfa_v = if dp.imp[0] > 0.0 {
                let clean = v(&t("cfa2", F::R32Float));
                gpu.dispatch(&mut enc, "impulse", &base().view(2, &cfa_v).view(7, &clean), w, h);
                clean
            } else {
                cfa_v
            };
            gpu.dispatch(&mut enc, "vh", &base().view(2, &cfa_v).view(7, &vh_v), w, h);
            gpu.dispatch(&mut enc, "green", &base().view(2, &cfa_v).view(3, &vh_v).view(7, &gr_v), w, h);
            gpu.dispatch(&mut enc, "pq", &base().view(2, &cfa_v).view(7, &pq_v), w, h);
            gpu.dispatch(
                &mut enc,
                "rb_at_rb",
                &base().view(2, &cfa_v).view(4, &gr_v).view(5, &pq_v).view(8, &rgb1_v),
                w,
                h,
            );
            gpu.dispatch(&mut enc, "rb_at_g", &base().view(3, &vh_v).view(6, &rgb1_v).view(9, &level0), w, h);
        }
        RawLayout::Rgb => {
            let ub = gpu.uniform(&dp);
            gpu.dispatch(&mut enc, "prep_rgb", &Binds::new().buf(0, &ub).buf(1, &keep.buf).view(9, &level0), w, h);
        }
    }
    // Mip chain.
    let mut prev = level0;
    for l in 1..mips {
        let lw = (w >> l).max(1);
        let lh = (h >> l).max(1);
        let pp = gpu.uniform(&PassParams { i: [lw as i32, lh as i32, 0, 0], ..Default::default() });
        let cur = level_view(l);
        gpu.dispatch(&mut enc, "mip_down", &Binds::new().buf(12, &pp).view(3, &prev).view(8, &cur), lw, lh);
        prev = cur;
    }
    gpu.submit_wait(enc);
    (tex, mips)
}

/// CPU proxy from the mip level closest to 1024 px.
fn read_proxy(gpu: &Gpu, tex: &wgpu::Texture, w: u32, h: u32, mips: u32) -> Proxy {
    let pl = (0..mips).find(|l| (w.max(h) >> l) <= 1024).unwrap_or(mips - 1);
    let (pw, ph) = ((w >> pl).max(1), (h >> pl).max(1));
    let proxy_tex = gpu.tex("proxy", pw, ph, F::Rgba16Float);
    let mut enc = gpu.encoder();
    enc.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: pl, origin: Default::default(), aspect: Default::default() },
        proxy_tex.as_image_copy(),
        wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
    );
    gpu.submit_wait(enc);
    let bytes = gpu.read_texture(&proxy_tex, 8);
    let f16 = |c: &[u8], i: usize| half::f16::from_le_bytes([c[2 * i], c[2 * i + 1]]).to_f32();
    let px = bytes.chunks_exact(8).map(|c| [f16(c, 0), f16(c, 1), f16(c, 2)]).collect();
    Proxy { w: pw, h: ph, px }
}

/// Focal length in px of a `w`×`h` image: EXIF focal length times the crop factor
/// (lensfun's camera data), over the 35 mm diagonal.
fn focal_px(meta: &PhotoMeta, w: u32, h: u32) -> Option<f64> {
    let f = meta.focal_length.filter(|f| *f > 0.0)? as f64;
    let crop = crate::lens::find_camera(&meta.make, &meta.model)?.crop;
    (crop > 0.0).then(|| f * crop * (w as f64).hypot(h as f64) / 36f64.hypot(24.0))
}

/// Uploads a decoded raw, demosaics it and measures its noise.
pub fn load_source(gpu: &Gpu, raw: &RawData) -> Result<Source> {
    let (w, h) = (raw.width, raw.height);
    if w > gpu.max_tex || h > gpu.max_tex {
        anyhow::bail!("image {w}x{h} exceeds GPU texture limit {}", gpu.max_tex);
    }
    // Raw samples, packed two u16 per u32.
    let mut packed: Vec<u32> = Vec::with_capacity(raw.data.len().div_ceil(2));
    for ch in raw.data.chunks(2) {
        packed.push(ch[0] as u32 | ((*ch.get(1).unwrap_or(&0) as u32) << 16));
    }
    let lim = gpu.device.limits();
    let need = (packed.len() * 4) as u64;
    anyhow::ensure!(
        need <= lim.max_storage_buffer_binding_size as u64 && need <= lim.max_buffer_size,
        "raw data ({} MB) exceeds this GPU's buffer limit ({} MB)",
        need >> 20,
        (lim.max_storage_buffer_binding_size as u64).min(lim.max_buffer_size) >> 20
    );
    let buf = gpu.storage(&packed, wgpu::BufferUsages::empty());
    drop(packed);
    let pre = raw.wb_as_shot;
    let mut dp = DemParams {
        size: [w, h, 0, 0],
        black: raw.black,
        white: raw.white,
        pre: [pre[0], pre[1], pre[2], 1.0],
        ..Default::default()
    };
    if let RawLayout::Bayer(pat) = raw.layout {
        dp.pat = [pat[0] as u32, pat[1] as u32, pat[2] as u32, pat[3] as u32];
    }
    let keep = RawKeep { buf, dp, layout: raw.layout };
    let read_noise = raw.dark_noise();
    let (tex, mips) = develop(gpu, &keep, w, h, 0.0, read_noise);
    let proxy = read_proxy(gpu, &tex, w, h, mips);

    let camera = CameraColor::new(&raw.color_matrices, raw.wb_as_shot);
    let as_shot_xy = camera.as_shot_xy();
    let view = tex.create_view(&Default::default());
    let mut src = Source {
        tex,
        view,
        w,
        h,
        mips,
        camera,
        as_shot_xy,
        auto_xy: as_shot_xy,
        noise: [[0.0; 2]; NOISE_LEVELS],
        meta: raw.meta.clone(),
        turns: raw.orientation_turns,
        flip: raw.orientation_flip,
        proxy,
        speckles: 0.0,
        read_noise,
        focal_px: focal_px(&raw.meta, w, h),
        raw: std::sync::Arc::new(keep),
    };
    src.auto_xy = crate::auto::auto_white(&src);
    {
        let (a, b) = (crate::color::xy_to_temp_tint(src.as_shot_xy), crate::color::xy_to_temp_tint(src.auto_xy));
        log::debug!("white balance: as shot {:.0} K / {:.0}, auto {:.0} K / {:.0}", a.0, a.1, b.0, b.1);
    }
    src.noise = measure_noise(gpu, &src);
    log::debug!("noise table {:?}", src.noise);
    Ok(src)
}

impl Source {
    /// The same photo demosaiced with another speckle removal.
    pub fn with_speckles(&self, gpu: &Gpu, speckles: f32) -> Source {
        let (tex, mips) = develop(gpu, &self.raw, self.w, self.h, speckles, self.read_noise);
        let proxy = read_proxy(gpu, &tex, self.w, self.h, mips);
        let view = tex.create_view(&Default::default());
        let mut src = Source {
            tex,
            view,
            w: self.w,
            h: self.h,
            mips,
            camera: self.camera.clone(),
            as_shot_xy: self.as_shot_xy,
            auto_xy: self.auto_xy,
            noise: self.noise,
            meta: self.meta.clone(),
            turns: self.turns,
            flip: self.flip,
            proxy,
            speckles,
            read_noise: self.read_noise,
            focal_px: self.focal_px,
            raw: self.raw.clone(),
        };
        src.noise = measure_noise(gpu, &src);
        src
    }
}

/// `src`, or the same photo demosaiced again if the settings ask for another speckle
/// removal.
pub fn source_for(gpu: &Gpu, src: std::sync::Arc<Source>, s: &Settings) -> std::sync::Arc<Source> {
    if src.speckles == s.detail.speckles {
        src
    } else {
        std::sync::Arc::new(src.with_speckles(gpu, s.detail.speckles))
    }
}

/// Measures per-level wavelet noise on a central full-resolution crop.
fn measure_noise(gpu: &Gpu, src: &Source) -> [[f32; 2]; NOISE_LEVELS] {
    let cw = src.w.min(2048);
    let ch = src.h.min(2048);
    let mut s = Settings::default();
    s.optics.enable_profile = false;
    s.geometry.crop_w = cw as f32 / src.w as f32;
    s.geometry.crop_h = ch as f32 / src.h as f32;
    // Work in sensor orientation for simplicity.
    let extra = (4 - src.turns) % 4;
    s.geometry.quarter_turns = extra;
    let params = build_params(src, &s, &RenderOpts::stats(), None, 1.0, [0, 0, cw, ch], (cw, ch));
    let pb = gpu.uniform(&params);
    let mut pool = TexPool::default();
    let a = pool.get(gpu, "stA", cw, ch, F::Rgba16Float);
    let b = pool.get(gpu, "stB", cw, ch, F::Rgba16Float);
    let c = pool.get(gpu, "stC", cw, ch, F::Rgba16Float);
    let dummy_masks = gpu.storage(&[GpuMask::default()], wgpu::BufferUsages::empty());
    let hist = gpu.storage(&vec![0u32; NOISE_LEVELS * 1024], wgpu::BufferUsages::COPY_SRC);
    let mut enc = gpu.encoder();
    gpu.dispatch(
        &mut enc,
        "resample",
        &Binds::new().buf(0, &pb).buf(1, &dummy_masks).view(3, &src.view).view(8, &a.1),
        cw,
        ch,
    );
    let pp = gpu.uniform(&PassParams { i: [cw as i32, ch as i32, 0, 0], ..Default::default() });
    gpu.dispatch(&mut enc, "nr_fwd", &Binds::new().buf(12, &pp).view(3, &a.1).view(8, &b.1), cw, ch);
    let mut cur = (&b, &c);
    for l in 0..NOISE_LEVELS {
        let pp = gpu.uniform(&PassParams {
            a: [(1u32 << l) as f32, 1.0, 1.0, 1.0],
            b: [0.0, 0.0, 1e6, 1e6],
            i: [cw as i32, ch as i32, l as i32, 0],
            ..Default::default()
        });
        gpu.dispatch(&mut enc, "nr_stats", &Binds::new().buf(12, &pp).buf(15, &hist).view(3, &cur.0.1).view(8, &cur.1.1), cw, ch);
        cur = (cur.1, cur.0);
    }
    let rb = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hist rb"),
        size: (NOISE_LEVELS * 1024 * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    enc.copy_buffer_to_buffer(&hist, 0, &rb, 0, rb.size());
    gpu.submit_wait(enc);
    let data = gpu.read_buffer(&rb);
    let hist: Vec<u32> = data.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let mut out = [[0.0f32; 2]; NOISE_LEVELS];
    for (l, o) in out.iter_mut().enumerate() {
        for c in 0..2 {
            let hh = &hist[(l * 2 + c) * 512..(l * 2 + c + 1) * 512];
            let total: u64 = hh.iter().map(|&v| v as u64).sum();
            let target = total / 4;
            let mut acc = 0u64;
            let mut q = 0.0f32;
            for (bin, &v) in hh.iter().enumerate() {
                acc += v as u64;
                if acc >= target {
                    q = 2f32.powf((bin as f32 + 0.5) / 16.0 - 20.0);
                    break;
                }
            }
            // 25th percentile of |N(0,σ)| is 0.3186σ; of a 2D Rayleigh it is 0.7585σ.
            o[c] = q / if c == 0 { 0.3186 } else { 0.7585 };
        }
    }
    // Robustness: coarse levels pick up image structure; keep the decay plausible.
    for l in 1..NOISE_LEVELS {
        for c in 0..2 {
            out[l][c] = out[l][c].min(out[l - 1][c] * 0.9);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Display,
    Export,
    Stats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Quality {
    /// Processed at the output scale from the mip chain: quick, used while interacting.
    Fast,
    /// Processed at full resolution and downscaled with Lanczos-3: what an export of
    /// that size shows (detail, sharpening, noise and grain included).
    Full,
}

#[derive(Clone, Debug)]
pub struct RenderOpts {
    /// Output pixels per full-resolution pixel (≤ 1).
    pub scale: f32,
    pub quality: Quality,
    pub target: Target,
    pub output: std::sync::Arc<OutputTransform>,
    /// 0 none, 1 mask, 2 hsl point, 3 highlight clipping, 4 shadow clipping,
    /// 5 luminance (sharpening), 6 sharpening edge mask, 7 clipping indicators (index:
    /// 1 shadows, 2 highlights, 3 both).
    pub overlay: (u32, u32),
    pub film: Option<std::sync::Arc<crate::film::FilmLut>>,
}

impl RenderOpts {
    pub fn stats() -> Self {
        Self {
            scale: 1.0,
            quality: Quality::Fast,
            target: Target::Stats,
            output: std::sync::Arc::new(OutputTransform::standard(color::OutputSpace::ProPhoto)),
            overlay: (0, 0),
            film: None,
        }
    }
}

/// Size of the rendered (cropped) image at a scale.
pub fn output_size(src: &Source, s: &Settings, scale: f32) -> (u32, u32) {
    let (ow, oh) = src.oriented_size(s.geometry.quarter_turns);
    let g = crate::geometry::effective(&s.geometry, ow as f32, oh as f32);
    let w = (g.crop_w * ow as f32 * scale).round().max(1.0) as u32;
    let h = (g.crop_h * oh as f32 * scale).round().max(1.0) as u32;
    (w, h)
}

/// Affine (2x3) mapping oriented px -> sensor px for an image mirrored horizontally
/// (if `flip`) and then turned `turns` clockwise quarter turns.
pub fn orient_affine(turns: u8, flip: bool, sw: f32, sh: f32) -> [[f32; 3]; 2] {
    let mut a = match turns % 4 {
        1 => [[0.0, 1.0, 0.0], [-1.0, 0.0, sh]],
        2 => [[-1.0, 0.0, sw], [0.0, -1.0, sh]],
        3 => [[0.0, -1.0, sw], [1.0, 0.0, 0.0]],
        _ => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    };
    if flip {
        a[0] = [-a[0][0], -a[0][1], sw - a[0][2]];
    }
    a
}

/// Applies a 2x3 affine.
pub fn apply_affine(a: &[[f32; 3]; 2], p: [f32; 2]) -> [f32; 2] {
    [a[0][0] * p[0] + a[0][1] * p[1] + a[0][2], a[1][0] * p[0] + a[1][1] * p[1] + a[1][2]]
}

/// Inverse of a 2x3 affine.
pub fn invert_affine(a: &[[f32; 3]; 2]) -> [[f32; 3]; 2] {
    let det = a[0][0] * a[1][1] - a[0][1] * a[1][0];
    let (i00, i01, i10, i11) = (a[1][1] / det, -a[0][1] / det, -a[1][0] / det, a[0][0] / det);
    [
        [i00, i01, -(i00 * a[0][2] + i01 * a[1][2])],
        [i10, i11, -(i10 * a[0][2] + i11 * a[1][2])],
    ]
}

/// Frame px (the oriented, perspective-corrected frame) -> sensor px (ignoring lens
/// distortion), for the eyedropper.
pub fn ori_to_sensor(src: &Source, s: &Settings, p: [f32; 2]) -> [f32; 2] {
    let p = match perspective(src, s) {
        Some(h) => {
            let q = crate::perspective::map(&h, [p[0] as f64, p[1] as f64]);
            [q[0] as f32, q[1] as f32]
        }
        None => p,
    };
    let b = orient_affine(src.total_turns(s.geometry.quarter_turns), src.flip, src.w as f32, src.h as f32);
    apply_affine(&b, p)
}

/// The perspective guides in oriented px.
pub fn guides_oriented(src: &Source, s: &Settings) -> Vec<[f64; 4]> {
    let b = orient_affine(src.total_turns(s.geometry.quarter_turns), src.flip, src.w as f32, src.h as f32);
    let inv = invert_affine(&b);
    let (sw, sh) = (src.w as f32, src.h as f32);
    s.geometry
        .guides
        .iter()
        .map(|g| {
            let a = apply_affine(&inv, [g[0] * sw, g[1] * sh]);
            let c = apply_affine(&inv, [g[2] * sw, g[3] * sh]);
            [a[0] as f64, a[1] as f64, c[0] as f64, c[1] as f64]
        })
        .collect()
}

/// A segment in oriented px as stored in `Geometry::guides` (normalized sensor px).
pub fn guide_from_oriented(src: &Source, s: &Settings, g: [f32; 4]) -> [f32; 4] {
    let b = orient_affine(src.total_turns(s.geometry.quarter_turns), src.flip, src.w as f32, src.h as f32);
    let a = apply_affine(&b, [g[0], g[1]]);
    let c = apply_affine(&b, [g[2], g[3]]);
    let (sw, sh) = (src.w as f32, src.h as f32);
    [a[0] / sw, a[1] / sh, c[0] / sw, c[1] / sh]
}

/// Homography from frame px to oriented px for the settings' perspective guides; None
/// without a correction.
pub fn perspective(src: &Source, s: &Settings) -> Option<crate::perspective::M3> {
    if s.geometry.guides.len() < 2 {
        return None;
    }
    let (ow, oh) = src.oriented_size(s.geometry.quarter_turns);
    crate::perspective::frame_to_oriented(&guides_oriented(src, s), ow as f64, oh as f64, src.focal_px)
}

/// Affine (2x3) mapping work px -> oriented px.
pub fn out_to_ori_affine(src: &Source, s: &Settings, ww: u32, wh: u32) -> [[f32; 3]; 2] {
    let (ow, oh) = src.oriented_size(s.geometry.quarter_turns);
    let g = &crate::geometry::effective(&s.geometry, ow as f32, oh as f32);
    let cw = g.crop_w * ow as f32;
    let chh = g.crop_h * oh as f32;
    let sx = cw / ww as f32;
    let sy = chh / wh as f32;
    let (sa, ca) = g.angle.to_radians().sin_cos();
    let cx = g.crop_cx * ow as f32;
    let cy = g.crop_cy * oh as f32;
    // ori = C + R * diag(sx, sy) * (p - (ww/2, wh/2))
    let a = [[ca * sx, -sa * sy], [sa * sx, ca * sy]];
    let ox = ww as f32 * 0.5;
    let oy = wh as f32 * 0.5;
    [
        [a[0][0], a[0][1], cx - a[0][0] * ox - a[0][1] * oy],
        [a[1][0], a[1][1], cy - a[1][0] * ox - a[1][1] * oy],
    ]
}

/// Glow (halation) first-bounce sigma as a fraction of the long edge.
/// Size 31 ≈ 65 µm on a 36 mm frame, spektrafilm's Kodak Gold 200 value.
pub fn glow_sigma(size: f32) -> f32 {
    0.0005 * (6.0 * size / 100.0).exp2()
}

/// Parameters for processing `region` (x, y, w, h in px at `scale`) of a whole frame
/// of `full` px at that scale.
pub fn build_params(
    src: &Source,
    s: &Settings,
    o: &RenderOpts,
    lens: Option<&LensCorrection>,
    scale: f32,
    region: [u32; 4],
    full: (u32, u32),
) -> GpuParams {
    let mut p = GpuParams::default();
    let (ow, oh) = src.oriented_size(s.geometry.quarter_turns);
    let (ww, wh) = full;
    let long = ww.max(wh) as f32;
    p.out_size = [region[2] as f32, region[3] as f32, scale, long];
    // Mip level for downscaled sampling.
    let lod = (1.0 / scale.max(1e-6)).log2().max(0.0);
    p.src_size = [src.w as f32, src.h as f32, src.mips as f32, if lod < 0.25 { 0.0 } else { lod }];
    let mut a = out_to_ori_affine(src, s, ww, wh);
    // Region-local px -> whole-frame px -> oriented px.
    let (rx, ry) = (region[0] as f32, region[1] as f32);
    for row in &mut a {
        row[2] += row[0] * rx + row[1] * ry;
    }
    p.out_to_ori0 = [a[0][0], a[0][1], a[0][2], 0.0];
    p.out_to_ori1 = [a[1][0], a[1][1], a[1][2], 0.0];
    p.region = [rx, ry, ww as f32, wh as f32];
    let b = orient_affine(src.total_turns(s.geometry.quarter_turns), src.flip, src.w as f32, src.h as f32);
    p.ori_to_src0 = [b[0][0], b[0][1], b[0][2], 0.0];
    p.ori_to_src1 = [b[1][0], b[1][1], b[1][2], 0.0];
    p.ori_size = [ow as f32, oh as f32, 1.0 / ow.max(oh) as f32, 0.0];
    if let Some(h) = perspective(src, s) {
        let r = |i: usize| [h[i][0] as f32, h[i][1] as f32, h[i][2] as f32];
        let [a, b, c] = [r(0), r(1), r(2)];
        p.persp0 = [a[0], a[1], a[2], 1.0];
        p.persp1 = [b[0], b[1], b[2], lod];
        p.persp2 = [c[0], c[1], c[2], 0.0];
    }
    // Shadow cast: strength and the read noise per channel in the demosaiced
    // (pre-multiplied) image.
    if s.detail.shadow_cast > 0.0 {
        let pm = src.camera.pre_mul;
        let rn = src.read_noise;
        p.shadow = [s.detail.shadow_cast / 100.0, rn[0] * pm[0] as f32, rn[1] * pm[1] as f32, rn[2] * pm[2] as f32];
    }

    // White balance.
    let xy = src.white_xy(s);
    let (k, m, clip) = wb_split(&src.camera, xy);
    p.cam0 = row(&m, 0);
    p.cam1 = row(&m, 1);
    p.cam2 = row(&m, 2);
    p.wb_k = [k[0] as f32, k[1] as f32, k[2] as f32, clip as f32];

    if let Some(l) = lens.filter(|_| s.optics.enable_profile) {
        l.fill(&mut p, s, src.w, src.h);
    }

    let b = &s.basic;
    p.basic0 = [b.exposure, b.contrast / 100.0, b.highlights / 100.0, b.shadows / 100.0];
    p.basic1 = [b.whites / 100.0, b.blacks / 100.0, b.texture / 100.0, b.clarity / 100.0];
    p.basic2 = [b.dehaze / 100.0, 0.0, 0.0, 0.0];
    p.basic3 = [b.vibrance / 100.0, b.saturation / 100.0, 0.0, 0.0];

    let d = &s.detail;
    p.sharpen = [d.sharpen_amount / 100.0, d.sharpen_radius, d.sharpen_detail / 100.0, d.sharpen_masking / 100.0];

    let g = &s.grading;
    let wheel = |w: &crate::settings::Wheel| [w.hue.to_radians(), w.sat / 100.0, w.lum / 100.0, 0.0];
    p.grade_s = wheel(&g.shadows);
    p.grade_m = wheel(&g.midtones);
    p.grade_h = wheel(&g.highlights);
    p.grade_x = [g.blending / 100.0, g.balance / 100.0, 0.0, 0.0];

    let e = &s.effects;
    // Only darkening vignettes (an older sidecar may hold a positive amount).
    p.vignette = [e.vignette_amount.min(0.0) / 100.0, e.vignette_midpoint / 100.0, e.vignette_roundness / 100.0, e.vignette_feather / 100.0];
    p.vignette2 = [e.vignette_highlights / 100.0, ww as f32 / wh as f32, 0.0, 0.0];
    // Grain size in full-resolution pixels, relative to a 24 MP frame.
    let ref_scale = (ow.max(oh) as f32 / 6000.0).max(0.25);
    // Amount 100 = log-exposure std 0.25 at middle grey.
    p.grain = [e.grain_amount / 100.0 * 0.25, (1.0 + e.grain_size / 100.0 * 4.0) * ref_scale, e.grain_roughness / 100.0, e.grain_color / 100.0];
    // Amount 100 = halation strength 0.25 (Kodak Gold 200 red ≈ 0.08).
    p.glow = [e.glow_amount / 100.0 * 0.25, e.glow_threshold / 100.0, e.glow_warmth / 100.0, 0.0];

    let om = &o.output.matrix;
    p.out_mat0 = row(om, 0);
    p.out_mat1 = row(om, 1);
    p.out_mat2 = row(om, 2);
    p.counts = [
        s.masks.iter().filter(|m| m.enabled).count().min(crate::settings::MAX_MASKS) as u32,
        s.hsl.len().min(crate::settings::MAX_HSL_POINTS) as u32,
        o.overlay.0,
        o.overlay.1,
    ];
    p.flags = [o.film.is_some() as u32, 0, 0, 0];
    p
}

/// Splits the camera->ProPhoto conversion for a white point into raw-domain gains `k`
/// (applied before highlight clipping, so clipped areas stay neutral) and a matrix.
pub fn wb_split(cam: &CameraColor, xy: [f64; 2]) -> ([f64; 3], Mat3, f64) {
    let n = cam.xy_to_neutral(xy);
    let pm = cam.pre_mul;
    let k = [1.0 / (n[0] * pm[0]), 1.0 / (n[1] * pm[1]), 1.0 / (n[2] * pm[2])];
    let kmin = k[0].min(k[1]).min(k[2]);
    let k = [k[0] / kmin, k[1] / kmin, k[2] / kmin];
    let m = color::mul(&cam.to_prophoto(xy), &color::diag([1.0 / k[0], 1.0 / k[1], 1.0 / k[2]]));
    // Raw clip in pre-multiplied space is pm_c; after gains, the first channel to clip.
    let clip = (pm[0] * k[0]).min(pm[1] * k[1]).min(pm[2] * k[2]);
    (k, m, clip)
}

fn masks_gpu(src: &Source, s: &Settings) -> Vec<GpuMask> {
    let base_xy = src.white_xy(s);
    let (t0, tint0) = color::xy_to_temp_tint(base_xy);
    let m0 = src.camera.to_prophoto(base_xy);
    let m0i = color::inverse(&m0);
    s.masks
        .iter()
        .filter(|m| m.enabled)
        .take(crate::settings::MAX_MASKS)
        .map(|m| {
            let (geo0, geo1) = match &m.shape {
                MaskShape::Radial { cx, cy, rx, ry, angle, feather, invert } => {
                    ([1.0, *cx, *cy, angle.to_radians()], [*rx, *ry, *feather, if *invert { 1.0 } else { 0.0 }])
                }
                MaskShape::Linear { x0, y0, x1, y1 } => ([2.0, *x0, *y0, 0.0], [*x1, *y1, 0.0, 0.0]),
            };
            let a = &m.adjust;
            let mut g = GpuMask {
                geo0,
                geo1,
                adj0: [a.exposure, a.contrast / 100.0, a.highlights / 100.0, a.shadows / 100.0],
                adj1: [a.whites / 100.0, a.blacks / 100.0, a.texture / 100.0, a.clarity / 100.0],
                adj2: [a.dehaze / 100.0, a.saturation / 100.0, 0.0, 0.0],
                ..Default::default()
            };
            if a.temperature != 0.0 || a.tint != 0.0 {
                // ±100 temperature ≈ ±40 % in mired; tint ±100 ≈ ±50 units.
                let mired = 1.0e6 / t0 * (1.0 - 0.4 * a.temperature as f64 / 100.0);
                let xy = color::temp_tint_to_xy(1.0e6 / mired, tint0 + 50.0 * a.tint as f64 / 100.0);
                let rel = color::mul(&src.camera.to_prophoto(xy), &m0i);
                g.wb0 = [rel[0][0] as f32, rel[0][1] as f32, rel[0][2] as f32, 1.0];
                g.wb1 = row(&rel, 1);
                g.wb2 = row(&rel, 2);
            }
            g
        })
        .collect()
}

fn hsl_gpu(s: &Settings) -> Vec<GpuHsl> {
    s.hsl
        .iter()
        .take(crate::settings::MAX_HSL_POINTS)
        .map(|h| GpuHsl {
            center: [h.hue, h.sat, h.lum, if h.enabled { 1.0 } else { 0.0 }],
            q: [h.q_hue, h.q_sat, h.q_lum, 0.0],
            d: [h.d_hue, h.d_sat / 100.0, h.d_lum / 100.0, 0.0],
        })
        .collect()
}

/// Cache of working textures, re-created when their size changes.
#[derive(Default)]
/// Intermediate textures reused between renders. Entries a render did not use are
/// released at its end, so turning a feature off or zooming out frees GPU memory.
pub struct TexPool {
    map: HashMap<String, (wgpu::Texture, wgpu::TextureView)>,
    used: std::collections::HashSet<String>,
}

impl TexPool {
    pub fn get(&mut self, gpu: &Gpu, name: &str, w: u32, h: u32, f: F) -> (wgpu::Texture, wgpu::TextureView) {
        self.used.insert(name.to_string());
        if let Some((t, v)) = self.map.get(name)
            && t.width() == w
            && t.height() == h
            && t.format() == f
        {
            return (t.clone(), v.clone());
        }
        let t = gpu.tex(name, w, h, f);
        let v = t.create_view(&Default::default());
        self.map.insert(name.to_string(), (t.clone(), v.clone()));
        (t, v)
    }
    pub fn clear(&mut self) {
        self.map.clear();
        self.used.clear();
    }

    fn release_unused(&mut self) {
        let used = std::mem::take(&mut self.used);
        self.map.retain(|k, _| used.contains(k));
    }
}

pub struct Renderer {
    pub pool: TexPool,
    /// Largest tile side (px at the processing scale). Smaller tiles keep each step of
    /// an incremental render short.
    pub tile: u32,
}

pub struct RenderOutput {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub w: u32,
    pub h: u32,
}

/// Guided-filter level/radius for a radius in work pixels.
fn gf_level(radius: f32) -> (i32, i32) {
    let k = (radius / 6.0).log2().ceil().max(0.0) as i32;
    let r = (radius / (1 << k) as f32).round().clamp(1.0, 12.0) as i32;
    (k, r)
}

/// Fast guided filter on log luminance (or dark channel for dehaze). Returns the level
/// and the texture of smoothed linear coefficients (a, b).
#[allow(clippy::too_many_arguments)]
fn run_gf<'a>(
    gpu: &Gpu,
    enc: &mut wgpu::CommandEncoder,
    pool: &mut TexPool,
    base: &dyn Fn() -> Binds<'a>,
    input: &wgpu::TextureView,
    ww: u32,
    wh: u32,
    name: &str,
    radius: f32,
    eps: f32,
    mode: i32,
) -> (i32, (wgpu::Texture, wgpu::TextureView)) {
    let (k, r) = gf_level(radius);
    let lw = ww.div_ceil(1 << k);
    let lh = wh.div_ceil(1 << k);
    let t1 = pool.get(gpu, &format!("{name}1"), lw, lh, F::Rgba32Float);
    let t2 = pool.get(gpu, &format!("{name}2"), lw, lh, F::Rgba32Float);
    let out = pool.get(gpu, name, lw, lh, F::Rgba32Float);
    let pi = PassParams { a: [eps, 0.0, 0.0, 0.0], i: [lw as i32, lh as i32, k, mode], ..Default::default() };
    let p_prep = gpu.uniform(&pi);
    let p_box = gpu.uniform(&PassParams { i: [lw as i32, lh as i32, r, 0], ..pi });
    gpu.dispatch(enc, "gf_prep", &base().buf(12, &p_prep).view(3, input).view(18, &t1.1), lw, lh);
    gpu.dispatch(enc, "box_h", &base().buf(12, &p_box).view(3, &t1.1).view(18, &t2.1), lw, lh);
    gpu.dispatch(enc, "box_v_ab", &base().buf(12, &p_box).view(3, &t2.1).view(18, &t1.1), lw, lh);
    gpu.dispatch(enc, "box_h", &base().buf(12, &p_box).view(3, &t1.1).view(18, &t2.1), lw, lh);
    gpu.dispatch(enc, "box_v", &base().buf(12, &p_box).view(3, &t2.1).view(18, &out.1), lw, lh);
    (k, out)
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

/// Largest processed tile side (px at the processing scale), margins excluded. Bounds
/// GPU memory: about 8 intermediate rgba16f textures of the tile with its margins.
const TILE: u32 = 2048;

fn tile_size() -> u32 {
    // LJOS_TILE overrides it (testing tile seams).
    static T: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("LJOS_TILE").ok().and_then(|v| v.parse().ok()).unwrap_or(TILE))
}

/// One piece of a render: a region processed with its margins, and the output pixels
/// it is responsible for.
#[derive(Clone, Copy, Debug)]
struct Tile {
    /// Processed region (x, y, w, h) in px of the whole frame at the processing scale.
    region: [u32; 4],
    /// Output pixels written (x, y, w, h), in px of the whole frame at the output scale.
    out: [u32; 4],
}

/// Per-render GPU data shared by all tiles.
struct Globals {
    masks: wgpu::Buffer,
    hsl: wgpu::Buffer,
    tone: wgpu::Buffer,
    trc: wgpu::Buffer,
    /// Dehaze airlight (written by the prepass).
    abuf: wgpu::Buffer,
    /// Halation field of the whole frame (prepass), if glow is on.
    glow: Option<(wgpu::Texture, wgpu::TextureView)>,
    dehaze: bool,
}

/// A render in progress: `Renderer::step` processes one tile at a time, so a long
/// full-quality render does not stall the UI.
pub struct Job {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// Output rectangle (x, y, w, h) in px of the whole frame at `opts.scale`.
    pub rect: [u32; 4],
    pub opts: RenderOpts,
    pub settings: Settings,
    lens: Option<LensCorrection>,
    /// Processing scale (1 for full quality below 100 %, else the output scale).
    pscale: f32,
    /// Whole frame at the processing scale.
    full: (u32, u32),
    /// Source px per output px when downscaling after processing.
    ds: Option<(f32, f32)>,
    tiles: Vec<Tile>,
    next: usize,
    g: Globals,
    /// The last submission of this job (prepass or tile).
    pub submitted: Option<wgpu::SubmissionIndex>,
}

impl Job {
    pub fn done(&self) -> bool {
        self.next >= self.tiles.len()
    }
    pub fn progress(&self) -> f32 {
        self.next as f32 / self.tiles.len().max(1) as f32
    }
}

fn nr_levels(d: &crate::settings::Detail, scale: f32) -> usize {
    let koff = (1.0 / scale).log2().max(0.0);
    let top = if d.nr_chroma > 0.0 { CHROMA_LEVELS } else { LUMA_LEVELS };
    ((top - koff).ceil().max(1.0) as usize).min(10)
}

fn any_mask(s: &Settings, f: &dyn Fn(&crate::settings::LocalAdjust) -> f32) -> bool {
    s.masks.iter().any(|m| m.enabled && f(&m.adjust) != 0.0)
}

/// Guided-filter radii (work px) of the active local-contrast tools: tone, clarity,
/// texture, dehaze (0 = off).
fn gf_radii(s: &Settings, scale: f32, long: f32) -> [f32; 4] {
    let b = &s.basic;
    [
        long * 0.03,
        if b.clarity != 0.0 || any_mask(s, &|a| a.clarity) { long * 0.01 } else { 0.0 },
        if b.texture != 0.0 || any_mask(s, &|a| a.texture) { (3.0 * scale).max(1.0) + long * 0.0006 } else { 0.0 },
        if b.dehaze != 0.0 || any_mask(s, &|a| a.dehaze) { long * 0.02 } else { 0.0 },
    ]
}

/// Margin (px) a region needs around its output so that its result equals that of
/// the whole frame, and the alignment of its origin (guided-filter blocks).
fn margins(s: &Settings, scale: f32, long: f32) -> (u32, u32) {
    let d = &s.detail;
    let mut nr_luma = 0u32;
    let mut nr_chroma = 0u32;
    if d.nr_luma > 0.0 || d.nr_chroma > 0.0 {
        let n = nr_levels(d, scale) as u32;
        let nl = n.min(((LUMA_LEVELS - (1.0 / scale).log2().max(0.0)).ceil().max(1.0)) as u32);
        nr_luma = 2 * ((1u32 << nl) - 1);
        nr_chroma = 2 * ((1u32 << n) - 1);
    }
    let mut gf = 0u32;
    let mut kmax = 0;
    for r in gf_radii(s, scale, long) {
        if r > 0.0 {
            let (k, rr) = gf_level(r);
            gf = gf.max((2 * rr as u32 + 1) * (1u32 << k));
            kmax = kmax.max(k);
        }
    }
    // Luma NR feeds the guided filters; chroma NR (coarser) barely changes luminance.
    ((nr_luma + gf).max(nr_chroma) + 12, 1u32 << kmax.max(3))
}

/// Splits `0..len` into near-equal pieces of at most `max`.
fn split(start: u32, len: u32, max: u32) -> Vec<(u32, u32)> {
    let n = len.div_ceil(max.max(1)).max(1);
    let step = len.div_ceil(n);
    (0..n).map(|i| (start + i * step, (start + (i + 1) * step).min(start + len))).filter(|(a, b)| b > a).collect()
}

impl Renderer {
    pub fn new() -> Self {
        Self { pool: TexPool::default(), tile: tile_size() }
    }

    /// Renders `rect` (x, y, w, h in output px; None = the whole frame) to completion.
    /// The caller submits nothing: every tile is submitted as it is recorded.
    pub fn render(
        &mut self,
        gpu: &Gpu,
        src: &Source,
        s: &Settings,
        o: &RenderOpts,
        lens: Option<&LensCorrection>,
        rect: Option<[u32; 4]>,
    ) -> RenderOutput {
        let mut job = self.begin(gpu, src, s, o, lens, rect);
        while !self.step(gpu, src, &mut job) {}
        RenderOutput { w: job.rect[2], h: job.rect[3], texture: job.texture, view: job.view }
    }

    /// Prepares a render: output texture, shared buffers, the whole-frame prepass
    /// (dehaze airlight, glow) and the tile list.
    pub fn begin(
        &mut self,
        gpu: &Gpu,
        src: &Source,
        s: &Settings,
        o: &RenderOpts,
        lens: Option<&LensCorrection>,
        rect: Option<[u32; 4]>,
    ) -> Job {
        let (zw, zh) = output_size(src, s, o.scale);
        let rect = match rect {
            Some(r) => {
                let x = r[0].min(zw - 1);
                let y = r[1].min(zh - 1);
                [x, y, r[2].clamp(1, zw - x), r[3].clamp(1, zh - y)]
            }
            None => [0, 0, zw, zh],
        };
        let pscale = if o.quality == Quality::Full && o.scale < 0.999 { 1.0 } else { o.scale };
        let full = output_size(src, s, pscale);
        let ds = (pscale > o.scale + 1e-6).then(|| (full.0 as f32 / zw as f32, full.1 as f32 / zh as f32));
        let long = full.0.max(full.1) as f32;

        // Shared buffers.
        let mut masks = masks_gpu(src, s);
        if masks.is_empty() {
            masks.push(GpuMask::default());
        }
        let mut hsl = hsl_gpu(s);
        if hsl.is_empty() {
            hsl.push(GpuHsl::default());
        }
        let tone_lut = tone::build_lut(&tone::ToneParams {
            contrast: s.basic.contrast as f64 / 100.0,
            whites: s.basic.whites as f64 / 100.0,
            blacks: s.basic.blacks as f64 / 100.0,
        });
        let dehaze = gf_radii(s, pscale, long)[3] > 0.0;
        let mut g = Globals {
            masks: gpu.storage(&masks, wgpu::BufferUsages::empty()),
            hsl: gpu.storage(&hsl, wgpu::BufferUsages::empty()),
            tone: gpu.storage(&tone_lut, wgpu::BufferUsages::empty()),
            trc: gpu.storage(&o.output.trc_lut, wgpu::BufferUsages::empty()),
            abuf: gpu.storage(&[[1.0f32; 4]; 4], wgpu::BufferUsages::empty()),
            glow: None,
            dehaze,
        };

        // Whole-frame prepass at reduced scales: things that depend on the whole image.
        let mut enc = gpu.encoder();
        let whole = |gpu: &Gpu, enc: &mut wgpu::CommandEncoder, pool: &mut TexPool, g: &Globals, name: &str, sc: f32| {
            let (w, h) = output_size(src, s, sc);
            let pb = gpu.uniform(&build_params(src, s, o, lens, sc, [0, 0, w, h], (w, h)));
            let t = pool.get(gpu, name, w, h, F::Rgba16Float);
            gpu.dispatch(enc, "resample", &Binds::new().buf(0, &pb).buf(1, &g.masks).view(3, &src.view).view(8, &t.1), w, h);
            (t, pb, w, h)
        };
        if dehaze {
            // Airlight from the frame at ~192–384 px.
            let kp = (long / 192.0).log2().floor().max(0.0);
            let (t, pb, _, _) = whole(gpu, &mut enc, &mut self.pool, &g, "preDh", pscale / kp.exp2());
            gpu.dispatch(&mut enc, "dehaze_air", &Binds::new().buf(0, &pb).view(3, &t.1).buf(17, &g.abuf), 256, 1);
        }
        if s.effects.glow_amount > 0.0 {
            // Halation: three gaussian bounces σ√k weighted 4/7, 2/7, 1/7 (spektrafilm),
            // at the largest half-scale step where σ < 3 px.
            let sigma_full = glow_sigma(s.effects.glow_size) * long / pscale;
            let mut gs = pscale * 0.5;
            while sigma_full * gs >= 3.0 && long * gs / pscale > 16.0 {
                gs *= 0.5;
            }
            let (t, pb, w, h) = whole(gpu, &mut enc, &mut self.pool, &g, "preGlow", gs);
            let p = gpu.uniform(&PassParams { i: [w as i32, h as i32, 0, 0], ..Default::default() });
            let src_t = gpu.tex("glowSrc", w, h, F::Rgba16Float);
            let src_v = src_t.create_view(&Default::default());
            gpu.dispatch(&mut enc, "glow_weigh", &Binds::new().buf(0, &pb).buf(12, &p).view(3, &t.1).view(8, &src_v), w, h);
            let tmp = gpu.tex("glowT", w, h, F::Rgba16Float);
            let tmp_v = tmp.create_view(&Default::default());
            let acc: Vec<(wgpu::Texture, wgpu::TextureView)> = (0..2)
                .map(|_| {
                    let t = gpu.tex("glowA", w, h, F::Rgba16Float);
                    let v = t.create_view(&Default::default());
                    (t, v)
                })
                .collect();
            let sigma = sigma_full * gs;
            for k in 0..3usize {
                let sg = sigma * ((k + 1) as f32).sqrt();
                let wk = [4.0, 2.0, 1.0][k] / 7.0;
                let p = gpu.uniform(&PassParams { a: [sg, wk, 0.0, 0.0], i: [w as i32, h as i32, k as i32, 0], ..Default::default() });
                gpu.dispatch(&mut enc, "gblur_h", &Binds::new().buf(12, &p).view(3, &src_v).view(8, &tmp_v), w, h);
                let prev = &acc[(k + 1) % 2];
                gpu.dispatch(&mut enc, "gblur_v_acc", &Binds::new().buf(12, &p).view(3, &tmp_v).view(4, &prev.1).view(8, &acc[k % 2].1), w, h);
            }
            g.glow = Some(acc[0].clone());
        }
        let submitted = Some(gpu.queue.submit([enc.finish()]));

        // Tiles.
        let (margin, align) = margins(s, pscale, long);
        let tile = self.tile.max(256);
        let region = |a: u32, b: u32, m: u32, lim: u32| -> (u32, u32) {
            let x0 = (a.saturating_sub(m) / align) * align;
            (x0, (b + m).min(lim))
        };
        let mut tiles = Vec::new();
        match ds {
            None => {
                for (y0, y1) in split(rect[1], rect[3], tile) {
                    for (x0, x1) in split(rect[0], rect[2], tile) {
                        let (rx0, rx1) = region(x0, x1, margin, full.0);
                        let (ry0, ry1) = region(y0, y1, margin, full.1);
                        tiles.push(Tile { region: [rx0, ry0, rx1 - rx0, ry1 - ry0], out: [x0, y0, x1 - x0, y1 - y0] });
                    }
                }
            }
            Some((sx, sy)) => {
                let m = margin + (3.0 * sx.max(sy)).ceil() as u32 + 2;
                let tx = ((tile as f32 / sx) as u32).max(16);
                let ty = ((tile as f32 / sy) as u32).max(16);
                for (v0, v1) in split(rect[1], rect[3], ty) {
                    for (u0, u1) in split(rect[0], rect[2], tx) {
                        let (rx0, rx1) = region((u0 as f32 * sx) as u32, (u1 as f32 * sx).ceil() as u32, m, full.0);
                        let (ry0, ry1) = region((v0 as f32 * sy) as u32, (v1 as f32 * sy).ceil() as u32, m, full.1);
                        tiles.push(Tile { region: [rx0, ry0, rx1 - rx0, ry1 - ry0], out: [u0, v0, u1 - u0, v1 - v0] });
                    }
                }
            }
        }
        let fmt = match o.target {
            Target::Display => F::Rgba8Unorm,
            _ => F::Rgba16Uint,
        };
        let texture = gpu.tex("out", rect[2], rect[3], fmt);
        let view = texture.create_view(&Default::default());
        Job {
            texture,
            view,
            rect,
            opts: o.clone(),
            settings: s.clone(),
            lens: lens.cloned(),
            pscale,
            full,
            ds,
            tiles,
            next: 0,
            g,
            submitted,
        }
    }

    /// Processes and submits the next tile. Returns true when the job is complete.
    pub fn step(&mut self, gpu: &Gpu, src: &Source, job: &mut Job) -> bool {
        if job.done() {
            return true;
        }
        let t = job.tiles[job.next];
        let mut enc = gpu.encoder();
        let s = &job.settings;
        let o = &job.opts;
        let params = build_params(src, s, o, job.lens.as_ref(), job.pscale, t.region, job.full);
        let pb = gpu.uniform(&params);
        let cur = self.process(gpu, &mut enc, src, job, &pb, t.region);
        let g = &job.g;
        let base = || Binds::new().buf(0, &pb).buf(1, &g.masks).buf(2, &g.hsl).buf(10, &g.tone).buf(11, &g.trc).buf(17, &g.abuf);
        let display = o.target == Target::Display;
        let out_off = [(t.out[0] - job.rect[0]) as f32, (t.out[1] - job.rect[1]) as f32, 0.0, 0.0];
        match job.ds {
            None => {
                let p = gpu.uniform(&PassParams {
                    c: out_off,
                    i: [t.out[2] as i32, t.out[3] as i32, (t.out[0] - t.region[0]) as i32, (t.out[1] - t.region[1]) as i32],
                    ..Default::default()
                });
                let fb = base().buf(12, &p).view(3, &cur.1);
                if display {
                    gpu.dispatch(&mut enc, "finish_display", &fb.view(13, &job.view), t.out[2], t.out[3]);
                } else {
                    gpu.dispatch(&mut enc, "finish_export", &fb.view(14, &job.view), t.out[2], t.out[3]);
                }
            }
            Some((sx, sy)) => {
                let (rw, rh) = (t.region[2], t.region[3]);
                let lin = self.pool.get(gpu, "lin", rw, rh, F::Rgba16Float);
                gpu.dispatch(&mut enc, "finish_linear", &base().view(3, &cur.1).view(8, &lin.1), rw, rh);
                let hx = self.pool.get(gpu, "dsH", t.out[2], rh, F::Rgba16Float);
                let p = gpu.uniform(&PassParams {
                    a: [sx, sy, 0.0, 0.0],
                    b: [t.out[0] as f32, t.out[1] as f32, t.region[0] as f32, t.region[1] as f32],
                    c: out_off,
                    i: [t.out[2] as i32, rh as i32, 0, 0],
                    ..Default::default()
                });
                gpu.dispatch(&mut enc, "ds_h", &base().buf(12, &p).view(3, &lin.1).view(8, &hx.1), t.out[2], rh);
                let p = gpu.uniform(&PassParams {
                    a: [sx, sy, 0.0, 0.0],
                    b: [t.out[0] as f32, t.out[1] as f32, t.region[0] as f32, t.region[1] as f32],
                    c: out_off,
                    i: [t.out[2] as i32, t.out[3] as i32, 0, 0],
                    ..Default::default()
                });
                let fb = base().buf(12, &p).view(3, &hx.1);
                if display {
                    gpu.dispatch(&mut enc, "ds_v_display", &fb.view(13, &job.view), t.out[2], t.out[3]);
                } else {
                    gpu.dispatch(&mut enc, "ds_v_export", &fb.view(14, &job.view), t.out[2], t.out[3]);
                }
            }
        }
        job.submitted = Some(gpu.queue.submit([enc.finish()]));
        job.next += 1;
        if job.done() {
            self.pool.release_unused();
            return true;
        }
        false
    }

    /// Records stages 1–7 for one region; returns the processed (scene → display-referred,
    /// pre-finish) region texture.
    fn process(
        &mut self,
        gpu: &Gpu,
        enc: &mut wgpu::CommandEncoder,
        src: &Source,
        job: &Job,
        pb: &wgpu::Buffer,
        region: [u32; 4],
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let s = &job.settings;
        let o = &job.opts;
        let scale = job.pscale;
        let g = &job.g;
        let (ww, wh) = (region[2], region[3]);
        let long = job.full.0.max(job.full.1) as f32;
        let pool = &mut self.pool;
        let a = pool.get(gpu, "A", ww, wh, F::Rgba16Float);
        let b = pool.get(gpu, "B", ww, wh, F::Rgba16Float);
        let pp = |gpu: &Gpu, p: PassParams| gpu.uniform(&p);
        let size_i = [ww as i32, wh as i32, 0, 0];
        let base = || Binds::new().buf(0, pb).buf(1, &g.masks).buf(2, &g.hsl).buf(10, &g.tone).buf(11, &g.trc).buf(17, &g.abuf);

        // 1. resample
        gpu.dispatch(enc, "resample", &base().view(3, &src.view).view(8, &a.1), ww, wh);
        let mut cur = a.clone();
        let mut other = b.clone();

        // 2. noise reduction
        let d = &s.detail;
        if d.nr_luma > 0.0 || d.nr_chroma > 0.0 {
            let koff = (1.0 / scale).log2().max(0.0);
            let s0 = pool.get(gpu, "nrS0", ww, wh, F::Rgba16Float);
            let s1 = pool.get(gpu, "nrS1", ww, wh, F::Rgba16Float);
            let acc0 = pool.get(gpu, "nrA0", ww, wh, F::Rgba16Float);
            let acc1 = pool.get(gpu, "nrA1", ww, wh, F::Rgba16Float);
            let p0 = pp(gpu, PassParams { i: size_i, ..Default::default() });
            gpu.dispatch(enc, "nr_fwd", &base().buf(12, &p0).view(3, &cur.1).view(8, &s0.1), ww, wh);
            let n = nr_levels(d, scale);
            let (mut sc, mut sn) = (&s0, &s1);
            let (mut ac, mut an) = (&acc0, &acc1);
            let luma_m = d.nr_luma / 100.0 * 2.2;
            let chroma_m = d.nr_chroma / 100.0 * 4.0;
            for i in 0..n {
                let f = i as f32 + koff;
                let sig = |c: usize| {
                    let f0 = f.floor() as usize;
                    let t = f - f0 as f32;
                    let a = src.noise[f0.min(NOISE_LEVELS - 1)][c].max(1e-7);
                    let b = src.noise[(f0 + 1).min(NOISE_LEVELS - 1)][c].max(1e-7);
                    (a.ln() * (1.0 - t) + b.ln() * t).exp()
                };
                let fine = (-f).exp2();
                let my = if f < LUMA_LEVELS { luma_m * (1.0 - 0.7 * d.nr_luma_detail / 100.0 * fine) } else { 0.0 };
                let mc = if f < CHROMA_LEVELS { chroma_m * (1.0 - 0.8 * d.nr_chroma_detail / 100.0 * fine) } else { 0.0 };
                let edge_y = 3.0 - 1.8 * d.nr_luma_detail / 100.0;
                let edge_c = 2.0 + 4.0 * (1.0 - d.nr_chroma_detail / 100.0);
                let p = pp(
                    gpu,
                    PassParams {
                        a: [(1u32 << i) as f32, sig(0), sig(1), if i == 0 { 1.0 } else { 0.0 }],
                        b: [my, mc, edge_y, edge_c],
                        i: size_i,
                        ..Default::default()
                    },
                );
                gpu.dispatch(enc, "nr_level", &base().buf(12, &p).view(3, &sc.1).view(4, &ac.1).view(8, &sn.1).view(9, &an.1), ww, wh);
                std::mem::swap(&mut sc, &mut sn);
                std::mem::swap(&mut ac, &mut an);
            }
            gpu.dispatch(enc, "nr_inv", &base().buf(12, &p0).view(3, &sc.1).view(4, &ac.1).view(8, &other.1), ww, wh);
            std::mem::swap(&mut cur, &mut other);
        }

        // 3. guided filters on the scene-linear image (pre-exposure)
        let radii = gf_radii(s, scale, long);
        let (kt, tone_c) = run_gf(gpu, enc, pool, &base, &cur.1, ww, wh, "gfTone", radii[0], 0.35, 0);
        let (kc, clar_c) = if radii[1] > 0.0 {
            run_gf(gpu, enc, pool, &base, &cur.1, ww, wh, "gfClar", radii[1], 0.12, 0)
        } else {
            (0, tone_c.clone())
        };
        let (kx, tex_c) = if radii[2] > 0.0 {
            run_gf(gpu, enc, pool, &base, &cur.1, ww, wh, "gfTex", radii[2], 0.03, 0)
        } else {
            (0, tone_c.clone())
        };
        let (kd, dh_c) = if g.dehaze {
            run_gf(gpu, enc, pool, &base, &cur.1, ww, wh, "gfDh", radii[3], 0.01, 1)
        } else {
            (-1, tone_c.clone())
        };

        // 4. tone (glow from the prepass)
        let film_view;
        let film_on = o.film.is_some();
        let (fx0, fx1) = o.film.as_ref().map(|f| (f.ev_min, f.ev_max)).unwrap_or((-8.0, 8.0));
        let p = pp(
            gpu,
            PassParams {
                a: [tone::X0 as f32, tone::X1 as f32, tone::LUT_SIZE as f32, if film_on { 1.0 } else { 0.0 }],
                b: [fx0, fx1, 0.0, 0.0],
                i: [kt, kc, kx, kd],
                ..Default::default()
            },
        );
        let mut tb_binds =
            base().buf(12, &p).view(3, &cur.1).view(4, &tone_c.1).view(5, &clar_c.1).view(6, &tex_c.1).view(19, &dh_c.1).view(8, &other.1);
        if let Some(f) = &o.film {
            film_view = f.view(gpu);
            tb_binds = tb_binds.view(16, &film_view);
        }
        if let Some(gl) = &g.glow {
            tb_binds = tb_binds.view(20, &gl.1);
        }
        gpu.dispatch(enc, "tone", &tb_binds, ww, wh);
        std::mem::swap(&mut cur, &mut other);

        // 5. color
        gpu.dispatch(enc, "color", &base().view(3, &cur.1).view(8, &other.1), ww, wh);
        std::mem::swap(&mut cur, &mut other);

        // 6. sharpening (radius in full-res pixels; skipped when sub-pixel in the preview)
        let sigma = d.sharpen_radius * scale;
        if d.sharpen_amount > 0.0 && sigma >= 0.3 {
            let amount = d.sharpen_amount / 100.0 * 1.2 * scale.min(1.0).sqrt();
            let p = pp(
                gpu,
                PassParams {
                    a: [amount, sigma.max(0.5), 0.004 + 0.12 * (d.sharpen_detail / 100.0).powi(2), d.sharpen_masking / 100.0 * 0.08],
                    i: size_i,
                    ..Default::default()
                },
            );
            gpu.dispatch(enc, "sharpen", &base().buf(12, &p).view(3, &cur.1).view(8, &other.1), ww, wh);
            std::mem::swap(&mut cur, &mut other);
        }
        cur
    }
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn split_covers() {
        assert_eq!(split(10, 5000, 2048), vec![(10, 1677), (1677, 3344), (3344, 5010)]);
        assert_eq!(split(0, 100, 2048), vec![(0, 100)]);
    }
}

/// Histogram (R, G, B, luminance; 256 bins each) of a display texture: records and
/// submits it, and returns the buffer it is copied to.
/// Map it once the work is done and read it with `histogram_parse` (no wait here).
pub fn histogram_submit(gpu: &Gpu, view: &wgpu::TextureView, w: u32, h: u32) -> wgpu::Buffer {
    let hist = gpu.storage(&vec![0u32; 1024], wgpu::BufferUsages::COPY_SRC);
    let rb = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("histo rb"),
        size: 4096,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = gpu.encoder();
    gpu.dispatch(&mut enc, "histo", &Binds::new().view(3, view).buf(15, &hist), w, h);
    enc.copy_buffer_to_buffer(&hist, 0, &rb, 0, 4096);
    gpu.queue.submit(Some(enc.finish()));
    rb
}

/// The histogram from the mapped bytes of a `histogram_submit` buffer.
pub fn histogram_parse(data: &[u8]) -> [u32; 1024] {
    let mut out = [0u32; 1024];
    for (o, c) in out.iter_mut().zip(data.chunks_exact(4)) {
        *o = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
    }
    out
}
