//! Objects on the bus. zbus serves their interfaces on a thread of its own,
//! while what they stand for lives on the loop's thread: a call is handed
//! over to that thread and answered from there, and what changes there goes
//! out in the order it changed.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    pin::{Pin, pin},
    rc::{Rc, Weak},
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll, Waker},
    time::Duration,
};

use futures_util::{Stream, StreamExt, future::Either};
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
    let mut owners = pin!(owners(connection, name).await?);
    let Some(Some(initial)) = owners.next().await else {
        return Ok(());
    };
    while let Some(owner) = owners.next().await {
        if owner.as_deref() != Some(initial.as_str()) {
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
    pub const LIMITS_EXCEEDED: &str = "org.freedesktop.DBus.Error.LimitsExceeded";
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
/// this is ready. A sender's well-known name stands for whoever owns it
/// when each signal comes, as for [`signals_of`].
///
/// # Errors
/// When they cannot be listened for.
/// An item from a continuously drained D-Bus signal stream that exposes queue
/// overflow so callers can reconcile missed signals.
#[derive(Debug)]
pub enum SignalEvent {
    Message(Message),
    Overflow,
}

/// The signals of `interface` on `path` from `sender` (any sender when
/// none), matching `member` when given, exposing queue overflow events.
///
/// # Errors
/// When they cannot be listened for.
pub async fn signals_with_overflow(
    bus: &Connection,
    (sender, path, interface): (Option<&str>, &str, &str),
    member: Option<&str>,
) -> zbus::Result<impl Stream<Item = SignalEvent> + use<>> {
    let mut rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .path(path)?
        .interface(interface)?;
    if let Some(member) = member {
        rule = rule.member(member)?;
    }
    Ok(followed_drained(bus, sender, rule)
        .await?
        .map(|item| match item {
            Drained::Item(message) => SignalEvent::Message(message),
            Drained::Overflow(_) => SignalEvent::Overflow,
        }))
}

/// The signals of `interface` on `path` from `sender` (any sender when
/// none), matching `member` when given.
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
    if let Some(member) = member {
        rule = rule.member(member)?;
    }
    followed(bus, sender, rule).await
}

/// Messages held per continuously drained D-Bus stream before older unread
/// items are dropped and an overflow sequence is reported.
const MAX_QUEUED_SIGNALS: usize = 256;

#[derive(Debug)]
enum Drained<T> {
    Item(T),
    Overflow(message::Sequence),
}

struct QueueState<T> {
    items: VecDeque<T>,
    overflow_at: Option<message::Sequence>,
    closed: bool,
    waker: Option<Waker>,
}

struct DrainedStream<T> {
    shared: Arc<Mutex<QueueState<T>>>,
    _task: zbus::Task<()>,
}

impl<T> Stream for DrainedStream<T> {
    type Item = Drained<T>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(seq) = state.overflow_at.take() {
            return Poll::Ready(Some(Drained::Overflow(seq)));
        }
        if let Some(item) = state.items.pop_front() {
            return Poll::Ready(Some(Drained::Item(item)));
        }
        if state.closed {
            return Poll::Ready(None);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

fn push_bounded(state: &mut QueueState<Message>, message: Message) {
    if state.items.len() >= MAX_QUEUED_SIGNALS
        && let Some(dropped) = state.items.pop_front()
    {
        let seq = dropped.recv_position();
        state.overflow_at = Some(state.overflow_at.map_or(seq, |prev| prev.max(seq)));
    }
    state.items.push_back(message);
}

fn drain_messages<S>(
    bus: &Connection,
    name: &'static str,
    initial: Vec<Message>,
    stream: S,
) -> DrainedStream<Message>
where
    S: Stream<Item = Message> + Send + 'static,
{
    let mut state = QueueState {
        items: VecDeque::new(),
        overflow_at: None,
        closed: false,
        waker: None,
    };
    for message in initial {
        push_bounded(&mut state, message);
    }
    let shared = Arc::new(Mutex::new(state));
    let sink = Arc::clone(&shared);
    let task = bus.executor().spawn(
        async move {
            let mut stream = pin!(stream);
            while let Some(message) = stream.next().await {
                let mut state = sink.lock().unwrap_or_else(PoisonError::into_inner);
                push_bounded(&mut state, message);
                if let Some(waker) = state.waker.take() {
                    waker.wake();
                }
            }
            let mut state = sink.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            if let Some(waker) = state.waker.take() {
                waker.wake();
            }
        },
        name,
    );
    DrainedStream {
        shared,
        _task: task,
    }
}

type OwnerChange = (message::Sequence, Option<String>);

struct OwnerState {
    lost: Option<message::Sequence>,
    latest: Option<OwnerChange>,
    closed: bool,
    waker: Option<Waker>,
}

struct OwnerStream {
    shared: Arc<Mutex<OwnerState>>,
    _task: zbus::Task<()>,
}

impl Stream for OwnerStream {
    type Item = OwnerChange;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lost_seq) = state.lost.take()
            && let Some((latest_seq, Some(_))) = &state.latest
            && lost_seq < *latest_seq
        {
            return Poll::Ready(Some((lost_seq, None)));
        }
        if let Some(value) = state.latest.take() {
            return Poll::Ready(Some(value));
        }
        if state.closed {
            return Poll::Ready(None);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

fn drain_owners<S>(bus: &Connection, name: &'static str, stream: S) -> OwnerStream
where
    S: Stream<Item = OwnerChange> + Send + 'static,
{
    let shared = Arc::new(Mutex::new(OwnerState {
        lost: None,
        latest: None,
        closed: false,
        waker: None,
    }));
    let sink = Arc::clone(&shared);
    let task = bus.executor().spawn(
        async move {
            let mut stream = pin!(stream);
            while let Some((seq, owner)) = stream.next().await {
                let mut state = sink.lock().unwrap_or_else(PoisonError::into_inner);
                if owner.is_none() {
                    state.lost = Some(seq);
                }
                state.latest = Some((seq, owner));
                if let Some(waker) = state.waker.take() {
                    waker.wake();
                }
            }
            let mut state = sink.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            if let Some(waker) = state.waker.take() {
                waker.wake();
            }
        },
        name,
    );
    OwnerStream {
        shared,
        _task: task,
    }
}

async fn followed(
    bus: &Connection,
    sender: Option<&str>,
    rule: zbus::match_rule::Builder<'_>,
) -> zbus::Result<impl Stream<Item = Message> + use<>> {
    Ok(followed_drained(bus, sender, rule)
        .await?
        .filter_map(|item| {
            let message = match item {
                Drained::Item(message) => Some(message),
                Drained::Overflow(_) => {
                    tracing::debug!("dropped unread D-Bus signals past {MAX_QUEUED_SIGNALS}");
                    None
                }
            };
            std::future::ready(message)
        }))
}

/// The signals `rule` matches from `sender`, continuously drained on zbus's
/// executor into a bounded queue so unread signals never stall the connection.
async fn followed_drained(
    bus: &Connection,
    sender: Option<&str>,
    rule: zbus::match_rule::Builder<'_>,
) -> zbus::Result<DrainedStream<Message>> {
    let name = match sender.map(BusName::try_from).transpose()? {
        Some(BusName::WellKnown(name)) => name,
        unique => {
            let rule = match unique {
                Some(sender) => rule.sender(sender)?,
                None => rule,
            };
            let said = MessageStream::for_match_rule(rule.build(), bus, None).await?;
            return Ok(drain_messages(
                bus,
                "bus-signals",
                Vec::new(),
                said.filter_map(|message| std::future::ready(message.ok())),
            ));
        }
    };
    let changes = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .sender("org.freedesktop.DBus")?
        .path("/org/freedesktop/DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, name.as_str())?
        .build();
    let mut changes = MessageStream::for_match_rule(changes, bus, None).await?;
    let mut kept = Vec::new();
    let said = draining(
        MessageStream::for_match_rule(rule.sender(name.clone())?.build(), bus, None),
        &mut changes,
        |change| kept.extend(change.ok().map(BusEvent::Owner)),
    )
    .await?;
    let mut heard = Box::pin(ordered_stream::join(
        ordered_stream::OrderedStreamExt::map(said, |said| said.map(BusEvent::Said)),
        ordered_stream::OrderedStreamExt::map(changes, |change| change.map(BusEvent::Owner)),
    ));
    let asked = (name.as_str(),);
    let call = bus.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetNameOwner",
        &asked,
    );
    let mut hearing = ordered_stream::OrderedStreamExt::into_stream(heard.as_mut());
    let answer = draining(call, &mut hearing, |heard| {
        kept.extend(heard.ok());
    })
    .await;
    let (reply, owner) = match answer {
        Ok(reply) => {
            let owner = body::<String>(&reply);
            (reply, owner)
        }
        Err(zbus::Error::MethodError(_, _, reply)) => (reply, None),
        Err(error) => return Err(error),
    };
    let answered = reply.recv_position();
    // Taken too, at once: what came before the answer but was still queued.
    loop {
        let before = std::future::poll_fn(|context| {
            std::task::Poll::Ready(ordered_stream::OrderedStream::poll_next_before(
                heard.as_mut(),
                context,
                Some(&answered),
            ))
        });
        match futures_util::FutureExt::now_or_never(before) {
            Some(std::task::Poll::Ready(ordered_stream::PollResult::Item { data, .. })) => {
                kept.extend(data.ok());
            }
            _ => break,
        }
    }
    kept.sort_by_key(|heard| heard.message().recv_position());
    let (before, after): (Vec<BusEvent>, Vec<BusEvent>) = kept
        .into_iter()
        .partition(|heard| heard.message().recv_position() < answered);
    let earlier = said_before(before, owner.clone());
    let later = futures_util::stream::iter(after)
        .chain(
            ordered_stream::OrderedStreamExt::into_stream(heard)
                .filter_map(|heard| std::future::ready(heard.ok())),
        )
        .scan(owner, |owner, heard| {
            let said = match heard {
                BusEvent::Owner(change) => {
                    *owner = new_owner(&change);
                    None
                }
                BusEvent::Said(said) => from(&said, owner.as_deref()).then_some(said),
            };
            std::future::ready(Some(said))
        })
        .filter_map(std::future::ready);
    Ok(drain_messages(bus, "bus-signals", earlier, later))
}

enum BusEvent {
    Said(Message),
    Owner(Message),
}

impl BusEvent {
    fn message(&self) -> &Message {
        let (Self::Said(message) | Self::Owner(message)) = self;
        message
    }
}

fn said_before(before: Vec<BusEvent>, owner: Option<String>) -> Vec<Message> {
    let mut then = owner;
    let mut earlier = Vec::new();
    for heard in before.into_iter().rev() {
        match heard {
            BusEvent::Owner(change) => then = old_owner(&change),
            BusEvent::Said(said) if from(&said, then.as_deref()) => earlier.push(said),
            BusEvent::Said(_) => {}
        }
    }
    earlier.reverse();
    earlier
}

fn from(said: &Message, owner: Option<&str>) -> bool {
    owner.is_some() && said.header().sender().map(zbus::names::UniqueName::as_str) == owner
}

fn old_owner(change: &Message) -> Option<String> {
    body::<(String, String, String)>(change)
        .map(|(_, old, _)| old)
        .filter(|old| !old.is_empty())
}

fn new_owner(change: &Message) -> Option<String> {
    body::<(String, String, String)>(change)
        .map(|(_, _, new)| new)
        .filter(|new| !new.is_empty())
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

type PresenceEvent = (Option<message::Sequence>, bool);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchStep {
    Skip,
    Emit,
    Reread,
}

fn step_presence<T>(
    present: &mut bool,
    cut: &Cut,
    state: &mut T,
    clear: impl FnOnce(&mut T),
    (seq, now): PresenceEvent,
) -> WatchStep {
    *present = now;
    if let Some(seq) = seq {
        cut.advance(seq);
    }
    if now {
        WatchStep::Reread
    } else {
        clear(state);
        WatchStep::Emit
    }
}

fn step_signal<T>(
    present: bool,
    cut: &Cut,
    event: Drained<Message>,
    apply: impl FnOnce(&Message, &mut T) -> Option<bool>,
    state: &mut T,
) -> WatchStep {
    if !present {
        return WatchStep::Skip;
    }
    match event {
        Drained::Overflow(seq) => {
            if cut.passes_sequence(seq) {
                WatchStep::Reread
            } else {
                WatchStep::Skip
            }
        }
        Drained::Item(signal) => {
            if !cut.passes(&signal) {
                return WatchStep::Skip;
            }
            match apply(&signal, state) {
                Some(true) => WatchStep::Reread,
                Some(false) => WatchStep::Emit,
                None => WatchStep::Skip,
            }
        }
    }
}

struct PropertyTarget {
    bus: Connection,
    service: String,
    path: String,
    interface: String,
}

fn apply_properties_changed(
    interface: &str,
    signal: &Message,
    now: &mut Properties,
) -> Option<bool> {
    match body::<(String, Properties, Vec<String>)>(signal) {
        Some((of, _, _)) if of != interface => None,
        Some((_, delta, invalidated)) => {
            now.extend(delta);
            Some(!invalidated.is_empty())
        }
        None => Some(false),
    }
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
    let cut = Cut::default();
    let rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .path(path)?
        .interface(PROPERTIES)?
        .member("PropertiesChanged")?;
    let changed = followed_drained(bus, Some(service), rule).await?;
    let mut there = Box::pin(presence_sequenced(bus, service).await?);
    let (init_seq, running) = there.next().await.unwrap_or((None, false));
    if let Some(seq) = init_seq {
        cut.advance(seq);
    }
    let target = PropertyTarget {
        bus: bus.clone(),
        service: service.to_owned(),
        path: path.to_owned(),
        interface: interface.to_owned(),
    };
    let (now, present) = if running || start {
        read_properties(&target, &cut, &mut there, running).await
    } else {
        (Properties::new(), false)
    };
    let later = futures_util::stream::unfold(
        (there, changed, now.clone(), present, target),
        move |(mut there, mut changed, mut now, mut present, target)| {
            let cut = cut.clone();
            async move {
                loop {
                    let step = next_property_step(
                        &target,
                        &cut,
                        &mut there,
                        &mut changed,
                        &mut now,
                        &mut present,
                    )
                    .await?;
                    match step {
                        WatchStep::Skip => continue,
                        WatchStep::Emit => {}
                        WatchStep::Reread => {
                            (now, present) =
                                read_properties(&target, &cut, &mut there, present).await;
                        }
                    }
                    return Some((now.clone(), (there, changed, now, present, target)));
                }
            }
        },
    );
    Ok(futures_util::stream::once(std::future::ready(now)).chain(later))
}

async fn next_property_step(
    target: &PropertyTarget,
    cut: &Cut,
    there: &mut (impl Stream<Item = PresenceEvent> + Unpin),
    changed: &mut (impl Stream<Item = Drained<Message>> + Unpin),
    now: &mut Properties,
    present: &mut bool,
) -> Option<WatchStep> {
    match futures_util::future::select(there.next(), changed.next()).await {
        Either::Left((None, _)) | Either::Right((None, _)) => None,
        Either::Left((Some(event), _)) => {
            Some(step_presence(present, cut, now, HashMap::clear, event))
        }
        Either::Right((Some(event), _)) => Some(step_signal(
            *present,
            cut,
            event,
            |signal, props| apply_properties_changed(&target.interface, signal, props),
            now,
        )),
    }
}

async fn read_state(
    call: impl AsyncFn() -> zbus::Result<Message>,
    cut: &Cut,
    there: &mut (impl Stream<Item = PresenceEvent> + Unpin),
) -> Option<zbus::Result<Message>> {
    loop {
        let mut present = None;
        let answer = draining(call(), there, |(seq, now)| {
            if let Some(seq) = seq {
                cut.advance(seq);
            }
            present = Some(now);
        })
        .await;
        cut.answered(&answer);
        match present {
            Some(true) => {}
            Some(false) => return None,
            None => return Some(answer),
        }
    }
}

async fn read_properties(
    target: &PropertyTarget,
    cut: &Cut,
    there: &mut (impl Stream<Item = PresenceEvent> + Unpin),
    was_present: bool,
) -> (Properties, bool) {
    let call = async || {
        get_all(
            &target.bus,
            &target.service,
            &target.path,
            &target.interface,
        )
        .await
    };
    match read_state(call, cut, there).await {
        Some(answer) => {
            let present = was_present || answer.is_ok();
            (
                properties_in(answer, &target.service, &target.path, &target.interface),
                present,
            )
        }
        None => (Properties::new(), false),
    }
}

/// How long in-flight calls have to be answered when flushing before exit.
const FLUSH_WITHIN: Duration = Duration::from_secs(25);

static IN_FLIGHT: Mutex<Option<(async_channel::Sender<()>, async_channel::Receiver<()>)>> =
    Mutex::new(None);

/// Calls `method` of `interface` on `service`'s object at `path`, logging only
/// when it fails. Runs on zbus's own executor so calls made as an app quits
/// still complete once [`flush`] runs.
pub fn call(
    connection: &Connection,
    (service, path, interface): (&str, &str, &str),
    method: &str,
    body: impl Serialize + DynamicType + Send + Sync + 'static,
) {
    let in_flight = IN_FLIGHT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(|| async_channel::bounded(1))
        .0
        .clone();
    let bus = connection.clone();
    let names = [service, path, interface, method].map(str::to_owned);
    connection
        .executor()
        .spawn(
            async move {
                let [service, path, interface, method] = &names;
                let called = bus
                    .call_method(
                        Some(service.as_str()),
                        path.as_str(),
                        Some(interface.as_str()),
                        method.as_str(),
                        &body,
                    )
                    .await;
                if let Err(error) = called {
                    tracing::warn!("{interface} {method} failed: {error}");
                }
                drop(in_flight);
            },
            "call",
        )
        .detach();
}

/// Waits for calls started with [`call`] or [`set_property`] to be answered,
/// before quitting.
pub fn flush() {
    let Some((sender, in_flight)) = IN_FLIGHT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    else {
        return;
    };
    drop(sender);
    let answered = zbus::block_on(async {
        let (answered, waited) = (
            pin!(in_flight.recv()),
            pin!(async_io::Timer::after(FLUSH_WITHIN)),
        );
        matches!(
            futures_util::future::select(answered, waited).await,
            Either::Left(_)
        )
    });
    if !answered {
        tracing::warn!("calls on the bus were not answered before quitting");
    }
}

/// Sets the property `name` of `interface` on `service`'s object at `path`,
/// logging only when it fails.
pub fn set_property(
    connection: &Connection,
    (service, path, interface): (&str, &str, &str),
    name: &str,
    value: OwnedValue,
) {
    call(
        connection,
        (service, path, PROPERTIES),
        "Set",
        (interface.to_owned(), name.to_owned(), value),
    );
}

/// An interface of a service's object, with its properties as last told:
/// none while the service is not there.
#[derive(Clone)]
pub struct Watched(Rc<WatchedState>);

struct WatchedState {
    connection: Connection,
    service: String,
    path: String,
    interface: String,
    properties: RefCell<Properties>,
    following: RefCell<Option<Task>>,
}

impl std::fmt::Debug for Watched {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shared = &self.0;
        write!(
            formatter,
            "{} {} {}",
            shared.service, shared.path, shared.interface
        )
    }
}

/// Watches `interface` of `service`'s object at `path`, keeping its cached
/// properties updated in the background; `changed` is called after each change
/// and as the service comes and goes. With `start`, the first read starts a
/// D-Bus-activatable service.
///
/// # Errors
/// When the properties cannot be followed.
pub async fn watch(
    connection: &Connection,
    (service, path, interface): (&str, &str, &str),
    start: bool,
    changed: impl Fn(&Watched) + 'static,
) -> zbus::Result<Watched> {
    let mut watched =
        Box::pin(watch_properties(connection, (service, path, interface), start).await?);
    let now = watched.next().await.unwrap_or_default();
    let shared = Rc::new(WatchedState {
        connection: connection.clone(),
        service: service.to_owned(),
        path: path.to_owned(),
        interface: interface.to_owned(),
        properties: RefCell::new(now),
        following: RefCell::default(),
    });
    let weak = Rc::downgrade(&shared);
    let following = Task::start(async move {
        while let Some(properties) = watched.next().await {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            shared.properties.replace(properties);
            changed(&Watched(shared));
        }
    });
    shared.following.replace(Some(following));
    Ok(Watched(shared))
}

impl Watched {
    /// Whether the service behind this object is present on the bus.
    #[must_use]
    pub fn owned(&self) -> bool {
        !self.0.properties.borrow().is_empty()
    }

    /// Reads the cached property `name` as `T`.
    #[must_use]
    pub fn get<T: TryFrom<OwnedValue>>(&self, name: &str) -> Option<T> {
        get(&self.0.properties.borrow(), name)
    }

    /// Takes `value` as the property `name`, read apart from the others.
    pub fn told(&self, name: &str, value: OwnedValue) {
        self.0
            .properties
            .borrow_mut()
            .insert(name.to_owned(), value);
    }

    /// Calls `method` and waits for its answer.
    ///
    /// # Errors
    /// When the call fails or its answer does not match `R`.
    pub async fn ask<R: DeserializeOwned + Type>(
        &self,
        method: &str,
        body: &(impl Serialize + DynamicType),
    ) -> zbus::Result<R> {
        let shared = &self.0;
        shared
            .connection
            .call_method(
                Some(shared.service.as_str()),
                shared.path.as_str(),
                Some(shared.interface.as_str()),
                method,
                body,
            )
            .await?
            .body()
            .deserialize()
    }

    /// Reads the property `name` now, apart from the others.
    ///
    /// # Errors
    /// When the property cannot be read.
    pub async fn read(&self, name: &str) -> zbus::Result<OwnedValue> {
        let shared = &self.0;
        let (value,): (OwnedValue,) = shared
            .connection
            .call_method(
                Some(shared.service.as_str()),
                shared.path.as_str(),
                Some(PROPERTIES),
                "Get",
                &(shared.interface.as_str(), name),
            )
            .await?
            .body()
            .deserialize()?;
        Ok(value)
    }

    /// Calls `method`, logging only when it fails.
    pub fn call(&self, method: &str, body: impl Serialize + DynamicType + Send + Sync + 'static) {
        let shared = &self.0;
        call(
            &shared.connection,
            (&shared.service, &shared.path, &shared.interface),
            method,
            body,
        );
    }

    /// Sets property `name` to `value`, logging only when it fails.
    pub fn set_property(&self, name: &str, value: OwnedValue) {
        let shared = &self.0;
        set_property(
            &shared.connection,
            (&shared.service, &shared.path, &shared.interface),
            name,
            value,
        );
    }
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
    let cut = Cut::default();
    let said = followed_drained(
        bus,
        Some(service),
        MatchRule::builder().msg_type(message::Type::Signal),
    )
    .await?;
    let there = Box::pin(presence_sequenced(bus, service).await?);
    let names = (bus.clone(), service.to_owned(), root.to_owned());
    Ok(futures_util::stream::unfold(
        (there, said, Objects::new(), false, names),
        move |(mut there, mut said, mut objects, mut present, names)| {
            let cut = cut.clone();
            async move {
                loop {
                    let step = match futures_util::future::select(there.next(), said.next()).await {
                        Either::Left((None, _)) | Either::Right((None, _)) => return None,
                        Either::Left((Some(event), _)) => {
                            step_presence(&mut present, &cut, &mut objects, HashMap::clear, event)
                        }
                        Either::Right((Some(event), _)) => step_signal(
                            present,
                            &cut,
                            event,
                            |signal, objects| merged(objects, signal, &names.2),
                            &mut objects,
                        ),
                    };
                    match step {
                        WatchStep::Skip => continue,
                        WatchStep::Emit => {}
                        WatchStep::Reread => {
                            (objects, present) = managed_objects(&names, &cut, &mut there).await;
                        }
                    }
                    return Some((objects.clone(), (there, said, objects, present, names)));
                }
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

async fn managed_objects(
    (bus, service, root): &(Connection, String, String),
    cut: &Cut,
    there: &mut (impl Stream<Item = PresenceEvent> + Unpin),
) -> (Objects, bool) {
    let call = async || {
        bus.call_method(
            Some(service.as_str()),
            root.as_str(),
            Some(OBJECT_MANAGER),
            "GetManagedObjects",
            &(),
        )
        .await
    };
    let Some(answer) = read_state(call, cut, there).await else {
        return (Objects::new(), false);
    };
    let objects = match answer.and_then(|reply| reply.body().deserialize::<(Objects,)>()) {
        Ok((objects,)) => objects,
        Err(error) => {
            tracing::debug!("the objects of {service} are not read: {error}");
            Objects::new()
        }
    };
    (objects, true)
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
    followed(
        bus,
        Some(service),
        MatchRule::builder().msg_type(message::Type::Signal),
    )
    .await
}

/// `text` for a notification's body, which the server may read as
/// markup: escaped, so that it shows as written.
pub fn markup_escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\'' => escaped.push_str("&#39;"),
            '"' => escaped.push_str("&quot;"),
            character => escaped.push(character),
        }
    }
    escaped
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
    properties_in(
        get_all(bus, service, path, interface).await,
        service,
        path,
        interface,
    )
}

/// Asks `service` for the properties of `interface` of its object at `path`.
///
/// # Errors
/// When it does not answer with them.
pub async fn get_all(
    bus: &Connection,
    service: &str,
    path: &str,
    interface: &str,
) -> zbus::Result<Message> {
    bus.call_method(
        Some(service),
        path,
        Some(PROPERTIES),
        "GetAll",
        &(interface,),
    )
    .await
}

/// The properties `answer` to [`get_all`] holds; none when it holds none.
pub fn properties_in(
    answer: zbus::Result<Message>,
    service: &str,
    path: &str,
    interface: &str,
) -> Properties {
    let read = answer.and_then(|reply| reply.body().deserialize::<(Properties,)>());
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

async fn presence_sequenced(
    bus: &Connection,
    name: &str,
) -> zbus::Result<impl Stream<Item = PresenceEvent> + use<>> {
    Ok(owners_sequenced(bus, name)
        .await?
        .map(|(seq, owner)| (seq, owner.is_some())))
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
    Ok(owners_sequenced(bus, name).await?.map(|(_, owner)| owner))
}

async fn owners_sequenced(
    bus: &Connection,
    name: &str,
) -> zbus::Result<impl Stream<Item = (Option<message::Sequence>, Option<String>)> + use<>> {
    let owners = DBusProxy::builder(bus)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let cut = Cut::default();
    let raw = owners
        .receive_name_owner_changed_with_args(&[(0, name)])
        .await?
        .filter_map(|change| {
            let seq = change.message().recv_position();
            let next = change
                .args()
                .ok()
                .map(|args| (seq, args.new_owner().as_ref().map(ToString::to_string)));
            std::future::ready(next)
        });
    let changes = drain_owners(bus, "bus-owners", raw);
    let asked = (name,);
    let answer = bus
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &asked,
        )
        .await;
    cut.answered(&answer);
    let init_seq = match &answer {
        Ok(reply) | Err(zbus::Error::MethodError(_, _, reply)) => Some(reply.recv_position()),
        Err(_) => None,
    };
    let now = answer.ok().and_then(|reply| body::<String>(&reply));
    let changes = changes.filter_map(move |(seq, owner)| {
        let keep = cut.passes_sequence(seq);
        std::future::ready(keep.then_some((Some(seq), owner)))
    });
    Ok(futures_util::stream::once(std::future::ready((init_seq, now))).chain(changes))
}

/// Where a stream of a connection's signals goes on from after a call
/// that read the state they change. Those the connection received before
/// the answer are skipped, for the answer has them already, and those after
/// it are kept, however many are queued by the time the answer is taken.
/// Only for signals of the sender that answers whose effect the answer
/// holds: events, as of what a user did, and what others say, as the bus
/// of the sender coming or going, are never cut.
#[derive(Clone, Default)]
pub struct Cut(Rc<Cell<Option<message::Sequence>>>);

impl Cut {
    /// Whether the connection received `message` after the answer last cut
    /// at.
    pub fn passes(&self, message: &Message) -> bool {
        self.passes_sequence(message.recv_position())
    }

    fn passes_sequence(&self, seq: message::Sequence) -> bool {
        self.0.get().is_none_or(|answer| seq > answer)
    }

    /// [`Cut::passes`], for [`StreamExt::filter`].
    pub fn passing(&self) -> impl FnMut(&Message) -> std::future::Ready<bool> + use<> {
        let cut = self.clone();
        move |message| std::future::ready(cut.passes(message))
    }

    /// Awaits `call`, made on the connection `stream` is of, while taking
    /// from `stream` and dropping what it takes (see [`draining`]), then
    /// cuts at its answer.
    ///
    /// # Errors
    /// What the call fails with.
    pub async fn at<S: Stream + Unpin>(
        &self,
        call: impl Future<Output = zbus::Result<Message>>,
        stream: &mut S,
    ) -> zbus::Result<Message> {
        let answer = draining(call, stream, drop).await;
        self.answered(&answer);
        answer
    }

    fn advance(&self, seq: message::Sequence) {
        let next = self.0.get().map_or(seq, |prev| prev.max(seq));
        self.0.set(Some(next));
    }

    /// Cuts at `answer`, a refusal too.
    pub fn answered(&self, answer: &zbus::Result<Message>) {
        if let Ok(reply) | Err(zbus::Error::MethodError(_, _, reply)) = answer {
            self.advance(reply.recv_position());
        }
    }
}

/// Awaits `call` while handing `taken` what `stream` hears meanwhile. A
/// stream nobody takes from holds at most 64 messages, then stops the
/// connection's reader: the answer to `call` and to every other call on
/// the connection would wait behind it for good. The call is polled
/// first, so all that is taken came before its answer.
pub async fn draining<T, S: Stream + Unpin>(
    call: impl Future<Output = T>,
    stream: &mut S,
    mut taken: impl FnMut(S::Item),
) -> T {
    let mut call = std::pin::pin!(call);
    loop {
        match futures_util::future::select(call.as_mut(), stream.next()).await {
            futures_util::future::Either::Left((answer, _)) => return answer,
            futures_util::future::Either::Right((Some(item), _)) => taken(item),
            futures_util::future::Either::Right((None, _)) => return call.await,
        }
    }
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::{ObjectPath, Str};

    use super::*;

    #[test]
    fn text_for_a_body_shows_as_written() {
        assert_eq!(
            markup_escaped(r#"<a href="x">Tom & 'Jerry'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;Tom &amp; &#39;Jerry&#39;&lt;/a&gt;"
        );
    }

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

    fn properties_signal(interface: &str, level: u32) -> Message {
        let delta = told(vec![("Level", Value::from(level))]);
        let invalidated: Vec<String> = Vec::new();
        Message::signal("/org/example/Test", PROPERTIES, "PropertiesChanged")
            .unwrap()
            .build(&(interface, delta, invalidated))
            .unwrap()
    }

    #[test]
    fn signal_buffered_before_service_exit_does_not_repopulate_state() {
        let cut = Cut::default();
        let mut present = true;
        let mut now = told(vec![("Level", Value::from(1_u32))]);
        let stale = properties_signal("org.example.Test", 99);

        let step = step_presence(
            &mut present,
            &cut,
            &mut now,
            HashMap::clear,
            (Some(stale.recv_position()), false),
        );
        assert_eq!(step, WatchStep::Emit);
        assert!(!present);
        assert_eq!(now, HashMap::default());

        let after_exit = step_signal(
            present,
            &cut,
            Drained::Item(stale),
            |signal, state| {
                let (_, delta, invalidated) = body::<(String, Properties, Vec<String>)>(signal)?;
                state.extend(delta);
                Some(!invalidated.is_empty())
            },
            &mut now,
        );
        assert_eq!(after_exit, WatchStep::Skip);
        assert_eq!(now, HashMap::default());
    }

    #[test]
    fn overflow_buffered_before_service_exit_does_not_trigger_reread() {
        let cut = Cut::default();
        let mut present = true;
        let mut objects: Objects = HashMap::new();
        let seq = message::Sequence::default();

        let step = step_presence(
            &mut present,
            &cut,
            &mut objects,
            HashMap::clear,
            (Some(seq), false),
        );
        assert_eq!(step, WatchStep::Emit);
        assert!(!present);

        let after_exit = step_signal(
            present,
            &cut,
            Drained::Overflow(seq),
            |signal, state| merged(state, signal, "/"),
            &mut objects,
        );
        assert_eq!(after_exit, WatchStep::Skip);
        assert_eq!(objects, HashMap::default());

        // Even after a service reappears at the same or later sequence, the
        // older overflow sequence remains cut out.
        let restart = step_presence(
            &mut present,
            &cut,
            &mut objects,
            HashMap::clear,
            (Some(seq), true),
        );
        assert_eq!(restart, WatchStep::Reread);
        let stale_overflow = step_signal(
            present,
            &cut,
            Drained::Overflow(seq),
            |signal, state| merged(state, signal, "/"),
            &mut objects,
        );
        assert_eq!(stale_overflow, WatchStep::Skip);
    }
}
