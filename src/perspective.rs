//! Guided perspective correction (Camera Raw's Upright "Guided", guides only).
//!
//! The user draws segments that should be vertical or horizontal. With two or more of
//! one kind, their vanishing point is known; the correction turns a virtual camera
//! (H = K·R·K⁻¹, K from the focal length) so that this point goes to infinity straight
//! down (verticals) or to the right (horizontals). With both kinds, a small shear makes
//! the horizontals exact when the two vanishing directions are not quite orthogonal
//! (lines not at right angles in the scene, or an approximate focal length). The result
//! is scaled to fill the frame: the largest rectangle of the photo's shape inside the
//! corrected picture becomes the new frame, so no empty corners show, as with Camera
//! Raw's Constrain Crop.

pub type M3 = [[f64; 3]; 3];

fn mul(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

fn apply(m: &M3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = dot(a, a).sqrt();
    (n > 1e-12).then(|| a.map(|x| x / n))
}

pub fn inverse(m: &M3) -> Option<M3> {
    let c0 = cross(m[1], m[2]);
    let det = dot(m[0], c0);
    if det.abs() < 1e-18 {
        return None;
    }
    let c1 = cross(m[2], m[0]);
    let c2 = cross(m[0], m[1]);
    Some([0, 1, 2].map(|i| [c0[i] / det, c1[i] / det, c2[i] / det]))
}

/// Maps a point through a homography.
pub fn map(m: &M3, p: [f64; 2]) -> [f64; 2] {
    let v = apply(m, [p[0], p[1], 1.0]);
    [v[0] / v[2], v[1] / v[2]]
}

/// A guide is vertical when it is closer to vertical than to horizontal.
pub fn is_vertical(g: [f64; 4]) -> bool {
    (g[3] - g[1]).abs() >= (g[2] - g[0]).abs()
}

/// Eigenvector of the smallest eigenvalue of a symmetric 3×3 matrix (Jacobi).
fn smallest_eigenvector(mut a: M3) -> [f64; 3] {
    let mut v: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..50 {
        let (mut p, mut q, mut big) = (0, 1, 0.0);
        for i in 0..3 {
            for j in i + 1..3 {
                if a[i][j].abs() > big {
                    (p, q, big) = (i, j, a[i][j].abs());
                }
            }
        }
        if big < 1e-15 {
            break;
        }
        let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
        let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
        let t = if theta == 0.0 { 1.0 } else { t };
        let c = 1.0 / (t * t + 1.0).sqrt();
        let s = t * c;
        let mut r: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        r[p][p] = c;
        r[q][q] = c;
        r[p][q] = s;
        r[q][p] = -s;
        let rt = [0, 1, 2].map(|i| [0, 1, 2].map(|j| r[j][i]));
        a = mul(&mul(&rt, &a), &r);
        v = mul(&v, &r);
    }
    let k = (0..3).min_by(|&i, &j| a[i][i].total_cmp(&a[j][j])).unwrap();
    [v[0][k], v[1][k], v[2][k]]
}

/// Vanishing point (homogeneous, in normalized camera coordinates) of segments that
/// should be parallel: the point closest to all their lines.
fn vanishing_point(lines: &[[f64; 3]]) -> Option<[f64; 3]> {
    if lines.len() < 2 {
        return None;
    }
    let mut m = [[0.0; 3]; 3];
    for l in lines {
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += l[i] * l[j];
            }
        }
    }
    normalize(smallest_eigenvector(m))
}

/// Focal length (px) from two orthogonal vanishing points, in px relative to the
/// principal point: f² = −v₁·v₂. None when they don't allow it.
fn focal_from_vps(a: [f64; 2], b: [f64; 2], diag: f64) -> Option<f64> {
    let f2 = -(a[0] * b[0] + a[1] * b[1]);
    let f = f2.max(0.0).sqrt();
    (f > 0.3 * diag && f < 5.0 * diag).then_some(f)
}

