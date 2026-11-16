//! The mouse and the touchpad, and when the pointer hides.

use meridian_config::groups::{AccelProfile, ClickMethod, Mouse, ScrollMethod, SendEvents};
use meridian_i18n::{gettext, ngettext_f};
use meridian_toolkit::{Sender, View, Widget, WidgetInput, sections, switch_row};

use crate::{
    config,
    rows::group,
    window::{Message, Page, Ui},
};

/// The choices of the row hiding a pointer lying still, in seconds, in its
/// order; 0 never hides it.
const STILL_FOR: [u32; 5] = [0, 1, 3, 5, 10];

const SPEEDS: (f64, f64) = (-1.0, 1.0);

struct MousePage;

pub fn page(_: &Sender<Message>) -> Box<dyn Page> {
    Box::new(MousePage)
}

impl Page for MousePage {
    fn view(&self, ui: &Ui) -> View<Message> {
        let pointer = group(
            gettext("Pointer"),
            "",
            [
                config::switch::<Mouse>(
                    |mouse| &mut mouse.pointer_hides_while_typing,
                    "pointer-hides-while-typing",
                    gettext("Hide While Typing"),
                    gettext("It shows again as the mouse, the touchpad or a pen moves it"),
                ),
                config::number_choices::<Mouse>(
                    |mouse| &mut mouse.pointer_hides_when_still,
                    "pointer-hides-when-still",
                    gettext("Hide When Still"),
                    "",
                    &STILL_FOR,
                    still_for,
                ),
            ],
        )
        .key("pointer");
        let mouse = group(
            gettext("Mouse"),
            "",
            [
                config::choices::<Mouse, _>(
                    |mouse| &mut mouse.left_handed,
                    "left-handed",
                    gettext("Primary Button"),
                    gettext("The button that clicks, on the mouse and the touchpad"),
                    vec![(false, gettext("Left")), (true, gettext("Right"))],
                ),
                config::scale::<Mouse, _>(
                    ui,
                    |mouse| &mut mouse.speed,
                    "speed",
                    gettext("Pointer Speed"),
                    SPEEDS,
                ),
                acceleration(
                    |mouse| &mut mouse.accel_profile,
                    "accel-profile",
                    gettext("Mouse Acceleration"),
                    gettext("The pointer goes further the faster the mouse moves"),
                ),
                config::switch::<Mouse>(
                    |mouse| &mut mouse.natural_scroll,
                    "natural-scroll",
                    gettext("Natural Scrolling"),
                    gettext("The content moves the way the wheel turns"),
                ),
            ],
        )
        .key("mouse");
        let touchpad = group(
            gettext("Touchpad"),
            "",
            vec![
                touchpad_used(),
                config::switch::<Mouse>(
                    |mouse| &mut mouse.touchpad_disable_while_typing,
                    "disable-while-typing",
                    gettext("Disable While Typing"),
                    "",
                ),
                config::scale::<Mouse, _>(
                    ui,
                    |mouse| &mut mouse.touchpad_speed,
                    "speed",
                    gettext("Pointer Speed"),
                    SPEEDS,
                ),
                config::switch::<Mouse>(
                    |mouse| &mut mouse.touchpad_tap_to_click,
                    "tap-to-click",
                    gettext("Tap to Click"),
                    "",
                ),
                config::switch::<Mouse>(
                    |mouse| &mut mouse.touchpad_natural_scroll,
                    "natural-scroll",
                    gettext("Natural Scrolling"),
                    gettext("The content moves the way the fingers do"),
                ),
                config::choices::<Mouse, _>(
                    |mouse| &mut mouse.touchpad_scrolling,
                    "scrolling",
                    gettext("Scrolling"),
                    "",
                    vec![
                        (ScrollMethod::TwoFingers, gettext("Two Fingers")),
                        (ScrollMethod::Edge, gettext("Along the Edge")),
                        (ScrollMethod::None, gettext("Off")),
                    ],
                ),
                secondary_click(),
            ],
        )
        .key("touchpad");
        sections([pointer, mouse, touchpad]).into()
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

fn acceleration(
    field: fn(&mut Mouse) -> &mut AccelProfile,
    key: &'static str,
    title: String,
    subtitle: String,
) -> View<Message> {
    let on = *field(&mut config::get::<Mouse>()) != AccelProfile::Flat;
    let flipped = if on {
        AccelProfile::Flat
    } else {
        AccelProfile::Default
    };
    let locked = config::locked::<Mouse>(|mouse| *field(mouse) = flipped);
    switch_row(
        title,
        on,
        config::changing::<Mouse>(move |mouse| *field(mouse) = flipped),
    )
    .subtitle(config::subtitle_of(locked, subtitle))
    .key(key)
    .enabled(!locked)
    .into()
}

fn touchpad_used() -> View<Message> {
    let on = config::get::<Mouse>().touchpad_send_events == SendEvents::Enabled;
    let flipped = if on {
        SendEvents::Disabled
    } else {
        SendEvents::Enabled
    };
    let locked = config::locked::<Mouse>(|mouse| mouse.touchpad_send_events = flipped);
    switch_row(
        gettext("Touchpad"),
        on,
        config::changing::<Mouse>(move |mouse| mouse.touchpad_send_events = flipped),
    )
    .subtitle(config::subtitle_of(locked, ""))
    .key("send-events")
    .enabled(!locked)
    .into()
}

fn secondary_click() -> View<Message> {
    let mut offered = vec![
        (ClickMethod::Fingers, gettext("Two Fingers")),
        (ClickMethod::Areas, gettext("Bottom Right Corner")),
    ];
    match config::get::<Mouse>().touchpad_click_method {
        ClickMethod::None => offered.push((ClickMethod::None, gettext("Off"))),
        ClickMethod::Default => offered.push((ClickMethod::Default, gettext("Device Default"))),
        ClickMethod::Fingers | ClickMethod::Areas => {}
    }
    config::choices::<Mouse, _>(
        |mouse| &mut mouse.touchpad_click_method,
        "click-method",
        gettext("Secondary Click"),
        "",
        offered,
    )
}
