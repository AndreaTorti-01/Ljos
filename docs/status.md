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

## Done (session 2, 2026-12)

Requested by the owner (several were session-1 proposals):

- **Sidecars** are now `<stem>.xmp2` (no clash with Adobe's `.xmp`, which is read only as
  a fallback); the crop is written as readable `ljos:Crop*` fields.
- **Preview quality and speed.** Full-quality renders (processed at full resolution,
  Lanczos-3 downscale in linear light) so the fit view is sharp and noise/grain look
  the same at every zoom; quick renders while interacting; only the visible region is
  rendered when zoomed; tiled rendering (also bounds export memory).
- **View:** smooth wheel zoom about the pointer, pan, nearest-neighbour above 100 %.
- **Monitor profile detected automatically** (Windows, macOS, Linux/X11 + colord).
- **Library:** filmstrip no longer snaps back to the selection; bottom or left position;
  interface zoom toggle.
- **Editing:** undo/redo, copy/paste settings (crop excluded), smooth histogram,
  vibrance and saturation, EXIF mirrored orientations.
- **Crop fixes:** drags slide along borders instead of stopping; the dark-triangle
  artifact (overlapping dim quads) is gone.
- **Presets:** Reset / Auto / Kodak Gold 200, with a non-selectable "Custom" when edited
  by hand. Gold 200 locks the look-defining controls (all tone sliders but exposure,
  presence, HSL, grading, glow, mask tone sliders) and shows a warm grainy panel; grain
  starts at 42 with color 0.
- **Panel:** sections separated by rules, no headers, nothing collapses; main and
  secondary sliders styled differently; fine wheel steps over the number, coarse over the
  track; WB eyedropper icon, Custom WB not selectable; Alt views (clipping, luminance,
  sharpening mask, HSL range, mask).
- **Export:** dialog behind a top-bar button, JPEG 4:2:0 by default (progressive,
  optimized), file-size estimate.
- **Branding:** lion-of-light logo (`tools/gen_logo.py`, `assets/`), Manrope and Marcellus
  fonts (OFL), Phosphor icons, less text (no render time, no status bar).

## Known issues / next technical work

- **Full-quality preview cost.** At fit, a full-quality render processes the whole sensor
  (≈ 17 s for 24 MP on lavapipe, a fraction of a second on a real GPU). It runs one
  1024 px tile per frame in the background, so the UI stays responsive; a quick render is
  shown meanwhile.
- **Monitor profile** is detected once at start, for the primary monitor. Moving the
  window to another monitor is not followed. Wayland has no `_ICC_PROFILE`; colord covers
  GNOME/KDE there if `colormgr` is installed. Only matrix/TRC profiles are used (LUT
  profiles fall back to sRGB, with a message).
- **Alt on Windows** may also activate the window menu loop; not verified on Windows.
- **GPU error counter is global.** An export compares `Gpu::errors` before and after, so
  an error in the preview or the size estimate during an export fails that export (and
  `read_buffer` waits for all queued GPU work, so the histogram can stall during an
  export). Per-submission tracking would fix both.
- **Wheel step under xdotool** was two steps per click in the headless tests (likely a
  doubled X11 event); a real wheel should give one. Unverified on real hardware.
- **Filmstrip thumbnails** are the camera's embedded previews: edits and crops don't show.
- **Thumbnails are never evicted**, about 270 KB each. Thumbnail workers decode the full
  embedded JPEG; they could use the small EXIF thumbnail first.
- **Un-rejecting sets the rating to 0.** Earlier stars are lost, which matches Lightroom's
  behaviour.
- **NEF + JPEG pairs.** A sidecar path is `<stem>.xmp2`, so `A.NEF` and `A.DNG` would share
  one. Rejecting moves only the raw and its sidecar, not a paired JPEG.
- **No GPU tests.** A CPU reference oracle for a few passes would help; LightCraft does
  this.
- **Clippy** has 6 style lints (too_many_arguments and the like), none of them real
  problems.

## Proposed extras (awaiting the owner's decision; don't build without a yes)

- before/after view
- DCP camera profiles (Adobe Standard-like looks)
- X-Trans demosaic for Fujifilm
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
- **Session 2 choices made without asking** (the owner was away; revisit if wrong):
  - Sidecar name `<stem>.xmp2`; crop in `ljos:` fields, not `crs:` (Lightroom would then
    apply a crop Ljós computed differently).
  - Reset also turns off sharpening, NR and lens corrections (camera default = nothing
    applied); Auto and Gold 200 turn on lens + CA correction, sharpening 40 and auto NR.
  - Gold 200 also sets auto exposure (metering only; the film curve does the tones).
  - Presets and paste keep the crop and rotation; presets also keep masks.
  - Grain stays at the film's 42 when re-applying Gold 200; double-click resets to it.
  - Gold 200 zeroes the mask adjustments it locks (keeps mask exposure and WB).
  - Paste keeps the target's lens choice. The first `.xmp2` of a photo with an Adobe
    `.xmp` starts from its edits and rating (the `.xmp` itself is never written).
  - Auto white balance: near-neutral pixel average, tint within ±15 of the camera's
    (plain grey world turned foliage scenes magenta).

## History

Session 2 on `claude/trusting-wozniak-vaggpo`: 61d29e1 (tiled rendering, xmp2, presets,
display ICC, orientations, logo and fonts) and the app rewrite after it.

Session 1 commits on `claude/exciting-bardeen-o1kzn9`:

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
