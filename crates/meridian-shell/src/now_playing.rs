//! Now Playing, on the panel and in the dock: a pill with the cover, the
//! song sliding when too long and bars moving while it plays, tinted with
//! the cover's color; and a card with the cover large, where in the song
//! it is, the buttons, and the players to choose from.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use glib::Variant;
use gtk::gdk;
use meridian_i18n::gettext;
use meridian_media::{Listed, Players, Playing};

use crate::{
    Shell,
    control_center::{media::Transport, parts::set_class},
    cover,
    marquee::Marquee,
    menu::{self, Opens},
    motion::{Spring, Sprung},
    painted::Painted,
    symbol,
};

const STYLE: &str = include_str!("now_playing.css");
const CARD_COVER: i32 = 280;
const ASK_EVERY: u32 = 5;

pub fn load_style() {
    crate::motion::add_timed_style(STYLE);
}

/// Where the pill is: on the bar, one line; in the dock, as tall as an
/// icon, the song over the artist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Bar,
    Dock,
}

/// How it looks, as its settings say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub visualizer: bool,
    pub cover_color: bool,
    pub always_shown: bool,
}

impl Look {
    pub fn of(values: &[(String, Variant)]) -> Self {
        let on = |key: &str| {
            meridian_applets::settings::find(values, key)
                .and_then(Variant::get::<bool>)
                .unwrap_or(false)
        };
        Self {
            visualizer: on("visualizer"),
            cover_color: on("cover-color"),
            always_shown: on("always-shown"),
        }
    }

    /// As set for `instance` in `panel`.
    pub fn for_instance(panel: Option<&gio::Settings>, instance: &str) -> Self {
        Self::of(&meridian_applets::settings::built_in_values(
            panel, instance,
        ))
    }
}

struct Bars {
    widget: Painted,
    levels: Rc<RefCell<Vec<f64>>>,
    playing: Rc<Cell<bool>>,
    tick: Rc<RefCell<Option<gtk::TickCallbackId>>>,
}

impl Bars {
    const RESTING: f64 = 0.18;

    fn new(count: usize, bar_width: f32) -> Self {
        let levels = Rc::new(RefCell::new(vec![Self::RESTING; count]));
        let drawn = Rc::clone(&levels);
        let widget = Painted::new(move |widget, snapshot, width, height| {
            let levels = drawn.borrow();
            let color = widget.color();
            let gap =
                (width - bar_width * levels.len() as f32) / (levels.len() as f32 - 1.0).max(1.0);
            for (index, level) in levels.iter().enumerate() {
                let tall = (height * level.clamp(0.0, 1.0) as f32).max(bar_width);
                let bounds = gtk::graphene::Rect::new(
                    index as f32 * (bar_width + gap),
                    (height - tall) / 2.0,
                    bar_width,
                    tall,
                );
                let corner = gtk::graphene::Size::new(bar_width / 2.0, bar_width / 2.0);
                snapshot.push_rounded_clip(&gtk::gsk::RoundedRect::new(
                    bounds, corner, corner, corner, corner,
                ));
                snapshot.append_color(&color, &bounds);
                snapshot.pop();
            }
        });
        widget.add_css_class("now-playing-bars");
        Self {
            widget,
            levels,
            playing: Rc::default(),
            tick: Rc::default(),
        }
    }

