// Engraving-style renderer. Every primitive is an instanced quad; the fragment
// shader evaluates a signed distance field for its shape and shades it with
// ink hatching. Output is premultiplied alpha; additive primitives write
// alpha = 0 so they add light instead of covering what is below.

struct Uniforms {
    res: vec2<f32>,      // output size in pixels
    scale: f32,          // output pixels per canvas unit
    time: f32,
    mouse: vec2<f32>,    // canvas units
    flash: f32,
    grain: f32,
    bg: vec4<f32>,
    paper: vec4<f32>,
    ink: vec4<f32>,
    misc: vec4<f32>,     // x: vignette, y: hatch density
};

@group(0) @binding(0) var<uniform> u: Uniforms;

// Size of one output pixel in canvas units for the current fragment. Used for
// anti-aliasing instead of fwidth(), which is not allowed in the non-uniform
// control flow of the per-kind switch below.
var<private> g_px: f32;

struct Inst {
    @location(0) center: vec2<f32>,
    @location(1) axis: vec2<f32>,
    @location(2) half_size: vec2<f32>,
    @location(3) kind: u32,
    @location(4) seed: f32,
    @location(5) p0: vec4<f32>,
    @location(6) p1: vec4<f32>,
    @location(7) style: vec4<f32>,   // x: blur px, y: fog, z: opacity, w: tone
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) world: vec2<f32>,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) @interpolate(flat) seed: f32,
    @location(4) @interpolate(flat) p0: vec4<f32>,
    @location(5) @interpolate(flat) p1: vec4<f32>,
    @location(6) @interpolate(flat) style: vec4<f32>,
    @location(7) @interpolate(flat) axis: vec2<f32>,
};

const KIND_BG: u32 = 0u;
const KIND_BRANCH: u32 = 1u;
const KIND_LEAF: u32 = 2u;
const KIND_SKULL: u32 = 3u;
const KIND_RING: u32 = 4u;
const KIND_GLOW: u32 = 5u;
const KIND_BOLT: u32 = 6u;
const KIND_BONE: u32 = 7u;
const KIND_STREAK: u32 = 8u;
const KIND_OVERLAY: u32 = 9u;

const PI: f32 = 3.14159265;
// Light comes from the upper left, slightly toward the viewer. +y is down.
const LIGHT: vec3<f32> = vec3<f32>(-0.55, -0.62, 0.56);

@vertex
fn vs(@builtin(vertex_index) vi: u32, inst: Inst) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
        vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0),
    );
    let c = corners[vi];
    let local = c * inst.half_size;
    let perp = vec2(-inst.axis.y, inst.axis.x);
    let world = inst.center + inst.axis * local.x + perp * local.y;
    let px = world * u.scale + u.res * 0.5;
    var o: VOut;
    o.pos = vec4(px.x / u.res.x * 2.0 - 1.0, 1.0 - px.y / u.res.y * 2.0, 0.0, 1.0);
    o.local = local;
    o.world = world;
    o.kind = inst.kind;
    o.seed = inst.seed;
    o.p0 = inst.p0;
    o.p1 = inst.p1;
    o.style = inst.style;
    o.axis = inst.axis;
    return o;
}

// ---------------------------------------------------------------- noise ----

fn hash21(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2(123.34, 456.21));
    q += dot(q, q + 45.32);
    return fract(q.x * q.y);
}

fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2(1.0, 0.0));
    let c = hash21(i + vec2(0.0, 1.0));
    let d = hash21(i + vec2(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

fn fbm(p: vec2<f32>) -> f32 {
    return vnoise(p) * 0.55 + vnoise(p * 2.03 + 17.1) * 0.3 + vnoise(p * 4.11 + 3.7) * 0.15;
}

// -------------------------------------------------------------- shapes ----

fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

fn smax(a: f32, b: f32, k: f32) -> f32 {
    return -smin(-a, -b, k);
}

fn sd_ellipse(p: vec2<f32>, r: vec2<f32>) -> f32 {
    // Cheap approximation, good enough for soft organic shapes.
    let k0 = length(p / r);
    let k1 = length(p / (r * r));
    return k0 * (k0 - 1.0) / max(k1, 1e-4);
}

fn sd_round_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - b + r;
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn rot(p: vec2<f32>, a: f32) -> vec2<f32> {
    let c = cos(a);
    let s = sin(a);
    return vec2(c * p.x - s * p.y, s * p.x + c * p.y);
}

// Tapered capsule along x from -h to +h with radii r0 -> r1.
fn sd_taper(p: vec2<f32>, h: f32, r0: f32, r1: f32) -> f32 {
    let x = clamp(p.x, -h, h);
    let t = (x + h) / max(2.0 * h, 1e-4);
    return length(p - vec2(x, 0.0)) - mix(r0, r1, t);
}

// ---------------------------------------------------------------- ink ----

struct Shade {
    col: vec3<f32>,
    a: f32,
};

var<private> g_aa: f32;

// Line pattern: returns ink coverage 0..1 for lines of given width (0..1 of spacing).
fn lines(coord: f32, width: f32) -> f32 {
    let w = clamp(width, 0.0, 0.95);
    let f = abs(fract(coord) - 0.5) * 2.0;   // 0 between lines, 1 on a line
    let aa = max(g_aa, 0.02);
    return smoothstep(1.0 - w - aa, 1.0 - w + aa, f) * step(0.02, w);
}

// Ink coverage for a surface of brightness `tone` (0 = dark, 1 = lit),
// using two hatch directions given as scalar coordinates (in pixels).
fn hatch(tone: f32, c1: f32, c2: f32) -> f32 {
    let spacing = 5.5 / max(u.misc.y, 0.1);
    let t = clamp(tone, 0.0, 1.0);
    g_aa = g_px / spacing * 1.5;
    let w1 = smoothstep(0.92, 0.25, t) * 0.75;
    let w2 = smoothstep(0.45, 0.05, t) * 0.6;
    let a = lines(c1 / spacing, w1);
    let b = lines(c2 / spacing, w2);
    return max(a, b);
}

fn coverage(d: f32, soft: f32) -> f32 {
    return 1.0 - smoothstep(-soft, soft, d);
}

// Shared final step: mix paper and ink, apply fog and opacity, premultiply.
fn finish(paper_tone: f32, inkc: f32, cov: f32, style: vec4<f32>) -> vec4<f32> {
    var col = mix(u.paper.rgb * (0.78 + 0.22 * paper_tone) * style.w, u.ink.rgb, clamp(inkc, 0.0, 1.0));
    col = mix(col, u.bg.rgb, style.y);
    let a = cov * style.z;
    return vec4(col * a, a);
}

// --------------------------------------------------------------- kinds ----

fn shade_branch(in: VOut, px: f32) -> vec4<f32> {
    let h = in.p0.x * 0.5;
    let r0 = in.p0.y;
    let r1 = in.p0.z;
    let p = in.local;
    let d = sd_taper(p, h, r0, r1);
    let soft = max(px, in.style.x);
    let cov = coverage(d, soft);
    if (cov <= 0.001) { discard; }

    let t = clamp((p.x + h) / max(2.0 * h, 1e-4), 0.0, 1.0);
    let r = mix(r0, r1, t);
    let v = clamp(p.y / max(r, 1e-3), -1.0, 1.0);
    // Cylinder normal in world space.
    let perp = vec2(-in.axis.y, in.axis.x);
    let n = vec3(perp * v, sqrt(max(1.0 - v * v, 0.0)));
    var light = clamp(dot(n, normalize(LIGHT)), 0.0, 1.0);
    // Bark: strands running along the branch, broken into strokes by noise.
    let along = p.x + in.seed * 97.0;
    let wob = (vnoise(vec2(along * 0.035, in.seed)) - 0.5) * 6.0;
    let strand = p.y + wob;
    let gap = vnoise(vec2(along * 0.06, strand * 0.25 + in.seed * 7.0));
    light = light * (0.75 + 0.5 * gap);
    let tone = light - 0.15;
    var ink = hatch(tone, strand, (p.x + p.y) * 0.9) * smoothstep(0.25, 0.45, gap + (1.0 - tone) * 0.4);
    // Knots and gouges.
    let knot = fbm(vec2(along * 0.02, p.y * 0.08 + in.seed));
    ink = max(ink, smoothstep(0.72, 0.78, knot) * 0.9);
    // Outline, thicker on the shadow side.
    // Skip the outline on the start cap: it sits inside the parent segment,
    // and drawing it would show a seam at every joint.
    let ow = max(1.4 * px, r * 0.08) * (1.0 + 0.8 * max(v, 0.0));
    let cap = select(1.0, 0.0, p.x < -h);
    ink = max(ink, smoothstep(-ow - px, -ow + px, d) * cap);
    return finish(light, ink, cov, in.style);
}

fn shade_leaf(in: VOut, px: f32) -> vec4<f32> {
    let len = in.p0.x;
    let wid = in.p0.y;
    let curl = in.p0.z;
    var p = in.local;
    let t = clamp(p.x / len + 0.5, 0.0, 1.0);
    p.y -= curl * (t * t - t) * len * 0.35;
    let w = wid * 0.5 * sin(PI * pow(t, 0.75)) * (1.0 - 0.15 * t);
    var d = max(abs(p.y) - w, abs(p.x) - len * 0.5) * 0.8;
    // Stem.
    let stem = sd_taper(p - vec2(-len * 0.58, 0.0), len * 0.1, max(wid * 0.05, 0.8), max(wid * 0.04, 0.6));
    d = min(d, stem);
    let soft = max(px, in.style.x);
    let cov = coverage(d, soft);
    if (cov <= 0.001) { discard; }

    let side = sign(p.y + 1e-4) * in.p0.w;
    let tone = select(0.85, 0.3, side > 0.0);
    // Veins sweep from the midrib toward the tip.
    let vein = (p.x - abs(p.y) * 1.3) * 0.9;
    g_aa = g_px / 6.0 * 1.5;
    var ink = select(lines(vein / 6.0, 0.18) * 0.7, hatch(tone, vein, p.x * 0.3 + p.y), side > 0.0);
    ink = max(ink, smoothstep(max(wid * 0.035, 0.7) + px, max(wid * 0.035, 0.7) - px, abs(p.y)) * step(p.x, len * 0.45));
    let ow = max(1.2 * px, wid * 0.05);
    ink = max(ink, smoothstep(-ow - px, -ow + px, d));
    return finish(tone, ink, cov, in.style);
}

struct SkullSdf {
    head: f32,   // whole silhouette (cranium, face, jaw)
    hole: f32,   // eye sockets + nasal cavity
    teeth: f32,  // > 0 in the gaps between teeth, inside the tooth rows
    jaw: f32,    // mandible alone
};

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h);
}

