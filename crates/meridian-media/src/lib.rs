//! What MPRIS players on the session bus play, for whatever shows it: the
//! player chosen, else the one playing, else the one that played last, and
//! what it is asked.

use std::{
    cell::{Cell, RefCell},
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
    /// In microseconds; 0 when the player does not tell.
    pub length: i64,
    pub can_seek: bool,
    /// Whether it plays in a random order, when it tells.
    pub shuffle: Option<bool>,
    /// "None", "Track" or "Playlist", when it tells.
    pub repeat: Option<String>,
}

/// A player on the bus, to choose among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub player: String,
    pub identity: String,
    pub playing: bool,
}

struct Player {
    name: String,
    player: gio::DBusProxy,
    application: gio::DBusProxy,
    last_played: i64,
    kept: Option<glib::VariantDict>,
}

impl Player {
    fn playing(&self) -> bool {
        playing(&self.player)
    }

    fn named(&self) -> Option<glib::VariantDict> {
        cached::<glib::VariantDict>(&self.player, "Metadata").filter(|metadata| {
            metadata
                .lookup::<String>("xesam:title")
                .ok()
                .flatten()
                .is_some_and(|title| !title.is_empty())
        })
    }

    fn has_track(&self) -> bool {
        let status = cached::<String>(&self.player, "PlaybackStatus");
        matches!(status.as_deref(), Some("Playing" | "Paused"))
            || self.named().is_some()
            || self.kept.is_some()
    }

    fn metadata(&self) -> Option<glib::VariantDict> {
        self.named().or_else(|| self.kept.clone())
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

type Changed = Rc<dyn Fn()>;

/// The players on the session bus, as they come, go and change.
pub struct Players {
    players: RefCell<Vec<Player>>,
    followers: RefCell<Vec<(u64, Changed)>>,
    next_follower: Cell<u64>,
    chosen: RefCell<Option<String>>,
    jumps: Cell<u64>,
    watching: RefCell<Option<glib::JoinHandle<()>>>,
    subscription: RefCell<Option<gio::SignalSubscription>>,
}

impl Players {
    /// Follows the players; `changed` runs whenever what is shown may have.
    pub fn watch(changed: impl Fn() + 'static) -> Rc<Self> {
        let players = Rc::new(Self {
            players: RefCell::default(),
            followers: RefCell::new(vec![(0, Rc::new(changed))]),
            next_follower: Cell::new(1),
            chosen: RefCell::default(),
            jumps: Cell::new(0),
            watching: RefCell::default(),
            subscription: RefCell::default(),
        });
        let watching = glib::spawn_future_local(Self::find(Rc::downgrade(&players)));
        players.watching.replace(Some(watching));
        players
    }

    /// Has `changed` run too whenever what is shown may have changed, until
    /// [`Players::unfollow`] with what this returns.
    pub fn follow(&self, changed: impl Fn() + 'static) -> u64 {
        let id = self.next_follower.get();
        self.next_follower.set(id + 1);
        self.followers.borrow_mut().push((id, Rc::new(changed)));
        id
    }

    pub fn unfollow(&self, id: u64) {
        self.followers.borrow_mut().retain(|(kept, _)| *kept != id);
    }

    fn changed(&self) {
        let followers: Vec<Changed> = self
            .followers
            .borrow()
            .iter()
            .map(|(_, changed)| Rc::clone(changed))
            .collect();
        for changed in followers {
            changed();
        }
    }

    /// Every player there is, the one shown first.
    pub fn list(&self) -> Vec<Listed> {
        let players = self.players.borrow();
        let shown = self.front(&players).map(|player| player.name.clone());
        let mut listed: Vec<Listed> = players
            .iter()
            .filter(|player| player.has_track())
            .map(|player| Listed {
                player: player.name.clone(),
                identity: cached(&player.application, "Identity")
                    .unwrap_or_else(|| player.name.clone()),
                playing: player.playing(),
            })
            .collect();
        listed.sort_by_key(|listed| Some(&listed.player) != shown.as_ref());
        listed
    }

    /// Shows the player `name` from now on, while it is there.
    pub fn choose(&self, name: &str) {
        self.chosen.replace(Some(name.to_owned()));
        self.changed();
    }

    /// The player chosen, else the one playing, else the one that played
    /// last.
    pub fn shown(&self) -> Option<Playing> {
        let players = self.players.borrow();
        let player = self.front(&players)?;
        let metadata = player.metadata();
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
            length: metadata
                .as_ref()
                .and_then(|metadata| metadata.lookup_value("mpris:length", None))
                .and_then(|length| {
                    length.get::<i64>().or_else(|| {
                        length
                            .get::<u64>()
                            .and_then(|length| i64::try_from(length).ok())
                    })
                })
                .unwrap_or(0),
            can_seek: flag(&player.player, "CanSeek"),
            shuffle: cached(&player.player, "Shuffle"),
            repeat: cached(&player.player, "LoopStatus"),
        })
    }