    fn set_playing(&self, playing: bool) {
        self.playing.set(playing);
        if self.tick.borrow().is_some() || !crate::motion::may_move(&self.widget) {
            return;
        }
        let (levels, playing, tick) = (
            Rc::clone(&self.levels),
            Rc::clone(&self.playing),
            Rc::clone(&self.tick),
        );
        let moved = Cell::new(0_i64);
        self.tick
            .replace(Some(self.widget.add_tick_callback(move |widget, clock| {
                let now = clock.frame_time();
                if now - moved.get() < crate::motion::IDLE_FRAME {
                    return glib::ControlFlow::Continue;
                }
                moved.set(now);
                let seconds = now as f64 / 1e6;
                let mut settled = true;
                for (index, level) in levels.borrow_mut().iter_mut().enumerate() {
                    let wanted = if playing.get() {
                        let at = index as f64;
                        let wave = (seconds * 7.3 + at * 1.7).sin()
                            + 0.6 * (seconds * 11.1 + at * 0.9).sin()
                            + 0.3 * (seconds * 17.9 + at * 2.3).sin();
                        0.3 + 0.7 * (wave / 1.9 * 0.5 + 0.5)
                    } else {
                        Self::RESTING
                    };
                    *level += (wanted - *level) * 0.3;
                    settled &= (wanted - *level).abs() < 0.005;
                }
                widget.queue_draw();
                if settled && !playing.get() {
                    tick.replace(None);
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            })));
    }
}

/// The pill: the cover, the song, the bars, on the cover's color.
pub struct Pill {
    pub widget: gtk::Overlay,
    content: gtk::Box,
    cover: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    bars: Bars,
    tint: Rc<RefCell<(Option<gdk::RGBA>, Option<gdk::RGBA>)>>,
    blend: Sprung,
    size: Size,
}

impl Pill {
    pub fn new(size: Size) -> Self {
        let tint: Rc<RefCell<(Option<gdk::RGBA>, Option<gdk::RGBA>)>> = Rc::default();
        let blended = Rc::new(Cell::new(1.0_f64));
        let (drawn, share) = (Rc::clone(&tint), Rc::clone(&blended));
        let background = Painted::new(move |_, snapshot, width, height| {
            let (from, to) = *drawn.borrow();
            let Some(color) = mix(from, to, share.get() as f32) else {
                return;
            };
            let bounds = gtk::graphene::Rect::new(0.0, 0.0, width, height);
            let radius = match size {
                Size::Bar => height / 2.0,
                Size::Dock => height * 0.22,
            };
            let corner = gtk::graphene::Size::new(radius, radius);
            snapshot.push_rounded_clip(&gtk::gsk::RoundedRect::new(
                bounds, corner, corner, corner, corner,
            ));
            snapshot.append_color(&color, &bounds);
            snapshot.pop();
        });
        let widget = gtk::Overlay::builder()
            .child(&background)
            .css_classes(["now-playing-pill", size_class(size)])
            .build();
        let content = gtk::Box::builder()
            .spacing(8)
            .css_classes(["now-playing-content"])
            .build();
        let cover = gtk::Image::builder()
            .icon_name(crate::cover::NO_COVER)
            .overflow(gtk::Overflow::Hidden)
            .valign(gtk::Align::Center)
            .css_classes(["cover"])
            .build();
        content.append(&cover);
        let title = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["title"])
            .build();
        let artist = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["artist"])
            .build();
        let (widest, bars) = match size {
            Size::Bar => (180, Bars::new(4, 3.0)),
            Size::Dock => (170, Bars::new(5, 4.0)),
        };
        let words = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        match size {
            Size::Bar => {
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                line.append(&title);
                line.append(&artist);
                words.append(&Marquee::new(&line, widest));
            }
            Size::Dock => {
                words.append(&Marquee::new(&title, widest));
                words.append(&Marquee::new(&artist, widest));
            }
        }
        content.append(&words);
        let (bars_width, bars_height) = match size {
            Size::Bar => (18, 12),
            Size::Dock => (28, 22),
        };
        bars.widget.set_size_request(bars_width, bars_height);
        bars.widget.set_valign(gtk::Align::Center);
        content.append(&bars.widget);
        widget.add_overlay(&content);
        widget.set_measure_overlay(&content, true);
        let moved = background.downgrade();
        let blend = Sprung::new(&widget, 1.0, move |value| {
            blended.set(value);
            if let Some(background) = moved.upgrade() {
                background.queue_draw();
            }
        });
        Self {
            widget,
            content,
            cover,
            title,
            artist,
            bars,
            tint,
            blend,
            size,
        }
    }

    /// As tall as `height`, the cover filling it but for its margin.
    pub fn set_height(&self, height: i32) {
        self.widget.set_size_request(-1, height);
        let cover = match self.size {
            Size::Bar => height - 6,
            Size::Dock => height - 12,
        };
        self.cover.set_size_request(cover, cover);
        self.cover
            .set_pixel_size(if self.cover.paintable().is_some() {
                cover
            } else {
                cover / 2
            });
    }

    fn show(&self, playing: Option<&Playing>, look: Look) {
        let title = playing.map_or_else(|| gettext("Not Playing"), |playing| playing.title.clone());
        self.title.set_text(&title);
        let artist = playing.map_or("", |playing| playing.artist.as_str());
        self.artist.set_text(&match self.size {
            Size::Bar if !artist.is_empty() => format!("· {artist}"),
            _ => artist.to_owned(),
        });
        self.artist.set_visible(!artist.is_empty());
        self.bars.widget.set_visible(look.visualizer);
        self.bars
            .set_playing(look.visualizer && playing.is_some_and(|playing| playing.playing));
        self.widget.set_tooltip_text(Some(&if artist.is_empty() {
            title
        } else {
            format!("{title} — {artist}")
        }));
    }

    fn show_cover(&self, texture: Option<&gdk::Texture>) {
        let size = self.cover.width_request();
        cover::show(&self.cover, texture, size, size / 2);
    }

    fn tint(&self, color: Option<gdk::RGBA>) {
        let now = {
            let (from, to) = *self.tint.borrow();
            mix(from, to, self.blend.value() as f32)
        };
        if now == color {
            return;
        }
        self.tint.replace((now, color));
        self.blend.set(0.0);
        self.blend.to(1.0, Spring::SMOOTH, || ());
        let light = color.as_ref().is_some_and(cover::is_light);
        set_class(&self.content, "on-light", color.is_some() && light);
        set_class(&self.content, "on-dark", color.is_some() && !light);
    }
}

