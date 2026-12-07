//! A program composing text, over input-method, as those for typing in
//! scripts a keyboard has no keys for do.

use std::{io::Write, os::fd::AsFd, os::unix::net::UnixStream};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_keyboard::KeyState,
        wl_registry,
        wl_seat::WlSeat,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_keyboard_grab_v2::{self, ZwpInputMethodKeyboardGrabV2},
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
    zwp_input_popup_surface_v2::{self, ZwpInputPopupSurfaceV2},
};

use super::{turns::Turns, wait_until};

pub struct InputMethod {
    queue: EventQueue<Composer>,
    composer: Composer,
    method: ZwpInputMethodV2,
    compositor: WlCompositor,
    shm: WlShm,
    turns: Turns,
}

#[derive(Default)]
struct Composer {
    active: bool,
    pending_active: bool,
    activations: u32,
    done: u32,
    unavailable: bool,
    cursor: Option<(i32, i32, i32, i32)>,
    keys: Vec<u32>,
    modifiers: Vec<u32>,
    grabbed: bool,
}

impl InputMethod {
    pub fn new(stream: UnixStream) -> Self {
        let method = Self::connect(stream);
        assert!(!method.unavailable(), "another input method is in use");
        method
    }

    /// One whether or not another input method is in use already.
    pub fn connect(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, mut queue) =
            registry_queue_init::<Composer>(&connection).expect("the globals");
        let handle = queue.handle();
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        let compositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
        let shm = globals.bind(&handle, 1..=1, ()).expect("wl_shm");
        let manager: ZwpInputMethodManagerV2 = globals
            .bind(&handle, 1..=1, ())
            .expect("zwp_input_method_manager_v2");
        let method = manager.get_input_method(&seat, &handle, ());
        let mut composer = Composer::default();
        queue
            .roundtrip(&mut composer)
            .expect("the input method made");
        Self {
            queue,
            composer,
            method,
            compositor,
            shm,
            turns: Turns::default(),
        }
    }

    /// Whether it was told another input method is in use.
    pub fn unavailable(&self) -> bool {
        self.composer.unavailable
    }

    /// Waits for a text field to be in use.
    pub fn wait_active(&mut self) {
        self.wait(|composer| composer.active, "a text field in use");
    }

    /// Waits until it was activated `times` in all.
    pub fn wait_activated(&mut self, times: u32) {
        self.wait(
            |composer| composer.active && composer.activations == times,
            "activated again",
        );
    }

    /// Waits for no text field to be in use.
    pub fn wait_inactive(&mut self) {
        self.wait(|composer| !composer.active, "no text field in use");
    }

    /// Types `text` into the text field in use.
    pub fn type_text(&mut self, text: &str) {
        self.method.commit_string(text.to_owned());
        self.commit();
    }

    /// Shows `text` in the text field in use as being composed, the cursor
    /// at its end.
    pub fn compose(&mut self, text: &str) {
        let end = i32::try_from(text.len()).unwrap();
        self.method.set_preedit_string(text.to_owned(), end, end);
        self.commit();
    }

    /// Takes `before` bytes before the cursor and `after` after it out of
    /// the text field in use.
    pub fn delete(&mut self, before: u32, after: u32) {
        self.method.delete_surrounding_text(before, after);
        self.commit();
    }

    /// Last `done` serial received from the compositor.
    pub fn done_serial(&self) -> u32 {
        self.composer.done
    }

    /// Sends a commit with an explicit `done` serial.
    pub fn commit_with_serial(
        &mut self,
        serial: u32,
        delete: Option<(u32, u32)>,
        text: Option<&str>,
        preedit: Option<&str>,
    ) {
        if let Some((before, after)) = delete {
            self.method.delete_surrounding_text(before, after);
        }
        if let Some(text) = text {
            self.method.commit_string(text.to_owned());
        }
        if let Some(preedit) = preedit {
            let end = i32::try_from(preedit.len()).expect("preedit fits i32");
            self.method.set_preedit_string(preedit.to_owned(), end, end);
        }
        self.method.commit(serial);
        self.queue.flush().expect("the commit sent");
    }

    fn commit(&mut self) {
        self.method.commit(self.composer.done);
        self.queue.flush().expect("the commit sent");
    }

    /// Shows a popup of `width` by `height` in `color` by the text field.
    pub fn show_popup(&mut self, width: i32, height: i32, color: u32) -> WlSurface {
        let handle = self.queue.handle();
        let surface = self.compositor.create_surface(&handle, ());
        self.method.get_input_popup_surface(&surface, &handle, ());
        let pixels: Vec<u8> = (0..width * height)
            .flat_map(|_| (0xFF00_0000 | color).to_le_bytes())
            .collect();
        let mut file = tempfile::tempfile().expect("a file for shared memory");
        file.write_all(&pixels).expect("pixels written");
        let size = i32::try_from(pixels.len()).unwrap();
        let pool = self.shm.create_pool(file.as_fd(), size, &handle, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            wl_shm::Format::Argb8888,
            &handle,
            (),
        );
        pool.destroy();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
        self.queue.flush().expect("the popup sent");
        surface
    }

    /// Waits for the popup to be told the text cursor is at `rectangle`,
    /// relative to it.
    pub fn wait_popup_told(&mut self, rectangle: (i32, i32, i32, i32)) {
        self.wait(
            |composer| composer.cursor == Some(rectangle),
            "the popup told where the text cursor is",
        );
    }

    /// Takes every key pressed, for as long as a text field is in use; the
    /// keymap the compositor sends once the grab is in place says it is.
    pub fn grab_keyboard(&mut self) {
        self.composer.grabbed = false;
        self.request_keyboard_grab();
        self.wait(|composer| composer.grabbed, "the keyboard grabbed");
    }

    /// Asks to grab the keyboard without waiting for a keymap back.
    pub fn request_keyboard_grab(&mut self) {
        self.method.grab_keyboard(&self.queue.handle(), ());
        self.queue.flush().expect("the grab sent");
    }

    /// Processes all events sent by the compositor up to this point.
    pub fn roundtrip(&mut self) {
        self.queue
            .roundtrip(&mut self.composer)
            .expect("the input method roundtrip");
    }

    /// Key codes pressed while the keyboard was grabbed.
    pub fn keys(&self) -> &[u32] {
        &self.composer.keys
    }

    /// Depressed modifier masks told to the keyboard grab.
    pub fn modifiers(&self) -> &[u32] {
        &self.composer.modifiers
    }

    /// Waits for a key to be pressed while the keyboard is grabbed.
    pub fn wait_key(&mut self, code: u32) {
        self.wait(|composer| composer.keys.contains(&code), "a key grabbed");
    }

    fn wait(&mut self, done: impl Fn(&Composer) -> bool, what: &str) {
        wait_until(
            || {
                self.turns
                    .dispatch(&mut self.queue, &mut self.composer)
                    .expect("the compositor's events");
                done(&self.composer)
            },
            what,
        );
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for Composer {
    fn event(
        composer: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => {
                composer.pending_active = true;
                composer.activations += 1;
            }
            zwp_input_method_v2::Event::Deactivate => composer.pending_active = false,
            zwp_input_method_v2::Event::Done => {
                composer.done += 1;
                composer.active = composer.pending_active;
            }
            zwp_input_method_v2::Event::Unavailable => composer.unavailable = true,
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for Composer {
    fn event(
        composer: &mut Self,
        _: &ZwpInputPopupSurfaceV2,
        event: zwp_input_popup_surface_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_input_popup_surface_v2::Event::TextInputRectangle {
            x,
            y,
            width,
            height,
        } = event
        {
            composer.cursor = Some((x, y, width, height));
        }
    }
}

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for Composer {
    fn event(
        composer: &mut Self,
        _: &ZwpInputMethodKeyboardGrabV2,
        event: zwp_input_method_keyboard_grab_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_keyboard_grab_v2::Event::Keymap { .. } => composer.grabbed = true,
            zwp_input_method_keyboard_grab_v2::Event::Key {
                key,
                state: WEnum::Value(KeyState::Pressed),
                ..
            } => composer.keys.push(key),
            zwp_input_method_keyboard_grab_v2::Event::Modifiers { mods_depressed, .. } => {
                composer.modifiers.push(mods_depressed);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Composer {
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
    ($($interface:ty),* $(,)?) => {
        $(
            impl Dispatch<$interface, ()> for Composer {
                fn event(
                    _: &mut Self,
                    _: &$interface,
                    _: <$interface as Proxy>::Event,
                    (): &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
        )*
    };
}

ignore_events!(
    WlSeat,
    WlCompositor,
    WlShm,
    WlShmPool,
    WlBuffer,
    WlSurface,
    ZwpInputMethodManagerV2,
);
