mod beat;
mod daemon;
mod font;
mod format;
mod gaze;
mod preview;
mod render;
mod scene;
mod sim;
mod theme;

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use glam::vec2;

use crate::scene::Scene;
use crate::sim::{Gaze, Input, World};

const USAGE: &str = "\
wall-hunt: procedural live wallpapers

USAGE:
  wall-hunt daemon <scene> [--layer background|bottom] [--fps N] [--output NAME]... [--ipc SOCKET] [--replace] [ACCENT]
  wall-hunt stop
  wall-hunt preview <scene.toml|scene.lwall>
  wall-hunt pack <scene.toml> [out.lwall]
  wall-hunt unpack <scene.lwall> [out.toml]
  wall-hunt info <scene.lwall|scene.toml>
  wall-hunt render <scene> <out.png> [--time SECONDS] [--size WxH] [--mouse X,Y] [--gaze X,Y] [--look-away] [--crack] [--scared] [--click-at SECONDS] [--close-at SECONDS] [ACCENT]

Preview keys: Esc/Q quit, F fullscreen, R regrow, Space pause.
In preview and daemon mode, the scene file is reloaded when it changes.

daemon draws the scene as the desktop wallpaper on wlr-layer-shell
compositors (Hyprland, Sway, ...), one surface per monitor.
  --layer   background (default) or bottom; use bottom when another program,
            such as a quickshell desktop, draws its own wallpaper on top
  --fps     frame rate cap, overrides the scene's
  --output  only these monitors (repeatable), e.g. --output eDP-1
  --ipc     create an mpv-style JSON IPC socket at SOCKET; it supports the
            `pause` property, so mpvpaper controls (Illogical Impulse) work
  --replace stop an already running daemon first

ACCENT: light colour accents on the eye, rings, glow and click wave.
  --accent #RRGGBB[,#RRGGBB]  fixed primary (and secondary) colour
  --accent-from-ii            follow the Illogical Impulse theme: the primary
                              and secondary colours it generated for its UI
  --accent-strength K         0..1, default 1";

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        println!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    match cmd.as_str() {
        "preview" => preview::run(PathBuf::from(arg(rest, 0)?)),
        "daemon" => daemon_cmd(rest),
        "stop" => match daemon::running_pid() {
            Some(pid) => {
                daemon::stop(pid)?;
                println!("stopped wall-hunt daemon (pid {pid})");
                Ok(())
            }
            None => {
                println!("no wall-hunt daemon is running");
                Ok(())
            }
        },
        "pack" => pack(rest),
        "unpack" => unpack(rest),
        "info" => info(Path::new(arg(rest, 0)?)),
        "render" => render(rest),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => bail!("unknown command `{other}`\n\n{USAGE}"),
    }
}

fn daemon_cmd(args: &[String]) -> Result<()> {
    let scene = PathBuf::from(arg(args, 0)?);
    let scene = scene.canonicalize().with_context(|| format!("scene not found: {}", scene.display()))?;
    let layer = daemon::parse_layer(flag(args, "--layer").unwrap_or("background"))?;
    let fps = flag(args, "--fps").map(str::parse).transpose().context("--fps must be a number")?;
    let outputs = args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == "--output")
        .filter_map(|(i, _)| args.get(i + 1).cloned())
        .collect();
    let replace = args.iter().any(|a| a == "--replace");
    let ipc = flag(args, "--ipc").map(PathBuf::from);
    let accent = theme::from_args(args)?;
    daemon::run(daemon::Options { scene, layer, fps, outputs, replace, ipc, accent })
}

fn arg(args: &[String], i: usize) -> Result<&str> {
    args.get(i).map(String::as_str).with_context(|| format!("missing argument\n\n{USAGE}"))
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// Loads a scene from TOML source or a packed `.lwall` file (detected by magic bytes).
pub fn load(path: &Path) -> Result<Scene> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.starts_with(format::MAGIC) {
        format::decode(&bytes).with_context(|| format!("decoding {}", path.display()))
    } else {
        let text = std::str::from_utf8(&bytes).context("scene source is not UTF-8")?;
        toml::from_str(text).with_context(|| format!("parsing {}", path.display()))
    }
}

fn pack(args: &[String]) -> Result<()> {
    let src = Path::new(arg(args, 0)?);
    let out = args.get(1).map(PathBuf::from).unwrap_or_else(|| src.with_extension("lwall"));
    let scene = load(src)?;
    let bytes = format::encode(&scene)?;
    std::fs::write(&out, &bytes).with_context(|| format!("writing {}", out.display()))?;
    let src_len = std::fs::metadata(src)?.len();
    println!("{} -> {} ({} bytes, source {} bytes)", src.display(), out.display(), bytes.len(), src_len);
    Ok(())
}

