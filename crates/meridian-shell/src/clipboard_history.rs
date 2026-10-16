//! The clipboard history: the text copied since the shell started, newest
//! first, kept in memory only and without what password managers copy. It
//! is shown in a card at the pointer, where Enter or a click puts an entry
//! back on the clipboard, Delete forgets it, and Escape or a click anywhere
//! else closes it. An entry that is a color has a dot of it. With the
//! history turned off nothing copied is read, and what was kept goes.
//!
//! The on-screen keyboard reads it over D-Bus, `Entries` newest first and
//! `Changed` as they change, for a page of its own; none while the session
//! is locked, as the keyboard shows over the lock screen too.

mod color;

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::LayerShell;

use crate::{
    Shell,
    motion::{self, Unfold},
    overlays, picker, session, swatch,
    wayland::Change,
};
use meridian_glass::{Corners, Tier};
use meridian_i18n::gettext;

const ACTION: &str = "clipboard-history";
const BEHAVIOUR: &str = "org.meridian.behaviour";
const KEY: &str = "clipboard-history";
const STYLE: &str = include_str!("clipboard_history.css");
const KEPT: usize = 25;
const WIDTH: i32 = 480;
const LIST_HEIGHT: i32 = 420;
const SHOWN_CHARS: usize = 300;
const PATH: &str = "/org/meridian/Shell/ClipboardHistory";
const INTERFACE: &str = "org.meridian.ClipboardHistory";
const INTROSPECTION: &str = r#"<node>
  <interface name="org.meridian.ClipboardHistory">
    <method name="Entries"><arg type="as" direction="out"/></method>
    <method name="Clear"/>
    <signal name="Changed"/>
  </interface>
</node>"#;

pub struct ClipboardHistory {
    shell: Rc<Shell>,
    entries: RefCell<VecDeque<String>>,
    window: gtk::Window,
    card: gtk::Box,
    list: gtk::ListBox,
    empty: gtk::Label,
    unfold: Unfold,
    closing: Rc<Cell<bool>>,
    locked: Cell<bool>,
    heard_lock: RefCell<Option<glib::JoinHandle<()>>>,
    settings: Option<gio::Settings>,
    served: RefCell<Option<(gio::DBusConnection, gio::RegistrationId)>>,
}

impl ClipboardHistory {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = picker::layer(
            application,
            &gettext("Clipboard History"),
            "clipboard-history",
        );

        let title = gtk::Label::builder()
            .label(gettext("Clipboard"))
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["clipboard-history-title"])
            .build();
        let clear = gtk::Button::builder()
            .label(gettext("Clear All"))
            .focusable(false)
            .css_classes(["clipboard-history-clear"])
            .build();
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        header.append(&title);
        header.append(&clear);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Browse)
            .css_classes(["picker-list"])
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(LIST_HEIGHT)
            .child(&list)
            .build();
        let empty = gtk::Label::builder()
            .label(gettext("Nothing copied yet"))
            .css_classes(["clipboard-history-empty"])
            .build();
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["picker-card"])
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
            locked: Cell::new(false),
            heard_lock: RefCell::default(),
            settings: motion::settings_if_installed(BEHAVIOUR)
                .filter(|settings| motion::has_key(settings, KEY)),
            served: RefCell::default(),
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
        history.follow_setting(&action);
        history.serve(application);
        history
    }

    fn on(&self) -> bool {
        self.settings
            .as_ref()
            .is_none_or(|settings| settings.boolean(KEY))
    }

    fn follow_setting(self: &Rc<Self>, action: &gio::SimpleAction) {
        let Some(settings) = &self.settings else {
            return;
        };
        action.set_enabled(self.on());
        let (weak, action) = (Rc::downgrade(self), action.clone());
        settings.connect_changed(Some(KEY), move |_, _| {
            let Some(history) = weak.upgrade() else {
                return;
            };
            let on = history.on();
            action.set_enabled(on);
            if !on {
                history.close();
                history.clear();
            }
        });
    }

    fn serve(self: &Rc<Self>, application: &adw::Application) {
        let weak = Rc::downgrade(self);
        let heard = session::follow_meridian(&["lock"], move |event| {
            if event["event"] == "lock"
                && let Some(history) = weak.upgrade()
            {
                history.locked.set(event["locked"] == true);
                history.tell_changed();
            }
        });
        self.heard_lock.replace(Some(heard));
        let Some(connection) = application.dbus_connection() else {
            return;
        };
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION).expect("the history's interface");
        let weak = Rc::downgrade(self);
        let served = connection
            .register_object(
                PATH,
                &node
                    .lookup_interface(INTERFACE)
                    .expect("the history's interface"),
            )
            .method_call(move |_, _, _, _, method, _, invocation| {
                let Some(history) = weak.upgrade() else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.Failed",
                        "the shell is going",
                    );
                    return;
                };
                match method {
                    "Entries" => {
                        let entries: Vec<String> = if history.locked.get() {
                            Vec::new()
                        } else {
                            history.entries.borrow().iter().cloned().collect()
                        };
                        invocation.return_value(Some(&(entries,).to_variant()));
                    }
                    "Clear" => {
                        if !history.locked.get() {
                            history.clear();
                        }
                        invocation.return_value(None);
                    }
                    _ => invocation
                        .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
                }
            })
            .build();
        match served {
            Ok(registration) => {
                self.served.replace(Some((connection, registration)));
            }
            Err(error) => tracing::warn!("the clipboard history cannot be served: {error}"),
        }
    }

    fn tell_changed(&self) {
        if let Some((connection, _)) = &*self.served.borrow()
            && let Err(error) = connection.emit_signal(None, PATH, INTERFACE, "Changed", None)
        {
            tracing::warn!("the clipboard history's change was not told: {error}");
        }
    }

    fn clear(&self) {
        self.entries.borrow_mut().clear();
        self.show_entries();
        self.tell_changed();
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
                history.clear();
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

        let weak = Rc::downgrade(self);
        picker::close_outside(&self.window, &self.card, move || {
            if let Some(history) = weak.upgrade() {
                history.close();
            }
        });
    }

    fn read_copied(self: &Rc<Self>) {
        if !self.on() {
            return;
        }
        let Some(reading) = self.shell.wayland.take_copied() else {
            return;
        };
        let weak: Weak<Self> = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(text) = reading.await.filter(|text| !text.trim().is_empty()) else {
                return;
            };
            if let Some(history) = weak.upgrade()
                && history.on()
            {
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
        self.tell_changed();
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
        self.tell_changed();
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
                .hexpand(true)
                .build();
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.append(&label);
            if let Some(shade) = color::parse(text) {
                let dot = swatch::new(f32::MAX, move || shade);
                dot.set_css_classes(&["clipboard-history-color"]);
                dot.set_valign(gtk::Align::Center);
                row.append(&dot);
            }
            self.list.append(&row);
            picker::glaze_row(&row);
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
        let monitor = picker::monitor_named(connector);
        self.window.set_monitor(monitor.as_ref());
        self.show_entries();
        picker::put_corner_at(&self.card, monitor.as_ref(), at);
        self.window.present();
        overlays::hold(&self.window);
        if let Some(first) = self.list.row_at_index(0) {
            first.grab_focus();
        }
        self.unfold.set(true);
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
