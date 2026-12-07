//! Edit settings for one photo. Units follow Camera Raw conventions where one exists
//! (sliders -100..100, exposure in EV, temperature in Kelvin).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WbMode {
    #[default]
    AsShot,
    Auto,
    Custom,
    /// CIE standard illuminant D55 (daylight, about 5500 K).
    Daylight,
    /// CIE standard illuminant A (incandescent tungsten, 2856 K).
    Tungsten,
    /// CIE FL11 (tri-band fluorescent, 4000 K).
    Fluorescent,
    /// CIE LED-B2 (warm white LED, 2998 K).
    LedWarm,
    /// CIE LED-B3 (cool white LED, 4103 K).
    LedCool,
    /// CIE HP1 (high-pressure sodium, 1959 K).
    Sodium,
    /// Older sidecars only (session 6 offered D50, D65 and D75 as daylight choices):
    /// turned into Custom with the same white on load (`Basic::upgrade`).
    D50,
    D65,
    D75,
}

impl WbMode {
    /// The chromaticity of a fixed illuminant (None for as shot, auto and custom).
    pub fn illuminant_xy(self) -> Option<[f64; 2]> {
        use crate::color as c;
        match self {
            WbMode::Daylight => Some(c::D55_XY),
            WbMode::Tungsten => Some(c::A_XY),
            WbMode::Fluorescent => Some(c::FL11_XY),
            WbMode::LedWarm => Some(c::LED_B2_XY),
            WbMode::LedCool => Some(c::LED_B3_XY),
            WbMode::Sodium => Some(c::HP1_XY),
            WbMode::D50 => Some(c::D50_XY),
            WbMode::D65 => Some(c::D65_CIE_XY),
            WbMode::D75 => Some(c::D75_XY),
            WbMode::AsShot | WbMode::Auto | WbMode::Custom => None,
        }
    }
}

