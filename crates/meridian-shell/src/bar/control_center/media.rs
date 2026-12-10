//! The media tile: what the player shown plays, with its cover, and buttons
//! to go back, play or pause and go on; a press on the song brings its
//! player up. With nothing playing it says so. A song the player goes on
//! to shows on the OSD while the card is closed.

use meridian_locale::tr;
use meridian_toolkit::{
    Align, Insets, View, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, column, overlay,
    paint, row, surface::WidgetMaterial, symbol,
};

use super::{Event, controls::titled};
use crate::{
    bar::{Bars, Message},
    control_center::layout::Size,
    now_playing::{Action, Song},
};

const PADDING: Insets = Insets {
    top: 14.0,
    right: 10.0,
    bottom: 7.0,
    left: 14.0,
};
const COVER: f32 = 48.0;
const COVER_RADIUS: f32 = 8.0;
const NO_COVER: f32 = 21.0;
const SPACING: f32 = 10.0;
const SHORT_PADDING: f32 = 9.0;
const SHORT_NO_COVER: f32 = 18.0;
const SHORT_SPACING: f32 = 8.0;
/// How tall the buttons are, how wide where they do not share the tile's
/// width, and how far apart from what is before them.
const BUTTON: f32 = 28.0;
const SHORT_BUTTON: f32 = 30.0;

impl Bars {
    pub(super) fn media_view(&self, size: Size) -> View<Message> {
        let playback = &self.playback;
        let shown = playback.playing().cloned().unwrap_or_default();
        let title = playback
            .playing()
            .map_or_else(|| tr!("not-playing"), |playing| playing.title.clone());
        let song = titled(&title, Some(&shown.artist));
        let tall = size == Size::Large;
        let tiles = super::controls::CARD_TILES;
        let short_cover = tiles.height - 2.0 * SHORT_PADDING;
        let cover = if tall {
            playback.cover_view(COVER, COVER_RADIUS, NO_COVER)
        } else {
            playback.cover_view(
                short_cover,
                meridian_toolkit::style::control_radius(short_cover),
                SHORT_NO_COVER,
            )
        }
        .inset()
        .align(Align::Start, Align::Center);
        let mut about = row![cover, song].spacing(if tall { SPACING } else { SHORT_SPACING });
        if shown.can_raise {
            about = about.on_press(Message::Center(Event::Raise));
        }
        let play = if shown.playing {
            ("media-playback-pause-symbolic", tr!("pause"))
        } else {
            ("media-playback-start-symbolic", tr!("play"))
        };
        let button = |((name, tooltip), action, can): ((&str, String), Action, bool)| {
            let button = overlay![symbol(name, tiles.symbol).align(Align::Center, Align::Center)]
                .radius(meridian_toolkit::style::control_radius(BUTTON))
                .item_control(true)
                .tooltip(tooltip)
                .on_press(Message::NowPlaying(crate::now_playing::Event::Act(action)))
                .enabled(can);
            if tall {
                button.min_size(0.0, BUTTON).expand_width()
            } else {
                button.min_size(SHORT_BUTTON, BUTTON)
            }
        };
        let play = (play, Action::PlayPause, shown.can_play_pause);
        let buttons = if size == Size::Medium {
            vec![button(play)]
        } else {
            vec![
                button((
                    ("media-skip-backward-symbolic", tr!("previous")),
                    Action::Previous,
                    shown.can_go_previous,
                )),
                button(play),
                button((
                    ("media-skip-forward-symbolic", tr!("next")),
                    Action::Next,
                    shown.can_go_next,
                )),
            ]
        };
        let parts: View<Message> = if tall {
            column![
                about.expand_height().align(Align::Fill, Align::Start),
                row(buttons),
            ]
            .margin(PADDING)
            .into()
        } else {
            row![
                about.expand_width().align(Align::Fill, Align::Center),
                row(buttons).align(Align::End, Align::Center),
            ]
            .margin(Insets::all(SHORT_PADDING))
            .into()
        };
        overlay![parts]
            .min_size(0.0, tiles.height)
            .radius_within(super::CARD_RADIUS, super::CARD_PADDING.left)
            .background(paint::GLASS_CONTROL)
            .inset()
            .into()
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
