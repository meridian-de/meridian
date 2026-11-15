//! Now Playing drawn by Meridian's toolkit: what plays followed, its cover
//! fetched and read ahead with the color it has most of, where in the
//! song the player is, and the pill and the card that show it.

use std::{
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_i18n::gettext;
use meridian_media::{Listed, Players, Playing};
use meridian_toolkit::{
    Align, Axis, Display, HEADING_FONT, Insets, KeptPicture, Paint, SMALL_FONT, Sender, Spring,
    Timer, View, Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
    WidgetMotion, canvas::Sine, column, empty, icon, label, marquee, overlay, paint, picture, row,
    scroll, slider, stack, style::Color, symbol,
};

use super::{Look, Size, time};
use crate::cover;

const CARD_COVER: f32 = 280.0;
const CARD_COVER_RADIUS: f32 = 14.0;
const CARD_SPACING: f32 = 10.0;
const CARD_TITLE_FONT: &str = "Adwaita Sans Bold 13.2";
const DIM: f32 = 0.7;
const TIMES_FONT: &str = "Adwaita Sans 9 #tnum=1";
/// The card's buttons: as wide as they are round, play and pause the
/// largest, their icons, and between them.
const BUTTON: f32 = 36.0;
const PLAY_BUTTON: f32 = 48.0;
const BUTTON_ICON: f32 = 16.0;
const BUTTONS_SPACING: f32 = 12.0;
const PLAYER_PADDING: Insets = Insets {
    top: 4.0,
    right: 12.0,
    bottom: 4.0,
    left: 12.0,
};
const PLAYERS_SPACING: f32 = 6.0;
const PLAYER_RADIUS: f32 = 99.0;
/// How often the open card asks the player where in the song it is, in
/// seconds gone by.
const ASK_EVERY: u32 = 5;
const PILL_SPACING: f32 = 8.0;
const LINE_SPACING: f32 = 6.0;
const ON_LIGHT: Color = [0.110, 0.110, 0.125, 1.0];
const ON_DARK: Color = [1.0, 1.0, 1.0, 1.0];
const RESTING: f32 = 0.18;
const PLAYING: f32 = 0.65;
const SWING: f32 = 0.35;
/// The waves a bar rises and falls on: each its frequency in radians a
/// second, its weight, and how far along it each bar is from the last.
const WAVES: [(f32, f32, f32); 3] = [(7.3, 1.0, 1.7), (11.1, 0.6, 0.9), (17.9, 0.3, 2.3)];
/// How slowly a bar follows its waves, in seconds, which smooths them.
const LAG: f32 = 0.093;

/// What Now Playing hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// The players changed.
    Changed,
    /// The cover at an address fetched into a file, and the color it has
    /// most of when that was asked for; none when it could not be.
    Fetched(String, Option<(PathBuf, Option<Color>)>),
    /// The color found again of the cover at an address.
    Colored(String, Option<Color>),
    /// The picture of the cover at an address read, or not, to show.
    Read(String, bool),
    /// Where in the song the player said it is, in microseconds.
    Position(Option<i64>),
    /// A second went by while the card is open.
    Tick,
    Act(Action),
}

/// What the card's buttons, seek bar and cover ask of the player shown.
#[derive(Debug, Clone)]
pub enum Action {
    Previous,
    PlayPause,
    Next,
    Shuffle(bool),
    /// Repeats the next way: none, the playlist, the song.
    Repeat,
    /// Goes to a share of the song, still held there or let go.
    Seek(f32, bool),
    Choose(String),
    Raise,
}

/// What became of the song the player shown plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Song {
    /// Another one plays, or it plays again after a pause.
    Plays,
    /// Its cover came, or changed.
    Covered,
}

#[derive(Debug, PartialEq, Eq)]
struct Heard {
    player: String,
    title: String,
    artist: String,
    art_url: String,
    playing: bool,
}

