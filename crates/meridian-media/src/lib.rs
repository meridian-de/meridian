//! What MPRIS players on the session bus play, for whatever shows it: the
//! player chosen, else the one playing, else the one that played last, and
//! what it is asked.

pub mod cover;

use std::{
    cell::{Cell, OnceCell, RefCell},
    pin::pin,
    rc::{Rc, Weak},
    time::Instant,
};

use futures_util::StreamExt;
use meridian_loop::bus::{self, Properties};
use zbus::{
    Connection, MatchRule, MessageStream,
    zvariant::{ObjectPath, OwnedValue, Value},
};

const PREFIX: &str = "org.mpris.MediaPlayer2";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const DBUS: &str = "org.freedesktop.DBus";
/// The most of a text a player tells that is shown, past which it is cut:
/// laid out in a label, it is shaped whole each time it is told again.
const MOST_TEXT_BYTES: usize = 1024;
/// The longest address of a track's art taken; a longer one is none, as
/// one cut short names another file.
const MOST_ART_URL_BYTES: usize = 4096;
const MOST_PLAYERS: usize = 64;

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
    player: Properties,
    application: Properties,
    named: Option<Rc<Properties>>,
    last_played: Option<Instant>,
    kept: Option<Rc<Properties>>,
    _following: meridian_loop::Task,
}

impl Player {
    fn playing(&self) -> bool {
        bus::get::<String>(&self.player, "PlaybackStatus").as_deref() == Some("Playing")
    }

    fn told(&mut self, player: Properties) {
        self.named = bus::get::<Properties>(&player, "Metadata")
            .filter(|metadata| {
                bus::get::<String>(metadata, "xesam:title").is_some_and(|title| !title.is_empty())
            })
            .map(Rc::new);
        self.player = player;
    }

    fn has_track(&self) -> bool {
        let status = bus::get::<String>(&self.player, "PlaybackStatus");
        matches!(status.as_deref(), Some("Playing" | "Paused"))
            || self.named.is_some()
            || self.kept.is_some()
    }

    fn metadata(&self) -> Option<&Properties> {
        self.named.as_deref().or(self.kept.as_deref())
    }

    fn flag(&self, name: &str) -> bool {
        bus::get(&self.player, name).unwrap_or(false)
    }
}

fn track_id(metadata: &Properties) -> Option<ObjectPath<'static>> {
    bus::get::<ObjectPath<'static>>(metadata, "mpris:trackid").or_else(|| {
        bus::get::<String>(metadata, "mpris:trackid").and_then(|id| ObjectPath::try_from(id).ok())
    })
}

type Changed = Rc<dyn Fn()>;

