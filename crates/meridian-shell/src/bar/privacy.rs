//! What apps listen to or watch, beside the clock: a microphone while any
//! record sound, a camera while one films and a display while the screen
//! is shared, as meridian-daemon tells them, and a remote desktop icon while
//! an app controls input, as the portal tells it. Screen sharing and remote
//! control can be stopped from a menu there, and the screen recording being
//! made by the button that shows while it is, unless the Record applet on
//! the same bar shows it. The bar of a stream's display says so too: it is
//! only ever seen by whoever is watching.

use std::{cell::RefCell, rc::Rc};

use meridian_toolkit::Sender;

use super::Message;
use crate::control_center::bus;

const PORTAL: &str = "org.freedesktop.impl.portal.desktop.meridian";
const STREAM_DISPLAY: &str = "STREAM-1";

pub(super) fn is_streamed(output: &str) -> bool {
    output == STREAM_DISPLAY
}

#[derive(Debug, Clone, Default)]
pub(super) struct Privacy {
    /// The apps recording sound, by name.
    pub recording: Vec<String>,
    /// A phone call takes the microphone.
    pub calling: bool,
    pub filming: bool,
    pub sharing_screen: bool,
    pub controlled: bool,
    portal: Option<gio::DBusProxy>,
}

impl Privacy {
    /// Whether there is sharing to stop from its menu.
    pub fn stoppable(&self) -> bool {
        self.sharing_screen || self.controlled
    }

    pub fn stop_sharing(&self) {
        if let Some(portal) = &self.portal {
            bus::call(portal, "Stop", None);
        }
    }
}

#[derive(Default)]
struct Proxies {
    daemon: Option<gio::DBusProxy>,
    portal: Option<gio::DBusProxy>,
}

impl Proxies {
    fn read(&self) -> Privacy {
        let daemon = self.daemon.as_ref();
        let portal = self.portal.as_ref();
        Privacy {
            recording: bus::cached(daemon, "Recording").unwrap_or_default(),
            calling: bus::flag(daemon, "Calling"),
            filming: bus::flag(daemon, "Filming"),
            sharing_screen: bus::flag(daemon, "SharingScreen"),
            controlled: bus::owned(portal) && bus::flag(portal, "Controlled"),
            portal: self.portal.clone(),
        }
    }
}

pub(super) fn follow(sender: &Sender<Message>) {
    let proxies = Rc::new(RefCell::new(Proxies::default()));
    follow_proxy(
        sender,
        &proxies,
        (
            "org.meridian.Daemon",
            "/org/meridian/Privacy",
            "org.meridian.Privacy",
        ),
        true,
        |proxies, proxy| proxies.daemon = Some(proxy),
    );
    // Started by the portal frontend only; watching does not start it.
    follow_proxy(
        sender,
        &proxies,
        (PORTAL, "/org/meridian/Sharing", "org.meridian.Sharing"),
        false,
        |proxies, proxy| proxies.portal = Some(proxy),
    );
}

fn follow_proxy(
    sender: &Sender<Message>,
    proxies: &Rc<RefCell<Proxies>>,
    (name, path, interface): (&'static str, &'static str, &'static str),
    start: bool,
    keep: fn(&mut Proxies, gio::DBusProxy),
) {
    let (sender, proxies) = (sender.clone(), Rc::clone(proxies));
    glib::spawn_future_local(async move {
        let Some(proxy) = bus::proxy(gio::BusType::Session, name, path, interface, start).await
        else {
            return;
        };
        let (told, read) = (sender.clone(), Rc::clone(&proxies));
        bus::follow(&proxy, move || {
            told.send(Message::Privacy(read.borrow().read()));
        });
        keep(&mut proxies.borrow_mut(), proxy);
        sender.send(Message::Privacy(proxies.borrow().read()));
    });
}
