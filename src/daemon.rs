//! Wallpaper daemon for wlr-layer-shell compositors (Hyprland, Sway, ...).
//!
//! One layer surface per output, each with its own simulation. Frames are
//! driven by Wayland frame callbacks, so a fully covered wallpaper (for
//! example under a fullscreen window) gets no callbacks and stops rendering.
//!
//! On Hyprland the cursor position comes from its IPC socket, so the scene
//! reacts to the cursor even while it is over windows. Clicks only reach the
//! wallpaper on empty desktop. Elsewhere, pointer events on the surface are
//! used for both. Also on Hyprland, eyes turn to a focused terminal while
//! the mouse is still (see `gaze.rs`). While music plays, an eye that
//! looks around moves on its hits (see `beat.rs`).

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{bail, Context, Result};
use glam::vec2;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        WaylandSurface,
    },
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_pointer, wl_seat, wl_surface},
    Connection, Proxy, QueueHandle,
};

use crate::render::{self, Inst, Renderer};
use crate::scene::Scene;
use crate::sim::{Gaze, Input, World};

const BTN_LEFT: u32 = 0x110;

/// After a hit in the music, how long frames come at the full refresh rate.
const HIT_BOOST: Duration = Duration::from_millis(100);

pub struct Options {
    pub scene: PathBuf,
    pub layer: Layer,
    pub fps: Option<u32>,
    pub outputs: Vec<String>,
    pub replace: bool,
    /// Path of an mpv-style JSON IPC socket (`pause` property only).
    pub ipc: Option<PathBuf>,
    pub accent: crate::theme::Fader,
}

pub fn parse_layer(s: &str) -> Result<Layer> {
    Ok(match s {
        "background" => Layer::Background,
        "bottom" => Layer::Bottom,
        other => bail!("--layer must be `background` or `bottom`, not `{other}`"),
    })
}

struct Out {
    output: wl_output::WlOutput,
    name: String,
    layer: LayerSurface,
    surface: wgpu::Surface<'static>,
    config: Option<wgpu::SurfaceConfiguration>,
    renderer: Option<Renderer>,
    world: World,
    /// Logical position and size in the global compositor space.
    rect: (f64, f64, f64, f64),
    scale: i32,
    last: Instant,
    next_due: Instant,
    pointer: Option<(f64, f64)>,
    click: bool,
    /// Hits of the music this output has seen, from `beat::Listener::beats`.
    beats: u64,
    /// Draw at every refresh, past the frame cap, until then: right after
    /// a hit.
    boost_until: Instant,
    insts: Vec<Inst>,
}

struct Daemon {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    conn: Connection,
    instance: wgpu::Instance,
    gpu: Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)>,
    outs: Vec<Out>,
    pointer: Option<wl_pointer::WlPointer>,
    opts: Options,
    scene: Scene,
    mtime: Option<SystemTime>,
    last_check: Instant,
    hypr_socket: Option<PathBuf>,
    /// Cursor position from Hyprland, refreshed at most once per frame period.
    cursor: Option<(f64, f64)>,
    cursor_at: Instant,
    /// When the cursor last moved.
    moved_at: Instant,
    terminal: Option<crate::gaze::Watcher>,
    beat: crate::beat::Listener,
    paused: Arc<AtomicBool>,
}

