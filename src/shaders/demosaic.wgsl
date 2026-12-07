// Load-time raw processing: unpacking + black/white levels + WB pre-multipliers,
// then RCD (Ratio Corrected Demosaicing, L. Sanz Rodríguez) in five passes.

struct DemParams {
    size: vec4<u32>,   // w, h, _, _
    pat: vec4<u32>,    // CFA colors at (0,0) (1,0) (0,1) (1,1)  [index = (y&1)*2 + (x&1)]
    black: vec4<f32>,  // per CFA position (or per channel for RGB data)
    white: vec4<f32>,
    pre: vec4<f32>,    // pre-multipliers per color channel
    imp: vec4<f32>,    // speckles: ROAD threshold (in noise sigmas, 0 = off), noise floor per color
};

@group(0) @binding(0) var<uniform> D: DemParams;
@group(0) @binding(1) var<storage, read> raw: array<u32>;
@group(0) @binding(2) var cfa_t: texture_2d<f32>;
@group(0) @binding(3) var vh_t: texture_2d<f32>;
@group(0) @binding(4) var green_t: texture_2d<f32>;
@group(0) @binding(5) var pq_t: texture_2d<f32>;
@group(0) @binding(6) var rgb1_t: texture_2d<f32>;
@group(0) @binding(7) var out_r: texture_storage_2d<r32float, write>;
@group(0) @binding(8) var out_rgba32: texture_storage_2d<rgba32float, write>;
@group(0) @binding(9) var out_rgba16: texture_storage_2d<rgba16float, write>;

const EPS = 1e-5;
const EPSSQ = 1e-10;

fn wh() -> vec2<i32> { return vec2<i32>(i32(D.size.x), i32(D.size.y)); }
fn color_at(p: vec2<i32>) -> u32 { return D.pat[(u32(p.y) & 1u) * 2u + (u32(p.x) & 1u)]; }

// Mirror addressing keeps the CFA parity.
fn mirror(p: vec2<i32>) -> vec2<i32> {
    let s = wh();
    var q = abs(p);
    if (q.x >= s.x) { q.x = 2 * (s.x - 1) - q.x; }
    if (q.y >= s.y) { q.y = 2 * (s.y - 1) - q.y; }
    return clamp(q, vec2<i32>(0), s - 1);
}

fn raw_at(i: u32) -> f32 {
    let w = raw[i >> 1u];
    return f32(select(w & 0xffffu, w >> 16u, (i & 1u) == 1u));
}

@compute @workgroup_size(16, 16)
fn prep(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    if (p.x >= wh().x || p.y >= wh().y) { return; }
    let pos = (u32(p.y) & 1u) * 2u + (u32(p.x) & 1u);
    let v = raw_at(u32(p.y) * D.size.x + u32(p.x));
    let n = (v - D.black[pos]) / max(D.white[pos] - D.black[pos], 1.0);
    let c = D.pat[pos];
    textureStore(out_r, p, vec4<f32>(max(n, 0.0) * D.pre[c], 0.0, 0.0, 1.0));
}

// Linear (already demosaiced) raw data: three samples per pixel.
@compute @workgroup_size(16, 16)
fn prep_rgb(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    if (p.x >= wh().x || p.y >= wh().y) { return; }
    let i = (u32(p.y) * D.size.x + u32(p.x)) * 3u;
    var o = vec3<f32>(0.0);
    for (var c = 0u; c < 3u; c++) {
        let v = raw_at(i + c);
        o[c] = max((v - D.black[c]) / max(D.white[c] - D.black[c], 1.0), 0.0) * D.pre[c];
    }
    textureStore(out_rgba16, p, vec4<f32>(o, 1.0));
}

fn cf(p: vec2<i32>) -> f32 { return textureLoad(cfa_t, mirror(p), 0).r; }
fn sq(x: f32) -> f32 { return x * x; }

