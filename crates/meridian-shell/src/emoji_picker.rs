//! The emoji picker: GTK's emoji chooser, with its search, its categories
//! and the emoji picked last, in the middle of the display the pointer is
//! on. Enter in the search picks the first emoji found. The emoji picked
//! goes on the clipboard, to paste where it is wanted. The one chooser is
//! kept from one opening to the next: a new one fills itself in bit by bit
//! after it shows, a category first and the emoji picked last after.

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
    application: adw::Application,
    chooser: gtk::EmojiChooser,
    picks_on_enter: Cell<bool>,
    shown: RefCell<Option<gtk::Window>>,
}

impl EmojiPicker {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        let chooser = gtk::EmojiChooser::new();
        chooser.set_position(gtk::PositionType::Bottom);
        let wayland = Rc::clone(&shell.wayland);
        chooser.connect_emoji_picked(move |_, emoji| wayland.copy(emoji));
        if let Some(card) = menu::dress(shell, chooser.upcast_ref(), Opens::Downward) {
            card.set_height_request(HEIGHT);
        }
        let picker = Rc::new(Self {
            shell: Rc::clone(shell),
            application: application.clone(),
            chooser,
            picks_on_enter: Cell::new(false),
            shown: RefCell::default(),
        });
        let weak = Rc::downgrade(&picker);
        // Gone once closed, after the emoji picked is copied.
        picker.chooser.connect_closed(move |_| {
            let Some(picker) = weak.upgrade() else {
                return;
            };
            let closing = picker.shown.borrow().clone();
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(picker) = weak.upgrade()
                    && closing.is_some()
                    && *picker.shown.borrow() == closing
                {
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
            if picker.shown.borrow().is_some() {
                picker.close();
                return;
            }
            let weak = Rc::downgrade(&picker);
            glib::spawn_future_local(async move {
                let connector = session::pointer_output().await.ok();
                if let Some(picker) = weak.upgrade() {
                    picker.show(connector.as_deref());
                }
            });
        });
        application.add_action(&action);
        picker
    }

    fn show(self: &Rc<Self>, connector: Option<&str>) {
        self.close();
        let weak = Rc::downgrade(self);
        self.shell.overlays.opening(ACTION, move || {
            if let Some(picker) = weak.upgrade() {
                picker.close();
            }
        });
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
        let layer = gtk::Window::builder()
            .application(&self.application)
            .title("Emoji")
            .css_classes(["emoji-picker"])
            .build();
        layer.init_layer_shell();
        layer.set_namespace(Some("emoji-picker"));
        layer.set_layer(Layer::Overlay);
        layer.set_monitor(Some(&monitor));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            layer.set_anchor(edge, true);
        }
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_mode(KeyboardMode::Exclusive);
        let under = gtk::Box::new(gtk::Orientation::Vertical, 0);
        layer.set_child(Some(&under));

        let chooser = &self.chooser;
        chooser.set_parent(&under);
        let area = monitor.geometry();
        chooser.set_pointing_to(Some(&gdk::Rectangle::new(
            area.width() / 2,
            (area.height() / 2 - HEIGHT / 2).max(0),
            1,
            1,
        )));
        self.shown.replace(Some(layer.clone()));
        layer.present();
        // Popped up in a layer not sized yet, it would stay in its corner.
        if let Some(surface) = layer.surface() {
            let (weak, handler) = (Rc::downgrade(self), Rc::new(RefCell::new(None)));
            let once = Rc::clone(&handler);
            let id = surface.connect_layout(move |surface, width, _| {
                if width <= 0 {
                    return;
                }
                if let Some(id) = once.take() {
                    surface.disconnect(id);
                }
                if let Some(picker) = weak.upgrade() {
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
        if let Some(layer) = self.shown.take() {
            self.shell.overlays.closed(ACTION);
            self.chooser.popdown();
            self.chooser.unparent();
            layer.destroy();
        }
    }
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
