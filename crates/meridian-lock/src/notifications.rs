//! The notifications waiting, on the lock screen: how many from each app,
//! never what they say, as the shell's notification server tells for the
//! apps that let the lock screen show theirs.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gio::{DBusCallFlags, DBusSignalFlags, SignalSubscription};
use meridian_i18n::ngettext_f;

const SERVER: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.meridian.Notifications";
const ICON_SIZE: i32 = 24;
const NO_ICON: &str = "preferences-system-notifications-symbolic";

type App = (String, String, u32);

pub struct Waiting {
    apps: RefCell<Vec<App>>,
    cards: RefCell<Vec<gtk::Box>>,
    changed: RefCell<Option<SignalSubscription>>,
    asking: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Waiting {
    pub fn follow() -> Rc<Self> {
        let waiting = Rc::new(Self {
            apps: RefCell::default(),
            cards: RefCell::default(),
            changed: RefCell::default(),
            asking: RefCell::default(),
        });
        let weak = Rc::downgrade(&waiting);
        glib::spawn_future_local(async move {
            let bus = match gio::bus_get_future(gio::BusType::Session).await {
                Ok(bus) => bus,
                Err(error) => {
                    tracing::debug!("no notifications to count: {error}");
                    return;
                }
            };
            let Some(waiting) = weak.upgrade() else {
                return;
            };
            let heard = Rc::downgrade(&waiting);
            let asked = bus.clone();
            waiting.changed.replace(Some(bus.subscribe_to_signal(
                Some(SERVER),
                Some(INTERFACE),
                Some("Changed"),
                Some(PATH),
                None,
                DBusSignalFlags::NONE,
                move |_| {
                    if let Some(waiting) = heard.upgrade() {
                        waiting.ask(&asked);
                    }
                },
            )));
            waiting.ask(&bus);
        });
        waiting
    }

    /// A card for another monitor.
    pub fn card(&self) -> gtk::Widget {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["lock-notifications"])
            .halign(gtk::Align::Center)
            .build();
        fill(&card, &self.apps.borrow());
        self.cards.borrow_mut().push(card.clone());
        card.upcast()
    }

    fn ask(self: &Rc<Self>, bus: &gio::DBusConnection) {
        let (weak, bus): (Weak<Self>, _) = (Rc::downgrade(self), bus.clone());
        let asking = glib::spawn_future_local(async move {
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
            if let Some(waiting) = weak.upgrade() {
                waiting.show(apps.unwrap_or_default());
            }
        });
        if let Some(earlier) = self.asking.replace(Some(asking)) {
            earlier.abort();
        }
    }

    fn show(&self, apps: Vec<App>) {
        self.apps.replace(apps);
        let mut cards = self.cards.borrow_mut();
        // Those of monitors gone.
        cards.retain(|card| card.root().is_some());
        for card in cards.iter() {
            fill(card, &self.apps.borrow());
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(asking) = self.asking.take() {
            asking.abort();
        }
    }
}

fn fill(card: &gtk::Box, apps: &[App]) {
    while let Some(row) = card.first_child() {
        card.remove(&row);
    }
    card.set_visible(!apps.is_empty());
    for (app, icon, count) in apps {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&icon_of(icon));
        row.append(
            &gtk::Label::builder()
                .label(app)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(20)
                .css_classes(["heading"])
                .build(),
        );
        row.append(
            &gtk::Label::builder()
                .label(ngettext_f(
                    "{count} notification",
                    "{count} notifications",
                    *count,
                    &[("count", &count.to_string())],
                ))
                .css_classes(["dim-label"])
                .build(),
        );
        card.append(&row);
    }
}

fn icon_of(icon: &str) -> gtk::Image {
    let image = if icon.starts_with('/') || icon.contains("://") {
        gtk::Image::from_file(
            gio::File::for_commandline_arg(icon)
                .path()
                .unwrap_or_default(),
        )
    } else {
        gtk::Image::from_icon_name(if icon.is_empty() { NO_ICON } else { icon })
    };
    image.set_pixel_size(ICON_SIZE);
    image
}
