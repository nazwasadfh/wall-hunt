//! Runtime: expands a `Scene` into animated objects, reacts to the cursor and
//! turns everything into a list of GPU primitives each frame.

use std::f32::consts::{PI, TAU};

use glam::{vec2, Vec2};

use crate::render::*;
use crate::scene::*;

/// Cursor state in canvas coordinates.
#[derive(Clone, Copy, Debug)]
pub struct Input {
    pub mouse: Vec2,
    pub inside: bool,
    pub click: bool,
    /// Set while a terminal has focus (see `gaze.rs`).
    pub gaze: Option<Gaze>,
    /// No window has focus and the mouse has been still a while: eyes dart
    /// around as if searching for something in fear.
    pub scared: bool,
    /// A hit while music plays (see `beat.rs`), by strength from 0.01 to 1;
    /// 0 for none. An idle or frightened eye moves, as far as the hit is
    /// strong.
    pub beat: f32,
    /// How the eye moves on those hits, from `[music]` in config.toml.
    pub music: MusicFx,
}

/// How an eye that looks around moves on the hits of the music.
#[derive(Clone, Copy, Debug)]
pub struct MusicFx {
    /// Move on the hits in the frightened search, and in idle glances.
    pub scared: bool,
    pub idle: bool,
    /// How far out the weakest hit throws the eye, 0 to 1; the strongest
    /// throw it all the way.
    pub reach: f32,
    /// Share of the way back towards the middle the eye settles after a
    /// hit, as its sound fades.
    pub settle: f32,
    /// How much wider a hit of full strength kicks the pupil.
    pub pupil: f32,
    /// Seconds without a hit before the eye looks around at random again.
    pub hold: f32,
}

impl Default for MusicFx {
    fn default() -> Self {
        MusicFx { scared: true, idle: true, reach: 0.6, settle: 0.3, pupil: 0.45, hold: 4.0 }
    }
}

impl Default for Input {
    fn default() -> Self {
        Input { mouse: Vec2::ZERO, inside: false, click: false, gaze: None, scared: false, beat: 0.0, music: MusicFx::default() }
    }
}

/// Where eyes look instead of the cursor.
#[derive(Clone, Copy, Debug, Default)]
pub struct Gaze {
    /// The point to look at, in canvas coordinates (it may lie off screen).
    pub at: Vec2,
    /// Look at `at` now; false while the cursor still has the eye's attention.
    pub look: bool,
    /// How much wider the pupil gets, 0 = not at all, 1 = default.
    pub dilate: f32,
    /// A password is being typed at `at`: eyes look the other way, whether
    /// or not `look` is set.
    pub away: bool,
    /// A password cracker runs there: pupils open as wide as they go.
    pub crack: bool,
}

pub struct World {
    style: Style,
    interaction: Interaction,
    fps: u32,
    t: f32,
    grow_t0: f32,
    /// When the fold-away animation started, if it has.
    closing: Option<f32>,
    mouse: Vec2,
    mouse_s: Vec2,
    mouse_vel: Vec2,
    presence: f32,
    /// Extra pupil width while a terminal has focus, eased.
    dilate: f32,
    flash: f32,
    /// `flash` as drawn: it rises over a few frames instead of jumping in
    /// one, which in the dark corners read as a painful strobe.
    flash_s: f32,
    /// 1 right after a shockwave click, decays to 0.
    pulse: f32,
    waves: Vec<WaveRt>,
    layers: Vec<LayerRt>,
}

const WAVE_SPEED: f32 = 1150.0;

/// Length of the fold-away animation, in seconds.
pub const FOLD_TIME: f32 = 1.5;

fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}
const WAVE_LIFE: f32 = 1.5;

struct WaveRt {
    origin: Vec2,
    age: f32,
    seed: f32,
}

/// A shockwave as seen by one layer during one frame: its front moved from
/// radius `r0` to `r1`, so anything between was just hit.
#[derive(Clone, Copy)]
struct WaveHit {
    o: Vec2,
    r0: f32,
    r1: f32,
    k: f32,
}

/// Push at `p` from wave fronts that passed over it this frame (direction
/// away from the wave center, scaled by strength). Zero if nothing hit.
fn wave_push(waves: &[WaveHit], p: Vec2) -> Vec2 {
    let mut push = Vec2::ZERO;
    for w in waves {
        let d = p - w.o;
        let dist = d.length();
        if dist > w.r0 && dist <= w.r1 {
            push += d / dist.max(1.0) * w.k / (1.0 + dist / 900.0);
        }
    }
    push
}

struct LayerRt {
    depth: f32,
    blur: f32,
    fog: f32,
    off: Vec2,
    items: Vec<Item>,
}

enum Item {
    Skull(SkullRt),
    Heart(HeartRt),
    Eye(EyeRt),
    Tree(Tree),
    Ring(Ring),
    Rays(RaysRt),
    Arm(ArmRt),
    Particles(PartRt),
    Lightning(LightRt),
    Glow(Glow),
}

// ------------------------------------------------------------------ rng ----

#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn new(seed: u32) -> Self {
        Rng((seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
    fn sym(&mut self, a: f32) -> f32 {
        self.range(-a, a)
    }
}

fn dir(a: f32) -> Vec2 {
    vec2(a.cos(), a.sin())
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Critically damped-ish spring step.
fn spring(x: &mut f32, v: &mut f32, target: f32, k: f32, damp: f32, dt: f32) {
    *v += ((target - *x) * k - *v * damp) * dt;
    *x += *v * dt;
}

/// Collects instances for one layer: applies parallax offset and layer style.
struct Out<'a> {
    v: &'a mut Vec<Inst>,
    off: Vec2,
    blur: f32,
    fog: f32,
    /// How far the eye has unfolded: 0 hidden, 1 fully there.
    show: f32,
    /// Multiplies the opacity of everything pushed.
    fade: f32,
}

impl Out<'_> {
    #[allow(clippy::too_many_arguments)]
    fn push(&mut self, kind: u32, center: Vec2, axis: Vec2, half: Vec2, seed: f32, p0: [f32; 4], p1: [f32; 4], opacity: f32) {
        let c = center + self.off;
        self.v.push(Inst {
            center: c.into(),
            axis: axis.into(),
            half: half.into(),
            kind,
            seed,
            p0,
            p1,
            style: [self.blur, self.fog, opacity * self.fade, 1.0],
        });
    }

    /// A segment-shaped primitive from `a` to `b`.
    #[allow(clippy::too_many_arguments)]
    fn seg(&mut self, kind: u32, a: Vec2, b: Vec2, pad: Vec2, seed: f32, p0: [f32; 4], p1: [f32; 4], opacity: f32) {
        let d = b - a;
        let len = d.length();
        if len < 0.25 {
            return;
        }
        let axis = d / len;
        let half = vec2(len * 0.5, 0.0) + pad + Vec2::splat(self.blur + 2.0);
        self.push(kind, (a + b) * 0.5, axis, half, seed, p0, p1, opacity);
    }
}

// ---------------------------------------------------------------- skull ----

struct SkullRt {
    cfg: Skull,
    look: Vec2,
    glow: f32,
    jaw: f32,
    jaw_v: f32,
    tilt: f32,
    seed: f32,
}

impl SkullRt {
    fn center(&self, t: f32) -> Vec2 {
        vec2(self.cfg.x, self.cfg.y + self.cfg.bob * (t * 0.45).sin())
    }

    fn update(&mut self, w: &Ctx, dt: f32) {
        let c = self.center(w.t);
        let to = w.mouse - c;
        let near = w.presence * smoothstep(self.cfg.size * 4.0, self.cfg.size * 0.8, to.length());
        let goal = if w.eye_tracking && w.presence > 0.0 {
            (to / (self.cfg.size * 2.0)).clamp_length_max(1.0) * w.presence
        } else {
            vec2((w.t * 0.3).sin() * 0.5, 0.0)
        };
        let k = 1.0 - (-dt * 6.0).exp();
        self.look += (goal - self.look) * k;
        self.glow += ((self.cfg.eye_glow * (1.0 + near * 0.9)) - self.glow) * k;
        let tilt_goal = self.cfg.rotation.to_radians() + (to.x / 4000.0).clamp(-0.06, 0.06) * w.presence;
        self.tilt += (tilt_goal - self.tilt) * (1.0 - (-dt * 2.0).exp());
        if w.click && (w.click_pos - c).length() < self.cfg.size * 3.0 {
            self.jaw_v += 2.5;
        }
        let rest = 0.015 + 0.01 * (w.t * 0.9).sin().max(0.0);
        spring(&mut self.jaw, &mut self.jaw_v, rest, 120.0, 6.0, dt);
        self.jaw = self.jaw.clamp(0.0, 0.16);
    }

