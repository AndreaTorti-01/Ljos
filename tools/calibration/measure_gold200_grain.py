"""Measures spektrafilm Gold 200 grain: log-luminance std vs. exposure and the
normalized RGB covariance at grey (its Cholesky factor is used in pipeline.wgsl)."""
import numpy as np, sys
sys.path.insert(0, __import__('os').path.dirname(__file__))
from grain_lib import sim, W, H, PP_Y
s = sim()
rows = []
for ev in (-6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4):
    img = np.full((H, W, 3), 0.184 * 2.0 ** ev, np.float32)
    out = np.asarray(s.process(img), float)[20:-20, 20:-20]
    y = np.maximum(out @ PP_Y, 1e-7); pv = y ** (1 / 2.2)
    rows.append((ev, pv.mean(), np.log(y).std()))
    print(f"EV {ev:+d} pv {pv.mean():.4f} luma-log-std {np.log(y).std():.4f}")
# Normalized covariance at grey (log channels), luma (PP weights) std = 1.
img = np.full((H, W, 3), 0.184, np.float32)
L = np.log(np.maximum(np.asarray(s.process(img), float)[20:-20, 20:-20], 1e-7)).reshape(-1, 3)
L -= L.mean(0)
w = PP_Y; ls = (L @ w).std()
C = np.cov((L / ls).T)
M = np.linalg.cholesky(C)
print("luma log std", ls); print("cov/luma^2", C.round(4)); print("cholesky", M.round(4))
