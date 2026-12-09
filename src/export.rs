//! Rendering to full resolution and writing JPEG / TIFF / PNG with ICC profile and EXIF.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use exif::{Field, In, Tag, Value};

use crate::color::{OutputSpace, OutputTransform};
use crate::gpu::Gpu;
use crate::lens::LensCorrection;
pub use crate::lossless::TiffCompression;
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

/// Resolution written in the file: what print dialogs and word processors read to size
/// the image (300 ppi, the usual print resolution). It changes no pixel.
pub const PPI: u16 = 300;

/// The default file name: the raw's name.
pub const NAME_DEFAULT: &str = "{name}";

/// What an export is for. Each preset but Custom fixes the options it doesn't offer,
/// the size included (full size); Custom offers them all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Preset {
    #[default]
    Digital,
    Print,
    Editing,
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 4] = [Self::Digital, Self::Print, Self::Editing, Self::Custom];

    pub fn name(self) -> &'static str {
        match self {
            Self::Digital => "Digital",
            Self::Print => "Print",
            Self::Editing => "Editing",
            Self::Custom => "Custom",
        }
    }

    /// Preferences saved before presets existed keep their options.
    fn legacy() -> Self {
        Self::Custom
    }

    /// The formats it offers; the first is its default.
    pub fn formats(self) -> &'static [Format] {
        match self {
            Self::Digital => &[Format::Jpeg],
            Self::Print => &[Format::Tiff16, Format::Jpeg],
            Self::Editing => &[Format::Tiff16],
            Self::Custom => &[Format::Jpeg, Format::Tiff16, Format::Png16],
        }
    }

    /// The color spaces it offers for `format`; the first is its default.
    pub fn spaces(self, format: Format) -> &'static [OutputSpace] {
        match self {
            Self::Digital => &[OutputSpace::Srgb],
            Self::Print => &[OutputSpace::AdobeRgb, OutputSpace::Srgb],
            Self::Editing => &[OutputSpace::ProPhoto],
            // 8-bit JPEG has too few levels for ProPhoto's wide gamut: it bands.
            Self::Custom if format == Format::Jpeg => &[OutputSpace::Srgb, OutputSpace::DisplayP3, OutputSpace::AdobeRgb],
            Self::Custom => &OutputSpace::ALL,
        }
    }

    /// Its recommended encoding for `format`, in its default color space.
    fn encoding(self, format: Format) -> ExportOptions {
        let d = ExportOptions { preset: self, format, space: self.spaces(format)[0], ..Default::default() };
        match (self, format) {
            // A lab's JPEG: the most quality JPEG holds.
            (Self::Print, Format::Jpeg) => ExportOptions { quality: 100, full_chroma: true, ..d },
            _ => d,
        }
    }

    /// Puts back the options the preset fixes and keeps the choices it offers.
    pub fn apply(self, o: &mut ExportOptions) {
        o.preset = self;
        if !self.formats().contains(&o.format) {
            o.format = self.formats()[0];
        }
        let spaces = self.spaces(o.format);
        let space = if spaces.contains(&o.space) { o.space } else { spaces[0] };
        if self != Self::Custom {
            let d = self.encoding(o.format);
            (o.quality, o.full_chroma, o.progressive, o.tiff_compression) = (d.quality, d.full_chroma, d.progressive, d.tiff_compression);
            o.long_edge = 0;
        }
        o.space = space;
    }

    /// Switches to this preset, in its default format and color space, at full size.
    /// Custom starts from Digital's options.
    pub fn choose(self, o: &mut ExportOptions) {
        let base = if self == Self::Custom { Self::Digital } else { self };
        let d = base.encoding(base.formats()[0]);
        (o.format, o.space, o.quality, o.full_chroma, o.progressive, o.tiff_compression) = (d.format, d.space, d.quality, d.full_chroma, d.progressive, d.tiff_compression);
        o.long_edge = 0;
        self.apply(o);
    }

    /// The recommended options in this preset and `o`'s format: full size, next to the
    /// raw, under the raw's name.
    pub fn recommended(self, o: &ExportOptions) -> ExportOptions {
        let format = if self.formats().contains(&o.format) { o.format } else { self.formats()[0] };
        self.encoding(format)
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ExportOptions {
    #[serde(default = "Preset::legacy")]
    pub preset: Preset,
    pub format: Format,
    /// JPEG quality 1..100.
    pub quality: u8,
    /// JPEG: no chroma subsampling (4:4:4, "Full color") instead of 4:2:0 ("Optimized
    /// color").
    pub full_chroma: bool,
    /// JPEG: progressive instead of baseline (sequential).
    pub progressive: bool,
    /// TIFF compression (PNG is always compressed).
    pub tiff_compression: TiffCompression,
    pub space: OutputSpace,
    /// Long edge in pixels; 0 = full resolution.
    pub long_edge: u32,
    /// Output folder; empty = next to the raw file.
    pub folder: PathBuf,
    /// File name template (see `file_name`).
    pub name: String,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            preset: Preset::Digital,
            format: Format::Jpeg,
            quality: 90,
            full_chroma: false,
            progressive: false,
            tiff_compression: TiffCompression::Deflate,
            space: OutputSpace::Srgb,
            long_edge: 0,
            folder: PathBuf::new(),
            name: NAME_DEFAULT.into(),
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
    /// Rows run in parallel, each with its own seed: the result is the same on any
    /// number of cores.
    pub fn to_rgb8(&self) -> Vec<u8> {
        use rayon::prelude::*;
        let row = self.w as usize * 3;
        let mut out = vec![0u8; self.px.len()];
        out.par_chunks_mut(row.max(1)).zip(self.px.par_chunks(row.max(1))).enumerate().for_each(|(y, (o, i))| {
            // xorshift32 from a hashed row number (never 0).
            let mut st = (y as u32).wrapping_add(1).wrapping_mul(0x9E37_79B9) | 1;
            let mut rnd = move || {
                st ^= st << 13;
                st ^= st >> 17;
                st ^= st << 5;
                (st >> 8) as f32 / (1u32 << 24) as f32
            };
            for (o, &v) in o.iter_mut().zip(i) {
                let x = v as f32 * (255.0 / 65535.0) + (rnd() - rnd());
                *o = x.round().clamp(0.0, 255.0) as u8;
            }
        });
        out
    }
}

/// An export stopped by the user: not an error to report.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// Renders a photo at export resolution and reads it back. `cancel` is checked between
/// tiles: a full-size render takes seconds on a slow GPU.
pub fn render_image(
    gpu: &Gpu,
    renderer: &mut Renderer,
    src: &Source,
    s: &Settings,
    output: Arc<OutputTransform>,
    film: Option<Arc<crate::film::FilmLut>>,
    lens: Option<&LensCorrection>,
    long_edge: u32,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Image16> {
    let dev;
    let src = if src.speckles != s.detail.speckles {
        dev = src.with_speckles(gpu, s.detail.speckles);
        &dev
    } else {
        src
    };
    let errors0 = gpu.errors.load(std::sync::atomic::Ordering::SeqCst);
    let (fw, fh) = crate::render::output_size(src, s, 1.0);
    let long = fw.max(fh);
    let scale = if long_edge == 0 || long_edge >= long { 1.0 } else { long_edge as f32 / long as f32 };
    let opts = RenderOpts { scale, quality: Quality::Full, target: Target::Export, output, overlay: (0, 0), film };
    let mut job = renderer.begin(gpu, src, s, &opts, lens, None);
    // One tile on the GPU at a time: the UI's frames go to the same queue, and with the
    // whole export queued ahead of them the interface would freeze until it is done.
    loop {
        let done = renderer.step(gpu, src, &mut job);
        if let Some(i) = job.submitted.clone() {
            let _ = gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(i), timeout: None });
        }
        if done {
            break;
        }
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            renderer.pool.clear();
            return Err(Cancelled.into());
        }
    }
    let out = crate::render::RenderOutput { w: job.rect[2], h: job.rect[3], texture: job.texture, view: job.view };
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

