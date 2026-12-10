//! The mouse and the touchpad, and when the pointer hides.

use meridian_config::groups::{AccelProfile, ClickMethod, Mouse, ScrollMethod, SendEvents};
use meridian_locale::tr;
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
            tr!("pointer"),
            "",
            [
                config::switch::<Mouse>(
                    |mouse| &mut mouse.pointer_hides_while_typing,
                    "pointer-hides-while-typing",
                    tr!("hide-while-typing"),
                    tr!("it-shows-again-as-the-mouse"),
                ),
                config::number_choices::<Mouse>(
                    |mouse| &mut mouse.pointer_hides_when_still,
                    "pointer-hides-when-still",
                    tr!("hide-when-still"),
                    "",
                    &STILL_FOR,
                    still_for,
                ),
            ],
        )
        .key("pointer");
        let mouse = group(
            tr!("mouse"),
            "",
            [
                config::choices::<Mouse, _>(
                    |mouse| &mut mouse.left_handed,
                    "left-handed",
                    tr!("primary-button"),
                    tr!("the-button-that-clicks-on-the"),
                    vec![(false, tr!("left")), (true, tr!("right"))],
                ),
                pointer_speed(ui, |mouse| &mut mouse.speed, "speed"),
                acceleration(
                    |mouse| &mut mouse.accel_profile,
                    "accel-profile",
                    tr!("mouse-acceleration"),
                    tr!("the-pointer-goes-further-the-faster"),
                ),
                config::switch::<Mouse>(
                    |mouse| &mut mouse.natural_scroll,
                    "natural-scroll",
                    tr!("natural-scrolling"),
                    tr!("the-content-moves-the-way-the"),
                ),
            ],
        )
        .key("mouse");
        let touchpad = group(
            tr!("touchpad"),
            "",
            vec![
                touchpad_used(),
                config::switch::<Mouse>(
                    |mouse| &mut mouse.touchpad_disable_while_typing,
                    "disable-while-typing",
                    tr!("disable-while-typing"),
                    "",
                ),
                pointer_speed(ui, |mouse| &mut mouse.touchpad_speed, "touchpad-speed"),
                config::switch::<Mouse>(
                    |mouse| &mut mouse.touchpad_tap_to_click,
                    "tap-to-click",
                    tr!("tap-to-click"),
                    "",
                ),
                config::switch::<Mouse>(
                    |mouse| &mut mouse.touchpad_natural_scroll,
                    "touchpad-natural-scroll",
                    tr!("natural-scrolling"),
                    tr!("the-content-moves-the-way-the-2"),
                ),
                config::choices::<Mouse, _>(
                    |mouse| &mut mouse.touchpad_scrolling,
                    "scrolling",
                    tr!("scrolling"),
                    "",
                    vec![
                        (ScrollMethod::TwoFingers, tr!("two-fingers")),
                        (ScrollMethod::Edge, tr!("along-the-edge")),
                        (ScrollMethod::None, tr!("off")),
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
        return tr!("never");
    }
    tr!("after-seconds-second", seconds = seconds)
}

fn pointer_speed(ui: &Ui, field: fn(&mut Mouse) -> &mut f64, key: &'static str) -> View<Message> {
    config::scale::<Mouse, _>(ui, field, key, tr!("pointer-speed"), "", SPEEDS)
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
        tr!("touchpad"),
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
        (ClickMethod::Fingers, tr!("two-fingers")),
        (ClickMethod::Areas, tr!("bottom-right-corner")),
    ];
    match config::get::<Mouse>().touchpad_click_method {
        ClickMethod::None => offered.push((ClickMethod::None, tr!("off"))),
        ClickMethod::Default => offered.push((ClickMethod::Default, tr!("device-default"))),
        ClickMethod::Fingers | ClickMethod::Areas => {}
    }
    config::choices::<Mouse, _>(
        |mouse| &mut mouse.touchpad_click_method,
        "click-method",
        tr!("secondary-click"),
        "",
        offered,
    )
}
