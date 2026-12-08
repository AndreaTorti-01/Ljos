// Per-render processing passes. Prepended with common.wgsl.
//
// Order (Camera Raw-like):
//   resample (orientation, lens distortion + TCA + vignetting, straighten, crop, scale)
//   -> white balance + camera matrix (scene-linear ProPhoto)
//   -> noise reduction (edge-avoiding wavelets, luma + chroma)
//   -> dehaze -> exposure -> highlights/shadows (local, guided-filter base) -> clarity, texture
//   -> tone curve (contrast, whites, blacks, base curve; hue-preserving RGB tone) or film profile
//   -> HSL control points -> color grading -> sharpening -> glow -> post-crop vignette -> grain
//   -> output color space + encoding

struct PassParams {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    d: vec4<f32>,
    i: vec4<i32>,
};

@group(0) @binding(1) var<storage, read> masks: array<Mask>;
@group(0) @binding(2) var<storage, read> hsl: array<HslPoint>;
@group(0) @binding(3) var t_src: texture_2d<f32>;
@group(0) @binding(4) var t_aux1: texture_2d<f32>;
@group(0) @binding(5) var t_aux2: texture_2d<f32>;
@group(0) @binding(6) var t_aux3: texture_2d<f32>;
@group(0) @binding(7) var samp: sampler;
@group(0) @binding(8) var o_rgba16: texture_storage_2d<rgba16float, write>;
@group(0) @binding(9) var o2_rgba16: texture_storage_2d<rgba16float, write>;
@group(0) @binding(10) var<storage, read> tone_lut: array<f32>;
@group(0) @binding(11) var<storage, read> trc_lut: array<f32>;
@group(0) @binding(12) var<uniform> PP: PassParams;
@group(0) @binding(13) var o_rgba8: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(14) var o_rgba16u: texture_storage_2d<rgba16uint, write>;
@group(0) @binding(15) var<storage, read_write> hist: array<atomic<u32>>;
@group(0) @binding(16) var t_film: texture_3d<f32>;
@group(0) @binding(17) var<storage, read_write> abuf: array<vec4<f32>>;
@group(0) @binding(18) var o_rgba32: texture_storage_2d<rgba32float, write>;
@group(0) @binding(19) var t_aux4: texture_2d<f32>;
@group(0) @binding(20) var t_aux5: texture_2d<f32>;

fn work_size() -> vec2<i32> { return vec2<i32>(i32(P.out_size.x), i32(P.out_size.y)); }
fn pass_size() -> vec2<i32> { return PP.i.xy; }

// ---------------------------------------------------------------------------
// Local adjustments (masks), evaluated analytically per pixel.

struct Local {
    a0: vec4<f32>, // exposure, contrast, highlights, shadows
    a1: vec4<f32>, // whites, blacks, texture, clarity
    a2: vec4<f32>, // dehaze, saturation
};

fn local_at(p: vec2<f32>) -> Local {
    var l: Local;
    l.a0 = vec4<f32>(0.0);
    l.a1 = vec4<f32>(0.0);
    l.a2 = vec4<f32>(0.0);
    let n = P.counts.x;
    if (n == 0u) { return l; }
    let mc = mask_coord(p);
    for (var i = 0u; i < n; i++) {
        let w = mask_weight(masks[i], mc);
        l.a0 += w * masks[i].adj0;
        l.a1 += w * masks[i].adj1;
        l.a2 += w * masks[i].adj2;
    }
    return l;
}

// ---------------------------------------------------------------------------
// 1. Resample + lens + white balance + camera matrix.

fn ori_to_src(o: vec2<f32>) -> vec2<f32> {
    let q = vec3<f32>(o, 1.0);
    return vec2<f32>(dot(P.ori_to_src0.xyz, q), dot(P.ori_to_src1.xyz, q));
}

fn cubic_w(t: f32) -> vec4<f32> {
    // Catmull-Rom weights for offsets -1, 0, 1, 2
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4<f32>(
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2);
}

fn sample_src(pos: vec2<f32>, lod: f32) -> vec3<f32> {
    let size = vec2<f32>(P.src_size.xy);
    if (pos.x < -0.5 || pos.y < -0.5 || pos.x > size.x + 0.5 || pos.y > size.y + 0.5) {
        return vec3<f32>(0.0);
    }
    if (lod > 0.25) {
        return textureSampleLevel(t_src, samp, pos / size, lod).rgb;
    }
    // Catmull-Rom on level 0
    let pc = pos - 0.5;
    let i0 = floor(pc);
    let f = pc - i0;
    let wx = cubic_w(f.x);
    let wy = cubic_w(f.y);
    let maxp = vec2<i32>(size) - 1;
    var acc = vec3<f32>(0.0);
    for (var j = 0; j < 4; j++) {
        var row = vec3<f32>(0.0);
        for (var i = 0; i < 4; i++) {
            let q = clamp(vec2<i32>(i0) + vec2<i32>(i - 1, j - 1), vec2<i32>(0), maxp);
            row += wx[i] * textureLoad(t_src, q, 0).rgb;
        }
        acc += wy[j] * row;
    }
    return max(acc, vec3<f32>(0.0));
}

// Distortion: lensfun models; returns the radial scale rd/ru (lens units).
fn distortion_scale(ru: f32) -> f32 {
    let m = P.lens_flags.x;
    let t = P.lens_dist;
    var s = 1.0;
    let r2 = ru * ru;
    if (m == 1.0) { s = 1.0 + t.x * r2; }                              // poly3
    else if (m == 2.0) { s = 1.0 + t.x * r2 + t.y * r2 * r2; }         // poly5
    else if (m == 3.0) { s = t.x * r2 * ru + t.y * r2 + t.z * ru + 1.0; } // ptlens
    return 1.0 + (s - 1.0) * P.lens_norm.w;
}

fn tca_scale(rd: f32, red: bool) -> f32 {
    let m = P.lens_flags.y;
    if (m == 0.0) { return 1.0; }
    let v = select(P.lens_tca0.y, P.lens_tca0.x, red);
    let c = select(P.lens_tca0.w, P.lens_tca0.z, red);
    let b = select(P.lens_tca1.y, P.lens_tca1.x, red);
    if (m == 1.0) { return v; }
    return b * rd * rd + c * rd + v;
}

