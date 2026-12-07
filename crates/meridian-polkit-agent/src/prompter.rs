//! The system prompter on the session bus, which the keyring and other
//! programs (pinentry among them) ask passwords through. One client at a
//! time has the card; each gets its own secret exchange, so the password
//! crosses the bus encrypted.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    num::NonZeroU32,
    rc::{Rc, Weak},
    time::Duration,
};

use futures_util::StreamExt;
use meridian_keyring::exchange::Exchange;
use meridian_loop::bus::{self, Outbox, Return};
use serde::Serialize;
use zbus::{
    Message, MessageStream,
    fdo::{DBusProxy, RequestNameFlags, RequestNameReply},
    message::Flags,
    zvariant::{DynamicType, OwnedObjectPath},
};

use crate::{
    overlay::Asking,
    prompt::{Answer, Dialog, Kind, Properties},
    screen::{Asker, Screen},
};

pub const NAME: &str = "org.gnome.keyring.SystemPrompter";
const PATH: &str = "/org/gnome/keyring/Prompter";
const INTERFACE: &str = "org.gnome.keyring.internal.Prompter";
const CALLBACK: &str = "org.gnome.keyring.internal.Prompter.Callback";
const FAILED: &str = bus::error::FAILED;
const INVALID_ARGS: &str = bus::error::INVALID_ARGS;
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
// A caller holding the screen after BeginPrompting has no dialog on screen
// for the user to dismiss, so reclaim the lock if PerformPrompt does not arrive.
const PERFORM_WITHIN: Duration = Duration::from_secs(5);
// After an answer is delivered, allow time for key derivation before reclaiming.
const FOLLOW_UP_WITHIN: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("no session bus: {0}")]
    NoBus(#[from] zbus::Error),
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
    idle_timeout: Option<meridian_loop::Task>,
}

pub struct Prompter {
    shared: Rc<Shared>,
}

struct Shared {
    outbox: Outbox,
    tasks: RefCell<Vec<meridian_loop::Task>>,
    screen: Rc<Screen>,
    asking: Asking,
    waiting: RefCell<VecDeque<Callback>>,
    active: RefCell<Option<Active>>,
    readying: RefCell<HashMap<NonZeroU32, Callback>>,
}

impl Prompter {
    /// Takes the prompter's name, to ask on `asking`'s overlay.
    pub async fn start(screen: Rc<Screen>, asking: Asking) -> Result<Self, StartError> {
        let connection = zbus::connection::Builder::session()?.build().await?;
        // Read from now on, so that no call made once the name is taken is
        // missed.
        let calls = MessageStream::from(&connection);
        let names = DBusProxy::new(&connection).await?;
        let owners = names.receive_name_owner_changed().await?;
        let (outbox, sending) = Outbox::sending(&connection);
        let shared = Rc::new(Shared {
            outbox,
            tasks: RefCell::default(),
            screen: Rc::clone(&screen),
            asking,
            waiting: RefCell::default(),
            active: RefCell::default(),
            readying: RefCell::default(),
        });
        shared.tasks.borrow_mut().extend([
            meridian_loop::Task::start(sending),
            meridian_loop::Task::start(answer(Rc::downgrade(&shared), calls)),
            meridian_loop::Task::start(follow_clients(Rc::downgrade(&shared), owners)),
        ]);
        let owned = names
            .request_name(
                NAME.try_into().expect("the prompter's name"),
                RequestNameFlags::DoNotQueue.into(),
            )
            .await
            .map_err(zbus::Error::from)?;
        if owned != RequestNameReply::PrimaryOwner {
            return Err(StartError::Taken);
        }
        let weak = Rc::downgrade(&shared);
        screen.connect_release(move || {
            if let Some(shared) = weak.upgrade() {
                shared.schedule_next();
            }
        });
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
        shared.tasks.take();
    }
}

async fn answer(shared: Weak<Shared>, mut calls: MessageStream) {
    while let Some(message) = calls.next().await {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Ok(message) = message else {
            continue;
        };
        match message.message_type() {
            zbus::message::Type::MethodCall => shared.call(&message),
            zbus::message::Type::MethodReturn | zbus::message::Type::Error => {
                shared.replied(&message);
            }
            zbus::message::Type::Signal => {}
        }
    }
}

async fn follow_clients(shared: Weak<Shared>, mut owners: zbus::fdo::NameOwnerChangedStream) {
    while let Some(changed) = owners.next().await {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Ok(args) = changed.args() else {
            continue;
        };
        if args.new_owner().is_some() || !args.name().starts_with(':') {
            continue;
        }
        let name = args.name().as_str();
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
    }
}

impl Shared {
    fn call(self: &Rc<Self>, call: &Message) {
        if let Some(answer) = bus::standard(call, PATH, INTROSPECTION) {
            self.outbox.reply(call, answer);
            return;
        }
        let header = call.header();
        let path = header.path().map(zbus::zvariant::ObjectPath::as_str);
        let interface = header.interface().map(zbus::names::InterfaceName::as_str);
        let sender = header.sender().map_or("", |sender| sender.as_str());
        let method = header.member().map_or("", |member| member.as_str());
        let answer = self.dispatch(path, interface, sender, method, call);
        self.outbox.reply(call, answer.map(|()| Return::empty()));
    }