    fn emit(&self, o: &mut Out, t: f32) {
        let s = self.cfg.size;
        o.push(
            KIND_SKULL,
            self.center(t),
            dir(self.tilt),
            vec2(s * 0.82, s * (0.95 + self.jaw)) + Vec2::splat(o.blur + 2.0),
            self.seed,
            [s, self.glow, self.look.x, self.look.y],
            [self.jaw, 0.0, 0.0, 0.0],
            1.0,
        );
    }
}

// ---------------------------------------------------------------- heart ----

struct HeartRt {
    cfg: Heart,
    phase: f32,
    rate: f32,
    kick: f32,
    seed: f32,
}

fn bump(x: f32, c: f32, w: f32) -> f32 {
    let t = (x - c) / w;
    (-t * t).exp()
}

impl HeartRt {
    fn update(&mut self, w: &Ctx, dt: f32) {
        let c = vec2(self.cfg.x, self.cfg.y);
        let near = w.presence * smoothstep(self.cfg.size * 5.0, self.cfg.size * 0.8, (w.mouse - c).length());
        let goal = self.cfg.bpm * (1.0 + near * self.cfg.excitement);
        self.rate += (goal - self.rate) * (1.0 - (-dt * 1.5).exp());
        self.phase += dt * self.rate / 60.0;
        if w.click {
            self.kick = 1.0;
        }
        self.kick *= (-dt * 3.0).exp();
    }

    fn emit(&self, o: &mut Out) {
        let f = self.phase.fract();
        // "Lub-dub": atria contract just before the two ventricle beats.
        let atria = bump(f, 0.92, 0.05) * 0.05;
        let k = self.kick;
        let vent = (bump(f, 0.04, 0.045) + 0.55 * bump(f, 0.22, 0.05)) * 0.055 + k * (k * 18.0).sin().abs() * 0.07;
        let size = self.cfg.size;
        o.push(
            KIND_HEART,
            vec2(self.cfg.x, self.cfg.y),
            dir(self.cfg.rotation.to_radians()),
            vec2(size * 0.85, size * 1.1) + Vec2::splat(o.blur + 2.0),
            self.seed,
            [size, vent, atria, 0.0],
            [0.0; 4],
            1.0,
        );
    }
}

// ------------------------------------------------------------------ eye ----

struct EyeRt {
    cfg: Eye,
    rng: Rng,
    look: Vec2,
    pupil: f32,
    next_blink: f32,
    blink_age: f32,
    /// Strokes of `pupil_text` in font units, centred, and their radius.
    text: Vec<Vec<[f32; 2]>>,
    text_radius: f32,
    /// Where the frightened search looks now, and when it jumps next.
    dart: Vec2,
    next_dart: f32,
    /// Idle glance: where the eye looks now, and when it moves on.
    glance: Vec2,
    next_glance: f32,
    /// When the last hit in the music moved the eye while it looked
    /// around, and how strong it was; None while it looks around at random.
    hit: Option<(f32, f32)>,
}

const BLINK_TIME: f32 = 0.22;
/// After a hit, the eye settles back (`MusicFx::settle`) over about this
/// many seconds, as the sound of the hit fades.
const HIT_FADE: f32 = 0.3;
/// Widest pupil, while a password cracker runs: it fills the whole iris
/// (the shader draws it at radius `mix(0.12, 0.7, pupil)`, about 1.02; the
/// iris ends at 1).
const PUPIL_FULL: f32 = 1.55;

impl EyeRt {
    fn new(cfg: Eye) -> Self {
        let mut rng = Rng::new(cfg.seed);
        let next_blink = rng.range(cfg.blink[0], cfg.blink[1].max(cfg.blink[0]));
        let (text, text_radius) = crate::font::block(&cfg.pupil_text);
        let text_radius = text_radius.max(1.0);
        EyeRt {
            cfg,
            rng,
            look: Vec2::ZERO,
            pupil: 0.6,
            next_blink,
            blink_age: BLINK_TIME,
            text,
            text_radius,
            dart: Vec2::ZERO,
            next_dart: 0.0,
            glance: Vec2::ZERO,
            next_glance: 0.0,
            hit: None,
        }
    }

    fn update(&mut self, w: &Ctx, dt: f32) {
        let c = vec2(self.cfg.x, self.cfg.y);
        let to = w.mouse - c;
        // Distance at which the eye has turned all the way, per axis.
        let reach = if self.cfg.look_reach > 0.0 {
            vec2(self.cfg.look_reach * w.half_width / 540.0, self.cfg.look_reach)
        } else {
            Vec2::splat(self.cfg.size * 2.5)
        };
        let mut idle = false;
        // Looking around: idle, or in the frightened search.
        let mut around = false;
        // A hit in the music moved the eye this frame.
        let mut kicked = false;
        let goal = if let Some(a) = w.away {
            // A password is being typed there: look the other way, as far
            // as the eye turns, and up if the terminal is right behind it.
            -(a - c).normalize_or(vec2(0.0, 1.0))
        } else if let (true, Some(g)) = (w.eye_tracking, w.gaze) {
            // A terminal: looked at straight, wherever the cursor is.
            ((g - c) / reach).clamp_length_max(1.0)
        } else if w.scared {
            // Nothing has focus: dart from one spot to the next, mostly
            // near the edge of what the eye can see, now and then a quick
            // look back close to the last one. While music plays, on its
            // hits; the random timer waits until they stop.
            around = true;
            if w.beat > 0.0 && w.music.scared {
                // A little further than idle glances: it is afraid.
                self.dart = self.beat_spot(self.dart, w.beat, (w.music.reach + 0.1).min(1.0));
                self.next_dart = w.t + w.music.hold;
                self.hit = Some((w.t, w.beat));
                kicked = true;
            } else if w.t >= self.next_dart {
                self.hit = None;
                let a = self.rng.range(0.0, TAU);
                let r = self.rng.range(0.55, 1.0);
                let next = dir(a) * r;
                self.dart = if self.rng.f() < 0.25 {
                    (self.dart + vec2(self.rng.sym(0.35), self.rng.sym(0.35))).clamp_length_max(1.0)
                } else {
                    next
                };
                self.next_dart = w.t + self.rng.range(0.12, 0.6);
            }
            self.dart
        } else if w.eye_tracking && w.presence > 0.01 {
            (to / reach).clamp_length_max(1.0) * w.presence
        } else {
            // Idle: quick glances at random spots, held for a random
            // while; now and then back to the middle. While music plays,
            // on its hits instead; the random timer waits until they stop.
            idle = true;
            around = true;
            if w.beat > 0.0 && w.music.idle {
                self.glance = self.beat_spot(self.glance, w.beat, w.music.reach);
                self.next_glance = w.t + w.music.hold;
                self.hit = Some((w.t, w.beat));
                kicked = true;
            } else if w.t >= self.next_glance {
                self.hit = None;
                self.glance = if self.rng.f() < 0.2 {
                    Vec2::ZERO
                } else {
                    vec2(self.rng.sym(0.8), self.rng.sym(0.6)).clamp_length_max(1.0)
                };
                self.next_glance = w.t + self.rng.range(0.4, 3.5);
            }
            self.glance
        };
        // On a hit in the music: thrown out at once, then settling back a
        // little as the sound fades, so hits to the same side still show.
        let hit = self.hit.filter(|_| around);
        let goal = match hit {
            Some((t0, _)) => goal * (1.0 - w.music.settle * (1.0 - (-(w.t - t0) / HIT_FADE).exp())),
            None => goal,
        };
        // Saccade-like: fast but not instant; frightened ones and idle
        // glances snap, and hits in the music at once: most of the way in
        // the first frame at 30 fps.
        let speed = if hit.is_some() {
            50.0
        } else if w.scared && w.away.is_none() {
            28.0
        } else if idle {
            20.0
        } else {
            9.0
        };
        self.look += (goal - self.look) * (1.0 - (-dt * speed).exp());

        // The cursor is a lantern: the closer it is, the narrower the pupil.
        // Reacts across most of the screen, strongest close to the eye.
        let near = w.presence * smoothstep(self.cfg.size * 6.0, self.cfg.size * 0.4, to.length()).powf(0.8);
        let near = if w.gaze.is_some() { 0.0 } else { near };
        // A focused terminal widens it: the eye is reading.
        let wide = self.cfg.pupil_max.clamp(0.1, 1.0);
        let pupil_goal = wide - near * (wide - 0.1) + w.dilate * 0.3;
        // Fear widens it too, and it trembles.
        let pupil_goal = if w.scared { pupil_goal + 0.3 + 0.06 * (w.t * 23.0).sin() } else { pupil_goal };
        // A password cracker at work: the pupil opens all the way, fast,
        // whatever the cursor and the settings say.
        let (pupil_goal, rate) = if w.crack { (pupil_goal.max(PUPIL_FULL), 8.0) } else { (pupil_goal, 3.0) };
        self.pupil += (pupil_goal - self.pupil) * (1.0 - (-dt * rate).exp());
        // A hit in the music, while looking around, kicks it wider.
        if kicked {
            self.pupil = (self.pupil + w.music.pupil * w.beat).min(PUPIL_FULL);
        }

        self.blink_age += dt;
        if w.t >= self.next_blink {
            self.blink_age = 0.0;
            self.next_blink = w.t + self.rng.range(self.cfg.blink[0], self.cfg.blink[1].max(self.cfg.blink[0]));
        }
        if w.click {
            self.blink_age = 0.0;
            self.pupil = 0.0;
        }
    }

