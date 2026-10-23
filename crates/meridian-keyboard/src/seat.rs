//! The keyboard's own connection to Meridian: the input method, which types
//! into the text fields that take one, the virtual keyboard, which types
//! everywhere else and presses the keys with no text, and the session's
//! keymap, which the letters are read from.

use std::{
    cell::RefCell,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::fs::FileExt,
    },
    rc::Rc,
};

use meridian_typing::{Key, Modifiers, Named, Typist};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_keyboard::{self, WlKeyboard},
        wl_registry::WlRegistry,
        wl_seat::{self, WlSeat},
    },
};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    ContentHint, ContentPurpose,
};
use wayland_protocols_misc::{
    zwp_input_method_v2::client::{
        zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
        zwp_input_method_v2::{self, ZwpInputMethodV2},
    },
    zwp_virtual_keyboard_v1::client::{
        zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
        zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
    },
};
use xkbcommon::xkb;

/// The text field the input method is told of.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Field {
    pub active: bool,
    pub purpose: Purpose,
    /// Its letters start a sentence capitalized.
    pub capitalized: bool,
    /// A password's or another secret's, which takes no words.
    pub secret: bool,
    /// Its text before the cursor, as far as its app tells.
    pub before: String,
}

/// What a field is for, as far as the keys care.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Purpose {
    #[default]
    Text,
    /// Numbers, a phone number or a PIN.
    Digits,
    /// A terminal's, which the keys for commands come up for.
    Terminal,
}

#[derive(Default)]
struct Heard {
    keymap: Option<xkb::Keymap>,
    keyboard: Option<WlKeyboard>,
    /// What the input method was told, and what of it is in effect since
    /// the last done.
    told: Field,
    field: Field,
    done: u32,
    unavailable: bool,
    changed: bool,
}