/// EXIF block (TIFF structure, without the "Exif\0\0" prefix): every EXIF and GPS
/// field of the raw (as rawler reads it), with the size, orientation, color space and
/// resolution of the exported image.
pub fn exif_block(meta: &PhotoMeta, w: u32, h: u32, space: OutputSpace, ppi: u16) -> Result<Vec<u8>> {
    use rawler::formats::tiff::value::{Rational as RR, SRational as RS};
    let ex = &meta.exif;
    let mut f: Vec<Field> = Vec::new();
    let mut put = |tag: Tag, value: Value| f.push(Field { tag, ifd_num: In::PRIMARY, value });
    let txt = |s: &str| Value::Ascii(vec![s.trim_end_matches('\0').as_bytes().to_vec()]);
    let r = |v: &RR| exif::Rational { num: v.n, denom: v.d };
    let sr = |v: &RS| exif::SRational { num: v.n, denom: v.d };
    let rs = |v: &[RR]| Value::Rational(v.iter().map(r).collect());

    // Image (IFD0).
    put(Tag::Software, txt(concat!("Ljos ", env!("CARGO_PKG_VERSION"))));
    put(Tag::Orientation, Value::Short(vec![1]));
    if !meta.make.is_empty() {
        put(Tag::Make, txt(&meta.make));
    }
    if !meta.model.is_empty() {
        put(Tag::Model, txt(&meta.model));
    }
    if ppi > 0 {
        put(Tag::XResolution, Value::Rational(vec![exif::Rational { num: ppi as u32, denom: 1 }]));
        put(Tag::YResolution, Value::Rational(vec![exif::Rational { num: ppi as u32, denom: 1 }]));
        put(Tag::ResolutionUnit, Value::Short(vec![2]));
    }
    if let Some(v) = ex.modify_date.as_ref().or(meta.date_time.as_ref()) {
        put(Tag::DateTime, txt(v));
    }
    for (tag, v) in [(Tag::Artist, &ex.artist), (Tag::Copyright, &ex.copyright)] {
        if let Some(v) = v {
            put(tag, txt(v));
        }
    }

    // Exif IFD.
    put(Tag::ExifVersion, Value::Undefined(b"0232".to_vec(), 0));
    put(Tag::PixelXDimension, Value::Long(vec![w]));
    put(Tag::PixelYDimension, Value::Long(vec![h]));
    put(Tag::ColorSpace, Value::Short(vec![if space == OutputSpace::Srgb { 1 } else { 0xFFFF }]));
    if let Some(d) = &meta.date_time {
        put(Tag::DateTimeOriginal, txt(d));
    }
    if let Some(d) = ex.create_date.as_ref().or(meta.date_time.as_ref()) {
        put(Tag::DateTimeDigitized, txt(d));
    }
    let strings = [
        (Tag::OffsetTime, &ex.offset_time),
        (Tag::OffsetTimeOriginal, &ex.offset_time_original),
        (Tag::OffsetTimeDigitized, &ex.offset_time_digitized),
        (Tag::SubSecTime, &ex.sub_sec_time),
        (Tag::SubSecTimeOriginal, &ex.sub_sec_time_original),
        (Tag::SubSecTimeDigitized, &ex.sub_sec_time_digitized),
        (Tag::CameraOwnerName, &ex.owner_name),
        (Tag::BodySerialNumber, &ex.serial_number),
        (Tag::LensSerialNumber, &ex.lens_serial_number),
        (Tag::LensMake, &ex.lens_make),
    ];
    for (tag, v) in strings {
        if let Some(v) = v.as_ref().filter(|v| !v.trim().is_empty()) {
            put(tag, txt(v));
        }
    }
    if !meta.lens.is_empty() {
        put(Tag::LensModel, txt(&meta.lens));
    }
    let rationals = [
        (Tag::ExposureTime, &ex.exposure_time),
        (Tag::FNumber, &ex.fnumber),
        (Tag::ApertureValue, &ex.aperture_value),
        (Tag::MaxApertureValue, &ex.max_aperture_value),
        (Tag::SubjectDistance, &ex.subject_distance),
        (Tag::FocalLength, &ex.focal_length),
        (Tag::FlashEnergy, &ex.flash_energy),
    ];
    for (tag, v) in rationals {
        if let Some(v) = v.filter(|v| v.d != 0) {
            put(tag, Value::Rational(vec![r(&v)]));
        }
    }
    for (tag, v) in [(Tag::BrightnessValue, &ex.brightness_value), (Tag::ExposureBiasValue, &ex.exposure_bias), (Tag::ShutterSpeedValue, &ex.shutter_speed_value)] {
        if let Some(v) = v.filter(|v| v.d != 0) {
            put(tag, Value::SRational(vec![sr(&v)]));
        }
    }
    let shorts = [
        (Tag::ExposureProgram, ex.exposure_program),
        (Tag::SensitivityType, ex.sensitivity_type),
        (Tag::MeteringMode, ex.metering_mode),
        (Tag::LightSource, ex.light_source),
        (Tag::Flash, ex.flash),
        (Tag::ExposureMode, ex.exposure_mode),
        (Tag::WhiteBalance, ex.white_balance),
        (Tag::SceneCaptureType, ex.scene_capture_type),
        (Tag::SubjectDistanceRange, ex.subject_distance_range),
    ];
    for (tag, v) in shorts {
        if let Some(v) = v {
            put(tag, Value::Short(vec![v]));
        }
    }
    if let Some(v) = ex.iso_speed_ratings.or(meta.iso.map(|v| v.min(65535) as u16)) {
        put(Tag::PhotographicSensitivity, Value::Short(vec![v]));
    }
    for (tag, v) in [(Tag::RecommendedExposureIndex, ex.recommended_exposure_index), (Tag::ISOSpeed, ex.iso_speed)] {
        if let Some(v) = v {
            put(tag, Value::Long(vec![v]));
        }
    }
    if let Some(v) = &ex.lens_spec {
        put(Tag::LensSpecification, rs(v));
    }
    if let Some(c) = ex.user_comment.as_ref().filter(|c| !c.trim().is_empty()) {
        let mut v = b"ASCII\0\0\0".to_vec();
        v.extend_from_slice(c.trim_end_matches('\0').as_bytes());
        put(Tag::UserComment, Value::Undefined(v, 0));
    }

    // GPS IFD.
    if let Some(g) = &ex.gps {
        if let Some(v) = g.gps_version_id {
            put(Tag::GPSVersionID, Value::Byte(v.to_vec()));
        }
        let strings = [
            (Tag::GPSLatitudeRef, &g.gps_latitude_ref),
            (Tag::GPSLongitudeRef, &g.gps_longitude_ref),
            (Tag::GPSSatellites, &g.gps_satellites),
            (Tag::GPSStatus, &g.gps_status),
            (Tag::GPSMeasureMode, &g.gps_measure_mode),
            (Tag::GPSSpeedRef, &g.gps_speed_ref),
            (Tag::GPSTrackRef, &g.gps_track_ref),
            (Tag::GPSImgDirectionRef, &g.gps_img_direction_ref),
            (Tag::GPSMapDatum, &g.gps_map_datum),
            (Tag::GPSDestLatitudeRef, &g.gps_dest_latitude_ref),
            (Tag::GPSDestLongitudeRef, &g.gps_dest_longitude_ref),
            (Tag::GPSDestBearingRef, &g.gps_dest_bearing_ref),
            (Tag::GPSDestDistanceRef, &g.gps_dest_distance_ref),
            (Tag::GPSDateStamp, &g.gps_date_stamp),
        ];
        for (tag, v) in strings {
            if let Some(v) = v.as_ref().filter(|v| !v.trim().is_empty()) {
                put(tag, txt(v));
            }
        }
        for (tag, v) in [
            (Tag::GPSLatitude, &g.gps_latitude),
            (Tag::GPSLongitude, &g.gps_longitude),
            (Tag::GPSTimeStamp, &g.gps_timestamp),
            (Tag::GPSDestLatitude, &g.gps_dest_latitude),
            (Tag::GPSDestLongitude, &g.gps_dest_longitude),
        ] {
            if let Some(v) = v {
                put(tag, rs(v));
            }
        }
        for (tag, v) in [
            (Tag::GPSAltitude, &g.gps_altitude),
            (Tag::GPSDOP, &g.gps_dop),
            (Tag::GPSSpeed, &g.gps_speed),
            (Tag::GPSTrack, &g.gps_track),
            (Tag::GPSImgDirection, &g.gps_img_direction),
            (Tag::GPSDestBearing, &g.gps_dest_bearing),
            (Tag::GPSDestDistance, &g.gps_dest_distance),
            (Tag::GPSHPositioningError, &g.gps_h_positioning_error),
        ] {
            if let Some(v) = v.filter(|v| v.d != 0) {
                put(tag, Value::Rational(vec![r(&v)]));
            }
        }
        if let Some(v) = g.gps_altitude_ref {
            put(Tag::GPSAltitudeRef, Value::Byte(vec![v]));
        }
        if let Some(v) = g.gps_differential {
            put(Tag::GPSDifferential, Value::Short(vec![v]));
        }
        for (tag, v) in [(Tag::GPSProcessingMethod, &g.gps_processing_method), (Tag::GPSAreaInformation, &g.gps_area_information)] {
            if let Some(v) = v {
                put(tag, Value::Undefined(v.clone(), 0));
            }
        }
    }

    let mut wr = exif::experimental::Writer::new();
    for x in &f {
        wr.push_field(x);
    }
    let mut cur = std::io::Cursor::new(Vec::new());
    wr.write(&mut cur, false).map_err(|e| anyhow::anyhow!("exif: {e}"))?;
    Ok(cur.into_inner())
}

