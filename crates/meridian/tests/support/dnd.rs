//! Drag and drop between clients: text dragged from one client's window,
//! and dropped on another's. Each side runs on the connection of the client
//! whose window it concerns, on a thread of its own until it is done.

use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{AsFd, OwnedFd},
    sync::mpsc::{self, Sender},
    thread,
};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::{self, WlDataSource},
        wl_registry,
        wl_seat::WlSeat,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};

use wayland_protocols::xdg::{
    shell::client::xdg_toplevel::XdgToplevel,
    toplevel_drag::v1::client::{
        xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1,
        xdg_toplevel_drag_v1::XdgToplevelDragV1,
    },
};

use super::{heard::Listener, turns::Turns};

const TEXT: &str = "text/plain;charset=utf-8";
/// The side of the square icon a drag shows.
pub const ICON: i32 = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dragged {
    /// A drag came over the window, whose client takes the text it offers.
    Entered,
    /// The text the window it was dropped on read.
    Dropped(String),
    /// The drop was taken, as the source hears it.
    Finished,
    Cancelled,
}

fn beside(
    surface: &WlSurface,
    version: u32,
) -> (Connection, EventQueue<Dragging>, GlobalList, WlDataDevice) {
    let backend = surface
        .backend()
        .upgrade()
        .expect("the client is connected");
    let connection = Connection::from_backend(backend);
    let (globals, queue) = registry_queue_init::<Dragging>(&connection).expect("the globals");
    let handle = queue.handle();
    let manager: WlDataDeviceManager = globals
        .bind(&handle, version..=version, ())
        .expect("wl_data_device_manager");
    let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
    let device = manager.get_data_device(&seat, &handle, ());
    (connection, queue, globals, device)
}

fn run(
    turns: Turns,
    connection: Connection,
    mut queue: EventQueue<Dragging>,
    text: Option<String>,
    actions_first: bool,
    enter_read: EnterRead,
) -> Listener<Dragged> {
    let (heard, receiver) = mpsc::channel();
    let mut dragging = Dragging {
        connection,
        heard,
        text,
        offer: None,
        actions_first,
        enter_read,
        pending_read: None,
        done: false,
    };
    {
        let _turn = turns.hold();
        queue.roundtrip(&mut dragging).expect("the requests taken");
    }
    thread::spawn(
        move || {
            while !dragging.done && turns.dispatch(&mut queue, &mut dragging).is_ok() {}
        },
    );
    Listener::new(receiver)
}

/// Takes the text dropped on a window.
pub fn accept(surface: &WlSurface) -> Listener<Dragged> {
    accept_as(surface, 3)
}

/// Takes the text dropped on a window, sending `set_actions` before `accept`.
pub fn accept_actions_first(surface: &WlSurface) -> Listener<Dragged> {
    accept_with(surface, 3, true, EnterRead::None)
}

/// Takes the text dropped on a window, requesting `receive` on `enter` and
/// reading that pipe when dropped.
pub fn accept_reading_on_enter(surface: &WlSurface) -> Listener<Dragged> {
    accept_with(surface, 3, false, EnterRead::OnDrop)
}

/// Accepts an offer and calls `receive` `count` times on `enter`, returning
/// the read ends of those pipes once flushed.
pub fn accept_collecting_reads_on_enter(
    surface: &WlSurface,
    count: usize,
) -> (Listener<Dragged>, mpsc::Receiver<Vec<File>>) {
    let (sent, pipes) = mpsc::channel();
    let listener = accept_with(surface, 3, false, EnterRead::Collect { count, sent });
    (listener, pipes)
}

/// Takes the text dropped on a window, as a client of the data device of
/// `version` does: one older than 3 knows no drag actions.
pub fn accept_as(surface: &WlSurface, version: u32) -> Listener<Dragged> {
    accept_with(surface, version, false, EnterRead::None)
}

fn accept_with(
    surface: &WlSurface,
    version: u32,
    actions_first: bool,
    enter_read: EnterRead,
) -> Listener<Dragged> {
    let turns = Turns::of(surface).clone();
    let (connection, queue, _, _) = {
        let _turn = turns.hold();
        beside(surface, version)
    };
    run(turns, connection, queue, None, actions_first, enter_read)
}