struct Cover {
    url: String,
    path: PathBuf,
    color: Option<Color>,
    _read: KeptPicture,
}

/// What Now Playing shows wherever it is drawn, followed as it changes,
/// for a component whose messages wrap its events.
pub struct Playback<M> {
    players: Rc<Players>,
    display: Display,
    sender: Sender<M>,
    wrap: fn(Event) -> M,
    following: u64,
    playing: Option<Playing>,
    heard: Option<Heard>,
    listed: Vec<Listed>,
    /// Whether a look shown has the cover's color, so that it is found.
    tinted: bool,
    cover_url: String,
    fetching: Option<glib::JoinHandle<()>>,
    cover: Option<Cover>,
    coming: Option<Cover>,
    last_color: Color,
    position: (i64, Instant),
    playing_now: bool,
    length: i64,
    jumps: u64,
    seeking: Option<f32>,
    ticking: Option<Timer>,
    ticks: u32,
}

impl<M: Clone + 'static> Playback<M> {
    pub fn new(
        players: &Rc<Players>,
        display: &Display,
        sender: &Sender<M>,
        wrap: fn(Event) -> M,
    ) -> Self {
        let following = {
            let sender = sender.clone();
            players.follow(move || sender.send(wrap(Event::Changed)))
        };
        let mut playback = Self {
            players: Rc::clone(players),
            display: display.clone(),
            sender: sender.clone(),
            wrap,
            following,
            playing: None,
            heard: None,
            listed: Vec::new(),
            tinted: false,
            cover_url: String::new(),
            fetching: None,
            cover: None,
            coming: None,
            last_color: [0.0; 4],
            position: (0, Instant::now()),
            playing_now: false,
            length: 0,
            jumps: 0,
            seeking: None,
            ticking: None,
            ticks: 0,
        };
        playback.changed();
        playback
    }

    /// What the player shown plays, while there is one.
    pub fn playing(&self) -> Option<&Playing> {
        self.playing.as_ref()
    }

    /// Whether something plays to show, or `look` shows Now Playing anyway.
    pub fn shows(&self, look: Look) -> bool {
        self.playing.is_some() || look.always_shown
    }

    /// Finds the color of covers from now on while `tinted`, the one
    /// shown too.
    pub fn set_tinted(&mut self, tinted: bool) {
        if self.tinted == tinted {
            return;
        }
        self.tinted = tinted;
        if let Some(cover) = self
            .cover
            .as_ref()
            .filter(|cover| tinted && cover.color.is_none())
        {
            let (sender, wrap) = (self.sender.clone(), self.wrap);
            let (url, path) = (cover.url.clone(), cover.path.clone());
            glib::spawn_future_local(async move {
                let color = cover::color_of_file(&path).await;
                sender.send(wrap(Event::Colored(url, color)));
            });
        }
    }

    /// Takes what was heard, and tells what became of the song shown once
    /// the players changed.
    pub fn update(&mut self, event: Event) -> Option<Song> {
        match event {
            Event::Changed => return self.changed(),
            Event::Fetched(url, fetched) if url == self.cover_url => self.fetched(url, fetched),
            Event::Colored(url, color) => {
                if let Some(cover) = self.cover.as_mut().filter(|cover| cover.url == url) {
                    cover.color = color;
                    self.last_color = color.unwrap_or(self.last_color);
                }
            }
            Event::Read(url, read) => {
                if self.coming.as_ref().is_some_and(|coming| coming.url == url) {
                    self.cover = self.coming.take().filter(|_| read);
                    if let Some(color) = self.cover.as_ref().and_then(|cover| cover.color) {
                        self.last_color = color;
                    }
                }
            }
            Event::Position(Some(position)) => self.position = (position, Instant::now()),
            Event::Tick => {
                self.ticks += 1;
                if self.ticks.is_multiple_of(ASK_EVERY) {
                    self.ask_position();
                }
            }
            Event::Act(action) => self.act(action),
            Event::Fetched(..) | Event::Position(None) => {}
        }
        None
    }

    /// The card opened: where the player is is asked now and again, and
    /// shown going on each second.
    pub fn opened(&mut self) {
        self.ask_position();
        self.ticks = 0;
        self.ticking = Some(
            self.sender
                .every(Duration::from_secs(1), (self.wrap)(Event::Tick)),
        );
    }

    pub fn closed(&mut self) {
        self.ticking = None;
        self.seeking = None;
    }

    fn changed(&mut self) -> Option<Song> {
        let playing = self.players.shown();
        let went_on = playing.as_ref().and_then(|playing| self.went_on(playing));
        let playing_now = playing.as_ref().is_some_and(|playing| playing.playing);
        if playing_now != self.playing_now {
            // Where it stopped, or from where it goes on.
            let (said, at) = self.position;
            let gone = if self.playing_now { elapsed(at) } else { 0 };
            self.position = (said + gone, Instant::now());
        }
        self.playing_now = playing_now;
        let length = playing.as_ref().map_or(0, |playing| playing.length);
        let jumps = self.players.jumps();
        if (length != self.length || jumps != self.jumps) && self.ticking.is_some() {
            self.ask_position();
        }
        self.length = length;
        self.jumps = jumps;
        self.listed = self.players.list();
        let (url, entry, player) = playing
            .as_ref()
            .map(|playing| {
                (
                    playing.art_url.clone(),
                    playing.desktop_entry.clone(),
                    playing.player.clone(),
                )
            })
            .unwrap_or_default();
        self.playing = playing;
        self.follow_cover(url, entry, player);
        went_on
    }

    fn went_on(&mut self, playing: &Playing) -> Option<Song> {
        let before = self.heard.replace(Heard {
            player: playing.player.clone(),
            title: playing.title.clone(),
            artist: playing.artist.clone(),
            art_url: playing.art_url.clone(),
            playing: playing.playing,
        });
        let now = self.heard.as_ref()?;
        let before = before.filter(|before| before.player == now.player)?;
        let other = (&before.title, &before.artist) != (&now.title, &now.artist);
        if now.playing && (other || !before.playing) {
            Some(Song::Plays)
        } else if !other && before.art_url != now.art_url {
            Some(Song::Covered)
        } else {
            None
        }
    }

    fn follow_cover(&mut self, url: String, entry: String, player: String) {
        if url == self.cover_url {
            return;
        }
        self.cover_url.clone_from(&url);
        self.coming = None;
        if let Some(fetching) = self.fetching.take() {
            fetching.abort();
        }
        if url.is_empty() {
            self.cover = None;
            return;
        }
        let (sender, wrap, tinted) = (self.sender.clone(), self.wrap, self.tinted);
        self.fetching = Some(glib::spawn_future_local(async move {
            let path = cover::of(&url, &entry, &player).await;
            let color = match &path {
                Some(path) if tinted => cover::color_of_file(path).await,
                _ => None,
            };
            sender.send(wrap(Event::Fetched(url, path.map(|path| (path, color)))));
        }));
    }

    fn fetched(&mut self, url: String, fetched: Option<(PathBuf, Option<Color>)>) {
        self.fetching = None;
        let Some((path, color)) = fetched else {
            self.cover = None;
            return;
        };
        let (sender, wrap, told) = (self.sender.clone(), self.wrap, url.clone());
        let read = self.display.read_picture(&path, move |read| {
            sender.send(wrap(Event::Read(told, read)));
        });
        self.coming = Some(Cover {
            url,
            path,
            color,
            _read: read,
        });
    }

    fn ask_position(&self) {
        let (players, sender, wrap) = (Rc::clone(&self.players), self.sender.clone(), self.wrap);
        glib::spawn_future_local(async move {
            let position = players.position().await;
            sender.send(wrap(Event::Position(position)));
        });
    }

    fn act(&mut self, action: Action) {
        let players = &self.players;
        match action {
            Action::Previous => players.call("Previous"),
            Action::PlayPause => players.call("PlayPause"),
            Action::Next => players.call("Next"),
            Action::Shuffle(shuffle) => players.set_shuffle(shuffle),
            Action::Repeat => {
                let repeat = self
                    .playing
                    .as_ref()
                    .and_then(|playing| playing.repeat.as_deref());
                players.set_repeat(match repeat {
                    Some("None") => "Playlist",
                    Some("Playlist") => "Track",
                    _ => "None",
                });
            }
            Action::Seek(share, held) => {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_precision_loss,
                    reason = "microseconds into a song"
                )]
                let to = (f64::from(share.clamp(0.0, 1.0)) * self.length as f64) as i64;
                players.seek_to(to);
                self.position = (to, Instant::now());
                self.seeking = held.then_some(share);
            }
            Action::Choose(player) => players.choose(&player),
            Action::Raise => players.raise(),
        }
    }

    fn now(&self) -> (i64, i64) {
        let (said, at) = self.position;
        let now = if self.playing_now {
            said + elapsed(at)
        } else {
            said
        };
        let now = if self.length > 0 {
            now.clamp(0, self.length)
        } else {
            now.max(0)
        };
        (now, self.length)
    }

    fn tint(&self, look: Look) -> Option<Color> {
        self.cover
            .as_ref()
            .and_then(|cover| cover.color)
            .filter(|_| look.cover_color)
    }

    fn act_on(&self, action: Action) -> M {
        (self.wrap)(Event::Act(action))
    }

    /// The cover `size` across, as round as `radius`, or the icon for none
    /// `blank` across.
    pub fn cover_view(&self, size: f32, radius: f32, blank: f32) -> View<M> {
        let path = self.cover.as_ref().map(|cover| &cover.path);
        let shown = match path {
            Some(path) => picture(path.clone()),
            None => icon(cover::NO_COVER, blank)
                .align(Align::Center, Align::Center)
                .into(),
        };
        stack(path, [shown.key(path)])
            .crossfade(Spring::QUICK)
            .min_size(size, size)
            .radius(radius)
            .clip()
            .background(paint::GLASS_CONTROL)
            .into()
    }

    /// The pill, `height` tall, as `look` and where it is say: the cover,
    /// the song and the artist sliding when too long, and the bars, on the
    /// cover's color.
    pub fn pill(&self, look: Look, size: Size, height: f32) -> View<M> {
        let playing = self.playing.as_ref();
        let title = playing.map_or_else(|| gettext("Not Playing"), |playing| playing.title.clone());
        let artist = playing.map_or("", |playing| playing.artist.as_str());
        let (inset, (left, right), widest) = match size {
            Size::Bar => (6.0, (3.0, 10.0), 180.0),
            Size::Dock => (12.0, (6.0, 14.0), 170.0),
        };
        let cover_size = (height - inset).max(0.0);
        let rounding = |side: f32| match size {
            Size::Bar => side / 2.0,
            Size::Dock => side * 0.22,
        };
        let cover = self.cover_view(cover_size, rounding(cover_size), cover_size / 2.0);
        let words = match size {
            Size::Bar => {
                let mut line = vec![label(title).font(HEADING_FONT)];
                if !artist.is_empty() {
                    line.push(label(format!("· {artist}")).opacity(DIM));
                }
                marquee(row(line).spacing(LINE_SPACING), widest)
            }
            Size::Dock => {
                let line = |line: View<M>| marquee(line, widest).align(Align::Start, Align::Center);
                let mut lines = vec![line(label(title).font(HEADING_FONT).into())];
                if !artist.is_empty() {
                    lines.push(line(label(artist).font(SMALL_FONT).opacity(DIM).into()));
                }
                column(lines).into()
            }
        };
        let mut parts = vec![
            cover.align(Align::Start, Align::Center),
            words.align(Align::Start, Align::Center),
        ];
        if look.visualizer {
            parts.push(bars(size, self.playing_now).align(Align::Start, Align::Center));
        }
        let tint = self.tint(look);
        let content = row(parts).spacing(PILL_SPACING).margin(Insets {
            left,
            right,
            ..Insets::default()
        });
        let content = match tint {
            Some(color) if cover::reads_dark(color) => content.foreground(ON_LIGHT),
            Some(_) => content.foreground(ON_DARK),
            None => content,
        };
        let [red, green, blue, _] = self.last_color;
        let background = empty()
            .radius(rounding(height))
            .background(tint.unwrap_or([red, green, blue, 0.0]))
            .color_transition(Spring::SMOOTH);
        overlay![background, content].min_size(0.0, height)
    }

    /// The card: the cover large, the song, where in it the player is, the
    /// buttons, and the players to choose from.
    pub fn card(&self) -> View<M> {
        let shown = self.playing.clone().unwrap_or_default();
        let title = self
            .playing
            .as_ref()
            .map_or_else(|| gettext("Not Playing"), |playing| playing.title.clone());
        let cover = self
            .cover_view(CARD_COVER, CARD_COVER_RADIUS, CARD_COVER / 3.0)
            .align(Align::Center, Align::Start)
            .on_press(self.act_on(Action::Raise));
        column![
            cover,
            label(title)
                .font(CARD_TITLE_FONT)
                .ellipsize()
                .max_text_width(CARD_COVER)
                .align(Align::Start, Align::Center),
            label(shown.artist.clone())
                .ellipsize()
                .max_text_width(CARD_COVER)
                .opacity(DIM)
                .align(Align::Start, Align::Center),
            self.seek_part(&shown),
            self.buttons(&shown),
            self.choices(),
        ]
        .spacing(CARD_SPACING)
        .min_size(CARD_COVER, 0.0)
        .into()
    }

    fn seek_part(&self, shown: &Playing) -> View<M> {
        let (now, length) = self.now();
        #[expect(clippy::cast_precision_loss, reason = "microseconds into a song")]
        let share = if length > 0 {
            now as f32 / length as f32
        } else {
            0.0
        };
        let wrap = self.wrap;
        let seek = slider(
            self.seeking.unwrap_or(share),
            self.seeking.is_some(),
            move |share, held| wrap(Event::Act(Action::Seek(share, held))),
        )
        .enabled(length > 0 && shown.can_seek);
        let remaining = if length > 0 {
            format!("-{}", time(length - now))
        } else {
            String::new()
        };
        let times = row![
            label(time(now))
                .font(TIMES_FONT)
                .expand_width()
                .align(Align::Start, Align::Center),
            label(remaining)
                .font(TIMES_FONT)
                .align(Align::End, Align::Center),
        ]
        .opacity(DIM);
        column![seek, times].into()
    }

    fn buttons(&self, shown: &Playing) -> View<M> {
        let button = |name: &str, said: String, size: f32, action: Action| {
            overlay![symbol(name, BUTTON_ICON).align(Align::Center, Align::Center)]
                .min_size(size, size)
                .radius(size / 2.0)
                .tooltip(said)
                .on_press(self.act_on(action))
        };
        let (play, said) = if shown.playing {
            ("media-playback-pause-symbolic", gettext("Pause"))
        } else {
            ("media-playback-start-symbolic", gettext("Play"))
        };
        let middle = row![
            button(
                "media-skip-backward-symbolic",
                gettext("Previous"),
                BUTTON,
                Action::Previous,
            )
            .item_control(true)
            .enabled(shown.can_go_previous),
            button(play, said, PLAY_BUTTON, Action::PlayPause)
                .control(true)
                .enabled(shown.can_play_pause),
            button(
                "media-skip-forward-symbolic",
                gettext("Next"),
                BUTTON,
                Action::Next,
            )
            .item_control(true)
            .enabled(shown.can_go_next),
        ]
        .spacing(BUTTONS_SPACING)
        .align(Align::Center, Align::Center);
        let toggle = |name: &str, said: String, on: bool, action: Action| {
            let toggle = button(name, said, BUTTON, action)
                .item_control(true)
                .toggled(on);
            if on {
                toggle.foreground(paint::ACCENT_TEXT)
            } else {
                toggle
            }
        };
        let mut layers: Vec<View<_>> = vec![middle.into()];
        if let Some(shuffle) = shown.shuffle {
            layers.push(
                toggle(
                    "media-playlist-shuffle-symbolic",
                    gettext("Shuffle"),
                    shuffle,
                    Action::Shuffle(!shuffle),
                )
                .align(Align::Start, Align::Center),
            );
        }
        if let Some(repeat) = shown.repeat.as_deref() {
            let (name, said, on) = match repeat {
                "Track" => (
                    "media-playlist-repeat-song-symbolic",
                    gettext("Repeat Track"),
                    true,
                ),
                "Playlist" => ("media-playlist-repeat-symbolic", gettext("Repeat"), true),
                _ => ("media-playlist-repeat-symbolic", gettext("Repeat"), false),
            };
            layers.push(toggle(name, said, on, Action::Repeat).align(Align::End, Align::Center));
        }
        overlay(layers)
    }

    fn choices(&self) -> View<M> {
        let chip = |name: &str| overlay![label(name).margin(PLAYER_PADDING)].radius(PLAYER_RADIUS);
        let chips: Vec<View<M>> = if self.listed.is_empty() {
            vec![chip(" ").opacity(0.0)]
        } else {
            self.listed
                .iter()
                .enumerate()
                .map(|(at, player)| {
                    let choice = chip(&player.identity)
                        .on_press(self.act_on(Action::Choose(player.player.clone())));
                    if at == 0 {
                        choice.held_control(true, false)
                    } else {
                        choice
                    }
                })
                .collect()
        };
        scroll(
            Axis::Across,
            row(chips)
                .spacing(PLAYERS_SPACING)
                .align(Align::Center, Align::Center),
        )
        .into()
    }
}

