# Architecture

## Data flow

```
raw file ──rawler──▶ RawData (u16 CFA, crop, black/white, WB, matrices, PhotoMeta)       raw.rs
   └─ load_source (once per photo) ──▶ Source                                             render.rs
        upload packed u16 → [speckle pass] → RCD demosaic on GPU (WB pre-multiplied)
        → rgba16f + mip chain; proxy (small CPU copy for Auto tone / auto WB), per-level
        noise estimate, read noise per color (CPU, `RawData::dark_noise`)
   └─ Source::with_speckles: the raw samples stay on the GPU; a Speckles change
        demosaics them again into a new Source (app: "developer" thread)
   └─ Renderer::begin/step (tiles) or render(settings, RenderOpts{scale, quality,
        target, output, overlay, film}, rect) ─▶ texture                                   render.rs
        display: rgba8unorm (encoded); export: rgba16uint, read back → export.rs
```

- **Two qualities** (`render::Quality`).
  - `Fast`: processed at the output scale, sampling the mip chain. Used while the user
    interacts.
  - `Full`: processed at full resolution and downscaled with a separable Lanczos-3 in
    linear light (`ds_h`, `ds_v_display` / `ds_v_export`). This is what an export of that
    size contains: detail, sharpening, noise and grain look the same at any zoom. Exports
    always use it.
- **Pixel for pixel.** Below 100 % the view renders at the zoom rounded down to 1/4096
  (`view::render_scale`) and draws the frame at exactly the render's size, on whole
  physical pixels: a frame a fraction of a pixel larger than its texture would be
  resampled bilinearly, which softens part of the photo by up to half a pixel.
- **Regions and tiles.** A render covers a rectangle of the output frame (`rect`, None =
  all). `begin` splits it into tiles of at most `Renderer::tile` px (2048, the app uses
  1024; `LJOS_TILE` overrides it for tests). Each tile is processed with a margin wide
  enough for the NR wavelets and guided filters (`margins`), its origin aligned to the
  coarsest guided-filter block, so tiles join without seams (checked: max difference
  1/65535 between 700 px tiles and one tile). Whole-frame quantities (dehaze airlight,
  glow field) come from a reduced-scale prepass in `begin`. `step` records and submits
  one tile; `render` loops it.
- **Preview** (`app/view.rs`). The view has a zoom (screen px per full-res px) and a
  center; Fit or a smooth wheel zoom about the pointer. Only the visible part (plus a
  margin) renders, at `min(zoom, 1)`: a slider move recomputes what is on screen only.
  - While interacting: a `Fast` render, started at once and run a few tiles per frame.
    Once settled (no button down, 250 ms after the last edit): a `Full` job runs one
    tile per frame and replaces it.
  - **The UI thread never waits for a render.** A tile is submitted only when the
    previous one is done on the GPU (`Job::submitted`), and the quick render may wait
    for it at most 8 ms per frame (`FRAME_BUDGET`). So at most one tile is queued
    ahead of egui's drawing and the sliders follow the mouse, while the photo updates
    at the GPU's pace. A quick render is not restarted by a content change: it is
    shown, then the next one starts from the settings of that moment.
  - Above 100 % the texture is magnified with nearest filtering.
  - A whole-frame layer at the fit scale stays underneath the detail layer at any zoom,
    so panning or zooming out never shows holes; it is refreshed as soon as the detail
    shows an edit (unless a mouse button is held), before the full-quality refinement,
    and going back to Fit reuses it at once.
    Leaving Fit moves the fit render underneath and drops the old one.
  - Content epochs (`View::epoch`): the epoch goes up whenever the content key
    changes, and each layer keeps the epoch it was rendered for. Only the layers
    showing the newest content kept are drawn, so an older edit never shows next to
    or over a newer one, as long as the newest content covers the visible part. When it
    doesn't (zoomed out right after an edit), the older whole frame fills in underneath,
    never a lone rectangle, and after 0.2 s the photo dims with a spinner until the new
    render covers it (`View::partial_since`).
  - View-only changes (zoom, pan, resize) wait until the view stops moving for 140 ms;
    the old layers are drawn scaled meanwhile.
  - The histogram is computed on the GPU (`histo`, 4 × 256 bins) from its own `Fast`
    render of the whole cropped frame, 512 px on the long edge, made whenever the
    settings change. It doesn't depend on the zoom or on the full-quality refinement,
    so it follows every edit and never jumps afterwards. Its buffer is mapped
    asynchronously and read when ready; the next one starts then.
  - While crop or straighten is active, the preview renders the full, uncropped,
    unrotated frame; `app/crop_tool.rs` draws it turned as a textured mesh, so turning
    needs no render.
