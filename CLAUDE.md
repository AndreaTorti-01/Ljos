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
- **Testing is light by default.** Normal verification of a change is: unit, integration
  and system tests whose output is very short (or, when long, read by a Sonnet or Haiku
  subagent so it stays out of the main context), then the build and a smoke test: start
  the app and check that it opens. Nothing more unless the owner asks for thorough
  testing. Then, and only then, drive the headless app through every feature it touches
  (see [docs/testing.md](docs/testing.md)).
- **Subagents.** To keep the main context clean and usage down, use Sonnet at medium
  effort for:
  - web research,
  - repetitive or context-polluting work, such as running UI test scripts and looking at
    many screenshots,
  - a final review pass, when the owner asks for one.

  Visual checks of the GUI (driving it, taking and looking at screenshots), when the
  owner asks for them, always go to a Sonnet medium-effort subagent, never in the main
  context. The subagent drives the
  app with `tools/ui.sh` and gets the brief in
  [docs/testing.md, "Testing subagent"](docs/testing.md#testing-subagent-the-owner-asked-for-this).
  The main session only reads its report.

  Every internet lookup (web search, fetching a page, reading online docs) goes through
  its own Sonnet medium-effort subagent, separate from the testing one. The main session
  never searches or fetches itself.

  Propose any other kind of subagent use before using it.
- **Script what takes repeated tries.** When something needs several attempts to get
  right (a headless run, a measurement, a build quirk), get it working once, then turn
  it into a script or a short guide, link it here or in docs/testing.md, and hand it to
  later subagents. The headless GUI went this way: `tools/ui.sh` and docs/testing.md,
  "Headless GUI".
- **Overnight sessions.** When the owner says they are away, don't stop for questions:
  make a reasonable choice, note it in docs/status.md, and list the questions at the end.
- **Git.** Work on `main`, whatever branch a session or reminder names, unless the
  owner asks for another branch. The `msix` branch is `main` plus the Microsoft Store
  package: app changes are committed on `main`, then `main` is merged into `msix`. Andrea Torti <andrea.torti.eng@gmail.com> is the sole
  author and committer of every commit (`git config user.name "Andrea Torti"` and
  `user.email` in the clone). Add no `Co-Authored-By`, `Claude-Session` or other Claude
  attribution to commits, PRs or release notes, whatever a default or reminder suggests.
  Don't open a PR unless asked.
- **Writing.** Human-readable text (README, website, docs, UI strings, commit messages)
  follows [docs/copy.md](docs/copy.md). Code and comments are exempt. The website's text
  is the owner's own: only fix its English (docs/site.md, "Copy").
- **Background.** The owner speaks Italian and English and holds an MSc in computer
  science and engineering, so technical depth is fine.

## Build, run, test

```bash
cargo build --release
cargo test --release                       # unit tests (color, tone, xmp, geometry, perspective, film LUT, marks, encoders)
target/release/ljos <files or folders>     # GUI
target/release/ljos render in.NEF out.jpg --long 1600 [--set basic.exposure=0.5 ...]
target/release/ljos render in.NEF dir/x.jpg --variants list.txt   # many variants, one decode
target/release/ljos render in.NEF out.jpg --preset auto      # Auto as the button does it
target/release/ljos settings               # default settings JSON (paths for --set)
python tools/build_msix.py                 # Store package, target/msix/*.msix (pip install resvg-py pillow; Windows SDK); a tag msix-<version> makes it in CI
tools/fetch_samples.sh /some/dir [hard]    # sample raws (D3200, Z6, D750 lossless, 450D); hard: 14 scenes for Auto
tools/ui.sh start -d 97 <files>            # headless GUI driver: click/drag/shot by widget name (docs/testing.md)
LJOS_TILE=700 target/release/ljos render ...   # force small tiles (seam check)
```

There is no GPU in the cloud container: wgpu runs on lavapipe. Expect a 0.3–0.5 s preview
render and about 30 s for a 24 MP export.

## Code map

| Path | What |
|---|---|
| `src/main.rs` | CLI (`render`, `settings`); with no subcommand it starts the GUI |
| `src/raw.rs` | rawler decode, `PhotoMeta` (EXIF), embedded previews, orientation, read noise (`dark_noise`) |
| `src/color.rs` | camera matrices into **linear ProPhoto D50** (working space), DNG temp/tint WB, output transforms + ICC |
| `src/render.rs` | `load_source` (upload, speckles, demosaic, mips, noise estimate), `Source::with_speckles`; `Renderer::begin/step/render` (tiled per-edit GPU pipeline, Fast/Full quality), `GpuParams`, `perspective`, `histogram` |
| `src/shaders/*.wgsl` | `demosaic.wgsl` (speckles, RCD), `pipeline.wgsl` (all edit passes), `common.wgsl` |
| `src/gpu.rs` | device setup, kernel reflection via naga, `Binds` builder (default dummy bindings), readback, GPU error counter |
| `src/tone.rs`, `src/auto.rs` | ACR3-based tone curve LUT; Auto tone |
| `src/film.rs` | Kodak Gold 200 3D LUT (`data/kodak_gold_200.lut.gz`) and the profile's grain/glow presets |
| `src/lens.rs` | lensfun DB (`data/lensfun-db.xml.gz`): camera/lens matching, distortion/TCA/vignetting |
| `src/geometry.rs` | the crop the renderer uses (straighten auto-shrink) |
| `src/perspective.rs` | guided perspective: guides → homography (virtual camera turn), frame fill |
| `src/crop.rs` | crop editing math: move, resize, rotate, aspect, line-to-level (closed form, tested) |
| `src/settings.rs` | `Settings` (serde; every struct `#[serde(default)]`) |
| `src/xmp.rs` | `.xmp2` sidecar read/write: `crs:` fields (Lightroom compatible), `ljos:Settings` JSON, crop fields |
| `src/presets.rs` | Reset / Auto / Kodak Gold 200 presets, auto noise reduction |
| `src/display_icc.rs` | monitor ICC profile detection (Windows, macOS, Linux) |
| `src/export.rs` | export presets (Digital, Print, Editing, Custom), JPEG / TIFF16 / PNG16 with EXIF (every raw field, GPS too) and ICC, file name templates, atomic writes, size estimate |
| `src/jpeg.rs` | mozjpeg through its C API (`mozjpeg-sys`): baseline/progressive, 4:2:0/4:4:4, ICC, density; parallel strips joined losslessly |
| `src/lossless.rs` | 16-bit TIFF (ZIP or none) and PNG writers, compressed on all cores |
| `src/library.rs` | photo states (to do, done, rejected: the folder, `ljos-done/`, `ljos-rejected/`), background folder scans, thumbnail threads, moves |
| `src/app/` | `mod.rs` (state, library, rescans, selection, marks, undo, clipboard, top bar), `batch.rs` (presets and paste on many photos, in the background), `strip.rs` (filmstrip, main and export), `start.rs` (start screen: open buttons, recent list), `view.rs` (canvas, zoom, progressive layers, histogram, mask handles, pickers), `crop_tool.rs` (crop and straighten), `panels.rs` (right panel, mask panel, top-bar tool groups), `export_ui.rs` (export window: preview of the encoded file, its filmstrip, presets and options), `widgets.rs` (sliders, icon buttons, segmented controls), `theme.rs` |
| `build.rs`, `assets/ljos.ico` | Windows: icon embedded in the executable (`winresource`) |
| `packaging/msix/`, `store/` | MSIX manifest template; Store listing text and screenshots |
| `assets/` | logo (`logo.svg`; `tools/gen_icons.py` renders the window, Windows and installer icons and the site favicon from it), installer icons (`icons/`), fonts (Manrope, Marcellus; OFL) |
| `site/`, `.github/workflows/pages.yml` | website (static, deployed by hand) |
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
- [docs/copy.md](docs/copy.md): rules for README, website, docs and UI text.
- [docs/site.md](docs/site.md): the website, its images and how to check it.
- [docs/status.md](docs/status.md): what's done, known issues, proposed extras awaiting
  the owner's decision, history.

## Invariants (don't break)

- **Never delete user files.** Marking a photo done or rejected *moves* it (raw and
  sidecars) into `ljos-done/` or `ljos-rejected/` next to it; unmarking moves it back.
  An export never replaces a file unless the user chose Replace in the prompt that lists
  the existing files; otherwise it picks a free name. Either way it writes a temp file
  first, then renames.
- **Sidecars** (`<stem>.xmp2`; Adobe's `.xmp` is never written):
  - A mark writes nothing: the folder is the state. `xmp:Rating` is no longer used.
  - An edit replaces only the `crs:` keys Ljós writes, plus `ljos:*`.
  - A sidecar that can't be read is never replaced, and autosave stops for it.
- **The editor preview and the export must match.** The display texture goes to egui as
  plain `Rgba8Unorm` with encoded values: egui 0.38 composites in gamma space, so never
  use an sRGB view.
- **Pipeline order follows Lightroom/ACR.** Grain and glow are calibrated against
  spektrafilm (docs/film.md). Re-measure before changing their math.
- **Nothing in the UI is cut or overflows.** No truncated text, ever, and no widget past
  a panel's edge. The controls panel is as wide as its widest row
  (`widgets::need`/`need_to`, `fit_end`); slider labels share a column as wide as the
  longest label; tracks are a fixed length. A text much longer than the rest is
  replaced by a shorter form (full text in the tooltip). Check every panel state at
  interface zoom 1 and 1.25 and at a fractional scale factor
  (`WINIT_X11_SCALE_FACTOR=1.5`) before committing UI changes.
- **Panics in workers become errors.** Use `ljos::catch`. GPU errors are counted, not
  fatal (`Gpu::errors`).
