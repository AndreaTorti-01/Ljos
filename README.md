<p align="center">
  <img src="assets/logo.svg" alt="Ljós logo: a lion's face inside a sun" width="120">
</p>

<h1 align="center">Ljós, a minimal raw photo editor</h1>

<p align="center">
  Ljós develops raw files on the GPU, with the sliders in Lightroom's order, and writes every edit to a sidecar next to the raw. It runs on Linux, Windows and macOS. Free and open source.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/AndreaTorti-01/Ljos" alt="GPL-3.0 license"></a>
  <a href="https://andreatorti-01.github.io/Ljos/">Website</a>
</p>

<p align="center">
  <img src="site/img/editor.webp" alt="Ljós editor with a park bench photo, the Gold 200 preset selected and the basic sliders on a warm grainy panel" width="100%">
</p>

<table>
  <tr>
    <td width="50%" align="center" valign="middle">
      <img src="site/img/crop.webp" alt="Crop tool with the frame rotated a few degrees inside a still life" width="420">
    </td>
    <td width="50%" align="center" valign="middle">
      <img src="site/img/gold-1to1.webp" alt="100% crop of a lion face on the bench with Gold 200 grain" width="420">
    </td>
  </tr>
</table>

## How it works

### Pipeline

Ljós decodes raws with rawler, demosaics with RCD and works in linear ProPhoto D50, as Lightroom does. Noise reduction, tone, color, HSL points, grading wheels, sharpening, lensfun corrections, guided perspective, vignette, grain and glow run as wgpu compute passes in Camera Raw's order. Nikon NEF gets the most testing.

### Kodak Gold 200

The profile is a 3D LUT baked with [spektrafilm](https://github.com/andreavolpato/spektrafilm) from Kodak's E-7022 datasheet. Grain and halation are measured from the same simulation. Selecting it locks the sliders that would change the look.

### Sidecars

Edits go to `<photo>.xmp2`, with Lightroom `crs:` fields and the full settings as JSON. An Adobe `.xmp` is read but never written. V marks a photo done and X rejects it: the raw and its sidecars move at once into `ljos-done/` or `ljos-rejected/`, and the filmstrip filters by state. Ljós deletes nothing, and exports never overwrite a file.

### Export

JPEG through mozjpeg, 16-bit TIFF and PNG, in sRGB, Display P3 or Adobe RGB, and ProPhoto for TIFF and PNG. Every EXIF field of the raw goes along, GPS included, with an ICC profile. The export window shows the file as it will be saved, zoomable to 100 %, with its exact size; its filmstrip picks the photo. File names take `{name}`, `{date}`, `{time}` and `{n}`.

## Keys

- ← and → change photo
- V marks done, X rejects (again to undo)
- Ctrl+click and Shift+click select several photos, Ctrl+A all of them
- J shows clipping on the photo
- Z toggles fit and 100%
- C opens the crop tool, Esc leaves it
- Ctrl+Z and Ctrl+Shift+Z undo and redo
- Ctrl+C and Ctrl+V copy and paste settings

## Command line

```
ljos [files or folders...]
ljos render <raw> <out.jpg|tif|png> [--long N] [--quality Q] [--space srgb|p3|adobe|prophoto]
            [--settings file.json] [--set path=value ...] [--variants list.txt]
ljos settings
```

`ljos settings` prints the default settings as JSON; its paths are the ones `--set` takes. A render reads the raw's sidecar if there is one.

## Build from source

Ljós needs a stable Rust toolchain and a GPU with Vulkan, Metal or DirectX 12.

```
cargo build --release
cargo test --release
```

The website is plain HTML in `site/`. It is published by hand: Actions tab, Pages workflow, Run workflow. Set Settings › Pages › Source to GitHub Actions once, before the first run.

Developer notes are in [CLAUDE.md](CLAUDE.md) and [docs/](docs/).

## Third-party data and code

- [spektrafilm](https://github.com/andreavolpato/spektrafilm) by Andrea Volpato (GPLv3, profile data CC BY-SA 4.0): the Gold 200 LUT (`data/kodak_gold_200.lut.gz`, made by `tools/gen_gold200_lut.py`) and the measured grain and halation.
- lensfun database (CC BY-SA 3.0): `data/lensfun-db.xml.gz`.
- Adobe DNG SDK ACR3 default tone curve (`data/acr3_tone_curve.txt`), as distributed in RawTherapee (GPLv3).
- rawler (LGPL-2.1) for decoding, moxcms for color management, mozjpeg for JPEG.
- Manrope and Marcellus fonts (OFL), Phosphor icons.
- Sample photos on this page and the website: [raw.pixls.us](https://raw.pixls.us), CC0.

## License

[GPL-3.0-or-later](LICENSE)
