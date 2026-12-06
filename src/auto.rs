//! Automatic white balance and tone ("Auto" buttons), computed on the CPU proxy.

use crate::color;
use crate::render::{Source, wb_split};
use crate::settings::Settings;

/// Automatic white balance: the average of near-neutral pixels ("grey pixels").
///
/// Starting from the camera's as-shot white, pixels whose balanced color is close to
/// grey (low (max − min)/max) are averaged, brighter ones weighted more, and the
/// estimate is refined with a tighter threshold. Saturated areas (foliage, sky, skin)
/// don't pull the result as they do in a plain grey world, which is the fallback when
/// too few near-neutral pixels exist. The tint stays near the camera's as-shot tint.
pub fn auto_white(src: &Source) -> [f64; 2] {
    let pm = src.camera.pre_mul;
    let clip = pm[0].min(pm[1]).min(pm[2]) as f32 * 0.95;
    let px: Vec<[f32; 3]> = src
        .proxy
        .px
        .iter()
        .filter(|p| {
            let mx = p[0].max(p[1]).max(p[2]);
            mx < clip && mx > 0.01
        })
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    if px.len() < 100 {
        return src.as_shot_xy;
    }
    let weighted_mean = |keep: &dyn Fn(&[f32; 3]) -> bool| -> ([f64; 3], usize) {
        let mut acc = [0.0f64; 3];
        let mut n = 0;
        for p in px.iter().filter(|p| keep(p)) {
            let w = p[0].max(p[1]).max(p[2]) as f64;
            for c in 0..3 {
                acc[c] += p[c] as f64 * w;
            }
            n += 1;
        }
        (acc, n)
    };
    let n0 = src.camera.xy_to_neutral(src.as_shot_xy);
    let mut neutral = [n0[0] * pm[0] as f64, n0[1] * pm[1] as f64, n0[2] * pm[2] as f64];
    let mut found = false;
    for thr in [0.3f32, 0.2, 0.14, 0.1] {
        let nn = neutral.map(|v| v as f32);
        let (acc, n) = weighted_mean(&|p: &[f32; 3]| {
            let b = [p[0] / nn[0], p[1] / nn[1], p[2] / nn[2]];
            let mx = b[0].max(b[1]).max(b[2]);
            let mn = b[0].min(b[1]).min(b[2]);
            (mx - mn) / mx < thr
        });
        // At least 0.5 % of the frame must look neutral to trust it.
        if n * 200 < px.len() {
            break;
        }
        neutral = acc;
        found = true;
    }
    if !found {
        neutral = weighted_mean(&|_| true).0;
    }
    // Light sources lie near the blackbody locus: a large tint usually means a colored
    // scene (foliage), not a colored light. Keep the tint within ±15 of the camera's.
    let (t, tint) = color::xy_to_temp_tint(src.xy_for_neutral(neutral));
    let (_, tint0) = color::xy_to_temp_tint(src.as_shot_xy);
    color::temp_tint_to_xy(t, tint.clamp(tint0 - 15.0, tint0 + 15.0))
}

/// Metered middle grey in linear ProPhoto (raw clip = 1): the camera's meter puts the
/// average here, and the tone curve renders it as display middle grey.
const GREY: f64 = 0.095;
/// Highest level a highlight that matters may reach, in EV above `GREY`: just under raw
/// clip (3.4 EV), inside the tone curve's shoulder, where Highlights still recovers it.
const SAFE_EV: f64 = 3.0;
/// Share of the unclipped frame (in grid cells) allowed above `SAFE_EV`: bright areas
/// smaller than 2 % of the frame don't move the exposure.
const HI_PERCENTILE: f64 = 0.98;
/// Most the highlights may lower the exposure under the mid-tone one, EV.
const MAX_PULL: f64 = 2.5;
/// Night: no change at or above `NIGHT_LUX[1]`, `NIGHT_DARKEN` EV darker at or below
/// `NIGHT_LUX[0]` (the range over which Night Sight changes its tone mapping, Liba et
/// al. 2019).
const NIGHT_LUX: [f64; 2] = [0.1, 200.0];
const NIGHT_DARKEN: f64 = 1.5;

