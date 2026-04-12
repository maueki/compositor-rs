use anyhow::Context;
use calloop::{generic::Generic, EventLoop, Interest, Mode, PostAction};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::time::Duration;
use wayland_protocols::xdg::shell::server::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_server::{
    backend::{ClientData, ClientId, DisconnectReason, ObjectId},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_callback::WlCallback,
        wl_compositor::{self, WlCompositor},
        wl_shm::{self, WlShm},
        wl_shm_pool::{self, WlShmPool},
        wl_surface::{self, WlSurface},
    },
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource, WEnum,
};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop as WinitEventLoop};
use winit::window::{WindowAttributes, WindowId};

mod backend;
mod drm_dev;
mod renderer;
use backend::{GpuFrame, VulkanBackend};
use renderer::{CommittedBuffer, VulkanRenderer};

// --- wayland state ---

/// Per-surface state stored in State, keyed by ObjectId.
/// Stored here rather than in SurfaceData because Dispatch::request gives
/// only &D (immutable) for user data; mutable access requires going through State.
#[derive(Default)]
struct SurfaceState {
    /// Frame callbacks waiting to be fired on the next commit.
    pending_frame_callbacks: Vec<WlCallback>,
    /// Buffer attached but not yet committed.
    pending_buffer: Option<WlBuffer>,
}

/// Events emitted by the compositor during dispatch, consumed by App to drive the renderer.
/// State has no knowledge of how frames are composited or displayed.
enum CompositorEvent {
    SurfaceCommitted { buffer: CommittedBuffer },
}

/// Global compositor state.
#[derive(Default)]
struct State {
    surfaces: Vec<WlSurface>,
    surface_states: HashMap<ObjectId, SurfaceState>,
    pending_events: Vec<CompositorEvent>,
}

/// Per-surface user data. Currently empty; will hold surface state (buffer, damage, etc.).
#[derive(Debug, Default)]
struct SurfaceData;

/// User data for XdgSurface. Holds the WlSurface this xdg_surface was created for,
/// so that xdg_surface requests can be associated with the underlying surface.
struct XdgSurfaceData {
    #[allow(dead_code)] // will be used when rendering reads back the associated surface
    wl_surface: WlSurface,
}

/// User data for WlShmPool.
struct ShmPoolData {
    // Arc so the fd can be shared with every WlBuffer created from this pool.
    fd: Arc<std::os::fd::OwnedFd>,
    #[allow(dead_code)] // will be used to validate buffer offsets against pool size
    size: i32,
}

/// User data for WlBuffer created from a shm pool.
struct ShmBufferData {
    fd: Arc<std::os::fd::OwnedFd>, // shared with the parent ShmPoolData
    offset: i32,
    width: i32,
    height: i32,
    stride: i32,
    #[allow(dead_code)]
    format: WEnum<wl_shm::Format>,
}

/// Per-client user data. Currently a no-op placeholder.
struct MyClientData;

impl ClientData for MyClientData {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

// --- wl_compositor ---

/// Handles a client binding to the wl_compositor global.
impl GlobalDispatch<WlCompositor, (), State> for State {
    fn bind(
        _state: &mut State,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WlCompositor>,
        _global_data: &(),
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, ());
    }
}