// Front view of a human skull. Units: roughly -0.95 (top) .. 0.95 (chin), +y down.
fn skull_sdf(q0: vec2<f32>, jaw_open: f32) -> SkullSdf {
    let q = vec2(abs(q0.x), q0.y);   // symmetric parts use the mirrored x

    // Cranium, slightly squarer toward the temples.
    var d = sd_ellipse(q0 - vec2(0.0, -0.36), vec2(0.66, 0.58));
    // Brow and upper face.
    d = smin(d, sd_round_box(q0 - vec2(0.0, -0.02), vec2(0.50, 0.13), 0.12), 0.08);
    // Cheekbones (zygomatic).
    d = smin(d, sd_ellipse(q - vec2(0.45, 0.12), vec2(0.15, 0.11)), 0.08);
    // Maxilla narrowing toward the teeth.
    var m = q0 - vec2(0.0, 0.30);
    m.x *= 1.0 + max(m.y, 0.0) * 1.3;
    d = smin(d, sd_round_box(m, vec2(0.30, 0.15), 0.08), 0.1);
    // Hollow below the cheekbone, between face and jaw.
    d = smax(d, -sd_ellipse(q - vec2(0.60, 0.42), vec2(0.17, 0.15)), 0.06);
    // Temples pinch in a little.
    d = smax(d, -sd_ellipse(q - vec2(0.80, -0.12), vec2(0.16, 0.22)), 0.1);

    // Upper teeth row, curving up at the sides.
    let ty = 0.50 - q.x * q.x * 0.35;
    let upper = sd_round_box(vec2(q0.x, q0.y - ty), vec2(0.25, 0.06), 0.03);
    d = smin(d, upper, 0.025);

    // Mandible, moved by jaw_open.
    let j0 = q0 - vec2(0.0, jaw_open);
    let jq = vec2(abs(j0.x), j0.y);
    var jb = j0 - vec2(0.0, 0.70);
    jb.x *= 1.0 + max(jb.y + 0.05, 0.0) * 2.2;
    var jaw = sd_round_box(jb, vec2(0.31, 0.10), 0.08);
    jaw = smin(jaw, sd_segment(jq, vec2(0.33, 0.66), vec2(0.44, 0.32)) - 0.07, 0.06);
    let lty = 0.615 - jq.x * jq.x * 0.3;
    let lower = sd_round_box(vec2(j0.x, j0.y - lty), vec2(0.23, 0.045), 0.025);
    jaw = smin(jaw, lower, 0.02);
    d = min(d, jaw);

    // Teeth gaps: individual teeth, wider in the middle.
    let tw = 0.058 + 0.012 * smoothstep(0.12, 0.0, q.x);
    let cell = fract(q0.x / tw + 0.5) - 0.5;
    let gap = abs(cell) * tw - tw * 0.43;
    let in_upper = step(upper, 0.0);
    let in_lower = step(lower, 0.0);
    let bite = abs(q0.y - (ty + 0.06 + jaw_open * 0.5 + (lty - ty - 0.105) * 0.5)) - 0.006 - jaw_open * 0.5;
    var teeth = max(gap, -1.0) * max(in_upper, in_lower) - (1.0 - max(in_upper, in_lower));
    teeth = max(teeth, select(-1.0, -bite, abs(q0.x) < 0.26 && q0.y > 0.3));

    // Eye sockets: rounded squares tilted outward, flattened under the brow.
    let ep = q - vec2(0.235, 0.02);
    let eye = smin(
        sd_round_box(rot(ep, -0.14), vec2(0.13, 0.10), 0.08),
        sd_ellipse(ep - vec2(0.0, 0.02), vec2(0.15, 0.12)),
        0.04,
    );
    // Nasal cavity: inverted heart with a pointed top.
    let nl = sd_ellipse(rot(vec2(q.x, q0.y) - vec2(0.038, 0.29), -0.32), vec2(0.048, 0.098));
    let nose = smax(nl, -(q0.y - 0.15), 0.02);
    let o = SkullSdf(d, min(eye, nose), teeth, jaw);
    return o;
}