// Perspective: frame px -> oriented px.
fn persp(f: vec2<f32>) -> vec2<f32> {
    let q = vec3<f32>(f, 1.0);
    let w = dot(P.persp2.xyz, q);
    return vec2<f32>(dot(P.persp0.xyz, q), dot(P.persp1.xyz, q)) / w;
}

// Standard normal CDF for t >= 0 (Abramowitz & Stegun 7.1.26, error < 1.5e-7).
fn norm_cdf(t: f32) -> f32 {
    let x = t * 0.70710678;
    let k = 1.0 / (1.0 + 0.3275911 * x);
    let poly = k * (0.254829592 + k * (-0.284496736 + k * (1.421413741 + k * (-1.453152027 + k * 1.061405429))));
    return 0.5 * (2.0 - poly * exp(-x * x));
}

// Bias that clipping at zero adds to the local mean m of a signal s ≥ 0 with Gaussian
// noise σ: m = s·Φ(s/σ) + σ·φ(s/σ). Inverted for s by Newton's method (convex,
// increasing, started above the root); s = 0 when m is at or below σ·φ(0).
fn clip_bias(m: f32, sigma: f32) -> f32 {
    if (sigma <= 0.0) { return 0.0; }
    let mu = m / sigma;
    if (mu >= 6.0) { return 0.0; }
    if (mu <= 0.39894228) { return m; }
    var t = mu;
    for (var i = 0; i < 8; i++) {
        let h = t * norm_cdf(t) + 0.39894228 * exp(-0.5 * t * t);
        t = max(t - (h - mu) / max(norm_cdf(t), 1e-4), 0.0);
    }
    return m - sigma * t;
}

@compute @workgroup_size(16, 16)
fn resample(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (px.x >= work_size().x || px.y >= work_size().y) { return; }
    let p = vec2<f32>(px) + 0.5;
    var o = out_to_ori(p);
    var lod = P.src_size.w;
    if (P.persp0.w > 0.5) {
        // Mip level from the local area scale of the homography.
        let q = persp(o);
        let qx = persp(o + vec2<f32>(1.0, 0.0)) - q;
        let qy = persp(o + vec2<f32>(0.0, 1.0)) - q;
        let l = P.persp1.w + 0.5 * log2(max(abs(qx.x * qy.y - qx.y * qy.x), 1e-8));
        lod = select(0.0, l, l > 0.5);
        o = q;
    }
    let s = ori_to_src(o);
    let center = P.lens_norm.yz;
    let norm = P.lens_norm.x;
    var rgb: vec3<f32>;
    if (P.lens_flags.x > 0.0 || P.lens_flags.y > 0.0 || P.lens_flags.z > 0.0) {
        let u = (s - center) * norm * P.lens_dist.w;
        let ru = length(u);
        let k = distortion_scale(ru);
        let ud = u * k;
        let gpos = center + ud / norm;
        let g = sample_src(gpos, lod);
        if (P.lens_flags.y > 0.0) {
            let rd = ru * k;
            let r = sample_src(center + ud * tca_scale(rd, true) / norm, lod).r;
            let b = sample_src(center + ud * tca_scale(rd, false) / norm, lod).b;
            rgb = vec3<f32>(r, g.g, b);
        } else {
            rgb = g;
        }
        if (P.lens_flags.z > 0.0) {
            let r = length(gpos - center) * P.lens_vig_norm.x;
            let r2 = r * r;
            let v = 1.0 + P.lens_vig.x * r2 + P.lens_vig.y * r2 * r2 + P.lens_vig.z * r2 * r2 * r2;
            rgb *= pow(1.0 / max(v, 0.05), P.lens_vig.w);
        }
    } else {
        rgb = sample_src(s, lod);
    }
    // Shadow cast: remove the bias of noise clipped at black from each channel, given
    // the local mean (a 16 px average from the mip chain).
    if (P.shadow.x > 0.0) {
        let size = vec2<f32>(P.src_size.xy);
        let m = textureSampleLevel(t_src, samp, s / size, max(4.0, lod + 1.0)).rgb;
        for (var c = 0; c < 3; c++) {
            rgb[c] -= P.shadow.x * clip_bias(m[c], P.shadow[c + 1]);
        }
    }
    // White balance (raw-domain gains) and highlight clipping to neutral.
    var b = min(rgb * P.wb_k.xyz, vec3<f32>(P.wb_k.w));
    var pp = cam_matrix(b);
    // Local white balance (temperature / tint in masks).
    let n = P.counts.x;
    if (n > 0u) {
        let mc = mask_coord(p);
        var acc = pp;
        for (var i = 0u; i < n; i++) {
            let w = mask_weight(masks[i], mc);
            if (w > 0.0 && masks[i].wb0.w > 0.5) {
                let m = masks[i];
                let t = vec3<f32>(dot(m.wb0.xyz, acc), dot(m.wb1.xyz, acc), dot(m.wb2.xyz, acc));
                acc = mix(acc, t, w);
            }
        }
        pp = acc;
    }
    textureStore(o_rgba16, px, vec4<f32>(pp, 1.0));
}

// ---------------------------------------------------------------------------
// 2. Noise reduction: edge-avoiding à-trous wavelets in a variance-stabilized
//    YCoCg space. Per level: smooth with the B3 spline kernel (with holes),
//    shrink the detail coefficients (Wiener-like) and accumulate.

@compute @workgroup_size(16, 16)
fn nr_fwd(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let c = textureLoad(t_src, px, 0);
    textureStore(o_rgba16, px, vec4<f32>(to_nr(c.rgb), c.a));
}

struct NrOut {
    lowpass: vec3<f32>,
    detail: vec3<f32>,
};

// PP.a = (step, sigma_y, sigma_c, first)   PP.b = (mult_y, mult_c, edge_y, edge_c)
fn nr_level_eval(px: vec2<i32>) -> NrOut {
    let sz = pass_size();
    let step = i32(PP.a.x);
    let c0 = textureLoad(t_src, px, 0).rgb;
    let hy = max(PP.b.z * PP.a.y, 1e-6);
    let hc = max(PP.b.w * PP.a.z, 1e-6);
    let k = array<f32, 5>(1.0, 4.0, 6.0, 4.0, 1.0);
    var sy = 0.0;
    var wy = 0.0;
    var sc = vec2<f32>(0.0);
    var wc = 0.0;
    for (var j = -2; j <= 2; j++) {
        for (var i = -2; i <= 2; i++) {
            let q = clamp(px + vec2<i32>(i, j) * step, vec2<i32>(0), sz - 1);
            let v = textureLoad(t_src, q, 0).rgb;
            let kw = k[i + 2] * k[j + 2];
            let dy = v.x - c0.x;
            let dc = v.yz - c0.yz;
            let ey = exp(-dy * dy / (2.0 * hy * hy));
            let w1 = kw * ey;
            sy += w1 * v.x;
            wy += w1;
            let w2 = kw * exp(-dy * dy / (8.0 * hy * hy) - dot(dc, dc) / (2.0 * hc * hc));
            sc += w2 * v.yz;
            wc += w2;
        }
    }
    var o: NrOut;
    o.lowpass = vec3<f32>(sy / wy, sc / wc);
    o.detail = c0 - o.lowpass;
    return o;
}