pub fn run(opts: Options) -> Result<()> {
    let _pid = PidFile::acquire(opts.replace)?;
    let scene = crate::load(&opts.scene)?;
    let conn = Connection::connect_to_env().context("connecting to the Wayland compositor")?;
    let (globals, mut queue) = registry_queue_init(&conn).context("reading Wayland globals")?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor not available")?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .context("this compositor does not support wlr-layer-shell (Hyprland, Sway, river, KDE and others do)")?;

    let paused = Arc::new(AtomicBool::new(false));
    let _ipc = match &opts.ipc {
        Some(p) => Some(IpcSocket::start(p, paused.clone())?),
        None => None,
    };
    let hypr_socket = hyprland_socket();
    match &hypr_socket {
        Some(p) => eprintln!("wall-hunt: Hyprland IPC at {}, the cursor is tracked everywhere", p.display()),
        None => eprintln!("wall-hunt: not on Hyprland, the cursor is tracked only over the bare desktop"),
    }

    let mut d = Daemon {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        conn: conn.clone(),
        instance: render::instance(),
        gpu: None,
        outs: Vec::new(),
        pointer: None,
        mtime: mtime(&opts.scene),
        opts,
        scene,
        last_check: Instant::now(),
        terminal: hypr_socket.clone().map(|s| crate::gaze::Watcher::start(s, paused.clone())),
        beat: crate::beat::Listener::start(paused.clone()),
        hypr_socket,
        cursor: None,
        cursor_at: Instant::now() - Duration::from_secs(1),
        moved_at: Instant::now(),
        paused,
    };
    install_stop_handler();
    loop {
        queue.blocking_dispatch(&mut d).context("Wayland connection lost")?;
        if STOP.load(Ordering::Relaxed) {
            // Fold the scene away, then quit once every output has finished.
            d.paused.store(false, Ordering::Relaxed);
            for o in &mut d.outs {
                o.world.close();
            }
            if d.outs.iter().all(|o| o.world.closed()) {
                return Ok(());
            }
        }
    }
}

// ----------------------------------------------------------------- stop ----

/// Set by SIGTERM, SIGINT or the IPC `quit` command.
static STOP: AtomicBool = AtomicBool::new(false);

/// Upper bound on the fold animation: if frames stop arriving (an output
/// went to sleep, say), quit anyway after this long.
const STOP_GRACE: Duration = Duration::from_millis(2500);

fn request_stop() {
    STOP.store(true, Ordering::Relaxed);
}

extern "C" fn on_signal(_: i32) {
    // Only an atomic store: safe inside a signal handler.
    request_stop();
}

fn install_stop_handler() {
    unsafe extern "C" {
        fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    }
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    // SAFETY: the handler only touches an atomic.
    unsafe {
        signal(SIGINT, on_signal);
        signal(SIGTERM, on_signal);
    }
    std::thread::spawn(|| {
        while !STOP.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(STOP_GRACE);
        let mine = std::fs::read_to_string(pid_path()).is_ok_and(|p| p.trim() == std::process::id().to_string());
        if mine {
            let _ = std::fs::remove_file(pid_path());
        }
        std::process::exit(0);
    });
}

impl Daemon {
    fn fps(&self) -> u32 {
        self.opts.fps.unwrap_or(self.scene.meta.fps).clamp(1, 240)
    }

    fn add_output(&mut self, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        let info = self.output_state.info(&output);
        let name = info.as_ref().and_then(|i| i.name.clone()).unwrap_or_else(|| "?".into());
        if !self.opts.outputs.is_empty() && !self.opts.outputs.contains(&name) {
            return;
        }
        let surface = self.compositor.create_surface(qh);
        let layer =
            self.layer_shell.create_layer_surface(qh, surface, self.opts.layer, Some("wall-hunt"), Some(&output));
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, 0);
        layer.commit();

