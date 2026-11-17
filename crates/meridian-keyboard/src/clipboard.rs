//! The page of what was copied: the shell's clipboard history, newest first,
//! each entry typed as it is tapped; along the bottom a key back to the
//! letters, a button forgetting them all and Backspace.

use std::{cell::RefCell, pin::pin, rc::Rc};

use futures_util::StreamExt;
use meridian_i18n::gettext;
use meridian_loop::bus;
use meridian_toolkit::{
    Align, Axis, Insets, Sender, View, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
    column, empty, grid, label, overlay, scroll,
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
    heard: Rc<RefCell<Option<glib::JoinHandle<()>>>>,
}

impl Drop for ClipboardPage {
    fn drop(&mut self) {
        if let Some(heard) = self.heard.take() {
            heard.abort();
        }
    }
}

impl ClipboardPage {
    /// The page, telling the entries it reads through `sender`.
    pub fn new(sender: Sender<Message>) -> Self {
        Self {
            entries: Vec::new(),
            sender,
            heard: Rc::default(),
        }
    }

    /// Reads the entries anew, and hears the history change from now on.
    pub fn show(&self) {
        let (sender, heard) = (self.sender.clone(), Rc::clone(&self.heard));
        glib::spawn_future_local(async move {
            let Some(bus) = session_bus().await else {
                return;
            };
            if heard.borrow().is_none() {
                match bus::signals(&bus, (Some(SHELL), PATH, INTERFACE), Some("Changed")).await {
                    Ok(changes) => {
                        let told = sender.clone();
                        heard.replace(Some(glib::spawn_future_local(async move {
                            let mut changes = pin!(changes);
                            while changes.next().await.is_some() {
                                told.send(Message::ClipboardChanged);
                            }
                        })));
                    }
                    Err(error) => {
                        tracing::warn!("the clipboard history is not followed: {error}");
                    }
                }
            }
            sender.send(Message::Entries(entries(&bus).await));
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
                .expand()
                .into()
        } else {
            let entries = self.entries.iter().map(|text| {
                let shown: String = text.trim().chars().take(SHOWN_CHARS).collect();
                overlay![
                    label(shown)
                        .font(font(15.0))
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
            scroll(Axis::Down, column(entries)).expand().into()
        };
        let clear = overlay![
            label(gettext("Clear All"))
                .font(font(15.0))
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
#[expect(
    clippy::default_trait_access,
    reason = "no flags, of a type from a crate this one does not name"
)]
pub fn own_name() {
    glib::spawn_future_local(async {
        let Some(bus) = session_bus().await else {
            return;
        };
        // Owned as long as the keyboard runs, and waited for while another
        // holds it.
        match bus.request_name_with_flags(NAME, Default::default()).await {
            Ok(
                zbus::fdo::RequestNameReply::PrimaryOwner
                | zbus::fdo::RequestNameReply::AlreadyOwner,
            ) => {}
            Ok(_) => tracing::warn!("{NAME} is another's: the clipboard history is not shown"),
            Err(error) => tracing::warn!("{NAME} was not taken: {error}"),
        }
    });
}

async fn session_bus() -> Option<zbus::Connection> {
    bus::session()
        .await
        .inspect_err(|error| tracing::warn!("no session bus for the clipboard history: {error}"))
        .ok()
}

async fn call<R>(bus: &zbus::Connection, method: &str) -> zbus::Result<Option<R>>
where
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    zbus::proxy::Builder::<zbus::Proxy<'_>>::new(bus)
        .destination(SHELL)?
        .path(PATH)?
        .interface(INTERFACE)?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?
        .call_with_flags(method, zbus::proxy::MethodFlags::NoAutoStart.into(), &())
        .await
}

async fn entries(bus: &zbus::Connection) -> Vec<String> {
    match call::<Vec<String>>(bus, "Entries").await {
        Ok(entries) => entries.unwrap_or_default(),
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
        if let Err(error) = call::<()>(&bus, "Clear").await {
            tracing::warn!("the clipboard history was not cleared: {error}");
        }
    });
}