pub struct Seat {
    connection: Connection,
    queue: RefCell<EventQueue<Heard>>,
    heard: RefCell<Heard>,
    method: Option<ZwpInputMethodV2>,
    typist: Option<RefCell<Typist>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Seat {
    /// Connects to the compositor; none when there is none to connect to.
    pub fn connect() -> Option<Rc<Self>> {
        let connection = Connection::connect_to_env()
            .inspect_err(|error| tracing::warn!("cannot connect to the compositor: {error}"))
            .ok()?;
        let (globals, queue) = registry_queue_init::<Heard>(&connection)
            .inspect_err(|error| tracing::warn!("cannot list the compositor's globals: {error}"))
            .ok()?;
        let handle = queue.handle();
        let seat: WlSeat = globals
            .bind(&handle, 1..=9, ())
            .inspect_err(|error| tracing::warn!("no seat: {error}"))
            .ok()?;
        let method = globals
            .bind::<ZwpInputMethodManagerV2, _, _>(&handle, 1..=1, ())
            .inspect_err(|error| tracing::warn!("no input method: {error}"))
            .ok()
            .map(|manager| manager.get_input_method(&seat, &handle, ()));
        let typist = globals
            .bind::<ZwpVirtualKeyboardManagerV1, _, _>(&handle, 1..=1, ())
            .inspect_err(|error| tracing::warn!("no virtual keyboard: {error}"))
            .ok()
            .map(|manager| {
                let keyboard: ZwpVirtualKeyboardV1 =
                    manager.create_virtual_keyboard(&seat, &handle, ());
                RefCell::new(Typist::new(keyboard))
            });
        let seat = Rc::new(Self {
            connection,
            queue: RefCell::new(queue),
            heard: RefCell::default(),
            method,
            typist,
            changed: RefCell::default(),
        });
        // The seat's keyboard is asked for once its capabilities come, and
        // its keymap comes after.
        seat.roundtrip();
        seat.roundtrip();
        seat.dispatch_as_events_come();
        Some(seat)
    }

    /// Has `changed` run whenever the keymap or the field does.
    pub fn connect_changed(&self, changed: impl Fn() + 'static) {
        self.changed.replace(Some(Rc::new(changed)));
    }

    pub fn field(&self) -> Field {
        self.heard.borrow().field.clone()
    }

    /// The letters of the session's layout `group`, row by row.
    pub fn letters(&self, group: u32) -> Vec<Vec<(String, String)>> {
        self.heard
            .borrow()
            .keymap
            .as_ref()
            .map(|keymap| crate::layout::letters(keymap, group))
            .unwrap_or_default()
    }

    /// Types `text`: through the input method into the field in use, else
    /// as keys into whatever has the keyboard.
    pub fn type_text(&self, text: &str) {
        let heard = self.heard.borrow();
        match &self.method {
            Some(method) if heard.field.active && !heard.unavailable => {
                method.commit_string(text.to_owned());
                method.commit(heard.done);
            }
            _ => {
                drop(heard);
                if let Some(typist) = &self.typist
                    && let Err(error) = typist.borrow_mut().type_text(text)
                {
                    tracing::warn!("cannot type {text}: {error}");
                }
            }
        }
        self.flush();
    }

    /// Deletes `text`, which is just before the cursor: through the input
    /// method from the field in use, else with a Backspace a character.
    pub fn delete_before(&self, text: &str) {
        let heard = self.heard.borrow();
        match &self.method {
            Some(method) if heard.field.active && !heard.unavailable => {
                method.delete_surrounding_text(u32::try_from(text.len()).unwrap_or(u32::MAX), 0);
                method.commit(heard.done);
                self.flush();
            }
            _ => {
                drop(heard);
                for _ in text.chars() {
                    self.press(Key::Named(Named::BackSpace), Modifiers::NONE);
                }
            }
        }
    }

    /// Presses `key`, with `modifiers` held.
    pub fn press(&self, key: Key, modifiers: Modifiers) {
        if let Some(typist) = &self.typist
            && let Err(error) = typist.borrow_mut().press(key, modifiers)
        {
            tracing::warn!("cannot press {key:?}: {error}");
        }
        self.flush();
    }

    fn flush(&self) {
        if let Err(error) = self.connection.flush() {
            tracing::warn!("cannot reach the compositor: {error}");
        }
    }

    fn roundtrip(&self) {
        let mut heard = self.heard.borrow_mut();
        if let Err(error) = self.queue.borrow_mut().roundtrip(&mut heard) {
            tracing::warn!("the compositor did not answer: {error}");
        }
    }

    fn dispatch_as_events_come(self: &Rc<Self>) {
        let fd = self.connection.backend().poll_fd().as_raw_fd();
        let weak = Rc::downgrade(self);
        glib_unix::unix_fd_add_local(fd, glib::IOCondition::IN, move |_, condition| {
            let Some(seat) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if condition.intersects(glib::IOCondition::HUP | glib::IOCondition::ERR) {
                tracing::error!("lost the compositor");
                return glib::ControlFlow::Break;
            }
            seat.read();
            glib::ControlFlow::Continue
        });
    }

    fn read(&self) {
        let changed = {
            let mut queue = self.queue.borrow_mut();
            if let Some(guard) = queue.prepare_read()
                && let Err(error) = guard.read()
                && !matches!(&error, wayland_client::backend::WaylandError::Io(io)
                    if io.kind() == std::io::ErrorKind::WouldBlock)
            {
                tracing::warn!("cannot read from the compositor: {error}");
            }
            let mut heard = self.heard.borrow_mut();
            if let Err(error) = queue.dispatch_pending(&mut heard) {
                tracing::warn!("cannot take the compositor's events: {error}");
            }
            std::mem::take(&mut heard.changed)
        };
        self.flush();
        if changed {
            let changed = self.changed.borrow().clone();
            if let Some(changed) = changed {
                changed();
            }
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Heard {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for Heard {
    fn event(
        heard: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
            && capabilities.contains(wl_seat::Capability::Keyboard)
            && heard.keyboard.is_none()
        {
            heard.keyboard = Some(seat.get_keyboard(handle, ()));
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap {
            format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
            fd,
            size,
        } = event
        {
            // The keymaps typed with come too, while they are typed with.
            if let Some(keymap) = read_keymap(fd, size as usize) {
                heard.keymap = Some(keymap);
                heard.changed = true;
            }
        }
    }
}

fn read_keymap(fd: OwnedFd, size: usize) -> Option<xkb::Keymap> {
    // Every client is handed the same file, and so its offset.
    let mut text = vec![0; size];
    if let Err(error) = std::fs::File::from(fd).read_exact_at(&mut text, 0) {
        tracing::warn!("cannot read the keymap: {error}");
        return None;
    }
    let text = String::from_utf8_lossy(&text)
        .trim_end_matches('\0')
        .to_owned();
    if meridian_typing::typing_keymap(&text) {
        return None;
    }
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    xkb::Keymap::new_from_string(
        &context,
        text,
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
}

impl Dispatch<ZwpInputMethodV2, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_input_method_v2::Event;
        match event {
            Event::Activate => {
                heard.told = Field {
                    active: true,
                    ..Field::default()
                }
            }
            Event::Deactivate => heard.told.active = false,
            Event::SurroundingText { text, cursor, .. } => {
                let cursor = (cursor as usize).min(text.len());
                text.get(..cursor)
                    .unwrap_or_default()
                    .clone_into(&mut heard.told.before);
            }
            Event::ContentType { hint, purpose } => {
                heard.told.capitalized = matches!(hint, WEnum::Value(hint)
                    if hint.contains(ContentHint::AutoCapitalization));
                heard.told.secret = matches!(hint, WEnum::Value(hint)
                    if hint.intersects(ContentHint::HiddenText | ContentHint::SensitiveData))
                    || matches!(
                        purpose,
                        WEnum::Value(ContentPurpose::Password | ContentPurpose::Pin)
                    );
                heard.told.purpose = match purpose {
                    WEnum::Value(
                        ContentPurpose::Digits
                        | ContentPurpose::Number
                        | ContentPurpose::Phone
                        | ContentPurpose::Pin,
                    ) => Purpose::Digits,
                    WEnum::Value(ContentPurpose::Terminal) => Purpose::Terminal,
                    _ => Purpose::Text,
                };
            }
            Event::Done => {
                heard.done += 1;
                if heard.field != heard.told {
                    heard.field = heard.told.clone();
                    heard.changed = true;
                }
            }
            Event::Unavailable => {
                tracing::info!("another input method has the seat; typing as keys");
                heard.unavailable = true;
            }
            _ => {}
        }
    }
}

delegate_noop!(Heard: ZwpInputMethodManagerV2);
delegate_noop!(Heard: ZwpVirtualKeyboardManagerV1);
delegate_noop!(Heard: ZwpVirtualKeyboardV1);