impl Basic {
    /// Replaces white balance modes Ljós no longer offers by Custom with the same white.
    pub fn upgrade(&mut self) {
        if matches!(self.wb_mode, WbMode::D50 | WbMode::D65 | WbMode::D75) {
            let (t, tint) = crate::color::xy_to_temp_tint(self.wb_mode.illuminant_xy().unwrap());
            self.wb_mode = WbMode::Custom;
            self.temperature = t.round() as f32;
            self.tint = tint.round() as f32;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Basic {
    pub wb_mode: WbMode,
    pub temperature: f32, // Kelvin
    pub tint: f32,        // -150..150
    pub exposure: f32,    // EV -5..5
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub texture: f32,
    pub clarity: f32,
    pub dehaze: f32,
    pub vibrance: f32,   // -100..100
    pub saturation: f32, // -100..100
}

impl Default for Basic {
    fn default() -> Self {
        Self {
            wb_mode: WbMode::AsShot,
            temperature: 5500.0,
            tint: 0.0,
            exposure: 0.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            texture: 0.0,
            clarity: 0.0,
            dehaze: 0.0,
            vibrance: 0.0,
            saturation: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Detail {
    pub sharpen_amount: f32,  // 0..150
    pub sharpen_radius: f32,  // 0.5..3.0 px
    pub sharpen_detail: f32,  // 0..100
    pub sharpen_masking: f32, // 0..100
    pub nr_luma: f32,         // 0..100
    pub nr_luma_detail: f32,  // 0..100
    pub nr_chroma: f32,       // 0..100
    pub nr_chroma_detail: f32,
    /// Removal of isolated bright or dark pixels (hot, stuck, impulse noise), on the raw
    /// mosaic before demosaicing. 0..100, 0 = off.
    pub speckles: f32,
    /// Removal of the cast that zero-clipped sensor noise leaves in the shadows (the
    /// magenta shadows of night shots). 0..100, 100 = the full statistical correction.
    pub shadow_cast: f32,
}

/// Camera default ("Reset"): no sharpening, no noise reduction.
impl Default for Detail {
    fn default() -> Self {
        Self {
            sharpen_amount: 0.0,
            sharpen_radius: 1.0,
            sharpen_detail: 25.0,
            sharpen_masking: 0.0,
            nr_luma: 0.0,
            nr_luma_detail: 50.0,
            nr_chroma: 0.0,
            nr_chroma_detail: 50.0,
            speckles: 0.0,
            shadow_cast: 0.0,
        }
    }
}

impl Detail {
    /// Capture sharpening of the Auto and film presets (Camera Raw's defaults).
    pub const SHARPEN_AMOUNT: f32 = 40.0;
}

/// One control point of the HSL tool. Center and widths live in an OkLCh-derived
/// hue / saturation / lightness space (hue in degrees, s and l in 0..1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HslPoint {
    pub enabled: bool,
    pub hue: f32,
    pub sat: f32,
    pub lum: f32,
    pub q_hue: f32, // degrees (gaussian sigma)
    pub q_sat: f32,
    pub q_lum: f32,
    pub d_hue: f32, // degrees -60..60
    pub d_sat: f32, // -100..100
    pub d_lum: f32, // -100..100
}

impl Default for HslPoint {
    fn default() -> Self {
        Self {
            enabled: true,
            hue: 30.0,
            sat: 0.4,
            lum: 0.6,
            q_hue: 20.0,
            q_sat: 0.25,
            q_lum: 0.3,
            d_hue: 0.0,
            d_sat: 0.0,
            d_lum: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Wheel {
    pub hue: f32, // degrees
    pub sat: f32, // 0..100
    pub lum: f32, // -100..100
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorGrading {
    pub shadows: Wheel,
    pub midtones: Wheel,
    pub highlights: Wheel,
    pub blending: f32, // 0..100
    pub balance: f32,  // -100..100
}

impl Default for ColorGrading {
    fn default() -> Self {
        Self {
            shadows: Wheel::default(),
            midtones: Wheel::default(),
            highlights: Wheel::default(),
            blending: 50.0,
            balance: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Optics {
    pub enable_profile: bool,
    /// Lensfun lens model; empty = automatic from EXIF.
    pub lens_override: String,
    pub remove_ca: bool,
}

/// Camera default ("Reset"): no lens corrections.
impl Default for Optics {
    fn default() -> Self {
        Self {
            enable_profile: false,
            lens_override: String::new(),
            remove_ca: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub vignette_amount: f32,    // -100..0 (dark; Lightroom's sign)
    pub vignette_midpoint: f32,  // 0..100
    pub vignette_roundness: f32, // -100..100
    pub vignette_feather: f32,   // 0..100
    pub vignette_highlights: f32, // 0..100
    pub grain_amount: f32,       // 0..100
    pub grain_size: f32,         // 0..100
    pub grain_roughness: f32,    // 0..100
    pub grain_color: f32,        // 0..100 (0 = monochrome)
    pub glow_amount: f32,        // 0..100
    pub glow_size: f32,          // 0..100
    pub glow_threshold: f32,     // 0..100
    pub glow_warmth: f32,        // 0..100 (halation tint)
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            vignette_amount: 0.0,
            vignette_midpoint: 50.0,
            vignette_roundness: 0.0,
            vignette_feather: 50.0,
            vignette_highlights: 0.0,
            grain_amount: 0.0,
            grain_size: 25.0,
            grain_roughness: 50.0,
            grain_color: 0.0,
            glow_amount: 0.0,
            glow_size: 50.0,
            glow_threshold: 60.0,
            glow_warmth: 30.0,
        }
    }
}

/// Crop and straighten. The crop is a rectangle, rotated by `angle`, inside the
/// *oriented* image (after the 90° rotations). Center/size are normalized to the
/// oriented image's width and height.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Geometry {
    /// Extra quarter turns clockwise applied on top of the camera orientation (0..3).
    pub quarter_turns: u8,
    pub angle: f32, // degrees, -45..45
    pub crop_cx: f32,
    pub crop_cy: f32,
    pub crop_w: f32,
    pub crop_h: f32,
    /// Aspect constraint (w/h) used by the crop tool; 0 = free.
    pub aspect: f32,
    /// The crop and masks are relative to the camera's EXIF orientation. False only in
    /// sidecars written before Ljós read it for non-DNG raws, whose crop and masks are
    /// relative to the sensor (`xmp::read` converts them).
    #[serde(default)]
    pub exif_orientation: bool,
    /// Perspective guides drawn by the user: segments (x0, y0, x1, y1) that should be
    /// vertical or horizontal, in sensor coordinates normalized to the sensor's width and
    /// height (so quarter turns leave them alone). The crop lives in the corrected frame.
    #[serde(default)]
    pub guides: Vec<[f32; 4]>,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            quarter_turns: 0,
            angle: 0.0,
            crop_cx: 0.5,
            crop_cy: 0.5,
            crop_w: 1.0,
            crop_h: 1.0,
            aspect: 0.0,
            exif_orientation: true,
            guides: Vec::new(),
        }
    }
}

impl Geometry {
    /// Straighten is used: the angle isn't level (to the 0.01° the tool shows).
    pub fn straightened(&self) -> bool {
        self.angle.abs() >= 0.005
    }

    /// Perspective is used: two or more guides of one kind (vertical or horizontal), one
    /// of them slanted. Kinds are told apart in normalized sensor coordinates, so a guide
    /// near 45° may be counted with the other kind; guides are near-upright in practice.
    pub fn perspective_used(&self) -> bool {
        let slanted = |g: &[f32; 4]| (g[2] - g[0]).abs() > 1e-6 && (g[3] - g[1]).abs() > 1e-6;
        [true, false].into_iter().any(|vertical| {
            let kind: Vec<_> = self.guides.iter().filter(|g| crate::perspective::is_vertical(g.map(|x| x as f64)) == vertical).collect();
            kind.len() >= 2 && kind.iter().any(|g| slanted(g))
        })
    }

    /// Crop is used: the crop is smaller than, or off the center of, what the angle alone
    /// leaves of the `ow` × `oh` (oriented) frame.
    pub fn cropped(&self, ow: f32, oh: f32) -> bool {
        let full = Geometry { angle: 0.0, crop_cx: 0.5, crop_cy: 0.5, crop_w: 1.0, crop_h: 1.0, ..self.clone() };
        let base = crate::geometry::straighten(&full, self.angle, ow, oh);
        let off = |a: f32, b: f32| (a - b).abs() > 1e-3;
        off(self.crop_cx, base.crop_cx) || off(self.crop_cy, base.crop_cy) || off(self.crop_w, base.crop_w) || off(self.crop_h, base.crop_h)
    }

    /// Any of crop, straighten and perspective is used. Needs no size: with a level
    /// angle the uncropped frame is the whole one.
    pub fn reframed(&self) -> bool {
        let off = |a: f32, b: f32| (a - b).abs() > 1e-3;
        self.straightened()
            || self.perspective_used()
            || off(self.crop_cx, 0.5)
            || off(self.crop_cy, 0.5)
            || off(self.crop_w, 1.0)
            || off(self.crop_h, 1.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MaskShape {
    /// Ellipse. Coordinates normalized by the oriented image's long side.
    Radial { cx: f32, cy: f32, rx: f32, ry: f32, angle: f32, feather: f32, invert: bool },
    /// Linear gradient: fully applied at (x0,y0), fading to zero at (x1,y1).
    Linear { x0: f32, y0: f32, x1: f32, y1: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LocalAdjust {
    pub temperature: f32, // -100..100
    pub tint: f32,
    pub exposure: f32, // EV
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub texture: f32,
    pub clarity: f32,
    pub dehaze: f32,
    pub saturation: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mask {
    pub name: String,
    pub enabled: bool,
    pub shape: MaskShape,
    pub adjust: LocalAdjust,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    /// The look preset these settings came from; `Custom` once edited by hand.
    pub preset: Preset,
    pub film: FilmProfile,
    pub basic: Basic,
    pub detail: Detail,
    pub hsl: Vec<HslPoint>,
    pub grading: ColorGrading,
    pub optics: Optics,
    pub effects: Effects,
    pub geometry: Geometry,
    pub masks: Vec<Mask>,
    /// The film look's lock was opened: its locked controls are editable.
    pub film_unlocked: bool,
}

impl Default for Mask {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            shape: MaskShape::Radial { cx: 0.5, cy: 0.33, rx: 0.2, ry: 0.15, angle: 0.0, feather: 50.0, invert: false },
            adjust: LocalAdjust::default(),
        }
    }
}

/// Starting points offered in the panel. `Custom` is never chosen, only reached by
/// editing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Preset {
    /// Camera default: as-shot white balance, everything else at zero.
    #[default]
    Reset,
    /// Auto white balance, tone and noise reduction, lens and CA corrections.
    Auto,
    /// Kodak Gold 200 film look, with the look-defining controls locked.
    KodakGold200,
    Custom,
}

impl Preset {
    pub const CHOOSABLE: [Preset; 3] = [Preset::Reset, Preset::Auto, Preset::KodakGold200];
    pub fn name(self) -> &'static str {
        match self {
            Preset::Reset => "Reset",
            Preset::Auto => "Auto",
            Preset::KodakGold200 => "Kodak Gold 200",
            Preset::Custom => "Custom",
        }
    }
}

/// Film emulation profile, applied in place of the global tone curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FilmProfile {
    #[default]
    None,
    KodakGold200,
}

pub const MAX_MASKS: usize = 16;
pub const MAX_HSL_POINTS: usize = 16;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_tells_crop_straighten_and_perspective_apart() {
        let (w, h) = (6000.0, 4000.0);
        let plain = Geometry::default();
        assert!(!plain.reframed() && !plain.cropped(w, h) && !plain.straightened() && !plain.perspective_used());
        // Straighten alone shrinks the crop, which is not a crop of its own.
        let st = crate::geometry::straighten(&plain, 4.0, w, h);
        assert!(st.straightened() && !st.cropped(w, h) && st.reframed());
        let cr = Geometry { crop_w: 0.6, ..Geometry::default() };
        assert!(cr.cropped(w, h) && !cr.straightened() && cr.reframed());
        // Upright guides change nothing; one slanted vertical among two does.
        let mut p = Geometry { guides: vec![[0.2, 0.3, 0.2, 0.7], [0.8, 0.3, 0.8, 0.7], [0.3, 0.2, 0.7, 0.2]], ..Geometry::default() };
        assert!(!p.perspective_used() && !p.reframed());
        p.guides[0] = [0.2, 0.3, 0.22, 0.7];
        assert!(p.perspective_used() && p.reframed() && !p.cropped(w, h));
        // A slanted horizontal alone is not used.
        p.guides[0] = [0.2, 0.3, 0.2, 0.7];
        p.guides[2] = [0.3, 0.2, 0.7, 0.25];
        assert!(!p.perspective_used());
    }

    #[test]
    fn light_sources_have_their_cie_temperatures() {
        // Nominal CCTs from CIE 15; Robertson's method lands within a few kelvin.
        for (m, cct) in [
            (WbMode::Daylight, 5503.0),
            (WbMode::Tungsten, 2856.0),
            (WbMode::Fluorescent, 4000.0),
            (WbMode::LedWarm, 2998.0),
            (WbMode::LedCool, 4103.0),
            (WbMode::Sodium, 1959.0),
        ] {
            let (t, tint) = crate::color::xy_to_temp_tint(m.illuminant_xy().unwrap());
            assert!((t - cct).abs() < 20.0, "{m:?}: {t} K, expected {cct}");
            assert!(t >= 1900.0 && tint.abs() < 30.0, "{m:?}: {t} K, tint {tint}");
        }
    }

    #[test]
    fn old_daylight_modes_become_custom() {
        let mut b = Basic { wb_mode: WbMode::D65, ..Default::default() };
        b.upgrade();
        assert_eq!(b.wb_mode, WbMode::Custom);
        assert!((b.temperature - 6504.0).abs() <= 2.0, "{}", b.temperature);
        let s: Settings = serde_json::from_str(r#"{"basic":{"wb_mode":"D75"}}"#).unwrap();
        assert_eq!(s.basic.wb_mode, WbMode::D75);
        let mut b = Basic { wb_mode: WbMode::Sodium, ..Default::default() };
        b.upgrade();
        assert_eq!(b.wb_mode, WbMode::Sodium);
    }
}

impl Settings {
    /// Turns the photo a quarter turn; the crop and masks turn with it. `ow`×`oh` is the
    /// oriented size before the turn.
    pub fn rotate_quarter(&mut self, clockwise: bool, ow: f32, oh: f32) {
        let g = &mut self.geometry;
        g.quarter_turns = (g.quarter_turns + if clockwise { 1 } else { 3 }) % 4;
        let (cx, cy) = (g.crop_cx, g.crop_cy);
        (g.crop_cx, g.crop_cy) = if clockwise { (1.0 - cy, cx) } else { (cy, 1.0 - cx) };
        std::mem::swap(&mut g.crop_w, &mut g.crop_h);
        if g.aspect > 0.0 {
            g.aspect = 1.0 / g.aspect;
        }
        let long = ow.max(oh);
        let (w, h) = (ow / long, oh / long);
        let rot = |x: f32, y: f32| if clockwise { (h - y, x) } else { (y, w - x) };
        for m in &mut self.masks {
            match &mut m.shape {
                MaskShape::Radial { cx, cy, angle, .. } => {
                    (*cx, *cy) = rot(*cx, *cy);
                    *angle += if clockwise { 90.0 } else { -90.0 };
                }
                MaskShape::Linear { x0, y0, x1, y1 } => {
                    (*x0, *y0) = rot(*x0, *y0);
                    (*x1, *y1) = rot(*x1, *y1);
                }
            }
        }
    }

    /// Converts an edit saved when Ljós used `old_turns` as the camera orientation to
    /// `new_turns` (the EXIF one). `w`×`h` is the sensor size. If the old view was already
    /// upright (the photo was turned by hand), the view is kept. Otherwise the photo
    /// turns upright and the crop and masks turn with it.
    pub fn upgrade_orientation(&mut self, old_turns: u8, new_turns: u8, w: u32, h: u32) {
        let g = &mut self.geometry;
        if g.exif_orientation {
            return;
        }
        g.exif_orientation = true;
        let (old, new, qt) = (old_turns % 4, new_turns % 4, g.quarter_turns % 4);
        // The same view as before: old + qt = new + qt'.
        g.quarter_turns = (qt + 4 + old - new) % 4;
        if (old + qt) % 4 == new {
            return;
        }
        for _ in 0..(4 + new - old) % 4 {
            let (ow, oh) = if (new + self.geometry.quarter_turns) % 2 == 1 { (h, w) } else { (w, h) };
            self.rotate_quarter(true, ow as f32, oh as f32);
        }
    }
}

#[cfg(test)]
mod orientation_tests {
    use super::*;

    fn old_edit(qt: u8) -> Settings {
        let mut s = Settings::default();
        s.geometry = serde_json::from_str(&format!(
            r#"{{"quarter_turns":{qt},"crop_cx":0.25,"crop_cy":0.3,"crop_w":0.4,"crop_h":0.5,"aspect":1.5}}"#
        ))
        .unwrap();
        s.masks.push(Mask {
            name: "m".into(),
            enabled: true,
            shape: MaskShape::Radial { cx: 0.2, cy: 0.1, rx: 0.1, ry: 0.05, angle: 0.0, feather: 50.0, invert: false },
            adjust: LocalAdjust::default(),
        });
        s
    }

    #[test]
    fn old_sidecars_are_marked() {
        assert!(!old_edit(0).geometry.exif_orientation);
        assert!(Geometry::default().exif_orientation);
        let s = serde_json::to_string(&Settings::default()).unwrap();
        assert!(serde_json::from_str::<Settings>(&s).unwrap().geometry.exif_orientation);
    }

    #[test]
    fn upright_by_hand_keeps_the_view() {
        // Shot in portrait (EXIF 6, one turn); the user had turned it once by hand.
        let mut s = old_edit(1);
        let before = s.clone();
        s.upgrade_orientation(0, 1, 6000, 4000);
        assert_eq!(s.geometry.quarter_turns, 0);
        assert_eq!((s.geometry.crop_cx, s.geometry.crop_cy, s.geometry.crop_w), (0.25, 0.3, 0.4));
        assert_eq!(s.masks, before.masks);
        assert!(s.geometry.exif_orientation);
        // Converted once only.
        s.upgrade_orientation(0, 1, 6000, 4000);
        assert_eq!(s.geometry.quarter_turns, 0);
    }

    #[test]
    fn sideways_edit_turns_upright_with_its_crop() {
        let mut s = old_edit(0);
        s.upgrade_orientation(0, 1, 6000, 4000);
        let g = &s.geometry;
        assert_eq!(g.quarter_turns, 0);
        // One clockwise turn: (cx, cy) -> (1 - cy, cx), sizes and aspect swap.
        assert_eq!((g.crop_cx, g.crop_cy, g.crop_w, g.crop_h), (0.7, 0.25, 0.5, 0.4));
        assert!((g.aspect - 1.0 / 1.5).abs() < 1e-6);
        // Masks are normalized by the long side: the sensor is 1 × 2/3, so a point
        // (x, y) goes to (2/3 − y, x).
        let MaskShape::Radial { cx, cy, angle, .. } = s.masks[0].shape else { panic!() };
        assert!((cx - (2.0 / 3.0 - 0.1)).abs() < 1e-6 && (cy - 0.2).abs() < 1e-6);
        assert_eq!(angle, 90.0);
        // EXIF 8 (three turns) the same way.
        let mut s = old_edit(0);
        s.upgrade_orientation(0, 3, 6000, 4000);
        assert_eq!(s.geometry.quarter_turns, 0);
        assert_eq!((s.geometry.crop_cx, s.geometry.crop_cy), (0.3, 0.75));
    }

    #[test]
    fn dng_and_landscape_are_unchanged() {
        for (old, new) in [(1, 1), (0, 0), (2, 2)] {
            let mut s = old_edit(1);
            let before = s.geometry.clone();
            s.upgrade_orientation(old, new, 6000, 4000);
            assert_eq!(Geometry { exif_orientation: false, ..s.geometry.clone() }, before);
        }
    }
}
