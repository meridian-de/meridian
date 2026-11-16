//! The power button, which meridian tells the shell of. While the shell
//! runs, logind leaves the button alone and the shell does what
//! the power settings ask. Should logind refuse, the displays go
//! dark, locked as sleep would have left them. On a phone or a tablet the
//! button locks and turns the screen off; the device then sleeps on its
//! own, and meridian lights the screen for a press on a dark one without
//! telling the shell.

use std::{cell::RefCell, os::fd::OwnedFd, rc::Rc};

use gio::prelude::*;
use meridian_i18n::gettext;

use meridian_config::groups;

use crate::{config, session};

const ACTION: &str = "power-button";

pub struct PowerButton {
    held: RefCell<Option<OwnedFd>>,
}

impl PowerButton {
    pub fn start(application: &gio::Application) -> Rc<Self> {
        let button = Rc::new(Self {
            held: RefCell::default(),
        });
        let action = gio::SimpleAction::new(ACTION, None);
        action.connect_activate(|_, _| Self::pressed());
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

    fn pressed() {
        // As the lock does before the machine sleeps.
        let lock = config::get::<groups::Privacy>().automatic_screen_lock;
        if meridian_device::current().handheld() {
            if lock {
                session::lock();
            }
            session::tell_meridian("output power off");
            return;
        }
        let method = match config::get::<groups::Power>().power_button {
            groups::PowerButton::PowerOff => "PowerOff",
            groups::PowerButton::Suspend => "Suspend",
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
