//! Raw file decoding (via `rawler`) into a compact, GPU-ready representation.

use anyhow::{Context, Result, anyhow, bail};
use rawler::RawImage;
use rawler::decoders::{Orientation, RawDecodeParams};
use rawler::imgop::xyz::Illuminant;
use rawler::rawimage::{RawImageData, RawPhotometricInterpretation};
use rawler::rawsource::RawSource;
use std::path::Path;

/// File extensions treated as raw photos.
pub const RAW_EXTENSIONS: &[&str] = &[
    "nef", "nrw", "dng", "cr2", "cr3", "crw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "srw", "erf", "kdc",
    "dcr", "mos", "mef", "mrw", "3fr", "iiq", "x3f",
];

pub fn is_raw_path(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| RAW_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

#[derive(Clone, Debug, Default)]
pub struct PhotoMeta {
    pub make: String,
    pub model: String,
    pub lens: String,
    pub focal_length: Option<f32>,
    pub fnumber: Option<f32>,
    pub exposure_time: Option<(u32, u32)>,
    pub iso: Option<u32>,
    pub date_time: Option<String>,
    pub focus_distance: Option<f32>,
    pub lens_focal_range: Option<(f32, f32)>,
    /// Every EXIF and GPS field the raw has (rawler's reading), passed on to exports.
    pub exif: rawler::exif::Exif,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RawLayout {
    /// 2x2 Bayer CFA; pattern[row*2+col] is 0=R, 1=G, 2=B for the cropped image origin.
    Bayer([u8; 4]),
    /// Three samples per pixel (linear DNG etc.)
    Rgb,
}

/// A decoded raw image, cropped to its default crop area.
pub struct RawData {
    pub width: u32,
    pub height: u32,
    pub layout: RawLayout,
    pub data: Vec<u16>,
    /// Black/white levels per 2x2 CFA position (relative to the cropped origin).
    pub black: [f32; 4],
    pub white: [f32; 4],
    /// As-shot white balance multipliers (camera RGB, green = 1).
    pub wb_as_shot: [f32; 3],
    /// XYZ -> camera matrices (DNG ColorMatrix convention) with their illuminant temperature.
    pub color_matrices: Vec<(f32, [[f32; 3]; 3])>,
    /// Clockwise quarter turns needed to display upright (after `orientation_flip`).
    pub orientation_turns: u8,
    /// Mirror horizontally first (EXIF orientations 2, 4, 5, 7).
    pub orientation_flip: bool,
    pub meta: PhotoMeta,
}

impl RawData {
    pub fn megapixels(&self) -> f32 {
        (self.width as f32 * self.height as f32) / 1.0e6
    }

    /// Read noise per color (R, G, B), as a fraction of the black-to-white range; 0
    /// where the photo has no dark area to measure it.
    ///
    /// Measured on 32 px blocks whose signal is near black: between 20 % and 60 % of
    /// their samples are at or below the black level. There the noise is Gaussian around
    /// a small mean μ, possibly clipped at black (Nikon clips in the camera; Ljós clips
    /// when it subtracts the black level), and the upper quantiles are untouched by the
    /// clip: q90 − q75 = σ·(1.2816 − 0.6745). The median over the blocks is kept.
    pub fn dark_noise(&self) -> [f32; 3] {
        let (w, h) = (self.width as usize, self.height as usize);
        const B: usize = 32;
        let (nbx, nby) = (w / B, h / B);
        if nbx == 0 || nby == 0 {
            return [0.0; 3];
        }
        // At most about 20 000 blocks.
        let stride = ((nbx * nby) as f64 / 20000.0).sqrt().ceil().max(1.0) as usize;
        let mut est: [Vec<f32>; 3] = Default::default();
        let mut s: [Vec<f32>; 3] = Default::default();
        for by in (0..nby).step_by(stride) {
            for bx in (0..nbx).step_by(stride) {
                for v in &mut s {
                    v.clear();
                }
                for y in by * B..(by + 1) * B {
                    for x in bx * B..(bx + 1) * B {
                        match self.layout {
                            RawLayout::Bayer(pat) => {
                                let pos = (y & 1) * 2 + (x & 1);
                                let n = (self.data[y * w + x] as f32 - self.black[pos]) / (self.white[pos] - self.black[pos]).max(1.0);
                                s[pat[pos] as usize].push(n);
                            }
                            RawLayout::Rgb => {
                                for c in 0..3 {
                                    let n = (self.data[(y * w + x) * 3 + c] as f32 - self.black[c]) / (self.white[c] - self.black[c]).max(1.0);
                                    s[c].push(n);
                                }
                            }
                        }
                    }
                }
                for c in 0..3 {
                    let v = &mut s[c];
                    if v.len() < 64 {
                        continue;
                    }
                    v.sort_by(|a, b| a.total_cmp(b));
                    let z = v.partition_point(|&n| n <= 0.0) as f32 / v.len() as f32;
                    if (0.2..=0.6).contains(&z) {
                        let q = |p: f32| v[((v.len() - 1) as f32 * p).round() as usize];
                        est[c].push((q(0.90) - q(0.75)) / 0.6071);
                    }
                }
            }
        }
        let mut out = [0.0; 3];
        for c in 0..3 {
            let e = &mut est[c];
            if e.len() >= 8 {
                e.sort_by(|a, b| a.total_cmp(b));
                out[c] = e[e.len() / 2];
            }
        }
        log::debug!("black {:?}, read noise {:?} ({} {} {} blocks)", self.black, out, est[0].len(), est[1].len(), est[2].len());
        out
    }
}

fn illuminant_temperature(i: Illuminant) -> Option<f32> {
    use Illuminant::*;
    Some(match i {
        A | Tungsten => 2850.0,
        IsoStudioTungsten => 3200.0,
        D50 => 5000.0,
        D55 | Daylight | FineWeather | Flash | B => 5500.0,
        D65 | CloudyWeather => 6500.0,
        D75 | Shade => 7500.0,
        DaylightFluorescent => 6430.0,
        DaylightWhiteFluorescent => 5000.0,
        CoolWhiteFluorescent | Fluorescent => 4150.0,
        WhiteFluorescent => 3450.0,
        C => 6770.0,
        _ => return None,
    })
}

/// EXIF orientation as (horizontal mirror first, then clockwise quarter turns).
/// 2 = mirror; 4 = mirror + 180°; 5 (transpose) = mirror + 270°; 7 (transverse) = mirror + 90°.
pub fn orientation_parts(exif: u16) -> (bool, u8) {
    match exif {
        2 => (true, 0),
        3 => (false, 2),
        4 => (true, 2),
        5 => (true, 3),
        6 => (false, 1),
        7 => (true, 1),
        8 => (false, 3),
        _ => (false, 0),
    }
}

fn orientation_exif(o: Orientation) -> u16 {
    match o {
        Orientation::HorizontalFlip => 2,
        Orientation::Rotate180 => 3,
        Orientation::VerticalFlip => 4,
        Orientation::Transpose => 5,
        Orientation::Rotate90 => 6,
        Orientation::Transverse => 7,
        Orientation::Rotate270 => 8,
        _ => 1,
    }
}

/// The camera's EXIF orientation. rawler fills `RawImage::orientation` only for DNG, so
/// the EXIF tag (IFD0, as every format stores it) comes first.
fn camera_orientation(md: Option<&rawler::decoders::RawMetadata>, img: &RawImage) -> u16 {
    md.and_then(|m| m.exif.orientation)
        .filter(|o| (1..=8).contains(o))
        .unwrap_or_else(|| orientation_exif(img.orientation))
}

/// Without decoding the pixels: the camera's EXIF orientation, the orientation rawler
/// reports (what Ljós used before it read the EXIF tag), and the size of the default
/// crop in sensor orientation.
pub fn orientation_info(path: &Path) -> Result<(u16, u16, u32, u32)> {
    let src = RawSource::new(path).with_context(|| format!("opening {}", path.display()))?;
    let dec = rawler::get_decoder(&src).map_err(|e| anyhow!("{e:?}"))?;
    let params = RawDecodeParams::default();
    let img = dec.raw_image(&src, &params, true).map_err(|e| anyhow!("{e:?}"))?;
    let md = dec.raw_metadata(&src, &params).ok();
    let (w, h) = img.crop_area.or(img.active_area).map(|r| (r.d.w, r.d.h)).unwrap_or((img.width, img.height));
    Ok((camera_orientation(md.as_ref(), &img), orientation_exif(img.orientation), w as u32, h as u32))
}

fn rat(r: &rawler::formats::tiff::value::Rational) -> Option<f32> {
    if r.d == 0 { None } else { Some(r.n as f32 / r.d as f32) }
}

pub fn read_meta(path: &Path) -> Result<PhotoMeta> {
    let src = RawSource::new(path).with_context(|| format!("opening {}", path.display()))?;
    let dec = rawler::get_decoder(&src).map_err(|e| anyhow!("{e:?}"))?;
    let md = dec.raw_metadata(&src, &RawDecodeParams::default()).map_err(|e| anyhow!("{e:?}"))?;
    Ok(meta_from(&md))
}

fn meta_from(md: &rawler::decoders::RawMetadata) -> PhotoMeta {
    let ex = &md.exif;
    let lens_name = md
        .lens
        .as_ref()
        .map(|l| l.lens_name.clone())
        .or_else(|| ex.lens_model.clone())
        .unwrap_or_default();
    PhotoMeta {
        make: md.make.clone(),
        model: md.model.clone(),
        lens: lens_name.trim().to_string(),
        focal_length: ex.focal_length.as_ref().and_then(rat),
        fnumber: ex.fnumber.as_ref().and_then(rat),
        exposure_time: ex.exposure_time.as_ref().map(|r| (r.n, r.d)),
        iso: ex.iso_speed_ratings.map(|v| v as u32).or(ex.iso_speed),
        date_time: ex.date_time_original.clone(),
        focus_distance: ex.subject_distance.as_ref().and_then(rat),
        lens_focal_range: md
            .lens
            .as_ref()
            .and_then(|l| Some((rat(&l.focal_range[0])?, rat(&l.focal_range[1])?)))
            .or_else(|| {
                ex.lens_spec.as_ref().and_then(|s| Some((rat(&s[0])?, rat(&s[1])?)))
            }),
        exif: ex.clone(),
    }
}

/// Decodes the raw pixel data. This is the slow part (≈0.2–1 s for 24 MP).
pub fn decode(path: &Path) -> Result<RawData> {
    let src = RawSource::new(path).with_context(|| format!("opening {}", path.display()))?;
    let params = RawDecodeParams::default();
    let dec = rawler::get_decoder(&src).map_err(|e| anyhow!("unsupported file: {e:?}"))?;
    let img: RawImage = dec.raw_image(&src, &params, false).map_err(|e| anyhow!("decode failed: {e:?}"))?;
    let md = dec.raw_metadata(&src, &params).ok();
    let mut meta = md.as_ref().map(meta_from).unwrap_or_default();
    let (orientation_flip, orientation_turns) = orientation_parts(camera_orientation(md.as_ref(), &img));
    if meta.make.is_empty() {
        meta.make = img.clean_make.clone();
        meta.model = img.clean_model.clone();
    }

    let full_w = img.width;
    let full_h = img.height;
    let crop = img
        .crop_area
        .or(img.active_area)
        .map(|r| (r.p.x, r.p.y, r.d.w, r.d.h))
        .unwrap_or((0, 0, full_w, full_h));
    let (cx, cy, cw, ch) = crop;
    if cx + cw > full_w || cy + ch > full_h || cw < 16 || ch < 16 {
        bail!("invalid crop area");
    }

    let cpp = img.cpp;
    let layout = match &img.photometric {
        RawPhotometricInterpretation::Cfa(cfg) => {
            if cpp != 1 || cfg.cfa.width != 2 || cfg.cfa.height != 2 || !cfg.cfa.is_rgb() {
                bail!("only RGB Bayer sensors are supported (got CFA {})", cfg.cfa.name);
            }
            let mut pat = [0u8; 4];
            for r in 0..2 {
                for c in 0..2 {
                    pat[r * 2 + c] = cfg.cfa.color_at(cy + r, cx + c) as u8;
                }
            }
            RawLayout::Bayer(pat)
        }
        RawPhotometricInterpretation::LinearRaw if cpp == 3 => RawLayout::Rgb,
        other => bail!("unsupported photometric interpretation {other:?}"),
    };

    let src_pixels: Vec<u16> = match &img.data {
        RawImageData::Integer(v) => {
            let mut out = Vec::with_capacity(cw * ch * cpp);
            for y in cy..cy + ch {
                let row = &v[(y * full_w + cx) * cpp..(y * full_w + cx + cw) * cpp];
                out.extend_from_slice(row);
            }
            out
        }
        RawImageData::Float(v) => {
            let mut out = Vec::with_capacity(cw * ch * cpp);
            for y in cy..cy + ch {
                let row = &v[(y * full_w + cx) * cpp..(y * full_w + cx + cw) * cpp];
                out.extend(row.iter().map(|f| (f.clamp(0.0, 1.0) * 65535.0) as u16));
            }
            out
        }
    };
    let is_float = matches!(img.data, RawImageData::Float(_));

    // Black and white levels, re-indexed to the cropped origin.
    let bl = img.blacklevel.as_bayer_array();
    let wl = img.whitelevel.as_bayer_array();
    let mut black = [0f32; 4];
    let mut white = [0f32; 4];
    for r in 0..2 {
        for c in 0..2 {
            let src_i = ((cy + r) % 2) * 2 + (cx + c) % 2;
            black[r * 2 + c] = if is_float { 0.0 } else { bl[src_i] };
            white[r * 2 + c] = if is_float { 65535.0 } else { wl[src_i] };
        }
    }
    if matches!(layout, RawLayout::Rgb) {
        black = [bl[0], bl[1 % bl.len()], bl[2 % bl.len()], 0.0];
        white = [wl[0], wl[1 % wl.len()], wl[2 % wl.len()], 1.0];
        if is_float {
            black = [0.0; 4];
            white = [65535.0; 4];
        }
    }

    let mut wb = [img.wb_coeffs[0], img.wb_coeffs[1], img.wb_coeffs[2]];
    if wb.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        wb = [2.0, 1.0, 1.5];
    }
    let g = wb[1];
    wb = [wb[0] / g, 1.0, wb[2] / g];

    let mut color_matrices = Vec::new();
    for (illu, m) in img.color_matrix.iter() {
        if m.len() < 9 {
            continue;
        }
        if let Some(t) = illuminant_temperature(*illu) {
            let mm = [[m[0], m[1], m[2]], [m[3], m[4], m[5]], [m[6], m[7], m[8]]];
            color_matrices.push((t, mm));
        }
    }
    color_matrices.sort_by(|a, b| a.0.total_cmp(&b.0));
    if color_matrices.is_empty() {
        // Fall back to the deprecated single matrix.
        let m = img.xyz_to_cam;
        if m[0][0] != 0.0 {
            color_matrices.push((6500.0, [m[0], m[1], m[2]]));
        } else {
            bail!("no color matrix for camera {} {}", img.clean_make, img.clean_model);
        }
    }

    Ok(RawData {
        width: cw as u32,
        height: ch as u32,
        layout,
        data: src_pixels,
        black,
        white,
        wb_as_shot: wb,
        color_matrices,
        orientation_turns,
        orientation_flip,
        meta,
    })
}

/// Returns the embedded preview (or thumbnail) image, upright, downscaled to fit `max_side`.
pub fn embedded_preview(path: &Path, max_side: u32) -> Result<image::RgbImage> {
    let src = RawSource::new(path)?;
    let dec = rawler::get_decoder(&src).map_err(|e| anyhow!("{e:?}"))?;
    let params = RawDecodeParams::default();
    let orientation = dec.raw_metadata(&src, &params).ok().and_then(|m| m.exif.orientation).unwrap_or(1);
    let img = match dec.preview_image(&src, &params) {
        Ok(Some(i)) => i,
        _ => match dec.thumbnail_image(&src, &params) {
            Ok(Some(i)) => i,
            _ => return Err(anyhow!("no embedded preview")),
        },
    };
    let img = if img.width().max(img.height()) > max_side {
        img.resize(max_side, max_side, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let (flip, turns) = orientation_parts(orientation);
    let img = if flip { img.fliph() } else { img };
    let img = match turns {
        1 => img.rotate90(),
        2 => img.rotate180(),
        3 => img.rotate270(),
        _ => img,
    };
    Ok(img.to_rgb8())
}

#[cfg(test)]
mod tests {
    use super::orientation_parts;

    /// Applies (mirror, turns) to a point of a w×h image, as the renderer does.
    fn apply(o: u16, p: (i32, i32), w: i32, h: i32) -> (i32, i32) {
        let (flip, turns) = orientation_parts(o);
        let (mut x, mut y) = p;
        if flip {
            x = w - 1 - x;
        }
        let (mut cw, mut ch) = (w, h);
        for _ in 0..turns {
            (x, y) = (ch - 1 - y, x);
            (cw, ch) = (ch, cw);
        }
        (x, y)
    }

    #[test]
    fn exif_orientations() {
        let (w, h) = (4, 3);
        // EXIF definitions: where the stored (0,0) pixel ends up when displayed.
        assert_eq!(apply(1, (0, 0), w, h), (0, 0));
        assert_eq!(apply(2, (0, 0), w, h), (3, 0));
        assert_eq!(apply(3, (0, 0), w, h), (3, 2));
        assert_eq!(apply(4, (0, 0), w, h), (0, 2));
        assert_eq!(apply(5, (1, 0), w, h), (0, 1)); // transpose
        assert_eq!(apply(6, (0, 0), w, h), (2, 0));
        assert_eq!(apply(7, (0, 0), w, h), (2, 3)); // transverse
        assert_eq!(apply(8, (0, 0), w, h), (0, 3));
    }
}
