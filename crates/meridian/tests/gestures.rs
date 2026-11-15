//! Touchpad gestures over a window reach its app, as pinching to zoom and
//! swiping back with four fingers do; three belong to the desktop, and
//! spread apart or pinched take the window in use into fullscreen and out.

use crate::support;
use meridian::control::{PointerAction, Request};

use support::{Heard, Session, Solid, heard::Gesturing, solid::Running};

fn over_a_window(session: &Session) -> Running {
    let (client, window) = session.open_window(Solid::new("viewer", 0x3584E4).hearing_gestures());
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(window.x + window.width / 2),
        y: f64::from(window.y + window.height / 2),
    }));
    session.settle();
    client
}

fn gestures_since(client: &Running, mark: usize, last: &Gesturing) -> Vec<Gesturing> {
    client
        .heard()
        .wait_since(mark, "the gesture's end", |heard| {
            *heard == Heard::Gesture(last.clone())
        });
    client
        .heard()
        .heard()
        .split_off(mark)
        .into_iter()
        .filter_map(|heard| match heard {
            Heard::Gesture(gesture) => Some(gesture),
            _ => None,
        })
        .collect()
}

#[test]
fn a_four_finger_swipe_over_a_window_reaches_its_app() {
    let session = Session::start();
    let client = over_a_window(&session);
    let mark = client.heard().mark();
    session.request(Request::Pointer(PointerAction::Swipe {
        fingers: 4,
        dx: 40.0,
        dy: -10.0,
    }));
    let end = Gesturing::SwipeEnd { cancelled: false };
    assert_eq!(
        gestures_since(&client, mark, &end),
        [
            Gesturing::SwipeBegin { fingers: 4 },
            Gesturing::SwipeUpdate {
                dx: 40.0,
                dy: -10.0
            },
            end,
        ]
    );
}

#[test]
fn a_three_finger_swipe_over_a_window_stays_with_the_desktop() {
    let session = Session::start();
    let client = over_a_window(&session);
    let mark = client.heard().mark();
    session.request(Request::Pointer(PointerAction::Swipe {
        fingers: 3,
        dx: 40.0,
        dy: -10.0,
    }));
    session.request(Request::Pointer(PointerAction::Swipe {
        fingers: 4,
        dx: 5.0,
        dy: 5.0,
    }));
    let end = Gesturing::SwipeEnd { cancelled: false };
    assert_eq!(
        gestures_since(&client, mark, &end),
        [
            Gesturing::SwipeBegin { fingers: 4 },
            Gesturing::SwipeUpdate { dx: 5.0, dy: 5.0 },
            end,
        ]
    );
}

#[test]
fn a_pinch_over_a_window_reaches_its_app() {
    let session = Session::start();
    let client = over_a_window(&session);
    let mark = client.heard().mark();
    session.request(Request::Pointer(PointerAction::Pinch {
        fingers: 2,
        scale: 1.5,
        rotation: 10.0,
    }));
    let end = Gesturing::PinchEnd { cancelled: false };
    assert_eq!(
        gestures_since(&client, mark, &end),
        [
            Gesturing::PinchBegin { fingers: 2 },
            Gesturing::PinchUpdate {
                scale: 1.5,
                rotation: 10.0
            },
            end,
        ]
    );
}

#[test]
fn three_fingers_spread_make_the_window_in_use_fullscreen_and_a_pinch_takes_it_back() {
    let session = Session::start();
    let client = over_a_window(&session);
    let window = session.windows()[0].id;
    let mark = client.heard().mark();
    let pinch = |scale| {
        session.request(Request::Pointer(PointerAction::Pinch {
            fingers: 3,
            scale,
            rotation: 0.0,
        }));
        session.settle();
    };
    pinch(1.6);
    assert!(session.window(window).fullscreen, "spread: not fullscreen");
    pinch(1.6);
    assert!(session.window(window).fullscreen, "spread again: left it");
    pinch(0.6);
    assert!(
        !session.window(window).fullscreen,
        "pinched: still fullscreen"
    );
    pinch(1.05);
    assert!(!session.window(window).fullscreen, "a small spread fired");
    session.request(Request::Pointer(PointerAction::Pinch {
        fingers: 2,
        scale: 1.5,
        rotation: 0.0,
    }));
    let end = Gesturing::PinchEnd { cancelled: false };
    assert_eq!(
        gestures_since(&client, mark, &end)[0],
        Gesturing::PinchBegin { fingers: 2 },
        "the app heard three fingers"
    );
}
