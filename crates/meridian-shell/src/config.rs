//! Meridian's settings files, as the shell reads and follows them. A
//! group is kept as it was read until its file or the device type
//! changes: views built anew on every redraw read the same groups many
//! times over.
//!
//! The shell's own changes are kept at once and written on a thread of
//! their own, in order: a write waits for the disk, milliseconds on an
//! idle one, and the main thread draws meanwhile. While a group's writes
//! are on their way its file is not read again; once the last is made it
//! is, and a write that failed leaves the group as the file has it.

use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use meridian_config::{Device, Group, Store, Written, groups::DeviceSettings};
use meridian_loop::SettingsWriter;

type Follower = (u64, &'static str, Rc<dyn Fn()>);

thread_local! {
    static FOLLOWERS: RefCell<Vec<Follower>> = const { RefCell::new(Vec::new()) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static FOLLOWED: Cell<u64> = const { Cell::new(0) };
    static DEVICE: Cell<Option<Device>> = const { Cell::new(None) };
    static KEPT: RefCell<HashMap<&'static str, Rc<dyn Any>>> = RefCell::new(HashMap::new());
    static WRITER: RefCell<Option<SettingsWriter>> = const { RefCell::new(None) };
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
/// once; the file is written after the shell's writes before it.
pub fn change<G: Group + Send>(change: impl FnOnce(&mut G) + Clone + Send + 'static) {
    let was = get::<G>();
    let changed = WRITER.with_borrow_mut(|slot| {
        let writer = match slot.as_ref() {
            Some(writer) => writer,
            None => match SettingsWriter::start(|name, last| {
                if last {
                    forget(Some(&[name.to_owned()]));
                }
            }) {
                Ok(writer) => slot.insert(writer),
                Err(error) => {
                    tracing::warn!("the settings writer's thread did not start: {error}");
                    return None;
                }
            },
        };
        writer.change(store(), &was, change)
    });
    if let Some(now) = changed {
        KEPT.with_borrow_mut(|kept| kept.insert(G::NAME, Rc::new(now)));
        call(Some(&[G::NAME.to_owned()]));
    }
}

fn pending(name: &str) -> bool {
    WRITER.with_borrow(|writer| {
        writer
            .as_ref()
            .is_some_and(|writer| writer.is_pending(name))
    })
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

/// Calls `changed` with group `G` each time it comes to other values, by
/// its files or the device type changing, until what it gives is dropped.
pub fn follow<G: Group>(changed: impl Fn(G) + 'static) -> Following {
    watch();
    let id = FOLLOWED.get();
    FOLLOWED.set(id + 1);
    // The shell's own write is told at once and seen again in the file.
    let told = RefCell::new(get::<G>());
    let follower = move || {
        let now = get::<G>();
        if *told.borrow() != now {
            told.replace(now.clone());
            changed(now);
        }
    };
    FOLLOWERS.with_borrow_mut(|followers| followers.push((id, G::NAME, Rc::new(follower))));
    Following(id)
}

fn tell(written: &Written) {
    if written.is_every() {
        meridian_device::forget();
        DEVICE.take();
        forget(None);
        return;
    }
    if written.includes(DeviceSettings::NAME) {
        meridian_device::forget();
        let was = DEVICE.take();
        if was.is_some_and(|was| was != device()) {
            forget(None);
            return;
        }
    }
    let changed: Vec<String> = written
        .names()
        .filter(|name| !pending(name))
        .map(str::to_owned)
        .collect();
    forget(Some(&changed));
}

fn forget(changed: Option<&[String]>) {
    KEPT.with_borrow_mut(|kept| match changed {
        Some(changed) => kept.retain(|name, _| !changed.iter().any(|changed| changed == name)),
        None => kept.retain(|name, _| pending(name)),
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
    if let Some(watching) = meridian_loop::follow_every(&Store::desktop(), tell) {
        watching.keep();
    }
}
