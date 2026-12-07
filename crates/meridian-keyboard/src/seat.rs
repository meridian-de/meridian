//! The keyboard's own connection to Meridian: the input method, which types
//! into the text fields that take one, the virtual keyboard, which types
//! everywhere else and presses the keys with no text, and the session's
//! keymap, which the letters are read from.

use std::{
    cell::RefCell,
    collections::VecDeque,
    os::{fd::OwnedFd, unix::fs::FileExt},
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
    /// Text for people to read, which words are offered for and typed ones
    /// corrected in: not a secret, a number, an address or a terminal's.
    pub words: bool,
    /// Its text before the cursor, as far as its app tells and with the
    /// input method's edits it has yet to tell it took in, and whether it
    /// tells it at all: a terminal's does not.
    pub before: String,
    pub tells_text: bool,
    /// How many times a field was taken up, which an app's field is again
    /// when its window is pressed: what the keys knew of it no longer holds.
    pub taken_up: u32,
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
    /// The field's text told since the last done.
    surrounding: Option<String>,
    edited: Edited,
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
                drop(heard);
                self.edited(0, text);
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

    /// Types `text` in place of `before`, which is just before the cursor:
    /// through the input method into the field in use at once, else, and
    /// where the field's app does not tell its text or tells it late and so
    /// takes no deleting through the input method, with a Backspace a
    /// character and then as typed.
    pub fn replace_before(&self, before: &str, text: &str) {
        let heard = self.heard.borrow();
        match &self.method {
            Some(method)
                if heard.field.active
                    && heard.field.tells_text
                    && !heard.edited.lags
                    && !heard.unavailable =>
            {
                method.delete_surrounding_text(u32::try_from(before.len()).unwrap_or(u32::MAX), 0);
                if !text.is_empty() {
                    method.commit_string(text.to_owned());
                }
                method.commit(heard.done);
                drop(heard);
                self.edited(before.len(), text);
                self.flush();
            }
            _ => {
                let active = heard.field.active && !heard.unavailable;
                drop(heard);
                for _ in before.chars() {
                    self.press(Key::Named(Named::BackSpace), Modifiers::NONE);
                }
                if active {
                    self.edited(before.len(), "");
                }
                if !text.is_empty() {
                    self.type_text(text);
                }
            }
        }
    }

    fn edited(&self, deleted: usize, typed: &str) {
        let changed = {
            let mut heard = self.heard.borrow_mut();
            heard.edited.edit(deleted, typed);
            heard.follow_edits()
        };
        let changed = changed.then(|| self.changed.borrow().clone()).flatten();
        if let Some(changed) = changed {
            changed();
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
        let fd = match self.connection.backend().poll_fd().try_clone_to_owned() {
            Ok(fd) => fd,
            Err(error) => {
                tracing::error!("cannot wait for the compositor: {error}");
                return;
            }
        };
        let weak = Rc::downgrade(self);
        let reading =
            meridian_loop::readable(fd, move || weak.upgrade().is_some_and(|seat| seat.read()));
        match reading {
            Ok(reading) => reading.keep(),
            Err(error) => tracing::error!("cannot wait for the compositor: {error}"),
        }
    }

    fn read(&self) -> bool {
        let changed = {
            let mut queue = self.queue.borrow_mut();
            if let Some(guard) = queue.prepare_read()
                && let Err(error) = guard.read()
                && !matches!(&error, wayland_client::backend::WaylandError::Io(io)
                    if io.kind() == std::io::ErrorKind::WouldBlock)
            {
                tracing::error!("lost the compositor: {error}");
                return false;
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
        true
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
            // A field that tells no content type is for plain text.
            Event::Activate => {
                heard.told = Field {
                    active: true,
                    words: true,
                    taken_up: heard.told.taken_up + 1,
                    ..Field::default()
                };
                heard.surrounding = None;
                heard.edited = Edited::default();
            }
            Event::Deactivate => heard.told.active = false,
            Event::SurroundingText { text, cursor, .. } => {
                let cursor = (cursor as usize).min(text.len());
                heard.surrounding = Some(text.get(..cursor).unwrap_or_default().to_owned());
                heard.told.tells_text = true;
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
                heard.told.words = !heard.told.secret
                    && matches!(
                        purpose,
                        WEnum::Value(
                            ContentPurpose::Normal | ContentPurpose::Alpha | ContentPurpose::Name
                        )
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
                if let Some(text) = heard.surrounding.take() {
                    heard.edited.told(text);
                }
                heard.changed |= heard.follow_edits();
            }
            Event::Unavailable => {
                tracing::info!("another input method has the seat; typing as keys");
                heard.unavailable = true;
            }
            _ => {}
        }
    }
}

impl Heard {
    fn follow_edits(&mut self) -> bool {
        let before = self
            .edited
            .before()
            .filter(|_| self.told.tells_text)
            .unwrap_or_default();
        let told = Field {
            before,
            ..self.told.clone()
        };
        let changed = self.field != told;
        self.field = told;
        changed
    }
}

#[derive(Debug, Default)]
struct Edited {
    /// The text last told since the field was taken up.
    told: Option<String>,
    edits: VecDeque<(Edit, u32)>,
    tells: u32,
    /// The text last told fits none of the edits, as after a change of the
    /// app's own, so the next may have taken in some made before it.
    unmatched: bool,
    /// The field told its text as it was before edits it had been sent.
    /// Browsers then delete by what they told, not by what is there, so
    /// what is deleted goes as Backspace instead.
    lags: bool,
}

#[derive(Debug)]
struct Edit {
    deleted: usize,
    typed: String,
}

// Sixteen unacknowledged edits cover normal typing bursts while bounding O(n^3) replay in taken_in.
const MAX_EDITS: usize = 16;

impl Edit {
    fn made(&self, before: &str) -> Option<String> {
        let kept = before.get(..before.len().checked_sub(self.deleted)?)?;
        Some([kept, &self.typed].concat())
    }
}

impl Edited {
    fn edit(&mut self, deleted: usize, typed: &str) {
        let edit = Edit {
            deleted,
            typed: typed.to_owned(),
        };
        self.edits.push_back((edit, self.tells));
        if self.edits.len() > MAX_EDITS
            && let Some((oldest, _)) = self.edits.pop_front()
            && let Some(told) = &mut self.told
            && let Some(made) = oldest.made(told)
        {
            *told = made;
        }
    }

    fn before(&self) -> Option<String> {
        let mut text = self.told.clone()?;
        for (edit, _) in &self.edits {
            if let Some(made) = edit.made(&text) {
                text = made;
            }
        }
        Some(text)
    }

    /// The field told `text`: the edits it took in are done with. Fitting
    /// none, it is taken to have taken in none made since the text told
    /// before it, and all made earlier.
    fn told(&mut self, text: String) {
        self.tells += 1;
        // Ending in what was typed last, the first text told took the edits
        // in; else it is taken to have taken in none of them.
        let lagging = self
            .edits
            .back()
            .is_some_and(|(edit, _)| !edit.typed.is_empty() && !text.ends_with(&edit.typed));
        let Some(before) = self.told.replace(text) else {
            if lagging {
                self.lags = true;
                self.unmatched = true;
            } else {
                self.edits.clear();
            }
            return;
        };
        if let Some(end) = self.taken_in(&before) {
            self.lags |= end < self.edits.len();
            self.edits.drain(..end);
            self.unmatched = false;
        } else {
            let since = self.tells - 1;
            self.edits.retain(|&(_, made)| made >= since);
            self.unmatched = true;
        }
    }

    fn taken_in(&self, before: &str) -> Option<usize> {
        let told = self.told.as_deref()?;
        let fits = |exactly: bool, made: &str| {
            if exactly {
                made == told
            } else {
                !made.is_empty()
                    && !told.is_empty()
                    && (made.ends_with(told) || told.ends_with(made))
            }
        };
        let count = self.edits.len();
        let firsts = if self.unmatched { count } else { 0 };
        [true, false].into_iter().find_map(|exactly| {
            (0..=count).rev().find(|&end| {
                (0..=firsts.min(end)).any(|first| {
                    self.edits
                        .range(first..end)
                        .try_fold(before.to_owned(), |text, (edit, _)| edit.made(&text))
                        .is_some_and(|made| fits(exactly, &made))
                })
            })
        })
    }
}

delegate_noop!(Heard: ZwpInputMethodManagerV2);
delegate_noop!(Heard: ZwpVirtualKeyboardManagerV1);
delegate_noop!(Heard: ZwpVirtualKeyboardV1);

#[cfg(test)]
mod tests {
    use super::*;

    fn told(edited: &mut Edited, text: &str) -> String {
        edited.told(text.to_owned());
        edited.before().expect("a text told")
    }

    #[test]
    fn a_field_telling_its_text_with_the_edits_taken_in_is_as_it_tells() {
        let mut edited = Edited::default();
        assert_eq!(told(&mut edited, "say "), "say ");
        edited.edit(0, "hello ");
        assert_eq!(edited.before().as_deref(), Some("say hello "));
        assert_eq!(told(&mut edited, "say hello "), "say hello ");
        edited.edit(1, ",");
        assert_eq!(told(&mut edited, "say hello,"), "say hello,");
        assert!(edited.edits.is_empty());
    }

    #[test]
    fn a_field_telling_its_text_as_the_last_edit_came_has_that_edit_laid_over() {
        let mut edited = Edited::default();
        edited.edit(0, "Hello ");
        assert_eq!(told(&mut edited, ""), "Hello ");
        edited.edit(1, ",");
        assert_eq!(told(&mut edited, "Hello "), "Hello,");
        edited.edit(0, " world ");
        assert_eq!(told(&mut edited, "Hello,"), "Hello, world ");
        edited.edit(7, "");
        assert_eq!(told(&mut edited, "Hello, world "), "Hello,");
    }

    #[test]
    fn a_change_of_the_app_s_own_is_taken_in_and_the_edits_since_kept() {
        let mut edited = Edited::default();
        assert_eq!(told(&mut edited, "one two"), "one two");
        edited.edit(0, "x");
        // The cursor went back over "two" as the edit came.
        assert_eq!(told(&mut edited, "one "), "one x");
        edited.edit(0, "y");
        assert_eq!(told(&mut edited, "one x"), "one xy");
        assert_eq!(edited.edits.len(), 1);
    }

    #[test]
    fn a_field_telling_the_text_round_the_cursor_fits_by_its_end() {
        let mut edited = Edited::default();
        assert_eq!(
            told(&mut edited, "a long line of text"),
            "a long line of text"
        );
        edited.edit(0, "s");
        assert_eq!(told(&mut edited, "line of texts"), "line of texts");
        assert!(edited.edits.is_empty());
    }

    #[test]
    fn pending_edits_stay_bounded_and_preserve_text_when_field_lags() {
        let mut edited = Edited::default();
        assert_eq!(told(&mut edited, "start "), "start ");
        for _ in 0..100 {
            edited.edit(0, "a");
        }
        assert!(edited.edits.len() <= 16);
        let typed = format!("start {}", "a".repeat(100));
        assert_eq!(edited.before().as_deref(), Some(typed.as_str()));

        edited.edit(1, "b");
        assert!(edited.edits.len() <= 16);
        let expected = format!("start {}b", "a".repeat(99));
        assert_eq!(edited.before().as_deref(), Some(expected.as_str()));
        assert_eq!(told(&mut edited, &expected), expected);
        assert!(edited.edits.is_empty());
    }

    #[test]
    fn partial_catchup_after_overflow_drains_acknowledged_edits() {
        let mut edited = Edited::default();
        assert_eq!(told(&mut edited, "p:"), "p:");
        for i in 0..24 {
            let digit = (i % 10).to_string();
            edited.edit(0, &digit);
        }
        assert!(edited.edits.len() <= 16);
        assert_eq!(
            told(&mut edited, "p:012345678901"),
            "p:012345678901234567890123"
        );
        assert_eq!(edited.edits.len(), 12);
    }
}
