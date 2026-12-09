# Website

`site/` is plain HTML and CSS, with no JavaScript and no build step. Pages publishes it
through `.github/workflows/pages.yml`, which runs only by hand (Actions, Pages, Run
workflow). The owner doesn't want a deploy on every push. The site is live at
https://andreatorti-01.github.io/Ljos/.

## Concept

One page that reads like a personal blog post, not a product page. Left-aligned: a small
header line (the name, then the links GitHub and Download to the latest release), a
screenshot of Ljós, then the owner's paragraphs. No logo on the page (`logo.svg` is only
the tab icon), no buttons, no extra headings or captions. Light only: background
`#fffff3` and warm dark text, with `color-scheme` set to light.

- The left margin is `clamp(1.25rem, 8vw, 9rem)`, so it grows on wide screens. The right
  margin is 1.25rem.
- Header, screenshot and text share one column, `--col` (56rem). The screenshot has 6 px
  rounded corners and a soft shadow.
- Everything is set in Newsreader (Production Type, OFL), a variable serif with weight
  and optical-size axes: 20 px text, italic grey header links. The files are Fontsource's
  Latin subsets (`@fontsource-variable/newsreader` 5.3.1, the `opsz` files), with the
  license in `fonts/OFL-newsreader.txt`.
- The `sizes` attribute of the screenshot mirrors the margin and `--col`. Change them
  together.

## Copy

The owner writes every word, in first person. Claude only fixes the English and keeps the
owner's wording and tone. This page is exempt from the voice and budget rules in
[copy.md](copy.md) where they clash with the owner's text.

The header ends with Microsoft's own "Download from the Microsoft Store" badge
(`get.microsoft.com/images/en-us dark.svg`, the one for light pages), linking to Store ID
9MWHJLJP70GZ; 36 px tall, 30 px on phones.

## Images

`editor-porsche-<w>.webp` at 1280, 1920 and 2559 px: the owner's own screenshot of Ljós
editing the Porsche in Osaka with Gold 200, 2559×1439, converted from the owner's
monitor profile (MAG 271QPX E2 SDR) to sRGB.
Not retouched (the plates in the filmstrip are too small to read). Lanczos resize in Pillow, WebP
quality 90, method 6, no metadata. The `srcset` lets the browser pick, and `width` and
`height` reserve the space.

## Verify

```bash
python3 -m http.server 8766    # from the repository root, then open /site/
```

Fonts fail to load from `file://`, so use the server. Check at 1440 px wide and as a
375×812 phone: the header, screenshot and text stay left-aligned, and
`document.documentElement.scrollWidth <= innerWidth` (nothing scrolls sideways).
