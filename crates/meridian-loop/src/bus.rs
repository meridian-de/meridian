//! Objects on the bus. zbus serves their interfaces on a thread of its own,
//! while what they stand for lives on the loop's thread: a call is handed
//! over to that thread and answered from there, and what changes there goes
//! out in the order it changed.

use std::{
    collections::HashMap,
    rc::{Rc, Weak},
    sync::{Mutex, PoisonError},
};

use futures_util::{Stream, StreamExt};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, MatchRule, MessageStream,
    fdo::{self, DBusProxy},
    message::{self, Message},
    names::BusName,
    proxy::{CacheProperties, MethodFlags},
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type, Value},
};

use crate::{Task, spawn};

type Job<S> = Box<dyn FnOnce(&Rc<S>) + Send>;

/// Calls taken on zbus's thread for `S`, which lives on the loop's.
pub struct Calls<S>(async_channel::Sender<Job<S>>);

impl<S: 'static> Calls<S> {
    /// Answers the calls on the loop's thread for as long as `shared`
    /// lives.
    pub fn serve(shared: Weak<S>) -> Self {
        let (sender, jobs) = async_channel::unbounded::<Job<S>>();
        spawn(async move {
            while let Ok(job) = jobs.recv().await {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                job(&shared);
            }
        });
        Self(sender)
    }

    /// Runs `job` on the loop's thread and waits for what it answers, now
    /// or later.
    ///
    /// # Errors
    ///
    /// The service is stopping.
    pub async fn ask<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Rc<S>, Answer<T>) + Send + 'static,
    ) -> fdo::Result<T> {
        let (answer, answered) = async_channel::bounded(1);
        self.0
            .send(Box::new(move |shared| job(shared, Answer(answer))))
            .await
            .map_err(stopping)?;
        answered.recv().await.map_err(stopping)
    }

    /// Runs `job` on the loop's thread, answering the call at once.
    ///
    /// # Errors
    ///
    /// The service is stopping.
    pub async fn run(&self, job: impl FnOnce(&Rc<S>) + Send + 'static) -> fdo::Result<()> {
        self.ask(move |shared, answer| {
            job(shared);
            answer.give(());
        })
        .await
    }
}

fn stopping(_: impl std::error::Error) -> fdo::Error {
    fdo::Error::Failed("the service is stopping".to_owned())
}

/// The answer to one call.
pub struct Answer<T>(async_channel::Sender<T>);

impl<T> Answer<T> {
    pub fn give(self, value: T) {
        // The caller gone meanwhile has nobody to tell.
        let _ = self.0.try_send(value);
    }
}

/// Signals sent from the loop's thread in the order they are made.
#[derive(Clone)]
pub struct Outbox(async_channel::Sender<Message>);

impl Outbox {
    /// Sends on the loop of this thread.
    pub fn new(connection: &Connection) -> Self {
        let (outbox, sending) = Self::sending(connection);
        spawn(sending);
        outbox
    }

    /// An outbox, and what sends what is given to it, to be run on
    /// whichever executor the thread has.
    pub fn sending(connection: &Connection) -> (Self, impl Future<Output = ()> + use<>) {
        let (sender, messages) = async_channel::unbounded::<Message>();
        let connection = connection.clone();
        let sending = async move {
            while let Ok(message) = messages.recv().await {
                if let Err(error) = connection.send(&message).await {
                    tracing::warn!("could not send a message: {error}");
                }
            }
        };
        (Self(sender), sending)
    }

    /// Sends what was given so far and nothing after: the sending future
    /// ends once it is out.
    pub fn close(&self) {
        self.0.close();
    }

    /// Sends `message` after what was given before it.
    pub fn send(&self, message: Message) {
        // Only once the loop is gone, with nobody left to send to.
        let _ = self.0.try_send(message);
    }

    pub fn signal<B>(&self, path: &str, interface: &str, member: &str, body: &B)
    where
        B: serde::Serialize + DynamicType,
    {
        self.signal_to(None, path, interface, member, body);
    }

