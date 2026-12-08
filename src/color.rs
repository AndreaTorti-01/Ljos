//! Color science: white balance (DNG temperature/tint model), camera matrices,
//! chromatic adaptation and working/output color spaces.
//!
//! Working space: linear ProPhoto RGB (ROMM primaries, D50 white), as in Lightroom.

pub type Mat3 = [[f64; 3]; 3];
pub type Vec3 = [f64; 3];

pub fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

pub fn mulv(a: &Mat3, v: &Vec3) -> Vec3 {
    [
        a[0][0] * v[0] + a[0][1] * v[1] + a[0][2] * v[2],
        a[1][0] * v[0] + a[1][1] * v[1] + a[1][2] * v[2],
        a[2][0] * v[0] + a[2][1] * v[1] + a[2][2] * v[2],
    ]
}

pub fn diag(v: Vec3) -> Mat3 {
    [[v[0], 0.0, 0.0], [0.0, v[1], 0.0], [0.0, 0.0, v[2]]]
}

pub fn inverse(m: &Mat3) -> Mat3 {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let d = if det.abs() < 1e-12 { 1e-12 } else { det };
    [
        [
            (m[1][1] * m[2][2] - m[1][2] * m[2][1]) / d,
            (m[0][2] * m[2][1] - m[0][1] * m[2][2]) / d,
            (m[0][1] * m[1][2] - m[0][2] * m[1][1]) / d,
        ],
        [
            (m[1][2] * m[2][0] - m[1][0] * m[2][2]) / d,
            (m[0][0] * m[2][2] - m[0][2] * m[2][0]) / d,
            (m[0][2] * m[1][0] - m[0][0] * m[1][2]) / d,
        ],
        [
            (m[1][0] * m[2][1] - m[1][1] * m[2][0]) / d,
            (m[0][1] * m[2][0] - m[0][0] * m[2][1]) / d,
            (m[0][0] * m[1][1] - m[0][1] * m[1][0]) / d,
        ],
    ]
}

pub fn scale(m: &Mat3, s: f64) -> Mat3 {
    let mut r = *m;
    for row in r.iter_mut() {
        for v in row.iter_mut() {
            *v *= s;
        }
    }
    r
}

pub fn lerp_mat(a: &Mat3, b: &Mat3, t: f64) -> Mat3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = a[i][j] * (1.0 - t) + b[i][j] * t;
        }
    }
    r
}

pub const D50_XY: [f64; 2] = [0.34567, 0.35850];
pub const D65_XY: [f64; 2] = [0.31271, 0.32902];
/// CIE D65 as an illuminant (CIE 15:2004, 2° observer). `D65_XY` is the sRGB
/// specification's rounded white point.
pub const D65_CIE_XY: [f64; 2] = [0.31272, 0.32903];
/// CIE D75 (CIE 15:2004, 2° observer).
pub const D75_XY: [f64; 2] = [0.29902, 0.31485];
/// CIE D55 (CIE 15:2004, 2° observer).
pub const D55_XY: [f64; 2] = [0.33242, 0.34743];
/// CIE standard illuminant A (Planckian, 2856 K).
pub const A_XY: [f64; 2] = [0.44757, 0.40745];
/// CIE FL11, tri-band fluorescent, 4000 K (CIE 15:2004, 2° observer).
pub const FL11_XY: [f64; 2] = [0.38052, 0.37713];
/// CIE LED-B2, phosphor-converted blue LED, 2998 K (CIE 15:2018, 2° observer).
pub const LED_B2_XY: [f64; 2] = [0.4357, 0.4012];
/// CIE LED-B3, phosphor-converted blue LED, 4103 K (CIE 15:2018, 2° observer).
pub const LED_B3_XY: [f64; 2] = [0.3756, 0.3723];
/// CIE HP1, standard high-pressure sodium lamp, 1959 K (CIE 15:2018, 2° observer).
pub const HP1_XY: [f64; 2] = [0.5330, 0.4150];

