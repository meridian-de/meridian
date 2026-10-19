//! The mouse and the touchpad, and when the pointer hides.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, ngettext_f};

use crate::rows::{bind_choices, bind_switch, builder, installed_settings, object, write};

/// The choices of the row hiding a pointer lying still, in seconds, in its
/// order; 0 never hides it.
const STILL_FOR: [u32; 5] = [0, 1, 3, 5, 10];

const TWO_FINGERS: u32 = 0;
const EDGE: u32 = 1;
const OFF: u32 = 2;

pub fn page() -> gtk::Widget {
    let builder = builder("mouse");
    let speed = |id: &str| object::<gtk::Scale>(&builder, id).adjustment();

    match installed_settings("org.meridian.behaviour") {
        Some(behaviour) => {
            behaviour
                .bind(
                    "pointer-hides-while-typing",
                    &object::<adw::SwitchRow>(&builder, "pointer_hides_while_typing"),
                    "active",
                )
                .build();
            bind_choices(
                &object(&builder, "pointer_hides_when_still"),
                &behaviour,
                "pointer-hides-when-still",
                STILL_FOR.map(|seconds| seconds.to_variant()).into(),
                Some(|seconds| {
                    let seconds = seconds.get::<u32>().unwrap_or_default();
                    ngettext_f(
                        "After {seconds} Second",
                        "After {seconds} Seconds",
                        seconds,
                        &[("seconds", &seconds.to_string())],
                    )
                }),
            );
        }
        None => object::<gtk::Widget>(&builder, "pointer_group").set_visible(false),
    }

    match installed_settings("org.gnome.desktop.peripherals.mouse") {
        Some(mouse) => {
            bind_choices(
                &object(&builder, "primary_button"),
                &mouse,
                "left-handed",
                vec![false.to_variant(), true.to_variant()],
                None,
            );
            mouse.bind("speed", &speed("mouse_speed"), "value").build();
            bind_switch(
                &object(&builder, "mouse_acceleration"),
                &mouse,
                "accel-profile",
                "default".to_variant(),
                "flat".to_variant(),
            );
            mouse
                .bind(
                    "natural-scroll",
                    &object::<adw::SwitchRow>(&builder, "mouse_natural"),
                    "active",
                )
                .build();
        }
        None => object::<gtk::Widget>(&builder, "mouse_group").set_visible(false),
    }

    match installed_settings("org.gnome.desktop.peripherals.touchpad") {
        Some(touchpad) => {
            bind_switch(
                &object(&builder, "touchpad_enabled"),
                &touchpad,
                "send-events",
                "enabled".to_variant(),
                "disabled".to_variant(),
            );
            for (key, id) in [
                ("disable-while-typing", "disable_while_typing"),
                ("tap-to-click", "tap_to_click"),
                ("natural-scroll", "touchpad_natural"),
            ] {
                touchpad
                    .bind(key, &object::<adw::SwitchRow>(&builder, id), "active")
                    .build();
            }
            touchpad
                .bind("speed", &speed("touchpad_speed"), "value")
                .build();
            bind_choices(
                &object(&builder, "secondary_click"),
                &touchpad,
                "click-method",
                vec!["fingers".to_variant(), "areas".to_variant()],
                Some(|method| {
                    if method.str() == Some("none") {
                        gettext("Off")
                    } else {
                        gettext("Device Default")
                    }
                }),
            );
            bind_scrolling(&object(&builder, "scrolling"), &touchpad);
        }
        None => object::<gtk::Widget>(&builder, "touchpad_group").set_visible(false),
    }
    object(&builder, "page")
}

fn bind_scrolling(row: &adw::ComboRow, touchpad: &gio::Settings) {
    let showing = Rc::new(Cell::new(false));
    let show = {
        let (row, showing) = (row.downgrade(), Rc::clone(&showing));
        move |touchpad: &gio::Settings| {
            let Some(row) = row.upgrade() else {
                return;
            };
            let selected = if touchpad.boolean("two-finger-scrolling-enabled") {
                TWO_FINGERS
            } else if touchpad.boolean("edge-scrolling-enabled") {
                EDGE
            } else {
                OFF
            };
            showing.set(true);
            row.set_selected(selected);
            showing.set(false);
        }
    };
    show(touchpad);
    touchpad.connect_changed(None, move |touchpad, key| {
        if matches!(
            key,
            "two-finger-scrolling-enabled" | "edge-scrolling-enabled"
        ) {
            show(touchpad);
        }
    });
    let touchpad = touchpad.clone();
    row.connect_selected_notify(move |row| {
        if showing.get() {
            return;
        }
        let selected = row.selected();
        write(
            &touchpad,
            "two-finger-scrolling-enabled",
            &(selected == TWO_FINGERS).to_variant(),
        );
        write(
            &touchpad,
            "edge-scrolling-enabled",
            &(selected == EDGE).to_variant(),
        );
    });
}
