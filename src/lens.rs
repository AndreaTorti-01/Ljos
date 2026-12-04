//! Lens profile corrections from the lensfun database (CC BY-SA 3.0, bundled).
//!
//! Implements lensfun's models: distortion (poly3, poly5, ptlens), transverse chromatic
//! aberration (linear, poly3) and vignetting (pa), with lensfun's coordinate
//! normalization and its interpolation between calibration points.

use crate::raw::PhotoMeta;
use crate::render::GpuParams;
use crate::settings::Settings;
use quick_xml::Reader;
use quick_xml::events::Event;
use std::io::Read;
use std::sync::OnceLock;

const DB_GZ: &[u8] = include_bytes!("../data/lensfun-db.xml.gz");
const DIAG_35: f64 = 43.266615305567875; // hypot(36, 24)

#[derive(Clone, Debug, Default)]
pub struct Camera {
    pub maker: String,
    pub model: String,
    pub mount: String,
    pub crop: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Distortion {
    pub focal: f64,
    pub real_focal: Option<f64>,
    pub model: String,
    pub terms: [f64; 3],
}

#[derive(Clone, Debug, Default)]
pub struct Tca {
    pub focal: f64,
    pub model: String,
    pub terms: [f64; 6], // vr vb cr cb br bb   (linear: kr kb)
}

#[derive(Clone, Debug, Default)]
pub struct Vignetting {
    pub focal: f64,
    pub aperture: f64,
    pub distance: f64,
    pub k: [f64; 3],
}

#[derive(Clone, Debug, Default)]
pub struct Calibration {
    pub crop: f64,
    pub aspect: f64,
    pub distortion: Vec<Distortion>,
    pub tca: Vec<Tca>,
    pub vignetting: Vec<Vignetting>,
}

#[derive(Clone, Debug, Default)]
pub struct Lens {
    pub maker: String,
    pub model: String,
    pub mounts: Vec<String>,
    pub crop: f64,
    pub aspect: f64,
    pub center: (f64, f64),
    pub min_focal: f64,
    pub max_focal: f64,
    pub calibrations: Vec<Calibration>,
}

impl Lens {
    /// "Maker Model", without repeating the maker when the model already starts with it.
    pub fn display_name(&self) -> String {
        if self.model.to_lowercase().starts_with(&self.maker.to_lowercase()) {
            self.model.clone()
        } else {
            format!("{} {}", self.maker, self.model)
        }
    }
}

#[derive(Default)]
pub struct Database {
    pub cameras: Vec<Camera>,
    pub lenses: Vec<Lens>,
    pub mount_compat: Vec<(String, Vec<String>)>,
}

pub fn db() -> &'static Database {
    static DB: OnceLock<Database> = OnceLock::new();
    DB.get_or_init(|| {
        let mut gz = flate2::read::GzDecoder::new(DB_GZ);
        let mut text = String::new();
        if gz.read_to_string(&mut text).is_err() {
            return Database::default();
        }
        let mut db = Database::default();
        for doc in text.split("<!--LJOS-SPLIT-->") {
            parse_doc(doc, &mut db);
        }
        for l in db.lenses.iter_mut() {
            let (mn, mx) = focal_range(&l.model);
            l.min_focal = mn;
            l.max_focal = mx;
        }
        db
    })
}

fn focal_range(model: &str) -> (f64, f64) {
    // e.g. "18-55mm", "50mm"
    let lower = model.to_lowercase();
    for tok in lower.split_whitespace() {
        if let Some(t) = tok.strip_suffix("mm") {
            let mut parts = t.split('-');
            let a = parts.next().and_then(|v| v.parse::<f64>().ok());
            let b = parts.next().and_then(|v| v.parse::<f64>().ok());
            if let Some(a) = a {
                return (a, b.unwrap_or(a));
            }
        }
    }
    (0.0, 0.0)
}

#[allow(deprecated)]
fn attr(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == name)
        .and_then(|a| a.unescape_value().ok().map(|v| v.to_string()))
}