pub fn xy_to_xyz(xy: [f64; 2]) -> Vec3 {
    let y = xy[1].max(1e-6);
    [xy[0] / y, 1.0, (1.0 - xy[0] - xy[1]) / y]
}

pub fn xyz_to_xy(v: Vec3) -> [f64; 2] {
    let s = v[0] + v[1] + v[2];
    if s.abs() < 1e-12 { D50_XY } else { [v[0] / s, v[1] / s] }
}

/// Bradford chromatic adaptation from white `src` to white `dst` (both xy).
pub fn bradford(src: [f64; 2], dst: [f64; 2]) -> Mat3 {
    const B: Mat3 = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    let s = mulv(&B, &xy_to_xyz(src));
    let d = mulv(&B, &xy_to_xyz(dst));
    let g = diag([d[0] / s[0], d[1] / s[1], d[2] / s[2]]);
    mul(&inverse(&B), &mul(&g, &B))
}

/// RGB -> XYZ matrix from primaries and white chromaticities.
pub fn rgb_to_xyz(r: [f64; 2], g: [f64; 2], b: [f64; 2], w: [f64; 2]) -> Mat3 {
    let pr = xy_to_xyz(r);
    let pg = xy_to_xyz(g);
    let pb = xy_to_xyz(b);
    let m = [[pr[0], pg[0], pb[0]], [pr[1], pg[1], pb[1]], [pr[2], pg[2], pb[2]]];
    let s = mulv(&inverse(&m), &xy_to_xyz(w));
    [
        [m[0][0] * s[0], m[0][1] * s[1], m[0][2] * s[2]],
        [m[1][0] * s[0], m[1][1] * s[1], m[1][2] * s[2]],
        [m[2][0] * s[0], m[2][1] * s[1], m[2][2] * s[2]],
    ]
}

/// Linear ProPhoto (ROMM, D50) -> XYZ(D50).
pub fn prophoto_to_xyz() -> Mat3 {
    rgb_to_xyz([0.734699, 0.265301], [0.159597, 0.840403], [0.036598, 0.000105], D50_XY)
}

// ---------------------------------------------------------------------------
// Temperature / tint, following the Adobe DNG SDK (dng_temperature.cpp):
// Robertson isotemperature lines, tint along the isotherm normal.

const TINT_SCALE: f64 = -3000.0;

#[rustfmt::skip]
const RUVT: [[f64; 4]; 31] = [
    [0.0, 0.18006, 0.26352, -0.24341], [10.0, 0.18066, 0.26589, -0.25479],
    [20.0, 0.18133, 0.26846, -0.26876], [30.0, 0.18208, 0.27119, -0.28539],
    [40.0, 0.18293, 0.27407, -0.30470], [50.0, 0.18388, 0.27709, -0.32675],
    [60.0, 0.18494, 0.28021, -0.35156], [70.0, 0.18611, 0.28342, -0.37915],
    [80.0, 0.18740, 0.28668, -0.40955], [90.0, 0.18880, 0.28997, -0.44278],
    [100.0, 0.19032, 0.29326, -0.47888], [125.0, 0.19462, 0.30141, -0.58204],
    [150.0, 0.19962, 0.30921, -0.70471], [175.0, 0.20525, 0.31647, -0.84901],
    [200.0, 0.21142, 0.32312, -1.0182], [225.0, 0.21807, 0.32909, -1.2168],
    [250.0, 0.22511, 0.33439, -1.4512], [275.0, 0.23247, 0.33904, -1.7298],
    [300.0, 0.24010, 0.34308, -2.0637], [325.0, 0.24702, 0.34655, -2.4681],
    [350.0, 0.25591, 0.34951, -2.9641], [375.0, 0.26400, 0.35200, -3.5814],
    [400.0, 0.27218, 0.35407, -4.3633], [425.0, 0.28039, 0.35577, -5.3762],
    [450.0, 0.28863, 0.35714, -6.7262], [475.0, 0.29685, 0.35823, -8.5955],
    [500.0, 0.30505, 0.35907, -11.324], [525.0, 0.31320, 0.35968, -15.628],
    [550.0, 0.32129, 0.36011, -23.325], [575.0, 0.32931, 0.36038, -40.770],
    [600.0, 0.33724, 0.36051, -116.45],
];

