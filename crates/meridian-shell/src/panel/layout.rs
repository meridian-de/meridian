//! The keyboard layout in use, on the bar after the tray while there is
//! more than one: its language, short, as the bar's other words are, and a
//! menu of them all to switch to.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::{
    Shell,
    menu::{self, Opens},
    session,
};

pub struct KeyboardLayout {
    pub widget: gtk::MenuButton,
    label: gtk::Label,
    menu: gio::Menu,
    switch: gio::SimpleAction,
    heard: RefCell<Option<glib::JoinHandle<()>>>,
}

impl KeyboardLayout {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        // Two letters wide whatever the language, so that switching moves
        // nothing beside it, and in the middle of that.
        let label = gtk::Label::builder()
            .width_chars(2)
            .xalign(0.5)
            .justify(gtk::Justification::Center)
            .build();
        let menu = gio::Menu::new();
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        let widget = gtk::MenuButton::builder()
            .has_frame(false)
            .child(&label)
            .popover(&popover)
            .visible(false)
            .tooltip_text(gettext("Keyboard Layout"))
            .css_classes(["panel-keyboard-layout"])
            .build();
        menu::dress(shell, popover.upcast_ref(), Opens::Downward);
        let switch = gio::SimpleAction::new_stateful(
            "switch",
            Some(glib::VariantTy::UINT32),
            &1u32.to_variant(),
        );
        switch.connect_activate(|_, number| {
            if let Some(number) = number.and_then(glib::Variant::get::<u32>) {
                session::tell_meridian(&format!("keyboard-layout {number}"));
            }
        });
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&switch);
        widget.insert_action_group("layout", Some(&actions));
        let layout = Rc::new(Self {
            widget,
            label,
            menu,
            switch,
            heard: RefCell::default(),
        });
        layout.follow();
        layout
    }

    fn follow(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let answer = session::ask_meridian(&["keyboard-layout"]).await;
            let value = answer
                .ok()
                .and_then(|answer| serde_json::from_str::<serde_json::Value>(&answer).ok());
            if let (Some(layout), Some(value)) = (weak.upgrade(), value) {
                layout.show(&value);
            }
        });
        let weak = Rc::downgrade(self);
        let heard = session::follow_meridian(&["keyboard-layout"], move |event| {
            if event["event"] == "keyboard-layout"
                && let Some(layout) = weak.upgrade()
            {
                layout.show(event);
            }
        });
        self.heard.replace(Some(heard));
    }

    fn show(&self, told: &serde_json::Value) {
        let layouts: Vec<&str> = told["layouts"]
            .as_array()
            .map(|layouts| layouts.iter().filter_map(|name| name.as_str()).collect())
            .unwrap_or_default();
        let active = told["active"].as_u64().unwrap_or(1);
        self.widget.set_visible(layouts.len() > 1);
        let index = usize::try_from(active.saturating_sub(1)).unwrap_or(0);
        let name = layouts.get(index).copied().unwrap_or_default();
        self.label
            .set_text(told["short"][index].as_str().unwrap_or_default());
        self.widget.set_tooltip_text(Some(name));
        self.menu.remove_all();
        for (number, name) in (1u32..).zip(&layouts) {
            let item = gio::MenuItem::new(Some(name), None);
            item.set_action_and_target_value(Some("layout.switch"), Some(&number.to_variant()));
            self.menu.append_item(&item);
        }
        self.switch
            .set_state(&u32::try_from(active).unwrap_or(1).to_variant());
    }
}

impl Drop for KeyboardLayout {
    fn drop(&mut self) {
        if let Some(heard) = self.heard.take() {
            heard.abort();
        }
    }
}