fn shrink(d: f32, t: f32) -> f32 {
    if (t <= 0.0) { return d; }
    return d * d * d / (d * d + t * t);
}

@compute @workgroup_size(16, 16)
fn nr_level(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let r = nr_level_eval(px);
    let ty = PP.b.x * PP.a.y;
    let tc = PP.b.y * PP.a.z;
    var d = r.detail;
    d.x = shrink(d.x, ty);
    if (tc > 0.0) {
        let m2 = dot(d.yz, d.yz);
        d = vec3<f32>(d.x, d.yz * m2 / (m2 + tc * tc));
    }
    var acc = vec4<f32>(0.0);
    if (PP.a.w < 0.5) { acc = textureLoad(t_aux1, px, 0); }
    textureStore(o_rgba16, px, vec4<f32>(r.lowpass, textureLoad(t_src, px, 0).a));
    textureStore(o2_rgba16, px, vec4<f32>(acc.rgb + d, 1.0));
}

// Noise statistics: histogram of |detail| per level (log2 bins, 1/16 octave).
// PP.i.z = level index. Layout: hist[(level*2 + channel)*512 + bin].
@compute @workgroup_size(16, 16)
fn nr_stats(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let r = nr_level_eval(px);
    textureStore(o_rgba16, px, vec4<f32>(r.lowpass, 1.0));
    let base = u32(PP.i.z) * 1024u;
    let dy = abs(r.detail.x);
    let dc = length(r.detail.yz);
    let by = u32(clamp((log2(max(dy, 1e-12)) + 20.0) * 16.0, 0.0, 511.0));
    let bc = u32(clamp((log2(max(dc, 1e-12)) + 20.0) * 16.0, 0.0, 511.0));
    atomicAdd(&hist[base + by], 1u);
    atomicAdd(&hist[base + 512u + bc], 1u);
}

@compute @workgroup_size(16, 16)
fn nr_inv(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let s = textureLoad(t_src, px, 0);
    let acc = textureLoad(t_aux1, px, 0).rgb;
    textureStore(o_rgba16, px, vec4<f32>(from_nr(s.rgb + acc), s.a));
}

// ---------------------------------------------------------------------------
// 3. Guided filter (He & Sun's fast variant): statistics at a reduced level.
//    gf_prep: block-average (I, p, I², I·p) of 2^k blocks, I = log2 luminance.
//    PP.i = (out w, out h, k, mode)  mode 0: p = I ; mode 1: p = dark channel / A

fn log_lum(c: vec3<f32>) -> f32 { return log2(max(luma(c), 1e-7)); }

@compute @workgroup_size(16, 16)
fn gf_prep(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let blk = 1 << u32(PP.i.z);
    let ws = work_size();
    var acc = vec4<f32>(0.0);
    var n = 0.0;
    for (var j = 0; j < blk; j++) {
        for (var i = 0; i < blk; i++) {
            let q = px * blk + vec2<i32>(i, j);
            if (q.x < ws.x && q.y < ws.y) {
                let c = textureLoad(t_src, q, 0).rgb;
                let I = log_lum(c);
                var pv = I;
                if (PP.i.w == 1) {
                    let a = max(abuf[0].rgb, vec3<f32>(1e-6));
                    let r = c / a;
                    pv = clamp(min(r.r, min(r.g, r.b)), 0.0, 1.0);
                }
                acc += vec4<f32>(I, pv, I * I, I * pv);
                n += 1.0;
            }
        }
    }
    textureStore(o_rgba32, px, acc / max(n, 1.0));
}

// Box filter, horizontal. PP.i = (w, h, radius, _)
@compute @workgroup_size(16, 16)
fn box_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let r = PP.i.z;
    var acc = vec4<f32>(0.0);
    for (var i = -r; i <= r; i++) {
        acc += textureLoad(t_src, vec2<i32>(clamp(px.x + i, 0, sz.x - 1), px.y), 0);
    }
    textureStore(o_rgba32, px, acc / f32(2 * r + 1));
}

fn box_v_sum(px: vec2<i32>) -> vec4<f32> {
    let sz = pass_size();
    let r = PP.i.z;
    var acc = vec4<f32>(0.0);
    for (var j = -r; j <= r; j++) {
        acc += textureLoad(t_src, vec2<i32>(px.x, clamp(px.y + j, 0, sz.y - 1)), 0);
    }
    return acc / f32(2 * r + 1);
}

@compute @workgroup_size(16, 16)
fn box_v(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    textureStore(o_rgba32, px, box_v_sum(px));
}

// Vertical box + linear coefficients. PP.a.x = eps
@compute @workgroup_size(16, 16)
fn box_v_ab(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let m = box_v_sum(px);
    let var_i = max(m.z - m.x * m.x, 0.0);
    let cov = m.w - m.x * m.y;
    let a = cov / (var_i + PP.a.x);
    let b = m.y - a * m.x;
    textureStore(o_rgba32, px, vec4<f32>(a, b, 0.0, 0.0));
}