/// Homography mapping corrected-frame px to oriented px, for guides in oriented px on
/// an `ow`×`oh` picture taken at `focal` px (None: estimated, or a normal lens).
/// None when no kind of guide has two segments, or the correction is too extreme.
pub fn frame_to_oriented(guides: &[[f64; 4]], ow: f64, oh: f64, focal: Option<f64>) -> Option<M3> {
    let diag = (ow * ow + oh * oh).sqrt();
    let (cx, cy) = (ow * 0.5, oh * 0.5);
    let line = |g: &[f64; 4], f: f64| -> Option<[f64; 3]> {
        let a = [(g[0] - cx) / f, (g[1] - cy) / f, 1.0];
        let b = [(g[2] - cx) / f, (g[3] - cy) / f, 1.0];
        let l = cross(a, b);
        let n = (l[0] * l[0] + l[1] * l[1]).sqrt();
        (n > 1e-9).then(|| l.map(|x| x / n))
    };
    let vps = |f: f64| {
        let pick = |vert: bool| -> Vec<[f64; 3]> { guides.iter().filter(|g| is_vertical(**g) == vert).filter_map(|g| line(g, f)).collect() };
        (vanishing_point(&pick(true)), vanishing_point(&pick(false)))
    };
    let focal = match focal {
        Some(f) if f > 0.0 => f,
        _ => {
            // Without a focal length, two finite vanishing points give one; else a
            // normal lens (focal length = diagonal).
            match vps(1.0) {
                (Some(u), Some(h)) if u[2].abs() > 1e-9 && h[2].abs() > 1e-9 => {
                    let (a, b) = ([u[0] / u[2], u[1] / u[2]], [h[0] / h[2], h[1] / h[2]]);
                    if a[0].hypot(a[1]) < 10.0 * diag && b[0].hypot(b[1]) < 10.0 * diag { focal_from_vps(a, b, diag).unwrap_or(diag) } else { diag }
                }
                _ => diag,
            }
        }
    };
    let (u, h) = vps(focal);
    if u.is_none() && h.is_none() {
        return None;
    }
    // Directions: verticals point down the picture (+y), horizontals right (+x).
    let u = u.map(|u| if u[1] < 0.0 { u.map(|x| -x) } else { u });
    let h = h.map(|h| if h[0] < 0.0 { h.map(|x| -x) } else { h });
    let z = [0.0, 0.0, 1.0];
    let (ex, ey, ez) = match (u, h) {
        (Some(u), Some(h)) => {
            let ex = normalize([0, 1, 2].map(|i| h[i] - dot(h, u) * u[i]))?;
            (ex, u, cross(ex, u))
        }
        (Some(u), None) => {
            // Keep the view direction as close as possible to the original one.
            let ez = normalize([0, 1, 2].map(|i| z[i] - dot(z, u) * u[i]))?;
            (cross(u, ez), u, ez)
        }
        (None, Some(h)) => {
            let ez = normalize([0, 1, 2].map(|i| z[i] - dot(z, h) * h[i]))?;
            (h, cross(ez, h), ez)
        }
        (None, None) => unreachable!(),
    };
    let r: M3 = [ex, ey, ez];
    // Shear that makes the horizontals exact (Rh = (a, b, 0) → (a, 0, 0)).
    let mut shear: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    if let (Some(_), Some(h)) = (u, h) {
        let rh = apply(&r, h);
        if rh[0].abs() > 1e-9 {
            shear[1][0] = -rh[1] / rh[0];
        }
    }
    let k: M3 = [[focal, 0.0, cx], [0.0, focal, cy], [0.0, 0.0, 1.0]];
    let kinv = inverse(&k)?;
    let g = mul(&k, &mul(&shear, &mul(&r, &kinv)));
    // The corrected picture: the photo's corners, all in front of the turned camera.
    let mut quad = [[0.0; 2]; 4];
    for (i, p) in [[0.0, 0.0], [ow, 0.0], [ow, oh], [0.0, oh]].iter().enumerate() {
        let v = apply(&g, [p[0], p[1], 1.0]);
        if v[2] < 1e-6 {
            return None;
        }
        quad[i] = [v[0] / v[2], v[1] / v[2]];
    }
    let (rcx, rcy, s) = inscribed(&quad, ow * 0.5, oh * 0.5)?;
    if s < 1e-6 {
        return None;
    }
    // Rectangle (center rc, half size s·(ow/2, oh/2)) → frame [0, ow] × [0, oh].
    let t: M3 = [[1.0 / s, 0.0, cx - rcx / s], [0.0, 1.0 / s, cy - rcy / s], [0.0, 0.0, 1.0]];
    let fwd = mul(&t, &g);
    // Too extreme: the frame would be a sliver of the photo.
    let area = poly_area(&quad.map(|q| map(&t, q)));
    if area > 25.0 * ow * oh {
        return None;
    }
    let mut hm = inverse(&fwd)?;
    let n = hm[2][2];
    for row in &mut hm {
        for x in row.iter_mut() {
            *x /= n;
        }
    }
    Some(hm)
}

