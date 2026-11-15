//! The page of what was copied: the shell's clipboard history, newest first,
//! each entry typed as it is tapped; along the bottom a key back to the
//! letters, a button forgetting them all and Backspace.

use meridian_toolkit::Widget;
use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
};

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, Insets, Sender, View, column, empty, grid, label, overlay, scroll,
};

use crate::keys::{KEY_MARGIN, KEY_RADIUS, Message, font};

const SHELL: &str = "org.meridian.Shell";
const PATH: &str = "/org/meridian/Shell/ClipboardHistory";
const NAME: &str = "org.meridian.Keyboard";
const INTERFACE: &str = "org.meridian.ClipboardHistory";
const SHOWN_CHARS: usize = 300;
const SHOWN_LINES: usize = 2;
const ENTRY_HEIGHT: f32 = 44.0;
const ENTRY_PADDING: Insets = Insets {
    top: 8.0,
    right: 12.0,
    bottom: 8.0,
    left: 12.0,
};

pub struct ClipboardPage {
    /// What the history holds, as last read.
    pub entries: Vec<String>,
    sender: Sender<Message>,
    bus: Rc<OnceCell<gio::DBusConnection>>,
    heard: Rc<RefCell<Option<gio::SignalSubscription>>>,
}

impl ClipboardPage {
    /// The page, telling the entries it reads through `sender`.
    pub fn new(sender: Sender<Message>) -> Self {
        Self {
            entries: Vec::new(),
            sender,
            bus: Rc::default(),
            heard: Rc::default(),
        }
    }

    /// Reads the entries anew, and hears the history change from now on.
    pub fn show(&self) {
        let (sender, bus, heard) = (
            self.sender.clone(),
            Rc::clone(&self.bus),
            Rc::clone(&self.heard),
        );
        glib::spawn_future_local(async move {
            if bus.get().is_none() {
                let Some(connected) = session_bus().await else {
                    return;
                };
                bus.get_or_init(|| connected);
            }
            let Some(bus) = bus.get() else {
                return;
            };
            if heard.borrow().is_none() {
                let told = sender.clone();
                let subscription = bus.subscribe_to_signal(
                    Some(SHELL),
                    Some(INTERFACE),
                    Some("Changed"),
                    Some(PATH),
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |_| told.send(Message::ClipboardChanged),
                );
                heard.replace(Some(subscription));
            }
            sender.send(Message::Entries(entries(bus).await));
        });
    }

    /// The page, `row` the height of a row of keys, `first` and `last` at
    /// the ends of its bottom row.
    pub fn view(
        &self,
        row_height: f32,
        first: View<Message>,
        last: View<Message>,
    ) -> View<Message> {
        let place: View<Message> = if self.entries.is_empty() {
            label(gettext("Nothing copied yet"))
                .opacity(0.6)
                .align(Align::Center, Align::Center)
                .expand(true, true)
                .into()
        } else {
            let entries = self.entries.iter().map(|text| {
                let shown: String = text.trim().chars().take(SHOWN_CHARS).collect();
                overlay![
                    label(shown)
                        .font(font(15))
                        .max_lines(SHOWN_LINES)
                        .ellipsize()
                        .margin(ENTRY_PADDING)
                        .align(Align::Fill, Align::Center)
                ]
                .min_size(0.0, ENTRY_HEIGHT)
                .margin(Insets::all(KEY_MARGIN))
                .radius(KEY_RADIUS)
                .control(true)
                .on_press(Message::Paste(text.clone()))
            });
            scroll(Axis::Down, column(entries))
                .expand(true, true)
                .into()
        };
        let clear = overlay![
            label(gettext("Clear All"))
                .font(font(15))
                .align(Align::Center, Align::Center)
        ]
        .margin(Insets::all(KEY_MARGIN))
        .radius(KEY_RADIUS)
        .control(true)
        .on_press(Message::ClearClipboard);
        // Its ends as wide as the keys they are, of the 40 the letters are
        // laid out in.
        let bar = grid([
            first.cell(0, 0, 6, 1),
            clear.cell(6, 0, 9, 1),
            empty().cell(15, 0, 19, 1),
            last.cell(34, 0, 6, 1),
        ])
        .grid_homogeneous(true, true)
        .min_size(0.0, row_height);
        column![place, bar].into()
    }
}

/// Takes the keyboard's name on the session bus: the shell tells what was
/// copied to its owner alone.
pub fn own_name() {
    glib::spawn_future_local(async {
        let Some(bus) = session_bus().await else {
            return;
        };
        // Owned as long as the keyboard runs.
        let _ = gio::bus_own_name_on_connection(
            &bus,
            NAME,
            gio::BusNameOwnerFlags::NONE,
            |_, _| {},
            |_, name| tracing::warn!("{name} is another's: the clipboard history is not shown"),
        );
    });
}

async fn session_bus() -> Option<gio::DBusConnection> {
    gio::bus_get_future(gio::BusType::Session)
        .await
        .inspect_err(|error| tracing::warn!("no session bus for the clipboard history: {error}"))
        .ok()
}

async fn entries(bus: &gio::DBusConnection) -> Vec<String> {
    let answer = bus
        .call_future(
            Some(SHELL),
            PATH,
            INTERFACE,
            "Entries",
            None,
            Some(glib::VariantTy::new("(as)").expect("a type")),
            gio::DBusCallFlags::NO_AUTO_START,
            -1,
        )
        .await;
    match answer {
        Ok(answer) => answer
            .get::<(Vec<String>,)>()
            .map(|(entries,)| entries)
            .unwrap_or_default(),
        Err(error) => {
            tracing::warn!("the clipboard history was not read: {error}");
            Vec::new()
        }
    }
}

pub fn clear_history() {
    glib::spawn_future_local(async {
        let Some(bus) = session_bus().await else {
            return;
        };
        if let Err(error) = bus
            .call_future(
                Some(SHELL),
                PATH,
                INTERFACE,
                "Clear",
                None,
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                -1,
            )
            .await
        {
            tracing::warn!("the clipboard history was not cleared: {error}");
        }
    });
}
