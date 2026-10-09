//! The pill over the dock that shows what a key just set: the volume, the
//! brightness or the microphone; or the song a player went on to, with its
//! cover. It fades out a moment after the last change, and clicks go
//! through it.

use std::{
    cell::{Cell, RefCell},
    pin::pin,
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use futures_util::future::{Either, select};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use super::parts::with_louder_part;
use crate::{
    motion::{self, Fade, Spring, Sprung, settings_if_installed},
    symbol,
};
use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::gettext;
use meridian_media::Playing;

const STYLE: &str = include_str!("osd.css");
/// Shown for this long after the last change, then faded out over the
/// other.
const SHOWN_MSEC: u32 = 1500;
const SONG_SHOWN_MSEC: u32 = 3000;
const COVER_SIZE: i32 = 40;
const NO_COVER: &str = "audio-x-generic-symbolic";
const NO_COVER_SIZE: i32 = 20;
/// How long a song waits for its cover to be read before it shows without
/// it, the cover following.
const COVER_WAIT: Duration = Duration::from_millis(300);
const DOCK_ROOM: i32 = 32;
const DOCK_ICON_SIZE: i32 = 48;

pub struct Osd {
    window: gtk::Window,
    setting: gtk::Box,
    icon: symbol::Symbol,
    level: gtk::LevelBar,
    song: gtk::Box,
    cover: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    cover_load: RefCell<Option<glib::JoinHandle<()>>>,
    cover_url: Rc<RefCell<String>>,
    song_waiting: Cell<bool>,
    told: RefCell<Option<(String, String, String)>>,
    filled: Sprung,
    fade: Fade,
    timeout: RefCell<Option<glib::SourceId>>,
    _dock: Option<gio::Settings>,
}

impl Osd {
    pub fn new(application: &adw::Application, glass: &Rc<Glass>) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = gtk::Window::builder()
            .application(application)
            .title(gettext("OSD"))
            .css_classes(["osd"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("osd"));
        window.set_layer(Layer::Overlay);
        // Over the middle of the bottom, clear of where the dock is whether
        // it keeps its room or hides.
        window.set_anchor(Edge::Bottom, true);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        let icon = symbol::new(None);
        let level = gtk::LevelBar::builder()
            .min_value(0.0)
            .max_value(1.0)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        // One color whatever the level.
        for offset in [
            gtk::LEVEL_BAR_OFFSET_LOW,
            gtk::LEVEL_BAR_OFFSET_HIGH,
            gtk::LEVEL_BAR_OFFSET_FULL,
        ] {
            level.remove_offset_value(Some(offset));
        }
        let setting = gtk::Box::builder().spacing(12).build();
        setting.append(&icon);
        setting.append(&with_louder_part(&level));
        let cover = gtk::Image::builder()
            .css_classes(["osd-cover"])
            .overflow(gtk::Overflow::Hidden)
            .valign(gtk::Align::Center)
            .build();
        let title = song_label("osd-title");
        let artist = song_label("osd-artist");
        let names = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .build();
        names.append(&title);
        names.append(&artist);
        let song = gtk::Box::builder().spacing(12).visible(false).build();
        song.append(&cover);
        song.append(&names);
        // As large as what it shows now, in a window that may still be as
        // large as what it showed before.
        let pill = gtk::Box::builder()
            .css_classes(["osd-pill"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .opacity(0.0)
            .build();
        pill.append(&setting);
        pill.append(&song);
        window.set_child(Some(&pill));
        glass.make(&pill, Corners::Pill, Tier::Bar);
        // Clicks go to whatever is under it.
        window.connect_realize(|window| {
            if let Some(surface) = window.surface() {
                surface.set_input_region(Some(&gtk::cairo::Region::create()));
            }
        });
        let dock = settings_if_installed("org.meridian.dock");
        let clear_of_dock = {
            let window = window.clone();
            move |dock: Option<&gio::Settings>| {
                let icons = dock.map_or(DOCK_ICON_SIZE, |dock| dock.int("icon-size"));
                window.set_margin(Edge::Bottom, icons + DOCK_ROOM);
            }
        };
        clear_of_dock(dock.as_ref());
        if let Some(dock) = &dock {
            dock.connect_changed(Some("icon-size"), move |dock, _| clear_of_dock(Some(dock)));
        }
        let bar = level.downgrade();
        let filled = Sprung::new(&level, 0.0, move |filled| {
            if let Some(bar) = bar.upgrade() {
                bar.set_value(filled.clamp(0.0, bar.max_value()));
            }
        });
        Rc::new(Self {
            fade: Fade::new(&pill),
            window,
            setting,
            icon,
            level,
            song,
            cover,
            title,
            artist,
            cover_load: RefCell::default(),
            cover_url: Rc::default(),
            song_waiting: Cell::new(false),
            told: RefCell::default(),
            filled,
            timeout: RefCell::default(),
            _dock: dock,
        })
    }

    /// Shows `icon`, with a level filling a bar when there is one: how far
    /// from 0 it goes to the top, given with it.
    pub fn show(self: &Rc<Self>, icon: &str, level: Option<(f64, f64)>) {
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
        self.song_waiting.set(false);
        self.song.set_visible(false);
        self.setting.set_visible(true);
        symbol::replace(&self.icon, icon);
        self.level.set_visible(level.is_some());
        let (level, top) = level.unwrap_or((0.0, 1.0));
        self.level.set_max_value(top);
        self.filled.to(
            level.clamp(0.0, top),
            motion::travelling(Spring::QUICK),
            || (),
        );
        self.present(SHOWN_MSEC);
    }

    /// Shows the song `playing` plays once its cover is read, so that the
    /// cover does not come in after it; without it, should reading take
    /// long.
    pub fn show_song(self: &Rc<Self>, playing: &Playing) {
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
        self.told.replace(Some(told(playing)));
        let (title, artist, url) = (
            playing.title.clone(),
            playing.artist.clone(),
            playing.art_url.clone(),
        );
        if url.is_empty() || *self.cover_url.borrow() == url {
            if url.is_empty() {
                self.set_cover(None, "");
            }
            self.put_song(&title, &artist);
            return;
        }
        self.song_waiting.set(true);
        let weak = Rc::downgrade(self);
        self.cover_load
            .replace(Some(glib::spawn_future_local(async move {
                let file = gio::File::for_uri(&url);
                let reading = pin!(file.load_bytes_future());
                let waiting = pin!(glib::timeout_future(COVER_WAIT));
                match select(reading, waiting).await {
                    Either::Left((read, _)) => {
                        if let Some(osd) = weak.upgrade() {
                            osd.set_cover(texture_of(read).as_ref(), &url);
                            osd.put_song(&title, &artist);
                        }
                    }
                    Either::Right(((), reading)) => {
                        // Its place kept empty: the glyph only once it is
                        // known there is no cover.
                        if let Some(osd) = weak.upgrade() {
                            osd.set_cover(None, "");
                            osd.cover.set_opacity(0.0);
                            osd.put_song(&title, &artist);
                        }
                        let texture = texture_of(reading.await);
                        if let Some(osd) = weak.upgrade() {
                            osd.set_cover(texture.as_ref(), &url);
                        }
                    }
                }
            })));
    }

    fn put_song(self: &Rc<Self>, title: &str, artist: &str) {
        self.song_waiting.set(false);
        self.setting.set_visible(false);
        self.song.set_visible(true);
        self.title.set_text(title);
        self.artist.set_text(artist);
        self.artist.set_visible(!artist.is_empty());
        self.present(SONG_SHOWN_MSEC);
    }

    /// Shows the cover of `playing`, come after its song, if that is the
    /// song shown last; the cover before stays until it is read.
    pub fn show_cover_of(self: &Rc<Self>, playing: &Playing) {
        if self.told.borrow().as_ref() != Some(&told(playing))
            || *self.cover_url.borrow() == playing.art_url
        {
            return;
        }
        if self.song_waiting.get() {
            self.show_song(playing);
            return;
        }
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
        let url = playing.art_url.clone();
        if url.is_empty() {
            self.set_cover(None, "");
            return;
        }
        let file = gio::File::for_uri(&url);
        let (cover, cover_url) = (self.cover.clone(), Rc::clone(&self.cover_url));
        self.cover_load
            .replace(Some(glib::spawn_future_local(async move {
                if let Some(texture) = texture_of(file.load_bytes_future().await) {
                    show_texture(&cover, Some(&texture));
                    cover_url.replace(url);
                }
            })));
    }

    fn set_cover(&self, texture: Option<&gtk::gdk::Texture>, url: &str) {
        show_texture(&self.cover, texture);
        self.cover_url.replace(if texture.is_some() {
            url.to_owned()
        } else {
            String::new()
        });
    }

    fn present(self: &Rc<Self>, msec: u32) {
        self.window.present();
        self.fade.to(true, Spring::QUICK, || ());
        let osd = Rc::downgrade(self);
        self.wait(msec, move || {
            if let Some(osd) = osd.upgrade() {
                osd.fade_out();
            }
        });
    }

    fn fade_out(self: &Rc<Self>) {
        let window = self.window.clone();
        self.fade
            .to(false, Spring::QUICK, move || window.set_visible(false));
    }

    fn wait(self: &Rc<Self>, msec: u32, then: impl FnOnce() + 'static) {
        if let Some(timeout) = self.timeout.take() {
            timeout.remove();
        }
        let osd = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(
            Duration::from_millis(u64::from(motion::at_speed(msec))),
            move || {
                if let Some(osd) = osd.upgrade() {
                    osd.timeout.replace(None);
                }
                then();
            },
        );
        self.timeout.replace(Some(source));
    }
}

fn show_texture(cover: &gtk::Image, texture: Option<&gtk::gdk::Texture>) {
    cover.set_opacity(1.0);
    if let Some(texture) = texture {
        cover.set_paintable(Some(texture));
        cover.set_pixel_size(COVER_SIZE);
    } else {
        cover.set_icon_name(Some(NO_COVER));
        cover.set_pixel_size(NO_COVER_SIZE);
    }
}

fn texture_of(
    read: Result<(glib::Bytes, Option<glib::GString>), glib::Error>,
) -> Option<gtk::gdk::Texture> {
    gtk::gdk::Texture::from_bytes(&read.ok()?.0).ok()
}

fn told(playing: &Playing) -> (String, String, String) {
    (
        playing.player.clone(),
        playing.title.clone(),
        playing.artist.clone(),
    )
}

fn song_label(class: &str) -> gtk::Label {
    gtk::Label::builder()
        .css_classes([class])
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(32)
        .build()
}

impl Drop for Osd {
    fn drop(&mut self) {
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
        if let Some(timeout) = self.timeout.take() {
            timeout.remove();
        }
        self.window.destroy();
    }
}
