//! Input methods typing into apps' text fields, as for scripts a keyboard
//! has no keys for.

use crate::support;
use meridian::control::{Fake, KeyAction, Request, TouchAction, WindowInfo};
use support::{
    Heard, Session, Solid, assert_color,
    input_method::InputMethod,
    solid::{Decorations, Running, TEXT_CURSOR},
};

const POPUP: u32 = 0xC0_3060;
const POPUP_COLOR: [u8; 3] = [0xC0, 0x30, 0x60];
const POPUP_SIZE: (i32, i32) = (100, 40);

fn field_in_use(session: &Session, solid: Solid) -> (Running, WindowInfo, InputMethod) {
    let mut method = InputMethod::new(session.connect());
    let (field, window) = session.open_window(solid);
    session.focus(window.id);
    method.wait_active();
    (field, window, method)
}

#[test]
fn an_input_method_types_into_the_text_field_in_use() {
    let session = Session::start();
    let (field, _, mut method) =
        field_in_use(&session, Solid::new("editor", 0xFFFFFF).with_text_field());
    method.type_text("привет");
    field.heard().wait_for("the text typed", |heard| {
        *heard == Heard::Typed("привет".to_owned())
    });
}

#[test]
fn an_input_method_composes_and_deletes_in_the_text_field() {
    let session = Session::start();
    let (field, _, mut method) =
        field_in_use(&session, Solid::new("editor", 0xFFFFFF).with_text_field());
    method.compose("ni");
    field.heard().wait_for("the text composed", |heard| {
        *heard == Heard::Composing("ni".to_owned())
    });
    method.delete(2, 1);
    field.heard().wait_for("the text taken out", |heard| {
        *heard
            == Heard::Deleted {
                before: 2,
                after: 1,
            }
    });
}

#[test]
fn an_input_method_types_into_an_old_text_field() {
    let session = Session::start();
    let (field, _, mut method) = field_in_use(
        &session,
        Solid::new("browser", 0xFFFFFF).with_old_text_field(),
    );
    method.compose("ni");
    field.heard().wait_for("the text composed", |heard| {
        *heard == Heard::Composing("ni".to_owned())
    });
    method.type_text("你");
    field.heard().wait_for("the text typed", |heard| {
        *heard == Heard::Typed("你".to_owned())
    });
    method.delete(3, 0);
    field.heard().wait_for("the text taken out", |heard| {
        *heard
            == Heard::Deleted {
                before: 3,
                after: 0,
            }
    });
}

#[test]
fn stale_commit_is_not_delivered_to_an_old_text_field() {
    let session = Session::start();
    let (_first, _, mut method) =
        field_in_use(&session, Solid::new("first", 0xFFFFFF).with_text_field());
    let stale_serial = method.done_serial();

    let (second, second_window) =
        session.open_window(Solid::new("browser", 0xFFFFFF).with_old_text_field());
    session.focus(second_window.id);
    method.wait_activated(2);
    assert!(method.done_serial() > stale_serial);

    let mark = second.heard().mark();
    method.commit_with_serial(stale_serial, Some((2, 1)), Some("stale"), Some("old"));
    method.roundtrip();
    session.settle();

    method.type_text("fresh");
    second.heard().wait_since(mark, "fresh text", |heard| {
        *heard == Heard::Typed("fresh".to_owned())
    });
    let delivered: Vec<Heard> = second.heard().heard().split_off(mark);
    assert!(
        !delivered.iter().any(
            |heard| matches!(heard, Heard::Deleted { .. } | Heard::Composing(_))
                || *heard == Heard::Typed("stale".to_owned())
        ),
        "stale commit must not reach the newly focused v1 text field: {delivered:?}"
    );
}

#[test]
fn the_input_method_lets_go_as_the_keyboard_leaves_the_field() {
    let session = Session::start();
    let (_field, _, mut method) =
        field_in_use(&session, Solid::new("editor", 0xFFFFFF).with_text_field());
    let (_other, other) = session.open_window(Solid::new("viewer", 0x000000).with_input());
    session.focus(other.id);
    method.wait_inactive();
}

/// A press in the window may move the field's cursor, which the app does
/// not say, so the input method starts over.
#[test]
fn the_input_method_starts_over_as_the_field_s_window_is_pressed() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (_field, window, mut method) =
        field_in_use(&session, Solid::new("browser", 0xFFFFFF).with_text_field());
    method.wait_activated(1);
    let (x, y) = (window.x + window.width / 2, window.y + window.height / 2);
    session.click(x, y);
    method.wait_activated(2);
    let (x, y) = (f64::from(x), f64::from(y));
    session.request(Request::Touch(TouchAction::Down { finger: 0, x, y }));
    session.request(Request::Touch(TouchAction::Up { finger: 0 }));
    method.wait_activated(3);
}

#[test]
fn the_input_method_takes_the_keys_while_a_field_is_in_use() {
    let session = Session::start();
    let (_field, _, mut method) =
        field_in_use(&session, Solid::new("editor", 0xFFFFFF).with_text_field());
    method.grab_keyboard();
    session.key("a", KeyAction::Tap);
    method.wait_key(30);
}

#[test]
fn a_second_input_method_is_turned_away() {
    let session = Session::start();
    let _first = InputMethod::new(session.connect());
    let second = InputMethod::connect(session.connect());
    assert!(second.unavailable());
}

#[test]
fn the_input_methods_popup_shows_under_the_text_cursor() {
    let session = Session::start();
    let (_field, window, mut method) = field_in_use(
        &session,
        Solid::new("editor", 0xFFFFFF)
            .decorations(Decorations::Client)
            .with_text_field(),
    );
    let (x, y, width, height) = TEXT_CURSOR;
    method.show_popup(POPUP_SIZE.0, POPUP_SIZE.1, POPUP);
    method.wait_popup_told((0, -height, width, height));
    session.settle();
    let shot = session.screenshot();
    let (left, top) = (window.x + x, window.y + y + height);
    assert_color(&shot, (left + 1, top + 1), POPUP_COLOR);
    assert_color(
        &shot,
        (left + POPUP_SIZE.0 - 2, top + POPUP_SIZE.1 - 2),
        POPUP_COLOR,
    );
}

#[test]
fn the_input_methods_popup_stays_on_the_display() {
    let session = Session::start();
    let (_field, window, mut method) = field_in_use(
        &session,
        Solid::new("editor", 0xFFFFFF)
            .decorations(Decorations::Client)
            .with_text_field(),
    );
    let output = &session.outputs()[0];
    session.move_window(
        window.id,
        output.x + output.width - 60,
        output.y + output.height - 60,
    );
    let window = session.window(window.id);
    let (x, y, width, height) = TEXT_CURSOR;
    let cursor = (window.x + x, window.y + y);
    let left = (output.x + output.width - POPUP_SIZE.0).min(cursor.0);
    let top = cursor.1 - POPUP_SIZE.1;
    method.show_popup(POPUP_SIZE.0, POPUP_SIZE.1, POPUP);
    method.wait_popup_told((cursor.0 - left, cursor.1 - top, width, height));
    session.settle();
    let shot = session.screenshot();
    assert_color(&shot, (left + 1, top + 1), POPUP_COLOR);
}
