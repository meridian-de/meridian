//! Picking a color or a window off the screen: the pixel or the window
//! clicked next, the click reaching no window.

mod support;

use std::time::Duration;

use meridian::control::{KeyAction, PointerAction, Request, Response};

use support::{Heard, Session, Solid};

const PATIENCE: Duration = Duration::from_secs(10);

#[test]
fn the_pixel_clicked_is_the_colour_picked() {
    let session = Session::start();
    let (client, window) =
        session.open_window(Solid::new("red", 0xFF0000).size(300, 200).with_input());
    session.move_window(window.id, 200, 150);
    session.settle();
    let picked = session.ask(Request::PickColor);
    session.click(350, 300);
    assert_eq!(
        picked.recv_timeout(PATIENCE).unwrap(),
        Response::Color([0xFF, 0, 0])
    );
    session.settle();
    assert!(
        !client
            .heard()
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Pressed { .. })),
        "the window heard the click"
    );
}

#[test]
fn escape_gives_up() {
    let session = Session::start();
    let picked = session.ask(Request::PickColor);
    session.key("Escape", KeyAction::Tap);
    assert!(matches!(
        picked.recv_timeout(PATIENCE).unwrap(),
        Response::Error(_)
    ));
}

#[test]
fn another_button_gives_up_and_the_pointer_is_the_windows_again() {
    const BTN_RIGHT: u32 = 0x111;
    let session = Session::start();
    let (client, window) =
        session.open_window(Solid::new("red", 0xFF0000).size(300, 200).with_input());
    session.move_window(window.id, 200, 150);
    session.settle();
    let picked = session.ask(Request::PickColor);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: 350.0,
        y: 300.0,
    }));
    session.request(Request::Pointer(PointerAction::Press(BTN_RIGHT)));
    session.request(Request::Pointer(PointerAction::Release(BTN_RIGHT)));
    assert!(matches!(
        picked.recv_timeout(PATIENCE).unwrap(),
        Response::Error(_)
    ));
    let mark = client.heard().mark();
    session.click(350, 300);
    client.heard().wait_since(mark, "the click after", |heard| {
        matches!(heard, Heard::Pressed { .. })
    });
}

#[test]
fn the_window_clicked_is_the_window_picked() {
    let session = Session::start();
    let (client, window) =
        session.open_window(Solid::new("red", 0xFF0000).size(300, 200).with_input());
    session.move_window(window.id, 200, 150);
    session.settle();
    let picked = session.ask(Request::PickWindow);
    session.click(350, 300);
    match picked.recv_timeout(PATIENCE).unwrap() {
        Response::Window(picked) => assert_eq!(picked.id, window.id),
        other => panic!("not the window: {other:?}"),
    }
    let picked = session.ask(Request::PickWindow);
    session.click(20, 20);
    assert_eq!(
        picked.recv_timeout(PATIENCE).unwrap(),
        Response::Error("there is no window under the pointer".to_owned())
    );
    session.settle();
    assert!(
        !client
            .heard()
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Pressed { .. })),
        "the window heard the click"
    );
}
