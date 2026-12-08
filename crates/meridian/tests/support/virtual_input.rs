//! A client typing and pointing as devices would, over virtual-keyboard and
//! wlr-virtual-pointer, the way remote desktops and typing tools do.

use std::{io::Write, os::fd::AsFd, os::unix::net::UnixStream};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_keyboard::KeymapFormat, wl_pointer, wl_registry, wl_seat::WlSeat},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};
use xkbcommon::xkb;

/// What absolute positions are given in: the layout in pixels.
pub const EXTENT: u32 = 10_000;

pub struct Devices {
    connection: Connection,
    queue: EventQueue<Nothing>,
    pointer: ZwlrVirtualPointerV1,
    keyboard: ZwpVirtualKeyboardV1,
    time: u32,
}

impl Devices {
    /// A pointer and a keyboard with a US layout.
    pub fn new(stream: UnixStream) -> Self {
        Self::with_layout(stream, "us")
    }

    /// A pointer and a keyboard with an xkb layout of its own.
    pub fn with_layout(stream: UnixStream, layout: &str) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, mut queue) =
            registry_queue_init::<Nothing>(&connection).expect("the globals");
        let handle = queue.handle();
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        let pointers: ZwlrVirtualPointerManagerV1 = globals
            .bind(&handle, 1..=2, ())
            .expect("zwlr_virtual_pointer_manager_v1");
        let keyboards: ZwpVirtualKeyboardManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("zwp_virtual_keyboard_manager_v1");
        let pointer = pointers.create_virtual_pointer(Some(&seat), &handle, ());
        let keyboard = keyboards.create_virtual_keyboard(&seat, &handle, ());
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "",
            "",
            layout,
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("a keymap of the layout")
        .get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        let mut file = tempfile::tempfile().expect("a file for the keymap");
        file.write_all(keymap.as_bytes())
            .expect("the keymap written");
        file.write_all(&[0]).expect("the keymap ended");
        let size = u32::try_from(keymap.len() + 1).expect("a keymap of a sane size");
        keyboard.keymap(KeymapFormat::XkbV1.into(), file.as_fd(), size);
        queue.roundtrip(&mut Nothing).expect("the devices made");
        Self {
            connection,
            queue,
            pointer,
            keyboard,
            time: 0,
        }
    }

    fn tick(&mut self) -> u32 {
        self.time += 1;
        self.time
    }

    fn flush(&self) {
        self.connection.flush().expect("the input sent");
    }

    /// Moves the pointer to a point in the layout, of `EXTENT` pixels a side.
    pub fn move_to(&mut self, x: u32, y: u32) {
        let time = self.tick();
        self.pointer.motion_absolute(time, x, y, EXTENT, EXTENT);
        self.pointer.frame();
        self.flush();
    }

    pub fn move_by(&mut self, dx: f64, dy: f64) {
        let time = self.tick();
        self.pointer.motion(time, dx, dy);
        self.pointer.frame();
        self.flush();
    }

    pub fn click(&mut self, button: u32) {
        for state in [
            wl_pointer::ButtonState::Pressed,
            wl_pointer::ButtonState::Released,
        ] {
            let time = self.tick();
            self.pointer.button(time, button, state);
            self.pointer.frame();
        }
        self.flush();
    }

    /// Taps a key by its evdev code.
    pub fn tap(&mut self, key: u32) {
        for pressed in [1, 0] {
            let time = self.tick();
            self.keyboard.key(time, key, pressed);
        }
        self.flush();
    }

    /// Sends a discrete vertical scroll step and waits for the compositor to process it.
    pub fn scroll_discrete(&mut self, value: f64, discrete: i32) {
        let time = self.tick();
        self.pointer
            .axis_discrete(time, wl_pointer::Axis::VerticalScroll, value, discrete);
        self.pointer.frame();
        self.queue
            .roundtrip(&mut Nothing)
            .expect("the scroll processed");
    }
}

pub struct Nothing;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Nothing {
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
        impl Dispatch<$interface, ()> for Nothing {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WlSeat,
    ZwlrVirtualPointerManagerV1,
    ZwlrVirtualPointerV1,
    ZwpVirtualKeyboardManagerV1,
    ZwpVirtualKeyboardV1,
);
