//! org.freedesktop.impl.portal.Settings: the desktop settings a sandboxed
//! toolkit needs before it has a window of its own, and which it cannot
//! read from `GSettings` because the schemas live outside the sandbox.
//! Toolkits read them here outside a sandbox too where they can.
//!
//! The keys Meridian holds a setting for are told from its settings files,
//! under the names toolkits ask for them by.
//!
//! While a display in the Mobile layout is the only one, apps are told of
//! no window buttons: their windows are held filling it, and close from
//! the overview.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use gio::{DBusConnection, prelude::*};
use glib::Variant;
use meridian_config::{Group, Store, groups};

use crate::{
    portal::{self, OBJECT_PATH, Registration},
    wayland::Wayland,
};

const NAME: &str = "org.freedesktop.impl.portal.Settings";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Settings">
    <method name="ReadAll">
      <arg type="as" name="namespaces" direction="in"/>
      <arg type="a{sa{sv}}" name="value" direction="out"/>
    </method>
    <method name="Read">
      <arg type="s" name="namespace" direction="in"/>
      <arg type="s" name="key" direction="in"/>
      <arg type="v" name="value" direction="out"/>
    </method>
    <signal name="SettingChanged">
      <arg type="s" name="namespace"/>
      <arg type="s" name="key"/>
      <arg type="v" name="value"/>
    </signal>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

const APPEARANCE: &str = "org.freedesktop.appearance";
const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";
const A11Y_SCHEMA: &str = "org.gnome.desktop.a11y.interface";
const SCHEMAS: [&str; 7] = [
    INTERFACE_SCHEMA,
    A11Y_SCHEMA,
    "org.gnome.desktop.a11y",
    "org.gnome.desktop.wm.preferences",
    "org.gnome.desktop.peripherals.mouse",
    "org.gnome.desktop.sound",
    "org.gnome.desktop.privacy",
];
const APPEARANCE_KEYS: [&str; 4] = ["color-scheme", "accent-color", "contrast", "reduced-motion"];
const MERIDIAN_SCHEMA: &str = "org.meridian.appearance";
const WM_SCHEMA: &str = "org.gnome.desktop.wm.preferences";
const SOUND_SCHEMA: &str = "org.gnome.desktop.sound";
const SERVED_FROM: &[&str] = &[
    groups::Fonts::NAME,
    groups::Motion::NAME,
    groups::Sound::NAME,
    groups::Themes::NAME,
    groups::Windows::NAME,
];
const BUTTON_LAYOUT: &str = "button-layout";
const NO_BUTTONS: &str = ":";

pub struct Settings {
    _registration: Registration,
    _schemas: Rc<Schemas>,
}

type Served = (&'static str, &'static str, Variant);

