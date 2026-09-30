//! The emoji picker: GTK's emoji chooser, with its search, its categories
//! and the emoji picked last, at the pointer. Enter in the search picks the
//! first emoji found. The emoji picked goes on the clipboard, to paste where
//! it is wanted. The chooser and the display-sized layer it pops up in are
//! made once and kept: made again, the chooser would lay out and style its
//! thousands of emoji anew each time it opens.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::{
    Shell,
    menu::{self, Opens},
    session,
};

const ACTION: &str = "emoji-picker";
const HEIGHT: i32 = 420;

pub struct EmojiPicker {
    shell: Rc<Shell>,
    chooser: gtk::EmojiChooser,
    layer: gtk::Window,
    picks_on_enter: Cell<bool>,
    shown: Cell<bool>,
}

impl EmojiPicker {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        let chooser = gtk::EmojiChooser::new();
        chooser.set_position(gtk::PositionType::Bottom);
        chooser.set_halign(gtk::Align::Start);
        let wayland = Rc::clone(&shell.wayland);
        chooser.connect_emoji_picked(move |_, emoji| wayland.copy(emoji));
        if let Some(card) = menu::dress(shell, chooser.upcast_ref(), Opens::Downward) {
            card.set_height_request(HEIGHT);
        }
        let layer = layer(application);
        if let Some(under) = layer.child() {
            chooser.set_parent(&under);
        }
        let picker = Rc::new(Self {
            shell: Rc::clone(shell),
            chooser,
            layer,
            picks_on_enter: Cell::new(false),
            shown: Cell::new(false),
        });
        let weak = Rc::downgrade(&picker);
        // Gone once closed, after the emoji picked is copied.
        picker.chooser.connect_closed(move |_| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(picker) = weak.upgrade() {
                    picker.close();
                }
            });
        });
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&picker);
        action.connect_activate(move |_, _| {
            let Some(picker) = weak.upgrade() else {
                return;
            };
            if picker.shown.get() {
                picker.close();
                return;
            }
            let weak = Rc::downgrade(&picker);
            glib::spawn_future_local(async move {
                let place = session::pointer_place().await.ok();
                if let Some(picker) = weak.upgrade() {
                    let (connector, at) =
                        place.map_or((None, None), |(connector, at)| (Some(connector), at));
                    picker.show(connector.as_deref(), at);
                }
            });
        });
        application.add_action(&action);
        picker
    }

    fn show(self: &Rc<Self>, connector: Option<&str>, at: Option<(i32, i32)>) {
        self.close();
        let monitor = gdk::Display::default().and_then(|display| {
            display
                .monitors()
                .iter::<gdk::Monitor>()
                .flatten()
                .find(|monitor| monitor.connector().as_deref() == connector)
        });
        let Some(monitor) = monitor else {
            glib::g_warning!(crate::LOG_DOMAIN, "no display for the emoji picker");
            return;
        };
        let weak = Rc::downgrade(self);
        self.shell.overlays.opening(ACTION, move || {
            if let Some(picker) = weak.upgrade() {
                picker.close();
            }
        });
        let area = monitor.geometry();
        let (x, y) = at.unwrap_or((area.width() / 2, (area.height() / 2 - HEIGHT / 2).max(0)));
        self.chooser
            .set_pointing_to(Some(&gdk::Rectangle::new(x, y, 1, 1)));
        self.layer.set_monitor(Some(&monitor));
        self.shown.set(true);
        self.layer.present();
        // Popped up in a layer not sized yet, it would stay in its corner.
        if let Some(surface) = self.layer.surface() {
            let (weak, handler) = (Rc::downgrade(self), Rc::new(RefCell::new(None)));
            let once = Rc::clone(&handler);
            let id = surface.connect_layout(move |surface, width, _| {
                if width <= 0 {
                    return;
                }
                if let Some(id) = once.take() {
                    surface.disconnect(id);
                }
                if let Some(picker) = weak.upgrade()
                    && picker.shown.get()
                {
                    picker.chooser.popup();
                    if !picker.picks_on_enter.get() {
                        picker
                            .picks_on_enter
                            .set(pick_first_on_enter(&picker.chooser));
                    }
                }
            });
            handler.replace(Some(id));
        }
    }

    fn close(&self) {
        if self.shown.replace(false) {
            self.shell.overlays.closed(ACTION);
            self.chooser.popdown();
            self.layer.set_visible(false);
        }
    }
}

/// A window over all of a display, taking every key, with a box for the
/// chooser to hang from.
fn layer(application: &adw::Application) -> gtk::Window {
    let layer = gtk::Window::builder()
        .application(application)
        .title("Emoji")
        .css_classes(["emoji-picker"])
        .build();
    layer.init_layer_shell();
    layer.set_namespace(Some("emoji-picker"));
    layer.set_layer(Layer::Overlay);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        layer.set_anchor(edge, true);
    }
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_mode(KeyboardMode::Exclusive);
    layer.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
    layer
}

fn pick_first_on_enter(chooser: &gtk::EmojiChooser) -> bool {
    let Some(search) = first_of::<gtk::SearchEntry>(chooser.upcast_ref()) else {
        return false;
    };
    // So that Enter right after typing picks from what was typed.
    search.set_search_delay(0);
    let chooser = chooser.downgrade();
    search.connect_activate(move |_| {
        let first = chooser
            .upgrade()
            .and_then(|chooser| first_of::<gtk::FlowBoxChild>(chooser.upcast_ref()));
        if let Some(first) = first {
            first.activate();
        }
    });
    true
}

fn first_of<W: IsA<gtk::Widget>>(widget: &gtk::Widget) -> Option<W> {
    if !widget.is_visible() || !widget.is_child_visible() {
        return None;
    }
    if let Some(found) = widget.downcast_ref::<W>() {
        return Some(found.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = first_of(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}
