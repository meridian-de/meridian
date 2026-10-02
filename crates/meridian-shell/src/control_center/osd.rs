//! The pill over the dock that shows what a key just set: the volume, the
//! brightness or the microphone. It fades out a moment after the last key,
//! and clicks go through it.

use std::{cell::RefCell, rc::Rc, time::Duration};

use adw::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::{
    motion::{self, Fade, Spring, Sprung, settings_if_installed},
    symbol,
};
use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::gettext;

const STYLE: &str = include_str!("osd.css");
/// Shown for this long after the last change, then faded out over the
/// other.
const SHOWN_MSEC: u32 = 1500;
const DOCK_ROOM: i32 = 32;
const DOCK_ICON_SIZE: i32 = 48;

pub struct Osd {
    window: gtk::Window,
    icon: gtk::Stack,
    level: gtk::LevelBar,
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
        let pill = gtk::Box::builder()
            .spacing(12)
            .css_classes(["osd-pill"])
            .opacity(0.0)
            .build();
        pill.append(&icon);
        pill.append(&level);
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
            icon,
            level,
            filled,
            timeout: RefCell::default(),
            _dock: dock,
        })
    }

    /// Shows `icon`, with `level` from 0 to 1 filling a bar when there is
    /// one.
    pub fn show(self: &Rc<Self>, icon: &str, level: Option<f64>) {
        symbol::replace(&self.icon, icon);
        self.level.set_visible(level.is_some());
        self.filled.to(
            level.unwrap_or(0.0).clamp(0.0, 1.0),
            motion::travelling(Spring::QUICK),
            || (),
        );
        self.window.present();
        self.fade.to(true, Spring::QUICK, || ());
        let osd = Rc::downgrade(self);
        self.wait(SHOWN_MSEC, move || {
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

impl Drop for Osd {
    fn drop(&mut self) {
        if let Some(timeout) = self.timeout.take() {
            timeout.remove();
        }
        self.window.destroy();
    }
}
