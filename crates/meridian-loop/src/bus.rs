//! Objects on the bus. zbus serves their interfaces on a thread of its own,
//! while what they stand for lives on the loop's thread: a call is handed
//! over to that thread and answered from there, and what changes there goes
//! out in the order it changed.

use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};

use futures_util::StreamExt;
use zbus::{
    Connection,
    fdo::{self, DBusProxy},
    message::Message,
    names::BusName,
    proxy::CacheProperties,
    zvariant::{DynamicType, Value},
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
    pub fn new(connection: &Connection) -> Self {
        let (sender, messages) = async_channel::unbounded::<Message>();
        let connection = connection.clone();
        spawn(async move {
            while let Ok(message) = messages.recv().await {
                if let Err(error) = connection.send(&message).await {
                    tracing::warn!("could not send a signal: {error}");
                }
            }
        });
        Self(sender)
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

/// The machine's D-Bus id, as the Peer interface every object answers
/// tells it.
pub fn machine_id() -> Option<String> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|file| std::fs::read_to_string(file).ok())
        .map(|id| id.trim().to_owned())
}
