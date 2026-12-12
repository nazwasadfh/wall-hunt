//! Terminal gaze: while a terminal window has focus, eyes turn to the last
//! line of text in it once the cursor has been still for a moment, and their
//! pupils widen.
//!
//! A background thread asks Hyprland for the focused window a few times a
//! second. For kitty it also asks kitty itself, over its remote control
//! socket, where the text ends; for any other terminal (or a kitty without
//! a socket) it falls back to the lower left part of the window.
//!
//! Settings live in `$XDG_CONFIG_HOME/wall-hunt/config.toml`, section
//! `[terminal]`, and are read again whenever that file changes.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;

/// Where in the terminal to look.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// The end of the lowest line with text on it (kitty).
    LastLine,
    /// The text cursor, where you type (kitty).
    Cursor,
    /// The lower left part of the window. Needs nothing from the terminal.
    Window,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Turn the feature on or off.
    pub enabled: bool,
    /// Window classes (as `hyprctl activewindow` shows them) that count as
    /// terminals. Compared without regard to case.
    pub classes: Vec<String>,
    /// Seconds the mouse must stay still before the eye leaves the cursor.
    pub idle: f32,
    /// Where in the terminal to look.
    pub look_at: Target,
    /// How much wider the pupil gets while a terminal has focus: 0 = not at
    /// all, 1 = default, up to about 2.
    pub pupil: f32,
    /// Seconds between checks of the focused window.
    pub poll: f32,
    /// kitty's remote control socket. `{pid}` is replaced with the pid of
    /// the focused kitty; a relative path is taken from $XDG_RUNTIME_DIR.
    pub kitty_socket: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            classes: vec!["kitty".into()],
            idle: 0.001,
            look_at: Target::LastLine,
            pupil: 1.0,
            poll: 0.25,
            kitty_socket: "kitty-{pid}".into(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    terminal: Config,
}

pub fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("wall-hunt").join("config.toml"))
}

fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    toml::from_str::<File>(&text).map(|f| f.terminal).map_err(|e| e.to_string())
}

/// A focused terminal, in global logical pixels.
#[derive(Debug, Clone, Copy)]
pub struct Spot {
    pub at: (f64, f64),
    /// Seconds of stillness before the eye turns to `at`.
    pub idle: f32,
    /// Pupil widening, from `Config::pupil`.
    pub dilate: f32,
}

#[derive(Default)]
struct Shared {
    spot: Option<Spot>,
    /// Last time the render loop asked, so a wallpaper that is not drawing
    /// (covered, paused) does not keep polling.
    asked: Option<Instant>,
}

pub struct Watcher {
    shared: Arc<Mutex<Shared>>,
}

impl Watcher {
    /// Starts the polling thread. `hypr` is Hyprland's request socket.
    pub fn start(hypr: PathBuf, paused: Arc<AtomicBool>) -> Watcher {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let s = shared.clone();
        std::thread::Builder::new()
            .name("terminal-gaze".into())
            .spawn(move || poll_loop(&hypr, &s, &paused))
            .expect("spawning the terminal gaze thread");
        Watcher { shared }
    }

    /// The focused terminal, if one has focus and the feature is on.
    pub fn spot(&self) -> Option<Spot> {
        let mut s = self.shared.lock().unwrap();
        s.asked = Some(Instant::now());
        s.spot
    }
}

fn poll_loop(hypr: &Path, shared: &Mutex<Shared>, paused: &AtomicBool) {
    let path = config_path();
    let mut cfg = Config::default();
    let mut mtime: Option<SystemTime> = None;
    let mut warned_kitty = false;
    loop {
        if let Some(p) = &path {
            let m = std::fs::metadata(p).and_then(|m| m.modified()).ok();
            if m != mtime {
                mtime = m;
                cfg = match m.map(|_| load(p)) {
                    None => Config::default(),
                    Some(Ok(c)) => {
                        eprintln!("wall-hunt: read {}", p.display());
                        c
                    }
                    Some(Err(e)) => {
                        eprintln!("wall-hunt: {}: {e}; using the defaults", p.display());
                        Config::default()
                    }
                };
                warned_kitty = false;
            }
        }
        let wait = Duration::from_secs_f32(cfg.poll.clamp(0.05, 5.0));
        let active = {
            let s = shared.lock().unwrap();
            s.asked.is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        };
        let spot = if cfg.enabled && active && !paused.load(Ordering::Relaxed) {
            find(hypr, &cfg, &mut warned_kitty)
        } else {
            None
        };
        shared.lock().unwrap().spot = spot;
        std::thread::sleep(wait);
    }
}

