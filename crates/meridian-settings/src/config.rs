//! Meridian's settings files, as the pages show and change them.

use std::{
    os::fd::{AsFd, AsRawFd},
    rc::Rc,
};

use meridian_config::{Group, Store};
use meridian_toolkit::Sender;

use crate::window::Message;

/// Has the window shown again as any settings file changes, by Settings
/// or anything else.
pub fn follow(sender: &Sender<Message>) {
    let mut watcher = match Store::desktop().watch() {
        Ok(watcher) => watcher,
        Err(error) => {
            tracing::warn!("the settings files are not followed: {error}");
            return;
        }
    };
    let sender = sender.clone();
    glib_unix::unix_fd_add_local(
        watcher.as_fd().as_raw_fd(),
        glib::IOCondition::IN,
        move |_, _| {
            if !watcher.changed().is_empty() {
                sender.send(Message::Refresh);
            }
            glib::ControlFlow::Continue
        },
    );
}

fn store() -> Store {
    Store::desktop().on(meridian_device::current())
}

/// Group `G` as it is.
pub fn get<G: Group>() -> G {
    store().get()
}

/// Changes group `G` as `change` does.
pub fn change<G: Group>(change: impl FnOnce(&mut G)) {
    if let Err(error) = store().update(change) {
        tracing::warn!("{} was not changed: {error}", G::NAME);
    }
}

/// A message changing group `G` as `change` does, as a row tells it.
pub fn changing<G: Group>(change: impl Fn(&mut G) + 'static) -> Message {
    Message::Choose(Rc::new(move || self::change::<G>(&change)))
}