/// Starts dragging text from a window, as the press with this serial asks,
/// and destroys the drag's source at once.
pub fn drag_and_destroy(surface: &WlSurface, serial: u32) {
    let turns = Turns::of(surface).clone();
    let _turn = turns.hold();
    let (connection, mut queue, globals, device) = beside(surface, 3);
    let handle = queue.handle();
    let manager: WlDataDeviceManager = globals
        .bind(&handle, 3..=3, ())
        .expect("wl_data_device_manager");
    let source = manager.create_data_source(&handle, ());
    source.offer(TEXT.to_owned());
    source.set_actions(DndAction::Copy);
    device.start_drag(Some(&source), surface, None, serial);
    source.destroy();
    let mut dragging = Dragging {
        connection,
        heard: mpsc::channel().0,
        text: None,
        offer: None,
        actions_first: false,
        enter_read: EnterRead::None,
        pending_read: None,
        done: false,
    };
    queue.roundtrip(&mut dragging).expect("the requests taken");
}

/// Starts dragging text from a window, as the press with this serial asks;
/// with an icon of this color, if any.
pub fn drag(surface: &WlSurface, serial: u32, text: &str, icon: Option<u32>) -> Listener<Dragged> {
    drag_offering(surface, serial, text, icon, &[])
}

/// As [`drag`], offering `also` besides the text.
pub fn drag_offering(
    surface: &WlSurface,
    serial: u32,
    text: &str,
    icon: Option<u32>,
    also: &[&str],
) -> Listener<Dragged> {
    start(surface, serial, text, icon, also, None)
}

/// As [`drag`], carrying the window of `toplevel` along with the pointer
/// `offset` into it, over xdg-toplevel-drag.
pub fn drag_carrying(
    surface: &WlSurface,
    serial: u32,
    text: &str,
    toplevel: &XdgToplevel,
    offset: (i32, i32),
) -> Listener<Dragged> {
    start(surface, serial, text, None, &[], Some((toplevel, offset)))
}

fn start(
    surface: &WlSurface,
    serial: u32,
    text: &str,
    icon: Option<u32>,
    also: &[&str],
    carrying: Option<(&XdgToplevel, (i32, i32))>,
) -> Listener<Dragged> {
    let turns = Turns::of(surface).clone();
    let turn = turns.hold();
    let (connection, queue, globals, device) = beside(surface, 3);
    let handle = queue.handle();
    let manager: WlDataDeviceManager = globals
        .bind(&handle, 3..=3, ())
        .expect("wl_data_device_manager");
    let source = manager.create_data_source(&handle, ());
    source.offer(TEXT.to_owned());
    for mime_type in also {
        source.offer((*mime_type).to_owned());
    }
    source.set_actions(DndAction::Copy);
    if let Some((toplevel, (x, y))) = carrying {
        let drags: XdgToplevelDragManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("xdg_toplevel_drag_manager_v1");
        drags
            .get_xdg_toplevel_drag(&source, &handle, ())
            .attach(toplevel, x, y);
    }
    let icon = icon.map(|color| {
        let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
        let shm: WlShm = globals.bind(&handle, 1..=1, ()).expect("wl_shm");
        (
            compositor.create_surface(&handle, ()),
            square(&shm, &handle, color),
        )
    });
    device.start_drag(
        Some(&source),
        surface,
        icon.as_ref().map(|(icon, _)| icon),
        serial,
    );
    if let Some((icon, buffer)) = &icon {
        icon.attach(Some(buffer), 0, 0);
        icon.damage_buffer(0, 0, ICON, ICON);
        icon.commit();
    }
    drop(turn);
    run(
        turns,
        connection,
        queue,
        Some(text.to_owned()),
        false,
        EnterRead::None,
    )
}

fn square(shm: &WlShm, handle: &QueueHandle<Dragging>, color: u32) -> WlBuffer {
    let pixels: Vec<u8> = (0..ICON * ICON)
        .flat_map(|_| (0xFF00_0000 | color).to_le_bytes())
        .collect();
    let mut file = tempfile::tempfile().expect("a file for shared memory");
    file.write_all(&pixels).expect("pixels written");
    let size = i32::try_from(pixels.len()).unwrap();
    let pool = shm.create_pool(file.as_fd(), size, handle, ());
    let buffer = pool.create_buffer(
        0,
        ICON,
        ICON,
        ICON * 4,
        wl_shm::Format::Argb8888,
        handle,
        (),
    );
    pool.destroy();
    buffer
}