fn size_class(size: Size) -> &'static str {
    match size {
        Size::Bar => "bar",
        Size::Dock => "dock",
    }
}

fn mix(from: Option<gdk::RGBA>, to: Option<gdk::RGBA>, share: f32) -> Option<gdk::RGBA> {
    let clear = |color: Option<gdk::RGBA>, like: Option<gdk::RGBA>| {
        color.unwrap_or_else(|| {
            let like = like.unwrap_or(gdk::RGBA::BLACK);
            gdk::RGBA::new(like.red(), like.green(), like.blue(), 0.0)
        })
    };
    if from.is_none() && to.is_none() {
        return None;
    }
    let (from, to) = (clear(from, to), clear(to, from));
    let at = |one: f32, other: f32| one + (other - one) * share.clamp(0.0, 1.0);
    Some(gdk::RGBA::new(
        at(from.red(), to.red()),
        at(from.green(), to.green()),
        at(from.blue(), to.blue()),
        at(from.alpha(), to.alpha()),
    ))
}

/// `microseconds` as minutes and seconds, hours too when there are.
pub fn time(microseconds: i64) -> String {
    let seconds = (microseconds / 1_000_000).max(0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn seek_part() -> (gtk::Box, gtk::Scale, gtk::Label, gtk::Label) {
    let seek = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.001);
    seek.set_draw_value(false);
    let elapsed = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["times"])
        .build();
    let remaining = gtk::Label::builder()
        .xalign(1.0)
        .css_classes(["times"])
        .build();
    let times = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    times.append(&elapsed);
    times.append(&remaining);
    let part = gtk::Box::new(gtk::Orientation::Vertical, 0);
    part.append(&seek);
    part.append(&times);
    (part, seek, elapsed, remaining)
}

/// The card: the cover large, the song, where in it the player is, the
/// buttons, and the players to choose from.
pub struct Card {
    pub content: gtk::Box,
    players: Rc<Players>,
    cover: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    seek: gtk::Scale,
    elapsed: gtk::Label,
    remaining: gtk::Label,
    shuffle: gtk::ToggleButton,
    transport: Transport,
    repeat: gtk::Button,
    choices: gtk::Box,
    listed: RefCell<Vec<Listed>>,
    position: Cell<(i64, i64)>,
    playing: Cell<bool>,
    length: Cell<i64>,
    jumps: Cell<u64>,
    timer: RefCell<Option<glib::SourceId>>,
    showing: Rc<Cell<bool>>,
}

