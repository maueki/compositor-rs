use anyhow::Context;
use calloop::{generic::Generic, EventLoop, Interest, Mode, PostAction};
use std::sync::Arc;
use wayland_server::{
    backend::{ClientData, ClientId, DisconnectReason},
    Display, ListeningSocket,
};

#[derive(Default)]
struct State;

struct MyClientData;

impl ClientData for MyClientData {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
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
