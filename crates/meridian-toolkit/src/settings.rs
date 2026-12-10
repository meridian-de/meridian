//! An app's preferences, kept as the desktop keeps its own: each group of
//! them a TOML file in the app's config folder, holding only what differs
//! from the defaults the app's code gives. A group is a struct deriving
//! serde's traits and `Keys`, its keys its fields in kebab case, each
//! described by its doc comment and limited by `#[key(...)]`:
//!
//! ```
//! use meridian_toolkit::settings::{Group, Keys, Settings};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Clone, PartialEq, Serialize, Deserialize, Keys)]
//! #[serde(default, rename_all = "kebab-case")]
//! struct Reading {
//!     /// How large the text is, in points.
//!     #[key(range = 8..=72)]
//!     font_size: u32,
//! }
//!
//! impl Default for Reading {
//!     fn default() -> Self {
//!         Self { font_size: 14 }
//!     }
//! }
//!
//! impl Group for Reading {
//!     const NAME: &'static str = "reading";
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let dir = tempfile::tempdir()?;
//! let settings = Settings::in_folder(dir.path());
//! assert_eq!(settings.get::<Reading>().font_size, 14);
//! # Ok(())
//! # }
//! ```
//!
//! A write changes only the keys that changed, keeps a person's comments,
//! and replaces the file in one step, so a crash leaves the old file or the
//! new; a file that cannot be read leaves its group on the defaults.
//!
//! The desktop's own settings are read from its files on the defaults of
//! the kind of device, as its own parts read them. A sandboxed app, or one
//! on a desktop whose files are not there, reads them through the Settings
//! portal instead, which tells the groups apps may read under
//! `org.meridian.GROUP`; there they are read only.

use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt,
    path::Path,
    rc::{Rc, Weak},
};

use futures_util::{Stream, StreamExt};
use meridian_config::{Device, Store, Writer, groups::DeviceSettings};
use toml::{Table, Value as Toml};
use zbus::{
    Connection, Message,
    zvariant::{OwnedValue, Value},
};

pub use meridian_config::{Choices, Described, Group, Key, Keys, Limit, Shape};

use crate::{error::ArcError, sender::Sender, subscription::Subscription};

/// Why writing a settings group failed.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum SettingsError {
    #[error("settings read through the desktop portal are read-only")]
    ReadOnly,
    #[error("cannot write settings: {0}")]
    Write(#[source] ArcError),
    #[error("settings writer thread stopped before completing the write")]
    Interrupted,
}

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS: &str = "org.freedesktop.portal.Settings";
const NAMESPACES: &str = "org.meridian.*";

/// The preferences of one app, by its id, or the desktop's own settings.
#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    source: Source,
}

#[derive(Clone)]
enum Source {
    Files { store: Store, on_device: bool },
    Portal(Rc<Told>),
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Files { store, on_device },
                Self::Files {
                    store: other,
                    on_device: other_on_device,
                },
            ) => store == other && on_device == other_on_device,
            (Self::Portal(told), Self::Portal(other)) => Rc::ptr_eq(told, other),
            _ => false,
        }
    }
}

impl Eq for Source {}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.source {
            Source::Files { store, .. } => write!(f, "Settings({})", store.folder().display()),
            Source::Portal(_) => write!(f, "Settings(portal)"),
        }
    }
}

thread_local! {
    static TOLD: RefCell<Option<Rc<Told>>> = const { RefCell::new(None) };
    static WRITER: RefCell<Option<Writer>> = const { RefCell::new(None) };
}

fn with_writer(run: impl FnOnce(&Writer)) -> bool {
    WRITER.with_borrow_mut(|slot| {
        if slot.is_none() {
            match Writer::start() {
                Ok(writer) => *slot = Some(writer),
                Err(error) => {
                    tracing::warn!("cannot start settings writer thread: {error}");
                    return false;
                }
            }
        }
        if let Some(writer) = slot.as_ref() {
            run(writer);
            true
        } else {
            false
        }
    })
}