fn unpack(args: &[String]) -> Result<()> {
    let src = Path::new(arg(args, 0)?);
    let out = args.get(1).map(PathBuf::from).unwrap_or_else(|| src.with_extension("toml"));
    let scene = load(src)?;
    std::fs::write(&out, toml::to_string_pretty(&scene)?)?;
    println!("{} -> {}", src.display(), out.display());
    Ok(())
}

fn info(path: &Path) -> Result<()> {
    let bytes = std::fs::read(path)?;
    if bytes.starts_with(format::MAGIC) {
        format::verify(&bytes)?;
        println!("{}: {} bytes, format v{}", path.display(), bytes.len(), u16::from_le_bytes([bytes[4], bytes[5]]));
        for (c, _) in format::chunks(&bytes)? {
            println!(
                "  chunk {} stored {} B, raw {} B, flags {:#x}",
                String::from_utf8_lossy(&c.tag),
                c.stored_len,
                c.raw_len,
                c.flags
            );
        }
    }
    let scene = load(path)?;
    println!("name: {}  author: {}  fps cap: {}", scene.meta.name, scene.meta.author, scene.meta.fps);
    for (i, l) in scene.layers.iter().enumerate() {
        let kinds: Vec<String> = l
            .elements
            .iter()
            .map(|e| format!("{:?}", e).split('(').next().unwrap_or("?").to_lowercase())
            .collect();
        println!("  layer {i}: depth {:.2} blur {:.1} fog {:.2}: {}", l.depth, l.blur, l.fog, kinds.join(", "));
    }
    Ok(())
}

/// Renders one frame headless. Simulates from t=0 at 60 Hz so growth and
/// springs are in the same state as in a live preview.
fn render(args: &[String]) -> Result<()> {
    let scene = load(Path::new(arg(args, 0)?))?;
    let out = PathBuf::from(arg(args, 1)?);
    let time: f32 = flag(args, "--time").map(str::parse).transpose()?.unwrap_or(8.0);
    let (w, h) = match flag(args, "--size") {
        Some(s) => {
            let (a, b) = s.split_once('x').context("--size must be WxH")?;
            (a.parse()?, b.parse()?)
        }
        None => (1920u32, 1080u32),
    };
    let mouse = match flag(args, "--mouse") {
        Some(s) => {
            let (a, b) = s.split_once(',').context("--mouse must be X,Y in canvas units")?;
            Some(vec2(a.parse()?, b.parse()?))
        }
        None => None,
    };
    let gaze = match flag(args, "--gaze") {
        Some(s) => {
            let (a, b) = s.split_once(',').context("--gaze must be X,Y in canvas units")?;
            Some(Gaze { at: vec2(a.parse()?, b.parse()?), look: true, dilate: 1.0, away: false, crack: false })
        }
        None => None,
    };
    // As while a password is typed in a focused terminal: the eye looks
    // away from the --gaze point (by default one below the eye).
    let gaze = match (gaze, args.iter().any(|a| a == "--look-away")) {
        (g, false) => g,
        (Some(g), true) => Some(Gaze { away: true, ..g }),
        (None, true) => Some(Gaze { at: vec2(0.0, 400.0), away: true, ..Gaze::default() }),
    };
    // As while hashcat or aircrack-ng runs in a focused terminal.
    let gaze = match (gaze, args.iter().any(|a| a == "--crack")) {
        (g, false) => g,
        (Some(g), true) => Some(Gaze { crack: true, ..g }),
        (None, true) => Some(Gaze { crack: true, ..Gaze::default() }),
    };
    // As while no window has focus and the mouse is still.
    let scared = args.iter().any(|a| a == "--scared");
    let click_at: Option<f32> = flag(args, "--click-at").map(str::parse).transpose()?;
    let close_at: Option<f32> = flag(args, "--close-at").map(str::parse).transpose()?;
    let aspect = w as f32 / h as f32;
    let mut world = World::new(scene);
    let dt = 1.0 / 60.0;
    let steps = (time / dt).round() as u32;
    let mut clicked = false;
    for i in 0..steps {
        let t = i as f32 * dt;
        let click = click_at.is_some_and(|c| !clicked && t >= c);
        clicked |= click;
        if close_at.is_some_and(|c| t >= c) {
            world.close();
        }
        let input = Input { mouse: mouse.unwrap_or_default(), inside: mouse.is_some(), click, gaze, scared, ..Input::default() };
        world.update(dt, input, aspect);
    }
    let mut insts = Vec::new();
    world.emit(aspect, &mut insts);
    let mut uniforms = world.uniforms(w, h);
    theme::from_args(args)?.apply(0.0, &mut uniforms);
    let pixels = render::render_offscreen(w, h, &uniforms, &insts)?;
    let file = std::fs::File::create(&out)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&pixels)?;
    println!("wrote {} ({} primitives)", out.display(), insts.len());
    Ok(())
}
