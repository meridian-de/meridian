//! The keyboard as the lock and login screens show it: the layouts meridian
//! has, to switch between beside the password, whether Caps Lock is on, and
//! the on-screen keys.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use meridian_control::{Follower, Keys, Layouts};

pub struct Keyboard {
    layouts: RefCell<Layouts>,
    keys: RefCell<Keys>,
    caps_lock: Cell<bool>,
    follower: RefCell<Option<Follower>>,
    device: Option<gtk::gdk::Device>,
    caps_lock_followed: RefCell<Option<glib::SignalHandlerId>>,
}

impl Keyboard {
    /// Follows the keyboard, calling `changed` as anything about it does.
    pub fn follow(changed: impl Fn() + 'static) -> Rc<Self> {
        let device = gtk::gdk::Display::default()
            .and_then(|display| display.default_seat())
            .and_then(|seat| seat.keyboard());
        let keyboard = Rc::new(Self {
            layouts: RefCell::default(),
            keys: RefCell::default(),
            caps_lock: Cell::new(device.as_ref().is_some_and(DeviceExt::is_caps_locked)),
            follower: RefCell::default(),
            device,
            caps_lock_followed: RefCell::default(),
        });
        let changed = Rc::new(changed);
        if let Some(device) = &keyboard.device {
            let (weak, changed) = (Rc::downgrade(&keyboard), Rc::clone(&changed));
            let handler = device.connect_caps_lock_state_notify(move |device| {
                if let Some(keyboard) = weak.upgrade() {
                    keyboard.caps_lock.set(device.is_caps_locked());
                    changed();
                }
            });
            keyboard.caps_lock_followed.replace(Some(handler));
        }
        let weak = Rc::downgrade(&keyboard);
        let follower =
            meridian_control::follow(&["keyboard-layout", "on-screen-keyboard"], move |told| {
                let Some(keyboard) = weak.upgrade() else {
                    return;
                };
                if told["event"] == "keyboard-layout" {
                    keyboard.layouts.replace(Layouts::told(told));
                    changed();
                } else if told["event"] == "on-screen-keyboard" {
                    keyboard.keys.replace(Keys::told(told));
                    changed();
                }
            });
        keyboard.follower.replace(follower);
        keyboard
    }

    pub fn layouts(&self) -> std::cell::Ref<'_, Layouts> {
        self.layouts.borrow()
    }

    pub fn caps_lock(&self) -> bool {
        self.caps_lock.get()
    }

    pub fn keys(&self) -> std::cell::Ref<'_, Keys> {
        self.keys.borrow()
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        if let (Some(device), Some(handler)) = (&self.device, self.caps_lock_followed.take()) {
            device.disconnect(handler);
        }
    }
}
