//! The Secret Service on the session bus: the service object, a
//! collection object for each keyring and alias, an item object for each
//! item, and the sessions and prompts clients open.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::{Rc, Weak},
};

use gio::{DBusConnection, DBusInterfaceInfo, DBusMethodInvocation, DBusNodeInfo, RegistrationId};
use glib::{Variant, VariantDict, prelude::*, variant::ObjectPath};

use crate::{
    crypto::Sealed,
    keyring::{self, Attributes, Draft, Keyring, KeyringError},
    prompt::{Action, Prompt},
    sessions::{self, Session},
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

const IS_LOCKED: &str = "org.freedesktop.Secret.Error.IsLocked";
const NO_SESSION: &str = "org.freedesktop.Secret.Error.NoSession";
const NO_SUCH_OBJECT: &str = "org.freedesktop.Secret.Error.NoSuchObject";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const NOT_SUPPORTED: &str = "org.freedesktop.DBus.Error.NotSupported";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const LIMITS_EXCEEDED: &str = "org.freedesktop.DBus.Error.LimitsExceeded";
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";

/// The collection that lives in memory only, and its alias.
pub const SESSION_ID: &str = "session";
pub const DEFAULT_ALIAS: &str = "default";
pub const LOGIN_ID: &str = "login";

const MAX_SESSIONS: usize = 64;
const MAX_PROMPTS: usize = 16;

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

pub struct Daemon {
    pub bus: DBusConnection,
    pub store: Store,
    pub keyrings: RefCell<Vec<Keyring>>,
    aliases: RefCell<Vec<(String, String)>>,
    sessions: RefCell<Vec<(Session, RegistrationId)>>,
    pub prompts: RefCell<Vec<Rc<Prompt>>>,
    next: Cell<u64>,
    exported: RefCell<HashMap<String, RegistrationId>>,
    service_registration: Cell<Option<RegistrationId>>,
    clients: RefCell<Option<gio::SignalSubscription>>,
    node: DBusNodeInfo,
    /// The password the login gave that did not unlock the login keyring:
    /// its password was changed elsewhere, and the old one is asked for to
    /// wrap it again with this.
    pub login_password: RefCell<Option<crate::sys::Locked>>,
    /// Wrong passwords in a row, by keyring, for backing off.
    pub failures: RefCell<HashMap<String, u32>>,
}

impl Daemon {
    pub fn start(bus: DBusConnection, store: Store) -> Rc<Self> {
        let mut keyrings = store.load();
        keyrings.push(Keyring::session());
        let mut aliases = store.aliases();
        aliases.retain(|(name, _)| name != SESSION_ID);
        if !aliases.iter().any(|(name, _)| name == DEFAULT_ALIAS)
            && keyrings.iter().any(|keyring| keyring.id() == LOGIN_ID)
        {
            aliases.push((DEFAULT_ALIAS.to_owned(), LOGIN_ID.to_owned()));
        }
        let daemon = Rc::new(Self {
            bus,
            store,
            keyrings: RefCell::new(keyrings),
            aliases: RefCell::new(aliases),
            sessions: RefCell::default(),
            prompts: RefCell::default(),
            next: Cell::new(1),
            exported: RefCell::default(),
            service_registration: Cell::default(),
            clients: RefCell::default(),
            node: DBusNodeInfo::for_xml(INTROSPECTION).expect("the interfaces are well formed"),
            login_password: RefCell::default(),
            failures: RefCell::default(),
        });
        let registration = daemon.export(ROOT, SERVICE);
        daemon.service_registration.set(registration);
        daemon.sync_objects();
        daemon.follow_clients();
        daemon
    }

    fn interface(&self, name: &str) -> DBusInterfaceInfo {
        self.node
            .lookup_interface(name)
            .expect("every interface is in the introspection")
    }

    /// Registers `interface` at `path`, its calls and properties handled
    /// by the daemon, which looks up what the path names on each call.
    pub fn export(self: &Rc<Self>, path: &str, interface: &str) -> Option<RegistrationId> {
        let info = self.interface(interface);
        let weak = Rc::downgrade(self);
        let getting = Rc::downgrade(self);
        let setting = Rc::downgrade(self);
        let registration = self
            .bus
            .register_object(path, &info)
            .method_call(
                move |_, sender, path, interface, method, parameters, invocation| {
                    let Some(daemon) = weak.upgrade() else {
                        return;
                    };
                    let sender = sender.unwrap_or_default().to_owned();
                    daemon.call(
                        &sender,
                        path,
                        interface.unwrap_or_default(),
                        method,
                        &parameters,
                        invocation,
                    );
                },
            )
            .property(move |_, _, path, interface, property| {
                getting
                    .upgrade()
                    .and_then(|daemon| daemon.property(path, interface, property))
                    .unwrap_or_else(|| empty_property(interface, property))
            })
            .set_property(move |_, _, path, interface, property, value| {
                setting
                    .upgrade()
                    .is_some_and(|daemon| daemon.set_property(path, interface, property, &value))
            })
            .build();
        match registration {
            Ok(registration) => Some(registration),
            Err(error) => {
                tracing::warn!("cannot put {path} on the bus: {error}");
                None
            }
        }
    }

    fn unexport(&self, registration: RegistrationId) {
        let _ = self.bus.unregister_object(registration);
    }

    /// Puts a collection object on the bus for each keyring and alias and
    /// an item object for each item, and takes down those that went.
    pub fn sync_objects(self: &Rc<Self>) {
        let mut wanted: BTreeMap<String, &str> = BTreeMap::new();
        for keyring in self.keyrings.borrow().iter() {
            let collection = collection_path(keyring.id());
            for id in keyring.item_ids() {
                wanted.insert(item_path(keyring.id(), id), ITEM);
            }
            wanted.insert(collection, COLLECTION);
        }
        for (name, _) in self.aliases.borrow().iter() {
            wanted.insert(alias_path(name), COLLECTION);
        }
        wanted.insert(alias_path(SESSION_ID), COLLECTION);
        let stale: Vec<(String, RegistrationId)> = {
            let mut exported = self.exported.borrow_mut();
            let gone: Vec<String> = exported
                .keys()
                .filter(|path| !wanted.contains_key(*path))
                .cloned()
                .collect();
            gone.into_iter()
                .filter_map(|path| {
                    exported
                        .remove(&path)
                        .map(|registration| (path, registration))
                })
                .collect()
        };
        for (_, registration) in stale {
            self.unexport(registration);
        }
        for (path, interface) in wanted {
            if self.exported.borrow().contains_key(&path) {
                continue;
            }
            if let Some(registration) = self.export(&path, interface) {
                self.exported.borrow_mut().insert(path, registration);
            }
        }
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
            aliases.retain(|(alias, _)| alias != name);
            if let Some(id) = id {
                aliases.push((name.to_owned(), id.to_owned()));
            }
            self.store
                .save_aliases(&aliases)
                .map_err(ChangeError::Aliases)?;
        }
        // An alias's object stands for the collection it names: put up anew.
        if let Some(registration) = self.exported.borrow_mut().remove(&alias_path(name)) {
            self.unexport(registration);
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

    pub fn emit(&self, path: &str, interface: &str, signal: &str, arguments: &Variant) {
        if let Err(error) = self
            .bus
            .emit_signal(None, path, interface, signal, Some(arguments))
        {
            tracing::debug!("{interface}.{signal} not sent: {error}");
        }
    }

    /// Tells clients a collection's properties changed, at its own path
    /// and each alias's.
    pub fn collection_changed(&self, id: &str) {
        let paths = self.collection_paths(id);
        let changed = VariantDict::new(None);
        self.with_keyring(id, |keyring| {
            changed.insert_value("Locked", &keyring.is_locked().to_variant());
            changed.insert_value("Label", &keyring.label().to_variant());
            changed.insert_value("Modified", &keyring.modified().to_variant());
            changed.insert_value(
                "Items",
                &object_paths(
                    keyring
                        .item_ids()
                        .into_iter()
                        .map(|number| item_path(id, number)),
                ),
            );
        });
        let arguments = properties_changed(COLLECTION, changed.end());
        for path in &paths {
            self.emit(path, PROPERTIES, "PropertiesChanged", &arguments);
        }
        self.emit(
            ROOT,
            SERVICE,
            "CollectionChanged",
            &(object_path(&paths[0]),).to_variant(),
        );
    }

    pub fn collections_changed(&self) {
        let changed = VariantDict::new(None);
        changed.insert_value("Collections", &self.collections());
        self.emit(
            ROOT,
            PROPERTIES,
            "PropertiesChanged",
            &properties_changed(SERVICE, changed.end()),
        );
    }

    fn collections(&self) -> Variant {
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

    fn call(
        self: &Rc<Self>,
        sender: &str,
        path: &str,
        interface: &str,
        method: &str,
        parameters: &Variant,
        invocation: DBusMethodInvocation,
    ) {
        // A panic in a bus callback would abort the daemon; the client
        // gets an error instead.
        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match interface {
            SERVICE => self.service_call(sender, method, parameters),
            COLLECTION => self.collection_call(sender, path, method, parameters),
            ITEM => self.item_call(sender, path, method, parameters),
            SESSION => self.session_call(sender, path, method),
            PROMPT => self.prompt_call(sender, path, method, parameters),
            _ => Err(Refusal::new(
                UNKNOWN_METHOD,
                format!("no interface {interface}"),
            )),
        }))
        .unwrap_or_else(|_| {
            Err(Refusal::new(
                FAILED,
                format!("{interface}.{method} failed in the keyring"),
            ))
        });
        match answer {
            Ok(reply) => invocation.return_value(reply.as_ref()),
            Err(refusal) => invocation.return_dbus_error(refusal.name, &refusal.message),
        }
    }

    fn service_call(self: &Rc<Self>, sender: &str, method: &str, parameters: &Variant) -> Answer {
        match method {
            "OpenSession" => {
                let (algorithm, input) = args::<(String, Variant)>(parameters)?;
                self.open_session(sender, &algorithm, &input)
            }
            "CreateCollection" => {
                let (properties, alias) = args::<(VariantDict, String)>(parameters)?;
                let label = properties
                    .lookup::<String>(&format!("{COLLECTION}.Label"))
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                self.create_collection(sender, label, alias)
            }
            "SearchItems" => {
                let (attributes,) = args::<(Attributes,)>(parameters)?;
                Ok(Some(self.search_all(&attributes)))
            }
            "Unlock" => {
                let (objects,) = args::<(Vec<ObjectPath>,)>(parameters)?;
                self.unlock(
                    sender,
                    objects
                        .iter()
                        .map(|path| path.as_str().to_owned())
                        .collect(),
                )
            }
            "Lock" => {
                let (objects,) = args::<(Vec<ObjectPath>,)>(parameters)?;
                Ok(Some(self.lock_objects(&objects)))
            }
            "LockService" => {
                let ids: Vec<String> = self
                    .keyrings
                    .borrow()
                    .iter()
                    .map(|keyring| keyring.id().to_owned())
                    .collect();
                for id in ids {
                    self.lock_keyring(&id);
                }
                Ok(None)
            }
            "ChangeLock" => {
                let (collection,) = args::<(ObjectPath,)>(parameters)?;
                match self.resolve(collection.as_str()) {
                    Some(Target::Collection(id)) if id != SESSION_ID => {
                        let prompt = self.new_prompt(sender, Action::ChangePassword { id })?;
                        Ok(Some((object_path(&prompt),).to_variant()))
                    }
                    _ => Err(no_such_object(collection.as_str())),
                }
            }
            "GetSecrets" => {
                let (items, session) = args::<(Vec<ObjectPath>, ObjectPath)>(parameters)?;
                self.get_secrets(sender, &items, session.as_str())
            }
            "ReadAlias" => {
                let (name,) = args::<(String,)>(parameters)?;
                let path = self
                    .alias(&name)
                    .map_or_else(|| "/".to_owned(), |id| collection_path(&id));
                Ok(Some((object_path(&path),).to_variant()))
            }
            "SetAlias" => {
                let (name, collection) = args::<(String, ObjectPath)>(parameters)?;
                self.set_alias_call(&name, collection.as_str())
            }
            _ => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {method}"))),
        }
    }

    fn search_all(&self, attributes: &Attributes) -> Variant {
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
        Variant::tuple_from_iter([object_paths(unlocked), object_paths(locked)])
    }

    fn lock_objects(self: &Rc<Self>, objects: &[ObjectPath]) -> Variant {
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
        Variant::tuple_from_iter([object_paths(locked), object_path("/").to_variant()])
    }

    fn get_secrets(&self, sender: &str, items: &[ObjectPath], session: &str) -> Answer {
        let sessions = self.sessions.borrow();
        let session = own_session(&sessions, sender, session)?;
        let mut secrets = Vec::new();
        for path in items {
            if let Some(Target::Item(id, number)) = self.resolve(path.as_str())
                && let Some(Some(secret)) = self.with_keyring(&id, |keyring| {
                    keyring
                        .item(number)
                        .map(|item| session.encode(&item.secret.reveal(), &item.content_type))
                })
            {
                secrets.push(Variant::from_dict_entry(&path.to_variant(), &secret));
            }
        }
        let secrets = Variant::array_from_iter_with_type(
            glib::VariantTy::new("{o(oayays)}").expect("a dictionary entry type"),
            secrets,
        );
        Ok(Some(Variant::tuple_from_iter([secrets])))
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
        Ok(None)
    }

    fn open_session(self: &Rc<Self>, sender: &str, algorithm: &str, input: &Variant) -> Answer {
        let open = self
            .sessions
            .borrow()
            .iter()
            .filter(|(session, _)| session.sender == sender)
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
        let registration = self.export(&path, SESSION).ok_or_else(|| {
            Refusal::new(FAILED, "the session could not be put on the bus".to_owned())
        })?;
        self.sessions.borrow_mut().push((session, registration));
        Ok(Some(Variant::tuple_from_iter([
            output,
            object_path(&path).to_variant(),
        ])))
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
                return Ok(Some(
                    (object_path(&collection_path(&id)), object_path("/")).to_variant(),
                ));
            }
            // The default keyring is the login keyring; one already there
            // only needed the alias back.
            if alias == DEFAULT_ALIAS && self.has_keyring(LOGIN_ID) {
                self.set_alias(DEFAULT_ALIAS, Some(LOGIN_ID))
                    .map_err(|error| Refusal::new(FAILED, error.to_string()))?;
                return Ok(Some(
                    (object_path(&collection_path(LOGIN_ID)), object_path("/")).to_variant(),
                ));
            }
        }
        keyring::check_label(&label)
            .map_err(|error| Refusal::new(INVALID_ARGS, error.to_string()))?;
        let prompt = self.new_prompt(sender, Action::Create { label, alias })?;
        Ok(Some((object_path("/"), object_path(&prompt)).to_variant()))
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
        Ok(Some(Variant::tuple_from_iter([
            object_paths(unlocked),
            object_path(&prompt).to_variant(),
        ])))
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

    fn collection_call(
        self: &Rc<Self>,
        sender: &str,
        path: &str,
        method: &str,
        parameters: &Variant,
    ) -> Answer {
        let Some(Target::Collection(id)) = self.resolve(path) else {
            return Err(no_such_object(path));
        };
        match method {
            "Delete" => {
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
                    &(object_path(&paths[0]),).to_variant(),
                );
                self.collections_changed();
                Ok(Some((object_path("/"),).to_variant()))
            }
            "SearchItems" => {
                let (attributes,) = args::<(Attributes,)>(parameters)?;
                let found = self
                    .with_keyring(&id, |keyring| keyring.search(&attributes))
                    .unwrap_or_default();
                Ok(Some(Variant::tuple_from_iter([object_paths(
                    found.into_iter().map(|number| item_path(&id, number)),
                )])))
            }
            "CreateItem" => {
                let [properties, secret, replace] = children(parameters, "(a{sv}(oayays)b)")?;
                let properties = VariantDict::new(Some(&properties));
                let replace = replace.get::<bool>().unwrap_or_default();
                self.create_item(sender, &id, &properties, &secret, replace)
            }
            _ => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {method}"))),
        }
    }

    fn create_item(
        self: &Rc<Self>,
        sender: &str,
        id: &str,
        properties: &VariantDict,
        secret: &Variant,
        replace: bool,
    ) -> Answer {
        let (plain, content_type) = {
            let sessions = self.sessions.borrow();
            let session_path = sessions::session_of(secret).ok_or_else(|| {
                Refusal::new(INVALID_ARGS, "the secret is not a (oayays)".to_owned())
            })?;
            own_session(&sessions, sender, &session_path)?
                .decode(secret)
                .map_err(|error| Refusal::new(INVALID_ARGS, error.to_string()))?
        };
        let label = properties
            .lookup::<String>(&format!("{ITEM}.Label"))
            .ok()
            .flatten()
            .unwrap_or_default();
        let attributes = properties
            .lookup::<Attributes>(&format!("{ITEM}.Attributes"))
            .ok()
            .flatten()
            .unwrap_or_default();
        let draft = Draft {
            label,
            attributes,
            content_type,
            secret: Sealed::new(&plain),
        };
        let path = self.put_item(id, draft, replace)?;
        Ok(Some((object_path(&path), object_path("/")).to_variant()))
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
            .with_keyring_mut(id, |keyring| keyring.create_item(draft, replace))
            .ok_or_else(|| no_such_object(&collection_path(id)))?
            .map_err(|error| keyring_refusal(&error))?;
        self.save(id)
            .map_err(|error| Refusal::new(FAILED, error.to_string()))?;
        let path = item_path(id, number);
        self.sync_objects();
        for collection in self.collection_paths(id) {
            let signal = if new { "ItemCreated" } else { "ItemChanged" };
            self.emit(
                &collection,
                COLLECTION,
                signal,
                &(object_path(&path),).to_variant(),
            );
        }
        self.collection_changed(id);
        Ok(path)
    }

    fn item_call(
        self: &Rc<Self>,
        sender: &str,
        path: &str,
        method: &str,
        parameters: &Variant,
    ) -> Answer {
        let Some(Target::Item(id, number)) = self.resolve(path) else {
            return Err(no_such_object(path));
        };
        if self.with_keyring(&id, Keyring::is_locked).unwrap_or(true) {
            return Err(Refusal::new(IS_LOCKED, format!("{path} is locked")));
        }
        match method {
            "Delete" => {
                self.with_keyring_mut(&id, |keyring| keyring.delete_item(number))
                    .ok_or_else(|| no_such_object(path))?
                    .map_err(|error| keyring_refusal(&error))?;
                self.save(&id)
                    .map_err(|error| Refusal::new(FAILED, error.to_string()))?;
                self.sync_objects();
                for collection in self.collection_paths(&id) {
                    self.emit(
                        &collection,
                        COLLECTION,
                        "ItemDeleted",
                        &(object_path(&item_path(&id, number)),).to_variant(),
                    );
                }
                self.collection_changed(&id);
                Ok(Some((object_path("/"),).to_variant()))
            }
            "GetSecret" => {
                let (session,) = args::<(ObjectPath,)>(parameters)?;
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
                Ok(Some(Variant::tuple_from_iter([secret])))
            }
            "SetSecret" => {
                let [secret] = children(parameters, "((oayays))")?;
                let (plain, content_type) = {
                    let sessions = self.sessions.borrow();
                    let session_path = sessions::session_of(&secret).ok_or_else(|| {
                        Refusal::new(INVALID_ARGS, "the secret is not a (oayays)".to_owned())
                    })?;
                    own_session(&sessions, sender, &session_path)?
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
                Ok(None)
            }
            _ => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {method}"))),
        }
    }

    fn change_item(
        self: &Rc<Self>,
        id: &str,
        number: u32,
        change: impl FnOnce(&mut crate::format::Item),
    ) -> Result<(), Refusal> {
        self.with_keyring_mut(id, |keyring| keyring.change_item(number, change))
            .ok_or_else(|| no_such_object(&item_path(id, number)))?
            .map_err(|error| keyring_refusal(&error))?;
        self.save(id)
            .map_err(|error| Refusal::new(FAILED, error.to_string()))?;
        let path = item_path(id, number);
        for collection in self.collection_paths(id) {
            self.emit(
                &collection,
                COLLECTION,
                "ItemChanged",
                &(object_path(&path),).to_variant(),
            );
        }
        self.collection_changed(id);
        Ok(())
    }

    fn session_call(&self, sender: &str, path: &str, method: &str) -> Answer {
        if method != "Close" {
            return Err(Refusal::new(UNKNOWN_METHOD, format!("no method {method}")));
        }
        let closed = {
            let mut sessions = self.sessions.borrow_mut();
            let at = sessions
                .iter()
                .position(|(session, _)| session.path == path && session.sender == sender);
            at.map(|at| sessions.remove(at))
        };
        match closed {
            Some((_, registration)) => {
                self.unexport(registration);
                Ok(None)
            }
            None => Err(Refusal::new(
                NO_SESSION,
                format!("no session {path} of {sender}"),
            )),
        }
    }

    fn prompt_call(
        self: &Rc<Self>,
        sender: &str,
        path: &str,
        method: &str,
        parameters: &Variant,
    ) -> Answer {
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
        match method {
            "Prompt" => {
                args::<(String,)>(parameters)?;
                prompt.start(self);
                Ok(None)
            }
            "Dismiss" => {
                prompt.dismiss(self);
                Ok(None)
            }
            _ => Err(Refusal::new(UNKNOWN_METHOD, format!("no method {method}"))),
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
        let registration = self.export(&path, PROMPT).ok_or_else(|| {
            Refusal::new(FAILED, "the prompt could not be put on the bus".to_owned())
        })?;
        self.prompts.borrow_mut().push(Prompt::new(
            path.clone(),
            sender.to_owned(),
            action,
            registration,
        ));
        Ok(path)
    }

    /// Takes a finished prompt off the bus.
    pub fn drop_prompt(&self, path: &str) {
        let removed = {
            let mut prompts = self.prompts.borrow_mut();
            let at = prompts.iter().position(|prompt| prompt.path == path);
            at.map(|at| prompts.remove(at))
        };
        if let Some(prompt) = removed
            && let Some(registration) = prompt.take_registration()
        {
            self.unexport(registration);
        }
    }

    fn property(&self, path: &str, interface: &str, property: &str) -> Option<Variant> {
        if interface == SERVICE {
            return (property == "Collections").then(|| self.collections());
        }
        match (self.resolve(path)?, interface) {
            (Target::Collection(id), COLLECTION) => {
                self.with_keyring(&id, |keyring| match property {
                    "Items" => Some(object_paths(
                        keyring
                            .item_ids()
                            .into_iter()
                            .map(|number| item_path(&id, number)),
                    )),
                    "Label" => Some(keyring.label().to_variant()),
                    "Locked" => Some(keyring.is_locked().to_variant()),
                    "Created" => Some(keyring.created().to_variant()),
                    "Modified" => Some(keyring.modified().to_variant()),
                    _ => None,
                })?
            }
            (Target::Item(id, number), ITEM) => self.with_keyring(&id, |keyring| {
                let item = keyring.item(number);
                match property {
                    "Locked" => Some(keyring.is_locked().to_variant()),
                    "Attributes" => Some(
                        item.map(|item| item.attributes.clone())
                            .unwrap_or_default()
                            .to_variant(),
                    ),
                    "Label" => Some(item.map_or("", |item| item.label.as_str()).to_variant()),
                    "Type" => Some(
                        item.and_then(|item| item.attributes.get("xdg:schema"))
                            .map_or("", String::as_str)
                            .to_variant(),
                    ),
                    "Created" => Some(item.map_or(0, |item| item.created).to_variant()),
                    "Modified" => Some(item.map_or(0, |item| item.modified).to_variant()),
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
        value: &Variant,
    ) -> bool {
        match (self.resolve(path), interface, property) {
            (Some(Target::Collection(id)), COLLECTION, "Label") => {
                let Some(label) = value.str().map(str::to_owned) else {
                    return false;
                };
                let set = self
                    .with_keyring_mut(&id, |keyring| keyring.set_label(label))
                    .is_some_and(|result| result.is_ok());
                if set && self.save(&id).is_ok() {
                    self.collection_changed(&id);
                    return true;
                }
                false
            }
            (Some(Target::Item(id, number)), ITEM, "Label") => {
                let Some(label) = value.str().map(str::to_owned) else {
                    return false;
                };
                keyring::check_label(&label).is_ok()
                    && self
                        .change_item(&id, number, |item| item.label = label)
                        .is_ok()
            }
            (Some(Target::Item(id, number)), ITEM, "Attributes") => {
                let Some(attributes) = value.get::<Attributes>() else {
                    return false;
                };
                keyring::check_attributes(&attributes).is_ok()
                    && self
                        .change_item(&id, number, |item| item.attributes = attributes)
                        .is_ok()
            }
            // Kept as the xdg:schema attribute, which clients set along.
            (Some(Target::Item(..)), ITEM, "Type") => true,
            _ => false,
        }
    }

    fn follow_clients(self: &Rc<Self>) {
        let weak: Weak<Self> = Rc::downgrade(self);
        let subscription = self.bus.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some(daemon) = weak.upgrade() else {
                    return;
                };
                let Some((name, _, owner)) = signal.parameters.get::<(String, String, String)>()
                else {
                    return;
                };
                if owner.is_empty() && name.starts_with(':') {
                    daemon.forget_client(&name);
                }
            },
        );
        self.clients.replace(Some(subscription));
    }

    fn forget_client(self: &Rc<Self>, name: &str) {
        let closed: Vec<RegistrationId> = {
            let mut sessions = self.sessions.borrow_mut();
            let (gone, kept) = std::mem::take(&mut *sessions)
                .into_iter()
                .partition(|(session, _)| session.sender == name);
            *sessions = kept;
            gone.into_iter()
                .map(|(_, registration)| registration)
                .collect::<Vec<_>>()
        };
        for registration in closed {
            self.unexport(registration);
        }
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
            &(object_path(&collection_path(&id)),).to_variant(),
        );
        self.collections_changed();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        for (_, registration) in self.exported.get_mut().drain() {
            let _ = self.bus.unregister_object(registration);
        }
        if let Some(registration) = self.service_registration.take() {
            let _ = self.bus.unregister_object(registration);
        }
    }
}

pub struct Refusal {
    name: &'static str,
    message: String,
}

impl Refusal {
    fn new(name: &'static str, message: String) -> Self {
        Self { name, message }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

type Answer = Result<Option<Variant>, Refusal>;

fn args<T: glib::variant::FromVariant + glib::variant::StaticVariantType>(
    parameters: &Variant,
) -> Result<T, Refusal> {
    parameters.get::<T>().ok_or_else(|| {
        Refusal::new(
            INVALID_ARGS,
            format!("{} is not {}", parameters.type_(), T::static_variant_type()),
        )
    })
}

fn children<const N: usize>(
    parameters: &Variant,
    signature: &str,
) -> Result<[Variant; N], Refusal> {
    if parameters.type_().as_str() != signature {
        return Err(Refusal::new(
            INVALID_ARGS,
            format!("{} is not {signature}", parameters.type_()),
        ));
    }
    Ok(std::array::from_fn(|index| parameters.child_value(index)))
}

fn own_session<'a>(
    sessions: &'a [(Session, RegistrationId)],
    sender: &str,
    path: &str,
) -> Result<&'a Session, Refusal> {
    sessions
        .iter()
        .map(|(session, _)| session)
        .find(|session| session.path == path && session.sender == sender)
        .ok_or_else(|| Refusal::new(NO_SESSION, format!("no session {path} of {sender}")))
}

fn no_such_object(path: &str) -> Refusal {
    Refusal::new(NO_SUCH_OBJECT, format!("no object {path}"))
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

fn empty_property(interface: &str, property: &str) -> Variant {
    match (interface, property) {
        (_, "Collections" | "Items") => object_paths(Vec::<String>::new()),
        (_, "Locked") => true.to_variant(),
        (_, "Created" | "Modified") => 0u64.to_variant(),
        (_, "Attributes") => Attributes::new().to_variant(),
        _ => "".to_variant(),
    }
}

fn properties_changed(interface: &str, changed: Variant) -> Variant {
    Variant::tuple_from_iter([
        interface.to_variant(),
        changed,
        Vec::<String>::new().to_variant(),
    ])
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

pub fn object_path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path).expect("the daemon's paths are valid object paths")
}

pub fn object_paths(paths: impl IntoIterator<Item = String>) -> Variant {
    paths
        .into_iter()
        .map(|path| object_path(&path))
        .collect::<Vec<_>>()
        .to_variant()
}
