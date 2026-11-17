use meridian_config::groups::{Appearance, Style, WallpaperAccent};

use crate::{NAMED, nearest_named, resolve};

/// The accent there is by the appearance settings and the accents the
/// shell took from the wallpaper.
pub fn of(appearance: &Appearance, wallpaper: &WallpaperAccent) -> u32 {
    resolve(
        appearance.accent_from_wallpaper,
        appearance.accent.name(),
        (&wallpaper.light, &wallpaper.dark),
        appearance.style == Style::Dark,
    )
}

/// The name of the named accent apps are told of: the one set, or, while
/// the accent is taken from the wallpaper, the one nearest to it.
pub fn name_of(appearance: &Appearance, wallpaper: &WallpaperAccent) -> &'static str {
    if appearance.accent_from_wallpaper {
        NAMED[nearest_named(of(appearance, wallpaper))].name
    } else {
        appearance.accent.name()
    }
}
