//! Global tone curve: scene-linear (after exposure and local tone) -> display-linear.
//!
//! The base is the Adobe DNG SDK default curve (ACR3), the curve Camera Raw applies to
//! linear ProPhoto data with the hue-preserving RGBTone method. Around it:
//!  * a soft shoulder above 0.6 so values past raw clip (exposure pushes, recovered
//!    highlights) roll off instead of hard-clipping; Whites moves its white point;
//!  * Blacks shifts deep shadows in EV with a weight that vanishes at middle grey;
//!  * Contrast is a slope-continuous power S-curve around display grey in a gamma-2.2
//!    domain, fixing 0, grey and 1.
//! Middle grey (0.18) maps to ACR3(0.18) under any single slider.

use std::sync::OnceLock;

pub const LUT_SIZE: usize = 1024;
pub const GREY: f64 = 0.18;
/// Domain of the LUT in log2(scene value).
pub const X0: f64 = -16.47;
pub const X1: f64 = 5.53;

#[derive(Clone, Copy, Debug)]
pub struct ToneParams {
    pub contrast: f64, // -1..1
    pub whites: f64,   // -1..1
    pub blacks: f64,   // -1..1
}

fn acr3_table() -> &'static [f64] {
    static T: OnceLock<Vec<f64>> = OnceLock::new();
    T.get_or_init(|| {
        let t: Vec<f64> = include_str!("../data/acr3_tone_curve.txt")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| l.trim().parse().expect("acr3 table"))
            .collect();
        assert_eq!(t.len(), 1025);
        t
    })
}

/// ACR3 default curve, linear in -> linear out, clamped to [0, 1].
pub fn acr3(x: f64) -> f64 {
    let t = acr3_table();
    let p = x.clamp(0.0, 1.0) * 1024.0;
    let i = (p as usize).min(1023);
    t[i] + (t[i + 1] - t[i]) * (p - i as f64)
}

fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

const SHOULDER: f64 = 0.6;

/// Maps [0, inf) to [0, 1) with slope 1 up to the shoulder and an exponential roll-off
/// above it: raw clip (1.0) lands at 0.85 (ACR3 ~0.98) and pure white about 1 EV higher.
fn shoulder(x: f64) -> f64 {
    let a = SHOULDER;
    if x <= a { x } else { a + (1.0 - a) * (1.0 - (-(x - a) / (1.0 - a)).exp()) }
}

struct Curve {
    p: ToneParams,
    pivot: f64,
    gamma: f64,
}

impl Curve {
    fn new(p: &ToneParams) -> Self {
        let gamma = 1.0 + if p.contrast >= 0.0 { 0.75 * p.contrast } else { 0.45 * p.contrast };
        let mut c = Self { p: *p, pivot: 0.0, gamma };
        c.pivot = c.base(GREY).powf(1.0 / 2.2);
        c
    }

    /// Before contrast: blacks/whites, shoulder, ACR3.
    fn base(&self, x: f64) -> f64 {
        let e = (x / GREY).log2();
        // Blacks: up to ±1.5 EV at -6 EV and below, nothing above -2 EV.
        let wb = 1.0 - smoothstep(-6.0, -2.0, e);
        // Whites: up to ±1.2 EV from 2.5 EV above grey, nothing below grey.
        let ww = smoothstep(0.0, 2.5, e);
        let x = x * (2f64).powf(1.5 * self.p.blacks * wb + 1.2 * self.p.whites * ww);
        acr3(shoulder(x))
    }

    fn eval(&self, x: f64) -> f64 {
        let q = self.base(x).powf(1.0 / 2.2);
        let (pv, g) = (self.pivot, self.gamma);
        let q = if q <= pv {
            pv * (q / pv).powf(g)
        } else {
            1.0 - (1.0 - pv) * ((1.0 - q) / (1.0 - pv)).powf(g)
        };
        q.clamp(0.0, 1.0).powf(2.2)
    }
}

/// LUT over log2(v) in [X0, X1] giving display-linear output.
pub fn build_lut(p: &ToneParams) -> Vec<f32> {
    let c = Curve::new(p);
    (0..LUT_SIZE)
        .map(|i| {
            let x = X0 + (X1 - X0) * i as f64 / (LUT_SIZE - 1) as f64;
            c.eval(x.exp2()) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(lut: &[f32], v: f64) -> f64 {
        let x = (v.log2() - X0) / (X1 - X0) * (LUT_SIZE - 1) as f64;
        let i = x.floor() as usize;
        let f = x - i as f64;
        lut[i] as f64 * (1.0 - f) + lut[i + 1] as f64 * f
    }
    #[test]
    fn grey_is_preserved_and_monotone() {
        let g = acr3(0.18);
        assert!((g - 0.388).abs() < 0.002, "{g}");
        for c in [-1.0, 0.0, 1.0] {
            for w in [-1.0, 0.0, 1.0] {
                for b in [-1.0, 0.0, 1.0] {
                    let lut = build_lut(&ToneParams { contrast: c, whites: w, blacks: b });
                    if c == 0.0 || (w == 0.0 && b == 0.0) {
                        assert!((at(&lut, 0.18) - g).abs() < 0.01, "grey {c} {w} {b} -> {}", at(&lut, 0.18));
                    }
                    assert!(lut.windows(2).all(|p| p[1] >= p[0]), "monotone {c} {w} {b}");
                    assert!(lut[0] < 0.002 && *lut.last().unwrap() > 0.98, "ends {c} {w} {b}");
                }
            }
        }
        let lut = build_lut(&ToneParams { contrast: 0.0, whites: 0.0, blacks: 0.0 });
        // Matches ACR3 below the shoulder, stays smooth and below 1 above it.
        for x in [0.005, 0.02, 0.09, 0.36, 0.55] {
            assert!((at(&lut, x) - acr3(x)).abs() < 0.004, "{x}: {} vs {}", at(&lut, x), acr3(x));
        }
        assert!(at(&lut, 1.0) > 0.95 && at(&lut, 1.0) < 1.0, "{}", at(&lut, 1.0));
        assert!(at(&lut, 4.0) > at(&lut, 2.0));
    }
}
