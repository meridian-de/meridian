//! Unlocking with a finger, through fprintd on the system bus: while the
//! lock is up the default reader is claimed for the user, when they have
//! prints on it, and a finger that matches ends the lock.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gio::{DBusCallFlags, DBusConnection, DBusSignalFlags, SignalSubscription, prelude::*};
use glib::{Variant, VariantTy, variant::ObjectPath};
use meridian_i18n::gettext;

const SERVICE: &str = "net.reactivated.Fprint";
const MANAGER_PATH: &str = "/net/reactivated/Fprint/Manager";
const MANAGER: &str = "net.reactivated.Fprint.Manager";
const DEVICE: &str = "net.reactivated.Fprint.Device";
/// Fingers that do not match before only the password is left, as many as
/// fprintd's own PAM module allows.
const TRIES: u32 = 3;

/// How the reader takes a finger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scan {
    Press,
    Swipe,
}

pub struct Handlers {
    /// The reader waits for a finger.
    pub ready: Box<dyn Fn(Scan)>,
    /// What became of a finger that did not unlock.
    pub told: Box<dyn Fn(&str)>,
    pub matched: Box<dyn Fn()>,
    /// No more fingers are read.
    pub done: Box<dyn Fn()>,
}

/// A reader claimed for one lock, and let go when it ends.
pub struct Reader {
    handlers: Handlers,
    stopped: Cell<bool>,
    misses: Cell<u32>,
    claimed: RefCell<Option<Claimed>>,
}

struct Claimed {
    bus: DBusConnection,
    device: String,
    _status: SignalSubscription,
}

impl Reader {
    /// Reads fingers for `user`, when fprintd has a reader with their
    /// prints.
    pub fn start(user: &str, handlers: Handlers) -> Rc<Self> {
        let reader = Rc::new(Self {
            handlers,
            stopped: Cell::new(false),
            misses: Cell::new(0),
            claimed: RefCell::default(),
        });
        let (started, user) = (Rc::clone(&reader), user.to_owned());
        glib::spawn_future_local(async move {
            if let Err(error) = started.claim(&user).await {
                tracing::debug!("no fingerprint reader to unlock with: {error}");
            }
        });
        reader
    }

    /// Lets the reader go, for the lock is over.
    pub fn stop(&self) {
        if !self.stopped.replace(true) {
            self.release();
        }
    }

    async fn claim(self: &Rc<Self>, user: &str) -> Result<(), glib::Error> {
        let bus = gio::bus_get_future(gio::BusType::System).await?;
        let Some((device,)) = call(&bus, MANAGER_PATH, MANAGER, "GetDefaultDevice", None, "(o)")
            .await?
            .get::<(ObjectPath,)>()
        else {
            return Ok(());
        };
        let device = device.to_string();
        let user = (user,).to_variant();
        let fingers = call(
            &bus,
            &device,
            DEVICE,
            "ListEnrolledFingers",
            Some(&user),
            "(as)",
        )
        .await?;
        if fingers.child_value(0).n_children() == 0 || self.stopped.get() {
            return Ok(());
        }
        call(&bus, &device, DEVICE, "Claim", Some(&user), "()").await?;
        let weak = Rc::downgrade(self);
        let status = bus.subscribe_to_signal(
            Some(SERVICE),
            Some(DEVICE),
            Some("VerifyStatus"),
            Some(&device),
            None,
            DBusSignalFlags::NONE,
            move |signal| {
                if let (Some(reader), Some((result, done))) =
                    (weak.upgrade(), signal.parameters.get::<(String, bool)>())
                {
                    reader.status(&result, done);
                }
            },
        );
        self.claimed.replace(Some(Claimed {
            bus: bus.clone(),
            device: device.clone(),
            _status: status,
        }));
        // Claimed after the lock ended.
        if self.stopped.get() {
            self.release();
            return Ok(());
        }
        let scan = scan_type(&bus, &device).await;
        if let Err(error) = verify(&bus, &device).await {
            self.give_up();
            return Err(error);
        }
        if !self.stopped.get() {
            (self.handlers.ready)(scan);
        }
        Ok(())
    }

    fn status(self: &Rc<Self>, result: &str, done: bool) {
        if self.stopped.get() {
            return;
        }
        match result {
            "verify-match" => (self.handlers.matched)(),
            "verify-no-match" => {
                self.misses.set(self.misses.get() + 1);
                (self.handlers.told)(&gettext("Fingerprint not recognized"));
                if self.misses.get() < TRIES {
                    self.again();
                } else {
                    self.give_up();
                }
            }
            // The reader is gone, or failed.
            _ if done => self.give_up(),
            retry => (self.handlers.told)(&match retry {
                "verify-swipe-too-short" => gettext("Swipe was too short, try again"),
                "verify-finger-not-centered" => gettext("Center your finger on the reader"),
                "verify-remove-and-retry" => gettext("Lift your finger and try again"),
                _ => gettext("Try your finger again"),
            }),
        }
    }

    fn again(self: &Rc<Self>) {
        let Some((bus, device)) = self
            .claimed
            .borrow()
            .as_ref()
            .map(|claimed| (claimed.bus.clone(), claimed.device.clone()))
        else {
            return;
        };
        let reader = Rc::clone(self);
        glib::spawn_future_local(async move {
            // A finished verification is stopped before the next starts.
            let _ = call(&bus, &device, DEVICE, "VerifyStop", None, "()").await;
            if reader.stopped.get() {
                return;
            }
            if let Err(error) = verify(&bus, &device).await {
                tracing::debug!("the fingerprint reader stopped: {error}");
                reader.give_up();
            }
        });
    }

    fn give_up(&self) {
        if !self.stopped.replace(true) {
            self.release();
            (self.handlers.done)();
        }
    }

    fn release(&self) {
        let Some(Claimed { bus, device, .. }) = self.claimed.take() else {
            return;
        };
        let (stopped, released) = (bus.clone(), device.clone());
        // A reader still verifying is stopped before it is let go.
        bus.call(
            Some(SERVICE),
            &device,
            DEVICE,
            "VerifyStop",
            None,
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            move |_| {
                stopped.call(
                    Some(SERVICE),
                    &released,
                    DEVICE,
                    "Release",
                    None,
                    None,
                    DBusCallFlags::NONE,
                    -1,
                    gio::Cancellable::NONE,
                    |_| {},
                );
            },
        );
    }
}

async fn call(
    bus: &DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    parameters: Option<&Variant>,
    reply: &str,
) -> Result<Variant, glib::Error> {
    bus.call_future(
        Some(SERVICE),
        path,
        interface,
        method,
        parameters,
        Some(VariantTy::new(reply).expect("a valid type")),
        DBusCallFlags::NONE,
        -1,
    )
    .await
}

async fn verify(bus: &DBusConnection, device: &str) -> Result<(), glib::Error> {
    call(
        bus,
        device,
        DEVICE,
        "VerifyStart",
        Some(&("any",).to_variant()),
        "()",
    )
    .await
    .map(drop)
}

async fn scan_type(bus: &DBusConnection, device: &str) -> Scan {
    let asked = call(
        bus,
        device,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&(DEVICE, "scan-type").to_variant()),
        "(v)",
    )
    .await;
    match asked
        .ok()
        .and_then(|reply| reply.child_value(0).as_variant())
    {
        Some(kind) if kind.str() == Some("swipe") => Scan::Swipe,
        _ => Scan::Press,
    }
}