/// JPEG bytes: mozjpeg (trellis quantization, optimized Huffman tables) from the
/// dithered 8-bit image, 4:2:0 unless `full_chroma`, baseline unless `progressive`
/// (then with optimized scans). The EXIF block goes into APP1, the ICC profile into
/// APP2, and the JFIF header gives the resolution (`PPI`).
pub fn jpeg_bytes(img: &Image16, o: &ExportOptions, icc: &[u8], exif: &[u8]) -> Result<Vec<u8>> {
    let mut app1 = Vec::new();
    if !exif.is_empty() {
        app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(exif);
    }
    let markers: Vec<(u8, &[u8])> = if app1.is_empty() { vec![] } else { vec![(1, &app1[..])] };
    let js = crate::jpeg::JpegSettings { quality: o.quality, full_chroma: o.full_chroma, progressive: o.progressive, ppi: PPI };
    crate::jpeg::encode_rgb8(&img.to_rgb8(), img.w, img.h, &js, &markers, icc).map_err(|e| anyhow::anyhow!("JPEG encoder: {e}"))
}

/// TIFF bytes: 16-bit, compressed as chosen, with the ICC profile, camera, date and
/// resolution (`PPI`).
pub fn tiff16_bytes(img: &Image16, compression: TiffCompression, icc: &[u8], meta: &PhotoMeta) -> Result<Vec<u8>> {
    let m = crate::lossless::FileMeta {
        icc,
        exif: &[],
        software: concat!("Ljos ", env!("CARGO_PKG_VERSION")),
        make: &meta.make,
        model: &meta.model,
        date_time: meta.date_time.as_deref(),
        ppi: PPI,
    };
    crate::lossless::tiff16(&img.px, img.w, img.h, compression, &m)
}

