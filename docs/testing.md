# Testing and visual verification

By default a change gets light checks only: `cargo test --release` (short output), the
build, and a smoke test that starts the app and sees it open. The headless GUI runs and
CLI comparisons below are for when the owner asks for thorough testing. The cloud container has no GPU. wgpu runs on lavapipe (software Vulkan), and
the GUI runs on Xvfb.

On the owner's Windows machine (RTX 3060), CLI renders run natively on the GPU: a
1200 px Auto render takes about 2 s, a 24 MP export 6 s, a 45 MP one 11 s (peak 0.9 GB).
The GUI never opens on the owner's screen: it runs headless in WSL (see "Headless GUI
from Windows").

## Unit tests

`cargo test --release` covers:

- tone curve: ACR3 match, monotonicity, ends
- color: temperature/tint round trips
- XMP: round trip, Lightroom merge preservation, rating-only writes, refusing unknown files
- geometry: straighten inscribes and recovers
- crop math (`crop.rs`): corners stay inside after every operation (thousands of random
  cases), moves and resizes slide along borders, rotation shrinks and grows back, aspect
  locks, line-to-level angles
- crop tool (`app/crop_tool.rs`): headless egui runs with synthetic pointer events (a
  jump between frames gives the same result as small steps, the view stays still while
  dragging, knob, dial, line, a drag outside the box changes nothing, dimming covers
  the outside once)
- geometry marks: crop, straighten and perspective are told apart (a straighten's own
  shrink is not a crop, upright guides are not a perspective)
- presets keep geometry and reset the look; EXIF orientations (mirrored ones too)
- tile splitting covers the rectangle
- perspective (`perspective.rs`): guides of a turned camera come out straight with the
  right, a wrong or no focal length, with one kind only, the frame stays inside the
  photo, straight guides change nothing
- Gold 200 LUT sanity
- marks move raw and sidecars between the folder and `ljos-done/`, `ljos-rejected/`;
  scans find photos in all three, and a single file after it moved; an Adobe `.xmp`
  seeds the first `.xmp2`
- exports never overwrite (free name, no-clobber link)
- encoders: parallel JPEG strips join into a file as good and as small as one encode
  (every sampling and scan mode); TIFF (ZIP, none) and PNG round-trip exactly, with
  ICC, EXIF and 300 ppi
- export preview: the downscale keeps flat colors and averages in linear light

`cargo run --release --example encbench -- some.jpg` times mozjpeg on one core against
the parallel encode, with sizes and PSNR.

Nothing exercises the GPU pipeline yet. Use CLI renders for that.

**Tile seams.** `LJOS_TILE=700 ljos render ...` forces small tiles; compare against a
default render with NR, clarity, dehaze, glow, texture and lens corrections on. The
16-bit outputs should differ by at most 1 LSB.

## Sample raws

`tools/fetch_samples.sh <dir>` downloads these from raw.pixls.us (CC0):