/// The players on the session bus, as they come, go and change.
pub struct Players {
    players: RefCell<Vec<Player>>,
    followers: RefCell<Vec<(u64, Changed)>>,
    next_follower: Cell<u64>,
    chosen: RefCell<Option<String>>,
    jumps: Cell<u64>,
    bus: OnceCell<Connection>,
    watching: RefCell<Option<meridian_loop::Task>>,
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
            bus: OnceCell::new(),
            watching: RefCell::default(),
        });
        let watching = meridian_loop::Task::start(Self::find(Rc::downgrade(&players)));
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
                identity: cut(bus::get(&player.application, "Identity")
                    .unwrap_or_else(|| player.name.clone())),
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
                .and_then(|metadata| bus::get::<String>(metadata, key))
                .filter(|text| !text.is_empty())
        };
        let is_playing = player.playing();
        Some(Playing {
            player: player.name.clone(),
            desktop_entry: cut(bus::get(&player.application, "DesktopEntry").unwrap_or_default()),
            title: cut(text("xesam:title")
                .or_else(|| bus::get(&player.application, "Identity"))
                .unwrap_or_default()),
            artist: cut(metadata
                .and_then(|metadata| bus::get::<Vec<String>>(metadata, "xesam:artist"))
                .map(|artists| artists.join(", "))
                .unwrap_or_default()),
            art_url: text("mpris:artUrl")
                .filter(|url| url.len() <= MOST_ART_URL_BYTES)
                .unwrap_or_default(),
            playing: is_playing,
            can_go_previous: player.flag("CanGoPrevious"),
            can_play_pause: player.flag(if is_playing { "CanPause" } else { "CanPlay" }),
            can_go_next: player.flag("CanGoNext"),
            can_raise: bus::get(&player.application, "CanRaise").unwrap_or(false),
            length: metadata
                .and_then(|metadata| {
                    bus::get::<i64>(metadata, "mpris:length").or_else(|| {
                        bus::get::<u64>(metadata, "mpris:length")
                            .and_then(|length| i64::try_from(length).ok())
                    })
                })
                .unwrap_or(0),
            can_seek: player.flag("CanSeek"),
            shuffle: bus::get(&player.player, "Shuffle"),
            repeat: bus::get(&player.player, "LoopStatus"),
        })
    }

    /// Where the player shown is in its track, in microseconds, as it says
    /// when asked: players do not tell as it goes.
    pub async fn position(&self) -> Option<i64> {
        let (bus, name) = {
            let players = self.players.borrow();
            (self.bus.get()?.clone(), self.front(&players)?.name.clone())
        };
        let (position,): (OwnedValue,) = bus
            .call_method(
                Some(name.as_str()),
                PATH,
                Some(bus::PROPERTIES),
                "Get",
                &(PLAYER, "Position"),
            )
            .await
            .ok()?
            .body()
            .deserialize()
            .ok()?;
        i64::try_from(position).ok()
    }

    /// How many times a player has jumped in its track, which a position
    /// asked for before does not tell.
    pub fn jumps(&self) -> u64 {
        self.jumps.get()
    }

    /// Takes the track of the player shown to `microseconds` into it.
    pub fn seek_to(&self, microseconds: i64) {
        let track = {
            let players = self.players.borrow();
            self.front(&players)
                .and_then(|player| bus::get::<Properties>(&player.player, "Metadata"))
                .and_then(|metadata| track_id(&metadata))
        };
        if let Some(track) = track {
            self.ask(PLAYER, "SetPosition", (track, microseconds.max(0)));
        }
    }

    /// Plays in a random order, or in order.
    pub fn set_shuffle(&self, shuffle: bool) {
        self.ask(
            bus::PROPERTIES,
            "Set",
            (PLAYER, "Shuffle", Value::from(shuffle)),
        );
    }

    /// Repeats as `repeat` says: "None", "Track" or "Playlist".
    pub fn set_repeat(&self, repeat: &str) {
        self.ask(
            bus::PROPERTIES,
            "Set",
            (PLAYER, "LoopStatus", Value::from(repeat.to_owned())),
        );
    }

    /// Brings the player's window up.
    pub fn raise(&self) {
        self.ask(PREFIX, "Raise", ());
    }

    /// Asks the player shown to do what `method` of its player interface
    /// does: `PlayPause`, `Next`, `Previous`.
    pub fn call(&self, method: &str) {
        self.ask(PLAYER, method, ());
    }

    fn ask<B>(&self, interface: &'static str, method: &str, body: B)
    where
        B: serde::Serialize + zbus::zvariant::DynamicType + 'static,
    {
        let name = {
            let players = self.players.borrow();
            self.front(&players).map(|player| player.name.clone())
        };
        let (Some(bus), Some(name)) = (self.bus.get().cloned(), name) else {
            return;
        };
        let method = method.to_owned();
        meridian_loop::spawn(async move {
            if let Err(error) = bus
                .call_method(
                    Some(name.as_str()),
                    PATH,
                    Some(interface),
                    method.as_str(),
                    &body,
                )
                .await
            {
                tracing::warn!("{interface} {method} failed: {error}");
            }
        });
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
        let bus = match bus::session().await {
            Ok(bus) => bus,
            Err(error) => {
                tracing::warn!("no session bus to find players on: {error}");
                return;
            }
        };
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(DBUS)
            .and_then(|rule| rule.path("/org/freedesktop/DBus"))
            .and_then(|rule| rule.interface(DBUS))
            .and_then(|rule| rule.member("NameOwnerChanged"))
            .and_then(|rule| rule.arg0ns(PREFIX))
            .map(zbus::match_rule::Builder::build);
        let owners = match rule {
            Ok(rule) => MessageStream::for_match_rule(rule, &bus, None).await,
            Err(error) => Err(error),
        };
        let mut owners = match owners {
            Ok(owners) => owners,
            Err(error) => {
                tracing::warn!("players are not followed: {error}");
                return;
            }
        };
        let listed = bus.call_method(
            Some(DBUS),
            "/org/freedesktop/DBus",
            Some(DBUS),
            "ListNames",
            &(),
        );
        let cut = bus::Cut::default();
        let names: Vec<String> = match cut
            .at(listed, &mut owners)
            .await
            .and_then(|reply| reply.body().deserialize::<Vec<String>>())
        {
            Ok(names) => names,
            Err(error) => {
                tracing::warn!("the players there are not listed: {error}");
                Vec::new()
            }
        };
        let Some(players) = weak.upgrade() else {
            return;
        };
        let bus = players.bus.get_or_init(|| bus).clone();
        for name in names {
            if is_player(&name) {
                players.add(&bus, name);
            }
        }
        drop(players);
        let mut owners = pin!(owners);
        while let Some(owner) = owners.next().await {
            let Some((name, _, owner)) = owner
                .ok()
                .filter(|owner| cut.passes(owner))
                .and_then(|owner| bus::body::<(String, String, String)>(&owner))
            else {
                continue;
            };
            let Some(players) = weak.upgrade() else {
                return;
            };
            if !is_player(&name) {
                continue;
            }
            players.remove(&name);
            if !owner.is_empty() {
                players.add(&bus, name);
            }
        }
    }

    fn add(self: &Rc<Self>, bus: &Connection, name: String) {
        // There twice, as listed and as come.
        if self.players.borrow().iter().any(|kept| kept.name == name) {
            return;
        }
        if self.players.borrow().len() >= MOST_PLAYERS {
            tracing::debug!("{name} is not followed: {MOST_PLAYERS} players are");
            return;
        }
        let following =
            meridian_loop::Task::start(follow(Rc::downgrade(self), bus.clone(), name.clone()));
        self.players.borrow_mut().push(Player {
            name,
            player: Properties::new(),
            application: Properties::new(),
            named: None,
            last_played: None,
            kept: None,
            _following: following,
        });
    }

    fn update(&self, name: &str, told: impl FnOnce(&mut Player)) {
        {
            let mut players = self.players.borrow_mut();
            let Some(player) = players.iter_mut().find(|player| player.name == name) else {
                return;
            };
            told(player);
        }
        self.keep_tracks();
        self.changed();
    }

    fn keep_tracks(&self) {
        let now = Some(Instant::now());
        let mut players = self.players.borrow_mut();
        let playing: Vec<bool> = players.iter().map(Player::playing).collect();
        for (at, player) in players.iter_mut().enumerate() {
            if playing[at] {
                player.last_played = now;
            }
            match player.named.clone() {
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

fn is_player(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|rest| rest.starts_with('.'))
}

fn cut(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(MOST_TEXT_BYTES));
    text
}

async fn follow(players: Weak<Players>, bus: Connection, name: String) {
    // Only the player itself is heard: all players' objects are at one
    // path.
    let mut said = match bus::signals_of(&bus, &name).await {
        Ok(said) => Box::pin(said),
        Err(error) => {
            tracing::debug!("{name} is not followed: {error}");
            return;
        }
    };
    // Each interface's changes are taken up from its own answer, and the
    // application's go on while the player's are read.
    let (application_cut, player_cut) = (bus::Cut::default(), bus::Cut::default());
    let mut jumps = 0;
    let answer = bus::draining(
        bus::get_all(&bus, &name, PATH, PREFIX),
        &mut said,
        |signal| {
            if let Some(Heard::Seeked) = heard(&signal) {
                jumps += 1;
            }
        },
    )
    .await;
    application_cut.answered(&answer);
    let mut application = bus::properties_in(answer, &name, PATH, PREFIX);
    let answer = bus::draining(
        bus::get_all(&bus, &name, PATH, PLAYER),
        &mut said,
        |signal| match heard(&signal) {
            Some(Heard::Changed(of, changed, invalidated))
                if of == PREFIX && application_cut.passes(&signal) =>
            {
                take_in(&mut application, changed, &invalidated);
            }
            Some(Heard::Seeked) => jumps += 1,
            _ => {}
        },
    )
    .await;
    player_cut.answered(&answer);
    let player = bus::properties_in(answer, &name, PATH, PLAYER);
    let Some(followed) = players.upgrade() else {
        return;
    };
    followed.jumps.set(followed.jumps.get() + jumps);
    followed.update(&name, |followed| {
        followed.application = application;
        followed.told(player);
        if followed.playing() {
            followed.last_played = Some(Instant::now());
        }
    });
    drop(followed);
    while let Some(signal) = said.next().await {
        let Some(told) = heard(&signal) else {
            continue;
        };
        let Some(players) = players.upgrade() else {
            return;
        };
        match told {
            Heard::Changed(of, changed, invalidated) => {
                let cut = match of.as_str() {
                    PLAYER => &player_cut,
                    PREFIX => &application_cut,
                    _ => continue,
                };
                if !cut.passes(&signal) {
                    continue;
                }
                players.update(&name, |player| {
                    if of == PLAYER {
                        let mut now = std::mem::take(&mut player.player);
                        take_in(&mut now, changed, &invalidated);
                        player.told(now);
                    } else {
                        take_in(&mut player.application, changed, &invalidated);
                    }
                });
            }
            // A jump in the track, which the position asked for again tells.
            Heard::Seeked => {
                players.jumps.set(players.jumps.get() + 1);
                players.changed();
            }
        }
    }
}

enum Heard {
    Changed(String, Properties, Vec<String>),
    Seeked,
}

fn heard(signal: &zbus::Message) -> Option<Heard> {
    let header = signal.header();
    if header.path()?.as_str() != PATH {
        return None;
    }
    match (header.interface()?.as_str(), header.member()?.as_str()) {
        (bus::PROPERTIES, "PropertiesChanged") => {
            let (of, changed, invalidated) = bus::body(signal)?;
            Some(Heard::Changed(of, changed, invalidated))
        }
        (PLAYER, "Seeked") => Some(Heard::Seeked),
        _ => None,
    }
}

fn take_in(now: &mut Properties, changed: Properties, invalidated: &[String]) {
    for gone in invalidated {
        now.remove(gone);
    }
    now.extend(changed);
}