impl Card {
    fn new(players: &Rc<Players>) -> Rc<Self> {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .css_classes(["applet-card-content", "now-playing-card"])
            .build();
        let cover = gtk::Image::builder()
            .icon_name(crate::cover::NO_COVER)
            .pixel_size(CARD_COVER / 3)
            .width_request(CARD_COVER)
            .height_request(CARD_COVER)
            .overflow(gtk::Overflow::Hidden)
            .halign(gtk::Align::Center)
            .css_classes(["cover"])
            .build();
        content.append(&cover);
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(28)
            .css_classes(["title"])
            .build();
        let artist = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(28)
            .css_classes(["artist"])
            .build();
        content.append(&title);
        content.append(&artist);
        let (seek_part, seek, elapsed, remaining) = seek_part();
        content.append(&seek_part);
        let controls = gtk::CenterBox::new();
        let middle = gtk::Box::builder().spacing(12).build();
        let transport = Transport::new(players);
        transport.play_pause.add_css_class("play-pause");
        for button in transport.buttons() {
            middle.append(button);
        }
        controls.set_center_widget(Some(&middle));
        let shuffle = gtk::ToggleButton::builder()
            .icon_name("media-playlist-shuffle-symbolic")
            .tooltip_text(gettext("Shuffle"))
            .valign(gtk::Align::Center)
            .css_classes(["media-button"])
            .build();
        controls.set_start_widget(Some(&shuffle));
        let repeat = gtk::Button::builder()
            .icon_name("media-playlist-repeat-symbolic")
            .tooltip_text(gettext("Repeat"))
            .valign(gtk::Align::Center)
            .css_classes(["media-button"])
            .build();
        controls.set_end_widget(Some(&repeat));
        content.append(&controls);
        let choices = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::Center)
            .css_classes(["now-playing-players"])
            .build();
        // As wide as the card whatever the players, scrolled when they are
        // more than it holds.
        content.append(
            &gtk::ScrolledWindow::builder()
                .vscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .child(&choices)
                .build(),
        );

