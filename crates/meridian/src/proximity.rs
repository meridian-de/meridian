//! The proximity sensor iio-sensor-proxy tells of on the system bus, which
//! keeps a phone or a tablet in a pocket or face down from lighting its dark
//! screen with what passes for a double tap there.

use std::{cell::RefCell, thread};

use calloop::{LoopHandle, channel};
use gio::prelude::*;
use tracing::{debug, warn};

use crate::{session, state::State};

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

#[derive(Debug, Default)]
pub struct Proximity {
    pub(crate) near: bool,
    follower: Option<glib::MainContext>,
    claimed: bool,
}

/// Follows the proximity sensor on the system bus at `address`, or the
/// system's own, on a thread of its own whose main loop it returns.
pub fn watch(
    handle: &LoopHandle<'static, State>,
    address: Option<String>,
) -> Option<glib::MainContext> {
    let (sender, told) = channel::channel();
    let inserted = handle.insert_source(told, |event, (), state| {
        if let channel::Event::Msg(near) = event {
            state.proximity_told(near);
        }
    });
    if let Err(error) = inserted {
        warn!("the proximity sensor is not followed: {error}");
        return None;
    }
    let context = glib::MainContext::new();
    let followed = context.clone();
    let started = thread::Builder::new()
        .name("proximity".to_owned())
        .spawn(move || follow(&followed, address.as_deref(), sender));
    match started {
        Ok(_) => Some(context),
        Err(error) => {
            warn!("the proximity sensor is not followed: {error}");
            None
        }
    }
}

thread_local! {
    static FOLLOWER: RefCell<Option<Follower>> = const { RefCell::new(None) };
}

struct Follower {
    bus: gio::DBusConnection,
    sender: channel::Sender<bool>,
    owned: bool,
    wanted: bool,
    claimed: Option<gio::SignalSubscription>,
}

impl Follower {
    fn reconsider(&mut self) {
        match (self.owned && self.wanted, self.claimed.is_some()) {
            (true, false) => self.claimed = claim(&self.bus, &self.sender),
            (false, true) => {
                self.claimed = None;
                if self.owned {
                    release(&self.bus);
                }
                let _ = self.sender.send(false);
            }
            _ => {}
        }
    }
}

fn with_follower(change: impl FnOnce(&mut Follower)) {
    FOLLOWER.with_borrow_mut(|follower| {
        if let Some(follower) = follower {
            change(follower);
            follower.reconsider();
        }
    });
}

fn follow(context: &glib::MainContext, address: Option<&str>, sender: channel::Sender<bool>) {
    let followed = context.with_thread_default(|| {
        let Some(bus) = session::system_bus(address) else {
            return;
        };
        let main_loop = glib::MainLoop::new(Some(context), false);
        let ended = main_loop.clone();
        bus.connect_closed(move |_, _, _| ended.quit());
        let _owners = bus.subscribe_to_signal(
            Some(BUS),
            Some(BUS),
            Some("NameOwnerChanged"),
            Some(BUS_PATH),
            Some(SENSORS),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some((_, _, owner)) = signal.parameters.get::<(String, String, String)>() {
                    with_follower(|follower| {
                        follower.owned = !owner.is_empty();
                        if !follower.owned {
                            follower.claimed = None;
                            let _ = follower.sender.send(false);
                        }
                    });
                }
            },
        );
        let has_owner = bus
            .call_sync(
                Some(BUS),
                BUS_PATH,
                BUS,
                "NameHasOwner",
                Some(&(SENSORS,).to_variant()),
                Some(glib::VariantTy::new("(b)").expect("the reply's type")),
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|reply| reply.get::<(bool,)>());
        FOLLOWER.set(Some(Follower {
            bus,
            sender,
            owned: has_owner == Some((true,)),
            wanted: false,
            claimed: None,
        }));
        main_loop.run();
        FOLLOWER.take();
    });
    if let Err(error) = followed {
        warn!("the proximity sensor is not followed: {error}");
    }
}

fn claim(
    bus: &gio::DBusConnection,
    sender: &channel::Sender<bool>,
) -> Option<gio::SignalSubscription> {
    let claimed = bus.call_sync(
        Some(SENSORS),
        SENSORS_PATH,
        SENSORS,
        "ClaimProximity",
        None,
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    );
    if let Err(error) = claimed {
        warn!("the proximity sensor is not told: {error}");
        return None;
    }
    let told = sender.clone();
    let subscription = bus.subscribe_to_signal(
        Some(SENSORS),
        Some(PROPERTIES),
        Some("PropertiesChanged"),
        Some(SENSORS_PATH),
        Some(SENSORS),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let changed = glib::VariantDict::new(Some(&signal.parameters.child_value(1)));
            if let Some(near) = changed.lookup_value("ProximityNear", None) {
                let _ = told.send(near.get::<bool>().unwrap_or(false));
            }
        },
    );
    let near = bus
        .call_sync(
            Some(SENSORS),
            SENSORS_PATH,
            PROPERTIES,
            "Get",
            Some(&(SENSORS, "ProximityNear").to_variant()),
            Some(glib::VariantTy::new("(v)").expect("the reply's type")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|reply| reply.child_value(0).as_variant())
        .and_then(|near| near.get::<bool>());
    let _ = sender.send(near.unwrap_or(false));
    Some(subscription)
}

fn release(bus: &gio::DBusConnection) {
    let released = bus.call_sync(
        Some(SENSORS),
        SENSORS_PATH,
        SENSORS,
        "ReleaseProximity",
        None,
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    );
    if let Err(error) = released {
        debug!("the proximity sensor was not let go of: {error}");
    }
}

impl State {
    fn proximity_told(&mut self, near: bool) {
        debug!("something is near the screen: {near}");
        self.proximity.near = near && self.proximity.claimed;
    }

    pub(crate) fn follow_proximity(&mut self, follower: glib::MainContext) {
        self.proximity.follower = Some(follower);
        self.proximity.claimed = false;
        self.reconsider_proximity();
    }

    /// Claims the proximity sensor while a handheld that wakes to a double
    /// tap has its screen dark in the session in front, and lets go of it
    /// otherwise: the power button lights the screen whatever is near, and
    /// a lit screen has no use for it yet.
    pub(crate) fn reconsider_proximity(&mut self) {
        let behaviour = &self.shell.desktop.behaviour;
        let wanted = behaviour.handheld
            && behaviour.double_tap_to_wake
            && self.displays_dark()
            && self.in_front();
        let proximity = &mut self.proximity;
        let Some(follower) = &proximity.follower else {
            return;
        };
        if std::mem::replace(&mut proximity.claimed, wanted) != wanted {
            follower.invoke(move || with_follower(|follower| follower.wanted = wanted));
            if !wanted {
                proximity.near = false;
            }
        }
    }
}