    /// Where to look after a hit of strength `s` (0 to 1) in the music:
    /// the other side from `from`, always far enough to see, `reach` of the
    /// way out and, the stronger the hit, up to all the way.
    fn beat_spot(&mut self, from: Vec2, s: f32, reach: f32) -> Vec2 {
        let side = if from.x > 0.0 { -1.0 } else { 1.0 };
        let far = (reach + (1.0 - reach) * s) * self.rng.range(0.92, 1.0);
        vec2(side * far, self.rng.sym(0.35)).clamp_length_max(1.0)
    }

    /// Iris centre in eye units.
    fn iris(&self) -> Vec2 {
        self.look * Vec2::from(self.cfg.look_range)
    }

    fn emit(&self, o: &mut Out) {
        let show = o.show;
        if show <= 0.001 {
            return;
        }
        let b = (self.blink_age / BLINK_TIME).clamp(0.0, 1.0);
        // The lids part only once the eye has mostly grown in.
        let open = (1.0 - (PI * b).sin().max(0.0).powf(0.6)) * smoothstep(0.45, 0.9, show);
        // Overshoots on the way in and out: a hard pop rather than a fade.
        let size = self.cfg.size * (0.45 + 0.55 * show + 0.22 * (PI * show).sin());
        let ((top, top_len), (bottom, bottom_len)) = self.cfg.lash_sides();
        let code = |l: Lash| match l {
            Lash::None => 0.0,
            Lash::Fine => 1.0,
            Lash::Thorns => 2.0,
            Lash::Modern => 3.0,
            Lash::Drips => 4.0,
        };
        // Packed for the shader: style codes top + 8 * bottom, and lengths
        // as top in thousandths plus bottom / 4 in the fraction.
        let styles = code(top)
            + 8.0 * code(bottom)
            // How often accents move, in tenths of a second, above the styles.
            + 64.0 * (self.cfg.lash_accent_shuffle.clamp(0.0, 600.0) * 10.0).round();
        let (top_len, bottom_len) = (top_len.min(4.0), bottom_len.min(3.9));
        let lengths = (top_len * 1000.0).round() + bottom_len / 4.0;
        // Room for the lashes: thorns and modern ones reach far off the lid.
        let half_h = [
            0.85,
            match top {
                Lash::Thorns | Lash::Modern => 0.8 + 0.42 * top_len,
                Lash::Drips => 1.4 + 0.3 * top_len,
                _ => 0.0,
            },
            match bottom {
                Lash::None => 0.0,
                // A falling drop goes far below the lid.
                Lash::Drips => 1.25 + 0.3 * bottom_len,
                _ => 0.6 + 0.3 * bottom_len,
            },
        ]
        .into_iter()
        .fold(0.0f32, f32::max);
        o.push(
            KIND_EYE,
            vec2(self.cfg.x, self.cfg.y),
            dir(self.cfg.rotation.to_radians()),
            vec2(size * 1.3, size * half_h) + Vec2::splat(o.blur + 2.0),
            self.cfg.seed as f32 * 0.37,
            [size, open, self.iris().x, self.iris().y],
            [
                // Lash motion in hundredths, packed above the pupil (< 4).
                self.pupil.clamp(0.0, 3.9) + 4.0 * (self.cfg.lash_motion.clamp(0.0, 10.0) * 100.0).round(),
                // Accented share in thousandths, packed above the text flag.
                if self.text.is_empty() { 0.0 } else { 1.0 }
                    + 2.0 * (self.cfg.lash_accent.clamp(0.0, 1.0) * 1000.0).round(),
                styles,
                lengths,
            ],
            smoothstep(0.0, 0.3, show),
        );
        self.emit_text(o, open, size);
    }

    /// Lettering in place of the pupil: ink strokes that follow the iris and
    /// breathe with the pupil. The shader hides them under the lids.
    fn emit_text(&self, o: &mut Out, open: f32, size: f32) {
        if self.text.is_empty() {
            return;
        }
        let rot = self.cfg.rotation.to_radians();
        let axis = dir(rot);
        let perp = vec2(-axis.y, axis.x);
        let eye_c = vec2(self.cfg.x, self.cfg.y) + o.off;
        // Iris centre in eye units, as in the shader.
        let ic = self.iris();
        let ir = 0.36;
        let breathe = 0.85 + 0.23 * self.pupil.clamp(0.0, PUPIL_FULL);
        let k = ir * 0.72 * self.cfg.text_scale * breathe / self.text_radius * size;
        let th = (1.15 * k).max(1.2);
        let to_world = |p: [f32; 2]| {
            let l = ic * size + vec2(p[0], -p[1]) * k;
            vec2(self.cfg.x, self.cfg.y) + axis * l.x + perp * l.y
        };
        for stroke in &self.text {
            for w in stroke.windows(2) {
                let (a, b) = (to_world(w[0]), to_world(w[1]));
                let d = b - a;
                let len = d.length();
                let ax = if len > 1e-4 { d / len } else { axis };
                o.push(
                    KIND_GLYPH,
                    (a + b) * 0.5,
                    ax,
                    vec2(len * 0.5 + th, th) + Vec2::splat(o.blur + 1.5),
                    0.0,
                    [len * 0.5, th, eye_c.x, eye_c.y],
                    [size, open, rot, 0.0],
                    1.0,
                );
            }
        }
    }
}

// ----------------------------------------------------------------- tree ----

struct Seg {
    parent: Option<usize>,
    root_angle: f32,
    root_off: f32,
    rel: f32,
    len: f32,
    r0: f32,
    r1: f32,
    birth: f32,
    dur: f32,
    level: u32,
    /// sin and cos of the sway phase and of 2.3 times it, so the sway
    /// needs no sine per segment per frame.
    phase: [f32; 4],
    bend: f32,
    bend_v: f32,
    start: Vec2,
    end: Vec2,
    angle: f32,
    /// `dir(angle)`, kept for the leaves on this segment.
    dir: Vec2,
    vis: f32,
    /// Growth order: 0 at the trunk base, near 1 at the last tips.
    order: f32,
}

struct Leaf {
    seg: usize,
    t: f32,
    rel: f32,
    size: f32,
    curl: f32,
    side: f32,
    seed: f32,
    bend: f32,
    bend_v: f32,
    /// After being torn off by a shockwave the leaf regrows from this time.
    gone_until: f32,
}

/// A leaf torn off a branch, tumbling down.
struct Falling {
    pos: Vec2,
    vel: Vec2,
    rot: f32,
    rotv: f32,
    size: f32,
    curl: f32,
    side: f32,
    seed: f32,
}

struct Tree {
    cfg: Branches,
    segs: Vec<Seg>,
    leaves: Vec<Leaf>,
    falling: Vec<Falling>,
    rng: Rng,
}