struct Schemas {
    listed: Vec<(&'static str, gio::Settings)>,
    store: Store,
    served: RefCell<Vec<Served>>,
    wayland: Option<Rc<Wayland>>,
    no_buttons: Cell<bool>,
}

enum Call {
    ReadAll(Vec<String>),
    Read(String, String),
}

impl DBusMethodCall for Call {
    fn parse_call(
        _: &str,
        _: Option<&str>,
        method: &str,
        parameters: Variant,
    ) -> Result<Self, glib::Error> {
        match method {
            "ReadAll" => {
                portal::arguments(method, &parameters).map(|(patterns,)| Self::ReadAll(patterns))
            }
            "Read" => portal::arguments(method, &parameters)
                .map(|(namespace, key)| Self::Read(namespace, key)),
            _ => Err(portal::unknown_method(method)),
        }
    }
}

impl Settings {
    pub fn export(
        connection: &DBusConnection,
        wayland: Option<&Rc<Wayland>>,
    ) -> Result<Self, glib::Error> {
        let schemas = Rc::new(Schemas {
            listed: SCHEMAS
                .into_iter()
                .chain([MERIDIAN_SCHEMA])
                .filter_map(|name| installed(name).map(|settings| (name, settings)))
                .collect(),
            served: RefCell::default(),
            store: Store::desktop(),
            wayland: wayland.cloned(),
            no_buttons: Cell::new(false),
        });
        schemas.no_buttons.set(schemas.mobile_alone());
        schemas
            .served
            .replace(served(&schemas.store, schemas.dark()));
        if let Some(wayland) = wayland {
            let (connection, weak) = (connection.clone(), Rc::downgrade(&schemas));
            wayland.on_outputs_changed(move || {
                if let Some(schemas) = weak.upgrade() {
                    schemas.follow_layout(&connection);
                }
            });
        }
        let (followed, weak) = (connection.clone(), Rc::downgrade(&schemas));
        schemas.store.follow(SERVED_FROM, move |_| {
            if let Some(schemas) = weak.upgrade() {
                schemas.follow_served(&followed);
            }
        });
        for &(name, ref settings) in &schemas.listed {
            let (connection, weak) = (connection.clone(), Rc::downgrade(&schemas));
            settings.connect_changed(None, move |settings, key| {
                if let Some(schemas) = weak.upgrade() {
                    schemas.changed(&connection, name, key, &settings.value(key));
                }
            });
        }
        let reading = Rc::clone(&schemas);
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .typed_method_call::<Call>()
            .invoke_and_return(move |_, _, call| match call {
                Call::ReadAll(patterns) => Ok(Some((reading.read_all(&patterns),).to_variant())),
                Call::Read(namespace, key) => match reading.value(&namespace, &key) {
                    Some(value) => Ok(Some((value,).to_variant())),
                    None => Err(glib::Error::new(
                        gio::DBusError::UnknownProperty,
                        &format!("no key {key} in namespace {namespace}"),
                    )),
                },
            })
            .property(|_, _, _, _, _| 1u32.to_variant())
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
            _schemas: schemas,
        })
    }
}

fn installed(schema: &str) -> Option<gio::Settings> {
    let found = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(schema, true))
        .is_some();
    if !found {
        tracing::warn!("settings schema {schema} is not installed");
    }
    found.then(|| gio::Settings::new(schema))
}

fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

fn served(store: &Store, dark: bool) -> Vec<Served> {
    let themes = store.get::<groups::Themes>();
    let gtk =
        meridian_themes::gtk_theme_shown(&themes.gtk, dark, &meridian_themes::folders("themes"));
    let cursor_size = i32::try_from(themes.cursor_size).unwrap_or(i32::MAX);
    let fonts = store.get::<groups::Fonts>();
    // A title in the interface font set bold where none is set for it.
    let titlebar = if fonts.titlebar.is_empty() {
        bold(&fonts.interface)
    } else {
        fonts.titlebar.clone()
    };
    let antialiasing = match fonts.antialiasing {
        groups::Antialiasing::None => "none",
        groups::Antialiasing::Grayscale => "grayscale",
        groups::Antialiasing::Subpixel => "rgba",
    };
    let sound = store.get::<groups::Sound>();
    let motion = store.get::<groups::Motion>();
    vec![
        (INTERFACE_SCHEMA, "font-name", fonts.interface.to_variant()),
        (
            INTERFACE_SCHEMA,
            "document-font-name",
            fonts.document.to_variant(),
        ),
        (
            INTERFACE_SCHEMA,
            "monospace-font-name",
            fonts.monospace.to_variant(),
        ),
        (
            INTERFACE_SCHEMA,
            "font-hinting",
            fonts.hinting.name().to_variant(),
        ),
        (
            INTERFACE_SCHEMA,
            "font-antialiasing",
            antialiasing.to_variant(),
        ),
        (
            INTERFACE_SCHEMA,
            "text-scaling-factor",
            fonts.text_scaling.to_variant(),
        ),
        (WM_SCHEMA, "titlebar-font", titlebar.to_variant()),
        (INTERFACE_SCHEMA, "gtk-theme", gtk.to_variant()),
        (INTERFACE_SCHEMA, "icon-theme", themes.icons.to_variant()),
        (
            INTERFACE_SCHEMA,
            "cursor-theme",
            themes.cursor_of(dark).to_variant(),
        ),
        (INTERFACE_SCHEMA, "cursor-size", cursor_size.to_variant()),
        (SOUND_SCHEMA, "theme-name", sound.theme.to_variant()),
        (
            SOUND_SCHEMA,
            "event-sounds",
            sound.event_sounds.to_variant(),
        ),
        (WM_SCHEMA, "audible-bell", sound.audible_bell.to_variant()),
        (
            WM_SCHEMA,
            BUTTON_LAYOUT,
            store.get::<groups::Windows>().button_layout.to_variant(),
        ),
        (
            INTERFACE_SCHEMA,
            "enable-animations",
            motion.animations.to_variant(),
        ),
        (
            APPEARANCE,
            "reduced-motion",
            u32::from(motion.reduced_motion).to_variant(),
        ),
    ]
}

