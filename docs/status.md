# Status

Update this file at the end of every session: what changed, what's open, and what the
owner decided.

## Done (session 1, 2026-12)

Every requirement in requirements.md is implemented and visually verified on the four
sample raws.

- **Import and library**
  - Open files or folders; filmstrip with embedded-preview thumbnails.
  - ←/→ to navigate; X or right-click to mark rejected.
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
  secondary sliders styled differently; the mouse wheel only scrolls the panel (never
  edits a slider); WB eyedropper icon, Custom WB not selectable; Alt views (clipping, luminance,
  sharpening mask, HSL range, mask).
- **Export:** dialog behind a top-bar button, JPEG 4:2:0 by default (progressive,
  optimized), file-size estimate.
- **Branding:** lion logo (`assets/logo.svg`, icons from `tools/gen_icons.py`), Manrope and Marcellus
  fonts (OFL), Phosphor icons, less text (no render time, no status bar).

## Done (session 4, 2026-12)

Requested by the owner (requirements.md, fourth session):

- **Top bar.** Crop, straighten, quarter turns, aspect and crop reset sit in the middle,
  then the mask group: add radial, add linear, one chip per mask (past six, a menu). The
  monitor icon is gone (the detected profile is logged).
- **Crop and straighten rewritten** by an independent agent that never saw the old code
  (`src/crop.rs`, `src/app/crop_tool.rs`). The crop stays upright and the photo turns
  under it as a textured mesh, so turning needs no render. Every drag is a closed-form
  function of the press state and the current pointer, so slow frames don't change the
  result. Resize cursors on the handles, a rotation knob above the top edge, a fine grid
  while turning. Straighten mode (S): fine grid, a line drawn on the photo is made
  level, and an angle dial below the photo (0.04° per px, Shift 0.004°, double-click 0).
- **Masks.** A selected mask replaces the controls panel with its own controls (back
  arrow, on/off, show, delete). Mask handles show move or resize cursors.
- **Panel.** Fixed at 340 px, so nothing can widen it; the value boxes got wider, so
  "−45.00°" or "50000 K" fit. Double-click on a slider's track or name resets it.
  "White balance" and "Lens" are written out; "Lens corrections" and "Remove chromatic
  aberration" checkboxes. Daylight (CIE D55) and Tungsten (CIE A) white balance.
- **Pickers.** The white balance eyedropper takes a click or a rectangle. A new HSL
  eyedropper makes a point from the colors inside a rectangle (docs/architecture.md).
- **Preview.** The histogram has its own small render of the whole frame, updated on
  every edit at any zoom, and never changes after the full-quality refinement. The
  whole-frame layer stays under the zoomed view, so zooming out shows the photo at once.
- **Gold 200.** Panel background (33, 29, 25) with grain at a third of its old opacity;
  grain starts at 28.
- **Library.** No filmstrip, panel or tools without a photo. The vertical wheel scrolls
  the bottom filmstrip.
- **Export** is a panel in place of the controls. If a file with the export's name
  exists, a prompt lists it: Replace (atomic, temp file then rename), Keep both (free
  name) or Cancel. Opened paths are made absolute.
- **Windows.** GUI subsystem (no console); `ljos render` and `ljos settings` attach to
  the terminal they're run from. `build.rs` embeds `assets/ljos.ico` (from the logo).

## Done (session 5, 2026-12)

Requested by the owner (requirements.md, fifth session):

- **Gold 200** starts at the measured grain: amount 53, color 100 (still editable). Its
  free controls (white balance, exposure, sharpening and noise, vignette and grain, lens)
  come first; below a rule with a lock come the locked ones. Clicking the lock frees
  them all (also in the mask panel) until the next preset or photo. Editing one of them
  shows "Custom".
- **Sliders** are relative: pressing anywhere on the track starts from the current
  value, the pointer hides, and each raw mouse count (`Event::MouseMoved`, the OS's
  unaccelerated motion; pointer px as a fallback) is one step. On release the pointer
  is put back on the handle (not possible on Wayland). The value box is only clicked to
  type.
- **No slider lag.** The histogram readback no longer blocks the UI thread (async
  mapping), and preview tiles are submitted one at a time with an 8 ms wait budget per
  frame (docs/architecture.md). On lavapipe, a drag of 50 counts in 1 s showed the right
  value within a frame of the last move.
- **Vignette** 0–100, dark only (positives from older sidecars are ignored).
- **Lens:** the distortion and vignetting amount sliders are gone (always 100 %; the
  `crs:` scales are written as 100); the two checkboxes sit below the lens menu.
- **Panel order:** white balance, tone, presence, detail, effects, grading, HSL, lens.

