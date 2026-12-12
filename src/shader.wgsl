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
    accent: vec4<f32>,   // theme accent rgb, w: strength (0 = monochrome)
    accent2: vec4<f32>,  // second accent rgb
};

@group(0) @binding(0) var<uniform> u: Uniforms;

// Size of one output pixel in canvas units for the current fragment. Used for
// anti-aliasing instead of fwidth(), which is not allowed in non-uniform
// control flow, such as after a discard.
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
const KIND_HEART: u32 = 10u;
const KIND_EYE: u32 = 11u;
const KIND_WAVE: u32 = 12u;
const KIND_GLYPH: u32 = 13u;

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

// Tints a colour toward an accent, keeping its brightness, by k * strength.
fn tint_with(c: vec3<f32>, acc: vec3<f32>, k: f32) -> vec3<f32> {
    let w = vec3(0.299, 0.587, 0.114);
    let target_col = acc * (dot(c, w) / max(dot(acc, w), 0.05));
    return mix(c, target_col, clamp(k * u.accent.w, 0.0, 1.0));
}

fn tint(c: vec3<f32>, k: f32) -> vec3<f32> {
    return tint_with(c, u.accent.rgb, k);
}

// A stronger tint: the accent with its saturation pushed by `sat` (1 = as is).
fn tint_vivid(c: vec3<f32>, k: f32, sat: f32) -> vec3<f32> {
    let w = vec3(0.299, 0.587, 0.114);
    let acc = max(mix(vec3(dot(u.accent.rgb, w)), u.accent.rgb, sat), vec3(0.0));
    return tint_with(c, acc, k);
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
    let fin = finish(light, ink, cov, in.style);
    return vec4(tint(fin.rgb, 0.55), fin.a);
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
    let fin = finish(tone, ink, cov, in.style);
    // About half of the leaves carry the accent much more strongly.
    let vivid = step(0.5, hash21(vec2(in.seed * 13.7, 7.3)));
    let plain = tint(fin.rgb, 0.85);
    let strong = tint_vivid(fin.rgb * (1.0 + 0.4 * u.accent.w), 1.0, 1.7);
    return vec4(mix(plain, strong, vivid), fin.a);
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

// ---------------------------------------------------------------- heart ----

struct HeartSdf {
    total: f32,
    body: f32,    // ventricles
    ra: f32,      // right atrium (viewer's left)
    la: f32,      // left auricle
    aorta: f32,
    pulm: f32,    // pulmonary trunk, in front of the aorta
    vena: f32,
};

fn sd_tube(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, ra: f32, rb: f32) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h) - mix(ra, rb, h);
}

// Front view, units: about -1 (top of the vessels) .. 1 (apex), +y down.
fn heart_sdf(q: vec2<f32>, vent: f32, atria: f32) -> HeartSdf {
    var o: HeartSdf;
    // Ventricles: an egg tilted so the apex points down and to the right.
    let vc = vec2(0.04, 0.22);
    let qv = (q - vc) / (1.0 - vent);
    var b = rot(qv, 0.5);
    b.x *= 1.0 + max(b.y, 0.0) * 0.75;
    o.body = sd_ellipse(b - vec2(0.0, 0.02), vec2(0.5, 0.56)) * (1.0 - vent);

    let sa = 1.0 - atria;
    o.ra = sd_ellipse((q - vec2(-0.42, -0.12)) / sa, vec2(0.22, 0.27)) * sa;
    o.la = sd_ellipse(rot(q - vec2(0.43, -0.2), -0.5) / sa, vec2(0.16, 0.09)) * sa;

    // Aorta: ascending part, arch, descending part, three branches on top.
    let ac = vec2(0.05, -0.58);
    var ao = sd_tube(q, vec2(-0.08, -0.12), vec2(-0.12, -0.58), 0.105, 0.1);
    ao = min(ao, max(abs(length(q - ac) - 0.17) - 0.1, q.y - ac.y));
    ao = min(ao, sd_tube(q, vec2(0.22, -0.58), vec2(0.30, -0.2), 0.095, 0.09));
    for (var i = 0; i < 3; i++) {
        let a = radians(235.0 + f32(i) * 35.0);
        let d = vec2(cos(a), sin(a));
        ao = min(ao, sd_tube(q, ac + d * 0.15, ac + d * (0.33 + 0.04 * f32(i % 2)), 0.05, 0.04));
    }
    o.aorta = ao;
    o.pulm = sd_tube(q, vec2(0.12, -0.05), vec2(0.33, -0.42), 0.1, 0.075);
    o.pulm = min(o.pulm, sd_tube(q, vec2(0.33, -0.42), vec2(0.45, -0.47), 0.065, 0.05));
    o.vena = sd_tube(q, vec2(-0.42, -0.25), vec2(-0.40, -0.7), 0.075, 0.07);

    var t = smin(o.body, o.ra, 0.06);
    t = smin(t, o.la, 0.04);
    t = smin(t, o.aorta, 0.05);
    t = smin(t, o.pulm, 0.04);
    t = smin(t, o.vena, 0.04);
    o.total = t;
    return o;
}

