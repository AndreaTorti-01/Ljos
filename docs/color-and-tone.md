# Color and tone

## Working space: the "reference point"

Every edit operates on **scene-linear ProPhoto RGB (D50)**, which is what Lightroom uses
internally. The camera's DNG-style color matrices, read by rawler, map raw RGB into it.
This is the camera-independent reference the owner asked for: tools never see camera RGB.

- **Camera matrices** (`color.rs`, `CameraColor`). The two calibration illuminants are
  interpolated in inverse temperature, as the DNG SDK does it, and Bradford adapts the
  result to D50.
- **White balance** uses DNG SDK temperature/tint semantics: the Robertson table and
  `TINT_SCALE = -3000`. That makes the Temperature/Tint numbers comparable to Lightroom's.
  - Modes: As Shot (from the raw's pre-multipliers), Auto (from the proxy image), the
    light sources below, and Custom.
  - Each light source is a CIE illuminant, set as its exact xy chromaticity (2°
    observer; CIE 15:2004 for D55, A and FL11, CIE 15:2018 for the LED and HP sets):

    | Menu | Illuminant | x | y | CCT |
    |---|---|---|---|---|
    | Daylight | D55 | 0.33242 | 0.34743 | 5503 K |
    | Tungsten | A | 0.44757 | 0.40745 | 2856 K |
    | Fluorescent | FL11 (tri-band) | 0.38052 | 0.37713 | 4000 K |
    | Warm white LED | LED-B2 | 0.4357 | 0.4012 | 2998 K |
    | Cool white LED | LED-B3 | 0.3756 | 0.3723 | 4103 K |
    | Sodium lamp | HP1 (high-pressure sodium) | 0.5330 | 0.4150 | 1959 K |

    A is one of the two illuminants camera matrices are calibrated at. Cloudy, Shade
    and Flash are left out: no standard gives them a chromaticity (sky and flash units
    vary), so any fixed value would be a guess. The temperature slider starts at
    1900 K so the sodium lamp shows without being clamped. The `crs:` fields store
    these as Custom with their temperature/tint, since Lightroom's own presets use
    other numbers. Sidecars from session 6 with D50, D65 or D75 are read as Custom with
    the same white (`Basic::upgrade`).
  - The picker samples a neutral from the proxy (a click: one spot; a drag: the mean of
    a 12 × 12 grid over the rectangle), inverts it to xy, and converts that to
    temperature/tint.
  - `wb_split` (render.rs) turns a white xy into per-channel gains plus a matrix. The gains
    run before a *neutral* highlight clip at the first channel to saturate, so clipped
    highlights stay neutral.
  - `xy_to_neutral` clamps components to ≥ 0.02. White points outside the camera gamut
    (2000 K with a strong tint) used to flip the gains.
- **Output** (`OutputTransform`): the ProPhoto → destination matrix comes from moxcms
  profiles (sRGB, Display P3, Adobe RGB, ProPhoto, or the monitor's ICC profile, detected
  automatically, for display). Encoding
  uses a 4096-entry inverse-TRC LUT (sampled in linear^(1/4), inverted by bisection on
  the profile's curve: moxcms's own `inverse` breaks on a pure gamma), and a gamut fit desaturates out-of-gamut colors. The
  ICC profile is embedded on export.

## Tone

- **Default curve** (`tone.rs`, `data/acr3_tone_curve.txt`). This is the Adobe DNG SDK
  "ACR3" default tone curve, 1025 samples, linear in and out, taken via RawTherapee's
  dcp.cc (GPLv3).
  - Camera-metered middle grey sits at about **0.095** linear and comes out near display
    0.18. ACR3 maps 0.18 to 0.388.
  - Above 0.6 there's a soft shoulder: `a + (1−a)(1−exp(−(x−a)/(1−a)))`.
  - The curve is applied hue-preserving, as in the DNG SDK's "RGBTone": the curve acts on
    the max and min channels, and the middle channel is interpolated.
- **Global sliders** (curve, `tone::Curve`):
  - Blacks: ±1.5 EV weighted by `1 − smoothstep(−6, −2, e)`.
  - Whites: ±1.2 EV weighted by `smoothstep(0, 2.5, e)`. `e` is EV relative to grey.
  - Contrast: a power S-curve around display grey in the gamma-2.2 domain.
- **Local sliders** (tone pass in pipeline.wgsl). These shift EV on a guided-filter base
  layer of log luminance, so edges don't halo.
  - Shadows: ×2.0 EV window on the dark side.
  - Highlights: ×1.6 EV above about −1 EV.
  - Mask whites/blacks: ×0.8.
  - Clarity: mid-scale, midtone weighted.
  - Texture: fine scale.
  - Dehaze: dark-channel prior with an estimated airlight, transmission floor 0.3.
- **Auto** (`auto.rs`) works on the proxy after white balance. Exposure (`meter`) uses
  percentiles only, so a few pixels never decide it:
  1. **Mid-tones.** The center-weighted median luminance (a gaussian of σ 0.22 long
     sides on a 0.25 floor; pixels clipped in the raw left out) goes 75 % of the way to
     a key. The key is Reinhard's automatic key: 0.095 · 2^x, where x (−1…1) says where
     the median sits between the 1st and 99th percentiles in log. Reinhard uses 4^x
     around 0.18. The form is confirmed by US 7,636,496; the paper itself wasn't
     reachable. A low-key scene (a few lights in the dark) gets a darker key and a
     high-key one (snow) a brighter key.
  2. **Night.** Scene illuminance comes from EXIF with the meter equation:
     L = 12.5 · N² / (t · S) cd/m² at the metered 0.095, and E = π · L / 0.18 lux.
     Between 200 lux and 0.1 lux the target drops by up to 1.5 EV (smoothstep in log
     lux). That is the range where Night Sight (Liba et al. 2019) changes its tone
     mapping; the 1.5 EV is a choice. At night, Shadows is scaled by 1 − 0.6·night,
     and Whites and Blacks don't lift.
  3. **Highlight protection.** The brightest channel is averaged over a grid of about
     48 cells along the long side, leaving out pixels clipped in the raw. Cells mostly
     clipped don't count: lowering the exposure recovers nothing there. The 98th
     percentile of the cells, weighted by their unclipped pixels, may reach at most
     3.0 EV over grey (just under raw clip, inside the tone curve's shoulder). A
     small light is diluted in its cell, and a bright area under 2 % of the frame
     doesn't count, so the sun, lamps and reflections never set the exposure.
  4. The exposure is the lower of the two, at most 2.5 EV under the mid-tone one.
  - Contrast follows the p10–p90 dynamic range. Highlights, Shadows, Whites and
    Blacks come from percentiles at the final exposure.
  - Checked on 14 PlayRaw scenes (`tools/fetch_samples.sh <dir> hard`) and the four
    samples.
- **Vibrance and saturation** (color pass, before HSL). Both scale OkLCh chroma.
  Saturation is uniform: `C·(1 + sat)`. Vibrance acts more on muted colors
  (`0.25 + 0.75·muted`, muted from chroma) and, when positive, spares skin hues (a
  gaussian of σ 18° around OkLab hue 58°, attenuated by 70 %). Lightroom's exact curves
  are not published; these follow its documented behaviour.
- **Color grading.** OkLab wheels for shadows, midtones and highlights, with Blending and
  Balance. Thresholds: `a1 = 0.33 − 0.2·bal`, `a2 = 0.70 − 0.2·bal`.
- **HSL points.** Gaussians in an OkLab-derived h/s/l space: center ± q per axis, then
  Δhue/Δsat/Δlum. The list starts empty.
- **Post-crop vignette.** Lightroom-like: amount, midpoint, roundness, feather, highlights.
  The positive amount is applied in the gamma domain.

## Shadow cast

Many cameras clip noise at black: Nikons of the D3200's generation write black level 0
(the camera subtracts it and drops negative values), and Ljós clips at the black level
of the others before demosaicing. Where the signal s is near black, the mean of the
clipped samples is m = s·Φ(s/σ) + σ·φ(s/σ), not s: at s = 0 it is 0.40 σ. White
balance multiplies red and blue by 1.5–2.5 against green, so the raised shadows turn
magenta.

- σ is the read noise per color, measured at load (`RawData::dark_noise`): on 32 px
  blocks with 20–60 % of samples at or below black, σ = (q90 − q75) / 0.6071; the
  median over blocks. On DSC_1018.NEF (D3200): 0.0093 R, 0.0106 G and B, of the raw
  range.
- In `resample`, m is the channel's 16 px mean (mip level 4). s comes from inverting
  the formula with Newton's method (s ≥ 0, so m ≤ 0.40 σ gives s = 0), and m − s,
  times the slider (100 = 1), is subtracted from the pixel. Past m = 6 σ the bias is
  nil and nothing changes. Pixels may go negative; the noise reduction's
  variance-stabilizing transform is odd, so they pass.
- References: Foi, "Clipped noisy images: heteroskedastic modeling and practical
  denoising", Signal Processing 89(12), 2009 (the clipped model); photonstophotos.net
  (Nikon raw values are clipped at zero).

## Calibration constants worth knowing

| Constant | Where | Meaning |
|---|---|---|
| 0.095 | auto.rs, film.rs | metered grey in linear camera/ProPhoto data |
| `LOG2_GREY` = log2(0.18) | pipeline.wgsl | EV reference for local tone, film LUT, glow threshold |
| `tone::X0..X1` (−16.47..5.53) | tone.rs | log2 domain of the 1024-entry tone LUT |
| −3000 | color.rs | DNG tint scale |