- **Same code for preview and export.** Export runs the same pipeline at export scale in a
  background thread with its own `Renderer`, and settings are read from the sidecar.
  Spatial parameters are fractions of the long edge or full-resolution px × scale, and
  the noise-reduction levels are offset by `log2(1/scale)` for `Fast` renders.

## GPU pipeline (`src/shaders/pipeline.wgsl`, orchestrated by `Renderer::render`)

The stages follow the Lightroom/ACR order. The numbers match the section comments in the
shader.

1. **`resample`.**
   - Geometry: straighten/crop affine into the frame, perspective homography from the
     frame into the oriented photo (`render::perspective`, mip level from its local
     scale), orientation and quarter turns.
   - Lens corrections from lensfun: distortion, TCA, vignetting.
   - Sampling: Catmull-Rom, or trilinear from the mip chain when downscaling.
   - Shadow cast: the bias of noise clipped at black is removed per channel, from the
     local mean (mip level 4) and the read noise.
   - Color: white-balance gains with a neutral highlight clip (`wb_split`), then the camera
     matrix into linear ProPhoto.
2. **Noise reduction** (`nr_fwd`, `nr_level`, `nr_stats`, `nr_inv`).
   - Edge-avoiding à-trous wavelets in a variance-stabilized YCoCg space, with Wiener-like
     shrinkage driven by the noise table measured at load.
   - Luma uses 5 levels; chroma uses 8 levels, so the large chroma blobs get removed.
3. **Guided filters** (`gf_prep`, `box_*`), fast variant at a reduced level on log
   luminance.
   - They provide the base layers for local tone, clarity, texture, and the dehaze dark
     channel.
   - Dehaze airlight comes from `downscale` + `dehaze_air`.
4. **Glow source.** Halation is computed in the whole-frame prepass from scene-linear
   light, at the largest half-scale step where σ < 3 px: `glow_weigh`, then
   `gblur_h`/`gblur_v_acc` (3 bounces). Tiles sample it at their frame position.
5. **`tone`**, in this order:
   - glow/halation blend (energy-conserving),
   - dehaze,
   - exposure,
   - highlights/shadows/whites/blacks on the base layer,
   - clarity and texture,
   - then either the global tone LUT (hue-preserving RGBTone) or, when a film profile is
     selected, the film 3D LUT.

   Local mask adjustments are evaluated per pixel with `local_at(p)`.
6. **`color`.**
   - HSL control points: gaussians in an OkLab-based h/s/l space.
   - Three color grading wheels (OkLab).
   - Local saturation from masks.
7. **`sharpen`.** Unsharp mask on perceptual luminance, with a halo limit and edge masking.
8. **`finish_display` / `finish_export`.**
   - Post-crop vignette and film grain (multiplicative, in linear light).
   - Overlays (`RenderOpts::overlay`): 1 mask, 2 HSL point range, 3 highlight clipping,
     4 shadow clipping, 5 luminance, 6 sharpening edge mask (the Alt views).
   - Output matrix with a gamut fit, then TRC encoding through a LUT built from the ICC
     profile: 4096 entries spaced evenly in the fourth root of linear light, so a
     pure gamma (Adobe RGB, ProPhoto), infinitely steep at black, interpolates within
     0.1 of a 16-bit level (`OutputTransform::encode`, `encode` in pipeline.wgsl).
   - Display output gets a dither.

### Binding conventions

- All edit kernels share one WGSL module and one binding namespace (pipeline.wgsl lines
  20–40):

  | Bindings | Content |
  |---|---|
  | 0 | `P` params |
  | 1 / 2 | masks / HSL storage |
  | 3 | `t_src` |
  | 4–6, 19, 20 | `t_aux1…5` |
  | 7 | sampler |
  | 8 / 9 / 13 / 14 / 18 | storage outputs |
  | 10 / 11 | tone LUT / TRC LUT |
  | 12 | `PP` per-pass params |
  | 16 | film 3D LUT |
  | 17 | dehaze airlight |

- Bind group layouts come from naga reflection: `gpu.rs` lists the bindings each entry
  point actually uses. A pass supplies them through `Binds`.
  - Statically referenced but optional textures get defaults in `Binds::get`:
    7 = sampler, 16 = dummy 3D, 20 = dummy rgba16.
  - **A new optional binding needs a default there**, or the pass fails validation.
- `GpuParams` (Rust) and `Params` (WGSL) are `vec4` blocks and must stay in sync, field for
  field. Per-pass data goes in `PassParams`: `PP.a`, `PP.b` (vec4f) and `PP.i` (vec4i).