        let display = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(
            NonNull::new(self.conn.backend().display_ptr() as *mut _).expect("null wl_display"),
        ));
        let window = RawWindowHandle::Wayland(WaylandWindowHandle::new(
            NonNull::new(layer.wl_surface().id().as_ptr() as *mut _).expect("null wl_surface"),
        ));
        // SAFETY: the wl_display lives as long as `self.conn`, and the
        // wl_surface as long as `layer`; both outlive the wgpu surface, which
        // is dropped first in `remove_output` (field order in `Out`).
        let surface = match unsafe {
            self.instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(display),
                raw_window_handle: window,
            })
        } {
            Ok(s) => s,
            Err(e) => {
                eprintln!("wall-hunt: {name}: cannot create GPU surface: {e}");
                return;
            }
        };
        eprintln!("wall-hunt: drawing on {name}");
        let (rect, scale) = output_geometry(info.as_ref());
        self.outs.push(Out {
            output,
            name,
            surface,
            layer,
            config: None,
            renderer: None,
            world: World::new(self.scene.clone()),
            rect,
            scale,
            last: Instant::now(),
            next_due: Instant::now(),
            pointer: None,
            click: false,
            beats: 0,
            boost_until: Instant::now(),
            insts: Vec::new(),
        });
    }

    fn configure_out(&mut self, i: usize, w: u32, h: u32) -> Result<()> {
        if self.gpu.is_none() {
            let adapter = pollster::block_on(self.instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&self.outs[i].surface),
                ..Default::default()
            }))
            .context("no GPU adapter can draw to this surface")?;
            let info = adapter.get_info();
            eprintln!("wall-hunt: GPU {} ({:?})", info.name, info.backend);
            let (device, queue) = render::request_device(&adapter)?;
            self.gpu = Some((adapter, device, queue));
        }
        let (adapter, device, queue) = self.gpu.as_ref().unwrap();
        let out = &mut self.outs[i];
        out.layer.wl_surface().set_buffer_scale(out.scale);
        let (pw, ph) = ((w.max(1) as i32 * out.scale) as u32, (h.max(1) as i32 * out.scale) as u32);
        let caps = out.surface.get_capabilities(adapter);
        let format = caps.formats.iter().copied().find(|f| f.remove_srgb_suffix() == *f).unwrap_or(caps.formats[0]);
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        let mut config = out.surface.get_default_config(adapter, pw, ph).context("surface not supported by the GPU")?;
        config.format = format;
        config.present_mode = present_mode;
        config.alpha_mode = wgpu::CompositeAlphaMode::Opaque;
        if !caps.alpha_modes.contains(&config.alpha_mode) {
            config.alpha_mode = caps.alpha_modes[0];
        }
        out.surface.configure(device, &config);
        if out.renderer.is_none() {
            out.renderer = Some(Renderer::new(device.clone(), queue.clone(), format));
        }
        out.config = Some(config);
        Ok(())
    }

    fn reload_if_changed(&mut self) {
        if self.last_check.elapsed() < Duration::from_millis(700) {
            return;
        }
        self.last_check = Instant::now();
        self.opts.accent.poll();
        let m = mtime(&self.opts.scene);
        if m == self.mtime {
            return;
        }
        self.mtime = m;
        match crate::load(&self.opts.scene) {
            Ok(scene) => {
                for o in &mut self.outs {
                    o.world = World::new(scene.clone());
                }
                self.scene = scene;
                eprintln!("wall-hunt: reloaded {}", self.opts.scene.display());
            }
            Err(e) => eprintln!("wall-hunt: reload failed, keeping the old scene: {e:#}"),
        }
    }

    fn cursor(&mut self) -> Option<(f64, f64)> {
        let sock = self.hypr_socket.as_ref()?;
        let period = Duration::from_secs_f64(0.5 / self.fps() as f64);
        if self.cursor_at.elapsed() >= period {
            let c = hyprland_cursor(sock);
            let moved = match (c, self.cursor) {
                (Some(a), Some(b)) => (a.0 - b.0).abs() + (a.1 - b.1).abs() > 0.5,
                _ => c.is_some(),
            };
            if moved {
                self.moved_at = Instant::now();
            }
            self.cursor = c;
            self.cursor_at = Instant::now();
        }
        self.cursor
    }

    fn draw(&mut self, qh: &QueueHandle<Self>, i: usize) {
        self.reload_if_changed();
        let global = self.cursor();
        let focus = self.terminal.as_ref().map(|t| t.focus()).unwrap_or_default();
        let still = self.moved_at.elapsed().as_secs_f32();
        let (beats, strength, music) = self.beat.beats();
        let period = Duration::from_secs_f64(1.0 / self.fps() as f64);
        let out = &mut self.outs[i];
        let Some(config) = out.config.as_ref() else { return };
        let (w, h) = (config.width, config.height);
        let now = Instant::now();
        let dt = now.duration_since(out.last).as_secs_f32();
        out.last = now;
        // Frames drawn early, right after a hit, leave the schedule alone.
        if now + Duration::from_millis(2) >= out.next_due {
            out.next_due = (out.next_due + period).max(now + period / 2);
        }

        // Cursor in this output's canvas coordinates.
        let (lx, ly, lw, lh) = out.rect;
        let local = match global {
            Some((gx, gy)) => {
                let inside = gx >= lx && gx < lx + lw && gy >= ly && gy < ly + lh;
                inside.then_some((gx - lx, gy - ly))
            }
            None => out.pointer,
        };
        let surf_h = h as f64 / out.scale as f64;
        let surf_w = w as f64 / out.scale as f64;
        let k = surf_h / 1080.0;
        let to_canvas = |x: f64, y: f64| vec2(((x - surf_w * 0.5) / k) as f32, ((y - surf_h * 0.5) / k) as f32);
        let input = Input {
            mouse: local.map_or(glam::Vec2::ZERO, |(x, y)| to_canvas(x, y)),
            inside: local.is_some(),
            click: std::mem::take(&mut out.click),
            // The terminal may be on another monitor: the eye looks that way.
            gaze: focus.spot.map(|s| Gaze { at: to_canvas(s.at.0 - lx, s.at.1 - ly), look: still >= s.idle, dilate: s.dilate, away: s.away, crack: s.crack }),
            scared: focus.scared.is_some_and(|idle| still >= idle),
            beat: if std::mem::replace(&mut out.beats, beats) != beats { strength.max(0.01) } else { 0.0 },
            music,
        };
        let aspect = w as f32 / h as f32;
        out.world.update(dt, input, aspect);
        out.world.emit(aspect, &mut out.insts);

        let tex = match out.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            other => {
                if let (Some(c), Some((_, device, _))) = (&out.config, &self.gpu) {
                    out.surface.configure(device, c);
                }
                eprintln!("wall-hunt: {}: skipped a frame ({other:?})", out.name);
                request_frame(&out.layer, qh);
                out.layer.commit();
                return;
            }
        };
        let view = tex.texture.create_view(&Default::default());
        let mut uniforms = out.world.uniforms(w, h);
        self.opts.accent.apply(dt, &mut uniforms);
        let renderer = out.renderer.as_mut().unwrap();
        renderer.draw(&view, &uniforms, &out.insts);
        // The frame request must be pending before wgpu commits the surface.
        request_frame(&out.layer, qh);
        renderer.queue.present(tex);
    }

    fn index_of(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.outs.iter().position(|o| o.layer.wl_surface() == surface)
    }
}

