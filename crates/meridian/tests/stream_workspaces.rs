//! Another machine's display on a workspace of its own, after the last of
//! the session's: shown as it opens, with the input while it is, and ended
//! or connected again only by asking the client showing it.

use crate::support;
use meridian::control::{
    Fake, KeyAction, PointerAction, Request, Response, TouchAction, WindowInfo,
};
use support::{
    RED, SIZE, Session, Solid, assert_color, close_to,
    heard::{Heard, Pointing, Touching},
    solid::Running,
    stream_workspace::MeridianStreamWorkspaceV1,
    toplevels::{Listed, list},
    wait_until,
};
use wayland_client::{Connection, Proxy};

const ACCENT: [u8; 3] = [0x35, 0x84, 0xE4];
const RED_LOST: [u8; 3] = [107, 0, 0];

fn workspaces(session: &Session) -> (usize, usize) {
    match session.request(Request::Workspaces(None)) {
        Response::Workspaces { count, active } => (count, active),
        other => panic!("workspaces: {other:?}"),
    }
}

fn stream(session: &Session) -> (Running, WindowInfo, MeridianStreamWorkspaceV1) {
    let (client, window) = session.open_window(Solid::new("stream", 0xFF0000).streaming("Desk"));
    let Heard::StreamWorkspace(workspace) =
        client.heard().wait_for("the stream workspace", |heard| {
            matches!(heard, Heard::StreamWorkspace(_))
        })
    else {
        unreachable!()
    };
    client.heard().wait_for("its workspace shown", |heard| {
        *heard == Heard::StreamShown(true)
    });
    session.settle();
    (client, window, workspace)
}

fn flush(proxy: &impl Proxy) {
    let backend = proxy.backend().upgrade().expect("the client is connected");
    Connection::from_backend(backend)
        .flush()
        .expect("the request sent");
}

#[test]
fn a_stream_opens_shown_on_a_workspace_after_the_last() {
    let session = Session::start();
    let (_other, other) = session.open_window(Solid::new("other", 0x0000FF).size(300, 200));
    let (count, _) = workspaces(&session);
    let (client, window, _workspace) = stream(&session);
    assert_eq!(workspaces(&session), (count + 1, count + 1));
    assert_eq!(session.window(window.id).workspace as usize, count + 1);
    assert_color(&session.screenshot(), (SIZE.0 / 2, SIZE.1 / 2), RED);

    session.request(Request::Workspaces(Some(1)));
    client.heard().wait_for("its workspace hidden", |heard| {
        *heard == Heard::StreamShown(false)
    });
    // The session's own workspaces come and go ahead of it.
    let (_third, third) = session.open_window(Solid::new("third", 0x0000FF).size(300, 200));
    session.request(Request::MoveToWorkspace {
        window: third.id,
        workspace: meridian::control::WorkspaceTarget::Number(2),
    });
    session.settle();
    assert_eq!(workspaces(&session).0, count + 2);
    assert_eq!(session.window(window.id).workspace as usize, count + 2);
    assert_eq!(session.window(other.id).workspace, 1);
}

#[test]
fn a_stream_is_not_listed_as_an_app_s_window() {
    let session = Session::start();
    let listing = list(session.connect());
    let (_client, _window, _workspace) = stream(&session);
    let _after = session.open(Solid::new("after", 0x0000FF));
    let app = |heard: &Listed| match heard {
        Listed::Toplevel { app_id, .. } => Some(app_id.clone()),
        _ => None,
    };
    listing.heard().wait_for("the window after it", |heard| {
        app(heard).as_deref() == Some("after")
    });
    assert!(
        !listing
            .heard()
            .heard()
            .iter()
            .any(|heard| app(heard).as_deref() == Some("stream"))
    );
}

#[test]
fn a_window_opening_over_a_stream_goes_to_the_workspace_shown_before() {
    let session = Session::start();
    let (_client, window, _workspace) = stream(&session);
    let (_other, other) = session.open_window(Solid::new("other", 0x0000FF).size(300, 200));
    assert_eq!(session.window(other.id).workspace, 1);
    assert_ne!(session.window(window.id).workspace, 1);
}

