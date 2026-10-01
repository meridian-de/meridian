//! A client of wlr-gamma-control, as a color-temperature tool is: asking
//! for a display's gamma ramps and setting them.

use std::{
    io::Write,
    os::{fd::AsFd, unix::net::UnixStream},
};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::ObjectId,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_output::WlOutput, wl_registry},
};
use wayland_protocols_wlr::gamma_control::v1::client::{
    zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    Size(u32),
    Failed,
}

pub struct Gamma {
    queue: EventQueue<Heard>,
    heard: Heard,
    manager: ZwlrGammaControlManagerV1,
    output: WlOutput,
}

#[derive(Default)]
struct Heard(Vec<(ObjectId, Told)>);

impl Gamma {
    pub fn connect(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<Heard>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager = globals
            .bind(&handle, 1..=1, ())
            .expect("zwlr_gamma_control_manager_v1");
        let output = globals.bind(&handle, 1..=4, ()).expect("wl_output");
        Self {
            queue,
            heard: Heard::default(),
            manager,
            output,
        }
    }

    /// Asks for the display's ramps; what it was told of them.
    pub fn control(&mut self) -> (ZwlrGammaControlV1, Vec<Told>) {
        let control = self
            .manager
            .get_gamma_control(&self.output, &self.queue.handle(), ());
        self.queue.roundtrip(&mut self.heard).expect("a roundtrip");
        let told = self.told(&control);
        (control, told)
    }

    /// Sets ramps of these entries, red, green and blue one after the
    /// other; whether the compositor took them without an error.
    pub fn set(&mut self, control: &ZwlrGammaControlV1, entries: &[u16]) -> bool {
        let mut file = tempfile::tempfile().expect("a file for the ramps");
        let bytes: Vec<u8> = entries
            .iter()
            .flat_map(|entry| entry.to_ne_bytes())
            .collect();
        file.write_all(&bytes).expect("the ramps written");
        control.set_gamma(file.as_fd());
        self.queue.roundtrip(&mut self.heard).is_ok()
    }

    pub fn told(&self, control: &ZwlrGammaControlV1) -> Vec<Told> {
        self.heard
            .0
            .iter()
            .filter(|(id, _)| *id == control.id())
            .map(|&(_, told)| told)
            .collect()
    }

    pub fn destroy(&mut self, control: &ZwlrGammaControlV1) {
        control.destroy();
        self.queue.roundtrip(&mut self.heard).expect("a roundtrip");
    }
}

impl Dispatch<ZwlrGammaControlV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        control: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let told = match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => Told::Size(size),
            zwlr_gamma_control_v1::Event::Failed => Told::Failed,
            _ => return,
        };
        heard.0.push((control.id(), told));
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

impl Dispatch<ZwlrGammaControlManagerV1, ()> for Heard {
    fn event(
        _: &mut Self,
        _: &ZwlrGammaControlManagerV1,
        _: <ZwlrGammaControlManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, ()> for Heard {
    fn event(
        _: &mut Self,
        _: &WlOutput,
        _: <WlOutput as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