// Speckles (impulse noise) on the mosaic, before demosaicing spreads them into colored
// blobs. The 8 same-color neighbors are at distance 2. The detector is ROAD (Garnett et
// al. 2005): the sum of the 4 smallest absolute differences to them, large only when the
// pixel differs from at least 5 of 8 neighbors, so edges and thin lines score low. It is
// compared with the local noise: the neighbors' spread, at least the read noise. A pixel
// above (or below) 7 of its 8 neighbors and past the threshold moves to their median,
// with a soft switch over [T, 1.5 T].
@compute @workgroup_size(16, 16)
fn impulse(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    if (p.x >= wh().x || p.y >= wh().y) { return; }
    let v = cf(p);
    var n = array<f32, 8>(
        cf(p + vec2<i32>(-2, 0)), cf(p + vec2<i32>(2, 0)), cf(p + vec2<i32>(0, -2)), cf(p + vec2<i32>(0, 2)),
        cf(p + vec2<i32>(-2, -2)), cf(p + vec2<i32>(2, -2)), cf(p + vec2<i32>(-2, 2)), cf(p + vec2<i32>(2, 2)));
    var d: array<f32, 8>;
    for (var i = 0; i < 8; i++) { d[i] = abs(n[i] - v); }
    // Insertion sorts (8 values).
    for (var i = 1; i < 8; i++) {
        let a = n[i];
        let b = d[i];
        var j = i - 1;
        while (j >= 0 && n[j] > a) { n[j + 1] = n[j]; j--; }
        n[j + 1] = a;
        j = i - 1;
        while (j >= 0 && d[j] > b) { d[j + 1] = d[j]; j--; }
        d[j + 1] = b;
    }
    let road = d[0] + d[1] + d[2] + d[3];
    // Ranks 3 and 6 of 8 are about ±0.43 σ of a Gaussian.
    let fl = D.imp[1u + D.pat[(u32(p.y) & 1u) * 2u + (u32(p.x) & 1u)]];
    let sigma = max((n[5] - n[2]) / 0.86, max(fl, 1e-6));
    let t = D.imp.x;
    var w = smoothstep(t, 1.5 * t, road / sigma);
    if (v <= n[6] && v >= n[1]) { w = 0.0; }
    let med = 0.5 * (n[3] + n[4]);
    textureStore(out_r, p, vec4<f32>(mix(v, med, w), 0.0, 0.0, 1.0));
}

fn hpf_v(p: vec2<i32>) -> f32 {
    let c = vec2<i32>(0, 1);
    return sq((cf(p - 3 * c) - cf(p - c) - cf(p + c) + cf(p + 3 * c)) - 3.0 * (cf(p - 2 * c) + cf(p + 2 * c)) + 6.0 * cf(p));
}
fn hpf_h(p: vec2<i32>) -> f32 {
    let c = vec2<i32>(1, 0);
    return sq((cf(p - 3 * c) - cf(p - c) - cf(p + c) + cf(p + 3 * c)) - 3.0 * (cf(p - 2 * c) + cf(p + 2 * c)) + 6.0 * cf(p));
}

// Step 1: vertical/horizontal discrimination.
@compute @workgroup_size(16, 16)
fn vh(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    if (p.x >= wh().x || p.y >= wh().y) { return; }
    let v = max(EPSSQ, hpf_v(p - vec2<i32>(0, 1)) + hpf_v(p) + hpf_v(p + vec2<i32>(0, 1)));
    let h = max(EPSSQ, hpf_h(p - vec2<i32>(1, 0)) + hpf_h(p) + hpf_h(p + vec2<i32>(1, 0)));
    textureStore(out_r, p, vec4<f32>(v / (v + h), 0.0, 0.0, 1.0));
}

fn lpf(p: vec2<i32>) -> f32 {
    return cf(p) + 0.5 * (cf(p + vec2<i32>(0, -1)) + cf(p + vec2<i32>(0, 1)) + cf(p + vec2<i32>(-1, 0)) + cf(p + vec2<i32>(1, 0)))
        + 0.25 * (cf(p + vec2<i32>(-1, -1)) + cf(p + vec2<i32>(1, -1)) + cf(p + vec2<i32>(-1, 1)) + cf(p + vec2<i32>(1, 1)));
}

fn vhv(p: vec2<i32>) -> f32 { return textureLoad(vh_t, mirror(p), 0).r; }

fn vh_disc(p: vec2<i32>) -> f32 {
    let central = vhv(p);
    let neigh = 0.25 * (vhv(p + vec2<i32>(-1, -1)) + vhv(p + vec2<i32>(1, -1)) + vhv(p + vec2<i32>(-1, 1)) + vhv(p + vec2<i32>(1, 1)));
    return select(central, neigh, abs(0.5 - central) < abs(0.5 - neigh));
}