struct TreeGen<'a> {
    cfg: &'a Branches,
    root_off: f32,
    rng: Rng,
    segs: Vec<Seg>,
    leaves: Vec<Leaf>,
}

impl TreeGen<'_> {
    #[allow(clippy::too_many_arguments)]
    fn limb(&mut self, parent: Option<usize>, root_angle: f32, rel: f32, length: f32, thick: f32, level: u32, path: f32) {
        let cfg = self.cfg;
        // Shorter segments, so limbs can curve instead of zigzag.
        let n = ((length / 70.0) as usize).clamp(3, 9);
        let seg_len = length / n as f32;
        let gnarl = cfg.gnarl.to_radians();
        // Each limb bends steadily one way (like a branch reaching for light),
        // with smaller random kinks on top.
        let curve = self.rng.sym(gnarl * 0.55) / n as f32 * 3.0;
        let kink = gnarl * 0.45;
        let mut prev = parent;
        let tip = thick * self.rng.range(0.5, 0.72);
        for i in 0..n {
            let a = i as f32 / n as f32;
            let b = (i + 1) as f32 / n as f32;
            // Taper faster near the tip than near the base.
            let taper = |x: f32| thick + (tip - thick) * x.powf(1.4);
            let (r0, r1) = (taper(a), taper(b));
            let rel_i = if i == 0 { rel } else { curve + self.rng.sym(kink) * self.rng.f() };
            let birth = path + seg_len * i as f32;
            let idx = self.segs.len();
            self.segs.push(Seg {
                parent: prev,
                root_angle,
                root_off: self.root_off,
                rel: rel_i,
                len: seg_len * self.rng.range(0.75, 1.25),
                r0,
                r1,
                birth,
                dur: seg_len,
                level,
                phase: {
                    let ph = self.rng.range(0.0, TAU);
                    [ph.sin(), ph.cos(), (ph * 2.3).sin(), (ph * 2.3).cos()]
                },
                bend: 0.0,
                bend_v: 0.0,
                start: Vec2::ZERO,
                end: Vec2::ZERO,
                angle: 0.0,
                dir: Vec2::X,
                vis: 0.0,
                order: 0.0,
            });

            let leafy = level + 1 >= cfg.depth || thick < 7.0;
            if leafy && cfg.leaf_density > 0.0 {
                // Leaves come in uneven clusters, not one per segment.
                let mut count = cfg.leaf_density * seg_len / 48.0 * self.rng.range(0.4, 1.6);
                while count > 0.0 {
                    if count < 1.0 && self.rng.f() > count {
                        break;
                    }
                    count -= 1.0;
                    let side = if self.rng.f() < 0.5 { -1.0 } else { 1.0 };
                    self.leaves.push(Leaf {
                        seg: idx,
                        t: self.rng.range(0.15, 1.0),
                        rel: side * self.rng.range(20.0, 75.0).to_radians(),
                        size: cfg.leaf_size * self.rng.range(0.55, 1.3),
                        curl: self.rng.sym(0.9),
                        side: if self.rng.f() < 0.5 { -1.0 } else { 1.0 },
                        seed: self.rng.f(),
                        bend: 0.0,
                        bend_v: 0.0,
                        gone_until: f32::NEG_INFINITY,
                    });
                }
            }

            if i > 0 && i + 1 < n {
                // A side twig partway along the limb.
                if level < cfg.depth && length > 60.0 && self.rng.f() < 0.28 {
                    let side = if self.rng.f() < 0.5 { -1.0 } else { 1.0 };
                    let ang = side * cfg.spread.to_radians() * self.rng.range(0.7, 1.8);
                    let len = length * cfg.falloff * self.rng.range(0.25, 0.75);
                    let th = r1 * self.rng.range(0.4, 0.65);
                    self.limb(Some(idx), root_angle, ang, len, th, level + 1, birth + seg_len);
                } else if self.rng.f() < 0.06 && r1 > 2.5 {
                    // A short broken-off stub.
                    let side = if self.rng.f() < 0.5 { -1.0 } else { 1.0 };
                    let ang = side * self.rng.range(35.0, 80.0).to_radians();
                    let len = self.rng.range(8.0, 22.0) + r1;
                    self.limb(Some(idx), root_angle, ang, len, r1 * 0.45, cfg.depth + 1, birth + seg_len);
                }
            }
            prev = Some(idx);
        }
        // Fork at the tip. Some limbs simply end.
        let ends = level > 0 && self.rng.f() < 0.12;
        if level < cfg.depth && !ends && length * cfg.falloff > 25.0 && tip > 1.2 {
            let spread = cfg.spread.to_radians();
            let forks = if self.rng.f() < 0.22 { 3 } else { 2 };
            // One leader carries on almost straight and long; the others
            // split off wider and shorter. Which side they go is random.
            let flip = if self.rng.f() < 0.5 { -1.0 } else { 1.0 };
            for k in 0..forks {
                let (ang, len_k, th_k) = if k == 0 {
                    (flip * self.rng.range(0.05, 0.45) * spread, self.rng.range(0.85, 1.15), self.rng.range(0.85, 0.98))
                } else {
                    let side = if k == 1 { -flip } else { flip };
                    (side * self.rng.range(0.8, 1.9) * spread, self.rng.range(0.45, 0.85), self.rng.range(0.55, 0.8))
                };
                let len = length * cfg.falloff * len_k;
                self.limb(prev, root_angle, ang, len, tip * th_k, level + 1, path + length);
            }
        }
    }
}

/// How much of a branch part with growth order `order` (0 at the trunk, 1
/// at the last tip) is left at fold progress `fold`: tips go first.
fn fold_keep(fold: f32, order: f32) -> f32 {
    if fold <= 0.0 {
        return 1.0;
    }
    const W: f32 = 0.3;
    (((1.0 - fold) * (1.0 + W) - order) / W).clamp(0.0, 1.0)
}

impl Tree {
    fn new(cfg: Branches) -> Self {
        let mut g = TreeGen { cfg: &cfg, root_off: 0.0, rng: Rng::new(cfg.seed), segs: Vec::new(), leaves: Vec::new() };
        for root in &cfg.roots {
            let a = root.angle.to_radians();
            g.root_off = root.offset;
            g.limb(None, a, 0.0, root.length, root.thickness, 0, 0.0);
        }
        let (mut segs, leaves) = (g.segs, g.leaves);
        // Convert path lengths into seconds so growth speed is constant.
        let max_path = segs.iter().map(|s| s.birth + s.dur).fold(1.0f32, f32::max);
        for s in &mut segs {
            s.order = s.birth / max_path;
            s.birth = cfg.grow_delay + s.birth / max_path * cfg.grow_time;
            s.dur = (s.dur / max_path * cfg.grow_time).max(1e-3);
        }
        let rng = Rng::new(cfg.seed ^ 0x5eed);
        Tree { cfg, segs, leaves, falling: Vec::new(), rng }
    }

