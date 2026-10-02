//! A client taking the input over `meridian_input_capture_v1`, as the input
//! capture portal does for apps, and receiving it over EIS.

use std::{
    os::{fd::OwnedFd, unix::net::UnixStream},
    time::{Duration, Instant},
};

use reis::{
    PendingRequestResult,
    ei::{self, handshake::ContextType},
    enumflags2::BitFlags,
    event::{EiEvent, EiEventConverter},
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};

mod protocol {
    #![allow(
        clippy::wildcard_imports,
        reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
    )]

    use wayland_client;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-input-capture-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-input-capture-v1.xml");
}

pub use protocol::meridian_input_capture_v1::Capability;
use protocol::{
    meridian_input_capture_session_v1::{self, MeridianInputCaptureSessionV1},
    meridian_input_capture_v1::MeridianInputCaptureV1,
};

use super::{turns::Turns, wait_until};

/// A barrier's id and its two ends.
pub type Barrier = (u32, (i32, i32), (i32, i32));

/// What the app's EIS connection was sent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Received {
    Started,
    Stopped,
    Motion,
    Button { button: u32, pressed: bool },
    Key { key: u32, pressed: bool },
}

#[derive(Default)]
struct Heard {
    refused: Vec<u32>,
    barriers_done: bool,
    activated: Vec<(u32, u32, f64, f64)>,
    deactivated: Vec<(u32, f64, f64)>,
    disabled: usize,
    connection: Option<OwnedFd>,
}

pub struct Capturer {
    queue: EventQueue<Heard>,
    heard: Heard,
    session: MeridianInputCaptureSessionV1,
    turns: Turns,
    receiver: Option<(ei::Context, EiEventConverter)>,
    received: Vec<Received>,
    devices: usize,
}