// Step 3: green at red/blue sites.
@compute @workgroup_size(16, 16)
fn green(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    if (p.x >= wh().x || p.y >= wh().y) { return; }
    if (color_at(p) == 1u) {
        textureStore(out_r, p, vec4<f32>(cf(p), 0.0, 0.0, 1.0));
        return;
    }
    let n1 = vec2<i32>(0, -1);
    let e1 = vec2<i32>(1, 0);
    let c0 = cf(p);
    let ng = EPS + abs(cf(p + n1) - cf(p - n1)) + abs(c0 - cf(p + 2 * n1)) + abs(cf(p + n1) - cf(p + 3 * n1)) + abs(cf(p + 2 * n1) - cf(p + 4 * n1));
    let sg = EPS + abs(cf(p + n1) - cf(p - n1)) + abs(c0 - cf(p - 2 * n1)) + abs(cf(p - n1) - cf(p - 3 * n1)) + abs(cf(p - 2 * n1) - cf(p - 4 * n1));
    let wg = EPS + abs(cf(p - e1) - cf(p + e1)) + abs(c0 - cf(p - 2 * e1)) + abs(cf(p - e1) - cf(p - 3 * e1)) + abs(cf(p - 2 * e1) - cf(p - 4 * e1));
    let eg = EPS + abs(cf(p - e1) - cf(p + e1)) + abs(c0 - cf(p + 2 * e1)) + abs(cf(p + e1) - cf(p + 3 * e1)) + abs(cf(p + 2 * e1) - cf(p + 4 * e1));
    let l0 = lpf(p);
    let n_est = cf(p + n1) * 2.0 * l0 / (EPS + l0 + lpf(p + 2 * n1));
    let s_est = cf(p - n1) * 2.0 * l0 / (EPS + l0 + lpf(p - 2 * n1));
    let w_est = cf(p - e1) * 2.0 * l0 / (EPS + l0 + lpf(p - 2 * e1));
    let e_est = cf(p + e1) * 2.0 * l0 / (EPS + l0 + lpf(p + 2 * e1));
    let v_est = (sg * n_est + ng * s_est) / (ng + sg);
    let h_est = (eg * w_est + wg * e_est) / (eg + wg);
    let d = vh_disc(p);
    let g = d * h_est + (1.0 - d) * v_est;
    textureStore(out_r, p, vec4<f32>(max(g, 0.0), 0.0, 0.0, 1.0));
}

fn hpf_p(p: vec2<i32>) -> f32 {
    let c = vec2<i32>(1, 1);
    return sq((cf(p - 3 * c) - cf(p - c) - cf(p + c) + cf(p + 3 * c)) - 3.0 * (cf(p - 2 * c) + cf(p + 2 * c)) + 6.0 * cf(p));
}
fn hpf_q(p: vec2<i32>) -> f32 {
    let c = vec2<i32>(1, -1);
    return sq((cf(p - 3 * c) - cf(p - c) - cf(p + c) + cf(p + 3 * c)) - 3.0 * (cf(p - 2 * c) + cf(p + 2 * c)) + 6.0 * cf(p));
}

// Step 4.1: diagonal discrimination.
@compute @workgroup_size(16, 16)
fn pq(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    if (p.x >= wh().x || p.y >= wh().y) { return; }
    let ps = max(EPSSQ, hpf_p(p - vec2<i32>(1, 1)) + hpf_p(p) + hpf_p(p + vec2<i32>(1, 1)));
    let qs = max(EPSSQ, hpf_q(p - vec2<i32>(-1, 1)) + hpf_q(p) + hpf_q(p + vec2<i32>(-1, 1)));
    textureStore(out_r, p, vec4<f32>(ps / (ps + qs), 0.0, 0.0, 1.0));
}

fn gv(p: vec2<i32>) -> f32 { return textureLoad(green_t, mirror(p), 0).r; }
fn pqv(p: vec2<i32>) -> f32 { return textureLoad(pq_t, mirror(p), 0).r; }