fn find(hypr: &Path, cfg: &Config, warned_kitty: &mut bool) -> Option<Spot> {
    let win = active_window(hypr)?;
    if !cfg.classes.iter().any(|c| c.eq_ignore_ascii_case(&win.class)) {
        return None;
    }
    let (x, y, w, h) = win.rect;
    let fallback = (x + w * 0.15, y + h * 0.88);
    let at = match cfg.look_at {
        Target::Window => fallback,
        target => {
            let sock = kitty_socket(&cfg.kitty_socket, win.pid);
            match kitty_cell(&sock, target) {
                Ok((col, row, cols, rows)) => {
                    let cx = x + w * ((col as f64 + 0.5) / cols.max(1) as f64).min(1.0);
                    let cy = y + h * ((row as f64 + 0.5) / rows.max(1) as f64).min(1.0);
                    (cx, cy)
                }
                Err(e) => {
                    if !*warned_kitty {
                        eprintln!(
                            "wall-hunt: cannot read the terminal through {} ({e}); looking at the window instead",
                            sock.display()
                        );
                        *warned_kitty = true;
                    }
                    fallback
                }
            }
        }
    };
    Some(Spot { at, idle: cfg.idle.max(0.0), dilate: cfg.pupil.clamp(0.0, 2.0) })
}

// ------------------------------------------------------------ hyprland ----

struct Window {
    class: String,
    pid: i64,
    rect: (f64, f64, f64, f64),
}

fn active_window(sock: &Path) -> Option<Window> {
    let mut s = UnixStream::connect(sock).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(100))).ok()?;
    s.write_all(b"j/activewindow").ok()?;
    let mut reply = String::new();
    s.read_to_string(&mut reply).ok()?;
    let v: serde_json::Value = serde_json::from_str(&reply).ok()?;
    let pair = |k: &str| Some((v[k][0].as_f64()?, v[k][1].as_f64()?));
    let (x, y) = pair("at")?;
    let (w, h) = pair("size")?;
    Some(Window { class: v["class"].as_str()?.to_owned(), pid: v["pid"].as_i64()?, rect: (x, y, w, h) })
}

// --------------------------------------------------------------- kitty ----

fn kitty_socket(template: &str, pid: i64) -> PathBuf {
    let p = PathBuf::from(template.replace("{pid}", &pid.to_string()));
    if p.is_absolute() {
        return p;
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    runtime.join(p)
}

/// Sends one remote control command and returns its `data`.
fn kitty_cmd(sock: &Path, cmd: &str, payload: serde_json::Value) -> Result<serde_json::Value, String> {
    let mut s = UnixStream::connect(sock).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_millis(300))).map_err(|e| e.to_string())?;
    // Any version up to the running kitty's is accepted.
    let msg = serde_json::json!({ "cmd": cmd, "version": [0, 26, 0], "no_response": false, "payload": payload });
    s.write_all(format!("\x1bP@kitty-cmd{msg}\x1b\\").as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16384];
    while !buf.ends_with(b"\x1b\\") {
        let n = s.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 8 << 20 {
            return Err("reply too long".into());
        }
    }
    let body = buf
        .strip_prefix(b"\x1bP@kitty-cmd")
        .and_then(|b| b.strip_suffix(b"\x1b\\"))
        .ok_or("not a kitty reply")?;
    let v: serde_json::Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    if v["ok"].as_bool() != Some(true) {
        return Err(v["error"].as_str().unwrap_or("refused").lines().next().unwrap_or("").to_owned());
    }
    Ok(v["data"].clone())
}

