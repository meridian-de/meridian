//! The media tile: what an MPRIS player on the session bus is playing, with
//! its cover, and buttons to go back, play or pause and go on. The player
//! shown is the one playing, else the last one that played. With none there
//! it says so.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;

use super::bus;

const PREFIX: &str = "org.mpris.MediaPlayer2";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const COVER_SIZE: i32 = 36;
const NO_COVER: &str = "audio-x-generic-symbolic";
/// The glyph in the middle of the cover's place while there is none.
const NO_COVER_SIZE: i32 = 18;

struct Player {
    name: String,
    player: gio::DBusProxy,
    application: gio::DBusProxy,
    last_played: i64,
}

impl Player {
    fn playing(&self) -> bool {
        playing(&self.player)
    }
}

fn playing(player: &gio::DBusProxy) -> bool {
    bus::cached::<String>(Some(player), "PlaybackStatus").as_deref() == Some("Playing")
}

pub struct Media {
    cover: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    previous: gtk::Button,
    play_pause: gtk::Button,
    next: gtk::Button,
    players: RefCell<Vec<Player>>,
    cover_url: RefCell<String>,
    cover_load: RefCell<Option<glib::JoinHandle<()>>>,
    watching: RefCell<Option<glib::JoinHandle<()>>>,
    subscription: RefCell<Option<gio::SignalSubscription>>,
}

impl Media {
    /// Fills `tile`; `raised` runs once a click on it has brought the
    /// player's window up.
    pub fn new(tile: &gtk::Box, raised: impl Fn() + 'static) -> Rc<Self> {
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
        let heading = gtk::Label::builder().css_classes(["title"]).build();
        let artist = gtk::Label::builder().css_classes(["subtitle"]).build();
        for label in [&heading, &artist] {
            label.set_xalign(0.0);
            super::parts::shorten(label);
            about.append(label);
        }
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
        let previous = button("media-skip-backward-symbolic", "Previous");
        let play_pause = button("media-playback-start-symbolic", "Play");
        let next = button("media-skip-forward-symbolic", "Next");
        tile.append(&controls);

        let media = Rc::new(Self {
            cover,
            title: heading,
            artist,
            previous,
            play_pause,
            next,
            players: RefCell::default(),
            cover_url: RefCell::default(),
            cover_load: RefCell::default(),
            watching: RefCell::default(),
            subscription: RefCell::default(),
        });
        for (button, method) in [
            (&media.previous, "Previous"),
            (&media.play_pause, "PlayPause"),
            (&media.next, "Next"),
        ] {
            let weak = Rc::downgrade(&media);
            button.connect_clicked(move |_| {
                if let Some(media) = weak.upgrade() {
                    media.call(method);
                }
            });
        }
        // A click on what is playing brings its player up.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&media);
        click.connect_released(move |_, _, _, _| {
            let Some(media) = weak.upgrade() else {
                return;
            };
            let players = media.players.borrow();
            if let Some(player) = Self::shown(&players)
                && bus::flag(Some(&player.application), "CanRaise")
            {
                bus::call(&player.application, "Raise", None);
                raised();
            }
        });
        about.add_controller(click);
        media.show();
        media.watch();
        media
    }

    pub fn play_pause(&self) {
        self.call("PlayPause");
    }

    pub fn next(&self) {
        self.call("Next");
    }

    pub fn previous(&self) {
        self.call("Previous");
    }

    fn call(&self, method: &str) {
        let players = self.players.borrow();
        if let Some(player) = Self::shown(&players) {
            bus::call(&player.player, method, None);
        }
    }

    fn watch(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let watching = glib::spawn_future_local(async move {
            let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
                return;
            };
            let Some(media) = weak.upgrade() else {
                return;
            };
            let changed = Rc::downgrade(&media);
            media
                .subscription
                .replace(Some(connection.subscribe_to_signal(
                    Some("org.freedesktop.DBus"),
                    Some("org.freedesktop.DBus"),
                    Some("NameOwnerChanged"),
                    Some("/org/freedesktop/DBus"),
                    Some(PREFIX),
                    gio::DBusSignalFlags::MATCH_ARG0_NAMESPACE,
                    move |signal| {
                        let (Some(media), Some((name, _, owner))) = (
                            changed.upgrade(),
                            signal.parameters.get::<(String, String, String)>(),
                        ) else {
                            return;
                        };
                        if !is_player(&name) {
                            return;
                        }
                        media.remove_player(&name);
                        if !owner.is_empty() {
                            media.add_player(&connection_of(&signal), name);
                        }
                    },
                )));
            drop(media);
            let names = connection
                .call_future(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "ListNames",
                    None,
                    Some(glib::VariantTy::new("(as)").expect("a type")),
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
                .ok()
                .and_then(|reply| reply.get::<(Vec<String>,)>());
            let Some(media) = weak.upgrade() else {
                return;
            };
            for name in names.map(|(names,)| names).unwrap_or_default() {
                if is_player(&name) {
                    media.add_player(&connection, name);
                }
            }
        });
        self.watching.replace(Some(watching));
    }

