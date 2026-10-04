use gio::prelude::*;

use crate::{libadwaita, resolve};

/// The accent `org.gnome.desktop.interface` and `org.meridian.appearance`
/// hold, either of which may be missing or lack the keys.
pub fn from_settings(interface: Option<&gio::Settings>, appearance: Option<&gio::Settings>) -> u32 {
    let has_key = |settings: &&gio::Settings, key: &str| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(key))
    };
    let name = interface
        .filter(|interface| has_key(interface, "accent-color"))
        .map(|interface| interface.string("accent-color"))
        .unwrap_or_default();
    let Some(appearance) = appearance.filter(|appearance| has_key(appearance, "wallpaper-accent"))
    else {
        return libadwaita(&name);
    };
    let dark = interface.is_some_and(|interface| interface.string("color-scheme") == "prefer-dark");
    let (light_accent, dark_accent): (String, String) = appearance
        .value("wallpaper-accent")
        .get()
        .unwrap_or_default();
    resolve(
        appearance.boolean("accent-from-wallpaper"),
        &name,
        (&light_accent, &dark_accent),
        dark,
    )
}
