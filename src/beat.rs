//! Music beat: while music plays, an eye that looks around (idle, or in its
//! frightened search) is thrown to the other side on every accent of the
//! music (kick, snare), the further the stronger, instead of looking around
//! at random.
//!
//! A background thread runs cava (https://github.com/karlstav/cava) with a
//! config of its own: 8 bands from 50 Hz to 10 kHz, printed as text 60 times
//! a second. From them it finds the accents (kick, snare, other strong
//! hits) and how strong each one is, see `Hits`. Sound has to go on for a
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
    /// How much stronger than its recent average an onset must be to count
    /// as a hit: 1 = default, higher takes only the strongest hits.
    pub threshold: f32,
    /// Hits closer together than this many seconds are one hit.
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
            min_gap: 0.15,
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
    let mut s = format!(
        "[general]\n\
         framerate = {RATE}\n\
         bars = {BANDS}\n\
         autosens = 1\n\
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
    s += "[output]\n\
          method = raw\n\
          raw_target = /dev/stdout\n\
          data_format = ascii\n\
          ascii_max_range = 1000\n\
          bar_delimiter = 59\n\
          frame_delimiter = 10\n\
          channels = mono\n\
          [smoothing]\n\
          monstercat = 0\n\
          waves = 0\n\
          noise_reduction = 15\n";
    s
}

/// Levels of one cava frame's bands, 0 to 1, compressed the way the ear
/// hears loudness: a soft band rising counts nearly as much as a loud one.
/// Against real songs this catches more of the hits a listener feels than
/// cava's linear levels, and rates their strength closer to it.
fn parse_bands(line: &str) -> Vec<f32> {
    const K: f32 = 30.0;
    let norm = 1.0 / (1.0 + K).ln();
    line.split(';')
        .filter_map(|v| v.trim().parse::<f32>().ok())
        .map(|v| (1.0 + K * (v / 1000.0).clamp(0.0, 1.0)).ln() * norm)
        .collect()
}

/// How much each band counts towards a hit, from the lowest (50 Hz) to the
/// highest (10 kHz), when following the accents: the kick and the snare's
/// body fully, its rattle less, hi-hats and cymbals hardly or not at all.
const ACCENTS: [f32; BANDS] = [1.0, 1.0, 1.0, 1.0, 0.6, 0.4, 0.2, 0.0];
/// How fast the loudest recent hit, against which strength is measured,
/// is forgotten: e times in 6 s.
const PEAK_MEMORY: f32 = RATE * 6.0;
/// Sound must go on this long to count as music (1 s).
const MUSIC_AFTER: u32 = RATE as u32;
/// A pause this long ends the music (1.5 s).
const MUSIC_GAP: u32 = (RATE * 1.5) as u32;
/// Below this level, in every band, it is silence.
const QUIET: f32 = 0.02;

/// Finds the accents of the music in cava's frames (one frame at `RATE`),
/// and how strong each is.
///
/// Onset strength is the spectral flux: how much the bands rose since the
/// last frame, weighed by `ACCENTS` towards the drums (or every band alike,
/// with `follow = "all"`). A hit is the first frame it rises well above
/// twice its average over the last half second, so the kick, the snare and
/// other strong accents count, and hi-hats, small notes, held notes and a
/// steady bass line do not. Firing as it
/// crosses, not at its peak, gains a frame. Hits come as unevenly as they
/// do in the music: no tempo is imposed. Its strength is how far its flux
/// rose above that bar, against how far the strongest hit of the last few
/// seconds did.
struct Hits {
    threshold: f32,
    weights: [f32; BANDS],
    /// Frames between hits, at least.
    min_gap: u32,
    prev: Vec<f32>,
    /// Flux of the last frame, its recent average, and the strongest
    /// recent hit.
    last: f32,
    avg: f32,
    peak: f32,
    /// The flux has fallen since the last hit.
    armed: bool,
    /// Frames since the last hit.
    since: u32,
    /// Frames of sound so far, and of silence since it last sounded.
    sound: u32,
    quiet: u32,
}

impl Hits {
    fn new(cfg: &Config) -> Self {
        let min_gap = (cfg.min_gap.clamp(0.05, 2.0) * RATE).round() as u32;
        Hits {
            threshold: cfg.threshold.clamp(0.3, 3.0),
            weights: match cfg.follow {
                Follow::Accents => ACCENTS,
                Follow::All => [1.0; BANDS],
            },
            min_gap,
            prev: Vec::new(),
            last: 0.0,
            armed: true,
            avg: 0.0,
            peak: 0.05,
            since: min_gap,
            sound: 0,
            quiet: 0,
        }
    }

    /// Takes the next frame's bands. While music plays, a hit gives its
    /// strength, 0 to 1.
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
        let flux = if self.prev.len() == bands.len() {
            let total: f32 = self.weights.iter().take(bands.len()).sum();
            let rise: f32 =
                bands.iter().zip(&self.prev).zip(self.weights).map(|((b, p), w)| (b - p).max(0.0) * w).sum();
            rise / total.max(1e-6)
        } else {
            0.0
        };
        self.prev.clear();
        self.prev.extend_from_slice(bands);

