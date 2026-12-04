"""Statistics of Ljos' value-noise grain field (std, autocorrelation) per cell size and
roughness, a CPU replica of grain_field() in pipeline.wgsl. Used to map spektrafilm grain
to the Size/Roughness sliders."""
import numpy as np
rng = np.random.default_rng(1)
def g(qx, qy, L):
    ix = np.floor(qx).astype(int); iy = np.floor(qy).astype(int)
    fx = qx - ix; fy = qy - iy
    ss = lambda x: x*x*x*(x*(x*6-15)+10)
    ux, uy = ss(fx), ss(fy)
    n = L.shape[0]
    a = L[iy % n, ix % n]; b = L[iy % n, (ix+1) % n]; c = L[(iy+1) % n, ix % n]; d = L[(iy+1) % n, (ix+1) % n]
    return (a*(1-ux)+b*ux)*(1-uy) + (c*(1-ux)+d*ux)*uy
def field(cell, r, N=400):
    L = [rng.uniform(size=(1024,1024)) + rng.uniform(size=(1024,1024)) - 1 for _ in range(3)]
    y, x = np.mgrid[0:N, 0:N] + 0.5
    qx, qy = x / cell, y / cell
    return g(qx, qy, L[0])*(1-0.5*r) + g(qx*2.3+17, qy*2.3+17, L[1])*(0.5+0.5*r) + g(qx*0.45+5, qy*0.45+5, L[2])*0.35
for cell in (0.5, 0.7, 1.0, 1.3, 1.6, 2.0, 3.0):
    for r in (0.0, 0.5, 1.0):
        f = field(cell, r); d = f - f.mean()
        ac = [np.mean(d[:, :-k]*d[:, k:])/np.mean(d*d) for k in (1, 2, 3, 4)]
        print(f"cell {cell:.1f} r {r:.1f} std {f.std():.3f} ac {np.round(ac,3)}")
