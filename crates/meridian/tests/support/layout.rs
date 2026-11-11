//! A client told which display is in the Mobile layout, as the shell's
//! parts are.

use std::os::unix::net::UnixStream;

use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};

mod protocol {
    #![allow(
        clippy::wildcard_imports,
        reason = "wayland-scanner's code needs the interfaces in scope"
    )]

    use wayland_client;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-layout-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-layout-v1.xml");
}

use protocol::meridian_layout_v1::{self, MeridianLayoutV1};

pub struct Listener {
    queue: EventQueue<Told>,
    _layout: MeridianLayoutV1,
    told: Told,
}

#[derive(Default)]
struct Told(Vec<String>);

impl Listener {
    pub fn new(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, mut queue) = registry_queue_init::<Told>(&connection).expect("the globals");
        let layout = globals
            .bind(&queue.handle(), 1..=1, ())
            .expect("meridian_layout_v1");
        let mut told = Told::default();
        queue.roundtrip(&mut told).expect("a roundtrip");
        Self {
            queue,
            _layout: layout,
            told,
        }
    }

    /// Every name told so far, in order, an empty one for none.
    pub fn told(&mut self) -> Vec<String> {
        self.queue.roundtrip(&mut self.told).expect("a roundtrip");
        self.told.0.clone()
    }
}

impl Dispatch<MeridianLayoutV1, ()> for Told {
    fn event(
        told: &mut Self,
        _: &MeridianLayoutV1,
        event: meridian_layout_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let meridian_layout_v1::Event::Mobile { output } = event;
        told.0.push(output);
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Told {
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
