# Microsoft Store listing

The text and pictures for Partner Center, Store listings, English. Fill each section,
then paste it into the field of the same name. Limits are Partner Center's. Description
and features are plain text: no HTML, URLs or hand-typed bullets.

## Short description

Ljós is a raw photo editor with built-in film stock emulation.

## Description

Ljós decodes the most common raw formats and lets you crop, straighten, adjust and mask your photos.

I designed it to be simple for beginners while giving professionals every control they need, all in one clean, consistent and beautiful interface.

I added simple but effective tools to edit and export photos in batches. They work with your system's own folders, so your work is always saved and you can pick it up again at any time.

Finally, export comes with sensible defaults and a preview, so you can judge the quality yourself.

Color management is built in, so Ljós is fit for professional work too, as long as your monitor is calibrated. On Windows, Spectrum, another free program of mine, can help you with that.

## What's new in this version



## Product features

Up to 20, each up to 200 characters, one per field. Partner Center adds the bullets.

- Opens most raw photo formats
- Easy to use but packed full of features
- Sensible defaults, giving you the best starting point
- Multiple export options
- Accurate preview and color management for professional work
- Photo management integrated with your OS
- Film stock emulation

## Screenshots

Required: 1–10 PNGs, at least 1366 × 768, up to 3840 × 2160, 50 MB each. They are in
[screenshots/](screenshots/) as `01.png`, `02.png` and so on, in Store order. Each one
may have a caption of up to 200 characters:

| File | Caption |
|---|---|
| 01.png | |
| 02.png | |
| 03.png | |

## Store logo

1:1 app tile icon, 300 × 300 PNG: `store-tile-300.png`, made by
`tools/build_msix.py` next to the package and attached to each `msix-*` release.

## Search terms

Up to 7, each up to 40 characters, 21 words in all.

- raw photo editor
- raw converter
- photo editing
- film emulation
- color grading
- NEF CR2 ARW DNG
- batch photo export

## Copyright and trademark info

Up to 200 characters.

© 2026 Andrea Torti

## Additional license terms

Empty means Microsoft's standard license terms. A single URL shows as a link.

https://github.com/AndreaTorti-01/Ljos/blob/main/LICENSE

## Properties

- **Category:** Photo + video (or Multimedia design, Photo + video production).
- **Privacy policy:** needed only if Ljós collects or sends personal information. It
  makes no network requests.
- **Website:** <!-- write here -->
- **Support contact:** <!-- URL or email -->

## Submission options

Partner Center asks why Ljós uses the restricted capability `runFullTrust`. A reason
that fits: Ljós is a desktop app packaged as MSIX; it needs full trust to open raw files
the user picks anywhere on disk, write `.xmp2` sidecars next to them, move them into
`ljos-done/` and `ljos-rejected/`, and use the GPU through Vulkan or DirectX 12.
