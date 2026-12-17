//! Music beat: while music plays, an eye that looks around (idle, or in its
//! frightened search) is thrown to the other side on every accent of the
//! music (kick, snare), the further the stronger, instead of looking around
//! at random.
//!
//! A background thread runs cava (https://github.com/karlstav/cava) with a
//! config of its own: 8 bands from 50 Hz to 10 kHz, printed as text 60 times
//! a second at a fixed gain. From them it finds the accents (kick, snare,
//! other strong hits) and how strong each one is, on a fixed scale so the
//! same sound gets the same strength all through a song; see `Hits`. Sound has to go on for a
//! second before it counts as music, so a notification does not move the
//! eye.
//!
//! cava runs only while the wallpaper draws: it is stopped when the
//! wallpaper is paused or hidden, and started again when it draws again.
//! Without cava installed, the eye looks around at random as before.
//!
//! Settings live in `$XDG_CONFIG_HOME/wall-hunt/config.toml`, section
//! `[music]`, and are read again whenever that file changes.

use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;

use crate::sim::MusicFx;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Turn the feature on or off.
    pub enabled: bool,
    /// The cava program: a name looked up in PATH, or a path.
    pub cava: String,
    /// cava's `[input] method`, such as `pipewire` or `pulse`; empty leaves
    /// cava's default.
    pub method: String,
    /// cava's `[input] source`; empty leaves cava's default (what plays on
    /// the default output).
    pub source: String,
    /// The band cava listens to, in Hz.
    pub low: u32,
    pub high: u32,
    /// Which sounds count: the accents (kick, snare) or every hit (also
    /// hi-hats, cymbals and small notes).
    pub follow: Follow,
    /// Scales the fixed bar an onset must cross to count as a hit: 1 =
    /// default, higher takes only the strongest hits.
    pub threshold: f32,
    /// How readily the bass alone makes a hit: 1 = default, higher catches
    /// softer bass notes, 0 leaves the bass to the other bands.
    pub bass: f32,
    /// Hits closer together than this many seconds are one hit. The default
    /// is the shortest that never splits one sound into two hits: at 1-2
    /// frames, a third more hits came on a pop song, many of them doubles.
    pub min_gap: f32,
    /// Move on the hits in the frightened search, and in idle glances.
    pub scared: bool,
    pub idle: bool,
    /// How far out the weakest hit throws the eye, 0 to 1.
    pub reach: f32,
    /// Share of the way back towards the middle the eye settles after a
    /// hit, 0 to 0.9.
    pub settle: f32,
    /// How much wider a hit of full strength kicks the pupil, 0 to 1.
    pub pupil: f32,
    /// Seconds without a hit before the eye looks around at random again.
    pub hold: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Follow {
    Accents,
    All,
}

impl Config {
    /// The eye's part of the settings, within sensible bounds.
    fn fx(&self) -> MusicFx {
        MusicFx {
            scared: self.scared,
            idle: self.idle,
            reach: self.reach.clamp(0.0, 1.0),
            settle: self.settle.clamp(0.0, 0.9),
            pupil: self.pupil.clamp(0.0, 1.0),
            hold: self.hold.clamp(0.5, 60.0),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let fx = MusicFx::default();
        Config {
            enabled: true,
            cava: "cava".into(),
            method: String::new(),
            source: String::new(),
            low: 50,
            high: 10000,
            follow: Follow::Accents,
            threshold: 1.0,
            bass: 1.0,
            min_gap: 0.05,
            scared: fx.scared,
            idle: fx.idle,
            reach: fx.reach,
            settle: fx.settle,
            pupil: fx.pupil,
            hold: fx.hold,
        }
    }
}

/// The config file, lenient: other sections belong to `gaze.rs`, which
/// also checks this one.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct File {
    music: Config,
}

#[derive(Default)]
struct Shared {
    /// Hits since the start, counted only while music plays, and the
    /// strength of the last one.
    beats: u64,
    strength: f32,
    /// How the eye moves on them, from the config file.
    fx: MusicFx,
    /// Last time the render loop asked: cava stops when nobody draws.
    asked: Option<Instant>,
}

pub struct Listener {
    shared: Arc<Mutex<Shared>>,
}

impl Listener {
    pub fn start(paused: Arc<AtomicBool>) -> Listener {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let s = shared.clone();
        std::thread::Builder::new()
            .name("music-beat".into())
            .spawn(move || listen_loop(&s, &paused))
            .expect("spawning the music beat thread");
        Listener { shared }
    }

