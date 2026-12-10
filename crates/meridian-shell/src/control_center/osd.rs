//! The pill over the dock that shows what a key just set: the volume, the
//! brightness or the microphone; or the song a player went on to, with its
//! cover. It fades out a moment after the last change. The volume and the
//! brightness show as a level a finger or the pointer slides, which keeps
//! it shown while held; clicks go through it otherwise.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use meridian_config::groups;
use meridian_locale::tr;
use meridian_media::Playing;
use meridian_toolkit::{
    Align, Anchor, Component, Context, Display, Font, Insets, KeptPicture, KeyboardInteractivity,
    Layer, LayerOptions, Running, Sender, Spring, Surface, Timer, View, WidgetLayout, WidgetLook,
    WidgetMaterial, column, empty, icon, label, layer, level, overlay, paint, picture, row,
    style::{Choices, Tier},
    symbol,
};

use crate::{config, cover, motion};

/// Shown for this long after the last change, then faded out.
const SHOWN_MSEC: u32 = 1500;
const SONG_SHOWN_MSEC: u32 = 3000;
/// How long a song waits for its cover to be read before it shows without
/// it, the cover following.
const COVER_WAIT: Duration = Duration::from_millis(300);
const DOCK_ROOM: i32 = 32;
const MARGIN: Insets = Insets {
    top: 12.0,
    right: 12.0,
    bottom: 24.0,
    left: 12.0,
};
const PADDING: Insets = Insets {
    top: 12.0,
    right: 18.0,
    bottom: 12.0,
    left: 18.0,
};
const LEAST: f32 = 200.0;
const LEVEL: f32 = 40.0;
const SPACING: f32 = 12.0;
const SYMBOL: f32 = 16.0;
const COVER: f32 = 40.0;
const COVER_RADIUS: f32 = 8.0;
const NO_COVER: f32 = 20.0;
/// A song's name at most across, and its artist's font and how faint.
const SONG_WIDTH: f32 = 240.0;
const ARTIST_FONT: Font = Font::BODY.size(9.17);
const ARTIST_OPACITY: f32 = 0.7;

/// What a level on the pill sets as it is slid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sets {
    Volume,
    Brightness,
}

pub struct Osd {
    display: Display,
    app: Running<Pill>,
    reading: RefCell<Option<Reading>>,
    asked: Cell<u64>,
    cover: RefCell<Option<(String, PathBuf, KeptPicture)>>,
    told: RefCell<Option<(String, String, String)>>,
    _dock: config::Following,
}

struct Reading {
    asked: u64,
    url: String,
    song: Option<(String, String)>,
    picture: Option<KeptPicture>,
    read: Read,
    fetching: Option<meridian_loop::Task>,
}

enum Read {
    Waiting,
    File(PathBuf),
    Unreadable,
}

impl Osd {
    /// The pill, telling `slid` what a level on it sets, the value it is
    /// slid to and whether it is still held.
    pub fn new(display: &Display, slid: impl Fn(Sets, f64, bool) + 'static) -> Rc<Self> {
        let bottom = clear_of(&config::get());
        let app = Running::new(display, |sender| Pill {
            sender,
            shows: None,
            shown: 0,
            timer: None,
            held: false,
            slid: Box::new(slid),
            bottom,
        });
        let sender = app.sender();
        let dock = config::follow::<groups::Dock>(move |dock| {
            sender.send(Message::Clear(clear_of(&dock)));
        });
        Rc::new(Self {
            display: display.clone(),
            app,
            reading: RefCell::default(),
            asked: Cell::new(0),
            cover: RefCell::default(),
            told: RefCell::default(),
            _dock: dock,
        })
    }

    /// Shows `icon`, with a level filling a bar when there is one: how far
    /// from 0 it goes to the top, given with it, and what sliding it sets.
    pub fn show(&self, icon: &str, level: Option<(f64, f64, Sets)>) {
        self.reading.take();
        let level = level.map(|(level, top, sets)| (level as f32, top as f32, sets));
        self.app
            .sender()
            .send(Message::Setting(icon.to_owned(), level));
    }

    /// Updates the symbol of a level currently shown for `sets` without
    /// overwriting its value or hold state.
    pub fn set_icon(&self, sets: Sets, icon: &str) {
        self.app.sender().send(Message::Icon(sets, icon.to_owned()));
    }

