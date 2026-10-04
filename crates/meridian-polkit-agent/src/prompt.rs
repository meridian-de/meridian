//! One client's prompts on the overlay: a password, or a yes, with what
//! the client says around it. The card stays up from one prompt to the
//! next, so a wrong password is asked again in place.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use adw::prelude::*;
use glib::Variant;
use gtk::{Orientation, gdk};

use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::gettext;
use meridian_keyring::sys::Locked;

use crate::overlay::{Overlay, label};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Password,
    Confirm,
}

pub enum Answer {
    Yes {
        password: Option<Locked>,
        choice: bool,
    },
    No,
    /// The third button, which only Meridian's keyring offers.
    Other,
}

/// What a client set on its prompt so far, by the names of the
/// prompter's protocol.
#[derive(Default)]
pub struct Properties(HashMap<String, Variant>);

/// Only Meridian's keyring sets it: a third button's label, answered
/// with "other".
pub const OTHER_LABEL: &str = "meridian-other-label";

impl Properties {
    pub fn update(&mut self, changed: HashMap<String, Variant>) {
        self.0.extend(changed);
    }

    fn text(&self, name: &str) -> String {
        self.0
            .get(name)
            .and_then(|value| value.str().map(str::to_owned))
            .unwrap_or_default()
    }

    fn flag(&self, name: &str) -> bool {
        self.0
            .get(name)
            .and_then(Variant::get::<bool>)
            .unwrap_or_default()
    }

    pub fn has_choice(&self) -> bool {
        !self.text("choice-label").is_empty()
    }
}

pub struct Dialog {
    overlay: RefCell<Option<Overlay>>,
    heading: gtk::Label,
    description: gtk::Label,
    warning: gtk::Label,
    rows: adw::PreferencesGroup,
    choices: adw::PreferencesGroup,
    password: adw::PasswordEntryRow,
    confirmation: adw::PasswordEntryRow,
    choice: adw::SwitchRow,
    cancel: gtk::Button,
    proceed: gtk::Button,
    other: gtk::Button,
    kind: Cell<Kind>,
    asked: Cell<u32>,
    on_answer: Box<dyn Fn(Answer)>,
    on_give_up: Box<dyn Fn()>,
}