    fn update(&mut self, w: &Ctx, m: Vec2, dt: f32) {
        let tg = w.t - w.grow_t0;
        let origin = vec2(self.cfg.x, self.cfg.y);
        let sway = self.cfg.sway.to_radians();
        let radius = w.repel_radius;
        // sin(a + b) = sin a cos b + cos a sin b, with b the segment's phase.
        let (s1, c1) = (w.t * 0.7).sin_cos();
        let (s2, c2) = (w.t * 1.9).sin_cos();
        for i in 0..self.segs.len() {
            let (base_angle, start) = match self.segs[i].parent {
                Some(p) => (self.segs[p].angle, self.segs[p].end),
                None => {
                    let s = &self.segs[i];
                    (s.root_angle, origin + dir(s.root_angle) * s.root_off)
                }
            };
            let s = &mut self.segs[i];
            let lv = s.level as f32;
            let [ps, pc, ps2, pc2] = s.phase;
            let wave = (s1 * pc + c1 * ps) * 0.7 + (s2 * pc2 + c2 * ps2) * 0.3;
            s.angle = base_angle + s.rel + sway * wave * (0.25 + lv * 0.3) + s.bend;
            s.start = start;
            let g = ((tg - s.birth) / s.dur).clamp(0.0, 1.0).min(fold_keep(w.fold, s.order));
            s.vis = s.len * g;
            s.dir = dir(s.angle);
            s.end = start + s.dir * s.vis;

            // Push away from the cursor.
            let mut target = 0.0;
            if w.presence > 0.0 && radius > 0.0 && s.vis > 0.0 {
                let d = s.end - m;
                let dist = d.length();
                if dist < radius {
                    let f = (1.0 - dist / radius).powi(2) * w.repel_strength * w.presence;
                    let perp = s.dir.perp();
                    let sign = perp.dot(d).signum();
                    target = sign * f * 0.45 / (1.0 + s.r0 * 0.06);
                }
            }
            spring(&mut s.bend, &mut s.bend_v, target, 40.0, 7.0, dt);
        }
        for l in &mut self.leaves {
            let s = &self.segs[l.seg];
            let at = s.start + s.dir * s.vis * l.t;
            let mut target = 0.0;
            if w.presence > 0.0 && radius > 0.0 {
                let d = at - m;
                let dist = d.length();
                if dist < radius * 0.8 {
                    let f = (1.0 - dist / (radius * 0.8)).powi(2) * w.repel_strength * w.presence;
                    target = dir(s.angle + l.rel).perp().dot(d).signum() * f * 0.9;
                }
            }
            let push = wave_push(w.waves, at);
            if push != Vec2::ZERO && w.t >= l.gone_until {
                let k = push.length();
                if self.rng.f() < 0.45 * k {
                    // Torn off: becomes a falling leaf and regrows later.
                    self.falling.push(Falling {
                        pos: at,
                        vel: push / k * self.rng.range(60.0, 160.0) * k * w.wave_force + vec2(0.0, -20.0),
                        rot: s.angle + l.rel,
                        rotv: self.rng.sym(6.0),
                        size: l.size,
                        curl: l.curl,
                        side: l.side,
                        seed: l.seed,
                    });
                    l.gone_until = w.t + self.rng.range(4.0, 9.0);
                }
            }
            spring(&mut l.bend, &mut l.bend_v, target, 60.0, 6.0, dt);
        }
        let (drag, spin_drag) = ((-dt * 1.4).exp(), (-dt * 0.5).exp());
        for f in &mut self.falling {
            f.vel.y += 160.0 * dt;
            f.vel *= drag;
            f.vel.x += (w.t * 2.0 + f.seed * 30.0).sin() * 40.0 * dt;
            f.pos += f.vel * dt;
            f.rot += f.rotv * dt;
            f.rotv *= spin_drag;
        }
        self.falling.retain(|f| f.pos.y < 700.0 && f.pos.x.abs() < w.half_width + 200.0);
    }

    fn emit(&self, o: &mut Out, w: &World) {
        let tg = w.t - w.grow_t0;
        for (i, s) in self.segs.iter().enumerate() {
            if s.vis < 0.5 {
                continue;
            }
            let g = s.vis / s.len;
            let r1 = s.r0 + (s.r1 - s.r0) * g;
            let rmax = s.r0.max(r1);
            o.seg(KIND_BRANCH, s.start, s.end, vec2(rmax, rmax), i as f32 * 0.137, [s.vis, s.r0, r1, 0.0], [0.0; 4], 1.0);
        }
        for l in &self.leaves {
            let s = &self.segs[l.seg];
            let born = s.birth + s.dur * l.t;
            let g = smoothstep(0.0, 0.9, tg - born)
                * smoothstep(0.0, 1.5, w.t - l.gone_until)
                * fold_keep(w.fold_trees(), s.order + 0.15 * l.t + 0.1);
            if g <= 0.0 {
                continue;
            }
            let at = s.start + s.dir * s.vis * l.t;
            let flutter = (w.t * (1.3 + l.seed) + l.seed * 40.0).sin() * 0.08;
            let a = s.angle + l.rel + flutter + l.bend;
            let len = l.size * g;
            let wid = len * 0.42;
            let d = dir(a);
            let center = at + d * len * 0.62;
            let half = vec2(len * 0.72, wid * 0.5 + len * l.curl.abs() * 0.1 + 2.0) + Vec2::splat(o.blur + 2.0);
            o.push(KIND_LEAF, center, d, half, l.seed, [len, wid, l.curl, l.side], [0.0; 4], 1.0);
        }
        for f in &self.falling {
            let len = f.size;
            let wid = len * 0.42 * (0.35 + 0.65 * (f.rot * 1.3).cos().abs());
            let half = vec2(len * 0.75, len * 0.4) + Vec2::splat(o.blur + 2.0);
            o.push(KIND_LEAF, f.pos, dir(f.rot), half, f.seed, [len, wid, f.curl, f.side], [0.0; 4], 1.0);
        }
    }
}

// ----------------------------------------------------------------- rays ----

struct RayDef {
    angle: f32,
    rate: f32,
    phase: f32,
    len: f32,
    width: f32,
}

struct RaysRt {
    cfg: Rays,
    rays: Vec<RayDef>,
    boost: f32,
}

impl RaysRt {
    fn new(cfg: Rays) -> Self {
        let mut r = Rng::new(cfg.seed);
        let rays = (0..cfg.count)
            .map(|_| RayDef {
                angle: r.range(0.0, TAU),
                rate: r.range(0.5, 1.5),
                phase: r.f(),
                len: r.range(40.0, 260.0),
                width: r.range(0.6, 3.0),
            })
            .collect();
        RaysRt { cfg, rays, boost: 0.0 }
    }

    fn emit(&self, o: &mut Out, t: f32) {
        let c = vec2(self.cfg.x, self.cfg.y);
        for ray in &self.rays {
            let f = (t * self.cfg.speed * ray.rate * (1.0 + self.boost) + ray.phase).fract();
            let r = self.cfg.inner + (self.cfg.outer - self.cfg.inner) * f.powf(1.6);
            let d = dir(ray.angle);
            let len = ray.len * (0.4 + f * 1.2);
            let center = c + d * r;
            let inten = (PI * f).sin();
            o.push(
                KIND_STREAK,
                center,
                d,
                vec2(len * 0.5 + 3.0, ray.width + 3.0 + o.blur),
                0.0,
                [len, ray.width, inten, 0.0],
                [0.0; 4],
                self.cfg.opacity,
            );
        }
    }
}

// ------------------------------------------------------------------ arm ----

struct ArmRt {
    cfg: Arm,
    target: Vec2,
    grip: f32,
    kick: Vec2,
    kick_v: Vec2,
}

impl ArmRt {
    fn new(cfg: Arm) -> Self {
        let target = vec2(cfg.x, cfg.y) + dir(cfg.angle.to_radians()) * cfg.length * 0.75;
        ArmRt { cfg, target, grip: 0.0, kick: Vec2::ZERO, kick_v: Vec2::ZERO }
    }

    fn update(&mut self, w: &Ctx, m: Vec2, dt: f32) {
        let s = vec2(self.cfg.x, self.cfg.y);
        let len = self.cfg.length;
        let rest = s
            + dir(self.cfg.angle.to_radians()) * len * 0.72
            + vec2((w.t * 0.5 + self.cfg.x).sin(), (w.t * 0.37 + self.cfg.y).cos()) * len * 0.05;
        let prox = w.presence * smoothstep(len * 1.7, len * 0.7, (m - s).length());
        let mut goal = rest.lerp(m, (self.cfg.reach * prox).clamp(0.0, 1.0));
        let d = goal - s;
        goal = s + d.clamp_length(len * 0.35, len * 0.97);
        self.target += (goal - self.target) * (1.0 - (-dt * 2.5).exp());
        let grip_goal = prox * smoothstep(len * 0.5, len * 0.05, (m - self.target).length()).max(prox * 0.4);
        self.grip += (grip_goal - self.grip) * (1.0 - (-dt * 4.0).exp());
        // Flinch from shockwaves: the hand is knocked back and clenches.
        let push = wave_push(w.waves, self.target + self.kick);
        if push != Vec2::ZERO {
            self.kick_v += push * 350.0 * w.wave_force;
            self.grip = 1.0;
        }
        self.kick_v += (-self.kick * 55.0 - self.kick_v * 7.0) * dt;
        self.kick += self.kick_v * dt;
    }