impl Settings {
    /// The preferences of the app `id`, in `$XDG_CONFIG_HOME/ID`, the
    /// version before each write in `$XDG_STATE_HOME/ID/settings`.
    pub fn of(id: &str) -> Self {
        Self::files(Store::app(id), false)
    }

    /// The desktop's own settings, for an app that shows what they set,
    /// as the clock's format, and follows them: from their files, or
    /// through the Settings portal in a sandbox or where the files are not
    /// there.
    pub fn desktop() -> Self {
        let store = Store::desktop();
        if !sandboxed() && store.folder().is_dir() {
            return Self::files(store, true);
        }
        if let Some(told) = TOLD.with_borrow(Clone::clone) {
            return Self {
                source: Source::Portal(told),
            };
        }
        let told = Told::start_session();
        let told = TOLD.with_borrow_mut(|slot| Rc::clone(slot.get_or_insert(told)));
        Self {
            source: Source::Portal(told),
        }
    }

    /// The desktop's settings as the Settings portal tells them, read
    /// asynchronously on `read_on` and followed on `followed` on the thread's
    /// loop. Starts on each group's defaults and notifies followers once the
    /// read arrives.
    #[cfg(any(test, feature = "testing"))]
    pub fn portal(followed: &Connection, read_on: &Connection) -> Self {
        Self {
            source: Source::Portal(Told::start_portal(followed.clone(), read_on.clone())),
        }
    }

    /// Preferences kept under `folder`, as a test keeps them.
    pub fn in_folder(folder: &Path) -> Self {
        Self::files(Store::at(folder), false)
    }

    fn files(store: Store, on_device: bool) -> Self {
        Self {
            source: Source::Files { store, on_device },
        }
    }

    /// Group `G` as its file has it, saying in the log what in the file was
    /// left out.
    pub fn get<G: Group>(&self) -> G {
        match &self.source {
            Source::Files { store, on_device } => on(store, *on_device).get(),
            Source::Portal(told) => told.get(),
        }
    }

    /// Changes group `G` as `change` does on a background writer thread in
    /// order, logging any failure. The desktop's settings read through the
    /// portal are read-only.
    pub fn change<G: Group + Send>(&self, change: impl FnOnce(&mut G) + Send + 'static) {
        let Source::Files { store, on_device } = &self.source else {
            tracing::warn!("{} was not changed: it is read through the portal", G::NAME);
            return;
        };
        let store = on(store, *on_device);
        let dispatched = with_writer(|writer| {
            writer.update::<G>(store.clone(), change, |result| {
                if let Err(error) = result {
                    tracing::warn!("{} was not changed: {error}", G::NAME);
                }
            });
        });
        if !dispatched {
            tracing::warn!("{} was not changed: settings writer unavailable", G::NAME);
        }
    }

    /// Changes group `G` as `change` does on a background writer thread and
    /// returns the updated value or [`SettingsError`].
    ///
    /// # Errors
    /// Returns [`SettingsError::ReadOnly`] for portal-backed desktop settings,
    /// [`SettingsError::Write`] if reading or writing the file fails, or
    /// [`SettingsError::Interrupted`] if the writer thread cannot accept the job.
    pub async fn try_change<G: Group + Send>(
        &self,
        change: impl FnOnce(&mut G) + Send + 'static,
    ) -> Result<G, SettingsError> {
        let Source::Files { store, on_device } = &self.source else {
            return Err(SettingsError::ReadOnly);
        };
        let store = on(store, *on_device);
        let (tx, rx) = async_channel::bounded(1);
        let dispatched = with_writer(|writer| {
            writer.update::<G>(store, change, move |result| {
                let _ = tx.send_blocking(result);
            });
        });
        if !dispatched {
            return Err(SettingsError::Interrupted);
        }
        rx.recv()
            .await
            .map_err(|_| SettingsError::Interrupted)?
            .map_err(|error| SettingsError::Write(ArcError::new(error)))
    }

    /// Tells group `G` each time its file is written with other values, by
    /// the app or anything else: a person editing it, the app's other
    /// windows, a script.
    pub fn followed<G: Group>(&self) -> Subscription<G> {
        Subscription::new(self.clone(), follow::<G>)
    }
}

