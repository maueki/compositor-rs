use bytemuck::cast_slice;
use std::sync::Arc;

/// A committed surface buffer ready to be composited by a Renderer.
pub enum CommittedBuffer {
    Shm { pixels: Vec<u8>, width: u32, height: u32, stride: u32 },
}

/// Composites surfaces into a framebuffer. Independent of how the result is displayed.
#[allow(dead_code)]
pub trait Renderer {
    /// Start a new frame of the given output dimensions, clearing the framebuffer.
    fn begin_frame(&mut self, width: u32, height: u32);
    /// Composite one surface buffer at position (x, y) into the current frame.
    fn render_surface(&mut self, buffer: &CommittedBuffer, x: u32, y: u32);
    /// Finish compositing and return the completed framebuffer as 0x00RRGGBB u32 pixels.
    fn end_frame(&self) -> &[u32];
}

/// CPU-based renderer using simple pixel copies. No blending for now.
#[allow(dead_code)]
pub struct SoftwareRenderer {
    framebuffer: Vec<u32>,
    width: u32,
    height: u32,
}

#[allow(dead_code)]
impl SoftwareRenderer {
    pub fn new() -> Self {
        Self { framebuffer: Vec::new(), width: 0, height: 0 }
    }
}

impl Renderer for SoftwareRenderer {
    fn begin_frame(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.framebuffer.resize((width * height) as usize, 0xFF_1A_1A_1A);
    }

    fn render_surface(&mut self, buffer: &CommittedBuffer, x: u32, y: u32) {
        let CommittedBuffer::Shm { pixels, width: src_w, height: src_h, stride } = buffer;

        // wl_shm XRGB8888/ARGB8888 on little-endian is 0xAARRGGBB per u32,
        // which matches softbuffer's 0x00RRGGBB format (high byte ignored).
        let src: &[u32] = cast_slice(pixels);
        let stride_px = *stride as usize / 4;

        for row in 0..*src_h as usize {
            let dst_y = y as usize + row;
            if dst_y >= self.height as usize { break; }

            let src_row = &src[row * stride_px..row * stride_px + *src_w as usize];
            let dst_start = dst_y * self.width as usize + x as usize;
            let dst_end = dst_start + *src_w as usize;
            if dst_end > self.framebuffer.len() { break; }

            self.framebuffer[dst_start..dst_end].copy_from_slice(src_row);
        }
    }

    fn end_frame(&self) -> &[u32] {
        &self.framebuffer
    }
}

// --- Vulkan (wgpu) renderer ---

/// GPU renderer that uploads shm pixel data as textures and composites them
/// onto the swapchain image using a fullscreen quad pipeline.
pub struct VulkanRenderer {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl VulkanRenderer {
    pub fn new(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        surface_format: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("surface shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("surface bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("surface pipeline layout"),
            // wgpu 29: bind_group_layouts takes &[Option<&BindGroupLayout>]; immediate_size replaces push_constant_ranges.
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("surface pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("surface sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        Self { device, queue, pipeline, bind_group_layout, sampler }
    }

    /// Composite all committed surfaces onto `view` using the given command encoder.
    /// Clears to a dark background color first; does nothing extra if `surfaces` is empty.
    pub fn render(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        surfaces: &[CommittedBuffer],
    ) {
        // Upload each surface to a GPU texture before borrowing the encoder for the render pass.
        // (Texture creation would conflict with the encoder borrow inside the render pass.)
        struct GpuSurface {
            _tex: wgpu::Texture,       // keep alive through the render pass
            _tex_view: wgpu::TextureView,
            bind_group: wgpu::BindGroup,
        }

        let gpu_surfaces: Vec<GpuSurface> = surfaces
            .iter()
            .map(|buf| {
                let CommittedBuffer::Shm { pixels, width, height, stride } = buf;

                // XRGB8888 in memory on little-endian: [B, G, R, X] per pixel.
                // Bgra8Unorm stores [B, G, R, A] — identical layout, X is used as A (ignored in shader).
                let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("shm surface texture"),
                    size: wgpu::Extent3d { width: *width, height: *height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });

                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(*stride),
                        rows_per_image: None,
                    },
                    wgpu::Extent3d { width: *width, height: *height, depth_or_array_layers: 1 },
                );

                let tex_view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("shm bind group"),
                    layout: &self.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&tex_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                });

                GpuSurface { _tex: tex, _tex_view: tex_view, bind_group }
            })
            .collect();

        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("surface render pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None, // None unless view is a 3D texture slice
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.1, g: 0.1, b: 0.1, a: 1.0 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        rpass.set_pipeline(&self.pipeline);
        for gs in &gpu_surfaces {
            rpass.set_bind_group(0, &gs.bind_group, &[]);
            rpass.draw(0..6, 0..1);
        }
    }
}
