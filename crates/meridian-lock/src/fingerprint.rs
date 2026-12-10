//! Unlocking with a finger, through fprintd on the system bus: while the
//! lock is up the default reader is claimed for the user, when they have
//! prints on it, and a finger that matches ends the lock.

use meridian_locale::tr;
use std::{
    cell::{Cell, RefCell},
    pin::pin,
    rc::{Rc, Weak},
};

use futures_util::{Stream, StreamExt};
use meridian_loop::bus;
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, Message,
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type},
};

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
    bus: Connection,
    device: String,
    _listening: meridian_loop::Task,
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
        meridian_loop::spawn(async move {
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

    async fn claim(self: &Rc<Self>, user: &str) -> zbus::Result<()> {
        let bus = bus::system().await?;
        if self.stopped.get() {
            return Ok(());
        }
        let device: OwnedObjectPath =
            call(&bus, MANAGER_PATH, MANAGER, "GetDefaultDevice", &()).await?;
        if self.stopped.get() {
            return Ok(());
        }
        let device = device.as_str().to_owned();
        let fingers: Vec<String> =
            call(&bus, &device, DEVICE, "ListEnrolledFingers", &(user,)).await?;
        if fingers.is_empty() || self.stopped.get() {
            return Ok(());
        }
        // Only fprintd itself is heard: a match said by anyone else is
        // not one.
        let signals = bus::signals_of(&bus, SERVICE).await?;
        if self.stopped.get() {
            return Ok(());
        }
        call::<()>(&bus, &device, DEVICE, "Claim", &(user,)).await?;
        let listening =
            meridian_loop::Task::start(listen(Rc::downgrade(self), device.clone(), signals));
        self.claimed.replace(Some(Claimed {
            bus: bus.clone(),
            device: device.clone(),
            _listening: listening,
        }));
        // Claimed after the lock ended.
        if self.stopped.get() {
            self.release();
            return Ok(());
        }
        let scan = scan_type(&bus, &device).await;
        if self.stopped.get() {
            self.release();
            return Ok(());
        }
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
                (self.handlers.told)(&tr!("fingerprint-not-recognized"));
                if self.misses.get() < TRIES {
                    self.again();
                } else {
                    self.give_up();
                }
            }
            // The reader is gone, or failed.
            _ if done => self.give_up(),
            retry => (self.handlers.told)(&match retry {
                "verify-swipe-too-short" => tr!("swipe-was-too-short-try-again"),
                "verify-finger-not-centered" => tr!("center-your-finger-on-the-reader"),
                "verify-remove-and-retry" => tr!("lift-your-finger-and-try-again"),
                _ => tr!("try-your-finger-again"),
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
        meridian_loop::spawn(async move {
            // A finished verification is stopped before the next starts.
            let _ = call::<()>(&bus, &device, DEVICE, "VerifyStop", &()).await;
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
        let Some(claimed) = self.claimed.take() else {
            return;
        };
        let (bus, device) = (claimed.bus.clone(), claimed.device.clone());
        drop(claimed);
        // A reader still verifying is stopped before it is let go.
        meridian_loop::spawn(async move {
            let _ = call::<()>(&bus, &device, DEVICE, "VerifyStop", &()).await;
            if let Err(error) = call::<()>(&bus, &device, DEVICE, "Release", &()).await {
                tracing::debug!("the fingerprint reader was not let go: {error}");
            }
        });
    }
}

async fn listen(reader: Weak<Reader>, device: String, signals: impl Stream<Item = Message>) {
    let mut signals = pin!(signals);
    while let Some(signal) = signals.next().await {
        let header = signal.header();
        let said = header.path().is_some_and(|path| path.as_str() == device)
            && header
                .interface()
                .is_some_and(|name| name.as_str() == DEVICE)
            && header
                .member()
                .is_some_and(|name| name.as_str() == "VerifyStatus");
        if !said {
            continue;
        }
        let (Some(reader), Some((result, done))) =
            (reader.upgrade(), bus::body::<(String, bool)>(&signal))
        else {
            continue;
        };
        reader.status(&result, done);
    }
}

async fn call<R: DeserializeOwned + Type>(
    bus: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<R> {
    bus.call_method(Some(SERVICE), path, Some(interface), method, body)
        .await?
        .body()
        .deserialize()
}

async fn verify(bus: &Connection, device: &str) -> zbus::Result<()> {
    call(bus, device, DEVICE, "VerifyStart", &("any",)).await
}

async fn scan_type(bus: &Connection, device: &str) -> Scan {
    let asked: zbus::Result<OwnedValue> =
        call(bus, device, bus::PROPERTIES, "Get", &(DEVICE, "scan-type")).await;
    match asked.ok().and_then(|kind| String::try_from(kind).ok()) {
        Some(kind) if kind == "swipe" => Scan::Swipe,
        _ => Scan::Press,
    }
}
