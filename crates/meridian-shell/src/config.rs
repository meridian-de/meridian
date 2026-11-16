//! Meridian's settings files, as the shell reads and follows them.

use std::{
    cell::{Cell, RefCell},
    os::fd::{AsFd, AsRawFd},
    rc::Rc,
};

use meridian_config::{Group, Store};

type Follower = (&'static str, Rc<dyn Fn()>);

thread_local! {
    static FOLLOWERS: RefCell<Vec<Follower>> = const { RefCell::new(Vec::new()) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

/// Group `G` as it is.
pub fn get<G: Group>() -> G {
    Store::desktop().get()
}

/// Changes group `G` as `change` does.
pub fn change<G: Group>(change: impl FnOnce(&mut G)) {
    if let Err(error) = Store::desktop().update(change) {
        tracing::warn!("{} was not changed: {error}", G::NAME);
    }
}

/// Calls `changed` with group `G` each time its files change, for as long
/// as the shell runs.
pub fn follow<G: Group>(changed: impl Fn(G) + 'static) {
    watch();
    FOLLOWERS.with_borrow_mut(|followers| {
        followers.push((G::NAME, Rc::new(move || changed(get::<G>()))));
    });
}

fn watch() {
    if WATCHING.replace(true) {
        return;
    }
    let mut watcher = match Store::desktop().watch() {
        Ok(watcher) => watcher,
        Err(error) => {
            tracing::warn!("the settings files are not followed: {error}");
            return;
        }
    };
    glib_unix::unix_fd_add_local(
        watcher.as_fd().as_raw_fd(),
        glib::IOCondition::IN,
        move |_, _| {
            let changed = watcher.changed();
            // Taken out first, as a follower may follow more.
            let told: Vec<Rc<dyn Fn()>> = FOLLOWERS.with_borrow(|followers| {
                (followers.iter())
                    .filter(|(name, _)| changed.iter().any(|changed| changed == name))
                    .map(|(_, follower)| Rc::clone(follower))
                    .collect()
            });
            for follower in told {
                follower();
            }
            glib::ControlFlow::Continue
        },
    );
}
