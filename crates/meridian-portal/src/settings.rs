//! org.freedesktop.impl.portal.Settings: the desktop settings toolkits read
//! before they have a window of their own, sandboxed or not.
//!
//! The keys Meridian holds a setting for are told from its settings files,
//! under the names toolkits ask for them by. Keys it holds none for are not
//! told, and toolkits take defaults of their own for them.
//!
//! The groups of Meridian's settings a sandboxed app may read are told
//! whole besides, each under `org.meridian.GROUP`, every key as its file
//! names it, read on the defaults of the kind of device. Nothing of the
//! panel but its clock is told: its applets' settings and sources are
//! theirs alone.
//!
//! While a display in the Mobile layout is the only one, apps are told of
//! no window buttons: their windows are held filling it, and close from
//! the overview.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use meridian_config::{Group, Store, groups};
use meridian_loop::bus::error;
use toml::Value as Toml;
use zbus::zvariant::{self, OwnedValue};

use crate::{
    portal::{self, Bus, OBJECT_PATH, Refusal, Registration, Return, owned},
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
    groups::DeviceSettings::NAME,
    groups::Fonts::NAME,
    groups::Glass::NAME,
    groups::Motion::NAME,
    groups::Panel::NAME,
    groups::Sound::NAME,
    groups::Surfaces::NAME,
    groups::Themes::NAME,
    groups::WallpaperAccent::NAME,
    groups::Windows::NAME,
];
const PANEL_CLOCK: &[&str] = &[
    "clock-format",
    "clock-date",
    "clock-weekday",
    "clock-seconds",
    "week-numbers",
    "world-clocks",
];
const BUTTON_LAYOUT: &str = "button-layout";
const NO_BUTTONS: &str = ":";

pub struct Settings {
    _registration: Registration,
    _keys: Rc<Keys>,
}

type Served = (String, String, OwnedValue);

struct Keys {
    store: Store,
    served: RefCell<Vec<Served>>,
    wayland: Option<Rc<Wayland>>,
    no_buttons: Cell<bool>,
}

impl Settings {
    pub fn export(bus: &Bus, wayland: Option<&Rc<Wayland>>) -> Result<Self, Refusal> {
        let keys = Rc::new(Keys {
            served: RefCell::default(),
            store: Store::desktop(),
            wayland: wayland.cloned(),
            no_buttons: Cell::new(false),
        });
        keys.no_buttons.set(keys.mobile_alone());
        keys.served.replace(served(&keys.on_device()));
        if let Some(wayland) = wayland {
            let (bus, weak) = (bus.clone(), Rc::downgrade(&keys));
            wayland.on_outputs_changed(move || {
                if let Some(keys) = weak.upgrade() {
                    keys.follow_layout(&bus);
                }
            });
        }
        let (followed, weak) = (bus.clone(), Rc::downgrade(&keys));
        let following = meridian_loop::follow(&keys.store, SERVED_FROM, move |written| {
            if written
                .iter()
                .any(|name| name == groups::DeviceSettings::NAME)
            {
                meridian_device::forget();
            }
            if let Some(keys) = weak.upgrade() {
                keys.follow_served(&followed);
            }
        });
        if let Some(following) = following {
            following.keep();
        }
        let reading = Rc::clone(&keys);
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            portal::version(1),
            move |call| {
                let answer = match call.member().as_str() {
                    "ReadAll" => call
                        .args::<(Vec<String>,)>()
                        .map(|(patterns,)| Return::with((reading.read_all(&patterns),))),
                    "Read" => call
                        .args::<(String, String)>()
                        .and_then(|(namespace, key)| {
                            reading
                                .value(&namespace, &key)
                                .map(|value| Return::with((value,)))
                                .ok_or_else(|| {
                                    (
                                        error::UNKNOWN_PROPERTY,
                                        format!("no key {key} in namespace {namespace}"),
                                    )
                                })
                        }),
                    method => Err(portal::unknown_method(method)),
                };
                call.reply(answer);
            },
        )?;
        Ok(Self {
            _registration: registration,
            _keys: keys,
        })
    }
}

fn served(store: &Store) -> Vec<Served> {
    let mut served = toolkits_keys(store);
    served.extend(group::<groups::Appearance>(store, None));
    served.extend(group::<groups::Fonts>(store, None));
    served.extend(group::<groups::Glass>(store, None));
    served.extend(group::<groups::Motion>(store, None));
    served.extend(group::<groups::Panel>(store, Some(PANEL_CLOCK)));
    served.extend(group::<groups::Surfaces>(store, None));
    served.extend(group::<groups::Themes>(store, None));
    served.extend(group::<groups::WallpaperAccent>(store, None));
    served
}

