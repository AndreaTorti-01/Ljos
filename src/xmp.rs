//! Sidecars: `<name>.xmp2` next to the raw file. The content is XMP, but the file name
//! is Ljós's own, so it never collides with Adobe's `<name>.xmp` (Lightroom, Bridge and
//! Camera Raw would otherwise read and rewrite each other's edits).
//!
//! `crs:` attributes in Lightroom's names keep the file readable and portable; the
//! complete Ljós state is stored as JSON in `ljos:Settings`. A legacy or Adobe
//! `<name>.xmp` is only ever *read* (to import its edits and rating) and never written.
//! Whatever we do not manage in an existing `.xmp2` is preserved: it is spliced.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::settings::{FilmProfile, Settings, WbMode};

pub const NS_CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
pub const NS_LJOS: &str = "https://github.com/andreatorti-01/ljos/ns/1.0/";
pub const NS_XMP: &str = "http://ns.adobe.com/xap/1.0/";

pub const SIDECAR_EXT: &str = "xmp2";

/// Ljós's own sidecar: `<stem>.xmp2`.
pub fn sidecar_path(raw: &Path) -> PathBuf {
    raw.with_extension(SIDECAR_EXT)
}

/// The Adobe / legacy sidecar `<stem>.xmp`: read for import, never written.
pub fn adobe_sidecar_path(raw: &Path) -> PathBuf {
    raw.with_extension("xmp")
}

fn esc(s: &str) -> String {
    quick_xml::escape::escape(s).into_owned()
}

fn f(v: f32) -> String {
    let r = (v * 100.0).round() / 100.0;
    if r == r.trunc() { format!("{}", r as i64) } else { format!("{r}") }
}

fn signed(v: f32) -> String {
    let s = f(v);
    if v > 0.0 && !s.starts_with('+') { format!("+{s}") } else { s }
}

/// `crs:` attributes for the settings (name without prefix, value).
fn crs_fields(s: &Settings) -> Vec<(&'static str, String)> {
    let b = &s.basic;
    let d = &s.detail;
    let g = &s.grading;
    let e = &s.effects;
    let mut v: Vec<(&'static str, String)> = vec![
        ("Version", "15.0".into()),
        ("ProcessVersion", "11.0".into()),
        (
            "WhiteBalance",
            match b.wb_mode {
                WbMode::AsShot => "As Shot",
                WbMode::Auto => "Auto",
                // Lightroom's own Daylight/Tungsten presets are other values: write
                // the exact illuminant as a custom white balance.
                _ => "Custom",
            }
            .into(),
        ),
    ];
    let fixed = match b.wb_mode {
        WbMode::Custom => Some((b.temperature as f64, b.tint as f64)),
        m => m.illuminant_xy().map(crate::color::xy_to_temp_tint),
    };
    if let Some((t, ti)) = fixed {
        v.push(("Temperature", f((t as f32).round())));
        v.push(("Tint", signed((ti as f32).round())));
    }
    v.extend([
        ("Exposure2012", signed(b.exposure)),
        ("Contrast2012", signed(b.contrast.round())),
        ("Highlights2012", signed(b.highlights.round())),
        ("Shadows2012", signed(b.shadows.round())),
        ("Whites2012", signed(b.whites.round())),
        ("Blacks2012", signed(b.blacks.round())),
        ("Texture", signed(b.texture)),
        ("Clarity2012", signed(b.clarity)),
        ("Dehaze", signed(b.dehaze)),
        ("Vibrance", signed(b.vibrance)),
        ("Saturation", signed(b.saturation)),
        ("Sharpness", f(d.sharpen_amount)),
        ("SharpenRadius", signed(d.sharpen_radius)),
        ("SharpenDetail", f(d.sharpen_detail)),
        ("SharpenEdgeMasking", f(d.sharpen_masking)),
        ("LuminanceSmoothing", f(d.nr_luma)),
        ("LuminanceNoiseReductionDetail", f(d.nr_luma_detail)),
        ("ColorNoiseReduction", f(d.nr_chroma)),
        ("ColorNoiseReductionDetail", f(d.nr_chroma_detail)),
        ("ColorGradeShadowHue", f(g.shadows.hue)),
        ("ColorGradeShadowSat", f(g.shadows.sat)),
        ("ColorGradeShadowLum", signed(g.shadows.lum)),
        ("ColorGradeMidtoneHue", f(g.midtones.hue)),
        ("ColorGradeMidtoneSat", f(g.midtones.sat)),
        ("ColorGradeMidtoneLum", signed(g.midtones.lum)),
        ("ColorGradeHighlightHue", f(g.highlights.hue)),
        ("ColorGradeHighlightSat", f(g.highlights.sat)),
        ("ColorGradeHighlightLum", signed(g.highlights.lum)),
        ("ColorGradeBlending", f(g.blending)),
        ("SplitToningBalance", signed(g.balance)),
        ("LensProfileEnable", if s.optics.enable_profile { "1" } else { "0" }.into()),
        ("LensProfileDistortionScale", "100".into()),
        ("LensProfileVignettingScale", "100".into()),
        ("AutoLateralCA", if s.optics.remove_ca { "1" } else { "0" }.into()),
        ("PostCropVignetteAmount", signed(e.vignette_amount)),
        ("PostCropVignetteMidpoint", f(e.vignette_midpoint)),
        ("PostCropVignetteRoundness", signed(e.vignette_roundness)),
        ("PostCropVignetteFeather", f(e.vignette_feather)),
        ("PostCropVignetteHighlightContrast", f(e.vignette_highlights)),
        ("GrainAmount", f(e.grain_amount)),
        ("GrainSize", f(e.grain_size)),
        ("GrainFrequency", f(e.grain_roughness)),
    ]);
    v
}

