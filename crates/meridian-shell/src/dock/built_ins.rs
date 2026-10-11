//! The applets that come with the shell and show more than an icon in the
//! dock: the System Monitor's graphs, in an icon's place, and the song
//! playing; each with its card.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;

use super::{
    APPLET_KEY, Dock,
    items::{Item, Kind},
};
use crate::{
    menu::Opens,
    now_playing::{Look, NowPlaying, Size},
    system_monitor::{self, Card, Choice, Tile},
};
use meridian_i18n::gettext;

pub(super) const KINDS: [&str; 2] = ["system-monitor", "now-playing"];

/// A built-in applet's part on its item.
pub struct Hosted {
    /// What shows in the icon's place.
    pub content: gtk::Widget,
    /// Fits it to icons `size` pixels large.
    pub fit: Box<dyn Fn(i32)>,
    /// Opened by a click.
    pub card: gtk::Popover,
    /// What a middle click does, if anything.
    pub middle: Option<Box<dyn Fn()>>,
    /// Takes the applet's settings, as `org.meridian.panel` keeps them.
    pub take_settings: Box<dyn Fn(&gio::Settings)>,
    /// What keeps it going, for as long as it is in the dock.
    pub _kept: Box<dyn std::any::Any>,
}

impl Dock {
    pub(super) fn reuse_built_ins(
        self: &Rc<Self>,
        arrived: &mut Vec<Rc<Item>>,
    ) -> (Vec<Rc<Item>>, Vec<Rc<Item>>) {
        let mut shown = self.built_ins.take();
        let mut built_ins = Vec::new();
        for instance in self.applets() {
            let kind = meridian_applets::kind(&instance);
            if !KINDS.contains(&kind) {
                continue;
            }
            let key = format!("{APPLET_KEY}{instance}");
            let item = if let Some(at) = shown.iter().position(|item| item.key == key) {
                shown.remove(at)
            } else {
                let item = self.make_item(key, Kind::Applet);
                match kind {
                    "system-monitor" => self.host_monitor(&item, &instance),
                    _ => self.host_now_playing(&item, &instance),
                }
                if let Some(hosted) = item.hosted.borrow().as_ref() {
                    self.hold_while_open(&item, &hosted.card);
                }
                arrived.push(Rc::clone(&item));
                item
            };
            if let Some(hosted) = item.hosted.borrow().as_ref() {
                (hosted.fit)(self.image_size());
            }
            built_ins.push(item);
        }
        (built_ins, shown)
    }

    pub(super) fn built_in(&self, instance: &str) -> Option<Rc<Item>> {
        let key = format!("{APPLET_KEY}{instance}");
        self.built_ins
            .borrow()
            .iter()
            .find(|item| item.key == key)
            .cloned()
    }

    pub(super) fn built_ins_take_settings(&self, panel: &gio::Settings) {
        for item in self.built_ins.borrow().iter() {
            if let Some(hosted) = item.hosted.borrow().as_ref() {
                (hosted.take_settings)(panel);
            }
        }
    }

    fn host_monitor(self: &Rc<Self>, item: &Rc<Item>, instance: &str) {
        let panel = crate::motion::settings_if_installed(meridian_applets::PANEL_SCHEMA);
        let choice = Rc::new(RefCell::new(Choice::for_instance(panel.as_ref(), instance)));
        let tile = Rc::new(Tile::new());
        let card = Card::new(&self.shell.monitor);
        let popover = system_monitor::card_popover(&self.shell, &card, Opens::Upward);
        popover.set_parent(&item.button);
        let show = {
            let (item, tile, card, choice) = (
                Rc::downgrade(item),
                Rc::clone(&tile),
                Rc::clone(&card),
                Rc::clone(&choice),
            );
            let monitor = Rc::downgrade(&self.shell.monitor);
            move || {
                let (Some(item), Some(monitor)) = (item.upgrade(), monitor.upgrade()) else {
                    return;
                };
                let history = monitor.history();
                let choice = choice.borrow();
                tile.show(&choice, &history);
                item.set_name(&Tile::name(&choice, &history));
                drop(history);
                card.show();
            }
        };
        let show = Rc::new(show);
        let following = {
            let show = Rc::clone(&show);
            self.shell.monitor.follow(move || show())
        };
        let (instance, chosen) = (instance.to_owned(), Rc::clone(&choice));
        let fitted = tile.widget.clone();
        item.host(Hosted {
            content: tile.widget.clone().upcast(),
            fit: Box::new(move |size| fitted.set_size_request(size, size)),
            card: popover,
            middle: None,
            take_settings: Box::new(move |panel| {
                let choice = Choice::for_instance(Some(panel), &instance);
                if *chosen.borrow() != choice {
                    chosen.replace(choice);
                    show();
                }
            }),
            _kept: Box::new((tile, card, following)),
        });
    }

    fn host_now_playing(self: &Rc<Self>, item: &Rc<Item>, instance: &str) {
        let panel = crate::motion::settings_if_installed(meridian_applets::PANEL_SCHEMA);
        let now_playing = NowPlaying::new(
            &self.shell,
            Size::Dock,
            Look::for_instance(panel.as_ref(), instance),
            Opens::Upward,
        );
        now_playing.popover.set_parent(&item.button);
        // The item comes and goes with the pill, and the lines beside it.
        now_playing
            .pill
            .widget
            .bind_property("visible", &item.button, "visible")
            .sync_create()
            .build();
        let dock = Rc::downgrade(self);
        now_playing.connect_shown(move || {
            if let Some(dock) = dock.upgrade() {
                dock.refresh();
            }
        });
        item.set_name(&gettext("Now Playing"));
        let (fitted, played, set) = (
            Rc::clone(&now_playing),
            Rc::downgrade(&now_playing),
            Rc::downgrade(&now_playing),
        );
        let instance = instance.to_owned();
        item.host(Hosted {
            content: now_playing.pill.widget.clone().upcast(),
            fit: Box::new(move |size| fitted.pill.set_height(size)),
            card: now_playing.popover.clone(),
            middle: Some(Box::new(move || {
                if let Some(now_playing) = played.upgrade() {
                    now_playing.play_pause();
                }
            })),
            take_settings: Box::new(move |panel| {
                if let Some(now_playing) = set.upgrade() {
                    now_playing.set_look(Look::for_instance(Some(panel), &instance));
                }
            }),
            _kept: Box::new(()),
        });
    }
}
