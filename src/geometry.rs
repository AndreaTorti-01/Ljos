//! Crop / straighten math. The crop is a rectangle centered at (cx, cy) of the oriented
//! image, sized (crop_w·W, crop_h·H) px and rotated by `angle` (the frame turns; the
//! picture appears turned the other way). It must stay inside the image.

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

/// Pulls the center inside the image and shrinks the crop (keeping aspect) until it fits.
pub fn fit(g: &mut Geometry, ow: f32, oh: f32) {
    g.crop_cx = g.crop_cx.clamp(0.0, 1.0);
    g.crop_cy = g.crop_cy.clamp(0.0, 1.0);
    let t = max_scale(g, ow, oh);
    if t < 1.0 {
        g.crop_w *= t;
        g.crop_h *= t;
    }
    g.crop_w = g.crop_w.clamp(1e-3, 1.0);
    g.crop_h = g.crop_h.clamp(1e-3, 1.0);
}

/// Crop aspect (w/h in pixels).
pub fn aspect(g: &Geometry, ow: f32, oh: f32) -> f32 {
    (g.crop_w * ow) / (g.crop_h * oh)
}

/// Sets a pixel aspect (w/h), keeping the center and the area roughly, then fits.
/// Aspect 0 (free) changes nothing.
pub fn set_aspect(g: &mut Geometry, a: f32, ow: f32, oh: f32) {
    g.aspect = a;
    if a <= 0.0 {
        return;
    }
    let area = g.crop_w * ow * g.crop_h * oh;
    let w = (area * a).sqrt();
    let h = w / a;
    g.crop_w = w / ow;
    g.crop_h = h / oh;
    // Grow to the largest size that fits at this center.
    let t = max_scale(g, ow, oh);
    g.crop_w *= t;
    g.crop_h *= t;
    fit(g, ow, oh);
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

/// Maps oriented px to the crop frame's local coordinates (unrotated, origin at center).
pub fn to_local(g: &Geometry, ow: f32, oh: f32, p: [f32; 2]) -> [f32; 2] {
    let (s, c) = g.angle.to_radians().sin_cos();
    let (x, y) = (p[0] - g.crop_cx * ow, p[1] - g.crop_cy * oh);
    [c * x + s * y, -s * x + c * y]
}

pub fn from_local(g: &Geometry, ow: f32, oh: f32, l: [f32; 2]) -> [f32; 2] {
    let (s, c) = g.angle.to_radians().sin_cos();
    [g.crop_cx * ow + c * l[0] - s * l[1], g.crop_cy * oh + s * l[0] + c * l[1]]
}

/// Moves one side or corner of the crop to a point given in local frame coords
/// (`hx`, `hy` in {-1, 0, 1} select the handle), honoring the aspect lock, then fits by
/// limiting the move rather than shrinking everything.
pub fn drag_handle(base: &Geometry, hx: i32, hy: i32, local: [f32; 2], ow: f32, oh: f32, min_px: f32) -> Geometry {
    let g = drag_handle_core(base, hx, hy, local, ow, oh, min_px);
    if max_scale(&g, ow, oh) >= 1.0 {
        return g;
    }
    // Too big: binary search the largest fraction of the move that still fits.
    let (w0, h0) = (base.crop_w * ow, base.crop_h * oh);
    let at = |m: f32| {
        let p = [
            local[0] * m + (hx as f32 * w0 / 2.0) * (1.0 - m),
            local[1] * m + (hy as f32 * h0 / 2.0) * (1.0 - m),
        ];
        drag_handle_core(base, hx, hy, p, ow, oh, min_px)
    };
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let m = 0.5 * (lo + hi);
        if max_scale(&at(m), ow, oh) >= 1.0 { lo = m } else { hi = m }
    }
    at(lo)
}

