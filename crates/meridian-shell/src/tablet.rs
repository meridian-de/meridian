//! Tablet mode as meridian tells it, for every part of the shell that
//! changes with it, and the setting that holds it on or off.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gio::prelude::*;

use crate::{motion, session};

const BEHAVIOUR: &str = "org.meridian.behaviour";
const KEY: &str = "tablet-mode";

type Follower = Rc<dyn Fn(bool)>;

#[derive(Default)]
pub struct Tablet {
    on: Cell<bool>,
    device: Cell<bool>,
    followers: RefCell<Vec<Follower>>,
    heard: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Tablet {
    pub fn new() -> Rc<Self> {
        let tablet = Rc::new(Self::default());
        let weak = Rc::downgrade(&tablet);
        glib::spawn_future_local(async move {
            let answer = session::ask_meridian(&["tablet"]).await;
            let value = answer
                .ok()
                .and_then(|answer| serde_json::from_str::<serde_json::Value>(&answer).ok());
            if let (Some(tablet), Some(value)) = (weak.upgrade(), value) {
                tablet.show(value["tablet"] == true, value["device"] == true);
            }
        });
        let weak = Rc::downgrade(&tablet);
        let heard = session::follow_meridian(&["tablet"], move |event| {
            if event["event"] == "tablet"
                && let Some(tablet) = weak.upgrade()
            {
                tablet.show(event["on"] == true, event["device"] == true);
            }
        });
        tablet.heard.replace(Some(heard));
        tablet
    }

    pub fn on(&self) -> bool {
        self.on.get()
    }

    /// Has `changed` run with whether it is on, whenever that changes.
    pub fn follow(&self, changed: impl Fn(bool) + 'static) {
        self.followers.borrow_mut().push(Rc::new(changed));
    }

    /// Holds tablet mode on or off; back to following the device when that
    /// is what the device has.
    pub fn set(&self, on: bool) {
        let Some(settings) = motion::settings_if_installed(BEHAVIOUR)
            .filter(|settings| motion::has_key(settings, KEY))
        else {
            return;
        };
        let value = match (on == self.device.get(), on) {
            (true, _) => "auto",
            (false, true) => "on",
            (false, false) => "off",
        };
        if let Err(error) = settings.set_string(KEY, value) {
            tracing::warn!("tablet mode was not set {value}: {error}");
        }
    }

    fn show(&self, on: bool, device: bool) {
        self.device.set(device);
        if self.on.replace(on) == on {
            return;
        }
        let followers = self.followers.borrow().clone();
        for follower in followers {
            follower(on);
        }
    }
}

impl Drop for Tablet {
    fn drop(&mut self) {
        if let Some(heard) = self.heard.take() {
            heard.abort();
        }
    }
}