        let card = Rc::new(Self {
            content,
            players: Rc::clone(players),
            cover,
            title,
            artist,
            seek,
            elapsed,
            remaining,
            shuffle,
            transport,
            repeat,
            choices,
            listed: RefCell::default(),
            position: Cell::new((0, 0)),
            playing: Cell::new(false),
            length: Cell::new(0),
            jumps: Cell::new(0),
            timer: RefCell::default(),
            showing: Rc::default(),
        });
        card.connect();
        card
    }

    fn connect(self: &Rc<Self>) {
        let (weak, showing) = (Rc::downgrade(&self.players), Rc::clone(&self.showing));
        self.shuffle.connect_toggled(move |toggle| {
            if let Some(players) = weak.upgrade()
                && !showing.get()
            {
                players.set_shuffle(toggle.is_active());
            }
        });
        let weak = Rc::downgrade(&self.players);
        self.repeat.connect_clicked(move |_| {
            if let Some(players) = weak.upgrade() {
                let next = match players
                    .shown()
                    .and_then(|playing| playing.repeat)
                    .as_deref()
                {
                    Some("None") => "Playlist",
                    Some("Playlist") => "Track",
                    _ => "None",
                };
                players.set_repeat(next);
            }
        });
        let weak = Rc::downgrade(self);
        self.seek.connect_change_value(move |_, _, share| {
            if let Some(card) = weak.upgrade() {
                let to = (share.clamp(0.0, 1.0) * card.length.get() as f64) as i64;
                card.players.seek_to(to);
                card.position.set((to, glib::monotonic_time()));
                card.show_position();
            }
            glib::Propagation::Proceed
        });
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&self.players);
        click.connect_released(move |_, _, _, _| {
            if let Some(players) = weak.upgrade() {
                players.raise();
            }
        });
        self.cover.add_controller(click);
    }

    fn opened(self: &Rc<Self>) {
        self.ask_position();
        let (weak, mut ticks) = (Rc::downgrade(self), 0_u32);
        self.timer.replace(Some(glib::timeout_add_local(
            Duration::from_secs(1),
            move || {
                let Some(card) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                ticks += 1;
                if ticks % ASK_EVERY == 0 {
                    card.ask_position();
                }
                card.show_position();
                glib::ControlFlow::Continue
            },
        )));
    }

    fn closed(&self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }

    fn ask_position(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let players = Rc::clone(&self.players);
        glib::spawn_future_local(async move {
            let position = players.position().await;
            if let (Some(card), Some(position)) = (weak.upgrade(), position) {
                card.position.set((position, glib::monotonic_time()));
                card.show_position();
            }
        });
    }

    fn show_position(&self) {
        let (said, at) = self.position.get();
        let length = self.length.get();
        let now = if self.playing.get() {
            said + (glib::monotonic_time() - at)
        } else {
            said
        };
        let now = if length > 0 {
            now.clamp(0, length)
        } else {
            now.max(0)
        };
        if length > 0 {
            self.seek.set_value(now as f64 / length as f64);
            self.remaining.set_text(&format!("-{}", time(length - now)));
        } else {
            self.seek.set_value(0.0);
            self.remaining.set_text("");
        }
        self.elapsed.set_text(&time(now));
    }

    fn show(self: &Rc<Self>, playing: Option<&Playing>) {
        let playing_now = playing.is_some_and(|playing| playing.playing);
        if playing_now != self.playing.get() {
            // Where it stopped, or from where it goes on.
            let (said, at) = self.position.get();
            if self.playing.get() {
                self.position
                    .set((said + glib::monotonic_time() - at, glib::monotonic_time()));
            } else {
                self.position.set((said, glib::monotonic_time()));
            }
        }
        self.playing.set(playing_now);
        let length = playing.map_or(0, |playing| playing.length);
        let jumps = self.players.jumps();
        if (length != self.length.get() || jumps != self.jumps.get())
            && self.timer.borrow().is_some()
        {
            self.ask_position();
        }
        self.length.set(length);
        self.jumps.set(jumps);
        self.title.set_text(
            &playing.map_or_else(|| gettext("Not Playing"), |playing| playing.title.clone()),
        );
        let artist = playing.map_or("", |playing| playing.artist.as_str());
        self.artist.set_text(artist);
        self.seek
            .set_sensitive(length > 0 && playing.is_some_and(|playing| playing.can_seek));
        self.show_position();
        let shown = playing.cloned().unwrap_or_default();
        self.transport.show(&shown);
        self.showing.set(true);
        self.shuffle.set_visible(shown.shuffle.is_some());
        self.shuffle.set_active(shown.shuffle == Some(true));
        self.showing.set(false);
        self.repeat.set_visible(shown.repeat.is_some());
        let (icon, on) = match shown.repeat.as_deref() {
            Some("Track") => ("media-playlist-repeat-song-symbolic", true),
            Some("Playlist") => ("media-playlist-repeat-symbolic", true),
            _ => ("media-playlist-repeat-symbolic", false),
        };
        symbol::replace_on(&self.repeat, icon);
        set_class(&self.repeat, "on", on);
        self.show_choices();
    }

    fn show_choices(&self) {
        let listed = self.players.list();
        if *self.listed.borrow() == listed {
            return;
        }
        self.listed.replace(listed.clone());
        while let Some(child) = self.choices.first_child() {
            self.choices.remove(&child);
        }
        if listed.is_empty() {
            // Unseen, keeping the row as tall as with players.
            let held = gtk::Button::builder()
                .label(" ")
                .opacity(0.0)
                .can_target(false)
                .css_classes(["now-playing-player"])
                .build();
            self.choices.append(&held);
            return;
        }
        for (index, player) in listed.into_iter().enumerate() {
            let choice = gtk::Button::builder()
                .label(&player.identity)
                .css_classes(["now-playing-player"])
                .build();
            set_class(&choice, "chosen", index == 0);
            let (players, name) = (Rc::downgrade(&self.players), player.player);
            choice.connect_clicked(move |_| {
                if let Some(players) = players.upgrade() {
                    players.choose(&name);
                }
            });
            self.choices.append(&choice);
        }
    }

    fn show_cover(&self, texture: Option<&gdk::Texture>) {
        cover::show(&self.cover, texture, CARD_COVER, CARD_COVER / 3);
    }
}