    /// A signal for `destination` alone, or for anyone listening.
    pub fn signal_to<B>(
        &self,
        destination: Option<&str>,
        path: &str,
        interface: &str,
        member: &str,
        body: &B,
    ) where
        B: serde::Serialize + DynamicType,
    {
        let message = Message::signal(path, interface, member).and_then(|builder| {
            match destination {
                Some(destination) => builder.destination(destination)?,
                None => builder,
            }
            .build(body)
        });
        match message {
            Ok(message) => self.send(message),
            Err(error) => tracing::warn!("could not make {interface}.{member}: {error}"),
        }
    }

    /// Emits `PropertiesChanged` for `changed`, unless nothing did.
    pub fn properties_changed(
        &self,
        path: &str,
        interface: &str,
        changed: &HashMap<&str, Value<'_>>,
    ) {
        if changed.is_empty() {
            return;
        }
        self.signal(
            path,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(interface, changed, Vec::<&str>::new()),
        );
    }
}

/// Calls `gone` once `name` has no owner, as when a caller has left the bus
/// or never stayed; it is not called when the task is dropped first.
pub fn when_gone(connection: &Connection, name: String, gone: impl FnOnce() + 'static) -> Task {
    let connection = connection.clone();
    Task::start(async move {
        if let Err(error) = until_gone(&connection, &name).await {
            tracing::warn!("{name} is not followed on the bus: {error}");
            return;
        }
        gone();
    })
}

async fn until_gone(connection: &Connection, name: &str) -> zbus::Result<()> {
    let bus = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let mut changes = bus
        .receive_name_owner_changed_with_args(&[(0, name)])
        .await?;
    if !bus.name_has_owner(BusName::try_from(name)?).await? {
        return Ok(());
    }
    while let Some(change) = changes.next().await {
        if change.args().is_ok_and(|args| args.new_owner().is_none()) {
            break;
        }
    }
    Ok(())
}

/// The D-Bus errors an object answers with.
pub mod error {
    pub const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
    pub const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
    pub const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
    pub const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
    pub const UNKNOWN_INTERFACE: &str = "org.freedesktop.DBus.Error.UnknownInterface";
    pub const UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";
    pub const UNKNOWN_PROPERTY: &str = "org.freedesktop.DBus.Error.UnknownProperty";
}

pub const PEER: &str = "org.freedesktop.DBus.Peer";
pub const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
pub const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