impl Dialog {
    /// Made, not shown until asked; `on_answer` hears each answer, and
    /// `on_give_up` the user giving up on a client that answered keeps
    /// waiting for.
    pub fn new(on_answer: impl Fn(Answer) + 'static, on_give_up: impl Fn() + 'static) -> Rc<Self> {
        let card = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(12)
            .css_classes(["authentication-card"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let heading = label("", "title-2");
        let description = label("", "body");
        card.append(&heading);
        card.append(&description);
        let lists = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .build();
        let rows = adw::PreferencesGroup::new();
        let choices = adw::PreferencesGroup::new();
        let password = adw::PasswordEntryRow::builder()
            .title(gettext("Password"))
            .activates_default(true)
            .build();
        let confirmation = adw::PasswordEntryRow::builder()
            .title(gettext("Confirm Password"))
            .activates_default(true)
            .build();
        let choice = adw::SwitchRow::new();
        rows.add(&password);
        rows.add(&confirmation);
        choices.add(&choice);
        lists.append(&rows);
        lists.append(&choices);
        card.append(&lists);
        let warning = label("", "body");
        warning.add_css_class("error");
        card.append(&warning);
        let buttons = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(12)
            .homogeneous(true)
            .margin_top(12)
            .build();
        let cancel = gtk::Button::new();
        let other = gtk::Button::new();
        let proceed = gtk::Button::builder()
            .css_classes(["suggested-action"])
            .build();
        buttons.append(&cancel);
        buttons.append(&other);
        buttons.append(&proceed);
        card.append(&buttons);
        let overlay = Overlay::new(&gettext("Password Required"), card, &proceed);
        let glass = Glass::shared();
        for button in [&cancel, &other, &proceed] {
            glass.make(button, Corners::Pill, Tier::Inset);
        }
        glass.make_lists(&lists);
        let dialog = Rc::new(Self {
            overlay: RefCell::new(None),
            heading,
            description,
            warning,
            rows,
            choices,
            password,
            confirmation,
            choice,
            cancel,
            proceed,
            other,
            kind: Cell::new(Kind::Password),
            asked: Cell::default(),
            on_answer: Box::new(on_answer),
            on_give_up: Box::new(on_give_up),
        });
        dialog.connect(&overlay.window);
        dialog.overlay.replace(Some(overlay));
        dialog
    }

    fn connect(self: &Rc<Self>, window: &gtk::Window) {
        let weak = Rc::downgrade(self);
        self.proceed.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.proceed();
            }
        });
        let weak = Rc::downgrade(self);
        self.cancel.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.answer(Answer::No);
            }
        });
        let weak = Rc::downgrade(self);
        self.other.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.answer(Answer::Other);
            }
        });
        // With a new password, Enter in the first field goes on to the
        // second.
        let weak = Rc::downgrade(self);
        self.password.connect_entry_activated(move |_| {
            if let Some(dialog) = weak.upgrade()
                && dialog.confirmation.is_visible()
            {
                dialog.confirmation.grab_focus();
            }
        });
        for entry in [&self.password, &self.confirmation] {
            let weak = Rc::downgrade(self);
            entry.connect_changed(move |_| {
                if let Some(dialog) = weak.upgrade() {
                    dialog.update_proceed();
                }
            });
        }
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.dismiss();
            }
            glib::Propagation::Stop
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(dialog) = weak.upgrade() {
                dialog.dismiss();
            }
            glib::Propagation::Stop
        });
        window.add_controller(keys);
    }

    /// Asks `kind` as `properties` say, putting the card up the first time.
    pub fn ask(&self, kind: Kind, properties: &Properties) {
        self.kind.set(kind);
        let title = properties.text("title");
        let message = properties.text("message");
        self.heading
            .set_text(if message.is_empty() { &title } else { &message });
        let description = properties.text("description");
        self.description.set_text(&description);
        self.description.set_visible(!description.is_empty());
        let warning = properties.text("warning");
        self.warning.set_text(&warning);
        self.warning.set_visible(!warning.is_empty());
        let password = kind == Kind::Password;
        let new = password && properties.flag("password-new");
        self.password.set_visible(password);
        self.password.set_text("");
        self.confirmation.set_visible(new);
        self.confirmation.set_text("");
        self.password.set_activates_default(!new);
        let choice = properties.text("choice-label");
        self.choice.set_title(&choice);
        self.choice.set_visible(!choice.is_empty());
        self.choice.set_active(properties.flag("choice-chosen"));
        self.rows.set_visible(password);
        self.choices.set_visible(!choice.is_empty());
        let button = |text: String, fallback: &str| {
            if text.is_empty() {
                gettext(fallback)
            } else {
                text
            }
        };
        self.proceed
            .set_label(&button(properties.text("continue-label"), "Continue"));
        self.cancel
            .set_label(&button(properties.text("cancel-label"), "Cancel"));
        let other = properties.text(OTHER_LABEL);
        self.other.set_label(&other);
        self.other.set_visible(!other.is_empty());
        for widget in [
            self.password.upcast_ref::<gtk::Widget>(),
            self.confirmation.upcast_ref(),
            self.choice.upcast_ref(),
            self.cancel.upcast_ref(),
            self.other.upcast_ref(),
        ] {
            widget.set_sensitive(true);
        }
        self.update_proceed();
        let asked = self.asked.get();
        self.asked.set(asked + 1);
        if let Some(overlay) = &*self.overlay.borrow() {
            overlay
                .window
                .set_title(Some(&button(title, "Password Required")));
            overlay.card.remove_css_class("refused");
            // A warning on a prompt asked again is the last answer refused.
            if asked > 0 && !warning.is_empty() {
                let card = overlay.card.clone();
                glib::idle_add_local_once(move || card.add_css_class("refused"));
            }
            if asked == 0 {
                overlay.present();
            }
        }
        if password {
            self.password.grab_focus();
        } else {
            self.proceed.grab_focus();
        }
    }

    fn update_proceed(&self) {
        let matching =
            !self.confirmation.is_visible() || self.password.text() == self.confirmation.text();
        self.proceed.set_sensitive(matching);
    }

    fn proceed(&self) {
        if !self.proceed.is_sensitive() {
            return;
        }
        let password = (self.kind.get() == Kind::Password)
            .then(|| Locked::from_slice(self.password.text().as_bytes()));
        let choice = self.choice.is_visible() && self.choice.is_active();
        self.answer(Answer::Yes { password, choice });
    }

    fn dismiss(&self) {
        if self.cancel.is_sensitive() {
            self.answer(Answer::No);
        } else {
            (self.on_give_up)();
        }
    }

    fn answer(&self, answer: Answer) {
        if !self.cancel.is_sensitive() {
            return;
        }
        if let Some(overlay) = &*self.overlay.borrow() {
            // Losing sensitivity with the focus still in an entry leaves
            // GtkText without the focus-out it expects.
            gtk::prelude::GtkWindowExt::set_focus(&overlay.window, None::<&gtk::Widget>);
        }
        for widget in [
            self.password.upcast_ref::<gtk::Widget>(),
            self.confirmation.upcast_ref(),
            self.choice.upcast_ref(),
            self.cancel.upcast_ref(),
            self.other.upcast_ref(),
            self.proceed.upcast_ref(),
        ] {
            widget.set_sensitive(false);
        }
        self.password.set_text("");
        self.confirmation.set_text("");
        (self.on_answer)(answer);
    }

    /// Takes the card down.
    pub fn leave(&self) {
        if let Some(overlay) = self.overlay.take() {
            if self.asked.get() > 0 {
                overlay.leave();
            } else {
                overlay.window.destroy();
            }
        }
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.leave();
    }
}
