//! Crop and straighten math (no UI).
//!
//! Coordinates are pixels of the oriented image, x right and y down, the image being
//! `[0, w] × [0, h]`. A crop is a rectangle of half sizes `hw`, `hh` centered at `(cx, cy)`
//! and turned by `angle`: the local point `(x, y)` (crop frame, unrotated, origin at the
//! center) is the image point `(cx + c·x − s·y, cy + s·x + c·y)`, `(s, c) = sin/cos(angle)`.
//!
//! Every operation takes the state at the start of a drag and the current target (pointer
//! position, angle) and returns the new crop, so a drag that jumps far between two frames
//! lands exactly where a smooth one would. Results always keep the four corners inside the
//! image. All constraints are linear in the unknowns, so the solutions are closed form
//! (intervals and projections onto convex polygons): no iteration.

use crate::settings::Geometry;

/// Slack allowed on constraints so that a crop touching a border stays feasible.
const EPS: f64 = 1e-7;
/// Largest straighten angle, degrees.
pub const MAX_ANGLE: f64 = 45.0;

/// A 2D vector or point.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct V2 {
    pub x: f64,
    pub y: f64,
}

pub const fn v2(x: f64, y: f64) -> V2 {
    V2 { x, y }
}

impl V2 {
    pub fn dot(self, o: V2) -> f64 {
        self.x * o.x + self.y * o.y
    }
    pub fn len(self) -> f64 {
        self.dot(self).sqrt()
    }
}

impl std::ops::Add for V2 {
    type Output = V2;
    fn add(self, o: V2) -> V2 {
        v2(self.x + o.x, self.y + o.y)
    }
}
impl std::ops::Sub for V2 {
    type Output = V2;
    fn sub(self, o: V2) -> V2 {
        v2(self.x - o.x, self.y - o.y)
    }
}
impl std::ops::Mul<f64> for V2 {
    type Output = V2;
    fn mul(self, k: f64) -> V2 {
        v2(self.x * k, self.y * k)
    }
}

/// A crop rectangle in image pixels. `angle` is in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crop {
    pub cx: f64,
    pub cy: f64,
    pub hw: f64,
    pub hh: f64,
    pub angle: f64,
}

/// One of the 8 resize handles: `(dx, dy)` with each in −1, 0, 1 (not both 0).
/// `(1, 1)` is the bottom-right corner, `(0, -1)` the top edge.
pub type Handle = (i8, i8);

impl Crop {
    /// The whole image, unrotated.
    pub fn full(w: f64, h: f64) -> Crop {
        Crop { cx: w / 2.0, cy: h / 2.0, hw: w / 2.0, hh: h / 2.0, angle: 0.0 }
    }

    pub fn from_geometry(g: &Geometry, w: f64, h: f64) -> Crop {
        let angle = (g.angle as f64).clamp(-MAX_ANGLE, MAX_ANGLE).to_radians();
        Crop {
            cx: g.crop_cx as f64 * w,
            cy: g.crop_cy as f64 * h,
            hw: (g.crop_w as f64 * w / 2.0).max(0.0),
            hh: (g.crop_h as f64 * h / 2.0).max(0.0),
            angle,
        }
    }

    /// Stores the crop in `g` (normalized, f32). The f32 rounding can push a corner
    /// a hair outside a border it touches: that is corrected here, so the stored values
    /// satisfy the invariant themselves.
    pub fn write(&self, g: &mut Geometry, w: f64, h: f64) {
        let mut c = *self;
        g.angle = c.angle.to_degrees() as f32;
        // The stored angle is what everyone else will use.
        c.angle = (g.angle as f64).to_radians();
        let store = |c: &Crop, g: &mut Geometry| {
            g.crop_cx = (c.cx / w) as f32;
            g.crop_cy = (c.cy / h) as f32;
            g.crop_w = (2.0 * c.hw / w) as f32;
            g.crop_h = (2.0 * c.hh / h) as f32;
        };
        c = clamp_center(&fit_inside(&c, w, h), w, h);
        store(&c, g);
        for _ in 0..8 {
            let viol = Crop::from_geometry(g, w, h).violation(w, h);
            if viol <= 1e-4 {
                break;
            }
            // Shrink by a little more than the overshoot, keeping the aspect.
            let d = viol + 1e-4;
            let k = (1.0 - 2.0 * d / (c.hw + c.hh).max(1e-9)).max(0.0);
            c.hw *= k;
            c.hh *= k;
            c = clamp_center(&c, w, h);
            store(&c, g);
        }
    }

