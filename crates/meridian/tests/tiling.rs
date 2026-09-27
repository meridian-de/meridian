//! Windows dropped against the edges of an output: halves at its sides,
//! quarters at its corners, all of it at its top; and laid out from the snap
//! layouts under the maximize button.

mod support;

use std::{thread, time::Duration};

use meridian::{
    control::{PointerAction, Request, WindowInfo},
    settings::WindowButton,
};

use support::{BACKGROUND, Session, Solid, close_to, frame, solid::Running};

const BTN_LEFT: u32 = 0x110;
const WIDTH: i32 = support::SIZE.0;
const HEIGHT: i32 = support::SIZE.1;

fn open(session: &Session) -> (Running, WindowInfo, (i32, i32)) {
    let (client, window) = session.open_window(Solid::new("tiled", 0xFF0000).size(300, 200));
    session.move_window(window.id, 300, 200);
    session.settle();
    (client, session.window(window.id), (450, 220))
}

const MAXIMIZE: (i32, i32) = (600 - 52, 220);
const MIDDLE_THIRD: (i32, i32) = (630, 270);

fn with_maximize_buttons(session: &Session) {
    session.change_settings(|desktop| {
        desktop.look.buttons.right = vec![WindowButton::Close, WindowButton::Maximize];
    });
}

fn rest_on_maximize(session: &Session) {
    point_at(session, MAXIMIZE);
    thread::sleep(Duration::from_millis(500));
    session.settle();
}

fn point_at(session: &Session, (x, y): (i32, i32)) {
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(x),
        y: f64::from(y),
    }));
}

#[test]
fn dropped_at_a_side_a_window_covers_that_half() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), (0, 0, WIDTH / 2, HEIGHT));
    session.drag((100, 20), (WIDTH - 1, 300));
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (WIDTH / 2, 0, WIDTH / 2, HEIGHT)
    );
}

#[test]
fn dropped_at_a_corner_a_window_covers_that_quarter() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (WIDTH - 1, HEIGHT - 10));
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (WIDTH / 2, HEIGHT / 2, WIDTH / 2, HEIGHT / 2)
    );
    session.drag((WIDTH / 2 + 100, HEIGHT / 2 + 20), (20, 0));
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (0, 0, WIDTH / 2, HEIGHT / 2)
    );
}

#[test]
fn dropped_at_the_top_a_window_maximizes() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (WIDTH / 2, 0));
    session.settle();
    let dropped = session.window(window.id);
    assert!(dropped.maximized);
    assert_eq!(frame(&dropped), (0, 0, WIDTH, HEIGHT));
}

#[test]
fn dragged_away_a_tiled_window_takes_back_its_size() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    session.drag((200, 20), (500, 300));
    session.settle();
    let dragged = session.window(window.id);
    assert_eq!(
        (dragged.width, dragged.height),
        (window.width, window.height)
    );
    // Held where it was grabbed: as far along its width, 20 pixels down.
    assert_eq!(
        (dragged.x, dragged.y),
        (500 - 200 * window.width / (WIDTH / 2), 280)
    );
}

#[test]
fn held_at_a_side_a_window_shows_where_it_goes() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    let spot = (WIDTH / 4, HEIGHT - 40);
    assert!(close_to(
        session.screenshot().pixel(spot.0, spot.1),
        BACKGROUND
    ));
    point_at(&session, grip);
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    point_at(&session, (200, 300));
    point_at(&session, (0, 300));
    session.settle();
    let held = session.screenshot().pixel(spot.0, spot.1);
    assert!(!close_to(held, BACKGROUND), "no preview: {held:02x?}");
    point_at(&session, (200, 300));
    session.settle();
    assert!(close_to(
        session.screenshot().pixel(spot.0, spot.1),
        BACKGROUND
    ));
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    session.settle();
    let (_, _, width, height) = frame(&session.window(window.id));
    assert_eq!((width, height), (window.width, window.height));
}

#[test]
fn without_edge_tiling_a_window_is_dropped_as_it_is() {
    let session = Session::start();
    session.change_settings(|desktop| desktop.behaviour.edge_tiling = false);
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (-150, 280, window.width, window.height)
    );
}

#[test]
fn a_part_of_a_snap_layout_clicked_lays_the_window_there() {
    let session = Session::start();
    with_maximize_buttons(&session);
    let (_client, window, _) = open(&session);
    let (x, y) = MIDDLE_THIRD;
    assert!(close_to(session.screenshot().pixel(x, y), BACKGROUND));
    rest_on_maximize(&session);
    assert!(!close_to(session.screenshot().pixel(x, y), BACKGROUND));
    session.click(x, y);
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (WIDTH / 3, 0, WIDTH * 2 / 3 - WIDTH / 3, HEIGHT)
    );
}

#[test]
fn snap_layouts_go_once_the_pointer_leaves_them() {
    let session = Session::start();
    with_maximize_buttons(&session);
    let (_client, window, _) = open(&session);
    rest_on_maximize(&session);
    let (x, y) = MIDDLE_THIRD;
    point_at(&session, (x, 500));
    session.settle();
    assert!(close_to(session.screenshot().pixel(x, y), BACKGROUND));
    session.click(x, y);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), frame(&window));
}

#[test]
fn without_snap_layouts_the_maximize_button_shows_none() {
    let session = Session::start();
    with_maximize_buttons(&session);
    session.change_settings(|desktop| desktop.behaviour.snap_layouts = false);
    let (_client, _window, _) = open(&session);
    rest_on_maximize(&session);
    let (x, y) = MIDDLE_THIRD;
    assert!(close_to(session.screenshot().pixel(x, y), BACKGROUND));
}