fn fattr(e: &quick_xml::events::BytesStart, name: &str) -> Option<f64> {
    attr(e, name).and_then(|v| parse_ratio(&v))
}

fn parse_ratio(v: &str) -> Option<f64> {
    if let Some((a, b)) = v.split_once(':') {
        let a: f64 = a.trim().parse().ok()?;
        let b: f64 = b.trim().parse().ok()?;
        return Some(a / b);
    }
    v.trim().parse().ok()
}

fn parse_doc(doc: &str, db: &mut Database) {
    let mut r = Reader::from_str(doc);
    let mut stack: Vec<String> = Vec::new();
    let mut cam: Option<Camera> = None;
    let mut lens: Option<Lens> = None;
    let mut calib: Option<Calibration> = None;
    let mut mount_name = String::new();
    let mut mount_compat: Vec<String> = Vec::new();
    let mut localized = false;
    loop {
        let ev = r.read_event();
        let is_empty = matches!(ev, Ok(Event::Empty(_)));
        match ev {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let name = e.name().as_ref().to_string();
                localized = attr(&e, "lang").is_some();
                match name.as_str() {
                    "camera" => cam = Some(Camera { crop: 1.0, ..Default::default() }),
                    "lens" => lens = Some(Lens { crop: 1.0, aspect: 1.5, ..Default::default() }),
                    "calibration" => {
                        let (lc, la) = lens.as_ref().map(|l| (l.crop, l.aspect)).unwrap_or((1.0, 1.5));
                        calib = Some(Calibration {
                            crop: fattr(&e, "cropfactor").unwrap_or(lc),
                            aspect: fattr(&e, "aspect-ratio").unwrap_or(la),
                            ..Default::default()
                        });
                    }
                    "center" => {
                        if let Some(l) = lens.as_mut() {
                            l.center = (fattr(&e, "x").unwrap_or(0.0), fattr(&e, "y").unwrap_or(0.0));
                        }
                    }
                    "distortion" => {
                        if let Some(c) = calib.as_mut() {
                            let model = attr(&e, "model").unwrap_or_default();
                            let t = |a: &str, b: &str| fattr(&e, a).or_else(|| fattr(&e, b)).unwrap_or(0.0);
                            c.distortion.push(Distortion {
                                focal: fattr(&e, "focal").unwrap_or(0.0),
                                real_focal: fattr(&e, "real-focal"),
                                terms: [t("a", "k1"), t("b", "k2"), t("c", "k3")],
                                model,
                            });
                        }
                    }
                    "tca" => {
                        if let Some(c) = calib.as_mut() {
                            let model = attr(&e, "model").unwrap_or_default();
                            let g = |a: &str, d: f64| fattr(&e, a).unwrap_or(d);
                            let terms = if model == "linear" {
                                [g("kr", 1.0), g("kb", 1.0), 0.0, 0.0, 0.0, 0.0]
                            } else {
                                [g("vr", 1.0), g("vb", 1.0), g("cr", 0.0), g("cb", 0.0), g("br", 0.0), g("bb", 0.0)]
                            };
                            c.tca.push(Tca { focal: fattr(&e, "focal").unwrap_or(0.0), model, terms });
                        }
                    }
                    "vignetting" => {
                        if let Some(c) = calib.as_mut()
                            && attr(&e, "model").as_deref() == Some("pa")
                        {
                            c.vignetting.push(Vignetting {
                                focal: fattr(&e, "focal").unwrap_or(0.0),
                                aperture: fattr(&e, "aperture").unwrap_or(0.0),
                                distance: fattr(&e, "distance").unwrap_or(1000.0),
                                k: [fattr(&e, "k1").unwrap_or(0.0), fattr(&e, "k2").unwrap_or(0.0), fattr(&e, "k3").unwrap_or(0.0)],
                            });
                        }
                    }
                    _ => {}
                }
                if !is_empty {
                    stack.push(name);
                } else if name == "calibration"
                    && let (Some(l), Some(c)) = (lens.as_mut(), calib.take())
                {
                    l.calibrations.push(c);
                }
            }
            Ok(Event::Text(t)) => {
                if localized {
                    continue;
                }
                let raw_txt = t.xml10_content();
                let txt = quick_xml::escape::unescape(&raw_txt).map(|s| s.trim().to_string()).unwrap_or_default();
                if txt.is_empty() {
                    continue;
                }
                let parent = stack.get(stack.len().wrapping_sub(2)).map(|s| s.as_str());
                let tag = stack.last().map(|s| s.as_str());
                match (parent, tag) {
                    (Some("camera"), Some("maker")) => cam.as_mut().unwrap().maker = txt,
                    (Some("camera"), Some("model")) => cam.as_mut().unwrap().model = txt,
                    (Some("camera"), Some("mount")) => cam.as_mut().unwrap().mount = txt,
                    (Some("camera"), Some("cropfactor")) => cam.as_mut().unwrap().crop = txt.parse().unwrap_or(1.0),
                    (Some("lens"), Some("maker")) => lens.as_mut().unwrap().maker = txt,
                    (Some("lens"), Some("model")) => lens.as_mut().unwrap().model = txt,
                    (Some("lens"), Some("mount")) => lens.as_mut().unwrap().mounts.push(txt),
                    (Some("lens"), Some("cropfactor")) => lens.as_mut().unwrap().crop = txt.parse().unwrap_or(1.0),
                    (Some("lens"), Some("aspect-ratio")) => lens.as_mut().unwrap().aspect = parse_ratio(&txt).unwrap_or(1.5),
                    (Some("mount"), Some("name")) => mount_name = txt,
                    (Some("mount"), Some("compat")) => mount_compat.push(txt),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let name = e.name().as_ref().to_string();
                stack.pop();
                localized = false;
                match name.as_str() {
                    "camera" => {
                        if let Some(c) = cam.take() {
                            db.cameras.push(c);
                        }
                    }
                    "lens" => {
                        if let Some(l) = lens.take() {
                            db.lenses.push(l);
                        }
                    }
                    "calibration" => {
                        if let (Some(l), Some(c)) = (lens.as_mut(), calib.take()) {
                            l.calibrations.push(c);
                        }
                    }
                    "mount" => {
                        if !mount_name.is_empty() {
                            db.mount_compat.push((std::mem::take(&mut mount_name), std::mem::take(&mut mount_compat)));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn norm_tokens(s: &str) -> Vec<String> {
    let l = s
        .to_lowercase()
        .replace("zoom-nikkor", "nikkor")
        .replace("corporation", "")
        .replace("co., ltd.", "")
        .replace(['(', ')', ','], " ");
    let mut t: Vec<String> = l.split_whitespace().map(|s| s.to_string()).collect();
    t.sort();
    t.dedup();
    t
}

fn jaccard(a: &[String], b: &[String]) -> f64 {
    let inter = a.iter().filter(|x| b.contains(x)).count() as f64;
    let uni = (a.len() + b.len()) as f64 - inter;
    if uni == 0.0 { 0.0 } else { inter / uni }
}

fn maker_key(s: &str) -> String {
    s.to_lowercase().split_whitespace().next().unwrap_or("").to_string()
}

pub fn find_camera(make: &str, model: &str) -> Option<&'static Camera> {
    let db = db();
    let mk = maker_key(make);
    let mt = norm_tokens(&format!("{make} {model}"));
    db.cameras
        .iter()
        .filter(|c| maker_key(&c.maker) == mk || c.maker.to_lowercase().contains(&mk))
        .map(|c| {
            let ct = norm_tokens(&format!("{} {}", c.maker, c.model));
            (jaccard(&mt, &ct), c)
        })
        .filter(|(s, _)| *s >= 0.6)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, c)| c)
}

fn mount_ok(lens: &Lens, cam_mount: &str) -> bool {
    if cam_mount.is_empty() {
        return true;
    }
    if lens.mounts.iter().any(|m| m == cam_mount) {
        return true;
    }
    // Camera mount accepts lenses of compatible mounts.
    db().mount_compat
        .iter()
        .filter(|(n, _)| n == cam_mount)
        .any(|(_, compat)| lens.mounts.iter().any(|m| compat.contains(m)))
}

/// Ranked candidate lenses for a photo (best first).
pub fn lens_candidates(meta: &PhotoMeta, cam: Option<&Camera>) -> Vec<(f64, &'static Lens)> {
    let db = db();
    let want = norm_tokens(&meta.lens);
    let mut v: Vec<(f64, &Lens)> = db
        .lenses
        .iter()
        .filter(|l| cam.map(|c| mount_ok(l, &c.mount)).unwrap_or(true))
        .filter(|l| {
            meta.focal_length
                .map(|f| l.min_focal == 0.0 || (f as f64 >= l.min_focal - 0.5 && f as f64 <= l.max_focal + 0.5))
                .unwrap_or(true)
        })
        .map(|l| {
            let lt = norm_tokens(&format!("{} {}", l.maker, l.model));
            let mut score = if want.is_empty() { 0.0 } else { jaccard(&want, &lt) };
            if let Some(c) = cam {
                let calib_crop = l.crop;
                if calib_crop <= c.crop * 1.04 {
                    score += 0.15 * (1.0 - (c.crop - calib_crop).abs() / c.crop);
                }
            }
            let has = |f: &dyn Fn(&Calibration) -> bool| l.calibrations.iter().any(f);
            if has(&|c| !c.tca.is_empty()) {
                score += 0.05;
            }
            if has(&|c| !c.vignetting.is_empty()) {
                score += 0.05;
            }
            (score, l)
        })
        .collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0));
    v
}

pub fn find_lens_by_model(model: &str) -> Option<&'static Lens> {
    db().lenses.iter().find(|l| l.model == model)
}

/// Resolved correction parameters for one photo at its focal length / aperture.
#[derive(Clone, Debug, Default)]
pub struct LensCorrection {
    pub camera: String,
    pub lens: String,
    pub camera_crop: f64,
    pub calib_crop: f64,
    pub calib_aspect: f64,
    pub center: (f64, f64),
    pub real_focal: f64,
    pub distortion: Option<(String, [f64; 3])>,
    pub tca: Option<(String, [f64; 6])>,
    pub vignetting: Option<[f64; 3]>,
    pub vig_calib_crop: f64,
}

/// lensfun's spline interpolation between calibration points.
fn hermite(y1: Option<f64>, y2: f64, y3: f64, y4: Option<f64>, t: f64) -> f64 {
    let tg2 = match y1 {
        Some(y1) => (y3 - y1) * 0.5,
        None => y3 - y2,
    };
    let tg3 = match y4 {
        Some(y4) => (y4 - y2) * 0.5,
        None => y3 - y2,
    };
    let t2 = t * t;
    let t3 = t2 * t;
    (2.0 * t3 - 3.0 * t2 + 1.0) * y2 + (t3 - 2.0 * t2 + t) * tg2 + (-2.0 * t3 + 3.0 * t2) * y3 + (t3 - t2) * tg3
}

/// Interpolates a focal-indexed list of term vectors.
fn interp_focal<const N: usize>(pts: &[(f64, [f64; N])], f: f64) -> [f64; N] {
    let mut p: Vec<&(f64, [f64; N])> = pts.iter().collect();
    p.sort_by(|a, b| a.0.total_cmp(&b.0));
    if p.len() == 1 || f <= p[0].0 {
        return p[0].1;
    }
    if f >= p[p.len() - 1].0 {
        return p[p.len() - 1].1;
    }
    let i = p.iter().position(|q| q.0 > f).unwrap();
    let (f2, y2) = (p[i - 1].0, p[i - 1].1);
    let (f3, y3) = (p[i].0, p[i].1);
    if (f - f2).abs() < 1e-9 {
        return y2;
    }
    let t = (f - f2) / (f3 - f2);
    let y1 = if i >= 2 { Some(p[i - 2].1) } else { None };
    let y4 = p.get(i + 1).map(|q| q.1);
    let mut out = [0.0; N];
    for k in 0..N {
        out[k] = hermite(y1.map(|v| v[k]), y2[k], y3[k], y4.map(|v| v[k]), t);
    }
    out
}

impl LensCorrection {
    pub fn resolve(cam: &Camera, lens: &Lens, focal: f64, aperture: f64, distance: f64) -> Option<Self> {
        // Pick the calibration set whose crop best fits the camera (lensfun's rule).
        let pick = |want: &dyn Fn(&Calibration) -> bool| {
            lens.calibrations
                .iter()
                .filter(|c| want(c) && cam.crop / c.crop >= 0.96)
                .min_by(|a, b| (cam.crop / a.crop).total_cmp(&(cam.crop / b.crop)))
        };
        let mut lc = LensCorrection {
            camera: format!("{} {}", cam.maker, cam.model),
            lens: lens.model.clone(),
            camera_crop: cam.crop,
            calib_crop: lens.crop,
            calib_aspect: lens.aspect,
            center: lens.center,
            real_focal: focal,
            vig_calib_crop: lens.crop,
            ..Default::default()
        };
        if let Some(c) = pick(&|c| !c.distortion.is_empty()) {
            let model = c.distortion[0].model.clone();
            let pts: Vec<(f64, [f64; 4])> = c
                .distortion
                .iter()
                .filter(|d| d.model == model)
                .map(|d| (d.focal, [d.terms[0], d.terms[1], d.terms[2], d.real_focal.unwrap_or(d.focal)]))
                .collect();
            let t = interp_focal(&pts, focal);
            lc.distortion = Some((model, [t[0], t[1], t[2]]));
            lc.real_focal = if t[3] > 0.0 { t[3] } else { focal };
            lc.calib_crop = c.crop;
            lc.calib_aspect = c.aspect;
        }
        if let Some(c) = pick(&|c| !c.tca.is_empty()) {
            let model = c.tca[0].model.clone();
            let pts: Vec<(f64, [f64; 6])> = c
                .tca
                .iter()
                .filter(|d| d.model == model)
                .map(|d| {
                    let mut t = d.terms;
                    if model == "poly3" {
                        for v in t.iter_mut().skip(2) {
                            *v *= d.focal;
                        }
                    }
                    (d.focal, t)
                })
                .collect();
            let mut t = interp_focal(&pts, focal);
            if model == "poly3" {
                for v in t.iter_mut().skip(2) {
                    *v /= focal.max(1e-6);
                }
            }
            lc.tca = Some((model, t));
            if lc.distortion.is_none() {
                lc.calib_crop = c.crop;
                lc.calib_aspect = c.aspect;
            }
        }
        if let Some(c) = pick(&|c| !c.vignetting.is_empty()) {
            // Inverse distance weighting in (focal, 4/aperture, 0.1/distance) space.
            let (mn, mx) = if lens.max_focal > lens.min_focal { (lens.min_focal, lens.max_focal) } else { (focal - 1.0, focal + 1.0) };
            let nf = |f: f64| (f - mn) / (mx - mn).max(1e-6);
            let target = (nf(focal), 4.0 / aperture.max(0.5), 0.1 / distance.max(0.01));
            let mut acc = [0.0; 3];
            let mut wsum = 0.0;
            let mut exact = None;
            let mut min_d = f64::MAX;
            for v in &c.vignetting {
                let p = (nf(v.focal), 4.0 / v.aperture.max(0.5), 0.1 / v.distance.max(0.01));
                let d = ((p.0 - target.0).powi(2) + (p.1 - target.1).powi(2) + (p.2 - target.2).powi(2)).sqrt();
                min_d = min_d.min(d);
                if d < 1e-4 {
                    exact = Some(v.k);
                    break;
                }
                let w = 1.0 / d.powf(3.5);
                for k in 0..3 {
                    acc[k] += w * v.k[k];
                }
                wsum += w;
            }
            if let Some(k) = exact {
                lc.vignetting = Some(k);
            } else if wsum > 0.0 && min_d <= 1.0 {
                lc.vignetting = Some([acc[0] / wsum, acc[1] / wsum, acc[2] / wsum]);
            }
            lc.vig_calib_crop = c.crop;
        }
        if lc.distortion.is_none() && lc.tca.is_none() && lc.vignetting.is_none() {
            return None;
        }
        Some(lc)
    }

    /// Resolves the correction for a photo, honoring a user lens override.
    pub fn for_photo(meta: &PhotoMeta, lens_override: &str) -> Option<Self> {
        let cam = find_camera(&meta.make, &meta.model)?;
        let lens = if lens_override.is_empty() {
            lens_candidates(meta, Some(cam)).first().filter(|(s, _)| *s >= 0.5).map(|(_, l)| *l)?
        } else {
            find_lens_by_model(lens_override)?
        };
        let focal = meta.focal_length.map(|f| f as f64).unwrap_or(lens.min_focal.max(1.0));
        let aperture = meta.fnumber.map(|f| f as f64).unwrap_or(8.0);
        let dist = meta.focus_distance.map(|d| d as f64).filter(|d| *d > 0.0).unwrap_or(1000.0);
        Self::resolve(cam, lens, focal, aperture, dist)
    }

    /// Lensfun internal units per sensor pixel.
    fn norm_scale(&self, w: u32, h: u32) -> f64 {
        DIAG_35 / self.camera_crop / (w as f64).hypot(h as f64) / self.real_focal
    }

    /// Distortion terms rescaled to internal units (shader models 1 poly3, 2 poly5, 3 ptlens).
    fn dist_terms(&self) -> Option<(f32, [f64; 3])> {
        let (model, t) = self.distortion.as_ref()?;
        let hugin_mm = DIAG_35 / self.calib_crop / self.calib_aspect.hypot(1.0) / 2.0;
        let s = self.real_focal / hugin_mm;
        Some(match model.as_str() {
            "poly3" => {
                let d = 1.0 - t[0];
                (1.0, [t[0] * s * s / d.powi(3), 0.0, 0.0])
            }
            "poly5" => (2.0, [t[0] * s * s, t[1] * s.powi(4), 0.0]),
            "ptlens" => {
                let d = 1.0 - t[0] - t[1] - t[2];
                (3.0, [t[0] * s.powi(3) / d.powi(4), t[1] * s * s / d.powi(3), t[2] * s / d.powi(2)])
            }
            _ => return None,
        })
    }

    fn distort(model: f32, t: &[f64; 3], amount: f64, ru: f64) -> f64 {
        let r2 = ru * ru;
        let s = match model as i32 {
            1 => 1.0 + t[0] * r2,
            2 => 1.0 + t[0] * r2 + t[1] * r2 * r2,
            3 => t[0] * r2 * ru + t[1] * r2 + t[2] * ru + 1.0,
            _ => 1.0,
        };
        1.0 + (s - 1.0) * amount
    }

    /// Fills the shader parameters for an image of `w`×`h` sensor pixels.
    pub fn fill(&self, p: &mut GpuParams, s: &Settings, w: u32, h: u32) {
        let norm = self.norm_scale(w, h);
        let m = (w.min(h) as f64) / 2.0;
        let cx = w as f64 / 2.0 + m * self.center.0;
        let cy = h as f64 / 2.0 + m * self.center.1;
        let amount = s.optics.distortion as f64 / 100.0;
        let mut zoom = 1.0;
        if let Some((model, t)) = self.dist_terms().filter(|_| amount > 0.0) {
            // Largest zoom-in keeping the whole frame inside the source (no empty borders).
            let inside = |z: f64| {
                (0..64).all(|i| {
                    let a = i as f64 / 64.0 * std::f64::consts::TAU;
                    let (sa, ca) = a.sin_cos();
                    // point on the frame border in that direction
                    let kx = if ca.abs() > 1e-9 { (w as f64 / 2.0) / ca.abs() } else { f64::MAX };
                    let ky = if sa.abs() > 1e-9 { (h as f64 / 2.0) / sa.abs() } else { f64::MAX };
                    let r = kx.min(ky);
                    let (x, y) = (ca * r, sa * r);
                    let ux = x * norm * z;
                    let uy = y * norm * z;
                    let ru = ux.hypot(uy);
                    let k = Self::distort(model, &t, amount, ru);
                    let sx = cx + ux * k / norm;
                    let sy = cy + uy * k / norm;
                    sx >= -0.5 && sy >= -0.5 && sx <= w as f64 + 0.5 && sy <= h as f64 + 0.5
                })
            };
            if !inside(1.0) {
                let (mut lo, mut hi) = (0.5, 1.0);
                for _ in 0..30 {
                    let mid = 0.5 * (lo + hi);
                    if inside(mid) { lo = mid } else { hi = mid }
                }
                zoom = lo;
            }
            p.lens_flags[0] = model;
            p.lens_dist = [t[0] as f32, t[1] as f32, t[2] as f32, zoom as f32];
        } else {
            p.lens_dist = [0.0, 0.0, 0.0, 1.0];
        }
        p.lens_norm = [norm as f32, cx as f32, cy as f32, amount as f32];
        if s.optics.remove_ca
            && let Some((model, t)) = &self.tca
        {
            let hugin_mm = DIAG_35 / self.calib_crop / self.calib_aspect.hypot(1.0) / 2.0;
            let sc = self.real_focal / hugin_mm;
            if model == "linear" {
                p.lens_flags[1] = 1.0;
                p.lens_tca0 = [t[0] as f32, t[1] as f32, 0.0, 0.0];
            } else {
                p.lens_flags[1] = 2.0;
                p.lens_tca0 = [t[0] as f32, t[1] as f32, (t[2] * sc) as f32, (t[3] * sc) as f32];
                p.lens_tca1 = [(t[4] * sc * sc) as f32, (t[5] * sc * sc) as f32, 0.0, 0.0];
            }
        }
        if let Some(k) = self.vignetting.filter(|_| s.optics.vignetting > 0.0) {
            p.lens_flags[2] = 1.0;
            p.lens_vig = [k[0] as f32, k[1] as f32, k[2] as f32, s.optics.vignetting / 100.0];
            // r = 1 at the corner of the calibration sensor
            let vn = 2.0 * self.vig_calib_crop / (self.camera_crop * (w as f64).hypot(h as f64));
            p.lens_vig_norm = [vn as f32, 0.0, 0.0, 0.0];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_has_d3200_and_lenses() {
        let cam = find_camera("Nikon", "D3200").expect("D3200 in lensfun");
        assert!((cam.crop - 1.554).abs() < 0.01, "{cam:?}");
        let meta = PhotoMeta {
            make: "Nikon".into(),
            model: "D3200".into(),
            lens: "Nikon AF-S Nikkor 50mm f/1.8G".into(),
            focal_length: Some(50.0),
            fnumber: Some(2.8),
            ..Default::default()
        };
        let c = lens_candidates(&meta, Some(cam));
        assert!(c[0].1.model.contains("50mm f/1.8G"), "{:?}", c[0].1.model);
        let lc = LensCorrection::for_photo(&meta, "").unwrap();
        assert!(lc.distortion.is_some() && lc.vignetting.is_some(), "{lc:?}");

        let meta = PhotoMeta {
            lens: "Nikon AF-S DX Nikkor 18-55mm f/3.5-5.6G VR".into(),
            focal_length: Some(24.0),
            fnumber: Some(5.6),
            ..meta
        };
        let c = lens_candidates(&meta, Some(cam));
        assert_eq!(c[0].1.model, "Nikon AF-S DX Zoom-Nikkor 18-55mm f/3.5-5.6G VR");
        let lc = LensCorrection::for_photo(&meta, "").unwrap();
        assert!(lc.distortion.is_some() && lc.vignetting.is_some(), "{lc:?}");
    }

    #[test]
    fn hermite_endpoints() {
        assert!((hermite(None, 1.0, 2.0, None, 0.0) - 1.0).abs() < 1e-12);
        assert!((hermite(None, 1.0, 2.0, None, 1.0) - 2.0).abs() < 1e-12);
    }
}
