//! A client taking shortcuts from the session over `meridian_shortcuts_v1`,
//! as the global shortcuts portal does for apps.

use std::os::unix::net::UnixStream;

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::ObjectId,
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
        wayland_scanner::generate_interfaces!("../../protocols/meridian-shortcuts-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-shortcuts-v1.xml");
}

pub use protocol::meridian_shortcut_v1::MeridianShortcutV1;
use protocol::{meridian_shortcut_v1, meridian_shortcuts_v1::MeridianShortcutsV1};

use super::{turns::Turns, wait_until};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    Bound,
    Refused,
    Pressed,
    Released,
}

pub struct Shortcuts {
    queue: EventQueue<Heard>,
    heard: Heard,
    manager: MeridianShortcutsV1,
    turns: Turns,
}

#[derive(Default)]
struct Heard(Vec<(ObjectId, Told)>);

impl Shortcuts {
    pub fn connect(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<Heard>(&connection).expect("the globals");
        let manager = globals
            .bind(&queue.handle(), 1..=1, ())
            .expect("meridian_shortcuts_v1");
        Self {
            queue,
            heard: Heard::default(),
            manager,
            turns: Turns::default(),
        }
    }

    /// Takes the keys of `accelerator`; whether they were bound or refused.
    pub fn bind(&mut self, accelerator: &str) -> (MeridianShortcutV1, Told) {
        let shortcut = self
            .manager
            .bind(accelerator.to_owned(), &self.queue.handle(), ());
        self.queue.roundtrip(&mut self.heard).expect("a roundtrip");
        let answer = self.told(&shortcut)[0];
        (shortcut, answer)
    }

    /// Gives the keys of `shortcut` back.
    pub fn unbind(&mut self, shortcut: &MeridianShortcutV1) {
        shortcut.destroy();
        self.queue.roundtrip(&mut self.heard).expect("a roundtrip");
    }

    pub fn told(&self, shortcut: &MeridianShortcutV1) -> Vec<Told> {
        self.heard
            .0
            .iter()
            .filter(|(id, _)| *id == shortcut.id())
            .map(|(_, told)| *told)
            .collect()
    }

    /// Waits for `shortcut` to be told what `told` says, after it was bound.
    pub fn wait_told(&mut self, shortcut: &MeridianShortcutV1, told: &[Told]) {
        wait_until(
            || {
                self.turns
                    .dispatch(&mut self.queue, &mut self.heard)
                    .expect("the compositor's events");
                self.told(shortcut).get(1..) == Some(told)
            },
            "a shortcut told of its keys",
        );
    }
}

impl Dispatch<MeridianShortcutV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        shortcut: &MeridianShortcutV1,
        event: meridian_shortcut_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let told = match event {
            meridian_shortcut_v1::Event::Bound => Told::Bound,
            meridian_shortcut_v1::Event::Refused => Told::Refused,
            meridian_shortcut_v1::Event::Pressed { .. } => Told::Pressed,
            meridian_shortcut_v1::Event::Released { .. } => Told::Released,
        };
        heard.0.push((shortcut.id(), told));
    }
}

impl Dispatch<MeridianShortcutsV1, ()> for Heard {
    fn event(
        _: &mut Self,
        _: &MeridianShortcutsV1,
        _: <MeridianShortcutsV1 as Proxy>::Event,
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
