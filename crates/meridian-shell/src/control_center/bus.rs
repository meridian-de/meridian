//! Reading and calling the services the Control Center shows, over D-Bus,
//! without waiting on them.

use std::{cell::RefCell, rc::Rc};

use futures_util::StreamExt;
pub use meridian_loop::bus::Properties;
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection,
    zvariant::{DynamicType, OwnedValue, Type},
};

/// The bus a service is on.
#[derive(Clone, Copy)]
pub enum Bus {
    Session,
    System,
}

impl Bus {
    pub async fn connection(self) -> zbus::Result<Connection> {
        match self {
            Self::Session => meridian_loop::bus::session().await,
            Self::System => meridian_loop::bus::system().await,
        }
    }
}

/// An interface of a service's object, with its properties as last told:
/// none while the service is not there.
#[derive(Clone)]
pub struct Watched(Rc<Shared>);

struct Shared {
    connection: Connection,
    service: String,
    path: String,
    interface: String,
    properties: RefCell<Properties>,
    following: RefCell<Option<glib::JoinHandle<()>>>,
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

impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(following) = self.following.take() {
            following.abort();
        }
    }
}

/// Watches `interface` of `service`'s object at `path`, read in the
/// background, which the first read starts when `start` and it can be
/// started; `changed` is told after each change and as it comes and goes.
/// None when there is no bus to ask.
pub async fn watch(
    bus: Bus,
    (service, path, interface): (&str, &str, &str),
    start: bool,
    changed: impl Fn(&Watched) + 'static,
) -> Option<Watched> {
    let watched = match bus.connection().await {
        Ok(connection) => {
            meridian_loop::bus::watch_properties(&connection, (service, path, interface), start)
                .await
                .map(|watched| (connection, watched))
        }
        Err(error) => Err(error),
    };
    let (connection, watched) = watched
        .inspect_err(|error| tracing::warn!("{interface} of {service} is not followed: {error}"))
        .ok()?;
    let mut watched = Box::pin(watched);
    let now = watched.next().await.unwrap_or_default();
    let shared = Rc::new(Shared {
        connection,
        service: service.to_owned(),
        path: path.to_owned(),
        interface: interface.to_owned(),
        properties: RefCell::new(now),
        following: RefCell::default(),
    });
    let weak = Rc::downgrade(&shared);
    let following = glib::spawn_future_local(async move {
        while let Some(properties) = watched.next().await {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            shared.properties.replace(properties);
            changed(&Watched(shared));
        }
    });
    shared.following.replace(Some(following));
    Some(Watched(shared))
}

impl Watched {
    /// Takes `value` as the property `name`, read apart from the others.
    pub fn told(&self, name: &str, value: OwnedValue) {
        self.0
            .properties
            .borrow_mut()
            .insert(name.to_owned(), value);
    }

    /// Calls `method` and waits for its answer.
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
    pub async fn read(&self, name: &str) -> zbus::Result<OwnedValue> {
        let shared = &self.0;
        let (value,): (OwnedValue,) = shared
            .connection
            .call_method(
                Some(shared.service.as_str()),
                shared.path.as_str(),
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(shared.interface.as_str(), name),
            )
            .await?
            .body()
            .deserialize()?;
        Ok(value)
    }
}

/// Whether the service behind `watched` is there: its name has an owner.
pub fn owned(watched: Option<&Watched>) -> bool {
    watched.is_some_and(|watched| !watched.0.properties.borrow().is_empty())
}

pub fn cached<T: TryFrom<OwnedValue>>(watched: Option<&Watched>, name: &str) -> Option<T> {
    meridian_loop::bus::get(&watched?.0.properties.borrow(), name)
}

pub fn flag(watched: Option<&Watched>, name: &str) -> bool {
    cached(watched, name).unwrap_or(false)
}

pub fn level(watched: Option<&Watched>, name: &str) -> f64 {
    cached(watched, name).unwrap_or(0.0)
}

/// Calls `method`, telling of it only when it fails.
pub fn call(watched: &Watched, method: &str, body: impl Serialize + DynamicType + 'static) {
    let shared = &watched.0;
    call_at(
        &shared.connection,
        (&shared.service, &shared.path, &shared.interface),
        method,
        body,
    );
}

/// Calls `method` of `interface` of `service`'s object at `path`, telling
/// of it only when it fails.
pub fn call_at(
    connection: &Connection,
    (service, path, interface): (&str, &str, &str),
    method: &str,
    body: impl Serialize + DynamicType + 'static,
) {
    let connection = connection.clone();
    let names = [service, path, interface, method].map(str::to_owned);
    glib::spawn_future_local(async move {
        let [service, path, interface, method] = &names;
        let called = connection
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
    });
}

/// Sets a property of the object behind `watched`.
pub fn set_property(watched: &Watched, name: &str, value: OwnedValue) {
    let shared = &watched.0;
    set_property_at(
        &shared.connection,
        (&shared.service, &shared.path, &shared.interface),
        name,
        value,
    );
}

/// Sets the property `name` of `interface` of `service`'s object at
/// `path`.
pub fn set_property_at(
    connection: &Connection,
    (service, path, interface): (&str, &str, &str),
    name: &str,
    value: OwnedValue,
) {
    let body = (interface.to_owned(), name.to_owned(), value);
    call_at(
        connection,
        (service, path, "org.freedesktop.DBus.Properties"),
        "Set",
        body,
    );
}
