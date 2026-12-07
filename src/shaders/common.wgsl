// Shared definitions, prepended to every pipeline shader.
// (Binding 0 is the global parameter block; entry points that do not use it simply
// leave it out of their derived layout.)

struct Params {
    out_size: vec4<f32>,     // region w, h, scale (work px per full-res px), long side of the whole frame
    src_size: vec4<f32>,     // src w, h, mip count, lod bias
    out_to_ori0: vec4<f32>,  // affine: oriented px = M * (x, y, 1)
    out_to_ori1: vec4<f32>,
    ori_to_src0: vec4<f32>,  // affine: sensor px = M * (ox, oy, 1)
    ori_to_src1: vec4<f32>,
    ori_size: vec4<f32>,     // oriented w, h, 1/long side, _
    cam0: vec4<f32>,         // balanced camera RGB -> linear ProPhoto (rows)
    cam1: vec4<f32>,
    cam2: vec4<f32>,
    wb_k: vec4<f32>,         // per-channel balance gains, clip level
    lens_flags: vec4<f32>,   // distortion model, tca model, vignetting on, _
    lens_norm: vec4<f32>,    // src px -> lens units scale, center x, center y (src px), distortion amount
    lens_dist: vec4<f32>,    // model terms (lens units)
    lens_tca0: vec4<f32>,    // vr, vb, cr, cb
    lens_tca1: vec4<f32>,    // br, bb, _, _
    lens_vig: vec4<f32>,     // k1, k2, k3, amount
    lens_vig_norm: vec4<f32>,// src px -> vignetting r units, _, _, _
    basic0: vec4<f32>,       // exposure, contrast, highlights, shadows   (-1..1 except exposure EV)
    basic1: vec4<f32>,       // whites, blacks, texture, clarity
    basic2: vec4<f32>,       // dehaze, _, _, _
    sharpen: vec4<f32>,      // amount, radius (work px), detail, masking
    grade_s: vec4<f32>,      // hue (rad), sat, lum
    grade_m: vec4<f32>,
    grade_h: vec4<f32>,
    grade_x: vec4<f32>,      // blending, balance
    vignette: vec4<f32>,     // amount, midpoint, roundness, feather
    vignette2: vec4<f32>,    // highlights, crop aspect (w/h), _, _
    grain: vec4<f32>,        // amount, size (work px), roughness, seed
    glow: vec4<f32>,         // amount, threshold, warmth, _
    out_mat0: vec4<f32>,     // linear ProPhoto -> output linear RGB
    out_mat1: vec4<f32>,
    out_mat2: vec4<f32>,
    counts: vec4<u32>,       // masks, hsl points, overlay mode, overlay index
    flags: vec4<u32>,        // film LUT on, _, _, _
    region: vec4<f32>,       // origin of the processed region in the whole frame (x, y), whole frame w, h
    basic3: vec4<f32>,       // vibrance, saturation (-1..1), _, _
    persp0: vec4<f32>,       // homography frame px -> oriented px (rows); persp0.w = on
    persp1: vec4<f32>,       // persp1.w = lod before the perspective's own scale
    persp2: vec4<f32>,
    shadow: vec4<f32>,       // shadow cast strength, read noise per channel (pre-multiplied)
};

@group(0) @binding(0) var<uniform> P: Params;

struct Mask {
    geo0: vec4<f32>,
    geo1: vec4<f32>,
    adj0: vec4<f32>,   // exposure, contrast, highlights, shadows
    adj1: vec4<f32>,   // whites, blacks, texture, clarity
    adj2: vec4<f32>,   // dehaze, saturation, _, _
    wb0: vec4<f32>,    // local white balance matrix (ProPhoto, relative)
    wb1: vec4<f32>,
    wb2: vec4<f32>,
};

struct HslPoint {
    center: vec4<f32>, // hue (deg), sat, lum, enabled
    q: vec4<f32>,      // widths
    d: vec4<f32>,      // d_hue (deg), d_sat (-1..1), d_lum (-1..1)
};

const PP_LUMA = vec3<f32>(0.2880411, 0.7118689, 0.0000899);
const LN2 = 0.6931471805599453;

fn luma(c: vec3<f32>) -> f32 { return dot(c, PP_LUMA); }

fn cam_matrix(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(P.cam0.xyz, c), dot(P.cam1.xyz, c), dot(P.cam2.xyz, c));
}

// Region-local pixel center -> oriented image px (the region origin is in the affine).
fn out_to_ori(p: vec2<f32>) -> vec2<f32> {
    let q = vec3<f32>(p, 1.0);
    return vec2<f32>(dot(P.out_to_ori0.xyz, q), dot(P.out_to_ori1.xyz, q));
}

// Mask coordinates: oriented px normalized by the oriented long side.
fn mask_coord(p: vec2<f32>) -> vec2<f32> {
    return out_to_ori(p) * P.ori_size.z;
}