    pub fn rot(&self) -> (f64, f64) {
        self.angle.sin_cos()
    }

    pub fn center(&self) -> V2 {
        v2(self.cx, self.cy)
    }

    /// Local crop-frame point to image pixels.
    pub fn to_image(&self, q: V2) -> V2 {
        let (s, c) = self.rot();
        v2(self.cx + c * q.x - s * q.y, self.cy + s * q.x + c * q.y)
    }

    /// Image pixels to the local crop frame.
    pub fn to_local(&self, p: V2) -> V2 {
        let (s, c) = self.rot();
        let d = p - self.center();
        v2(c * d.x + s * d.y, -s * d.x + c * d.y)
    }

    /// Corners in image pixels: top-left, top-right, bottom-right, bottom-left (in the
    /// crop's own frame).
    pub fn corners(&self) -> [V2; 4] {
        [
            self.to_image(v2(-self.hw, -self.hh)),
            self.to_image(v2(self.hw, -self.hh)),
            self.to_image(v2(self.hw, self.hh)),
            self.to_image(v2(-self.hw, self.hh)),
        ]
    }

    /// Half extents of the crop's axis-aligned bounding box in the image.
    pub fn extents(&self) -> (f64, f64) {
        let (s, c) = self.rot();
        let (s, c) = (s.abs(), c.abs());
        (c * self.hw + s * self.hh, s * self.hw + c * self.hh)
    }

    /// How far (px) the farthest corner is outside the image; 0 or less when inside.
    pub fn violation(&self, w: f64, h: f64) -> f64 {
        let (ex, ey) = self.extents();
        let vx = (ex - self.cx).max(self.cx + ex - w);
        let vy = (ey - self.cy).max(self.cy + ey - h);
        vx.max(vy)
    }

    pub fn fits(&self, w: f64, h: f64, tol: f64) -> bool {
        self.violation(w, h) <= tol
    }

    /// Position of a handle in the local frame.
    pub fn handle_pos(&self, (dx, dy): Handle) -> V2 {
        v2(dx as f64 * self.hw, dy as f64 * self.hh)
    }

    /// Width / height.
    pub fn aspect(&self) -> f64 {
        self.hw / self.hh.max(1e-12)
    }
}

/// Largest factor by which the crop can be scaled about its center and still fit.
pub fn fit_scale(c: &Crop, w: f64, h: f64) -> f64 {
    let (ex, ey) = c.extents();
    let mx = c.cx.min(w - c.cx).max(0.0);
    let my = c.cy.min(h - c.cy).max(0.0);
    let sx = if ex > 0.0 { mx / ex } else { f64::INFINITY };
    let sy = if ey > 0.0 { my / ey } else { f64::INFINITY };
    sx.min(sy)
}

/// Moves the center to the nearest position where the crop fits (the feasible centers
/// form an axis-aligned box, so this is a per-axis clamp). If the crop is too large for
/// the image along an axis, it is centered on that axis.
pub fn clamp_center(c: &Crop, w: f64, h: f64) -> Crop {
    let (ex, ey) = c.extents();
    let cl = |v: f64, e: f64, l: f64| if 2.0 * e >= l { l / 2.0 } else { v.clamp(e, l - e) };
    Crop { cx: cl(c.cx, ex, w), cy: cl(c.cy, ey, h), ..*c }
}

/// Shrinks the crop (keeping its aspect) until it is no larger than the image allows at
/// its angle anywhere; doesn't move the center.
pub fn fit_inside(c: &Crop, w: f64, h: f64) -> Crop {
    let (ex, ey) = c.extents();
    let k = (w / (2.0 * ex)).min(h / (2.0 * ey)).min(1.0);
    if k.is_finite() && k < 1.0 { Crop { hw: c.hw * k, hh: c.hh * k, ..*c } } else { *c }
}

/// Makes any crop valid: angle in range, size no larger than possible, center clamped.
pub fn sanitize(c: &Crop, w: f64, h: f64) -> Crop {
    let mut c = *c;
    let lim = MAX_ANGLE.to_radians();
    c.angle = if c.angle.is_finite() { c.angle.clamp(-lim, lim) } else { 0.0 };
    if !(c.hw.is_finite() && c.hh.is_finite() && c.hw > 0.0 && c.hh > 0.0) {
        c = Crop { angle: c.angle, ..Crop::full(w, h) };
    }
    if !(c.cx.is_finite() && c.cy.is_finite()) {
        c.cx = w / 2.0;
        c.cy = h / 2.0;
    }
    clamp_center(&fit_inside(&c, w, h), w, h)
}

