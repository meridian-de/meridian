//! A choice the dark style may have of its own, as the wallpaper and the
//! cursor do: a switch that is on while it differs from the light style's,
//! and while it is on, which style's choice the page shows and changes,
//! the one in use to begin with.

use meridian_i18n::gettext;
use meridian_toolkit::{View, label, switch_row, toggle_group};

use crate::window::Message;

#[derive(Default)]
pub struct DarkChoice {
    asked: bool,
    shown: Option<bool>,
}

impl DarkChoice {
    /// Whether the switch is on, the choices of the styles `differ`ing.
    pub fn on(&self, differ: bool) -> bool {
        differ || self.asked
    }

    /// Whether the dark style's choice is the one shown and changed, or
    /// none while both styles have one.
    pub fn editing_dark(&self, differ: bool) -> Option<bool> {
        self.on(differ)
            .then(|| self.shown.unwrap_or_else(dark_in_use))
    }

    /// Flips the switch; turned off, it gives back whether the dark style
    /// is in use, for its choice to become the other's.
    pub fn flip(&mut self, differ: bool) -> Option<bool> {
        if self.on(differ) {
            self.asked = false;
            self.shown = None;
            Some(dark_in_use())
        } else {
            self.asked = true;
            self.shown = None;
            None
        }
    }

    pub fn show(&mut self, dark: bool) {
        self.shown = Some(dark);
    }

    /// The switch, telling `flipped`.
    pub fn row(&self, differ: bool, flipped: Message) -> View<Message> {
        switch_row(
            gettext("Different in Dark Style"),
            "",
            self.on(differ),
            flipped,
        )
    }

    /// Which style's choice is shown, while they differ, each saying what
    /// it shows in its tooltip: each tells `shown` with whether it is the
    /// dark one.
    pub fn styles(
        &self,
        differ: bool,
        [light, night]: [String; 2],
        shown: fn(bool) -> Message,
    ) -> Option<View<Message>> {
        let dark = self.editing_dark(differ)?;
        Some(toggle_group(
            [
                (
                    label(gettext("Light"))
                        .font(meridian_toolkit::Font::HEADING)
                        .into(),
                    light,
                    shown(false),
                ),
                (
                    label(gettext("Dark"))
                        .font(meridian_toolkit::Font::HEADING)
                        .into(),
                    night,
                    shown(true),
                ),
            ],
            Some(usize::from(dark)),
        ))
    }
}

fn dark_in_use() -> bool {
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("org.gnome.desktop.interface", true))
        .is_some_and(|_| {
            gio::prelude::SettingsExt::string(
                &gio::Settings::new("org.gnome.desktop.interface"),
                "color-scheme",
            ) == "prefer-dark"
        })
}