/// One proxy pixel for auto tone.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    /// Luminance, raw clip = 1.
    pub y: f32,
    /// Largest channel, capped at raw clip (1): what the tone curve's shoulder sees.
    pub v: f32,
    /// A raw channel is at its clip: nothing can be recovered.
    pub clipped: bool,
}

/// What auto exposure decided, for logs and tests.
#[derive(Clone, Debug)]
pub struct Metering {
    /// Exposure from the mid-tones alone.
    pub mid_ev: f64,
    /// Highest exposure that keeps the highlight percentile at `SAFE_EV` over grey.
    pub hi_ev: f64,
    /// Final exposure.
    pub exposure: f64,
    /// Scene illuminance estimated from EXIF, lux.
    pub lux: Option<f64>,
    /// 0 in daylight and normal interiors, 1 at moonlight levels.
    pub night: f64,
}

fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Scene illuminance in lux for a linear value `avg` (raw clip = 1) metered to grey, from
/// the reflected-light meter equation L = K·N²/(t·S) with K = 12.5 (the luminance the
/// meter renders as `GREY`) and an 18 % average reflectance (E = π·L/0.18).
pub fn scene_lux(avg: f64, fnumber: f64, time: f64, iso: f64) -> Option<f64> {
    if !(fnumber > 0.0 && time > 0.0 && iso > 0.0) {
        return None;
    }
    let l = avg / GREY * 12.5 * fnumber * fnumber / (time * iso);
    Some(std::f64::consts::PI * l / 0.18)
}

/// Center weight for metering: a gaussian of the distance from the frame's center
/// (long side = 1), on a floor, as in center-weighted metering.
fn center_weight(dx: f64, dy: f64) -> f64 {
    0.25 + (-(dx * dx + dy * dy) / (2.0 * 0.22 * 0.22)).exp()
}

/// Value at fraction `f` of `v` (sorted by value) with weights: the weighted percentile.
fn weighted_percentile(v: &mut [(f32, f32)], f: f64) -> f64 {
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f64 = v.iter().map(|p| p.1 as f64).sum();
    let mut acc = 0.0;
    for p in v.iter() {
        acc += p.1 as f64;
        if acc >= f * total {
            return p.0 as f64;
        }
    }
    v.last().map_or(0.0, |p| p.0 as f64)
}

