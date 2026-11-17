//! The notifications waiting, on the lock screen: how many from each app,
//! never what they say, as the shell's notification server tells for the
//! apps that let the lock screen show theirs.

use std::pin::pin;

use futures_util::StreamExt;
use gio::prelude::*;
use meridian_face::look::{DIM, card};
use meridian_i18n::ngettext_f;
use meridian_loop::bus;
use meridian_toolkit::{
    Align, Font, Sender, View, WidgetLayout, WidgetLook, column, icon, label, picture, row,
};

const SERVER: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.meridian.Notifications";
const ICON_SIZE: f32 = 24.0;
const NO_ICON: &str = "preferences-system-notifications-symbolic";
const NAME_WIDTH: f32 = 170.0;

/// An app's name, its icon (a name, a path or a URI), and how many wait.
pub type App = (String, String, u32);

/// Follows the notifications waiting while kept.
pub struct Waiting {
    following: glib::JoinHandle<()>,
}

impl Waiting {
    /// Tells the lock through `sender` the apps with notifications waiting
    /// as `wrap` makes a message of them, each time they change.
    pub fn follow<M: 'static>(sender: &Sender<M>, wrap: fn(Vec<App>) -> M) -> Self {
        let sender = sender.clone();
        let following = glib::spawn_future_local(async move {
            if let Err(error) = follow(|apps| sender.send(wrap(apps))).await {
                tracing::debug!("no notifications to count: {error}");
            }
        });
        Self { following }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.following.abort();
    }
}

async fn follow(tell: impl Fn(Vec<App>)) -> zbus::Result<()> {
    let bus = bus::session().await?;
    let mut changes =
        pin!(bus::signals(&bus, (Some(SERVER), PATH, INTERFACE), Some("Changed")).await?);
    loop {
        let told = bus
            .call_method(Some(SERVER), PATH, Some(INTERFACE), "LockScreen", &())
            .await
            .and_then(|reply| reply.body().deserialize::<Vec<App>>());
        match told {
            Ok(apps) => tell(apps),
            Err(error) => {
                tracing::debug!("no notifications counted: {error}");
                tell(Vec::new());
            }
        }
        if changes.next().await.is_none() {
            return Ok(());
        }
    }
}

/// The card counting `apps`' notifications, while any wait.
pub fn card_of<M: 'static>(apps: &[App]) -> Option<View<M>> {
    if apps.is_empty() {
        return None;
    }
    let rows = apps.iter().map(|(app, named, count)| {
        row![
            icon_of(named).align(Align::Start, Align::Center),
            label(app)
                .font(Font::HEADING)
                .ellipsize()
                .max_text_width(NAME_WIDTH)
                .expand_width()
                .align(Align::Start, Align::Center),
            label(ngettext_f(
                "{count} notification",
                "{count} notifications",
                *count,
                &[("count", &count.to_string())],
            ))
            .opacity(DIM)
            .align(Align::End, Align::Center),
        ]
        .spacing(12.0)
    });
    Some(card(column(rows).spacing(8.0).into()))
}

fn icon_of<M>(named: &str) -> View<M> {
    if (named.starts_with('/') || named.contains("://"))
        && let Some(path) = gio::File::for_commandline_arg(named).path()
    {
        return picture(path).min_size(ICON_SIZE, ICON_SIZE);
    }
    icon(if named.is_empty() { NO_ICON } else { named }, ICON_SIZE).into()
}
