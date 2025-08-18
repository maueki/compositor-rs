use std::io;
use std::sync::Arc;
use std::os::fd::{AsRawFd, AsFd};
use anyhow::{Context, Result};

use smithay::reexports::{
    calloop::{
        self, generic::Generic, timer::Timer, EventLoop, Interest, LoopSignal, Mode, PostAction,
    },
    wayland_server::{
        self,
        ListeningSocket,
        backend::{ClientData, ClientId, DisconnectReason},
        Client, Display,
        protocol::{
            wl_surface::WlSurface,
            wl_buffer::WlBuffer,
        },
    },
};
use smithay::{delegate_compositor, delegate_shm};
use smithay::wayland::{
    compositor::{CompositorState, CompositorHandler, CompositorClientState, SurfaceAttributes},
    buffer::BufferHandler,
    shm::{ShmState, ShmHandler},
};

#[derive(Debug)]
struct State {
    _signal: LoopSignal,
    compositor: CompositorState,
    shm: ShmState,
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client
            .get_data::<ClientState>()
            .expect("ClientState not attached")
            .compositor_state
    }

    fn commit(&mut self, _surface: &WlSurface) {
        // TODO
    }
}

delegate_compositor!(State);

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {
        // TODO
    }
}


delegate_shm!(State);

#[derive(Default)]
struct ClientState {
    compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {
        // クライアント接続直後
        println!("client initialized");
    }
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {
        // 切断時
    }
}


fn main() -> Result<()> {
    let mut event_loop: EventLoop<State> = EventLoop::try_new()
        .context("failed to create EventLoop")?;

    let handle = event_loop.handle();
    let signal = event_loop.get_signal();

    let mut display: Display<State> = Display::new()
        .context("failed to create display")?;

    let display_handle = display.handle();

    let compositor = CompositorState::new::<State>(&display_handle);

    let shm = ShmState::new::<State>(&display_handle, vec![]);

    let mut state = State {
        _signal: signal,
        compositor,
        shm,
    };

    let mut listener = ListeningSocket::bind_auto("wayland", 0..32)
        .context("failed to bind")?;

    let sock_name = listener.socket_name().unwrap();
    println!("sock_name = {}", sock_name.to_str().unwrap());

    handle.insert_source(
        Generic::new(listener.as_fd().try_clone_to_owned()?, Interest::READ, Mode::Level),
        {
            let mut display_handle = display.handle();
            move |_, _, _state: &mut State| -> Result<PostAction, io::Error> {
                loop {
                    match listener.accept() {
                        Ok(Some(stream)) => {
                            display_handle
                                .insert_client(stream, Arc::new(ClientState::default()))
                                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
                        }
                        Ok(None) => break,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) => return Err(e)
                    }
                }
                Ok(PostAction::Continue)
            }
        },
    )?;

/*
    let display_fd = display.backend().poll_fd();
    handle.insert_source(
        Generic::new(display_fd, Interest::READ, Mode::Level),
        move |_, _, _state: &mut State|  {
            display.dispatch_clients(&mut state).unwrap();
            display.flush_clients().unwrap();
            Ok(PostAction::Continue)
        },
    ).unwrap();
*/


/*
    let mut tick = Timer::new().unwrap();
    tick.handle().add_timeout(std::time::Duration::from_millis(16), ());
    handle.insert_source(tick, move |_, tick, _state: &State| {
        tick.add_timeout(std::time::Duration::from_millis(16), ());
        Ok(PostAction::Continue)
    }).unwrap();
*/

//    let mut clients = Vec::new();
    loop {
/*        if let Some(stream) = listener.accept().unwrap() {
            println!("Got a client: {:?}", stream);

            let client = display
                .handle()
                .insert_client(stream, Arc::new(ClientHook::default()))
                .unwrap();
            clients.push(client);
        }
*/
        event_loop.dispatch(None, &mut state)?;
        display.dispatch_clients(&mut state)
            .context("failed to dispatch clients")?;
        display.flush_clients()
            .context("failed to flush clients")?;
    }


    Ok(())
}
