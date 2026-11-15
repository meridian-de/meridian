//! The clipboard history: the text copied since the shell started, newest
//! first, kept in memory only and without what password managers copy. It
//! is shown in a card at the pointer, where Enter or a click puts an entry
//! back on the clipboard, Delete forgets it, and Escape or a click anywhere
//! else closes it. An entry that is a color has a dot of it. With the
//! history turned off nothing copied is read, and what was kept goes.
//!
//! The on-screen keyboard reads it over D-Bus, `Entries` newest first and
//! `Changed` as they change, for a page of its own; none while the session
//! is locked, as the keyboard shows over the lock screen too.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, App, Axis, Component, Context, HEADING_FONT, Insets, Keysym, Sender, Surface, View,
    WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, column, label, overlay, row, scroll,
    style::Choices, swatch,
};

use crate::{
    Shell, color, motion,
    picker::{self, At},
    session,
    wayland::Change,
};

const ACTION: &str = "clipboard-history";
const BEHAVIOUR: &str = "org.meridian.behaviour";
const KEY: &str = "clipboard-history";
const KEPT: usize = 25;
const WIDTH: f32 = 480.0;
const LIST_HEIGHT: f32 = 420.0;
/// Of an entry, as much as its row shows, in as many lines at most.
const SHOWN_CHARS: usize = 300;
const SHOWN_LINES: usize = 2;
const TITLE_SIDES: f32 = 12.0;
const HEADER_GAP: f32 = 8.0;
const CLEAR_HEIGHT: f32 = 28.0;
const CLEAR_RADIUS: f32 = 10.0;
const CLEAR_SIDES: f32 = 12.0;
const EMPTY_OPACITY: f32 = 0.7;
const EMPTY_ENDS: f32 = 24.0;
const DOT: f32 = 16.0;
const DOT_GAP: f32 = 12.0;
const PATH: &str = "/org/meridian/Shell/ClipboardHistory";
const READER: &str = "org.meridian.Keyboard";
const INTERFACE: &str = "org.meridian.ClipboardHistory";
const INTROSPECTION: &str = r#"<node>
  <interface name="org.meridian.ClipboardHistory">
    <method name="Entries"><arg type="as" direction="out"/></method>
    <method name="Clear"/>
    <signal name="Changed"/>
  </interface>
</node>"#;

pub struct ClipboardHistory {
    shell: Rc<Shell>,
    kept: Rc<Kept>,
    app: App<Card>,
    heard_lock: RefCell<Option<glib::JoinHandle<()>>>,
    reading: RefCell<Option<glib::JoinHandle<()>>>,
    settings: Option<gio::Settings>,
}

struct Kept {
    entries: RefCell<VecDeque<String>>,
    locked: Cell<bool>,
    served: RefCell<Option<(gio::DBusConnection, gio::RegistrationId)>>,
    card: Sender<Message>,
}

impl Kept {
    fn changed(&self) {
        self.card.send(Message::Changed);
        if let Some((connection, _)) = &*self.served.borrow()
            && let Err(error) = connection.emit_signal(None, PATH, INTERFACE, "Changed", None)
        {
            tracing::warn!("the clipboard history's change was not told: {error}");
        }
    }

    fn keep(&self, text: String) {
        let mut entries = self.entries.borrow_mut();
        entries.retain(|kept| *kept != text);
        entries.push_front(text);
        entries.truncate(KEPT);
        drop(entries);
        self.changed();
    }

    fn forget(&self, index: usize) {
        if self.entries.borrow_mut().remove(index).is_some() {
            self.changed();
        }
    }

    fn clear(&self) {
        self.entries.borrow_mut().clear();
        self.changed();
    }
}

