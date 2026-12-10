//! The keyboard and pointer taken for an app once the pointer crosses a
//! barrier at the edge of the layout, as the input capture portal sets up
//! for apps sharing them with another computer, and given back.

use crate::support;
use meridian::control::{PointerAction, Request};
use support::{
    Heard, Session, Solid,
    displays::{self, Ask, Outcome},
    input_capture::{Capability, Capturer, Received},
    locker::Locker,
    solid::Running,
};

const KEY_B: u32 = 48;
const BUTTON_LEFT: u32 = 272;
const AMBER: u32 = 0xFFBF00;
const RIGHT_EDGE: u32 = 1;

fn pointer(session: &Session, action: PointerAction) {
    session.request(Request::Pointer(action));
}

fn set_up(session: &Session) -> (Running, Capturer) {
    let (client, window) = session.open_window(Solid::new("editor", 0xFFFFFF).with_input());
    session.focus(window.id);
    let (width, height) = session.size;
    let mut capturer = Capturer::connect(session.connect(), Capability::all());
    let refused = capturer.set_barriers(&[(RIGHT_EDGE, (width, 0), (width, height - 1))]);
    assert_eq!(refused, [] as [u32; 0]);
    capturer.enable();
    capturer.listen(2);
    (client, capturer)
}

fn push_right(session: &Session) {
    let (width, _) = session.size;
    pointer(
        session,
        PointerAction::MoveTo {
            x: f64::from(width - 10),
            y: 300.0,
        },
    );
    pointer(session, PointerAction::MoveBy { dx: 40.0, dy: 0.0 });
}

fn pressed(heard: &Heard, code: u32) -> bool {
    *heard
        == Heard::Key {
            code,
            pressed: true,
        }
}

#[test]
fn crossing_a_barrier_takes_the_input_to_the_app() {
    let session = Session::start();
    let (client, mut capturer) = set_up(&session);
    push_right(&session);
    let (activation, barrier, x, y) = capturer.wait_activated();
    assert_eq!(barrier, RIGHT_EDGE);
    assert_eq!((x, y), (f64::from(session.size.0 - 1), 300.0));
    capturer.wait_for("taking the input", |received| {
        *received == Received::Started
    });

    session.type_text("b");
    capturer.wait_for("a key", |received| {
        *received
            == Received::Key {
                key: KEY_B,
                pressed: true,
            }
    });
    pointer(&session, PointerAction::Press(BUTTON_LEFT));
    pointer(&session, PointerAction::Release(BUTTON_LEFT));
    capturer.wait_for("a button", |received| {
        *received
            == Received::Button {
                button: BUTTON_LEFT,
                pressed: false,
            }
    });
    pointer(&session, PointerAction::MoveBy { dx: 5.0, dy: 5.0 });
    capturer.wait_for("motion", |received| *received == Received::Motion);
    assert!(
        !client
            .heard()
            .heard()
            .iter()
            .any(|heard| pressed(heard, KEY_B))
    );

    capturer.release_at(activation, 100.0, 120.0);
    assert_eq!(capturer.wait_deactivated(), (activation, 100.0, 120.0));
    capturer.wait_for("giving the input back", |received| {
        *received == Received::Stopped
    });
    session.type_text("b");
    client
        .heard()
        .wait_for("the key in the window", |heard| pressed(heard, KEY_B));
}

#[test]
fn barriers_off_the_layouts_edge_are_refused() {
    let session = Session::start();
    let (width, height) = session.size;
    let mut capturer = Capturer::connect(session.connect(), Capability::all());
    let refused = capturer.set_barriers(&[
        (1, (width, 0), (width, height - 1)),
        (2, (width / 2, 0), (width / 2, height - 1)),
        (3, (0, 0), (10, 10)),
        (4, (0, 0), (0, height)),
    ]);
    assert_eq!(refused, [2, 3, 4]);
}

#[test]
fn a_barrier_takes_nothing_until_enabled() {
    let session = Session::start();
    let (width, height) = session.size;
    let mut capturer = Capturer::connect(session.connect(), Capability::all());
    capturer.set_barriers(&[(RIGHT_EDGE, (width, 0), (width, height - 1))]);
    push_right(&session);
    session.settle();
    assert!(!capturer.activated());
}

#[test]
fn the_shortcut_taking_the_keys_back_gives_the_input_back() {
    let session = Session::start();
    let (client, mut capturer) = set_up(&session);
    push_right(&session);
    let (activation, ..) = capturer.wait_activated();
    session.chord(&["Super_L", "Escape"]);
    assert_eq!(capturer.wait_deactivated().0, activation);
    session.type_text("b");
    client
        .heard()
        .wait_for("the key in the window", |heard| pressed(heard, KEY_B));
}

#[test]
fn the_lock_gives_the_input_back() {
    let session = Session::start();
    let (_client, mut capturer) = set_up(&session);
    push_right(&session);
    capturer.wait_activated();
    let locker = Locker::lock(session.connect(), AMBER);
    locker.wait_locked();
    capturer.wait_deactivated();
}

#[test]
fn a_display_changing_takes_the_barriers_away() {
    let session = Session::start();
    let (_client, mut capturer) = set_up(&session);
    let name = session.outputs()[0].name.clone();
    let ask = Ask {
        scale: Some(2.0),
        ..Ask::default()
    };
    let outcome = displays::configure(session.connect(), &name, &ask, false);
    assert_eq!(outcome, Outcome::Succeeded);
    capturer.wait_disabled();
    push_right(&session);
    session.settle();
    assert!(!capturer.activated());
}