    /// Shows the song `playing` plays once its cover is read, so that the
    /// cover does not come in after it; without it, should reading take
    /// long.
    pub fn show_song(self: &Rc<Self>, playing: &Playing) {
        self.reading.take();
        self.told.replace(Some(told(playing)));
        let (title, artist, url) = (
            playing.title.clone(),
            playing.artist.clone(),
            playing.art_url.clone(),
        );
        if url.is_empty() {
            self.cover.take();
            self.app
                .sender()
                .send(Message::Song(title, artist, Cover::None));
            return;
        }
        let shown = self
            .cover
            .borrow()
            .as_ref()
            .and_then(|(kept, path, _)| (*kept == url).then(|| path.clone()));
        if let Some(path) = shown {
            self.app
                .sender()
                .send(Message::Song(title, artist, Cover::Picture(path)));
            return;
        }
        let asked = self.read(url, playing, Some((title, artist)));
        let weak = Rc::downgrade(self);
        meridian_loop::after(COVER_WAIT, move || {
            if let Some(osd) = weak.upgrade() {
                osd.waited(asked);
            }
        })
        .keep();
    }

    /// Shows the cover of `playing`, come after its song, if that is the
    /// song shown last; the cover before stays until it is read.
    pub fn show_cover_of(self: &Rc<Self>, playing: &Playing) {
        let shown_url = self.cover.borrow().as_ref().map(|(url, _, _)| url.clone());
        if self.told.borrow().as_ref() != Some(&told(playing))
            || shown_url.as_deref() == Some(playing.art_url.as_str())
        {
            return;
        }
        let waiting = self
            .reading
            .borrow()
            .as_ref()
            .is_some_and(|reading| reading.song.is_some());
        if waiting {
            self.show_song(playing);
            return;
        }
        self.reading.take();
        if playing.art_url.is_empty() {
            self.cover.take();
            self.app.sender().send(Message::Cover(Cover::None));
            return;
        }
        self.read(playing.art_url.clone(), playing, None);
    }

    fn read(
        self: &Rc<Self>,
        url: String,
        playing: &Playing,
        song: Option<(String, String)>,
    ) -> u64 {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        self.reading.replace(Some(Reading {
            asked,
            url: url.clone(),
            song,
            picture: None,
            read: Read::Waiting,
            fetching: None,
        }));
        let (weak, entry, player) = (
            Rc::downgrade(self),
            playing.desktop_entry.clone(),
            playing.player.clone(),
        );
        let fetching = meridian_loop::Task::start(async move {
            let path = cover::of(&url, &entry, &player).await;
            let Some(osd) = weak.upgrade() else {
                return;
            };
            let Some(path) = path else {
                osd.read_as(asked, None);
                return;
            };
            let read = {
                let (weak, path) = (Rc::downgrade(&osd), path.clone());
                move |readable: bool| {
                    if let Some(osd) = weak.upgrade() {
                        osd.read_as(asked, readable.then_some(path));
                    }
                }
            };
            let picture = osd.display.read_picture(&path, read);
            if let Some(reading) = osd.reading.borrow_mut().as_mut()
                && reading.asked == asked
            {
                reading.fetching.take();
                reading.picture = Some(picture);
            }
            osd.settle(asked);
        });
        if let Some(reading) = self.reading.borrow_mut().as_mut()
            && reading.asked == asked
        {
            reading.fetching = Some(fetching);
        }
        asked
    }

    fn read_as(&self, asked: u64, path: Option<PathBuf>) {
        if let Some(reading) = self.reading.borrow_mut().as_mut()
            && reading.asked == asked
        {
            reading.read = path.map_or(Read::Unreadable, Read::File);
        }
        self.settle(asked);
    }

    fn settle(&self, asked: u64) {
        let reading = self.reading.borrow_mut().take_if(|reading| {
            reading.asked == asked
                && match reading.read {
                    Read::File(_) => reading.picture.is_some(),
                    Read::Unreadable => true,
                    Read::Waiting => false,
                }
        });
        let Some(mut reading) = reading else {
            return;
        };
        let read = std::mem::replace(&mut reading.read, Read::Waiting);
        let cover = if let (Read::File(path), Some(picture)) = (read, reading.picture.take()) {
            self.cover.replace(Some((
                std::mem::take(&mut reading.url),
                path.clone(),
                picture,
            )));
            Cover::Picture(path)
        } else {
            self.cover.take();
            Cover::None
        };
        let message = match reading.song.take() {
            Some((title, artist)) => Message::Song(title, artist, cover),
            None => Message::Cover(cover),
        };
        self.app.sender().send(message);
    }

