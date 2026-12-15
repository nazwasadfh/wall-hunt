//! Terminal gaze: while a terminal window has focus, eyes turn to its text
//! cursor (or the last line of text) once the mouse has been still for a
//! moment, and their pupils widen.
//!
//! A background thread asks Hyprland for the focused window a few times a
//! second. For kitty it also asks kitty itself, over its remote control
//! socket, where its cursor is; for any other terminal (or a kitty without
//! a socket) it falls back to the lower left part of the window.
//!
//! While a password is being typed in the focused terminal (sudo, su,
//! passwd, ssh, ...), the eye looks the other way: it does not peek. See `password_prompt`.
//!
//! While hashcat or an aircrack-ng tool runs in the focused terminal, the
//! pupils open until they fill the iris. See `cracking`.
//!
//! While no window has focus at all (an empty workspace) and the mouse has
//! been still for a few seconds, the eye darts around as if searching for
//! something in fear. See `Scared`.
//!
//! Settings live in `$XDG_CONFIG_HOME/wall-hunt/config.toml`, sections
//! `[terminal]` and `[scared]` (and `[music]`, see `beat.rs`), and are read
//! again whenever that file changes.

use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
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
    /// Look away from the focused terminal while it asks for a password.
    pub look_away_on_password: bool,
    /// Programs (process names, as in `/proc/PID/comm`) that widen the
    /// pupils all the way while they run in the focused terminal. Empty
    /// turns this off.
    pub crackers: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            classes: vec!["kitty".into()],
            idle: 0.0,
            look_at: Target::Cursor,
            pupil: 1.0,
            poll: 0.25,
            kitty_socket: "kitty-{pid}".into(),
            look_away_on_password: true,
            crackers: ["hashcat", "aircrack-ng", "airmon-ng", "airodump-ng", "aireplay-ng"].map(String::from).to_vec(),
        }
    }
}

/// The frightened search, while no window has focus.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scared {
    /// Turn the feature on or off.
    pub enabled: bool,
    /// Seconds the mouse must stay still before the eye starts searching.
    pub idle: f32,
}

impl Default for Scared {
    fn default() -> Self {
        Scared { enabled: true, idle: 3.0 }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    terminal: Config,
    scared: Scared,
    /// Read by `beat.rs`; parsed here too, so a mistake in it is reported.
    #[serde(rename = "music")]
    _music: crate::beat::Config,
}

pub fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("wall-hunt").join("config.toml"))
}

fn load(path: &Path) -> Result<File, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    toml::from_str::<File>(&text).map_err(|e| e.to_string())
}

/// A focused terminal, in global logical pixels.
#[derive(Debug, Clone, Copy)]
pub struct Spot {
    pub at: (f64, f64),
    /// Seconds of stillness before the eye turns to `at`.
    pub idle: f32,
    /// Pupil widening, from `Config::pupil`.
    pub dilate: f32,
    /// The terminal is asking for a password: the eye looks away from it.
    pub away: bool,
    /// A password cracker runs in the terminal: pupils wide open.
    pub crack: bool,
}

/// What the focused window asks of the eyes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Focus {
    /// A terminal has focus.
    pub spot: Option<Spot>,
    /// No window has focus: seconds of stillness before the eye starts
    /// its frightened search. None while a window has focus or the
    /// feature is off.
    pub scared: Option<f32>,
}

#[derive(Default)]
struct Shared {
    focus: Focus,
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

    /// The focused terminal, or that nothing has focus.
    pub fn focus(&self) -> Focus {
        let mut s = self.shared.lock().unwrap();
        s.asked = Some(Instant::now());
        s.focus
    }
}