fn skull_height(q: vec2<f32>, jaw: f32) -> f32 {
    let s = skull_sdf(q, jaw);
    let c = (q - vec2(0.0, -0.25)) / vec2(0.75, 0.85);
    let dome = sqrt(max(1.0 - dot(c, c), 0.0));
    let edge = smoothstep(0.0, 0.18, -s.head);
    let cheek = exp(-dot(abs(q) - vec2(0.42, 0.12), abs(q) - vec2(0.42, 0.12)) / 0.012);
    let brow = exp(-pow((q.y + 0.13) / 0.06, 2.0)) * smoothstep(0.5, 0.2, abs(q.x));
    let socket = smoothstep(0.08, -0.06, s.hole);
    return dome * 0.55 + edge * 0.45 + cheek * 0.18 + brow * 0.1 - socket * 0.3;
}

fn shade_skull(in: VOut, px_world: f32) -> vec4<f32> {
    let size = in.p0.x;
    let q = in.local / size;
    let px = px_world / size;
    let jaw = in.p1.x;
    let s = skull_sdf(q, jaw);
    let soft = max(px, in.style.x / size);
    let cov = coverage(s.head, soft);
    if (cov <= 0.001) { discard; }

    let e = 0.012;
    let h = skull_height(q, jaw);
    let gx = skull_height(q + vec2(e, 0.0), jaw) - skull_height(q - vec2(e, 0.0), jaw);
    let gy = skull_height(q + vec2(0.0, e), jaw) - skull_height(q - vec2(0.0, e), jaw);
    let n = normalize(vec3(-gx, -gy, 2.0 * e * 1.6));
    var light = clamp(dot(n, normalize(LIGHT)) * 1.05 + 0.08, 0.0, 1.0);
    // Occlusion: rim of the sockets, under the cheekbones, between teeth and jaw.
    light *= mix(0.45, 1.0, smoothstep(0.0, 0.06, s.hole));
    light *= mix(0.55, 1.0, smoothstep(0.0, 0.05, -s.head));
    light *= 1.0 - 0.3 * smoothstep(0.03, -0.01, abs(s.jaw)) * step(0.3, q.y);

    // Engraved lines bend over the relief, like banknote portraits.
    let wob = (vnoise(q * 14.0 + in.seed) - 0.5) * 0.01;
    let c1 = (q.y + q.x * 0.22 - h * 0.22 + wob) * size;
    let c2 = (q.x - q.y * 0.55 + h * 0.18) * size;
    var ink = hatch(light, c1, c2);
    // Dense contour hatching hugging the silhouette.
    ink = max(ink, lines(-s.head * size / 4.0, 0.5) * smoothstep(-0.05, -0.01, s.head) * (1.0 - light * 0.7));

    // Sutures and hairline cracks on the cranium.
    let top = smoothstep(-0.25, -0.45, q.y);
    let suture = abs(q.x + (vnoise(vec2(q.y * 18.0, in.seed)) - 0.5) * 0.035);
    ink = max(ink, smoothstep(0.004 + px, 0.004 - px, suture) * top * smoothstep(-0.92, -0.85, q.y));
    let coronal = abs(q.y + 0.52 - q.x * q.x * 0.55 + (vnoise(vec2(q.x * 20.0, in.seed + 3.0)) - 0.5) * 0.03);
    ink = max(ink, smoothstep(0.0035 + px, 0.0035 - px, coronal) * step(abs(q.x), 0.5));
    let crack = abs(fbm(q * 4.0 + in.seed * 3.1) - 0.5);
    ink = max(ink, smoothstep(0.004 + px, 0.004 - px, crack) * smoothstep(0.55, 0.7, vnoise(q * 3.0 + 9.0)) * step(q.y, -0.1));

    // Teeth gaps and outlines.
    ink = max(ink, smoothstep(-px, px, s.teeth));
    let ow = 0.008;
    ink = max(ink, smoothstep(-ow - px, -ow + px, s.head));
    ink = max(ink, smoothstep(px * 1.5, 0.0, abs(s.jaw) - 0.003) * step(0.35, q.y));
    // Holes are solid ink with an ember for each eye.
    let holeCov = coverage(s.hole, px);
    ink = max(ink, holeCov);

    var out = finish(light, ink, cov, in.style);
    let look = in.p0.zw * vec2(0.05, 0.035);
    let glow = in.p0.y;
    let e1 = q - vec2(-0.235, 0.03) - look;
    let e2 = q - vec2(0.235, 0.03) - look;
    let ember = exp(-dot(e1, e1) / 0.0016) + exp(-dot(e2, e2) / 0.0016);
    let flick = 0.85 + 0.15 * vnoise(vec2(u.time * 7.0, in.seed));
    out = vec4(out.rgb + vec3(1.0, 0.93, 0.82) * ember * glow * flick * holeCov * cov * in.style.z, out.a);
    return out;
}