impl Capturer {
    pub fn connect(stream: UnixStream, capabilities: Capability) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, mut queue) = registry_queue_init::<Heard>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: MeridianInputCaptureV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("meridian_input_capture_v1");
        let session = manager.create_session(capabilities, &handle, ());
        let mut heard = Heard::default();
        queue.roundtrip(&mut heard).expect("the session made");
        Self {
            queue,
            heard,
            session,
            turns: Turns::default(),
            receiver: None,
            received: Vec::new(),
            devices: 0,
        }
    }

    /// Sets barriers; the ids refused.
    pub fn set_barriers(&mut self, barriers: &[Barrier]) -> Vec<u32> {
        for &(id, (x1, y1), (x2, y2)) in barriers {
            self.session.barrier(id, x1, y1, x2, y2);
        }
        self.heard.refused.clear();
        self.heard.barriers_done = false;
        self.session.commit_barriers();
        while !self.heard.barriers_done {
            self.queue
                .blocking_dispatch(&mut self.heard)
                .expect("the barriers answered");
        }
        self.heard.refused.clone()
    }

    pub fn enable(&mut self) {
        self.session.enable();
        self.queue.roundtrip(&mut self.heard).expect("enabled");
    }

    pub fn release_at(&mut self, activation: u32, x: f64, y: f64) {
        self.session.release_at(activation, x, y);
        self.queue.roundtrip(&mut self.heard).expect("released");
    }

    /// Takes an EIS connection as a receiver, binds all it is offered, and
    /// waits for `devices` devices.
    pub fn listen(&mut self, devices: usize) {
        self.session.connect();
        while self.heard.connection.is_none() {
            self.queue
                .blocking_dispatch(&mut self.heard)
                .expect("a connection");
        }
        let fd = self.heard.connection.take().expect("a connection");
        let context = ei::Context::new(UnixStream::from(fd)).expect("an EI context");
        let handshake = reis::handshake::ei_handshake_blocking(
            &context,
            "meridian-test",
            ContextType::Receiver,
        )
        .expect("the handshake");
        let converter = EiEventConverter::new(&context, handshake);
        self.receiver = Some((context, converter));
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.read(Duration::from_millis(50)) < devices {
            assert!(Instant::now() < deadline, "never given {devices} devices");
        }
    }

    /// The activation, barrier and position of the first activation, once
    /// it came.
    pub fn wait_activated(&mut self) -> (u32, u32, f64, f64) {
        self.wait("the input taken", |heard| !heard.activated.is_empty());
        self.heard.activated[0]
    }

    pub fn wait_deactivated(&mut self) -> (u32, f64, f64) {
        self.wait("the input given back", |heard| {
            !heard.deactivated.is_empty()
        });
        self.heard.deactivated[0]
    }

    pub fn wait_disabled(&mut self) {
        self.wait("disabled", |heard| heard.disabled > 0);
    }

    /// Whether the input was taken since it connected.
    pub fn activated(&mut self) -> bool {
        self.turns
            .dispatch(&mut self.queue, &mut self.heard)
            .expect("the compositor's events");
        !self.heard.activated.is_empty()
    }

    fn wait(&mut self, what: &str, done: impl Fn(&Heard) -> bool) {
        wait_until(
            || {
                self.turns
                    .dispatch(&mut self.queue, &mut self.heard)
                    .expect("the compositor's events");
                done(&self.heard)
            },
            what,
        );
    }

    /// Waits for what the EIS connection was sent to have `wanted`.
    pub fn wait_for(&mut self, what: &str, wanted: impl Fn(&Received) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.read(Duration::from_millis(50));
            if self.received.iter().any(&wanted) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "never received {what}: {:?}",
                self.received
            );
        }
    }

    /// Everything the EIS connection was sent so far.
    pub fn received(&mut self) -> Vec<Received> {
        self.read(Duration::from_millis(50));
        self.received.clone()
    }

    fn read(&mut self, wait: Duration) -> usize {
        let Some((context, converter)) = &mut self.receiver else {
            return 0;
        };
        let mut fds = [PollFd::new(&*context, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: i64::try_from(wait.as_nanos()).unwrap(),
        };
        // What came with the handshake waits read already.
        if poll(&mut fds, Some(&timeout)).unwrap_or(0) > 0 {
            let _ = context.read();
        }
        while let Some(result) = context.pending_event() {
            if let PendingRequestResult::Request(event) = result {
                converter.handle_event(event).expect("a valid event");
            }
        }
        while let Some(event) = converter.next_event() {
            let received = match event {
                EiEvent::SeatAdded(added) => {
                    added.seat.bind_capabilities(BitFlags::all());
                    None
                }
                EiEvent::DeviceAdded(_) => {
                    self.devices += 1;
                    None
                }
                EiEvent::DeviceStartEmulating(_) => Some(Received::Started),
                EiEvent::DeviceStopEmulating(_) => Some(Received::Stopped),
                EiEvent::PointerMotion(_) => Some(Received::Motion),
                EiEvent::Button(button) => Some(Received::Button {
                    button: button.button,
                    pressed: button.state == ei::button::ButtonState::Press,
                }),
                EiEvent::KeyboardKey(key) => Some(Received::Key {
                    key: key.key,
                    pressed: key.state == ei::keyboard::KeyState::Press,
                }),
                _ => None,
            };
            self.received.extend(received);
        }
        let _ = context.flush();
        self.devices
    }
}

impl Dispatch<MeridianInputCaptureSessionV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianInputCaptureSessionV1,
        event: meridian_input_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use meridian_input_capture_session_v1::Event;
        match event {
            Event::BarrierRefused { barrier_id } => heard.refused.push(barrier_id),
            Event::BarriersDone => heard.barriers_done = true,
            Event::Activated {
                activation_id,
                barrier_id,
                x,
                y,
            } => heard.activated.push((activation_id, barrier_id, x, y)),
            Event::Deactivated {
                activation_id,
                x,
                y,
            } => {
                heard.deactivated.push((activation_id, x, y));
            }
            Event::Disabled => heard.disabled += 1,
            Event::Connection { fd } => heard.connection = Some(fd),
            Event::Failed => panic!("no connection"),
        }
    }
}

impl Dispatch<MeridianInputCaptureV1, ()> for Heard {
    fn event(
        _: &mut Self,
        _: &MeridianInputCaptureV1,
        _: <MeridianInputCaptureV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Heard {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