fn sandboxed() -> bool {
    crate::portal::sandboxed()
}

fn on(store: &Store, on_device: bool) -> Store {
    if on_device {
        store.clone().on(meridian_device::current())
    } else {
        store.clone()
    }
}

fn follow<G: Group>(settings: Settings, sender: Sender<G>) -> Option<Box<dyn Any>> {
    let mut was = settings.get::<G>();
    match settings.source {
        Source::Files { store, on_device } => {
            let following = meridian_loop::follow_every(&store.clone(), move |written| {
                let device = on_device && written.includes(DeviceSettings::NAME);
                if device {
                    meridian_device::forget();
                }
                if !device && !written.includes(G::NAME) {
                    return;
                }
                let now = on(&store, on_device).get::<G>();
                if now != was {
                    was = now.clone();
                    sender.send(now);
                }
            })?;
            Some(Box::new(following))
        }
        Source::Portal(told) => {
            let namespace = meridian_config::portal_namespace(G::NAME);
            let reading = Rc::downgrade(&told);
            let follower = told.follow(move |changed| {
                if changed != namespace {
                    return;
                }
                let Some(told) = reading.upgrade() else {
                    return;
                };
                let now = told.get::<G>();
                if now != was {
                    was = now.clone();
                    sender.send(now);
                }
            });
            Some(Box::new(follower))
        }
    }
}

#[derive(Default)]
struct Told {
    namespaces: RefCell<HashMap<String, Table>>,
    followers: RefCell<Vec<(u64, Hearing)>>,
    next: Cell<u64>,
    changes: RefCell<Option<meridian_loop::Task>>,
}

type Hearing = Rc<RefCell<dyn FnMut(&str)>>;

type Namespaces = HashMap<String, HashMap<String, OwnedValue>>;

impl Told {
    #[cfg(any(test, feature = "testing"))]
    fn start_portal(followed: Connection, read_on: Connection) -> Rc<Self> {
        let told = Rc::new(Self::default());
        let weak = Rc::downgrade(&told);
        told.changes
            .replace(Some(meridian_loop::Task::start(load_and_follow(
                weak, followed, read_on,
            ))));
        told
    }

    fn start_session() -> Rc<Self> {
        let told = Rc::new(Self::default());
        let weak = Rc::downgrade(&told);
        told.changes
            .replace(Some(meridian_loop::Task::start(async move {
                // Read on a connection of its own so unread streams on the
                // shared bus cannot hold back the portal answer.
                let Ok(followed) = meridian_loop::bus::session().await else {
                    return;
                };
                let Ok(read_on) = Connection::session().await else {
                    return;
                };
                load_and_follow(weak, followed, read_on).await;
            })));
        told
    }

    fn get<G: Group>(&self) -> G {
        let namespace = meridian_config::portal_namespace(G::NAME);
        let Some(table) = self.namespaces.borrow().get(&namespace).cloned() else {
            return G::default();
        };
        let read = meridian_config::read_table::<G>(table, &namespace, Device::default());
        for fault in &read.faults {
            tracing::warn!("{fault}");
        }
        read.value
    }

    fn follow(self: &Rc<Self>, told: impl FnMut(&str) + 'static) -> Follower {
        let number = self.next.get();
        self.next.set(number + 1);
        self.followers
            .borrow_mut()
            .push((number, Rc::new(RefCell::new(told))));
        Follower {
            told: Rc::downgrade(self),
            number,
        }
    }
}

struct Follower {
    told: Weak<Told>,
    number: u64,
}

impl Drop for Follower {
    fn drop(&mut self) {
        if let Some(told) = self.told.upgrade() {
            told.followers
                .borrow_mut()
                .retain(|(number, _)| *number != self.number);
        }
    }
}