fn shade_bone(in: VOut, px: f32) -> vec4<f32> {
    let h = in.p0.x * 0.5;
    let r = in.p0.y;
    let k = in.p0.z;
    let p = in.local;
    var d = sd_taper(p, h, r, r * 0.85);
    d = smin(d, length(p - vec2(-h, -k * 0.45)) - k, r * 0.6);
    d = smin(d, length(p - vec2(-h, k * 0.45)) - k, r * 0.6);
    d = smin(d, length(p - vec2(h, -k * 0.4)) - k * 0.9, r * 0.6);
    d = smin(d, length(p - vec2(h, k * 0.4)) - k * 0.9, r * 0.6);
    let soft = max(px, in.style.x);
    let cov = coverage(d, soft);
    if (cov <= 0.001) { discard; }
    let rr = r + k * 0.6;
    let v = clamp(p.y / rr, -1.0, 1.0);
    let perp = vec2(-in.axis.y, in.axis.x);
    let n = vec3(perp * v, sqrt(max(1.0 - v * v, 0.0)));
    let light = clamp(dot(n, normalize(LIGHT)) + 0.15, 0.0, 1.0);
    var ink = hatch(light, d * 1.2, p.x * 0.6 - p.y);
    let ow = max(1.3 * px, r * 0.12);
    ink = max(ink, smoothstep(-ow - px, -ow + px, d));
    return finish(light, ink, cov, in.style);
}