fn dome(d: f32, r: f32) -> f32 {
    let x = clamp(-d / r, 0.0, 1.0);
    return sqrt(x * (2.0 - x));
}

fn heart_height(q: vec2<f32>, vent: f32, atria: f32) -> f32 {
    let s = heart_sdf(q, vent, atria);
    // Front parts sit on top of the ones behind them.
    var h = dome(s.body, 0.5);
    h = max(h, dome(s.ra, 0.22) * 0.8);
    h = max(h, dome(s.la, 0.1) * 0.6);
    h = max(h, dome(s.aorta, 0.1) * 0.7);
    h = max(h, dome(s.vena, 0.07) * 0.6);
    h = max(h, dome(s.pulm, 0.1) * 0.9 + 0.15 * step(s.pulm, 0.0));
    return h;
}

fn shade_heart(in: VOut, px_world: f32) -> vec4<f32> {
    let size = in.p0.x;
    let q = in.local / size;
    let px = px_world / size;
    let vent = in.p0.y;
    let atria = in.p0.z;
    let s = heart_sdf(q, vent, atria);
    let soft = max(px, in.style.x / size);
    let cov = coverage(s.total, soft);
    if (cov <= 0.001) { discard; }

    let e = 0.01;
    let h = heart_height(q, vent, atria);
    let gx = heart_height(q + vec2(e, 0.0), vent, atria) - heart_height(q - vec2(e, 0.0), vent, atria);
    let gy = heart_height(q + vec2(0.0, e), vent, atria) - heart_height(q - vec2(0.0, e), vent, atria);
    let n = normalize(vec3(-gx, -gy, 2.0 * e * 1.4));
    var light = clamp(dot(n, normalize(LIGHT)) * 1.05 + 0.05, 0.0, 1.0);

    let wob = (vnoise(q * 12.0 + in.seed) - 0.5) * 0.012;
    let c1 = (q.y + q.x * 0.3 - h * 0.25 + wob) * size;
    let c2 = (q.x - q.y * 0.6 + h * 0.2) * size;
    var ink = hatch(light, c1, c2);

    // Outlines, front to back: a part's edge shows only where nothing in front covers it.
    let w = 0.011;
    let line = (smoothstep(w + px, w - px, abs(s.pulm)));
    ink = max(ink, line);
    ink = max(ink, smoothstep(w + px, w - px, abs(s.body)) * step(0.0, s.pulm));
    let front = min(s.body, s.pulm);
    ink = max(ink, smoothstep(w + px, w - px, abs(s.ra)) * step(0.0, front));
    ink = max(ink, smoothstep(w + px, w - px, abs(s.aorta)) * step(0.0, front));
    ink = max(ink, smoothstep(w + px, w - px, abs(s.la)) * step(0.0, min(front, s.aorta)));
    ink = max(ink, smoothstep(w + px, w - px, abs(s.vena)) * step(0.0, min(front, s.ra)));

    // Coronary vessels: a groove down the front plus branching veins.
    let inb = step(s.body, -0.02) * step(0.0, s.pulm);
    let gv = q - vec2(0.02 + 0.06 * sin(q.y * 7.0 + in.seed), 0.0);
    let groove = sd_tube(gv, vec2(0.08, -0.08), vec2(0.34, 0.74), 0.0, 0.0);
    ink = max(ink, smoothstep(0.016 + px, 0.016 - px, groove) * inb);
    let vein = abs(fbm(q * 4.5 + in.seed * 2.0) - 0.5);
    ink = max(ink, smoothstep(0.006 + px, 0.006 - px, vein) * inb * smoothstep(0.35, 0.05, groove));
    // Rings on the vessels, like cartilage bands.
    let ring_zone = step(s.aorta, 0.0) * step(0.0, front) * step(q.y, -0.62);
    ink = max(ink, lines(q.y * 30.0, 0.12) * ring_zone * 0.8);

    let ow = 0.01;
    ink = max(ink, smoothstep(-ow - px, -ow + px, s.total));
    let fin = finish(light, ink, cov, in.style);
    return vec4(tint(fin.rgb, 0.65), fin.a);
}

// ------------------------------------------------------------------ eye ----

// Almond between two circular arcs through the corners (+-1, 0).
// `up` and `lo` are the heights of the upper and lower lid arcs.
fn sd_almond(q: vec2<f32>, up: f32, lo: f32) -> f32 {
    let ku = (1.0 - up * up) / (2.0 * up);
    let kl = (1.0 - lo * lo) / (2.0 * lo);
    let du = length(q - vec2(0.0, ku)) - (ku + up);
    let dl = length(q - vec2(0.0, -kl)) - (kl + lo);
    return max(du, dl);
}

