//! What MPRIS players on the session bus play, for whatever shows it: the
//! player playing, else the one that played last, and what it is asked.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use gio::prelude::*;

const PREFIX: &str = "org.mpris.MediaPlayer2";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// What the player shown plays, and what it can be asked to do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Playing {
    /// The player's name on the bus.
    pub player: String,
    /// The player's desktop entry without ".desktop", if it says.
    pub desktop_entry: String,
    /// The track's, else the player's own name.
    pub title: String,
    pub artist: String,
    /// Empty without a cover.
    pub art_url: String,
    pub playing: bool,
    pub can_go_previous: bool,
    /// Pausing while it plays, playing while it does not.
    pub can_play_pause: bool,
    pub can_go_next: bool,
    pub can_raise: bool,
}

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
    cached::<String>(player, "PlaybackStatus").as_deref() == Some("Playing")
}

fn cached<T: glib::variant::FromVariant>(proxy: &gio::DBusProxy, name: &str) -> Option<T> {
    proxy.cached_property(name)?.get()
}

fn flag(proxy: &gio::DBusProxy, name: &str) -> bool {
    cached(proxy, name).unwrap_or(false)
}

/// The players on the session bus, as they come, go and change.
pub struct Players {
    players: RefCell<Vec<Player>>,
    changed: Box<dyn Fn()>,
    watching: RefCell<Option<glib::JoinHandle<()>>>,
    subscription: RefCell<Option<gio::SignalSubscription>>,
}

impl Players {
    /// Follows the players; `changed` runs whenever what is shown may have.
    pub fn watch(changed: impl Fn() + 'static) -> Rc<Self> {
        let players = Rc::new(Self {
            players: RefCell::default(),
            changed: Box::new(changed),
            watching: RefCell::default(),
            subscription: RefCell::default(),
        });
        let watching = glib::spawn_future_local(Self::follow(Rc::downgrade(&players)));
        players.watching.replace(Some(watching));
        players
    }

    /// The one playing, else the one that played last.
    pub fn shown(&self) -> Option<Playing> {
        let players = self.players.borrow();
        let player = Self::front(&players)?;
        let metadata: Option<glib::VariantDict> = cached(&player.player, "Metadata");
        let text = |key: &str| {
            metadata
                .as_ref()
                .and_then(|metadata| metadata.lookup::<String>(key).ok().flatten())
                .filter(|text| !text.is_empty())
        };
        let is_playing = player.playing();
        Some(Playing {
            player: player.name.clone(),
            desktop_entry: cached(&player.application, "DesktopEntry").unwrap_or_default(),
            title: text("xesam:title")
                .or_else(|| cached(&player.application, "Identity"))
                .unwrap_or_default(),
            artist: metadata
                .as_ref()
                .and_then(|metadata| {
                    metadata
                        .lookup::<Vec<String>>("xesam:artist")
                        .ok()
                        .flatten()
                })
                .map(|artists| artists.join(", "))
                .unwrap_or_default(),
            art_url: text("mpris:artUrl").unwrap_or_default(),
            playing: is_playing,
            can_go_previous: flag(&player.player, "CanGoPrevious"),
            can_play_pause: flag(
                &player.player,
                if is_playing { "CanPause" } else { "CanPlay" },
            ),
            can_go_next: flag(&player.player, "CanGoNext"),
            can_raise: flag(&player.application, "CanRaise"),
        })
    }

    /// Brings the player's window up.
    pub fn raise(&self) {
        let players = self.players.borrow();
        if let Some(player) = Self::front(&players) {
            call(&player.application, "Raise");
        }
    }

    /// Asks the player shown to do what `method` of its player interface
    /// does: `PlayPause`, `Next`, `Previous`.
    pub fn call(&self, method: &str) {
        let players = self.players.borrow();
        if let Some(player) = Self::front(&players) {
            call(&player.player, method);
        }
    }

    fn front(players: &[Player]) -> Option<&Player> {
        players
            .iter()
            .max_by_key(|player| (player.playing(), player.last_played))
    }

    async fn follow(weak: Weak<Self>) {
        let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
            return;
        };
        let Some(players) = weak.upgrade() else {
            return;
        };
        let changed = Rc::downgrade(&players);
        players
            .subscription
            .replace(Some(connection.subscribe_to_signal(
                Some("org.freedesktop.DBus"),
                Some("org.freedesktop.DBus"),
                Some("NameOwnerChanged"),
                Some("/org/freedesktop/DBus"),
                Some(PREFIX),
                gio::DBusSignalFlags::MATCH_ARG0_NAMESPACE,
                move |signal| {
                    let (Some(players), Some((name, _, owner))) = (
                        changed.upgrade(),
                        signal.parameters.get::<(String, String, String)>(),
                    ) else {
                        return;
                    };
                    if !is_player(&name) {
                        return;
                    }
                    players.remove(&name);
                    if !owner.is_empty() {
                        players.add(signal.connection, name);
                    }
                },
            )));
        drop(players);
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
        let Some(players) = weak.upgrade() else {
            return;
        };
        for name in names.map(|(names,)| names).unwrap_or_default() {
            if is_player(&name) {
                players.add(&connection, name);
            }
        }
    }

    fn add(self: &Rc<Self>, connection: &gio::DBusConnection, name: String) {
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
            let Some(players) = weak.upgrade() else {
                return;
            };
            // Gone again, or there twice.
            if players
                .players
                .borrow()
                .iter()
                .any(|kept| kept.name == name)
            {
                return;
            }
            let changed = Rc::downgrade(&players);
            player.connect_local("g-properties-changed", false, move |_| {
                if let Some(players) = changed.upgrade() {
                    let now = glib::monotonic_time();
                    for player in players.players.borrow_mut().iter_mut() {
                        if player.playing() {
                            player.last_played = now;
                        }
                    }
                    (players.changed)();
                }
                None
            });
            let last_played = if playing(&player) {
                glib::monotonic_time()
            } else {
                0
            };
            players.players.borrow_mut().push(Player {
                name,
                player,
                application,
                last_played,
            });
            (players.changed)();
        });
    }

    fn remove(&self, name: &str) {
        let removed = {
            let mut players = self.players.borrow_mut();
            let before = players.len();
            players.retain(|player| player.name != name);
            players.len() != before
        };
        if removed {
            (self.changed)();
        }
    }
}

impl Drop for Players {
    fn drop(&mut self) {
        if let Some(watching) = self.watching.take() {
            watching.abort();
        }
    }
}

fn is_player(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|rest| rest.starts_with('.'))
}

fn call(proxy: &gio::DBusProxy, method: &str) {
    let (proxy, method) = (proxy.clone(), method.to_owned());
    glib::spawn_future_local(async move {
        if let Err(error) = proxy
            .call_future(&method, None, gio::DBusCallFlags::NONE, -1)
            .await
        {
            tracing::warn!("{} {method} failed: {error}", proxy.interface_name());
        }
    });
}