fn mask_weight(m: Mask, mc: vec2<f32>) -> f32 {
    let kind = m.geo0.x;
    if (kind < 1.5) {
        // radial: geo0 = (1, cx, cy, angle), geo1 = (rx, ry, feather, invert)
        let d = mc - m.geo0.yz;
        let ca = cos(m.geo0.w);
        let sa = sin(m.geo0.w);
        let r = vec2<f32>(ca * d.x + sa * d.y, -sa * d.x + ca * d.y) / max(m.geo1.xy, vec2<f32>(1e-5));
        let dist = length(r);
        let f = clamp(m.geo1.z, 0.001, 1.0);
        var w = 1.0 - smoothstep(1.0 - f, 1.0, dist);
        if (m.geo1.w > 0.5) { w = 1.0 - w; }
        return w;
    }
    // linear: geo0 = (2, x0, y0, _), geo1 = (x1, y1, _, _)
    let a = m.geo0.yz;
    let b = m.geo1.xy;
    let ab = b - a;
    let t = dot(mc - a, ab) / max(dot(ab, ab), 1e-8);
    return 1.0 - smoothstep(0.0, 1.0, t);
}

// ---- Oklab (from linear ProPhoto D50 via Bradford to D65 linear sRGB primaries) ----
fn pp_to_lsrgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(vec3<f32>(2.0343272, -0.7275372, -0.3067900), c),
        dot(vec3<f32>(-0.2287981, 1.2317079, -0.0029098), c),
        dot(vec3<f32>(-0.0085663, -0.1532818, 1.1618482), c));
}
fn lsrgb_to_pp(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(vec3<f32>(0.5292842, 0.3301296, 0.1405861), c),
        dot(vec3<f32>(0.0983580, 0.8734826, 0.0281594), c),
        dot(vec3<f32>(0.0168787, 0.1176720, 0.8654493), c));
}
fn cbrt_s(x: f32) -> f32 { return sign(x) * pow(abs(x), 1.0 / 3.0); }
fn lsrgb_to_oklab(c: vec3<f32>) -> vec3<f32> {
    let l = 0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b;
    let m = 0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b;
    let s = 0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b;
    let l_ = cbrt_s(l);
    let m_ = cbrt_s(m);
    let s_ = cbrt_s(s);
    return vec3<f32>(
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_);
}
fn oklab_to_lsrgb(c: vec3<f32>) -> vec3<f32> {
    let l_ = c.x + 0.3963377774 * c.y + 0.2158037573 * c.z;
    let m_ = c.x - 0.1055613458 * c.y - 0.0638541728 * c.z;
    let s_ = c.x - 0.0894841775 * c.y - 1.2914855480 * c.z;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    return vec3<f32>(
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s);
}
fn pp_to_oklab(c: vec3<f32>) -> vec3<f32> { return lsrgb_to_oklab(pp_to_lsrgb(c)); }
fn oklab_to_pp(c: vec3<f32>) -> vec3<f32> { return lsrgb_to_pp(oklab_to_lsrgb(c)); }

// ---- Noise-reduction domain: per-channel variance stabilization + YCoCg ----
const VST_K = 0.0005;
fn vst(x: f32) -> f32 { return sign(x) * (sqrt(abs(x) + VST_K) - sqrt(VST_K)); }
fn ivst(y: f32) -> f32 {
    let a = abs(y) + sqrt(VST_K);
    return sign(y) * max(a * a - VST_K, 0.0);
}
fn to_nr(c: vec3<f32>) -> vec3<f32> {
    let v = vec3<f32>(vst(c.r), vst(c.g), vst(c.b));
    return vec3<f32>(0.25 * v.r + 0.5 * v.g + 0.25 * v.b, 0.5 * (v.r - v.b), 0.25 * (2.0 * v.g - v.r - v.b));
}
fn from_nr(y: vec3<f32>) -> vec3<f32> {
    let t = y.x - y.z;
    let g = y.x + y.z;
    let r = t + y.y;
    let b = t - y.y;
    return vec3<f32>(ivst(r), ivst(g), ivst(b));
}

// ---- hashing / noise ----
fn hash_u(x: u32) -> u32 {
    var v = x;
    v ^= v >> 16u; v *= 0x7feb352du;
    v ^= v >> 15u; v *= 0x846ca68bu;
    v ^= v >> 16u;
    return v;
}
fn hash2(p: vec2<i32>, seed: u32) -> f32 {
    let h = hash_u(bitcast<u32>(p.x) * 0x9E3779B1u ^ hash_u(bitcast<u32>(p.y) + seed * 0x85EBCA77u));
    return f32(h) / 4294967295.0;
}

fn smootherstep(x: f32) -> f32 { return x * x * x * (x * (x * 6.0 - 15.0) + 10.0); }

// Value noise with gaussian-ish distribution (sum of 2 uniforms), zero mean.
fn gnoise(p: vec2<f32>, seed: u32) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    let u = vec2<f32>(smootherstep(f.x), smootherstep(f.y));
    let a = hash2(i, seed) + hash2(i, seed + 7u) - 1.0;
    let b = hash2(i + vec2<i32>(1, 0), seed) + hash2(i + vec2<i32>(1, 0), seed + 7u) - 1.0;
    let c = hash2(i + vec2<i32>(0, 1), seed) + hash2(i + vec2<i32>(0, 1), seed + 7u) - 1.0;
    let d = hash2(i + vec2<i32>(1, 1), seed) + hash2(i + vec2<i32>(1, 1), seed + 7u) - 1.0;
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn in_bounds(p: vec2<i32>, size: vec2<i32>) -> bool {
    return p.x >= 0 && p.y >= 0 && p.x < size.x && p.y < size.y;
}
