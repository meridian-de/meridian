//! A client having the vibration motor felt over `meridian_haptics_v1`, as
//! the shell, the keyboard and the settings do.

use std::os::unix::net::UnixStream;

use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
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
        wayland_scanner::generate_interfaces!("../../protocols/meridian-haptics-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-haptics-v1.xml");
}

pub use protocol::meridian_haptics_v1::Feel;
use protocol::meridian_haptics_v1::{self, MeridianHapticsV1};

use super::{turns::Turns, wait_until};

pub struct Haptics {
    queue: EventQueue<Heard>,
    heard: Heard,
    haptics: MeridianHapticsV1,
    turns: Turns,
}

#[derive(Default)]
struct Heard(Vec<bool>);

impl Haptics {
    pub fn connect(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<Heard>(&connection).expect("the globals");
        let haptics = globals
            .bind(&queue.handle(), 1..=1, ())
            .expect("meridian_haptics_v1");
        let mut haptics = Self {
            queue,
            heard: Heard::default(),
            haptics,
            turns: Turns::default(),
        };
        haptics.roundtrip();
        haptics
    }

    pub fn feel(&mut self, feel: Feel) {
        self.haptics.feel(feel);
        self.roundtrip();
    }

    pub fn stop(&mut self) {
        self.haptics.stop();
        self.roundtrip();
    }

    /// Whether there was a motor, each time the compositor told.
    pub fn motor(&self) -> &[bool] {
        &self.heard.0
    }

    /// Waits to be told whether there is a motor `times` times.
    pub fn wait_told(&mut self, times: usize) {
        wait_until(
            || {
                self.turns
                    .dispatch(&mut self.queue, &mut self.heard)
                    .expect("the compositor's events");
                self.heard.0.len() >= times
            },
            "told of the motor",
        );
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.heard).expect("a roundtrip");
    }
}

impl Dispatch<MeridianHapticsV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianHapticsV1,
        event: meridian_haptics_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let meridian_haptics_v1::Event::Motor { present } = event;
        heard.0.push(present != 0);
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