/// Translates the crop by `delta` (in its local frame) and clamps it, sliding along the
/// borders: the component of the move parallel to a border it hits is kept.
pub fn move_by(start: &Crop, delta: V2, w: f64, h: f64) -> Crop {
    let (s, c) = start.rot();
    let d = v2(c * delta.x - s * delta.y, s * delta.x + c * delta.y);
    clamp_center(&Crop { cx: start.cx + d.x, cy: start.cy + d.y, ..*start }, w, h)
}

/// Straighten: the crop turned to `angle_deg` (clamped to ±45°), scaled about its center
/// to the largest size that fits, never larger than `start` (the state when the rotation
/// drag began). Rotating back therefore grows the crop back to its original size.
pub fn rotate(start: &Crop, angle_deg: f64, w: f64, h: f64) -> Crop {
    let angle = angle_deg.clamp(-MAX_ANGLE, MAX_ANGLE).to_radians();
    let r = Crop { angle, ..*start };
    let k = fit_scale(&r, w, h).min(1.0);
    Crop { hw: r.hw * k, hh: r.hh * k, ..r }
}

/// Sets an aspect ratio (w/h, > 0): keeps the area and center, then shrinks to the
/// largest size that fits in the image and moves the center as little as needed.
pub fn set_aspect(c: &Crop, aspect: f64, w: f64, h: f64) -> Crop {
    if !(aspect > 0.0 && aspect.is_finite()) {
        return *c;
    }
    let area = c.hw * c.hh;
    let r = Crop { hw: (area * aspect).sqrt(), hh: (area / aspect).sqrt(), ..*c };
    clamp_center(&fit_inside(&r, w, h), w, h)
}

/// Linear constraints `n·q ≤ b` in the local frame of `start` that keep a point inside
/// the image.
fn image_halfplanes(start: &Crop, w: f64, h: f64) -> [(V2, f64); 4] {
    let (s, c) = start.rot();
    let ax = v2(c, -s); // image x = cx + ax·q
    let ay = v2(s, c); // image y = cy + ay·q
    [
        (ax * -1.0, start.cx + EPS),
        (ax, w - start.cx + EPS),
        (ay * -1.0, start.cy + EPS),
        (ay, h - start.cy + EPS),
    ]
}

/// The interval of `t` for which the local point `p0 + t·d` is inside the image.
fn interval(hp: &[(V2, f64); 4], p0: V2, d: V2) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for &(n, b) in hp {
        let nd = n.dot(d);
        let r = b - n.dot(p0);
        if nd.abs() < 1e-15 {
            if r < 0.0 {
                return (1.0, 0.0);
            }
        } else if nd > 0.0 {
            hi = hi.min(r / nd);
        } else {
            lo = lo.max(r / nd);
        }
    }
    (lo, hi)
}

fn intersect(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    (a.0.max(b.0), a.1.min(b.1))
}

/// Clamps to an interval; an empty interval (only possible through rounding) gives `fallback`.
fn clamp_iv(v: f64, iv: (f64, f64), fallback: f64) -> f64 {
    if iv.0 > iv.1 { fallback } else { v.clamp(iv.0, iv.1) }
}

/// Clips a convex polygon by `n·q ≤ b` (Sutherland–Hodgman).
fn clip(poly: &[V2], n: V2, b: f64) -> Vec<V2> {
    let mut out = Vec::with_capacity(poly.len() + 1);
    for i in 0..poly.len() {
        let p = poly[i];
        let q = poly[(i + 1) % poly.len()];
        let (fp, fq) = (n.dot(p) - b, n.dot(q) - b);
        if fp <= 0.0 {
            out.push(p);
        }
        if (fp < 0.0 && fq > 0.0) || (fp > 0.0 && fq < 0.0) {
            out.push(p + (q - p) * (fp / (fp - fq)));
        }
    }
    out
}

/// Nearest point of a convex polygon (given by its vertices and the half-planes that
/// define it) to `p`.
fn project(poly: &[V2], hp: &[(V2, f64)], p: V2) -> Option<V2> {
    if poly.is_empty() {
        return None;
    }
    if hp.iter().all(|&(n, b)| n.dot(p) <= b) {
        return Some(p);
    }
    let mut best = poly[0];
    let mut bd = f64::INFINITY;
    for i in 0..poly.len() {
        let a = poly[i];
        let e = poly[(i + 1) % poly.len()] - a;
        let l2 = e.dot(e);
        let t = if l2 > 0.0 { ((p - a).dot(e) / l2).clamp(0.0, 1.0) } else { 0.0 };
        let q = a + e * t;
        let d = (p - q).dot(p - q);
        if d < bd {
            bd = d;
            best = q;
        }
    }
    Some(best)
}

