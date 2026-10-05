//! A choice the dark style may have of its own, as the wallpaper and the
//! cursor do: a switch that is on while it differs from the light style's,
//! and while it is on, which style's choice the page shows and changes,
//! the one in use to begin with.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;

use crate::rows::installed_settings;

pub struct DarkChoice {
    differs: adw::SwitchRow,
    style: adw::ToggleGroup,
    interface: Option<gio::Settings>,
    asked: Cell<bool>,
    showing: Cell<bool>,
}

impl DarkChoice {
    /// `merge` is called when the switch is turned off, for the style in use
    /// to give its choice to the other; `changed` whenever what the page
    /// shows changes.
    pub fn new(
        differs: adw::SwitchRow,
        style: adw::ToggleGroup,
        merge: impl Fn(bool) + 'static,
        changed: impl Fn() + 'static,
    ) -> Rc<Self> {
        let choice = Rc::new(Self {
            differs,
            style,
            interface: installed_settings("org.gnome.desktop.interface"),
            asked: Cell::new(false),
            showing: Cell::new(false),
        });
        let changed = Rc::new(changed);
        let (weak, shown) = (Rc::downgrade(&choice), Rc::clone(&changed));
        choice.differs.connect_active_notify(move |differs| {
            let Some(choice) = weak.upgrade() else {
                return;
            };
            if choice.showing.get() {
                return;
            }
            choice.asked.set(differs.is_active());
            if differs.is_active() {
                choice.show_style_in_use();
            } else {
                merge(choice.dark_in_use());
            }
            choice.style.set_visible(differs.is_active());
            shown();
        });
        choice.style.connect_active_name_notify(move |_| changed());
        choice
    }

    /// Whether the dark style's choice is the one shown and changed, or
    /// `None` while both styles have one.
    pub fn editing_dark(&self) -> Option<bool> {
        self.differs
            .is_active()
            .then(|| self.style.active_name().as_deref() == Some("dark"))
    }

    /// Shows whether the styles' choices `differ`.
    pub fn show(&self, differ: bool) {
        let on = differ || self.asked.get();
        if on != self.differs.is_active() {
            self.showing.set(true);
            self.differs.set_active(on);
            self.showing.set(false);
            if on {
                self.show_style_in_use();
            }
        }
        self.style.set_visible(on);
    }

    fn show_style_in_use(&self) {
        let name = if self.dark_in_use() { "dark" } else { "light" };
        self.style.set_active_name(Some(name));
    }

    fn dark_in_use(&self) -> bool {
        self.interface
            .as_ref()
            .is_some_and(|interface| interface.string("color-scheme") == "prefer-dark")
    }
}
