//! Automatic white balance and tone ("Auto" buttons), computed on the CPU proxy.

use crate::color;
use crate::render::{Source, wb_split};
use crate::settings::Settings;

/// Grey-world white balance on mid-tone, unclipped pixels.
pub fn auto_white(src: &Source) -> [f64; 2] {
    let pm = src.camera.pre_mul;
    let clip = pm[0].min(pm[1]).min(pm[2]) as f32 * 0.95;
    let mut acc = [0.0f64; 3];
    let mut n = 0usize;
    for p in &src.proxy.px {
        let mx = p[0].max(p[1]).max(p[2]);
        if mx < clip && mx > 0.01 {
            // Weight toward brighter pixels (more reliable chromaticity).
            let w = mx as f64;
            for c in 0..3 {
                acc[c] += p[c] as f64 * w;
            }
            n += 1;
        }
    }
    if n < 100 {
        return src.as_shot_xy;
    }
    src.xy_for_neutral(acc)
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