#[test]
fn closing_a_stream_asks_its_client_and_leaves_it_open() {
    let session = Session::start();
    let (client, window, _workspace) = stream(&session);
    session.request(Request::Close(window.id));
    client.heard().wait_for("the ask to disconnect", |heard| {
        *heard == Heard::DisconnectAsked
    });
    session.settle();
    assert!(
        session
            .windows()
            .iter()
            .any(|listed| listed.id == window.id)
    );
}

#[test]
fn a_stream_thrown_down_in_the_overview_asks_its_client() {
    let session = Session::start();
    let (client, window, _workspace) = stream(&session);
    // Super goes to the other machine; the way out opens the overview.
    session.key("Super_L", KeyAction::Tap);
    session.settle();
    assert!(!overview_active(&session));
    session.chord(&["Super_L", "Insert"]);
    wait_until(|| overview_active(&session), "the overview open");
    session.settle();
    let card = session.window(window.id);
    let middle = (SIZE.0 / 2, SIZE.1 / 2);
    session.drag(middle, (middle.0, SIZE.1 - 2));
    client.heard().wait_for("the ask to disconnect", |heard| {
        *heard == Heard::DisconnectAsked
    });
    session.settle();
    assert_eq!(session.window(window.id).workspace, card.workspace);
}

fn lost(session: &Session, workspace: &MeridianStreamWorkspaceV1) -> ((i32, i32), (i32, i32)) {
    workspace.set_lost(
        "Desk cannot be reached".to_owned(),
        "Close".to_owned(),
        "Connect".to_owned(),
    );
    flush(workspace);
    wait_until(
        || close_to(session.screenshot().pixel(8, 8), RED_LOST),
        "the picture darkened",
    );
    let shot = &session.screenshot();
    let accent = |y| (0..SIZE.0).filter(move |&x| close_to(shot.pixel(x, y), ACCENT));
    let rows: Vec<i32> = (0..SIZE.1)
        .filter(|&y| accent(y).next().is_some())
        .collect();
    let (Some(&top), Some(&bottom)) = (rows.first(), rows.last()) else {
        panic!("no button in the accent");
    };
    assert!(top > SIZE.1 / 2 - 40, "the button at {top}");
    let y = i32::midpoint(top, bottom);
    let (Some(left), Some(right)) = (accent(y).next(), accent(y).next_back()) else {
        unreachable!()
    };
    // Left of it, past its edge and the darkened room between them.
    let darkened = |x: &i32| close_to(shot.pixel(*x, y), RED_LOST);
    let mut leftward = (0..left).rev().skip_while(|x| !darkened(x));
    let Some(close_right) = leftward.find(|x| !darkened(x)) else {
        panic!("no button left of the one in the accent");
    };
    let close_left = (0..close_right)
        .rev()
        .find(darkened)
        .expect("the darkened picture left of the buttons");
    // Wider than a letter, and in neither the accent nor the picture.
    assert!(close_right - close_left > 40, "{close_left}..{close_right}");
    let plain = shot.pixel(close_left + 8, y);
    assert!(
        !close_to(plain, ACCENT) && !close_to(plain, RED_LOST),
        "the button closing it is {plain:?}"
    );
    (
        (i32::midpoint(close_left, close_right), y),
        (i32::midpoint(left, right), y),
    )
}

#[test]
fn a_lost_stream_is_darkened_and_its_button_in_the_accent_asks_to_connect() {
    let session = Session::start();
    let (client, _window, workspace) = stream(&session);
    let (_, connect) = lost(&session, &workspace);
    let mark = client.heard().mark();
    session.click(connect.0, connect.1);
    client
        .heard()
        .wait_since(mark, "the ask to connect", |heard| {
            *heard == Heard::ConnectAsked
        });

    workspace.set_connected();
    flush(&workspace);
    wait_until(
        || close_to(session.screenshot().pixel(8, 8), [0xFF, 0, 0]),
        "the picture bright again",
    );
}

