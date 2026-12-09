#!/usr/bin/env python3
"""Logo candidates: a lion's head in profile whose mane is one swoosh that thins into a
trail of light. Flat shapes, three or four muted yellows and browns, no gradients.

    python tools/gen_logo_drafts.py [out_dir]     # default assets/logo-drafts

Writes <variant>.svg and, when resvg-py and Pillow are installed (pip install resvg-py
pillow), <variant>.png at 512 px and sheet.png with every variant at 384 and 48 px."""
import io, pathlib, sys

INK = "#2e2619"
SUN = "#e2c472"
OCHRE = "#c79f4f"
CREAM = "#f5edd8"

# 256 x 256 canvas, the lion faces right.
HEAD = ("M122 84 C138 72 156 70 170 76 C178 80 182 84 186 88 C196 92 204 96 210 102 "
        "C214 106 215 116 212 122 C208 126 204 126 203 128 C206 134 205 142 198 146 "
        "C190 150 184 150 180 150 C182 156 178 162 170 164 C156 168 140 166 130 158 "
        "C116 146 112 104 122 84 Z")
EYE = "M164 94 Q172 87 181 91 Q173 97 164 94 Z"
NOSE = "M204 103 C210 102 214 108 213 116 C208 116 204 111 204 103 Z"
MOUTH = "M204 129 C200 136 192 141 181 146"
# The mane: from the brow over the head, down the back, then out as a thin tail.
MANE = ("M176 66 C150 40 96 34 66 62 C38 90 32 140 44 170 C52 194 40 218 14 236 "
        "C72 220 112 188 146 160 C134 140 130 110 142 88 C152 74 162 68 176 66 Z")
BEARD = "M178 160 C166 182 138 192 112 184 C126 178 134 170 138 160 Z"
# Two strands inside the mane, the light streaks.
STRANDS = "M154 50 C114 48 78 80 68 134 C64 160 60 182 48 202 M136 70 C110 86 96 118 98 156"


def svg(bg, body):
    return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256">\n'
            f'  {bg}\n{body}</svg>\n')


def lion(mane, strand, face, feature, outline=None, w=0):
    st = (f' stroke="{outline}" stroke-width="{w}" stroke-linejoin="round" stroke-linecap="round"'
          if outline else "")
    return (f'  <path d="{BEARD}" fill="{mane}"{st}/>\n'
            f'  <path d="{HEAD}" fill="{face}"{st}/>\n'
            f'  <path d="{MANE}" fill="{mane}"{st}/>\n'
            f'  <path d="{STRANDS}" fill="none" stroke="{strand}" stroke-width="{max(w, 3)}" stroke-linecap="round"/>\n'
            f'  <path d="{EYE}" fill="{feature}"/>\n'
            f'  <path d="{NOSE}" fill="{feature}"/>\n'
            f'  <path d="{MOUTH}" fill="none" stroke="{feature}" stroke-width="{max(w - 1, 3)}" stroke-linecap="round"/>\n')


CIRCLE = '<circle cx="128" cy="128" r="124" fill="{}"/>'
VARIANTS = {
    # dark head, yellow mane on a cream disc
    "flat": svg(CIRCLE.format(CREAM), lion(SUN, CREAM, INK, SUN)),
    # brown outlines on a yellow rounded square
    "line": svg(f'<rect x="8" y="8" width="240" height="240" rx="48" fill="{SUN}"/>',
                lion(CREAM, INK, SUN, INK, INK, 6)),
    # cream head, yellow mane on a dark disc
    "badge": svg(CIRCLE.format(INK), lion(SUN, INK, CREAM, INK)),
    # one ochre on cream
    "mono": svg(CIRCLE.format(CREAM), lion(OCHRE, CREAM, CREAM, OCHRE, OCHRE, 5)),
}


def main():
    out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "assets/logo-drafts")
    out.mkdir(parents=True, exist_ok=True)
    for name, text in VARIANTS.items():
        (out / f"{name}.svg").write_text(text)
    try:
        import resvg_py
        from PIL import Image
    except ImportError:
        print("wrote the SVGs; install resvg-py and Pillow for the PNGs")
        return
    render = lambda t, px: Image.open(io.BytesIO(bytes(
        resvg_py.svg_to_bytes(svg_string=t, width=px, height=px)))).convert("RGBA")
    sheet = Image.new("RGBA", (400 * len(VARIANTS), 460), "#808080")
    for i, (name, text) in enumerate(VARIANTS.items()):
        render(text, 512).save(out / f"{name}.png")
        sheet.alpha_composite(render(text, 384), (400 * i + 8, 8))
        sheet.alpha_composite(render(text, 48), (400 * i + 8, 400))
    sheet.save(out / "sheet.png")
    print("wrote", out)


if __name__ == "__main__":
    main()
