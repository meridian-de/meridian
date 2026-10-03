//! The pill over the dock that shows what a key just set: the volume, the
//! brightness or the microphone; or the song a player went on to, with its
//! cover. It fades out a moment after the last change, and clicks go
//! through it.

use std::{cell::RefCell, rc::Rc, time::Duration};

use adw::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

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
const DOCK_ROOM: i32 = 32;
const DOCK_ICON_SIZE: i32 = 48;

pub struct Osd {
    window: gtk::Window,
    setting: gtk::Box,
    icon: gtk::Stack,
    level: gtk::LevelBar,
    song: gtk::Box,
    cover: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    cover_load: RefCell<Option<glib::JoinHandle<()>>>,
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
        setting.append(&level);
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
                bar.set_value(filled.clamp(0.0, 1.0));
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
            filled,
            timeout: RefCell::default(),
            _dock: dock,
        })
    }

    /// Shows `icon`, with `level` from 0 to 1 filling a bar when there is
    /// one.
    pub fn show(self: &Rc<Self>, icon: &str, level: Option<f64>) {
        self.song.set_visible(false);
        self.setting.set_visible(true);
        symbol::replace(&self.icon, icon);
        self.level.set_visible(level.is_some());
        self.filled.to(
            level.unwrap_or(0.0).clamp(0.0, 1.0),
            motion::travelling(Spring::QUICK),
            || (),
        );
        self.present(SHOWN_MSEC);
    }

    /// Shows the song `playing` plays, its cover once it is read.
    pub fn show_song(self: &Rc<Self>, playing: &Playing) {
        self.setting.set_visible(false);
        self.song.set_visible(true);
        self.title.set_text(&playing.title);
        self.artist.set_text(&playing.artist);
        self.artist.set_visible(!playing.artist.is_empty());
        if let Some(loading) = self.cover_load.take() {
            loading.abort();
        }
        self.cover.set_icon_name(Some(NO_COVER));
        self.cover.set_pixel_size(NO_COVER_SIZE);
        if !playing.art_url.is_empty() {
            let cover = self.cover.clone();
            let file = gio::File::for_uri(&playing.art_url);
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
        }
        self.present(SONG_SHOWN_MSEC);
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