fn request_frame(layer: &LayerSurface, qh: &QueueHandle<Daemon>) {
    let s = layer.wl_surface();
    s.frame(qh, FrameCallbackData(s.clone()));
}

fn output_geometry(info: Option<&smithay_client_toolkit::output::OutputInfo>) -> ((f64, f64, f64, f64), i32) {
    let Some(info) = info else { return ((0.0, 0.0, 1920.0, 1080.0), 1) };
    let (x, y) = info.logical_position.unwrap_or(info.location);
    let (w, h) = info.logical_size.unwrap_or((1920, 1080));
    ((x as f64, y as f64, w as f64, h as f64), info.scale_factor.max(1))
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

// ------------------------------------------------------------- hyprland ----

fn hyprland_socket() -> Option<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let mut candidates = Vec::new();
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        candidates.push(PathBuf::from(rt).join("hypr").join(&sig).join(".socket.sock"));
    }
    candidates.push(PathBuf::from("/tmp/hypr").join(&sig).join(".socket.sock"));
    let sock = candidates.into_iter().find(|p| p.exists())?;
    hyprland_cursor(&sock).map(|_| sock)
}

/// Global cursor position in logical pixels, from `j/cursorpos`.
fn hyprland_cursor(sock: &Path) -> Option<(f64, f64)> {
    let mut s = UnixStream::connect(sock).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(50))).ok()?;
    s.write_all(b"j/cursorpos").ok()?;
    let mut reply = String::new();
    s.read_to_string(&mut reply).ok()?;
    Some((json_number(&reply, "x")?, json_number(&reply, "y")?))
}