/// xy chromaticity -> (temperature K, tint).
pub fn xy_to_temp_tint(xy: [f64; 2]) -> (f64, f64) {
    let (x, y) = (xy[0], xy[1]);
    let d = 1.5 - x + 6.0 * y;
    let u = 2.0 * x / d;
    let v = 3.0 * y / d;
    let (mut last_dt, mut last_du, mut last_dv) = (0.0, 0.0, 0.0);
    for i in 1..=30 {
        let mut du = 1.0;
        let mut dv = RUVT[i][3];
        let len = (1.0 + dv * dv).sqrt();
        du /= len;
        dv /= len;
        let uu = u - RUVT[i][1];
        let vv = v - RUVT[i][2];
        let mut dt = -uu * dv + vv * du;
        if dt <= 0.0 || i == 30 {
            if dt > 0.0 {
                dt = 0.0;
            }
            dt = -dt;
            let f = if i == 1 { 0.0 } else { dt / (last_dt + dt) };
            let temp = 1.0e6 / (RUVT[i - 1][0] * f + RUVT[i][0] * (1.0 - f));
            let uu = u - (RUVT[i - 1][1] * f + RUVT[i][1] * (1.0 - f));
            let vv = v - (RUVT[i - 1][2] * f + RUVT[i][2] * (1.0 - f));
            let mut du = du * (1.0 - f) + last_du * f;
            let mut dv = dv * (1.0 - f) + last_dv * f;
            let len = (du * du + dv * dv).sqrt();
            du /= len;
            dv /= len;
            let tint = (uu * du + vv * dv) * TINT_SCALE;
            return (temp, tint);
        }
        last_dt = dt;
        last_du = du;
        last_dv = dv;
    }
    (5000.0, 0.0)
}

/// (temperature K, tint) -> xy chromaticity.
pub fn temp_tint_to_xy(temp: f64, tint: f64) -> [f64; 2] {
    let r = 1.0e6 / temp.clamp(1000.0, 1.0e6);
    let offset = tint / TINT_SCALE;
    for i in 0..30 {
        if r < RUVT[i + 1][0] || i == 29 {
            let f = (RUVT[i + 1][0] - r) / (RUVT[i + 1][0] - RUVT[i][0]);
            let mut u = RUVT[i][1] * f + RUVT[i + 1][1] * (1.0 - f);
            let mut v = RUVT[i][2] * f + RUVT[i + 1][2] * (1.0 - f);
            let n = |a: f64, b: f64| {
                let l = (a * a + b * b).sqrt();
                (a / l, b / l)
            };
            let (uu1, vv1) = n(1.0, RUVT[i][3]);
            let (uu2, vv2) = n(1.0, RUVT[i + 1][3]);
            let (uu3, vv3) = n(uu1 * f + uu2 * (1.0 - f), vv1 * f + vv2 * (1.0 - f));
            u += uu3 * offset;
            v += vv3 * offset;
            let den = u - 4.0 * v + 2.0;
            return [1.5 * u / den, v / den];
        }
    }
    D50_XY
}

// ---------------------------------------------------------------------------
// Camera color

/// Camera color characterization (one or two DNG-style XYZ->camera matrices).
#[derive(Clone, Debug)]
pub struct CameraColor {
    /// (illuminant temperature, XYZ->camera)
    pub matrices: Vec<(f64, Mat3)>,
    /// Multipliers already applied to the raw data before demosaic (green = 1).
    pub pre_mul: Vec3,
}

impl CameraColor {
    pub fn new(mats: &[(f32, [[f32; 3]; 3])], pre_mul: [f32; 3]) -> Self {
        let matrices = mats
            .iter()
            .map(|(t, m)| {
                let mut mm = [[0.0; 3]; 3];
                for i in 0..3 {
                    for j in 0..3 {
                        mm[i][j] = m[i][j] as f64;
                    }
                }
                (*t as f64, mm)
            })
            .collect();
        Self { matrices, pre_mul: [pre_mul[0] as f64, pre_mul[1] as f64, pre_mul[2] as f64] }
    }