/// Resizes `start` by dragging `handle` to `target` (local frame of `start`; the caller
/// adds the grab offset). The opposite corner or edge stays fixed. Without an aspect
/// lock the result is the feasible rectangle whose handle is nearest to the target, so a
/// corner pushed past a border stops there and keeps following the pointer along it.
/// With `aspect > 0` (w/h) the size changes proportionally (corner: the pointer is
/// projected on the diagonal; edge: the crop grows symmetrically across) and stops where
/// it would leave the image. Sides never get shorter than `min_px` (or than they
/// started, if already shorter).
pub fn resize(start: &Crop, handle: Handle, target: V2, aspect: f64, min_px: f64, w: f64, h: f64) -> Crop {
    let (dx, dy) = (handle.0.signum() as f64, handle.1.signum() as f64);
    if dx == 0.0 && dy == 0.0 {
        return *start;
    }
    let hp = image_halfplanes(start, w, h);
    let a = v2(-dx * start.hw, -dy * start.hh); // fixed anchor (corner, or edge midpoint)
    let min_w = min_px.min(2.0 * start.hw);
    let min_h = min_px.min(2.0 * start.hh);
    let from_corners = |p: V2, q: V2| -> Crop {
        let mid = (p + q) * 0.5;
        let c = start.to_image(mid);
        Crop { cx: c.x, cy: c.y, hw: (q.x - p.x).abs() / 2.0, hh: (q.y - p.y).abs() / 2.0, angle: start.angle }
    };
    let locked = aspect > 0.0 && aspect.is_finite();
    let out = if dx != 0.0 && dy != 0.0 {
        if locked {
            // h(t) = a + t·(dx·A, dy), t = new height.
            let d = v2(dx * aspect, dy);
            let t_want = (target - a).dot(d) / d.dot(d);
            let t0 = 2.0 * start.hh;
            let t_min = (min_px.max(min_px / aspect)).min(t0);
            let mut iv = (t_min, f64::INFINITY);
            iv = intersect(iv, interval(&hp, a, d));
            iv = intersect(iv, interval(&hp, a, v2(dx * aspect, 0.0)));
            iv = intersect(iv, interval(&hp, a, v2(0.0, dy)));
            let t = clamp_iv(t_want, iv, t0);
            from_corners(a, a + d * t)
        } else {
            // x range of the handle: (x, a.y) inside, plus the minimum width.
            let ix = interval(&hp, v2(0.0, a.y), v2(1.0, 0.0));
            let iy = interval(&hp, v2(a.x, 0.0), v2(0.0, 1.0));
            let ix = if dx > 0.0 { intersect(ix, (a.x + min_w, f64::INFINITY)) } else { intersect(ix, (f64::NEG_INFINITY, a.x - min_w)) };
            let iy = if dy > 0.0 { intersect(iy, (a.y + min_h, f64::INFINITY)) } else { intersect(iy, (f64::NEG_INFINITY, a.y - min_h)) };
            if ix.0 > ix.1 || iy.0 > iy.1 {
                return *start;
            }
            let mut poly = vec![v2(ix.0, iy.0), v2(ix.1, iy.0), v2(ix.1, iy.1), v2(ix.0, iy.1)];
            for &(n, b) in &hp {
                poly = clip(&poly, n, b);
            }
            let mut all: Vec<(V2, f64)> = hp.to_vec();
            all.extend([(v2(-1.0, 0.0), -ix.0), (v2(1.0, 0.0), ix.1), (v2(0.0, -1.0), -iy.0), (v2(0.0, 1.0), iy.1)]);
            match project(&poly, &all, target) {
                Some(hpos) => from_corners(a, hpos),
                None => return *start,
            }
        }
    } else if dx != 0.0 {
        if locked {
            // Width u from the fixed edge; height u/A centered on the start's axis.
            let k = 0.5 / aspect;
            let u_want = dx * (target.x - a.x);
            let u0 = 2.0 * start.hw;
            let mut iv = (min_px.max(min_px * aspect).min(u0), f64::INFINITY);
            for sy in [-1.0, 1.0] {
                iv = intersect(iv, interval(&hp, v2(a.x, 0.0), v2(0.0, sy * k)));
                iv = intersect(iv, interval(&hp, v2(a.x, 0.0), v2(dx, sy * k)));
            }
            let u = clamp_iv(u_want, iv, u0);
            from_corners(v2(a.x, -u * k), v2(a.x + dx * u, u * k))
        } else {
            let mut iv = (min_w, f64::INFINITY);
            for sy in [-1.0, 1.0] {
                iv = intersect(iv, interval(&hp, v2(a.x, sy * start.hh), v2(dx, 0.0)));
            }
            let u = clamp_iv(dx * (target.x - a.x), iv, 2.0 * start.hw);
            from_corners(v2(a.x, -start.hh), v2(a.x + dx * u, start.hh))
        }
    } else if locked {
        let k = 0.5 * aspect;
        let u_want = dy * (target.y - a.y);
        let u0 = 2.0 * start.hh;
        let mut iv = (min_px.max(min_px / aspect).min(u0), f64::INFINITY);
        for sx in [-1.0, 1.0] {
            iv = intersect(iv, interval(&hp, v2(0.0, a.y), v2(sx * k, 0.0)));
            iv = intersect(iv, interval(&hp, v2(0.0, a.y), v2(sx * k, dy)));
        }
        let u = clamp_iv(u_want, iv, u0);
        from_corners(v2(-u * k, a.y), v2(u * k, a.y + dy * u))
    } else {
        let mut iv = (min_h, f64::INFINITY);
        for sx in [-1.0, 1.0] {
            iv = intersect(iv, interval(&hp, v2(sx * start.hw, a.y), v2(0.0, dy)));
        }
        let u = clamp_iv(dy * (target.y - a.y), iv, 2.0 * start.hh);
        from_corners(v2(-start.hw, a.y), v2(start.hw, a.y + dy * u))
    };
    // Rounding only: the solution above is feasible up to EPS.
    clamp_center(&out, w, h)
}