/// Settings from `crs:` attributes, for sidecars written by other applications.
fn settings_from_crs(a: &BTreeMap<String, String>) -> Settings {
    let mut s = Settings::default();
    let g = |k: &str| a.get(&format!("crs:{k}")).and_then(|v| v.trim().trim_start_matches('+').parse::<f32>().ok());
    macro_rules! set {
        ($field:expr, $key:expr) => {
            if let Some(v) = g($key) {
                $field = v;
            }
        };
    }
    match a.get("crs:WhiteBalance").map(String::as_str) {
        Some("As Shot") | None => {}
        Some("Auto") => s.basic.wb_mode = WbMode::Auto,
        Some(_) => s.basic.wb_mode = WbMode::Custom,
    }
    set!(s.basic.temperature, "Temperature");
    set!(s.basic.tint, "Tint");
    set!(s.basic.exposure, "Exposure2012");
    set!(s.basic.contrast, "Contrast2012");
    set!(s.basic.highlights, "Highlights2012");
    set!(s.basic.shadows, "Shadows2012");
    set!(s.basic.whites, "Whites2012");
    set!(s.basic.blacks, "Blacks2012");
    set!(s.basic.texture, "Texture");
    set!(s.basic.clarity, "Clarity2012");
    set!(s.basic.dehaze, "Dehaze");
    set!(s.basic.vibrance, "Vibrance");
    set!(s.basic.saturation, "Saturation");
    set!(s.detail.sharpen_amount, "Sharpness");
    set!(s.detail.sharpen_radius, "SharpenRadius");
    set!(s.detail.sharpen_detail, "SharpenDetail");
    set!(s.detail.sharpen_masking, "SharpenEdgeMasking");
    set!(s.detail.nr_luma, "LuminanceSmoothing");
    set!(s.detail.nr_luma_detail, "LuminanceNoiseReductionDetail");
    set!(s.detail.nr_chroma, "ColorNoiseReduction");
    set!(s.detail.nr_chroma_detail, "ColorNoiseReductionDetail");
    set!(s.grading.shadows.hue, "ColorGradeShadowHue");
    set!(s.grading.shadows.sat, "ColorGradeShadowSat");
    set!(s.grading.shadows.lum, "ColorGradeShadowLum");
    set!(s.grading.midtones.hue, "ColorGradeMidtoneHue");
    set!(s.grading.midtones.sat, "ColorGradeMidtoneSat");
    set!(s.grading.midtones.lum, "ColorGradeMidtoneLum");
    set!(s.grading.highlights.hue, "ColorGradeHighlightHue");
    set!(s.grading.highlights.sat, "ColorGradeHighlightSat");
    set!(s.grading.highlights.lum, "ColorGradeHighlightLum");
    set!(s.grading.blending, "ColorGradeBlending");
    set!(s.grading.balance, "SplitToningBalance");
    if let Some(v) = g("LensProfileEnable") {
        s.optics.enable_profile = v != 0.0;
    }
    if let Some(v) = g("AutoLateralCA") {
        s.optics.remove_ca = v != 0.0;
    }
    set!(s.effects.vignette_amount, "PostCropVignetteAmount");
    // Only darkening vignettes.
    s.effects.vignette_amount = s.effects.vignette_amount.min(0.0);
    set!(s.effects.vignette_midpoint, "PostCropVignetteMidpoint");
    set!(s.effects.vignette_roundness, "PostCropVignetteRoundness");
    set!(s.effects.vignette_feather, "PostCropVignetteFeather");
    set!(s.effects.vignette_highlights, "PostCropVignetteHighlightContrast");
    set!(s.effects.grain_amount, "GrainAmount");
    set!(s.effects.grain_size, "GrainSize");
    set!(s.effects.grain_roughness, "GrainFrequency");
    s
}

