//! The clipboard as a client with no window reaches it over ext-data-control,
//! the way the portal does, or over wlr-data-control, as older clipboard
//! managers do, and as a window sees it once it has the keyboard.

use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    thread,
};

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::{self, WlDataSource},
        wl_registry,
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
};

use super::{
    heard::{Listener, Running},
    turns::Turns,
};

const TEXT: &str = "text/plain;charset=utf-8";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    /// The clipboard's text, or none when it was cleared.
    Clipboard(Option<String>),
    /// What is selected, for a middle click to paste.
    Primary(Option<String>),
}

/// A client with no window, setting and reading the clipboard.
pub struct Controller {
    running: Running<Held>,
    connection: Connection,
    handle: QueueHandle<Controlling>,
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
    offer: Arc<Mutex<Option<ExtDataControlOfferV1>>>,
}

impl Controller {
    pub fn new(stream: UnixStream) -> Self {
        let connection =
            Connection::from_socket(stream.try_clone().unwrap()).expect("a connection");
        let (globals, mut queue) =
            registry_queue_init::<Controlling>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: ExtDataControlManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("ext_data_control_manager_v1");
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        let device = manager.get_data_device(&seat, &handle, ());
        let reader = connection.clone();
        let offer = Arc::default();
        let kept = Arc::clone(&offer);
        let running = Running::spawn(stream, move |_, heard| {
            let mut controlling = Controlling {
                heard,
                connection: reader,
                offer: kept,
            };
            while queue.blocking_dispatch(&mut controlling).is_ok() {}
        });
        Self {
            running,
            connection,
            handle,
            manager,
            device,
            offer,
        }
    }

    /// Asks for the clipboard's text `count` times again, giving the ends
    /// it would be read from.
    pub fn ask_again(&self, count: usize) -> Vec<OwnedFd> {
        let offer = self.offer.lock().unwrap();
        let offer = offer.as_ref().expect("the clipboard offered");
        let ends = (0..count)
            .map(|_| {
                let (read, write) = std::io::pipe().expect("a pipe");
                offer.receive(TEXT.to_owned(), write.as_fd());
                read.into()
            })
            .collect();
        self.connection.flush().expect("the receives sent");
        ends
    }

    pub fn heard(&self) -> &Listener<Held> {
        self.running.heard()
    }

    /// Puts text on the clipboard, or selects it.
    pub fn set(&self, text: &str, primary: bool) {
        let source = self
            .manager
            .create_data_source(&self.handle, text.to_owned());
        source.offer(TEXT.to_owned());
        if primary {
            self.device.set_primary_selection(Some(&source));
        } else {
            self.device.set_selection(Some(&source));
        }
        self.connection.flush().expect("the selection set");
    }
}

fn read_offer(
    connection: &Connection,
    receive: impl FnOnce(OwnedFd),
    heard: impl FnOnce(String) + Send + 'static,
) {
    let (read, write): (OwnedFd, OwnedFd) = std::io::pipe()
        .map(|(read, write)| (read.into(), write.into()))
        .expect("a pipe");
    receive(write);
    connection.flush().expect("the receive sent");
    thread::spawn(move || {
        let mut text = String::new();
        File::from(read)
            .read_to_string(&mut text)
            .expect("the text read");
        heard(text);
    });
}

struct Controlling {
    heard: Sender<Held>,
    connection: Connection,
    offer: Arc<Mutex<Option<ExtDataControlOfferV1>>>,
}

impl Dispatch<ExtDataControlDeviceV1, ()> for Controlling {
    fn event(
        controlling: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let (offer, held, clipboard): (_, fn(Option<String>) -> Held, _) = match event {
            ext_data_control_device_v1::Event::Selection { id } => (id, Held::Clipboard, true),
            ext_data_control_device_v1::Event::PrimarySelection { id } => {
                (id, Held::Primary, false)
            }
            _ => return,
        };
        let heard = controlling.heard.clone();
        let Some(offer) = offer else {
            let _ = heard.send(held(None));
            return;
        };
        read_offer(
            &controlling.connection,
            |fd| offer.receive(TEXT.to_owned(), fd.as_fd()),
            move |text| {
                let _ = heard.send(held(Some(text)));
            },
        );
        if clipboard {
            let mut kept = controlling.offer.lock().unwrap();
            if let Some(old) = kept.replace(offer) {
                old.destroy();
            }
        } else {
            offer.destroy();
        }
    }