/// Straighten angle (degrees, −45..45) that makes the line `p0`–`p1` (image pixels)
/// level in the output, or plumb if it is closer to vertical. `None` for a zero-length
/// line.
pub fn angle_from_line(p0: V2, p1: V2) -> Option<f64> {
    let d = p1 - p0;
    if d.len() < 1e-9 {
        return None;
    }
    let a = d.y.atan2(d.x).to_degrees();
    // Reduce modulo 90° into [-45, 45).
    let r = (a + 45.0).rem_euclid(90.0) - 45.0;
    Some(r.clamp(-MAX_ANGLE, MAX_ANGLE))
}

/// Geometry helpers for callers that hold a `Geometry`.
///
/// Turns `g` to `angle_deg` with the straighten rule, `start` being the geometry when
/// the rotation began.
pub fn rotate_geometry(start: &Geometry, angle_deg: f64, g: &mut Geometry, w: f64, h: f64) {
    let s = Crop::from_geometry(start, w, h);
    rotate(&s, angle_deg, w, h).write(g, w, h);
}

/// Brings `g` in line with the invariants (corners inside, angle in range, aspect lock
/// honored). Returns true if it changed anything; a valid geometry is left untouched.
pub fn normalize(g: &mut Geometry, w: f64, h: f64) -> bool {
    if !(w > 0.0 && h > 0.0) {
        return false;
    }
    let c = Crop::from_geometry(g, w, h);
    let mut fixed = sanitize(&c, w, h);
    let ang_ok = (g.angle as f64).abs() <= MAX_ANGLE && g.angle.is_finite();
    let mut changed = !ang_ok || !c.fits(w, h, 1e-3) || !(c.hw > 0.0 && c.hh > 0.0);
    let a = g.aspect as f64;
    if a > 0.0 && a.is_finite() && ((fixed.aspect() / a).ln().abs() > 1e-4) {
        fixed = set_aspect(&fixed, a, w, h);
        changed = true;
    }
    if changed {
        fixed.write(g, w, h);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f64 = 6000.0;
    const H: f64 = 4000.0;
    const TOL: f64 = 1e-3;

    /// Small deterministic PRNG (xorshift) for the property tests.
    struct Rng(u64);
    impl Rng {
        fn f(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        fn range(&mut self, a: f64, b: f64) -> f64 {
            a + (b - a) * self.f()
        }
    }

    fn random_crop(r: &mut Rng) -> Crop {
        let angle = r.range(-45.0, 45.0);
        let c = Crop { cx: r.range(0.0, W), cy: r.range(0.0, H), hw: r.range(20.0, W / 2.0), hh: r.range(20.0, H / 2.0), angle: angle.to_radians() };
        sanitize(&c, W, H)
    }

    fn assert_inside(c: &Crop) {
        assert!(c.fits(W, H, TOL), "outside by {} px: {c:?}", c.violation(W, H));
        for p in c.corners() {
            assert!(p.x >= -TOL && p.x <= W + TOL && p.y >= -TOL && p.y <= H + TOL, "{p:?} {c:?}");
        }
    }

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn crop_geometry_roundtrip() {
        let g = Geometry::default();
        let c = Crop::from_geometry(&g, W, H);
        assert_eq!(c, Crop::full(W, H));
        let mut g2 = Geometry::default();
        c.write(&mut g2, W, H);
        assert_eq!(g, g2);
        let c = Crop { cx: 2000.0, cy: 1500.0, hw: 500.0, hh: 300.0, angle: 0.1 };
        let mut g = Geometry::default();
        c.write(&mut g, W, H);
        let d = Crop::from_geometry(&g, W, H);
        assert!(close(d.cx, 2000.0, 1e-3) && close(d.hw, 500.0, 1e-3) && close(d.angle, 0.1, 1e-6));
        // Corner formula: local (x, y) -> (cx + c x - s y, cy + s x + c y).
        let p = d.to_image(v2(10.0, 0.0));
        assert!(close(p.x, d.cx + 10.0 * d.angle.cos(), 1e-9) && close(p.y, d.cy + 10.0 * d.angle.sin(), 1e-9));
        let q = d.to_local(p);
        assert!(close(q.x, 10.0, 1e-9) && close(q.y, 0.0, 1e-9));
    }

    #[test]
    fn crop_written_geometry_is_inside() {
        let mut r = Rng(7);
        for _ in 0..2000 {
            let c = random_crop(&mut r);
            let mut g = Geometry::default();
            c.write(&mut g, W, H);
            assert_inside(&Crop::from_geometry(&g, W, H));
        }
        // A crop touching a border at an angle survives the f32 round trip.
        let c = rotate(&Crop::full(W, H), 7.123, W, H);
        let mut g = Geometry::default();
        c.write(&mut g, W, H);
        assert_inside(&Crop::from_geometry(&g, W, H));
    }

    #[test]
    fn crop_move_slides_along_border() {
        let start = Crop { cx: 1000.0, cy: 2000.0, hw: 500.0, hh: 500.0, angle: 0.0 };
        // Diagonal move into the left border: x stops, y keeps going.
        let m = move_by(&start, v2(-2000.0, 300.0), W, H);
        assert!(close(m.cx, 500.0, 1e-9) && close(m.cy, 2300.0, 1e-9));
        // Far past a corner: ends in the corner.
        let m = move_by(&start, v2(-1e5, -1e5), W, H);
        assert!(close(m.cx, 500.0, 1e-9) && close(m.cy, 500.0, 1e-9));
        // Rotated: the move is in the crop's frame, and the result still fits.
        let s = rotate(&Crop { hw: 400.0, hh: 300.0, ..start }, 20.0, W, H);
        let m = move_by(&s, v2(-5000.0, 100.0), W, H);
        assert_inside(&m);
        assert!(m.violation(W, H).abs() < 1e-6, "touches the border");
    }

    #[test]
    fn crop_move_is_path_independent() {
        let mut r = Rng(11);
        for _ in 0..300 {
            let s = random_crop(&mut r);
            let target = v2(r.range(-8000.0, 8000.0), r.range(-8000.0, 8000.0));
            let jump = move_by(&s, target, W, H);
            // A smooth drag is a sequence of states each computed from the drag start.
            let mut last = s;
            for i in 1..=50 {
                last = move_by(&s, target * (i as f64 / 50.0), W, H);
                assert_inside(&last);
            }
            assert_eq!(jump, last);
        }
    }

    #[test]
    fn crop_rotate_shrinks_and_grows_back() {
        let start = Crop::full(W, H);
        let r = rotate(&start, 10.0, W, H);
        assert_inside(&r);
        assert!(r.violation(W, H).abs() < 1e-6, "as large as fits");
        assert!(close(r.aspect(), start.aspect(), 1e-12));
        assert!(close(r.cx, start.cx, 1e-12) && close(r.cy, start.cy, 1e-12));
        assert!(r.hw < start.hw);
        // Back to 0: full size again, never beyond.
        let b = rotate(&start, 0.0, W, H);
        assert_eq!(b, start);
        let small = Crop { cx: 3000.0, cy: 2000.0, hw: 500.0, hh: 400.0, angle: 0.0 };
        let r = rotate(&small, 30.0, W, H);
        assert!(close(r.hw, 500.0, 1e-12), "fits already: no shrink");
        // Clamp to ±45.
        assert!(close(rotate(&small, 80.0, W, H).angle, 45f64.to_radians(), 1e-12));
    }

    #[test]
    fn crop_rotate_property() {
        let mut r = Rng(3);
        for _ in 0..2000 {
            let s = random_crop(&mut r);
            let a = r.range(-60.0, 60.0);
            let out = rotate(&s, a, W, H);
            assert_inside(&out);
            assert!(out.hw <= s.hw + 1e-9 && out.hh <= s.hh + 1e-9);
            assert!(close(out.aspect(), s.aspect(), 1e-9));
            let back = rotate(&s, s.angle.to_degrees(), W, H);
            assert!(close(back.hw, s.hw, 1e-6) && close(back.hh, s.hh, 1e-6));
        }
    }

    #[test]
    fn crop_resize_corner_follows_free_axis() {
        let start = Crop { cx: 3000.0, cy: 2000.0, hw: 1000.0, hh: 1000.0, angle: 0.0 };
        // Bottom-right corner dragged far right but within height: stops at x = W, y follows.
        let r = resize(&start, (1, 1), v2(1e5, 1500.0), 0.0, 10.0, W, H);
        let br = r.to_image(r.handle_pos((1, 1)));
        assert!(close(br.x, W, 1e-6) && close(br.y, 2000.0 + 1500.0, 1e-6), "{br:?}");
        // Top-left anchor stays.
        let tl = r.corners()[0];
        assert!(close(tl.x, 2000.0, 1e-6) && close(tl.y, 1000.0, 1e-6));
        // Shrinking below the minimum stops at the minimum.
        let r = resize(&start, (1, 1), v2(-1e5, -1e5), 0.0, 50.0, W, H);
        assert!(close(r.hw * 2.0, 50.0, 1e-6) && close(r.hh * 2.0, 50.0, 1e-6));
        // Edge handle: only that side moves.
        let r = resize(&start, (-1, 0), v2(-1e5, 777.0), 0.0, 10.0, W, H);
        let c = r.corners();
        assert!(close(c[0].x, 0.0, 1e-6) && close(c[1].x, 4000.0, 1e-6) && close(r.hh, 1000.0, 1e-9));
    }

    #[test]
    fn crop_resize_rotated_slides() {
        let start = rotate(&Crop { cx: 3000.0, cy: 2000.0, hw: 1000.0, hh: 700.0, angle: 0.0 }, 15.0, W, H);
        let mut r = Rng(5);
        for _ in 0..500 {
            let t = v2(r.range(-9000.0, 9000.0), r.range(-9000.0, 9000.0));
            let out = resize(&start, (1, -1), t, 0.0, 20.0, W, H);
            assert_inside(&out);
            // The handle is where the pointer is, if that is feasible.
            let hpos = start.to_local(out.to_image(out.handle_pos((1, -1))));
            let s2 = resize(&start, (1, -1), hpos, 0.0, 20.0, W, H);
            assert!(close(s2.cx, out.cx, 1e-6) && close(s2.hw, out.hw, 1e-6), "projection is idempotent");
        }
    }

    #[test]
    fn crop_resize_property() {
        let mut r = Rng(42);
        let handles: [Handle; 8] = [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)];
        for i in 0..4000 {
            let s = random_crop(&mut r);
            let aspect = if i % 2 == 0 { 0.0 } else { r.range(0.3, 3.0) };
            let s = if aspect > 0.0 { set_aspect(&s, aspect, W, H) } else { s };
            let hd = handles[i % 8];
            let t = v2(r.range(-9000.0, 9000.0), r.range(-9000.0, 9000.0));
            let out = resize(&s, hd, t, aspect, 16.0, W, H);
            assert_inside(&out);
            if aspect > 0.0 {
                assert!(close(out.aspect(), aspect, 1e-6 * aspect), "{} vs {aspect}", out.aspect());
            }
            // Path independence: intermediate states don't matter.
            let _mid = resize(&s, hd, t * 0.5, aspect, 16.0, W, H);
            assert_eq!(resize(&s, hd, t, aspect, 16.0, W, H), out);
            // A target at the handle's own position leaves the crop alone.
            let same = resize(&s, hd, s.handle_pos(hd), aspect, 16.0, W, H);
            assert!(close(same.cx, s.cx, 1e-6) && close(same.hw, s.hw, 1e-6) && close(same.hh, s.hh, 1e-6), "{same:?} {s:?}");
        }
    }

    #[test]
    fn crop_resize_aspect_stops_at_border() {
        let start = Crop { cx: 3000.0, cy: 2000.0, hw: 600.0, hh: 400.0, angle: 0.0 };
        let r = resize(&start, (1, 1), v2(1e5, 1e5), 1.5, 10.0, W, H);
        assert!(close(r.aspect(), 1.5, 1e-9));
        // Anchor (2400, 1600): height limited by H - 1600 = 2400, width 3600 -> right at 6000.
        let br = r.corners()[2];
        assert!(close(br.x, 6000.0, 1e-6) && close(br.y, 4000.0, 1e-6), "{br:?}");
        // Edge with aspect grows symmetrically across.
        let r = resize(&start, (0, 1), v2(0.0, 1e5), 1.5, 10.0, W, H);
        assert!(close(r.aspect(), 1.5, 1e-9) && close(r.cx, 3000.0, 1e-6));
        assert_inside(&r);
    }

    #[test]
    fn crop_set_aspect() {
        let full = Crop::full(W, H);
        let sq = set_aspect(&full, 1.0, W, H);
        assert!(close(sq.hw, 2000.0, 1e-9) && close(sq.hh, 2000.0, 1e-9) && close(sq.cx, 3000.0, 1e-9));
        let small = Crop { cx: 5800.0, cy: 2000.0, hw: 100.0, hh: 100.0, angle: 0.0 };
        let r = set_aspect(&small, 4.0, W, H);
        assert!(close(r.hw * r.hh, 100.0 * 100.0, 1e-6) && close(r.aspect(), 4.0, 1e-12));
        assert_inside(&r);
        assert!(close(r.cx, 6000.0 - 200.0, 1e-9), "moved just enough");
        let mut rr = Rng(9);
        for _ in 0..500 {
            let c = random_crop(&mut rr);
            let a = rr.range(0.2, 5.0);
            let o = set_aspect(&c, a, W, H);
            assert_inside(&o);
            assert!(close(o.aspect(), a, 1e-9));
        }
    }

    #[test]
    fn crop_normalize() {
        let mut g = Geometry::default();
        assert!(!normalize(&mut g, W, H));
        g.aspect = 1.0;
        assert!(normalize(&mut g, W, H));
        assert!(close(g.crop_w as f64 * W, g.crop_h as f64 * H, 1e-2));
        assert!(!normalize(&mut g, W, H), "stable");
        let mut g = Geometry { angle: 30.0, ..Default::default() };
        assert!(normalize(&mut g, W, H));
        assert_inside(&Crop::from_geometry(&g, W, H));
    }

    #[test]
    fn crop_angle_from_line() {
        let a = |x0, y0, x1, y1| angle_from_line(v2(x0, y0), v2(x1, y1)).unwrap();
        assert!(close(a(0.0, 0.0, 100.0, 0.0), 0.0, 1e-9));
        // Descending to the right (y down) by 10°: the crop must turn +10° to level it.
        let t = 10f64.to_radians();
        assert!(close(a(0.0, 0.0, 100.0 * t.cos(), 100.0 * t.sin()), 10.0, 1e-9));
        // Same line drawn the other way.
        assert!(close(a(100.0 * t.cos(), 100.0 * t.sin(), 0.0, 0.0), 10.0, 1e-9));
        // Nearly vertical, leaning: plumb.
        assert!(close(a(0.0, 0.0, 100.0 * 80f64.to_radians().cos(), 100.0 * 80f64.to_radians().sin()), -10.0, 1e-9));
        assert!(close(a(0.0, 0.0, -10.0, 100.0), 100f64.atan2(-10.0).to_degrees() - 90.0, 1e-9));
        assert!(angle_from_line(v2(1.0, 1.0), v2(1.0, 1.0)).is_none());
        // Check the meaning: after rotating by the result, the line is level in the crop frame.
        let (p0, p1) = (v2(100.0, 300.0), v2(900.0, 120.0));
        let ang = a(p0.x, p0.y, p1.x, p1.y);
        let c = Crop { angle: ang.to_radians(), ..Crop::full(W, H) };
        let (q0, q1) = (c.to_local(p0), c.to_local(p1));
        assert!(close(q0.y, q1.y, 1e-9));
    }
}
