//! A toggle on the bar that brings the on-screen keyboard up and sends it
//! down, shown while there is one to bring up.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::session;

pub struct OnScreenKeyboard {
    pub button: gtk::ToggleButton,
    heard: RefCell<Option<glib::JoinHandle<()>>>,
}

impl OnScreenKeyboard {
    pub fn new() -> Rc<Self> {
        let button = gtk::ToggleButton::builder()
            .icon_name("input-keyboard-symbolic")
            .tooltip_text(gettext("On-Screen Keyboard"))
            .css_classes(["panel-program", "panel-toggle"])
            .visible(false)
            .build();
        // Clicked rather than toggled, which meridian's word also sets.
        button.connect_clicked(|button| {
            let switch = if button.is_active() { "on" } else { "off" };
            session::tell_meridian(&format!("on-screen-keyboard {switch}"));
        });
        let keyboard = Rc::new(Self {
            button,
            heard: RefCell::default(),
        });
        let weak = Rc::downgrade(&keyboard);
        let heard = session::follow_meridian(&["--state", "on-screen-keyboard"], move |event| {
            if event["event"] == "on-screen-keyboard"
                && let Some(keyboard) = weak.upgrade()
            {
                keyboard.button.set_visible(event["available"] == true);
                keyboard.button.set_active(event["shown"] == true);
            }
        });
        keyboard.heard.replace(Some(heard));
        keyboard
    }
}

impl Drop for OnScreenKeyboard {
    fn drop(&mut self) {
        if let Some(heard) = self.heard.take() {
            heard.abort();
        }
    }
}