fn drag_handle_core(base: &Geometry, hx: i32, hy: i32, local: [f32; 2], ow: f32, oh: f32, min_px: f32) -> Geometry {
    let w0 = base.crop_w * ow;
    let h0 = base.crop_h * oh;
    let (mut l, mut r, mut t, mut b) = (-w0 / 2.0, w0 / 2.0, -h0 / 2.0, h0 / 2.0);
    match hx {
        -1 => l = local[0].min(r - min_px),
        1 => r = local[0].max(l + min_px),
        _ => {}
    }
    match hy {
        -1 => t = local[1].min(b - min_px),
        1 => b = local[1].max(t + min_px),
        _ => {}
    }
    if base.aspect > 0.0 {
        let a = base.aspect;
        let (w, h) = (r - l, b - t);
        let (nw, nh) = if hy == 0 || (hx != 0 && w / w0 >= h / h0) { (w, w / a) } else { (h * a, h) };
        if hx == 0 {
            let cx = (l + r) / 2.0;
            l = cx - nw / 2.0;
            r = cx + nw / 2.0;
        } else if hx < 0 {
            l = r - nw;
        } else {
            r = l + nw;
        }
        if hy == 0 {
            let cy = (t + b) / 2.0;
            t = cy - nh / 2.0;
            b = cy + nh / 2.0;
        } else if hy < 0 {
            t = b - nh;
        } else {
            b = t + nh;
        }
    }
    let mut g = base.clone();
    let c = from_local(base, ow, oh, [(l + r) / 2.0, (t + b) / 2.0]);
    g.crop_cx = c[0] / ow;
    g.crop_cy = c[1] / oh;
    g.crop_w = (r - l) / ow;
    g.crop_h = (b - t) / oh;
    g
}

/// Moves the crop by a delta in oriented px, clamped so it stays inside.
pub fn translate(base: &Geometry, dx: f32, dy: f32, ow: f32, oh: f32) -> Geometry {
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    let at = |m: f32| {
        let mut g = base.clone();
        g.crop_cx += dx * m / ow;
        g.crop_cy += dy * m / oh;
        g
    };
    if max_scale(&at(1.0), ow, oh) >= 1.0 {
        return at(1.0);
    }
    for _ in 0..24 {
        let m = 0.5 * (lo + hi);
        if max_scale(&at(m), ow, oh) >= 1.0 { lo = m } else { hi = m }
    }
    at(lo)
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
        assert!((aspect(&g, ow, oh) - 1.5).abs() < 1e-3);
        assert!(g.crop_w < 0.9);
        let back = straighten(&g0, 0.0, ow, oh);
        assert_eq!(back.crop_w, 1.0);
    }

    #[test]
    fn handles_respect_aspect_and_bounds() {
        let (ow, oh) = (6000.0, 4000.0);
        let mut g = Geometry::default();
        set_aspect(&mut g, 1.0, ow, oh);
        assert!((aspect(&g, ow, oh) - 1.0).abs() < 1e-3);
        assert!((g.crop_h - 1.0).abs() < 1e-3);
        // Drag the right edge far outside: limited to the border, aspect kept.
        let d = drag_handle(&g, 1, 0, [9000.0, 0.0], ow, oh, 32.0);
        assert!(max_scale(&d, ow, oh) >= 0.999);
        assert!((aspect(&d, ow, oh) - 1.0).abs() < 1e-2);
        // Shrink from the bottom-left corner.
        let d = drag_handle(&g, -1, 1, [-1000.0, 1000.0], ow, oh, 32.0);
        assert!((aspect(&d, ow, oh) - 1.0).abs() < 1e-2 && (d.crop_h - 0.75).abs() < 1e-3);
        // Free drag of the top edge.
        let f = drag_handle(&Geometry::default(), 0, -1, [0.0, -1000.0], ow, oh, 32.0);
        assert!((f.crop_h - 0.75).abs() < 1e-3 && (f.crop_cy - 0.625).abs() < 1e-3);
        // Translate is clamped.
        let t = translate(&d, -99999.0, 0.0, ow, oh);
        assert!(corners(&t, ow, oh).iter().all(|p| p[0] >= -0.5));
    }
}
