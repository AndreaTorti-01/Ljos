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
        }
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