// Lashes. Each style is drawn for one lid at a time: `upper` picks the lid.
// `outer` is the distance outside the lid skin, `motion` how much they sway.
// Each returns (coverage, how far along the lash 0 base .. 1 tip, a random
// number per lash for accents).

// Sideways sway, in eye units, at distance `h` from the lid: a slow wave
// that runs along the lid, bending the tips most.
fn lash_sway(x: f32, h: f32, motion: f32, upper: bool) -> f32 {
    let phase = u.time * 1.6 - x * 2.2 + select(1.7, 0.0, upper);
    return motion * 0.04 * (sin(phase) + 0.35 * sin(phase * 2.3 + 0.8)) * h * h / 0.09;
}

// Fine lashes: many thin, soft strokes that curve outward, uneven in length.
fn fine_lashes(q: vec2<f32>, outer: f32, px: f32, length_k: f32, seed: f32, upper: bool, motion: f32) -> vec3<f32> {
    // On the lower lid, work in mirrored coordinates.
    let qm = select(vec2(q.x, -q.y), q, upper);
    if (qm.y > 0.0 || outer < 0.0) { return vec3(0.0); }
    let zone = select(sd_almond(qm / 1.22, 0.58, 0.2), sd_almond(qm / 1.22, 0.78, 0.2), upper) * 1.22;
    let n = select(11.0, 15.0, upper);
    let t = (q.x + lash_sway(q.x, outer, motion, upper)) * n + outer * outer * 40.0 * sign(q.x) + outer * 3.0 * q.x;
    let r = hash21(vec2(floor(t) + select(17.0, 0.0, upper), seed));
    let len = 0.16 * select(0.6, 1.0, upper) * length_k * (1.0 - q.x * q.x) * (0.6 + 0.4 * r);
    let k = clamp(outer / max(len, 1e-3), 0.0, 1.0);
    let w = 0.14 * (1.0 - k);
    let aa = px * n;
    let cov = smoothstep(w + aa, w - aa, abs(fract(t) - 0.5)) * step(outer, len) * step(zone, 0.0);
    return vec3(cov, 0.0, fract(r * 7.31));
}

// Thorns: sharp spikes that taper to a point and hook outward like claws,
// long and uneven on the upper lid, short on the lower one.
fn thorns(q: vec2<f32>, outer: f32, px: f32, length_k: f32, seed: f32, upper: bool, motion: f32) -> vec3<f32> {
    if (outer < -0.01 || (q.y < 0.0) != upper) { return vec3(0.0); }
    let n = select(8.0, 11.0, upper);
    // Smooth sign of x: the sweep grows toward the corners, none in the middle.
    let sx = clamp(q.x * 3.0, -1.0, 1.0);
    let h = max(outer, 0.0);
    // Bend outward with distance from the lid, more and more: a hook.
    let t = (q.x + h * (0.8 * q.x + sx * h * 1.6) + lash_sway(q.x, h, motion, upper)) * n + select(0.5, 0.0, upper);
    let id = floor(t);
    let r = hash21(vec2(id + select(31.0, 0.0, upper), seed));
    // Uneven: mostly mid length, now and then a long one.
    var len = 0.12 + 0.2 * r + select(0.0, 0.14, r > 0.82);
    len *= select(0.4, 1.0, upper) * length_k * (1.0 - 0.7 * q.x * q.x);
    let k = h / max(len, 1e-3);
    if (k >= 1.0) { return vec3(0.0); }
    // Wide at the base, so the spikes stand shoulder to shoulder, and a
    // straight taper to a needle point.
    let w = 0.4 * pow(1.0 - k, 1.25);
    let aa = px * n * 1.3;
    let f = abs(fract(t) - 0.5);
    let cov = smoothstep(w + aa, w - aa, f) * smoothstep(-0.01, 0.005, outer);
    return vec3(cov, k, fract(r * 7.31));
}

