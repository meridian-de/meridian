//! `meridian_hdr_v1` as display settings see it.

use std::os::unix::net::UnixStream;

use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};

use self::protocol::{
    meridian_hdr_display_v1::{self, MeridianHdrDisplayV1},
    meridian_hdr_manager_v1::MeridianHdrManagerV1,
};

mod protocol {
    #![allow(
        clippy::wildcard_imports,
        reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
    )]

    use wayland_client;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-hdr-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-hdr-v1.xml");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    Capable(bool),
    Enabled(bool),
    TenBitCapable(bool),
    TenBit(bool),
    Peak(u32, u32, bool),
    PictureBrightness(u32),
    Done,
    Failed,
    Gone,
}

/// One display, followed.
pub struct Follower {
    queue: EventQueue<Heards>,
    display: MeridianHdrDisplayV1,
    heard: Heards,
}

#[derive(Default)]
struct Heards(Vec<Heard>);

impl Follower {
    pub fn follow(stream: UnixStream, name: &str) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<Heards>(&connection).expect("the globals");
        let manager: MeridianHdrManagerV1 = globals
            .bind(&queue.handle(), 3..=3, ())
            .expect("meridian_hdr_manager_v1");
        let display = manager.get_display(name.to_owned(), &queue.handle(), ());
        Self {
            queue,
            display,
            heard: Heards::default(),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.display.set_enabled(u32::from(enabled));
    }

    pub fn set_picture_brightness(&self, level: u32) {
        self.display.set_picture_brightness(level);
    }

    pub fn set_ten_bit(&self, enabled: bool) {
        self.display.set_ten_bit(u32::from(enabled));
    }

    /// What was heard since last asked, once the compositor has answered
    /// everything asked of it.
    pub fn heard(&mut self) -> Vec<Heard> {
        self.queue.roundtrip(&mut self.heard).expect("an answer");
        std::mem::take(&mut self.heard.0)
    }
}

impl Dispatch<MeridianHdrDisplayV1, ()> for Heards {
    fn event(
        heards: &mut Self,
        _: &MeridianHdrDisplayV1,
        event: meridian_hdr_display_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        heards.0.push(match event {
            meridian_hdr_display_v1::Event::Capable { capable } => Heard::Capable(capable != 0),
            meridian_hdr_display_v1::Event::Enabled { enabled } => Heard::Enabled(enabled != 0),
            meridian_hdr_display_v1::Event::TenBitCapable { capable } => {
                Heard::TenBitCapable(capable != 0)
            }
            meridian_hdr_display_v1::Event::TenBit { enabled } => Heard::TenBit(enabled != 0),
            meridian_hdr_display_v1::Event::Peak {
                peak,
                default_peak,
                from_edid,
            } => Heard::Peak(peak, default_peak, from_edid != 0),
            meridian_hdr_display_v1::Event::PictureBrightness { level } => {
                Heard::PictureBrightness(level)
            }
            meridian_hdr_display_v1::Event::Done => Heard::Done,
            meridian_hdr_display_v1::Event::Failed => Heard::Failed,
            meridian_hdr_display_v1::Event::Gone => Heard::Gone,
        });
    }
}

impl Dispatch<MeridianHdrManagerV1, ()> for Heards {
    fn event(
        _: &mut Self,
        _: &MeridianHdrManagerV1,
        _: <MeridianHdrManagerV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Heards {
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
