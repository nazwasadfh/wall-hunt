//! GPU side: instanced quads drawn with the engraving shader, one pipeline per primitive kind.

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};

pub const KIND_BG: u32 = 0;
pub const KIND_BRANCH: u32 = 1;
pub const KIND_LEAF: u32 = 2;
pub const KIND_SKULL: u32 = 3;
pub const KIND_RING: u32 = 4;
pub const KIND_GLOW: u32 = 5;
pub const KIND_BOLT: u32 = 6;
pub const KIND_BONE: u32 = 7;
pub const KIND_STREAK: u32 = 8;
pub const KIND_OVERLAY: u32 = 9;
pub const KIND_HEART: u32 = 10;
pub const KIND_EYE: u32 = 11;
pub const KIND_WAVE: u32 = 12;
pub const KIND_GLYPH: u32 = 13;

/// Fragment entry point for each kind, in KIND_ order.
const FS_ENTRIES: [&str; 14] = [
    "fs_bg", "fs_branch", "fs_leaf", "fs_skull", "fs_ring", "fs_glow", "fs_bolt",
    "fs_bone", "fs_streak", "fs_overlay", "fs_heart", "fs_eye", "fs_wave", "fs_glyph",
];

/// One drawn primitive. Field meaning of `p0`/`p1` depends on `kind`, see shader.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Inst {
    pub center: [f32; 2],
    pub axis: [f32; 2],
    pub half: [f32; 2],
    pub kind: u32,
    pub seed: f32,
    pub p0: [f32; 4],
    pub p1: [f32; 4],
    /// blur px, fog, opacity, tone
    pub style: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, Default)]
pub struct Uniforms {
    pub res: [f32; 2],
    pub scale: f32,
    pub time: f32,
    pub mouse: [f32; 2],
    pub flash: f32,
    pub grain: f32,
    pub bg: [f32; 4],
    pub paper: [f32; 4],
    pub ink: [f32; 4],
    pub misc: [f32; 4],
    /// Theme accent: rgb, strength in w (0 = monochrome).
    pub accent: [f32; 4],
    /// Second accent colour: rgb, w unused.
    pub accent2: [f32; 4],
}

pub struct Renderer {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// One pipeline per kind, indexed by the KIND_ constants.
    pipelines: Vec<wgpu::RenderPipeline>,
    ubuf: wgpu::Buffer,
    bind: wgpu::BindGroup,
    ibuf: wgpu::Buffer,
    icap: usize,
}

impl Renderer {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("engrave"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Uint32, 4 => Float32,
            5 => Float32x4, 6 => Float32x4, 7 => Float32x4
        ];
        let make = |entry: &str| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Inst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let pipelines = FS_ENTRIES.iter().map(|e| make(e)).collect();
        let icap = 4096;
        let ibuf = Self::make_ibuf(&device, icap);
        Self { device, queue, pipelines, ubuf, bind, ibuf, icap }
    }

    fn make_ibuf(device: &wgpu::Device, cap: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances"),
            size: (cap * std::mem::size_of::<Inst>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    pub fn draw(&mut self, view: &wgpu::TextureView, uniforms: &Uniforms, insts: &[Inst]) {
        if insts.len() > self.icap {
            self.icap = insts.len().next_power_of_two();
            self.ibuf = Self::make_ibuf(&self.device, self.icap);
        }
        self.queue.write_buffer(&self.ubuf, 0, bytemuck::bytes_of(uniforms));
        self.queue.write_buffer(&self.ibuf, 0, bytemuck::cast_slice(insts));
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.bind, &[]);
            pass.set_vertex_buffer(0, self.ibuf.slice(..));
            // Each run of one kind is a draw call with that kind's pipeline, so
            // the painting order stays the order of `insts`.
            let mut start = 0;
            while start < insts.len() {
                let kind = insts[start].kind;
                let end = insts[start..].iter().position(|i| i.kind != kind).map_or(insts.len(), |n| start + n);
                if let Some(p) = self.pipelines.get(kind as usize) {
                    pass.set_pipeline(p);
                    pass.draw(0..6, start as u32..end as u32);
                }
                start = end;
            }
        }
        self.queue.submit([enc.finish()]);
    }
}

pub fn instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
}

pub fn request_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue)> {
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).context("creating GPU device")
}

/// Renders a single frame into an RGBA8 image without opening a window.
pub fn render_offscreen(width: u32, height: u32, uniforms: &Uniforms, insts: &[Inst]) -> Result<Vec<u8>> {
    let inst = instance();
    let adapter = pollster::block_on(inst.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        ..Default::default()
    }))
    .context("no GPU adapter")?;
    let (device, queue) = request_device(&adapter)?;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut r = Renderer::new(device, queue, format);
    let tex = r.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("target"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = tex.create_view(&Default::default());
    r.draw(&view, uniforms, insts);

    let row = (width * 4).div_ceil(256) * 256;
    let buf = r.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: (row * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = r.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    r.queue.submit([enc.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    r.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None })?;
    let data = buf.slice(..).get_mapped_range().map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height as usize {
        let start = y * row as usize;
        out.extend_from_slice(&data[start..start + width as usize * 4]);
    }
    Ok(out)
}
