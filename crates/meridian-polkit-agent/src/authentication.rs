//! One request from polkitd to prove who is at the keyboard, in a window of
//! its own. polkitd gets exactly one answer: the password was accepted, the
//! user gave up, or polkitd withdrew the request itself.

use std::{
    cell::{Cell, RefCell},
    f64::consts::TAU,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gio::DBusMethodInvocation;
use gtk::{Justification, Orientation, gdk};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use nix::unistd::{Uid, User};

use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::{gettext, gettext_f};
use meridian_motion::Spring;

use crate::helper::{Helper, Said};

const CARD_RADIUS: i32 = 28;
const LIST_RADIUS: i32 = 12;
const CANCELLED: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";
const FAILED: &str = "org.freedesktop.PolicyKit1.Error.Failed";

/// Why a request ended unanswered: the D-Bus error polkitd is told, and
/// what with.
pub struct Refusal {
    name: &'static str,
    message: &'static str,
}

impl Refusal {
    pub const WITHDRAWN: Self = Self {
        name: CANCELLED,
        message: "polkitd withdrew the request",
    };
    pub const EXITING: Self = Self {
        name: CANCELLED,
        message: "the authentication agent is exiting",
    };
    const DISMISSED: Self = Self {
        name: CANCELLED,
        message: "the user dismissed the authentication",
    };
    const UNASKED: Self = Self {
        name: FAILED,
        message: "authentication failed before asking anything",
    };
    const NO_HELPER: Self = Self {
        name: FAILED,
        message: "polkit's helper could not be started",
    };
}

pub struct Authentication {
    message: String,
    cookie: String,
    users: Vec<u32>,
    invocation: RefCell<Option<DBusMethodInvocation>>,
    on_done: Box<dyn Fn()>,
    begun: Cell<bool>,
    helper: RefCell<Option<Helper>>,
    asked: Cell<bool>,
    window: RefCell<Option<Window>>,
}

struct Window {
    window: gtk::Window,
    dim: adw::Bin,
    coming: adw::SpringAnimation,
    card: gtk::Box,
    users: Option<adw::ComboRow>,
    password: adw::PasswordEntryRow,
    status: gtk::Label,
    authenticate: gtk::Button,
}

impl Authentication {
    /// `invocation` is the call to answer, `on_done` is called once it is.
    pub fn new(
        message: String,
        cookie: String,
        users: Vec<u32>,
        invocation: DBusMethodInvocation,
        on_done: impl Fn() + 'static,
    ) -> Rc<Self> {
        Rc::new(Self {
            message,
            cookie,
            users,
            invocation: RefCell::new(Some(invocation)),
            on_done: Box::new(on_done),
            begun: Cell::default(),
            helper: RefCell::default(),
            asked: Cell::default(),
            window: RefCell::default(),
        })
    }

    pub fn cookie(&self) -> &str {
        &self.cookie
    }

    pub fn is_begun(&self) -> bool {
        self.begun.get()
    }

    pub fn is_done(&self) -> bool {
        self.invocation.borrow().is_none()
    }

    /// Puts the window up and starts asking.
    pub fn begin(self: &Rc<Self>) {
        self.begun.set(true);
        if self.is_done() {
            return;
        }
        self.window.replace(Some(self.build_window()));
        self.converse();
    }

    pub fn refuse(&self, refusal: &Refusal) {
        self.finish(Err(refusal));
    }

    fn finish(&self, result: Result<(), &Refusal>) {
        let Some(invocation) = self.invocation.take() else {
            return;
        };
        self.helper.replace(None);
        if let Some(window) = self.window.take() {
            window.leave();
        }
        match result {
            Ok(()) => invocation.return_value(None),
            Err(refusal) => invocation.return_dbus_error(refusal.name, refusal.message),
        }
        (self.on_done)();
    }

    fn build_window(self: &Rc<Self>) -> Window {
        let content = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(12)
            .css_classes(["authentication-card"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        content.append(&label(&title(), "title-2"));
        content.append(&label(&self.message, "body"));

        let rows = adw::PreferencesGroup::builder().margin_top(12).build();
        let users = self.add_users(&content, &rows);
        let password = adw::PasswordEntryRow::builder()
            .title(gettext("Password"))
            .activates_default(true)
            .sensitive(false)
            .build();
        rows.add(&password);
        content.append(&rows);

        let status = label("", "body");
        status.set_visible(false);
        content.append(&status);

        let buttons = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(12)
            .homogeneous(true)
            .margin_top(12)
            .build();
        let cancel = gtk::Button::with_label(&gettext("Cancel"));
        let authenticate = gtk::Button::builder()
            .label(gettext("Authenticate"))
            .css_classes(["suggested-action"])
            .sensitive(false)
            .build();
        buttons.append(&cancel);
        buttons.append(&authenticate);
        content.append(&buttons);

        let dim = adw::Bin::builder()
            .css_classes(["authentication-dim"])
            .child(&content)
            .opacity(0.0)
            .build();
        let window = over_everything(&dim, &authenticate);
        let glass = Glass::shared();
        glass.make(&content, Corners::Radius(CARD_RADIUS), Tier::Dialog);
        for button in [&cancel, &authenticate] {
            glass.make(button, Corners::Pill, Tier::Inset);
        }
        // The rows' list, which the group keeps to itself.
        let mut within = vec![rows.clone().upcast::<gtk::Widget>()];
        while let Some(part) = within.pop() {
            if part.has_css_class("boxed-list") {
                glass.make(&part, Corners::Radius(LIST_RADIUS), Tier::Inset);
            }
            within.extend(std::iter::successors(
                part.first_child(),
                gtk::Widget::next_sibling,
            ));
        }

        let weak = Rc::downgrade(self);
        authenticate.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.submit();
            }
        });
        let weak = Rc::downgrade(self);
        cancel.connect_clicked(move |_| dismiss(&weak));
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            dismiss(&weak);
            glib::Propagation::Stop
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            dismiss(&weak);
            glib::Propagation::Stop
        });
        window.add_controller(keys);
        window.present();
        let coming = fading(&dim, 1.0);
        coming.play();
        Window {
            window,
            dim,
            coming,
            card: content,
            users,
            password,
            status,
            authenticate,
        }
    }

    fn add_users(
        self: &Rc<Self>,
        content: &gtk::Box,
        rows: &adw::PreferencesGroup,
    ) -> Option<adw::ComboRow> {
        if let [user] = self.users[..] {
            let name = display_name(user);
            let avatar = adw::Avatar::builder()
                .size(64)
                .text(&name)
                .show_initials(true)
                .margin_top(12)
                .build();
            content.append(&avatar);
            content.append(&label(&name, "heading"));
            return None;
        }
        let names: Vec<String> = self.users.iter().copied().map(display_name).collect();
        let current = nix::unistd::getuid().as_raw();
        let row = adw::ComboRow::builder()
            .title(gettext("Authenticate As"))
            .model(&gtk::StringList::new(
                &names.iter().map(String::as_str).collect::<Vec<_>>(),
            ))
            .selected(
                self.users
                    .iter()
                    .position(|&user| user == current)
                    .unwrap_or(0) as u32,
            )
            .build();
        let weak = Rc::downgrade(self);
        row.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                // A password typed so far belongs to the other account;
                // start over for this one.
                this.helper.replace(None);
                if let Some(window) = &*this.window.borrow() {
                    window.status.set_visible(false);
                }
                this.converse();
            }
        });
        rows.add(&row);
        Some(row)
    }

    fn selected_user(&self) -> u32 {
        let selected = self
            .window
            .borrow()
            .as_ref()
            .and_then(|window| window.users.as_ref())
            .map_or(0, |row| row.selected() as usize);
        self.users.get(selected).copied().unwrap_or(self.users[0])
    }

    fn converse(self: &Rc<Self>) {
        self.asked.set(false);
        let user = self.selected_user();
        let name = User::from_uid(Uid::from_raw(user))
            .ok()
            .flatten()
            .map_or_else(|| user.to_string(), |user| user.name);
        let weak = Rc::downgrade(self);
        match Helper::start(&name, &self.cookie, move |said| {
            if let Some(this) = weak.upgrade() {
                this.heard(said);
            }
        }) {
            Ok(helper) => {
                self.helper.replace(Some(helper));
            }
            Err(error) => {
                tracing::warn!("{error}");
                self.finish(Err(&Refusal::NO_HELPER));
            }
        }
    }

    fn heard(self: &Rc<Self>, said: Said) {
        match said {
            Said::Prompt { text, .. } => {
                self.asked.set(true);
                if let Some(window) = &*self.window.borrow() {
                    window.password.set_title(&row_title(&text));
                    window.password.set_sensitive(true);
                    window.authenticate.set_sensitive(true);
                    window.password.grab_focus();
                }
            }
            Said::Error(text) => self.show_status(&text, true),
            Said::Info(text) => self.show_status(&text, false),
            Said::Done(true) => self.finish(Ok(())),
            Said::Done(false) => {
                self.helper.replace(None);
                // Asking again would only fail the same way, and without a
                // prompt the user has nothing to change.
                if !self.asked.get() {
                    self.finish(Err(&Refusal::UNASKED));
                    return;
                }
                let shown = self
                    .window
                    .borrow()
                    .as_ref()
                    .is_some_and(|window| window.status.is_visible());
                if !shown {
                    self.show_status(&gettext("Sorry, that didn’t work. Please try again."), true);
                }
                if let Some(window) = &*self.window.borrow() {
                    window.card.add_css_class("refused");
                }
                self.converse();
            }
        }
    }

    fn show_status(&self, text: &str, error: bool) {
        if let Some(window) = &*self.window.borrow() {
            window.status.set_text(text);
            if error {
                window.status.add_css_class("error");
            } else {
                window.status.remove_css_class("error");
            }
            window.status.set_visible(true);
        }
    }

    fn submit(&self) {
        let window = self.window.borrow();
        let (Some(window), Some(helper)) = (&*window, &*self.helper.borrow()) else {
            return;
        };
        if !window.authenticate.is_sensitive() {
            return;
        }
        // The entry is made insensitive while PAM checks the password;
        // losing sensitivity with the focus still in it leaves GtkText
        // without the focus-out it expects.
        gtk::prelude::GtkWindowExt::set_focus(&window.window, None::<&gtk::Widget>);
        window.password.set_sensitive(false);
        window.authenticate.set_sensitive(false);
        window.status.set_visible(false);
        window.card.remove_css_class("refused");
        helper.answer(&window.password.text());
        window.password.set_text("");
    }
}

