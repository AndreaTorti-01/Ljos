# Architecture

## Data flow

```
raw file ──rawler──▶ RawData (u16 CFA, crop, black/white, WB, matrices, PhotoMeta)       raw.rs
   └─ load_source (once per photo) ──▶ Source                                             render.rs
        upload packed u16 → RCD demosaic on GPU (WB pre-multiplied) → rgba16f + mip chain
        proxy (small CPU copy for Auto tone / auto WB), per-level noise estimate
   └─ Renderer::render(settings, RenderOpts{scale, target, output, film}) ─▶ texture      render.rs
        display: rgba8unorm (encoded); export: rgba16uint, read back → export.rs
```

- **Preview.** The app renders at a scale quantized to 1/256. In Fit mode the image fits the
  canvas; at 100% the whole frame renders at full resolution. While the crop tool is
  active, the preview shows the full, uncropped frame.
- **Re-render on demand.** A render runs only when the `RenderKey` changes. The key covers
  path, settings, scale, display transform and overlay.
- **Same code for preview and export.** Export runs the same pipeline at export scale in a
  background thread with its own `Renderer`, and settings are read from the sidecar.
  Preview/export consistency rests on two things: spatial parameters are fractions of the
  long edge or in full-resolution px × scale, and the noise-reduction levels are offset by
  `log2(1/scale)`.

## GPU pipeline (`src/shaders/pipeline.wgsl`, orchestrated by `Renderer::render`)

The stages follow the Lightroom/ACR order. The numbers match the section comments in the
shader.

1. **`resample`.**
   - Geometry: orientation, quarter turns, straighten/crop affine.
   - Lens corrections from lensfun: distortion, TCA, vignetting.
   - Sampling: Catmull-Rom, or trilinear from the mip chain when downscaling.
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
4. **Glow source.** Halation is computed from scene-linear light before tone, through
   `glow_bright` (half res), `glow_down` and `gblur_h`/`gblur_v_acc` (3 bounces).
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
   - Overlays: mask and HSL visualization.
   - Output matrix with a gamut fit, then TRC encoding through a LUT built from the ICC
     profile.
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

- **Single `LjosApp` state.** It holds the photos list, current settings plus last-saved
  copy, the tool (`None` | `Crop` | `WbPicker`), the current drag, a source cache (3
  `Arc<Source>`), and the last shown render.
- **Threads:**
  - Loader (decode + `load_source`).
  - 3 thumbnail workers (embedded JPEG preview, 320 px).
  - One export job at a time.

  All of them wrap their work in `ljos::catch`, so a panic becomes an error.
- **Autosave.** The sidecar is written 700 ms after the last edit, on photo switch and on
  exit.
- **Preferences** live in `<config dir>/ljos/prefs.json`: display profile, monitor ICC,
  export options.
- **Canvas interactions:** crop overlay (handles, move, rotate outside), mask handles, WB
  picker, click to toggle Fit/100%, drag to pan. Handles are grabbed at the pointer *press
  origin*, because a drag is recognized a few px later.
- **Display texture.** It is registered with egui as a native texture through a plain
  `Rgba8Unorm` view. egui 0.38 composites in gamma space and expects encoded values.

## Persistence

- **Sidecar**: `<raw stem>.xmp` (`xmp.rs`).
  - `crs:` attributes in Lightroom's names (PV2012 tone, WB, Texture/Clarity2012/Dehaze,
    sharpening, NR, ColorGrade*, lens profile, vignette, grain) are written for interop.
  - The full Ljós state goes into `ljos:Settings` as JSON, plus `ljos:FilmProfile`.
  - On read, `ljos:Settings` wins. Without it, `crs:` fields are imported, so a
    Lightroom-edited raw opens with its basic settings.
  - An existing sidecar is spliced, never regenerated. See the invariants in CLAUDE.md.
- **Exports:** EXIF (kamadak experimental writer) and an embedded ICC profile.
  - JPEG: mozjpeg, progressive, optimized, 4:4:4 by default.
  - TIFF: 16-bit, deflate.
  - PNG: 16-bit.

## Memory notes

- **Source:** rgba16f at 8 B/px plus mips, about 256 MB per 24 MP photo. Three are cached.
- **Load peak:** demosaic temporaries are about 32 B/px.
- **Not yet done:** rendering only the viewport at 100%, and evicting thumbnails. See
  status.md.