impl<M> Drop for Playback<M> {
    fn drop(&mut self) {
        self.players.unfollow(self.following);
        if let Some(fetching) = self.fetching.take() {
            fetching.abort();
        }
    }
}

fn elapsed(at: Instant) -> i64 {
    i64::try_from(at.elapsed().as_micros()).unwrap_or(i64::MAX)
}

fn bars<M: 'static>(size: Size, playing: bool) -> View<M> {
    let (count, width, room) = match size {
        Size::Bar => (4, 3.0, (18.0, 12.0)),
        Size::Dock => (5, 4.0, (28.0, 22.0)),
    };
    #[expect(clippy::cast_precision_loss, reason = "a few bars")]
    let gap = (room.0 - width * count as f32) / (count as f32 - 1.0);
    let height = room.1;
    let bars = (0..count).map(|index| {
        let tall = if playing { PLAYING } else { RESTING } * height;
        let bar = empty()
            .min_size(width, tall.max(width))
            .radius(width / 2.0)
            .background(Paint::Foreground(1.0))
            .align(Align::Start, Align::Center)
            .animate(Spring::QUICK);
        if playing {
            bar.waving(SWING * height, sines(index))
        } else {
            bar
        }
    });
    row(bars).spacing(gap).min_size(room.0, room.1).into()
}

fn sines(index: usize) -> [Sine; 3] {
    let weights: f32 = WAVES.iter().map(|(_, weight, _)| weight).sum();
    #[expect(clippy::cast_precision_loss, reason = "a few bars")]
    let index = index as f32;
    WAVES.map(|(frequency, weight, along)| {
        let lag = frequency * LAG;
        Sine {
            frequency,
            amplitude: weight / weights / lag.hypot(1.0),
            phase: along * index - lag.atan(),
        }
    })
}
