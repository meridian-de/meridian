//! The power button, which meridian tells the shell of. While the shell
//! runs, logind leaves the button alone and the shell does what
//! `org.meridian.behaviour` asks.

use std::{
    cell::{Cell, RefCell},
    os::fd::OwnedFd,
    rc::Rc,
    time::Duration,
};

use gio::prelude::*;
use meridian_i18n::gettext;

use crate::{motion, session};

const ACTION: &str = "power-button";
const KEY: &str = "power-button";

/// How long after waking a press is still the one that woke the machine,
/// read once the session runs again.
const WAKING: Duration = Duration::from_secs(2);

pub struct PowerButton {
    behaviour: Option<gio::Settings>,
    held: RefCell<Option<OwnedFd>>,
    sleeping: Rc<Cell<bool>>,
    sleep: RefCell<Option<gio::SignalSubscription>>,
}

impl PowerButton {
    pub fn start(application: &gio::Application) -> Rc<Self> {
        let button = Rc::new(Self {
            behaviour: motion::settings_if_installed("org.meridian.behaviour")
                .filter(|behaviour| motion::has_key(behaviour, KEY)),
            held: RefCell::default(),
            sleeping: Rc::default(),
            sleep: RefCell::default(),
        });
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&button);
        action.connect_activate(move |_, _| {
            if let Some(button) = weak.upgrade() {
                button.pressed();
            }
        });
        application.add_action(&action);
        let (weak, sleeping) = (Rc::downgrade(&button), Rc::clone(&button.sleeping));
        glib::spawn_future_local(async move {
            let followed = session::follow_sleep(move |going| {
                if going {
                    sleeping.set(true);
                } else {
                    let sleeping = Rc::clone(&sleeping);
                    glib::timeout_add_local_once(WAKING, move || sleeping.set(false));
                }
            })
            .await;
            match (followed, weak.upgrade()) {
                (Ok(subscription), Some(button)) => {
                    button.sleep.replace(Some(subscription));
                }
                (Err(error), _) => {
                    tracing::warn!(
                        "the power button may put the machine back to sleep as it wakes: {error}"
                    );
                }
                (Ok(_), None) => {}
            }
        });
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
        if self.sleeping.get() {
            tracing::debug!("the press that woke the machine is not taken");
            return;
        }
        let chosen = self
            .behaviour
            .as_ref()
            .map(|behaviour| behaviour.string(KEY));
        session::call_logind(match chosen.as_deref() {
            Some("suspend") => "Suspend",
            Some("hibernate") => "Hibernate",
            // Meridian turns the displays off itself; one that does not
            // yet know to must not power the computer off instead.
            Some("screen-off") => return,
            _ => "PowerOff",
        });
    }
}