// Step 4.2: red at blue sites and blue at red sites.
@compute @workgroup_size(16, 16)
fn rb_at_rb(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    if (p.x >= wh().x || p.y >= wh().y) { return; }
    let col = color_at(p);
    let g0 = gv(p);
    if (col == 1u) {
        textureStore(out_rgba32, p, vec4<f32>(0.0, g0, 0.0, 1.0));
        return;
    }
    let central = pqv(p);
    let neigh = 0.25 * (pqv(p + vec2<i32>(-1, -1)) + pqv(p + vec2<i32>(1, -1)) + pqv(p + vec2<i32>(-1, 1)) + pqv(p + vec2<i32>(1, 1)));
    let disc = select(central, neigh, abs(0.5 - central) < abs(0.5 - neigh));
    let nw = vec2<i32>(-1, -1);
    let ne = vec2<i32>(1, -1);
    let nw_g = EPS + abs(cf(p + nw) - cf(p - nw)) + abs(cf(p + nw) - cf(p + 3 * nw)) + abs(g0 - gv(p + 2 * nw));
    let ne_g = EPS + abs(cf(p + ne) - cf(p - ne)) + abs(cf(p + ne) - cf(p + 3 * ne)) + abs(g0 - gv(p + 2 * ne));
    let sw_g = EPS + abs(cf(p + ne) - cf(p - ne)) + abs(cf(p - ne) - cf(p - 3 * ne)) + abs(g0 - gv(p - 2 * ne));
    let se_g = EPS + abs(cf(p + nw) - cf(p - nw)) + abs(cf(p - nw) - cf(p - 3 * nw)) + abs(g0 - gv(p - 2 * nw));
    let nw_e = cf(p + nw) - gv(p + nw);
    let ne_e = cf(p + ne) - gv(p + ne);
    let sw_e = cf(p - ne) - gv(p - ne);
    let se_e = cf(p - nw) - gv(p - nw);
    let p_est = (nw_g * se_e + se_g * nw_e) / (nw_g + se_g);
    let q_est = (ne_g * sw_e + sw_g * ne_e) / (ne_g + sw_g);
    let other = max(g0 + disc * q_est + (1.0 - disc) * p_est, 0.0);
    let own = cf(p);
    var o = vec4<f32>(0.0, g0, 0.0, 1.0);
    if (col == 0u) { o.r = own; o.b = other; } else { o.b = own; o.r = other; }
    textureStore(out_rgba32, p, o);
}

fn rgb1(p: vec2<i32>) -> vec4<f32> { return textureLoad(rgb1_t, mirror(p), 0); }

// Step 4.3: red and blue at green sites; writes the final image.
@compute @workgroup_size(16, 16)
fn rb_at_g(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    if (p.x >= wh().x || p.y >= wh().y) { return; }
    let here = rgb1(p);
    if (color_at(p) != 1u) {
        textureStore(out_rgba16, p, vec4<f32>(here.rgb, 1.0));
        return;
    }
    let g0 = here.g;
    let n1 = vec2<i32>(0, -1);
    let e1 = vec2<i32>(1, 0);
    let d = vh_disc(p);
    var o = vec3<f32>(0.0, g0, 0.0);
    for (var ci = 0; ci < 2; ci++) {
        let c = select(2, 0, ci == 0);
        let cn = rgb1(p + n1)[c];
        let cs = rgb1(p - n1)[c];
        let cw = rgb1(p - e1)[c];
        let ce = rgb1(p + e1)[c];
        let ng = EPS + abs(g0 - rgb1(p + 2 * n1).g) + abs(cn - cs) + abs(cn - rgb1(p + 3 * n1)[c]);
        let sg = EPS + abs(g0 - rgb1(p - 2 * n1).g) + abs(cs - cn) + abs(cs - rgb1(p - 3 * n1)[c]);
        let wg = EPS + abs(g0 - rgb1(p - 2 * e1).g) + abs(cw - ce) + abs(cw - rgb1(p - 3 * e1)[c]);
        let eg = EPS + abs(g0 - rgb1(p + 2 * e1).g) + abs(ce - cw) + abs(ce - rgb1(p + 3 * e1)[c]);
        let n_e = cn - rgb1(p + n1).g;
        let s_e = cs - rgb1(p - n1).g;
        let w_e = cw - rgb1(p - e1).g;
        let e_e = ce - rgb1(p + e1).g;
        let v_est = (ng * s_e + sg * n_e) / (ng + sg);
        let h_est = (eg * w_e + wg * e_e) / (eg + wg);
        o[c] = max(g0 + d * h_est + (1.0 - d) * v_est, 0.0);
    }
    textureStore(out_rgba16, p, vec4<f32>(o, 1.0));
}
