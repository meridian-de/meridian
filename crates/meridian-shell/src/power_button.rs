//! The power button, which meridian tells the shell of. While the shell
//! runs, logind leaves the button alone and the shell does what
//! `org.meridian.behaviour` asks. Should logind refuse, the displays go
//! dark, locked as sleep would have left them. On a phone or a tablet the
//! button locks and turns the screen off; the device then sleeps on its
//! own, and meridian lights the screen for a press on a dark one without
//! telling the shell.

use std::{cell::RefCell, os::fd::OwnedFd, rc::Rc};

use gio::prelude::*;
use meridian_i18n::gettext;

use crate::{motion, session};

const ACTION: &str = "power-button";
const KEY: &str = "power-button";

pub struct PowerButton {
    behaviour: Option<gio::Settings>,
    screensaver: Option<gio::Settings>,
    held: RefCell<Option<OwnedFd>>,
}

impl PowerButton {
    pub fn start(application: &gio::Application) -> Rc<Self> {
        let button = Rc::new(Self {
            behaviour: motion::settings_if_installed("org.meridian.behaviour")
                .filter(|behaviour| motion::has_key(behaviour, KEY)),
            screensaver: motion::settings_if_installed("org.gnome.desktop.screensaver"),
            held: RefCell::default(),
        });
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&button);
        action.connect_activate(move |_, _| {
            if let Some(button) = weak.upgrade() {
                button.pressed();
            }
        });
        application.add_action(&action);
        let weak = Rc::downgrade(&button);
        glib::spawn_future_local(async move {
            let held = session::inhibit(
                "handle-power-key",
                &gettext("The power button does what Settings ask"),
            )
            .await;
            match (held, weak.upgrade()) {
                (Ok(fd), Some(button)) => {
                    button.held.replace(Some(fd));
                }
                (Err(error), _) => {
                    tracing::warn!("the power button is left to logind: {error}");
                }
                (Ok(_), None) => {}
            }
        });
        button
    }

    fn pressed(&self) {
        // As the lock does before the machine sleeps.
        let lock = self
            .screensaver
            .as_ref()
            .is_none_or(|screensaver| screensaver.boolean("lock-enabled"));
        if meridian_device::Device::current().handheld() {
            if lock {
                session::lock();
            }
            session::tell_meridian("output power off");
            return;
        }
        let chosen = self
            .behaviour
            .as_ref()
            .map(|behaviour| behaviour.string(KEY));
        let method = match chosen.as_deref() {
            Some("power-off") => "PowerOff",
            _ => "Suspend",
        };
        glib::spawn_future_local(async move {
            if let Err(error) = session::logind(method).await {
                tracing::warn!("{method} failed, so the displays only go dark: {error}");
                if lock {
                    session::lock();
                }
                session::tell_meridian("output power off");
            }
        });
    }
}