/// Chooses the exposure from the proxy samples (`w`×`h`). `exif` is (f-number,
/// exposure time in s, ISO). Robust statistics only, so a few pixels never decide:
///
/// 1. Mid-tones: the center-weighted median luminance is brought toward a key that
///    follows where it sits between the 1st and 99th percentiles (Reinhard's
///    automatic key, here within ±1 EV of `GREY`), darker at night.
/// 2. Highlights: the brightest channel is averaged over a coarse grid (about 48 cells
///    along the long side, pixels clipped in the raw left out), and the
///    `HI_PERCENTILE` of the cells, weighted by their unclipped pixels, may reach at
///    most `SAFE_EV` over grey. Small lights (the sun, lamps, reflections) are diluted
///    in their cells, and bright areas under 2 % of the frame don't count; nor do
///    cells mostly clipped in the raw (lowering the exposure recovers nothing).
/// 3. The exposure is the lower of the two, never more than `MAX_PULL` EV under the
///    mid-tone one.
pub fn meter(px: &[Sample], w: usize, h: usize, exif: Option<(f64, f64, f64)>) -> Metering {
    let long = w.max(h) as f64;
    let floor = (GREY / 256.0) as f32;
    let mut logs: Vec<(f32, f32)> = Vec::with_capacity(px.len());
    let mut all: Vec<(f32, f32)> = Vec::with_capacity(px.len());
    // Highlights on a coarse grid (about 48 cells along the long side): a cell's level
    // is the mean of its unclipped pixels, so small lights are diluted in their cell.
    let cell = ((long / 48.0).round() as usize).max(1);
    let (gw, gh) = (w.div_ceil(cell), h.div_ceil(cell));
    let mut sum = vec![0.0f64; gw * gh];
    let mut n = vec![0u32; gw * gh];
    let mut clipped = vec![0u32; gw * gh];
    for (i, p) in px.iter().enumerate() {
        let l = p.y.max(floor).ln();
        all.push((l, 1.0));
        let c = (i / w / cell) * gw + (i % w) / cell;
        if p.clipped {
            clipped[c] += 1;
            continue;
        }
        sum[c] += p.v as f64;
        n[c] += 1;
        let (x, y) = ((i % w) as f64 + 0.5, (i / w) as f64 + 0.5);
        let cw = center_weight((x - w as f64 / 2.0) / long, (y - h as f64 / 2.0) / long);
        logs.push((l, cw as f32));
    }
    // Cells mostly clipped in the raw don't count: lowering the exposure recovers nothing.
    let mut hi: Vec<(f32, f32)> = (0..gw * gh)
        .filter(|&c| n[c] > 0 && clipped[c] * 2 < n[c] + clipped[c])
        .map(|c| ((sum[c] / n[c] as f64) as f32, n[c] as f32))
        .collect();
    if logs.is_empty() || hi.is_empty() {
        return Metering { mid_ev: 0.0, hi_ev: 0.0, exposure: 0.0, lux: None, night: 0.0 };
    }
    // 1. Mid-tones.
    let med = weighted_percentile(&mut logs, 0.5).exp();
    let lmin = weighted_percentile(&mut all, 0.01);
    let lmax = weighted_percentile(&mut all, 0.99);
    let x = if lmax - lmin > 0.1 { ((2.0 * med.ln() - lmin - lmax) / (lmax - lmin)).clamp(-1.0, 1.0) } else { 0.0 };
    let lux = exif.and_then(|(n, t, s)| scene_lux(med, n, t, s));
    let night = lux.map_or(0.0, |e| {
        let u = (NIGHT_LUX[1].log10() - e.log10()) / (NIGHT_LUX[1].log10() - NIGHT_LUX[0].log10());
        smoothstep(0.0, 1.0, u)
    });
    // Mildly: 75 % of the way, so the camera's own exposure still counts. The camera
    // meters a night scene to grey too, so the night darkening applies in full.
    let mid_ev = (0.75 * (GREY * 2f64.powf(x) / med).log2() - NIGHT_DARKEN * night).clamp(-3.0, 3.5);
    // 2. Highlights.
    let level = weighted_percentile(&mut hi, HI_PERCENTILE).max(1e-6);
    let hi_ev = (GREY * 2f64.powf(SAFE_EV) / level).log2();
    // 3. Protect them, within reason.
    let exposure = mid_ev.min(hi_ev.max(mid_ev - MAX_PULL)).max(-4.0);
    Metering { mid_ev, hi_ev, exposure, lux, night }
}

/// The proxy as auto-tone samples, under the white balance of `s`.
fn samples(src: &Source, s: &Settings) -> Vec<Sample> {
    let xy = src.white_xy(s);
    let (k, m, clip) = wb_split(&src.camera, xy);
    let luma = color::prophoto_luma();
    let pm = src.camera.pre_mul;
    src.proxy
        .px
        .iter()
        .map(|p| {
            let b = [
                (p[0] as f64 * k[0]).min(clip),
                (p[1] as f64 * k[1]).min(clip),
                (p[2] as f64 * k[2]).min(clip),
            ];
            let pp = color::mulv(&m, &b);
            let y = luma[0] as f64 * pp[0] + luma[1] as f64 * pp[1] + luma[2] as f64 * pp[2];
            let v = pp[0].max(pp[1]).max(pp[2]).min(clip.max(1.0));
            let clipped = (0..3).any(|c| p[c] as f64 >= 0.97 * pm[c]);
            Sample { y: y.max(1e-6) as f32, v: v.max(0.0) as f32, clipped }
        })
        .collect()
}