## Done (session 6, 2026-12)

- **White balance:** CIE D50, D65 and D75 join Tungsten (A) and Daylight (D55); xy from
  CIE 15:2004 (2°). Left out: ISO 7589 studio tungsten (its chromaticity is behind the
  standard's paywall, unverified), CIE fluorescent and LED illuminants (exact
  definitions, but real lamps of each kind differ a lot).
- **Tone sliders** (exposure, contrast, highlights, shadows, whites, blacks, in the
  panel and in masks) drag at the temperature's pace: the whole range in about 6400
  counts. Contrast to blacks show one decimal; `crs:` gets them rounded to integers
  (Lightroom's format), `ljos:Settings` keeps the decimals.
- **The film lock** is saved in the sidecar (`Settings::film_unlocked`); it isn't part
  of the look, so opening it doesn't make the preset "Custom".
- **Filmstrip** resizable: 70–260 px tall at the bottom, 100–360 px wide on the left;
  the sizes are kept in the preferences.
- **Top bar:** when the centered tools would touch the side groups, they move to a
  second row. The window's minimum size is 900 × 600.
- **Panel width** follows its widest row and nothing is truncated (a lens name had pushed
  every row past the left edge). Slider tracks are 75 % of their old length (112 px);
  labels share a column as wide as the longest. A lens name much longer than the slider
  rows is shortened (maker, brand words and bracketed codes dropped).
- **Top bar:** no logo or wordmark; on the right, the monitor profile's name (from its
  ICC description), or a discreet warning with "sRGB" when none was found or it can't
  be used.
- **Fixes:** a panel-fit deadlock (black window), the first slider drag being lost
  (slider ids shifted when "Custom" appeared above them; ids are now stable), and the
  secondary slider indent.
- **Headless testing:** `tools/ui.sh` drives the GUI by widget name from a map Ljós writes
  with `LJOS_UI_DUMP`, and waits for renders (`render idle`). It replaces
  `tools/run_ui.sh`. `LJOS_POINTER_DRAG=1` makes slider drags count pointer motion,
  because Xvfb drops raw motion. Guide and subagent brief: docs/testing.md.

## Done (session 7, 2026-12)

- **Lens menu** is as wide as a slider row and never sets the panel's width. A longer
  name fades out over its last 24 px (glyph vertex alpha, `widgets::faded_text`); the
  tooltip has it whole. With Auto, the menu reads "Auto" and a grey line under it names
  the detected lens (or why there is no profile). The name shortening is gone.
- **White balance:** one Daylight (D55); D50, D65 and D75 are gone from the menu (old
  sidecars read them as Custom with the same white). New: Fluorescent (CIE FL11),
  Warm white LED (LED-B2), Cool white LED (LED-B3), Sodium lamp (HP1). Values and
  sources in docs/color-and-tone.md. The temperature slider starts at 1900 K.
- **Export** is a modal window centered over the darkened app: an X or Esc closes it,
  a click outside does nothing, and no shortcut works behind it. This replaces the
  panel that closed for good after choosing PNG or TIFF.
- **Export and move:** when some photos are rejected, the export window has a box
  stating "N photos exported" and "M rejected moved into the Rejected folder", a line
  saying nothing is deleted, and an "Export and move" button. The move happens when
  the export starts (after the Replace / Keep both prompt, if any).

## Done (session 8, 2026-12)

- **Camera orientation** for every format. rawler 0.8 sets `RawImage::orientation`
  only for DNG, so NEF, CR2, ARW and the rest showed sideways; the EXIF tag is read
  instead (`raw::camera_orientation`).
  - Sidecars written before this have no `geometry.exif_orientation`. `xmp::read`
    converts them (`Settings::upgrade_orientation`):
    - a photo already turned upright by hand keeps its view (its quarter turns
      become 0);
    - otherwise the photo turns upright, and its crop and masks turn with it.
- **Auto exposure** is a percentile estimate with highlight protection
  (docs/color-and-tone.md, "Auto"). The center-weighted median sets the mid-tones;
  bright areas of 2 % of the frame or more are kept under raw clip, on a coarse grid
  that dilutes small lights. The sun, lamps and areas clipped in the raw never set
  the exposure. Night scenes are darker (lux from EXIF). Checked against the
  previous Auto on 14 PlayRaw scenes (`tools/fetch_samples.sh <dir> hard`,
  docs/testing.md) and the four samples.
- `ljos render --preset auto|reset|gold200` applies a preset and prints the sliders.

## Done (session 9, 2026-12)

