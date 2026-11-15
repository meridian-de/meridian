//! The notifications waiting, on the lock screen: how many from each app,
//! never what they say, as the shell's notification server tells for the
//! apps that let the lock screen show theirs.

use meridian_toolkit::Widget;
use std::{cell::RefCell, rc::Rc};

use gio::{DBusCallFlags, DBusSignalFlags, SignalSubscription, prelude::*};
use meridian_face::look::{DIM, card};
use meridian_i18n::ngettext_f;
use meridian_toolkit::{Align, Sender, View, column, icon, label, picture, row};

const SERVER: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.meridian.Notifications";
const ICON_SIZE: f32 = 24.0;
const NO_ICON: &str = "preferences-system-notifications-symbolic";
const NAME_WIDTH: f32 = 170.0;
const HEADING_FONT: &str = "Adwaita Sans Bold 11";

/// An app's name, its icon (a name, a path or a URI), and how many wait.
pub type App = (String, String, u32);

/// Follows the notifications waiting while kept.
pub struct Waiting {
    changed: Rc<RefCell<Option<SignalSubscription>>>,
    asking: Rc<RefCell<Option<glib::JoinHandle<()>>>>,
    finding: glib::JoinHandle<()>,
}

impl Waiting {
    /// Tells the lock through `sender` the apps with notifications waiting
    /// as `wrap` makes a message of them, each time they change.
    pub fn follow<M: 'static>(sender: &Sender<M>, wrap: fn(Vec<App>) -> M) -> Self {
        let sender = sender.clone();
        let tell: Rc<dyn Fn(Vec<App>)> = Rc::new(move |apps| sender.send(wrap(apps)));
        let changed = Rc::new(RefCell::new(None));
        let asking = Rc::new(RefCell::new(None));
        let (subscribed, asked) = (Rc::downgrade(&changed), Rc::downgrade(&asking));
        let finding = glib::spawn_future_local(async move {
            let bus = match gio::bus_get_future(gio::BusType::Session).await {
                Ok(bus) => bus,
                Err(error) => {
                    tracing::debug!("no notifications to count: {error}");
                    return;
                }
            };
            let (Some(changed), Some(asking)) = (subscribed.upgrade(), asked.upgrade()) else {
                return;
            };
            let (heard, again, told) = (bus.clone(), Rc::downgrade(&asking), Rc::clone(&tell));
            changed.replace(Some(bus.subscribe_to_signal(
                Some(SERVER),
                Some(INTERFACE),
                Some("Changed"),
                Some(PATH),
                None,
                DBusSignalFlags::NONE,
                move |_| {
                    if let Some(asking) = again.upgrade() {
                        ask(&heard, &asking, Rc::clone(&told));
                    }
                },
            )));
            ask(&bus, &asking, tell);
        });
        Self {
            changed,
            asking,
            finding,
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.finding.abort();
        if let Some(asking) = self.asking.take() {
            asking.abort();
        }
        self.changed.take();
    }
}

fn ask(
    bus: &gio::DBusConnection,
    asking: &RefCell<Option<glib::JoinHandle<()>>>,
    tell: Rc<dyn Fn(Vec<App>)>,
) {
    let bus = bus.clone();
    let asked = glib::spawn_future_local(async move {
        let told = bus
            .call_future(
                Some(SERVER),
                PATH,
                INTERFACE,
                "LockScreen",
                None,
                Some(glib::VariantTy::new("(a(ssu))").expect("a valid type")),
                DBusCallFlags::NONE,
                -1,
            )
            .await;
        let apps = match told {
            Ok(told) => told.get::<(Vec<App>,)>().map(|(apps,)| apps),
            Err(error) => {
                tracing::debug!("no notifications counted: {error}");
                None
            }
        };
        tell(apps.unwrap_or_default());
    });
    if let Some(earlier) = asking.replace(Some(asked)) {
        earlier.abort();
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
                .font(HEADING_FONT)
                .ellipsize()
                .max_text_width(NAME_WIDTH)
                .expand(true, false)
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