/// One Now Playing: its pill, and its card opened from the pill.
pub struct NowPlaying {
    pub pill: Pill,
    pub popover: gtk::Popover,
    card: Rc<Card>,
    players: Rc<Players>,
    look: Cell<Look>,
    following: Cell<u64>,
    cover_url: RefCell<Option<String>>,
    cover_load: RefCell<Option<glib::JoinHandle<()>>>,
    shown_changed: RefCell<Option<Box<dyn Fn()>>>,
}

impl NowPlaying {
    pub fn new(shell: &Rc<Shell>, size: Size, look: Look, opens: Opens) -> Rc<Self> {
        let card = Card::new(&shell.media);
        let popover = menu::applet_card(shell, &card.content, opens);
        let now_playing = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let changed = weak.clone();
            let following = shell.media.follow(move || {
                if let Some(now_playing) = changed.upgrade() {
                    now_playing.show();
                }
            });
            Self {
                pill: Pill::new(size),
                popover: popover.clone(),
                card: Rc::clone(&card),
                players: Rc::clone(&shell.media),
                look: Cell::new(look),
                following: Cell::new(following),
                cover_url: RefCell::default(),
                cover_load: RefCell::default(),
                shown_changed: RefCell::default(),
            }
        });
        let opened = Rc::downgrade(&card);
        popover.connect_show(move |_| {
            if let Some(card) = opened.upgrade() {
                card.opened();
            }
        });
        let closed = Rc::downgrade(&card);
        popover.connect_closed(move |_| {
            if let Some(card) = closed.upgrade() {
                card.closed();
            }
        });
        // The cover's color is found once the pill is on a surface.
        let weak = Rc::downgrade(&now_playing);
        now_playing.pill.widget.connect_realize(move |_| {
            if let Some(now_playing) = weak.upgrade() {
                now_playing.show_cover_now();
            }
        });
        now_playing.show();
        now_playing
    }

    /// Has `changed` run whenever the pill shows or hides.
    pub fn connect_shown(&self, changed: impl Fn() + 'static) {
        self.shown_changed.replace(Some(Box::new(changed)));
    }

    pub fn set_look(self: &Rc<Self>, look: Look) {
        if self.look.replace(look) != look {
            self.show();
            self.show_cover_now();
        }
    }

    pub fn play_pause(&self) {
        self.players.call("PlayPause");
    }

    fn show(self: &Rc<Self>) {
        let playing = self.players.shown();
        let look = self.look.get();
        self.pill.show(playing.as_ref(), look);
        self.card.show(playing.as_ref());
        let shown = playing.is_some() || look.always_shown;
        if self.pill.widget.is_visible() != shown {
            self.pill.widget.set_visible(shown);
            if let Some(changed) = self.shown_changed.borrow().as_ref() {
                changed();
            }
        }
        if !shown {
            self.popover.popdown();
        }
        let url = playing.map(|playing| playing.art_url).unwrap_or_default();
        if self.cover_url.borrow().as_deref() != Some(url.as_str()) {
            self.cover_url.replace(Some(url.clone()));
            if let Some(loading) = self.cover_load.take() {
                loading.abort();
            }
            let weak = Rc::downgrade(self);
            self.cover_load
                .replace(Some(glib::spawn_future_local(async move {
                    let texture = cover::read(&url).await;
                    if let Some(now_playing) = weak.upgrade() {
                        now_playing.put_cover(texture.as_ref());
                    }
                })));
        }
    }

    fn show_cover_now(&self) {
        let url = self.cover_url.borrow().clone().unwrap_or_default();
        self.put_cover(cover::kept(&url).as_ref());
    }

    fn put_cover(&self, texture: Option<&gdk::Texture>) {
        self.pill.show_cover(texture);
        self.card.show_cover(texture);
        let color = texture
            .filter(|_| self.look.get().cover_color)
            .and_then(|texture| cover::color(texture, &self.pill.widget));
        self.pill.tint(color);
    }
}

impl Drop for NowPlaying {
    fn drop(&mut self) {
        self.players.unfollow(self.following.get());
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
        self.card.closed();
    }
}
