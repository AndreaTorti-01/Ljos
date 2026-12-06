# Website

`site/` is plain HTML, CSS and a few lines of JS, with no build step. Pages publishes it
through `.github/workflows/pages.yml`, which runs only by hand (Actions, Pages, Run
workflow). The owner doesn't want a deploy on every push.

## Concept

A light table. Photos sit on warm opal glass in slide-mount borders, captions are mono
"mount" text with real file and EXIF data, and the divider is a colour-negative strip
(orange mask, sprocket holes, edge numbers). Marcellus and Manrope are the app's own
fonts. The only accent is the logo's sun amber. Light and dark follow the system.

The hero is a before/after split of one raw: the Reset preset against Gold 200. Every
image is a real Ljós render or screenshot.

## Images

| File | Source |
|---|---|
| `bench-reset.webp` | `ljos render DSC_0059.NEF x.jpg --long 2000 --quality 85` with no sidecar |
| `bench-gold.webp` | same, after Gold 200 was picked in the editor (the CLI reads the `.xmp2`) |
| `gold-1to1.webp` | full-size Gold 200 render, `convert -crop 1200x800+2350+2050` |
| `editor.webp`, `crop.webp` | `tools/ui.sh shot` screenshots, window area 1500×950 |

Photos: `cwebp -q 82 -m 6`. Screenshots: `cwebp -q 90 -sharp_yuv -m 6`. The fonts are
`assets/fonts` compressed with `fontTools.ttLib.woff2`. The samples come from
`tools/fetch_samples.sh` (raw.pixls.us, CC0).

## Copy

Follows [copy.md](copy.md). Keep about 250 words of prose and headlines of 7 words or
fewer.

## Verify

```bash
cd site && python3 -m http.server 8765
```

Screenshot it with Playwright at 1440×900 in light and dark and as an iPhone 13, and drag
the split. Fonts fail to load from `file://`, so use the server.
