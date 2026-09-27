//! Windows holding the pointer, as games do: locked, the window told only
//! how it moves; confined, kept within the window; only while the window
//! is in use.

mod support;

use meridian::control::{PointerAction, Request, WindowInfo};

use support::{
    Heard, Session, Solid,
    heard::Pointing,
    solid::{Holding, Running},
};

const BTN_LEFT: u32 = 0x110;
const HEIGHT: i32 = 200;

fn open(session: &Session, holding: Holding) -> (Running, WindowInfo) {
    let (client, window) = session.open_window(
        Solid::new("game", 0xFF0000)
            .size(300, HEIGHT)
            .holding_pointer(holding),
    );
    session.move_window(window.id, 200, 150);
    session.focus(window.id);
    session.settle();
    (client, session.window(window.id))
}

fn middle(window: &WindowInfo) -> (f64, f64) {
    (
        f64::from(window.x + window.width / 2),
        f64::from(window.y + window.height - HEIGHT / 2),
    )
}

fn pointer(session: &Session, action: PointerAction) {
    session.request(Request::Pointer(action));
}

fn held(client: &Running) {
    client.heard().wait_for("the pointer held", |heard| {
        matches!(heard, Heard::Held(true))
    });
}

#[test]
fn a_locked_pointer_stays_and_the_window_hears_how_it_moves() {
    let session = Session::start();
    let (client, window) = open(&session, Holding::Locked);
    let (x, y) = middle(&window);
    pointer(&session, PointerAction::MoveTo { x, y });
    held(&client);
    let mark = client.heard().mark();
    pointer(&session, PointerAction::MoveBy { dx: 40.0, dy: 0.0 });
    client.heard().wait_since(
        mark,
        "the motion",
        |heard| matches!(heard, Heard::Relative { dx, .. } if (dx - 40.0).abs() < 1e-6),
    );
    session.settle();
    let heard = client.heard().heard().split_off(mark);
    assert!(
        !heard
            .iter()
            .any(|heard| matches!(heard, Heard::Pointer(Pointing::Motion(..)))),
        "{heard:?}"
    );
}

#[test]
fn a_confined_pointer_stays_within_its_window() {
    let session = Session::start();
    let (client, window) = open(&session, Holding::Confined);
    let (x, y) = middle(&window);
    pointer(&session, PointerAction::MoveTo { x, y });
    held(&client);
    pointer(&session, PointerAction::MoveBy { dx: 600.0, dy: 0.0 });
    let mark = client.heard().mark();
    pointer(&session, PointerAction::Press(BTN_LEFT));
    pointer(&session, PointerAction::Release(BTN_LEFT));
    client
        .heard()
        .wait_since(mark, "a press on the window", |heard| {
            matches!(heard, Heard::Pressed { .. })
        });
}

#[test]
fn a_window_let_go_of_gives_the_pointer_back() {
    let session = Session::start();
    let (client, window) = open(&session, Holding::Locked);
    let (x, y) = middle(&window);
    pointer(&session, PointerAction::MoveTo { x, y });
    held(&client);
    let _other = session.open_window(Solid::new("other", 0x0000FF).size(200, 100));
    client.heard().wait_for("the pointer let go", |heard| {
        matches!(heard, Heard::Held(false))
    });
}

#[test]
fn a_window_not_in_use_does_not_hold_the_pointer() {
    let session = Session::start();
    let (client, window) = open(&session, Holding::Locked);
    let (_other_client, other) = session.open_window(Solid::new("other", 0x0000FF).size(200, 100));
    session.move_window(other.id, 600, 400);
    session.focus(other.id);
    let (x, y) = middle(&window);
    pointer(&session, PointerAction::MoveTo { x, y });
    pointer(&session, PointerAction::MoveBy { dx: 10.0, dy: 0.0 });
    session.settle();
    assert!(
        !client
            .heard()
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Held(true)))
    );
}