    /// Where the player shown is in its track, in microseconds, as it says
    /// when asked: players do not tell as it goes.
    pub async fn position(&self) -> Option<i64> {
        let proxy = {
            let players = self.players.borrow();
            self.front(&players)?.player.clone()
        };
        let reply = proxy
            .connection()
            .call_future(
                proxy.name().as_deref(),
                PATH,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&(PLAYER, "Position").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
            .ok()?;
        let (position,): (glib::Variant,) = reply.get()?;
        position.get::<i64>()
    }

    /// How many times a player has jumped in its track, which a position
    /// asked for before does not tell.
    pub fn jumps(&self) -> u64 {
        self.jumps.get()
    }

    /// Takes the track of the player shown to `microseconds` into it.
    pub fn seek_to(&self, microseconds: i64) {
        let players = self.players.borrow();
        let Some(player) = self.front(&players) else {
            return;
        };
        let Some(track) = cached::<glib::VariantDict>(&player.player, "Metadata")
            .and_then(|metadata| metadata.lookup_value("mpris:trackid", None))
            .and_then(|id| id.str().map(str::to_owned))
            .and_then(|id| glib::variant::ObjectPath::try_from(id).ok())
        else {
            return;
        };
        call_with(
            &player.player,
            "SetPosition",
            Some((track, microseconds.max(0)).to_variant()),
        );
    }

    /// Plays in a random order, or in order.
    pub fn set_shuffle(&self, shuffle: bool) {
        self.set_property("Shuffle", shuffle.to_variant());
    }

    /// Repeats as `repeat` says: "None", "Track" or "Playlist".
    pub fn set_repeat(&self, repeat: &str) {
        self.set_property("LoopStatus", repeat.to_variant());
    }

    fn set_property(&self, name: &'static str, value: glib::Variant) {
        let players = self.players.borrow();
        let Some(player) = self.front(&players) else {
            return;
        };
        let proxy = player.player.clone();
        glib::spawn_future_local(async move {
            if let Err(error) = proxy
                .connection()
                .call_future(
                    proxy.name().as_deref(),
                    PATH,
                    "org.freedesktop.DBus.Properties",
                    "Set",
                    Some(&(PLAYER, name, value).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
            {
                tracing::warn!("setting {name} failed: {error}");
            }
        });
    }

    /// Brings the player's window up.
    pub fn raise(&self) {
        let players = self.players.borrow();
        if let Some(player) = self.front(&players) {
            call(&player.application, "Raise");
        }
    }

    /// Asks the player shown to do what `method` of its player interface
    /// does: `PlayPause`, `Next`, `Previous`.
    pub fn call(&self, method: &str) {
        let players = self.players.borrow();
        if let Some(player) = self.front(&players) {
            call(&player.player, method);
        }
    }

    fn front<'a>(&self, players: &'a [Player]) -> Option<&'a Player> {
        let chosen = self.chosen.borrow();
        let with_tracks = players.iter().filter(|player| player.has_track());
        with_tracks
            .clone()
            .find(|player| chosen.as_ref() == Some(&player.name))
            .or_else(|| with_tracks.max_by_key(|player| (player.playing(), player.last_played)))
    }

    async fn find(weak: Weak<Self>) {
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
            // A jump in the track, which the position asked for again tells.
            let jumped = Rc::downgrade(&players);
            player.connect_local("g-signal", false, move |values| {
                let signal = values.get(2).and_then(|value| value.get::<String>().ok());
                if signal.as_deref() == Some("Seeked")
                    && let Some(players) = jumped.upgrade()
                {
                    players.jumps.set(players.jumps.get() + 1);
                    players.changed();
                }
                None
            });
            player.connect_local("g-properties-changed", false, move |_| {
                if let Some(players) = changed.upgrade() {
                    players.keep_tracks();
                    players.changed();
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
                kept: None,
            });
            players.keep_tracks();
            players.changed();
        });
    }

    fn keep_tracks(&self) {
        let now = glib::monotonic_time();
        let mut players = self.players.borrow_mut();
        let playing: Vec<bool> = players.iter().map(Player::playing).collect();
        for (at, player) in players.iter_mut().enumerate() {
            if playing[at] {
                player.last_played = now;
            }
            match player.named() {
                Some(named) => player.kept = Some(named),
                None if playing
                    .iter()
                    .enumerate()
                    .any(|(other, &plays)| other != at && plays) =>
                {
                    player.kept = None;
                }
                None => {}
            }
        }
    }

    fn remove(&self, name: &str) {
        let removed = {
            let mut players = self.players.borrow_mut();
            let before = players.len();
            players.retain(|player| player.name != name);
            players.len() != before
        };
        if removed {
            self.changed();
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
    call_with(proxy, method, None);
}

fn call_with(proxy: &gio::DBusProxy, method: &str, arguments: Option<glib::Variant>) {
    let (proxy, method) = (proxy.clone(), method.to_owned());
    glib::spawn_future_local(async move {
        if let Err(error) = proxy
            .call_future(&method, arguments.as_ref(), gio::DBusCallFlags::NONE, -1)
            .await
        {
            tracing::warn!("{} {method} failed: {error}", proxy.interface_name());
        }
    });
}