fn poll_loop(hypr: &Path, shared: &Mutex<Shared>, paused: &AtomicBool) {
    let path = config_path();
    let mut file = File::default();
    let mut mtime: Option<SystemTime> = None;
    let mut warned_kitty = false;
    let mut kitty = None;
    loop {
        if let Some(p) = &path {
            let m = std::fs::metadata(p).and_then(|m| m.modified()).ok();
            if m != mtime {
                mtime = m;
                file = match m.map(|_| load(p)) {
                    None => File::default(),
                    Some(Ok(c)) => {
                        eprintln!("wall-hunt: read {}", p.display());
                        c
                    }
                    Some(Err(e)) => {
                        eprintln!("wall-hunt: {}: {e}; using the defaults", p.display());
                        File::default()
                    }
                };
                warned_kitty = false;
            }
        }
        let (cfg, scared) = (&file.terminal, &file.scared);
        let wait = Duration::from_secs_f32(cfg.poll.clamp(0.05, 5.0));
        let active = {
            let s = shared.lock().unwrap();
            s.asked.is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        };
        let mut focus = Focus::default();
        if (cfg.enabled || scared.enabled) && active && !paused.load(Ordering::Relaxed) {
            match active_window(hypr) {
                Ok(Some(win)) if cfg.enabled => focus.spot = find(&win, cfg, &mut kitty, &mut warned_kitty),
                Ok(None) if scared.enabled => focus.scared = Some(scared.idle.max(0.0)),
                _ => {}
            }
        }
        shared.lock().unwrap().focus = focus;
        std::thread::sleep(wait);
    }
}

