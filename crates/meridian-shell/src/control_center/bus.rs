//! Reading and calling the services the Control Center shows, over D-Bus,
//! without waiting on them.

pub use meridian_loop::bus::{Properties, Watched};
use zbus::{Connection, zvariant::OwnedValue};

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
            meridian_loop::bus::watch(&connection, (service, path, interface), start, changed).await
        }
        Err(error) => Err(error),
    };
    watched
        .inspect_err(|error| tracing::warn!("{interface} of {service} is not followed: {error}"))
        .ok()
}

/// Whether the service behind `watched` is there: its name has an owner.
pub fn owned(watched: Option<&Watched>) -> bool {
    watched.is_some_and(Watched::owned)
}

pub fn cached<T: TryFrom<OwnedValue>>(watched: Option<&Watched>, name: &str) -> Option<T> {
    watched?.get(name)
}

pub fn flag(watched: Option<&Watched>, name: &str) -> bool {
    cached(watched, name).unwrap_or(false)
}

pub fn level(watched: Option<&Watched>, name: &str) -> f64 {
    cached(watched, name).unwrap_or(0.0)
}