/// What a write replaces: with settings, our own fields (only the `crs:` keys we write,
/// so Lightroom settings we don't model survive) and the dates; without, nothing but
/// the rating.
struct Managed {
    settings: bool,
    crs: Vec<String>,
}

impl Managed {
    fn new(s: Option<&Settings>) -> Self {
        Self { settings: s.is_some(), crs: s.map(|s| crs_fields(s).into_iter().map(|(k, _)| format!("crs:{k}")).collect()).unwrap_or_default() }
    }

    fn attr(&self, key: &str) -> bool {
        self.settings
            && (key.starts_with("ljos:")
                || key == "xmlns:crs"
                || key == "xmlns:ljos"
                || key == "xmp:ModifyDate"
                || key == "xmp:MetadataDate"
                || self.crs.iter().any(|k| k == key))
    }

    fn element(&self, name: &str) -> bool {
        self.settings && (name.starts_with("ljos:") || self.crs.iter().any(|k| k == name))
    }
}

/// All attributes of an element as (key, unescaped value).
#[allow(deprecated)]
fn attrs(e: &BytesStart) -> BTreeMap<String, String> {
    e.attributes()
        .flatten()
        .filter_map(|a| {
            let k = a.key.as_ref().to_string();
            let v = a.unescape_value().ok()?.into_owned();
            Some((k, v))
        })
        .collect()
}

/// Reads settings from a sidecar. `Ok(None)` when there is none or it has no edits.
/// Settings saved before Ljós read the camera's EXIF orientation are converted (see
/// `Settings::upgrade_orientation`).
pub fn read(raw: &Path) -> Result<Option<Settings>> {
    let mut s = read_sidecar(raw)?.settings;
    if let Some(s) = s.as_mut().filter(|s| !s.geometry.exif_orientation) {
        match crate::raw::orientation_info(raw) {
            Ok((exif, old, w, h)) => {
                let turns = |o| crate::raw::orientation_parts(o).1;
                s.upgrade_orientation(turns(old), turns(exif), w, h);
            }
            Err(e) => log::warn!("orientation of {}: {e:#}", raw.display()),
        }
    }
    Ok(s)
}

/// What Ljos reads from a sidecar.
#[derive(Clone, Debug, Default)]
pub struct Sidecar {
    pub settings: Option<Settings>,
    /// xmp:Rating; -1 means rejected.
    pub rating: Option<i32>,
}

pub fn read_sidecar(raw: &Path) -> Result<Sidecar> {
    let own = read_file(&sidecar_path(raw))?;
    if own.as_ref().is_some_and(|o| o.settings.is_some()) {
        return Ok(own.unwrap());
    }
    // No Ljós settings yet: import Adobe's sidecar (only ever read, so a broken one is
    // just ignored), keeping the rating of our own if there is one.
    let adobe = match read_file(&adobe_sidecar_path(raw)) {
        Ok(a) => a.unwrap_or_default(),
        Err(e) => {
            log::warn!("{e:#}");
            Sidecar::default()
        }
    };
    let rating = own.as_ref().and_then(|o| o.rating).or(adobe.rating);
    Ok(Sidecar { settings: adobe.settings, rating })
}

fn read_file(p: &Path) -> Result<Option<Sidecar>> {
    let doc = match std::fs::read_to_string(p) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
    };
    let all = description_attrs(&doc).with_context(|| format!("reading {}", p.display()))?;
    Ok(Some(Sidecar { settings: settings_from_attrs(&all)?, rating: all.get("xmp:Rating").and_then(|v| v.trim().parse().ok()) }))
}

pub fn parse(doc: &str) -> Result<Option<Settings>> {
    settings_from_attrs(&description_attrs(doc)?)
}

