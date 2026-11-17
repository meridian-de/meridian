//! Settings whose values are kept once read, until they change: each read
//! of a setting looks its key up in the schema and the backend, which
//! views built anew on every redraw did many times over.

use std::{cell::RefCell, collections::HashMap, ops::Deref, rc::Rc};

use gio::prelude::*;

/// A schema's settings, its values kept as they were last read until it
/// says one changed; all else is the settings' own.
#[derive(Clone)]
pub struct KeptSettings(Rc<Kept>);

struct Kept {
    settings: gio::Settings,
    values: Rc<RefCell<HashMap<String, glib::Variant>>>,
    changed: Option<glib::SignalHandlerId>,
}

impl KeptSettings {
    pub fn new(settings: gio::Settings) -> Self {
        let values: Rc<RefCell<HashMap<String, glib::Variant>>> = Rc::default();
        // Told at once of what this process writes, as of what others do.
        let changed = settings.connect_changed(None, {
            let values = Rc::clone(&values);
            move |_, key| {
                values.borrow_mut().remove(key);
            }
        });
        Self(Rc::new(Kept {
            settings,
            values,
            changed: Some(changed),
        }))
    }

    pub fn value(&self, key: &str) -> glib::Variant {
        if let Some(value) = self.0.values.borrow().get(key) {
            return value.clone();
        }
        let value = self.0.settings.value(key);
        self.0
            .values
            .borrow_mut()
            .insert(key.to_owned(), value.clone());
        value
    }

    pub fn string(&self, key: &str) -> glib::GString {
        self.value(key).str().unwrap_or_default().into()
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
    }
}
