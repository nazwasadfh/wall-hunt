//! Music beat: while music plays, an eye that looks around (idle, or in its
//! frightened search) sways from side to side on its beat instead of
//! looking around at random.
//!
//! A background thread runs cava (https://github.com/karlstav/cava) with a
//! config of its own: 8 bands from 50 Hz to 10 kHz, printed as text 60 times
//! a second. From them it finds onsets (kick, snare, clap, hi-hat, struck
//! notes) and a steady pulse locked to them, see `Pulse`. Sound has to go
//! on for a second before it counts as music, so a notification does not
//! move the eye.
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
    /// How much stronger than its recent average an onset must be for the
    /// pulse to lock onto it: 1 = default, higher takes only the strongest
    /// hits.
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
    /// Ticks of the pulse since the start, counted only while music plays.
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

    /// Beats so far. A change since the last call is a new beat.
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
    let mut pulse = Pulse::new(cfg.threshold);
    let mut checked = Instant::now();
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        if pulse.feed(&parse_bands(&line)) {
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

/// Onset strength history kept for the tempo (6 s).
const HISTORY: usize = (RATE * 6.0) as usize;
/// Tempo is estimated again this often (0.5 s), once there is this much
/// history (2 s).
const RETEMPO: u32 = (RATE * 0.5) as u32;
const WARMUP: usize = (RATE * 2.0) as usize;
/// The pulse's period lies between these (200 and 60 bpm) and leans
/// towards 0.5 s (120 bpm).
const PERIOD_MIN: f32 = RATE * 0.3;
const PERIOD_MAX: f32 = RATE * 1.0;
const PERIOD_LIKED: f32 = RATE * 0.5;
/// How long before a predicted beat an onset may come and still be that
/// beat (0.12 s), and how long after the pulse an onset still moves the
/// next one (0.08 s).
const EARLY: f32 = RATE * 0.12;
const LATE: f32 = RATE * 0.08;
/// Sound must go on this long to count as music (1 s).
const MUSIC_AFTER: u32 = RATE as u32;
/// A pause this long ends the music (1.5 s).
const MUSIC_GAP: u32 = (RATE * 1.5) as u32;
/// Below this level, in every band, it is silence.
const QUIET: f32 = 0.02;

/// Turns cava's frames into a steady pulse that follows the music, one
/// frame at `RATE`.
///
/// Onsets (spectral flux peaks) alone come unevenly: a melody note here, a
/// skipped kick there, so an eye that moves on each of them looks out of
/// time. Instead, the autocorrelation of the last 6 seconds of onset
/// strength gives the period of the rhythm, and the pulse ticks at that
/// period, phase-locked to the onsets: an onset close before a predicted
/// beat (or just after it) moves the pulse onto it. Where an onset is
/// missing, the pulse ticks on time anyway.
struct Pulse {
    threshold: f32,
    /// Frames so far.
    n: u32,
    /// The previous frame's bands.
    prev: Vec<f32>,
    /// Onset strength history, its last value and recent average.
    flux: std::collections::VecDeque<f32>,
    last: f32,
    avg: f32,
    /// The onset strength has peaked since the last onset.
    armed: bool,
    /// Frame of the last onset.
    onset_at: f32,
    /// Period of the pulse in frames, while the music has a clear rhythm.
    period: Option<f32>,
    /// Frame of the next predicted beat, once the pulse has started, and of
    /// the last tick.
    next: Option<f32>,
    ticked: f32,
    /// Frames of sound so far, and of silence since it last sounded.
    sound: u32,
    quiet: u32,
}

impl Pulse {
    fn new(threshold: f32) -> Self {
        Pulse {
            threshold: threshold.clamp(0.3, 3.0),
            n: 0,
            prev: Vec::new(),
            flux: std::collections::VecDeque::with_capacity(HISTORY + 1),
            last: 0.0,
            avg: 0.0,
            armed: false,
            onset_at: -RATE,
            period: None,
            next: None,
            ticked: -RATE,
            sound: 0,
            quiet: 0,
        }
    }

    /// Takes the next frame's bands; true on a tick while music plays.
    fn feed(&mut self, bands: &[f32]) -> bool {
        self.n += 1;
        let t = self.n as f32;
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
        if self.flux.len() == HISTORY {
            self.flux.pop_front();
        }
        self.flux.push_back(flux);
        // About half a second of memory.
        self.avg += (flux - self.avg) * (1.0 / (RATE * 0.5));
        if flux < self.last {
            self.armed = true;
        }
        self.last = flux;
        let bar = self.avg * (1.0 + 0.5 * self.threshold) + 0.02 * self.threshold;
        let onset = self.armed && flux > bar && t - self.onset_at >= RATE * 0.1;
        if onset {
            self.armed = false;
            self.onset_at = t;
        }

        if self.n % RETEMPO == 0 && self.flux.len() >= WARMUP {
            self.period = period(self.flux.make_contiguous());
            if self.period.is_none() {
                self.next = None;
            }
        }
        let Some(p) = self.period else { return false };
        let tick = match self.next {
            // Start on an onset.
            None => onset,
            // An onset close before the predicted beat: that is the beat.
            Some(next) if onset && next - t <= EARLY && t - self.ticked > p * 0.5 => true,
            // An onset right after a tick: the beat was a little later.
            Some(_) if onset && t - self.ticked <= LATE => {
                self.next = Some(t + p);
                false
            }
            Some(next) => t >= next,
        };
        if tick {
            self.ticked = t;
            self.next = Some(match self.next {
                Some(next) if !onset => next + p,
                _ => t + p,
            });
        }
        tick && self.sound >= MUSIC_AFTER
    }
}

/// The period of the rhythm in `flux`, in frames, or None when it has none
/// clear enough: the strongest peak of its autocorrelation between
/// `PERIOD_MIN` and `PERIOD_MAX`, weighed towards `PERIOD_LIKED` so a
/// double or half tempo is not taken instead.
fn period(flux: &[f32]) -> Option<f32> {
    // Keep only the peaks: subtract a short moving average.
    let n = flux.len();
    let mut e: Vec<f32> = (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(4), (i + 5).min(n));
            (flux[i] - flux[a..b].iter().sum::<f32>() / (b - a) as f32).max(0.0)
        })
        .collect();
    let mean = e.iter().sum::<f32>() / n as f32;
    e.iter_mut().for_each(|v| *v -= mean);
    let ac = |lag: usize| e[lag..].iter().zip(&e).map(|(a, b)| a * b).sum::<f32>();
    let zero = ac(0);
    if zero <= 1e-6 {
        return None;
    }
    let (lo, hi) = (PERIOD_MIN as usize, (PERIOD_MAX as usize).min(n - 2));
    let acs: Vec<f32> = (lo - 1..=hi + 1).map(ac).collect();
    let weight = |lag: f32| (-0.5 * (lag / PERIOD_LIKED).log2().powi(2)).exp();
    let i = (1..acs.len() - 1).max_by(|&a, &b| {
        let (la, lb) = ((lo - 1 + a) as f32, (lo - 1 + b) as f32);
        (acs[a] * weight(la)).total_cmp(&(acs[b] * weight(lb)))
    })?;
    // A clear rhythm repeats: the peak holds a good share of the energy.
    if acs[i] / zero < 0.2 {
        return None;
    }
    // Between frames: fit a parabola through the peak.
    let (a, b, c) = (acs[i - 1], acs[i], acs[i + 1]);
    let den = a - 2.0 * b + c;
    let d = if den.abs() > 1e-9 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 };
    Some((lo - 1 + i) as f32 + d)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drum every `period` frames in the bands `at`, unless `skip` says
    /// otherwise: jumps to 1, then decays, over a steady 0.3 in every band.
    fn drums(frames: usize, period: usize, at: std::ops::Range<usize>, skip: impl Fn(usize) -> bool) -> Vec<Vec<f32>> {
        let mut d = 0.0f32;
        (0..frames)
            .map(|i| {
                if i % period == 0 && !skip(i / period) {
                    d = 1.0;
                }
                d *= (-1.0f32 / 6.0).exp();
                (0..BANDS).map(|b| if at.contains(&b) { 0.3 + 0.7 * d } else { 0.3 }).collect()
            })
            .collect()
    }

    fn ticks(frames: &[Vec<f32>]) -> Vec<usize> {
        let mut p = Pulse::new(1.0);
        frames.iter().enumerate().filter(|(_, f)| p.feed(f)).map(|(i, _)| i).collect()
    }

    #[test]
    fn ticks_once_per_drum() {
        // 120 bpm for 10 s, a kick and then a hi-hat.
        for at in [0..2, 6..8] {
            let t = ticks(&drums(600, 30, at, |_| false));
            assert!((14..=17).contains(&t.len()), "{t:?}");
            assert!(t.windows(2).all(|w| (29..=31).contains(&(w[1] - w[0]))), "{t:?}");
        }
    }

    #[test]
    fn keeps_time_through_missing_drums() {
        // Every third drum missing: once the tempo has settled (4 s), the
        // pulse ticks there anyway.
        let t = ticks(&drums(600, 30, 0..BANDS, |k| k % 3 == 2));
        let settled: Vec<usize> = t.into_iter().filter(|&i| i >= 240).collect();
        assert!(settled.windows(2).all(|w| (29..=31).contains(&(w[1] - w[0]))), "{settled:?}");
        assert!(settled.len() >= 11, "{settled:?}");
    }

    #[test]
    fn held_notes_and_silence_give_no_ticks() {
        assert!(ticks(&vec![vec![0.6; BANDS]; 600]).is_empty());
        assert!(ticks(&vec![vec![0.0; BANDS]; 600]).is_empty());
    }

    #[test]
    fn a_short_sound_is_not_music() {
        let mut frames = vec![vec![0.0; BANDS]; 120];
        frames.extend(drums(40, 20, 0..BANDS, |_| false));
        frames.extend(vec![vec![0.0; BANDS]; 120]);
        assert!(ticks(&frames).is_empty());
    }

    #[test]
    fn parses_cava_lines() {
        assert_eq!(parse_bands("0;250;1000;"), vec![0.0, 0.25, 1.0]);
        assert!(parse_bands("").is_empty());
    }
}