/// The cell to look at in kitty's active window, and the window's size in
/// cells: (column, row, columns, rows).
fn kitty_cell(sock: &Path, target: Target) -> Result<(usize, usize, usize, usize), String> {
    let list = kitty_cmd(sock, "ls", serde_json::json!({ "match": "state:focused" }))?;
    let list: serde_json::Value = serde_json::from_str(list.as_str().ok_or("no window list")?).map_err(|e| e.to_string())?;
    let win = list
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|os| os["tabs"].as_array().into_iter().flatten())
        .flat_map(|tab| tab["windows"].as_array().into_iter().flatten())
        .next()
        .ok_or("no focused kitty window")?;
    let cols = win["columns"].as_u64().ok_or("no column count")? as usize;
    let rows = win["lines"].as_u64().ok_or("no line count")? as usize;

    let text = kitty_cmd(
        sock,
        "get-text",
        serde_json::json!({ "match": "state:focused", "extent": "screen", "cursor": true, "wrap_markers": true }),
    )?;
    let text = text.as_str().ok_or("no text")?;
    let (col, row) = last_cell(text, target).ok_or("empty screen")?;
    Ok((col.min(cols.saturating_sub(1)), row.min(rows.saturating_sub(1)), cols, rows))
}

/// Finds the cell to look at in `get-text` output with cursor and wrap
/// markers: rows end in `\n` or, where a long line wraps, in `\r`; the
/// cursor position follows the text as `ESC[?25h ESC[row;colH ...`.
fn last_cell(text: &str, target: Target) -> Option<(usize, usize)> {
    let (body, tail) = match text.rfind("\x1b[?25") {
        Some(i) => text.split_at(i),
        None => (text, ""),
    };
    let cursor = parse_cursor(tail);
    if target == Target::Cursor {
        return cursor;
    }
    let mut last = None;
    for (row, line) in body.replace("\r\n", "\n").split(['\n', '\r']).enumerate() {
        let len = line.trim_end().chars().count();
        if len > 0 {
            last = Some((len, row));
        }
    }
    last.or(cursor)
}

/// `ESC[?25h ESC[{row};{col}H` → zero-based (col, row).
fn parse_cursor(tail: &str) -> Option<(usize, usize)> {
    let start = tail[1..].find('\x1b')? + 2;
    let rest = tail[start..].strip_prefix('[')?;
    let end = rest.find('H')?;
    let (r, c) = rest[..end].split_once(';')?;
    Some((c.parse::<usize>().ok()?.checked_sub(1)?, r.parse::<usize>().ok()?.checked_sub(1)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_last_line_and_cursor() {
        let text = "$ ls\nfoo  bar\n$ \n\n\n\x1b[?25h\x1b[3;3H\x1b[4 q";
        // The prompt is the lowest text.
        assert_eq!(last_cell(text, Target::LastLine), Some((1, 2)));
        assert_eq!(last_cell(text, Target::Cursor), Some((2, 2)));
        let text = "$ ls\nfoo  bar\n\n\x1b[?25h\x1b[3;1H";
        assert_eq!(last_cell(text, Target::LastLine), Some((8, 1)));
    }

    #[test]
    fn counts_wrapped_rows() {
        let text = "aaaa\rbb\nc\n\n\x1b[?25h\x1b[4;1H\x1b[2 q";
        assert_eq!(last_cell(text, Target::LastLine), Some((1, 2)));
    }

    /// Against a running kitty: `WALL_HUNT_TEST_KITTY=/path/to/socket cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_kitty() {
        let sock = std::env::var("WALL_HUNT_TEST_KITTY").expect("WALL_HUNT_TEST_KITTY");
        for t in [Target::LastLine, Target::Cursor] {
            let cell = kitty_cell(Path::new(&sock), t);
            println!("{t:?}: {cell:?}");
            assert!(cell.is_ok());
        }
    }

    #[test]
    fn empty_screen_uses_cursor() {
        assert_eq!(last_cell("\n\n\n\x1b[?25h\x1b[1;1H", Target::LastLine), Some((0, 0)));
    }
}
