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

use meridian_config::{Group, Store, groups};
use meridian_loop::bus::error;
use zbus::zvariant::OwnedValue;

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

type Served = (&'static str, &'static str, OwnedValue);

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
        keys.served.replace(served(&keys.store));
        if let Some(wayland) = wayland {
            let (bus, weak) = (bus.clone(), Rc::downgrade(&keys));
            wayland.on_outputs_changed(move || {
                if let Some(keys) = weak.upgrade() {
                    keys.follow_layout(&bus);
                }
            });
        }
        let (followed, weak) = (bus.clone(), Rc::downgrade(&keys));
        let following = meridian_loop::follow(&keys.store, SERVED_FROM, move |_| {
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
            owned(if dark { "prefer-dark" } else { "default" }),
        ),
        (APPEARANCE, "color-scheme", owned(u32::from(dark))),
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
            .find(|(served_in, name, _)| *served_in == namespace && *name == key)
            .map(|(_, _, value)| value.clone())
    }

    fn follow_served(&self, bus: &Bus) {
        let now = served(&self.store);
        let was = self.served.replace(now.clone());
        for (namespace, key, value) in now {
            let same = was
                .iter()
                .any(|(was_in, name, old)| (*was_in, *name, old) == (namespace, key, &value));
            if !same {
                emit(bus, namespace, key, self.told(namespace, key, value));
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
                    .entry((*namespace).to_owned())
                    .or_default()
                    .insert((*key).to_owned(), self.told(namespace, key, value.clone()));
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
