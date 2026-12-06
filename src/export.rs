//! Rendering to full resolution and writing JPEG / TIFF / PNG with ICC profile and EXIF.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use exif::{Field, In, Tag, Value};

use crate::color::{OutputSpace, OutputTransform};
use crate::gpu::Gpu;
use crate::lens::LensCorrection;
use crate::raw::PhotoMeta;
use crate::render::{Quality, RenderOpts, Renderer, Source, Target};
use crate::settings::Settings;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Format {
    Jpeg,
    Tiff16,
    Png16,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Tiff16 => "tif",
            Format::Png16 => "png",
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExportOptions {
    pub format: Format,
    /// JPEG quality 1..100.
    pub quality: u8,
    /// JPEG: no chroma subsampling (4:4:4) instead of 4:2:0.
    pub full_chroma: bool,
    pub space: OutputSpace,
    /// Long edge in pixels; 0 = full resolution.
    pub long_edge: u32,
    /// Output folder; empty = next to the raw file.
    pub folder: PathBuf,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: Format::Jpeg,
            quality: 92,
            full_chroma: false,
            space: OutputSpace::Srgb,
            long_edge: 0,
            folder: PathBuf::new(),
        }
    }
}

/// 16-bit RGB image, interleaved.
pub struct Image16 {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u16>,
}

impl Image16 {
    /// 8-bit with a triangular-PDF dither of ±1 LSB, so smooth gradients don't band.
    pub fn to_rgb8(&self) -> Vec<u8> {
        let mut st = 0x9E37_79B9u32;
        let mut rnd = move || {
            // xorshift32
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            (st >> 8) as f32 / (1u32 << 24) as f32
        };
        self.px
            .iter()
            .map(|&v| {
                let x = v as f32 * (255.0 / 65535.0) + (rnd() - rnd());
                x.round().clamp(0.0, 255.0) as u8
            })
            .collect()
    }
}

/// Renders a photo at export resolution and reads it back.
pub fn render_image(
    gpu: &Gpu,
    renderer: &mut Renderer,
    src: &Source,
    s: &Settings,
    output: Arc<OutputTransform>,
    film: Option<Arc<crate::film::FilmLut>>,
    lens: Option<&LensCorrection>,
    long_edge: u32,
) -> Result<Image16> {
    let errors0 = gpu.errors.load(std::sync::atomic::Ordering::SeqCst);
    let (fw, fh) = crate::render::output_size(src, s, 1.0);
    let long = fw.max(fh);
    let scale = if long_edge == 0 || long_edge >= long { 1.0 } else { long_edge as f32 / long as f32 };
    let opts = RenderOpts { scale, quality: Quality::Full, target: Target::Export, output, overlay: (0, 0), film };
    let out = renderer.render(gpu, src, s, &opts, lens, None);
    let bytes = gpu.read_texture(&out.texture, 8);
    renderer.pool.clear();
    anyhow::ensure!(
        gpu.errors.load(std::sync::atomic::Ordering::SeqCst) == errors0,
        "the GPU reported an error while rendering (out of memory?)"
    );
    let mut px = Vec::with_capacity((out.w * out.h * 3) as usize);
    for p in bytes.chunks_exact(8) {
        for c in 0..3 {
            px.push(u16::from_le_bytes([p[2 * c], p[2 * c + 1]]));
        }
    }
    Ok(Image16 { w: out.w, h: out.h, px })
}

fn ascii(tag: Tag, s: &str) -> Field {
    Field { tag, ifd_num: In::PRIMARY, value: Value::Ascii(vec![s.as_bytes().to_vec()]) }
}

fn rational(v: f64) -> exif::Rational {
    let d = 10000u32;
    exif::Rational { num: (v * d as f64).round().max(0.0) as u32, denom: d }
}