// Bilinear fetch of guided-filter coefficients stored at level k.
fn gf_coef(t: texture_2d<f32>, p: vec2<f32>, k: i32) -> vec2<f32> {
    let dims = vec2<i32>(textureDimensions(t));
    let q = p / f32(1 << u32(k)) - 0.5;
    let i0 = vec2<i32>(floor(q));
    let f = q - floor(q);
    let a = textureLoad(t, clamp(i0, vec2<i32>(0), dims - 1), 0).xy;
    let b = textureLoad(t, clamp(i0 + vec2<i32>(1, 0), vec2<i32>(0), dims - 1), 0).xy;
    let c = textureLoad(t, clamp(i0 + vec2<i32>(0, 1), vec2<i32>(0), dims - 1), 0).xy;
    let d = textureLoad(t, clamp(i0 + vec2<i32>(1, 1), vec2<i32>(0), dims - 1), 0).xy;
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

// Dehaze airlight: single workgroup over the reduced image (rgb in t_src at level).
var<workgroup> wg_max: array<f32, 256>;
var<workgroup> wg_sum: array<vec4<f32>, 256>;

@compute @workgroup_size(256)
fn dehaze_air(@builtin(local_invocation_index) li: u32) {
    let dims = vec2<i32>(textureDimensions(t_src));
    let total = dims.x * dims.y;
    var m = 0.0;
    for (var i = i32(li); i < total; i += 256) {
        let c = textureLoad(t_src, vec2<i32>(i % dims.x, i / dims.x), 0).rgb;
        m = max(m, min(c.r, min(c.g, c.b)));
    }
    wg_max[li] = m;
    workgroupBarrier();
    for (var s = 128u; s > 0u; s >>= 1u) {
        if (li < s) { wg_max[li] = max(wg_max[li], wg_max[li + s]); }
        workgroupBarrier();
    }
    let thr = wg_max[0] * 0.95;
    workgroupBarrier();
    var acc = vec4<f32>(0.0);
    for (var i = i32(li); i < total; i += 256) {
        let c = textureLoad(t_src, vec2<i32>(i % dims.x, i / dims.x), 0).rgb;
        if (min(c.r, min(c.g, c.b)) >= thr) { acc += vec4<f32>(c, 1.0); }
    }
    wg_sum[li] = acc;
    workgroupBarrier();
    for (var s = 128u; s > 0u; s >>= 1u) {
        if (li < s) { wg_sum[li] += wg_sum[li + s]; }
        workgroupBarrier();
    }
    if (li == 0u) {
        let a = wg_sum[0].rgb / max(wg_sum[0].w, 1.0);
        abuf[0] = vec4<f32>(max(a, vec3<f32>(1e-4)), 1.0);
    }
}

// Block-average downscale of the working image (rgb). PP.i = (w, h, k, _)
@compute @workgroup_size(16, 16)
fn downscale(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let blk = 1 << u32(PP.i.z);
    let ws = vec2<i32>(textureDimensions(t_src));
    var acc = vec3<f32>(0.0);
    var n = 0.0;
    for (var j = 0; j < blk; j++) {
        for (var i = 0; i < blk; i++) {
            let q = px * blk + vec2<i32>(i, j);
            if (q.x < ws.x && q.y < ws.y) { acc += textureLoad(t_src, q, 0).rgb; n += 1.0; }
        }
    }
    textureStore(o_rgba16, px, vec4<f32>(acc / max(n, 1.0), 1.0));
}

// ---------------------------------------------------------------------------
// 4. Tone: dehaze, exposure, highlights/shadows, clarity, texture, tone curve.
//    t_aux1 = tone base coefs, t_aux2 = clarity coefs, t_aux3 = texture coefs,
//    t_aux4 = dehaze coefs. PP.i = (k_tone, k_clarity, k_texture, k_dehaze)
//    PP.a = (tone curve x0, x1, lut size, film on)

const LOG2_GREY = -2.4739311;

fn tone_curve(v: f32) -> f32 {
    if (v <= 0.0) { return 0.0; }
    let n = PP.a.z;
    let x = (log2(v) - PP.a.x) / (PP.a.y - PP.a.x) * (n - 1.0);
    let xi = clamp(x, 0.0, n - 1.001);
    let i0 = u32(floor(xi));
    let f = xi - floor(xi);
    return mix(tone_lut[i0], tone_lut[i0 + 1u], f);
}

// Adobe DNG "RGBTone": apply the curve to the max and min channels and
// interpolate the middle one, preserving hue.
fn rgb_tone(c: vec3<f32>) -> vec3<f32> {
    var r = c.r;
    var g = c.g;
    var b = c.b;
    let mx = max(r, max(g, b));
    let mn = min(r, min(g, b));
    let tmx = tone_curve(mx);
    let tmn = tone_curve(mn);
    if (mx - mn < 1e-9) { return vec3<f32>(tmx); }
    let k = (tmx - tmn) / (mx - mn);
    return vec3<f32>(tmn + (r - mn) * k, tmn + (g - mn) * k, tmn + (b - mn) * k);
}

fn film_lookup(c: vec3<f32>) -> vec3<f32> {
    // Scene-linear ProPhoto -> log2 encoding over [PP.b.x, PP.b.y] EV relative to grey.
    let e = clamp((log2(max(c, vec3<f32>(1e-7))) - LOG2_GREY - PP.b.x) / (PP.b.y - PP.b.x), vec3<f32>(0.0), vec3<f32>(1.0));
    let n = f32(textureDimensions(t_film).x);
    let uvw = (e * (n - 1.0) + 0.5) / n;
    return textureSampleLevel(t_film, samp, uvw, 0.0).rgb;
}

@compute @workgroup_size(16, 16)
fn tone(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (px.x >= work_size().x || px.y >= work_size().y) { return; }
    let p = vec2<f32>(px) + 0.5;
    let src = textureLoad(t_src, px, 0);
    var rgb = src.rgb;
    let loc = local_at(p);
    let I0 = log_lum(rgb);

    // Glow / halation in scene-linear light, before the tone curve (spektrafilm's model:
    // E' = (E + a·Σ w_k G(σ√k) B) / (1 + a), here as E + a/(1+a)·(H − B) so that a
    // threshold (B ≠ E) stays energy conserving and local).
    if (P.glow.x > 0.0) {
        // The halation field covers the whole frame (computed once per render, at low resolution).
        let H = textureSampleLevel(t_aux5, samp, (p + P.region.xy) / P.region.zw, 0.0).rgb;
        let B = rgb * glow_weight(rgb);
        let at = P.glow.x * glow_tint();
        rgb = max(rgb + at / (1.0 + at) * (H - B), vec3<f32>(0.0));
    }

    // Dehaze (scene-linear, scale-equivariant).
    let dh = clamp(P.basic2.x + loc.a2.x, -1.0, 1.0);
    if (dh != 0.0 && PP.i.w >= 0) {
        let air = abuf[0].rgb;
        let ab = gf_coef(t_aux4, p, PP.i.w);
        let dark = clamp(ab.x * I0 + ab.y, 0.0, 1.0);
        if (dh > 0.0) {
            let t = max(1.0 - dh * 0.75 * dark, 0.3);
            rgb = max((rgb - air) / t + air, vec3<f32>(0.0));
        } else {
            let h = -dh * 0.6 * (0.3 + 0.7 * dark);
            rgb = mix(rgb, air * 0.9, h);
        }
    }
    let I = log_lum(rgb);
    let ev = P.basic0.x + loc.a0.x;

    // Local tone: base layer from the guided filter.
    let abt = gf_coef(t_aux1, p, PP.i.x);
    let base = abt.x * I0 + abt.y + (I - I0);
    let x = base + ev - LOG2_GREY;
    let hl = clamp(P.basic0.z + loc.a0.z, -1.0, 1.0);
    let sh = clamp(P.basic0.w + loc.a0.w, -1.0, 1.0);
    let wl = clamp(loc.a1.x, -1.0, 1.0);
    let bl = clamp(loc.a1.y, -1.0, 1.0);
    var shift = 0.0;
    shift += sh * 2.0 * (1.0 - smoothstep(-4.0, 1.0, x)) * smoothstep(-11.0, -6.0, x);
    shift += hl * 1.6 * smoothstep(-1.0, 2.0, x);
    shift += wl * 0.8 * smoothstep(0.5, 2.5, x);
    shift += bl * 0.8 * (1.0 - smoothstep(-6.0, -2.0, x));
    var L = I + ev + shift;

    // Clarity (mid-scale local contrast, midtone weighted) and texture (fine scale).
    let cl = clamp(P.basic1.w + loc.a1.w, -1.0, 1.0);
    if (cl != 0.0) {
        let abc = gf_coef(t_aux2, p, PP.i.y);
        let d = I0 - (abc.x * I0 + abc.y);
        let xm = L - LOG2_GREY;
        let wm = exp(-xm * xm / (2.0 * 2.2 * 2.2));
        L += cl * 0.9 * wm * d / (1.0 + abs(d));
    }
    let tx = clamp(P.basic1.z + loc.a1.z, -1.0, 1.0);
    if (tx != 0.0) {
        let abx = gf_coef(t_aux3, p, PP.i.z);
        let d = I0 - (abx.x * I0 + abx.y);
        L += tx * 1.0 * d / (1.0 + abs(d) * 2.0);
    }
    // Local contrast from masks (around middle grey).
    let lc = loc.a0.y;
    if (lc != 0.0) { L = (L - LOG2_GREY) * (1.0 + 0.5 * lc) + LOG2_GREY; }

    rgb *= exp2(L - I);

    var outc: vec3<f32>;
    if (PP.a.w > 0.5) {
        outc = film_lookup(rgb);
    } else {
        outc = rgb_tone(rgb);
    }
    textureStore(o_rgba16, px, vec4<f32>(outc, src.a));
}

// ---------------------------------------------------------------------------
// 5. Color: HSL control points, color grading, local saturation (display-referred).

fn hsl_of(lab: vec3<f32>) -> vec3<f32> {
    let c = length(lab.yz);
    var h = degrees(atan2(lab.z, lab.y));
    if (h < 0.0) { h += 360.0; }
    return vec3<f32>(h, c / 0.25, lab.x);
}

fn hue_diff(a: f32, b: f32) -> f32 {
    var d = a - b;
    d = d - 360.0 * round(d / 360.0);
    return d;
}

@compute @workgroup_size(16, 16)
fn color(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (px.x >= work_size().x || px.y >= work_size().y) { return; }
    let p = vec2<f32>(px) + 0.5;
    let src = textureLoad(t_src, px, 0);
    var lab = pp_to_oklab(max(src.rgb, vec3<f32>(0.0)));
    var alpha = src.a;

    // Vibrance (more on muted colors, less on skin hues) and saturation, in OkLCh chroma.
    let vib = P.basic3.x;
    let sat = P.basic3.y;
    if (vib != 0.0 || sat != 0.0) {
        let c0 = length(lab.yz);
        var k = 1.0 + sat;
        if (vib != 0.0) {
            let muted = 1.0 - smoothstep(0.0, 0.22, c0);
            var h = degrees(atan2(lab.z, lab.y));
            if (h < 0.0) { h += 360.0; }
            // Skin tones sit around OkLab hue 40-75 deg: protected from positive vibrance.
            let skin = select(0.0, exp(-0.5 * pow(hue_diff(h, 58.0) / 18.0, 2.0)), vib > 0.0);
            k *= max(1.0 + vib * (0.25 + 0.75 * muted) * (1.0 - 0.7 * skin), 0.0);
        }
        lab = vec3<f32>(lab.x, lab.yz * max(k, 0.0));
    }

    // HSL control points.
    let n = P.counts.y;
    if (n > 0u) {
        let hs = hsl_of(lab);
        var dh = 0.0;
        var ds = 0.0;
        var dl = 0.0;
        for (var i = 0u; i < n; i++) {
            let pt = hsl[i];
            if (pt.center.w < 0.5) { continue; }
            let a = hue_diff(hs.x, pt.center.x) / max(pt.q.x, 0.5);
            let b = (hs.y - pt.center.y) / max(pt.q.y, 0.005);
            let c = (hs.z - pt.center.z) / max(pt.q.z, 0.005);
            // Hue is meaningless for neutrals: fade its influence with chroma.
            let hue_conf = smoothstep(0.0, 0.06, hs.y);
            let w = exp(-0.5 * (a * a * hue_conf + b * b + c * c)) * mix(0.0, 1.0, hue_conf + (1.0 - hue_conf) * step(pt.center.y, 0.05));
            dh += w * pt.d.x;
            ds += w * pt.d.y;
            dl += w * pt.d.z;
            if (P.counts.z == 2u && P.counts.w == i) { alpha = w; }
        }
        let c = length(lab.yz) * max(1.0 + ds, 0.0);
        let h = atan2(lab.z, lab.y) + radians(dh);
        lab = vec3<f32>(lab.x * max(1.0 + 0.5 * dl, 0.05), c * cos(h), c * sin(h));
    }

    // Color grading wheels.
    let bal = P.grade_x.y;
    let f = 0.04 + 0.3 * P.grade_x.x;
    // Positive balance favors the highlights wheel (thresholds move down).
    let a1 = 0.33 - 0.2 * bal;
    let a2 = 0.70 - 0.2 * bal;
    let Lp = lab.x;
    let ws = 1.0 - smoothstep(a1 - f, a1 + f, Lp);
    let wh = smoothstep(a2 - f, a2 + f, Lp);
    let wm = max(1.0 - ws - wh, 0.0);
    let gs = P.grade_s;
    let gm = P.grade_m;
    let gh = P.grade_h;
    let tint = ws * gs.y * vec2<f32>(cos(gs.x), sin(gs.x)) + wm * gm.y * vec2<f32>(cos(gm.x), sin(gm.x)) + wh * gh.y * vec2<f32>(cos(gh.x), sin(gh.x));
    lab = vec3<f32>(lab.x + 0.12 * (ws * gs.z + wm * gm.z + wh * gh.z), lab.yz + 0.10 * tint);

    // Local saturation.
    let loc = local_at(p);
    lab = vec3<f32>(lab.x, lab.yz * max(1.0 + loc.a2.y, 0.0));

    var outc = oklab_to_pp(lab);
    textureStore(o_rgba16, px, vec4<f32>(outc, alpha));
}

// ---------------------------------------------------------------------------
// 6. Sharpening (unsharp mask on perceptual luminance with halo limit and edge masking).
//    PP.a = (amount, sigma (work px), detail limit, masking threshold)

fn pl(c: vec3<f32>) -> f32 { return pow(max(luma(c), 0.0), 1.0 / 2.2); }

@compute @workgroup_size(16, 16)
fn sharpen(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = work_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let src = textureLoad(t_src, px, 0);
    let sigma = PP.a.y;
    let r = i32(clamp(ceil(sigma * 2.5), 1.0, 8.0));
    var acc = 0.0;
    var wsum = 0.0;
    var gx = 0.0;
    var gy = 0.0;
    for (var j = -r; j <= r; j++) {
        for (var i = -r; i <= r; i++) {
            let q = clamp(px + vec2<i32>(i, j), vec2<i32>(0), sz - 1);
            let v = pl(textureLoad(t_src, q, 0).rgb);
            let w = exp(-f32(i * i + j * j) / (2.0 * sigma * sigma));
            acc += w * v;
            wsum += w;
            gx += w * v * f32(i);
            gy += w * v * f32(j);
        }
    }
    let blur = acc / wsum;
    let p0 = pl(src.rgb);
    var d = p0 - blur;
    d = d / (1.0 + abs(d) / PP.a.z);
    var m = 1.0;
    if (PP.a.w > 0.0) {
        let g = length(vec2<f32>(gx, gy)) / (wsum * max(sigma, 0.5));
        m = smoothstep(PP.a.w, PP.a.w * 2.5, g);
    }
    let p1 = max(p0 + PP.a.x * d * m, 0.0);
    var outc = src.rgb;
    if (p0 > 1e-5) { outc *= pow(p1 / p0, 2.2); }
    var a = src.a;
    if (P.counts.z == 6u) { a = m; }
    textureStore(o_rgba16, px, vec4<f32>(outc, a));
}

// ---------------------------------------------------------------------------
// 7. Glow / halation source: the whole frame resampled at a reduced scale where the
//    first-bounce sigma is under 3 px, weighted by glow_weight() (glow_weigh), then three
//    gaussian bounces accumulated (applied in scene-linear light by the tone pass).

// Glow source: scene-linear light weighted by a soft threshold in EV (none at 0).
fn glow_weight(c: vec3<f32>) -> f32 {
    let thr = P.glow.y;
    if (thr <= 0.001) { return 1.0; }
    let ev = -1.0 + 6.0 * thr;
    let e = log2(max(luma(c) * exp2(P.basic0.x), 1e-8) / 0.18);
    return smoothstep(ev - 0.5, ev + 0.5, e);
}

// Halation color: white at warmth 0, Kodak still-film halation ratios (R 1, G 0.25, B 0) at 1.
fn glow_tint() -> vec3<f32> {
    return mix(vec3<f32>(1.0), vec3<f32>(1.0, 0.25, 0.0), P.glow.z);
}

// Separable gaussian, PP.a.x = sigma (px). Horizontal.
@compute @workgroup_size(16, 16)
fn gblur_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let sigma = max(PP.a.x, 0.3);
    let r = min(i32(ceil(3.0 * sigma)), 32);
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var k = -r; k <= r; k++) {
        let w = exp(-f32(k * k) / (2.0 * sigma * sigma));
        acc += w * textureLoad(t_src, vec2<i32>(clamp(px.x + k, 0, sz.x - 1), px.y), 0).rgb;
        wsum += w;
    }
    textureStore(o_rgba16, px, vec4<f32>(acc / wsum, 1.0));
}

