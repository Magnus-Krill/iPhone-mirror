//! wgpu renderer: the newest video frame letterboxed into a rounded, optionally bordered window.

use crate::media::Frame;
use anyhow::{Context, Result};
use std::sync::Arc;
use winit::window::Window;

const SHADER: &str = r#"
struct U {
    size: vec2f, radius: f32, border: f32,
    rect: vec4f,
    border_color: vec4f,
    bg: vec4f,
    // x: video present, yz: local cursor position, w: cursor radius (0 = none)
    has_tex: vec4f,
}
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var t: texture_2d<f32>;
@group(0) @binding(2) var s: sampler;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

fn rounded_box(p: vec2f, half: vec2f, r: f32) -> f32 {
    let q = abs(p) - half + r;
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@fragment fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = pos.xy;
    let d = rounded_box(p - u.size * 0.5, u.size * 0.5, u.radius);
    let a = clamp(0.5 - d, 0.0, 1.0);
    var c = u.bg.rgb;
    if (u.has_tex.x > 0.5 && all(p >= u.rect.xy) && all(p < u.rect.zw)) {
        c = textureSampleLevel(t, s, (p - u.rect.xy) / (u.rect.zw - u.rect.xy), 0.0).rgb;
    }
    if (u.border > 0.0 && d > -u.border) {
        c = u.border_color.rgb;
    }
    let cd = distance(p, u.has_tex.yz);
    if (cd < u.has_tex.w) {
        c = select(vec3f(0.95), vec3f(0.1), cd > u.has_tex.w - 1.5);
    }
    return vec4f(c * a, a);
}
"#;

/// How the window should look this frame.
pub struct Look {
    pub radius: f32,
    pub border: f32,
    pub border_color: [f32; 3],
    /// Local pointer in window pixels, drawn on top of the video.
    pub cursor: Option<[f32; 2]>,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniforms: wgpu::Buffer,
    texture: wgpu::Texture,
    bind: wgpu::BindGroup,
    has_video: bool,
}

impl Renderer {
    pub fn new(window: Arc<Window>) -> Result<Self> {
        let instance = wgpu::Instance::default();
        let size = window.inner_size();
        let surface = instance
            .create_surface(window)
            .context("creating surface")?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .context("no GPU adapter")?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.has_srgb_suffix())
            .unwrap_or(caps.formats[0]);
        // Premultiplied alpha makes the rounded corners transparent where the compositor allows it.
        let alpha_mode = [
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::Opaque,
        ]
        .into_iter()
        .find(|m| caps.alpha_modes.contains(m))
        .unwrap_or(caps.alpha_modes[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            // Mailbox shows a new frame at the next compositor repaint instead of queueing behind
            // the previous one, which saves up to one refresh.
            present_mode: if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
                wgpu::PresentMode::Mailbox
            } else {
                wgpu::PresentMode::AutoVsync
            },
            desired_maximum_frame_latency: 1,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 80,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (texture, bind) = Self::make_texture(&device, &layout, &sampler, &uniforms, 1, 1);
        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            layout,
            sampler,
            uniforms,
            texture,
            bind,
            has_video: false,
        })
    }

    fn make_texture(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        uniforms: &wgpu::Buffer,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::BindGroup) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        (texture, bind)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.config.width = width.max(1);
        self.config.height = height.max(1);
        self.surface.configure(&self.device, &self.config);
    }

    pub fn upload(&mut self, f: &Frame) {
        if (self.texture.width(), self.texture.height()) != (f.width, f.height) {
            (self.texture, self.bind) = Self::make_texture(
                &self.device,
                &self.layout,
                &self.sampler,
                &self.uniforms,
                f.width,
                f.height,
            );
        }
        self.queue.write_texture(
            self.texture.as_image_copy(),
            &f.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(f.width * 4),
                rows_per_image: None,
            },
            self.texture.size(),
        );
        self.has_video = true;
    }

    /// Size of the shown video in pixels, if any.
    pub fn video_size(&self) -> Option<(u32, u32)> {
        self.has_video
            .then(|| (self.texture.width(), self.texture.height()))
    }

    /// Where the video is drawn inside the window, in physical pixels: (x0, y0, x1, y1).
    pub fn video_rect(&self) -> [f32; 4] {
        let (ww, wh) = (self.config.width as f32, self.config.height as f32);
        let (vw, vh) = (self.texture.width() as f32, self.texture.height() as f32);
        let scale = (ww / vw).min(wh / vh);
        let (w, h) = (vw * scale, vh * scale);
        let (x, y) = ((ww - w) / 2.0, (wh - h) / 2.0);
        [x, y, x + w, y + h]
    }

    pub fn render(&mut self, look: &Look) {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
        };
        let rect = self.video_rect();
        let [r, g, b] = look.border_color;
        let cursor = look.cursor.unwrap_or_default();
        let u: [f32; 20] = [
            self.config.width as f32,
            self.config.height as f32,
            look.radius,
            look.border,
            rect[0],
            rect[1],
            rect[2],
            rect[3],
            r,
            g,
            b,
            1.0,
            0.004,
            0.004,
            0.005,
            1.0,
            if self.has_video { 1.0 } else { 0.0 },
            cursor[0],
            cursor[1],
            if look.cursor.is_some() { 7.0 } else { 0.0 },
        ];
        let bytes: Vec<u8> = u.iter().flat_map(|v| v.to_ne_bytes()).collect();
        self.queue.write_buffer(&self.uniforms, 0, &bytes);
        let view = frame.texture.create_view(&Default::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
        self.queue.present(frame);
    }
}
