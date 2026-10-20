//! The mouse and the touchpad, and when the pointer hides.

use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::{gettext, ngettext_f};
use meridian_toolkit::{Sender, View, combo_row, preferences_page, style::Style};

use crate::{
    rows::{Choice, choices, group, installed_settings, scale, switch, switch_between},
    window::{Message, Page, Ui},
};

/// The choices of the row hiding a pointer lying still, in seconds, in its
/// order; 0 never hides it.
const STILL_FOR: [u32; 5] = [0, 1, 3, 5, 10];

const SPEEDS: (f64, f64) = (-1.0, 1.0);

struct Mouse {
    behaviour: Option<gio::Settings>,
    mouse: Option<gio::Settings>,
    touchpad: Option<gio::Settings>,
}

pub fn page(sender: &Sender<Message>) -> Box<dyn Page> {
    Box::new(Mouse {
        behaviour: installed_settings(sender, "org.meridian.behaviour"),
        mouse: installed_settings(sender, "org.gnome.desktop.peripherals.mouse"),
        touchpad: installed_settings(sender, "org.gnome.desktop.peripherals.touchpad"),
    })
}

impl Page for Mouse {
    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui, style: &Style) -> View<Message> {
        let mut groups = Vec::new();
        if let Some(behaviour) = &self.behaviour {
            groups.push(
                group(
                    style,
                    gettext("Pointer"),
                    "",
                    [
                        switch(
                            style,
                            behaviour,
                            "pointer-hides-while-typing",
                            gettext("Hide While Typing"),
                            gettext("It shows again as the mouse, the touchpad or a pen moves it"),
                        ),
                        choices(
                            ui,
                            style,
                            behaviour,
                            "pointer-hides-when-still",
                            gettext("Hide When Still"),
                            "",
                            STILL_FOR
                                .iter()
                                .map(|&seconds| Choice::new(seconds, still_for(seconds)))
                                .collect(),
                            Some(|seconds| still_for(seconds.get::<u32>().unwrap_or_default())),
                        ),
                    ],
                )
                .key("pointer"),
            );
        }
        if let Some(mouse) = &self.mouse {
            groups.push(
                group(
                    style,
                    gettext("Mouse"),
                    "",
                    [
                        choices(
                            ui,
                            style,
                            mouse,
                            "left-handed",
                            gettext("Primary Button"),
                            gettext("The button that clicks, on the mouse and the touchpad"),
                            vec![
                                Choice::new(false, gettext("Left")),
                                Choice::new(true, gettext("Right")),
                            ],
                            None,
                        ),
                        scale(ui, style, mouse, "speed", gettext("Pointer Speed"), SPEEDS),
                        switch_between(
                            style,
                            mouse,
                            "accel-profile",
                            ("default".to_variant(), "flat".to_variant()),
                            gettext("Mouse Acceleration"),
                            gettext("The pointer goes further the faster the mouse moves"),
                        ),
                        switch(
                            style,
                            mouse,
                            "natural-scroll",
                            gettext("Natural Scrolling"),
                            gettext("The content moves the way the wheel turns"),
                        ),
                    ],
                )
                .key("mouse"),
            );
        }
        if let Some(touchpad) = &self.touchpad {
            groups.push(
                group(
                    style,
                    gettext("Touchpad"),
                    "",
                    [
                        switch_between(
                            style,
                            touchpad,
                            "send-events",
                            ("enabled".to_variant(), "disabled".to_variant()),
                            gettext("Touchpad"),
                            "",
                        ),
                        switch(
                            style,
                            touchpad,
                            "disable-while-typing",
                            gettext("Disable While Typing"),
                            "",
                        ),
                        scale(
                            ui,
                            style,
                            touchpad,
                            "speed",
                            gettext("Pointer Speed"),
                            SPEEDS,
                        ),
                        switch(style, touchpad, "tap-to-click", gettext("Tap to Click"), ""),
                        switch(
                            style,
                            touchpad,
                            "natural-scroll",
                            gettext("Natural Scrolling"),
                            gettext("The content moves the way the fingers do"),
                        ),
                        scrolling(ui, style, touchpad),
                        choices(
                            ui,
                            style,
                            touchpad,
                            "click-method",
                            gettext("Secondary Click"),
                            "",
                            vec![
                                Choice::new("fingers", gettext("Two Fingers")),
                                Choice::new("areas", gettext("Bottom Right Corner")),
                            ],
                            Some(|method| {
                                if method.str() == Some("none") {
                                    gettext("Off")
                                } else {
                                    gettext("Device Default")
                                }
                            }),
                        ),
                    ],
                )
                .key("touchpad"),
            );
        }
        preferences_page(groups)
    }
}

fn still_for(seconds: u32) -> String {
    if seconds == 0 {
        return gettext("Never");
    }
    ngettext_f(
        "After {seconds} Second",
        "After {seconds} Seconds",
        seconds,
        &[("seconds", &seconds.to_string())],
    )
}

fn scrolling(ui: &Ui, style: &Style, touchpad: &gio::Settings) -> View<Message> {
    const KEY: &str = "scrolling";
    let chosen = if touchpad.boolean("two-finger-scrolling-enabled") {
        0
    } else if touchpad.boolean("edge-scrolling-enabled") {
        1
    } else {
        2
    };
    let labels = [
        gettext("Two Fingers"),
        gettext("Along the Edge"),
        gettext("Off"),
    ];
    let touchpad = Rc::new(touchpad.clone());
    combo_row(
        style,
        gettext("Scrolling"),
        "",
        &labels,
        chosen,
        ui.is_open(KEY),
        Message::Open(KEY.to_owned()),
        move |at| {
            Message::Writes(vec![
                (
                    (*touchpad).clone(),
                    "two-finger-scrolling-enabled",
                    (at == 0).to_variant(),
                ),
                (
                    (*touchpad).clone(),
                    "edge-scrolling-enabled",
                    (at == 1).to_variant(),
                ),
            ])
        },
        Message::Dismiss,
    )
    .key(KEY)
}
