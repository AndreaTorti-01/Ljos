#!/usr/bin/env python3
"""Builds the Microsoft Store package: target/msix/ljos-<version>-x64.msix (unsigned; the
Store signs it) and target/msix/store-tile-300.png for the listing.

    pip install resvg-py pillow
    python tools/build_msix.py [--no-build] [--logo other.svg]

Needs the Windows SDK (makeappx, makepri). The identity comes from Partner Center,
Product identity, through the environment: MSIX_IDENTITY_NAME, MSIX_PUBLISHER (the
"CN=..." string) and MSIX_PUBLISHER_DISPLAY_NAME (the MSIX workflow sets the Store's).
Without them it uses local test
values, good for `Add-AppxPackage -Register target\\msix\\stage\\AppxManifest.xml`
(Developer Mode) but not for the Store."""
import argparse, glob, io, os, pathlib, re, shutil, subprocess, sys
from xml.sax.saxutils import escape

ROOT = pathlib.Path(__file__).resolve().parent.parent

# Square44x44Logo sizes Windows picks from for the taskbar, Start and Explorer.
TARGET_SIZES = [16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256]
SCALES = [100, 200, 400]


def cargo_version():
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    v = re.search(r'^version = "(\d+)\.(\d+)\.(\d+)', text, re.M).groups()
    return ".".join(v), ".".join(v) + ".0"  # the Store reserves the fourth part: 0


def sdk_tool(name):
    roots = [os.environ.get("MSIX_SDK_BIN", "")] + sorted(
        glob.glob(r"C:\Program Files (x86)\Windows Kits\10\bin\10.*\x64"), reverse=True)
    for r in roots:
        p = pathlib.Path(r) / name
        if r and p.exists():
            return str(p)
    sys.exit(f"{name} not found: install the Windows SDK or set MSIX_SDK_BIN")


def run(*args):
    print(">", " ".join(map(str, args)), flush=True)
    subprocess.run(list(map(str, args)), check=True)


class Logo:
    def __init__(self, path):
        import resvg_py  # noqa: F401
        self.svg = pathlib.Path(path).read_text(encoding="utf-8")

    def image(self, px):
        import resvg_py
        from PIL import Image
        png = bytes(resvg_py.svg_to_bytes(svg_string=self.svg, width=px, height=px))
        return Image.open(io.BytesIO(png)).convert("RGBA")

    def save(self, path, w, h=None, fill=1.0):
        """The logo centered on a transparent w x h canvas, fill = its share of the height."""
        from PIL import Image
        h = h or w
        px = max(1, round(min(w, h) * fill))
        canvas = Image.new("RGBA", (w, h), (0, 0, 0, 0))
        canvas.alpha_composite(self.image(px), ((w - px) // 2, (h - px) // 2))
        canvas.save(path)


def assets(logo, out):
    out.mkdir(parents=True)
    for s in SCALES:
        k = s / 100
        logo.save(out / f"Square44x44Logo.scale-{s}.png", round(44 * k))
        logo.save(out / f"Square150x150Logo.scale-{s}.png", round(150 * k), fill=0.66)
        logo.save(out / f"Wide310x150Logo.scale-{s}.png", round(310 * k), round(150 * k), fill=0.66)
        logo.save(out / f"StoreLogo.scale-{s}.png", round(50 * k))
    for t in TARGET_SIZES:
        for alt in ("", "_altform-unplated", "_altform-lightunplated"):
            logo.save(out / f"Square44x44Logo.targetsize-{t}{alt}.png", t)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--no-build", action="store_true", help="use the existing target/release/ljos.exe")
    ap.add_argument("--logo", default=str(ROOT / "assets" / "logo.svg"))
    ap.add_argument("--out", default=str(ROOT / "target" / "msix"))
    a = ap.parse_args()

    crate, version = cargo_version()
    identity = os.environ.get("MSIX_IDENTITY_NAME") or "Ljos.LocalTest"
    publisher = os.environ.get("MSIX_PUBLISHER") or "CN=Ljos Local Test"
    display = os.environ.get("MSIX_PUBLISHER_DISPLAY_NAME") or "Andrea Torti"

    if not a.no_build:
        run("cargo", "build", "--release")
    exe = ROOT / "target" / "release" / "ljos.exe"
    if not exe.exists():
        sys.exit(f"{exe} is missing: run without --no-build")

    out = pathlib.Path(a.out)
    stage = out / "stage"
    shutil.rmtree(stage, ignore_errors=True)
    stage.mkdir(parents=True)
    shutil.copy2(exe, stage / "ljos.exe")
    for f in ("LICENSE", "NOTICE.md"):
        if (ROOT / f).exists():
            shutil.copy2(ROOT / f, stage / f)

    logo = Logo(a.logo)
    assets(logo, stage / "Assets")
    logo.save(out / "store-tile-300.png", 300)

    manifest = (ROOT / "packaging" / "msix" / "AppxManifest.xml").read_text(encoding="utf-8")
    manifest = re.sub(r"<!--.*?-->\s*", "", manifest, count=1, flags=re.S)
    values = {
        "identity_name": identity, "publisher": publisher, "publisher_display_name": display,
        "version": version, "description": "A lean, GPU-accelerated raw photo editor",
    }
    for k, v in values.items():
        manifest = manifest.replace("{" + k + "}", escape(v, {'"': "&quot;"}))
    (stage / "AppxManifest.xml").write_text(manifest, encoding="utf-8")

    makepri, makeappx = sdk_tool("makepri.exe"), sdk_tool("makeappx.exe")
    pricfg = out / "priconfig.xml"
    run(makepri, "createconfig", "/cf", pricfg, "/dq", "en-US", "/pv", "10.0.0", "/o")
    run(makepri, "new", "/pr", stage, "/cf", pricfg, "/mn", stage / "AppxManifest.xml",
        "/of", stage / "resources.pri", "/o")
    msix = out / f"ljos-{crate}-x64.msix"
    run(makeappx, "pack", "/o", "/h", "SHA256", "/d", stage, "/p", msix)
    print("wrote", msix, "and", out / "store-tile-300.png")


if __name__ == "__main__":
    main()
