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

use meridian_i18n::tr;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
};

use meridian_loop::{
    Task,
    bus::{self, Refusal, Return},
};
use meridian_toolkit::{
    Align, Axis, Component, Context, Font, Insets, Keysym, Running, Sender, Surface, View,
    WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, column, label, overlay, row, scroll,
    style::Choices, swatch,
};
use zbus::{fdo::DBusProxy, message::Message as Call, names::BusName};

use meridian_config::groups::Privacy;

use crate::{
    Shell, color, config,
    picker::{self, At},
    wayland::Change,
};

const ACTION: &str = "clipboard-history";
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
    app: Running<Card>,
    heard_lock: RefCell<Option<meridian_control::Follower>>,
    reading: RefCell<Option<Task>>,
    following: RefCell<Option<config::Following>>,
}

struct Kept {
    entries: RefCell<VecDeque<String>>,
    locked: Cell<bool>,
    served: RefCell<Option<crate::actions::Actions>>,
    card: Sender<Message>,
}

impl Kept {
    fn changed(&self) {
        self.card.send(Message::Changed);
        if let Some(actions) = &*self.served.borrow() {
            actions.signal(PATH, INTERFACE, "Changed");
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
    pub fn new(shell: &Rc<Shell>, application: &crate::actions::Actions) -> Rc<Self> {
        let mut kept = None;
        let app = Running::new(&shell.display, |sender| {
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
            following: RefCell::default(),
        });
        history.read_copies();
        let weak = Rc::downgrade(&history);
        application.add(ACTION, None, move |_| {
            if let Some(history) = weak.upgrade() {
                history.toggle();
            }
        });
        history.follow_setting(application);
        history.serve(application);
        history
    }

    fn on() -> bool {
        config::get::<Privacy>().clipboard_history
    }

    fn follow_setting(self: &Rc<Self>, actions: &crate::actions::Actions) {
        actions.set_enabled(ACTION, Self::on());
        let (weak, actions) = (Rc::downgrade(self), actions.clone());
        let following = config::follow::<Privacy>(move |privacy| {
            let Some(history) = weak.upgrade() else {
                return;
            };
            actions.set_enabled(ACTION, privacy.clipboard_history);
            if !privacy.clipboard_history {
                history.app.sender().send(Message::Close);
                history.kept.clear();
            }
        });
        self.following.replace(Some(following));
    }

    fn serve(self: &Rc<Self>, application: &crate::actions::Actions) {
        let weak = Rc::downgrade(&self.kept);
        let heard = meridian_control::follow(&["lock"], move |event| {
            if event["event"] == "lock"
                && let Some(kept) = weak.upgrade()
            {
                let locked = event["locked"] == true;
                if kept.locked.replace(locked) != locked {
                    kept.changed();
                }
            }
        });
        self.heard_lock.replace(heard);
        let weak = Rc::downgrade(&self.kept);
        application.serve(PATH, INTROSPECTION, move |actions, call| {
            let (weak, actions) = (weak.clone(), actions.clone());
            meridian_loop::spawn(async move {
                let answered = if is_reader(actions.connection(), &call).await {
                    answer(&weak, &call)
                } else {
                    Err((
                        bus::error::ACCESS_DENIED,
                        "only the on-screen keyboard reads the clipboard history".to_owned(),
                    ))
                };
                actions.reply(&call, answered);
            });
        });
        self.kept.served.replace(Some(application.clone()));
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
        if !Self::on() {
            return;
        }
        let Some(reading) = self.shell.wayland.take_copied() else {
            return;
        };
        let weak: Weak<Self> = Rc::downgrade(self);
        let read = Task::start(async move {
            let Some(text) = reading.await.filter(|text| !text.trim().is_empty()) else {
                return;
            };
            if let Some(history) = weak.upgrade()
                && Self::on()
            {
                history.kept.keep(text);
            }
        });
        // An app that never ends what it writes would otherwise hold a read
        // open for every copy; one copied over is given up.
        self.reading.replace(Some(read));
    }

    fn toggle(self: &Rc<Self>) {
        if self.app.with(|card| card.open.is_some()) {
            self.app.sender().send(Message::Close);
            return;
        }
        let sender = self.app.sender();
        meridian_loop::spawn(async move {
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
        let title = label(tr!("clipboard"))
            .font(Font::HEADING)
            .expand_width()
            .align(Align::Start, Align::Center)
            .margin(Insets {
                right: TITLE_SIDES,
                bottom: HEADER_GAP,
                left: TITLE_SIDES,
                ..Insets::default()
            });
        let clear = overlay![
            label(tr!("clear-all"))
                .font(Font::HEADING)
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
            label(tr!("nothing-copied-yet"))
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
async fn is_reader(connection: &zbus::Connection, call: &Call) -> bool {
    let header = call.header();
    let Some(caller) = header.sender() else {
        return false;
    };
    let Ok(names) = DBusProxy::new(connection).await else {
        return false;
    };
    let reader = BusName::try_from(READER).expect("the keyboard's name");
    names
        .get_name_owner(reader)
        .await
        .is_ok_and(|owner| owner.as_str() == caller.as_str())
}

fn answer(kept: &Weak<Kept>, call: &Call) -> Result<Return, Refusal> {
    let Some(kept) = kept.upgrade() else {
        return Err((bus::error::FAILED, "the shell is going".to_owned()));
    };
    let header = call.header();
    let method = header
        .member()
        .map(zbus::names::MemberName::as_str)
        .unwrap_or_default();
    match method {
        "Entries" => {
            let entries: Vec<String> = if kept.locked.get() {
                Vec::new()
            } else {
                kept.entries.borrow().iter().cloned().collect()
            };
            Ok(Return::with(entries))
        }
        "Clear" => {
            if !kept.locked.get() {
                kept.clear();
            }
            Ok(Return::empty())
        }
        _ => Err((bus::error::UNKNOWN_METHOD, method.to_owned())),
    }
}
