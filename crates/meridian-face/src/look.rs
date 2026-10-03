//! How the lock screen and the login screen look: the frosted wallpaper or
//! the backdrop, the clock, and the password with a line for what is going
//! on under it.

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use meridian_i18n::gettext;

const STYLE: &str = include_str!("look.css");

/// Styles every window of the display as the lock screen is.
pub fn add_style() {
    let style = gtk::CssProvider::new();
    style.load_from_string(STYLE);
    // A provider made by hand does not know by itself that less motion is
    // asked for.
    if let Some(settings) = gtk::Settings::default() {
        let reduced = |settings: &gtk::Settings, style: &gtk::CssProvider| {
            style.set_prefers_reduced_motion(settings.gtk_interface_reduced_motion());
        };
        reduced(&settings, &style);
        let style = style.clone();
        settings.connect_gtk_interface_reduced_motion_notify(move |settings| {
            reduced(settings, &style);
        });
    }
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &style,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// The time and the date now, the clock as `interface` says, where it is
/// installed.
pub fn time_and_date(interface: Option<&gio::Settings>) -> Option<(String, String)> {
    let now = glib::DateTime::now_local().ok()?;
    let twelve_hour = interface.is_some_and(|interface| interface.string("clock-format") == "12h");
    let time = now
        .format(if twelve_hour { "%-l:%M %p" } else { "%H:%M" })
        .unwrap_or_default();
    let date = now.format("%A, %B %-d").unwrap_or_default();
    Some((time.into(), date.into()))
}

/// The password field, editing `buffer`: every monitor edits the same
/// text, whichever of them has the keyboard.
pub fn password_entry(buffer: &gtk::PasswordEntryBuffer) -> gtk::PasswordEntry {
    let entry = gtk::PasswordEntry::new();
    entry.set_show_peek_icon(true);
    entry.set_property("placeholder-text", gettext("Password"));
    entry.add_css_class("lock-entry");
    entry.set_halign(gtk::Align::Center);
    if let Some(text) = entry.delegate().and_downcast::<gtk::Text>() {
        text.set_buffer(buffer);
    }
    entry
}

/// Shakes the password field, or lets it be shaken again: what it was given
/// was refused.
pub fn refuse(entry: &gtk::PasswordEntry, refused: bool) {
    if refused {
        entry.add_css_class("refused");
    } else {
        entry.remove_css_class("refused");
    }
}

/// The line under the password: a hint, the spinner while it is checked,
/// or what went wrong. It is always there, so the prompt does not jump when
/// any of them shows up. Caps Lock on takes the hint's place.
pub struct Feedback {
    pub stack: gtk::Stack,
    pub hint: gtk::Label,
    pub spinner: adw::Spinner,
    pub status: gtk::Label,
    said: RefCell<String>,
    caps_lock: Cell<bool>,
}

impl Feedback {
    pub(crate) fn new() -> Self {
        let stack = gtk::Stack::new();
        stack.set_size_request(-1, 32);
        stack.set_margin_top(6);
        let hint = label("", "dim-label");
        let spinner = adw::Spinner::new();
        let status = label("", "error");
        stack.add_child(&hint);
        stack.add_child(&spinner);
        stack.add_child(&status);
        Self {
            stack,
            hint,
            spinner,
            status,
            said: RefCell::default(),
            caps_lock: Cell::new(false),
        }
    }

    pub fn hint(&self, text: &str) {
        self.said.replace(text.to_owned());
        self.show_hint();
    }

    pub fn set_caps_lock(&self, on: bool) {
        if self.caps_lock.replace(on) != on {
            self.show_hint();
        }
    }

    fn show_hint(&self) {
        if self.caps_lock.get() {
            self.hint.set_text(&gettext("Caps Lock is on"));
        } else {
            self.hint.set_text(&self.said.borrow());
        }
    }
}

/// A person's picture, where there is one.
pub fn picture(path: &str) -> Option<gtk::gdk::Texture> {
    gtk::gdk::Texture::from_filename(path).ok()
}

pub fn column(style: &str) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .halign(gtk::Align::Center)
        .css_classes([style])
        .build()
}

pub fn label(text: &str, style: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_justify(gtk::Justification::Center);
    label.set_wrap(true);
    label.add_css_class(style);
    label
}