/// Why a call is refused: the D-Bus error's name, and its message.
pub type Refusal = (&'static str, String);

/// What a call is answered with, made into the reply as it is sent.
pub struct Return(Box<dyn FnOnce(message::Builder<'_>) -> zbus::Result<Message>>);

impl Return {
    pub fn empty() -> Self {
        Self::with(())
    }

    pub fn with<B: Serialize + DynamicType + 'static>(body: B) -> Self {
        Self(Box::new(move |builder| builder.build(&body)))
    }
}

impl Outbox {
    /// Answers `call` after what was given before, unless its caller wants
    /// no answer.
    pub fn reply(&self, call: &Message, answer: Result<Return, Refusal>) {
        let header = call.header();
        if header
            .primary()
            .flags()
            .contains(message::Flags::NoReplyExpected)
        {
            return;
        }
        let reply = match answer {
            Ok(reply) => Message::method_return(&header).and_then(|builder| (reply.0)(builder)),
            Err((name, why)) => {
                Message::error(&header, name).and_then(|builder| builder.build(&(why,)))
            }
        };
        match reply {
            Ok(reply) => self.send(reply),
            Err(error) => tracing::warn!("cannot answer a call: {error}"),
        }
    }
}

/// The arguments of `call`, as `T`.
///
/// # Errors
/// `InvalidArgs` when they are not.
pub fn args<T: DeserializeOwned + Type>(call: &Message) -> Result<T, Refusal> {
    let body = call.body();
    body.deserialize::<T>().map_err(|_| {
        (
            error::INVALID_ARGS,
            format!("{} is not {}", body.signature(), T::SIGNATURE),
        )
    })
}

/// Whether `interface` in `introspection` has `method`.
///
/// # Errors
/// `UnknownInterface` or `UnknownMethod` when it does not.
pub fn has_method(introspection: &str, interface: &str, method: &str) -> Result<(), Refusal> {
    let start = format!("<interface name=\"{interface}\">");
    let Some((_, rest)) = introspection.split_once(&start) else {
        return Err((
            error::UNKNOWN_INTERFACE,
            format!("no interface {interface}"),
        ));
    };
    let described = rest
        .split_once("</interface>")
        .map_or(rest, |(described, _)| described);
    if described.contains(&format!("<method name=\"{method}\"")) {
        Ok(())
    } else {
        Err((
            error::UNKNOWN_METHOD,
            format!("no method {interface}.{method}"),
        ))
    }
}

/// How `path` introspects on a bus where one object is served, at
/// `served`, as `introspection`: the object itself, or the node leading
/// to it.
pub fn introspect(path: &str, served: &str, introspection: &str) -> String {
    if path == served {
        return introspection.to_owned();
    }
    let below = if path == "/" {
        Some(served.trim_start_matches('/'))
    } else {
        served
            .strip_prefix(path)
            .and_then(|rest| rest.strip_prefix('/'))
    };
    match below.and_then(|below| below.split('/').next()) {
        Some(child) => format!("<node><node name=\"{child}\"/></node>"),
        None => "<node/>".to_owned(),
    }
}

/// The answer to `call` made to a connection serving the one object at
/// `served`, described by `introspection`, when it is not one of the
/// object's own methods: the standard interfaces, other paths, methods it
/// does not have. None for a method of its own, with its interface.
pub fn standard(
    call: &Message,
    served: &str,
    introspection: &str,
) -> Option<Result<Return, Refusal>> {
    let header = call.header();
    let (path, member) = (header.path()?.as_str(), header.member()?.as_str());
    let interface = header.interface().map_or("", |name| name.as_str());
    Some(match interface {
        PEER => peer(member),
        INTROSPECTABLE if member == "Introspect" => {
            Ok(Return::with((introspect(path, served, introspection),)))
        }
        _ if path != served => Err((error::UNKNOWN_OBJECT, format!("no object {path}"))),
        interface => match has_method(introspection, interface, member) {
            Ok(()) => return None,
            Err(unknown) => Err(unknown),
        },
    })
}

/// The standard interface every peer answers.
///
/// # Errors
/// `UnknownMethod` for what it does not have.
pub fn peer(member: &str) -> Result<Return, Refusal> {
    match member {
        "Ping" => Ok(Return::empty()),
        "GetMachineId" => machine_id()
            .map(|id| Return::with((id,)))
            .ok_or_else(|| (error::FAILED, "no machine id".to_owned())),
        member => Err((error::UNKNOWN_METHOD, format!("no method {member}"))),
    }
}

/// The signals `member` of `interface` that `sender` sends from `path`,
/// any member for none and from anyone for no sender; listened for once
/// this is ready.
///
/// # Errors
/// When they cannot be listened for.
pub async fn signals(
    bus: &Connection,
    (sender, path, interface): (Option<&str>, &str, &str),
    member: Option<&str>,
) -> zbus::Result<impl Stream<Item = Message> + use<>> {
    let mut rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .path(path)?
        .interface(interface)?;
    if let Some(sender) = sender {
        rule = rule.sender(sender)?;
    }
    if let Some(member) = member {
        rule = rule.member(member)?;
    }
    let stream = MessageStream::for_match_rule(rule.build(), bus, None).await?;
    Ok(stream.filter_map(|message| std::future::ready(message.ok())))
}

/// Calls `written` each time dconf writes a key at or under `under`, a
/// path such as `/system/proxy/`, until the task is dropped: the settings
/// of a schema that lives there changed. Settings objects tell their
/// changes on a main context nothing runs here, so these are heard from
/// the writer's own signal.
pub fn follow_dconf(under: String, written: impl Fn() + 'static) -> Task {
    Task::start(async move {
        let notified = match session().await {
            Ok(bus) => dconf_written(&bus, under.clone()).await,
            Err(error) => Err(error),
        };
        match notified {
            Ok(notified) => {
                let mut notified = std::pin::pin!(notified);
                while notified.next().await.is_some() {
                    written();
                }
            }
            Err(error) => tracing::warn!("changes to {under} are not followed: {error}"),
        }
    })
}

async fn dconf_written(
    bus: &Connection,
    under: String,
) -> zbus::Result<impl Stream<Item = ()> + use<>> {
    let notified = signals(
        bus,
        (None, "/ca/desrt/dconf/Writer/user", "ca.desrt.dconf.Writer"),
        Some("Notify"),
    )
    .await?;
    Ok(notified.filter_map(move |message| {
        let written = body::<(String, Vec<String>, String)>(&message)
            .is_some_and(|(prefix, changes, _)| dconf_touches(&prefix, &changes, &under));
        std::future::ready(written.then_some(()))
    }))
}

fn dconf_touches(prefix: &str, changes: &[String], under: &str) -> bool {
    let touches =
        |path: &str| path.starts_with(under) || (path.ends_with('/') && under.starts_with(path));
    if changes.is_empty() {
        return touches(prefix);
    }
    changes
        .iter()
        .any(|change| touches(&format!("{prefix}{change}")))
}

/// Calls `method` of `interface` of `service`'s object at `path`, letting
/// the service ask for authorization, as through polkit's agent, while the
/// call waits for its answer.
///
/// # Errors
/// When the call fails or is refused.
pub async fn ask_authorized<R: DeserializeOwned + Type>(
    bus: &Connection,
    (service, path, interface): (&str, &str, &str),
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<R> {
    let proxy: zbus::Proxy<'_> = zbus::proxy::Builder::new(bus)
        .destination(service)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    proxy
        .call_with_flags::<_, _, R>(method, MethodFlags::AllowInteractiveAuth.into(), body)
        .await?
        .ok_or_else(|| zbus::Error::Failure(format!("{method} gave no answer")))
}

/// The properties of `interface` of `service`'s object at `path`: as they
/// are once this is ready, and again after each change and as the service
/// comes and goes; none while it is gone. With `start`, the first read
/// starts a service D-Bus can start that is not running.
///
/// # Errors
/// When they cannot be followed.
pub async fn watch_properties(
    bus: &Connection,
    (service, path, interface): (&str, &str, &str),
    start: bool,
) -> zbus::Result<impl Stream<Item = Properties> + use<>> {
    enum Told {
        There(bool),
        Changed(Message),
    }
    let changed = signals(
        bus,
        (Some(service), path, PROPERTIES),
        Some("PropertiesChanged"),
    )
    .await?
    .map(Told::Changed);
    let mut there = Box::pin(presence(bus, service).await?);
    let running = there.next().await.unwrap_or(false);
    let now = if running || start {
        properties(bus, service, path, interface).await
    } else {
        Properties::new()
    };
    let names = (service.to_owned(), path.to_owned(), interface.to_owned());
    let told = futures_util::stream::select(there.map(Told::There), changed);
    let later = futures_util::stream::unfold(
        (Box::pin(told), now.clone(), bus.clone(), names),
        move |(mut told, mut now, bus, names)| async move {
            let told_now = told.next().await?;
            let reread = match told_now {
                Told::There(false) => {
                    now.clear();
                    false
                }
                Told::There(true) => true,
                Told::Changed(signal) => match body::<(String, Properties, Vec<String>)>(&signal) {
                    Some((of, _, _)) if of != names.2 => {
                        return Some((None, (told, now, bus, names)));
                    }
                    Some((_, changed, invalidated)) => {
                        now.extend(changed);
                        !invalidated.is_empty()
                    }
                    None => false,
                },
            };
            if reread {
                now = properties(&bus, &names.0, &names.1, &names.2).await;
            }
            Some((Some(now.clone()), (told, now, bus, names)))
        },
    )
    .filter_map(std::future::ready);
    Ok(futures_util::stream::once(std::future::ready(now)).chain(later))
}

/// What `GetManagedObjects` answers: each object's interfaces with their
/// properties.
pub type Objects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

/// `service`'s objects under `root`: as they are once this is ready, and
/// again after each change it tells of, and as it comes and goes; none
/// while it is gone.
///
/// # Errors
/// When they cannot be followed.
pub async fn watch_objects(
    bus: &Connection,
    service: &str,
    root: &str,
) -> zbus::Result<impl Stream<Item = Objects> + use<>> {
    enum Told {
        There(bool),
        Said(Message),
    }
    let there = presence(bus, service).await?.map(Told::There);
    let said = signals_of(bus, service).await?.map(Told::Said);
    let told = Box::pin(futures_util::stream::select(there, said));
    let names = (bus.clone(), service.to_owned(), root.to_owned());
    Ok(futures_util::stream::unfold(
        (told, Objects::new(), names),
        |(mut told, mut objects, names)| async move {
            loop {
                let reread = match told.next().await? {
                    Told::There(false) => {
                        objects.clear();
                        false
                    }
                    Told::There(true) => true,
                    Told::Said(signal) => match merged(&mut objects, &signal, &names.2) {
                        Some(reread) => reread,
                        None => continue,
                    },
                };
                if reread {
                    objects = managed_objects(&names).await;
                }
                return Some((objects.clone(), (told, objects, names)));
            }
        },
    ))
}

fn merged(objects: &mut Objects, signal: &Message, root: &str) -> Option<bool> {
    let header = signal.header();
    let path = header.path()?;
    if root != "/" && path.as_str() != root && !path.starts_with(&format!("{root}/")) {
        return None;
    }
    match (header.interface()?.as_str(), header.member()?.as_str()) {
        (PROPERTIES, "PropertiesChanged") => {
            let (interface, changed, invalidated) =
                body::<(String, Properties, Vec<String>)>(signal)?;
            let properties = objects
                .get_mut(&OwnedObjectPath::from(path.to_owned()))?
                .get_mut(&interface)?;
            properties.extend(changed);
            Some(!invalidated.is_empty())
        }
        (OBJECT_MANAGER, "InterfacesAdded") => {
            let (object, added) = body::<(OwnedObjectPath, HashMap<String, Properties>)>(signal)?;
            objects.entry(object).or_default().extend(added);
            Some(false)
        }
        (OBJECT_MANAGER, "InterfacesRemoved") => {
            let (object, removed) = body::<(OwnedObjectPath, Vec<String>)>(signal)?;
            if let Some(interfaces) = objects.get_mut(&object) {
                interfaces.retain(|interface, _| !removed.contains(interface));
                if interfaces.is_empty() {
                    objects.remove(&object);
                }
            }
            Some(false)
        }
        _ => None,
    }
}

async fn managed_objects((bus, service, root): &(Connection, String, String)) -> Objects {
    let read = bus
        .call_method(
            Some(service.as_str()),
            root.as_str(),
            Some(OBJECT_MANAGER),
            "GetManagedObjects",
            &(),
        )
        .await
        .and_then(|reply| reply.body().deserialize::<(Objects,)>());
    match read {
        Ok((objects,)) => objects,
        Err(error) => {
            tracing::debug!("the objects of {service} are not read: {error}");
            Objects::new()
        }
    }
}

/// The signals `service` sends while it owns its name, from once this is
/// ready. The bus is asked only for signals from the name, but signals
/// another rule of the connection asks for come in beside them unchecked:
/// these are told apart by the unique name owning it.
///
/// # Errors
/// When they cannot be listened for.
pub async fn signals_of(
    bus: &Connection,
    service: &str,
) -> zbus::Result<impl Stream<Item = Message> + use<>> {
    enum Told {
        Owner(Option<String>),
        Said(Message),
    }
    let rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .sender(service)?
        .build();
    let said = MessageStream::for_match_rule(rule, bus, None)
        .await?
        .filter_map(|message| std::future::ready(message.ok().map(Told::Said)));
    let owners = DBusProxy::builder(bus)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let changes = owners
        .receive_name_owner_changed_with_args(&[(0, service)])
        .await?
        .filter_map(|change| {
            let owner = change
                .args()
                .ok()
                .map(|args| args.new_owner().as_ref().map(ToString::to_string));
            std::future::ready(owner.map(Told::Owner))
        });
    let now = owners
        .get_name_owner(BusName::try_from(service)?)
        .await
        .ok()
        .map(|owner| owner.to_string());
    let told = futures_util::stream::select(changes, said);
    Ok(told
        .scan(now, |owner, told| {
            let signal = match told {
                Told::Owner(new) => {
                    *owner = new;
                    None
                }
                Told::Said(signal) => {
                    let from = signal.header().sender().map(ToString::to_string);
                    (owner.is_some() && from == *owner).then_some(signal)
                }
            };
            std::future::ready(Some(signal))
        })
        .filter_map(std::future::ready))
}

/// What `message` carries, as `T`.
pub fn body<T: DeserializeOwned + Type>(message: &Message) -> Option<T> {
    message.body().deserialize().ok()
}

/// The machine's D-Bus id, as the Peer interface every object answers
/// tells it.
pub fn machine_id() -> Option<String> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|file| std::fs::read_to_string(file).ok())
        .map(|id| id.trim().to_owned())
}

/// The session bus, over one connection the process shares.
///
/// # Errors
/// When there is no session bus.
pub async fn session() -> zbus::Result<Connection> {
    static SESSION: Mutex<Option<Connection>> = Mutex::new(None);
    shared(&SESSION, Connection::session()).await
}

/// The system bus, over one connection the process shares.
///
/// # Errors
/// When there is no system bus.
pub async fn system() -> zbus::Result<Connection> {
    static SYSTEM: Mutex<Option<Connection>> = Mutex::new(None);
    shared(&SYSTEM, Connection::system()).await
}

async fn shared(
    kept: &Mutex<Option<Connection>>,
    connecting: impl Future<Output = zbus::Result<Connection>>,
) -> zbus::Result<Connection> {
    let kept_now = || kept.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(connection) = kept_now().as_ref() {
        return Ok(connection.clone());
    }
    let connection = connecting.await?;
    // Two first askers at once each connect; the first kept is shared.
    Ok(kept_now().get_or_insert(connection).clone())
}

/// An object's properties by name, as `GetAll` gives them.
pub type Properties = HashMap<String, OwnedValue>;

/// `value` as a property holds it.
///
/// # Panics
/// Never: only a file descriptor cannot be owned, and properties built
/// here hold none.
pub fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    OwnedValue::try_from(value.into()).expect("a value without a file descriptor is owned")
}