// Modern lashes: straight strokes of one width with round ends, evenly
// spaced along the lid and slanted: nearly parallel diagonals on each half,
// with no upright one in the middle. Symmetric. Shorter on the lower lid.
fn modern_lashes(q: vec2<f32>, px: f32, length_k: f32, seed: f32, upper: bool, motion: f32) -> vec3<f32> {
    // On the lower lid, mirror it so the lid is an upper arc again.
    let qm = select(vec2(q.x, -q.y), q, upper);
    if (qm.y > 0.1) { return vec3(0.0); }
    // The lid's arc (see sd_almond, scaled by 1.16).
    let hl = select(0.44, 0.62, upper);
    let kl = (1.0 - hl * hl) / (2.0 * hl);
    let center = vec2(0.0, kl * 1.16);
    let radius = (kl + hl) * 1.16;
    // Spread over about 80% of the arc, corner to corner.
    let th_max = 0.79 * asin(min(1.16 / radius, 1.0));
    let len_k = length_k * select(0.6, 1.0, upper);
    let w = 0.0085;
    var d = 1e9;
    var rnd = 0.0;
    for (var i = 0; i < 12; i++) {
        let s = (f32(i) - 5.5) / 5.5;
        let th = s * th_max;
        let n = vec2(sin(th), -cos(th));
        // Mostly one slant per half, only a little of the lid's curve.
        let sway = motion * 0.16 * sin(u.time * 1.6 - s * 2.2 + select(1.7, 0.0, upper));
        let ang = sign(s) * 0.62 + th * 0.45 + sway;
        let dir = vec2(sin(ang), -cos(ang));
        let len = 0.15 * len_k * (0.6 + 0.4 * cos(abs(s) * 1.5707963));
        let a = center + n * (radius + 0.012);
        let di = sd_segment(qm, a, a + dir * len) - w;
        if (di < d) {
            d = di;
            rnd = hash21(vec2(f32(i) + select(13.0, 0.0, upper), seed));
        }
    }
    return vec3(smoothstep(px, -px, d), 0.0, rnd);
}

// Drips: ink running off the lid in thin streaks that end in a drop, like
// tears. Uneven in length and spacing. With motion, each streak slowly
// grows, its drop breaks off and falls, and it starts again. Meant for the
// lower lid; on the upper one they rise instead.
fn drips(q: vec2<f32>, px: f32, length_k: f32, seed: f32, upper: bool, motion: f32) -> vec3<f32> {
    // Work as if on the lower lid, hanging down (+y).
    let qm = select(q, vec2(q.x, -q.y), upper);
    if (qm.y < 0.0) { return vec3(0.0); }
    // The lid's arc (see sd_almond, scaled by 1.16), seen from below.
    let hl = select(0.44, 0.62, upper);
    let kl = (1.0 - hl * hl) / (2.0 * hl);
    let radius = (kl + hl) * 1.16;
    var d = 1e9;
    var k_out = 0.0;
    var rnd = 0.0;
    for (var i = 0; i < 14; i++) {
        let side = select(17.0, 0.0, upper);
        let r = hash21(vec2(f32(i) + side, seed));
        let r2 = hash21(vec2(f32(i) + side + 5.3, seed + 1.7));
        // Some places stay dry.
        if (r2 < 0.22) { continue; }
        // Nearly corner to corner.
        let x = mix(-0.93, 0.93, (f32(i) + 0.5) / 14.0) + (r - 0.5) * 0.05;
        let y0 = sqrt(max(radius * radius - x * x, 0.0)) - kl * 1.16 - 0.012;
        let full = length_k * (0.1 + 0.2 * r2) * (1.0 - 0.65 * x * x);
        // Grow until the drop breaks off, then pull back as smoothly to where
        // it started, so the cycle has no jump; fully grown without motion.
        let p = fract(u.time * motion * (0.05 + 0.05 * r) + r * 3.1);
        let brk = 0.72;
        let grow = select(
            1.0,
            select(1.0 - smoothstep(brk, 1.0, p), smoothstep(0.0, brk, p), p < brk),
            motion > 0.001,
        );
        let len = full * (0.35 + 0.65 * grow);
        let tip = vec2(x, y0 + len);
        let bulb = 0.022 + 0.018 * r2 * length_k;
        // Streak: thick at the lid, thin before the drop.
        let rel = qm - vec2(x, y0);
        let t = clamp(rel.y / max(len, 1e-3), 0.0, 1.0);
        let stem = length(vec2(rel.x, rel.y - t * len)) - mix(0.024, 0.006, pow(t, 0.7));
        // The drop swells as the streak grows.
        let drop_r = bulb * (0.6 + 0.4 * grow);
        let db = length(qm - tip - vec2(0.0, drop_r * 0.6)) - drop_r;
        var di = smin(stem, db, 0.03);
        // After it breaks off, the full drop falls from where it hung and
        // shrinks away, while the one still on the streak starts small again.
        if (motion > 0.001 && p > brk) {
            let f = (p - brk) / (1.0 - brk);
            let fall = vec2(x, y0 + full + bulb * 0.6 + f * f * 0.5);
            di = min(di, length(qm - fall) - bulb * (1.0 - f));
        }
        if (di < d) {
            d = di;
            k_out = clamp(rel.y / max(len + 2.0 * drop_r, 1e-3), 0.0, 1.0) * 0.5;
            rnd = fract(r * 7.31 + r2);
        }
    }
    return vec3(smoothstep(px, -px, d), k_out, rnd);
}

