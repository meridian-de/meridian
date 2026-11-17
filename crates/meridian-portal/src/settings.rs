//! org.freedesktop.impl.portal.Settings: the desktop settings toolkits read
//! before they have a window of their own, sandboxed or not.
//!
//! The keys Meridian holds a setting for are told from its settings files,
//! under the names toolkits ask for them by. Keys it holds none for are not
//! told, and toolkits take defaults of their own for them.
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
const WM_SCHEMA: &str = "org.gnome.desktop.wm.preferences";
const SOUND_SCHEMA: &str = "org.gnome.desktop.sound";
const SERVED_FROM: &[&str] = &[
    groups::Appearance::NAME,
    groups::Fonts::NAME,
    groups::Motion::NAME,
    groups::Sound::NAME,
    groups::Themes::NAME,
    groups::WallpaperAccent::NAME,
    groups::Windows::NAME,
];
const BUTTON_LAYOUT: &str = "button-layout";
const NO_BUTTONS: &str = ":";

pub struct Settings {
    _registration: Registration,
    _keys: Rc<Keys>,
}

type Served = (&'static str, &'static str, Variant);

struct Keys {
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
        let keys = Rc::new(Keys {
            served: RefCell::default(),
            store: Store::desktop(),
            wayland: wayland.cloned(),
            no_buttons: Cell::new(false),
        });
        keys.no_buttons.set(keys.mobile_alone());
        keys.served.replace(served(&keys.store));
        if let Some(wayland) = wayland {
            let (connection, weak) = (connection.clone(), Rc::downgrade(&keys));
            wayland.on_outputs_changed(move || {
                if let Some(keys) = weak.upgrade() {
                    keys.follow_layout(&connection);
                }
            });
        }
        let (followed, weak) = (connection.clone(), Rc::downgrade(&keys));
        keys.store.follow(SERVED_FROM, move |_| {
            if let Some(keys) = weak.upgrade() {
                keys.follow_served(&followed);
            }
        });
        let reading = Rc::clone(&keys);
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
            _keys: keys,
        })
    }
}

fn served(store: &Store) -> Vec<Served> {
    let appearance = store.get::<groups::Appearance>();
    let dark = appearance.style == groups::Style::Dark;
    let wallpaper = store.get::<groups::WallpaperAccent>();
    let [red, green, blue, _] = meridian_accent::rgba(meridian_accent::of(&appearance, &wallpaper));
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
        (
            INTERFACE_SCHEMA,
            "color-scheme",
            if dark { "prefer-dark" } else { "default" }.to_variant(),
        ),
        (APPEARANCE, "color-scheme", u32::from(dark).to_variant()),
        (
            INTERFACE_SCHEMA,
            "accent-color",
            meridian_accent::name_of(&appearance, &wallpaper).to_variant(),
        ),
        (
            APPEARANCE,
            "accent-color",
            (f64::from(red), f64::from(green), f64::from(blue)).to_variant(),
        ),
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

impl Keys {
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

    fn follow_served(&self, connection: &DBusConnection) {
        let now = served(&self.store);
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

    fn told(&self, namespace: &str, key: &str, value: Variant) -> Variant {
        if namespace == WM_SCHEMA && key == BUTTON_LAYOUT && self.no_buttons.get() {
            NO_BUTTONS.to_variant()
        } else {
            value
        }
    }

    fn value(&self, namespace: &str, key: &str) -> Option<Variant> {
        self.served(namespace, key)
            .map(|value| self.told(namespace, key, value))
    }

    fn read_all(&self, patterns: &[String]) -> HashMap<String, HashMap<String, Variant>> {
        let wanted = |name: &str| {
            patterns.is_empty() || patterns.iter().any(|pattern| matches(pattern, name))
        };
        let mut namespaces: HashMap<String, HashMap<String, Variant>> = HashMap::new();
        for (namespace, key, value) in self.served.borrow().iter() {
            if wanted(namespace) {
                namespaces
                    .entry((*namespace).to_owned())
                    .or_default()
                    .insert((*key).to_owned(), self.told(namespace, key, value.clone()));
            }
        }
        namespaces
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
