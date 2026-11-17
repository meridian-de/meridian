use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gio::prelude::*;
use meridian_config::{
    Group, Store,
    groups::{Appearance, Fonts, Glass, Motion, Style, Themes, WallpaperAccent},
};

use crate::{Choices, Scheme};

/// The choices the appearance and glass settings hold, with the accents
/// the shell took from the `wallpaper`.
pub fn choices(appearance: &Appearance, wallpaper: &WallpaperAccent, glass: &Glass) -> Choices {
    Choices {
        scheme: match appearance.style {
            Style::Light => Scheme::Light,
            Style::Dark => Scheme::Dark,
        },
        accent: meridian_accent::of(appearance, wallpaper),
        glass: glass.enabled,
        glass_tint: if glass.tint {
            meridian_accent::glass_tint(glass.tint_strength)
        } else {
            0.0
        },
        glass_clarity: glass.clarity.clamp(0.0, 1.0) as f32,
        shell_dark: appearance.shell_dark,
    }
}

/// The session's settings the look is chosen by: its settings files, as
/// the session's own parts read them, or the Settings
/// portal, which an app reads them through in a sandbox or under another
/// desktop.
pub struct Session(Source);

enum Source {
    Settings {
        config: Store,
        following: RefCell<Vec<gio::glib::SourceId>>,
    },
    Portal(Rc<Portal>),
}

/// How the session has an app that draws itself draw: how glyphs are
/// fitted to the pixel grid, the icon theme, whether animations play, and
/// whether less motion is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendering {
    pub hinting: String,
    pub icon_theme: String,
    pub animations: bool,
    pub reduced_motion: bool,
}

const INTERFACE: &str = "org.gnome.desktop.interface";
const APPEARANCE: &str = "org.freedesktop.appearance";
const LOOK_KEYS: [&str; 9] = [
    "color-scheme",
    "accent-color",
    "font-name",
    "text-scaling-factor",
    "font-hinting",
    "icon-theme",
    "enable-animations",
    "reduced-motion",
    "contrast",
];

impl Session {
    /// The session's own settings, from its settings files.
    pub fn open() -> Self {
        Self(Source::Settings {
            config: Store::desktop(),
            following: RefCell::default(),
        })
    }

    /// The Settings portal's, where there is one on the session bus.
    pub fn portal() -> Option<Self> {
        let portal = Rc::new(Portal::read()?);
        Self::follow(&portal);
        Some(Self(Source::Portal(portal)))
    }

    pub fn choices(&self) -> Choices {
        match &self.0 {
            Source::Settings { config, .. } => choices(&config.get(), &config.get(), &config.get()),
            Source::Portal(portal) => portal.choices(),
        }
    }

    /// The interface font as its description, empty when none is set, and
    /// how much larger than chosen all text is.
    pub fn text(&self) -> (String, f64) {
        if let Source::Settings { config, .. } = &self.0 {
            let fonts = config.get::<Fonts>();
            return (fonts.interface, fonts.text_scaling);
        }
        let font = self.string(INTERFACE, "font-name").unwrap_or_default();
        let scale = self
            .value(INTERFACE, "text-scaling-factor")
            .and_then(|value| value.get::<f64>())
            .unwrap_or(1.0);
        (font, scale)
    }

    pub fn rendering(&self) -> Rendering {
        let (animations, reduced_motion) = match &self.0 {
            Source::Settings { config, .. } => {
                let motion = config.get::<Motion>();
                (motion.animations, motion.reduced_motion)
            }
            Source::Portal(portal) => (
                self.value(INTERFACE, "enable-animations")
                    .and_then(|value| value.get::<bool>())
                    .unwrap_or(true),
                portal
                    .value(APPEARANCE, "reduced-motion")
                    .and_then(|value| value.get::<u32>())
                    == Some(1),
            ),
        };
        let (hinting, icon_theme) = match &self.0 {
            Source::Settings { config, .. } => (
                config.get::<Fonts>().hinting.name().to_owned(),
                config.get::<Themes>().icons,
            ),
            Source::Portal(_) => (
                self.string(INTERFACE, "font-hinting").unwrap_or_default(),
                self.string(INTERFACE, "icon-theme").unwrap_or_default(),
            ),
        };
        Rendering {
            hinting,
            icon_theme,
            animations,
            reduced_motion,
        }
    }

    fn value(&self, schema: &str, key: &str) -> Option<gio::glib::Variant> {
        match &self.0 {
            Source::Settings { .. } => None,
            Source::Portal(portal) => portal.value(schema, key),
        }
    }

    fn string(&self, schema: &str, key: &str) -> Option<String> {
        self.value(schema, key)?.str().map(str::to_owned)
    }

