#!/usr/bin/env python3
"""Renders the app icons from the logo (assets/logo.svg): the window icon
(assets/logo-256.png), the Windows icon (assets/ljos.ico), the installer icons
(assets/icons/*.png, ljos.icns) and the website's favicon (site/img/logo.svg).
The Store package renders its own from the same SVG (tools/build_msix.py).

    pip install resvg-py pillow
    python tools/gen_icons.py"""
import io, pathlib, shutil

import resvg_py
from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parent.parent
SVG = ROOT / "assets" / "logo.svg"


def render(px):
    png = bytes(resvg_py.svg_to_bytes(svg_path=str(SVG), width=px, height=px))
    return Image.open(io.BytesIO(png)).convert("RGBA")


def main():
    render(256).save(ROOT / "assets" / "logo-256.png")
    icons = ROOT / "assets" / "icons"
    for s in (32, 128, 256, 512):
        render(s).save(icons / f"{s}x{s}.png")
    # Each size rendered from the SVG, not scaled down from the largest.
    ico = [render(s) for s in (16, 20, 24, 32, 40, 48, 64, 128, 256)]
    ico[-1].save(ROOT / "assets" / "ljos.ico", sizes=[i.size for i in ico], append_images=ico[:-1])
    big = render(1024)
    big.save(icons / "ljos.icns", append_images=[render(s) for s in (16, 32, 64, 128, 256, 512)])
    shutil.copyfile(SVG, ROOT / "site" / "img" / "logo.svg")


if __name__ == "__main__":
    main()