/// Handles requests sent to a bound wl_compositor object.
impl Dispatch<WlCompositor, (), State> for State {
    fn request(
        state: &mut State,
        _client: &Client,
        _resource: &WlCompositor,
        request: wl_compositor::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_compositor::Request::CreateSurface { id } => {
                let surface = data_init.init(id, SurfaceData::default());
                eprintln!("wl_compositor.create_surface -> {:?}", surface);
                state.surfaces.push(surface);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSurface, SurfaceData, State> for State {
    fn request(
        state: &mut State,
        _client: &Client,
        resource: &WlSurface,
        request: wl_surface::Request,
        _data: &SurfaceData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let surface_state = state.surface_states.entry(resource.id()).or_default();
        match request {
            wl_surface::Request::Attach { buffer, .. } => {
                surface_state.pending_buffer = buffer;
            }
            wl_surface::Request::Frame { callback } => {
                let callback = data_init.init(callback, ());
                surface_state.pending_frame_callbacks.push(callback);
            }
            wl_surface::Request::Commit => {
                // Fire all pending frame callbacks so the client's animation loop continues.
                // Use time=0 for now; a real compositor would pass milliseconds since boot.
                for cb in surface_state.pending_frame_callbacks.drain(..) {
                    cb.done(0);
                }
                if let Some(buffer) = surface_state.pending_buffer.take() {
                    if let Some(buf_data) = buffer.data::<ShmBufferData>() {
                        if let Some(pixels) = read_shm_pixels(buf_data) {
                            state.pending_events.push(CompositorEvent::SurfaceCommitted {
                                buffer: CommittedBuffer::Shm {
                                    pixels,
                                    width: buf_data.width as u32,
                                    height: buf_data.height as u32,
                                    stride: buf_data.stride as u32,
                                },
                            });
                        }
                    }
                    // Release the buffer back to the client so it can reuse it.
                    buffer.release();
                }
            }
            // wayland-server destroys the resource automatically; nothing to do here.
            wl_surface::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, (), State> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        _resource: &WlCallback,
        _request: wayland_server::protocol::wl_callback::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        // WlCallback has no requests; this impl is required by the type system.
    }
}

// --- wl_shm ---

impl GlobalDispatch<WlShm, (), State> for State {
    fn bind(
        _state: &mut State,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WlShm>,
        _global_data: &(),
        data_init: &mut DataInit<'_, State>,
    ) {
        let shm = data_init.init(resource, ());
        // ARGB8888 and XRGB8888 are the two formats every compositor must support.
        shm.format(wl_shm::Format::Argb8888);
        shm.format(wl_shm::Format::Xrgb8888);
    }
}

impl Dispatch<WlShm, (), State> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        _resource: &WlShm,
        request: wl_shm::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_shm::Request::CreatePool { id, fd, size } => {
                data_init.init(id, ShmPoolData { fd: Arc::new(fd), size });
            }
            _ => {}
        }
    }
}

impl Dispatch<WlShmPool, ShmPoolData, State> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        _resource: &WlShmPool,
        request: wl_shm_pool::Request,
        data: &ShmPoolData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_shm_pool::Request::CreateBuffer { id, offset, width, height, stride, format } => {
                data_init.init(id, ShmBufferData { fd: data.fd.clone(), offset, width, height, stride, format });
            }
            wl_shm_pool::Request::Destroy => {}
            wl_shm_pool::Request::Resize { .. } => {}
            _ => {}
        }
    }
}

impl Dispatch<WlBuffer, ShmBufferData, State> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        _resource: &WlBuffer,
        request: wl_buffer::Request,
        _data: &ShmBufferData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            // wayland-server destroys the resource automatically; nothing to do here.
            wl_buffer::Request::Destroy => {}
            _ => {}
        }
    }
}

// --- xdg_shell ---

impl GlobalDispatch<XdgWmBase, (), State> for State {
    fn bind(
        _state: &mut State,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<XdgWmBase>,
        _global_data: &(),
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<XdgWmBase, (), State> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        resource: &XdgWmBase,
        request: xdg_wm_base::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            xdg_wm_base::Request::GetXdgSurface { id, surface } => {
                eprintln!("xdg_wm_base.get_xdg_surface -> {:?}", surface);
                data_init.init(id, XdgSurfaceData { wl_surface: surface });
            }
            // The client sends ping; we must pong to prove we're alive.
            xdg_wm_base::Request::Pong { serial } => {
                resource.ping(serial);
            }
            xdg_wm_base::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<XdgSurface, XdgSurfaceData, State> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        resource: &XdgSurface,
        request: xdg_surface::Request,
        _data: &XdgSurfaceData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            xdg_surface::Request::GetToplevel { id } => {
                let toplevel = data_init.init(id, ());
                // Send an empty configure to let the client choose its own size,
                // followed by xdg_surface.configure to complete the handshake.
                toplevel.configure(0, 0, vec![]);
                resource.configure(0);
            }
            // The client calls ack_configure after receiving our configure event;
            // we don't need to track the serial here yet.
            xdg_surface::Request::AckConfigure { serial: _ } => {}
            xdg_surface::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<XdgToplevel, (), State> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        _resource: &XdgToplevel,
        request: xdg_toplevel::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            xdg_toplevel::Request::Destroy => {}
            _ => {}
        }
    }
}

/// mmap the shm pool fd and copy the buffer's pixel region into a Vec.
fn read_shm_pixels(buf: &ShmBufferData) -> Option<Vec<u8>> {
    let mmap = memmap2::MmapRaw::map_raw(buf.fd.as_raw_fd()).ok()?;
    let start = buf.offset as usize;
    let len = (buf.height * buf.stride) as usize;
    let data = unsafe { std::slice::from_raw_parts(mmap.as_ptr(), mmap.len()) };
    if start + len > data.len() {
        return None;
    }
    Some(data[start..start + len].to_vec())
}

// --- app ---