    /// Calls `changed` whenever a key the choices, the text or the
    /// rendering are read from changes.
    pub fn connect_changed(&self, changed: impl Fn() + Clone + 'static) {
        match &self.0 {
            Source::Settings { config, following } => {
                following.borrow_mut().extend(config.follow(
                    &[
                        Appearance::NAME,
                        Fonts::NAME,
                        Glass::NAME,
                        Motion::NAME,
                        Themes::NAME,
                        WallpaperAccent::NAME,
                    ],
                    move |_| changed(),
                ));
            }
            Source::Portal(portal) => portal.told.borrow_mut().push(Box::new(changed)),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Source::Settings { following, .. } = &self.0 {
            for source in following.take() {
                source.remove();
            }
        }
    }
}

struct Portal {
    values: RefCell<HashMap<(String, String), gio::glib::Variant>>,
    told: RefCell<Vec<Box<dyn Fn()>>>,
    changes: RefCell<Option<gio::SignalSubscription>>,
}

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";

impl Portal {
    /// Reads the namespaces, waiting for the portal as a toolkit does as it
    /// starts, so the first frame is drawn in the session's look.
    fn read() -> Option<Self> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let namespaces = vec![APPEARANCE.to_owned(), INTERFACE.to_owned()];
        let reply = bus
            .call_sync(
                Some(PORTAL),
                PORTAL_PATH,
                SETTINGS,
                "ReadAll",
                Some(&(namespaces,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()?;
        Some(Self::of(&reply))
    }

    fn of(reply: &gio::glib::Variant) -> Self {
        let mut values = HashMap::new();
        for namespace in reply.child_value(0).iter() {
            let Some(name) = namespace.child_value(0).str().map(str::to_owned) else {
                continue;
            };
            for entry in namespace.child_value(1).iter() {
                let (Some(key), Some(value)) = (
                    entry.child_value(0).str().map(str::to_owned),
                    entry.child_value(1).as_variant(),
                ) else {
                    continue;
                };
                values.insert((name.clone(), key), value);
            }
        }
        Self {
            values: RefCell::new(values),
            told: RefCell::default(),
            changes: RefCell::default(),
        }
    }

    fn value(&self, namespace: &str, key: &str) -> Option<gio::glib::Variant> {
        self.values
            .borrow()
            .get(&(namespace.to_owned(), key.to_owned()))
            .cloned()
    }

    fn choices(&self) -> Choices {
        let defaults = Choices::default();
        let scheme = match self
            .value(APPEARANCE, "color-scheme")
            .and_then(|value| value.get::<u32>())
        {
            Some(1) => Scheme::Dark,
            _ => Scheme::Light,
        };
        let accent = self
            .value(APPEARANCE, "accent-color")
            .and_then(|value| value.get::<(f64, f64, f64)>())
            .filter(|(red, green, blue)| {
                [red, green, blue]
                    .iter()
                    .all(|channel| (0.0..=1.0).contains(*channel))
            })
            .map_or(defaults.accent, |(red, green, blue)| {
                let byte = |channel: f64| (channel * 255.0).round() as u32;
                byte(red) << 16 | byte(green) << 8 | byte(blue)
            });
        Choices {
            scheme,
            accent,
            ..defaults
        }
    }
}

impl Session {
    fn follow(portal: &Rc<Portal>) {
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            return;
        };
        let weak = Rc::downgrade(portal);
        let subscription = bus.subscribe_to_signal(
            Some(PORTAL),
            Some(SETTINGS),
            Some("SettingChanged"),
            Some(PORTAL_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some(portal) = weak.upgrade() else {
                    return;
                };
                let parameters = signal.parameters;
                let (Some(namespace), Some(key), Some(value)) = (
                    parameters.child_value(0).str().map(str::to_owned),
                    parameters.child_value(1).str().map(str::to_owned),
                    parameters.child_value(2).as_variant(),
                ) else {
                    return;
                };
                if namespace != APPEARANCE && namespace != INTERFACE {
                    return;
                }
                let looks = LOOK_KEYS.contains(&key.as_str());
                portal.values.borrow_mut().insert((namespace, key), value);
                if looks {
                    for told in portal.told.borrow().iter() {
                        told();
                    }
                }
            },
        );
        portal.changes.replace(Some(subscription));
    }
}

#[cfg(test)]
mod tests {
    use gio::prelude::*;

    use super::choices;
    use crate::Scheme;

    #[test]
    fn the_portal_s_scheme_accent_and_rendering_are_chosen() {
        use std::{collections::HashMap, rc::Rc};

        use gio::glib::Variant;

        use super::{Portal, Rendering, Session, Source};

        let appearance: HashMap<String, Variant> = HashMap::from([
            ("color-scheme".to_owned(), 1u32.to_variant()),
            ("accent-color".to_owned(), (0.0, 0.5, 1.0).to_variant()),
            ("reduced-motion".to_owned(), 1u32.to_variant()),
        ]);
        let interface: HashMap<String, Variant> = HashMap::from([
            ("font-name".to_owned(), "Inter 11".to_variant()),
            ("text-scaling-factor".to_owned(), 1.25.to_variant()),
            ("font-hinting".to_owned(), "full".to_variant()),
            ("icon-theme".to_owned(), "Papirus".to_variant()),
        ]);
        let reply = (HashMap::from([
            ("org.freedesktop.appearance".to_owned(), appearance),
            ("org.gnome.desktop.interface".to_owned(), interface),
        ]),)
            .to_variant();
        let session = Session(Source::Portal(Rc::new(Portal::of(&reply))));
        let chosen = session.choices();
        assert_eq!((chosen.scheme, chosen.accent), (Scheme::Dark, 0x0080ff));
        assert_eq!(session.text(), ("Inter 11".to_owned(), 1.25));
        assert_eq!(
            session.rendering(),
            Rendering {
                hinting: "full".to_owned(),
                icon_theme: "Papirus".to_owned(),
                animations: true,
                reduced_motion: true,
            }
        );
    }

    #[test]
    fn the_appearance_s_style_and_accent_are_chosen() {
        use meridian_config::groups::{Accent, Appearance, Glass, Style, WallpaperAccent};
        let (wallpaper, glass) = (WallpaperAccent::default(), Glass::default());
        assert_eq!(
            choices(&Appearance::default(), &wallpaper, &glass).scheme,
            Scheme::Light
        );
        let appearance = Appearance {
            style: Style::Dark,
            accent: Accent::Teal,
            shell_dark: true,
            ..Appearance::default()
        };
        let chosen = choices(&appearance, &wallpaper, &glass);
        assert_eq!((chosen.scheme, chosen.accent), (Scheme::Dark, 0x2190a4));
        assert!(chosen.shell_dark);
        assert!(chosen.glass);
        assert!(chosen.glass_tint.abs() < f32::EPSILON);
    }
}
