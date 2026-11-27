//! What can be picked for the look of the desktop, for Settings and the
//! `meridian style` command to offer the same.

mod themes;
mod wallpapers;

pub use themes::{
    Theme, cursor_themes, folders, gtk_theme_shown, gtk_themes, icon_themes, sound_themes,
};
pub use wallpapers::{
    Wallpaper, WallpaperError, add, added, added_folder, copy_name, installed, set_wallpaper,
};