/// EXIF block (TIFF structure, without the "Exif\0\0" prefix).
pub fn exif_block(meta: &PhotoMeta, w: u32, h: u32, space: OutputSpace) -> Result<Vec<u8>> {
    let mut f = vec![
        ascii(Tag::Software, concat!("Ljos ", env!("CARGO_PKG_VERSION"))),
        Field { tag: Tag::Orientation, ifd_num: In::PRIMARY, value: Value::Short(vec![1]) },
        Field { tag: Tag::PixelXDimension, ifd_num: In::PRIMARY, value: Value::Long(vec![w]) },
        Field { tag: Tag::PixelYDimension, ifd_num: In::PRIMARY, value: Value::Long(vec![h]) },
        Field {
            tag: Tag::ColorSpace,
            ifd_num: In::PRIMARY,
            value: Value::Short(vec![if space == OutputSpace::Srgb { 1 } else { 0xFFFF }]),
        },
    ];
    if !meta.make.is_empty() {
        f.push(ascii(Tag::Make, &meta.make));
    }
    if !meta.model.is_empty() {
        f.push(ascii(Tag::Model, &meta.model));
    }
    if !meta.lens.is_empty() {
        f.push(ascii(Tag::LensModel, &meta.lens));
    }
    if let Some(d) = &meta.date_time {
        f.push(ascii(Tag::DateTimeOriginal, d));
        f.push(ascii(Tag::DateTime, d));
    }
    if let Some((n, d)) = meta.exposure_time {
        f.push(Field {
            tag: Tag::ExposureTime,
            ifd_num: In::PRIMARY,
            value: Value::Rational(vec![exif::Rational { num: n, denom: d.max(1) }]),
        });
    }
    if let Some(v) = meta.fnumber {
        f.push(Field { tag: Tag::FNumber, ifd_num: In::PRIMARY, value: Value::Rational(vec![rational(v as f64)]) });
    }
    if let Some(v) = meta.focal_length {
        f.push(Field { tag: Tag::FocalLength, ifd_num: In::PRIMARY, value: Value::Rational(vec![rational(v as f64)]) });
    }
    if let Some(v) = meta.iso {
        f.push(Field {
            tag: Tag::PhotographicSensitivity,
            ifd_num: In::PRIMARY,
            value: Value::Short(vec![v.min(65535) as u16]),
        });
    }
    let mut wr = exif::experimental::Writer::new();
    for x in &f {
        wr.push_field(x);
    }
    let mut cur = std::io::Cursor::new(Vec::new());
    wr.write(&mut cur, false).map_err(|e| anyhow::anyhow!("exif: {e}"))?;
    Ok(cur.into_inner())
}

/// JPEG bytes: mozjpeg, progressive with optimized Huffman tables and scans, trellis
/// quantization (mozjpeg's default profile), 4:2:0 unless `full_chroma`.
pub fn jpeg_bytes(img: &Image16, quality: u8, full_chroma: bool, icc: &[u8], exif: &[u8]) -> Result<Vec<u8>> {
    let rgb = img.to_rgb8();
    let res = std::panic::catch_unwind(|| -> std::io::Result<Vec<u8>> {
        let mut c = mozjpeg::Compress::new(mozjpeg::ColorSpace::JCS_RGB);
        c.set_size(img.w as usize, img.h as usize);
        c.set_quality(quality.clamp(1, 100) as f32);
        c.set_progressive_mode();
        c.set_optimize_coding(true);
        c.set_optimize_scans(true);
        if full_chroma {
            c.set_chroma_sampling_pixel_sizes((1, 1), (1, 1));
        } else {
            c.set_chroma_sampling_pixel_sizes((2, 2), (2, 2));
        }
        let mut s = c.start_compress(Vec::new())?;
        if !exif.is_empty() {
            let mut app1 = b"Exif\0\0".to_vec();
            app1.extend_from_slice(exif);
            s.write_marker(mozjpeg::Marker::APP(1), &app1);
        }
        if !icc.is_empty() {
            s.write_icc_profile(icc);
        }
        s.write_scanlines(&rgb)?;
        s.finish()
    });
    match res {
        Ok(r) => Ok(r?),
        Err(_) => anyhow::bail!("JPEG encoder failed"),
    }
}

pub fn tiff16_bytes(img: &Image16, icc: &[u8], meta: &PhotoMeta) -> Result<Vec<u8>> {
    use tiff::encoder::{Compression, DeflateLevel, Predictor, TiffEncoder, colortype};
    use tiff::tags::Tag as T;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut enc = TiffEncoder::new(&mut buf)?
            .with_compression(Compression::Deflate(DeflateLevel::Balanced))
            .with_predictor(Predictor::Horizontal);
        let mut im = enc.new_image::<colortype::RGB16>(img.w, img.h)?;
        let e = im.encoder();
        if !icc.is_empty() {
            e.write_tag(T::Unknown(34675), icc)?;
        }
        e.write_tag(T::Software, concat!("Ljos ", env!("CARGO_PKG_VERSION")))?;
        if !meta.make.is_empty() {
            e.write_tag(T::Make, meta.make.as_str())?;
        }
        if !meta.model.is_empty() {
            e.write_tag(T::Model, meta.model.as_str())?;
        }
        if let Some(d) = &meta.date_time {
            e.write_tag(T::DateTime, d.as_str())?;
        }
        im.write_data(&img.px)?;
    }
    Ok(buf.into_inner())
}