    fn waited(&self, asked: u64) {
        let mut reading = self.reading.borrow_mut();
        let Some(reading) = reading.as_mut().filter(|reading| reading.asked == asked) else {
            return;
        };
        if let Some((title, artist)) = reading.song.take() {
            self.app
                .sender()
                .send(Message::Song(title, artist, Cover::Waiting));
        }
    }
}

fn clear_of(dock: &groups::Dock) -> i32 {
    i32::try_from(dock.icon_size).unwrap_or(i32::MAX) + DOCK_ROOM
}

fn told(playing: &Playing) -> (String, String, String) {
    (
        playing.player.clone(),
        playing.title.clone(),
        playing.artist.clone(),
    )
}

#[derive(Debug, Clone, PartialEq)]
enum Cover {
    Picture(PathBuf),
    None,
    Waiting,
}

#[derive(Debug, Clone)]
enum Message {
    Setting(String, Option<(f32, f32, Sets)>),
    Icon(Sets, String),
    Slid(Sets, f32, bool),
    Song(String, String, Cover),
    Cover(Cover),
    Hide(u64),
    Clear(i32),
}

enum Shows {
    Setting(String, Option<(f32, f32, Sets)>),
    Song(String, String, Cover),
}

struct Pill {
    sender: Sender<Message>,
    shows: Option<Shows>,
    shown: u64,
    timer: Option<Timer>,
    held: bool,
    slid: Box<dyn Fn(Sets, f64, bool)>,
    bottom: i32,
}

impl Pill {
    fn present(&mut self, shows: Shows, msec: u32) {
        self.held = false;
        self.shows = Some(shows);
        self.shown += 1;
        self.hide_after(msec);
    }

    fn hide_after(&mut self, msec: u32) {
        self.timer = (!self.held).then(|| {
            let after = Duration::from_millis(u64::from(motion::at_speed(msec)));
            self.sender.after(after, Message::Hide(self.shown))
        });
    }

    fn slide(&mut self, sets: Sets, value: f32, held: bool) {
        if let Some(Shows::Setting(_, Some((level, _, shown)))) = &mut self.shows
            && *shown == sets
        {
            *level = value;
            self.held = held;
            self.shown += 1;
            self.hide_after(SHOWN_MSEC);
        }
        (self.slid)(sets, f64::from(value), held);
    }
}

impl Component for Pill {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Setting(icon, level) => {
                // What a held level sets, told back, keeps where it is held.
                if self.held
                    && let Some(Shows::Setting(shown_icon, Some(held))) = &mut self.shows
                    && level.is_some_and(|(_, _, sets)| sets == held.2)
                {
                    *shown_icon = icon;
                    return;
                }
                self.present(Shows::Setting(icon, level), SHOWN_MSEC);
            }
            Message::Icon(sets, icon) => {
                if let Some(Shows::Setting(shown_icon, Some((_, _, shown)))) = &mut self.shows
                    && *shown == sets
                {
                    *shown_icon = icon;
                }
            }
            Message::Slid(sets, value, held) => self.slide(sets, value, held),
            Message::Song(title, artist, cover) => {
                self.present(Shows::Song(title, artist, cover), SONG_SHOWN_MSEC);
            }
            Message::Cover(cover) => {
                if let Some(Shows::Song(_, _, shown)) = &mut self.shows {
                    *shown = cover;
                }
            }
            Message::Hide(shown) => {
                if shown == self.shown {
                    self.shows = None;
                    self.timer = None;
                }
            }
            Message::Clear(bottom) => self.bottom = bottom,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        let Some(shows) = &self.shows else {
            return Vec::new();
        };
        let (content, height) = match shows {
            &Shows::Setting(ref name, Some((value, top, sets))) => {
                let named = match sets {
                    Sets::Volume => tr!("volume"),
                    Sets::Brightness => tr!("brightness"),
                };
                let slider = level(
                    (symbol(name, SYMBOL), named),
                    (value, top),
                    LEVEL,
                    move |value, held| Message::Slid(sets, value, held),
                );
                (slider, LEVEL)
            }
            Shows::Setting(name, None) => (
                symbol(name, SYMBOL).align(Align::Center, Align::Center),
                LEVEL,
            ),
            Shows::Song(title, artist, cover) => (
                song(title, artist, cover).margin(PADDING),
                COVER + PADDING.top + PADDING.bottom,
            ),
        };
        let pill = overlay![content.min_size(LEAST, height)]
            .radius(meridian_toolkit::style::control_radius(height))
            .clip()
            .part(Tier::Bar)
            .margin(MARGIN);
        vec![
            layer(
                "osd",
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Bottom,
                    exclusive_zone: -1,
                    margins: [0, 0, self.bottom, 0],
                    keyboard: KeyboardInteractivity::None,
                    namespace: "osd".to_owned(),
                    passive: !matches!(shows, Shows::Setting(_, Some(_))),
                    ..LayerOptions::default()
                },
                pill,
            )
            .fading(Spring::QUICK),
        ]
    }
}

