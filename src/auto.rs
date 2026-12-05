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

/// Sets exposure, contrast, highlights, shadows, whites and blacks from the image
/// statistics (luminance after white balance, before any tone adjustment).
pub fn auto_tone(src: &Source, s: &mut Settings) {
    let xy = src.white_xy(s);
    let (k, m, clip) = wb_split(&src.camera, xy);
    let luma = color::prophoto_luma();
    let mut ys: Vec<f32> = src
        .proxy
        .px
        .iter()
        .map(|p| {
            let b = [
                (p[0] as f64 * k[0]).min(clip),
                (p[1] as f64 * k[1]).min(clip),
                (p[2] as f64 * k[2]).min(clip),
            ];
            let pp = color::mulv(&m, &b);
            (luma[0] as f64 * pp[0] + luma[1] as f64 * pp[1] + luma[2] as f64 * pp[2]).max(1e-6) as f32
        })
        .collect();
    if ys.is_empty() {
        return;
    }
    ys.sort_by(|a, b| a.total_cmp(b));
    let q = |f: f32| ys[((ys.len() - 1) as f32 * f) as usize];
    // Exposure: bring the log-average (key) toward the scene value the tone curve
    // renders as display middle grey (ACR3(0.095) ~ 0.18), mildly.
    let log_avg = (ys.iter().map(|y| (*y as f64).ln()).sum::<f64>() / ys.len() as f64).exp();
    let key_ev = (0.095 / log_avg).log2();
    let exposure = (key_ev * 0.75).clamp(-3.0, 3.5) as f32;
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
    b.shadows = ((-(p10 / 0.18).log2() - 2.5) * 12.0).clamp(0.0, 60.0).round();
    // Whites/blacks: stretch end points toward the clip points.
    b.whites = ((-(hi.log2()) - 0.2) * 20.0).clamp(-40.0, 40.0).round();
    b.blacks = (((lo / 0.18).log2() + 6.5) * -8.0).clamp(-40.0, 30.0).round();
}
