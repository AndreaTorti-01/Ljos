# Status

Update this file at the end of every session: what changed, what's open, and what the
owner decided.

## Done (session 1, 2026-12)

Every requirement in requirements.md is implemented and visually verified on the four
sample raws.

- **Import and library**
  - Open files or folders; filmstrip with embedded-preview thumbnails.
  - ←/→ to navigate; X or right-click to mark rejected.
  - "Move rejected" moves raw + sidecar into `Rejected/`.
- **Pipeline**
  - RCD demosaic.
  - Wavelet luma/chroma NR with detail sliders.
  - WB: As Shot / Auto / Custom / picker.
  - Exposure, contrast, highlights, shadows, whites, blacks, Auto.
  - Texture, clarity, dehaze.
  - HSL control points (blank slate, h/s/l centers, q widths, Δh/Δs/Δl, overlay that shows
    the affected area).
  - Three grading wheels with blending and balance.
  - Sharpening: amount, radius, detail, masking.
  - lensfun optics (auto match plus a manual lens override; distortion, TCA, vignetting).
  - Post-crop vignette, grain (with Color), glow/halation.
- **Tools**
  - Crop: free or fixed aspect, with handles, move, and rotate by dragging outside the
    frame.
  - Straighten slider with auto-crop.
  - Rotate 90°.
  - Radial and linear masks with local adjustments.
- **Kodak Gold 200 profile** (docs/film.md).
- **Color management and export**
  - Display profile choice: sRGB / P3 / Adobe / monitor ICC.
  - Export JPEG (mozjpeg, 4:4:4 option, quality), TIFF16, PNG16, in sRGB / P3 / Adobe /
    ProPhoto, with EXIF and ICC.
  - Long-edge resize; batch export in the background.
- **Metadata:** XMP sidecars that Lightroom can read, with `crs:` fields.

## Known issues / next technical work

- **Memory at 100% zoom.** The whole frame renders at full resolution rather than only the
  viewport. Large sensors (45–60 MP) on integrated GPUs could hit memory limits.
- **Thumbnails are never evicted**, about 270 KB each. Thumbnail workers decode the full
  embedded JPEG; they could use the small EXIF thumbnail first.
- **Mirrored EXIF orientations** (2, 4, 5, 7) are treated as rotations.
- **Un-rejecting sets the rating to 0.** Earlier stars are lost, which matches Lightroom's
  behaviour.
- **NEF + JPEG pairs.** A sidecar path is `<stem>.xmp`, so `A.NEF` and `A.DNG` would share
  one. Rejecting moves only the raw and its sidecar, not a paired JPEG.
- **Canvas click Fit → 100%** was reported flaky by the UI tester; probably an xdotool
  timing issue, not yet verified.
- **No GPU tests.** A CPU reference oracle for a few passes would help; LightCraft does
  this.
- **Clippy** has 6 style lints (too_many_arguments and the like), none of them real
  problems.

## Proposed extras (awaiting the owner's decision; don't build without a yes)

- undo/redo
- histogram
- before/after view
- copy/paste settings between photos
- vibrance/saturation sliders
- DCP camera profiles (Adobe Standard-like looks)
- X-Trans demosaic for Fujifilm
- tiled export (lower GPU memory)
- writing crop/orientation to `crs:`/`tiff:Orientation`, so Lightroom sees the crop
- moving paired JPEGs along with rejected raws

## Decisions log

- **GPLv3.** Required by using spektrafilm for Gold 200 (owner's choice: "Datasheet
  simulation").
- **ACR3 default curve** from the DNG SDK instead of a fitted parametric curve (the fit was
  poor).
- **Working space** is linear ProPhoto D50, matching Lightroom.
- **Sidecars.** The full state goes into `ljos:Settings` JSON; `crs:` is written for
  interop, and only Ljós's own `crs:` keys are ever replaced.
- **Glow** moved from a display-referred screen blend to scene-linear halation, calibrated
  to spektrafilm.

## History

Commits on `claude/exciting-bardeen-o1kzn9`:

| Commit | Content |
|---|---|
| d64c568 | scaffold, raw decoding, color science |
| 9bc857e | GPU pipeline, lensfun |
| b60e66b | export, CLI, ACR3 curve |
| b98a329 | XMP |
| f8d47c4 | crop geometry, library |
| 94f3719 | egui app |
| adf8fb6 | Gold 200 |
| f29f8ff | UI test fixes |
| 3625764 | review fixes |