    fn emit(&self, o: &mut Out, t: f32) {
        let s = vec2(self.cfg.x, self.cfg.y);
        let l1 = self.cfg.length * 0.5;
        let l2 = l1;
        let th = self.cfg.thickness;
        let wr = self.target + self.kick;
        let to = wr - s;
        let d = to.length().max(1.0);
        let cos_a = ((l1 * l1 + d * d - l2 * l2) / (2.0 * l1 * d)).clamp(-1.0, 1.0);
        let flip = if self.cfg.flip { -1.0 } else { 1.0 };
        let sh = to.y.atan2(to.x) + cos_a.acos() * flip;
        let e = s + dir(sh) * l1;

        let bone = |o: &mut Out, a: Vec2, b: Vec2, r: f32, seed: f32| {
            let knob = r * 0.75;
            o.seg(KIND_BONE, a, b, vec2(knob + 2.0, r.max(knob) * 1.8 + 2.0), seed, [(b - a).length(), r, knob, 0.0], [0.0; 4], 1.0);
        };
        bone(o, s, e, th * 0.5, 1.0);
        let fd = (wr - e).normalize_or_zero();
        let fp = fd.perp();
        bone(o, e + fp * th * 0.22, wr + fp * th * 0.28, th * 0.26, 2.0);
        bone(o, e - fp * th * 0.22, wr - fp * th * 0.2, th * 0.22, 3.0);

        // Hand: four fingers plus a thumb, curling with grip.
        let ha = fd.y.atan2(fd.x);
        let hl = self.cfg.length;
        for i in 0..4 {
            let k = i as f32 - 1.5;
            let a0 = ha + k * 0.16;
            let base = wr + fp * k * th * 0.42;
            let mc_end = base + dir(a0) * hl * 0.1;
            bone(o, base, mc_end, th * 0.2, 10.0 + i as f32);
            let curl = (0.22 + self.grip * 0.55 + (t * 1.3 + i as f32).sin() * 0.05) * flip;
            let mut p = mc_end;
            let mut a = a0;
            for (j, fl) in [0.07, 0.05, 0.038].iter().enumerate() {
                a += curl;
                let q = p + dir(a) * hl * fl * (1.0 - (k.abs() - 0.5) * 0.12);
                bone(o, p, q, th * (0.18 - j as f32 * 0.025), 20.0 + i as f32 * 3.0 + j as f32);
                p = q;
            }
        }
        let ta = ha - 0.9 * flip;
        let tb = wr - fp * th * 0.9 * flip;
        let mut p = tb;
        let mut a = ta;
        for (j, fl) in [0.08, 0.06, 0.045].iter().enumerate() {
            let q = p + dir(a) * hl * fl;
            bone(o, p, q, th * (0.21 - j as f32 * 0.03), 40.0 + j as f32);
            p = q;
            a += (0.35 + self.grip * 0.4) * flip;
        }
    }
}

// ------------------------------------------------------------ particles ----

struct Particle {
    pos: Vec2,
    vel: Vec2,
    rot: f32,
    rotv: f32,
    size: f32,
    z: f32,
    seed: f32,
}

struct PartRt {
    cfg: Particles,
    ps: Vec<Particle>,
    rng: Rng,
}

impl PartRt {
    fn new(cfg: Particles) -> Self {
        let mut rng = Rng::new(cfg.seed);
        let ps = (0..cfg.count)
            .map(|_| Particle {
                pos: vec2(rng.sym(1100.0), rng.sym(560.0)),
                vel: Vec2::ZERO,
                rot: rng.range(0.0, TAU),
                rotv: rng.sym(1.5),
                size: cfg.size * rng.range(0.6, 1.3),
                z: rng.range(0.6, 1.3),
                seed: rng.f(),
            })
            .collect();
        PartRt { cfg, ps, rng }
    }

    fn update(&mut self, w: &Ctx, m: Vec2, dt: f32) {
        let hw = w.half_width + 80.0;
        let ease = 1.0 - (-dt * 0.8).exp();
        for p in &mut self.ps {
            let goal = vec2(
                self.cfg.wind + (w.t * 0.8 + p.seed * 20.0).sin() * 25.0,
                self.cfg.speed * p.z,
            );
            p.vel += (goal - p.vel) * ease;
            if w.gusts && w.presence > 0.0 {
                let d = (p.pos - m).length();
                if d < 260.0 {
                    p.vel += w.mouse_vel * (1.0 - d / 260.0) * dt * 3.0 * w.presence;
                }
            }
            p.vel += wave_push(w.waves, p.pos) * 160.0 * w.wave_force;
            p.vel = p.vel.clamp_length_max(900.0);
            p.pos += p.vel * dt;
            p.rot += (p.rotv + p.vel.x * 0.004) * dt;
            if p.pos.y > 600.0 {
                p.pos = vec2(self.rng.sym(hw), -600.0);
            }
            if p.pos.y < -620.0 {
                p.pos.y = 600.0;
            }
            if p.pos.x > hw {
                p.pos.x = -hw;
            } else if p.pos.x < -hw {
                p.pos.x = hw;
            }
        }
    }

    fn emit(&self, o: &mut Out) {
        for p in &self.ps {
            let s = p.size * p.z;
            match self.cfg.kind {
                ParticleKind::Leaves => {
                    let curl = (p.rot * 1.7).sin() * 0.8;
                    // Fake 3D tumbling by squashing the width.
                    let wid = s * 0.42 * (0.35 + 0.65 * (p.rot * 1.3).cos().abs());
                    o.push(KIND_LEAF, p.pos, dir(p.rot), vec2(s * 0.75, s * 0.4) + Vec2::splat(o.blur + 2.0), p.seed, [s, wid, curl, 1.0], [0.0; 4], 1.0);
                }
                ParticleKind::Ash => {
                    let r = s * 0.5;
                    o.push(KIND_GLOW, p.pos, Vec2::X, Vec2::splat(r), p.seed, [r, 0.55, 0.0, 0.0], [0.85, 0.83, 0.8, 0.0], 1.0);
                }
            }
        }
    }
}

// ------------------------------------------------------------ lightning ----

struct Bolt {
    segs: Vec<(Vec2, Vec2, f32)>,
    age: f32,
    life: f32,
}

struct LightRt {
    cfg: Lightning,
    rng: Rng,
    next: f32,
    bolts: Vec<Bolt>,
}

impl LightRt {
    fn new(cfg: Lightning) -> Self {
        let mut rng = Rng::new(cfg.seed);
        let next = if cfg.interval[1] > 0.0 { rng.range(cfg.interval[0], cfg.interval[1]) * 0.5 } else { f32::INFINITY };
        LightRt { cfg, rng, next, bolts: Vec::new() }
    }

    fn path(rng: &mut Rng, a: Vec2, b: Vec2, levels: u32, rough: f32) -> Vec<Vec2> {
        let mut pts = vec![a, b];
        let mut amp = (b - a).length() * rough;
        for _ in 0..levels {
            let mut next = Vec::with_capacity(pts.len() * 2);
            for w in pts.windows(2) {
                let (p, q) = (w[0], w[1]);
                let n = (q - p).perp().normalize_or_zero();
                next.push(p);
                next.push((p + q) * 0.5 + n * rng.sym(amp));
            }
            next.push(*pts.last().unwrap());
            pts = next;
            amp *= 0.52;
        }
        pts
    }

    fn strike(&mut self, from: Vec2, to: Vec2) {
        let th = self.cfg.thickness;
        let main = Self::path(&mut self.rng, from, to, 7, 0.18);
        let mut segs: Vec<(Vec2, Vec2, f32)> = main.windows(2).map(|w| (w[0], w[1], th)).collect();
        let forks = 2 + (self.rng.f() * 3.0) as usize;
        for _ in 0..forks {
            let i = (self.rng.range(0.15, 0.8) * main.len() as f32) as usize;
            let a = main[i];
            let d = (to - from).normalize_or_zero();
            let fd = dir(d.y.atan2(d.x) + self.rng.sym(0.9));
            let b = a + fd * (to - from).length() * self.rng.range(0.15, 0.35);
            let fp = Self::path(&mut self.rng, a, b, 5, 0.22);
            segs.extend(fp.windows(2).map(|w| (w[0], w[1], th * 0.5)));
        }
        self.bolts.push(Bolt { segs, age: 0.0, life: 0.55 });
    }

