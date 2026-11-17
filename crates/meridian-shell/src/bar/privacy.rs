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
    portal: Option<bus::Watched>,
}

impl Privacy {
    /// Whether there is sharing to stop from its menu.
    pub fn stoppable(&self) -> bool {
        self.sharing_screen || self.controlled
    }

    pub fn stop_sharing(&self) {
        if let Some(portal) = &self.portal {
            bus::call(portal, "Stop", ());
        }
    }
}

#[derive(Default)]
struct Watched {
    daemon: Option<bus::Watched>,
    portal: Option<bus::Watched>,
}

impl Watched {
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

pub(super) struct Following {
    _watched: Rc<RefCell<Watched>>,
}

pub(super) fn follow(sender: &Sender<Message>) -> Following {
    let watched = Rc::new(RefCell::new(Watched::default()));
    follow_service(
        sender,
        &watched,
        (
            "org.meridian.Daemon",
            "/org/meridian/Privacy",
            "org.meridian.Privacy",
        ),
        true,
        |watched, daemon| watched.daemon = Some(daemon),
    );
    // Started by the portal frontend only; watching does not start it.
    follow_service(
        sender,
        &watched,
        (PORTAL, "/org/meridian/Sharing", "org.meridian.Sharing"),
        false,
        |watched, portal| watched.portal = Some(portal),
    );
    Following { _watched: watched }
}

fn follow_service(
    sender: &Sender<Message>,
    watched: &Rc<RefCell<Watched>>,
    names: (&'static str, &'static str, &'static str),
    start: bool,
    keep: fn(&mut Watched, bus::Watched),
) {
    let (sender, watched) = (sender.clone(), Rc::clone(watched));
    glib::spawn_future_local(async move {
        let (told, read) = (sender.clone(), Rc::downgrade(&watched));
        let changed = move |_: &bus::Watched| {
            if let Some(read) = read.upgrade() {
                told.send(Message::Privacy(read.borrow().read()));
            }
        };
        let Some(service) = bus::watch(bus::Bus::Session, names, start, changed).await else {
            return;
        };
        keep(&mut watched.borrow_mut(), service);
        sender.send(Message::Privacy(watched.borrow().read()));
    });
}
