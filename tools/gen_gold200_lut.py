"""Bake the Kodak Gold 200 film simulation into a 3D LUT for Ljós.

Runs spektrafilm (https://github.com/andreavolpato/spektrafilm, GPLv3; profile data
CC BY-SA 4.0) in its deterministic LUT mode: Kodak Gold 200 negative (datasheet
E-7022) printed on Kodak Portra Endura, enlarger TH-KG3 with the profile's neutral
filtration, scanned under D50 with white correction. Spatial/stochastic effects (grain, halation, blur)
are off: Ljós renders those with its grain and glow stages.

Grid: N^3 samples of linear ProPhoto RGB (D50), each channel log2-encoded over
[EV_MIN, EV_MAX] stops relative to 0.18 (the same encoding the shader's
film_lookup uses). Output: linear ProPhoto RGB (display-referred print scan).

Usage: python gen_gold200_lut.py <out.bin.gz>
File: magic "LJLUT1", u32 N, f32 ev_min, f32 ev_max, then N^3 x 3 float16
(little endian), r fastest, then g, then b.
"""
import gzip, struct, sys
import numpy as np
from spektrafilm.runtime.params_builder import digest_params, init_params
from spektrafilm.runtime.pipeline import SimulationPipeline

N, EV_MIN, EV_MAX = 48, -12.0, 8.0

def pipeline():
    p = init_params(film_profile="kodak_gold_200", print_profile="kodak_portra_endura")
    # spektrafilm's lut_mode switches, replicated so the scanner white correction (a
    # global, deterministic per-pixel scale) can stay on.
    p.debug.deactivate_spatial_effects = True
    p.debug.deactivate_stochastic_effects = True
    p.camera.auto_exposure = False
    p.camera.exposure_compensation_ev = 0.0
    p.enlarger.print_exposure_compensation = False
    p.enlarger.print_exposure = 1.0
    p.film_render.halation.boost_ev = 0.0
    p.scanner.black_correction = False
    p.scanner.unsharp_mask = (0.0, 0.0)
    p.io.input_color_space = "ProPhoto RGB"
    p.io.output_color_space = "ProPhoto RGB"
    p.io.input_cctf_decoding = False
    p.io.output_cctf_encoding = False
    # Scan normalization (spektrafilm's scanner white correction): paper white maps to
    # display white (0.98 sRGB-encoded) with print exposure re-solved to keep mid grey;
    # the print's black density is kept.
    p.scanner.white_correction = True
    return SimulationPipeline(digest_params(p))

def run(sim, rgb):
    img = np.asarray(rgb, np.float32).reshape(-1, 1, 3)
    return np.asarray(sim.process(img), dtype=np.float64).reshape(-1, 3)

def main(out):
    sim = pipeline()
    e = np.linspace(EV_MIN, EV_MAX, N)
    v = 0.18 * 2.0 ** e
    b, g, r = np.meshgrid(v, v, v, indexing="ij")  # r fastest in C order
    grid = np.stack([r.ravel(), g.ravel(), b.ravel()], -1)
    res = np.concatenate([run(sim, grid[i:i + 8192]) for i in range(0, len(grid), 8192)])
    assert np.isfinite(res).all()
    with gzip.open(out, "wb") as f:
        f.write(b"LJLUT1" + struct.pack("<Iff", N, EV_MIN, EV_MAX))
        f.write(res.astype("<f2").tobytes())
    ramp = run(sim, [[0.18 * 2.0 ** k] * 3 for k in range(-6, 9)])
    for k, o in zip(range(-6, 9), ramp):
        print(f"EV {k:+d}: {o}")

if __name__ == "__main__":
    main(sys.argv[1])
