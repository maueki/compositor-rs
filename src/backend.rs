use softbuffer::{Context as SbContext, Surface as SbSurface};
use std::num::NonZeroU32;
use std::sync::Arc;
use winit::event_loop::{ActiveEventLoop, OwnedDisplayHandle};
use winit::window::{Window, WindowAttributes};

/// Trait for compositor output backends. Implement this to swap out how frames are displayed.
/// Receives a pre-composited framebuffer from the Renderer.
#[allow(dead_code)] // other impls (DRM etc.) will come later
pub trait Backend {
    /// Size of the output in pixels. Used by the Renderer to size the framebuffer.
    fn output_size(&self) -> (u32, u32);
    /// Present a pre-composited XRGB8888 framebuffer to the screen.
    fn present(&mut self, frame: &[u32], width: u32, height: u32);
}

/// Winit-based backend: renders into a window on the host display.
#[allow(dead_code)]
pub struct WinitBackend {
    pub window: Option<Arc<Window>>,
    surface: Option<SbSurface<Arc<Window>, Arc<Window>>>,
    /// Last presented frame, redrawn on RedrawRequested to keep the window valid.
    last_frame: Option<(Vec<u32>, u32, u32)>,
}

#[allow(dead_code)]
impl WinitBackend {
    pub fn new() -> Self {
        Self { window: None, surface: None, last_frame: None }
    }

    pub fn init_window(&mut self, event_loop: &ActiveEventLoop) {
        let attrs = WindowAttributes::default().with_title("compositor-rs");
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => { eprintln!("failed to create window: {err}"); return; }
        };
        let context = match SbContext::new(window.clone()) {
            Ok(c) => c,
            Err(err) => { eprintln!("failed to create softbuffer context: {err}"); return; }
        };
        let surface = match SbSurface::new(&context, window.clone()) {
            Ok(s) => s,
            Err(err) => { eprintln!("failed to create softbuffer surface: {err}"); return; }
        };
        self.surface = Some(surface);
        self.window = Some(window);
    }

    pub fn clear_last_frame(&mut self) {
        self.last_frame = None;
    }

    pub fn redraw(&mut self) {
        if let Some((frame, width, height)) = self.last_frame.clone() {
            self.present(&frame, width, height);
        } else {
            self.fill_solid(0xFF_1A_1A_1A);
        }
    }

    fn fill_solid(&mut self, color: u32) {
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else { return };
        let size = window.inner_size();
        let (w, h) = (size.width, size.height);
        if w == 0 || h == 0 { return; }
        let _ = surface.resize(NonZeroU32::new(w).unwrap(), NonZeroU32::new(h).unwrap());
        if let Ok(mut buf) = surface.buffer_mut() {
            buf.fill(color);
            let _ = buf.present();
        }
    }
}

impl Backend for WinitBackend {
    fn output_size(&self) -> (u32, u32) {
        self.window
            .as_ref()
            .map(|w| { let s = w.inner_size(); (s.width, s.height) })
            .unwrap_or((0, 0))
    }

    fn present(&mut self, frame: &[u32], width: u32, height: u32) {
        let Some(surface) = &mut self.surface else { return };
        if width == 0 || height == 0 { return; }
        if surface.resize(NonZeroU32::new(width).unwrap(), NonZeroU32::new(height).unwrap()).is_err() {
            return;
        }
        let Ok(mut buf) = surface.buffer_mut() else { return };
        buf.copy_from_slice(frame);
        let _ = buf.present();
        self.last_frame = Some((frame.to_vec(), width, height));
    }
}

// --- Vulkan (wgpu) backend ---

/// A GPU frame in flight: holds the swapchain image, its view, and the command encoder.
/// Created by `VulkanBackend::begin_frame`, consumed by `VulkanBackend::end_frame`.
pub struct GpuFrame {
    pub surface_texture: wgpu::SurfaceTexture,
    pub view: wgpu::TextureView,
    pub encoder: wgpu::CommandEncoder,
}

/// wgpu/Vulkan backend: renders into a winit window via the GPU swapchain.
pub struct VulkanBackend {
    // Keep the window alive so the wgpu surface (which holds a raw pointer into it) stays valid.
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    config: wgpu::SurfaceConfiguration,
    surface_format: wgpu::TextureFormat,
}

impl VulkanBackend {
    /// Initialize wgpu with the Vulkan backend and configure the swapchain.
    /// `display` must come from `ActiveEventLoop::owned_display_handle()` so wgpu can resolve
    /// the platform display connection (required by wgpu 29 even for Vulkan on Wayland/X11).
    /// Blocks the calling thread for adapter/device creation.
    pub fn new(window: Arc<Window>, display: OwnedDisplayHandle) -> Self {
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display));
        desc.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);

        // SAFETY: `window` is kept alive in `self.window` for as long as `surface` exists.
        let surface: wgpu::Surface<'static> = unsafe {
            instance.create_surface_unsafe(
                wgpu::SurfaceTargetUnsafe::from_window(&*window)
                    .expect("failed to get window handle"),
            )
        }
        .expect("failed to create wgpu surface");

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::None,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .expect("no Vulkan adapter found");

        // request_device takes only the descriptor in wgpu 29 (no trace path argument).
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("compositor device"),
                ..Default::default()
            },
        ))
        .expect("failed to create wgpu device");

        let caps = surface.get_capabilities(&adapter);
        // Prefer a non-sRGB format so surface pixel values match what the renderer uploads.
        let surface_format = caps
            .formats
            .iter()
            .find(|f| !f.is_srgb())
            .copied()
            .unwrap_or(caps.formats[0]);

        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        Self {
            window,
            surface,
            device: Arc::new(device),
            queue: Arc::new(queue),
            config,
            surface_format,
        }
    }

    pub fn output_size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 { return; }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn device(&self) -> &Arc<wgpu::Device> {
        &self.device
    }

    pub fn queue(&self) -> &Arc<wgpu::Queue> {
        &self.queue
    }

    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.surface_format
    }

    pub fn window(&self) -> &Arc<Window> {
        &self.window
    }

    /// Acquire the next swapchain image and create a command encoder for this frame.
    /// Returns `None` if the surface is not ready (e.g. minimized or temporarily lost).
    pub fn begin_frame(&mut self) -> Option<GpuFrame> {
        // get_current_texture returns an enum (not Result) in wgpu 29.
        let surface_texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                match self.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(t)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
                    _ => return None,
                }
            }
            _ => return None,
        };
        let view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frame encoder"),
        });
        Some(GpuFrame { surface_texture, view, encoder })
    }

    /// Submit the recorded commands and present the swapchain image.
    pub fn end_frame(&self, frame: GpuFrame) {
        self.queue.submit([frame.encoder.finish()]);
        frame.surface_texture.present();
    }
}