/// Meridian's namespaces as the portal tells them on `read_on`, and their
/// changes on `followed`, listened for before they were read; none
/// without a portal. Read and changes may be on two connections, which
/// order nothing between them, so every change from before the answer is
/// kept: for each key the last is what the portal holds now.
async fn read(
    followed: &Connection,
    read_on: &Connection,
) -> Option<(Namespaces, impl Stream<Item = Message> + Unpin + use<>)> {
    let mut changes = Box::pin(
        meridian_loop::bus::signals(
            followed,
            (Some(PORTAL), PORTAL_PATH, PORTAL_SETTINGS),
            Some("SettingChanged"),
        )
        .await
        .ok()?,
    );
    let namespaces = (vec![NAMESPACES],);
    let read_all = read_on.call_method(
        Some(PORTAL),
        PORTAL_PATH,
        Some(PORTAL_SETTINGS),
        "ReadAll",
        &namespaces,
    );
    let mut early = Vec::new();
    let (namespaces,): (Namespaces,) =
        meridian_loop::bus::draining(read_all, &mut changes, |change| early.push(change))
            .await
            .inspect_err(|error| tracing::warn!("the portal told no desktop settings: {error}"))
            .ok()?
            .body()
            .deserialize()
            .ok()?;
    Some((namespaces, futures_util::stream::iter(early).chain(changes)))
}

fn notify_followers(told: &Told, namespace: &str) {
    let followers: Vec<_> = told
        .followers
        .borrow()
        .iter()
        .map(|(_, follower)| Rc::clone(follower))
        .collect();
    for follower in followers {
        (follower.borrow_mut())(namespace);
    }
}

async fn load_and_follow(weak: Weak<Told>, followed: Connection, read_on: Connection) {
    let Some((namespaces, changes)) = read(&followed, &read_on).await else {
        return;
    };
    let Some(told) = weak.upgrade() else {
        return;
    };
    let loaded: Vec<String> = namespaces.keys().cloned().collect();
    told.namespaces.replace(
        namespaces
            .into_iter()
            .map(|(namespace, keys)| (namespace, table(&keys)))
            .collect(),
    );
    for namespace in &loaded {
        notify_followers(&told, namespace);
    }
    drop(told);
    changed(weak, changes).await;
}

async fn changed(told: Weak<Told>, mut changes: impl Stream<Item = Message> + Unpin) {
    while let Some(change) = changes.next().await {
        let Some(told) = told.upgrade() else {
            return;
        };
        let Ok((namespace, key, value)) =
            change.body().deserialize::<(String, String, OwnedValue)>()
        else {
            continue;
        };
        if !namespace.starts_with(NAMESPACES.trim_end_matches('*')) {
            continue;
        }
        let Some(value) = toml_of(&value) else {
            continue;
        };
        told.namespaces
            .borrow_mut()
            .entry(namespace.clone())
            .or_default()
            .insert(key, value);
        notify_followers(&told, &namespace);
    }
}

fn table(keys: &HashMap<String, OwnedValue>) -> Table {
    keys.iter()
        .filter_map(|(key, value)| Some((key.clone(), toml_of(value)?)))
        .collect()
}

fn toml_of(value: &Value<'_>) -> Option<Toml> {
    Some(match value {
        Value::Bool(switch) => Toml::Boolean(*switch),
        Value::U8(whole) => Toml::Integer(i64::from(*whole)),
        Value::I16(whole) => Toml::Integer(i64::from(*whole)),
        Value::U16(whole) => Toml::Integer(i64::from(*whole)),
        Value::I32(whole) => Toml::Integer(i64::from(*whole)),
        Value::U32(whole) => Toml::Integer(i64::from(*whole)),
        Value::I64(whole) => Toml::Integer(*whole),
        Value::U64(whole) => Toml::Integer(i64::try_from(*whole).ok()?),
        Value::F64(number) => Toml::Float(*number),
        Value::Str(text) => Toml::String(text.to_string()),
        Value::Value(inner) => toml_of(inner)?,
        Value::Array(items) => Toml::Array(items.iter().filter_map(toml_of).collect()),
        Value::Dict(entries) => Toml::Table(
            entries
                .iter()
                .filter_map(|(key, value)| match key {
                    Value::Str(key) => Some((key.to_string(), toml_of(value)?)),
                    _ => None,
                })
                .collect(),
        ),
        _ => return None,
    })
}