fn lash_side(style: f32, q: vec2<f32>, outer: f32, px: f32, length_k: f32, seed: f32, upper: bool, motion: f32) -> vec3<f32> {
    if (style > 3.5) { return drips(q, px, length_k, seed, upper, motion); }
    if (style > 2.5) { return modern_lashes(q, px, length_k, seed, upper, motion); }
    if (style > 1.5) { return thorns(q, outer, px, length_k, seed, upper, motion); }
    if (style > 0.5) { return fine_lashes(q, outer, px, length_k, seed, upper, motion); }
    return vec3(0.0);
}

fn shade_eye(in: VOut, px_world: f32) -> vec4<f32> {
    let size = in.p0.x;
    let q = in.local / size;
    let px = px_world / size;
    let open = clamp(in.p0.y, 0.0, 1.0);
    // Iris centre in eye units (the look direction times look_range).
    let ic = in.p0.zw;
    // Packed with the pupil: lash motion in hundredths, above 4.
    let lash_motion = floor(in.p1.x / 4.0) / 100.0;
    let pupil = in.p1.x - floor(in.p1.x / 4.0) * 4.0;
    // Packed with the text flag: the share of accented lashes in thousandths.
    let lash_accent = floor(in.p1.y / 2.0) / 1000.0;
    // Lettering replaces the pupil (drawn as separate KIND_GLYPH strokes).
    let has_text = in.p1.y - floor(in.p1.y / 2.0) * 2.0 > 0.5;

    // Lid skin around the opening, and lashes around it.
    let outer = sd_almond(q / 1.16, 0.62, 0.44) * 1.16;
    // Unpack the lid styles and lengths (see EyeRt::emit).
    // Packed above the styles: how often accents move, in tenths of a second.
    let shuffle = floor(in.p1.z / 64.0 + 0.001) / 10.0;
    let styles = in.p1.z - floor(in.p1.z / 64.0 + 0.001) * 64.0;
    let style_bottom = floor(styles / 8.0 + 0.01);
    let style_top = styles - style_bottom * 8.0;
    let len_top = floor(in.p1.w) / 1000.0;
    let len_bottom = fract(in.p1.w) * 4.0;
    let lt = lash_side(style_top, q, outer, px, len_top, in.seed, true, lash_motion);
    let lb = lash_side(style_bottom, q, outer, px, len_bottom, in.seed, false, lash_motion);
    let top_wins = lt.x >= lb.x;
    let lash = max(lt.x, lb.x);
    let lash_k = select(lb.y, lt.y, top_wins);
    // Some lashes, picked at random, carry the accent colour. With shuffle,
    // each lash draws again every `shuffle` seconds, at its own moment, and
    // fades between the two.
    let lash_r = select(lb.z, lt.z, top_wins);
    var lash_hot = step(lash_r, lash_accent);
    if (shuffle > 0.0) {
        let ph = u.time / shuffle + lash_r * 13.7;
        let cyc = floor(ph);
        let now = step(hash21(vec2(lash_r * 91.3, cyc)), lash_accent);
        let next = step(hash21(vec2(lash_r * 91.3, cyc + 1.0)), lash_accent);
        lash_hot = mix(now, next, smoothstep(0.75, 1.0, fract(ph)));
    }
    lash_hot *= step(0.0001, lash_accent);

    let soft = max(px, in.style.x / size);
    let cov_skin = coverage(outer, soft);
    if (cov_skin <= 0.001 && lash <= 0.001) { discard; }

    // Opening shrinks toward a line just below center when the lids close.
    let oy = max(open, 0.025);
    let qo = vec2(q.x, (q.y - 0.07 * (1.0 - open)) / oy);
    let d_open = sd_almond(qo, 0.46, 0.33) * oy;
    let in_open = coverage(d_open, px);

    // --- skin: contour engraving that follows the lid shape.
    let skin_light = clamp(0.75 - smoothstep(0.0, 0.12, -outer) * 0.0 - smoothstep(0.16, 0.0, d_open) * 0.45
        + (0.5 - q.y) * 0.15, 0.0, 1.0);
    var skin_ink = hatch(skin_light, d_open * size * 0.8, (q.x + q.y) * size);
    let crease = sd_almond(q / 1.04, 0.62, 0.9) * 1.04;
    skin_ink = max(skin_ink, smoothstep(0.012 + px, 0.012 - px, abs(crease + 0.07)) * step(q.y, -0.05) * step(abs(q.x), 0.85));

    // --- eyeball.
    let ball = q / vec2(1.0, 0.95);
    let z = sqrt(max(1.0 - dot(ball, ball) * 0.85, 0.0));
    var ball_light = clamp(dot(normalize(vec3(ball * 0.9, z)), normalize(LIGHT)) * 0.9 + 0.35, 0.0, 1.0);
    // The upper lid shades the top of the eyeball.
    ball_light *= mix(0.35, 1.0, smoothstep(0.0, 0.22, -d_open + max(q.y, 0.0) * 0.6));
    var ball_ink = hatch(ball_light, (q.y - z * 0.2) * size, (q.x - q.y) * size);
    var ball_paper = ball_light;
    var iris_m = 0.0;

    let ir = 0.36;
    let iq = q - ic;
    let ri = length(iq) / ir;
    if (ri < 1.06) {
        let a = atan2(iq.y, iq.x);
        let fib = fbm(vec2(a * 9.0, ri * 2.5) + in.seed);
        var iris_light = 0.3 + 0.35 * fib + 0.2 * smoothstep(0.55, 0.4, abs(ri - 0.62));
        iris_light *= mix(1.0, 0.45, smoothstep(0.8, 0.98, ri));
        iris_light *= mix(0.5, 1.0, smoothstep(-0.05, 0.25, -d_open + max(q.y, 0.0)));
        g_aa = px / ir * 40.0 * 1.5 / (2.0 * PI);
        var radial = lines(a / (2.0 * PI) * 110.0 + fib * 1.5, 0.75 - iris_light * 0.7);
        if (has_text) {
            // A lighter, quieter field behind the lettering so it reads.
            let field = smoothstep(0.9, 0.6, ri);
            radial *= 1.0 - field * 0.75;
            iris_light = mix(iris_light, 0.85, field * 0.7);
        }
        var iris_ink = max(radial, smoothstep(0.93, 0.99, ri));
        if (!has_text) {
            // Collarette: a wavy ring around the pupil.
            let pr = mix(0.12, 0.7, pupil);
            let col_r = min(pr + 0.13, 0.9) + 0.03 * sin(a * 14.0 + in.seed * 5.0);
            iris_ink = max(iris_ink, smoothstep(0.03, 0.0, abs(ri - col_r)) * 0.8);
            iris_ink = max(iris_ink, smoothstep(pr + 0.02, pr - 0.02, ri));
        }
        let m = smoothstep(1.0 + px / ir, 1.0 - px / ir, ri);
        ball_ink = mix(ball_ink, iris_ink, m);
        ball_paper = mix(ball_paper, iris_light, m);
        iris_m = m;
        // Reflections of the lantern.
        let hl = length(q - ic - vec2(-0.1, -0.1)) - 0.055;
        let hl2 = length(q - ic - vec2(0.07, 0.08)) - 0.022;
        let hlc = coverage(min(hl, hl2), px);
        ball_ink = mix(ball_ink, 0.0, hlc);
        ball_paper = mix(ball_paper, 1.15, hlc);
    }

    // Lid margin: dark line along the opening, heavier on the upper lid.
    let margin_w = select(0.012, 0.026, q.y < 0.0) * oy + 0.004;
    var ink = mix(skin_ink, ball_ink, in_open);
    var tone = mix(skin_light, ball_paper, in_open);
    ink = max(ink, smoothstep(margin_w + px, margin_w - px, abs(d_open)));
    ink = max(ink, smoothstep(-0.01 - px, -0.01 + px, outer));

    var out = finish(tone, ink, cov_skin, in.style);
    out = vec4(tint(out.rgb, 0.45), out.a);
    out = vec4(tint_vivid(out.rgb * (1.0 + 0.15 * iris_m * in_open * u.accent.w), iris_m * in_open, 1.3), out.a);
    // Lashes are light strokes against the dark background.
    // Plain lashes are white, not the paper's tint. Thorns dim toward their
    // tips; accented lashes are brighter and take the theme colour.
    var lash_col = mix(vec3(1.0), u.bg.rgb, in.style.y) * (1.0 - 0.45 * lash_k);
    lash_col = mix(lash_col, tint_vivid(lash_col * 1.35, 1.0, 1.6), lash_hot);
    let la = lash * (1.0 - cov_skin) * in.style.z;
    out = vec4(out.rgb + lash_col * la, out.a + la);
    return out;
}

