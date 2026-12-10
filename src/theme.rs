//! Colour accents from outside the scene: a fixed pair of colours, or the
//! current theme of the Illogical Impulse shell.

use std::path::PathBuf;
use std::time::SystemTime;

use anyhow::{bail, Result};

/// Primary and secondary accent colours, 0..1 RGB.
pub type Pair = ([f32; 3], [f32; 3]);

#[derive(Clone, Debug)]
pub enum Source {
    None,
    Fixed(Pair),
    /// Illogical Impulse: accents from the colours the shell generated, the
    /// same ones its UI and terminal use, whatever produced them.
    Ii,
}

impl Source {
    /// The accent colours, if any.
    pub fn resolve(&self) -> Option<Pair> {
        match self {
            Source::None => None,
            Source::Fixed(p) => Some(*p),
            Source::Ii => ii_accent(),
        }
    }

    /// Modification times of the files the accent comes from.
    pub fn stamp(&self) -> Vec<Option<SystemTime>> {
        match self {
            Source::Ii => [ii_config(), ii_colors()]
                .iter()
                .map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Parses `#RRGGBB` or `#RRGGBB,#RRGGBB` (the second defaults to the first).
pub fn parse_fixed(s: &str) -> Result<Pair> {
    let mut it = s.split(',');
    let a = hex(it.next().unwrap_or(""))?;
    let b = it.next().map(hex).transpose()?.unwrap_or(a);
    Ok((a, b))
}

pub fn hex(s: &str) -> Result<[f32; 3]> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("`{s}` is not a #RRGGBB colour");
    }
    let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap() as f32 / 255.0;
    Ok([v(0), v(2), v(4)])
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

fn ii_config() -> PathBuf {
    std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home().join(".config"))
        .join("illogical-impulse/config.json")
}

fn ii_colors() -> PathBuf {
    std::env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home().join(".local/state"))
        .join("quickshell/user/generated/colors.json")
}

fn ii_accent() -> Option<Pair> {
    let colors: serde_json::Value = serde_json::from_slice(&std::fs::read(ii_colors()).ok()?).ok()?;
    let get = |k: &str| colors[k].as_str().and_then(|s| hex(s).ok());
    let primary = get("primary")?;
    let secondary = get("secondary").unwrap_or(primary);
    Some((vivid(primary), vivid(secondary)))
}

/// Material You colours are pastel, made for text and UI. As an accent on an
/// engraving they look washed out, so keep the hue and push saturation and
/// brightness up. Near-greys stay grey: their hue means nothing.
fn vivid(c: [f32; 3]) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    let min = c[0].min(c[1]).min(c[2]);
    if max <= 0.0 || (max - min) / max < 0.04 {
        return c;
    }
    let s = (max - min) / max;
    let s2 = 1.0 - (1.0 - s) * 0.3;
    let v2 = max.max(0.92);
    // Rebuild from the hue: scale the colour's offset from its maximum.
    c.map(|x| v2 * (1.0 - (max - x) / (max - min) * s2))
}

/// Smoothly follows the accent, so a theme change fades in.
pub struct Fader {
    source: Source,
    stamp: Vec<Option<SystemTime>>,
    pub strength: f32,
    cur: [f32; 8],
    target: [f32; 8],
}

impl Fader {
    pub fn new(source: Source, strength: f32) -> Self {
        let mut f = Fader { stamp: source.stamp(), source, strength, cur: [0.0; 8], target: [0.0; 8] };
        f.target = f.target_now();
        f.cur = f.target;
        f
    }

    fn target_now(&self) -> [f32; 8] {
        match self.source.resolve() {
            Some((a, b)) => [a[0], a[1], a[2], self.strength, b[0], b[1], b[2], 0.0],
            // Fade the strength out but keep the last colours while it does.
            None => {
                let mut t = self.cur;
                t[3] = 0.0;
                t
            }
        }
    }

    /// Re-reads the source if its files changed. Cheap enough to call often.
    pub fn poll(&mut self) {
        let stamp = self.source.stamp();
        if stamp != self.stamp {
            self.stamp = stamp;
            self.target = self.target_now();
        }
    }

    /// Advances the fade and writes the accent into the uniforms.
    pub fn apply(&mut self, dt: f32, u: &mut crate::render::Uniforms) {
        let k = 1.0 - (-dt * 2.5).exp();
        // Colours jump when fading in from nothing, so there is no grey tween.
        if self.cur[3] < 0.01 {
            self.cur[..3].copy_from_slice(&self.target[..3]);
            self.cur[4..7].copy_from_slice(&self.target[4..7]);
        }
        for (c, t) in self.cur.iter_mut().zip(self.target) {
            *c += (t - *c) * k;
        }
        u.accent = [self.cur[0], self.cur[1], self.cur[2], self.cur[3]];
        u.accent2 = [self.cur[4], self.cur[5], self.cur[6], 0.0];
    }
}

/// Reads `--accent HEX[,HEX]`, `--accent-from-ii` and `--accent-strength`.
pub fn from_args(args: &[String]) -> Result<Fader> {
    let flag = |n: &str| args.iter().position(|a| a == n).and_then(|i| args.get(i + 1)).map(String::as_str);
    let source = if args.iter().any(|a| a == "--accent-from-ii") {
        Source::Ii
    } else if let Some(s) = flag("--accent") {
        Source::Fixed(parse_fixed(s)?)
    } else {
        Source::None
    };
    let strength = match flag("--accent-strength") {
        Some(s) => s.parse().map_err(|_| anyhow::anyhow!("--accent-strength must be a number"))?,
        None => 1.0,
    };
    Ok(Fader::new(source, strength))
}