fn toolkits_keys(store: &Store) -> Vec<Served> {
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
    // The light style is told as preferred: with no preference told, an app
    // that leans dark, or that judges by the GTK theme, stays dark.
    let toolkits: Vec<(&str, &str, OwnedValue)> = vec![
        (
            INTERFACE_SCHEMA,
            "color-scheme",
            owned(if dark { "prefer-dark" } else { "prefer-light" }),
        ),
        (
            APPEARANCE,
            "color-scheme",
            owned(if dark { 1u32 } else { 2 }),
        ),
        (
            INTERFACE_SCHEMA,
            "accent-color",
            owned(meridian_accent::name_of(&appearance, &wallpaper)),
        ),
        (
            APPEARANCE,
            "accent-color",
            owned((f64::from(red), f64::from(green), f64::from(blue))),
        ),
        (
            INTERFACE_SCHEMA,
            "font-name",
            owned(fonts.interface.as_str()),
        ),
        (
            INTERFACE_SCHEMA,
            "document-font-name",
            owned(fonts.document.as_str()),
        ),
        (
            INTERFACE_SCHEMA,
            "monospace-font-name",
            owned(fonts.monospace.as_str()),
        ),
        (
            INTERFACE_SCHEMA,
            "font-hinting",
            owned(fonts.hinting.name()),
        ),
        (INTERFACE_SCHEMA, "font-antialiasing", owned(antialiasing)),
        (
            INTERFACE_SCHEMA,
            "text-scaling-factor",
            owned(fonts.text_scaling),
        ),
        (WM_SCHEMA, "titlebar-font", owned(titlebar)),
        (INTERFACE_SCHEMA, "gtk-theme", owned(gtk)),
        (INTERFACE_SCHEMA, "icon-theme", owned(themes.icons.as_str())),
        (
            INTERFACE_SCHEMA,
            "cursor-theme",
            owned(themes.cursor_of(dark)),
        ),
        (INTERFACE_SCHEMA, "cursor-size", owned(cursor_size)),
        (SOUND_SCHEMA, "theme-name", owned(sound.theme.as_str())),
        (SOUND_SCHEMA, "event-sounds", owned(sound.event_sounds)),
        (WM_SCHEMA, "audible-bell", owned(sound.audible_bell)),
        (
            WM_SCHEMA,
            BUTTON_LAYOUT,
            owned(store.get::<groups::Windows>().button_layout),
        ),
        (
            INTERFACE_SCHEMA,
            "enable-animations",
            owned(motion.animations),
        ),
        (
            APPEARANCE,
            "reduced-motion",
            owned(u32::from(motion.reduced_motion)),
        ),
    ];
    toolkits
        .into_iter()
        .map(|(namespace, key, value)| (namespace.to_owned(), key.to_owned(), value))
        .collect()
}

fn group<G: Group>(store: &Store, only: Option<&[&str]>) -> impl Iterator<Item = Served> {
    let namespace = meridian_config::portal_namespace(G::NAME);
    meridian_config::table_of(&store.get::<G>())
        .into_iter()
        .filter(move |(key, _)| only.is_none_or(|only| only.contains(&key.as_str())))
        .map(move |(key, value)| (namespace.clone(), key, variant(value)))
}

fn variant(value: Toml) -> OwnedValue {
    fn of(value: Toml) -> zvariant::Value<'static> {
        match value {
            Toml::String(text) => text.into(),
            Toml::Integer(whole) => whole.into(),
            Toml::Float(number) => number.into(),
            Toml::Boolean(switch) => switch.into(),
            Toml::Datetime(date) => date.to_string().into(),
            Toml::Array(items) => {
                let items: Vec<zvariant::Value<'static>> = items
                    .into_iter()
                    .map(|item| zvariant::Value::Value(Box::new(of(item))))
                    .collect();
                zvariant::Value::Array(items.into())
            }
            Toml::Table(table) => {
                let table: HashMap<String, zvariant::Value<'static>> = table
                    .into_iter()
                    .map(|(key, value)| (key, zvariant::Value::Value(Box::new(of(value)))))
                    .collect();
                table.into()
            }
        }
    }
    owned(of(value))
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
    fn on_device(&self) -> Store {
        self.store.clone().on(meridian_device::current())
    }

    fn mobile_alone(&self) -> bool {
        let Some(wayland) = &self.wayland else {
            return false;
        };
        let outputs = wayland.outputs();
        let names: Vec<&str> = outputs.iter().map(|output| output.name.as_str()).collect();
        meridian_displays::mobile_alone(wayland.mobile_output().is_some(), &names)
    }

    fn follow_layout(&self, bus: &Bus) {
        let alone = self.mobile_alone();
        if self.no_buttons.replace(alone) == alone {
            return;
        }
        if let Some(value) = self.value(WM_SCHEMA, BUTTON_LAYOUT) {
            emit(bus, WM_SCHEMA, BUTTON_LAYOUT, value);
        }
    }

    fn served(&self, namespace: &str, key: &str) -> Option<OwnedValue> {
        self.served
            .borrow()
            .iter()
            .find(|(served_in, name, _)| served_in == namespace && name == key)
            .map(|(_, _, value)| value.clone())
    }

    fn follow_served(&self, bus: &Bus) {
        let now = served(&self.on_device());
        let was = self.served.replace(now.clone());
        for (namespace, key, value) in now {
            let same = was
                .iter()
                .any(|(was_in, name, old)| (was_in, name, old) == (&namespace, &key, &value));
            if !same {
                emit(bus, &namespace, &key, self.told(&namespace, &key, value));
            }
        }
    }

    fn told(&self, namespace: &str, key: &str, value: OwnedValue) -> OwnedValue {
        if namespace == WM_SCHEMA && key == BUTTON_LAYOUT && self.no_buttons.get() {
            portal::owned(NO_BUTTONS)
        } else {
            value
        }
    }

    fn value(&self, namespace: &str, key: &str) -> Option<OwnedValue> {
        self.served(namespace, key)
            .map(|value| self.told(namespace, key, value))
    }

    fn read_all(&self, patterns: &[String]) -> HashMap<String, HashMap<String, OwnedValue>> {
        let wanted = |name: &str| {
            patterns.is_empty() || patterns.iter().any(|pattern| matches(pattern, name))
        };
        let mut namespaces: HashMap<String, HashMap<String, OwnedValue>> = HashMap::new();
        for (namespace, key, value) in self.served.borrow().iter() {
            if wanted(namespace) {
                namespaces
                    .entry(namespace.clone())
                    .or_default()
                    .insert(key.clone(), self.told(namespace, key, value.clone()));
            }
        }
        namespaces
    }
}

fn emit(bus: &Bus, namespace: &str, key: &str, value: OwnedValue) {
    bus.emit(
        OBJECT_PATH,
        NAME,
        "SettingChanged",
        &(namespace, key, value),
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
