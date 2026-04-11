use anyhow::Context;
use calloop::{generic::Generic, EventLoop, Interest, Mode, PostAction};
use std::sync::Arc;
use wayland_server::{
    backend::{ClientData, ClientId, DisconnectReason},
    protocol::{
        wl_compositor::{self, WlCompositor},
        wl_surface::{self, WlSurface},
    },
    Client, DataInit, Dispatch, Display, DisplayHandle, ListeningSocket, GlobalDispatch, New,
};

#[derive(Default)]
struct State {
    surfaces: Vec<WlSurface>,
}

#[derive(Debug, Default)]
struct SurfaceData;

struct MyClientData;

impl ClientData for MyClientData {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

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
        _state: &mut State,
        _client: &Client,
        _resource: &WlSurface,
        request: wl_surface::Request,
        _data: &SurfaceData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            // wayland-server destroys the resource automatically; nothing to do here.
            wl_surface::Request::Destroy => {}
            _ => {}
        }
    }
}

fn main() -> anyhow::Result<()> {
    let mut event_loop: EventLoop<State> =
        EventLoop::try_new().context("failed to create event loop")?;
    let loop_handle = event_loop.handle();

    let mut display: Display<State> =
        Display::new().context("failed to create wayland display")?;
    let mut dh = display.handle();

    let listening_socket =
        ListeningSocket::bind_auto("wayland", 1..32).context("failed to bind wayland socket")?;

    let socket_name = listening_socket
        .socket_name()
        .context("failed to get socket name")?;

    eprintln!("WAYLAND_DISPLAY={}", socket_name.to_string_lossy());

    // Version 6 is the latest stable wl_compositor version; advertise it so
    // modern clients can use wl_surface.offset and other v5/v6 requests.
    dh.create_global::<State, WlCompositor, _>(6, ());

    loop_handle
        .insert_source(
            Generic::new(listening_socket, Interest::READ, Mode::Level),
            move |_, listening_socket, _state| {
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

    let mut state = State::default();

    loop {
        // Drive calloop: processes I/O sources (e.g. new client connections).
        event_loop
            .dispatch(None, &mut state)
            .context("event loop dispatch failed")?;

        // Drive wayland-server: parses incoming Wayland messages from connected clients
        // and dispatches them to our Dispatch impls. Separate from calloop because
        // wayland-server buffers messages internally rather than going through calloop.
        display
            .dispatch_clients(&mut state)
            .context("failed to dispatch clients")?;

        display
            .flush_clients()
            .context("failed to flush clients")?;
    }
}