- **Export window** covers 95 % of the app: the controls on the right, and on the
  left a preview of the file as saved (rendered at export size, encoded, decoded and
  converted to the monitor), with Fit, 100 %, wheel zoom and drag. Its filmstrip picks
  the photo the preview shows, at the bottom or on the left (follows the main
  filmstrip until switched in the window). The exact file size of that photo replaces
  the estimate.
- **JPEG options:** quality 1–100 (default 90, 4 mouse counts per step), "Optimized
  color" (4:2:0, default) or "Full color" (4:4:4), "Baseline" (default) or
  "Progressive". No ProPhoto RGB for JPEG. The ICC profile is v4 (moxcms), the
  resolution 300 ppi (JFIF and EXIF).
- **Size:** long and short edge boxes, linked by the photo's shape, capped at the full
  size.
- **File names:** a template with `{name}`, `{date}`, `{time}`, `{n}`, a + menu to add
  them and an example below; names that collide within a batch get -2, -3, ….
- **EXIF:** every field rawler reads from the raw goes into JPEG and PNG exports,
  GPS included.
- **Filmstrip** (`app/strip.rs`, shared): its scroll position is kept in thumbnails,
  so resizing it leaves the first visible thumbnail in place.
- `ljos render` takes `--progressive` and `--full-color`.
- **Checked on the owner's machine** (session 10):
  - Windows build (MSVC, NASM for mozjpeg-sys): no warnings, 61 tests pass. Exports
    are baseline JPEG with ICC v4.3, 300 ppi, and EXIF with camera, lens, exposure,
    dates and the raw's GPS block. On the GPU (RTX 3060), a 24 MP export takes 6 s and
    a 45 MP one (D850) 11 s, with a 0.9 GB peak. The old `mozjpeg` crate failed on 4 of
    18 renders on Windows ("JPEG encoder failed"). `mozjpeg-sys` through `jpeg.rs`
    never did.
  - Auto, percentile against the previous version (scene-aware), on the 14 hard scenes and the four
    samples. It is better or equal on all of them. Sunlit areas (s2_golden, w1_museum,
    w2_hdr) keep detail, with fewer clipped pixels than before. The night scenes still
    read as night. lossless_compressed_14_bit, at +0.46 EV, clips only specular
    highlights (0.64 % of pixels against 0.59 % before). The shaded parts of w2_hdr
    and u3_monaco are dark (median 45–61 of 255), which Shadows lifts. Constants
    unchanged.
  - The export window in the headless GUI (WSL, Xvfb), at interface zoom 1 and at
    1.25 with scale factor 1.5. Fixed as a result:
    - its combo and + menu popups opened under the window after any click in it;
    - typing in an edge box rewrote it while typing;
    - the export filmstrip took the main strip's size, which could crush the
      preview (it now takes at most a fifth of the window);
    - the main filmstrip reused one side's size on the other (one panel id for both);
    - a long name template was clipped;
    - the size line showed the previous photo's or format's numbers while busy;
    - the edge rows vanished while a photo loaded;
    - cancelling waited for the current photo to finish;
    - Esc closed the window instead of an open popup.

## Done (session 10, 2026-12)

- **Photo states** (`library.rs`): to do, done, rejected, given by the folder: the
  library folder, `ljos-done/`, `ljos-rejected/`. V and X (or the two buttons at the
  top left) toggle them for the current photo or the selection, moving the raw and its
  sidecars at once; right-click rejects. Opening a folder reads the two subfolders;
  opening one of them opens its library folder. Exports without a chosen folder go to
  the library folder, not into a state subfolder.
- **Files moved by hand:** the library is rescanned every 2 s on a background thread.
  A photo found under another state or folder keeps its edits, undo history and
  thumbnail; new files are added; a missing one leaves (if it was the photo being
  edited, its unsaved edits are dropped, with a message). Scans sent before one of
  Ljós's own moves are ignored.
- **No freeze on open:** the folder scan runs on that thread, with a spinner in the
  canvas; no sidecar is read to list photos.
- **Filmstrip header:** filter chips with counts (All, To do, Done, Rejected), "k of n
  selected", a menu applying Reset, Auto or Kodak Gold 200 to every photo shown
  (rejected ones left out unless only they are shown), and the batch's progress.
- **Selection:** Ctrl+click, Shift+click (range from the current photo), Ctrl+A. The
  presets, paste, marks and export act on it.
- **Batches** (`app/batch.rs`): after a confirmation, one photo at a time in the
  background (Auto and Gold 200 decode each raw to measure it; Reset and paste only
  rewrite sidecars). Each photo's undo history gets its old settings.
- **Export:** "This photo", "k selected" and "n marked done"; a note says how many are still
  to do or rejected. The move-on-export box is gone.
- **Drags** (sliders, crop, pan) confine the pointer to the window
  (`CursorGrab::Confined`).
