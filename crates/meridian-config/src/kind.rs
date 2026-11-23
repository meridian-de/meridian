use toml::{Table, Value};

use crate::{Error, Fault, Group, Key, Store, groups, table_of};

/// The desktop's groups, by name.
pub const GROUPS: &[Kind] = &[
    Kind::of::<groups::AppFolders>(),
    Kind::of::<groups::Appearance>(),
    Kind::of::<groups::ControlCenter>(),
    Kind::of::<groups::DeviceSettings>(),
    Kind::of::<groups::Displays>(),
    Kind::of::<groups::Dock>(),
    Kind::of::<groups::Fonts>(),
    Kind::of::<groups::Glass>(),
    Kind::of::<groups::Keyboard>(),
    Kind::of::<groups::Mobile>(),
    Kind::of::<groups::MobileNetwork>(),
    Kind::of::<groups::Motion>(),
    Kind::of::<groups::Mouse>(),
    Kind::of::<groups::Notifications>(),
    Kind::of::<groups::Panel>(),
    Kind::of::<groups::Performance>(),
    Kind::of::<groups::Power>(),
    Kind::of::<groups::Privacy>(),
    Kind::of::<groups::Records>(),
    Kind::of::<groups::Screenshots>(),
    Kind::of::<groups::Search>(),
    Kind::of::<groups::Shortcuts>(),
    Kind::of::<groups::Sound>(),
    Kind::of::<groups::Stream>(),
    Kind::of::<groups::Surfaces>(),
    Kind::of::<groups::Themes>(),
    Kind::of::<groups::Wallpaper>(),
    Kind::of::<groups::WindowBorders>(),
    Kind::of::<groups::WindowRules>(),
    Kind::of::<groups::Windows>(),
    Kind::of::<groups::Workspaces>(),
];

/// The group of the desktop's called `name`.
pub fn group(name: &str) -> Option<Kind> {
    GROUPS.iter().copied().find(|kind| kind.name == name)
}

/// A group by its name, for what reads and writes settings without
/// knowing its type, as the command line does.
#[derive(Clone, Copy)]
pub struct Kind {
    pub name: &'static str,
    read: fn(&Store) -> (Table, Vec<Fault>),
    defaults: fn(&Store) -> Table,
    keys: fn() -> Vec<Key>,
    set: fn(&Store, &str, Option<Value>) -> Result<(), Error>,
    #[cfg(test)]
    pub(crate) written_back: fn(crate::Device) -> Result<(), String>,
    #[cfg(test)]
    pub(crate) unknown: fn(&Table) -> Vec<String>,
    #[cfg(test)]
    pub(crate) past_limits: fn(crate::Device) -> Vec<String>,
}

impl Kind {
    pub const fn of<G: Group>() -> Self {
        Self {
            name: G::NAME,
            read: |store| {
                let read = store.read::<G>();
                (table_of(&read.value), read.faults)
            },
            defaults: |store| table_of(&G::default_on(store.device)),
            keys: G::keys,
            set: set::<G>,
            #[cfg(test)]
            written_back: |device| {
                let value = G::default_on(device);
                let text = crate::encoded(&value).map_err(|error| error.to_string())?;
                let back: G = toml::from_str(&text).map_err(|error| format!("{error}{text}"))?;
                if back == value {
                    Ok(())
                } else {
                    Err(format!("read back otherwise from\n{text}"))
                }
            },
            #[cfg(test)]
            past_limits: |device| {
                let keys = G::keys();
                (table_of(&G::default_on(device)).iter())
                    .filter_map(|(key, value)| {
                        crate::keys::refused(&keys, key, value)
                            .map(|refused| format!("{key}: {refused}"))
                    })
                    .collect()
            },
            #[cfg(test)]
            unknown: |table| match Value::Table(table.clone()).try_into::<G>() {
                Ok(value) => missing(table, &table_of(&value)),
                Err(error) => vec![error.message().to_owned()],
            },
        }
    }

    /// Every key of the group and its value, and what in its files was
    /// left out.
    pub fn read(&self, store: &Store) -> (Table, Vec<Fault>) {
        (self.read)(store)
    }

    /// What each key of the group holds, says and allows.
    pub fn keys(&self) -> Vec<Key> {
        (self.keys)()
    }

    /// The code's defaults of the group on the store's device.
    pub fn defaults(&self, store: &Store) -> Table {
        (self.defaults)(store)
    }

    /// The keys of the group whose values differ from the code's defaults
    /// on the store's device, as a person or an administrator set them.
    pub fn changed(&self, store: &Store) -> Table {
        let (mut table, _) = self.read(store);
        let defaults = (self.defaults)(store);
        table.retain(|key, value| defaults.get(key) != Some(value));
        table
    }

    /// Sets `key` to `value`, checked against the group's type.
    ///
    /// # Errors
    ///
    /// The group has no such key, the value does not fit it, it is
    /// locked, or the file cannot be written.
    pub fn set(&self, store: &Store, key: &str, value: Value) -> Result<(), Error> {
        (self.set)(store, key, Some(value))
    }

    /// Puts `key` back on its default.
    ///
    /// # Errors
    ///
    /// The group has no such key, it is locked, or the file cannot be
    /// written.
    pub fn unset(&self, store: &Store, key: &str) -> Result<(), Error> {
        (self.set)(store, key, None)
    }
}

fn set<G: Group>(store: &Store, key: &str, value: Option<Value>) -> Result<(), Error> {
    let unknown = || Error::UnknownKey {
        group: G::NAME.to_owned(),
        key: key.to_owned(),
    };
    let new = match value {
        None => {
            let defaults = store.defaults::<G>();
            let mut table = table_of(&store.read::<G>().value);
            if !defaults.contains_key(key) && !table.contains_key(key) {
                return Err(unknown());
            }
            match defaults.get(key) {
                Some(default) => table.insert(key.to_owned(), default.clone()),
                None => table.remove(key),
            };
            Value::Table(table).try_into::<G>().map_err(|_| unknown())?
        }
        Some(value) => {
            let mut table = table_of(&store.read::<G>().value);
            table.insert(key.to_owned(), value.clone());
            let new: G = Value::Table(table)
                .try_into()
                .map_err(|error| Error::Value {
                    group: G::NAME.to_owned(),
                    key: key.to_owned(),
                    value: value.to_string(),
                    message: error.message().to_owned(),
                })?;
            // A key the group does not know is dropped as the value is read;
            // one it knows may be written in its own type, 1 as 1.0.
            if !table_of(&new).contains_key(key) {
                return Err(unknown());
            }
            new
        }
    };
    store.update::<G>(|group| *group = new).map(drop)
}

#[cfg(test)]
fn missing(given: &Table, kept: &Table) -> Vec<String> {
    given
        .iter()
        .flat_map(|(key, value)| match (value, kept.get(key)) {
            (_, None) => vec![key.clone()],
            (Value::Table(given), Some(Value::Table(kept))) => missing(given, kept)
                .into_iter()
                .map(|inner| format!("{key}.{inner}"))
                .collect(),
            (Value::Array(given), Some(Value::Array(kept))) => given
                .iter()
                .zip(kept)
                .filter_map(|pair| match pair {
                    (Value::Table(given), Value::Table(kept)) => Some(missing(given, kept)),
                    _ => None,
                })
                .flatten()
                .map(|inner| format!("{key}[].{inner}"))
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}
