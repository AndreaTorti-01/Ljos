#!/usr/bin/env python3
"""Generates the Ljós logo (assets/logo.svg): a lion whose mane is rays of light.
Render PNGs with:  python3 tools/gen_logo.py && python3 -c "import cairosvg; ..." (see below)."""
import math, sys, pathlib

C = 128.0

def pol(r, a):
    a = math.radians(a)
    return C + r * math.sin(a), C - r * math.cos(a)

def ray(a, r0, r1, half, swirl):
    """Flame-like ray: base on radius r0 spanning ±half degrees, tip at r1, bent by swirl."""
    b0 = pol(r0, a - half)
    b1 = pol(r0, a + half)
    tip = pol(r1, a + swirl)
    c0 = pol((r0 + r1) * 0.55, a - half * 0.35 + swirl * 0.2)
    c1 = pol((r0 + r1) * 0.62, a + half * 0.9 + swirl * 0.6)
    f = lambda p: f"{p[0]:.1f} {p[1]:.1f}"
    return f"M{f(b0)} Q{f(c0)} {f(tip)} Q{f(c1)} {f(b1)} Z"

N = 18
rays_long = " ".join(ray(i * 360 / N, 58, 125, 8.5, 9) for i in range(N))
rays_short = " ".join(ray(i * 360 / N + 180 / N, 54, 100, 7.5, 8) for i in range(N))

svg = f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256">
  <defs>
    <radialGradient id="glow" cx="128" cy="128" r="128" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#fff6d0" stop-opacity="0.95"/>
      <stop offset="0.38" stop-color="#ffc24a" stop-opacity="0.45"/>
      <stop offset="1" stop-color="#ff8a00" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="rayL" cx="128" cy="128" r="126" gradientUnits="userSpaceOnUse">
      <stop offset="0.35" stop-color="#ffe9a6"/>
      <stop offset="0.7" stop-color="#ffb02e"/>
      <stop offset="1" stop-color="#f2691b"/>
    </radialGradient>
    <radialGradient id="rayS" cx="128" cy="128" r="102" gradientUnits="userSpaceOnUse">
      <stop offset="0.4" stop-color="#fff3c4"/>
      <stop offset="1" stop-color="#ffbf3f"/>
    </radialGradient>
    <linearGradient id="face" x1="0" y1="70" x2="0" y2="200" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#4a2c12"/>
      <stop offset="1" stop-color="#1d1209"/>
    </linearGradient>
    <radialGradient id="eye" cx="0.5" cy="0.5" r="0.6">
      <stop offset="0" stop-color="#ffffff"/>
      <stop offset="1" stop-color="#ffd76a"/>
    </radialGradient>
  </defs>
  <circle cx="128" cy="128" r="128" fill="url(#glow)"/>
  <path d="{rays_long}" fill="url(#rayL)"/>
  <path d="{rays_short}" fill="url(#rayS)"/>
  <g fill="url(#face)" stroke="#ffd27a" stroke-width="4">
    <circle cx="90" cy="84" r="15"/>
    <circle cx="166" cy="84" r="15"/>
  </g>
  <g fill="#ffb84a" opacity="0.55"><circle cx="90" cy="84" r="6"/><circle cx="166" cy="84" r="6"/></g>
  <path d="M128 70 C152 70 174 80 182 101 C190 121 187 142 179 158 C169 178 149 194 128 198
           C107 194 87 178 77 158 C69 142 66 121 74 101 C82 80 104 70 128 70 Z"
        fill="url(#face)" stroke="#ffd27a" stroke-width="4" stroke-linejoin="round"/>
  <g fill="none" stroke="#ffd27a" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round">
    <path d="M96 108 Q106 101 118 106 M160 108 Q150 101 138 106" stroke-width="2.6"/>
    <path d="M128 84 L128 98 M118 86 L121 97 M138 86 L135 97" stroke-width="2.2" opacity="0.7"/>
    <path d="M122 124 L117 148 M134 124 L139 148"/>
    <path d="M128 164 L128 173 M128 173 Q118 182 106 175 M128 173 Q138 182 150 175"/>
    <path d="M92 150 Q98 160 108 162 M164 150 Q158 160 148 162" stroke-width="2.4" opacity="0.8"/>
  </g>
  <path d="M90 123 Q103 110 119 119 Q105 131 90 123 Z" fill="url(#eye)"/>
  <path d="M166 123 Q153 110 137 119 Q151 131 166 123 Z" fill="url(#eye)"/>
  <path d="M112 146 Q128 140 144 146 Q140 156 128 163 Q116 156 112 146 Z" fill="#ffd27a"/>
</svg>
'''
out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "assets/logo.svg")
out.write_text(svg)
print("wrote", out)
