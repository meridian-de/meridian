//! The login session as systemd-logind keeps it: requests to lock and
//! unlock it, and a say in when the machine goes to sleep. Nothing waits
//! for logind's answers: the lock is drawn by the same loop, and logind is
//! slowest just as the machine wakes.

use std::{
    cell::{Cell, RefCell},
    os::fd::OwnedFd,
    pin::pin,
    rc::Rc,
};

use futures_util::{Stream, StreamExt};
use meridian_i18n::gettext;
use meridian_loop::bus::{self, Properties};
use zbus::{
    Connection, Message,
    zvariant::{self, OwnedObjectPath, OwnedValue},
};

const SERVICE: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";

pub struct Handlers {
    pub lock: Box<dyn Fn()>,
    pub unlock: Box<dyn Fn()>,
    /// The session went to the background, the login screen or another
    /// terminal in front.
    pub left: Box<dyn Fn()>,
    /// The machine is about to sleep, and waits until
    /// [`Logind::allow_sleep`], or until logind runs out of patience.
    pub sleeping: Box<dyn Fn()>,
    /// The machine woke from sleep.
    pub woke: Box<dyn Fn()>,
}

pub struct Logind {
    bus: Connection,
    session: Option<String>,
    sleep_delay: RefCell<Option<OwnedFd>>,
    delaying: Cell<bool>,
    listening: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Drop for Logind {
    fn drop(&mut self) {
        if let Some(listening) = self.listening.take() {
            listening.abort();
        }
    }
}

impl Logind {
    /// None without a system bus, which is warned about.
    pub async fn start(handlers: Handlers) -> Option<Rc<Self>> {
        let bus = bus::system()
            .await
            .inspect_err(|error| {
                tracing::warn!("no system bus to hear about sleep or lock requests on: {error}");
            })
            .ok()?;
        // Only logind itself is heard: a request to unlock from anyone
        // else is not one.
        let signals = bus::signals_of(&bus, SERVICE)
            .await
            .inspect_err(|error| {
                tracing::warn!("cannot hear about sleep or lock requests: {error}");
            })
            .ok()?;
        // "auto" is the caller's own session, or the user's graphical one
        // for a process started outside any.
        let session =
            call::<OwnedObjectPath>(&bus, MANAGER_PATH, MANAGER, "GetSession", &("auto",))
                .await
                .inspect_err(|error| {
                    tracing::warn!("no login session to lock on request: {error}");
                })
                .ok()
                .map(|session| session.as_str().to_owned());
        let logind = Rc::new(Self {
            bus,
            session,
            sleep_delay: RefCell::default(),
            delaying: Cell::new(false),
            listening: RefCell::default(),
        });
        let listening = glib::spawn_future_local(listen(
            Rc::downgrade(&logind),
            logind.session.clone(),
            signals,
            handlers,
        ));
        logind.listening.replace(Some(listening));
        logind.delay_sleep();
        Some(logind)
    }

    fn delay_sleep(self: &Rc<Self>) {
        if self.sleep_delay.borrow().is_some() || self.delaying.replace(true) {
            return;
        }
        let (bus, logind) = (self.bus.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let why = gettext("Lock the screen before the system sleeps");
            let taken = call::<zvariant::OwnedFd>(
                &bus,
                MANAGER_PATH,
                MANAGER,
                "Inhibit",
                &("sleep", "Meridian", why.as_str(), "delay"),
            )
            .await;
            let Some(logind) = logind.upgrade() else {
                return;
            };
            logind.delaying.set(false);
            match taken {
                Ok(fd) => {
                    logind.sleep_delay.replace(Some(fd.into()));
                }
                Err(error) => {
                    tracing::warn!("cannot hold sleep off until the screen is locked: {error}");
                }
            }
        });
    }

    pub fn allow_sleep(&self) {
        self.sleep_delay.take();
    }

    /// Whether the session is left locked: set by a lock that ended without
    /// unlocking it, as one that crashed does.
    pub async fn locked_hint(&self) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        self.property::<bool>(session, SESSION, "LockedHint")
            .await
            .unwrap_or(false)
    }

    pub fn set_locked_hint(&self, locked: bool) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let bus = self.bus.clone();
        glib::spawn_future_local(async move {
            if let Err(error) =
                call::<()>(&bus, &session, SESSION, "SetLockedHint", &(locked,)).await
            {
                tracing::debug!("logind kept no locked hint: {error}");
            }
        });
    }

    /// Whether the machine may be suspended: not while something holds
    /// idleness off through logind, as `systemd-inhibit --what=idle` does,
    /// nor while the session is in the background, another one in front in
    /// use. The session is taken as in front when logind cannot say.
    pub async fn may_suspend(&self) -> bool {
        if let Some(session) = &self.session
            && !self
                .property::<bool>(session, SESSION, "Active")
                .await
                .unwrap_or(true)
        {
            return false;
        }
        !self
            .property::<String>(MANAGER_PATH, MANAGER, "BlockInhibited")
            .await
            .is_some_and(|what| what.split(':').any(|what| what == "idle"))
    }

    async fn property<T: TryFrom<OwnedValue>>(
        &self,
        path: &str,
        interface: &str,
        name: &str,
    ) -> Option<T> {
        let value: OwnedValue = call(&self.bus, path, bus::PROPERTIES, "Get", &(interface, name))
            .await
            .ok()?;
        T::try_from(value).ok()
    }

    pub fn suspend(&self) {
        let bus = self.bus.clone();
        glib::spawn_future_local(async move {
            if let Err(error) = call::<()>(&bus, MANAGER_PATH, MANAGER, "Suspend", &(false,)).await
            {
                tracing::warn!("the machine did not suspend when idle: {error}");
            }
        });
    }
}

async fn listen(
    logind: std::rc::Weak<Logind>,
    session: Option<String>,
    signals: impl Stream<Item = Message>,
    handlers: Handlers,
) {
    let mut signals = pin!(signals);
    while let Some(signal) = signals.next().await {
        let header = signal.header();
        let (Some(path), Some(interface), Some(member)) =
            (header.path(), header.interface(), header.member())
        else {
            continue;
        };
        let ours = session.as_deref() == Some(path.as_str());
        match (interface.as_str(), member.as_str()) {
            (MANAGER, "PrepareForSleep") if path.as_str() == MANAGER_PATH => {
                let Some((starting,)) = bus::body::<(bool,)>(&signal) else {
                    continue;
                };
                if starting {
                    (handlers.sleeping)();
                } else {
                    if let Some(logind) = logind.upgrade() {
                        logind.delay_sleep();
                    }
                    (handlers.woke)();
                }
            }
            (bus::PROPERTIES, "PropertiesChanged") if ours => {
                let active = bus::body::<(String, Properties, Vec<String>)>(&signal)
                    .filter(|(of, _, _)| of == SESSION)
                    .and_then(|(_, changed, _)| bus::get::<bool>(&changed, "Active"));
                if active == Some(false) {
                    (handlers.left)();
                }
            }
            (SESSION, "Lock") if ours => (handlers.lock)(),
            (SESSION, "Unlock") if ours => (handlers.unlock)(),
            _ => {}
        }
    }
}

async fn call<R: serde::de::DeserializeOwned + zvariant::Type>(
    bus: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl serde::Serialize + zvariant::DynamicType),
) -> zbus::Result<R> {
    bus.call_method(Some(SERVICE), path, Some(interface), method, body)
        .await?
        .body()
        .deserialize()
}