fn description_attrs(doc: &str) -> Result<BTreeMap<String, String>> {
    let mut r = Reader::from_str(doc);
    let mut all = BTreeMap::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.name().as_ref() == "rdf:Description" => {
                all.extend(attrs(&e));
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("xmp parse: {e}")),
            _ => {}
        }
    }
    Ok(all)
}

fn settings_from_attrs(all: &BTreeMap<String, String>) -> Result<Option<Settings>> {
    if let Some(js) = all.get("ljos:Settings") {
        let v: serde_json::Value = serde_json::from_str(js).context("ljos:Settings")?;
        let has_preset = v.get("preset").is_some();
        let mut s: Settings = serde_json::from_value(v).context("ljos:Settings")?;
        s.basic.upgrade();
        if !has_preset {
            // Written before presets existed: an edit, not a preset.
            s.preset = crate::settings::Preset::Custom;
        }
        return Ok(Some(s));
    }
    if all.keys().any(|k| k.starts_with("crs:")) {
        let mut s = settings_from_crs(all);
        s.preset = crate::settings::Preset::Custom;
        return Ok(Some(s));
    }
    Ok(None)
}

/// Current UTC time as an XMP date.
fn now_iso() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (days, secs) = ((t / 86400) as i64, t % 86400);
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs / 60 % 60, secs % 60)
}

/// Attribute text for our managed fields, each on its own line.
fn managed_attrs(s: Option<&Settings>, rating: Option<i32>, indent: &str) -> Result<String> {
    let mut out = String::new();
    let mut push = |k: &str, v: &str| {
        out.push_str(&format!("\n{indent}{k}=\"{}\"", esc(v)));
    };
    if let Some(r) = rating {
        push("xmp:Rating", &r.to_string());
    }
    let Some(s) = s else { return Ok(out) };
    let json = serde_json::to_string(s)?;
    let now = now_iso();
    push("xmlns:crs", NS_CRS);
    push("xmlns:ljos", NS_LJOS);
    push("xmp:ModifyDate", &now);
    push("xmp:MetadataDate", &now);
    for (k, v) in crs_fields(s) {
        push(&format!("crs:{k}"), &v);
    }
    push(
        "ljos:FilmProfile",
        match s.film {
            FilmProfile::None => "None",
            FilmProfile::KodakGold200 => "Kodak Gold 200",
        },
    );
    // The crop, readable at a glance (the JSON above is authoritative): edges of the
    // unrotated crop rectangle as fractions of the upright image (after the camera's
    // orientation and the extra quarter turns), and its rotation in degrees.
    let g = &s.geometry;
    let has_crop = g.crop_w < 0.9999 || g.crop_h < 0.9999 || g.angle != 0.0;
    push("ljos:HasCrop", if has_crop { "True" } else { "False" });
    push("ljos:CropLeft", &format!("{:.6}", g.crop_cx - g.crop_w / 2.0));
    push("ljos:CropTop", &format!("{:.6}", g.crop_cy - g.crop_h / 2.0));
    push("ljos:CropRight", &format!("{:.6}", g.crop_cx + g.crop_w / 2.0));
    push("ljos:CropBottom", &format!("{:.6}", g.crop_cy + g.crop_h / 2.0));
    push("ljos:CropAngle", &format!("{:.3}", g.angle));
    push("ljos:QuarterTurns", &g.quarter_turns.to_string());
    push("ljos:Settings", &json);
    Ok(out)
}

fn fresh(s: Option<&Settings>, rating: Option<i32>) -> Result<String> {
    Ok(format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Ljos {}\">\n \
<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  \
<rdf:Description rdf:about=\"\"\n    xmlns:xmp=\"{NS_XMP}\"\n    xmp:CreatorTool=\"Ljos {}\"{}/>\n \
</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>\n",
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_VERSION"),
        managed_attrs(s, rating, "    ")?
    ))
}

/// Rebuilds a start tag keeping unmanaged attributes verbatim (raw, still escaped).
fn rebuild_tag(e: &BytesStart, extra: &str, empty: bool, rating: bool, m: &Managed) -> String {
    let name = e.name().as_ref().to_string();
    let mut t = format!("<{name}");
    let mut has_xmp_ns = false;
    for a in e.attributes().flatten() {
        let k = a.key.as_ref().to_string();
        if m.attr(&k) || (rating && k == "xmp:Rating") {
            continue;
        }
        has_xmp_ns |= k == "xmlns:xmp";
        let v = a.value.to_string();
        let q = if v.contains('"') { '\'' } else { '"' };
        t.push_str(&format!("\n    {k}={q}{v}{q}"));
    }
    if !extra.is_empty() && !has_xmp_ns {
        t.push_str(&format!("\n    xmlns:xmp=\"{NS_XMP}\""));
    }
    t.push_str(extra);
    t.push_str(if empty { "/>" } else { ">" });
    t
}

