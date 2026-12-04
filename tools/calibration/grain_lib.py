"""Shared spektrafilm setup for the grain/halation measurements (Kodak Gold 200,
6 um per pixel: 600 px across a 3.6 mm patch). See docs/film.md."""
import numpy as np, sys, json
from spektrafilm.runtime.params_builder import digest_params, init_params
from spektrafilm.runtime.pipeline import SimulationPipeline
W, H = 600, 400
def sim(grain=True, halation=False, fmt=3.6):
    p = init_params(film_profile="kodak_gold_200", print_profile="kodak_portra_endura")
    p.camera.auto_exposure = False
    p.camera.film_format_mm = fmt   # 6 um / px at 600 px long side
    p.enlarger.print_exposure_compensation = False
    p.io.input_color_space = "ProPhoto RGB"; p.io.output_color_space = "ProPhoto RGB"
    p.io.input_cctf_decoding = False; p.io.output_cctf_encoding = False
    p.scanner.white_correction = True
    p.film_render.grain.active = grain
    p.film_render.halation.active = halation
    return SimulationPipeline(digest_params(p))
PP_Y = np.array([0.2880411, 0.7118689, 0.0000899])
def stats(out):
    y = np.maximum(out @ PP_Y, 0); pv = y ** (1/2.2)
    c = out / np.maximum(y[..., None], 1e-6)           # chromaticity-ish ratios
    m = pv[20:-20, 20:-20]; d = m - m.mean()
    ac = [np.mean(d[:, :-k] * d[:, k:]) / np.mean(d * d) for k in (1, 2, 3, 4, 6, 8)]
    return dict(pv_mean=float(m.mean()), pv_std=float(m.std()),
                rg_std=float((np.log(c[..., 0] / c[..., 1]))[20:-20, 20:-20].std()),
                bg_std=float((np.log(c[..., 2] / np.maximum(c[..., 1], 1e-6)))[20:-20, 20:-20].std()),
                ac=[round(float(a), 3) for a in ac])
