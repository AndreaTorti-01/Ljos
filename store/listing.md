# Microsoft Store listing

The text and pictures for Partner Center, Store listings, English. Fill each section,
then paste it into the field of the same name. Limits are Partner Center's. Description
and features are plain text: no HTML, URLs or hand-typed bullets.

## Short description

Optional, up to 1,000 characters; some views show only the first 270. Without it, the
Store shows the description's first paragraph.

<!-- write here -->

## Description

Required, up to 10,000 characters.

<!-- write here -->

## What's new in this version

Up to 1,500 characters.

<!-- write here -->

## Product features

Up to 20, each up to 200 characters. One per line.

<!-- write here -->

## Screenshots

Required: 1–10 PNGs, at least 1366 × 768, up to 3840 × 2160, 50 MB each. Put them in
[screenshots/](screenshots/) as `01.png`, `02.png` and so on, in Store order. Each one
may have a caption of up to 200 characters:

| File | Caption |
|---|---|
| 01.png | |

## Store logo

1:1 app tile icon, 300 × 300 PNG: `store-tile-300.png`, made by
`tools/build_msix.py` next to the package and attached to each `msix-*` release.

## Search terms

<!-- write here -->

## Copyright and trademark info

<!-- write here -->

## Additional license terms

Ljós is GPL-3.0-or-later: link the license or paste its name here.

<!-- write here -->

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