/// Splices our fields into an existing sidecar.
fn merge(doc: &str, s: Option<&Settings>, rating: Option<i32>) -> Result<String> {
    let m = Managed::new(s);
    let mut r = Reader::from_str(doc);
    let mut out = String::with_capacity(doc.len() + 4096);
    let mut last = 0usize;
    let mut depth = 0usize;
    let mut desc_depth: Option<usize> = None;
    let mut done = false;
    let mut skip_from: Option<(usize, usize)> = None; // (start pos, depth)
    loop {
        let p0 = r.buffer_position() as usize;
        let ev = r.read_event().map_err(|e| anyhow::anyhow!("xmp parse: {e}"))?;
        let p1 = r.buffer_position() as usize;
        match ev {
            Event::Start(e) | Event::Empty(e) => {
                let empty = p1 > 1 && doc.as_bytes()[p1 - 2] == b'/';
                let name = e.name().as_ref().to_string();
                if skip_from.is_none() {
                    if name == "rdf:Description" {
                        let extra = if done { String::new() } else { managed_attrs(s, rating, "    ")? };
                        out.push_str(&doc[last..p0]);
                        out.push_str(&rebuild_tag(&e, &extra, empty, rating.is_some(), &m));
                        last = p1;
                        done = true;
                        if !empty {
                            desc_depth = Some(depth);
                        }
                    } else if desc_depth == Some(depth.wrapping_sub(1)) && m.element(&name) {
                        // Managed child element: drop it (with its leading whitespace).
                        let start = doc[..p0].trim_end().len();
                        out.push_str(&doc[last..start]);
                        if empty {
                            last = p1;
                        } else {
                            skip_from = Some((start, depth));
                        }
                    }
                }
                if !empty {
                    depth += 1;
                }
            }
            Event::End(e) => {
                depth -= 1;
                if let Some((_, d)) = skip_from
                    && d == depth
                {
                    skip_from = None;
                    last = p1;
                }
                if desc_depth == Some(depth) && e.name().as_ref() == "rdf:Description" {
                    desc_depth = None;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    // Never replace a sidecar we don't understand: it may hold someone else's work.
    anyhow::ensure!(done, "no rdf:Description in the existing sidecar; leaving it untouched");
    out.push_str(&doc[last..]);
    Ok(out)
}

/// Writes (or updates) the sidecar of a raw file, atomically. `rating` replaces
/// xmp:Rating when given; otherwise an existing rating is kept.
pub fn write(raw: &Path, s: &Settings, rating: Option<i32>) -> Result<()> {
    write_impl(raw, Some(s), rating)
}

/// Sets only xmp:Rating, leaving every other field of an existing sidecar as it is.
pub fn write_rating(raw: &Path, rating: i32) -> Result<()> {
    write_impl(raw, None, Some(rating))
}

fn write_impl(raw: &Path, s: Option<&Settings>, rating: Option<i32>) -> Result<()> {
    let p = sidecar_path(raw);
    let doc = match std::fs::read(&p) {
        Ok(bytes) => {
            let old = String::from_utf8(bytes).with_context(|| format!("{} is not UTF-8; leaving it untouched", p.display()))?;
            merge(&old, s, rating).with_context(|| format!("updating {}", p.display()))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // A new .xmp2 starts from what Adobe's sidecar holds (edits and rating), so
            // a rating change does not hide the imported edits, nor an edit the rating.
            let adobe = read_file(&adobe_sidecar_path(raw)).ok().flatten().unwrap_or_default();
            fresh(s.or(adobe.settings.as_ref()), rating.or(adobe.rating))?
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
    };
    crate::export::write_atomic(&p, doc.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Mask, MaskShape};

    fn sample() -> Settings {
        let mut s = Settings::default();
        s.basic.exposure = 0.65;
        s.basic.wb_mode = WbMode::Custom;
        s.basic.temperature = 4800.0;
        s.basic.tint = -7.0;
        s.film = FilmProfile::KodakGold200;
        s.preset = crate::settings::Preset::Custom;
        s.basic.vibrance = 20.0;
        s.geometry.crop_cx = 0.4;
        s.geometry.crop_w = 0.6;
        s.masks.push(Mask {
            name: "sky <&> \"quote\"".into(),
            shape: MaskShape::Linear { x0: 0.1, y0: 0.0, x1: 0.1, y1: 0.4 },
            ..Default::default()
        });
        s
    }

    #[test]
    fn roundtrip_fresh() {
        let s = sample();
        let doc = fresh(Some(&s), Some(-1)).unwrap();
        assert!(doc.contains("xmp:Rating=\"-1\""));
        assert!(doc.contains("crs:Exposure2012=\"+0.65\""), "{doc}");
        assert!(doc.contains("ljos:HasCrop=\"True\"") && doc.contains("ljos:CropLeft=\"0.100000\""), "{doc}");
        assert_eq!(parse(&doc).unwrap().unwrap(), s);
    }

    #[test]
    fn merge_preserves_foreign_content() {
        let lr = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    xmp:Rating="3"
    crs:Exposure2012="+1.20"
    crs:Contrast2012="-10">
   <dc:subject>
    <rdf:Bag>
     <rdf:li>holiday</rdf:li>
    </rdf:Bag>
   </dc:subject>
   <crs:ToneCurvePV2012>
    <rdf:Seq>
     <rdf:li>0, 0</rdf:li>
    </rdf:Seq>
   </crs:ToneCurvePV2012>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;
        // Import from Lightroom's crs fields.
        let imported = parse(lr).unwrap().unwrap();
        assert_eq!(imported.basic.exposure, 1.2);
        assert_eq!(imported.basic.contrast, -10.0);
        let s = sample();
        let out = merge(lr, Some(&s), None).unwrap();
        assert!(out.contains("xmp:Rating=\"3\""));
        assert!(out.contains("<rdf:li>holiday</rdf:li>"));
        // Lightroom settings we don't model are kept.
        assert!(out.contains("ToneCurvePV2012"));
        assert!(!out.contains("+1.20"));
        assert_eq!(out.matches("xmlns:crs").count(), 1);
        assert_eq!(parse(&out).unwrap().unwrap(), s);
        // Idempotent apart from timestamps.
        let again = merge(&out, Some(&s), None).unwrap();
        let rej = merge(&out, Some(&s), Some(-1)).unwrap();
        assert!(rej.contains("xmp:Rating=\"-1\"") && !rej.contains("xmp:Rating=\"3\""));
        assert_eq!(parse(&again).unwrap().unwrap(), s);
        assert_eq!(again.len(), out.len());
        // A rating-only write touches nothing else.
        let r = merge(lr, None, Some(-1)).unwrap();
        assert!(r.contains("xmp:Rating=\"-1\"") && !r.contains("xmp:Rating=\"3\""));
        assert!(r.contains("crs:Exposure2012=\"+1.20\"") && r.contains("ToneCurvePV2012") && r.contains("holiday"));
        assert!(!r.contains("ljos:"));
        // Something we don't understand is left alone.
        assert!(merge("<foo/>", Some(&s), None).is_err());
    }

    /// An Adobe sidecar's edits and rating survive the first Ljós write of either.
    #[test]
    fn adobe_sidecar_seeds_xmp2() {
        let dir = std::env::temp_dir().join(format!("ljos-xmp-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lr = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmp:Rating="-1" crs:Exposure2012="+1.20"/>
 </rdf:RDF></x:xmpmeta>"#;
        for (name, rating_only) in [("A", true), ("B", false)] {
            let raw = dir.join(format!("{name}.NEF"));
            std::fs::write(adobe_sidecar_path(&raw), lr).unwrap();
            if rating_only {
                write_rating(&raw, 0).unwrap();
                let sc = read_sidecar(&raw).unwrap();
                assert_eq!(sc.rating, Some(0));
                assert!((sc.settings.unwrap().basic.exposure - 1.2).abs() < 1e-6);
            } else {
                let mut s = read(&raw).unwrap().unwrap();
                s.basic.contrast = 5.0;
                write(&raw, &s, None).unwrap();
                let sc = read_sidecar(&raw).unwrap();
                assert_eq!(sc.rating, Some(-1), "rejection kept");
                assert_eq!(sc.settings.unwrap().basic.contrast, 5.0);
            }
            // Adobe's file is never touched.
            assert_eq!(std::fs::read_to_string(adobe_sidecar_path(&raw)).unwrap(), lr);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
