# Testing and visual verification

The owner requires both kinds of checks: unit tests, and a look at real renders and the
running UI. The cloud container has no GPU. wgpu runs on lavapipe (software Vulkan), and
the GUI runs on Xvfb.

## Unit tests

`cargo test --release` covers:

- tone curve: ACR3 match, monotonicity, ends
- color: temperature/tint round trips
- XMP: round trip, Lightroom merge preservation, rating-only writes, refusing unknown files
- geometry: straighten inscribes and recovers; handles keep aspect and bounds
- Gold 200 LUT sanity
- reject moves

Nothing exercises the GPU pipeline yet. Use CLI renders for that.

## Sample raws

`tools/fetch_samples.sh <dir>` downloads these from raw.pixls.us (CC0):

| File | Camera and lens |
|---|---|
| `DSC_0059.NEF` | D3200 + AF-S 50mm f/1.8G (the owner's camera) |
| `DSC_0750.NEF` | Z 6 + Z 24-70 f/4 |
| `lossless_compressed_14_bit.NEF` | D750 + Tamron 35 |
| `_MG_7191.CR2` | 450D |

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

## Headless GUI

```bash
tools/run_ui.sh /path/to/folder-or-files          # starts Xvfb :99 if needed, (re)starts the app
export DISPLAY=:99
W=$(xdotool search --name "Lj" | head -1); xdotool windowfocus $W   # REQUIRED before keys
xdotool key c                                      # keys: ←/→, x reject, z fit/100%, c crop, Esc
xdotool mousemove 1132 784; xdotool mousedown 1; sleep 0.3
for p in "1100 760" "1000 670" "900 600"; do xdotool mousemove $p; sleep 0.3; done; xdotool mouseup 1
sleep 3; import -window root shot.png              # wait ~1.5–4 s for a render first
```

Gotchas:

- **Focus.** There's no window manager, so keys reach the app only after
  `xdotool windowfocus`.
- **Slow frames.** Each frame takes 0.3–0.5 s, so drag with several small moves and short
  sleeps. A press followed at once by a click can be missed.
- **Size.** The window is 1500×950 on a 1600×1000 screen. Look at shots downscaled; crop
  for detail.
- **Logs.** The app log is in `$LJOS_LOG` (default `/tmp/ljos-ui.log`). Only the lavapipe
  "software rasterizer" warning is expected there.
- **Copy the samples first.** Work on a copy of the samples: the app writes sidecars,
  and rejects move files.

## Testing subagent (the owner asked for this)

Hand repetitive UI flows and screenshot inspection to a **Sonnet, medium effort**
general-purpose agent. Tell it:

- not to edit code,
- how to run the app (above),
- where to copy the samples,
- the flows to check,
- to report a PASS/FAIL table with screenshot paths, plus concrete bugs ordered by severity.

The first session's brief covered 14 flows:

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
- reject/move
- export (EXIF/ICC)
- Fit/100%/pan
- logs and glitches

Verify its claims before acting on them. In the first session it wrongly reported missing
EXIF ISO and Orientation, because `identify` doesn't show them; PIL's `getexif()` does.

## Before committing

- Run `cargo build --release` (no warnings) and `cargo test --release`.
- If rendering or color changed, look at a before/after CLI comparison.
- If the UI changed, take a screenshot of the affected panel or tool.