fn poly_area(q: &[[f64; 2]; 4]) -> f64 {
    let mut a = 0.0;
    for i in 0..4 {
        let (p, r) = (q[i], q[(i + 1) % 4]);
        a += p[0] * r[1] - r[0] * p[1];
    }
    a.abs() * 0.5
}

/// Largest axis-aligned rectangle with half size s·(hw, hh) inside a convex
/// quadrilateral: (center x, center y, s). A linear program in (x, y, s) with one
/// constraint per edge (its worst corner), solved at the vertices.
fn inscribed(q: &[[f64; 2]; 4], hw: f64, hh: f64) -> Option<(f64, f64, f64)> {
    let orient = {
        let mut a = 0.0;
        for i in 0..4 {
            let (p, r) = (q[i], q[(i + 1) % 4]);
            a += p[0] * r[1] - r[0] * p[1];
        }
        a.signum()
    };
    // n·(x, y) − s·(|nx|·hw + |ny|·hh) ≥ n·q_i, n the inward normal.
    let cons: Vec<[f64; 4]> = (0..4)
        .map(|i| {
            let (p, r) = (q[i], q[(i + 1) % 4]);
            let (dx, dy) = (r[0] - p[0], r[1] - p[1]);
            let n = [-dy * orient, dx * orient];
            [n[0], n[1], -(n[0].abs() * hw + n[1].abs() * hh), n[0] * p[0] + n[1] * p[1]]
        })
        .collect();
    let mut best: Option<(f64, f64, f64)> = None;
    for skip in 0..4 {
        let rows: Vec<&[f64; 4]> = cons.iter().enumerate().filter(|(i, _)| *i != skip).map(|(_, c)| c).collect();
        let m: M3 = [[rows[0][0], rows[0][1], rows[0][2]], [rows[1][0], rows[1][1], rows[1][2]], [rows[2][0], rows[2][1], rows[2][2]]];
        let Some(mi) = inverse(&m) else { continue };
        let x = apply(&mi, [rows[0][3], rows[1][3], rows[2][3]]);
        let tol = 1e-7 * (hw + hh);
        if x[2] >= 0.0 && cons.iter().all(|c| c[0] * x[0] + c[1] * x[1] + c[2] * x[2] >= c[3] - tol) && best.is_none_or(|b| x[2] > b.2) {
            best = Some((x[0], x[1], x[2]));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f64 = 6000.0;
    const H: f64 = 4000.0;

    /// A picture of a rectangle's verticals and horizontals taken by a camera turned by
    /// `pitch` and `yaw` (radians): the guides as they appear in the photo.
    fn shot(pitch: f64, yaw: f64, f: f64) -> (Vec<[f64; 4]>, M3) {
        let (sp, cp) = pitch.sin_cos();
        let (sy, cyw) = yaw.sin_cos();
        let rx: M3 = [[1.0, 0.0, 0.0], [0.0, cp, -sp], [0.0, sp, cp]];
        let ry: M3 = [[cyw, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cyw]];
        let k: M3 = [[f, 0.0, W / 2.0], [0.0, f, H / 2.0], [0.0, 0.0, 1.0]];
        let cam = mul(&k, &mul(&mul(&rx, &ry), &inverse(&k).unwrap()));
        let seg = |a: [f64; 2], b: [f64; 2]| {
            let (p, q) = (map(&cam, a), map(&cam, b));
            [p[0], p[1], q[0], q[1]]
        };
        let g = vec![
            seg([1500.0, 600.0], [1500.0, 3400.0]),
            seg([4600.0, 700.0], [4600.0, 3300.0]),
            seg([800.0, 1000.0], [5200.0, 1000.0]),
            seg([900.0, 3100.0], [5100.0, 3100.0]),
        ];
        (g, cam)
    }

    fn angle_off(h: &M3, g: [f64; 4], vertical: bool) -> f64 {
        let fwd = inverse(h).unwrap();
        let (a, b) = (map(&fwd, [g[0], g[1]]), map(&fwd, [g[2], g[3]]));
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        if vertical { dx.atan2(dy).abs().min((-dx).atan2(-dy).abs()) } else { dy.atan2(dx).abs().min((-dy).atan2(-dx).abs()) }
    }

    #[test]
    fn four_guides_become_straight() {
        let f = 4000.0;
        let (g, _) = shot(0.15, -0.1, f);
        for focal in [Some(f), Some(f * 1.3), None] {
            let h = frame_to_oriented(&g, W, H, focal).expect("correction");
            for (i, s) in g.iter().enumerate() {
                let e = angle_off(&h, *s, i < 2);
                assert!(e < 1e-6, "guide {i} off by {e} rad with focal {focal:?}");
            }
        }
    }

    #[test]
    fn verticals_only_and_horizontals_only() {
        let (g, _) = shot(0.2, 0.0, 4000.0);
        let h = frame_to_oriented(&g[..2], W, H, Some(4000.0)).unwrap();
        for s in &g[..2] {
            assert!(angle_off(&h, *s, true) < 1e-6);
        }
        let (g, _) = shot(0.0, 0.2, 4000.0);
        let h = frame_to_oriented(&g[2..], W, H, Some(4000.0)).unwrap();
        for s in &g[2..] {
            assert!(angle_off(&h, *s, false) < 1e-6);
        }
        // One guide of a kind does nothing.
        assert!(frame_to_oriented(&g[..1], W, H, Some(4000.0)).is_none());
    }

    #[test]
    fn frame_is_inside_the_photo() {
        let (g, _) = shot(0.25, 0.15, 3500.0);
        let h = frame_to_oriented(&g, W, H, Some(3500.0)).unwrap();
        for p in [[0.0, 0.0], [W, 0.0], [W, H], [0.0, H], [W / 2.0, 0.0], [0.0, H / 2.0]] {
            let q = map(&h, p);
            assert!(q[0] > -1e-6 && q[0] < W + 1e-6 && q[1] > -1e-6 && q[1] < H + 1e-6, "{p:?} -> {q:?}");
        }
    }

    #[test]
    fn straight_guides_change_nothing() {
        let g = vec![[1000.0, 500.0, 1000.0, 3500.0], [5000.0, 500.0, 5000.0, 3500.0], [500.0, 800.0, 5500.0, 800.0], [500.0, 3000.0, 5500.0, 3000.0]];
        let h = frame_to_oriented(&g, W, H, Some(4000.0)).unwrap();
        for p in [[0.0, 0.0], [W, H], [1234.0, 2345.0]] {
            let q = map(&h, p);
            assert!((q[0] - p[0]).abs() < 1e-6 && (q[1] - p[1]).abs() < 1e-6, "{p:?} -> {q:?}");
        }
    }

    #[test]
    fn inscribed_rectangle_of_a_square() {
        let q = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let (x, y, s) = inscribed(&q, 1.0, 0.5).unwrap();
        assert!((s - 5.0).abs() < 1e-9 && (x - 5.0).abs() < 1e-6, "{x} {y} {s}");
    }
}