/// The property `key` of `properties` as `T`, if it is one.
pub fn get<T: TryFrom<OwnedValue>>(properties: &Properties, key: &str) -> Option<T> {
    properties.get(key)?.try_clone().ok()?.try_into().ok()
}

/// The object path `key` of `properties`, the root for none.
pub fn path_of(properties: &Properties, key: &str) -> String {
    get::<OwnedObjectPath>(properties, key).map_or_else(|| "/".to_owned(), |path| path.to_string())
}

/// The object paths `key` of `properties`.
pub fn paths_of(properties: &Properties, key: &str) -> Vec<String> {
    get::<Vec<OwnedObjectPath>>(properties, key)
        .unwrap_or_default()
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// The properties of `interface` of `service`'s object at `path`; none when
/// they cannot be read.
pub async fn properties(
    bus: &Connection,
    service: &str,
    path: &str,
    interface: &str,
) -> Properties {
    let read = bus
        .call_method(
            Some(service),
            path,
            Some(PROPERTIES),
            "GetAll",
            &(interface,),
        )
        .await
        .and_then(|reply| reply.body().deserialize::<(Properties,)>());
    match read {
        Ok((properties,)) => properties,
        Err(error) => {
            tracing::debug!("{interface} of {service} at {path} is not read: {error}");
            Properties::new()
        }
    }
}

/// Whether `name` has an owner on the bus: as it is once this is ready,
/// then each time it comes or goes.
///
/// # Errors
/// When it cannot be followed.
pub async fn presence(
    bus: &Connection,
    name: &str,
) -> zbus::Result<impl Stream<Item = bool> + use<>> {
    Ok(owners(bus, name).await?.map(|owner| owner.is_some()))
}

/// The unique name owning `name` on the bus, none while nobody does: as
/// it is once this is ready, then each time it changes.
///
/// # Errors
/// When it cannot be followed.
pub async fn owners(
    bus: &Connection,
    name: &str,
) -> zbus::Result<impl Stream<Item = Option<String>> + use<>> {
    let owners = DBusProxy::builder(bus)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let changes = owners
        .receive_name_owner_changed_with_args(&[(0, name)])
        .await?
        .filter_map(|change| {
            let owner = change.args().ok().map(|args| {
                args.new_owner()
                    .as_ref()
                    .map(|owner| owner.as_str().to_owned())
            });
            std::future::ready(owner)
        });
    let now = owners
        .get_name_owner(BusName::try_from(name)?)
        .await
        .ok()
        .map(|owner| owner.as_str().to_owned());
    Ok(futures_util::stream::once(std::future::ready(now)).chain(changes))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_dconf_write_touches_the_keys_and_folders_it_names() {
        let changes = |names: &[&str]| {
            names
                .iter()
                .map(|&name| name.to_owned())
                .collect::<Vec<_>>()
        };
        let under = "/system/proxy/";
        assert!(super::dconf_touches("/system/proxy/mode", &[], under));
        assert!(super::dconf_touches(
            "/system/proxy/",
            &changes(&["http/host", "mode"]),
            under
        ));
        assert!(super::dconf_touches(
            "/system/",
            &changes(&["proxy/http/port"]),
            under
        ));
        assert!(super::dconf_touches("/", &[], under));
        assert!(super::dconf_touches("/system/", &[], under));
        assert!(!super::dconf_touches("/system/locale/region", &[], under));
        assert!(!super::dconf_touches(
            "/system/",
            &changes(&["locale/region"]),
            under
        ));
    }

    use zbus::zvariant::{ObjectPath, Str};

    use super::*;

    fn told(values: Vec<(&str, Value<'static>)>) -> Properties {
        values
            .into_iter()
            .map(|(key, value)| (key.to_owned(), OwnedValue::try_from(value).unwrap()))
            .collect()
    }

    #[test]
    fn properties_are_read_as_the_types_they_are() {
        let properties = told(vec![
            ("State", Value::from(100_u32)),
            ("Strength", Value::from(70_u8)),
            ("Name", Value::from(Str::from("wired"))),
            ("Ssid", Value::from(b"home".to_vec())),
            (
                "Devices",
                Value::from(vec![ObjectPath::from_static_str_unchecked("/d/1")]),
            ),
            (
                "Active",
                Value::from(ObjectPath::from_static_str_unchecked("/a/2")),
            ),
            ("Pairs", Value::from(vec![(4_u32, 8_u32)])),
            ("Signal", Value::from((64_u32, true))),
            ("Retries", Value::from(HashMap::from([(2_u32, 3_u32)]))),
        ]);
        assert_eq!(get::<u32>(&properties, "State"), Some(100));
        assert_eq!(get::<u8>(&properties, "Strength"), Some(70));
        assert_eq!(get::<String>(&properties, "Name").as_deref(), Some("wired"));
        assert_eq!(get::<Vec<u8>>(&properties, "Ssid"), Some(b"home".to_vec()));
        assert_eq!(paths_of(&properties, "Devices"), ["/d/1"]);
        assert_eq!(path_of(&properties, "Active"), "/a/2");
        assert_eq!(path_of(&properties, "Missing"), "/");
        assert_eq!(
            get::<Vec<(u32, u32)>>(&properties, "Pairs"),
            Some(vec![(4, 8)])
        );
        assert_eq!(get::<(u32, bool)>(&properties, "Signal"), Some((64, true)));
        assert_eq!(
            get::<HashMap<u32, u32>>(&properties, "Retries"),
            Some(HashMap::from([(2, 3)]))
        );
        assert_eq!(get::<u32>(&properties, "Name"), None);
    }
}