impl ClipboardHistory {
    pub fn new(shell: &Rc<Shell>, application: &gio::Application) -> Rc<Self> {
        let mut kept = None;
        let app = App::new(&shell.display, |sender| {
            let shared = Rc::new(Kept {
                entries: RefCell::default(),
                locked: Cell::new(false),
                served: RefCell::default(),
                card: sender.clone(),
            });
            kept = Some(Rc::clone(&shared));
            Card {
                shell: Rc::clone(shell),
                kept: shared,
                sender,
                open: None,
                opened: 0,
            }
        });
        let history = Rc::new(Self {
            shell: Rc::clone(shell),
            kept: kept.expect("made with the card"),
            app,
            heard_lock: RefCell::default(),
            reading: RefCell::default(),
            settings: motion::settings_if_installed(BEHAVIOUR)
                .filter(|settings| motion::has_key(settings, KEY)),
        });
        history.read_copies();
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&history);
        action.connect_activate(move |_, _| {
            if let Some(history) = weak.upgrade() {
                history.toggle();
            }
        });
        application.add_action(&action);
        history.follow_setting(&action);
        history.serve(application);
        history
    }

    fn on(&self) -> bool {
        self.settings
            .as_ref()
            .is_none_or(|settings| settings.boolean(KEY))
    }

    fn follow_setting(self: &Rc<Self>, action: &gio::SimpleAction) {
        let Some(settings) = &self.settings else {
            return;
        };
        action.set_enabled(self.on());
        let (weak, action) = (Rc::downgrade(self), action.clone());
        settings.connect_changed(Some(KEY), move |_, _| {
            let Some(history) = weak.upgrade() else {
                return;
            };
            let on = history.on();
            action.set_enabled(on);
            if !on {
                history.app.sender().send(Message::Close);
                history.kept.clear();
            }
        });
    }

    fn serve(self: &Rc<Self>, application: &gio::Application) {
        let weak = Rc::downgrade(&self.kept);
        let heard = session::follow_meridian(&["lock"], move |event| {
            if event["event"] == "lock"
                && let Some(kept) = weak.upgrade()
            {
                kept.locked.set(event["locked"] == true);
                kept.changed();
            }
        });
        self.heard_lock.replace(Some(heard));
        let Some(connection) = application.dbus_connection() else {
            return;
        };
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION).expect("the history's interface");
        let weak = Rc::downgrade(&self.kept);
        let served = connection
            .register_object(
                PATH,
                &node
                    .lookup_interface(INTERFACE)
                    .expect("the history's interface"),
            )
            .method_call(move |connection, caller, _, _, method, _, invocation| {
                let (weak, caller) = (weak.clone(), caller.map(str::to_owned));
                let method = method.to_owned();
                glib::spawn_future_local(async move {
                    if !is_reader(&connection, caller.as_deref()).await {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "only the on-screen keyboard reads the clipboard history",
                        );
                        return;
                    }
                    answer(&weak, &method, invocation);
                });
            })
            .build();
        match served {
            Ok(registration) => {
                self.kept.served.replace(Some((connection, registration)));
            }
            Err(error) => tracing::warn!("the clipboard history cannot be served: {error}"),
        }
    }

    fn read_copies(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.shell.wayland.connect_changed(move |change| {
            if change == Change::Copied
                && let Some(history) = weak.upgrade()
            {
                history.read_copied();
            }
        });
    }

    fn read_copied(self: &Rc<Self>) {
        if !self.on() {
            return;
        }
        let Some(reading) = self.shell.wayland.take_copied() else {
            return;
        };
        let weak: Weak<Self> = Rc::downgrade(self);
        let read = glib::spawn_future_local(async move {
            let Some(text) = reading.await.filter(|text| !text.trim().is_empty()) else {
                return;
            };
            if let Some(history) = weak.upgrade()
                && history.on()
            {
                history.kept.keep(text);
            }
        });
        // An app that never ends what it writes would otherwise hold a read
        // open for every copy; one copied over is given up.
        if let Some(before) = self.reading.replace(Some(read)) {
            before.abort();
        }
    }

    fn toggle(self: &Rc<Self>) {
        if self.app.with(|card| card.open.is_some()) {
            self.app.sender().send(Message::Close);
            return;
        }
        let sender = self.app.sender();
        glib::spawn_future_local(async move {
            sender.send(Message::Open(picker::pointer().await));
        });
    }
}

#[derive(Clone)]
enum Message {
    Open(At),
    Changed,
    Focused(usize, bool),
    Copy(usize),
    Forget,
    Clear,
    Close,
}

struct Open {
    at: At,
    chosen: usize,
}

struct Card {
    shell: Rc<Shell>,
    kept: Rc<Kept>,
    sender: Sender<Message>,
    open: Option<Open>,
    opened: u64,
}

impl Card {
    fn close(&mut self) {
        if self.open.take().is_some() {
            self.shell.overlays.closed(ACTION);
        }
    }

    fn header() -> View<Message> {
        let title = label(gettext("Clipboard"))
            .font(HEADING_FONT)
            .expand_width()
            .align(Align::Start, Align::Center)
            .margin(Insets {
                right: TITLE_SIDES,
                bottom: HEADER_GAP,
                left: TITLE_SIDES,
                ..Insets::default()
            });
        let clear = overlay![
            label(gettext("Clear All"))
                .font(HEADING_FONT)
                .align(Align::Center, Align::Center)
                .margin(Insets {
                    right: CLEAR_SIDES,
                    left: CLEAR_SIDES,
                    ..Insets::default()
                })
        ]
        .min_size(0.0, CLEAR_HEIGHT)
        .radius(CLEAR_RADIUS)
        .control(true)
        .focusable(false)
        .on_press(Message::Clear)
        .margin(Insets {
            bottom: HEADER_GAP,
            ..Insets::default()
        });
        row![title, clear].into()
    }

