//! The login session as systemd-logind keeps it: requests to lock and
//! unlock it, and a say in when the machine goes to sleep.

use std::{cell::RefCell, collections::HashMap, os::fd::OwnedFd, rc::Rc};

use gio::{DBusCallFlags, DBusConnection, DBusSignalFlags, SignalSubscription, prelude::*};
use glib::{VariantTy, variant::Handle};
use meridian_i18n::gettext;

const SERVICE: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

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
    bus: DBusConnection,
    session: Option<String>,
    sleep_delay: RefCell<Option<OwnedFd>>,
    subscriptions: RefCell<Vec<SignalSubscription>>,
}

impl Logind {
    /// None without a system bus, which is warned about.
    pub fn start(handlers: Handlers) -> Option<Rc<Self>> {
        let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
            .inspect_err(|error| {
                tracing::warn!("no system bus to hear about sleep or lock requests on: {error}");
            })
            .ok()?;
        // "auto" is the caller's own session, or the user's graphical one
        // for a process started outside any.
        let session = bus
            .call_sync(
                Some(SERVICE),
                MANAGER_PATH,
                MANAGER,
                "GetSession",
                Some(&("auto",).to_variant()),
                Some(VariantTy::new("(o)").expect("a valid type")),
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .inspect_err(|error| {
                tracing::warn!("no login session to lock on request: {error}");
            })
            .ok()
            .and_then(|reply| reply.child_value(0).str().map(str::to_owned));
        let logind = Rc::new(Self {
            bus,
            session,
            sleep_delay: RefCell::default(),
            subscriptions: RefCell::default(),
        });
        logind.subscribe(Rc::new(handlers));
        logind.delay_sleep();
        Some(logind)
    }

    fn subscribe(self: &Rc<Self>, handlers: Rc<Handlers>) {
        let weak = Rc::downgrade(self);
        let sleeping = Rc::clone(&handlers);
        let mut subscriptions = vec![self.bus.subscribe_to_signal(
            Some(SERVICE),
            Some(MANAGER),
            Some("PrepareForSleep"),
            Some(MANAGER_PATH),
            None,
            DBusSignalFlags::NONE,
            move |signal| {
                let Some((starting,)) = signal.parameters.get::<(bool,)>() else {
                    return;
                };
                if starting {
                    (sleeping.sleeping)();
                } else {
                    if let Some(logind) = weak.upgrade() {
                        logind.delay_sleep();
                    }
                    (sleeping.woke)();
                }
            },
        )];
        if let Some(session) = &self.session {
            let left = Rc::clone(&handlers);
            subscriptions.push(self.bus.subscribe_to_signal(
                Some(SERVICE),
                Some(PROPERTIES),
                Some("PropertiesChanged"),
                Some(session),
                Some(SESSION),
                DBusSignalFlags::NONE,
                move |signal| {
                    let active = signal
                        .parameters
                        .get::<(String, HashMap<String, glib::Variant>, Vec<String>)>()
                        .and_then(|(_, changed, _)| changed.get("Active")?.get::<bool>());
                    if active == Some(false) {
                        (left.left)();
                    }
                },
            ));
            subscriptions.push(self.bus.subscribe_to_signal(
                Some(SERVICE),
                Some(SESSION),
                None,
                Some(session),
                None,
                DBusSignalFlags::NONE,
                move |signal| match signal.signal_name {
                    "Lock" => (handlers.lock)(),
                    "Unlock" => (handlers.unlock)(),
                    _ => {}
                },
            ));
        }
        self.subscriptions.replace(subscriptions);
    }

    fn delay_sleep(&self) {
        if self.sleep_delay.borrow().is_some() {
            return;
        }
        let taken = self
            .bus
            .call_with_unix_fd_list_sync(
                Some(SERVICE),
                MANAGER_PATH,
                MANAGER,
                "Inhibit",
                Some(
                    &(
                        "sleep",
                        "Meridian",
                        &gettext("Lock the screen before the system sleeps"),
                        "delay",
                    )
                        .to_variant(),
                ),
                Some(VariantTy::new("(h)").expect("a valid type")),
                DBusCallFlags::NONE,
                -1,
                None::<&gio::UnixFDList>,
                gio::Cancellable::NONE,
            )
            .and_then(|(reply, fds)| {
                let Handle(index) = reply.child_value(0).get::<Handle>().unwrap_or(Handle(-1));
                fds.ok_or_else(|| {
                    glib::Error::new(gio::IOErrorEnum::InvalidData, "no file descriptor passed")
                })?
                .get(index)
            });
        match taken {
            Ok(fd) => {
                self.sleep_delay.replace(Some(fd));
            }
            Err(error) => {
                tracing::warn!("cannot hold sleep off until the screen is locked: {error}");
            }
        }
    }

    pub fn allow_sleep(&self) {
        self.sleep_delay.take();
    }

    /// Whether the session is left locked: set by a lock that ended without
    /// unlocking it, as one that crashed does.
    pub fn locked_hint(&self) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        self.bus
            .call_sync(
                Some(SERVICE),
                session,
                PROPERTIES,
                "Get",
                Some(&(SESSION, "LockedHint").to_variant()),
                Some(VariantTy::new("(v)").expect("a valid type")),
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|reply| reply.child_value(0).as_variant()?.get::<bool>())
            .unwrap_or(false)
    }

    pub fn set_locked_hint(&self, locked: bool) {
        let Some(session) = &self.session else {
            return;
        };
        self.bus.call(
            Some(SERVICE),
            session,
            SESSION,
            "SetLockedHint",
            Some(&(locked,).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            |_| {},
        );
    }

    fn session_active(&self) -> bool {
        let Some(session) = &self.session else {
            return true;
        };
        self.bus
            .call_sync(
                Some(SERVICE),
                session,
                PROPERTIES,
                "Get",
                Some(&(SESSION, "Active").to_variant()),
                Some(VariantTy::new("(v)").expect("a valid type")),
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|reply| reply.child_value(0).as_variant()?.get::<bool>())
            .unwrap_or(true)
    }

    /// Suspends the machine, unless something holds idleness off through
    /// logind, as `systemd-inhibit --what=idle` does, or the session is in
    /// the background: another one in front is in use. True when logind
    /// was asked.
    pub fn suspend(&self) -> bool {
        if !self.session_active() {
            return false;
        }
        let inhibited = self
            .bus
            .call_sync(
                Some(SERVICE),
                MANAGER_PATH,
                PROPERTIES,
                "Get",
                Some(&(MANAGER, "BlockInhibited").to_variant()),
                Some(VariantTy::new("(v)").expect("a valid type")),
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|reply| reply.child_value(0).as_variant()?.get::<String>())
            .is_some_and(|what| what.split(':').any(|what| what == "idle"));
        if inhibited {
            return false;
        }
        self.bus.call(
            Some(SERVICE),
            MANAGER_PATH,
            MANAGER,
            "Suspend",
            Some(&(false,).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            |reply| {
                if let Err(error) = reply {
                    tracing::warn!("the machine did not suspend when idle: {error}");
                }
            },
        );
        true
    }
}