fn bold(description: &str) -> String {
    match description.rsplit_once(' ') {
        Some((font, size)) if size.parse::<f64>().is_ok() => format!("{font} Bold {size}"),
        _ => format!("{description} Bold").trim_start().to_owned(),
    }
}

fn matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => pattern.is_empty() || pattern == name,
    }
}

fn appearance_keys(schema: &str, key: &str) -> &'static [&'static str] {
    match (schema, key) {
        (INTERFACE_SCHEMA, "color-scheme") => &["color-scheme", "accent-color"],
        (INTERFACE_SCHEMA, "accent-color")
        | (MERIDIAN_SCHEMA, "accent-from-wallpaper" | "wallpaper-accent") => &["accent-color"],
        (A11Y_SCHEMA, "high-contrast") => &["contrast"],
        _ => &[],
    }
}

impl Schemas {
    fn mobile_alone(&self) -> bool {
        let Some(wayland) = &self.wayland else {
            return false;
        };
        let outputs = wayland.outputs();
        let names: Vec<&str> = outputs.iter().map(|output| output.name.as_str()).collect();
        meridian_displays::mobile_alone(wayland.mobile_output().is_some(), &names)
    }

    fn follow_layout(&self, connection: &DBusConnection) {
        let alone = self.mobile_alone();
        if self.no_buttons.replace(alone) == alone {
            return;
        }
        if let Some(value) = self.value(WM_SCHEMA, BUTTON_LAYOUT) {
            emit(connection, WM_SCHEMA, BUTTON_LAYOUT, value);
        }
    }

    fn served(&self, namespace: &str, key: &str) -> Option<Variant> {
        self.served
            .borrow()
            .iter()
            .find(|(served_in, name, _)| *served_in == namespace && *name == key)
            .map(|(_, _, value)| value.clone())
    }

    fn dark(&self) -> bool {
        self.key(INTERFACE_SCHEMA, "color-scheme")
            .is_some_and(|settings| settings.string("color-scheme") == "prefer-dark")
    }

    fn follow_served(&self, connection: &DBusConnection) {
        let now = served(&self.store, self.dark());
        let was = self.served.replace(now.clone());
        for (namespace, key, value) in now {
            let same = was
                .iter()
                .any(|(was_in, name, old)| (*was_in, *name, old) == (namespace, key, &value));
            if !same {
                emit(connection, namespace, key, self.told(namespace, key, value));
            }
        }
    }

    fn told(&self, schema: &str, key: &str, value: Variant) -> Variant {
        if schema == WM_SCHEMA && key == BUTTON_LAYOUT && self.no_buttons.get() {
            NO_BUTTONS.to_variant()
        } else {
            value
        }
    }

