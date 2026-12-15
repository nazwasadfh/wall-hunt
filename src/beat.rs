//! Music beat: while music plays, an eye that looks around (idle, or in its
//! frightened search) moves to a new spot on each hit of the rhythm (kick,
//! snare, clap, hi-hat) instead of at random times.
//!
//! A background thread runs cava (https://github.com/karlstav/cava) with a
//! config of its own: 8 bands from 50 Hz to 10 kHz, printed as text 60 times
//! a second. A hit is an onset: the sum of how much every band rose since
//! the last frame (spectral flux) peaks well above its recent average. So a
//! snare or a hi-hat counts as much as a kick, and a held note or a steady
//! bass line does not. Sound has to go on for a second before it counts as
//! music, so a notification does not move the eye.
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
    /// How much stronger than its recent average an onset must be to count
    /// as a hit: 1 = default, higher takes only the strongest hits.
    pub threshold: f32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            cava: "cava".into(),
            method: String::new(),
            source: String::new(),
            low: 50,
            high: 10000,
            threshold: 1.0,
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
    /// Hits since the start, counted only while music plays.
    beats: u64,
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

    /// Hits so far. A change since the last call is a new hit.
    pub fn beats(&self) -> u64 {
        let mut s = self.shared.lock().unwrap();
        s.asked = Some(Instant::now());
        s.beats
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
    let mut det = Detector::new(cfg.threshold);
    let mut checked = Instant::now();
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        if det.feed(&parse_bands(&line)) {
            shared.lock().unwrap().beats += 1;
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

/// Levels of one cava frame's bands, 0 to 1.
fn parse_bands(line: &str) -> Vec<f32> {
    line.split(';').filter_map(|v| v.trim().parse::<f32>().ok()).map(|v| v / 1000.0).collect()
}

/// Finds the hits of the rhythm in cava's frames, one frame at `RATE`.
struct Detector {
    threshold: f32,
    /// The previous frame's bands.
    prev: Vec<f32>,
    /// Onset strength of the previous frame, and its recent average.
    last: f32,
    avg: f32,
    /// The onset strength has peaked since the last hit.
    armed: bool,
    /// Frames since the last hit.
    since: u32,
    /// Frames of sound so far, and of silence since it last sounded.
    sound: u32,
    quiet: u32,
}

/// Hits closer together than this are one hit (0.2 s).
const MIN_GAP: u32 = (RATE * 0.2) as u32;
/// Sound must go on this long to count as music (1 s).
const MUSIC_AFTER: u32 = RATE as u32;
/// A pause this long ends the music (1.5 s).
const MUSIC_GAP: u32 = (RATE * 1.5) as u32;
/// Below this level, in every band, it is silence.
const QUIET: f32 = 0.02;

impl Detector {
    fn new(threshold: f32) -> Self {
        Detector {
            threshold: threshold.clamp(0.3, 3.0),
            prev: Vec::new(),
            last: 0.0,
            avg: 0.0,
            armed: false,
            since: MIN_GAP,
            sound: 0,
            quiet: 0,
        }
    }

    /// Takes the next frame's bands; true on a hit while music plays.
    fn feed(&mut self, bands: &[f32]) -> bool {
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
        // Onset strength: how much the bands rose, on average.
        let flux = if self.prev.len() == bands.len() && !bands.is_empty() {
            bands.iter().zip(&self.prev).map(|(b, p)| (b - p).max(0.0)).sum::<f32>() / bands.len() as f32
        } else {
            0.0
        };
        self.prev.clear();
        self.prev.extend_from_slice(bands);
        // About half a second of memory.
        self.avg += (flux - self.avg) * (1.0 / (RATE * 0.5));
        if flux < self.last {
            self.armed = true;
        }
        self.last = flux;
        let bar = self.avg * (1.0 + self.threshold) + 0.04 * self.threshold;
        let hit = self.armed && flux > bar && self.since >= MIN_GAP;
        if hit {
            self.armed = false;
            self.since = 0;
        }
        hit && self.sound >= MUSIC_AFTER
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drum every `period` frames in the bands `at`: jumps to 1, then
    /// decays, over a steady 0.3 in every band.
    fn drums(frames: usize, period: usize, at: std::ops::Range<usize>) -> Vec<Vec<f32>> {
        (0..frames)
            .map(|i| {
                let d = (-((i % period) as f32) / 6.0).exp();
                (0..BANDS).map(|b| if at.contains(&b) { 0.3 + 0.7 * d } else { 0.3 }).collect()
            })
            .collect()
    }

    fn hits(frames: &[Vec<f32>]) -> usize {
        let mut d = Detector::new(1.0);
        frames.iter().filter(|f| d.feed(f)).count()
    }

    #[test]
    fn one_hit_per_drum_once_music_plays() {
        // 120 bpm for 10 s, a kick and then a hi-hat: the first second
        // only counts as music.
        for at in [0..2, 6..8] {
            let n = hits(&drums(600, 30, at));
            assert!((17..=19).contains(&n), "{n} hits");
        }
    }

    #[test]
    fn held_notes_and_silence_give_no_hits() {
        assert_eq!(hits(&vec![vec![0.6; BANDS]; 600]), 0);
        assert_eq!(hits(&vec![vec![0.0; BANDS]; 600]), 0);
    }

    #[test]
    fn a_short_sound_is_not_music() {
        let mut frames = vec![vec![0.0; BANDS]; 120];
        frames.extend(drums(40, 20, 0..BANDS));
        frames.extend(vec![vec![0.0; BANDS]; 120]);
        assert_eq!(hits(&frames), 0);
    }

    #[test]
    fn parses_cava_lines() {
        assert_eq!(parse_bands("0;250;1000;"), vec![0.0, 0.25, 1.0]);
        assert!(parse_bands("").is_empty());
    }
}