    /// XYZ->camera matrix interpolated (in inverse temperature) for a white point.
    pub fn color_matrix(&self, xy: [f64; 2]) -> Mat3 {
        if self.matrices.len() == 1 {
            return self.matrices[0].1;
        }
        let (t, _) = xy_to_temp_tint(xy);
        let (t1, m1) = &self.matrices[0];
        let (t2, m2) = &self.matrices[self.matrices.len() - 1];
        if t <= *t1 {
            return *m1;
        }
        if t >= *t2 {
            return *m2;
        }
        let g = (1.0 / t - 1.0 / t2) / (1.0 / t1 - 1.0 / t2);
        lerp_mat(m2, m1, g)
    }

    /// Camera neutral (raw camera space, max component 1) for a white chromaticity.
    pub fn xy_to_neutral(&self, xy: [f64; 2]) -> Vec3 {
        let n = mulv(&self.color_matrix(xy), &xy_to_xyz(xy));
        let m = n[0].max(n[1]).max(n[2]).max(1e-9);
        // White points far outside the camera's gamut (very low temperature with a strong
        // tint) give non-positive components; keep gains finite and positive.
        [(n[0] / m).max(0.02), (n[1] / m).max(0.02), (n[2] / m).max(0.02)]
    }

    /// Inverse of `xy_to_neutral` (iterative, as in the DNG SDK).
    pub fn neutral_to_xy(&self, neutral: Vec3) -> [f64; 2] {
        let mut xy = D50_XY;
        for _ in 0..30 {
            let next = xyz_to_xy(mulv(&inverse(&self.color_matrix(xy)), &neutral));
            if (next[0] - xy[0]).abs() + (next[1] - xy[1]).abs() < 1e-7 {
                return next;
            }
            xy = next;
        }
        xy
    }

    /// As-shot white point, derived from the pre-multipliers.
    pub fn as_shot_xy(&self) -> [f64; 2] {
        let n = [1.0 / self.pre_mul[0], 1.0 / self.pre_mul[1], 1.0 / self.pre_mul[2]];
        self.neutral_to_xy(n)
    }

    /// Matrix taking pre-multiplied raw RGB (as stored after demosaic) to linear ProPhoto
    /// for a scene white at `xy`. A neutral that saturates the raw maps to ProPhoto (1,1,1).
    pub fn to_prophoto(&self, xy: [f64; 2]) -> Mat3 {
        let cm = self.color_matrix(xy);
        let cam_to_xyz = inverse(&cm);
        let ca = bradford(xy, D50_XY);
        let xyz_to_pp = inverse(&prophoto_to_xyz());
        let undo_pre = diag([1.0 / self.pre_mul[0], 1.0 / self.pre_mul[1], 1.0 / self.pre_mul[2]]);
        let m = mul(&xyz_to_pp, &mul(&ca, &mul(&cam_to_xyz, &undo_pre)));
        // Normalize: the white's raw neutral (max channel 1) -> Y = 1.
        let n = self.xy_to_neutral(xy);
        let pre_n = [n[0] * self.pre_mul[0], n[1] * self.pre_mul[1], n[2] * self.pre_mul[2]];
        let out = mulv(&m, &pre_n);
        let y = mulv(&prophoto_to_xyz(), &out)[1];
        scale(&m, 1.0 / y.max(1e-9))
    }
}

/// Luminance (Y) weights of linear ProPhoto.
pub fn prophoto_luma() -> [f32; 3] {
    let m = prophoto_to_xyz();
    [m[1][0] as f32, m[1][1] as f32, m[1][2] as f32]
}

// ---------------------------------------------------------------------------
// Output color spaces

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum OutputSpace {
    #[default]
    Srgb,
    DisplayP3,
    AdobeRgb,
    ProPhoto,
}