fn find(win: &Window, cfg: &Config, kitty: &mut Option<KittyWin>, warned_kitty: &mut bool) -> Option<Spot> {
    if !cfg.classes.iter().any(|c| c.eq_ignore_ascii_case(&win.class)) {
        return None;
    }
    let (x, y, w, h) = win.rect;
    let fallback = (x + w * 0.15, y + h * 0.88);
    // The program in the focused kitty window, when kitty tells.
    let mut inner = None;
    let at = match cfg.look_at {
        Target::Window => fallback,
        target => {
            let sock = kitty_socket(&cfg.kitty_socket, win.pid);
            match kitty_cell(&sock, target, kitty) {
                Ok(((col, row, cols, rows), pid)) => {
                    inner = pid;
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
    // Without kitty's word on which window has focus, every shell of the
    // terminal counts.
    let procs = if cfg.look_away_on_password || !cfg.crackers.is_empty() { processes_under(win.pid) } else { Vec::new() };
    let pids = inner.map_or_else(|| children_in(win.pid, &procs), |p| vec![p]);
    let away = cfg.look_away_on_password && pids.iter().any(|&p| password_prompt(p, &procs));
    let crack = cracking(&pids, &cfg.crackers, &procs);
    Some(Spot { at, idle: cfg.idle.max(0.0), dilate: cfg.pupil.clamp(0.0, 2.0), away, crack })
}

// ------------------------------------------------------------- cracker ----

/// Whether one of `names` runs under any of `roots` (the shells of the
/// focused terminal), at any depth: `sudo hashcat ...`, a script around
/// it, or a job in the background all count. Matched by process name.
fn cracking(roots: &[i64], names: &[String], procs: &[Proc]) -> bool {
    if names.is_empty() {
        return false;
    }
    let mut todo: Vec<i64> = roots.to_vec();
    let mut seen = std::collections::HashSet::new();
    while let Some(pid) = todo.pop() {
        if !seen.insert(pid) {
            continue;
        }
        for c in procs.iter().filter(|c| c.ppid == pid) {
            if names.iter().any(|n| n == &c.comm) {
                return true;
            }
            todo.push(c.pid);
        }
    }
    false
}

// ------------------------------------------------------------ password ----

/// Programs that may ask for a password with line mode off. With
/// `pwfeedback` (asterisks as you type) sudo puts the terminal in the same
/// mode as a shell's line editor, so it has to be recognised by name. Not
/// here: programs that ask in line mode anyway, and also leave line mode
/// for other reasons (ssh in a session, psql at its prompt), which would
/// turn the eye away for no password.
const ASKERS: &[&str] = &["sudo", "sudo-rs", "su", "su-rs", "doas", "login", "pinentry-curses", "pinentry-tty"];

/// Whether the terminal of process `pid` (a shell in it) is waiting for a
/// password. Typing a password turns echo off; a shell's line editor and
/// full screen programs do that too, but they also leave line mode, and a
/// password prompt usually does not. When it does (sudo with `pwfeedback`),
/// the program in the foreground tells: one of `ASKERS` that has not
/// started a command yet.
///
/// Only reads the terminal's settings: nothing is read from or written to
/// the terminal itself.
fn password_prompt(pid: i64, procs: &[Proc]) -> bool {
    let Ok(tty) = std::fs::read_link(format!("/proc/{pid}/fd/0")) else { return false };
    if !tty.starts_with("/dev/pts") && !tty.starts_with("/dev/tty") {
        return false;
    }
    let Ok(f) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&tty)
    else {
        return false;
    };
    let fd = f.as_raw_fd();
    // SAFETY: `fd` is open for the whole block; tcgetattr only fills `t`.
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut t) } != 0 || t.c_lflag & libc::ECHO != 0 {
        return false;
    }
    if t.c_lflag & libc::ICANON != 0 {
        return true;
    }
    // tcgetpgrp only answers for our own controlling terminal; /proc tells
    // anyone.
    let Some(fg) = procs.iter().find(|p| p.pid == pid).map(|p| p.tpgid).filter(|&g| g > 0) else { return false };
    // The foreground job may be a pipeline, or a shell script around the
    // asker: look at every process in it. sudo running a command keeps
    // the terminal in raw mode for it, but by then it has a child.
    procs.iter().filter(|p| p.pgrp == fg && ASKERS.contains(&p.comm.as_str())).any(|p| !procs.iter().any(|c| c.ppid == p.pid))
}

struct Proc {
    pid: i64,
    ppid: i64,
    pgrp: i64,
    /// Foreground process group of the process's terminal.
    tpgid: i64,
    comm: String,
}

/// Every process, from `/proc/*/stat`, which anyone may read.
fn processes() -> Vec<Proc> {
    let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
    dir.filter_map(|e| proc_stat(e.ok()?.file_name().to_str()?.parse().ok()?)).collect()
}

/// The processes below `root` (not `root` itself), at any depth. Much
/// cheaper than `processes`: it reads a dozen files instead of every
/// process's. Uses `/proc/PID/task/TID/children`; on a kernel without it,
/// falls back to every process, which holds the same subtree.
fn processes_under(root: i64) -> Vec<Proc> {
    let Some(first) = children_of(root) else { return processes() };
    let mut out = Vec::new();
    let mut todo = first;
    while let Some(pid) = todo.pop() {
        // A process may exit while we look: then it is simply left out.
        let Some(p) = proc_stat(pid) else { continue };
        todo.extend(children_of(pid).unwrap_or_default());
        out.push(p);
    }
    out
}

/// Direct children of `pid`, from every thread's `children` file; None if
/// there is no such file.
fn children_of(pid: i64) -> Option<Vec<i64>> {
    let mut out = Vec::new();
    let mut any = false;
    for task in std::fs::read_dir(format!("/proc/{pid}/task")).ok()?.flatten() {
        let Ok(text) = std::fs::read_to_string(task.path().join("children")) else { continue };
        any = true;
        out.extend(text.split_whitespace().filter_map(|x| x.parse::<i64>().ok()));
    }
    any.then_some(out)
}

/// One process, from `/proc/PID/stat`.
fn proc_stat(pid: i64) -> Option<Proc> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (comm) state ppid pgrp session tty_nr tpgid ...`; comm may hold
    // spaces and parentheses.
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let f: Vec<i64> = stat[close + 1..].split_whitespace().skip(1).take(6).map_while(|x| x.parse().ok()).collect();
    let [ppid, pgrp, _, _, tpgid, ..] = f[..] else { return None };
    Some(Proc { pid, ppid, pgrp, tpgid, comm: stat[open + 1..close].to_owned() })
}

/// Pids of the direct children of `pid`.
#[cfg(test)]
fn children(pid: i64) -> Vec<i64> {
    children_in(pid, &processes())
}

/// Pids of the direct children of `pid` in `procs`.
fn children_in(pid: i64, procs: &[Proc]) -> Vec<i64> {
    procs.iter().filter(|p| p.ppid == pid).map(|p| p.pid).collect()
}

// ------------------------------------------------------------ hyprland ----

struct Window {
    class: String,
    pid: i64,
    rect: (f64, f64, f64, f64),
}

/// The focused window; `Ok(None)` when no window has focus (Hyprland then
/// answers `{}`), `Err` when Hyprland cannot be asked or the answer makes
/// no sense.
fn active_window(sock: &Path) -> Result<Option<Window>, ()> {
    let mut s = UnixStream::connect(sock).map_err(drop)?;
    s.set_read_timeout(Some(Duration::from_millis(100))).map_err(drop)?;
    s.write_all(b"j/activewindow").map_err(drop)?;
    let mut reply = String::new();
    s.read_to_string(&mut reply).map_err(drop)?;
    let v: serde_json::Value = serde_json::from_str(&reply).map_err(drop)?;
    if v.as_object().is_some_and(|o| o.is_empty()) {
        return Ok(None);
    }
    window(&v).map(Some).ok_or(())
}

fn window(v: &serde_json::Value) -> Option<Window> {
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

/// A cell to look at and the window's size in cells: (column, row, columns,
/// rows).
type Cell = (usize, usize, usize, usize);

/// kitty's focused window, as `ls` last described it.
struct KittyWin {
    sock: PathBuf,
    id: i64,
    cols: usize,
    rows: usize,
    /// The program kitty started in the window.
    pid: Option<i64>,
}

/// Asks kitty which window has focus. Slow for kitty (a few milliseconds:
/// it gathers the window's environment and processes), so `kitty_cell`
/// keeps the answer while that window keeps focus.
fn kitty_focused(sock: &Path) -> Result<KittyWin, String> {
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
    Ok(KittyWin {
        sock: sock.to_owned(),
        id: win["id"].as_i64().ok_or("no window id")?,
        cols: win["columns"].as_u64().ok_or("no column count")? as usize,
        rows: win["lines"].as_u64().ok_or("no line count")? as usize,
        pid: win["pid"].as_i64(),
    })
}

/// The screen of kitty window `id`, with cursor and wrap markers; fails
/// once that window has lost focus.
fn kitty_text(sock: &Path, id: i64) -> Result<String, String> {
    let text = kitty_cmd(
        sock,
        "get-text",
        serde_json::json!({ "match": format!("id:{id} and state:focused"), "extent": "screen", "cursor": true, "wrap_markers": true }),
    )?;
    text.as_str().map(str::to_owned).ok_or_else(|| "no text".into())
}

/// Rows and columns of the terminal `pid` runs in, straight from its tty.
fn tty_size(pid: i64) -> Option<(usize, usize)> {
    let tty = std::fs::read_link(format!("/proc/{pid}/fd/0")).ok()?;
    if !tty.starts_with("/dev/pts") {
        return None;
    }
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&tty)
        .ok()?;
    // SAFETY: the fd is open for the call; TIOCGWINSZ only fills `ws`.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(f.as_raw_fd(), libc::TIOCGWINSZ, &mut ws) } != 0 || ws.ws_row == 0 || ws.ws_col == 0 {
        return None;
    }
    Some((ws.ws_row as usize, ws.ws_col as usize))
}

/// The cell to look at in kitty's active window, and the pid of the
/// program kitty started in that window. `cache` keeps `ls`'s answer
/// between calls: `get-text` only matches the window while it has focus,
/// so `ls` runs again just when focus has moved.
fn kitty_cell(sock: &Path, target: Target, cache: &mut Option<KittyWin>) -> Result<(Cell, Option<i64>), String> {
    let cached = cache.as_ref().filter(|c| c.sock == sock).and_then(|c| kitty_text(sock, c.id).ok());
    let text = match cached {
        Some(t) => t,
        None => {
            *cache = None;
            let win = kitty_focused(sock)?;
            let t = kitty_text(sock, win.id)?;
            *cache = Some(win);
            t
        }
    };
    let win = cache.as_ref().expect("filled above");
    // The size may have changed since `ls` (a resize): the tty knows.
    let (rows, cols) = win.pid.and_then(tty_size).unwrap_or((win.rows, win.cols));
    let (col, row) = last_cell(&text, target).ok_or("empty screen")?;
    Ok(((col.min(cols.saturating_sub(1)), row.min(rows.saturating_sub(1)), cols, rows), win.pid))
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
            let cell = kitty_cell(Path::new(&sock), t, &mut None);
            println!("{t:?}: {cell:?}");
            assert!(cell.is_ok());
        }
    }

    /// A test run's own stdin is a pipe or a shell's terminal: no prompt.
    #[test]
    fn not_a_prompt() {
        let procs = processes();
        assert!(!password_prompt(std::process::id() as i64, &procs));
        assert!(!password_prompt(-1, &procs));
    }

    /// `sudo -k true` waiting for a password in a pty, as in a terminal.
    /// Needs `script` (util-linux): `cargo test -- --ignored sudo_prompt`.
    #[test]
    #[ignore]
    fn sudo_prompt() {
        let mut c = std::process::Command::new("script")
            .args(["-qfc", "sudo -k true; :", "/dev/null"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let shells = children(c.id() as i64);
        let procs = processes();
        let seen = shells.iter().any(|&p| password_prompt(p, &procs));
        c.kill().ok();
        c.wait().ok();
        assert!(seen, "no prompt in {shells:?}");
    }

    #[test]
    fn finds_children() {
        let me = std::process::id() as i64;
        let mut c = std::process::Command::new("sleep").arg("2").spawn().unwrap();
        assert!(children(me).contains(&(c.id() as i64)));
        c.kill().ok();
        c.wait().ok();
    }

    /// The cheap walk finds the same processes below us as the full scan,
    /// grandchildren included.
    #[test]
    fn walks_the_subtree() {
        let me = std::process::id() as i64;
        let mut c = std::process::Command::new("sh").args(["-c", "sleep 2; :"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let sh = c.id() as i64;
        let under = processes_under(me);
        let all = processes();
        let sleep = all.iter().find(|p| p.ppid == sh && p.comm == "sleep").expect("sleep under sh").pid;
        c.kill().ok();
        c.wait().ok();
        assert!(under.iter().any(|p| p.pid == sh));
        assert!(under.iter().any(|p| p.pid == sleep && p.ppid == sh));
        assert!(!under.iter().any(|p| p.pid == me));
    }

    /// A cracker anywhere below the shell counts, by name only.
    #[test]
    fn finds_cracker_below_shell() {
        let p = |pid, ppid, comm: &str| Proc { pid, ppid, pgrp: pid, tpgid: 0, comm: comm.into() };
        let procs = [p(10, 1, "zsh"), p(11, 10, "sudo"), p(12, 11, "hashcat"), p(20, 1, "zsh"), p(21, 20, "vim")];
        let names = Config::default().crackers;
        assert!(cracking(&[10], &names, &procs));
        assert!(!cracking(&[20], &names, &procs));
        assert!(!cracking(&[10], &[], &procs));
    }

    #[test]
    fn empty_screen_uses_cursor() {
        assert_eq!(last_cell("\n\n\n\x1b[?25h\x1b[1;1H", Target::LastLine), Some((0, 0)));
    }
}