// --------------------------------------------------------------- glyph ----

// One ink stroke of lettering inside an eye. p0: half length, thickness, eye
// centre; p1: eye size, openness, eye rotation. Hidden under the lids.
fn shade_glyph(in: VOut, px: f32) -> vec4<f32> {
    let hl = in.p0.x;
    let th = in.p0.y;
    let d = length(vec2(max(abs(in.local.x) - hl, 0.0), in.local.y)) - th * 0.5;
    let cov = coverage(d, max(px, in.style.x));
    if (cov <= 0.001) { discard; }
    // The eye's lid opening, as in shade_eye.
    let size = in.p1.x;
    let open = clamp(in.p1.y, 0.0, 1.0);
    let ea = vec2(cos(in.p1.z), sin(in.p1.z));
    let rel = in.world - in.p0.zw;
    let q = vec2(dot(rel, ea), dot(rel, vec2(-ea.y, ea.x))) / size;
    let oy = max(open, 0.025);
    let qo = vec2(q.x, (q.y - 0.07 * (1.0 - open)) / oy);
    let d_open = sd_almond(qo, 0.46, 0.33) * oy;
    let a = cov * coverage(d_open + 0.01, px / size) * in.style.z;
    if (a <= 0.001) { discard; }
    let col = mix(u.ink.rgb, u.bg.rgb, in.style.y);
    return vec4(col * a, a);
}