#[test]
fn a_lost_stream_s_close_button_ends_it() {
    let session = Session::start();
    let (client, _window, workspace) = stream(&session);
    let (close, _) = lost(&session, &workspace);
    let mark = client.heard().mark();
    session.click(close.0, close.1);
    client
        .heard()
        .wait_since(mark, "the stream ended", |heard| *heard == Heard::Ended);
    assert!(
        !client.heard().heard()[mark..].contains(&Heard::ConnectAsked),
        "asked to connect as well"
    );
}

#[test]
fn the_way_out_by_the_keyboard_leaves_a_lost_stream_too() {
    let session = Session::start();
    let (_client, _window, workspace) = stream(&session);
    lost(&session, &workspace);
    session.chord(&["Super_L", "Escape"]);
    wait_until(|| overview_active(&session), "the overview open");
}

#[test]
fn five_fingers_up_a_stream_open_the_overview() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (_client, _window, _workspace) = stream(&session);
    swipe_five(&session, (0.0, -40.0));
    wait_until(|| overview_active(&session), "the overview open");
}

#[test]
fn five_fingers_up_a_lost_stream_open_the_overview_too() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (_client, _window, workspace) = stream(&session);
    lost(&session, &workspace);
    swipe_five(&session, (0.0, -40.0));
    wait_until(|| overview_active(&session), "the overview open");
}