/// Sets exposure, contrast, highlights, shadows, whites and blacks from the image
/// statistics (after white balance, before any tone adjustment). See `meter` for the
/// exposure.
pub fn auto_tone(src: &Source, s: &mut Settings) {
    let px = samples(src, s);
    if px.is_empty() {
        return;
    }
    let me = &src.meta;
    let exif = match (me.fnumber, me.exposure_time, me.iso) {
        (Some(n), Some((a, b)), Some(iso)) if b > 0 => Some((n as f64, a as f64 / b as f64, iso as f64)),
        _ => None,
    };
    let mt = meter(&px, src.proxy.w as usize, src.proxy.h as usize, exif);
    log::debug!(
        "auto exposure: mid {:+.2} EV, highlights {:+.2} EV, final {:+.2} EV, {:?} lux, night {:.2}",
        mt.mid_ev,
        mt.hi_ev,
        mt.exposure,
        mt.lux.map(|l| l.round()),
        mt.night
    );
    let mut ys: Vec<f32> = px.iter().map(|p| p.y).collect();
    ys.sort_by(|a, b| a.total_cmp(b));
    let q = |f: f32| ys[((ys.len() - 1) as f32 * f) as usize];
    let exposure = mt.exposure as f32;
    let g = 2f32.powf(exposure);
    let hi = q(0.995) * g;
    let lo = q(0.01) * g;
    let p90 = q(0.90) * g;
    let p10 = q(0.10) * g;
    // Dynamic range in EV between p10 and p90.
    let dr = (p90 / p10.max(1e-6)).log2();
    let b = &mut s.basic;
    b.exposure = (exposure * 20.0).round() / 20.0;
    b.contrast = ((6.5 - dr) * 6.0).clamp(-30.0, 30.0).round();
    // Pull highlights when the top percentile is above the raw clip region.
    b.highlights = (-(hi.log2() + 0.3) * 35.0).clamp(-100.0, 0.0).round();
    // At night most of the frame stays dark, as night looks (Liba et al. 2019 keep "a
    // significant amount of the darkest regions near black").
    let night = mt.night as f32;
    b.shadows = (((-(p10 / 0.18).log2() - 2.5) * 12.0).clamp(0.0, 60.0) * (1.0 - 0.6 * night)).round();
    // Whites/blacks: stretch end points toward the clip points.
    b.whites = ((-(hi.log2()) - 0.2) * 20.0).clamp(-40.0, 40.0).round();
    b.blacks = (((lo / 0.18).log2() + 6.5) * -8.0).clamp(-40.0, 30.0).round();
    // At night the brightest things are lights: no stretching of the white point.
    if night > 0.0 {
        b.blacks = b.blacks.min(0.0);
        b.whites = b.whites.min((40.0 * (1.0 - night)).round());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 300;
    const H: usize = 200;

    /// A scene of `base` with rectangles (x0, y0, x1, y1 as fractions, luminance, clipped).
    fn scene(base: f32, rects: &[(f32, f32, f32, f32, f32, bool)]) -> Vec<Sample> {
        (0..W * H)
            .map(|i| {
                let (x, y) = ((i % W) as f32 / W as f32, (i / W) as f32 / H as f32);
                // A little texture so percentiles are not degenerate.
                let t = 1.0 + 0.3 * ((i * 7919 % 101) as f32 / 101.0 - 0.5);
                let mut s = Sample { y: base * t, v: base * t * 1.2, clipped: false };
                for &(x0, y0, x1, y1, l, c) in rects {
                    if x >= x0 && x < x1 && y >= y0 && y < y1 {
                        let l = if c { l } else { l * t };
                        s = Sample { y: l, v: (l * 1.1).min(1.0), clipped: c };
                    }
                }
                s
            })
            .collect()
    }

    fn ev_above_grey(level: f32, exposure: f64) -> f64 {
        (level as f64 * 1.1 * 2f64.powf(exposure) / GREY).log2()
    }

    #[test]
    fn plain_scene_is_metered_to_grey() {
        let m = meter(&scene(0.095, &[]), W, H, None);
        assert!(m.exposure.abs() < 0.15, "{m:?}");
        let m = meter(&scene(0.02, &[]), W, H, None);
        assert!(m.exposure > 1.0, "{m:?}");
    }

    #[test]
    fn large_lit_area_does_not_burn() {
        // A white shirt in light (20 % of the frame), the rest in deep shade.
        let px = scene(0.004, &[(0.35, 0.25, 0.65, 0.9, 0.3, false)]);
        let m = meter(&px, W, H, None);
        assert!(ev_above_grey(0.3, m.exposure) < SAFE_EV + 0.2, "{m:?}");
        assert!(m.exposure < m.mid_ev - 0.5, "{m:?}");
    }

    #[test]
    fn small_highlights_do_not_decide() {
        let plain = meter(&scene(0.03, &[]), W, H, None);
        // A bright lamp of 0.5 % of the frame, not clipped.
        let m = meter(&scene(0.03, &[(0.5, 0.2, 0.55, 0.25, 0.9, false)]), W, H, None);
        assert!((m.exposure - plain.exposure).abs() < 0.1, "{m:?} {plain:?}");
        // The sun: a tiny clipped disc.
        let m = meter(&scene(0.03, &[(0.5, 0.2, 0.52, 0.23, 1.0, true)]), W, H, None);
        assert!((m.exposure - plain.exposure).abs() < 0.1, "{m:?}");
    }

    #[test]
    fn many_small_lights_do_not_decide() {
        // A night street: 3 % of the frame in small bright lamps, scattered.
        let mut px = scene(0.01, &[]);
        for (k, p) in px.iter_mut().enumerate() {
            if k % 97 < 3 {
                *p = Sample { y: 0.8, v: 0.9, clipped: false };
            }
        }
        let m = meter(&px, W, H, None);
        assert!(m.exposure >= m.mid_ev - 1e-9, "the lights don't pull it down: {m:?}");
    }

    #[test]
    fn clipped_areas_are_ignored() {
        // A window already clipped in the raw: lowering the exposure recovers nothing.
        let m = meter(&scene(0.03, &[(0.6, 0.2, 0.85, 0.6, 1.0, true)]), W, H, None);
        assert!(m.exposure > m.mid_ev - 0.05, "{m:?}");
    }

    #[test]
    fn pull_is_bounded() {
        // A bright area over a very dark scene lowers the exposure by at most MAX_PULL.
        let m = meter(&scene(0.001, &[(0.0, 0.0, 1.0, 0.3, 0.9, false)]), W, H, None);
        assert!(m.exposure >= m.mid_ev - MAX_PULL - 1e-9, "{m:?}");
    }

    #[test]
    fn night_is_darker_than_day() {
        let px = scene(0.01, &[(0.45, 0.4, 0.47, 0.43, 1.0, true)]);
        // Same pixels: f/2, 1/30 s at ISO 6400 (a lit street, a few lux) vs ISO 100 in daylight.
        let night = meter(&px, W, H, Some((2.0, 1.0 / 30.0, 6400.0)));
        let day = meter(&px, W, H, Some((8.0, 1.0 / 250.0, 100.0)));
        assert!(night.lux.unwrap() < 10.0 && day.lux.unwrap() > 1000.0, "{night:?} {day:?}");
        assert!(day.night < 0.01);
        assert!(night.exposure < day.exposure - 0.5, "{night:?} {day:?}");
    }

    #[test]
    fn lux_from_exif() {
        // Sunny 16: f/16, 1/100 s, ISO 100 meters about 3200 cd/m² (about 56 000 lux).
        let e = scene_lux(GREY, 16.0, 0.01, 100.0).unwrap();
        assert!((e - 55850.0).abs() < 100.0, "{e}");
    }
}
