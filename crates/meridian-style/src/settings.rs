use gio::prelude::*;

use crate::{Choices, Scheme};

/// The choices `org.gnome.desktop.interface` and `org.meridian.appearance`
/// hold, either of which may be missing or lack the keys.
pub fn choices(interface: Option<&gio::Settings>, appearance: Option<&gio::Settings>) -> Choices {
    let has_key = |settings: &gio::Settings, key: &str| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(key))
    };
    let defaults = Choices::default();
    let scheme = match interface {
        Some(interface) if interface.string("color-scheme") == "prefer-dark" => Scheme::Dark,
        _ => Scheme::Light,
    };
    let glass = appearance
        .filter(|appearance| has_key(appearance, "glass"))
        .map_or(defaults.glass, |appearance| appearance.boolean("glass"));
    let glass_tint = appearance
        .filter(|appearance| has_key(appearance, "glass-tint") && appearance.boolean("glass-tint"))
        .map_or(0.0, |appearance| {
            meridian_accent::glass_tint(appearance.double("glass-tint-strength"))
        });
    let shell_dark = appearance
        .filter(|appearance| has_key(appearance, "shell-dark"))
        .is_some_and(|appearance| appearance.boolean("shell-dark"));
    Choices {
        scheme,
        accent: meridian_accent::from_settings(interface, appearance),
        glass,
        glass_tint,
        shell_dark,
    }
}

/// The session's settings the look is chosen by, those installed.
pub struct Session {
    interface: Option<gio::Settings>,
    appearance: Option<gio::Settings>,
}

impl Session {
    pub fn open() -> Self {
        Self {
            interface: installed("org.gnome.desktop.interface"),
            appearance: installed("org.meridian.appearance"),
        }
    }

    pub fn choices(&self) -> Choices {
        choices(self.interface.as_ref(), self.appearance.as_ref())
    }

    /// The interface font as its description, empty when none is set, and
    /// how much larger than chosen all text is.
    pub fn text(&self) -> (String, f64) {
        let Some(interface) = &self.interface else {
            return (String::new(), 1.0);
        };
        let has_key = |key: &str| {
            interface
                .settings_schema()
                .is_some_and(|schema| schema.has_key(key))
        };
        let font = if has_key("font-name") {
            interface.string("font-name").to_string()
        } else {
            String::new()
        };
        let scale = if has_key("text-scaling-factor") {
            interface.double("text-scaling-factor")
        } else {
            1.0
        };
        (font, scale)
    }

    /// Calls `changed` whenever a key the choices or the text are read from
    /// changes.
    pub fn connect_changed(&self, changed: impl Fn() + Clone + 'static) {
        for settings in [&self.interface, &self.appearance].into_iter().flatten() {
            let changed = changed.clone();
            settings.connect_changed(None, move |_, key| {
                if matches!(
                    key,
                    "color-scheme"
                        | "accent-color"
                        | "accent-from-wallpaper"
                        | "wallpaper-accent"
                        | "glass"
                        | "glass-tint"
                        | "glass-tint-strength"
                        | "shell-dark"
                        | "font-name"
                        | "text-scaling-factor"
                ) {
                    changed();
                }
            });
        }
    }
}

/// The settings of `schema`, unless it is not installed, where
/// `gio::Settings::new` would abort.
pub fn installed(schema: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    Some(gio::Settings::new(schema))
}

#[cfg(test)]
mod tests {
    use gio::prelude::*;

    use super::choices;
    use crate::Scheme;

    #[test]
    fn the_interface_s_scheme_and_accent_are_chosen() {
        let backend = gio::memory_settings_backend_new();
        let schema = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup("org.gnome.desktop.interface", true))
            .expect("the desktop's interface schema installed");
        let interface = gio::Settings::new_full(&schema, Some(&backend), None);
        assert_eq!(choices(Some(&interface), None).scheme, Scheme::Light);
        interface.set_string("color-scheme", "prefer-dark").unwrap();
        interface.set_string("accent-color", "teal").unwrap();
        let chosen = choices(Some(&interface), None);
        assert_eq!((chosen.scheme, chosen.accent), (Scheme::Dark, 0x2190a4));
        assert!(chosen.glass);
        assert!(chosen.glass_tint.abs() < f32::EPSILON);
    }
}
