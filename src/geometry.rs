//! Crop / straighten math. The crop is a rectangle centered at (cx, cy) of the oriented
//! image, sized (crop_w·W, crop_h·H) px and rotated by `angle` (the frame turns; the
//! picture appears turned the other way). It must stay inside the image.
//! Interactive editing of the crop is in `crate::crop`; this is what rendering needs.

use crate::settings::Geometry;

/// Crop corners in oriented px: top-left, top-right, bottom-right, bottom-left.
pub fn corners(g: &Geometry, ow: f32, oh: f32) -> [[f32; 2]; 4] {
    let (s, c) = g.angle.to_radians().sin_cos();
    let (cx, cy) = (g.crop_cx * ow, g.crop_cy * oh);
    let (hw, hh) = (g.crop_w * ow * 0.5, g.crop_h * oh * 0.5);
    [[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]].map(|[x, y]| [cx + c * x - s * y, cy + s * x + c * y])
}

/// Largest factor the crop can be scaled by, about its center, and stay inside.
pub fn max_scale(g: &Geometry, ow: f32, oh: f32) -> f32 {
    let (s, c) = g.angle.to_radians().sin_cos();
    let (cx, cy) = (g.crop_cx * ow, g.crop_cy * oh);
    let (hw, hh) = (g.crop_w * ow * 0.5, g.crop_h * oh * 0.5);
    let mut t = f32::INFINITY;
    for [x, y] in [[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]] {
        let dx = c * x - s * y;
        let dy = s * x + c * y;
        for (d, p, lim) in [(dx, cx, ow), (dy, cy, oh)] {
            if d > 1e-6 {
                t = t.min((lim - p) / d);
            } else if d < -1e-6 {
                t = t.min(p / -d);
            }
        }
    }
    t.max(0.0)
}

/// Straighten: `base` is the crop before the angle drag started. The rectangle keeps
/// its center and aspect and is scaled to the largest size not exceeding `base` that
/// fits at the new angle, so rotating back grows it again.
pub fn straighten(base: &Geometry, angle: f32, ow: f32, oh: f32) -> Geometry {
    let mut g = base.clone();
    g.angle = angle;
    let t = max_scale(&g, ow, oh).min(1.0);
    g.crop_w *= t;
    g.crop_h *= t;
    g
}

/// The crop actually rendered: the stored one, shrunk about its center if it does not
/// fit (e.g. an angle set without the crop tool). Lightroom never shows outside pixels.
pub fn effective(g: &Geometry, ow: f32, oh: f32) -> Geometry {
    let mut e = g.clone();
    e.crop_cx = e.crop_cx.clamp(0.0, 1.0);
    e.crop_cy = e.crop_cy.clamp(0.0, 1.0);
    straighten(&e, g.angle, ow, oh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straighten_inscribes_and_recovers() {
        let (ow, oh) = (6000.0, 4000.0);
        let g0 = Geometry::default();
        assert!((max_scale(&g0, ow, oh) - 1.0).abs() < 1e-4);
        let g = straighten(&g0, 10.0, ow, oh);
        for p in corners(&g, ow, oh) {
            assert!(p[0] >= -0.5 && p[0] <= ow + 0.5 && p[1] >= -0.5 && p[1] <= oh + 0.5, "{p:?}");
        }
        // Touches the border (largest), keeps aspect.
        assert!((max_scale(&g, ow, oh) - 1.0).abs() < 1e-3);
        assert!((g.crop_w * ow / (g.crop_h * oh) - 1.5).abs() < 1e-3);
        assert!(g.crop_w < 0.9);
        let back = straighten(&g0, 0.0, ow, oh);
        assert_eq!(back.crop_w, 1.0);
    }
}