    fn dispatch(
        self: &Rc<Self>,
        path: Option<&str>,
        interface: Option<&str>,
        sender: &str,
        method: &str,
        call: &Message,
    ) -> Result<(), (&'static str, String)> {
        if path != Some(PATH) {
            return Err((
                bus::error::UNKNOWN_OBJECT,
                format!("no object {}", path.unwrap_or("")),
            ));
        }
        if interface != Some(INTERFACE) {
            return Err((
                bus::error::UNKNOWN_INTERFACE,
                format!("no interface {}", interface.unwrap_or("")),
            ));
        }
        let callback_of = |object_path: OwnedObjectPath| Callback {
            name: sender.to_owned(),
            path: object_path.as_str().to_owned(),
        };
        match method {
            "BeginPrompting" => {
                let (object_path,) = bus::args::<(OwnedObjectPath,)>(call)?;
                self.begin(callback_of(object_path))
            }
            "PerformPrompt" => {
                let (object_path, kind, changed, text) =
                    bus::args::<(OwnedObjectPath, String, bus::Properties, String)>(call)?;
                self.perform(&callback_of(object_path), &kind, changed, &text)
            }
            "StopPrompting" => {
                let (object_path,) = bus::args::<(OwnedObjectPath,)>(call)?;
                self.stop(&callback_of(object_path), true);
                Ok(())
            }
            other => Err((bus::error::UNKNOWN_METHOD, format!("no method {other}"))),
        }
    }

    fn replied(self: &Rc<Self>, reply: &Message) {
        let Some(serial) = reply.header().reply_serial() else {
            return;
        };
        let Some(callback) = self.readying.borrow_mut().remove(&serial) else {
            return;
        };
        if reply.message_type() == zbus::message::Type::Error {
            tracing::debug!("{} did not take its prompt", callback.name);
            self.stop(&callback, false);
        }
    }

    fn tell(
        &self,
        callback: &Callback,
        method: &str,
        body: &(impl Serialize + DynamicType),
    ) -> Option<NonZeroU32> {
        let message = Message::method_call(callback.path.as_str(), method)
            .and_then(|builder| builder.destination(callback.name.as_str()))
            .and_then(|builder| builder.interface(CALLBACK))
            .and_then(|builder| builder.with_flags(Flags::NoAutoStart))
            .and_then(|builder| builder.build(body));
        match message {
            Ok(message) => {
                let serial = message.primary_header().serial_num();
                self.outbox.send(message);
                Some(serial)
            }
            Err(error) => {
                tracing::warn!("cannot make {method} for {}: {error}", callback.name);
                None
            }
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
        kind: &str,
        changed: bus::Properties,
        text: &str,
    ) -> Result<(), (&'static str, String)> {
        let kind = match kind {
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
            .receive(text)
            .map_err(|error| (INVALID_ARGS, format!("invalid secret exchange: {error}")))?;
        active.received = true;
        active.ready = false;
        active.idle_timeout = None;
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
        let mut changed = bus::Properties::new();
        if has_choice {
            changed.insert("choice-chosen".to_owned(), bus::owned(choice));
        }
        self.send_ready(callback, reply, secret.as_deref(), &changed);
    }

    fn send_ready(
        self: &Rc<Self>,
        callback: &Callback,
        reply: &str,
        secret: Option<&[u8]>,
        changed: &bus::Properties,
    ) {
        let text = {
            let mut active = self.active.borrow_mut();
            let Some(active) = active
                .as_mut()
                .filter(|active| active.callback == *callback)
            else {
                return;
            };
            let (text, within) = if active.received {
                (active.exchange.send(secret), FOLLOW_UP_WITHIN)
            } else {
                (Ok(active.exchange.begin()), PERFORM_WITHIN)
            };
            active.ready = true;
            active.idle_timeout = Some(self.arm_idle_timeout(callback.clone(), within));
            text
        };
        let Ok(text) = text else {
            self.stop(callback, true);
            return;
        };
        if let Some(serial) = self.tell(callback, "PromptReady", &(reply, changed, text)) {
            self.readying.borrow_mut().insert(serial, callback.clone());
        }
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
        self.readying
            .borrow_mut()
            .retain(|_, readying| readying != callback);
        if tell {
            self.tell(callback, "PromptDone", &());
        }
        if was_active {
            self.screen.release(Asker::Prompter);
            self.schedule_next();
        }
    }

    fn schedule_next(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        meridian_loop::idle(move || {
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
            idle_timeout: None,
        }));
        self.send_ready(&callback, "", None, &bus::Properties::new());
    }

    fn arm_idle_timeout(
        self: &Rc<Self>,
        callback: Callback,
        within: Duration,
    ) -> meridian_loop::Task {
        let weak = Rc::downgrade(self);
        meridian_loop::Task::start(async move {
            meridian_loop::sleep(within).await;
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let still_idle = shared
                .active
                .borrow()
                .as_ref()
                .is_some_and(|active| active.callback == callback && active.ready);
            if still_idle {
                tracing::debug!(
                    "{} did not follow PromptReady within {within:?}",
                    callback.name
                );
                shared.stop(&callback, true);
            }
        })
    }
}