    fn named(&self, name: &str) -> Option<&gio::Settings> {
        self.listed
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, settings)| settings)
    }

    fn key(&self, schema: &str, key: &str) -> Option<&gio::Settings> {
        self.named(schema).filter(|settings| has_key(settings, key))
    }

    /// Some schemas state a preference as a flag and others by name; the
    /// portal reports either as 1 for the one asked for, and 0 otherwise.
    fn preference(&self, key: &str, wanted: &str) -> u32 {
        let Some(value) = self
            .key(A11Y_SCHEMA, key)
            .map(|settings| settings.value(key))
        else {
            return 0;
        };
        let set = value
            .get::<bool>()
            .or_else(|| value.str().map(|named| named == wanted))
            .unwrap_or(false);
        u32::from(set)
    }

    fn appearance(&self, key: &str) -> Option<Variant> {
        let value = match key {
            "color-scheme" => {
                let scheme = self
                    .key(INTERFACE_SCHEMA, key)
                    .map(|settings| settings.string(key));
                match scheme.as_deref() {
                    Some("prefer-dark") => 1u32,
                    Some("prefer-light") => 2,
                    _ => 0,
                }
                .to_variant()
            }
            "accent-color" => {
                let accent = meridian_accent::from_settings(
                    self.named(INTERFACE_SCHEMA),
                    self.named(MERIDIAN_SCHEMA),
                );
                let [red, green, blue, _] = meridian_accent::rgba(accent);
                (f64::from(red), f64::from(green), f64::from(blue)).to_variant()
            }
            "contrast" => self.preference("high-contrast", "high").to_variant(),
            "reduced-motion" => return self.served(APPEARANCE, key),
            _ => return None,
        };
        Some(value)
    }

    fn value(&self, namespace: &str, key: &str) -> Option<Variant> {
        if namespace == APPEARANCE {
            self.appearance(key)
        } else if namespace == MERIDIAN_SCHEMA {
            None
        } else if let Some(value) = self.served(namespace, key) {
            Some(self.told(namespace, key, value))
        } else {
            self.key(namespace, key)
                .map(|settings| self.told(namespace, key, settings.value(key)))
        }
    }

    fn namespace(&self, name: &str) -> HashMap<String, Variant> {
        if name == APPEARANCE {
            return APPEARANCE_KEYS
                .iter()
                .filter_map(|key| Some(((*key).to_owned(), self.appearance(key)?)))
                .collect();
        }
        let mut keys: HashMap<String, Variant> = self
            .named(name)
            .map(|settings| {
                let keys = (settings.settings_schema())
                    .map(|schema| schema.list_keys())
                    .unwrap_or_default();
                keys.into_iter()
                    .map(|key| {
                        let value = self.told(name, &key, settings.value(&key));
                        (key.to_string(), value)
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (namespace, key, value) in self.served.borrow().iter() {
            if *namespace == name {
                keys.insert((*key).to_owned(), self.told(name, key, value.clone()));
            }
        }
        keys
    }

    fn read_all(&self, patterns: &[String]) -> HashMap<String, HashMap<String, Variant>> {
        let wanted = |name: &str| {
            patterns.is_empty() || patterns.iter().any(|pattern| matches(pattern, name))
        };
        let served: Vec<&str> = self
            .served
            .borrow()
            .iter()
            .map(|(name, ..)| *name)
            .collect();
        std::iter::once(APPEARANCE)
            .chain(self.listed.iter().map(|(name, _)| *name))
            .chain(served)
            .filter(|name| *name != MERIDIAN_SCHEMA)
            .filter(|name| wanted(name))
            .map(|name| (name.to_owned(), self.namespace(name)))
            .collect()
    }

    fn changed(&self, connection: &DBusConnection, schema: &str, key: &str, value: &Variant) {
        if schema != MERIDIAN_SCHEMA && self.served(schema, key).is_none() {
            emit(
                connection,
                schema,
                key,
                self.told(schema, key, value.clone()),
            );
        }
        for mirrored in appearance_keys(schema, key) {
            if let Some(value) = self.appearance(mirrored) {
                emit(connection, APPEARANCE, mirrored, value);
            }
        }
        // The themes shown follow the style.
        if (schema, key) == (INTERFACE_SCHEMA, "color-scheme") {
            self.follow_served(connection);
        }
    }
}

fn emit(connection: &DBusConnection, namespace: &str, key: &str, value: Variant) {
    let _ = connection.emit_signal(
        None,
        OBJECT_PATH,
        NAME,
        "SettingChanged",
        Some(&(namespace, key, value).to_variant()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_s_font_is_the_interface_s_in_bold() {
        assert_eq!(bold("Sans 11"), "Sans Bold 11");
        assert_eq!(bold("Noto Sans Italic 10.5"), "Noto Sans Italic Bold 10.5");
        assert_eq!(bold("Sans"), "Sans Bold");
    }

    #[test]
    fn a_trailing_star_covers_a_subtree() {
        assert!(matches(
            "org.gnome.desktop.*",
            "org.gnome.desktop.interface"
        ));
        assert!(!matches(
            "org.gnome.desktop.*",
            "org.freedesktop.appearance"
        ));
        assert!(matches(
            "org.freedesktop.appearance",
            "org.freedesktop.appearance"
        ));
        assert!(!matches("org.freedesktop", "org.freedesktop.appearance"));
        assert!(matches("", "org.freedesktop.appearance"));
    }
}