    fn entry(index: usize, text: &str, chosen: bool) -> View<Message> {
        let shown: String = text.trim().chars().take(SHOWN_CHARS).collect();
        let mut content: Vec<View<_>> = vec![
            label(shown)
                .max_lines(SHOWN_LINES)
                .ellipsize()
                .expand_width()
                .align(Align::Start, Align::Center)
                .into(),
        ];
        if let Some(shade) = color::parse(text) {
            content.push(
                swatch(shade)
                    .min_size(DOT, DOT)
                    .radius(DOT / 2.0)
                    .align(Align::Center, Align::Center)
                    .margin(Insets {
                        left: DOT_GAP,
                        ..Insets::default()
                    }),
            );
        }
        let entry = picker::row(row(content).into(), chosen)
            .on_press(Message::Copy(index))
            .on_focus(move |focused| Message::Focused(index, focused));
        if chosen { entry.autofocus() } else { entry }
    }
}

impl Component for Card {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Open(at) => {
                let sender = self.sender.clone();
                self.shell
                    .overlays
                    .opening(ACTION, move || sender.send(Message::Close));
                self.open = Some(Open { at, chosen: 0 });
                self.opened += 1;
            }
            Message::Focused(index, true) => {
                if let Some(open) = &mut self.open {
                    open.chosen = index;
                }
            }
            // Drawn anew, as after any message.
            Message::Changed | Message::Focused(_, false) => {}
            Message::Copy(index) => {
                let text = self.kept.entries.borrow().get(index).cloned();
                if let Some(text) = text {
                    self.shell.wayland.copy(&text);
                }
                self.close();
            }
            Message::Forget => {
                if let Some(open) = &mut self.open {
                    self.kept.forget(open.chosen);
                    // The one after takes its place, or the one before when
                    // it was the last.
                    let left = self.kept.entries.borrow().len();
                    open.chosen = open.chosen.min(left.saturating_sub(1));
                }
            }
            Message::Clear => self.kept.clear(),
            Message::Close => self.close(),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        let entries = self.kept.entries.borrow();
        let list: View<Message> = if entries.is_empty() {
            label(gettext("Nothing copied yet"))
                .opacity(EMPTY_OPACITY)
                .align(Align::Center, Align::Center)
                .margin(Insets {
                    top: EMPTY_ENDS,
                    bottom: EMPTY_ENDS,
                    ..Insets::default()
                })
                .into()
        } else {
            let rows = entries
                .iter()
                .enumerate()
                .map(|(index, text)| Card::entry(index, text, index == open.chosen));
            scroll(Axis::Down, column(rows).arrow_navigation())
                .max_content_size(LIST_HEIGHT)
                .into()
        };
        let content = column![Card::header(), list].on_key(|keystroke| {
            (keystroke.pressed && matches!(keystroke.keysym, Keysym::Delete | Keysym::KP_Delete))
                .then_some(Message::Forget)
        });
        let card = picker::card(WIDTH, content.into());
        vec![picker::surface(
            "clipboard-history",
            self.opened,
            &open.at,
            card,
            Message::Close,
        )]
    }
}

/// Whether `caller` is the on-screen keyboard: the owner of its name as
/// the bus has it now, asked as each call comes so that one just taken
/// counts.
async fn is_reader(connection: &gio::DBusConnection, caller: Option<&str>) -> bool {
    let Some(caller) = caller else {
        return false;
    };
    connection
        .call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            Some(&(READER,).to_variant()),
            Some(glib::VariantTy::new("(s)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()
        .and_then(|owner| owner.get::<(String,)>())
        .is_some_and(|(owner,)| owner == caller)
}

fn answer(kept: &Weak<Kept>, method: &str, invocation: gio::DBusMethodInvocation) {
    let Some(kept) = kept.upgrade() else {
        invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", "the shell is going");
        return;
    };
    match method {
        "Entries" => {
            let entries: Vec<String> = if kept.locked.get() {
                Vec::new()
            } else {
                kept.entries.borrow().iter().cloned().collect()
            };
            invocation.return_value(Some(&(entries,).to_variant()));
        }
        "Clear" => {
            if !kept.locked.get() {
                kept.clear();
            }
            invocation.return_value(None);
        }
        _ => invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
    }
}