/// PNG bytes: 16-bit, Deflate, with the ICC profile, EXIF and resolution (`PPI`).
pub fn png16_bytes(img: &Image16, icc: &[u8], exif: &[u8]) -> Result<Vec<u8>> {
    let m = crate::lossless::FileMeta { icc, exif, ppi: PPI, ..Default::default() };
    Ok(crate::lossless::png16(&img.px, img.w, img.h, &m))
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

/// The tokens a file name template may hold, with what they stand for.
pub const NAME_TOKENS: [(&str, &str); 4] = [
    ("{name}", "the raw file's name"),
    ("{date}", "capture date, 2026-12-06"),
    ("{time}", "capture time, 16-05-37"),
    ("{n}", "number in the export, 01, 02, …"),
];

/// The file name (without extension) of the `n`th photo (1-based) of `total` for a
/// template: `{name}`, `{date}` and `{time}` (from the EXIF "YYYY:MM:DD HH:MM:SS"; empty
/// without one) and `{n}` (zero-padded to the digits of `total`, at least two).
/// Characters no file system takes are dropped; an empty result falls back to the
/// raw's name.
pub fn file_name(template: &str, raw: &Path, date_time: Option<&str>, n: usize, total: usize) -> String {
    let stem = raw.file_stem().and_then(|s| s.to_str()).unwrap_or("export");
    let (date, time) = match date_time.map(str::trim) {
        Some(d) if d.len() >= 19 => (d[..10].replace(':', "-"), d[11..19].replace(':', "-")),
        _ => (String::new(), String::new()),
    };
    let width = total.to_string().len().max(2);
    let out = template
        .replace("{name}", stem)
        .replace("{date}", &date)
        .replace("{time}", &time)
        .replace("{n}", &format!("{n:0width$}"));
    let out: String = out.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control()).collect();
    let out = out.trim().trim_end_matches('.').to_string();
    if out.is_empty() { stem.to_string() } else { out }
}