fn swipe_five(session: &Session, (dx, dy): (f64, f64)) {
    let at = |finger: u32, step: u32| {
        (
            200.0 + 60.0 * f64::from(finger) + dx * f64::from(step),
            500.0 + dy * f64::from(step),
        )
    };
    for finger in 0..5 {
        let (x, y) = at(finger, 0);
        session.request(Request::Touch(TouchAction::Down { finger, x, y }));
    }
    for step in 1..=10 {
        for finger in 0..5 {
            let (x, y) = at(finger, step);
            session.request(Request::Touch(TouchAction::Move { finger, x, y }));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for finger in 0..5 {
        session.request(Request::Touch(TouchAction::Up { finger }));
    }
}

#[test]
fn super_with_the_wheel_over_a_stream_goes_to_the_other_machine() {
    let session = Session::start();
    let (client, _window, _workspace) = stream(&session);
    let shown = workspaces(&session);
    let mark = client.heard().mark();
    session.key("Super_L", KeyAction::Press);
    session.request(Request::Pointer(PointerAction::Scroll {
        dx: 0.0,
        dy: -120.0,
    }));
    session.key("Super_L", KeyAction::Release);
    client.heard().wait_since(mark, "the wheel", |heard| {
        matches!(heard, Heard::Pointer(Pointing::Axis { vertical: true, .. }))
    });
    session.settle();
    assert_eq!(workspaces(&session), shown);
}

#[test]
fn five_fingers_across_a_stream_go_to_the_workspace_before_it() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (client, _window, _workspace) = stream(&session);
    let (count, shown) = workspaces(&session);
    swipe_five(&session, (50.0, 0.0));
    wait_until(
        || workspaces(&session) == (count, shown - 1),
        "the workspace before shown",
    );
    // Taken back from the other machine, which was touched first.
    client.heard().wait_for("the touches cancelled", |heard| {
        *heard == Heard::Touch(Touching::Cancel)
    });
    assert!(!overview_active(&session));
}

#[test]
fn super_and_control_with_the_wheel_leave_a_stream() {
    let session = Session::start();
    let (_client, _window, _workspace) = stream(&session);
    let (count, shown) = workspaces(&session);
    session.key("Super_L", KeyAction::Press);
    session.key("Control_L", KeyAction::Press);
    session.request(Request::Pointer(PointerAction::Scroll {
        dx: 0.0,
        dy: -120.0,
    }));
    session.key("Control_L", KeyAction::Release);
    session.key("Super_L", KeyAction::Release);
    wait_until(
        || workspaces(&session) == (count, shown - 1),
        "the workspace before shown",
    );
}

#[test]
fn a_stream_given_up_leaves_its_window_on_the_session_s_workspace() {
    let session = Session::start();
    let (_client, window, workspace) = stream(&session);
    workspace.destroy();
    flush(&workspace);
    wait_until(
        || session.window(window.id).workspace == 1,
        "the window on the first workspace",
    );
    // An empty one after it, as after any window.
    assert_eq!(workspaces(&session), (2, 1));
    session.settle();
    assert_color(&session.screenshot(), (SIZE.0 / 2, SIZE.1 / 2), RED);
}

#[test]
fn a_stream_s_card_shows_nothing_of_what_is_under_it() {
    let session = Session::start();
    let _stream = stream(&session);
    session.chord(&["Super_L", "Insert"]);
    wait_until(|| overview_active(&session), "the overview open");
    session.settle();
    let shot = session.screenshot();
    let x = SIZE.0 / 2;
    let edge = (0..SIZE.1 / 2)
        .rev()
        .find(|&y| shot.pixel(x, y) != RED)
        .expect("the top of the picture");
    let ring = (0..edge)
        .rev()
        .find(|&y| close_to(shot.pixel(x, y), ACCENT))
        .expect("the ring over the picture");
    let backdrop = shot.pixel(x, ring - 4);
    // No shadow between the ring and the picture, and the picture's edge
    // mixed with the backdrop alone, as far as it covers its pixel.
    for y in ring + 1..edge {
        assert_eq!(
            shot.pixel(x, y),
            backdrop,
            "between the ring and the picture at {y}"
        );
    }
    let [red, green, _] = shot.pixel(x, edge);
    let mixed = f64::from(red) / 255.0 + f64::from(green) / f64::from(backdrop[1]);
    assert!(
        (mixed - 1.0).abs() < 0.1,
        "the edge at {edge} is {red}, {green}"
    );
}

fn overview_active(session: &Session) -> bool {
    match session.request(Request::Overview(None)) {
        Response::Overview { active, .. } => active,
        other => panic!("overview: {other:?}"),
    }
}

const CLOSE: [u8; 3] = [235, 235, 235];

#[test]
fn a_stream_s_button_ending_it_shows_while_the_pointer_is_over_its_picture() {
    let session = Session::start();
    let _stream = stream(&session);
    session.chord(&["Super_L", "Insert"]);
    wait_until(|| overview_active(&session), "the overview open");
    session.settle();
    // Its picture in the strip, red as the stream is.
    let shot = session.screenshot();
    let red: Vec<(i32, i32)> = (0..SIZE.0)
        .flat_map(|x| (0..110).map(move |y| (x, y)))
        .filter(|&(x, y)| shot.pixel(x, y) == RED)
        .collect();
    let right = red.iter().map(|&(x, _)| x).max().expect("its picture");
    let top = red.iter().map(|&(_, y)| y).min().expect("its picture");
    let (left, bottom) = (red[0].0, red.iter().map(|&(_, y)| y).max().unwrap());
    // Under the cross in the middle of the button.
    let button = (right + 4, top + 3);
    let pointer_to = |(x, y): (i32, i32)| {
        session.request(Request::Pointer(meridian::control::PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        }));
        session.settle();
    };
    assert!(
        !close_to(shot.pixel(button.0, button.1), CLOSE),
        "shown at first"
    );
    pointer_to((i32::midpoint(left, right), i32::midpoint(top, bottom)));
    assert_color(&session.screenshot(), button, CLOSE);
    pointer_to((SIZE.0 / 2, SIZE.1 / 2));
    let shot = session.screenshot();
    assert!(
        !close_to(shot.pixel(button.0, button.1), CLOSE),
        "shown away from it"
    );
}

const DOCK_HEIGHT: i32 = 100;
const CHIP: [u8; 3] = [12, 12, 14];

