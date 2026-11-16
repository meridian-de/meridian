//! Meridian's settings files, as the shell reads and follows them. A
//! group is kept as it was read until its file or the device type
//! changes: views built anew on every redraw read the same groups many
//! times over.

use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    os::fd::{AsFd, AsRawFd},
    rc::Rc,
};

use meridian_config::{Device, Group, Store, groups::DeviceSettings};

type Follower = (u64, &'static str, Rc<dyn Fn()>);

thread_local! {
    static FOLLOWERS: RefCell<Vec<Follower>> = const { RefCell::new(Vec::new()) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static FOLLOWED: Cell<u64> = const { Cell::new(0) };
    static DEVICE: Cell<Option<Device>> = const { Cell::new(None) };
    static KEPT: RefCell<HashMap<&'static str, Rc<dyn Any>>> = RefCell::new(HashMap::new());
}

fn store() -> Store {
    Store::desktop().on(device())
}

fn device() -> Device {
    DEVICE.get().unwrap_or_else(|| {
        let device = meridian_device::current();
        DEVICE.set(Some(device));
        device
    })
}

/// Group `G` as it is.
pub fn get<G: Group>() -> G {
    watch();
    let kept = KEPT.with_borrow(|kept| kept.get(G::NAME).cloned());
    if let Some(group) = kept.and_then(|kept| kept.downcast::<G>().ok()) {
        return G::clone(&group);
    }
    let group: G = store().get();
    KEPT.with_borrow_mut(|kept| kept.insert(G::NAME, Rc::new(group.clone())));
    group
}

/// Changes group `G` as `change` does, and tells what follows it at
/// once, before the file is seen changed.
pub fn change<G: Group>(change: impl FnOnce(&mut G)) {
    match store().update(change) {
        Ok(group) => {
            KEPT.with_borrow_mut(|kept| kept.insert(G::NAME, Rc::new(group)));
            call(Some(&[G::NAME.to_owned()]));
        }
        Err(error) => tracing::warn!("{} was not changed: {error}", G::NAME),
    }
}

/// Following a group until dropped.
#[must_use = "following stops as it is dropped"]
pub struct Following(u64);

impl Drop for Following {
    fn drop(&mut self) {
        let id = self.0;
        FOLLOWERS.with_borrow_mut(|followers| followers.retain(|(kept, ..)| *kept != id));
    }
}

/// Calls `changed` with group `G` each time its files or the device type
/// change, until what it gives is dropped.
pub fn follow<G: Group>(changed: impl Fn(G) + 'static) -> Following {
    watch();
    let id = FOLLOWED.get();
    FOLLOWED.set(id + 1);
    FOLLOWERS.with_borrow_mut(|followers| {
        followers.push((id, G::NAME, Rc::new(move || changed(get::<G>()))));
    });
    Following(id)
}

fn tell(changed: &[String]) {
    if changed.iter().any(|name| name == DeviceSettings::NAME) {
        meridian_device::forget();
        let was = DEVICE.take();
        if was.is_some_and(|was| was != device()) {
            forget(None);
            return;
        }
    }
    forget(Some(changed));
}

fn forget(changed: Option<&[String]>) {
    KEPT.with_borrow_mut(|kept| match changed {
        Some(changed) => kept.retain(|name, _| !changed.iter().any(|changed| changed == name)),
        None => kept.clear(),
    });
    call(changed);
}

fn call(changed: Option<&[String]>) {
    // Taken out first, as a follower may follow more.
    let told: Vec<Rc<dyn Fn()>> = FOLLOWERS.with_borrow(|followers| {
        (followers.iter())
            .filter(|(_, name, _)| {
                changed.is_none_or(|changed| changed.iter().any(|changed| changed == name))
            })
            .map(|(_, _, follower)| Rc::clone(follower))
            .collect()
    });
    for follower in told {
        follower();
    }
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
            if !changed.is_empty() {
                tell(&changed);
            }
            glib::ControlFlow::Continue
        },
    );
}
