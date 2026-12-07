//! Look presets: Reset (camera default), Auto (clean starting point) and Kodak Gold 200
//! (film look with the look-defining controls locked). Applying one keeps the crop,
//! rotation and masks.

use crate::render::Source;
use crate::settings::{Detail, FilmProfile, LocalAdjust, Optics, Preset, Settings, WbMode};

/// Settings for `p` on this photo, starting from `cur` (whose geometry and masks stay).
pub fn apply(p: Preset, src: Option<&Source>, cur: &Settings) -> Settings {
    let mut s = Settings { geometry: cur.geometry.clone(), masks: cur.masks.clone(), preset: p, ..Settings::default() };
    // Keep a manual lens choice: it describes the photo, not the look.
    s.optics.lens_override = cur.optics.lens_override.clone();
    match p {
        Preset::Reset | Preset::Custom => {
            s.preset = Preset::Reset;
        }
        Preset::Auto => {
            clean(&mut s, src);
            keep_sensor_fixes(&mut s, cur);
            if let Some(src) = src {
                crate::auto::auto_tone(src, &mut s);
            }
        }
        Preset::KodakGold200 => {
            clean(&mut s, src);
            keep_sensor_fixes(&mut s, cur);
            s.film = FilmProfile::KodakGold200;
            crate::film::apply_profile_effects(FilmProfile::None, FilmProfile::KodakGold200, &mut s.effects);
            // Masks keep only what stays free with the film look (exposure, white balance).
            for m in &mut s.masks {
                let a = &m.adjust;
                m.adjust = LocalAdjust { exposure: a.exposure, temperature: a.temperature, tint: a.tint, ..Default::default() };
            }
            // Metering only: the film's own curve does the tones.
            if let Some(src) = src {
                let mut t = s.clone();
                crate::auto::auto_tone(src, &mut t);
                s.basic.exposure = t.basic.exposure;
            }
        }
    }
    s
}

/// Speckle and shadow cast removal are set by hand for a photo's sensor defects: Auto
/// and the film look keep them, Reset turns them off.
fn keep_sensor_fixes(s: &mut Settings, cur: &Settings) {
    s.detail.speckles = cur.detail.speckles;
    s.detail.shadow_cast = cur.detail.shadow_cast;
}

/// Auto white balance, lens and CA corrections, capture sharpening, auto noise reduction.
fn clean(s: &mut Settings, src: Option<&Source>) {
    s.basic.wb_mode = WbMode::Auto;
    s.optics = Optics { enable_profile: true, remove_ca: true, lens_override: s.optics.lens_override.clone(), ..Optics::default() };
    s.detail.sharpen_amount = Detail::SHARPEN_AMOUNT;
    if let Some(src) = src {
        let (l, c) = auto_noise(src);
        s.detail.nr_luma = l;
        s.detail.nr_chroma = c;
    }
}

/// Noise reduction amounts from the noise measured at load (finest wavelet level, in
/// the variance-stabilized domain). Fitted on the sample raws: a base-ISO full-frame
/// file (σ ≈ 0.0014) gets almost no luminance smoothing and light color NR, an older
/// APS-C file at higher ISO (σ ≈ 0.006) about 30 / 35.
pub fn auto_noise(src: &Source) -> (f32, f32) {
    let [y, c] = src.noise[0];
    let luma = ((y - 0.0012) * 6000.0).clamp(0.0, 60.0);
    let chroma = (12.0 + (c - 0.0004) * 15000.0).clamp(10.0, 70.0);
    (luma.round(), chroma.round())
}

/// Whether a control is locked because the film look depends on it.
pub fn film_locked(s: &Settings) -> bool {
    s.film != FilmProfile::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_keep_geometry_and_reset_look() {
        let mut cur = Settings::default();
        cur.geometry.angle = 3.0;
        cur.basic.contrast = 40.0;
        cur.film = FilmProfile::KodakGold200;
        let r = apply(Preset::Reset, None, &cur);
        assert_eq!(r.geometry.angle, 3.0);
        assert_eq!(r.basic.contrast, 0.0);
        assert_eq!(r.film, FilmProfile::None);
        assert_eq!(r.preset, Preset::Reset);
        let k = apply(Preset::KodakGold200, None, &cur);
        assert_eq!(k.film, FilmProfile::KodakGold200);
        assert_eq!(k.basic.wb_mode, WbMode::Auto);
        assert!(k.optics.enable_profile && k.optics.remove_ca);
        assert_eq!(k.effects.grain_amount, 53.0);
        assert_eq!(k.effects.grain_color, 100.0);
        assert!(k.effects.grain_amount > 0.0 && k.effects.glow_amount > 0.0);
        cur.detail.speckles = 30.0;
        cur.detail.shadow_cast = 100.0;
        let a = apply(Preset::Auto, None, &cur);
        assert_eq!(a.film, FilmProfile::None);
        assert_eq!((a.detail.speckles, a.detail.shadow_cast), (30.0, 100.0));
        assert_eq!(apply(Preset::Reset, None, &cur).detail.speckles, 0.0);
        assert_eq!(a.effects.grain_amount, 0.0);
        assert_eq!(Settings::default().preset, Preset::Reset);
    }
}
