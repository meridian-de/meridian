//! How the lock screen and the login screen look: the frosted wallpaper or
//! the backdrop, the clock, and the password with a line for what is going
//! on under it.

use adw::prelude::*;

// The backdrop is for a session without a wallpaper picture. The picture is
// drawn larger than the window so that its blurred edges, faded to nothing,
// fall outside.
const STYLE: &str = "
window.lock-screen {
    background: radial-gradient(circle at 50% 35%, #3d3846, #1e1e24 70%);
    color: white;
}
.lock-wallpaper {
    filter: blur(48px) brightness(0.72) saturate(1.3);
    transform: scale(1.1);
    opacity: 0;
    transition: opacity 400ms ease;
}
.lock-wallpaper.loaded {
    opacity: 1;
}
.lock-top {
    margin-top: 72px;
}
.lock-bottom {
    margin-bottom: 56px;
}
.lock-clock {
    font-size: 96px;
    font-weight: 300;
    font-feature-settings: \"tnum\";
    text-shadow: 0 2px 12px alpha(black, 0.25);
}
.lock-date {
    font-size: 20px;
    font-weight: 500;
    text-shadow: 0 1px 6px alpha(black, 0.3);
}
.lock-entry {
    min-width: 280px;
    min-height: 40px;
    padding: 0 14px;
    border-radius: 99px;
    background: alpha(white, 0.14);
    box-shadow: inset 0 1px alpha(white, 0.2), 0 4px 16px alpha(black, 0.18);
}
.lock-entry:focus-within {
    background: alpha(white, 0.2);
}
.lock-media, .lock-notifications {
    margin-top: 24px;
    padding: 10px 12px;
    min-width: 320px;
    border-radius: 18px;
    background: alpha(white, 0.12);
    box-shadow: inset 0 1px alpha(white, 0.18), 0 8px 24px alpha(black, 0.16);
}
.lock-curtain {
    background: black;
    opacity: 0;
    transition: opacity 450ms ease-in-out;
}
.lock-curtain.drawn {
    opacity: 1;
}
.lock-menu {
    padding: 6px;
    border-radius: 18px;
    background: alpha(white, 0.12);
    box-shadow: inset 0 1px alpha(white, 0.18), 0 8px 24px alpha(black, 0.16);
}
.lock-menu button, .lock-menu checkbutton {
    border-radius: 12px;
    padding: 6px 12px;
}
.lock-media .cover {
    border-radius: 8px;
}
";

/// Styles every window of the display as the lock screen is.
pub fn add_style() {
    let style = gtk::CssProvider::new();
    style.load_from_string(STYLE);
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
    entry.set_property("placeholder-text", "Password");
    entry.add_css_class("lock-entry");
    entry.set_halign(gtk::Align::Center);
    if let Some(text) = entry.delegate().and_downcast::<gtk::Text>() {
        text.set_buffer(buffer);
    }
    entry
}

/// The line under the password: a hint, the spinner while it is checked,
/// or what went wrong. It is always there, so the prompt does not jump when
/// any of them shows up.
pub struct Feedback {
    pub stack: gtk::Stack,
    pub hint: gtk::Label,
    pub spinner: adw::Spinner,
    pub status: gtk::Label,
}

impl Feedback {
    pub fn new(hint: &str) -> Self {
        let stack = gtk::Stack::new();
        stack.set_size_request(-1, 32);
        stack.set_margin_top(6);
        let hint = label(hint, "dim-label");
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
        }
    }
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
