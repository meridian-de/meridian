//! Now Playing, on the bar and in the dock: a pill with the cover, the
//! song sliding when too long and bars moving while it plays, tinted with
//! the cover's color; and a card with the cover large, where in the song
//! it is, the buttons, and the players to choose from.

mod playback;

use meridian_applets::settings::AppletValue;

pub use playback::{Action, Event, Playback, Song};

/// Where the pill is: on the bar, one line; in the dock, as tall as an
/// icon, the song over the artist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Bar,
    Dock,
}

/// How it looks, as its settings say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub visualizer: bool,
    pub cover_color: bool,
    pub always_shown: bool,
}

impl Look {
    pub fn of(values: &[(String, AppletValue)]) -> Self {
        let on = |key: &str| {
            meridian_applets::settings::find(values, key)
                .and_then(AppletValue::as_bool)
                .unwrap_or(false)
        };
        Self {
            visualizer: on("visualizer"),
            cover_color: on("cover-color"),
            always_shown: on("always-shown"),
        }
    }

    /// As set for `instance` in `panel`.
    pub fn for_instance(panel: &meridian_config::groups::Panel, instance: &str) -> Self {
        Self::of(&meridian_applets::settings::built_in_values(
            panel, instance,
        ))
    }
}

/// `microseconds` as minutes and seconds, hours too when there are.
pub fn time(microseconds: i64) -> String {
    let seconds = (microseconds / 1_000_000).max(0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}