- Intermediate textures come from `TexPool` by name. Entries a render didn't use are freed
  at its end.
- Storage formats are core WebGPU only (rgba16float, rgba32float, r32float, rgba8unorm,
  rgba16uint). Rgba32F textures are read with `textureLoad` only, since float32 filtering
  is optional.

## App (`src/app/`)

- **Modules:** `mod.rs` (state, library, undo, clipboard, keys, top bar),
  `strip.rs` (the filmstrip, shared by the main and export windows; its scroll
  position is kept in thumbnails, so resizing it keeps the first thumbnail in place),
  `view.rs` (canvas, layers, mask handles, pickers), `crop_tool.rs` (crop and straighten
  interaction; its math is `src/crop.rs`), `panels.rs` (right panel, top-bar geometry and
  mask groups, mask panel), `export_ui.rs` (export window, its preview thread, export thread),
  `widgets.rs` (slider, histogram, color wheel), `theme.rs` (fonts, colors, logo).
- **Right panel** is as wide as its widest row, never cut: rows report their natural
  width (`widgets::need`, `need_to`) and `fit_end` sets the width for the next frame,
  redrawn at once (`request_discard`). Slider labels share a column as wide as the
  longest one; tracks are 112 px. It shows the editing controls, or the
  selected mask's controls, or the export settings.
- **Perspective tool** (`Tool::Perspective`, `view.rs` `guides_overlay`): the preview
  renders the photo without perspective or crop; guides are edited in oriented px and
  stored in normalized sensor px. On a photo without guides, `LjosApp::guide_hints`
  holds four example lines (`STARTER_GUIDES`) that become guides when dragged. The crop
  tool renders the corrected frame.
- **Single `LjosApp` state.** It holds the photos list, current settings plus last-saved
  copy, per-photo undo/redo stacks, the settings clipboard, the tool (`None` | `Crop` |
  `Straighten` | `Perspective` | `WbPicker` | `HslPicker`), a source cache (3 `Arc<Source>`) and the `View`.
- **Undo.** A step is committed when the settings differ from the last step, no button
  is held and 300 ms passed since the last change (so a slider drag is one step), and
  before undo/redo, paste and photo switches. 200 steps per photo, for the session.
- **Copy/paste.** Ctrl+C copies the settings (also to the system clipboard as
  `ljos-settings:<json>`, so they paste across windows); Ctrl+V applies them, keeping the
  target's crop and rotation.
- **Presets** (`presets.rs`). Applying one keeps the crop, rotation, masks and a manual
  lens choice. Any later edit of the look (everything but those) turns the preset into
  `Custom`, except with Kodak Gold 200, whose look-defining controls are locked.
- **Monitor profile.** Detected once at start (`display_icc.rs`): Windows
  `GetICMProfileW` on the primary monitor's DC; macOS `CGDisplayCopyColorSpace` of the
  main display; Linux the X11 `_ICC_PROFILE` atom, then colord via `colormgr`. A profile
  that is not matrix/TRC falls back to sRGB with a message.
- **Threads:**
  - Loader (decode + `load_source`).
  - 3 thumbnail workers (embedded JPEG preview, 320 px).
  - One export job at a time.
  - Export preview: renders the previewed photo at export size, keeps that image
    while only the encoding changes, encodes it as the file would be and decodes it.
    It uploads only the layer the view needs: below 100 % the file downscaled to the
    view's size as the editor downscales (Lanczos-3 in linear light, the monitor's
    primaries, same taps and dither as `ds_h`/`ds_v`, drawn pixel for pixel), at
    100 % and above the file's own pixels in 2048 px tiles. A zoom change asks for
    its layer once it settles (0.15 s); the first render waits for the window's
    opening animation. A photo other than the one being edited is decoded for it.
    Only the newest request counts; closing the window frees it all. Exporting the
    previewed photo writes the previewed file when its sidecar and the options still
    match.

  All of them wrap their work in `ljos::catch`, so a panic becomes an error.
- **Autosave.** The sidecar is written 700 ms after the last edit, on photo switch and on
  exit.
- **Preferences** live in `<config dir>/ljos/prefs.json`: export options, filmstrip
  position and size, the export window's filmstrip position (unset: as the main
  one), interface zoom.
- **Canvas interactions:** crop and straighten (`crop_tool.rs`: upright crop over the
  turned photo, handles, rotation knob, line-to-level, angle dial), mask handles with
  resize cursors, WB and HSL pickers (click, or drag a rectangle), click to toggle
  Fit/100%, drag to pan.