// Vertical pass accumulating: out = t_aux1 + PP.a.y * blur(t_src).
@compute @workgroup_size(16, 16)
fn gblur_v_acc(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let sigma = max(PP.a.x, 0.3);
    let r = min(i32(ceil(3.0 * sigma)), 32);
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var k = -r; k <= r; k++) {
        let w = exp(-f32(k * k) / (2.0 * sigma * sigma));
        acc += w * textureLoad(t_src, vec2<i32>(px.x, clamp(px.y + k, 0, sz.y - 1)), 0).rgb;
        wsum += w;
    }
    var prev = vec3<f32>(0.0);
    if (PP.i.z > 0) { prev = textureLoad(t_aux1, px, 0).rgb; }
    textureStore(o_rgba16, px, vec4<f32>(prev + PP.a.y * acc / wsum, 1.0));
}

// ---------------------------------------------------------------------------
// 8. Finish: post-crop vignette, grain, output color space, overlays.
//    t_src = work

// Unit-variance grain noise: value noise octaves mixed by roughness.
fn grain_field(q: vec2<f32>, seed: u32, rough: f32) -> f32 {
    let n = gnoise(q, seed) * (1.0 - 0.5 * rough) + gnoise(q * 2.3 + 17.0, seed + 3u) * (0.5 + 0.5 * rough)
        + gnoise(q * 0.45 + 5.0, seed + 9u) * 0.35;
    return n / 0.37;
}