/// Whether a template needs the capture date of each photo.
pub fn needs_date(template: &str) -> bool {
    template.contains("{date}") || template.contains("{time}")
}

/// The output folder for a raw file: the chosen one, or the library folder of the raw
/// (a photo marked done or rejected exports next to the others, not into its state
/// subfolder).
pub fn out_dir(raw: &Path, o: &ExportOptions) -> PathBuf {
    if o.folder.as_os_str().is_empty() { crate::library::root_of(raw) } else { o.folder.clone() }
}

/// The output paths of a batch, in order, before any "keep both" renaming. Two photos
/// that would get the same name (a template without `{name}` or `{n}`) are told apart
/// with -2, -3, … so that one never replaces the other.
pub fn plan_paths(raws: &[PathBuf], o: &ExportOptions) -> Vec<PathBuf> {
    let total = raws.len();
    let mut seen = std::collections::HashSet::new();
    raws.iter()
        .enumerate()
        .map(|(i, raw)| {
            let date = if needs_date(&o.name) { crate::raw::read_meta(raw).ok().and_then(|m| m.date_time) } else { None };
            let stem = file_name(&o.name, raw, date.as_deref(), i + 1, total);
            let dir = out_dir(raw, o);
            let mut p = dir.join(format!("{stem}.{}", o.format.extension()));
            let mut k = 2;
            while !seen.insert(p.to_string_lossy().to_lowercase()) {
                p = dir.join(format!("{stem}-{k}.{}", o.format.extension()));
                k += 1;
            }
            p
        })
        .collect()
}