fn shade_ring(in: VOut, px: f32) -> vec4<f32> {
    let radius = in.p0.x;
    let ticks = in.p0.y;
    let tl = in.p0.z;
    let r = length(in.local);
    let a = atan2(in.local.y, in.local.x);
    let turn = a / (2.0 * PI) + 0.5;
    let idx = turn * ticks + in.p0.w;
    let major = step(fract(floor(idx) / 5.0), 0.01);
    let len = tl * (1.0 + major * 0.8);
    let band = smoothstep(px, -px, abs(r - (radius - len * 0.5)) - len * 0.5);
    let tick = smoothstep(0.34 + px, 0.34 - px, abs(fract(idx) - 0.5) * 2.0 - 0.0) ;
    var v = band * (1.0 - tick);
    // Thin inner circle.
    v = max(v, smoothstep(px * 1.2, 0.0, abs(r - (radius - tl * 2.6))) * 0.7);
    // Break the ring into arcs.
    let arcs = in.p1.x;
    if (arcs > 0.5) {
        let m = sin(a * arcs + in.p1.y);
        v *= smoothstep(-0.55, -0.35, m);
    }
    let col = mix(u.paper.rgb, u.bg.rgb, in.style.y);
    let alpha = v * in.style.z * in.p1.z;
    if (alpha <= 0.001) { discard; }
    return vec4(col * alpha, alpha);
}

fn shade_glow(in: VOut) -> vec4<f32> {
    let r = length(in.local) / in.p0.x;
    let g = exp(-r * r * 4.0) * in.p0.y;
    if (g <= 0.001) { discard; }
    return vec4(in.p1.rgb * g * in.style.z, in.p1.w * g);
}

fn shade_bolt(in: VOut, px: f32) -> vec4<f32> {
    let h = in.p0.x * 0.5;
    let th = in.p0.y;
    let p = in.local;
    let d = length(p - vec2(clamp(p.x, -h, h), 0.0));
    let core = smoothstep(th * 0.5 + px, th * 0.5 - px, d);
    let halo = exp(-d / (th * 2.5)) * 0.18;
    let v = (core + halo) * in.p0.z;
    if (v <= 0.002) { discard; }
    return vec4(vec3(0.95, 0.96, 1.0) * v, 0.0);
}

fn shade_streak(in: VOut, px: f32) -> vec4<f32> {
    let h = in.p0.x * 0.5;
    let w = in.p0.y;
    let p = in.local;
    let t = clamp((p.x + h) / (2.0 * h), 0.0, 1.0);
    let width = w * sin(PI * t);
    let d = abs(p.y) - width;
    let v = smoothstep(px + in.style.x, -px, d) * in.p0.z * pow(sin(PI * t), 0.5);
    if (v <= 0.002) { discard; }
    let col = mix(u.paper.rgb, u.bg.rgb, in.style.y);
    let a = v * in.style.z;
    return vec4(col * a, a * 0.6);
}

fn shade_bg(in: VOut) -> vec4<f32> {
    let uv = in.world / vec2(960.0, 540.0);
    let n = fbm(in.world * 0.004 + vec2(u.time * 0.01, 0.0));
    var col = u.bg.rgb * (0.7 + 0.6 * n);
    // A faint pool of light that follows the cursor.
    let m = length(in.world - u.mouse) / 700.0;
    col += u.paper.rgb * 0.018 * exp(-m * m * 3.0);
    col += u.paper.rgb * 0.02 * exp(-dot(uv, uv) * 1.5);
    return vec4(col, 1.0);
}

fn shade_overlay(in: VOut) -> vec4<f32> {
    let uv = in.world / vec2(960.0, 540.0);
    let vig = clamp(dot(uv * vec2(0.8, 1.0), uv * vec2(0.8, 1.0)) * 0.45 * u.misc.x, 0.0, 0.95);
    let g = hash21(floor(in.world * u.scale) + fract(u.time * 13.7) * 91.0) - 0.5;
    let dark = clamp(vig + max(-g, 0.0) * u.grain * 2.0, 0.0, 1.0);
    let light = max(g, 0.0) * u.grain * 0.25 + u.flash * 0.35;
    return vec4(vec3(light), dark);
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    switch in.kind {
        case KIND_BG: { return shade_bg(in); }
        case KIND_BRANCH: { return shade_branch(in, px); }
        case KIND_LEAF: { return shade_leaf(in, px); }
        case KIND_SKULL: { return shade_skull(in, px); }
        case KIND_RING: { return shade_ring(in, px); }
        case KIND_GLOW: { return shade_glow(in); }
        case KIND_BOLT: { return shade_bolt(in, px); }
        case KIND_BONE: { return shade_bone(in, px); }
        case KIND_STREAK: { return shade_streak(in, px); }
        case KIND_OVERLAY: { return shade_overlay(in); }
        default: { discard; }
    }
}