    /// Hits so far, without counting as a frame drawn.
    pub fn count(&self) -> u64 {
        self.shared.lock().unwrap().beats
    }

    /// Hits so far, the strength of the last one (0 to 1), and how the eye
    /// moves on them. A change of the count since the last call is a new
    /// hit.
    pub fn beats(&self) -> (u64, f32, MusicFx) {
        let mut s = self.shared.lock().unwrap();
        s.asked = Some(Instant::now());
        (s.beats, s.strength, s.fx)
    }
}

/// How long the wallpaper may go without drawing before cava stops.
const UNUSED: Duration = Duration::from_secs(3);

fn listen_loop(shared: &Mutex<Shared>, paused: &AtomicBool) {
    let path = crate::gaze::config_path();
    let mut cfg = Config::default();
    let mut mtime: Option<SystemTime> = None;
    let mut warned = false;
    loop {
        if let Some(p) = &path {
            let m = std::fs::metadata(p).and_then(|m| m.modified()).ok();
            if m != mtime {
                mtime = m;
                cfg = m.and_then(|_| load(p)).unwrap_or_default();
                shared.lock().unwrap().fx = cfg.fx();
                warned = false;
            }
        }
        if !(cfg.enabled && wanted(shared, paused)) {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        match run_cava(&cfg, shared, paused, path.as_deref(), mtime) {
            Ok(()) => {}
            Err(e) => {
                if !warned {
                    eprintln!("wall-hunt: no music beat: {e}; the eye looks around at random");
                    warned = true;
                }
                std::thread::sleep(Duration::from_secs(10));
            }
        }
    }
}

fn load(path: &Path) -> Option<Config> {
    let text = std::fs::read_to_string(path).ok()?;
    toml::from_str::<File>(&text).ok().map(|f| f.music)
}

fn wanted(shared: &Mutex<Shared>, paused: &AtomicBool) -> bool {
    let recent = shared.lock().unwrap().asked.is_some_and(|t| t.elapsed() < UNUSED);
    recent && !paused.load(Ordering::Relaxed)
}

/// Kills cava when dropped, however the read loop ends.
struct Cava(Child);

impl Drop for Cava {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs cava until the wallpaper stops drawing, the config file changes, or
/// cava quits. Err only when cava cannot run at all.
fn run_cava(
    cfg: &Config,
    shared: &Mutex<Shared>,
    paused: &AtomicBool,
    config: Option<&Path>,
    mtime: Option<SystemTime>,
) -> Result<(), String> {
    let conf = cava_config_path();
    std::fs::write(&conf, cava_config(cfg)).map_err(|e| format!("writing {}: {e}", conf.display()))?;
    let mut cmd = Command::new(&cfg.cava);
    cmd.arg("-p").arg(&conf).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    // SAFETY: prctl is async-signal-safe. cava dies with this thread, so a
    // daemon that exits does not leave it running.
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut child = Cava(cmd.spawn().map_err(|e| format!("cannot run `{}`: {e}", cfg.cava))?);
    let out = child.0.stdout.take().expect("piped stdout");
    let started = Instant::now();
    let mut hits = Hits::new(cfg);
    let mut checked = Instant::now();
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        if let Some(strength) = hits.feed(&parse_bands(&line)) {
            let mut s = shared.lock().unwrap();
            s.beats += 1;
            s.strength = strength;
        }
        if checked.elapsed() >= Duration::from_millis(500) {
            checked = Instant::now();
            let changed = config.is_some_and(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok() != mtime);
            if changed || !wanted(shared, paused) {
                return Ok(());
            }
        }
    }
    // cava quit by itself: a bad input method or source, most likely.
    let status = child.0.wait().ok();
    if started.elapsed() < Duration::from_secs(2) {
        return Err(format!("`{}` quit at once ({})", cfg.cava, status.map_or("?".into(), |s| s.to_string())));
    }
    Ok(())
}

fn cava_config_path() -> PathBuf {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(dir).join("wall-hunt-cava.conf")
}

/// Frames per second asked of cava; the detector's time constants use it.
const RATE: f32 = 60.0;
/// Bands asked of cava.
const BANDS: usize = 8;

fn cava_config(cfg: &Config) -> String {
    let low = cfg.low.clamp(20, 1000);
    let high = cfg.high.clamp(low + 100, 20000);
    // A fixed gain, not cava's autosens: autosens keeps changing the gain
    // to fit the last few seconds, so the same sound would come out softer
    // after a loud passage. The output of the monitor that cava reads comes
    // before the volume control, so the system volume does not change it.
    let mut s = format!(
        "[general]\n\
         framerate = {RATE}\n\
         bars = {BANDS}\n\
         autosens = 0\n\
         sensitivity = {SENSITIVITY}\n\
         lower_cutoff_freq = {low}\n\
         higher_cutoff_freq = {high}\n\
         [input]\n"
    );
    if !cfg.method.is_empty() {
        s += &format!("method = {}\n", cfg.method);
    }
    if !cfg.source.is_empty() {
        s += &format!("source = {}\n", cfg.source);
    }
    s += &format!(
        "[output]\n\
         method = raw\n\
         raw_target = /dev/stdout\n\
         data_format = ascii\n\
         ascii_max_range = {RANGE}\n\
         bar_delimiter = 59\n\
         frame_delimiter = 10\n\
         channels = mono\n\
         [smoothing]\n\
         monstercat = 0\n\
         waves = 0\n\
         noise_reduction = 15\n"
    );
    s
}

/// cava's gain, in percent. A loud modern master stays well clear of the
/// top of the range with it.
const SENSITIVITY: u32 = 150;
/// cava's output range: fine steps, so that quiet bands are not coarse on
/// the log scale of `Hits`.
const RANGE: u32 = 65535;

/// Levels of one cava frame's bands, 0 to 1.
fn parse_bands(line: &str) -> Vec<f32> {
    line.split(';').filter_map(|v| v.trim().parse::<f32>().ok()).map(|v| (v / RANGE as f32).clamp(0.0, 1.0)).collect()
}

/// How much each band counts towards a hit, from the lowest (50 Hz) to the
/// highest (10 kHz), when following the accents: the kick and the snare's
/// body fully, its rattle less, hi-hats and cymbals hardly or not at all.
const ACCENTS: [f32; BANDS] = [1.0, 1.0, 1.0, 1.0, 0.6, 0.4, 0.2, 0.0];
/// Levels go on a log scale (like decibels) down to 1/LOG_K of full scale
/// (about -70 dB). On it a louder or softer song only shifts every level by
/// the same amount, so a rise, and with it a hit and its strength, is the
/// same at any loudness: a song 10 dB softer keeps over 90% of its hits.
const LOG_K: f32 = 3000.0;
/// A hit: the weighted flux on that scale rises above this (times
/// `threshold`).
const BAR: f32 = 0.03;
/// A hit's strength: how much the weighted level rose, over the frames just
/// before, mapped from this range onto 0 to 1.
const RISE_SOFT: f32 = 0.02;
const RISE_STRONG: f32 = 0.06;
/// The bass on its own: the lowest bands (50 to 190 Hz), each by itself. Low
/// notes take cava 5 to 8 frames to rise, so from one frame to the next
/// there is little to see; what counts is how far the band has climbed from
/// its last low, as the eye sees a bar jump. Above this much (divided by
/// `bass`; about 1.75 times) it is a hit.
const BASS_BANDS: usize = 2;
const BASS_BAR: f32 = 0.07;
/// A band must fall this far from its peak before it can hit again.
const BASS_FALL: f32 = 0.03;
/// Below this level (about 0.5% of full scale) a bass band is only noise.
const BASS_FLOOR: f32 = 0.35;
/// Strength of a bass hit: its climb from this range onto 0 to 1.
const BASS_RISE_SOFT: f32 = 0.05;
const BASS_RISE_STRONG: f32 = 0.15;
/// A kick often reaches the drums' ear first and the bass a moment later:
/// hits of different ears within this many frames (0.13 s) are one sound.
const SAME_SOUND: u32 = 8;
/// Frames before a hit that its rise is measured from.
const RISE_FRAMES: usize = 4;
/// Sound must go on this long to count as music (1 s).
const MUSIC_AFTER: u32 = RATE as u32;
/// A pause this long ends the music (1.5 s).
const MUSIC_GAP: u32 = (RATE * 1.5) as u32;
/// Below this level, in every band, it is silence.
const QUIET: f32 = 0.0005;

/// Hears the drums: the flux of all the bands, weighted, against a bar.
struct Drums {
    weights: [f32; BANDS],
    bar: f32,
    /// Its weighted level over the last few frames.
    levels: std::collections::VecDeque<f32>,
    /// Flux of the last frame.
    last: f32,
    /// The flux has fallen since the last hit.
    armed: bool,
}

impl Drums {
    /// Takes a frame's bands on the log scale, and the previous frame's. A
    /// hit gives its strength.
    fn feed(&mut self, log: &[f32], prev: &[f32]) -> Option<f32> {
        let total = self.weights.iter().take(log.len()).sum::<f32>().max(1e-6);
        let level = log.iter().zip(self.weights).map(|(l, w)| l * w).sum::<f32>() / total;
        let flux = if prev.len() == log.len() {
            log.iter().zip(prev).zip(self.weights).map(|((b, p), w)| (b - p).max(0.0) * w).sum::<f32>() / total
        } else {
            0.0
        };
        let before = self.levels.iter().copied().fold(f32::INFINITY, f32::min);
        if self.levels.len() == RISE_FRAMES {
            self.levels.pop_front();
        }
        self.levels.push_back(level);
        if flux < self.last {
            self.armed = true;
        }
        self.last = flux;
        let rise = if before.is_finite() { level - before } else { 0.0 };
        (self.armed && flux > self.bar).then(|| ((rise - RISE_SOFT) / (RISE_STRONG - RISE_SOFT)).clamp(0.0, 1.0))
    }
}

/// Follows one bass band up from its lows and down from its peaks.
struct BassBand {
    bar: f32,
    /// Climbing since a hit, until it falls from its peak.
    up: bool,
    /// The peak while `up`, else the low.
    turn: f32,
}

impl BassBand {
    fn feed(&mut self, level: f32) -> Option<f32> {
        if self.up {
            self.turn = self.turn.max(level);
            if level < self.turn - BASS_FALL {
                self.up = false;
                self.turn = level;
            }
            return None;
        }
        self.turn = self.turn.min(level);
        let climb = level - self.turn;
        if climb <= self.bar || level <= BASS_FLOOR {
            return None;
        }
        self.up = true;
        self.turn = level;
        Some(((climb - BASS_RISE_SOFT) / (BASS_RISE_STRONG - BASS_RISE_SOFT)).clamp(0.0, 1.0))
    }
}

/// Finds the accents of the music in cava's frames (one frame at `RATE`),
/// and how strong each is.
///
/// Every measure is absolute: nothing depends on how loud the last few
/// seconds were, so the same sound gets the same strength all through a
/// song, before a loud passage and after it. (A different song can differ:
/// its mix is its own.)
///
/// The bands go on a log scale (see `LOG_K`). Two ears listen. The drums'
/// takes the spectral flux: how much the bands rose since the last frame,
/// weighed by `ACCENTS` towards the kick and snare (or every band alike,
/// with `follow = "all"`). The bass's takes how far each of the lowest
/// bands climbed from its last low (see `BASS_BAR`). A hit is the first
/// frame where either crosses its bar, so the kick, the snare, bass notes
/// and other strong accents count, and hi-hats, small notes and held notes
/// do not. Firing as it crosses, not at its peak, gains time. Hits come as
/// unevenly as they do in the music: no tempo is imposed. A hit's strength
/// is how much the level rose to it, the larger of the two ears.
struct Hits {
    drums: Drums,
    /// Empty when `bass` is 0.
    bass: Vec<BassBand>,
    /// Frames between hits, at least.
    min_gap: u32,
    /// The previous frame's bands on the log scale.
    prev: Vec<f32>,
    /// Frames since the last hit, and whether the bass alone gave it.
    since: u32,
    by_bass: bool,
    /// Frames of sound so far, and of silence since it last sounded.
    sound: u32,
    quiet: u32,
}

impl Hits {
    fn new(cfg: &Config) -> Self {
        let min_gap = (cfg.min_gap.clamp(0.05, 2.0) * RATE).round() as u32;
        let threshold = cfg.threshold.clamp(0.3, 3.0);
        let weights = match cfg.follow {
            Follow::Accents => ACCENTS,
            Follow::All => [1.0; BANDS],
        };
        let bass = if cfg.bass > 0.0 { BASS_BANDS } else { 0 };
        let bass_bar = BASS_BAR * threshold / cfg.bass.clamp(0.1, 3.0);
        Hits {
            drums: Drums {
                weights,
                bar: BAR * threshold,
                levels: std::collections::VecDeque::with_capacity(RISE_FRAMES + 1),
                last: 0.0,
                armed: true,
            },
            bass: (0..bass).map(|_| BassBand { bar: bass_bar, up: false, turn: f32::INFINITY }).collect(),
            min_gap,
            prev: Vec::new(),
            since: min_gap.max(SAME_SOUND),
            by_bass: false,
            sound: 0,
            quiet: 0,
        }
    }

    /// Takes the next frame's bands (0 to 1, from `parse_bands`). While
    /// music plays, a hit gives its strength, 0 to 1.
    fn feed(&mut self, bands: &[f32]) -> Option<f32> {
        self.since = self.since.saturating_add(1);
        if bands.iter().any(|&b| b > QUIET) {
            self.sound = self.sound.saturating_add(1);
            self.quiet = 0;
        } else {
            self.quiet += 1;
            if self.quiet >= MUSIC_GAP {
                self.sound = 0;
            }
        }
        let norm = 1.0 / (1.0 + LOG_K).ln();
        let log: Vec<f32> = bands.iter().map(|&b| (1.0 + LOG_K * b).ln() * norm).collect();
        let drums = self.drums.feed(&log, &self.prev);
        // Every band is fed, also after one of them hit.
        let bass = self.bass.iter_mut().zip(&log).filter_map(|(b, &l)| b.feed(l)).reduce(f32::max);
        self.prev = log;

        let strength = drums.into_iter().chain(bass).reduce(f32::max)?;
        let by_bass = drums.is_none();
        let gap = if by_bass != self.by_bass { self.min_gap.max(SAME_SOUND) } else { self.min_gap };
        if self.since < gap {
            return None;
        }
        self.drums.armed = false;
        self.since = 0;
        self.by_bass = by_bass;
        (self.sound >= MUSIC_AFTER).then_some(strength)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drum every `period` frames in the bands `at`, raising them by
    /// `gain(k)` times (1.5 is about 3.5 dB), then fading, over a steady
    /// `base` in every band.
    fn drums(frames: usize, period: usize, at: std::ops::Range<usize>, base: f32, gain: impl Fn(usize) -> f32) -> Vec<Vec<f32>> {
        let mut d = 0.0f32;
        (0..frames)
            .map(|i| {
                if i % period == 0 {
                    d = gain(i / period) - 1.0;
                }
                let v: Vec<f32> = (0..BANDS).map(|b| if at.contains(&b) { base * (1.0 + d) } else { base }).collect();
                d *= (-1.0f32 / 5.0).exp();
                v
            })
            .collect()
    }

    fn hits_with(cfg: &Config, frames: &[Vec<f32>]) -> Vec<(usize, f32)> {
        let mut h = Hits::new(cfg);
        frames.iter().enumerate().filter_map(|(i, f)| h.feed(f).map(|s| (i, s))).collect()
    }

    fn hits(frames: &[Vec<f32>]) -> Vec<(usize, f32)> {
        hits_with(&Config::default(), frames)
    }

    #[test]
    fn one_hit_per_drum_once_music_plays() {
        // 120 bpm for 10 s, a kick and then a snare: the first second only
        // counts as music.
        for at in [0..2, 2..5] {
            let h = hits(&drums(600, 30, at, 0.2, |_| 2.0));
            assert!((17..=19).contains(&h.len()), "{h:?}");
        }
    }

    #[test]
    fn hi_hats_count_only_when_following_all() {
        let hats = drums(600, 15, 6..8, 0.2, |_| 3.0);
        assert!(hits(&hats).is_empty());
        let all = hits_with(&Config { follow: Follow::All, ..Config::default() }, &hats);
        assert!(all.len() >= 30, "{} hits", all.len());
    }

    #[test]
    fn louder_drums_are_stronger() {
        // Loud, soft, loud, loud, soft ... every 13 frames.
        let gain = |k: usize| if k % 3 == 1 { 1.35 } else { 1.5 };
        let h = hits(&drums(600, 13, 0..BANDS, 0.2, gain));
        assert!(h.len() >= 38, "{} hits", h.len());
        let (strong, weak): (Vec<_>, Vec<_>) = h.iter().partition(|(i, _)| gain(i / 13) > 1.4);
        let mean = |v: &[&(usize, f32)]| v.iter().map(|(_, s)| s).sum::<f32>() / v.len() as f32;
        assert!(mean(&strong) > mean(&weak) + 0.3, "strong {} weak {}", mean(&strong), mean(&weak));
    }

    #[test]
    fn the_same_drum_keeps_its_strength_all_song() {
        // The same kick before, during and after a much louder passage
        // with a crash on every beat in the other bands.
        let mut frames = drums(600, 30, 0..2, 0.2, |_| 1.4);
        let loud = drums(300, 30, 2..BANDS, 0.6, |_| 2.5);
        for (f, l) in frames[240..540].iter_mut().zip(&loud) {
            f[2..].copy_from_slice(&l[2..]);
        }
        let kick = |h: &[(usize, f32)], from: usize, to: usize| -> Vec<f32> {
            h.iter().filter(|(i, _)| (from..to).contains(i)).map(|&(_, s)| s).collect()
        };
        let mut cfg = Config::default();
        cfg.follow = Follow::Accents;
        // Only the kick's bands count, so every hit is the kick.
        let mut h = Hits::new(&cfg);
        h.drums.weights = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let all: Vec<(usize, f32)> = frames.iter().enumerate().filter_map(|(i, f)| h.feed(f).map(|s| (i, s))).collect();
        let (before, after) = (kick(&all, 60, 240), kick(&all, 540, 600));
        assert!(!before.is_empty() && !after.is_empty(), "{all:?}");
        let first = before[0];
        assert!(before.iter().chain(&after).all(|&s| (s - first).abs() < 1e-4), "{all:?}");
    }

    #[test]
    fn a_softer_song_gives_the_same_hits() {
        // The same pattern 10 dB softer: the same hits, as strong.
        let gain = |k: usize| if k % 3 == 1 { 1.35 } else { 1.5 };
        let loud = hits(&drums(600, 13, 0..BANDS, 0.2, gain));
        let soft = hits(&drums(600, 13, 0..BANDS, 0.2 * 10f32.powf(-0.5), gain));
        assert_eq!(loud.len(), soft.len());
        for ((i, a), (j, b)) in loud.iter().zip(&soft) {
            assert_eq!(i, j);
            assert!((a - b).abs() < 0.05, "{a} vs {b}");
        }
    }

    #[test]
    fn a_slow_bass_note_is_a_hit_unless_bass_is_off() {
        // The lowest band doubles over 6 frames, as cava shows a bass note:
        // too slow for the drums' ear.
        let notes: Vec<Vec<f32>> = (0..600)
            .map(|i| {
                let k = (i % 30) as f32;
                let rise = if k < 6.0 { (k + 1.0) / 6.0 } else { (1.0 - (k - 6.0) / 15.0).max(0.0) };
                let mut v = vec![0.1; BANDS];
                v[0] = 0.1 * (1.0 + rise);
                v
            })
            .collect();
        let on = hits(&notes);
        assert!((17..=19).contains(&on.len()), "{on:?}");
        assert!(hits_with(&Config { bass: 0.0, ..Config::default() }, &notes).is_empty());
    }

    #[test]
    fn held_notes_and_silence_give_no_hits() {
        assert!(hits(&vec![vec![0.6; BANDS]; 600]).is_empty());
        assert!(hits(&vec![vec![0.0; BANDS]; 600]).is_empty());
    }

    #[test]
    fn a_short_sound_is_not_music() {
        let mut frames = vec![vec![0.0; BANDS]; 120];
        frames.extend(drums(40, 20, 0..BANDS, 0.2, |_| 2.0));
        frames.extend(vec![vec![0.0; BANDS]; 120]);
        assert!(hits(&frames).is_empty());
    }

    #[test]
    fn parses_cava_lines() {
        assert_eq!(parse_bands("0;32768;65535;"), vec![0.0, 32768.0 / 65535.0, 1.0]);
        assert!(parse_bands("").is_empty());
    }

    #[test]
    fn settings_parse_and_stay_in_bounds() {
        let f: File = toml::from_str("[music]\nfollow = \"all\"\nreach = 3.0\nsettle = -1\nhold = 0\nidle = false").unwrap();
        assert_eq!(f.music.follow, Follow::All);
        let fx = f.music.fx();
        assert_eq!((fx.reach, fx.settle, fx.hold, fx.idle, fx.scared), (1.0, 0.0, 0.5, false, true));
        assert!(toml::from_str::<File>("[music]\nfollow = \"vocals\"").is_err());
    }

}
