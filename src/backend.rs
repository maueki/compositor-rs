use softbuffer::{Context as SbContext, Surface as SbSurface};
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
}

impl WinitBackend {
    pub fn new() -> Self {
        Self { window: None, surface: None }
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
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else { return };
        let size = window.inner_size();
        let (w, h) = (size.width, size.height);
        if w == 0 || h == 0 { return; }

        if surface.resize(
            std::num::NonZeroU32::new(w).unwrap(),
            std::num::NonZeroU32::new(h).unwrap(),
        ).is_err() { return; }

        if let Ok(mut buf) = surface.buffer_mut() {
            buf.fill(0xFF_1A_1A_1A); // dark gray until client pixels are blitted
            let _ = buf.present();
        }
    }
}

impl Backend for WinitBackend {
    fn present(&mut self, _pixels: &[u8], _width: u32, _height: u32, _stride: u32) {
        // TODO: blit client pixels into the window
    }
}