// ---------------------------------------------------------------- wave ----

fn shade_wave(in: VOut, px: f32) -> vec4<f32> {
    let radius = in.p0.x;
    let width = in.p0.y;
    let fade = in.p0.z;
    let r = length(in.local);
    let behind = radius - r;
    if (behind < -px * 2.0 || behind > width) { discard; }
    let a = atan2(in.local.y, in.local.x);
    let n = max(floor(radius * 0.3), 48.0);
    let idx = (a / (2.0 * PI) + 0.5) * n;
    let cell = floor(idx);
    let len = width * (0.15 + 0.85 * pow(hash21(vec2(cell, in.seed)), 2.0));
    let k = clamp(behind / len, 0.0, 1.0);
    // Thin engraved strokes trailing the front, tapering as they fall behind.
    let sw = 0.12 * (1.0 - k) + 0.02;
    let saa = px * n / (2.0 * PI * max(r, 1.0));
    let stroke = smoothstep(sw + saa, sw - saa, abs(fract(idx) - 0.5)) * step(behind, len) * (1.0 - k);
    let front = smoothstep(px * 1.5, 0.0, abs(behind)) + smoothstep(px * 1.2, 0.0, abs(behind - 6.0)) * 0.5;
    let v = max(stroke * 0.9, front) * fade;
    if (v <= 0.002) { discard; }
    let col = tint(u.paper.rgb, 1.0);
    return vec4(col * v, v * 0.8);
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
    let fin = finish(light, ink, cov, in.style);
    return vec4(tint(fin.rgb, 0.65), fin.a);
}

fn shade_ring(in: VOut, px: f32) -> vec4<f32> {
    let radius = in.p0.x;
    let ticks = in.p0.y;
    let tl = in.p0.z;
    // The ring comes as one rectangle per wedge of its band (see sim.rs).
    // Measure from the ring centre (style.xw) using the pixel position, not
    // the interpolated `world`, so neighbouring wedges agree exactly on
    // which of them owns a pixel.
    let q = (in.pos.xy - u.res * 0.5) / u.scale - in.style.xw;
    let r = length(q);
    // Every style draws only within this band around the radius.
    if (r < radius - tl * 2.6 - 2.0 * px || r > radius + tl * 0.75 + 2.0 * px) { discard; }
    let a = atan2(q.y, q.x);
    let turn = a / (2.0 * PI) + 0.5;
    let wedges = floor(in.seed / 1024.0);
    let wedge = in.seed - wedges * 1024.0;
    // Clamped: PI is a hair below pi, so turn can dip just under 0 at -pi.
    if (min(floor(clamp(turn, 0.0, 1.0) * wedges), wedges - 1.0) != wedge) { discard; }
    let idx = turn * ticks + in.p0.w;
    let style = in.p1.w;
    // Angular anti-aliasing width, in units of one tick cell.
    let aa_a = px * ticks / (2.0 * PI * max(r, 1.0));
    var v = 0.0;
    if (style < 0.5) {
        // Ticks.
        let major = step(fract(floor(idx) / 5.0), 0.01);
        let len = tl * (1.0 + major * 0.8);
        let band = smoothstep(px, -px, abs(r - (radius - len * 0.5)) - len * 0.5);
        let tick = smoothstep(0.34 + px, 0.34 - px, abs(fract(idx) - 0.5) * 2.0);
        v = band * (1.0 - tick);
        v = max(v, smoothstep(px * 1.2, 0.0, abs(r - (radius - tl * 2.6))) * 0.7);
    } else if (style < 1.5) {
        // Hoop: two lines, notches between them, a dotted line outside.
        let outer = smoothstep(px * 1.4, 0.0, abs(r - radius));
        let inner = smoothstep(px * 1.4, 0.0, abs(r - (radius - tl)));
        let between = step(abs(r - (radius - tl * 0.5)), tl * 0.5);
        let notch = smoothstep(0.05 + aa_a, 0.05 - aa_a, abs(fract(idx) - 0.5)) * between;
        let dots = smoothstep(tl * 0.09 + px, tl * 0.09 - px,
            length(vec2((fract(idx * 2.0) - 0.5) / (ticks * 2.0) * 2.0 * PI * r, r - (radius + tl * 0.6))));
        v = max(max(outer, inner), max(notch * 0.8, dots * 0.7));
    } else {
        // Beads.
        let big = step(0.5, fract(floor(idx) * 0.5));
        let br = tl * mix(0.22, 0.4, big);
        let along = (fract(idx) - 0.5) / ticks * 2.0 * PI * r;
        let d = length(vec2(along, r - radius)) - br;
        let bead = smoothstep(px, -px, d);
        // Engraved shading: a dark crescent on each bead.
        let shade = smoothstep(-br * 0.2, br * 0.6, along * 0.6 + (r - radius)) * 0.6;
        v = bead * (1.0 - shade);
        v = max(v, smoothstep(px, 0.0, abs(r - radius)) * 0.35);
    }
    // Break the ring into arcs.
    let arcs = in.p1.x;
    if (arcs > 0.5) {
        let m = sin(a * arcs + in.p1.y);
        v *= smoothstep(-0.55, -0.35, m);
    }
    let col = tint(mix(u.paper.rgb, u.bg.rgb, in.style.y), 0.9);
    let alpha = v * in.style.z * in.p1.z;
    if (alpha <= 0.001) { discard; }
    return vec4(col * alpha, alpha);
}