        if flux < self.last {
            self.armed = true;
        }
        let bar = self.avg * (1.0 + self.threshold) + 0.02 * self.threshold;
        let hit = self.armed && flux > bar && self.since >= self.min_gap;
        let strength = hit.then(|| {
            self.armed = false;
            self.since = 0;
            let s = ((flux - bar) / (self.peak - bar).max(1e-6)).clamp(0.0, 1.0);
            self.peak = self.peak.max(flux);
            s
        });
        self.peak = (self.peak * (-1.0 / PEAK_MEMORY).exp()).max(0.05);
        // About half a second of memory.
        self.avg += (flux - self.avg) * (1.0 / (RATE * 0.5));
        self.last = flux;
        strength.filter(|_| self.sound >= MUSIC_AFTER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drum of loudness `loud(k)` every `period` frames in the bands
    /// `at`: jumps up, then decays, over a steady 0.3 in every band.
    fn drums(frames: usize, period: usize, at: std::ops::Range<usize>, loud: impl Fn(usize) -> f32) -> Vec<Vec<f32>> {
        let mut d = 0.0f32;
        (0..frames)
            .map(|i| {
                if i % period == 0 {
                    d = d.max(loud(i / period));
                }
                d *= (-1.0f32 / 6.0).exp();
                (0..BANDS).map(|b| if at.contains(&b) { 0.3 + 0.7 * d } else { 0.3 }).collect()
            })
            .collect()
    }

    fn hits(frames: &[Vec<f32>]) -> Vec<(usize, f32)> {
        let mut h = Hits::new(&Config::default());
        frames.iter().enumerate().filter_map(|(i, f)| h.feed(f).map(|s| (i, s))).collect()
    }

    #[test]
    fn one_hit_per_drum_once_music_plays() {
        // 120 bpm for 10 s, a kick and then a snare: the first second only
        // counts as music.
        for at in [0..2, 2..5] {
            let h = hits(&drums(600, 30, at, |_| 1.0));
            assert!((17..=19).contains(&h.len()), "{h:?}");
        }
    }

    #[test]
    fn hi_hats_count_only_when_following_all() {
        let hats = drums(600, 15, 7..8, |_| 1.0);
        assert!(hits(&hats).is_empty());
        let mut h = Hits::new(&Config { follow: Follow::All, ..Config::default() });
        let n = hats.iter().filter(|f| h.feed(f).is_some()).count();
        assert!(n >= 30, "{n} hits");
    }

    #[test]
    fn settings_parse_and_stay_in_bounds() {
        let f: File = toml::from_str("[music]\nfollow = \"all\"\nreach = 3.0\nsettle = -1\nhold = 0\nidle = false").unwrap();
        assert_eq!(f.music.follow, Follow::All);
        let fx = f.music.fx();
        assert_eq!((fx.reach, fx.settle, fx.hold, fx.idle, fx.scared), (1.0, 0.0, 0.5, false, true));
        assert!(toml::from_str::<File>("[music]\nfollow = \"vocals\"").is_err());
    }

    #[test]
    fn follows_uneven_hits_and_their_strength() {
        // Loud, soft, loud, loud, soft ... every 13 frames: each one is
        // a hit, and the loud ones are stronger.
        let loud = |k: usize| if k % 3 == 1 { 0.4 } else { 1.0 };
        let h = hits(&drums(600, 13, 0..BANDS, loud));
        assert!(h.len() >= 38, "{} hits", h.len());
        let (strong, weak): (Vec<_>, Vec<_>) = h.iter().skip(5).partition(|(i, _)| loud(i / 13) > 0.5);
        let mean = |v: &[&(usize, f32)]| v.iter().map(|(_, s)| s).sum::<f32>() / v.len() as f32;
        assert!(mean(&strong) > mean(&weak) + 0.3, "strong {} weak {}", mean(&strong), mean(&weak));
    }

    #[test]
    fn held_notes_and_silence_give_no_hits() {
        assert!(hits(&vec![vec![0.6; BANDS]; 600]).is_empty());
        assert!(hits(&vec![vec![0.0; BANDS]; 600]).is_empty());
    }

    #[test]
    fn a_short_sound_is_not_music() {
        let mut frames = vec![vec![0.0; BANDS]; 120];
        frames.extend(drums(40, 20, 0..BANDS, |_| 1.0));
        frames.extend(vec![vec![0.0; BANDS]; 120]);
        assert!(hits(&frames).is_empty());
    }

    #[test]
    fn parses_cava_lines() {
        let b = parse_bands("0;250;1000;");
        assert_eq!(b.len(), 3);
        assert_eq!(b[0], 0.0);
        assert!((b[2] - 1.0).abs() < 1e-6);
        // Compressed: a quarter of the level is well over a quarter loud.
        assert!(b[1] > 0.5 && b[1] < 0.7, "{b:?}");
        assert!(parse_bands("").is_empty());
    }
}
