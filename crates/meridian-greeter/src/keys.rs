//! The on-screen keys, started once the seat has a touchscreen to type the
//! password with, and ended with the login screen.

use std::{cell::RefCell, path::Path, rc::Rc};

use adw::prelude::*;

const LIBEXECDIR: &str = match option_env!("LIBEXECDIR") {
    Some(directory) => directory,
    None => "/usr/libexec",
};

pub struct Keys {
    seat: gtk::gdk::Seat,
    followed: RefCell<Option<glib::SignalHandlerId>>,
    running: RefCell<Option<gio::Subprocess>>,
}

impl Keys {
    /// Starts the keys as soon as the seat has touch, none when there is no
    /// seat.
    pub fn follow_touch() -> Option<Rc<Self>> {
        let seat = gtk::gdk::Display::default()?.default_seat()?;
        let keys = Rc::new(Self {
            seat: seat.clone(),
            followed: RefCell::default(),
            running: RefCell::default(),
        });
        let weak = Rc::downgrade(&keys);
        let followed = seat.connect_device_added(move |_, _| {
            if let Some(keys) = weak.upgrade() {
                keys.start_for_touch();
            }
        });
        keys.followed.replace(Some(followed));
        keys.start_for_touch();
        Some(keys)
    }

    fn start_for_touch(&self) {
        let touch = self
            .seat
            .capabilities()
            .contains(gtk::gdk::SeatCapabilities::TOUCH);
        if !touch || self.running.borrow().is_some() {
            return;
        }
        let program = Path::new(LIBEXECDIR).join("meridian-keyboard");
        match gio::Subprocess::newv(&[program.as_os_str()], gio::SubprocessFlags::NONE) {
            Ok(running) => {
                self.running.replace(Some(running));
            }
            Err(error) => tracing::warn!("no on-screen keys at {}: {error}", program.display()),
        }
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        if let Some(followed) = self.followed.take() {
            self.seat.disconnect(followed);
        }
        if let Some(running) = self.running.take() {
            running.force_exit();
        }
    }
}