impl Window {
    fn leave(self) {
        self.window.set_keyboard_mode(KeyboardMode::None);
        if let Some(surface) = self.window.surface() {
            surface.set_input_region(Some(&gtk::cairo::Region::create()));
        }
        self.coming.pause();
        let going = fading(&self.dim, 0.0);
        going.set_initial_velocity(self.coming.velocity());
        going.connect_done(move |_| self.window.destroy());
        going.play();
    }
}

fn over_everything(dim: &adw::Bin, authenticate: &gtk::Button) -> gtk::Window {
    let window = gtk::Window::builder()
        .title(title())
        .css_classes(["authentication"])
        .child(dim)
        .default_widget(authenticate)
        .build();
    window.init_layer_shell();
    window.set_namespace(Some("authentication"));
    window.set_layer(Layer::Overlay);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::Exclusive);
    window
}

fn fading(dim: &adw::Bin, opacity: f64) -> adw::SpringAnimation {
    let response = Spring::SWIFT.at_speed(speed()).response;
    adw::SpringAnimation::builder()
        .widget(dim)
        .target(&adw::PropertyAnimationTarget::new(dim, "opacity"))
        .value_from(dim.opacity())
        .value_to(opacity)
        .spring_params(&adw::SpringParams::new(1.0, 1.0, (TAU / response).powi(2)))
        .build()
}

