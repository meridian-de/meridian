//! A program composing text, over input-method, as those for typing in
//! scripts a keyboard has no keys for do.

use std::os::unix::net::UnixStream;

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat::WlSeat},
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};

use super::{turns::Turns, wait_until};

pub struct InputMethod {
    queue: EventQueue<Composer>,
    composer: Composer,
    method: ZwpInputMethodV2,
    turns: Turns,
}

#[derive(Default)]
struct Composer {
    active: bool,
    pending_active: bool,
    done: u32,
    unavailable: bool,
}

impl InputMethod {
    pub fn new(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, mut queue) =
            registry_queue_init::<Composer>(&connection).expect("the globals");
        let handle = queue.handle();
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        let manager: ZwpInputMethodManagerV2 = globals
            .bind(&handle, 1..=1, ())
            .expect("zwp_input_method_manager_v2");
        let method = manager.get_input_method(&seat, &handle, ());
        let mut composer = Composer::default();
        queue
            .roundtrip(&mut composer)
            .expect("the input method made");
        assert!(!composer.unavailable, "another input method is in use");
        Self {
            queue,
            composer,
            method,
            turns: Turns::default(),
        }
    }

    /// Waits for a text field to be in use.
    pub fn wait_active(&mut self) {
        wait_until(
            || {
                self.turns
                    .dispatch(&mut self.queue, &mut self.composer)
                    .expect("the compositor's events");
                self.composer.active
            },
            "a text field in use",
        );
    }

    /// Types `text` into the text field in use.
    pub fn type_text(&mut self, text: &str) {
        self.method.commit_string(text.to_owned());
        self.method.commit(self.composer.done);
        self.queue.flush().expect("the text sent");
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
            zwp_input_method_v2::Event::Activate => composer.pending_active = true,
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

impl Dispatch<WlSeat, ()> for Composer {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: <WlSeat as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpInputMethodManagerV2, ()> for Composer {
    fn event(
        _: &mut Self,
        _: &ZwpInputMethodManagerV2,
        _: <ZwpInputMethodManagerV2 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