impl OutputSpace {
    pub const ALL: [OutputSpace; 4] = [Self::Srgb, Self::DisplayP3, Self::AdobeRgb, Self::ProPhoto];
    pub fn name(self) -> &'static str {
        match self {
            Self::Srgb => "sRGB",
            Self::DisplayP3 => "Display P3",
            Self::AdobeRgb => "Adobe RGB (1998)",
            Self::ProPhoto => "ProPhoto RGB",
        }
    }
    pub fn profile(self) -> moxcms::ColorProfile {
        match self {
            Self::Srgb => moxcms::ColorProfile::new_srgb(),
            Self::DisplayP3 => moxcms::ColorProfile::new_display_p3(),
            Self::AdobeRgb => moxcms::ColorProfile::new_adobe_rgb(),
            Self::ProPhoto => moxcms::ColorProfile::new_pro_photo_rgb(),
        }
    }
}

/// An RGB destination: linear ProPhoto -> destination linear RGB matrix, plus a
/// 1D encoding LUT (linear -> encoded). The LUT is sampled uniformly in the fourth
/// root of linear light (entry `i` is the encoding of `lut_linear(i)`): a pure gamma
/// is infinitely steep at black, and in that domain every output curve is smooth and
/// flat at black, so linear interpolation stays within a small fraction of a 16-bit
/// level everywhere.
#[derive(Clone, Debug)]
pub struct OutputTransform {
    pub matrix: Mat3,
    pub trc_lut: Vec<f32>,
    pub icc: Vec<u8>,
    pub name: String,
}

pub const TRC_LUT_SIZE: usize = 4096;

/// The linear value that the LUT's entry `i` (of `TRC_LUT_SIZE`) encodes.
pub fn lut_linear(i: usize) -> f32 {
    let u = i as f32 / (TRC_LUT_SIZE - 1) as f32;
    (u * u) * (u * u)
}

impl OutputTransform {
    pub fn from_profile(profile: &moxcms::ColorProfile, name: &str) -> anyhow::Result<Self> {
        let c = profile.colorant_matrix();
        let mut dst_to_xyz = [[0.0; 3]; 3];
        for (i, row) in dst_to_xyz.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = c.v[i][j];
            }
        }
        let matrix = mul(&inverse(&dst_to_xyz), &prophoto_to_xyz());
        let trc = profile.red_trc.as_ref().ok_or_else(|| anyhow::anyhow!("profile has no TRC (not matrix/shaper)"))?;
        // The encoding is the inverse of the profile's decoding curve, found by
        // bisection on the curve itself: moxcms's `inverse` treats a pure gamma (a
        // one-entry curve, as in Adobe RGB and ProPhoto) as a one-entry table.
        let eval = trc.make_linear_evaluator().map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let trc_lut = (0..TRC_LUT_SIZE)
            .map(|i| {
                let y = lut_linear(i);
                let (mut lo, mut hi) = (0f32, 1f32);
                for _ in 0..40 {
                    let mid = 0.5 * (lo + hi);
                    if eval.evaluate_value(mid) < y {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                (0.5 * (lo + hi)).clamp(0.0, 1.0)
            })
            .collect();
        let icc = profile.encode().unwrap_or_default();
        Ok(Self { matrix, trc_lut, icc, name: name.to_string() })
    }

    /// Encodes a linear value, as `encode` in pipeline.wgsl does.
    pub fn encode(&self, v: f32) -> f32 {
        let n = self.trc_lut.len();
        let x = v.clamp(0.0, 1.0).sqrt().sqrt() * (n - 1) as f32;
        let i0 = x.floor() as usize;
        let i1 = (i0 + 1).min(n - 1);
        self.trc_lut[i0] + (self.trc_lut[i1] - self.trc_lut[i0]) * (x - i0 as f32)
    }

    pub fn standard(space: OutputSpace) -> Self {
        Self::from_profile(&space.profile(), space.name()).expect("built-in profile")
    }

    pub fn from_icc_file(path: &std::path::Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path)?;
        let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        Self::from_icc_bytes(bytes, &name)
    }

    /// A matrix/TRC display profile (e.g. the one assigned to the monitor).
    pub fn from_icc_bytes(bytes: Vec<u8>, name: &str) -> anyhow::Result<Self> {
        let p = moxcms::ColorProfile::new_from_slice(&bytes).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let mut t = Self::from_profile(&p, name)?;
        t.icc = bytes;
        Ok(t)
    }
}