- **HSL picker.** The rectangle is rendered again without HSL points, grading, effects,
  sharpening or film, in linear ProPhoto (`Target::Export`, 16 bit), and converted to
  OkLCh as the HSL stage sees it. The new point sits at the mean (hue: chroma-weighted
  circular mean) with widths of 1.5 standard deviations plus a margin, so its Gaussian
  covers the picked colors and fades out around them. Handles are grabbed at the pointer *press
  origin*, because a drag is recognized a few px later.
- **Display texture.** It is registered with egui as a native texture through a plain
  `Rgba8Unorm` view. egui 0.38 composites in gamma space and expects encoded values.

## Persistence

- **Sidecar**: `<raw stem>.xmp2` (`xmp.rs`), so it never collides with Adobe's `.xmp`.
  An Adobe `.xmp` is only read, as a fallback, when there is no `.xmp2`. Marks (done, rejected) move both.
  - `crs:` attributes in Lightroom's names (PV2012 tone, WB, Texture/Clarity2012/Dehaze,
    sharpening, NR, ColorGrade*, lens profile, vignette, grain) are written for interop.
  - The full Ljós state goes into `ljos:Settings` as JSON, plus `ljos:FilmProfile`, and
    the crop in readable fields: `ljos:HasCrop`, `ljos:CropLeft/Top/Right/Bottom`
    (fractions of the oriented frame, of the crop's axis-aligned bounds when rotated),
    `ljos:CropAngle`, `ljos:QuarterTurns`.
  - On read, `ljos:Settings` wins. Without it, `crs:` fields are imported, so a
    Lightroom-edited raw opens with its basic settings.
  - An existing sidecar is spliced, never regenerated. See the invariants in CLAUDE.md.
- **Exports:** EXIF (kamadak experimental writer) and an embedded ICC profile (v4,
  from moxcms).
  - EXIF: every field rawler reads from the raw (camera, lens, exposure, dates and
    time offsets, serial numbers, artist, copyright, GPS), plus the exported size,
    Orientation 1, ColorSpace and 300 ppi. rawler doesn't read maker notes, so they
    don't pass. TIFF gets only Make, Model, DateTime and 300 ppi.
  - JPEG: mozjpeg through `mozjpeg-sys` (`src/jpeg.rs`; the `mozjpeg` crate can't
    write baseline), trellis quantization and optimized Huffman tables, from the
    dithered 8-bit image; 4:2:0 ("Optimized color") or 4:4:4 ("Full color");
    baseline by default, or progressive with optimized scans; JFIF density 300 ppi.
    No ProPhoto RGB: 8 bits band in its gamut.
  - File names: a template with `{name}`, `{date}`, `{time}` (from the EXIF capture
    time) and `{n}` (number in the batch). Names that collide within a batch get
    -2, -3, … before the check for existing files.
  - The export window shows the exact file size of the previewed photo (its preview
    is the encoded file). `ljos render ... --estimate` still estimates from a 6 × 6
    grid of 160 px patches (within 1–8 % on the samples).
  - JPEG on all cores: strips of whole MCU rows are encoded in parallel, then their
    coefficients are joined losslessly and entropy coded once with optimized tables
    (`jpeg::join`). Same quality and size as one encode (within 0.05 dB, 0.1 %);
    a 24 MP baseline file takes 0.3 s instead of 1 s (12 threads).
  - TIFF (`src/lossless.rs`): 16-bit, ZIP (Deflate level 6 with the horizontal
    predictor) by default, or uncompressed; strips of about 1 MB compressed in
    parallel. LZW is not offered: on 16-bit photos it is often larger than none.
  - PNG (`src/lossless.rs`): 16-bit, always compressed (every decoder reads any
    Deflate): rows filtered in parallel (smallest sum of absolute differences), one
    zlib stream from parallel 1 MB chunks, each primed with the 32 KB before it.
    iCCP, eXIf, pHYs (300 ppi).
  - Cancelling checks between render tiles (`export::Cancelled`), so it stops within
    the current photo.
  - The export window is an egui `Modal` at `Order::Middle`. At the default Foreground,
    a click inside it raises it above its own combo and menu popups, which then open
    but can't be seen or clicked.

## Memory notes

- **Source:** rgba16f at 8 B/px plus mips, about 256 MB per 24 MP photo, and the raw
  samples kept on the GPU for Speckles (2 B/px, 48 MB). Three are cached.
- **Load peak:** demosaic temporaries are about 32 B/px.
- **Full-quality tiles:** about 8 intermediate rgba16f textures of a tile with margins.
- **Not yet done:** evicting thumbnails. See status.md.
