//! Scene description: what a `.lwall` file stores.
//!
//! The same types are read from human-editable TOML sources and from packed
//! binary `.lwall` files. Everything is procedural: a scene stores parameters
//! (seeds, shapes, timings, interaction rules), never pixels.
//!
//! Coordinates use a virtual 1920x1080 canvas with the origin in the center
//! and +y pointing down. The renderer scales it to fit the real output height.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub meta: Meta,
    #[serde(default)]
    pub style: Style,
    #[serde(default)]
    pub interaction: Interaction,
    #[serde(default, rename = "layer")]
    pub layers: Vec<Layer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    pub name: String,
    #[serde(default)]
    pub author: String,
    /// Frame rate cap. Lower values save power when running as a wallpaper.
    #[serde(default = "d_fps")]
    pub fps: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Style {
    pub background: [f32; 3],
    /// Color of the lit "paper" areas of drawn shapes.
    pub paper: [f32; 3],
    /// Color of hatching and outlines.
    pub ink: [f32; 3],
    /// Darkening toward the screen edges, 0..1.
    pub vignette: f32,
    /// Film grain strength, 0..1.
    pub grain: f32,
    /// Hatching line density multiplier.
    pub hatch_density: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Interaction {
    /// Maximum parallax offset in canvas pixels for a layer with depth 1.
    pub parallax: f32,
    /// Radius around the cursor that pushes branches and leaves away.
    pub repel_radius: f32,
    /// Strength of the push, 0..1.
    pub repel_strength: f32,
    /// What a left click does.
    pub click: ClickAction,
    /// Skull eyes follow the cursor.
    pub eye_tracking: bool,
    /// Cursor speed stirs falling particles.
    pub gusts: bool,
    /// How far a click shockwave moves things (particles, torn-off leaves,
    /// hands). Trees never move from it. 0 = only visual, 1 = default.
    pub wave_force: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ClickAction {
    None,
    /// A ring spreads from the cursor: branches shake, leaves tear off and
    /// fall, particles scatter, hands flinch, hearts beat, eyes blink.
    Shockwave,
    /// Lightning strikes at the cursor (needs a `lightning` element).
    Lightning,
    /// Grow all branches again.
    Regrow,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// 0 = far background, 1 = closest to the viewer. Drives parallax.
    #[serde(default = "d_half")]
    pub depth: f32,
    /// Edge softness in pixels, fakes depth of field.
    #[serde(default)]
    pub blur: f32,
    /// Blend toward the background color, 0..1.
    #[serde(default)]
    pub fog: f32,
    #[serde(default, rename = "element")]
    pub elements: Vec<Element>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Element {
    Skull(Skull),
    Heart(Heart),
    Eye(Eye),
    Branches(Branches),
    Ring(Ring),
    Rays(Rays),
    Arm(Arm),
    Particles(Particles),
    Lightning(Lightning),
    Glow(Glow),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Skull {
    pub x: f32,
    pub y: f32,
    /// Half height of the skull in canvas pixels.
    pub size: f32,
    pub rotation: f32,
    /// Brightness of the eye embers, 0..1.
    pub eye_glow: f32,
    /// Slow up and down drift, in pixels.
    pub bob: f32,
}

/// Engraved anatomical heart. Beats faster while the cursor is near.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Heart {
    pub x: f32,
    pub y: f32,
    /// Half height in canvas pixels.
    pub size: f32,
    pub rotation: f32,
    /// Resting heart rate.
    pub bpm: f32,
    /// How much faster it beats with the cursor right on it, 0..3.
    pub excitement: f32,
}

/// Engraved eye. Follows the cursor, blinks, narrows its pupil near the cursor.
/// The daemon can also turn it toward a focused terminal (see `gaze.rs`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Eye {
    pub seed: u32,
    pub x: f32,
    pub y: f32,
    /// Half width in canvas pixels.
    pub size: f32,
    pub rotation: f32,
    /// Seconds between blinks (min, max).
    pub blink: [f32; 2],
    /// Engraved text drawn in place of the pupil, one word per line (or
    /// one line per `\n`). Empty: a normal pupil.
    pub pupil_text: String,
    /// Size of that text relative to the space inside the iris.
    pub text_scale: f32,
    /// Draw lashes around the lids. Older, shared setting: `lash_top` and
    /// `lash_bottom` override it.
    pub lashes: bool,
    /// How they look (older, shared setting).
    pub lash_style: LashStyle,
    /// Lash length multiplier, about 0.5..1.5, for both lids unless
    /// `lash_top_length` or `lash_bottom_length` is set.
    pub lash_length: f32,
    /// Lashes on the upper lid. Unset: from `lashes` and `lash_style`.
    pub lash_top: Option<Lash>,
    /// Lashes on the lower lid. Unset: from `lashes` and `lash_style`.
    pub lash_bottom: Option<Lash>,
    pub lash_top_length: Option<f32>,
    pub lash_bottom_length: Option<f32>,
    /// Share of lashes, picked at random, drawn brighter in the accent
    /// colour: 0 none, 0.2 about every fifth, 1 all.
    pub lash_accent: f32,
    /// Seconds between changes of which lashes are accented; each lash
    /// changes at its own moment, with a fade. 0: always the same ones.
    pub lash_accent_shuffle: f32,
    /// How much the lashes sway, as in a slow breeze: 0 still, 1 default,
    /// up to about 3.
    pub lash_motion: f32,
    /// How far the iris travels (x, y), in eye half widths. The default
    /// keeps it inside the opening; larger values let it slide partly
    /// under the lids, for example [0.62, 0.3].
    pub look_range: [f32; 2],
    /// How far away (in canvas pixels, vertically) the cursor must be for
    /// the eye to turn all the way; sideways it scales with the screen's
    /// aspect. 0: 2.5 eye sizes in every direction, which turns the eye
    /// fully already a quarter screen away. 560 spreads the motion over
    /// the whole screen for an eye in the middle.
    pub look_reach: f32,
    /// Pupil size with the cursor far away, 0..1 of the iris (it narrows
    /// to 0.1 as the cursor comes close).
    pub pupil_max: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LashStyle {
    /// Many thin, soft strokes on the upper lid.
    Fine,
    /// Few sharp spikes that hook outward like claws, uneven in length, on
    /// both lids.
    Thorns,
    /// Thorns on the upper lid only.
    ThornsUp,
    /// Clean, evenly spaced straight strokes of one width with round ends,
    /// slanted outward. Symmetric, no randomness.
    Modern,
}

/// Lashes on one lid.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Lash {
    None,
    /// Thin, soft strokes.
    Fine,
    /// Sharp spikes hooking outward, uneven in length.
    Thorns,
    /// Straight strokes of one width, slanted outward.
    Modern,
    /// Ink running off the lid in streaks that end in a drop, like tears.
    /// With `lash_motion` they grow, drip and start again. Meant for the
    /// lower lid.
    Drips,
}

impl Eye {
    /// Lashes on the (upper, lower) lid, with the older shared settings
    /// filling in what `lash_top` and `lash_bottom` leave unset.
    pub fn lash_sides(&self) -> ((Lash, f32), (Lash, f32)) {
        let (top, bottom) = match (self.lashes, self.lash_style) {
            (false, _) => (Lash::None, Lash::None),
            (true, LashStyle::Fine) => (Lash::Fine, Lash::None),
            (true, LashStyle::Thorns) => (Lash::Thorns, Lash::Thorns),
            (true, LashStyle::ThornsUp) => (Lash::Thorns, Lash::None),
            (true, LashStyle::Modern) => (Lash::Modern, Lash::None),
        };
        (
            (self.lash_top.unwrap_or(top), self.lash_top_length.unwrap_or(self.lash_length).max(0.0)),
            (self.lash_bottom.unwrap_or(bottom), self.lash_bottom_length.unwrap_or(self.lash_length).max(0.0)),
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Branches {
    pub seed: u32,
    pub x: f32,
    pub y: f32,
    pub roots: Vec<Root>,
    /// Recursion depth of the branch tree.
    pub depth: u32,
    /// Angle between child branches, degrees.
    pub spread: f32,
    /// Child length relative to parent.
    pub falloff: f32,
    /// Leaves per branch segment, 0..4.
    pub leaf_density: f32,
    pub leaf_size: f32,
    /// Seconds after start before the first segment grows.
    pub grow_delay: f32,
    /// Seconds for the whole tree to grow.
    pub grow_time: f32,
    /// Wind sway amplitude, degrees.
    pub sway: f32,
    /// Random bend of segments, degrees.
    pub gnarl: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Root {
    /// Direction in degrees, 0 = right, 90 = down.
    pub angle: f32,
    pub length: f32,
    pub thickness: f32,
    /// Start offset along the direction, lets roots start behind a skull.
    #[serde(default)]
    pub offset: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ring {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub ticks: u32,
    pub tick_length: f32,
    /// Degrees per second.
    pub speed: f32,
    /// Number of arcs the ring is broken into, 0 = full ring.
    pub arcs: u32,
    pub opacity: f32,
    pub style: RingStyle,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RingStyle {
    /// Tick marks, every fifth one longer, with a thin inner circle.
    #[default]
    Ticks,
    /// Two thin concentric lines with small cross notches between them.
    Hoop,
    /// A string of beads, alternating large and small.
    Beads,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rays {
    pub seed: u32,
    pub x: f32,
    pub y: f32,
    pub count: u32,
    pub inner: f32,
    pub outer: f32,
    /// Streaks per second travelling outward.
    pub speed: f32,
    pub opacity: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Arm {
    /// Shoulder position.
    pub x: f32,
    pub y: f32,
    /// Rest direction of the arm, degrees.
    pub angle: f32,
    /// Upper arm + forearm length.
    pub length: f32,
    pub thickness: f32,
    /// 0..1, how strongly the hand reaches for the cursor.
    pub reach: f32,
    /// Mirror the elbow bend.
    pub flip: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Particles {
    pub seed: u32,
    pub kind: ParticleKind,
    pub count: u32,
    pub size: f32,
    /// Fall speed, pixels per second.
    pub speed: f32,
    /// Constant horizontal drift, pixels per second.
    pub wind: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ParticleKind {
    Leaves,
    Ash,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Lightning {
    pub seed: u32,
    /// Random ambient strikes: seconds between strikes (min, max). 0 disables.
    pub interval: [f32; 2],
    /// Strike target used by ambient strikes.
    pub x: f32,
    pub y: f32,
    pub spread: f32,
    pub thickness: f32,
    /// Screen flash strength, 0..1.
    pub flash: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Glow {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub intensity: f32,
    pub color: [f32; 3],
    /// Breathing speed, cycles per second.
    pub pulse: f32,
}

fn d_fps() -> u32 {
    60
}
fn d_half() -> f32 {
    0.5
}

impl Default for Style {
    fn default() -> Self {
        Self {
            background: [0.012, 0.012, 0.014],
            paper: [0.84, 0.82, 0.78],
            ink: [0.015, 0.015, 0.018],
            vignette: 0.55,
            grain: 0.05,
            hatch_density: 1.0,
        }
    }
}

impl Default for Interaction {
    fn default() -> Self {
        Self {
            parallax: 28.0,
            repel_radius: 220.0,
            repel_strength: 0.6,
            click: ClickAction::Shockwave,
            eye_tracking: true,
            gusts: true,
            wave_force: 1.0,
        }
    }
}

impl Default for Skull {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, size: 180.0, rotation: 0.0, eye_glow: 0.6, bob: 6.0 }
    }
}

impl Default for Heart {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, size: 200.0, rotation: 0.0, bpm: 52.0, excitement: 1.2 }
    }
}

impl Default for Eye {
    fn default() -> Self {
        Self { seed: 1, x: 0.0, y: 0.0, size: 260.0, rotation: 0.0, blink: [3.0, 8.0], pupil_text: String::new(), text_scale: 1.0, lashes: true, lash_style: LashStyle::Fine, lash_length: 1.0, lash_top: None, lash_bottom: None, lash_top_length: None, lash_bottom_length: None, lash_accent: 0.0, lash_accent_shuffle: 0.0, lash_motion: 0.0, look_range: [0.45, 0.16], look_reach: 0.0, pupil_max: 0.9 }
    }
}

impl Default for Branches {
    fn default() -> Self {
        Self {
            seed: 1,
            x: 0.0,
            y: 0.0,
            roots: Vec::new(),
            depth: 5,
            spread: 34.0,
            falloff: 0.72,
            leaf_density: 1.2,
            leaf_size: 26.0,
            grow_delay: 0.3,
            grow_time: 4.0,
            sway: 1.6,
            gnarl: 14.0,
        }
    }
}

impl Default for Ring {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            radius: 360.0,
            ticks: 120,
            tick_length: 18.0,
            speed: 4.0,
            arcs: 3,
            opacity: 0.8,
            style: RingStyle::Ticks,
        }
    }
}

impl Default for Rays {
    fn default() -> Self {
        Self { seed: 1, x: 0.0, y: 0.0, count: 90, inner: 200.0, outer: 1100.0, speed: 0.35, opacity: 0.6 }
    }
}

impl Default for Arm {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, angle: 0.0, length: 420.0, thickness: 16.0, reach: 0.5, flip: false }
    }
}

impl Default for Particles {
    fn default() -> Self {
        Self { seed: 1, kind: ParticleKind::Leaves, count: 24, size: 14.0, speed: 40.0, wind: 12.0 }
    }
}

impl Default for Lightning {
    fn default() -> Self {
        Self {
            seed: 1,
            interval: [6.0, 14.0],
            x: 0.0,
            y: 0.0,
            spread: 500.0,
            thickness: 3.0,
            flash: 0.25,
        }
    }
}

impl Default for Glow {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, radius: 300.0, intensity: 0.15, color: [0.9, 0.88, 0.85], pulse: 0.1 }
    }
}