/// The description tag of an ICC profile (its human-readable name), if it has one.
pub fn icc_description(bytes: &[u8]) -> Option<String> {
    let p = moxcms::ColorProfile::new_from_slice(bytes).ok()?;
    let s = match p.description? {
        moxcms::ProfileText::PlainString(s) => s,
        moxcms::ProfileText::Localizable(v) => {
            let en = v.iter().find(|l| l.language.eq_ignore_ascii_case("en")).or(v.first())?;
            en.value.clone()
        }
        moxcms::ProfileText::Description(d) => if d.unicode_string.trim().is_empty() { d.ascii_string } else { d.unicode_string },
    };
    let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_encodings_invert_their_profiles() {
        // Encoding of mid grey (linear 0.18) in each space: the profiles' own curves.
        let srgb = 1.055 * 0.18f32.powf(1.0 / 2.4) - 0.055;
        let adobe = 0.18f32.powf(256.0 / 563.0);
        let prophoto = 0.18f32.powf(256.0 / 461.0);
        for (sp, want) in [(OutputSpace::Srgb, srgb), (OutputSpace::DisplayP3, srgb), (OutputSpace::AdobeRgb, adobe), (OutputSpace::ProPhoto, prophoto)] {
            let t = OutputTransform::standard(sp);
            let got = t.encode(0.18);
            assert!((got - want).abs() < 2e-3, "{sp:?}: {got} vs {want}");
            assert!(t.trc_lut.windows(2).all(|w| w[1] >= w[0]) && t.trc_lut[TRC_LUT_SIZE - 1] > 0.999, "{sp:?}");
            // Exact to a small fraction of a 16-bit level everywhere, black included.
            // The profiles store their gammas in 8.8 fixed point: 563/256 and 461/256.
            if let Some(g) = match sp {
                OutputSpace::AdobeRgb => Some(563.0 / 256.0),
                OutputSpace::ProPhoto => Some(461.0 / 256.0),
                _ => None,
            } {
                for k in 0..=1000 {
                    let x = (k as f32 / 1000.0).powi(8);
                    let err = (t.encode(x) - x.powf(1.0 / g)).abs() * 65535.0;
                    assert!(err < 0.1, "{sp:?} at {x}: {err} levels");
                }
            }
            // Decoding takes every 8-bit level back to where it came from.
            let d = decode_table(&t, 256);
            for (c, &l) in d.iter().enumerate() {
                let e = t.encode(l) * 255.0;
                assert!((e - c as f32).abs() < 0.01, "{sp:?} level {c}: {e}");
            }
        }
    }

    #[test]
    fn temp_tint_roundtrip() {
        for &(t, tint) in &[(2850.0, 0.0), (5000.0, 10.0), (6500.0, -20.0), (9000.0, 30.0)] {
            let xy = temp_tint_to_xy(t, tint);
            let (t2, tint2) = xy_to_temp_tint(xy);
            assert!((t - t2).abs() / t < 2e-3, "{t} -> {t2}");
            assert!((tint - tint2).abs() < 0.2, "{tint} -> {tint2}");
        }
        // D65 is ≈ 6504 K, tint ≈ +3 in Adobe's scale
        let (t, _) = xy_to_temp_tint(D65_XY);
        assert!((t - 6504.0).abs() < 30.0, "{t}");
    }

    #[test]
    fn white_maps_to_neutral() {
        // D3200 matrices
        let a = [[0.7179, -0.1985, 0.0103], [-0.4102, 1.0944, 0.3649], [-0.0609, 0.1585, 0.8185]];
        let d65 = [[0.7013, -0.1408, -0.0635], [-0.5268, 1.2902, 0.264], [-0.147, 0.2801, 0.7379]];
        let cc = CameraColor::new(&[(2850.0, a), (6500.0, d65)], [2.17, 1.0, 1.16]);
        for t in [3000.0, 5200.0, 7000.0] {
            let xy = temp_tint_to_xy(t, 0.0);
            let m = cc.to_prophoto(xy);
            let n = cc.xy_to_neutral(xy);
            let pre = [n[0] * cc.pre_mul[0], n[1] * cc.pre_mul[1], n[2] * cc.pre_mul[2]];
            let o = mulv(&m, &pre);
            for c in o {
                assert!((c - 1.0).abs() < 1e-6, "{o:?}");
            }
        }
        let xy = cc.as_shot_xy();
        let (t, _) = xy_to_temp_tint(xy);
        assert!(t > 3500.0 && t < 8000.0, "as shot {t}");
    }

    #[test]
    fn srgb_output_matrix() {
        let o = OutputTransform::standard(OutputSpace::Srgb);
        // ProPhoto white -> sRGB white
        let w = mulv(&o.matrix, &[1.0, 1.0, 1.0]);
        for c in w {
            assert!((c - 1.0).abs() < 2e-3, "{w:?}");
        }
        // TRC: linear 0.18 -> ~0.4614 encoded
        let v = o.encode(0.18);
        assert!((v - 0.4614).abs() < 3e-3, "{v}");
    }
}