    fn add_player(self: &Rc<Self>, connection: &gio::DBusConnection, name: String) {
        let (weak, connection) = (Rc::downgrade(self), connection.clone());
        glib::spawn_future_local(async move {
            let proxy = |interface: &'static str| {
                gio::DBusProxy::new_future(
                    &connection,
                    gio::DBusProxyFlags::NONE,
                    None,
                    Some(&name),
                    PATH,
                    interface,
                )
            };
            let (Ok(application), Ok(player)) = (proxy(PREFIX).await, proxy(PLAYER).await) else {
                return;
            };
            let Some(media) = weak.upgrade() else {
                return;
            };
            // Gone again, or there twice.
            if media.players.borrow().iter().any(|kept| kept.name == name) {
                return;
            }
            let changed = Rc::downgrade(&media);
            player.connect_local("g-properties-changed", false, move |_| {
                if let Some(media) = changed.upgrade() {
                    let now = glib::monotonic_time();
                    for player in media.players.borrow_mut().iter_mut() {
                        if player.playing() {
                            player.last_played = now;
                        }
                    }
                    media.show();
                }
                None
            });
            let last_played = if playing(&player) {
                glib::monotonic_time()
            } else {
                0
            };
            media.players.borrow_mut().push(Player {
                name,
                player,
                application,
                last_played,
            });
            media.show();
        });
    }

    fn remove_player(&self, name: &str) {
        let removed = {
            let mut players = self.players.borrow_mut();
            let before = players.len();
            players.retain(|player| player.name != name);
            players.len() != before
        };
        if removed {
            self.show();
        }
    }

    fn shown(players: &[Player]) -> Option<&Player> {
        players
            .iter()
            .max_by_key(|player| (player.playing(), player.last_played))
    }

    fn show(&self) {
        let players = self.players.borrow();
        let player = Self::shown(&players);
        let proxy = player.map(|player| &player.player);
        let metadata: Option<glib::VariantDict> = bus::cached(proxy, "Metadata");
        let lookup = |key: &str| {
            metadata
                .as_ref()
                .and_then(|metadata| metadata.lookup::<String>(key).ok().flatten())
        };
        let title = lookup("xesam:title")
            .filter(|title| !title.is_empty())
            .or_else(|| {
                player.and_then(|player| bus::cached(Some(&player.application), "Identity"))
            });
        let artist = metadata
            .as_ref()
            .and_then(|metadata| {
                metadata
                    .lookup::<Vec<String>>("xesam:artist")
                    .ok()
                    .flatten()
            })
            .map(|artists| artists.join(", "))
            .unwrap_or_default();
        self.title.set_text(if player.is_some() {
            title.as_deref().unwrap_or_default()
        } else {
            "Not Playing"
        });
        self.artist.set_text(&artist);
        self.show_cover(lookup("mpris:artUrl").unwrap_or_default());
        let is_playing = proxy.is_some_and(playing);
        self.play_pause.set_icon_name(if is_playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        self.play_pause
            .set_tooltip_text(Some(if is_playing { "Pause" } else { "Play" }));
        self.previous
            .set_sensitive(bus::flag(proxy, "CanGoPrevious"));
        self.play_pause.set_sensitive(bus::flag(
            proxy,
            if is_playing { "CanPause" } else { "CanPlay" },
        ));
        self.next.set_sensitive(bus::flag(proxy, "CanGoNext"));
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
        for task in [self.cover_load.take(), self.watching.take()]
            .into_iter()
            .flatten()
        {
            task.abort();
        }
    }
}

fn is_player(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|rest| rest.starts_with('.'))
}

fn connection_of(signal: &gio::DBusSignalRef<'_>) -> gio::DBusConnection {
    signal.connection.clone()
}
