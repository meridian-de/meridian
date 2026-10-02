//! What is playing, on the lock screen: the cover, the song, and buttons to
//! go back, play or pause and go on, while there is a player.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use meridian_i18n::gettext;
use meridian_media::{Players, Playing};

const COVER_SIZE: i32 = 48;
const NO_COVER: &str = "audio-x-generic-symbolic";

pub struct Media {
    players: Rc<Players>,
    cards: RefCell<Vec<Card>>,
    cover: RefCell<(String, Option<gtk::gdk::Texture>)>,
    cover_load: RefCell<Option<glib::JoinHandle<()>>>,
}

struct Card {
    card: gtk::Box,
    cover: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    previous: gtk::Button,
    play_pause: gtk::Button,
    next: gtk::Button,
}

impl Media {
    pub fn follow() -> Rc<Self> {
        Rc::new_cyclic(|weak: &Weak<Self>| {
            let changed = weak.clone();
            Self {
                players: Players::watch(move || {
                    if let Some(media) = changed.upgrade() {
                        media.show();
                    }
                }),
                cards: RefCell::default(),
                cover: RefCell::default(),
                cover_load: RefCell::default(),
            }
        })
    }

    /// A card for another monitor.
    pub fn card(&self) -> gtk::Widget {
        let card = gtk::Box::builder()
            .spacing(12)
            .css_classes(["lock-media"])
            .halign(gtk::Align::Center)
            .visible(false)
            .build();
        let cover = gtk::Image::builder()
            .icon_name(NO_COVER)
            .pixel_size(COVER_SIZE)
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["cover"])
            .build();
        card.append(&cover);
        let about = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(24)
            .css_classes(["heading"])
            .build();
        let artist = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(24)
            .css_classes(["dim-label"])
            .build();
        about.append(&title);
        about.append(&artist);
        card.append(&about);
        let button = |icon: &str, tooltip: &str, method: &'static str| {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tooltip)
                .valign(gtk::Align::Center)
                .css_classes(["flat", "circular"])
                // The typing stays with the password.
                .focus_on_click(false)
                .build();
            let players = Rc::downgrade(&self.players);
            button.connect_clicked(move |_| {
                if let Some(players) = players.upgrade() {
                    players.call(method);
                }
            });
            card.append(&button);
            button
        };
        let previous = button(
            "media-skip-backward-symbolic",
            &gettext("Previous"),
            "Previous",
        );
        let play_pause = button(
            "media-playback-start-symbolic",
            &gettext("Play"),
            "PlayPause",
        );
        let next = button("media-skip-forward-symbolic", &gettext("Next"), "Next");
        let widget = card.clone().upcast();
        let card = Card {
            card,
            cover,
            title,
            artist,
            previous,
            play_pause,
            next,
        };
        card.show(
            self.players.shown().as_ref(),
            self.cover.borrow().1.as_ref(),
        );
        self.cards.borrow_mut().push(card);
        widget
    }

    fn show(self: &Rc<Self>) {
        let playing = self.players.shown();
        let url = playing
            .as_ref()
            .map(|playing| playing.art_url.clone())
            .unwrap_or_default();
        if self.cover.borrow().0 != url {
            self.load_cover(url);
        }
        let cover = self.cover.borrow().1.clone();
        let mut cards = self.cards.borrow_mut();
        // Those of monitors gone.
        cards.retain(|card| card.card.root().is_some());
        for card in cards.iter() {
            card.show(playing.as_ref(), cover.as_ref());
        }
    }

    fn load_cover(self: &Rc<Self>, url: String) {
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
        self.cover.replace((url.clone(), None));
        if url.is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        let file = gio::File::for_uri(&url);
        self.cover_load
            .replace(Some(glib::spawn_future_local(async move {
                let Ok((bytes, _)) = file.load_bytes_future().await else {
                    return;
                };
                let (Some(media), Ok(texture)) =
                    (weak.upgrade(), gtk::gdk::Texture::from_bytes(&bytes))
                else {
                    return;
                };
                media.cover.replace((url, Some(texture)));
                media.show();
            })));
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
    }
}

impl Card {
    fn show(&self, playing: Option<&Playing>, cover: Option<&gtk::gdk::Texture>) {
        let Some(playing) = playing else {
            self.card.set_visible(false);
            return;
        };
        self.card.set_visible(true);
        match cover {
            Some(cover) => self.cover.set_paintable(Some(cover)),
            None => self.cover.set_icon_name(Some(NO_COVER)),
        }
        self.title.set_text(&playing.title);
        self.artist.set_text(&playing.artist);
        self.artist.set_visible(!playing.artist.is_empty());
        self.play_pause.set_icon_name(if playing.playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        self.play_pause.set_tooltip_text(Some(&if playing.playing {
            gettext("Pause")
        } else {
            gettext("Play")
        }));
        self.previous.set_sensitive(playing.can_go_previous);
        self.play_pause.set_sensitive(playing.can_play_pause);
        self.next.set_sensitive(playing.can_go_next);
    }
}
