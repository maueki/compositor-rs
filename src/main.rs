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
        resource: &WlCompositor,
        request: wl_compositor::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_compositor::Request::CreateSurface { id } => {
            //    let surface = data_init.init(id, ());
            //    eprintln!("wl_compositor.create_surface");
             //   state.surfaces.push(surface);
            },
            _ => {
                // TODO
            }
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
        event_loop
            .dispatch(None, &mut state)
            .context("event loop dispatch failed")?;

        display
            .dispatch_clients(&mut state)
            .context("failed to dispatch clients")?;

        display
            .flush_clients()
            .context("failed to flush clients")?;
    }
}