/// A non-existing path for `target`: itself, or `<stem>-1.<ext>`, `<stem>-2.<ext>`, ….
pub fn free_path(target: &Path) -> PathBuf {
    let dir = target.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = target.file_stem().and_then(|s| s.to_str()).unwrap_or("export");
    let ext = target.extension().and_then(|s| s.to_str()).unwrap_or("");
    let mut p = target.to_path_buf();
    let mut i = 1;
    while p.exists() {
        p = dir.join(format!("{stem}-{i}.{ext}"));
        i += 1;
    }
    p
}

/// Exports `img` to `target`, or under a free name next to it (see `write_new`).
pub fn save_new(target: &Path, img: &Image16, o: &ExportOptions, output: &OutputTransform, meta: &PhotoMeta) -> Result<PathBuf> {
    write_new(target, &encode(img, o, output, meta)?)
}

/// Writes a file's bytes to `target`, or under a free name next to it (see
/// `free_path`), and returns the path. The file is written under a temporary name, then
/// linked to the final name, which fails rather than replacing a file that appeared
/// meanwhile: an existing file is never overwritten.
pub fn write_new(target: &Path, data: &[u8]) -> Result<PathBuf> {
    let dir = target.parent().map(Path::to_path_buf).unwrap_or_default();
    std::fs::create_dir_all(&dir)?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = dir.join(format!(".ljos-export-{}-{nanos}.tmp", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    let result = (|| {
        for _ in 0..1000 {
            let p = free_path(target);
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
        anyhow::bail!("no free file name for {}", target.display())
    })();
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Exports `img` to `target`, replacing a file that is there (see `write_replace`).
pub fn save_replace(target: &Path, img: &Image16, o: &ExportOptions, output: &OutputTransform, meta: &PhotoMeta) -> Result<PathBuf> {
    write_replace(target, &encode(img, o, output, meta)?)
}

/// Writes a file's bytes to `target`, replacing a file that is there: only after the
/// user agreed to it. The new file is complete before it takes the old one's place.
pub fn write_replace(target: &Path, data: &[u8]) -> Result<PathBuf> {
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(target, data)?;
    Ok(target.to_path_buf())
}

/// Writes an image in the chosen format with ICC profile and metadata.
pub fn save(path: &Path, img: &Image16, o: &ExportOptions, output: &OutputTransform, meta: &PhotoMeta) -> Result<()> {
    write_atomic(path, &encode(img, o, output, meta)?)
}

/// The file's bytes in the chosen format, with ICC profile and metadata.
pub fn encode(img: &Image16, o: &ExportOptions, output: &OutputTransform, meta: &PhotoMeta) -> Result<Vec<u8>> {
    let exif = exif_block(meta, img.w, img.h, o.space, PPI)?;
    match o.format {
        Format::Jpeg => jpeg_bytes(img, o, &output.icc, &exif),
        Format::Tiff16 => tiff16_bytes(img, o.tiff_compression, &output.icc, meta),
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
    let dev;
    let src = if src.speckles != s.detail.speckles {
        dev = src.with_speckles(gpu, s.detail.speckles);
        &dev
    } else {
        src
    };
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
            Format::Jpeg => jpeg_bytes(img, o, &[], &[])?.len(),
            Format::Tiff16 => tiff16_bytes(img, o.tiff_compression, &[], &PhotoMeta::default())?.len(),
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
    fn presets_fix_what_they_dont_offer() {
        let mut o = ExportOptions { format: Format::Png16, space: OutputSpace::ProPhoto, quality: 40, long_edge: 2048, ..Default::default() };
        Preset::Digital.choose(&mut o);
        assert_eq!((o.format, o.space, o.quality, o.full_chroma, o.progressive, o.long_edge), (Format::Jpeg, OutputSpace::Srgb, 90, false, false, 0));
        Preset::Print.choose(&mut o);
        assert_eq!((o.format, o.space, o.tiff_compression), (Format::Tiff16, OutputSpace::AdobeRgb, TiffCompression::Deflate));
        // Print's choices stay; its JPEG is the highest quality.
        (o.format, o.space) = (Format::Jpeg, OutputSpace::Srgb);
        Preset::Print.apply(&mut o);
        assert_eq!((o.format, o.space, o.quality, o.full_chroma, o.progressive), (Format::Jpeg, OutputSpace::Srgb, 100, true, false));
        // What it doesn't offer goes back to its default.
        (o.format, o.space) = (Format::Png16, OutputSpace::ProPhoto);
        Preset::Print.apply(&mut o);
        assert_eq!((o.format, o.space), (Format::Tiff16, OutputSpace::AdobeRgb));
        Preset::Editing.choose(&mut o);
        assert_eq!((o.format, o.space, o.tiff_compression), (Format::Tiff16, OutputSpace::ProPhoto, TiffCompression::Deflate));
        // Only Custom changes the size.
        o.long_edge = 2048;
        Preset::Editing.apply(&mut o);
        assert_eq!(o.long_edge, 0);
        // Custom starts from Digital's options, and keeps ProPhoto out of JPEG.
        Preset::Custom.choose(&mut o);
        assert_eq!((o.preset, o.format, o.space, o.quality), (Preset::Custom, Format::Jpeg, OutputSpace::Srgb, 90));
        (o.format, o.space, o.long_edge) = (Format::Tiff16, OutputSpace::ProPhoto, 2048);
        Preset::Custom.apply(&mut o);
        assert_eq!((o.space, o.long_edge), (OutputSpace::ProPhoto, 2048));
        o.format = Format::Jpeg;
        Preset::Custom.apply(&mut o);
        assert_eq!(o.space, OutputSpace::Srgb);
        // The recommended options keep the preset and the format.
        let r = Preset::Custom.recommended(&ExportOptions { preset: Preset::Custom, format: Format::Png16, quality: 50, ..Default::default() });
        assert_eq!((r.preset, r.format, r.space, r.quality), (Preset::Custom, Format::Png16, OutputSpace::Srgb, 90));
        let r = Preset::Print.recommended(&ExportOptions { format: Format::Jpeg, space: OutputSpace::Srgb, ..Default::default() });
        assert_eq!((r.preset, r.format, r.space, r.quality), (Preset::Print, Format::Jpeg, OutputSpace::AdobeRgb, 100));
        // Preferences from before presets keep their options.
        let old: ExportOptions = serde_json::from_str(r#"{"format":"Png16","space":"ProPhoto"}"#).unwrap();
        assert_eq!((old.preset, old.format), (Preset::Custom, Format::Png16));
    }

    #[test]
    fn exports_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("ljos-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("A.jpg");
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

    #[test]
    fn file_names_from_templates() {
        let raw = Path::new("/x/DSC_0059.NEF");
        let d = Some("2026:12:06 16:05:37");
        assert_eq!(file_name("{name}", raw, d, 1, 1), "DSC_0059");
        assert_eq!(file_name("{date}_{name}", raw, d, 1, 1), "2026-12-06_DSC_0059");
        assert_eq!(file_name("Trip {n}", raw, d, 7, 120), "Trip 007");
        assert_eq!(file_name("Trip {n}", raw, d, 7, 12), "Trip 07");
        assert_eq!(file_name("{date} {time}", raw, d, 1, 1), "2026-12-06 16-05-37");
        // No date in the EXIF; characters no file system takes; empty.
        assert_eq!(file_name("{date}{name}", raw, None, 1, 1), "DSC_0059");
        assert_eq!(file_name("a/b:c?", raw, d, 1, 1), "abc");
        assert_eq!(file_name("", raw, d, 1, 1), "DSC_0059");
    }

    #[test]
    fn batch_names_never_collide() {
        let raws = vec![PathBuf::from("/x/a/A.NEF"), PathBuf::from("/x/b/A.NEF"), PathBuf::from("/x/a/B.NEF")];
        let o = ExportOptions { folder: PathBuf::from("/out"), name: "Holiday".into(), ..Default::default() };
        let p = plan_paths(&raws, &o);
        assert_eq!(p, vec![PathBuf::from("/out/Holiday.jpg"), PathBuf::from("/out/Holiday-2.jpg"), PathBuf::from("/out/Holiday-3.jpg")]);
        let o = ExportOptions { folder: PathBuf::from("/out"), ..Default::default() };
        let p = plan_paths(&raws, &o);
        assert_eq!(p, vec![PathBuf::from("/out/A.jpg"), PathBuf::from("/out/A-2.jpg"), PathBuf::from("/out/B.jpg")]);
    }

    #[test]
    fn exif_passes_gps_and_camera_fields_through() {
        use rawler::formats::tiff::value::Rational as R;
        let mut meta = PhotoMeta { make: "NIKON CORPORATION".into(), model: "NIKON Z 6".into(), date_time: Some("2026:12:06 16:05:37".into()), ..Default::default() };
        meta.exif.exposure_time = Some(R { n: 1, d: 250 });
        meta.exif.serial_number = Some("6012345".into());
        meta.exif.flash = Some(16);
        meta.exif.gps = Some(rawler::exif::ExifGPS {
            gps_latitude_ref: Some("N".into()),
            gps_latitude: Some([R { n: 45, d: 1 }, R { n: 28, d: 1 }, R { n: 1234, d: 100 }]),
            gps_longitude_ref: Some("E".into()),
            gps_longitude: Some([R { n: 9, d: 1 }, R { n: 11, d: 1 }, R { n: 0, d: 1 }]),
            gps_altitude_ref: Some(0),
            gps_altitude: Some(R { n: 122, d: 1 }),
            ..Default::default()
        });
        let block = exif_block(&meta, 6000, 4000, OutputSpace::Srgb, PPI).unwrap();
        let ex = exif::Reader::new().read_raw(block).unwrap();
        let get = |t: Tag| ex.get_field(t, In::PRIMARY).map(|f| f.display_value().to_string());
        assert_eq!(get(Tag::GPSLatitudeRef).as_deref(), Some("N"));
        assert!(get(Tag::GPSLatitude).unwrap().starts_with("45 deg 28 min 12.34 sec"), "{:?}", get(Tag::GPSLatitude));
        assert_eq!(get(Tag::GPSAltitude).as_deref(), Some("122"));
        assert_eq!(get(Tag::ExposureTime).as_deref(), Some("1/250"));
        assert_eq!(get(Tag::BodySerialNumber).as_deref(), Some("\"6012345\""));
        assert_eq!(get(Tag::XResolution).as_deref(), Some("300"));
        assert_eq!(get(Tag::PixelXDimension).as_deref(), Some("6000"));
        assert_eq!(get(Tag::Orientation).as_deref(), Some("row 0 at top and column 0 at left"));
    }

    #[test]
    fn jpeg_options_reach_the_file() {
        let (w, h) = (64u32, 48u32);
        let px: Vec<u16> = (0..w * h * 3).map(|i| ((i * 977) % 65536) as u16).collect();
        let img = Image16 { w, h, px };
        let sof = |b: &[u8]| -> (u8, u8) {
            // Marker type (0xC0 baseline, 0xC2 progressive) and the luma sampling factors.
            let i = b.windows(2).position(|m| m[0] == 0xFF && (m[1] == 0xC0 || m[1] == 0xC2)).unwrap();
            (b[i + 1], b[i + 11])
        };
        let base = ExportOptions::default();
        let b = jpeg_bytes(&img, &base, &[], &[]).unwrap();
        assert_eq!(sof(&b), (0xC0, 0x22), "baseline, 4:2:0 by default");
        let b = jpeg_bytes(&img, &ExportOptions { progressive: true, full_chroma: true, ..base.clone() }, &[], &[]).unwrap();
        assert_eq!(sof(&b), (0xC2, 0x11));
        let lo = jpeg_bytes(&img, &ExportOptions { quality: 40, ..base.clone() }, &[], &[]).unwrap();
        assert!(lo.len() < b.len());
        // JFIF density: 300 ppi.
        let i = b.windows(5).position(|m| m == b"JFIF\0").unwrap();
        assert_eq!((b[i + 7], u16::from_be_bytes([b[i + 8], b[i + 9]])), (1, PPI));
        assert!(image::load_from_memory(&b).is_ok());
        // A whole file: EXIF and the ICC profile are where readers look for them.
        let out = OutputTransform::standard(OutputSpace::DisplayP3);
        let meta = PhotoMeta { make: "Canon".into(), ..Default::default() };
        let f = encode(&img, &base, &out, &meta).unwrap();
        let ex = exif::Reader::new().read_from_container(&mut std::io::Cursor::new(&f)).unwrap();
        assert!(ex.get_field(Tag::Make, In::PRIMARY).is_some());
        let i = f.windows(12).position(|m| m == b"ICC_PROFILE\0").unwrap();
        assert_eq!(&f[i + 12..i + 14], &[1, 1]);
        let n = u32::from_be_bytes(f[i + 14..i + 18].try_into().unwrap()) as usize;
        assert_eq!(&f[i + 14..i + 14 + n], &out.icc[..]);
        assert_eq!(f[i + 14 + 8], 4, "ICC v4");
    }
}