    event_created_child!(Controlling, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlSourceV1, String> for Controlling {
    fn event(
        _: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        text: &String,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { fd, .. } => {
                let _ = File::from(fd).write_all(text.as_bytes());
            }
            ext_data_control_source_v1::Event::Cancelled => source.destroy(),
            _ => {}
        }
    }
}

/// What a clipboard manager on wlr-data-control sees of the clipboard,
/// heard as it changes.
pub fn wlr_clipboard(stream: UnixStream) -> Running<Held> {
    let connection = Connection::from_socket(stream.try_clone().unwrap()).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<Managing>(&connection).expect("the globals");
    let handle = queue.handle();
    let manager: ZwlrDataControlManagerV1 = globals
        .bind(&handle, 2..=2, ())
        .expect("zwlr_data_control_manager_v1");
    let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
    manager.get_data_device(&seat, &handle, ());
    Running::spawn(stream, move |_, heard| {
        let mut managing = Managing { heard, connection };
        while queue.blocking_dispatch(&mut managing).is_ok() {}
    })
}

struct Managing {
    heard: Sender<Held>,
    connection: Connection,
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for Managing {
    fn event(
        managing: &mut Self,
        _: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let (offer, held): (_, fn(Option<String>) -> Held) = match event {
            zwlr_data_control_device_v1::Event::Selection { id } => (id, Held::Clipboard),
            zwlr_data_control_device_v1::Event::PrimarySelection { id } => (id, Held::Primary),
            _ => return,
        };
        let heard = managing.heard.clone();
        let Some(offer) = offer else {
            let _ = heard.send(held(None));
            return;
        };
        read_offer(
            &managing.connection,
            |fd| offer.receive(TEXT.to_owned(), fd.as_fd()),
            move |text| {
                let _ = heard.send(held(Some(text)));
            },
        );
        offer.destroy();
    }

    event_created_child!(Managing, ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

/// What a window sees of the clipboard, heard as it changes.
pub fn window_clipboard(surface: &WlSurface) -> Listener<Option<String>> {
    let turns = Turns::of(surface).clone();
    let backend = surface
        .backend()
        .upgrade()
        .expect("the client is connected");
    let connection = Connection::from_backend(backend);
    let mut queue = {
        let _turn = turns.hold();
        let (globals, queue) = registry_queue_init::<Watching>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: WlDataDeviceManager = globals
            .bind(&handle, 3..=3, ())
            .expect("wl_data_device_manager");
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        manager.get_data_device(&seat, &handle, ());
        queue
    };
    let (heard, receiver) = mpsc::channel();
    let mut watching = Watching { heard, connection };
    thread::spawn(move || while turns.dispatch(&mut queue, &mut watching).is_ok() {});
    Listener::new(receiver)
}

struct Watching {
    heard: Sender<Option<String>>,
    connection: Connection,
}

/// The types each clipboard a window is offered comes in, heard as it
/// changes.
pub fn window_offers(surface: &WlSurface) -> Listener<Vec<String>> {
    let turns = Turns::of(surface).clone();
    let backend = surface
        .backend()
        .upgrade()
        .expect("the client is connected");
    let connection = Connection::from_backend(backend);
    let mut queue = {
        let _turn = turns.hold();
        let (globals, queue) = registry_queue_init::<Listing>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: WlDataDeviceManager = globals
            .bind(&handle, 3..=3, ())
            .expect("wl_data_device_manager");
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        manager.get_data_device(&seat, &handle, ());
        queue
    };
    let (heard, receiver) = mpsc::channel();
    let mut listing = Listing {
        heard,
        offered: Vec::new(),
    };
    thread::spawn(move || while turns.dispatch(&mut queue, &mut listing).is_ok() {});
    Listener::new(receiver)
}

struct Listing {
    heard: Sender<Vec<String>>,
    offered: Vec<String>,
}

impl Dispatch<WlDataDevice, ()> for Listing {
    fn event(
        listing: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { .. } => listing.offered.clear(),
            wl_data_device::Event::Selection { id: Some(offer) } => {
                let _ = listing.heard.send(std::mem::take(&mut listing.offered));
                offer.destroy();
            }
            _ => {}
        }
    }

    event_created_child!(Listing, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for Listing {
    fn event(
        listing: &mut Self,
        _: &WlDataOffer,
        event: wl_data_offer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            listing.offered.push(mime_type);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Listing {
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

/// What became of text a window put on the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copied {
    /// Another client asked for it.
    Read,
    /// The compositor took it off the clipboard, or never put it there.
    Cancelled,
}

/// Has the window of `surface` put `text` on the clipboard, for the input
/// event `serial` came with, over its own connection.
pub fn window_copy(surface: &WlSurface, text: &str, serial: u32) -> Listener<Copied> {
    window_copy_as(surface, text, &[TEXT.to_owned()], serial)
}

/// Has the window of `surface` put `text` on the clipboard offered as
/// each of `mime_types`, for the input event `serial` came with.
pub fn window_copy_as(
    surface: &WlSurface,
    text: &str,
    mime_types: &[String],
    serial: u32,
) -> Listener<Copied> {
    let turns = Turns::of(surface).clone();
    let backend = surface
        .backend()
        .upgrade()
        .expect("the client is connected");
    let connection = Connection::from_backend(backend);
    let (heard, receiver) = mpsc::channel();
    let mut copying = Copying {
        heard,
        text: text.to_owned(),
    };
    let mut queue = {
        let _turn = turns.hold();
        let (globals, mut queue) =
            registry_queue_init::<Copying>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: WlDataDeviceManager = globals
            .bind(&handle, 3..=3, ())
            .expect("wl_data_device_manager");
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        let device = manager.get_data_device(&seat, &handle, ());
        let source = manager.create_data_source(&handle, ());
        for (offered, mime_type) in mime_types.iter().enumerate() {
            source.offer(mime_type.clone());
            // Many offers fill the socket before the compositor reads them.
            if offered % 1000 == 999 {
                queue.roundtrip(&mut copying).expect("the types offered");
            }
        }
        device.set_selection(Some(&source), serial);
        connection.flush().expect("the selection set");
        queue
    };
    thread::spawn(move || while turns.dispatch(&mut queue, &mut copying).is_ok() {});
    Listener::new(receiver)
}

struct Copying {
    heard: Sender<Copied>,
    text: String,
}

impl Dispatch<WlDataDevice, ()> for Copying {
    fn event(
        _: &mut Self,
        _: &WlDataDevice,
        _: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(Copying, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataSource, ()> for Copying {
    fn event(
        copying: &mut Self,
        _: &WlDataSource,
        event: wl_data_source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                let _ = File::from(fd).write_all(copying.text.as_bytes());
                let _ = copying.heard.send(Copied::Read);
            }
            wl_data_source::Event::Cancelled => {
                let _ = copying.heard.send(Copied::Cancelled);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for Watching {
    fn event(
        watching: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_data_device::Event::Selection { id } = event else {
            return;
        };
        let heard = watching.heard.clone();
        let Some(offer) = id else {
            let _ = heard.send(None);
            return;
        };
        read_offer(
            &watching.connection,
            |fd| offer.receive(TEXT.to_owned(), fd.as_fd()),
            move |text| {
                let _ = heard.send(Some(text));
            },
        );
        offer.destroy();
    }

    event_created_child!(Watching, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

macro_rules! ignore_events {
    ($state:ty: $($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for $state {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(Controlling: ExtDataControlManagerV1, ExtDataControlOfferV1, WlSeat);
ignore_events!(Watching: WlDataDeviceManager, WlDataOffer, WlSeat);
ignore_events!(Listing: WlDataDeviceManager, WlSeat);
ignore_events!(Copying: WlDataDeviceManager, WlDataOffer, WlSeat);
ignore_events!(Managing: ZwlrDataControlManagerV1, ZwlrDataControlOfferV1, WlSeat);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Controlling {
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

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Watching {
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

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Copying {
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

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Managing {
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
