//! The system prompter on the session bus, which the keyring and other
//! programs (pinentry among them) ask passwords through. One client at a
//! time has the card; each gets its own secret exchange, so the password
//! crosses the bus encrypted.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::{Rc, Weak},
};

use gio::{
    DBusCallFlags, DBusConnection, DBusMethodInvocation, DBusNodeInfo, RegistrationId, prelude::*,
};
use glib::Variant;
use meridian_keyring::exchange::Exchange;

use crate::{
    overlay::Asking,
    prompt::{Answer, Dialog, Kind, Properties},
    screen::{Asker, Screen},
};

pub const NAME: &str = "org.gnome.keyring.SystemPrompter";
const PATH: &str = "/org/gnome/keyring/Prompter";
const INTERFACE: &str = "org.gnome.keyring.internal.Prompter";
const CALLBACK: &str = "org.gnome.keyring.internal.Prompter.Callback";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const INTROSPECTION: &str = r#"<node>
  <interface name="org.gnome.keyring.internal.Prompter">
    <method name="BeginPrompting"><arg name="callback" type="o" direction="in"/></method>
    <method name="PerformPrompt">
      <arg name="callback" type="o" direction="in"/><arg name="type" type="s" direction="in"/>
      <arg name="properties" type="a{sv}" direction="in"/><arg name="exchange" type="s" direction="in"/>
    </method>
    <method name="StopPrompting"><arg name="callback" type="o" direction="in"/></method>
  </interface>
</node>"#;