    /// Returns flash strength if a strike started.
    fn update(&mut self, w: &Ctx, m: Vec2, dt: f32, click: bool) -> f32 {
        let mut flash = 0.0;
        if click {
            let from = vec2(m.x + self.rng.sym(220.0), -620.0);
            self.strike(from, m);
            flash = self.cfg.flash;
        }
        if w.t >= self.next {
            let c = self.cfg;
            let to = vec2(c.x + self.rng.sym(c.spread * 0.4), c.y + self.rng.sym(120.0));
            let from = vec2(c.x + self.rng.sym(c.spread), -620.0);
            self.strike(from, to);
            flash = c.flash;
            self.next = w.t + self.rng.range(c.interval[0], c.interval[1].max(c.interval[0]));
        }
        for b in &mut self.bolts {
            b.age += dt;
        }
        self.bolts.retain(|b| b.age < b.life);
        flash
    }

    fn emit(&self, o: &mut Out) {
        for b in &self.bolts {
            let k = b.age / b.life;
            // A smooth second stroke instead of on/off flicker: switching the
            // bolt every few frames strobed and hurt to look at.
            let restrike = 0.5 * (-((b.age - 0.16) / 0.05).powi(2)).exp();
            let inten = ((1.0 - k).powf(1.5) + restrike).min(1.3);
            for &(a, c, th) in &b.segs {
                o.seg(KIND_BOLT, a, c, Vec2::splat(th * 6.0), 0.0, [(c - a).length(), th, inten, 0.0], [0.0; 4], 1.0);
            }
        }
    }
}

// ---------------------------------------------------------------- world ----

/// Read-only frame context handed to items while the world is borrowed mutably.
struct Ctx<'a> {
    /// Progress of the fold-away animation for trees, 0 to 1.
    fold: f32,
    waves: &'a [WaveHit],
    t: f32,
    grow_t0: f32,
    mouse: Vec2,
    mouse_vel: Vec2,
    presence: f32,
    /// Point eyes look at instead of the cursor, in this layer's coordinates.
    gaze: Option<Vec2>,
    dilate: f32,
    /// Point eyes look away from (a password prompt), in this layer's
    /// coordinates.
    away: Option<Vec2>,
    /// A password cracker runs in the focused terminal.
    crack: bool,
    /// Nothing has focus and the mouse is still: frightened search.
    scared: bool,
    /// A hit in the music, by strength; 0 for none.
    beat: f32,
    music: MusicFx,
    click: bool,
    click_pos: Vec2,
    eye_tracking: bool,
    gusts: bool,
    repel_radius: f32,
    repel_strength: f32,
    wave_force: f32,
    half_width: f32,
}