fn shade_glow(in: VOut) -> vec4<f32> {
    let r = length(in.local) / in.p0.x;
    let g = exp(-r * r * 4.0) * in.p0.y;
    if (g <= 0.001) { discard; }
    return vec4(tint(in.p1.rgb, 1.0) * g * in.style.z, in.p1.w * g);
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
    return vec4(tint_with(vec3(0.95, 0.96, 1.0), u.accent2.rgb, 1.0) * v, 0.0);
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
    let col = tint(mix(u.paper.rgb, u.bg.rgb, in.style.y), 1.0);
    let a = v * in.style.z;
    return vec4(col * a, a * 0.6);
}

fn shade_bg(in: VOut) -> vec4<f32> {
    let uv = in.world / vec2(960.0, 540.0);
    // One octave: the background is so dark that finer fbm octaves fall
    // below one step of 8-bit colour, and this runs on every pixel.
    let n = vnoise(in.world * 0.004 + vec2(u.time * 0.01, 0.0));
    var col = tint(u.bg.rgb * (0.7 + 0.6 * n), 1.0);
    // A faint pool of light that follows the cursor.
    let m = length(in.world - u.mouse) / 700.0;
    col += tint_with(u.paper.rgb, u.accent2.rgb, 1.0) * (0.018 + 0.03 * u.accent.w) * exp(-m * m * 3.0);
    col += tint(u.paper.rgb, 1.0) * (0.02 + 0.035 * u.accent.w) * exp(-dot(uv, uv) * 1.5);
    return vec4(col, 1.0);
}

fn shade_overlay(in: VOut) -> vec4<f32> {
    let uv = in.world / vec2(960.0, 540.0);
    let vig = clamp(dot(uv * vec2(0.8, 1.0), uv * vec2(0.8, 1.0)) * 0.45 * u.misc.x, 0.0, 0.95);
    // Grain is fixed per pixel. Grain that changes each frame shows as flicker
    // in the dark corners, where one step of 8-bit colour is a large change.
    let g = hash21(floor(in.world * u.scale)) - 0.5;
    let dark = clamp(vig + max(-g, 0.0) * u.grain * 2.0, 0.0, 1.0);
    // The vignette dims the flash too: unvignetted, it lit the dark corners
    // several times over in one frame.
    let light = max(g, 0.0) * u.grain * 0.25 + u.flash * 0.35 * (1.0 - vig) * (1.0 - vig);
    return vec4(tint_with(vec3(light), u.accent2.rgb, 0.8), dark);
}

// One fragment entry point per kind, each with its own pipeline. A single
// shader with a switch over every kind ran each fragment with the register
// budget of the heaviest kind (the eye, the skull), which made even the
// full-screen background slow on integrated GPUs. Entry names are fs_<kind>;
// render.rs keeps the same order as the KIND_ constants.

@fragment
fn fs_bg(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_bg(in);
}

@fragment
fn fs_branch(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_branch(in, px);
}

@fragment
fn fs_leaf(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_leaf(in, px);
}

@fragment
fn fs_skull(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_skull(in, px);
}

@fragment
fn fs_ring(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_ring(in, px);
}

@fragment
fn fs_glow(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_glow(in);
}

@fragment
fn fs_bolt(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_bolt(in, px);
}

@fragment
fn fs_bone(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_bone(in, px);
}

@fragment
fn fs_streak(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_streak(in, px);
}

@fragment
fn fs_overlay(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_overlay(in);
}

@fragment
fn fs_heart(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_heart(in, px);
}

@fragment
fn fs_eye(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_eye(in, px);
}

@fragment
fn fs_wave(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_wave(in, px);
}

@fragment
fn fs_glyph(in: VOut) -> @location(0) vec4<f32> {
    let px = 1.0 / u.scale;
    g_px = px;
    return shade_glyph(in, px);
}