/// Top-level application state. Owns the Wayland display, calloop, renderer, and backend.
struct App {
    // 'static because all inserted sources (OwnedFd, ListeningSocket) are owned.
    calloop: EventLoop<'static, State>,
    wayland_display: Display<State>,
    state: State,
    // Both are None until `resumed` fires and the window is created.
    gpu_backend: Option<VulkanBackend>,
    gpu_renderer: Option<VulkanRenderer>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Initialize once: create the window, then build the Vulkan backend and renderer.
        if self.gpu_backend.is_some() { return; }

        let attrs = WindowAttributes::default().with_title("compositor-rs");
        let window = Arc::new(
            event_loop.create_window(attrs).expect("failed to create window"),
        );

        let backend = VulkanBackend::new(window, event_loop.owned_display_handle());
        let renderer = VulkanRenderer::new(
            backend.device().clone(),
            backend.queue().clone(),
            backend.surface_format(),
        );
        self.gpu_backend = Some(backend);
        self.gpu_renderer = Some(renderer);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(backend) = &mut self.gpu_backend {
                    backend.resize(size.width.max(1), size.height.max(1));
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Poll so about_to_wait is called continuously, driving the Wayland event loop
        // even when no window events are pending.
        event_loop.set_control_flow(ControlFlow::Poll);

        // Dispatch calloop with zero timeout so we never block winit's event loop.
        self.calloop
            .dispatch(Some(Duration::ZERO), &mut self.state)
            .expect("calloop dispatch failed");
        self.wayland_display
            .dispatch_clients(&mut self.state)
            .expect("wayland dispatch_clients failed");

        self.state.surfaces.retain(|s| s.is_alive());

        // Drain committed buffers from Wayland dispatch. State knows nothing about rendering.
        let buffers: Vec<_> = self.state
            .pending_events
            .drain(..)
            .map(|e| match e { CompositorEvent::SurfaceCommitted { buffer } => buffer })
            .collect();

        if let (Some(backend), Some(renderer)) = (&mut self.gpu_backend, &mut self.gpu_renderer) {
            // Render every frame: clears to background when no surfaces are committed.
            if let Some(GpuFrame { surface_texture, view, mut encoder }) = backend.begin_frame() {
                renderer.render(&mut encoder, &view, &buffers);
                backend.end_frame(GpuFrame { surface_texture, view, encoder });
            }
            backend.window().request_redraw();
        }

        self.wayland_display
            .flush_clients()
            .expect("wayland flush_clients failed");
    }
}

fn main() -> anyhow::Result<()> {
    let event_loop: EventLoop<'static, State> =
        EventLoop::try_new().context("failed to create event loop")?;
    let loop_handle = event_loop.handle();

    let mut wayland_display: Display<State> =
        Display::new().context("failed to create wayland display")?;
    let mut dh = wayland_display.handle();

    let listening_socket =
        ListeningSocket::bind_auto("wayland", 1..32).context("failed to bind wayland socket")?;

    let socket_name = listening_socket
        .socket_name()
        .context("failed to get socket name")?;

    eprintln!("WAYLAND_DISPLAY={}", socket_name.to_string_lossy());

    // Version 6 is the latest stable wl_compositor version; advertise it so
    // modern clients can use wl_surface.offset and other v5/v6 requests.
    dh.create_global::<State, WlCompositor, _>(6, ());
    dh.create_global::<State, WlShm, _>(1, ());
    dh.create_global::<State, XdgWmBase, _>(6, ());

    // Wake calloop whenever any connected client has data to read.
    // Without this, dispatch(None) blocks indefinitely after the first batch
    // because calloop has no source for client sockets.
    loop_handle
        .insert_source(
            Generic::new(
                wayland_display.backend().poll_fd().try_clone_to_owned()?,
                Interest::READ,
                Mode::Level,
            ),
            |_, _, _| Ok(PostAction::Continue),
        )
        .context("failed to insert display poll source")?;

    loop_handle
        .insert_source(
            Generic::new(listening_socket, Interest::READ, Mode::Level),
            move |_, listening_socket, _| {
                loop {
                    match listening_socket.accept() {
                        Ok(Some(stream)) => {
                            eprintln!("new client connected");
                            if let Err(err) = dh.insert_client(stream, Arc::new(MyClientData)) {
                                eprintln!("failed to insert client: {err}");
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            eprintln!("accept failed: {err}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .context("failed to insert listening socket source")?;

    let mut app = App {
        calloop: event_loop,
        wayland_display,
        state: State::default(),
        gpu_backend: None,
        gpu_renderer: None,
    };

    let winit_loop = WinitEventLoop::new().context("failed to create winit event loop")?;
    winit_loop.run_app(&mut app)?;

    Ok(())
}