fn song(title: &str, artist: &str, cover: &Cover) -> View<Message> {
    let cover = match cover {
        Cover::Picture(path) => picture(path.clone())
            .min_size(COVER, COVER)
            .radius(COVER_RADIUS),
        Cover::None => {
            overlay![icon(cover::NO_COVER, NO_COVER).align(Align::Center, Align::Center)]
                .min_size(COVER, COVER)
                .radius(COVER_RADIUS)
                .background(paint::CONTROL)
                .into()
        }
        Cover::Waiting => empty().min_size(COVER, COVER),
    };
    let mut names = vec![
        label(title)
            .font(Font::HEADING)
            .ellipsize()
            .max_width(SONG_WIDTH)
            .align(Align::Start, Align::Center),
    ];
    if !artist.is_empty() {
        names.push(
            label(artist)
                .font(ARTIST_FONT)
                .opacity(ARTIST_OPACITY)
                .ellipsize()
                .max_width(SONG_WIDTH)
                .align(Align::Start, Align::Center),
        );
    }
    row![
        cover.align(Align::Start, Align::Center),
        column(names).align(Align::Start, Align::Center),
    ]
    .spacing(SPACING)
    .into()
}

#[cfg(test)]
mod tests {
    use meridian_toolkit::testing::Driver;

    use super::{Cover, Message, Pill, Sets};

    fn osd_driver() -> Driver<Pill> {
        Driver::new(|sender| Pill {
            sender,
            shows: None,
            shown: 0,
            timer: None,
            held: false,
            slid: Box::new(|_, _, _| {}),
            bottom: 0,
        })
    }

    #[test]
    fn a_song_replacing_a_held_slider_clears_held_and_arms_the_hide_timer() {
        let mut driver = osd_driver();
        driver.send(Message::Setting(
            "audio-volume-medium-symbolic".to_owned(),
            Some((0.5, 1.0, Sets::Volume)),
        ));
        driver.send(Message::Slid(Sets::Volume, 0.6, true));
        assert!(driver.with(|pill| pill.held && pill.timer.is_none()));

        driver.send(Message::Song(
            "Track".to_owned(),
            "Artist".to_owned(),
            Cover::None,
        ));
        assert!(
            driver.with(|pill| !pill.held),
            "song OSD must clear held state from the replaced slider"
        );
        assert!(
            driver.with(|pill| pill.timer.is_some()),
            "song OSD must arm a hide timer so it does not stay stuck visible"
        );
        let shown = driver.with(|pill| pill.shown);
        driver.send(Message::Hide(shown));
        assert!(driver.with(|pill| pill.shows.is_none()));
    }

    #[test]
    fn a_late_slide_event_does_not_hold_a_song_osd_open() {
        let mut driver = osd_driver();
        driver.send(Message::Song(
            "Track".to_owned(),
            "Artist".to_owned(),
            Cover::None,
        ));
        assert!(driver.with(|pill| !pill.held && pill.timer.is_some()));

        driver.send(Message::Slid(Sets::Volume, 0.6, true));
        assert!(
            driver.with(|pill| !pill.held && pill.timer.is_some()),
            "late slider event must not set held or disarm the song OSD hide timer"
        );
    }
}
