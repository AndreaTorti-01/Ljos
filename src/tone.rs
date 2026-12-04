//! Global tone curve: scene-linear (after exposure and local tone) -> display-linear.
//!
//! In EV relative to middle grey, a logistic sigmoid normalized between a black and a
//! white point, evaluated in a gamma-2.2 perceptual domain. Contrast sets the slope,
//! Whites/Blacks move the end points; middle grey always maps to display grey.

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

struct Curve {
    k: f64,
    c: f64,
    sb: f64,
    sw: f64,
}

impl Curve {
    fn sig(k: f64, c: f64, e: f64) -> f64 {
        1.0 / (1.0 + (-k * (e - c)).exp())
    }
    fn new(p: &ToneParams) -> Self {
        let k = 0.95 * (1.0 + if p.contrast >= 0.0 { 0.7 * p.contrast } else { 0.5 * p.contrast });
        let ew = (1.0f64 / GREY).log2() + 0.35 - 1.3 * p.whites;
        let eb = -7.0 - 2.5 * p.blacks;
        // Solve the center so that grey (e = 0) maps to display grey (p = 0.18^(1/2.2)).
        let target = GREY.powf(1.0 / 2.2);
        let f = |c: f64| {
            let sb = Self::sig(k, c, eb);
            let sw = Self::sig(k, c, ew);
            (Self::sig(k, c, 0.0) - sb) / (sw - sb) - target
        };
        let (mut lo, mut hi) = (eb, ew);
        for _ in 0..80 {
            let mid = 0.5 * (lo + hi);
            // f decreases with c
            if f(mid) > 0.0 { lo = mid } else { hi = mid }
        }
        let c = 0.5 * (lo + hi);
        Self { k, c, sb: Self::sig(k, c, eb), sw: Self::sig(k, c, ew) }
    }
    fn eval(&self, e: f64) -> f64 {
        let p = ((Self::sig(self.k, self.c, e) - self.sb) / (self.sw - self.sb)).clamp(0.0, 1.0);
        p.powf(2.2)
    }
}

/// LUT over log2(v) in [X0, X1] giving display-linear output.
pub fn build_lut(p: &ToneParams) -> Vec<f32> {
    let c = Curve::new(p);
    let lg = GREY.log2();
    (0..LUT_SIZE)
        .map(|i| {
            let x = X0 + (X1 - X0) * i as f64 / (LUT_SIZE - 1) as f64;
            c.eval(x - lg) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(lut: &[f32], v: f64) -> f64 {
        let x = (v.log2() - X0) / (X1 - X0) * (LUT_SIZE - 1) as f64;
        lut[x.round() as usize] as f64
    }
    #[test]
    fn grey_is_preserved_and_monotone() {
        for c in [-1.0, 0.0, 1.0] {
            for w in [-1.0, 0.0, 1.0] {
                for b in [-1.0, 0.0, 1.0] {
                    let lut = build_lut(&ToneParams { contrast: c, whites: w, blacks: b });
                    let single = [c, w, b].iter().filter(|v: &&f64| **v != 0.0).count() <= 1;
                    if single {
                        assert!((at(&lut, 0.18) - 0.18).abs() < 0.01, "grey {c} {w} {b} -> {}", at(&lut, 0.18));
                    }
                    assert!(lut.windows(2).all(|p| p[1] >= p[0]));
                    assert!(lut[0] < 0.01 && *lut.last().unwrap() > 0.99);
                }
            }
        }
        let lut = build_lut(&ToneParams { contrast: 0.0, whites: 0.0, blacks: 0.0 });
        // Raw clip (scene 1.0) should be near white, deep shadows near black.
        assert!(at(&lut, 1.0) > 0.85, "{}", at(&lut, 1.0));
        assert!(at(&lut, 0.18 / 64.0) < 0.02, "{}", at(&lut, 0.18 / 64.0));
    }
}
