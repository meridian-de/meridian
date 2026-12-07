//! The Secret Service on the session bus: the service object, a
//! collection object for each keyring and alias, an item object for each
//! item, and the sessions and prompts clients open.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fmt::Write as _,
    rc::Rc,
};

use futures_util::StreamExt;
use meridian_loop::{Task, bus::Outbox};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, MessageStream,
    fdo::DBusProxy,
    message::{self, Message, Type},
    proxy::CacheProperties,
    zvariant::{self, DynamicType, OwnedObjectPath, OwnedValue, Value},
};

use crate::{
    crypto::Sealed,
    keyring::{self, Attributes, Draft, Keyring, KeyringError},
    prompt::{Action, Prompt},
    sessions::{self, Secret, Session, owned},
    store::{self, Store},
};

pub const NAME: &str = "org.freedesktop.secrets";
pub const ROOT: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const SESSION: &str = "org.freedesktop.Secret.Session";
pub const PROMPT: &str = "org.freedesktop.Secret.Prompt";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const PEER: &str = "org.freedesktop.DBus.Peer";

const IS_LOCKED: &str = "org.freedesktop.Secret.Error.IsLocked";
const NO_SESSION: &str = "org.freedesktop.Secret.Error.NoSession";
const NO_SUCH_OBJECT: &str = "org.freedesktop.Secret.Error.NoSuchObject";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const NOT_SUPPORTED: &str = "org.freedesktop.DBus.Error.NotSupported";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const LIMITS_EXCEEDED: &str = "org.freedesktop.DBus.Error.LimitsExceeded";
pub const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";
const UNKNOWN_INTERFACE: &str = "org.freedesktop.DBus.Error.UnknownInterface";
pub const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// The collection that lives in memory only, and its alias.
pub const SESSION_ID: &str = "session";
pub const DEFAULT_ALIAS: &str = "default";
pub const LOGIN_ID: &str = "login";

const MAX_SESSIONS: usize = 64;
const MAX_PROMPTS: usize = 16;
const MAX_PENDING_CALLS: usize = 64;
/// Attribute tagging items owned by a sandboxed app on `org.freedesktop.secrets`.
pub const APP_ATTRIBUTE: &str = "org.meridian.app_id";

/// Who made a D-Bus call to the keyring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// An unsandboxed program of the user's session.
    Session,
    /// A sandboxed app with its verified app id, or none when unidentifiable.
    App(Option<String>),
}

impl Caller {
    pub fn is_session(&self) -> bool {
        matches!(self, Self::Session)
    }

    fn sandbox_app(&self) -> Result<Option<&str>, Refusal> {
        match self {
            Self::Session => Ok(None),
            Self::App(Some(app_id)) => Ok(Some(app_id.as_str())),
            Self::App(None) => Err(Refusal::new(
                ACCESS_DENIED,
                "sandboxed application has no verified app id".to_owned(),
            )),
        }
    }
}

const INTROSPECTION: &str = r#"<node>
<interface name="org.freedesktop.Secret.Service">
  <property name="Collections" type="ao" access="read"/>
  <method name="OpenSession">
    <arg name="algorithm" type="s" direction="in"/><arg name="input" type="v" direction="in"/>
    <arg name="output" type="v" direction="out"/><arg name="result" type="o" direction="out"/>
  </method>
  <method name="CreateCollection">
    <arg name="properties" type="a{sv}" direction="in"/><arg name="alias" type="s" direction="in"/>
    <arg name="collection" type="o" direction="out"/><arg name="prompt" type="o" direction="out"/>
  </method>
  <method name="SearchItems">
    <arg name="attributes" type="a{ss}" direction="in"/>
    <arg name="unlocked" type="ao" direction="out"/><arg name="locked" type="ao" direction="out"/>
  </method>
  <method name="Unlock">
    <arg name="objects" type="ao" direction="in"/>
    <arg name="unlocked" type="ao" direction="out"/><arg name="prompt" type="o" direction="out"/>
  </method>
  <method name="Lock">
    <arg name="objects" type="ao" direction="in"/>
    <arg name="locked" type="ao" direction="out"/><arg name="Prompt" type="o" direction="out"/>
  </method>
  <method name="LockService"/>
  <method name="ChangeLock">
    <arg name="collection" type="o" direction="in"/><arg name="prompt" type="o" direction="out"/>
  </method>
  <method name="GetSecrets">
    <arg name="items" type="ao" direction="in"/><arg name="session" type="o" direction="in"/>
    <arg name="secrets" type="a{o(oayays)}" direction="out"/>
  </method>
  <method name="ReadAlias">
    <arg name="name" type="s" direction="in"/><arg name="collection" type="o" direction="out"/>
  </method>
  <method name="SetAlias">
    <arg name="name" type="s" direction="in"/><arg name="collection" type="o" direction="in"/>
  </method>
  <signal name="CollectionCreated"><arg name="collection" type="o"/></signal>
  <signal name="CollectionDeleted"><arg name="collection" type="o"/></signal>
  <signal name="CollectionChanged"><arg name="collection" type="o"/></signal>
</interface>
<interface name="org.freedesktop.Secret.Collection">
  <property name="Items" type="ao" access="read"/>
  <property name="Label" type="s" access="readwrite"/>
  <property name="Locked" type="b" access="read"/>
  <property name="Created" type="t" access="read"/>
  <property name="Modified" type="t" access="read"/>
  <method name="Delete"><arg name="prompt" type="o" direction="out"/></method>
  <method name="SearchItems">
    <arg name="attributes" type="a{ss}" direction="in"/><arg name="results" type="ao" direction="out"/>
  </method>
  <method name="CreateItem">
    <arg name="properties" type="a{sv}" direction="in"/><arg name="secret" type="(oayays)" direction="in"/>
    <arg name="replace" type="b" direction="in"/>
    <arg name="item" type="o" direction="out"/><arg name="prompt" type="o" direction="out"/>
  </method>
  <signal name="ItemCreated"><arg name="item" type="o"/></signal>
  <signal name="ItemDeleted"><arg name="item" type="o"/></signal>
  <signal name="ItemChanged"><arg name="item" type="o"/></signal>
</interface>
<interface name="org.freedesktop.Secret.Item">
  <property name="Locked" type="b" access="read"/>
  <property name="Attributes" type="a{ss}" access="readwrite"/>
  <property name="Label" type="s" access="readwrite"/>
  <property name="Type" type="s" access="readwrite"/>
  <property name="Created" type="t" access="read"/>
  <property name="Modified" type="t" access="read"/>
  <method name="Delete"><arg name="Prompt" type="o" direction="out"/></method>
  <method name="GetSecret">
    <arg name="session" type="o" direction="in"/><arg name="secret" type="(oayays)" direction="out"/>
  </method>
  <method name="SetSecret"><arg name="secret" type="(oayays)" direction="in"/></method>
</interface>
<interface name="org.freedesktop.Secret.Session">
  <method name="Close"/>
</interface>
<interface name="org.freedesktop.Secret.Prompt">
  <method name="Prompt"><arg name="window_id" type="s" direction="in"/></method>
  <method name="Dismiss"/>
  <signal name="Completed"><arg name="dismissed" type="b"/><arg name="result" type="v"/></signal>