- **Crop and straighten:** a drawn rotation cursor (no system has one); the fine grid
  has a fixed number of cells along the long side whatever the size; the straighten
  ruler is at the top.
- **Histogram clipping indicators:** triangles in its top corners, lit in the colors of
  the channels at 0 or 255; a click (or J for both) shows clipped shadows blue and
  highlights red on the photo (overlay 7 in `pipeline.wgsl`).
- **Top bar:** the move-rejected button is gone (it was the unclear third icon); the
  right group is Export, interface size, filmstrip side, then the monitor profile.
- The edited dot on thumbnails is gone.
- **Testing** is light by default (CLAUDE.md); this session: unit tests and a smoke
  start.
- **Choices made:** the state is the folder alone (`xmp:Rating` −1 from older sidecars
  is ignored; a photo rejected by an earlier version, still in the folder, shows as to
  do, and old `Rejected/` folders are not read); a name taken in the destination gets
  `-1`; the filter resets to All when a library opens.

## Done (session 11, 2026-12)

- **Perspective** (P, or the button after Straighten): draw guides on the photo as
  shot; two or more that should be vertical, horizontal, or both, correct it
  (`src/perspective.rs`). The correction turns a virtual camera (K·R·K⁻¹, focal length
  from EXIF and lensfun's crop factor), so proportions stay right; with both kinds, a
  small shear makes the horizontals exact too. The largest rectangle of the photo's
  shape inside the result becomes the frame (no empty corners), and the crop works
  inside it. A guide is vertical or horizontal by its angle; a kind with one guide is
  drawn faint and unused. Ends and lines drag; a double-click or Delete removes one;
  the reset button removes them all while the tool is open, and keeps them otherwise.
  Guides are stored in sensor coordinates (`Geometry::guides`), so quarter turns leave
  them alone.
- **Speckles** (detail section, 0–100, default 0): a pass on the raw mosaic before RCD.
  ROAD (Garnett et al. 2005) over the 8 same-color neighbors at distance 2, against the
  neighbors' spread or the read noise, whichever is larger; a pixel above or below 7 of
  its 8 neighbors moves to their median. The slider sets the threshold from outliers of
  12 σ down to 2.5 σ. A change demosaics the photo again (`Source::with_speckles`, a
  background thread in the app; the raw samples stay on the GPU, 2 B/px). On
  DSC_1018.NEF (D3200, night, full resolution, no NR): pixels more than 80 levels above
  their 5 × 5 median went from 6122 to 1990 at 50 and 176 at 100, the mean unchanged.
- **Shadow cast** (detail section, 0–100, default 0): removes the bias of noise clipped
  at black (docs/color-and-tone.md, "Shadow cast"). The D3200 writes black level 0, so
  the camera clips its noise at zero and the shadows' mean rises; the white balance
  gains raise red and blue more than green, hence magenta. On DSC_1018.NEF at 100, the
  darkest 60 % of the frame went from R−G +8.5, B−G +5.0 to −0.75, −0.75 (of 255).
  Cameras with a positive black level get the same correction, since Ljós clips at
  black before demosaicing.
- Presets: Reset turns Speckles and Shadow cast off; Auto and Gold 200 keep them.
- **Testing:** unit tests (perspective math, presets), CLI renders of DSC_1018.NEF, and
  a headless smoke run (tool shortcut, a guide drawn and saved, both sliders, rows
  inside the panel at zoom 1 and at 1.25 with scale 1.5, from the widget map). No
  screenshots were looked at.

## Done (session 12, 2026-12)

- **Crop and straighten:** the fine grid while turning has 24 cells along the long side
  (was 16). In the crop tool only the knob turns the photo, with the rotation cursor
  over it; a press outside the box does nothing.
- **Perspective:** a photo without guides opens the tool with four dashed example lines
  (two vertical, two horizontal, upright, so they change nothing). They live in the app
  (`guide_hints`), not in the settings: dragging one makes it a guide, drawing a new
  line replaces an example of its kind, and Delete or a double-click removes one. The
  reset button brings them back. Vertical guides are blue, horizontal ones orange. The
  tool no longer dims the cut parts or draws the corrected frame; the correction and
  its crop show when it closes.
- **Filmstrip** on the left by default (`Prefs::filmstrip_left`); saved preferences
  keep their side.
- **Reframe marks:** `Geometry::cropped`, `straightened`, `perspective_used` and
  `reframed` (settings.rs). Thumbnails of photos with any of the three get a badge (the
  crop glyph with a turn arrow, bottom left; Phosphor has no crop-and-rotate icon),
  read from the sidecar by the thumbnail threads and kept current for the open photo.
  The Crop, Straighten and Perspective buttons get a faint accent line under the icon
  when the open photo uses that tool (`widgets::tool_toggle`). A crop counts when it is
  smaller than, or off the center of, what the angle alone leaves.
- **Geometry reset** (top bar) clears the crop, the angle and the perspective guides,
  in every tool.
- **Crop knob fix:** the knob hides the system cursor to draw the rotation one, and
  Windows pins a hidden cursor that is confined to the window at the window's center,
  so the drag jumped there. The pointer is no longer confined during a knob drag
  (`CropTool::hides_cursor`); sliders hide it too but read raw mouse motion.
- **Selection count** above the filmstrip only shows with more than one photo
  selected.
- **Clipping display** (histogram corners): when on, that half of the histogram's
  border lights up in the overlay's color (left blue for shadows, right red for
  highlights), with a soft inner glow, fading out toward the top and bottom centers;
  with both on, the halves meet as one frame. No words and nothing over the curves
  (`widgets::half_border`). Before, only a thin white outline, the same as hover, showed
  it.
