//! Along the top of the plate: the menu of modes, resize, the emoji, the
//! clipboard's history, the row of extra keys, the pin keeping the keys up
//! and the button sending them down; while resized,
//! Reset and Done instead. Beside the one-handed keys, buttons back to the
//! whole width and over to the other side.

use std::rc::Rc;

use adw::prelude::*;
use meridian_i18n::gettext;

use super::{Keys, mark, place::Resize};
use crate::kept::Mode;
use meridian_glass::{Corners, Glass, Tier};

impl Keys {
    pub(super) fn build_toolbar(self: &Rc<Self>) {
        let tools = gtk::Box::builder().spacing(4).build();
        tools.append(&self.modes_button());
        let weak = Rc::downgrade(self);
        tools.append(&tool(
            "zoom-fit-best-symbolic",
            &gettext("Resize"),
            move || {
                if let Some(keys) = weak.upgrade() {
                    keys.resize(Resize::Start);
                }
            },
        ));
        let weak = Rc::downgrade(self);
        tools.append(&tool("face-smile-symbolic", &gettext("Emoji"), move || {
            if let Some(keys) = weak.upgrade() {
                if keys.pages.visible_child_name().as_deref() == Some("emoji") {
                    keys.pages.set_visible_child_name("keys");
                } else {
                    keys.show_emoji();
                }
            }
        }));
        let weak = Rc::downgrade(self);
        tools.append(&tool(
            "edit-paste-symbolic",
            &gettext("Clipboard History"),
            move || {
                if let Some(keys) = weak.upgrade() {
                    if keys.pages.visible_child_name().as_deref() == Some("clipboard") {
                        keys.pages.set_visible_child_name("keys");
                    } else {
                        keys.show_clipboard();
                    }
                }
            },
        ));
        let weak = Rc::downgrade(self);
        self.extra_keys.connect_clicked(move |_| {
            if let Some(keys) = weak.upgrade() {
                keys.kept.set_extra_keys(!keys.extras.get().keys);
            }
        });
        tools.append(&self.extra_keys);
        tools.append(&gtk::Box::builder().hexpand(true).build());
        let weak = Rc::downgrade(self);
        self.pin.connect_clicked(move |_| {
            if let Some(keys) = weak.upgrade() {
                keys.kept.set_pinned(!keys.kept.pinned());
            }
        });
        tools.append(&self.pin);
        tools.append(&tool("go-down-symbolic", &gettext("Hide"), || {
            meridian_face::tell_meridian("on-screen-keyboard off");
        }));
        self.toolbar.add_named(&tools, Some("tools"));

        let resizing = gtk::Box::builder().spacing(4).build();
        let weak = Rc::downgrade(self);
        resizing.append(&worded(&gettext("Reset"), move || {
            if let Some(keys) = weak.upgrade() {
                keys.resize(Resize::Reset);
            }
        }));
        resizing.append(&gtk::Box::builder().hexpand(true).build());
        let weak = Rc::downgrade(self);
        let done = worded(&gettext("Done"), move || {
            if let Some(keys) = weak.upgrade() {
                keys.resize(Resize::Done);
            }
        });
        done.add_css_class("suggested-action");
        resizing.append(&done);
        self.toolbar.add_named(&resizing, Some("resizing"));
        self.toolbar.set_visible_child_name("tools");
    }

    fn modes_button(self: &Rc<Self>) -> gtk::MenuButton {
        let menu = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["keyboard-modes", "keyboard-card-face"])
            .build();
        let popover = gtk::Popover::builder()
            .child(&menu)
            .has_arrow(false)
            .css_classes(["keyboard-card"])
            .build();
        let mut choices = Vec::new();
        for mode in Mode::ALL {
            let (icon, name) = match mode {
                Mode::Docked => ("input-keyboard-symbolic", gettext("Docked")),
                Mode::Floating => ("keyboard-floating-symbolic", gettext("Floating")),
                Mode::Split => ("view-dual-symbolic", gettext("Split")),
                Mode::OneHanded => ("sidebar-show-right-symbolic", gettext("One-Handed")),
            };
            let content = gtk::Box::builder().spacing(12).build();
            content.append(&gtk::Image::from_icon_name(icon));
            content.append(&gtk::Label::new(Some(&name)));
            let choice = gtk::Button::builder()
                .child(&content)
                .css_classes(["flat", "keyboard-mode"])
                .focusable(false)
                .build();
            let (weak, shown) = (Rc::downgrade(self), popover.downgrade());
            choice.connect_clicked(move |_| {
                if let Some(popover) = shown.upgrade() {
                    popover.popdown();
                }
                if let Some(keys) = weak.upgrade() {
                    keys.set_mode(mode);
                }
            });
            menu.append(&choice);
            choices.push((mode, choice));
        }
        let weak = Rc::downgrade(self);
        let face = menu.downgrade();
        popover.connect_show(move |_| {
            if let Some(face) = face.upgrade() {
                Glass::shared().make(&face, Corners::Radius(16), Tier::Menu);
            }
            if let Some(keys) = weak.upgrade() {
                for (mode, choice) in &choices {
                    mark(choice, "on", *mode == keys.mode.get());
                }
            }
        });
        gtk::MenuButton::builder()
            .icon_name("input-keyboard-symbolic")
            .tooltip_text(gettext("Keyboard Mode"))
            .css_classes(["tool"])
            .focusable(false)
            .direction(gtk::ArrowType::Up)
            .popover(&popover)
            .build()
    }

    pub(super) fn build_side(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.side.append(&tool(
            "view-fullscreen-symbolic",
            &gettext("Full Width"),
            move || {
                if let Some(keys) = weak.upgrade() {
                    keys.set_mode(Mode::Docked);
                }
            },
        ));
        self.swap.set_tooltip_text(Some(&gettext("Other Side")));
        let weak = Rc::downgrade(self);
        self.swap.connect_clicked(move |_| {
            if let Some(keys) = weak.upgrade() {
                keys.swap_sides();
            }
        });
        self.side.append(&self.swap);
    }
}

pub(super) fn extra_keys_button() -> gtk::Button {
    gtk::Button::builder()
        .icon_name("utilities-terminal-symbolic")
        .tooltip_text(gettext("Extra Keys"))
        .css_classes(["tool"])
        .focusable(false)
        .build()
}

pub(super) fn pin_button() -> gtk::Button {
    gtk::Button::builder()
        .icon_name("view-pin-symbolic")
        .tooltip_text(gettext("Keep Up"))
        .css_classes(["tool"])
        .focusable(false)
        .build()
}

fn tool(icon: &str, name: &str, clicked: impl Fn() + 'static) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(name)
        .css_classes(["tool"])
        .focusable(false)
        .build();
    button.connect_clicked(move |_| clicked());
    button
}

fn worded(text: &str, clicked: impl Fn() + 'static) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(text)
        .css_classes(["tool", "worded"])
        .focusable(false)
        .build();
    button.connect_clicked(move |_| clicked());
    button
}