</interface>
</node>"#;
const STANDARD_INTERFACES: &str = r#"<interface name="org.freedesktop.DBus.Properties">
  <method name="Get">
    <arg name="interface" type="s" direction="in"/><arg name="name" type="s" direction="in"/>
    <arg name="value" type="v" direction="out"/>
  </method>
  <method name="GetAll">
    <arg name="interface" type="s" direction="in"/>
    <arg name="properties" type="a{sv}" direction="out"/>
  </method>
  <method name="Set">
    <arg name="interface" type="s" direction="in"/><arg name="name" type="s" direction="in"/>
    <arg name="value" type="v" direction="in"/>
  </method>
  <signal name="PropertiesChanged">
    <arg name="interface" type="s"/><arg name="changed" type="a{sv}"/>
    <arg name="invalidated" type="as"/>
  </signal>
</interface>
<interface name="org.freedesktop.DBus.Introspectable">
  <method name="Introspect"><arg name="xml" type="s" direction="out"/></method>
</interface>
<interface name="org.freedesktop.DBus.Peer">
  <method name="Ping"/>
  <method name="GetMachineId"><arg name="id" type="s" direction="out"/></method>
</interface>
"#;

/// Why a keyring or an alias was not made, changed or saved.
#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    #[error("the session alias cannot be changed")]
    SessionAlias,
    #[error("cannot save the aliases: {0}")]
    Aliases(#[source] std::io::Error),
    #[error("the keyring could not be saved: {0}")]
    Save(#[source] std::io::Error),
    #[error("cannot put the old keyring aside: {0}")]
    SetAside(#[source] std::io::Error),
    #[error("the key derivation did not finish")]
    Derivation,
    #[error("the keyring {0} is locked")]
    Locked(String),
    #[error("the keyring {0} is gone")]
    Gone(String),
    #[error("there is no login password to start over with")]
    NoLoginPassword,
    #[error(transparent)]
    Keyring(#[from] KeyringError),
    #[error(transparent)]
    Format(#[from] crate::format::FormatError),
}

/// An object a path names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Collection(String),
    Item(String, u32),
}

/// An object another part of the daemon puts on the bus: its interface,
/// how it introspects, and what answers its calls.
pub struct Other {
    pub interface: &'static str,
    pub introspection: &'static str,
    pub answer: Rc<dyn Fn(&Call<'_>) -> Answer>,
}

/// A method call, as the daemon is handed it.
pub struct Call<'a> {
    pub sender: &'a str,
    pub caller: &'a Caller,
    pub path: &'a str,
    pub member: &'a str,
    pub message: &'a Message,
}

impl Call<'_> {
    /// The call's arguments, as `T`.
    pub fn args<T: DeserializeOwned + zvariant::Type>(&self) -> Result<T, Refusal> {
        self.message.body().deserialize::<T>().map_err(|_| {
            Refusal::new(
                INVALID_ARGS,
                format!(
                    "{} is not {}",
                    self.message.body().signature(),
                    T::SIGNATURE
                ),
            )
        })
    }
}

/// The objects come and go with keyrings, items, sessions and prompts,
/// and are not registered one by one: every method call is read on the
/// loop's thread and answered by the daemon, which looks up what its path
/// names, as do the standard interfaces every object has. Replies and
/// signals go out in the order they are made.
pub struct Daemon {
    pub bus: Connection,
    pub outbox: Outbox,
    pub store: Store,
    pub keyrings: RefCell<Vec<Keyring>>,
    aliases: RefCell<Vec<(String, String)>>,
    sessions: RefCell<Vec<Session>>,
    pub prompts: RefCell<Vec<Rc<Prompt>>>,
    next: Cell<u64>,
    exported: RefCell<BTreeMap<String, &'static str>>,
    others: RefCell<BTreeMap<String, Other>>,
    tasks: RefCell<Vec<Task>>,
    /// The password the login gave that did not unlock the login keyring:
    /// its password was changed elsewhere, and the old one is asked for to
    /// wrap it again with this.
    pub login_password: RefCell<Option<crate::sys::Locked>>,
    /// Wrong passwords in a row, by keyring, for backing off.
    pub failures: RefCell<HashMap<String, u32>>,
    callers: RefCell<HashMap<String, Caller>>,
    looking_up: RefCell<meridian_desktop::access::Lookups>,
    pending: RefCell<HashMap<String, VecDeque<Message>>>,
}

impl Daemon {
    pub fn start(bus: Connection, store: Store) -> Rc<Self> {
        let mut keyrings = store.load();
        keyrings.push(Keyring::session());
        let mut aliases = store.aliases();
        aliases.retain(|(name, _)| name != SESSION_ID);
        if !aliases.iter().any(|(name, _)| name == DEFAULT_ALIAS)
            && keyrings.iter().any(|keyring| keyring.id() == LOGIN_ID)
        {
            aliases.push((DEFAULT_ALIAS.to_owned(), LOGIN_ID.to_owned()));
        }
        // Read from now on, so that no call made once the name is taken
        // is missed.
        let calls = MessageStream::from(&bus);
        let daemon = Rc::new(Self {
            outbox: Outbox::new(&bus),
            bus,
            store,
            keyrings: RefCell::new(keyrings),
            aliases: RefCell::new(aliases),
            sessions: RefCell::default(),
            prompts: RefCell::default(),
            next: Cell::new(1),
            exported: RefCell::default(),
            others: RefCell::default(),
            tasks: RefCell::default(),
            login_password: RefCell::default(),
            failures: RefCell::default(),
            callers: RefCell::default(),
            looking_up: RefCell::default(),
            pending: RefCell::default(),
        });
        daemon.sync_objects();
        let weak = Rc::downgrade(&daemon);
        let answering = Task::start(async move {
            let mut calls = calls;
            while let Some(message) = calls.next().await {
                let Some(daemon) = weak.upgrade() else {
                    return;
                };
                if let Ok(message) = message {
                    daemon.dispatch(&message);
                }
            }
        });
        daemon.tasks.borrow_mut().push(answering);
        daemon.follow_clients();
        daemon
    }

    /// Puts another part's object at `path`.
    pub fn put_object(&self, path: &str, object: Other) {
        self.others.borrow_mut().insert(path.to_owned(), object);
    }

    pub fn take_object(&self, path: &str) {
        self.others.borrow_mut().remove(path);
    }

    fn interface_at(&self, path: &str) -> Option<&'static str> {
        if path == ROOT {
            return Some(SERVICE);
        }
        if let Some(interface) = self.exported.borrow().get(path) {
            return Some(interface);
        }
        if self
            .sessions
            .borrow()
            .iter()
            .any(|session| session.path == path)
        {
            return Some(SESSION);
        }
        if self
            .prompts
            .borrow()
            .iter()
            .any(|prompt| prompt.path == path)
        {
            return Some(PROMPT);
        }
        self.others.borrow().get(path).map(|other| other.interface)
    }

    /// Puts a collection object on the bus for each keyring and alias and
    /// an item object for each item, and takes down those that went.
    pub fn sync_objects(self: &Rc<Self>) {
        let mut wanted: BTreeMap<String, &'static str> = BTreeMap::new();
        for keyring in self.keyrings.borrow().iter() {
            for id in keyring.item_ids() {
                wanted.insert(item_path(keyring.id(), id), ITEM);
            }
            wanted.insert(collection_path(keyring.id()), COLLECTION);
        }
        for (name, _) in self.aliases.borrow().iter() {
            wanted.insert(alias_path(name), COLLECTION);
        }
        wanted.insert(alias_path(SESSION_ID), COLLECTION);
        self.exported.replace(wanted);
    }

    pub fn fresh_number(&self) -> u64 {
        let number = self.next.get();
        self.next.set(number + 1);
        number
    }

    /// The keyring an alias stands for.
    pub fn alias(&self, name: &str) -> Option<String> {
        if name == SESSION_ID {
            return Some(SESSION_ID.to_owned());
        }
        self.aliases
            .borrow()
            .iter()
            .find(|(alias, _)| alias == name)
            .map(|(_, id)| id.clone())
            .filter(|id| self.has_keyring(id))
    }

    pub fn set_alias(self: &Rc<Self>, name: &str, id: Option<&str>) -> Result<(), ChangeError> {
        if name == SESSION_ID {
            return Err(ChangeError::SessionAlias);
        }
        {
            let mut aliases = self.aliases.borrow_mut();
            let mut updated = aliases.clone();
            updated.retain(|(alias, _)| alias != name);
            if let Some(id) = id {
                updated.push((name.to_owned(), id.to_owned()));
            }
            self.store
                .save_aliases(&updated)
                .map_err(ChangeError::Aliases)?;
            *aliases = updated;
        }
        self.sync_objects();
        Ok(())
    }

    pub fn has_keyring(&self, id: &str) -> bool {
        self.keyrings
            .borrow()
            .iter()
            .any(|keyring| keyring.id() == id)
    }

    pub fn with_keyring<T>(&self, id: &str, read: impl FnOnce(&Keyring) -> T) -> Option<T> {
        self.keyrings
            .borrow()
            .iter()
            .find(|keyring| keyring.id() == id)
            .map(read)
    }

    pub fn with_keyring_mut<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Keyring) -> T,
    ) -> Option<T> {
        self.keyrings
            .borrow_mut()
            .iter_mut()
            .find(|keyring| keyring.id() == id)
            .map(change)
    }

    /// What `path` names, aliases followed.
    pub fn resolve(&self, path: &str) -> Option<Target> {
        let (id, rest) = if let Some(rest) = path.strip_prefix(&format!("{ROOT}/collection/")) {
            let (id, rest) = rest
                .split_once('/')
                .map_or((rest, None), |(id, item)| (id, Some(item)));
            (id.to_owned(), rest)
        } else if let Some(rest) = path.strip_prefix(&format!("{ROOT}/aliases/")) {
            let (name, rest) = rest
                .split_once('/')
                .map_or((rest, None), |(name, item)| (name, Some(item)));
            (self.alias(name)?, rest)
        } else {
            return None;
        };
        match rest {
            None => self.has_keyring(&id).then_some(Target::Collection(id)),
            Some(item) => {
                let number: u32 = item.parse().ok()?;
                self.with_keyring(&id, |keyring| keyring.item_ids().contains(&number))?
                    .then_some(Target::Item(id, number))
            }
        }
    }

    /// Saves a keyring after a change, saying so when it fails.
    pub fn save(&self, id: &str) -> Result<(), ChangeError> {
        let keyrings = self.keyrings.borrow();
        let Some(keyring) = keyrings.iter().find(|keyring| keyring.id() == id) else {
            return Ok(());
        };
        self.store.save(keyring).map_err(|error| {
            tracing::warn!("cannot save the keyring {id}: {error}");
            ChangeError::Save(error)
        })
    }

    /// Mutates keyring `id` and saves it, restoring its previous state if saving fails.
    pub fn mutate_and_save<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Keyring) -> Result<T, KeyringError>,
    ) -> Result<T, ChangeError> {
        let mut keyrings = self.keyrings.borrow_mut();
        let keyring = keyrings
            .iter_mut()
            .find(|keyring| keyring.id() == id)
            .ok_or_else(|| ChangeError::Gone(id.to_owned()))?;
        let before = keyring.file().and_then(|_| keyring.snapshot());
        let outcome = change(keyring)?;
        if let Err(error) = self.store.save(keyring) {
            tracing::warn!("cannot save the keyring {id}: {error}");
            if let Some(before) = before {
                keyring.restore(before);
            }
            return Err(ChangeError::Save(error));
        }
        Ok(outcome)
    }

    pub fn emit<B: Serialize + DynamicType>(
        &self,
        path: &str,
        interface: &str,
        signal: &str,
        arguments: &B,
    ) {
        self.outbox.signal(path, interface, signal, arguments);
    }

    /// Tells clients a collection's properties changed, at its own path
    /// and each alias's.
    pub fn collection_changed(&self, id: &str) {
        let paths = self.collection_paths(id);
        let changed: HashMap<&str, Value<'static>> = self
            .with_keyring(id, |keyring| {
                HashMap::from([
                    ("Locked", Value::from(keyring.is_locked())),
                    ("Label", Value::from(keyring.label().to_owned())),
                    ("Modified", Value::from(keyring.modified())),
                    (
                        "Items",
                        Value::from(object_paths(
                            keyring
                                .item_ids()
                                .into_iter()
                                .map(|number| item_path(id, number)),
                        )),
                    ),
                ])
            })
            .unwrap_or_default();
        for path in &paths {
            self.outbox.properties_changed(path, COLLECTION, &changed);
        }
        self.emit(
            ROOT,
            SERVICE,
            "CollectionChanged",
            &(object_path(&paths[0]),),
        );
    }

    pub fn collections_changed(&self) {
        let changed = HashMap::from([("Collections", Value::from(self.collections()))]);
        self.outbox.properties_changed(ROOT, SERVICE, &changed);
    }

    fn collections(&self) -> Vec<OwnedObjectPath> {
        object_paths(
            self.keyrings
                .borrow()
                .iter()
                .map(|keyring| collection_path(keyring.id())),
        )
    }

    fn collection_paths(&self, id: &str) -> Vec<String> {
        let mut paths = vec![collection_path(id)];
        paths.extend(
            self.aliases
                .borrow()
                .iter()
                .filter(|(_, target)| target == id)
                .map(|(name, _)| alias_path(name)),
        );
        if id == SESSION_ID {
            paths.push(alias_path(SESSION_ID));
        }
        paths
    }

    fn dispatch(self: &Rc<Self>, message: &Message) {
        let header = message.header();
        if header.message_type() != Type::MethodCall {
            return;
        }
        let sender = header.sender().map_or("", |sender| sender.as_str());
        if sender.is_empty() {
            self.dispatch_as(message, &Caller::App(None));
            return;
        }
        if let Some(caller) = self.callers.borrow().get(sender).cloned() {
            self.dispatch_as(message, &caller);
            return;
        }
        let start_lookup = {
            let mut pending = self.pending.borrow_mut();
            let queue = pending.entry(sender.to_owned()).or_default();
            if queue.len() >= MAX_PENDING_CALLS {
                self.reply_error(
                    &header,
                    &Refusal::new(
                        LIMITS_EXCEEDED,
                        format!("{sender} has {MAX_PENDING_CALLS} calls waiting"),
                    ),
                );
                return;
            }
            let first = queue.is_empty();
            queue.push_back(message.clone());
            first
        };
        if start_lookup {
            self.lookup_caller(sender.to_owned());
        }
    }

    fn lookup_caller(self: &Rc<Self>, sender: String) {
        self.looking_up.borrow_mut().start(&sender);
        let weak = Rc::downgrade(self);
        let bus = self.bus.clone();
        meridian_loop::spawn(async move {
            let caller = identify_caller(&bus, &sender).await;
            let Some(daemon) = weak.upgrade() else {
                return;
            };
            if !daemon.looking_up.borrow_mut().end(&sender) {
                daemon.pending.borrow_mut().remove(&sender);
                return;
            }
            daemon
                .callers
                .borrow_mut()
                .insert(sender.clone(), caller.clone());
            let queued = daemon.pending.borrow_mut().remove(&sender);
            if let Some(queued) = queued {
                for message in queued {
                    daemon.dispatch_as(&message, &caller);
                }
            }
        });
    }

    fn reply_error(&self, header: &message::Header<'_>, refusal: &Refusal) {
        if header
            .primary()
            .flags()
            .contains(message::Flags::NoReplyExpected)
        {
            return;
        }
        if let Ok(reply) = Message::error(header, refusal.name)
            .and_then(|builder| builder.build(&(&refusal.message,)))
        {
            self.outbox.send(reply);
        }
    }

    fn dispatch_as(self: &Rc<Self>, message: &Message, caller: &Caller) {
        let header = message.header();
        let (Some(path), Some(member)) = (header.path(), header.member()) else {
            return;
        };
        let interface = header
            .interface()
            .map_or("", |interface| interface.as_str());
        let call = Call {
            sender: header.sender().map_or("", |sender| sender.as_str()),
            caller,
            path: path.as_str(),
            member: member.as_str(),
            message,
        };
        // A panic answering a call would end the daemon; the client gets
        // an error instead.
        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.answer(interface, &call)
        }))
        .unwrap_or_else(|_| {
            Err(Refusal::new(
                FAILED,
                format!("{interface}.{member} failed in the keyring"),
            ))
        });
        reply_to(&self.outbox, message, answer);
    }

    fn answer(self: &Rc<Self>, interface: &str, call: &Call<'_>) -> Answer {
        match interface {
            PEER => peer(call.member),
            INTROSPECTABLE if call.member == "Introspect" => {
                Ok(Return::with((self.introspect(call.path),)))
            }
            PROPERTIES => self.properties_call(call),
            _ => {
                let at = self.interface_at(call.path).ok_or_else(|| {
                    Refusal::new(UNKNOWN_OBJECT, format!("no object {}", call.path))
                })?;
                if !interface.is_empty() && interface != at {
                    return Err(Refusal::new(
                        UNKNOWN_INTERFACE,
                        format!("no interface {interface} at {}", call.path),
                    ));
                }
                match at {
                    SERVICE => self.service_call(call),
                    COLLECTION => self.collection_call(call),
                    ITEM => self.item_call(call),
                    SESSION => self.session_call(call),
                    PROMPT => self.prompt_call(call),
                    _ => {
                        let answer = self
                            .others
                            .borrow()
                            .get(call.path)
                            .map(|other| Rc::clone(&other.answer));
                        answer.map_or_else(|| Err(no_such_object(call.path)), |answer| answer(call))
                    }
                }
            }
        }
    }

    fn properties_call(self: &Rc<Self>, call: &Call<'_>) -> Answer {
        let app_id = call.caller.sandbox_app()?;
        if let Some(app_id) = app_id
            && let Some(Target::Item(id, number)) = self.resolve(call.path)
            && !self.item_owned_by(&id, number, app_id)
        {
            return Err(access_denied());
        }
        let names = |interface: &str| {
            let names = property_names(interface);
            if self.interface_at(call.path) == Some(interface) && !names.is_empty() {
                Ok(names)
            } else {
                Err(Refusal::new(
                    INVALID_ARGS,
                    format!("no interface {interface} with properties at {}", call.path),
                ))
            }
        };
        match call.member {
            "Get" => {
                let (interface, name) = call.args::<(String, String)>()?;
                if !names(&interface)?.contains(&name.as_str()) {
                    return Err(Refusal::new(INVALID_ARGS, format!("no property {name}")));
                }
                Ok(Return::with((
                    self.property_or_empty(call.path, &interface, &name, app_id),
                )))
            }
            "GetAll" => {
                let (interface,) = call.args::<(String,)>()?;
                let all: HashMap<&str, OwnedValue> = names(&interface)?
                    .iter()
                    .map(|&name| {
                        (
                            name,
                            self.property_or_empty(call.path, &interface, name, app_id),
                        )
                    })
                    .collect();
                Ok(Return::with((all,)))
            }
            "Set" => {
                let (interface, name, value) = call.args::<(String, String, OwnedValue)>()?;
                names(&interface)?;
                if app_id.is_some() && interface == COLLECTION {
                    return Err(access_denied());
                }
                self.set_property(call.path, &interface, &name, &value, app_id)?;
                Ok(Return::empty())
            }
            member => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {member}"))),
        }
    }

    fn property_or_empty(
        &self,
        path: &str,
        interface: &str,
        name: &str,
        app_id: Option<&str>,
    ) -> OwnedValue {
        self.property(path, interface, name, app_id)
            .unwrap_or_else(|| empty_property(interface, name))
    }

    fn item_owned_by(&self, id: &str, number: u32, app_id: &str) -> bool {
        self.with_keyring(id, |keyring| {
            keyring.item_matches(number, APP_ATTRIBUTE, app_id)
        })
        .unwrap_or(false)
    }

    fn introspect(&self, path: &str) -> String {
        let mut xml = String::from(
            "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\"\n\
             \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>\n",
        );
        if let Some(interface) = self.interface_at(path) {
            xml.push_str(STANDARD_INTERFACES);
            let own = self
                .others
                .borrow()
                .get(path)
                .map(|other| other.introspection)
                .or_else(|| interface_xml(INTROSPECTION, interface));
            if let Some(own) = own {
                xml.push_str(own);
                xml.push('\n');
            }
        }
        for child in self.children(path) {
            let _ = writeln!(xml, "<node name=\"{child}\"/>");
        }
        xml.push_str("</node>\n");
        xml
    }

    fn children(&self, path: &str) -> BTreeSet<String> {
        let mut paths = vec![ROOT.to_owned()];
        paths.extend(self.exported.borrow().keys().cloned());
        paths.extend(
            self.sessions
                .borrow()
                .iter()
                .map(|session| session.path.clone()),
        );
        paths.extend(
            self.prompts
                .borrow()
                .iter()
                .map(|prompt| prompt.path.clone()),
        );
        paths.extend(self.others.borrow().keys().cloned());
        let prefix = if path == "/" {
            "/".to_owned()
        } else {
            format!("{path}/")
        };
        paths
            .iter()
            .filter_map(|known| known.strip_prefix(&prefix))
            .filter_map(|rest| rest.split('/').next())
            .filter(|name| !name.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    }

    fn service_call(self: &Rc<Self>, call: &Call<'_>) -> Answer {
        let sender = call.sender;
        let app_id = call.caller.sandbox_app()?;
        match call.member {
            "OpenSession" => {
                let (algorithm, input) = call.args::<(String, OwnedValue)>()?;
                self.open_session(sender, &algorithm, &input)
            }
            "CreateCollection" => {
                if app_id.is_some() {
                    return Err(access_denied());
                }
                let (properties, alias) = call.args::<(HashMap<String, OwnedValue>, String)>()?;
                let label = text_property(&properties, &format!("{COLLECTION}.Label"));
                self.create_collection(sender, label, alias)
            }
            "SearchItems" => {
                let (mut attributes,) = call.args::<(Attributes,)>()?;
                if let Some(app_id) = app_id {
                    attributes.insert(APP_ATTRIBUTE.to_owned(), app_id.to_owned());
                }
                Ok(Return::with(self.search_all(&attributes)))
            }
            "Unlock" => {
                let (objects,) = call.args::<(Vec<OwnedObjectPath>,)>()?;
                let objects: Vec<String> = objects
                    .iter()
                    .map(|path| path.as_str().to_owned())
                    .filter(|path| match (app_id, self.resolve(path)) {
                        (Some(app_id), Some(Target::Item(id, number))) => {
                            self.item_owned_by(&id, number, app_id)
                        }
                        _ => true,
                    })
                    .collect();
                self.unlock(sender, objects)
            }
            "Lock" => {
                if app_id.is_some() {
                    return Err(access_denied());
                }
                let (objects,) = call.args::<(Vec<OwnedObjectPath>,)>()?;
                Ok(Return::with(self.lock_objects(&objects)))
            }
            "LockService" => {
                if app_id.is_some() {
                    return Err(access_denied());
                }
                let ids: Vec<String> = self
                    .keyrings
                    .borrow()
                    .iter()
                    .map(|keyring| keyring.id().to_owned())
                    .collect();
                for id in ids {
                    self.lock_keyring(&id);
                }
                Ok(Return::empty())
            }
            "ChangeLock" => {
                if app_id.is_some() {
                    return Err(access_denied());
                }
                let (collection,) = call.args::<(OwnedObjectPath,)>()?;
                match self.resolve(collection.as_str()) {
                    Some(Target::Collection(id)) if id != SESSION_ID => {
                        let prompt = self.new_prompt(sender, Action::ChangePassword { id })?;
                        Ok(Return::with((object_path(&prompt),)))
                    }
                    _ => Err(no_such_object(collection.as_str())),
                }
            }
            "GetSecrets" => {
                let (items, session) = call.args::<(Vec<OwnedObjectPath>, OwnedObjectPath)>()?;
                self.get_secrets(sender, app_id, &items, session.as_str())
            }
            "ReadAlias" => {
                let (name,) = call.args::<(String,)>()?;
                let path = self
                    .alias(&name)
                    .map_or_else(|| "/".to_owned(), |id| collection_path(&id));
                Ok(Return::with((object_path(&path),)))
            }
            "SetAlias" => {
                if app_id.is_some() {
                    return Err(access_denied());
                }
                let (name, collection) = call.args::<(String, OwnedObjectPath)>()?;
                self.set_alias_call(&name, collection.as_str())
            }
            method => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {method}"))),
        }
    }

    fn search_all(&self, attributes: &Attributes) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let (mut unlocked, mut locked) = (Vec::new(), Vec::new());
        for keyring in self.keyrings.borrow().iter() {
            let found = keyring
                .search(attributes)
                .into_iter()
                .map(|number| item_path(keyring.id(), number));
            if keyring.is_locked() {
                locked.extend(found);
            } else {
                unlocked.extend(found);
            }
        }
        (object_paths(unlocked), object_paths(locked))
    }

    fn lock_objects(
        self: &Rc<Self>,
        objects: &[OwnedObjectPath],
    ) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        let mut locked = Vec::new();
        for path in objects {
            let Some(Target::Collection(id) | Target::Item(id, _)) = self.resolve(path.as_str())
            else {
                continue;
            };
            if self.lock_keyring(&id) {
                locked.push(path.as_str().to_owned());
            }
        }
        (object_paths(locked), object_path("/"))
    }

    fn get_secrets(
        &self,
        sender: &str,
        app_id: Option<&str>,
        items: &[OwnedObjectPath],
        session: &str,
    ) -> Answer {
        let sessions = self.sessions.borrow();
        let session = own_session(&sessions, sender, session)?;
        let mut secrets: HashMap<OwnedObjectPath, Secret> = HashMap::new();
        for path in items {
            if let Some(Target::Item(id, number)) = self.resolve(path.as_str())
                && app_id.is_none_or(|app| self.item_owned_by(&id, number, app))
                && let Some(Some(secret)) = self.with_keyring(&id, |keyring| {
                    keyring
                        .item(number)
                        .map(|item| session.encode(&item.secret.reveal(), &item.content_type))
                })
            {
                secrets.insert(path.clone(), secret);
            }
        }
        Ok(Return::with((secrets,)))
    }

    fn set_alias_call(self: &Rc<Self>, name: &str, collection: &str) -> Answer {
        if !store::is_alias(name) {
            return Err(Refusal::new(
                INVALID_ARGS,
                format!("{name:?} is not an alias name"),
            ));
        }
        let id = match collection {
            "/" => None,
            path => match self.resolve(path) {
                Some(Target::Collection(id)) if id != SESSION_ID => Some(id),
                _ => return Err(no_such_object(path)),
            },
        };
        self.set_alias(name, id.as_deref())
            .map_err(|error| Refusal::new(FAILED, error.to_string()))?;
        Ok(Return::empty())
    }

    fn open_session(self: &Rc<Self>, sender: &str, algorithm: &str, input: &Value<'_>) -> Answer {
        let open = self
            .sessions
            .borrow()
            .iter()
            .filter(|session| session.sender == sender)
            .count();
        if open >= MAX_SESSIONS {
            return Err(Refusal::new(
                LIMITS_EXCEEDED,
                format!("{sender} has {MAX_SESSIONS} sessions open"),
            ));
        }
        let path = format!("{ROOT}/session/s{}", self.fresh_number());
        let (session, output) = Session::open(sender.to_owned(), path.clone(), algorithm, input)
            .map_err(|error| match error {
                sessions::SessionError::Algorithm(_) => {
                    Refusal::new(NOT_SUPPORTED, error.to_string())
                }
                _ => Refusal::new(INVALID_ARGS, error.to_string()),
            })?;
        self.sessions.borrow_mut().push(session);
        Ok(Return::with((output, object_path(&path))))
    }

    fn create_collection(self: &Rc<Self>, sender: &str, label: String, alias: String) -> Answer {
        if !alias.is_empty() {
            if !store::is_alias(&alias) {
                return Err(Refusal::new(
                    INVALID_ARGS,
                    format!("{alias:?} is not an alias name"),
                ));
            }
            if let Some(id) = self.alias(&alias) {
                return Ok(Return::with((
                    object_path(&collection_path(&id)),
                    object_path("/"),
                )));
            }
            // The default keyring is the login keyring; one already there
            // only needed the alias back.
            if alias == DEFAULT_ALIAS && self.has_keyring(LOGIN_ID) {
                self.set_alias(DEFAULT_ALIAS, Some(LOGIN_ID))
                    .map_err(|error| Refusal::new(FAILED, error.to_string()))?;
                return Ok(Return::with((
                    object_path(&collection_path(LOGIN_ID)),
                    object_path("/"),
                )));
            }
        }
        keyring::check_label(&label)
            .map_err(|error| Refusal::new(INVALID_ARGS, error.to_string()))?;
        let prompt = self.new_prompt(sender, Action::Create { label, alias })?;
        Ok(Return::with((object_path("/"), object_path(&prompt))))
    }

    fn unlock(self: &Rc<Self>, sender: &str, objects: Vec<String>) -> Answer {
        let mut unlocked = Vec::new();
        let mut waiting = Vec::new();
        let mut keyrings: Vec<String> = Vec::new();
        for path in objects {
            let Some(Target::Collection(id) | Target::Item(id, _)) = self.resolve(&path) else {
                continue;
            };
            let (locked, broken) = self
                .with_keyring(&id, |keyring| (keyring.is_locked(), keyring.is_broken()))
                .unwrap_or((true, true));
            if !locked {
                unlocked.push(path);
            } else if !broken {
                if !keyrings.contains(&id) {
                    keyrings.push(id);
                }
                waiting.push(path);
            }
        }
        let prompt = if keyrings.is_empty() {
            "/".to_owned()
        } else {
            self.new_prompt(
                sender,
                Action::Unlock {
                    ids: keyrings,
                    objects: waiting,
                },
            )?
        };
        Ok(Return::with((object_paths(unlocked), object_path(&prompt))))
    }

    /// Locks a keyring with a file; the session keyring has no password to
    /// open it again with, so it stays open.
    pub fn lock_keyring(self: &Rc<Self>, id: &str) -> bool {
        if id == SESSION_ID {
            return false;
        }
        let changed = self
            .with_keyring_mut(id, |keyring| {
                let was = keyring.is_locked();
                keyring.lock();
                !was
            })
            .unwrap_or(false);
        if changed {
            self.sync_objects();
            self.collection_changed(id);
        }
        self.with_keyring(id, Keyring::is_locked).unwrap_or(false)
    }

    fn collection_call(self: &Rc<Self>, call: &Call<'_>) -> Answer {
        let app_id = call.caller.sandbox_app()?;
        let path = call.path;
        let Some(Target::Collection(id)) = self.resolve(path) else {
            return Err(no_such_object(path));
        };
        match call.member {
            "Delete" => {
                if app_id.is_some() {
                    return Err(access_denied());
                }
                if id == SESSION_ID {
                    return Err(Refusal::new(
                        NOT_SUPPORTED,
                        "the session collection cannot be deleted".to_owned(),
                    ));
                }
                // Only whoever has its password deletes it, and what they
                // delete is kept aside, as a client may delete it by mistake.
                if self.with_keyring(&id, Keyring::is_locked).unwrap_or(true) {
                    return Err(Refusal::new(IS_LOCKED, format!("{path} is locked")));
                }
                let paths = self.collection_paths(&id);
                let removed = {
                    let mut keyrings = self.keyrings.borrow_mut();
                    let at = keyrings.iter().position(|keyring| keyring.id() == id);
                    at.map(|at| keyrings.remove(at))
                };
                if let Some(keyring) = removed {
                    match self.store.set_aside(&keyring) {
                        Ok(aside) => tracing::info!("{id} deleted, kept as {}", aside.display()),
                        Err(error) => {
                            self.keyrings.borrow_mut().push(keyring);
                            return Err(Refusal::new(
                                FAILED,
                                format!("the keyring could not be deleted: {error}"),
                            ));
                        }
                    }
                }
                let names: Vec<String> = self
                    .aliases
                    .borrow()
                    .iter()
                    .filter(|(_, target)| *target == id)
                    .map(|(name, _)| name.clone())
                    .collect();
                for name in names {
                    let _ = self.set_alias(&name, None);
                }
                self.sync_objects();
                self.emit(
                    ROOT,
                    SERVICE,
                    "CollectionDeleted",
                    &(object_path(&paths[0]),),
                );
                self.collections_changed();
                Ok(Return::with((object_path("/"),)))
            }
            "SearchItems" => {
                let (mut attributes,) = call.args::<(Attributes,)>()?;
                if let Some(app_id) = app_id {
                    attributes.insert(APP_ATTRIBUTE.to_owned(), app_id.to_owned());
                }
                let found = self
                    .with_keyring(&id, |keyring| keyring.search(&attributes))
                    .unwrap_or_default();
                Ok(Return::with((object_paths(
                    found.into_iter().map(|number| item_path(&id, number)),
                ),)))
            }
            "CreateItem" => {
                let (properties, secret, replace) =
                    call.args::<(HashMap<String, OwnedValue>, Secret, bool)>()?;
                self.create_item(call.sender, app_id, &id, &properties, &secret, replace)
            }
            method => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {method}"))),
        }
    }

    fn create_item(
        self: &Rc<Self>,
        sender: &str,
        app_id: Option<&str>,
        id: &str,
        properties: &HashMap<String, OwnedValue>,
        secret: &Secret,
        replace: bool,
    ) -> Answer {
        let (plain, content_type) = {
            let sessions = self.sessions.borrow();
            own_session(&sessions, sender, secret.session.as_str())?
                .decode(secret)
                .map_err(|error| Refusal::new(INVALID_ARGS, error.to_string()))?
        };
        let label = text_property(properties, &format!("{ITEM}.Label"));
        let mut attributes = properties
            .get(&format!("{ITEM}.Attributes"))
            .and_then(attributes_of)
            .unwrap_or_default();
        if let Some(app_id) = app_id {
            attributes.insert(APP_ATTRIBUTE.to_owned(), app_id.to_owned());
        }
        let draft = Draft {
            label,
            attributes,
            content_type,
            secret: Sealed::new(&plain),
        };
        let path = self.put_item(id, draft, replace)?;
        Ok(Return::with((object_path(&path), object_path("/"))))
    }

    /// Adds `draft` to keyring `id`, or with `replace` puts it in place of
    /// an item with the same attributes, and saves; the item's path.
    pub fn put_item(
        self: &Rc<Self>,
        id: &str,
        draft: Draft,
        replace: bool,
    ) -> Result<String, Refusal> {
        let (number, new) = self
            .mutate_and_save(id, |keyring| keyring.create_item(draft, replace))
            .map_err(|error| change_refusal(&error, &collection_path(id)))?;
        let path = item_path(id, number);
        self.sync_objects();
        for collection in self.collection_paths(id) {
            let signal = if new { "ItemCreated" } else { "ItemChanged" };
            self.emit(&collection, COLLECTION, signal, &(object_path(&path),));
        }
        self.collection_changed(id);
        Ok(path)
    }

    fn item_call(self: &Rc<Self>, call: &Call<'_>) -> Answer {
        let app_id = call.caller.sandbox_app()?;
        let (sender, path) = (call.sender, call.path);
        let Some(Target::Item(id, number)) = self.resolve(path) else {
            return Err(no_such_object(path));
        };
        if let Some(app_id) = app_id
            && !self.item_owned_by(&id, number, app_id)
        {
            return Err(access_denied());
        }
        if self.with_keyring(&id, Keyring::is_locked).unwrap_or(true) {
            return Err(Refusal::new(IS_LOCKED, format!("{path} is locked")));
        }
        match call.member {
            "Delete" => {
                self.mutate_and_save(&id, |keyring| keyring.delete_item(number))
                    .map_err(|error| change_refusal(&error, path))?;
                self.sync_objects();
                for collection in self.collection_paths(&id) {
                    self.emit(
                        &collection,
                        COLLECTION,
                        "ItemDeleted",
                        &(object_path(&item_path(&id, number)),),
                    );
                }
                self.collection_changed(&id);
                Ok(Return::with((object_path("/"),)))
            }
            "GetSecret" => {
                let (session,) = call.args::<(OwnedObjectPath,)>()?;
                let sessions = self.sessions.borrow();
                let session = own_session(&sessions, sender, session.as_str())?;
                let secret = self
                    .with_keyring(&id, |keyring| {
                        keyring
                            .item(number)
                            .map(|item| session.encode(&item.secret.reveal(), &item.content_type))
                    })
                    .flatten()
                    .ok_or_else(|| no_such_object(path))?;
                Ok(Return::with((secret,)))
            }
            "SetSecret" => {
                let (secret,) = call.args::<(Secret,)>()?;
                let (plain, content_type) = {
                    let sessions = self.sessions.borrow();
                    own_session(&sessions, sender, secret.session.as_str())?
                        .decode(&secret)
                        .map_err(|error| Refusal::new(INVALID_ARGS, error.to_string()))?
                };
                if plain.len() > crate::format::MAX_SECRET
                    || content_type.len() > crate::format::MAX_STRING
                {
                    return Err(Refusal::new(
                        INVALID_ARGS,
                        "the secret or its content type is over its bound".to_owned(),
                    ));
                }
                self.change_item(&id, number, |item| {
                    item.secret = Sealed::new(&plain);
                    item.content_type = content_type;
                })?;
                Ok(Return::empty())
            }
            method => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {method}"))),
        }
    }

    fn change_item(
        self: &Rc<Self>,
        id: &str,
        number: u32,
        change: impl FnOnce(&mut crate::format::Item),
    ) -> Result<(), Refusal> {
        self.mutate_and_save(id, |keyring| keyring.change_item(number, change))
            .map_err(|error| change_refusal(&error, &item_path(id, number)))?;
        let path = item_path(id, number);
        for collection in self.collection_paths(id) {
            self.emit(
                &collection,
                COLLECTION,
                "ItemChanged",
                &(object_path(&path),),
            );
        }
        self.collection_changed(id);
        Ok(())
    }

    fn session_call(&self, call: &Call<'_>) -> Answer {
        let (sender, path) = (call.sender, call.path);
        if call.member != "Close" {
            return Err(Refusal::new(
                UNKNOWN_METHOD,
                format!("no method {}", call.member),
            ));
        }
        let closed = {
            let mut sessions = self.sessions.borrow_mut();
            let at = sessions
                .iter()
                .position(|session| session.path == path && session.sender == sender);
            at.map(|at| sessions.remove(at))
        };
        match closed {
            Some(_) => Ok(Return::empty()),
            None => Err(Refusal::new(
                NO_SESSION,
                format!("no session {path} of {sender}"),
            )),
        }
    }

    fn prompt_call(self: &Rc<Self>, call: &Call<'_>) -> Answer {
        let (sender, path) = (call.sender, call.path);
        let prompt = self
            .prompts
            .borrow()
            .iter()
            .find(|prompt| prompt.path == path)
            .cloned()
            .ok_or_else(|| no_such_object(path))?;
        if prompt.sender != sender {
            return Err(no_such_object(path));
        }
        match call.member {
            "Prompt" => {
                call.args::<(String,)>()?;
                prompt.start(self);
                Ok(Return::empty())
            }
            "Dismiss" => {
                prompt.dismiss(self);
                Ok(Return::empty())
            }
            method => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {method}"))),
        }
    }

    fn new_prompt(self: &Rc<Self>, sender: &str, action: Action) -> Result<String, Refusal> {
        let open = self
            .prompts
            .borrow()
            .iter()
            .filter(|prompt| prompt.sender == sender)
            .count();
        if open >= MAX_PROMPTS {
            return Err(Refusal::new(
                LIMITS_EXCEEDED,
                format!("{sender} has {MAX_PROMPTS} prompts open"),
            ));
        }
        let path = format!("{ROOT}/prompt/p{}", self.fresh_number());
        self.prompts
            .borrow_mut()
            .push(Prompt::new(path.clone(), sender.to_owned(), action));
        Ok(path)
    }

    /// Takes a finished prompt off the bus.
    pub fn drop_prompt(&self, path: &str) {
        self.prompts
            .borrow_mut()
            .retain(|prompt| prompt.path != path);
    }

    fn property(
        &self,
        path: &str,
        interface: &str,
        property: &str,
        app_id: Option<&str>,
    ) -> Option<OwnedValue> {
        if interface == SERVICE {
            return (property == "Collections").then(|| owned(self.collections()));
        }
        match (self.resolve(path)?, interface) {
            (Target::Collection(id), COLLECTION) => {
                self.with_keyring(&id, |keyring| match property {
                    "Items" => {
                        let numbers = match app_id {
                            Some(app) => keyring.search(&BTreeMap::from([(
                                APP_ATTRIBUTE.to_owned(),
                                app.to_owned(),
                            )])),
                            None => keyring.item_ids(),
                        };
                        Some(owned(object_paths(
                            numbers.into_iter().map(|number| item_path(&id, number)),
                        )))
                    }
                    "Label" => Some(owned(keyring.label())),
                    "Locked" => Some(owned(keyring.is_locked())),
                    "Created" => Some(owned(keyring.created())),
                    "Modified" => Some(owned(keyring.modified())),
                    _ => None,
                })?
            }
            (Target::Item(id, number), ITEM) => self.with_keyring(&id, |keyring| {
                let item = keyring.item(number);
                match property {
                    "Locked" => Some(owned(keyring.is_locked())),
                    "Attributes" => Some(owned(zvariant::Dict::from(
                        item.map(|item| item.attributes.clone()).unwrap_or_default(),
                    ))),
                    "Label" => Some(owned(item.map_or("", |item| item.label.as_str()))),
                    "Type" => Some(owned(
                        item.and_then(|item| item.attributes.get("xdg:schema"))
                            .map_or("", String::as_str),
                    )),
                    "Created" => Some(owned(item.map_or(0, |item| item.created))),
                    "Modified" => Some(owned(item.map_or(0, |item| item.modified))),
                    _ => None,
                }
            })?,
            _ => None,
        }
    }

    fn set_property(
        self: &Rc<Self>,
        path: &str,
        interface: &str,
        property: &str,
        value: &OwnedValue,
        app_id: Option<&str>,
    ) -> Result<(), Refusal> {
        let invalid = || Refusal::new(INVALID_ARGS, format!("{property} cannot be set so"));
        let text = || <&str>::try_from(value).ok().map(str::to_owned);
        match (self.resolve(path), interface, property) {
            (Some(Target::Collection(id)), COLLECTION, "Label") => {
                let label = text().ok_or_else(invalid)?;
                self.mutate_and_save(&id, |keyring| keyring.set_label(label))
                    .map_err(|error| change_refusal(&error, path))?;
                self.collection_changed(&id);
                Ok(())
            }
            (Some(Target::Item(id, number)), ITEM, "Label") => {
                let label = text().ok_or_else(invalid)?;
                keyring::check_label(&label).map_err(|_| invalid())?;
                self.change_item(&id, number, |item| item.label = label)
            }
            (Some(Target::Item(id, number)), ITEM, "Attributes") => {
                let mut attributes = attributes_of(value).ok_or_else(invalid)?;
                if let Some(app_id) = app_id {
                    attributes.insert(APP_ATTRIBUTE.to_owned(), app_id.to_owned());
                }
                keyring::check_attributes(&attributes).map_err(|_| invalid())?;
                self.change_item(&id, number, |item| item.attributes = attributes)
            }
            // Kept as the xdg:schema attribute, which clients set along.
            (Some(Target::Item(..)), ITEM, "Type") => Ok(()),
            _ => Err(invalid()),
        }
    }

    fn follow_clients(self: &Rc<Self>) {
        let (weak, bus) = (Rc::downgrade(self), self.bus.clone());
        let following = Task::start(async move {
            let changes = async {
                DBusProxy::builder(&bus)
                    .cache_properties(CacheProperties::No)
                    .build()
                    .await?
                    .receive_name_owner_changed()
                    .await
            };
            let mut changes = match changes.await {
                Ok(changes) => changes,
                Err(error) => {
                    tracing::warn!("clients leaving the bus are not followed: {error}");
                    return;
                }
            };
            while let Some(change) = changes.next().await {
                let Some(daemon) = weak.upgrade() else {
                    return;
                };
                if let Ok(args) = change.args()
                    && args.new_owner().is_none()
                    && args.name().starts_with(':')
                {
                    daemon.forget_client(args.name());
                }
            }
        });
        self.tasks.borrow_mut().push(following);
    }

    fn forget_client(self: &Rc<Self>, name: &str) {
        self.callers.borrow_mut().remove(name);
        self.pending.borrow_mut().remove(name);
        self.looking_up.borrow_mut().left(name);
        self.sessions
            .borrow_mut()
            .retain(|session| session.sender != name);
        let prompts: Vec<Rc<Prompt>> = self
            .prompts
            .borrow()
            .iter()
            .filter(|prompt| prompt.sender == name)
            .cloned()
            .collect();
        for prompt in prompts {
            prompt.dismiss(self);
        }
    }

    /// Adds a keyring made or unlocked away from the bus and tells clients.
    pub fn add_keyring(self: &Rc<Self>, keyring: Keyring) {
        let id = keyring.id().to_owned();
        self.keyrings.borrow_mut().push(keyring);
        self.sync_objects();
        self.emit(
            ROOT,
            SERVICE,
            "CollectionCreated",
            &(object_path(&collection_path(&id)),),
        );
        self.collections_changed();
    }
}

