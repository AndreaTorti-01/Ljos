# Ljós

A minimal, lean Adobe Camera Raw–like raw editor in Rust: egui/eframe 0.38 UI and wgpu 30
compute shaders. It is cross-platform (Windows, Linux, macOS), and edits are stored in XMP
sidecars. The code is GPLv3, because the Kodak Gold 200 data is derived from spektrafilm.

The owner develops it one session at a time. Read this file first, then the docs linked
below as the task needs them.

## Owner's standing rules

- **Scope.** The requirements in [docs/requirements.md](docs/requirements.md) are the
  product. Anything outside them is probably unwanted. Propose a feature you think is
  important and wait for an answer before implementing it. The pending proposals are in
  [docs/status.md](docs/status.md).
- **Don't reinvent the wheel.** Use a library when one does the job, such as rawler,
  moxcms, mozjpeg, lensfun data or spektrafilm. For copyleft references, ideas only:
  RapidRAW is AGPL, so take ideas from it but no code. LightCraft is MIT/Apache.
- **Accuracy over guesses.** Film and color emulations are either accurate, derived from
  measured or datasheet data, or absent. No eyeballed approximations.
- **Verify every change.** Use tests and also a visual check in the headless app or the
  CLI. See [docs/testing.md](docs/testing.md).
- **Subagents.** Use Sonnet at medium effort for:
  - web research,
  - repetitive or context-polluting work, such as running UI test scripts and looking at
    many screenshots,
  - a final review pass.

  Propose any other kind of subagent use before using it.
- **Git.** Develop on the branch the session names, which is
  `claude/exciting-bardeen-o1kzn9` unless told otherwise. Don't open a PR unless asked.
- **Background.** The owner speaks Italian and English and holds an MSc in computer
  science and engineering, so technical depth is fine.

## Build, run, test

```bash
cargo build --release
cargo test --release                       # unit tests (color, tone, xmp, geometry, film LUT, rejects)
target/release/ljos <files or folders>     # GUI
target/release/ljos render in.NEF out.jpg --long 1600 [--set basic.exposure=0.5 ...]
target/release/ljos render in.NEF dir/x.jpg --variants list.txt   # many variants, one decode
target/release/ljos settings               # default settings JSON (paths for --set)
tools/fetch_samples.sh /some/dir           # sample raws (D3200, Z6, D750 lossless, 450D)
tools/run_ui.sh <files>                    # GUI on Xvfb :99 for screenshots (docs/testing.md)
```

There is no GPU in the cloud container: wgpu runs on lavapipe. Expect a 0.3–0.5 s preview
render and about 30 s for a 24 MP export.

## Code map

| Path | What |
|---|---|
| `src/main.rs` | CLI (`render`, `settings`); with no subcommand it starts the GUI |
| `src/raw.rs` | rawler decode, `PhotoMeta` (EXIF), embedded previews, orientation |
| `src/color.rs` | camera matrices into **linear ProPhoto D50** (working space), DNG temp/tint WB, output transforms + ICC |
| `src/render.rs` | `load_source` (upload, demosaic, mips, noise estimate) and `Renderer::render` (per-edit GPU pipeline), `GpuParams` |
| `src/shaders/*.wgsl` | `demosaic.wgsl` (RCD), `pipeline.wgsl` (all edit passes), `common.wgsl` |
| `src/gpu.rs` | device setup, kernel reflection via naga, `Binds` builder (default dummy bindings), readback, GPU error counter |
| `src/tone.rs`, `src/auto.rs` | ACR3-based tone curve LUT; Auto tone |
| `src/film.rs` | Kodak Gold 200 3D LUT (`data/kodak_gold_200.lut.gz`) and the profile's grain/glow presets |
| `src/lens.rs` | lensfun DB (`data/lensfun-db.xml.gz`): camera/lens matching, distortion/TCA/vignetting |
| `src/geometry.rs` | crop rectangle, straighten auto-shrink, handle drags |
| `src/settings.rs` | `Settings` (serde; every struct `#[serde(default)]`) |
| `src/xmp.rs` | sidecar read/write: `crs:` fields (Lightroom compatible) and `ljos:Settings` JSON |
| `src/export.rs` | JPEG (mozjpeg) / TIFF16 / PNG16 with EXIF and ICC, atomic writes |
| `src/library.rs` | folder scan, thumbnail threads, moving rejects to `Rejected/` |
| `src/app/` | `mod.rs` (app state, canvas, tools, loader/export threads), `panels.rs` (right panel), `widgets.rs` |
| `tools/` | LUT generator, lensfun update, calibration scripts, headless UI helpers |

## Docs (progressive disclosure)

- [docs/requirements.md](docs/requirements.md): the owner's full requirements. Check here
  before adding anything.
- [docs/architecture.md](docs/architecture.md): data flow, GPU pipeline stages and binding
  conventions, threading, memory, persistence.
- [docs/color-and-tone.md](docs/color-and-tone.md): working space, white balance, tone
  curve and slider math, calibration constants.
- [docs/film.md](docs/film.md): Kodak Gold 200 (LUT generation, grain and halation
  measurements, how to regenerate).
- [docs/testing.md](docs/testing.md): headless visual verification, CLI variants,
  testing-subagent brief, gotchas.
- [docs/status.md](docs/status.md): what's done, known issues, proposed extras awaiting
  the owner's decision, history.

## Invariants (don't break)

- **Never delete user files.** Rejects are *moved* (raw and sidecar) into `Rejected/`.
  Exports never overwrite: they pick a free name and write a temp file, then rename.
- **Sidecars:**
  - A reject toggle writes only `xmp:Rating` (−1 means rejected).
  - An edit replaces only the `crs:` keys Ljós writes, plus `ljos:*`.
  - A sidecar that can't be read is never replaced, and autosave stops for it.
- **The editor preview and the export must match.** The display texture goes to egui as
  plain `Rgba8Unorm` with encoded values: egui 0.38 composites in gamma space, so never
  use an sRGB view.
- **Pipeline order follows Lightroom/ACR.** Grain and glow are calibrated against
  spektrafilm (docs/film.md). Re-measure before changing their math.
- **Panics in workers become errors.** Use `ljos::catch`. GPU errors are counted, not
  fatal (`Gpu::errors`).
