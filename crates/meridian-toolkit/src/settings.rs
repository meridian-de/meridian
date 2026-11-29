//! An app's preferences, kept as the desktop keeps its own: each group of
//! them a TOML file in the app's config folder, holding only what differs
//! from the defaults the app's code gives. A group is a struct deriving
//! serde's traits and `Keys`, its keys its fields in kebab case, each
//! described by its doc comment and limited by `#[key(...)]`:
//!
//! ```ignore
//! #[derive(Clone, Default, PartialEq, Serialize, Deserialize, Keys)]
//! #[serde(default, rename_all = "kebab-case")]
//! struct Reading {
//!     /// How large the text is, in points.
//!     #[key(range = 8..=72)]
//!     font_size: u32,
//! }
//!
//! impl Group for Reading {
//!     const NAME: &'static str = "reading";
//! }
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

use futures_util::StreamExt;
use meridian_config::{Device, Store, groups::DeviceSettings};
use meridian_loop::bus::Cut;
use toml::{Table, Value as Toml};
use zbus::{
    Connection, MatchRule, MessageStream,
    message::Type,
    zvariant::{OwnedValue, Value},
};

pub use meridian_config::{Choices, Described, Group, Key, Keys, Limit, Shape};

use crate::{sender::Sender, subscription::Subscription};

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
        let told = TOLD.with_borrow_mut(|told| {
            Rc::clone(told.get_or_insert_with(|| {
                zbus::block_on(meridian_loop::bus::session())
                    .ok()
                    .map_or_else(|| Rc::new(Told::default()), |bus| Told::read(&bus))
            }))
        });
        Self {
            source: Source::Portal(told),
        }
    }

    /// The desktop's settings as the Settings portal on `bus` tells them,
    /// followed on the thread's loop. Where it tells none, each group is
    /// its defaults.
    pub fn portal(bus: &Connection) -> Self {
        Self {
            source: Source::Portal(Told::read(bus)),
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

    /// Changes group `G` as `change` does, saying in the log when it cannot
    /// be written. The desktop's settings read through the portal are not.
    pub fn change<G: Group>(&self, change: impl FnOnce(&mut G)) {
        let Source::Files { store, on_device } = &self.source else {
            tracing::warn!("{} was not changed: it is read through the portal", G::NAME);
            return;
        };
        if let Err(error) = on(store, *on_device).update(change) {
            tracing::warn!("{} was not changed: {error}", G::NAME);
        }
    }

    /// Tells group `G` each time its file is written with other values, by
    /// the app or anything else: a person editing it, the app's other
    /// windows, a script.
    pub fn followed<G: Group>(&self) -> Subscription<G> {
        Subscription::new(self.clone(), follow::<G>)
    }
}

fn sandboxed() -> bool {
    Path::new("/.flatpak-info").exists() || std::env::var_os("SNAP").is_some()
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
    fn read(bus: &Connection) -> Rc<Self> {
        let told = Rc::new(Self::default());
        let Some((namespaces, changes, cut)) = zbus::block_on(read(bus)) else {
            return told;
        };
        told.namespaces.replace(
            namespaces
                .into_iter()
                .map(|(namespace, keys)| (namespace, table(&keys)))
                .collect(),
        );
        told.changes
            .replace(Some(meridian_loop::Task::start(changed(
                Rc::downgrade(&told),
                changes,
                cut,
            ))));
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

async fn read(bus: &Connection) -> Option<(Namespaces, MessageStream, Cut)> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(PORTAL)
        .and_then(|rule| rule.path(PORTAL_PATH))
        .and_then(|rule| rule.interface(PORTAL_SETTINGS))
        .and_then(|rule| rule.member("SettingChanged"))
        .map(zbus::match_rule::Builder::build)
        .ok()?;
    let mut changes = MessageStream::for_match_rule(rule, bus, None).await.ok()?;
    let cut = Cut::default();
    let namespaces = (vec![NAMESPACES],);
    let read_all = bus.call_method(
        Some(PORTAL),
        PORTAL_PATH,
        Some(PORTAL_SETTINGS),
        "ReadAll",
        &namespaces,
    );
    let (namespaces,): (Namespaces,) = cut
        .at(read_all, &mut changes)
        .await
        .inspect_err(|error| tracing::warn!("the portal told no desktop settings: {error}"))
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    Some((namespaces, changes, cut))
}

async fn changed(told: Weak<Told>, mut changes: MessageStream, cut: Cut) {
    while let Some(change) = changes.next().await {
        let Some(told) = told.upgrade() else {
            return;
        };
        let Some((namespace, key, value)) = change
            .ok()
            .filter(|change| cut.passes(change))
            .and_then(|change| {
                change
                    .body()
                    .deserialize::<(String, String, OwnedValue)>()
                    .ok()
            })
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
        let followers: Vec<_> = told
            .followers
            .borrow()
            .iter()
            .map(|(_, follower)| Rc::clone(follower))
            .collect();
        for follower in followers {
            (follower.borrow_mut())(&namespace);
        }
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
