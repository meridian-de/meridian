use crate::support;
use meridian::control::{Fake, KeyAction, Request, TouchAction, WindowInfo};

use support::{
    Heard, Session, Solid,
    idle::{Idleness, watch},
    solid::Running,
    virtual_input::{Devices, EXTENT},
};

const BTN_LEFT: u32 = 0x110;
const KEY_A: u32 = 30;
const KEY_Y: u32 = 21;

fn two_windows(session: &Session) -> [(Running, WindowInfo); 2] {
    [("left", 0xCC0000, 60), ("right", 0x3584E4, 520)].map(|(app_id, color, x)| {
        let (client, window) = session.open_window(Solid::new(app_id, color).with_input());
        session.move_window(window.id, x, 100);
        session.settle();
        (client, session.window(window.id))
    })
}

fn inside(session: &Session, window: &WindowInfo) -> (u32, u32) {
    let (width, height) = session.size;
    let (x, y) = (window.x + 50, window.y + 100);
    let scaled = |at: i32, length: i32| (at.unsigned_abs() * EXTENT) / length.unsigned_abs();
    (scaled(x, width), scaled(y, height))
}

#[test]
fn a_virtual_pointer_clicks_a_window_into_focus() {
    let session = Session::start();
    let [(left, left_window), _right] = two_windows(&session);
    let mut devices = Devices::new(session.connect());
    let (x, y) = inside(&session, &left_window);
    devices.move_to(x, y);
    devices.click(BTN_LEFT);
    left.heard()
        .wait_for("the click", |heard| matches!(heard, Heard::Pressed { .. }));
    session.settle();
    assert!(session.window(left_window.id).focused);
}

#[test]
fn a_virtual_pointer_clicks_where_it_rests_after_a_finger() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let [(left, left_window), (_right, right_window)] = two_windows(&session);
    let mut devices = Devices::new(session.connect());
    let (x, y) = inside(&session, &left_window);
    devices.move_to(x, y);
    session.settle();
    let (x, y) = (
        f64::from(right_window.x + 50),
        f64::from(right_window.y + 100),
    );
    session.request(Request::Touch(TouchAction::Down { finger: 0, x, y }));
    session.request(Request::Touch(TouchAction::Up { finger: 0 }));
    devices.click(BTN_LEFT);
    left.heard()
        .wait_for("the click", |heard| matches!(heard, Heard::Pressed { .. }));
}

#[test]
fn a_virtual_pointer_moves_by_what_it_is_told() {
    let session = Session::start();
    let [(left, left_window), _right] = two_windows(&session);
    let mut devices = Devices::new(session.connect());
    devices.move_to(0, 0);
    devices.move_by(
        f64::from(left_window.x + 50),
        f64::from(left_window.y + 100),
    );
    devices.click(BTN_LEFT);
    left.heard()
        .wait_for("the click", |heard| matches!(heard, Heard::Pressed { .. }));
}

#[test]
fn a_virtual_keyboard_types_into_the_focused_window() {
    let session = Session::start();
    let [_left, (right, _)] = two_windows(&session);
    let mut devices = Devices::new(session.connect());
    devices.tap(KEY_A);
    right
        .heard()
        .wait_for("a", |heard| *heard == Heard::Text("a".to_owned()));
}

#[test]
fn a_virtual_keyboard_types_in_its_own_keymap_and_the_seat_in_its_own_after() {
    let session = Session::start();
    let [_left, (right, _)] = two_windows(&session);
    let mut devices = Devices::with_layout(session.connect(), "de");
    devices.tap(KEY_Y);
    right
        .heard()
        .wait_for("z, where a German keyboard has it", |heard| {
            *heard == Heard::Text("z".to_owned())
        });
    session.key("y", KeyAction::Tap);
    right
        .heard()
        .wait_for("y, in the seat's US keymap", |heard| {
            *heard == Heard::Text("y".to_owned())
        });
}

#[test]
fn a_virtual_pointer_ends_idle() {
    let session = Session::start();
    let watcher = watch(session.connect(), 200, false);
    watcher
        .heard()
        .wait_for("idle", |heard| *heard == Idleness::Idled);
    let mut devices = Devices::new(session.connect());
    devices.move_by(10.0, 10.0);
    watcher
        .heard()
        .wait_for("idle ended", |heard| *heard == Idleness::Resumed);
}

#[test]
fn a_virtual_pointer_extreme_discrete_scroll_does_not_crash_the_compositor() {
    let session = Session::start();
    let mut devices = Devices::new(session.connect());
    devices.scroll_discrete(15.0, i32::MAX);
    devices.scroll_discrete(-15.0, i32::MIN);
    session.settle();
    assert!(!session.outputs().is_empty());
}