| File | Camera and lens |
|---|---|
| `DSC_0059.NEF` | D3200 + AF-S 50mm f/1.8G (the owner's camera) |
| `DSC_0750.NEF` | Z 6 + Z 24-70 f/4 |
| `lossless_compressed_14_bit.NEF` | D750 + Tamron 35 |
| `_MG_7191.CR2` | 450D |

`tools/fetch_samples.sh <dir> hard` also downloads 14 hard scenes for Auto into
`<dir>/hard/`, from discuss.pixls.us PlayRaw threads (CC BY-SA unless noted; thread
`https://discuss.pixls.us/t/<n>`):

| File | Scene | Thread |
|---|---|---|
| `n1_prague.NEF` | night street, snow, sodium lamps | 40825 |
| `n2_cat.NEF` | cat under street lamps, ISO 12800 | 25707 |
| `n3_rain.CR2` | rainy night street | 27416 |
| `n4_sodium.CR2` | buildings under a sodium lamp | 26925 |
| `w1_museum.NEF` | living room with a sunlit window | 46127 |
| `w2_hdr.CR3` | canyon, sunlit wall, shaded side | 52784 |
| `s1_portrait.ARW` | indoor portrait, one light | 54329 |
| `s2_golden.ARW` | sunlit shirt, shaded park behind | 54881 |
| `b1_backlit.NEF` | family in shade, bright meadow | 23806 |
| `b2_sacre.NEF` | backlit church | 15124 |
| `u1_tosun.ARW` | street toward the sun | 35231 |
| `u2_sunset.ARW` | sunset | 31974 |
| `u3_monaco.RW2` | sunrise over mountains | 17228 |
| `h1_beach.NEF` | beach, bright cumulus | 15398 |

`ljos render in.NEF out.jpg --preset auto` applies Auto (also `reset`, `gold200`) and
prints the sliders it set; `RUST_LOG=ljos::auto=debug` adds the metering: the mid-tone
exposure, the highest one the highlights allow, the final one and the lux estimate.

Keep raws and screenshots out of the repo: put them in the session scratchpad.

## CLI renders (preferred for pipeline changes)

```bash
ljos render in.NEF out.jpg --long 1600 --set effects.grain_amount=40 --set film='"KodakGold200"'
ljos render in.NEF dir/x.jpg --long 1600 --variants list.txt   # one decode, many outputs into dir/
#   list.txt lines: "name.jpg path=value path=value"   (paths as in `ljos settings`; strings JSON-quoted)
convert dir/a.jpg dir/b.jpg -resize 800x +append cmp.jpg       # side by side, then view the image
convert full.jpg -crop 700x500+2600+1800 +repage crop.png      # 100% crops for grain/sharpening/NR
```

- A render reads the raw's sidecar, if there is one.
- `--variants` writes fixed names into the output folder, so use one folder per photo.
- On lavapipe, a 1600 px render takes about 10 s including decode, and a full-resolution
  render about 30 s.
- To compare against an older commit, build it in a worktree with
  `CARGO_TARGET_DIR` set to this checkout's `target`: only the ljos crate recompiles.
  Copy each binary out before building the next.

## Headless GUI

Drive the GUI with `tools/ui.sh`. It finds widgets by name in a map that Ljós writes,
waits for renders to finish, and keeps each session apart on its own X display. Don't
click at guessed coordinates or write your own xdotool loops: every pitfall below cost
earlier sessions several tries, and the script already handles each one.

```bash
S=/tmp/qa; mkdir -p $S/raws; cp sample.NEF $S/raws/     # always a copy: Ljós writes sidecars
tools/ui.sh start -d 97 $S/raws                         # Xvfb :97, waits for the photo and the first render
export UI_DISPLAY=97                                     # every later command reads it
tools/ui.sh map slider:                                  # what is on screen: name, x y w h, text
tools/ui.sh drag Exposure 64                             # 64 steps = +0.10 EV
tools/ui.sh value Exposure                               # "+0.10" (finds value:Exposure)
tools/ui.sh type Contrast -20
tools/ui.sh click "preset:Gold 200"
tools/ui.sh find lock; tools/ui.sh click lock; tools/ui.sh value lock   # "open"
tools/ui.sh shot $S/panel.png panel                      # cropped to the panel
tools/ui.sh key Right                                    # next photo
tools/ui.sh stop
```

`tools/ui.sh` with no arguments prints every command, among them `dblclick <name>`,
`pan <name> <dx> <dy>` (press, move, release) and `scroll <n> <name>` (the wheel over a
mark, e.g. `export:preview` or `export:filmstrip`, instead of the panel). `start` takes `-z 1.25` (interface
zoom), `-s 1.5` (`WINIT_X11_SCALE_FACTOR`), `-g 1000x700` (window size) and `-Q`.

The preview stays at quick quality unless `-Q` is given (`LJOS_FAST_PREVIEW=1`): the
full-quality refinement takes 10–20 s per edit on lavapipe, and every command waits
for it. Use `-Q` only when the check is about the rendered photo (noise, grain,
sharpness at fit); layout, menus, dialogs and values don't need it.

### Widget names

With `LJOS_UI_DUMP=<file>` set, Ljós writes a tab-separated line per marked widget after
each frame: name, x, y, w, h in physical pixels, and its text. `widgets::mark` adds one.

| Name | What |
|---|---|
| `slider:<label>`, `value:<label>` | slider track and its number box (text = value) |
| `preset:<label>` | Reset, Auto, Gold 200 |
| `combo:white balance`, `item:<label>` | combo, and its items while it is open |
| `combo:lens`, `lens:detected`, `check:<label>` | lens menu (text = what it shows), the grey detected-lens line under Auto, checkboxes |
| `lock` | film lock rule (text = `closed` or `open`) |
| `button:<tooltip's first words>` | icon buttons, e.g. `button:Crop` |
| `button:Add a radial mask`, `button:Export` | open the mask panel and the export window |
| `button:Back to the controls` | closes the mask panel |
| `button:Interface options`, `check:Larger interface`, `check:Horizontal filmstrip`, `check:Show scroll bars` | the top bar's interface menu and its toggles (the menu stays open until a click outside it) |
| `dialog:export`, `button:<Digital, Print, Editing, Custom>` (presets), `export:about` (the preset's text, none for Custom), `button:<JPEG, TIFF 16, PNG 16>`, `button:This photo`, `button:Close`, `button:Recommended settings` | export window and its controls |
| `export:preview` (text = `busy`, `<w>x<h>` or `error`), `export:size` (bytes, or `busy`), `button:Fit`, `button:100%` | export preview, file size, zoom |
| `value:Long edge`, `value:Short edge` (typed fields, Custom only), `slider:Quality`, `value:Quality`, `button:<Optimized, Full>`, `button:<Baseline, Progressive>`, `button:<ZIP, None>`, `button:<sRGB, Display P3, Adobe RGB, ProPhoto>`, `button:Folder`, `edit:Name`, `name:example` | export options; which rows exist depends on the preset and the format |
| `edit:Name` (text = template), `button:Add to the name`, `item:{name}` …, `name:example` | file name template, its menu, the example name |
| `filmstrip:<file>`, `export strip:<file>`, `export:filmstrip` | thumbnails of the main and export filmstrips, the export strip area |
| `panel`, `canvas`, `filmstrip` | areas |
| `monitor` | monitor profile indicator (text = what it shows) |
| `render` | `busy` or `idle` |

The panel scrolls, so only its visible rows are in the map. `click`, `drag`, `type` and
`hover` scroll to a name that isn't on screen; `scroll top` and `scroll bottom` jump to
the ends. A repeated name gets ` #2`, ` #3`.

Other commands: `hover <x> <y>` for unmarked spots, and `edge filmstrip <d>`, which
drags the filmstrip's inner edge by `d` px (positive grows it).

### Pitfalls the script handles

- **Slow frames.** Lavapipe holds a frame for seconds during a full-quality tile, so a
  press and release can land in one frame and do nothing (a combo that won't open).
  Every command waits for `render idle` before and after. With `-Q`, a Gold 200
  full-quality render can take a minute, so run long flows with a generous timeout or
  in the background.
- **Lost raw motion.** Xvfb drops raw mouse motion, which slider drags use. `start` sets
  `LJOS_POINTER_DRAG=1`, so drags count pointer motion instead.
- **Window search.** `xdotool search --name "Ljós"` fails on the non-ASCII letter; the
  script searches `^Lj`.
- **Focus.** With no window manager, keys reach Ljós only after `xdotool windowfocus`.
- **Shared displays.** Two sessions on one display steal each other's windows. Each
  display gets its own `/tmp/ljos-ui-<display>/` with its config (preferences), a copy of
  the binary (a rebuild doesn't change a running session), `log.txt` and `map.tsv`.
- **Missing packages.** `start` installs them on first use in a fresh container
  (`mesa-vulkan-drivers xvfb xdotool imagemagick x11-utils libxkbcommon-x11-0 libxcursor1 libxi6 libxrandr2`;
  without `libxkbcommon-x11-0` Ljós panics at start). A failed start prints the log's
  last lines.

### Headless GUI from Windows

WSL's Ubuntu runs `tools/ui.sh` on Xvfb, so nothing appears on the screen. It has only
lavapipe (no Vulkan driver for the GPU), so the times above apply.

- Keep a Linux clone at `~/Ljos` in WSL (the build is much faster there than on
  `/mnt/c`), copy changed files over and `cargo build --release` there.
- `wsl -- bash -lc '...'` mangles `$` and newlines. Write the commands to a script and
  run `wsl -d Ubuntu -- bash -l -s < script.sh`.
- `ui.sh` unsets `WAYLAND_DISPLAY` (WSLg would show the window on the screen) and
  starts Xvfb and Ljós with `setsid` (otherwise they die when the `wsl` call returns).
- Put screenshots under `/mnt/c/...` to view them from Windows.

### Other notes

- In the export window, `button:Fit`, `button:100%` and `button:Close` also exist in
  the main window: the export's own are the `#2` entries. `map` still lists the main
  window's marks under the dialog. Clicking `button:Export` while the dialog is open
  closes it.
- The export window fades in: `wait 4` before its first `shot`.

- The window is 1500×950 on a 1600×1000 screen. Look at shots downscaled and crop for
  detail, or pass a mark name to `shot`.
- With `-Q`, the quick render appears first and the full-quality one replaces it.
  `shot` waits for `idle`, so the shot shows the final render.
- Alt views: `UI_NOWAIT=1` and raw `xdotool keydown alt`, wait, `shot`, `keyup alt`.
- Only the lavapipe "software rasterizer" warning is expected in `log.txt`.
- Sidecars in the photo folder keep the look across restarts: click `preset:Reset` or
  delete the `.xmp2` files before a check that needs a clean photo.
- Panel fit check, required for UI changes: shoot the changed panel or window at
  `-z 1`, then once more at `-z 1.25 -s 1.5` together (the widest case, and
  fractional). Gold 200 mode only if the change touches the film panel.

### Keeping a run short

A run of five flows (session 7) took 11 minutes and 72 tool calls, mostly retries and
full-quality waits. The re-check, run with the quick preview and the rules below,
took 4 minutes and 17 tool calls; the flows at zoom 1 took under a minute.

- One `start` for the whole run: copy enough photos for every flow into one folder
  and put flows that move files (marks) last.
- Values the code computes (white balance temperatures, slider math, crop math) belong
  in unit tests, not GUI reads. The GUI check reads one value to see the wiring.
- Check a behaviour once: one click per format button, one Esc and one X close, one
  click outside a modal. Repeating them tests egui, not Ljós.
- One photo per layout check, unless the flow depends on the photo (a lens with or
  without a profile, a portrait orientation).
- Shoot marks (`shot f.png <mark>`), not the whole window. Full shots only for
  placement (a centered dialog).
- A widget a flow needs that has no mark gets one (`widgets::mark`) before the run,
  not coordinates read off a screenshot.

If a check still needs repeated tries, fix `tools/ui.sh` or this section rather than
leaving the workaround in a report.

## Testing subagent (the owner asked for this)

Hand GUI flows and screenshot inspection to a **Sonnet, medium effort** general-purpose
agent. Paste it this brief, then the flows:

> Don't edit code. Read the "Headless GUI" section of docs/testing.md and drive Ljós only
> with `tools/ui.sh`; don't write your own xdotool loops. Use display <N> (`start -d <N>`,
> `export UI_DISPLAY=<N>`); another session may be on other displays. Copy the samples
> into your own folder first. Check values with `ui.sh value`, not only by eye. Look at
> screenshots cropped to a mark. If a command fails, read `/tmp/ljos-ui-<N>/log.txt` and
> `ui.sh map` before retrying. Follow "Keeping a run short". Note `date +%T` at the start
> and end of each flow. Report a PASS/FAIL table with screenshot paths and each flow's
> minutes, then bugs ordered by severity, then any trouble with `tools/ui.sh` itself.

Earlier briefs covered:

- startup
- navigation and per-photo edits
- basic sliders and resets
- WB picker
- crop/straighten/rotate
- masks
- HSL points
- grading wheels
- effects and the Gold 200 presets
- lens combo
- marks (done, rejected), filter, selection
- export (EXIF/ICC)
- Fit/100%/pan
- wheel zoom, Alt views, undo/redo, copy/paste
- filmstrip position and resizing, interface zoom
- the export size estimate
- logs and glitches

Verify its claims before acting on them. In the first session it wrongly reported missing
EXIF ISO and Orientation, because `identify` doesn't show them; PIL's `getexif()` does.

## Before committing

- Run `cargo build --release` (no warnings) and `cargo test --release`.
- Smoke test: start the app (`ljos <a raw>`, or `tools/ui.sh start` headless) and check
  that it opens and shows the photo.
- Only when the owner asks for thorough testing: a before/after CLI comparison for
  rendering or color changes, screenshots of the changed UI.
