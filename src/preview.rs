//! Preview window. Later this becomes a wlr-layer-shell background surface;
//! the renderer and simulation do not care which surface they draw into.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use glam::vec2;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

use crate::render::{self, Renderer};
use crate::sim::{Input, World};

struct Gpu {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
}

struct App {
    path: PathBuf,
    mtime: Option<SystemTime>,
    last_check: Instant,
    world: World,
    gpu: Option<Gpu>,
    input: Input,
    cursor_px: (f64, f64),
    last: Instant,
    next_frame: Instant,
    paused: bool,
    insts: Vec<render::Inst>,
    error: Option<anyhow::Error>,
}

pub fn run(path: PathBuf) -> Result<()> {
    let scene = crate::load(&path)?;
    let world = World::new(scene);
    let event_loop = EventLoop::new().context("creating event loop")?;
    let mut app = App {
        mtime: mtime(&path),
        path,
        last_check: Instant::now(),
        world,
        gpu: None,
        input: Input::default(),
        cursor_px: (0.0, 0.0),
        last: Instant::now(),
        next_frame: Instant::now(),
        paused: false,
        insts: Vec::new(),
        error: None,
    };
    event_loop.run_app(&mut app)?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn mtime(p: &PathBuf) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl App {
    fn init_gpu(&mut self, el: &ActiveEventLoop) -> Result<()> {
        let attrs = Window::default_attributes()
            .with_title(format!("wall-hunt preview: {}", self.path.display()))
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 720.0));
        let window = Arc::new(el.create_window(attrs)?);
        let instance = render::instance();
        let surface = instance.create_surface(window.clone())?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .context("no compatible GPU adapter")?;
        let (device, queue) = render::request_device(&adapter)?;
        let caps = surface.get_capabilities(&adapter);
        // Shading is tuned in display space, so prefer a non-sRGB format.
        let format = caps.formats.iter().copied().find(|f| f.remove_srgb_suffix() == *f).unwrap_or(caps.formats[0]);
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .context("surface not supported by adapter")?;
        config.format = format;
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&device, &config);
        let renderer = Renderer::new(device, queue, format);
        self.gpu = Some(Gpu { window, surface, config, renderer });
        Ok(())
    }

    fn reload_if_changed(&mut self) {
        if self.last_check.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_check = Instant::now();
        let m = mtime(&self.path);
        if m != self.mtime {
            self.mtime = m;
            match crate::load(&self.path) {
                Ok(scene) => {
                    self.world = World::new(scene);
                    eprintln!("reloaded {}", self.path.display());
                }
                Err(e) => eprintln!("reload failed: {e:#}"),
            }
        }
    }

    fn frame(&mut self) {
        let Some(gpu) = self.gpu.as_mut() else { return };
        let (w, h) = (gpu.config.width, gpu.config.height);
        let aspect = w as f32 / h as f32;
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32();
        self.last = now;

        let scale = h as f64 / 1080.0;
        self.input.mouse = vec2(
            ((self.cursor_px.0 - w as f64 * 0.5) / scale) as f32,
            ((self.cursor_px.1 - h as f64 * 0.5) / scale) as f32,
        );
        if !self.paused {
            self.world.update(dt, self.input, aspect);
        }
        self.input.click = false;
        self.world.emit(aspect, &mut self.insts);

        let tex = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                gpu.surface.configure(&gpu.renderer.device, &gpu.config);
                return;
            }
            _ => return,
        };
        let view = tex.texture.create_view(&Default::default());
        let uniforms = self.world.uniforms(w, h);
        gpu.renderer.draw(&view, &uniforms, &self.insts);
        gpu.window.pre_present_notify();
        gpu.renderer.queue.present(tex);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gpu.is_none()
            && let Err(e) = self.init_gpu(el)
        {
            self.error = Some(e);
            el.exit();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gpu) = self.gpu.as_mut() {
                    gpu.config.width = size.width.max(1);
                    gpu.config.height = size.height.max(1);
                    gpu.surface.configure(&gpu.renderer.device, &gpu.config);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_px = (position.x, position.y);
                self.input.inside = true;
            }
            WindowEvent::CursorLeft { .. } => self.input.inside = false,
            WindowEvent::CursorEntered { .. } => self.input.inside = true,
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                self.input.click = true;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => match event.logical_key {
                Key::Named(NamedKey::Escape) => el.exit(),
                Key::Named(NamedKey::Space) => self.paused = !self.paused,
                Key::Named(NamedKey::F11) => toggle_fullscreen(self.gpu.as_ref()),
                Key::Character(c) => match c.as_str() {
                    "q" => el.exit(),
                    "f" => toggle_fullscreen(self.gpu.as_ref()),
                    "r" => self.world.regrow(),
                    _ => {}
                },
                _ => {}
            },
            WindowEvent::RedrawRequested => {
                self.reload_if_changed();
                self.frame();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        // Frame cap from the scene, so a 30 fps wallpaper does not burn a 144 Hz GPU budget.
        let period = Duration::from_secs_f64(1.0 / self.world.fps() as f64);
        let now = Instant::now();
        if now >= self.next_frame {
            self.next_frame = (self.next_frame + period).max(now);
            if let Some(gpu) = &self.gpu {
                gpu.window.request_redraw();
            }
        }
        el.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
    }
}

fn toggle_fullscreen(gpu: Option<&Gpu>) {
    if let Some(g) = gpu {
        let next = if g.window.fullscreen().is_some() { None } else { Some(Fullscreen::Borderless(None)) };
        g.window.set_fullscreen(next);
    }
}
