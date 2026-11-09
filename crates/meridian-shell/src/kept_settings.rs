//! Settings whose values are kept once read, until they change: each read
//! of a setting looks its key up in the schema and the backend, which
//! views built anew on every redraw did many times over. A key the user
//! never set reads as its default on this device.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ops::Deref,
    rc::Rc,
};

use gio::prelude::*;

/// A schema's settings, its values kept as they were last read until it
/// says one changed; all else is the settings' own.
#[derive(Clone)]
pub struct KeptSettings(Rc<Kept>);

struct Kept {
    settings: gio::Settings,
    keys: HashSet<String>,
    values: Rc<RefCell<HashMap<String, glib::Variant>>>,
    changed: Option<glib::SignalHandlerId>,
    device: Option<(gio::Settings, glib::SignalHandlerId)>,
}

impl KeptSettings {
    pub fn new(settings: gio::Settings) -> Self {
        let keys = settings
            .settings_schema()
            .map(|schema| schema.list_keys().iter().map(ToString::to_string).collect())
            .unwrap_or_default();
        let values: Rc<RefCell<HashMap<String, glib::Variant>>> = Rc::default();
        // Told at once of what this process writes, as of what others do.
        let changed = settings.connect_changed(None, {
            let values = Rc::clone(&values);
            move |_, key| {
                values.borrow_mut().remove(key);
            }
        });
        let device = meridian_device::behaviour_settings().map(|behaviour| {
            let values = Rc::clone(&values);
            let changed =
                behaviour.connect_changed(Some(meridian_device::DEVICE_TYPE), move |_, _| {
                    values.borrow_mut().clear();
                });
            // Told only of keys read since connecting.
            meridian_device::Device::of(Some(&behaviour));
            (behaviour, changed)
        });
        Self(Rc::new(Kept {
            settings,
            keys,
            values,
            changed: Some(changed),
            device,
        }))
    }

    /// Whether its schema has `key`, which older schemas may lack.
    pub fn has_key(&self, key: &str) -> bool {
        self.0.keys.contains(key)
    }

    pub fn value(&self, key: &str) -> glib::Variant {
        if let Some(value) = self.0.values.borrow().get(key) {
            return value.clone();
        }
        let value = meridian_device::value(&self.0.settings, key);
        self.0
            .values
            .borrow_mut()
            .insert(key.to_owned(), value.clone());
        value
    }

    /// The value of `key`, which its schema says is a `T`.
    pub fn get<T: glib::variant::FromVariant>(&self, key: &str) -> T {
        let value = self.value(key);
        value.get().unwrap_or_else(|| {
            panic!(
                "{key} is {} in {}",
                value.type_(),
                self.0.settings.schema_id().unwrap_or_default()
            )
        })
    }

    pub fn boolean(&self, key: &str) -> bool {
        self.get(key)
    }

    pub fn int(&self, key: &str) -> i32 {
        self.get(key)
    }

    pub fn uint(&self, key: &str) -> u32 {
        self.get(key)
    }

    pub fn string(&self, key: &str) -> glib::GString {
        self.value(key).str().unwrap_or_default().into()
    }

    pub fn strv(&self, key: &str) -> glib::StrV {
        self.get::<Vec<String>>(key).into()
    }
}

impl Deref for KeptSettings {
    type Target = gio::Settings;

    fn deref(&self) -> &gio::Settings {
        &self.0.settings
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        if let Some(changed) = self.changed.take() {
            self.settings.disconnect(changed);
        }
        if let Some((behaviour, changed)) = self.device.take() {
            behaviour.disconnect(changed);
        }
    }
}
