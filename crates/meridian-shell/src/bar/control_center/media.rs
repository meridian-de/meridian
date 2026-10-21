//! The media tile: what the player shown plays, with its cover, and buttons
//! to go back, play or pause and go on; a press on the song brings its
//! player up. With nothing playing it says so. A song the player goes on
//! to shows on the OSD while the card is closed.

use meridian_i18n::gettext;
use meridian_toolkit::{Align, Paint, Sides, View, column, overlay, row, style::Style, symbol};

use super::{Event, controls::titled, parts::SYMBOL};
use crate::{
    bar::{Bars, Message},
    now_playing::{Action, Song},
};

const PADDING: Sides = Sides {
    top: 12.0,
    right: 12.0,
    bottom: 6.0,
    left: 12.0,
};
const WIDE_PADDING: f32 = 12.0;
const RADIUS: f32 = 30.0;
const SPACING: f32 = 4.0;
const WIDE_SPACING: f32 = 10.0;
const COVER: f32 = 36.0;
const COVER_RADIUS: f32 = 10.0;
const NO_COVER: f32 = 18.0;
const BUTTON: f32 = 28.0;
const WIDE_BUTTON: f32 = 24.0;

impl Bars {
    pub(super) fn media_view(&self, style: &Style, wide: bool) -> View<Message> {
        let playback = &self.playback;
        let shown = playback.playing().cloned().unwrap_or_default();
        let title = playback
            .playing()
            .map_or_else(|| gettext("Not Playing"), |playing| playing.title.clone());
        let cover = playback
            .cover_view(style, COVER, COVER_RADIUS, NO_COVER)
            .inset(style)
            .align(Align::Start, Align::Center);
        let song = titled(&title, Some(&shown.artist)).spacing(SPACING);
        let mut about = if wide {
            row([cover, song]).spacing(WIDE_SPACING)
        } else {
            column([cover, song]).spacing(SPACING)
        };
        if shown.can_raise {
            about = about.on_press(Message::Center(Event::Raise));
        }
        let play = if shown.playing {
            ("media-playback-pause-symbolic", gettext("Pause"))
        } else {
            ("media-playback-start-symbolic", gettext("Play"))
        };
        let buttons = [
            (
                ("media-skip-backward-symbolic", gettext("Previous")),
                Action::Previous,
                shown.can_go_previous,
            ),
            (play, Action::PlayPause, shown.can_play_pause),
            (
                ("media-skip-forward-symbolic", gettext("Next")),
                Action::Next,
                shown.can_go_next,
            ),
        ]
        .map(|((name, tooltip), action, can)| {
            let button = overlay([symbol(name, SYMBOL).align(Align::Center, Align::Center)])
                .radius(BUTTON / 2.0)
                .item_control(style, true)
                .tooltip(tooltip)
                .on_press(Message::NowPlaying(crate::now_playing::Event::Act(action)))
                .sensitive(can);
            if wide {
                button.least(WIDE_BUTTON, BUTTON)
            } else {
                button.least(0.0, BUTTON).expand(true, false)
            }
        });
        let (parts, padding) = if wide {
            (
                row([
                    about.expand(true, false).align(Align::Fill, Align::Center),
                    row(buttons).align(Align::End, Align::Center),
                ]),
                Sides::all(WIDE_PADDING),
            )
        } else {
            (column([about.expand(false, true), row(buttons)]), PADDING)
        };
        overlay([parts.margin(padding)])
            .radius(RADIUS)
            .fill(Paint::Current(style.controls(style.glass).fill))
            .inset(style)
    }

    pub(super) fn media_raised(&mut self) {
        self.playback
            .update(crate::now_playing::Event::Act(Action::Raise));
        self.menu_closed();
    }

    pub(in crate::bar) fn song_went_on(&self, song: Song) {
        let Some(playing) = self.playback.playing() else {
            return;
        };
        match song {
            Song::Plays => {
                let in_front = self
                    .shell
                    .wayland
                    .windows()
                    .into_iter()
                    .find(|window| window.activated && !window.minimized);
                if self.center_open()
                    || in_front.is_some_and(|window| {
                        window.fullscreen || same_app(&window.app_id, &playing.desktop_entry)
                    })
                {
                    return;
                }
                self.center.osd.show_song(playing);
            }
            Song::Covered => self.center.osd.show_cover_of(playing),
        }
    }
}

fn same_app(app_id: &str, entry: &str) -> bool {
    let name = |id: &str| {
        id.trim_end_matches(".desktop")
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_lowercase()
    };
    !entry.is_empty() && name(app_id) == name(entry)
}

#[cfg(test)]
mod tests {
    use super::same_app;

    #[test]
    fn a_window_and_a_desktop_entry_name_one_app_by_their_last_part() {
        assert!(same_app("org.mozilla.firefox", "firefox"));
        assert!(same_app("Spotify", "spotify.desktop"));
        assert!(!same_app("firefox", ""));
        assert!(!same_app("org.gnome.Music", "org.gnome.Totem"));
    }
}