fn json_number(text: &str, key: &str) -> Option<f64> {
    let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start();
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.' || c == 'e' || c == 'E' || c == '+'));
    rest[..end.unwrap_or(rest.len())].parse().ok()
}

// ------------------------------------------------------------------ ipc ----

/// A tiny subset of mpv's JSON IPC, so shells that control mpvpaper (such as
/// Illogical Impulse) can pause and resume this wallpaper the same way.
/// Supported: get_property/set_property/cycle on `pause`, and `quit`.
struct IpcSocket(PathBuf);

impl IpcSocket {
    fn start(path: &Path, paused: Arc<AtomicBool>) -> Result<Self> {
        let _ = std::fs::remove_file(path);
        let listener =
            UnixListener::bind(path).with_context(|| format!("binding IPC socket {}", path.display()))?;
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let paused = paused.clone();
                std::thread::spawn(move || ipc_client(conn, &paused));
            }
        });
        Ok(IpcSocket(path.to_owned()))
    }
}

impl Drop for IpcSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn ipc_client(conn: UnixStream, paused: &AtomicBool) {
    let Ok(mut out) = conn.try_clone() else { return };
    for line in BufReader::new(conn).lines() {
        let Ok(line) = line else { return };
        if line.trim().is_empty() {
            continue;
        }
        let reply = ipc_reply(&line, paused);
        if writeln!(out, "{reply}").is_err() {
            return;
        }
    }
}

fn ipc_reply(line: &str, paused: &AtomicBool) -> serde_json::Value {
    use serde_json::{json, Value};
    let Ok(req) = serde_json::from_str::<Value>(line) else {
        return json!({"error": "invalid JSON"});
    };
    let id = req.get("request_id").cloned().unwrap_or(json!(0));
    let cmd: Vec<&Value> = req.get("command").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default();
    let name = cmd.first().and_then(|v| v.as_str()).unwrap_or("");
    let prop = cmd.get(1).and_then(|v| v.as_str()).unwrap_or("");
    let ok = |data: Option<Value>| match data {
        Some(d) => json!({"data": d, "error": "success", "request_id": id}),
        None => json!({"error": "success", "request_id": id}),
    };
    match (name, prop) {
        ("get_property", "pause") => ok(Some(json!(paused.load(Ordering::Relaxed)))),
        ("set_property", "pause") => match cmd.get(2).and_then(|v| v.as_bool()) {
            Some(b) => {
                paused.store(b, Ordering::Relaxed);
                ok(None)
            }
            None => json!({"error": "unsupported format for accessing property", "request_id": id}),
        },
        ("cycle", "pause") => {
            paused.fetch_xor(true, Ordering::Relaxed);
            ok(None)
        }
        ("quit", _) => {
            request_stop();
            ok(None)
        }
        _ => json!({"error": "property unavailable", "request_id": id}),
    }
}

// -------------------------------------------------------------- pidfile ----

/// Makes sure only one daemon draws the wallpaper at a time.
struct PidFile(PathBuf);

pub fn pid_path() -> PathBuf {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(dir).join("wall-hunt.pid")
}

/// The pid of a running daemon, if there is one.
pub fn running_pid() -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(pid_path()).ok()?.trim().parse().ok()?;
    let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    (pid != std::process::id() && String::from_utf8_lossy(&cmd).contains("wall-hunt")).then_some(pid)
}

