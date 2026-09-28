//! Touchpad gestures over a window reach its app, as pinching to zoom and
//! swiping back with four fingers do; three belong to the desktop.

mod support;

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