enum EnterRead {
    None,
    OnDrop,
    Collect {
        count: usize,
        sent: Sender<Vec<File>>,
    },
}

struct Dragging {
    connection: Connection,
    heard: Sender<Dragged>,
    text: Option<String>,
    offer: Option<WlDataOffer>,
    actions_first: bool,
    enter_read: EnterRead,
    pending_read: Option<File>,
    done: bool,
}

impl Dragging {
    fn hear(&mut self, dragged: Dragged) {
        let _ = self.heard.send(dragged);
    }

    fn request_read(offer: &WlDataOffer) -> File {
        let (read, write): (OwnedFd, OwnedFd) = std::io::pipe()
            .map(|(read, write)| (read.into(), write.into()))
            .expect("a pipe");
        offer.receive(TEXT.to_owned(), write.as_fd());
        drop(write);
        File::from(read)
    }

    fn read(&self, offer: &WlDataOffer) -> String {
        let mut file = Self::request_read(offer);
        self.connection.flush().expect("the receive sent");
        let mut text = String::new();
        file.read_to_string(&mut text).expect("the text read");
        text
    }
}

impl Dispatch<WlDataDevice, ()> for Dragging {
    fn event(
        dragging: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::Enter {
                serial,
                id: Some(offer),
                ..
            } => {
                if dragging.actions_first && offer.version() >= 3 {
                    offer.set_actions(DndAction::Copy, DndAction::Copy);
                    offer.accept(serial, Some(TEXT.to_owned()));
                } else {
                    offer.accept(serial, Some(TEXT.to_owned()));
                    if offer.version() >= 3 {
                        offer.set_actions(DndAction::Copy, DndAction::Copy);
                    }
                }
                match &dragging.enter_read {
                    EnterRead::None => {}
                    EnterRead::OnDrop => {
                        dragging.pending_read = Some(Dragging::request_read(&offer));
                    }
                    EnterRead::Collect { count, sent } => {
                        let pipes: Vec<File> = (0..*count)
                            .map(|_| Dragging::request_read(&offer))
                            .collect();
                        let _ = dragging.connection.flush();
                        let _ = sent.send(pipes);
                    }
                }
                dragging.offer = Some(offer);
                let _ = dragging.connection.flush();
                dragging.hear(Dragged::Entered);
            }
            wl_data_device::Event::Leave => {
                if let Some(offer) = dragging.offer.take() {
                    offer.destroy();
                }
            }
            wl_data_device::Event::Drop => {
                if let Some(offer) = dragging.offer.take() {
                    let text = if let Some(mut file) = dragging.pending_read.take() {
                        let mut text = String::new();
                        file.read_to_string(&mut text).expect("the text read");
                        text
                    } else if matches!(dragging.enter_read, EnterRead::Collect { .. }) {
                        String::new()
                    } else {
                        dragging.read(&offer)
                    };
                    if offer.version() >= 3 {
                        offer.finish();
                    }
                    offer.destroy();
                    let _ = dragging.connection.flush();
                    dragging.hear(Dragged::Dropped(text));
                    dragging.done = true;
                }
            }
            _ => {}
        }
    }

    event_created_child!(Dragging, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataSource, ()> for Dragging {
    fn event(
        dragging: &mut Self,
        source: &WlDataSource,
        event: wl_data_source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                let text = dragging.text.clone().unwrap_or_default();
                File::from(fd)
                    .write_all(text.as_bytes())
                    .expect("the text sent");
            }
            wl_data_source::Event::DndFinished => {
                source.destroy();
                dragging.hear(Dragged::Finished);
                dragging.done = true;
            }
            wl_data_source::Event::Cancelled => {
                source.destroy();
                dragging.hear(Dragged::Cancelled);
                dragging.done = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataOffer, ()> for Dragging {
    fn event(
        _: &mut Self,
        _: &WlDataOffer,
        _: wl_data_offer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Dragging {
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

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Dragging {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    XdgToplevelDragManagerV1,
    XdgToplevelDragV1,
    WlDataDeviceManager,
    WlSeat,
    WlCompositor,
    WlSurface,
    WlShm,
    WlShmPool,
    WlBuffer,
);