// Relative grain strength vs. display tone (gamma 2.2), normalized at middle grey.
// Piecewise linear through spektrafilm Kodak Gold 200 measurements.
fn grain_tone(pv: f32) -> f32 {
    var xs = array<f32, 12>(0.0, 0.0946, 0.1045, 0.1243, 0.178, 0.303, 0.504, 0.735, 0.898, 0.958, 0.974, 1.0);
    var ys = array<f32, 12>(0.33, 0.334, 0.445, 0.694, 1.14, 1.284, 1.0, 0.631, 0.231, 0.063, 0.017, 0.0);
    let x = clamp(pv, 0.0, 1.0);
    for (var i = 1; i < 12; i++) {
        if (x <= xs[i]) {
            let t = (x - xs[i - 1]) / max(xs[i] - xs[i - 1], 1e-6);
            return mix(ys[i - 1], ys[i], t);
        }
    }
    return 0.0;
}

fn finish_color(px: vec2<i32>) -> vec4<f32> {
    let p = vec2<f32>(px) + 0.5;
    let src = textureLoad(t_src, px, 0);
    var rgb = max(src.rgb, vec3<f32>(0.0));

    // Post-crop vignette.
    let va = P.vignette.x;
    if (va != 0.0) {
        let aspect = P.vignette2.y;
        var uv = ((p + P.region.xy) / P.region.zw) * 2.0 - 1.0;
        let round_ = P.vignette.z;
        // roundness: 1 = circle, -1 = follows the frame
        var q = uv * mix(vec2<f32>(1.0), vec2<f32>(aspect, 1.0) / max(aspect, 1.0), clamp(round_, 0.0, 1.0));
        let e = mix(2.0, 8.0, clamp(-round_, 0.0, 1.0));
        let d = pow(pow(abs(q.x), e) + pow(abs(q.y), e), 1.0 / e);
        let mid = mix(0.3, 1.4, P.vignette.y);
        let feather = mix(0.02, 1.0, P.vignette.w);
        let v = smoothstep(mid - feather * 0.5, mid + feather * 0.5, d);
        if (va < 0.0) {
            let y = luma(rgb);
            let protect = P.vignette2.x * smoothstep(0.3, 1.0, pow(y, 1.0 / 2.2));
            rgb *= 1.0 + va * v * (1.0 - protect);
        } else {
            // Lighten in a perceptual domain so +100 is strong but not opaque white.
            let q = pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
            rgb = pow(mix(q, vec3<f32>(1.0), 0.45 * va * v), vec3<f32>(2.2));
        }
    }

    // Film grain: resolution-independent noise anchored in image coordinates, applied
    // multiplicatively in linear light. Strength vs. tone and the color structure are
    // measured from spektrafilm's Kodak Gold 200 grain model (see film.rs).
    let ga = P.grain.x;
    if (ga > 0.0) {
        let o = out_to_ori(p);
        let size_full = P.grain.y;           // grain cell size in full-res px
        let size_work = size_full * P.out_size.z;
        let q = o / size_full;
        let rough = P.grain.z;
        let n0 = grain_field(q, 1u, rough);
        let n1 = grain_field(q + 31.7, 21u, rough);
        let n2 = grain_field(q + 63.1, 41u, rough);
        // Cholesky factor of the measured log-RGB covariance (luma std normalized to 1).
        let colored = vec3<f32>(1.0872 * n0, 0.7513 * n0 + 0.7444 * n1, 0.6328 * n0 + 0.4818 * n1 + 1.4826 * n2);
        let nz = mix(vec3<f32>(n0), colored, P.grain.w);
        // Averaging over a work pixel larger than the grain lowers its visible strength.
        let att = min(1.0, size_work);
        let pv = pow(max(luma(rgb), 0.0), 1.0 / 2.2);
        rgb *= exp(ga * grain_tone(pv) * att * nz);
    }

    // Overlays.
    let ov = P.counts.z;
    if (ov == 1u) {
        let w = mask_weight(masks[P.counts.w], mask_coord(p));
        rgb = mix(rgb, vec3<f32>(0.9, 0.05, 0.05), 0.55 * w);
    } else if (ov == 2u) {
        rgb = mix(vec3<f32>(luma(rgb)) * 0.6, rgb, src.a);
    } else if (ov == 5u) {
        rgb = vec3<f32>(luma(rgb));
    } else if (ov == 6u) {
        rgb = vec3<f32>(src.a * src.a);
    }

    // Output: ProPhoto -> destination linear RGB, gamut fit by desaturation.
    var o = vec3<f32>(dot(P.out_mat0.xyz, rgb), dot(P.out_mat1.xyz, rgb), dot(P.out_mat2.xyz, rgb));
    // Clipping views (Alt on the tone sliders, as in Camera Raw): black with the clipped
    // channels lit, or white with the channels crushed to black removed.
    if (ov == 3u) {
        return vec4<f32>(select(vec3<f32>(0.0), vec3<f32>(1.0), o >= vec3<f32>(0.998)), 1.0);
    }
    if (ov == 4u) {
        return vec4<f32>(select(vec3<f32>(1.0), vec3<f32>(0.0), o <= vec3<f32>(0.0004)), 1.0);
    }
    let y = clamp(luma(rgb), 0.0, 1.0);
    let mn = min(o.r, min(o.g, o.b));
    if (mn < 0.0) { o = y + (o - y) * (y / max(y - mn, 1e-6)); }
    let mx = max(o.r, max(o.g, o.b));
    if (mx > 1.0) {
        let t = (1.0 - y) / max(mx - y, 1e-6);
        o = y + (o - y) * clamp(t, 0.0, 1.0);
    }
    o = clamp(o, vec3<f32>(0.0), vec3<f32>(1.0));
    // Clipping indicators (the histogram's corners, as in Camera Raw): a channel at
    // white shows red, a channel at black shows blue. P.counts.w: 1 shadows, 2 highlights.
    if (ov == 7u) {
        if ((P.counts.w & 2u) != 0u && max(o.r, max(o.g, o.b)) >= 0.998) { o = vec3<f32>(1.0, 0.0, 0.0); }
        else if ((P.counts.w & 1u) != 0u && min(o.r, min(o.g, o.b)) <= 0.0004) { o = vec3<f32>(0.0, 0.25, 1.0); }
    }
    return vec4<f32>(o, 1.0);
}