- **Testing:** unit tests (crop tool: a drag outside the box changes nothing; geometry
  marks), and a headless smoke run: the four example lines appear, dragging one end
  saves only that guide, the filmstrip starts on the left. No screenshots were looked
  at.

## Done (session 13, 2026-12)

- **Faster exports.** A 24 MP photo (D3200, RTX 3060, 12 threads), file encoding and
  writing only:
  - JPEG baseline 1.4 s → 0.36 s: mozjpeg on all cores (strips joined losslessly,
    `jpeg::join`), same quality and size within 0.05 dB and 0.1 %; dithering in
    parallel (0.31 s → 0.04 s). Progressive 1.8 s → 1.2 s (its scan search runs once,
    on one core).
  - TIFF 4.1 s → 0.55 s, PNG 4.6 s → 1.1 s, both about 1 % smaller (`lossless.rs`).
  - Exporting the photo in the preview writes the file the preview already encoded.
  - Photoshop is still somewhat faster at JPEG: its encoder doesn't run mozjpeg's
    trellis quantization, which is most of the encode time and makes smaller files at
    the same quality.
- **Lossless compression:** TIFF "ZIP" (Deflate with predictor, default) or "None";
  PNG always compressed (no reader needs it uncompressed). LZW left out: on 16-bit
  photos it is often larger than none. Kept "None" for TIFF because Microsoft doesn't
  document Deflate TIFF in Windows' decoder and Lightroom Classic 15.3–15.4 fail on
  16-bit Deflate TIFFs (Adobe bug, fixed in 15.5). `ljos render --uncompressed`.
- **Export presets:** Digital (JPEG 90, 4:2:0, baseline, sRGB), Print (TIFF 16 ZIP
  or JPEG 100 4:4:4 baseline; Adobe RGB or sRGB), Editing (TIFF 16 ZIP, ProPhoto) and
  Custom, which has every option and starts from Digital's. The presets export at full
  size; only Custom changes the size (one row: long and short edge, typed in px). The
  folder and name are editable in every preset. Preferences saved before presets
  open in Custom (`export::Preset`).
