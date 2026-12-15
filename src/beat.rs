//! Music beat: while music plays, an eye that looks around (idle, or in its
//! frightened search) moves to a new spot on each bass hit instead of at
//! random times.
//!
//! A background thread runs cava (https://github.com/karlstav/cava) with a
//! config of its own that keeps only the bass, from 40 to 150 Hz, and prints
//! its level as text 60 times a second. A hit is a jump of that level well
//! above its recent average. Sound has to go on for a second before it counts
//! as music, so a notification does not move the eye.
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
    /// The bass band, in Hz.
    pub low: u32,
    pub high: u32,
    /// How much louder than its recent average the bass must get to count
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
            low: 40,
            high: 150,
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
    /// Bass hits since the start, counted only while music plays.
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

    /// Bass hits so far. A change since the last call is a new hit.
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
        if det.feed(parse_level(&line)) {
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

fn cava_config(cfg: &Config) -> String {
    let low = cfg.low.clamp(20, 1000);
    let high = cfg.high.clamp(low + 10, 2000);
    let mut s = format!(
        "[general]\n\
         framerate = {RATE}\n\
         bars = 4\n\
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

/// Bass level of one cava frame, 0 to 1: the loudest of its bars.
fn parse_level(line: &str) -> f32 {
    line.split(';').filter_map(|v| v.trim().parse::<f32>().ok()).fold(0.0, f32::max) / 1000.0
}

/// Finds bass hits in a stream of levels, one per frame at `RATE`.
struct Detector {
    threshold: f32,
    /// Recent average level.
    avg: f32,
    /// The level has fallen back below the average since the last hit.
    armed: bool,
    /// Frames since the last hit.
    since: u32,
    /// Frames of sound so far, and of silence since it last sounded.
    sound: u32,
    quiet: u32,
}

/// Hits closer together than this are one hit (0.25 s: up to 240 bpm).
const MIN_GAP: u32 = (RATE * 0.25) as u32;
/// Sound must go on this long to count as music (1 s).
const MUSIC_AFTER: u32 = RATE as u32;
/// A pause this long ends the music (1.5 s).
const MUSIC_GAP: u32 = (RATE * 1.5) as u32;
/// Below this level it is silence.
const QUIET: f32 = 0.02;

impl Detector {
    fn new(threshold: f32) -> Self {
        Detector { threshold: threshold.clamp(0.3, 3.0), avg: 0.0, armed: false, since: 0, sound: 0, quiet: 0 }
    }

    /// Takes the next frame's level; true on a hit while music plays.
    fn feed(&mut self, level: f32) -> bool {
        self.since = self.since.saturating_add(1);
        if level > QUIET {
            self.sound = self.sound.saturating_add(1);
            self.quiet = 0;
        } else {
            self.quiet += 1;
            if self.quiet >= MUSIC_GAP {
                self.sound = 0;
            }
        }
        // About half a second of memory.
        self.avg += (level - self.avg) * (1.0 / (RATE * 0.5));
        if level < self.avg {
            self.armed = true;
        }
        let bar = self.avg * (1.0 + 0.25 * self.threshold) + 0.1 * self.threshold;
        let hit = self.armed && level > bar && self.since >= MIN_GAP;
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

    /// A kick every `period` frames: jumps to 1, then decays.
    fn kicks(frames: usize, period: usize) -> Vec<f32> {
        (0..frames).map(|i| 0.05 + 0.95 * (-((i % period) as f32) / 6.0).exp()).collect()
    }

    fn hits(levels: &[f32]) -> usize {
        let mut d = Detector::new(1.0);
        levels.iter().filter(|&&l| d.feed(l)).count()
    }

    #[test]
    fn one_hit_per_kick_once_music_plays() {
        // 120 bpm for 10 s: the first second only counts as music.
        let n = hits(&kicks(600, 30));
        assert!((17..=19).contains(&n), "{n} hits");
    }

    #[test]
    fn steady_bass_and_silence_give_no_hits() {
        assert_eq!(hits(&vec![0.6; 600]), 0);
        assert_eq!(hits(&vec![0.0; 600]), 0);
    }

    #[test]
    fn a_short_sound_is_not_music() {
        let mut levels = vec![0.0; 120];
        levels.extend(kicks(40, 20));
        levels.extend(vec![0.0; 120]);
        assert_eq!(hits(&levels), 0);
    }

    #[test]
    fn parses_cava_lines() {
        assert_eq!(parse_level("0;250;1000;3;"), 1.0);
        assert_eq!(parse_level(""), 0.0);
    }
}