pub fn png16_bytes(img: &Image16, icc: &[u8], exif: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut info = png::Info::with_size(img.w, img.h);
        info.color_type = png::ColorType::Rgb;
        info.bit_depth = png::BitDepth::Sixteen;
        if !icc.is_empty() {
            info.icc_profile = Some(icc.to_vec().into());
        }
        if !exif.is_empty() {
            info.exif_metadata = Some(exif.to_vec().into());
        }
        let mut enc = png::Encoder::with_info(&mut out, info)?;
        enc.set_compression(png::Compression::Balanced);
        let mut w = enc.write_header()?;
        let mut be = Vec::with_capacity(img.px.len() * 2);
        for v in &img.px {
            be.extend_from_slice(&v.to_be_bytes());
        }
        w.write_image_data(&be)?;
        w.finish()?;
    }
    Ok(out)
}

/// Writes to a temporary file next to the destination and renames it into place.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    {
        let mut f = std::fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("rename to {}", path.display()))?;
    Ok(())
}

/// The output path of a raw file before any renaming: `<folder>/<stem>.<ext>`.
pub fn natural_path(raw: &Path, o: &ExportOptions) -> PathBuf {
    let dir = if o.folder.as_os_str().is_empty() {
        raw.parent().map(Path::to_path_buf).unwrap_or_default()
    } else {
        o.folder.clone()
    };
    let stem = raw.file_stem().and_then(|s| s.to_str()).unwrap_or("export");
    dir.join(format!("{stem}.{}", o.format.extension()))
}

/// Picks a non-existing output path for a raw file.
pub fn output_path(raw: &Path, o: &ExportOptions) -> PathBuf {
    let mut p = natural_path(raw, o);
    let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = raw.file_stem().and_then(|s| s.to_str()).unwrap_or("export");
    let mut i = 1;
    while p.exists() {
        p = dir.join(format!("{stem}-{i}.{}", o.format.extension()));
        i += 1;
    }
    p
}