// The LUT is sampled uniformly in linear^(1/4) (color.rs, OutputTransform).
fn encode(v: f32) -> f32 {
    let n = f32(arrayLength(&trc_lut));
    let x = sqrt(sqrt(clamp(v, 0.0, 1.0))) * (n - 1.0);
    let i0 = u32(floor(x));
    let i1 = min(i0 + 1u, u32(n) - 1u);
    return mix(trc_lut[i0], trc_lut[i1], x - floor(x));
}

// Finish passes. PP.i = (dispatch w, h, offset x, y of its first pixel in the region),
// PP.c.xy = where that pixel goes in the output texture.
fn out_px(px: vec2<i32>) -> vec2<i32> { return px + vec2<i32>(PP.c.xy); }

fn dither(px: vec2<i32>) -> f32 { return (hash2(px, 77u) + hash2(px, 91u) - 1.0) / 255.0; }

@compute @workgroup_size(16, 16)
fn finish_display(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (px.x >= PP.i.x || px.y >= PP.i.y) { return; }
    let c = finish_color(px + PP.i.zw);
    let q = out_px(px);
    let e = vec3<f32>(encode(c.r), encode(c.g), encode(c.b)) + dither(q);
    textureStore(o_rgba8, q, vec4<f32>(e, 1.0));
}

