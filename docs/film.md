# Kodak Gold 200 profile

The owner's rule: accurate (measured or datasheet-derived) or absent. The profile has
three parts:

- a color/tone **3D LUT** that replaces the global tone curve,
- **grain**,
- **glow/halation**.

Selecting the profile sets the grain and glow sliders to the measured values. Selecting
None resets them (`film::apply_profile_effects`).

The source is [spektrafilm](https://github.com/andreavolpato/spektrafilm), a spectral film
simulation built from Kodak's E-7022 datasheet. The code is GPLv3 and the profile data is
CC BY-SA 4.0. It was used at commit `3bb2c2d` (v0.3.4).

## Color/tone LUT (`data/kodak_gold_200.lut.gz`, `tools/gen_gold200_lut.py`)

- **Chain.** Gold 200 negative → printed on Kodak Portra Endura → enlarger TH-KG3 with the
  profile's neutral filtration → scanned under D50 with white correction.
- **Deterministic only.** Spatial and stochastic effects are off in the LUT, because Ljós
  renders grain and halation itself.
- **Grid.** 48³ samples. Each linear-ProPhoto channel is log2-encoded over EV −12…+8
  relative to 0.18, with r varying fastest. Output is linear ProPhoto (display-referred
  print scan).
- **File format.** gzip of `b"LJLUT1"`, then u32 N, f32 ev_min, f32 ev_max, then N³×3 f16
  LE.
- **Applied in `film.rs`:**
  - **Input gain +0.954 EV** (log2(0.184/0.095)). spektrafilm exposes film for grey 0.184,
    while Ljós's metered grey is 0.095. The gain is folded into ev_min/ev_max.
  - **Print white.** The densest-white corner (Y ≈ 0.759) is scaled to display 0.955. A
    real print never reaches paper white.
- **Shader.** `film_lookup` in the tone pass samples the 3D texture at binding 16. The
  neutral axis is grey through the midtones; see the unit test `gold200_lut_is_sane`.
- **Regenerating:**
  ```bash
  python -m venv v && v/bin/pip install numpy scipy colour-science numba
  git clone https://github.com/andreavolpato/spektrafilm && v/bin/pip install --no-deps -e spektrafilm
  v/bin/python tools/gen_gold200_lut.py data/kodak_gold_200.lut.gz
  ```
  spektrafilm's `lut_mode` forces scanner white correction off, so the script replicates
  its switches manually.

## Grain (finish pass, `grain_field` / `grain_tone` in pipeline.wgsl)

Measured with `tools/calibration/` against spektrafilm's particle grain model. The setup:
Gold 200, 6 µm per pixel (a 24 MP frame on 36 mm), flat 600×400 patches.

- **Strength vs tone.** Luminance log-std per exposure:

  | EV | −6 | −5 | −4 | −3 | −2 | −1 | 0 | +1 | +2 | +3 | +4 |
  |---|---|---|---|---|---|---|---|---|---|---|---|
  | display pv | .085 | .087 | .094 | .112 | .160 | .273 | .454 | .662 | .809 | .863 | .878 |
  | log-std | .0445 | .0478 | .0593 | .0924 | .1518 | .171 | .1332 | .084 | .0308 | .0084 | .0023 |

  `grain_tone(pv)` is this curve normalized at grey: piecewise linear in display value
  (gamma 2.2).
- **Color.** Normalized log-RGB covariance at grey, with luma std = 1. Its Cholesky factor
  is `[[1.0872,0,0],[0.7513,0.7444,0],[0.6328,0.4818,1.4826]]`; the shader mixes three
  unit noise fields with it.
- **Sliders:**
  - The Color slider blends mono → correlated RGB grain.
  - Amount 100 means log-std 0.25 at grey.
  - The grain is applied as `rgb *= exp(σ·N)`, attenuated by `min(1, size_work_px)` so
    downscaled previews aren't noisier than the export.
- **Size.** spektrafilm's autocorrelation is 0.41 at lag 1 and ≈ 0 at lag 2. Ljós's value
  noise matches that at a 1.6 px cell with roughness 0, which is Size 15.
  - Cell = `(1 + size/100·4) · long/6000` full-resolution px. The size is anchored to the
    frame, so it is resolution-independent.
  - `noise_field_stats.py` computes the field statistics. The field std is ≈ 0.37, which
    `grain_field` divides out.
- **Gold 200 values (measured):** amount 53 (→ 0.1325 at grey), size 15, roughness 0,
  color 100. **The preset starts at amount 42, color 0** (`film::KODAK_GOLD_200_GRAIN`):
  the owner wanted a bit less luminance grain and no color grain; the measured color
  structure is still there on the Color slider (100 = measured).

## Glow / halation (`glow_*`, `gblur_*` kernels; blended in the tone pass)

spektrafilm's halation model for still film with weak antihalation:

- **Spread.** First bounce σ1 = 65 µm. There are 3 bounces at σ1·√k with weights 4/7, 2/7
  and 1/7 (ρ = 0.5, renormalized).
- **Strength (R, G, B) = (0.08, 0.02, 0).**
- **Model.** `E' = (E + a·Σ w_k G_k E) / (1 + a)`. Ljós computes it in scene-linear light
  as `E + a·t/(1 + a·t) · (H − B)`. `B` is the thresholded source, `H` its blur, and `t`
  the warmth tint `mix(1, (1, 0.25, 0), warmth)`. This form stays energy conserving with a
  threshold.
- **Sliders:**
  - Size maps to σ/long edge = 0.0005·2^(6·size/100). Size 31 ≈ 65 µm on 36 mm.
  - Amount 100 means a = 0.25, so 32 gives red 0.08.
  - Threshold 0 means no threshold. Otherwise it is a soft step at EV `−1 + 6·thr`.
- **Gold 200 values:** amount 32, size 31, threshold 0, warmth 100.
- **Not emulated:** spektrafilm's scatter (film MTF core/tail blur).