#[test]
fn a_stream_s_chip_stays_above_the_dock() {
    let session = Session::start();
    let dock = session.open(Solid::new("dock", 0x3060C0).size(300, DOCK_HEIGHT).layered(
        support::solid::Layered {
            anchor: wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor::Bottom,
            ..support::solid::Layered::default()
        },
    ));
    dock.heard()
        .wait_for("the dock drawn", |heard| *heard == Heard::Drawn);
    session.request(Request::DockReach(DOCK_HEIGHT));
    let _stream = stream(&session);
    session.chord(&["Super_L", "Insert"]);
    wait_until(|| overview_active(&session), "the overview open");
    session.settle();
    let shot = session.screenshot();
    let (x, above) = (SIZE.0 / 2 - 30, SIZE.1 - DOCK_HEIGHT - 1);
    assert!(
        (0..above).any(|y| close_to(shot.pixel(x, y), CHIP)),
        "no chip over the dock"
    );
    assert_eq!(
        shot.pixel(x, above),
        shot.pixel(x + 200, above),
        "the chip reaches the dock"
    );
}

const KEEP: [u8; 3] = [71, 71, 75];
const END: [u8; 3] = [217, 51, 51];

fn thrown(session: &Session) -> (Running, (i32, i32), (i32, i32)) {
    let (client, _window, workspace) = stream(session);
    workspace.set_end_question(
        "Disconnect from Desk?".to_owned(),
        "Cancel".to_owned(),
        "Disconnect".to_owned(),
    );
    flush(&workspace);
    session.chord(&["Super_L", "Insert"]);
    wait_until(|| overview_active(session), "the overview open");
    session.settle();
    let middle = (SIZE.0 / 2, SIZE.1 / 2);
    session.drag(middle, (middle.0, SIZE.1 - 2));
    wait_until(
        || session.screenshot().pixel(middle.0, middle.1) != RED,
        "the card away",
    );
    session.settle();
    let shot = session.screenshot();
    let found: Vec<(i32, i32)> = (0..SIZE.0)
        .flat_map(|x| (130..SIZE.1).map(move |y| (x, y)))
        .filter(|&(x, y)| close_to(shot.pixel(x, y), END))
        .collect();
    let (xs, ys): (Vec<i32>, Vec<i32>) = found.into_iter().unzip();
    let span = |all: &[i32]| {
        let ends = (all.iter().min().copied(), all.iter().max().copied());
        let (Some(least), Some(most)) = ends else {
            panic!("no button");
        };
        (least, most)
    };
    let ((left, right), (top, bottom)) = (span(&xs), span(&ys));
    let y = i32::midpoint(top, bottom);
    // The button keeping it is beside it, on its left.
    let keep: Vec<i32> = (0..left)
        .filter(|&x| close_to(shot.pixel(x, y), KEEP))
        .collect();
    let keep = span(&keep);
    (
        client,
        (i32::midpoint(keep.0, keep.1), y),
        (i32::midpoint(left, right), y),
    )
}

#[test]
fn a_stream_s_card_thrown_down_asks_in_its_place_and_comes_back_kept() {
    let session = Session::start();
    let (client, keep, _end) = thrown(&session);
    let mark = client.heard().mark();
    session.click(keep.0, keep.1);
    wait_until(
        || session.screenshot().pixel(SIZE.0 / 2, SIZE.1 / 2) == RED,
        "the card back",
    );
    session.settle();
    assert!(
        !client
            .heard()
            .heard()
            .iter()
            .skip(mark)
            .any(|heard| matches!(heard, Heard::DisconnectAsked | Heard::Ended)),
        "the stream ended"
    );
}

#[test]
fn a_stream_ended_in_its_card_s_place_tells_its_client() {
    let session = Session::start();
    let (client, _keep, end) = thrown(&session);
    let mark = client.heard().mark();
    session.click(end.0, end.1);
    client
        .heard()
        .wait_since(mark, "the stream ended", |heard| *heard == Heard::Ended);
}