- **Recommended settings** (the reset icon in the export window's header): the
  preset's recommended options in the current format, full size, in the photo folder,
  under the raw's name. The preset and the format stay.
- **Export panel redone:** every choice is a segmented control, every row shares one
  label column, Quality is the editing panel's track.
- **Top bar evened out:** every icon button is one 26 px square (no frame at rest),
  groups are split by the same thin line, and the zoom percentage has a fixed width.
- **Top bar never half wrapped:** the bar's height and its layout used two different
  widths (with and without the panel's margins), so in a 16 px band it was one row
  tall with two rows inside. One decision per frame now sets both.
- **No stale edits after zooming:** leaving Fit moved the old whole-frame layer on top
  (an older edit showed until the new render landed), and the layer underneath kept
  an older edit around the zoomed render until the full-quality pass ended. Layers now
  carry a content epoch, only the newest content is drawn, the stale layer is
  dropped, and the layer underneath is refreshed right after each edit, before the
  full-quality pass. Zooming out before it is ready shows the older whole photo under
  the newest render (never a lone rectangle), dimmed with a spinner after 0.2 s.
- **Thumbnails on screen first:** the filmstrip reports the visible photos still
  without a thumbnail and they jump the queue (`ThumbWorkers::prioritize_all`).
- **Export preview dims** (fading over 0.15 s) while a new version is made, with the
  spinner.
- **Export names:** the default folder is "Photo folder" (the folder the photos were
  opened from, also for those in `ljos-done`/`ljos-rejected`); the batch button reads
  "n marked done".
- **Scroll bars never over the controls:** solid scroll bars (egui's floating ones were
  drawn over the content and widened on hover); the panels and filmstrips leave
  their room (`widgets::bar_room`). A setting shows them always, at full width (the
  default), or never (the wheel still scrolls, and the room goes to the content).
- **Interface menu** (gear icon, top right): Larger interface, Horizontal filmstrip
  and Show scroll bars, as checkboxes; it replaces two top-bar icons.
- **Minimum window size, measured:** the top bar on two rows, the controls panel and
  filmstrip at their widths beside a 240-point photo area, and the export window's
  controls beside its preview (`min_window`, sent whenever it changes; at least
  640 × 480 points, interface zoom included). Without a window manager (Xvfb) nothing
  enforces it, so the headless run can't check it.
- **Adobe RGB and ProPhoto output fixed** (exports and preview, broken before this
  session too): moxcms inverts a pure-gamma curve as a one-entry table, so the
  encoding went white above 2 % linear. Ljós now inverts the curve itself, and the
  encoding LUT is sampled in linear^(1/4), exact to 0.1 of a 16-bit level near black.
  Monitor profiles with a pure gamma were affected the same way.
- **No lag when the export window opens:** the preview starts after the opening
  animation, and at fit only a monitor-sized layer is uploaded (the full-size tiles
  only from 100 %).
- **Export preview as sharp as the editor:** below 100 % it was the full file shrunk
  by the GPU's mipmaps (trilinear, which aliases and looks crisper). It is now
  downscaled like the editor's view (Lanczos-3 in linear light) and drawn pixel for
  pixel. The editor's view is now drawn pixel for pixel too: its frame could be up to
  a pixel larger than its render, which softened part of the photo by up to half a
  pixel.
- **Soft proof on white** (top right, next to Export): a white canvas, and the photo
  zoomed out inside a white border (6 % of the canvas's shorter side). The wheel goes
  down to that border, Fit fills the canvas as before, and a new photo or Z returns to
  the border while the proof is on.
- **To check:** Deflate TIFF in Windows Photos.

## Done (session 14, 2026-12)

- **Start screen:** "Open a folder" and "Open raw files" in the middle of the window,
  and below them what was opened before, newest first (10 entries, kept in the
  preferences). Files opened together are one entry. An entry whose folder or photos
  are gone shows "Not found" and opens nothing; a photo moved to `ljos-done/` or
  `ljos-rejected/` since still counts. The × on a row removes it. No logo.
- **Crop and straighten no longer flicker** while a slider moves: the last render with
  the same frame stays on screen until the new one is ready (it waited behind a
  spinner).
- **Export window stays responsive while it works:** the export and its preview sent
  every tile to the GPU at once, so the window's own frames waited behind the whole
  render; now one tile at a time, as in the editor. Their CPU work (decode, encode,
  downscale) and batch presets run on all cores but one (`ljos::in_background`).
  Not measured on the MacBook Air M1 that showed it.
- **New logo** (the lion in profile, flat, mane in yellows): `assets/logo.svg`, the
  window icon, `ljos.ico`, the installer icons, the site's favicon and the MSIX tiles.
  The old generator and the drafts are gone.

## Known issues / next technical work

- **Speckles on lavapipe:** demosaicing a 24 MP photo again takes seconds there, and
  the UI can lose keystrokes meanwhile (one typed value was lost in the headless run).
  On a GPU it is a fraction of a second. Linear DNGs (three samples per pixel) are not
  filtered.
- **Perspective without EXIF focal length** (or a camera missing from lensfun): the
  focal length comes from two finite vanishing points when both kinds of guide are
  drawn, else it is taken as the image diagonal. Proportions may then be off; the
  guides still come out straight.
- **Perspective and lens corrections:** the guides are drawn on the lens-corrected
  photo; turning lens corrections on or off afterwards moves them slightly.
- **Perspective is not written to `crs:`** (Lightroom's Upright guides use another
  model), so Lightroom doesn't see it.


- **Maker notes** don't pass to exports: rawler doesn't read them as a block. TIFF
  exports get only Make, Model and DateTime.
- **Export preview of a large photo** holds the 16-bit render, the decoded file and
  its textures: about 30 B/px (720 MB for 24 MP) while the window is open. With a
  45 MP D850 on lavapipe, Ljós peaked at 2.4 GB, which includes lavapipe's "GPU" memory.
  The preview took 14 s there. A quality change encodes again without a render
  (7–11 s for 45 MP).
- **File names with `{date}` or `{time}`** read each photo's EXIF when the export
  starts, on the UI thread: a short pause for hundreds of photos.

- **Auto without EXIF exposure data** (a manual lens with no f-number, as in
  `n3_rain.CR2` and `n4_sodium.CR2`) can't estimate lux, so a night scene is metered
  as a day one, except for the low-key darkening.
- **Auto white balance under sodium light** turns the scene blue (`n4_sodium.CR2`):
  the near-neutral search has almost no neutral pixels under a near-monochromatic
  lamp. Choosing the Sodium lamp preset by hand works.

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
- **Filmstrip thumbnails** are the camera's embedded previews: edits and crops don't show.
- **Thumbnails are never evicted**, about 270 KB each. Thumbnail workers decode the full
  embedded JPEG; they could use the small EXIF thumbnail first.
- **Not checked in the running GUI** (session 10, light testing): the filmstrip
  header at the narrowest left filmstrip and at interface zoom 1.25, the confirmation
  window, the rotation cursor, the clipping overlay, and `CursorGrab::Confined` on
  Windows. The next thorough test pass should cover them.
- **NEF + JPEG pairs.** A sidecar path is `<stem>.xmp2`, so `A.NEF` and `A.DNG` would share
  one. Marking moves only the raw and its sidecars, not a paired JPEG.
- **No GPU tests.** A CPU reference oracle for a few passes would help; LightCraft does
  this.
- **Clippy** has 22 style lints (constant `chunks_exact` sizes, casts to the same
  type, too_many_arguments and the like), none of them real problems.

## Proposed extras (awaiting the owner's decision; don't build without a yes)

- before/after view
- DCP camera profiles (Adobe Standard-like looks)
- X-Trans demosaic for Fujifilm
- writing crop/orientation to `crs:`/`tiff:Orientation`, so Lightroom sees the crop
- moving paired JPEGs along with rejected raws
- MSIX: file type associations for raw files (Open with Ljós) and an app execution alias,
  so `ljos render` works from a terminal when installed from the Store

## Questions for the owner

- jpegli isn't used: at Optimized color (the default) its files are 20 % larger than
  mozjpeg's at equal quality. At Full color they are 20 % smaller. Use jpegli for
  Full color only? That adds a CMake and C++ build of libjxl, untested on MSVC.
- The resolution tag is 300 ppi. Keep it, or 240 like Lightroom?

## Decisions log

- **Session 12 choices** (revisit if wrong):
  - The perspective tool's example lines aren't saved until moved, so opening the tool
    edits nothing; a moved example line keeps the others as examples.
  - The filmstrip badge treats a perspective with fewer than two guides of a kind, or
    with only upright guides, as unused, like the renderer.

- **Session 11 choices** (revisit if wrong):
  - Perspective fills the frame with the largest rectangle of the photo's shape, as
    Camera Raw's Constrain Crop does; there are no Scale, Aspect or Offset sliders.
  - The crop is kept in the corrected frame when guides change.
  - Read noise is measured at load from blocks near black (quantiles above the clip),
    per color. Shadow cast at 100 is the full model correction, not a tuned value.
  - Speckles and Shadow cast are kept by Auto and Gold 200 (they describe the photo's
    sensor, like the lens choice) and turned off by Reset.
  - Speckles at 100 stops at outliers of 2.5 σ; lower would start smoothing ordinary
    noise.

- **GPLv3.** Required by using spektrafilm for Gold 200 (owner's choice: "Datasheet
  simulation").
- **ACR3 default curve** from the DNG SDK instead of a fitted parametric curve (the fit was
  poor).
- **Working space** is linear ProPhoto D50, matching Lightroom.
- **Sidecars.** The full state goes into `ljos:Settings` JSON; `crs:` is written for
  interop, and only Ljós's own `crs:` keys are ever replaced.
- **Glow** moved from a display-referred screen blend to scene-linear halation, calibrated
  to spektrafilm.
- **Session 9 choices** (revisit if wrong):
  - mozjpeg stays, jpegli doesn't. Measured on six samples at 2400 px against
    SSIMULACRA2, at equal scores of 78–86 (geometric means): jpegli files are 20 %
    larger at 4:2:0 (the default; 5–37 % per photo) and 20 % smaller at 4:4:4.
    jpegli 4:4:4 is 4 % smaller than mozjpeg 4:2:0. jpegli also needs CMake and a
    C++ build (libjxl), untested with MSVC.
  - 300 ppi as the resolution tag; quality slider at 4 mouse counts per step.
  - The export's "This photo" is the photo in the preview.
- **Session 8 choices** (revisit if wrong):
  - Auto's constants are choices, checked on 14 hard scenes: night darkening up to
    1.5 EV, highlights at the 98th percentile of a 48-cell grid kept at 3 EV over
    grey, at most 2.5 EV of pull. The 200 lux → 0.1 lux span comes from Night Sight.
    The ±1 EV key range narrows Reinhard's ±2 EV.
  - Old sidecars: the view of a photo turned upright by hand is kept; one left
    sideways is turned upright with its crop.
- **Session 7 choices** (revisit if wrong):
  - Fluorescent is FL11 (tri-band, the common modern tube and compact bulb), not FL2
    (older cool white halophosphate).
  - LEDs: LED-B2 (2998 K) as warm white and LED-B3 (4103 K) as cool white, the two
    most common bulb ratings (3000 K, 4000 K).
  - Cloudy = D65 and Shade = D75 is a common convention, but no standard states it,
    so they're left out.
  - The export window stays open while an export runs (its progress bar is there).
- **Session 5 choices** (revisit if wrong):
  - Temperature (logarithmic) moves by a constant ratio per count, the one that is 1 K
    at 2000 K (about 2.5 K per count at 5000 K); 1 K everywhere would need ~48 000
    counts across the range.
  - The film lock state is not saved: it closes again on the next photo or preset.
- **Session 4 choices** (revisit if wrong):
  - No auto straighten. Horizon and line detectors (Hough or LSD with vanishing points,
    as in Lightroom's Upright) fail on photos without strong straight lines (portraits,
    foliage, the bench sample) and are fooled by deliberately slanted lines, so it
    misses the "extremely reliable" bar.
  - White balance presets: only CIE illuminants with exact chromaticities. Since
    session 7: Daylight (D55), Tungsten (A), Fluorescent (FL11), warm and cool white
    LED (LED-B2, LED-B3), Sodium lamp (HP1). Cloudy, Shade and Flash have no standard
    chromaticity, so they'd be approximations.
  - Single-file export on Windows: not reproduced on Linux, where it works with
    absolute and relative paths. Opened paths are now absolute and the export moved to
    the new panel; to confirm on Windows.
  - The center tool group re-centers when masks are added.
- **Session 2 choices made without asking** (the owner was away; revisit if wrong):
  - Sidecar name `<stem>.xmp2`; crop in `ljos:` fields, not `crs:` (Lightroom would then
    apply a crop Ljós computed differently).
  - Reset also turns off sharpening, NR and lens corrections (camera default = nothing
    applied); Auto and Gold 200 turn on lens + CA correction, sharpening 40 and auto NR.
  - Gold 200 also sets auto exposure (metering only; the film curve does the tones).
  - Presets and paste keep the crop and rotation; presets also keep masks.
  - Grain stays at the film's value (53 and color 100 since session 5; 28 in session 4) when re-applying Gold 200; double-click resets to it.
  - Gold 200 zeroes the mask adjustments it locks (keeps mask exposure and WB).
  - Paste keeps the target's lens choice. The first `.xmp2` of a photo with an Adobe
    `.xmp` starts from its edits and rating (the `.xmp` itself is never written).
  - Auto white balance: near-neutral pixel average, tint within ±15 of the camera's
    (plain grey world turned foliage scenes magenta).
- **Releases (branch `msix`)**: this branch builds only the Microsoft Store package; the
  installers for every system are built on `main`. `tools/build_msix.py` builds the
  release binary, renders the tile and taskbar icons from `assets/logo.svg` (resvg-py),
  fills `packaging/msix/AppxManifest.xml`, makes `resources.pri` and packs
  `target/msix/ljos-<version>-x64.msix` with the Windows SDK, plus
  `store-tile-300.png` for the listing. The package is unsigned, since the Store signs
  it, and full trust (`runFullTrust`). Its version is `Cargo.toml`'s with a fourth part
  of 0, which the Store reserves. The `MSIX` workflow runs on a tag `msix-<version>` or
  by hand, with the identity from Partner Center (Product identity) written in it, and
  publishes the package as a release with that tag. The Store listing text and
  screenshots are in `store/`. Store ID 9MWHJLJP70GZ
  (https://apps.microsoft.com/detail/9MWHJLJP70GZ).
- **Two branches:** `main` holds the app and builds the installers for every system;
  `msix` is `main` plus the Store package (its workflow, manifest and listing), and
  builds only that. The Store's MSIX is unsigned (the Store signs it), so it can't
  replace the Windows installer for downloads from GitHub.
- **README** is only the name and the website link; the website is the project's page.
  Third-party credits are in `NOTICE.md`.

## History

`git log` on `main` is the history. Session 1 built the editor and the Gold 200 profile;
session 2 added tiled rendering, `.xmp2` sidecars, presets and the UI rewrite; session 3
added the README, the website and the copy rules, and moved all work to `main`.
