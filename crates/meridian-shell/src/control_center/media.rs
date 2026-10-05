//! The media tile: what an MPRIS player on the session bus is playing, with
//! its cover, and buttons to go back, play or pause and go on. The player
//! shown is the one playing, else the last one that played. With none there
//! it says so.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::gettext;
use meridian_media::{Players, Playing};

use crate::symbol;

const COVER_SIZE: i32 = 36;

/// What became of the song the player shown plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Song {
    /// Another one plays, or it plays again after a pause.
    Plays,
    /// Its cover came, or changed.
    Covered,
}

type Told = Box<dyn Fn(&Playing, Song)>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    player: String,
    title: String,
    artist: String,
    art_url: String,
    playing: bool,
}
const NO_COVER: &str = "audio-x-generic-symbolic";
/// The glyph in the middle of the cover's place while there is none.
const NO_COVER_SIZE: i32 = 18;

pub struct Media {
    tile: gtk::Box,
    about: gtk::Box,
    controls: gtk::Box,
    cover: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    previous: gtk::Button,
    play_pause: gtk::Button,
    next: gtk::Button,
    players: Rc<Players>,
    cover_url: RefCell<String>,
    cover_load: RefCell<Option<glib::JoinHandle<()>>>,
    song: RefCell<Option<Shown>>,
    went_on: Told,
}

impl Media {
    /// Fills `tile`; `raised` runs once a click on it has brought the
    /// player's window up, and `went_on` once the player shown plays
    /// another song, plays again after a pause, or its song's cover comes.
    pub fn new(
        tile: &gtk::Box,
        raised: impl Fn() + 'static,
        went_on: impl Fn(&Playing, Song) + 'static,
    ) -> Rc<Self> {
        let about = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .vexpand(true)
            .build();
        let cover = gtk::Image::builder()
            .icon_name(NO_COVER)
            .pixel_size(NO_COVER_SIZE)
            .css_classes(["cover"])
            .overflow(gtk::Overflow::Hidden)
            .halign(gtk::Align::Start)
            .build();
        about.append(&cover);
        let labels = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .valign(gtk::Align::Center)
            .build();
        let heading = gtk::Label::builder().css_classes(["title"]).build();
        let artist = gtk::Label::builder().css_classes(["subtitle"]).build();
        for label in [&heading, &artist] {
            label.set_xalign(0.0);
            super::parts::shorten(label);
            labels.append(label);
        }
        about.append(&labels);
        tile.append(&about);
        let controls = gtk::Box::builder().homogeneous(true).build();
        let button = |icon: &str, tooltip: &str| {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tooltip)
                .css_classes(["media-button"])
                .build();
            controls.append(&button);
            button
        };
        let previous = button("media-skip-backward-symbolic", &gettext("Previous"));
        let play_pause = button("media-playback-start-symbolic", &gettext("Play"));
        let next = button("media-skip-forward-symbolic", &gettext("Next"));
        tile.append(&controls);

        let media = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let changed = weak.clone();
            Self {
                tile: tile.clone(),
                about: about.clone(),
                controls: controls.clone(),
                cover,
                title: heading,
                artist,
                previous,
                play_pause,
                next,
                players: Players::watch(move || {
                    if let Some(media) = changed.upgrade() {
                        media.show();
                    }
                }),
                cover_url: RefCell::default(),
                cover_load: RefCell::default(),
                song: RefCell::default(),
                went_on: Box::new(went_on),
            }
        });
        for (button, method) in [
            (&media.previous, "Previous"),
            (&media.play_pause, "PlayPause"),
            (&media.next, "Next"),
        ] {
            let players = Rc::downgrade(&media.players);
            button.connect_clicked(move |_| {
                if let Some(players) = players.upgrade() {
                    players.call(method);
                }
            });
        }
        // A click on what is playing brings its player up.
        let click = gtk::GestureClick::new();
        let players = Rc::downgrade(&media.players);
        click.connect_released(move |_, _, _, _| {
            let Some(players) = players.upgrade() else {
                return;
            };
            if players.shown().is_some_and(|playing| playing.can_raise) {
                players.raise();
                raised();
            }
        });
        about.add_controller(click);
        media.show();
        media
    }

    /// Across the card, all on one row; else the cover over the song, over
    /// the buttons.
    pub fn set_wide(&self, wide: bool) {
        let (orientation, spacing) = if wide {
            (gtk::Orientation::Horizontal, 10)
        } else {
            (gtk::Orientation::Vertical, 4)
        };
        self.tile.set_orientation(orientation);
        self.about.set_orientation(orientation);
        self.about.set_spacing(spacing);
        self.about.set_hexpand(wide);
        self.controls.set_valign(if wide {
            gtk::Align::Center
        } else {
            gtk::Align::Fill
        });
        super::parts::set_class(&self.tile, "wide", wide);
    }

    pub fn play_pause(&self) {
        self.players.call("PlayPause");
    }

    pub fn next(&self) {
        self.players.call("Next");
    }

    pub fn previous(&self) {
        self.players.call("Previous");
    }

    fn show(&self) {
        let playing = self.players.shown();
        if let Some(playing) = &playing {
            self.follow_song(playing);
        }
        self.title.set_text(
            &playing
                .as_ref()
                .map_or_else(|| gettext("Not Playing"), |playing| playing.title.clone()),
        );
        self.artist.set_text(
            playing
                .as_ref()
                .map_or("", |playing| playing.artist.as_str()),
        );
        self.show_cover(
            playing
                .as_ref()
                .map(|playing| playing.art_url.clone())
                .unwrap_or_default(),
        );
        let playing = playing.unwrap_or_default();
        symbol::replace_on(
            &self.play_pause,
            if playing.playing {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            },
        );
        self.play_pause.set_tooltip_text(Some(&if playing.playing {
            gettext("Pause")
        } else {
            gettext("Play")
        }));
        self.previous.set_sensitive(playing.can_go_previous);
        self.play_pause.set_sensitive(playing.can_play_pause);
        self.next.set_sensitive(playing.can_go_next);
    }

    fn follow_song(&self, playing: &Playing) {
        let now = Shown {
            player: playing.player.clone(),
            title: playing.title.clone(),
            artist: playing.artist.clone(),
            art_url: playing.art_url.clone(),
            playing: playing.playing,
        };
        let before = self.song.replace(Some(now.clone()));
        let Some(before) = before.filter(|before| before.player == now.player) else {
            return;
        };
        let other = (&before.title, &before.artist) != (&now.title, &now.artist);
        if now.playing && (other || !before.playing) {
            (self.went_on)(playing, Song::Plays);
        } else if !other && before.art_url != now.art_url {
            (self.went_on)(playing, Song::Covered);
        }
    }

    fn show_cover(&self, url: String) {
        if *self.cover_url.borrow() == url {
            return;
        }
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
        self.cover.set_icon_name(Some(NO_COVER));
        self.cover.set_pixel_size(NO_COVER_SIZE);
        if url.is_empty() {
            self.cover_url.replace(url);
            return;
        }
        let cover = self.cover.clone();
        let file = gio::File::for_uri(&url);
        self.cover_load
            .replace(Some(glib::spawn_future_local(async move {
                let Ok((bytes, _)) = file.load_bytes_future().await else {
                    return;
                };
                if let Ok(texture) = gtk::gdk::Texture::from_bytes(&bytes) {
                    cover.set_paintable(Some(&texture));
                    cover.set_pixel_size(COVER_SIZE);
                }
            })));
        self.cover_url.replace(url);
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
    }
}