pub fn stop(pid: u32) -> Result<()> {
    let ok = std::process::Command::new("kill").arg(pid.to_string()).status()?.success();
    if !ok {
        bail!("could not stop process {pid}");
    }
    // The daemon folds its scene away before it exits.
    let deadline = Instant::now() + STOP_GRACE + Duration::from_millis(500);
    while Instant::now() < deadline {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    Ok(())
}

impl PidFile {
    fn acquire(replace: bool) -> Result<Self> {
        if let Some(pid) = running_pid() {
            if !replace {
                bail!("a wall-hunt daemon is already running (pid {pid}); use --replace or `wall-hunt stop`");
            }
            stop(pid)?;
        }
        let p = pid_path();
        std::fs::write(&p, std::process::id().to_string())?;
        Ok(PidFile(p))
    }
}

impl Drop for PidFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// ------------------------------------------------------------- handlers ----

impl CompositorHandler for Daemon {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, factor: i32) {
        if let Some(i) = self.index_of(surface) {
            self.outs[i].scale = factor.max(1);
            if let Some(c) = self.outs[i].config.as_ref() {
                let (w, h) = (c.width / self.outs[i].scale.max(1) as u32, c.height / self.outs[i].scale.max(1) as u32);
                if let Err(e) = self.configure_out(i, w, h) {
                    eprintln!("wall-hunt: {e:#}");
                }
            }
        }
    }

    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        let Some(i) = self.index_of(surface) else { return };
        if self.paused.load(Ordering::Relaxed) {
            // Keep the frame clock ticking cheaply, but freeze the scene.
            self.outs[i].last = Instant::now();
            request_frame(&self.outs[i].layer, qh);
            self.outs[i].layer.commit();
            return;
        }
        // A new hit in the music is drawn at the next refresh, not at the
        // next frame under the cap, and the move after it at the full
        // refresh rate for a moment: the eye moves on the beat, not up to a
        // frame later.
        let now = Instant::now();
        if self.beat.count() != self.outs[i].beats {
            self.outs[i].boost_until = now + HIT_BOOST;
        }
        if now + Duration::from_millis(2) >= self.outs[i].next_due || now < self.outs[i].boost_until {
            self.draw(qh, i);
        } else {
            // Not due yet under the frame cap: wait for the next vblank.
            request_frame(&self.outs[i].layer, qh);
            self.outs[i].layer.commit();
        }
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Daemon {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.add_output(qh, output);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        let info = self.output_state.info(&output);
        if let Some(o) = self.outs.iter_mut().find(|o| o.output == output) {
            let (rect, scale) = output_geometry(info.as_ref());
            o.rect = rect;
            o.scale = scale;
        }
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if let Some(i) = self.outs.iter().position(|o| o.output == output) {
            let o = self.outs.remove(i);
            eprintln!("wall-hunt: {} removed", o.name);
        }
    }
}

impl LayerShellHandler for Daemon {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.outs.retain(|o| &o.layer != layer);
    }

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        cfg: LayerSurfaceConfigure,
        _: u32,
    ) {
        let Some(i) = self.outs.iter().position(|o| &o.layer == layer) else { return };
        let first = self.outs[i].config.is_none();
        let (w, h) = cfg.new_size;
        let (w, h) = if w == 0 || h == 0 { (self.outs[i].rect.2 as u32, self.outs[i].rect.3 as u32) } else { (w, h) };
        if let Err(e) = self.configure_out(i, w, h) {
            eprintln!("wall-hunt: {}: {e:#}", self.outs[i].name);
            return;
        }
        if first {
            self.draw(qh, i);
        }
    }
}

impl SeatHandler for Daemon {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Pointer
            && let Some(p) = self.pointer.take()
        {
            p.release();
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for Daemon {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let Some(i) = self.index_of(&e.surface) else { continue };
            let out = &mut self.outs[i];
            match e.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => out.pointer = Some(e.position),
                PointerEventKind::Leave { .. } => out.pointer = None,
                PointerEventKind::Press { button: BTN_LEFT, .. } => {
                    out.pointer = Some(e.position);
                    out.click = true;
                }
                _ => {}
            }
        }
    }
}

delegate_registry!(Daemon);

impl ProvidesRegistryState for Daemon {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(Daemon);