impl World {
    pub fn new(scene: Scene) -> Self {
        let mut layers: Vec<LayerRt> = scene
            .layers
            .into_iter()
            .map(|l| LayerRt {
                depth: l.depth,
                blur: l.blur,
                fog: l.fog,
                off: Vec2::ZERO,
                items: l
                    .elements
                    .into_iter()
                    .enumerate()
                    .map(|(i, e)| match e {
                        Element::Skull(c) => Item::Skull(SkullRt {
                            look: Vec2::ZERO,
                            glow: c.eye_glow,
                            jaw: 0.02,
                            jaw_v: 0.0,
                            tilt: c.rotation.to_radians(),
                            seed: i as f32 * 0.31,
                            cfg: c,
                        }),
                        Element::Heart(c) => Item::Heart(HeartRt {
                            rate: c.bpm,
                            phase: 0.0,
                            kick: 0.0,
                            seed: i as f32 * 0.29,
                            cfg: c,
                        }),
                        Element::Eye(c) => Item::Eye(EyeRt::new(c)),
                        Element::Branches(c) => Item::Tree(Tree::new(c)),
                        Element::Ring(c) => Item::Ring(c),
                        Element::Rays(c) => Item::Rays(RaysRt::new(c)),
                        Element::Arm(c) => Item::Arm(ArmRt::new(c)),
                        Element::Particles(c) => Item::Particles(PartRt::new(c)),
                        Element::Lightning(c) => Item::Lightning(LightRt::new(c)),
                        Element::Glow(c) => Item::Glow(c),
                    })
                    .collect(),
            })
            .collect();
        layers.sort_by(|a, b| a.depth.total_cmp(&b.depth));
        World {
            style: scene.style,
            interaction: scene.interaction,
            fps: scene.meta.fps.clamp(1, 240),
            t: 0.0,
            grow_t0: 0.0,
            closing: None,
            mouse: Vec2::ZERO,
            mouse_s: Vec2::ZERO,
            mouse_vel: Vec2::ZERO,
            presence: 0.0,
            dilate: 0.0,
            flash: 0.0,
            flash_s: 0.0,
            pulse: 0.0,
            waves: Vec::new(),
            layers,
        }
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    /// Start folding the scene away. See `closed`.
    pub fn close(&mut self) {
        self.closing.get_or_insert(self.t);
    }

    /// True once the fold-away animation has finished.
    pub fn closed(&self) -> bool {
        self.fold() >= 1.0
    }

    /// Progress of the fold-away animation, 0 to 1.
    fn fold(&self) -> f32 {
        self.closing.map_or(0.0, |c| ((self.t - c) / FOLD_TIME).clamp(0.0, 1.0))
    }

    /// Trees pull back first, during the first two thirds of the fold.
    fn fold_trees(&self) -> f32 {
        (self.fold() / 0.65).min(1.0)
    }

    /// The eye: opens and grows on start, closes and shrinks on fold.
    fn eye_show(&self) -> f32 {
        // Snaps open fast and shuts fast.
        let opening = ease((self.t - 0.15) / 0.45);
        let closing = ease((self.fold() - 0.35) / 0.25);
        opening * (1.0 - closing)
    }

    /// Ring `i` (counted from the first in the scene) swings out after the
    /// eye opens and collapses into it on fold.
    fn ring_show(&self, i: usize) -> f32 {
        let opening = ease((self.t - 0.4 - 0.1 * i as f32) / 0.6);
        let closing = ease((self.fold() - 0.15 - 0.04 * i as f32) / 0.35);
        opening * (1.0 - closing)
    }

    /// Everything else (glow, dust, light) fades in and out with the scene.
    fn ambient_show(&self) -> f32 {
        ease(self.t / 1.8) * (1.0 - ease((self.fold() - 0.2) / 0.8))
    }

    pub fn regrow(&mut self) {
        self.grow_t0 = self.t;
    }

    pub fn update(&mut self, dt: f32, input: Input, aspect: f32) {
        let dt = dt.clamp(0.0, 0.1);
        self.t += dt;
        if input.inside {
            if dt > 0.0 {
                let v = (input.mouse - self.mouse) / dt;
                self.mouse_vel += (v - self.mouse_vel) * (1.0 - (-dt * 12.0).exp());
            }
            self.mouse = input.mouse;
        } else {
            self.mouse_vel *= (-dt * 6.0).exp();
        }
        let p_goal = if input.inside { 1.0 } else { 0.0 };
        self.presence += (p_goal - self.presence) * (1.0 - (-dt * 3.0).exp());
        self.mouse_s += (self.mouse * self.presence - self.mouse_s) * (1.0 - (-dt * 2.5).exp());
        let d_goal = input.gaze.map_or(0.0, |g| g.dilate.max(0.0));
        self.dilate += (d_goal - self.dilate) * (1.0 - (-dt * 2.0).exp());
        self.flash *= (-dt * 9.0).exp();

        let click = input.click;
        if click && self.interaction.click == ClickAction::Regrow {
            self.regrow();
        }
        let lightning_click = click && self.interaction.click == ClickAction::Lightning;
        self.pulse *= (-dt * 2.5).exp();
        for w in &mut self.waves {
            w.age += dt;
        }
        self.waves.retain(|w| w.age < WAVE_LIFE);
        if click && self.interaction.click == ClickAction::Shockwave {
            let seed = self.t.fract() * 31.0;
            self.waves.push(WaveRt { origin: self.mouse, age: 0.0, seed });
            self.pulse = 1.0;
            self.flash = self.flash.max(0.05);
        }
        let mut strike_done = false;
        let mut flash = 0.0f32;

        let it = &self.interaction;
        let ctx = Ctx {
            fold: self.fold_trees(),
            waves: &[],
            t: self.t,
            grow_t0: self.grow_t0,
            mouse: self.mouse,
            mouse_vel: self.mouse_vel,
            presence: self.presence,
            gaze: input.gaze.filter(|g| g.look).map(|g| g.at),
            dilate: self.dilate,
            away: input.gaze.filter(|g| g.away).map(|g| g.at),
            crack: input.gaze.is_some_and(|g| g.crack),
            scared: input.scared,
            beat: input.beat,
            music: input.music,
            click,
            click_pos: self.mouse,
            eye_tracking: it.eye_tracking,
            gusts: it.gusts,
            repel_radius: it.repel_radius,
            repel_strength: it.repel_strength,
            wave_force: it.wave_force.max(0.0),
            half_width: 540.0 * aspect,
        };
        for layer in &mut self.layers {
            let drift = vec2((self.t * 0.13).sin(), (self.t * 0.11).cos()) * 5.0;
            layer.off = (-self.mouse_s / 960.0 * it.parallax + drift) * layer.depth;
            // Cursor position as seen inside this (shifted) layer.
            let m = self.mouse - layer.off;
            let hits: Vec<WaveHit> = self
                .waves
                .iter()
                .map(|w| WaveHit {
                    o: w.origin - layer.off,
                    r0: (w.age - dt).max(0.0) * WAVE_SPEED,
                    r1: w.age * WAVE_SPEED,
                    k: 1.0 - w.age / WAVE_LIFE,
                })
                .collect();
            let lctx = Ctx { mouse: m, click_pos: m, gaze: ctx.gaze.map(|g| g - layer.off), away: ctx.away.map(|a| a - layer.off), waves: &hits, ..ctx };
            for item in &mut layer.items {
                match item {
                    Item::Skull(s) => s.update(&lctx, dt),
                    Item::Heart(h) => h.update(&lctx, dt),
                    Item::Eye(e) => e.update(&lctx, dt),
                    Item::Tree(tr) => tr.update(&lctx, m, dt),
                    Item::Arm(a) => a.update(&lctx, m, dt),
                    Item::Particles(p) => p.update(&lctx, m, dt),
                    Item::Rays(r) => {
                        let goal = self.flash * 3.0 + self.pulse * 2.5;
                        r.boost += (goal - r.boost) * (1.0 - (-dt * 4.0).exp());
                    }
                    Item::Lightning(l) => {
                        let here = lightning_click && !strike_done;
                        strike_done |= here;
                        flash = flash.max(l.update(&lctx, m, dt, here));
                    }
                    Item::Ring(_) | Item::Glow(_) => {}
                }
            }
        }
        self.flash = self.flash.max(flash);
        self.flash_s += (self.flash - self.flash_s) * (1.0 - (-dt * 18.0).exp());
    }

    pub fn emit(&self, aspect: f32, out: &mut Vec<Inst>) {
        out.clear();
        let hw = 540.0 * aspect + 20.0;
        let full = |kind| Inst {
            center: [0.0, 0.0],
            axis: [1.0, 0.0],
            half: [hw, 560.0],
            kind,
            seed: 0.0,
            p0: [0.0; 4],
            p1: [0.0; 4],
            style: [0.0, 0.0, 1.0, 1.0],
        };
        out.push(full(KIND_BG));
        let mut ring_i = 0;
        for layer in &self.layers {
            let ambient = self.ambient_show();
            let mut o = Out { v: out, off: layer.off, blur: layer.blur, fog: layer.fog, show: self.eye_show(), fade: 1.0 };
            for item in &layer.items {
                o.fade = match item {
                    Item::Tree(_) | Item::Eye(_) | Item::Ring(_) => 1.0,
                    _ => ambient,
                };
                match item {
                    Item::Skull(s) => s.emit(&mut o, self.t),
                    Item::Heart(h) => h.emit(&mut o),
                    Item::Eye(e) => e.emit(&mut o),
                    Item::Tree(tr) => tr.emit(&mut o, self),
                    Item::Ring(r) => {
                        let k = self.ring_show(ring_i);
                        ring_i += 1;
                        if k <= 0.001 {
                            continue;
                        }
                        let ticks = r.ticks.max(1) as f32;
                        // Unwinds while it grows: a little extra spin early on.
                        let phase = self.t * r.speed / 360.0 * ticks + (1.0 - k) * ticks * 0.35;
                        let radius = r.radius * (0.35 + 0.65 * k);
                        let tl = r.tick_length;
                        let p0 = [radius, ticks, tl, phase];
                        let p1 = [r.arcs as f32, -self.t * r.speed.to_radians() * 0.6 - (1.0 - k) * 2.0, r.opacity * k, r.style as u32 as f32];
                        // Every ring style draws only in a band from
                        // radius - 2.6 tl to radius + 0.75 tl (see shade_ring).
                        // One square quad around the whole ring shaded mostly
                        // empty pixels, which on a weak GPU cost more than the
                        // ring itself. Instead the band is covered by `n`
                        // rectangles, one per wedge; the shader keeps each
                        // pixel only in its own wedge, so none is drawn twice.
                        let pad = 6.0;
                        let (r_in, r_out) = ((radius - tl * 2.6 - pad).max(0.0), radius + tl * 0.75 + pad);
                        let n = (r_out / 12.0).ceil().clamp(12.0, 128.0);
                        let wedge = TAU / n;
                        let r_mid = (r_in + r_out) * 0.5;
                        // Half-height also covers the sagitta of each wedge at the inner edge.
                        let half = vec2(r_out * (wedge * 0.5).tan() + 1.0, (r_out - r_in) * 0.5 + r_in * (1.0 - (wedge * 0.5).cos()) + 1.0);
                        let centre = vec2(r.x, r.y);
                        for i in 0..n as u32 {
                            // Wedge i spans turn fractions [i/n, (i+1)/n) as the
                            // shader measures them: atan2 / TAU + 0.5.
                            let ang = (i as f32 + 0.5) * wedge - PI;
                            let radial = dir(ang);
                            let axis = vec2(radial.y, -radial.x);
                            // Seed: wedge count * 1024 + wedge index, exact in f32.
                            let seed = n * 1024.0 + i as f32;
                            o.push(KIND_RING, centre + radial * r_mid, axis, half, seed, p0, p1, 1.0);
                            // The ring centre rides in the style slots that
                            // shade_ring does not read (blur and tone).
                            let c = centre + o.off;
                            let s = &mut o.v.last_mut().unwrap().style;
                            s[0] = c.x;
                            s[3] = c.y;
                        }
                    }
                    Item::Rays(r) => r.emit(&mut o, self.t),
                    Item::Arm(a) => a.emit(&mut o, self.t),
                    Item::Particles(p) => p.emit(&mut o),
                    Item::Lightning(l) => l.emit(&mut o),
                    Item::Glow(g) => {
                        let k = 1.0 + 0.25 * (self.t * TAU * g.pulse).sin();
                        o.push(
                            KIND_GLOW,
                            vec2(g.x, g.y),
                            Vec2::X,
                            Vec2::splat(g.radius),
                            0.0,
                            [g.radius, g.intensity * k, 0.0, 0.0],
                            [g.color[0], g.color[1], g.color[2], 0.0],
                            1.0,
                        );
                    }
                }
            }
        }
        for w in &self.waves {
            let r = w.age * WAVE_SPEED;
            let width = 40.0 + w.age * 60.0;
            let fade = (1.0 - w.age / WAVE_LIFE).powf(1.5);
            out.push(Inst {
                center: w.origin.into(),
                axis: [1.0, 0.0],
                half: [r + 8.0, r + 8.0],
                kind: KIND_WAVE,
                seed: w.seed,
                p0: [r, width, fade, 0.0],
                p1: [0.0; 4],
                style: [0.0, 0.0, 1.0, 1.0],
            });
        }
        out.push(full(KIND_OVERLAY));
    }

    pub fn uniforms(&self, width: u32, height: u32) -> Uniforms {
        let s = &self.style;
        let c = |v: [f32; 3]| [v[0], v[1], v[2], 1.0];
        Uniforms {
            res: [width as f32, height as f32],
            scale: height as f32 / 1080.0,
            time: self.t,
            mouse: self.mouse.into(),
            flash: self.flash_s,
            grain: s.grain,
            bg: c(s.background),
            paper: c(s.paper),
            ink: c(s.ink),
            misc: [s.vignette, s.hatch_density, 0.0, 0.0],
            accent: [0.0; 4],
            accent2: [0.0; 4],
        }
    }
}