@compute @workgroup_size(16, 16)
fn finish_export(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (px.x >= PP.i.x || px.y >= PP.i.y) { return; }
    let c = finish_color(px + PP.i.zw);
    let e = vec3<f32>(encode(c.r), encode(c.g), encode(c.b));
    textureStore(o_rgba16u, out_px(px), vec4<u32>(vec3<u32>(round(clamp(e, vec3<f32>(0.0), vec3<f32>(1.0)) * 65535.0)), 65535u));
}

// Linear output RGB of the whole region, for the downscale passes.
@compute @workgroup_size(16, 16)
fn finish_linear(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (px.x >= work_size().x || px.y >= work_size().y) { return; }
    textureStore(o_rgba16, px, finish_color(px));
}

// ---------------------------------------------------------------------------
// 9. Downscaling for the view and for resized exports: separable Lanczos-3 in linear
//    light from a full-resolution render, so detail, sharpening and noise look as they
//    do in a downscaled export.
//    PP.a = (source px per output px x, y), PP.b = (first output column/row of this
//    tile, region origin x/y in the whole frame), PP.i = (dispatch w, h), PP.c.xy =
//    output offset (ds_v), PP.d.xy = region size along the filtered axis limits.

fn lanczos3(x: f32) -> f32 {
    let ax = abs(x);
    if (ax < 1e-5) { return 1.0; }
    if (ax >= 3.0) { return 0.0; }
    let pi = 3.14159265;
    return 3.0 * sin(pi * x) * sin(pi * x / 3.0) / (pi * pi * x * x);
}

// Horizontal: t_src = linear region, out = (tile output columns) x (region rows).
@compute @workgroup_size(16, 16)
fn ds_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (px.x >= PP.i.x || px.y >= PP.i.y) { return; }
    let s = PP.a.x;
    let xl = (PP.b.x + f32(px.x) + 0.5) * s - PP.b.z;   // source center, region-local
    let n = i32(textureDimensions(t_src).x);
    let x0 = max(i32(floor(xl - 3.0 * s)), 0);
    let x1 = min(i32(ceil(xl + 3.0 * s)), n - 1);
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var x = x0; x <= x1; x++) {
        let w = lanczos3((f32(x) + 0.5 - xl) / s);
        acc += w * textureLoad(t_src, vec2<i32>(x, px.y), 0).rgb;
        wsum += w;
    }
    textureStore(o_rgba16, px, vec4<f32>(acc / max(wsum, 1e-6), 1.0));
}

fn ds_v_eval(px: vec2<i32>) -> vec3<f32> {
    let s = PP.a.y;
    let yl = (PP.b.y + f32(px.y) + 0.5) * s - PP.b.w;
    let n = i32(textureDimensions(t_src).y);
    let y0 = max(i32(floor(yl - 3.0 * s)), 0);
    let y1 = min(i32(ceil(yl + 3.0 * s)), n - 1);
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var y = y0; y <= y1; y++) {
        let w = lanczos3((f32(y) + 0.5 - yl) / s);
        acc += w * textureLoad(t_src, vec2<i32>(px.x, y), 0).rgb;
        wsum += w;
    }
    return clamp(acc / max(wsum, 1e-6), vec3<f32>(0.0), vec3<f32>(1.0));
}

@compute @workgroup_size(16, 16)
fn ds_v_display(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (px.x >= PP.i.x || px.y >= PP.i.y) { return; }
    let c = ds_v_eval(px);
    let q = out_px(px);
    textureStore(o_rgba8, q, vec4<f32>(vec3<f32>(encode(c.r), encode(c.g), encode(c.b)) + dither(q), 1.0));
}

@compute @workgroup_size(16, 16)
fn ds_v_export(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (px.x >= PP.i.x || px.y >= PP.i.y) { return; }
    let c = ds_v_eval(px);
    let e = vec3<f32>(encode(c.r), encode(c.g), encode(c.b));
    textureStore(o_rgba16u, out_px(px), vec4<u32>(vec3<u32>(round(e * 65535.0)), 65535u));
}

// Glow source at the glow resolution: scene-linear light weighted by the threshold.
@compute @workgroup_size(16, 16)
fn glow_weigh(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let v = max(textureLoad(t_src, px, 0).rgb, vec3<f32>(0.0));
    textureStore(o_rgba16, px, vec4<f32>(v * glow_weight(v), 1.0));
}

// Histogram of the displayed (encoded) image: 4 x 256 bins (R, G, B, luma).
@compute @workgroup_size(16, 16)
fn histo(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let d = vec2<i32>(textureDimensions(t_src));
    if (px.x >= d.x || px.y >= d.y) { return; }
    let c = clamp(textureLoad(t_src, px, 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let b = vec3<u32>(round(c * 255.0));
    atomicAdd(&hist[b.r], 1u);
    atomicAdd(&hist[256u + b.g], 1u);
    atomicAdd(&hist[512u + b.b], 1u);
    let y = u32(round(clamp(0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b, 0.0, 1.0) * 255.0));
    atomicAdd(&hist[768u + y], 1u);
}

// Box-average 2x downscale for the source mip chain.
@compute @workgroup_size(16, 16)
fn mip_down(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    let sz = pass_size();
    if (px.x >= sz.x || px.y >= sz.y) { return; }
    let ws = vec2<i32>(textureDimensions(t_src));
    var c = vec3<f32>(0.0);
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            c += textureLoad(t_src, min(px * 2 + vec2<i32>(i, j), ws - 1), 0).rgb;
        }
    }
    textureStore(o_rgba16, px, vec4<f32>(c * 0.25, 1.0));
}