/// Linear ProPhoto (D50) -> linear sRGB primaries (D65), Bradford adapted.
pub fn prophoto_to_lsrgb() -> Mat3 {
    let srgb = rgb_to_xyz([0.64, 0.33], [0.30, 0.60], [0.15, 0.06], D65_XY);
    mul(&inverse(&srgb), &mul(&bradford(D50_XY, D65_XY), &prophoto_to_xyz()))
}

#[cfg(test)]
mod print_consts {
    #[test]
    fn print() {
        let m = super::prophoto_to_lsrgb();
        let i = super::inverse(&m);
        println!("PP->sRGB {:?}\nsRGB->PP {:?}\nluma {:?}", m, i, super::prophoto_luma());
    }
}

/// Linear value of each of `levels` encoded values (0..levels-1) of an output space:
/// the inverse of its linear -> encoded LUT.
pub fn decode_table(t: &OutputTransform, levels: usize) -> Vec<f32> {
    let n = t.trc_lut.len();
    let top = (levels - 1) as f32;
    (0..levels)
        .map(|c| {
            let y = c as f32 / top;
            let i = t.trc_lut.partition_point(|&v| v < y).min(n - 1);
            if i == 0 {
                return 0.0;
            }
            let (a, b) = (t.trc_lut[i - 1], t.trc_lut[i]);
            let t = if b > a { (y - a) / (b - a) } else { 0.0 };
            let u = ((i - 1) as f32 + t) / (n - 1) as f32;
            (u * u) * (u * u)
        })
        .collect()
}

/// Converts encoded 8-bit RGB pixels (RGBA, alpha untouched) from one output space to
/// another, through linear light: for showing an exported file on the monitor.
pub fn convert_rgba8(px: &mut [u8], from: &OutputTransform, to: &OutputTransform) {
    if from.matrix == to.matrix && from.trc_lut == to.trc_lut {
        return;
    }
    let decode = decode_table(from, 256);
    let m = mul(&to.matrix, &inverse(&from.matrix));
    let m: [[f32; 3]; 3] = m.map(|r| r.map(|v| v as f32));
    use rayon::prelude::*;
    px.par_chunks_mut(4 * 4096).for_each(|chunk| {
        for p in chunk.chunks_exact_mut(4) {
            let l = [decode[p[0] as usize], decode[p[1] as usize], decode[p[2] as usize]];
            for c in 0..3 {
                let v = (m[c][0] * l[0] + m[c][1] * l[1] + m[c][2] * l[2]).clamp(0.0, 1.0);
                p[c] = (to.encode(v) * 255.0).round() as u8;
            }
        }
    });
}
