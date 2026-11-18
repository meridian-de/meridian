use meridian_config::groups::{Appearance, Style, WallpaperAccent};

use crate::{nearest_known, resolve, told};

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

/// The name of the accent other toolkits are told of, of those they know:
/// the one for the accent set, or, while the accent is taken from the
/// wallpaper, the one nearest to it.
pub fn name_of(appearance: &Appearance, wallpaper: &WallpaperAccent) -> &'static str {
    if appearance.accent_from_wallpaper {
        nearest_known(of(appearance, wallpaper))
    } else {
        told(appearance.accent.name())
    }
}