fn speed() -> f64 {
    const APPEARANCE: &str = "org.meridian.appearance";
    gio::SettingsSchemaSource::default()
        .and_then(|schemas| schemas.lookup(APPEARANCE, true))
        .filter(|schema| schema.has_key("animation-speed"))
        .map_or(1.0, |_| {
            gio::Settings::new(APPEARANCE).double("animation-speed")
        })
}

fn dismiss(authentication: &Weak<Authentication>) {
    if let Some(authentication) = authentication.upgrade() {
        authentication.finish(Err(&Refusal::DISMISSED));
    }
}

fn label(text: &str, style: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .max_width_chars(36)
        .justify(Justification::Center)
        .css_classes([style])
        .build()
}

fn display_name(uid: u32) -> String {
    let Ok(Some(user)) = User::from_uid(Uid::from_raw(uid)) else {
        // Translators: an account that has no name, by its number.
        return gettext_f("uid {uid}", &[("uid", &uid.to_string())]);
    };
    let gecos = user.gecos.to_string_lossy();
    let full = gecos.split(',').next().unwrap_or_default();
    if full.is_empty() {
        user.name
    } else {
        full.to_owned()
    }
}

fn row_title(prompt: &str) -> String {
    let title = prompt.trim_end_matches([' ', ':']);
    if title.is_empty() {
        gettext("Password")
    } else {
        title.to_owned()
    }
}

fn title() -> String {
    gettext("Authentication Required")
}

#[cfg(test)]
mod tests {
    use super::row_title;

    #[test]
    fn prompts_lose_their_terminal_punctuation() {
        assert_eq!(row_title("Password: "), "Password");
        assert_eq!(row_title("PIN for token:"), "PIN for token");
        assert_eq!(row_title(": "), "Password");
    }
}
