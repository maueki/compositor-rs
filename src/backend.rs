use bytemuck::cast_slice;
use softbuffer::{Context as SbContext, Surface as SbSurface};
use std::num::NonZeroU32;
use std::sync::Arc;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes};

/// Trait for compositor output backends. Implement this to swap out how frames are presented.
#[allow(dead_code)] // other impls (DRM etc.) will come later
pub trait Backend {
    fn present(&mut self, pixels: &[u8], width: u32, height: u32, stride: u32);
}

/// Winit-based backend: renders into a window on the host display.
pub struct WinitBackend {
    pub window: Option<Arc<Window>>,
    surface: Option<SbSurface<Arc<Window>, Arc<Window>>>,
    /// Last committed frame; redrawn on RedrawRequested so the window stays valid.
    last_frame: Option<(Vec<u8>, u32, u32, u32)>,
}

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

    pub fn redraw(&mut self) {
        if let Some((pixels, width, height, stride)) = self.last_frame.as_ref() {
            let (pixels, width, height, stride) = (pixels.clone(), *width, *height, *stride);
            self.blit(&pixels, width, height, stride);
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

    fn blit(&mut self, pixels: &[u8], width: u32, height: u32, stride: u32) {
        let (Some(_), Some(surface)) = (&self.window, &mut self.surface) else { return };
        if width == 0 || height == 0 { return; }
        if surface.resize(NonZeroU32::new(width).unwrap(), NonZeroU32::new(height).unwrap()).is_err() {
            return;
        }
        let Ok(mut buf) = surface.buffer_mut() else { return };

        // wl_shm XRGB8888/ARGB8888 on little-endian is 0xAARRGGBB per u32,
        // which matches softbuffer's 0x00RRGGBB format (high byte ignored).
        let src: &[u32] = cast_slice(pixels);
        let stride_px = stride as usize / 4;
        for y in 0..height as usize {
            let src_row = &src[y * stride_px..y * stride_px + width as usize];
            let dst_row = &mut buf[y * width as usize..(y + 1) * width as usize];
            dst_row.copy_from_slice(src_row);
        }
        let _ = buf.present();
    }
}

impl Backend for WinitBackend {
    fn present(&mut self, pixels: &[u8], width: u32, height: u32, stride: u32) {
        self.last_frame = Some((pixels.to_vec(), width, height, stride));
        self.blit(pixels, width, height, stride);
    }
}