const MAX_WAITING: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("no session bus: {0}")]
    NoBus(#[source] glib::Error),
    #[error("cannot put the prompter on the bus: {0}")]
    Export(#[source] glib::Error),
    #[error("another program is the system prompter")]
    Taken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Callback {
    name: String,
    path: String,
}

struct Active {
    callback: Callback,
    exchange: Exchange,
    received: bool,
    ready: bool,
    properties: Properties,
    dialog: Option<Rc<Dialog>>,
}

pub struct Prompter {
    shared: Rc<Shared>,
}

struct Shared {
    bus: DBusConnection,
    screen: Rc<Screen>,
    asking: Asking,
    registration: Cell<Option<RegistrationId>>,
    waiting: RefCell<VecDeque<Callback>>,
    active: RefCell<Option<Active>>,
    clients: RefCell<Option<gio::SignalSubscription>>,
}

impl Prompter {
    /// Takes the prompter's name, to ask on `asking`'s overlay.
    pub async fn start(screen: Rc<Screen>, asking: Asking) -> Result<Self, StartError> {
        let bus = gio::bus_get_future(gio::BusType::Session)
            .await
            .map_err(StartError::NoBus)?;
        let shared = Rc::new(Shared {
            bus: bus.clone(),
            screen: Rc::clone(&screen),
            asking,
            registration: Cell::default(),
            waiting: RefCell::default(),
            active: RefCell::default(),
            clients: RefCell::default(),
        });
        let interface = DBusNodeInfo::for_xml(INTROSPECTION)
            .ok()
            .and_then(|node| node.lookup_interface(INTERFACE))
            .expect("the prompter's interface is well formed");
        let weak = Rc::downgrade(&shared);
        let registration = bus
            .register_object(PATH, &interface)
            .method_call(move |_, sender, _, _, method, parameters, invocation| {
                if let Some(shared) = weak.upgrade() {
                    shared.call(sender.unwrap_or_default(), method, &parameters, invocation);
                }
            })
            .build()
            .map_err(StartError::Export)?;
        shared.registration.set(Some(registration));
        if !own(&bus).await {
            return Err(StartError::Taken);
        }
        let weak = Rc::downgrade(&shared);
        screen.connect_release(move || {
            if let Some(shared) = weak.upgrade() {
                shared.schedule_next();
            }
        });
        shared.follow_clients();
        Ok(Self { shared })
    }
}

impl Drop for Prompter {
    fn drop(&mut self) {
        let shared = &self.shared;
        if let Some(active) = shared.active.take()
            && let Some(dialog) = active.dialog
        {
            dialog.leave();
        }
        if let Some(registration) = shared.registration.take() {
            let _ = shared.bus.unregister_object(registration);
        }
    }
}

async fn own(bus: &DBusConnection) -> bool {
    const DO_NOT_QUEUE: u32 = 4;
    const PRIMARY_OWNER: u32 = 1;
    bus.call_future(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&(NAME, DO_NOT_QUEUE).to_variant()),
        None,
        DBusCallFlags::NONE,
        -1,
    )
    .await
    .ok()
    .and_then(|reply| reply.get::<(u32,)>())
        == Some((PRIMARY_OWNER,))
}

impl Shared {
    fn call(
        self: &Rc<Self>,
        sender: &str,
        method: &str,
        parameters: &Variant,
        invocation: DBusMethodInvocation,
    ) {
        let path = parameters
            .child_value(0)
            .str()
            .unwrap_or_default()
            .to_owned();
        let callback = Callback {
            name: sender.to_owned(),
            path,
        };
        let answer = match method {
            "BeginPrompting" => self.begin(callback),
            "PerformPrompt" => self.perform(&callback, parameters),
            "StopPrompting" => {
                self.stop(&callback, true);
                Ok(())
            }
            _ => Err((FAILED, format!("no method {method}"))),
        };
        match answer {
            Ok(()) => invocation.return_value(None),
            Err((name, message)) => invocation.return_dbus_error(name, &message),
        }
    }

    fn knows(&self, callback: &Callback) -> bool {
        self.waiting.borrow().contains(callback)
            || self
                .active
                .borrow()
                .as_ref()
                .is_some_and(|active| active.callback == *callback)
    }

    fn begin(self: &Rc<Self>, callback: Callback) -> Result<(), (&'static str, String)> {
        if self.knows(&callback) {
            return Err((
                FAILED,
                "already begun prompting for this callback".to_owned(),
            ));
        }
        if self.waiting.borrow().len() >= MAX_WAITING {
            return Err((FAILED, "too many prompts are waiting".to_owned()));
        }
        self.waiting.borrow_mut().push_back(callback);
        self.schedule_next();
        Ok(())
    }

    fn perform(
        self: &Rc<Self>,
        callback: &Callback,
        parameters: &Variant,
    ) -> Result<(), (&'static str, String)> {
        let Some((_, kind, changed, text)) = parameters.get::<(
            glib::variant::ObjectPath,
            String,
            HashMap<String, Variant>,
            String,
        )>() else {
            return Err((
                INVALID_ARGS,
                format!("PerformPrompt does not take {}", parameters.type_()),
            ));
        };
        let kind = match kind.as_str() {
            "password" => Kind::Password,
            "confirm" => Kind::Confirm,
            other => return Err((INVALID_ARGS, format!("no prompt type {other}"))),
        };
        let mut active = self.active.borrow_mut();
        let Some(active) = active
            .as_mut()
            .filter(|active| active.callback == *callback)
        else {
            return Err((FAILED, "not begun prompting for this callback".to_owned()));
        };
        if !active.ready {
            return Err((
                FAILED,
                "already performing a prompt for this callback".to_owned(),
            ));
        }
        active
            .exchange
            .receive(&text)
            .map_err(|error| (INVALID_ARGS, format!("invalid secret exchange: {error}")))?;
        active.received = true;
        active.ready = false;
        active.properties.update(changed);
        let dialog = active.dialog.get_or_insert_with(|| {
            let (weak, given_up) = (Rc::downgrade(self), Rc::downgrade(self));
            let (callback, gone) = (callback.clone(), callback.clone());
            Dialog::new(
                self.asking.clone(),
                move |answer| {
                    if let Some(shared) = weak.upgrade() {
                        shared.answered(&callback, answer);
                    }
                },
                move || {
                    if let Some(shared) = given_up.upgrade() {
                        shared.stop(&gone, true);
                    }
                },
            )
        });
        dialog.ask(kind, &active.properties);
        Ok(())
    }

    fn answered(self: &Rc<Self>, callback: &Callback, answer: Answer) {
        let (reply, secret, choice) = match answer {
            Answer::Yes { password, choice } => ("yes", password, choice),
            Answer::No => ("no", None, false),
            Answer::Other => ("other", None, false),
        };
        let has_choice = self
            .active
            .borrow()
            .as_ref()
            .is_some_and(|active| active.properties.has_choice());
        let changed = glib::VariantDict::new(None);
        if has_choice {
            changed.insert_value("choice-chosen", &choice.to_variant());
        }
        self.send_ready(callback, reply, secret.as_deref(), changed.end());
    }

    fn send_ready(
        self: &Rc<Self>,
        callback: &Callback,
        reply: &str,
        secret: Option<&[u8]>,
        changed: Variant,
    ) {
        let text = {
            let mut active = self.active.borrow_mut();
            let Some(active) = active
                .as_mut()
                .filter(|active| active.callback == *callback)
            else {
                return;
            };
            let text = if active.received {
                active.exchange.send(secret)
            } else {
                Ok(active.exchange.begin())
            };
            active.ready = true;
            text
        };
        let Ok(text) = text else {
            self.stop(callback, true);
            return;
        };
        let weak: Weak<Self> = Rc::downgrade(self);
        let gone = callback.clone();
        self.bus.call(
            Some(&callback.name),
            &callback.path,
            CALLBACK,
            "PromptReady",
            Some(&Variant::tuple_from_iter([
                reply.to_variant(),
                changed,
                text.to_variant(),
            ])),
            None,
            DBusCallFlags::NO_AUTO_START,
            -1,
            gio::Cancellable::NONE,
            move |result| {
                if let Err(error) = result
                    && let Some(shared) = weak.upgrade()
                {
                    tracing::debug!("{} did not take its prompt: {error}", gone.name);
                    shared.stop(&gone, false);
                }
            },
        );
    }

    fn stop(self: &Rc<Self>, callback: &Callback, tell: bool) {
        self.waiting
            .borrow_mut()
            .retain(|waiting| waiting != callback);
        let was_active = {
            let mut active = self.active.borrow_mut();
            if active
                .as_ref()
                .is_some_and(|active| active.callback == *callback)
            {
                if let Some(dialog) = active.take().and_then(|active| active.dialog) {
                    dialog.leave();
                }
                true
            } else {
                false
            }
        };
        if tell {
            self.bus.call(
                Some(&callback.name),
                &callback.path,
                CALLBACK,
                "PromptDone",
                None,
                None,
                DBusCallFlags::NO_AUTO_START,
                -1,
                gio::Cancellable::NONE,
                |_| {},
            );
        }
        if was_active {
            self.screen.release(Asker::Prompter);
            self.schedule_next();
        }
    }

    fn schedule_next(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(shared) = weak.upgrade() {
                shared.next();
            }
        });
    }

    fn next(self: &Rc<Self>) {
        if self.active.borrow().is_some() || self.waiting.borrow().is_empty() {
            return;
        }
        if !self.screen.take(Asker::Prompter) {
            return;
        }
        let Some(callback) = self.waiting.borrow_mut().pop_front() else {
            self.screen.release(Asker::Prompter);
            return;
        };
        self.active.replace(Some(Active {
            callback: callback.clone(),
            exchange: Exchange::new(),
            received: false,
            ready: false,
            properties: Properties::default(),
            dialog: None,
        }));
        self.send_ready(&callback, "", None, glib::VariantDict::new(None).end());
    }

    fn follow_clients(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let subscription = self.bus.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                let Some((name, _, owner)) = signal.parameters.get::<(String, String, String)>()
                else {
                    return;
                };
                if !owner.is_empty() || !name.starts_with(':') {
                    return;
                }
                let gone: Vec<Callback> = shared
                    .waiting
                    .borrow()
                    .iter()
                    .cloned()
                    .chain(
                        shared
                            .active
                            .borrow()
                            .as_ref()
                            .map(|active| active.callback.clone()),
                    )
                    .filter(|callback| callback.name == name)
                    .collect();
                for callback in gone {
                    shared.stop(&callback, false);
                }
            },
        );
        self.clients.replace(Some(subscription));
    }
}