/// Exports `img` for the raw `raw` under a free name (see `output_path`) and returns
/// it. The file is written under a temporary name, then linked to the final name, which
/// fails rather than replacing a file that appeared meanwhile: an existing file is never
/// overwritten.
pub fn save_new(raw: &Path, img: &Image16, o: &ExportOptions, output: &OutputTransform, meta: &PhotoMeta) -> Result<PathBuf> {
    let data = encode(img, o, output, meta)?;
    let first = output_path(raw, o);
    let dir = first.parent().map(Path::to_path_buf).unwrap_or_default();
    std::fs::create_dir_all(&dir)?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = dir.join(format!(".ljos-export-{}-{nanos}.tmp", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        f.write_all(&data)?;
        f.sync_all()?;
    }
    let result = (|| {
        for _ in 0..1000 {
            let p = output_path(raw, o);
            match std::fs::hard_link(&tmp, &p) {
                Ok(()) => return Ok(p),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                // File systems without hard links (FAT, exFAT): check, then rename.
                Err(_) if !p.exists() => {
                    std::fs::rename(&tmp, &p).with_context(|| format!("rename to {}", p.display()))?;
                    return Ok(p);
                }
                Err(_) => continue,
            }
        }
        anyhow::bail!("no free file name for {}", first.display())
    })();
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Exports `img` to its natural path (see `natural_path`), replacing a file that is
/// there: only after the user agreed to it. The new file is complete before it takes
/// the old one's place.
pub fn save_replace(raw: &Path, img: &Image16, o: &ExportOptions, output: &OutputTransform, meta: &PhotoMeta) -> Result<PathBuf> {
    let data = encode(img, o, output, meta)?;
    let p = natural_path(raw, o);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(&p, &data)?;
    Ok(p)
}

/// Writes an image in the chosen format with ICC profile and metadata.
pub fn save(path: &Path, img: &Image16, o: &ExportOptions, output: &OutputTransform, meta: &PhotoMeta) -> Result<()> {
    write_atomic(path, &encode(img, o, output, meta)?)
}

/// The file's bytes in the chosen format, with ICC profile and metadata.
pub fn encode(img: &Image16, o: &ExportOptions, output: &OutputTransform, meta: &PhotoMeta) -> Result<Vec<u8>> {
    let exif = exif_block(meta, img.w, img.h, o.space)?;
    match o.format {
        Format::Jpeg => jpeg_bytes(img, o.quality, o.full_chroma, &output.icc, &exif),
        Format::Tiff16 => tiff16_bytes(img, &output.icc, meta),
        Format::Png16 => png16_bytes(img, &output.icc, &exif),
    }
}

/// Export size in pixels for these options.
pub fn export_size(src: &Source, s: &Settings, long_edge: u32) -> (u32, u32, f32) {
    let (fw, fh) = crate::render::output_size(src, s, 1.0);
    let long = fw.max(fh);
    let scale = if long_edge == 0 || long_edge >= long { 1.0 } else { long_edge as f32 / long as f32 };
    let (w, h) = crate::render::output_size(src, s, scale);
    (w, h, scale)
}

/// Estimated file size: 36 patches on a 6 × 6 grid are rendered at export
/// resolution (full quality), joined into one image and encoded once, so headers and
/// Huffman tables count once as in the real file; its bytes per pixel are scaled to the
/// whole image, plus the ICC/EXIF overhead.
#[allow(clippy::too_many_arguments)]
pub fn estimate_size(
    gpu: &Gpu,
    renderer: &mut Renderer,
    src: &Source,
    s: &Settings,
    o: &ExportOptions,
    output: Arc<OutputTransform>,
    film: Option<Arc<crate::film::FilmLut>>,
    lens: Option<&LensCorrection>,
) -> Result<u64> {
    let (w, h, scale) = export_size(src, s, o.long_edge);
    let opts = RenderOpts { scale, quality: Quality::Full, target: Target::Export, output: output.clone(), overlay: (0, 0), film };
    // Patch side: a multiple of 16 so JPEG blocks never straddle two patches.
    // A 6 × 6 grid: coarser grids miss how detail varies across the frame (a 3 × 3
    // grid was 10-40 % high on the samples; this is within 1-8 %).
    let n = 6u32;
    let p = ((160u32.min(w / n).min(h / n)) / 16 * 16).max(16).min(w).min(h);
    let m = n * p;
    let mut mosaic = vec![0u16; (m * m * 3) as usize];
    let fr: Vec<f32> = (0..n).map(|k| (k as f32 + 0.5) / n as f32).collect();
    for (gy, &fy) in fr.iter().enumerate() {
        for (gx, &fx) in fr.iter().enumerate() {
            let x = ((w as f32 * fx) as u32).saturating_sub(p / 2).min(w - p);
            let y = ((h as f32 * fy) as u32).saturating_sub(p / 2).min(h - p);
            let out = renderer.render(gpu, src, s, &opts, lens, Some([x, y, p, p]));
            let data = gpu.read_texture(&out.texture, 8);
            for (k, q) in data.chunks_exact(8).enumerate() {
                let (px, py) = (k as u32 % p, k as u32 / p);
                let dst = (((gy as u32 * p + py) * m + gx as u32 * p + px) * 3) as usize;
                for c in 0..3 {
                    mosaic[dst + c] = u16::from_le_bytes([q[2 * c], q[2 * c + 1]]);
                }
            }
        }
    }
    let enc = |img: &Image16| -> Result<u64> {
        Ok(match o.format {
            Format::Jpeg => jpeg_bytes(img, o.quality, o.full_chroma, &[], &[])?.len(),
            Format::Tiff16 => tiff16_bytes(img, &[], &PhotoMeta::default())?.len(),
            Format::Png16 => png16_bytes(img, &[], &[])?.len(),
        } as u64)
    };
    // Container overhead (headers, tables) of a tiny file.
    let empty = enc(&Image16 { w: 16, h: 16, px: vec![32768; 16 * 16 * 3] })?;
    let bytes = enc(&Image16 { w: m, h: m, px: mosaic })?.saturating_sub(empty);
    let px = (m * m) as u64;
    renderer.pool.clear();
    let meta_bytes = output.icc.len() as u64 + 2048;
    Ok(bytes * (w as u64 * h as u64) / px.max(1) + empty + meta_bytes)
}

#[cfg(test)]
mod save_tests {
    use super::*;

    #[test]
    fn exports_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("ljos-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("A.NEF");
        std::fs::write(dir.join("A.jpg"), b"mine").unwrap();
        let img = Image16 { w: 16, h: 16, px: vec![30000; 16 * 16 * 3] };
        let o = ExportOptions::default();
        let out = OutputTransform::standard(OutputSpace::Srgb);
        let a = save_new(&raw, &img, &o, &out, &PhotoMeta::default()).unwrap();
        let b = save_new(&raw, &img, &o, &out, &PhotoMeta::default()).unwrap();
        assert_eq!(std::fs::read(dir.join("A.jpg")).unwrap(), b"mine");
        assert_eq!((a.file_name().unwrap(), b.file_name().unwrap()), (std::ffi::OsStr::new("A-1.jpg"), std::ffi::OsStr::new("A-2.jpg")));
        // No temporary files left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
