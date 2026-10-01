//! The clipboard history: the text copied since the shell started, newest
//! first, kept in memory only and without what password managers copy. It
//! is shown in a card at the pointer, where Enter or a click puts an entry
//! back on the clipboard, Delete forgets it, and Escape or a click anywhere
//! else closes it.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::{
    Shell,
    motion::{self, Unfold},
    overlays, session,
    wayland::Change,
};
use meridian_glass::{Corners, Tier};

const ACTION: &str = "clipboard-history";
const STYLE: &str = include_str!("clipboard_history.css");
const KEPT: usize = 25;
const WIDTH: i32 = 480;
const LIST_HEIGHT: i32 = 420;
const EDGE: i32 = 12;
const SHOWN_CHARS: usize = 300;

pub struct ClipboardHistory {
    shell: Rc<Shell>,
    entries: RefCell<VecDeque<String>>,
    window: gtk::Window,
    card: gtk::Box,
    list: gtk::ListBox,
    empty: gtk::Label,
    unfold: Unfold,
    closing: Rc<Cell<bool>>,
}

impl ClipboardHistory {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = gtk::Window::builder()
            .application(application)
            .title("Clipboard History")
            .css_classes(["clipboard-history"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("clipboard-history"));
        window.set_layer(Layer::Overlay);
        // All of the display, so that a click anywhere but on the card
        // closes it.
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        let title = gtk::Label::builder()
            .label("Clipboard")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["clipboard-history-title"])
            .build();
        let clear = gtk::Button::builder()
            .label("Clear All")
            .focusable(false)
            .css_classes(["clipboard-history-clear"])
            .build();
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        header.append(&title);
        header.append(&clear);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Browse)
            .css_classes(["clipboard-history-list"])
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(LIST_HEIGHT)
            .child(&list)
            .build();
        let empty = gtk::Label::builder()
            .label("Nothing copied yet")
            .css_classes(["clipboard-history-empty"])
            .build();
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["clipboard-history-card"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .width_request(WIDTH)
            .build();
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
        inside.append(&header);
        inside.append(&scrolled);
        inside.append(&empty);
        card.append(&inside);
        window.set_child(Some(&card));
        let unfold = Unfold::new(&card, &inside);
        unfold.set(false);

        let history = Rc::new(Self {
            shell: Rc::clone(shell),
            entries: RefCell::default(),
            unfold,
            closing: Rc::default(),
            window,
            card,
            list,
            empty,
        });
        shell
            .glass
            .make(&history.card, Corners::Radius(24), Tier::Card);
        shell.glass.make(&clear, Corners::Radius(10), Tier::Inset);
        history.connect(&clear);
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&history);
        action.connect_activate(move |_, _| {
            if let Some(history) = weak.upgrade() {
                history.toggle();
            }
        });
        application.add_action(&action);
        history
    }

    fn connect(self: &Rc<Self>, clear: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.shell.wayland.connect_changed(move |change| {
            if change == Change::Copied
                && let Some(history) = weak.upgrade()
            {
                history.read_copied();
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(history) = weak.upgrade() {
                history.copy_again(row.index());
            }
        });
        let weak = Rc::downgrade(self);
        clear.connect_clicked(move |_| {
            if let Some(history) = weak.upgrade() {
                history.entries.borrow_mut().clear();
                history.show_entries();
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(history) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Escape => history.close(),
                gdk::Key::Delete | gdk::Key::KP_Delete => history.forget_focused(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);

        let outside = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        outside.connect_pressed(move |_, _, x, y| {
            let Some(history) = weak.upgrade() else {
                return;
            };
            let inside = history
                .card
                .compute_bounds(&history.window)
                .is_some_and(|card| {
                    card.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
                });
            if !inside {
                history.close();
            }
        });
        self.window.add_controller(outside);
    }

    fn read_copied(self: &Rc<Self>) {
        let Some(reading) = self.shell.wayland.take_copied() else {
            return;
        };
        let weak: Weak<Self> = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(text) = reading.await.filter(|text| !text.trim().is_empty()) else {
                return;
            };
            if let Some(history) = weak.upgrade() {
                history.keep(text);
            }
        });
    }

    fn keep(&self, text: String) {
        let mut entries = self.entries.borrow_mut();
        entries.retain(|kept| *kept != text);
        entries.push_front(text);
        entries.truncate(KEPT);
        drop(entries);
        if self.window.is_visible() {
            self.show_entries();
        }
    }

    fn copy_again(&self, index: i32) {
        let text = usize::try_from(index)
            .ok()
            .and_then(|index| self.entries.borrow().get(index).cloned());
        if let Some(text) = text {
            self.shell.wayland.copy(&text);
        }
        self.close();
    }

    fn forget_focused(&self) {
        let Some(row) = gtk::prelude::RootExt::focus(&self.window)
            .and_then(|focus| focus.ancestor(gtk::ListBoxRow::static_type()))
            .and_downcast::<gtk::ListBoxRow>()
        else {
            return;
        };
        let index = row.index();
        if let Ok(at) = usize::try_from(index) {
            self.entries.borrow_mut().remove(at);
        }
        self.show_entries();
        let next = self
            .list
            .row_at_index(index)
            .or_else(|| self.list.row_at_index(index - 1));
        if let Some(next) = next {
            next.grab_focus();
        }
    }

    fn show_entries(&self) {
        self.list.remove_all();
        for text in self.entries.borrow().iter() {
            let shown: String = text.trim().chars().take(SHOWN_CHARS).collect();
            let label = gtk::Label::builder()
                .label(shown)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            self.list.append(&label);
        }
        let empty = self.entries.borrow().is_empty();
        self.list.set_visible(!empty);
        self.empty.set_visible(empty);
    }

    fn shown(&self) -> bool {
        self.window.is_visible() && !self.closing.get()
    }

    fn toggle(self: &Rc<Self>) {
        if self.shown() {
            self.close();
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (connector, at) = session::pointer_place()
                .await
                .map_or((None, None), |(connector, at)| (Some(connector), at));
            if let Some(history) = weak.upgrade() {
                history.open(connector.as_deref(), at);
            }
        });
    }

    fn open(self: &Rc<Self>, connector: Option<&str>, at: Option<(i32, i32)>) {
        self.unfold.stop();
        self.closing.set(false);
        let weak = Rc::downgrade(self);
        self.shell.overlays.opening(ACTION, move || {
            if let Some(history) = weak.upgrade() {
                history.close();
            }
        });
        let monitor = gdk::Display::default().and_then(|display| {
            display
                .monitors()
                .iter::<gdk::Monitor>()
                .flatten()
                .find(|monitor| monitor.connector().as_deref() == connector)
        });
        self.window.set_monitor(monitor.as_ref());
        self.show_entries();
        self.place_card(monitor.as_ref(), at);
        self.window.present();
        overlays::hold(&self.window);
        if let Some(first) = self.list.row_at_index(0) {
            first.grab_focus();
        }
        self.unfold.set(true);
    }

    fn place_card(&self, monitor: Option<&gdk::Monitor>, at: Option<(i32, i32)>) {
        let (Some(monitor), Some((x, y))) = (monitor, at) else {
            self.card.set_halign(gtk::Align::Center);
            self.card.set_valign(gtk::Align::Center);
            self.card.set_margin_start(0);
            self.card.set_margin_end(0);
            self.card.set_margin_top(0);
            self.card.set_margin_bottom(0);
            return;
        };
        let area = monitor.geometry();
        let height = self.card.measure(gtk::Orientation::Vertical, WIDTH).1;
        let leftward = x + WIDTH > area.width() - EDGE && x - WIDTH >= EDGE;
        let upward = y + height > area.height() - EDGE && y - height >= EDGE;
        // Where neither corner fits, as on a display too small for it, as
        // near as it is all on the display.
        let (start, end) = if leftward {
            (0, area.width() - x)
        } else {
            (x.min(area.width() - WIDTH - EDGE).max(EDGE), 0)
        };
        let (top, bottom) = if upward {
            (0, area.height() - y)
        } else {
            (y.min(area.height() - height - EDGE).max(EDGE), 0)
        };
        let align = |end| {
            if end {
                gtk::Align::End
            } else {
                gtk::Align::Start
            }
        };
        self.card.set_halign(align(leftward));
        self.card.set_valign(align(upward));
        self.card.set_margin_start(start);
        self.card.set_margin_end(end);
        self.card.set_margin_top(top);
        self.card.set_margin_bottom(bottom);
    }

    fn close(&self) {
        if !self.shown() {
            return;
        }
        self.shell.overlays.closed(ACTION);
        overlays::let_through(&self.window);
        self.closing.set(true);
        let (window, closing) = (self.window.clone(), Rc::clone(&self.closing));
        self.unfold.to(false, move || {
            closing.set(false);
            window.set_visible(false);
        });
    }
}