pub struct Refusal {
    name: &'static str,
    message: String,
}

impl Refusal {
    pub fn new(name: &'static str, message: String) -> Self {
        Self { name, message }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub type Answer = Result<Return, Refusal>;

enum ReturnKind {
    Ready(Box<dyn FnOnce(message::Builder<'_>) -> zbus::Result<Message>>),
    Deferred,
}

/// What a call is answered with, made into the reply once it is sent.
pub struct Return(ReturnKind);

impl Return {
    pub fn empty() -> Self {
        Self::with(())
    }

    pub fn with<B: Serialize + DynamicType + 'static>(body: B) -> Self {
        Self(ReturnKind::Ready(Box::new(move |builder| {
            builder.build(&body)
        })))
    }

    pub fn deferred() -> Self {
        Self(ReturnKind::Deferred)
    }
}

/// Sends `answer` as the D-Bus reply to `message` unless it is deferred or expects no reply.
pub fn reply_to(outbox: &Outbox, message: &Message, answer: Answer) {
    let header = message.header();
    if header
        .primary()
        .flags()
        .contains(message::Flags::NoReplyExpected)
    {
        return;
    }
    let reply = match answer {
        Ok(Return(ReturnKind::Ready(build))) => Message::method_return(&header).and_then(build),
        Ok(Return(ReturnKind::Deferred)) => return,
        Err(refusal) => Message::error(&header, refusal.name)
            .and_then(|builder| builder.build(&(refusal.message,))),
    };
    match reply {
        Ok(reply) => outbox.send(reply),
        Err(error) => tracing::warn!(
            "cannot answer {}.{}: {error}",
            header.interface().map_or("", |name| name.as_str()),
            header.member().map_or("", |name| name.as_str()),
        ),
    }
}

fn peer(member: &str) -> Answer {
    match member {
        "Ping" => Ok(Return::empty()),
        "GetMachineId" => meridian_loop::bus::machine_id()
            .map(|id| Return::with((id,)))
            .ok_or_else(|| Refusal::new(FAILED, "no machine id".to_owned())),
        member => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {member}"))),
    }
}

fn interface_xml(introspection: &'static str, name: &str) -> Option<&'static str> {
    let start = introspection.find(&format!("<interface name=\"{name}\">"))?;
    let length = introspection[start..].find("</interface>")? + "</interface>".len();
    Some(&introspection[start..start + length])
}

fn property_names(interface: &str) -> &'static [&'static str] {
    match interface {
        SERVICE => &["Collections"],
        COLLECTION => &["Items", "Label", "Locked", "Created", "Modified"],
        ITEM => &[
            "Locked",
            "Attributes",
            "Label",
            "Type",
            "Created",
            "Modified",
        ],
        _ => &[],
    }
}

fn attributes_of(value: &OwnedValue) -> Option<Attributes> {
    let value = Value::from(value.try_clone().ok()?);
    Attributes::try_from(zvariant::Dict::try_from(value).ok()?).ok()
}

fn text_property(properties: &HashMap<String, OwnedValue>, name: &str) -> String {
    properties
        .get(name)
        .and_then(|value| <&str>::try_from(value).ok())
        .map(str::to_owned)
        .unwrap_or_default()
}

fn own_session<'a>(
    sessions: &'a [Session],
    sender: &str,
    path: &str,
) -> Result<&'a Session, Refusal> {
    sessions
        .iter()
        .find(|session| session.path == path && session.sender == sender)
        .ok_or_else(|| Refusal::new(NO_SESSION, format!("no session {path} of {sender}")))
}

fn no_such_object(path: &str) -> Refusal {
    Refusal::new(NO_SUCH_OBJECT, format!("no object {path}"))
}

fn access_denied() -> Refusal {
    Refusal::new(
        ACCESS_DENIED,
        "sandboxed application cannot access this keyring object".to_owned(),
    )
}

async fn identify_caller(bus: &Connection, sender: &str) -> Caller {
    let Ok(proxy) = DBusProxy::builder(bus)
        .cache_properties(CacheProperties::No)
        .build()
        .await
    else {
        return Caller::App(None);
    };
    let Ok(name) = zbus::names::BusName::try_from(sender) else {
        return Caller::App(None);
    };
    match proxy.get_connection_unix_process_id(name).await {
        Ok(pid) if !meridian_desktop::access::sandboxed(pid) => Caller::Session,
        Ok(pid) => Caller::App(meridian_desktop::access::app_id(pid)),
        Err(_) => Caller::App(None),
    }
}

fn change_refusal(error: &ChangeError, path: &str) -> Refusal {
    match error {
        ChangeError::Gone(_) => no_such_object(path),
        ChangeError::Keyring(error) => keyring_refusal(error),
        _ => Refusal::new(FAILED, error.to_string()),
    }
}

fn keyring_refusal(error: &KeyringError) -> Refusal {
    match error {
        KeyringError::Locked => Refusal::new(IS_LOCKED, error.to_string()),
        KeyringError::NoSuchItem(_) => Refusal::new(NO_SUCH_OBJECT, error.to_string()),
        KeyringError::TooLarge(_) | KeyringError::Full => {
            Refusal::new(INVALID_ARGS, error.to_string())
        }
        _ => Refusal::new(FAILED, error.to_string()),
    }
}

fn empty_property(interface: &str, property: &str) -> OwnedValue {
    match (interface, property) {
        (_, "Collections" | "Items") => owned(Vec::<OwnedObjectPath>::new()),
        (_, "Locked") => owned(true),
        (_, "Created" | "Modified") => owned(0u64),
        (_, "Attributes") => owned(zvariant::Dict::from(Attributes::new())),
        _ => owned(""),
    }
}

pub fn collection_path(id: &str) -> String {
    format!("{ROOT}/collection/{id}")
}

pub fn item_path(id: &str, number: u32) -> String {
    format!("{ROOT}/collection/{id}/{number}")
}

fn alias_path(name: &str) -> String {
    format!("{ROOT}/aliases/{name}")
}

pub fn object_path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).expect("the daemon's paths are valid object paths")
}

pub fn object_paths(paths: impl IntoIterator<Item = String>) -> Vec<OwnedObjectPath> {
    paths.into_iter().map(|path| object_path(&path)).collect()
}
