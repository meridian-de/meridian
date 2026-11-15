//! Windows dropped against the edges of an output: halves at its sides,
//! quarters at its corners, all of it at its top; and laid out from the snap
//! layouts under the maximize button.

use crate::support;
use std::{thread, time::Duration};

use meridian::{
    control::{PointerAction, Request, Switch, WindowInfo},
    settings::{Animations, TileGaps, WindowBorder, WindowButton},
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

use support::{
    BACKGROUND, Session, Solid, close_to, frame,
    solid::{Layered, Running, relayer},
};

const BTN_LEFT: u32 = 0x110;
const WIDTH: i32 = support::SIZE.0;
const HEIGHT: i32 = support::SIZE.1;
/// The room kept around tiles unless set otherwise.
const GAP: i32 = 8;

fn part(length: i32, from: i32, to: i32) -> (i32, i32) {
    let inside = length - 2 * GAP;
    let split = |sixths: i32| match sixths {
        3 => inside / 2,
        2 => inside / 3,
        4 => inside * 2 / 3,
        _ => inside * sixths / 6,
    };
    let start = split(from) + if from == 0 { 0 } else { GAP - GAP / 2 };
    let end = split(to) - if to == 6 { 0 } else { GAP / 2 };
    (GAP + start, end - start)
}

fn tile(across: (i32, i32), down: (i32, i32)) -> (i32, i32, i32, i32) {
    let ((x, width), (y, height)) = (
        part(WIDTH, across.0, across.1),
        part(HEIGHT, down.0, down.1),
    );
    (x, y, width, height)
}

fn open(session: &Session) -> (Running, WindowInfo, (i32, i32)) {
    let (client, window) = session.open_window(Solid::new("tiled", 0xFF0000).size(300, 200));
    session.move_window(window.id, 300, 200);
    session.settle();
    (client, session.window(window.id), (450, 220))
}

const MAXIMIZE: (i32, i32) = (600 - 48, 220);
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
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (0, 6)));
    session.drag((100, 20), (WIDTH - 1, 300));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((3, 6), (0, 6)));
}

#[test]
fn dropped_at_a_corner_a_window_covers_that_quarter() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (WIDTH - 1, HEIGHT - 10));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((3, 6), (3, 6)));
    session.drag((WIDTH / 2 + 100, HEIGHT / 2 + 20), (20, 0));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (0, 3)));
}

#[test]
fn dropped_at_the_top_a_window_covers_the_screen() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (WIDTH / 2, 0));
    session.settle();
    let dropped = session.window(window.id);
    assert!(dropped.maximized);
    assert_eq!(frame(&dropped), tile((0, 6), (0, 6)));
}

#[test]
fn a_window_taking_only_sizes_it_is_held_to_fills_its_tile_all_the_same() {
    let session = Session::start();
    let (_client, window) = session.open_window(
        Solid::new("held", 0xFF0000)
            .size(300, 200)
            .taking_only_held_sizes(),
    );
    session.move_window(window.id, 300, 200);
    session.settle();
    session.drag((450, 220), (0, 300));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (0, 6)));
    session.maximize(window.id, Switch::On);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 6), (0, 6)));
}

#[test]
fn without_room_around_tiles_a_window_dropped_at_the_top_maximizes() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.tile_gaps = TileGaps::default();
    });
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
    let (x, y, width, _) = tile((0, 3), (0, 6));
    session.drag((200, y + 20), (500, 300));
    session.settle();
    let dragged = session.window(window.id);
    assert_eq!(
        (dragged.width, dragged.height),
        (window.width, window.height)
    );
    // Held where it was grabbed: as far along its width, 20 pixels down.
    assert_eq!(
        (dragged.x, dragged.y),
        (500 - (200 - x) * window.width / width, 280)
    );
}

#[test]
fn a_window_dropped_at_a_side_goes_back_where_it_was_taken_from() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    session.chord(&["Super_L", "Down"]);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), frame(&window));
}

#[test]
fn a_tiled_window_back_from_fullscreen_is_in_its_tile_again() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    session.fullscreen(window.id, Switch::On);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), (0, 0, WIDTH, HEIGHT));
    session.fullscreen(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (0, 6)));
}

#[test]
fn tiles_follow_the_room_kept_between_and_around_them() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    session.change_settings(|desktop| {
        desktop.behaviour.tile_gaps = TileGaps {
            inner: 0,
            outer: 16,
        };
    });
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (16, 16, (WIDTH - 32) / 2, HEIGHT - 32)
    );
    session.change_settings(|desktop| desktop.behaviour.tile_gaps = TileGaps::default());
    session.settle();
    assert_eq!(frame(&session.window(window.id)), (0, 0, WIDTH / 2, HEIGHT));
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
fn held_at_a_side_a_window_shows_where_it_goes_on_glass() {
    let session = Session::start();
    let (_behind_client, behind) =
        session.open_window(Solid::new("behind", 0xFF0000).size(200, 400));
    session.move_window(behind.id, 0, 100);
    let (_client, _window, grip) = open(&session);
    let redness = |x: i32| {
        let [red, green, _] = session.screenshot().pixel(x, 400);
        i32::from(red) - i32::from(green)
    };
    let mut steps = Vec::new();
    for glass in [false, true] {
        session.change_settings(|desktop| desktop.glass = glass);
        point_at(&session, grip);
        session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
        point_at(&session, (200, 300));
        point_at(&session, (0, 300));
        session.settle();
        steps.push((redness(196), redness(204)));
        point_at(&session, grip);
        session.settle();
        session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
        session.settle();
    }
    let [(sharp_in, sharp_out), (blurred_in, blurred_out)] = steps[..] else {
        unreachable!()
    };
    assert!(sharp_in - sharp_out > 100, "the wash blurs: {steps:?}");
    assert!(
        blurred_in - blurred_out < (sharp_in - sharp_out) / 2,
        "the edge shows sharp through the glass: {steps:?}"
    );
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
    assert_eq!(frame(&session.window(window.id)), tile((2, 4), (0, 6)));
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
fn snap_layouts_fade_out_rather_than_go_at_once() {
    let session = Session::start();
    with_maximize_buttons(&session);
    let (_client, _window, _) = open(&session);
    rest_on_maximize(&session);
    let (x, y) = MIDDLE_THIRD;
    let shown = session.screenshot().pixel(x, y);
    session.change_settings(|desktop| {
        desktop.animations = Animations {
            enabled: true,
            speed: 0.1,
            ..Animations::default()
        };
    });
    point_at(&session, (x, 500));
    let going = session.screenshot().pixel(x, y);
    assert!(!close_to(going, BACKGROUND), "{going:02x?} of {shown:02x?}");
    session.settle();
    assert!(close_to(session.screenshot().pixel(x, y), BACKGROUND));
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

#[test]
fn windows_tiled_side_by_side_resize_together() {
    let session = Session::start();
    let (_left_client, left, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    let (_right_client, right) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(right.id, 600, 300);
    session.settle();
    session.drag((750, 320), (WIDTH - 1, 300));
    session.settle();
    let ((x, y, width, height), beside) = (tile((0, 3), (0, 6)), tile((3, 6), (0, 6)));
    assert_eq!(frame(&session.window(left.id)), (x, y, width, height));
    assert_eq!(frame(&session.window(right.id)), beside);

    // The edge between them, in the room between them.
    session.drag((x + width + 3, HEIGHT / 2), (x + width + 63, HEIGHT / 2));
    session.settle();
    assert_eq!(frame(&session.window(left.id)), (x, y, width + 60, height));
    assert_eq!(
        frame(&session.window(right.id)),
        (beside.0 + 60, beside.1, beside.2 - 60, beside.3)
    );
}

#[test]
fn tiles_resize_together_from_the_middle_of_a_wide_room_between_them() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.tile_gaps = TileGaps {
            inner: 40,
            outer: GAP,
        };
    });
    let (_left_client, left, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    let (_right_client, right) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(right.id, 600, 300);
    session.settle();
    session.drag((750, 320), (WIDTH - 1, 300));
    session.settle();
    let (before, beside) = (
        frame(&session.window(left.id)),
        frame(&session.window(right.id)),
    );
    assert_eq!(beside.0 - (before.0 + before.2), 40);

    let middle = before.0 + before.2 + 20;
    session.drag((middle, HEIGHT / 2), (middle + 60, HEIGHT / 2));
    session.settle();
    assert_eq!(
        frame(&session.window(left.id)),
        (before.0, before.1, before.2 + 60, before.3)
    );
    assert_eq!(
        frame(&session.window(right.id)),
        (beside.0 + 60, beside.1, beside.2 - 60, beside.3)
    );
}

#[test]
fn tiled_from_the_keyboard_a_window_takes_the_room_a_resized_tile_leaves() {
    let session = Session::start();
    let (_left_client, left, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    let (_right_client, right) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(right.id, 600, 300);
    session.settle();
    session.drag((750, 320), (WIDTH - 1, 300));
    session.settle();
    let (x, y, width, height) = tile((0, 3), (0, 6));
    session.drag((x + width + 3, HEIGHT / 2), (x + width - 97, HEIGHT / 2));
    session.settle();

    session.focus(left.id);
    session.chord(&["Super_L", "Down"]);
    session.settle();
    session.chord(&["Super_L", "Left"]);
    session.settle();
    assert_eq!(frame(&session.window(left.id)), (x, y, width - 100, height));
    // From the other side, back to floating.
    session.chord(&["Super_L", "Right"]);
    session.settle();
    assert!(session.window(left.id).width < width - 100);
}

fn lagging_beside(session: &Session, solid: Solid) -> (Running, Running, WindowInfo) {
    let (lagging_client, lagging) = session.open_window(solid.size(300, 200));
    session.move_window(lagging.id, 300, 200);
    session.settle();
    session.drag((450, 220), (0, 300));
    let (x, y, width, height) = tile((0, 3), (0, 6));
    support::wait_until(
        || frame(&session.window(lagging.id)) == (x, y, width, height),
        "the lagging window in its tile",
    );
    let (right_client, right) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(right.id, 600, 300);
    session.settle();
    session.drag((750, 320), (WIDTH - 1, 300));
    session.settle();
    session.focus(lagging.id);
    session.settle();
    (lagging_client, right_client, lagging)
}

#[test]
fn a_tile_slow_to_shrink_is_not_drawn_over_the_one_beside_it() {
    let session = Session::start();
    let (_lagging, _right, window) =
        lagging_beside(&session, Solid::new("lagging", 0xFF0000).lagging(60));
    let (x, _, width, _) = tile((0, 3), (0, 6));
    session.drag((x + width + 3, HEIGHT / 2), (x + width - 57, HEIGHT / 2));
    thread::sleep(Duration::from_millis(100));
    let shot = session.screenshot();
    assert_eq!(
        session.window(window.id).width,
        width,
        "it took its size at once"
    );
    support::assert_color(&shot, (x + width - 20, HEIGHT / 2), [0x00, 0xFF, 0x00]);
}

#[test]
fn a_tile_drawn_on_a_subsurface_slow_to_shrink_is_cut_round_to_its_tile() {
    let session = Session::start();
    let (_lagging, _right, _) = lagging_beside(
        &session,
        Solid::new("lagging", 0xFF0000).lagging(60).on_subsurface(),
    );
    let (x, y, width, height) = tile((0, 3), (0, 6));
    session.drag((x + width + 3, HEIGHT / 2), (x + width - 57, HEIGHT / 2));
    thread::sleep(Duration::from_millis(100));
    let shot = session.screenshot();
    // Its corner where its tile ends now, and nothing of it past that.
    let corner = shot.pixel(x + width - 61, y + height - 1);
    assert!(!close_to(corner, [0xFF, 0x00, 0x00]), "square: {corner:?}");
    support::assert_color(&shot, (x + width - 20, HEIGHT / 2), [0x00, 0xFF, 0x00]);
}

#[test]
fn dropped_at_a_side_a_window_takes_the_room_a_quarter_there_leaves() {
    let session = Session::start();
    let (_quarter_client, quarter, grip) = open(&session);
    session.drag(grip, (20, 0));
    session.settle();
    assert_eq!(frame(&session.window(quarter.id)), tile((0, 3), (0, 3)));
    let (_client, window) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(window.id, 600, 300);
    session.settle();
    session.drag((750, 320), (0, HEIGHT / 2));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (3, 6)));
}

#[test]
fn dropped_at_a_side_a_window_takes_the_room_a_wider_half_leaves() {
    let session = Session::start();
    let (_right_client, right, grip) = open(&session);
    session.drag(grip, (WIDTH - 1, HEIGHT / 2));
    session.settle();
    let (x, y, width, height) = tile((3, 6), (0, 6));
    session.drag((x - 3, HEIGHT / 2), (x - 63, HEIGHT / 2));
    session.settle();
    assert_eq!(
        frame(&session.window(right.id)),
        (x - 60, y, width + 60, height)
    );
    let (_client, window) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(window.id, 100, 300);
    session.settle();
    session.drag((250, 320), (0, HEIGHT / 2));
    session.settle();
    let (left_x, left_y, left_width, left_height) = tile((0, 3), (0, 6));
    assert_eq!(
        frame(&session.window(window.id)),
        (left_x, left_y, left_width - 60, left_height)
    );
}

#[test]
fn touching_tiles_resize_from_a_strip_centred_where_they_meet() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.tile_gaps = TileGaps::default();
    });
    let (_left_client, left, grip) = open(&session);
    session.drag(grip, (0, HEIGHT / 2));
    session.settle();
    let (_right_client, right) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(right.id, 600, 300);
    session.settle();
    session.drag((750, 320), (WIDTH - 1, HEIGHT / 2));
    session.settle();
    let seam = WIDTH / 2;
    assert_eq!(frame(&session.window(left.id)), (0, 0, seam, HEIGHT));
    assert!(session.window(right.id).focused);

    // Into the one on top, beside where they meet.
    session.drag((seam + 3, HEIGHT / 2), (seam + 33, HEIGHT / 2));
    session.settle();
    assert_eq!(frame(&session.window(left.id)), (0, 0, seam + 30, HEIGHT));
    assert_eq!(
        frame(&session.window(right.id)),
        (seam + 30, 0, WIDTH - seam - 30, HEIGHT)
    );

    // Further into the one below, past the strip, the press is its own.
    let seam = seam + 30;
    session.click(seam - 8, HEIGHT / 2);
    session.settle();
    assert!(session.window(left.id).focused);
    assert_eq!(frame(&session.window(left.id)), (0, 0, seam, HEIGHT));
}

#[test]
fn a_click_beside_a_tile_at_the_screen_s_edge_goes_to_the_window_behind() {
    let session = Session::start();
    let (_behind_client, behind) =
        session.open_window(Solid::new("behind", 0x0000FF).size(300, 200));
    session.move_window(behind.id, 0, 200);
    session.settle();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, HEIGHT / 2));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (0, 6)));
    assert!(!session.window(behind.id).focused);

    session.click(GAP / 2, 300);
    session.settle();
    assert!(session.window(behind.id).focused);
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (0, 6)));
}

#[test]
fn dropped_where_a_narrowed_tile_lies_a_window_goes_over_it() {
    let session = Session::start();
    let (_left_client, left, grip) = open(&session);
    session.drag(grip, (0, HEIGHT / 2));
    session.settle();
    let (x, y, width, height) = tile((0, 3), (0, 6));
    session.drag((x + width + 3, HEIGHT / 2), (x + width - 97, HEIGHT / 2));
    session.settle();
    let narrowed = (x, y, width - 100, height);
    assert_eq!(frame(&session.window(left.id)), narrowed);

    let (_client, window) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(window.id, 600, 300);
    session.settle();
    session.drag((750, 320), (0, HEIGHT / 2));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), narrowed);
}

#[test]
fn a_tile_resized_keeps_its_edges_against_the_screen() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, HEIGHT / 2));
    session.settle();
    let (x, y, width, height) = tile((0, 3), (0, 6));
    assert_eq!(frame(&session.window(window.id)), (x, y, width, height));

    session.drag(
        (x + width + 3, y + height - 3),
        (x + width + 63, y + height - 63),
    );
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (x, y, width + 60, height)
    );
    session.drag((x - 3, HEIGHT / 2), (x + 57, HEIGHT / 2));
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (x, y, width + 60, height)
    );
}

fn main_and_two_beside(session: &Session) -> Vec<(Running, WindowInfo)> {
    let (client, main, grip) = open(session);
    session.drag(grip, (0, 300));
    session.settle();
    let mut windows = vec![(client, main)];
    for (app_id, color, y) in [("above", 0x00FF00, 10), ("below", 0x0000FF, HEIGHT - 10)] {
        let (client, window) = session.open_window(Solid::new(app_id, color).size(300, 200));
        session.move_window(window.id, 600, 400);
        session.settle();
        session.drag((750, 420), (WIDTH - 1, y));
        session.settle();
        windows.push((client, window));
    }
    windows
}

fn resize_main_and_two_beside(session: &Session, [main, above, below]: [&WindowInfo; 3]) {
    let (x, y, width, height) = tile((0, 3), (0, 6));
    let (top, bottom) = (tile((3, 6), (0, 3)), tile((3, 6), (3, 6)));
    assert_eq!(frame(&session.window(above.id)), top);
    assert_eq!(frame(&session.window(below.id)), bottom);

    let resized = || {
        assert_eq!(frame(&session.window(main.id)), (x, y, width + 60, height));
        for (window, (x, y, width, height)) in [(above, top), (below, bottom)] {
            assert_eq!(
                frame(&session.window(window.id)),
                (x + 60, y, width - 60, height)
            );
        }
    };
    point_at(session, (x + width + 3, HEIGHT / 4));
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    point_at(session, (x + width + 63, HEIGHT / 4));
    session.settle();
    // All three follow the pointer before it lets go, and stay.
    resized();
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    session.settle();
    resized();

    let middle = top.0 + 60 + (top.2 - 60) / 2;
    let between = top.1 + top.3 + 3;
    session.drag((middle, between), (middle, between + 40));
    session.settle();
    assert_eq!(frame(&session.window(main.id)), (x, y, width + 60, height));
    assert_eq!(
        frame(&session.window(above.id)),
        (top.0 + 60, top.1, top.2 - 60, top.3 + 40)
    );
    assert_eq!(
        frame(&session.window(below.id)),
        (bottom.0 + 60, bottom.1 + 40, bottom.2 - 60, bottom.3 - 40)
    );
}

fn four_quarters(session: &Session) -> Vec<(Running, WindowInfo)> {
    let corners = [
        ("top-left", 0xFF0000, (20, 0)),
        ("top-right", 0x00FF00, (WIDTH - 20, 0)),
        ("bottom-left", 0x0000FF, (20, HEIGHT - 1)),
        ("bottom-right", 0xFFFF00, (WIDTH - 20, HEIGHT - 1)),
    ];
    corners
        .into_iter()
        .map(|(app_id, color, corner)| {
            let (client, window) = session.open_window(Solid::new(app_id, color).size(300, 200));
            session.move_window(window.id, 300, 200);
            session.settle();
            session.drag((450, 220), corner);
            session.settle();
            (client, window)
        })
        .collect()
}

#[test]
fn an_edge_between_quarters_moves_the_whole_way_down_the_screen() {
    let session = Session::start();
    let windows = four_quarters(&session);
    let quarters = [
        tile((0, 3), (0, 3)),
        tile((3, 6), (0, 3)),
        tile((0, 3), (3, 6)),
        tile((3, 6), (3, 6)),
    ];
    for ((_, window), quarter) in windows.iter().zip(quarters) {
        assert_eq!(frame(&session.window(window.id)), quarter);
    }
    let (x, y, width, height) = quarters[0];
    session.drag(
        (x + width + 3, y + height / 2),
        (x + width + 63, y + height / 2),
    );
    session.settle();
    for ((_, window), (x, y, width, height)) in windows.iter().zip(quarters) {
        let moved = if x < WIDTH / 2 {
            (x, y, width + 60, height)
        } else {
            (x + 60, y, width - 60, height)
        };
        assert_eq!(frame(&session.window(window.id)), moved);
    }
}

#[test]
fn a_corner_dragged_moves_both_edges_with_a_tile_across_one() {
    let session = Session::start();
    let (_main_client, main, grip) = open(&session);
    session.drag(grip, (0, HEIGHT / 2));
    session.settle();
    let (_client, quarter) = session.open_window(Solid::new("quarter", 0x00FF00).size(300, 200));
    session.move_window(quarter.id, 600, 400);
    session.settle();
    session.drag((750, 420), (WIDTH - 1, 10));
    session.settle();
    let (half, corner) = (tile((0, 3), (0, 6)), tile((3, 6), (0, 3)));
    assert_eq!(frame(&session.window(quarter.id)), corner);

    let (x, y, width, height) = corner;
    session.drag((x - 3, y + height + 3), (x + 37, y + height + 43));
    session.settle();
    assert_eq!(
        frame(&session.window(main.id)),
        (half.0, half.1, half.2 + 40, half.3)
    );
    assert_eq!(
        frame(&session.window(quarter.id)),
        (x + 40, y, width - 40, height + 40)
    );
}

fn open_bar(session: &Session) -> Running {
    let bar = session.open(Solid::new("bar", 0x202020).size(200, 30).layered(Layered {
        anchor: Anchor::Top,
        ..Layered::default()
    }));
    session.settle();
    bar
}

fn resize_while_a_bar_draws(session: &Session, [left, right]: [&WindowInfo; 2]) {
    let bar = open_bar(session);
    let ((x, y, width, height), beside) = (tile((0, 3), (0, 6)), tile((3, 6), (0, 6)));
    point_at(session, (x + width + 3, HEIGHT / 2));
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    point_at(session, (x + width + 63, HEIGHT / 2));
    session.settle();
    relayer(&bar, |layer| layer.set_size(210, 30));
    session.settle();
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    session.settle();
    relayer(&bar, |layer| layer.set_size(220, 30));
    session.settle();
    assert_eq!(frame(&session.window(left.id)), (x, y, width + 60, height));
    assert_eq!(
        frame(&session.window(right.id)),
        (beside.0 + 60, beside.1, beside.2 - 60, beside.3)
    );
}

#[test]
fn tiles_resized_while_a_bar_draws_keep_their_size() {
    let session = Session::start();
    let (_left_client, left, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    let (_right_client, right) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(right.id, 600, 300);
    session.settle();
    session.drag((750, 320), (WIDTH - 1, 300));
    session.settle();
    resize_while_a_bar_draws(&session, [&left, &right]);
}

#[test]
fn a_window_beside_two_tiled_over_each_other_resizes_with_both() {
    let session = Session::start();
    let windows = main_and_two_beside(&session);
    let [main, above, below] = [0, 1, 2].map(|at| &windows[at].1);
    resize_main_and_two_beside(&session, [main, above, below]);
    let resized = [main, above, below].map(|window| frame(&session.window(window.id)));

    // Refitted to what the layers leave them, the same.
    let _bar = open_bar(&session);
    assert_eq!(
        [main, above, below].map(|window| frame(&session.window(window.id))),
        resized
    );
}

#[test]
fn maximized_while_windows_tile_at_the_edges_a_window_keeps_their_room_around_it() {
    let session = Session::start();
    with_maximize_buttons(&session);
    let (_client, window, _) = open(&session);
    session.click(MAXIMIZE.0, MAXIMIZE.1);
    session.settle();
    let maximized = session.window(window.id);
    assert!(maximized.maximized);
    assert_eq!(frame(&maximized), tile((0, 6), (0, 6)));
    // Its maximize button puts it back.
    let (x, y, width, _) = frame(&maximized);
    session.click(x + width - 52, y + 20);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), frame(&window));

    session.maximize(window.id, Switch::On);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 6), (0, 6)));
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), frame(&window));
}

#[test]
fn a_tiled_window_maximized_and_put_back_goes_back_to_its_tile() {
    let session = Session::start();
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    let half = tile((0, 3), (0, 6));
    assert_eq!(frame(&session.window(window.id)), half);
    session.maximize(window.id, Switch::On);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 6), (0, 6)));
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), half);
    // Taken out of its tile, it takes its own size again.
    session.drag((100, half.1 + 20), (500, 300));
    session.settle();
    let (_, _, width, height) = frame(&session.window(window.id));
    assert_eq!((width, height), (frame(&window).2, frame(&window).3));
}

#[test]
fn put_back_from_maximized_a_tile_meets_the_one_grown_beside_it() {
    let session = Session::start();
    let (_left_client, left, grip) = open(&session);
    session.drag(grip, (0, HEIGHT / 2));
    session.settle();
    let (_right_client, right) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(right.id, 600, 300);
    session.settle();
    session.drag((750, 320), (WIDTH - 1, HEIGHT / 2));
    session.settle();
    session.maximize(left.id, Switch::On);
    session.settle();
    session.focus(right.id);
    session.settle();
    let (x, y, width, height) = tile((3, 6), (0, 6));
    session.drag((x - 3, HEIGHT / 2), (x - 103, HEIGHT / 2));
    session.settle();
    assert_eq!(
        frame(&session.window(right.id)),
        (x - 100, y, width + 100, height)
    );

    session.maximize(left.id, Switch::Off);
    session.settle();
    let (left_x, left_y, left_width, left_height) = tile((0, 3), (0, 6));
    assert_eq!(
        frame(&session.window(left.id)),
        (left_x, left_y, left_width - 100, left_height)
    );
}

#[test]
fn without_room_around_tiles_a_tiled_window_maximized_and_put_back_goes_back_to_its_tile() {
    let session = Session::start();
    session.change_settings(|desktop| desktop.behaviour.tile_gaps = TileGaps::default());
    let (_client, window, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    let half = (0, 0, WIDTH / 2, HEIGHT);
    assert_eq!(frame(&session.window(window.id)), half);
    session.maximize(window.id, Switch::On);
    session.settle();
    let maximized = session.window(window.id);
    assert!(maximized.maximized);
    assert_eq!(frame(&maximized), (0, 0, WIDTH, HEIGHT));
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), half);
}

#[test]
fn a_window_maximized_with_room_around_it_is_told_so_and_its_own_button_puts_it_back() {
    let session = Session::start();
    let (_client, window) = session.open_window(
        Solid::new("own", 0xFF0000)
            .size(300, 200)
            .taking_only_held_sizes()
            .with_own_maximize_button(),
    );
    session.move_window(window.id, 300, 200);
    session.settle();
    let window = session.window(window.id);
    session.maximize(window.id, Switch::On);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 6), (0, 6)));
    // Told it is maximized, its button says it puts it back, and it takes
    // its own size again without growing past the screen.
    session.type_text("k");
    session.settle();
    assert_eq!(frame(&session.window(window.id)), frame(&window));
}

#[test]
fn without_edge_tiling_a_window_maximized_fills_the_screen() {
    let session = Session::start();
    session.change_settings(|desktop| desktop.behaviour.edge_tiling = false);
    let (_client, window, _) = open(&session);
    session.maximize(window.id, Switch::On);
    session.settle();
    let maximized = session.window(window.id);
    assert!(maximized.maximized);
    assert_eq!(frame(&maximized), (0, 0, WIDTH, HEIGHT));
}

#[test]
fn snap_layouts_are_on_glass_as_the_shell_is() {
    let session = Session::start();
    with_maximize_buttons(&session);
    let (_client, _window, _) = open(&session);
    let between = (425, 270);
    let mut redness = Vec::new();
    for glass in [false, true] {
        session.change_settings(|desktop| desktop.glass = glass);
        rest_on_maximize(&session);
        let [red, green, _] = session.screenshot().pixel(between.0, between.1);
        redness.push(i32::from(red) - i32::from(green));
        point_at(&session, (100, 600));
        session.settle();
    }
    assert!(
        redness[0] < 40,
        "the solid panel shows the window: {redness:?}"
    );
    assert!(
        redness[1] > 80,
        "the red does not show through: {redness:?}"
    );
}

fn maximized_from_the_left(session: &Session) -> (Running, WindowInfo) {
    let (client, window, grip) = open(session);
    session.drag(grip, (0, 300));
    session.settle();
    session.maximize(window.id, Switch::On);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 6), (0, 6)));
    (client, window)
}

#[test]
fn maximized_from_a_tile_and_dragged_away_a_window_takes_back_its_own_size() {
    let session = Session::start();
    let (_client, window) = maximized_from_the_left(&session);
    session.drag((300, GAP + 20), (500, 300));
    session.settle();
    let dragged = session.window(window.id);
    assert_eq!(
        (dragged.width, dragged.height),
        (window.width, window.height)
    );
}

#[test]
fn asked_to_maximize_again_a_window_still_goes_back_to_its_tile() {
    let session = Session::start();
    let (_client, window) = maximized_from_the_left(&session);
    session.maximize(window.id, Switch::On);
    session.settle();
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (0, 6)));
}

#[test]
fn unmaximized_from_the_keyboard_a_window_goes_back_to_its_tile() {
    let session = Session::start();
    let (_client, window) = maximized_from_the_left(&session);
    session.chord(&["Super_L", "Down"]);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (0, 6)));
}

#[test]
fn a_window_maximized_from_a_tile_goes_back_to_it_after_the_room_around_tiles_changed() {
    let session = Session::start();
    let (_client, window) = maximized_from_the_left(&session);
    session.change_settings(|desktop| {
        desktop.behaviour.tile_gaps = TileGaps {
            inner: 16,
            outer: 16,
        }
    });
    session.settle();
    session.change_settings(|desktop| {
        desktop.behaviour.tile_gaps = TileGaps {
            inner: GAP,
            outer: GAP,
        }
    });
    session.settle();
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), tile((0, 3), (0, 6)));
}

#[test]
fn tiles_resized_together_stop_at_the_smallest_size_one_of_them_allows() {
    let session = Session::start();
    let ((x, y, width, height), beside) = (tile((0, 3), (0, 6)), tile((3, 6), (0, 6)));
    let (_left_client, left, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    let (_right_client, right) = session.open_window(
        Solid::new("beside", 0x00FF00)
            .size(300, 200)
            .min_size(beside.2 - 20, 100),
    );
    session.move_window(right.id, 400, 300);
    session.settle();
    let opened = session.window(right.id);
    session.drag((opened.x + 100, opened.y + 20), (WIDTH - 1, 300));
    session.settle();
    assert_eq!(frame(&session.window(right.id)), beside);

    session.drag((x + width + 3, HEIGHT / 2), (x + width + 63, HEIGHT / 2));
    session.settle();
    assert_eq!(frame(&session.window(left.id)), (x, y, width + 20, height));
    assert_eq!(
        frame(&session.window(right.id)),
        (beside.0 + 20, beside.1, beside.2 - 20, beside.3)
    );
}

#[test]
fn a_tile_slow_to_shrink_from_its_left_is_cut_from_there_and_ends_where_resized() {
    let session = Session::start();
    let ((x, _, width, _), beside) = (tile((0, 3), (0, 6)), tile((3, 6), (0, 6)));
    let (_left_client, _, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    let (_lagging_client, lagging) =
        session.open_window(Solid::new("lagging", 0x0000FF).lagging(60).size(300, 200));
    session.move_window(lagging.id, 600, 300);
    session.settle();
    session.drag((750, 320), (WIDTH - 1, 300));
    support::wait_until(
        || frame(&session.window(lagging.id)) == beside,
        "the lagging window in its tile",
    );
    session.focus(lagging.id);
    session.settle();

    session.drag((x + width + 3, HEIGHT / 2), (x + width + 63, HEIGHT / 2));
    thread::sleep(Duration::from_millis(100));
    let shot = session.screenshot();
    assert_eq!(
        session.window(lagging.id).width,
        beside.2,
        "it took its size at once"
    );
    support::assert_color(&shot, (x + width + 30, HEIGHT / 2), [0xFF, 0x00, 0x00]);
    support::assert_color(
        &shot,
        (beside.0 + beside.2 - 20, HEIGHT / 2),
        [0x00, 0x00, 0xFF],
    );
    support::wait_until(
        || frame(&session.window(lagging.id)) == (beside.0 + 60, beside.1, beside.2 - 60, beside.3),
        "the lagging window in its tile resized",
    );
}

#[test]
fn untiled_and_tiled_again_a_window_takes_all_the_room_the_tiles_beside_it_leave() {
    let session = Session::start();
    let windows = main_and_two_beside(&session);
    let main = &windows[0].1;
    let (x, y, width, height) = tile((0, 3), (0, 6));
    point_at(&session, (x + width + 3, HEIGHT / 4));
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    point_at(&session, (x + width + 193, HEIGHT / 4));
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    session.settle();
    let wide = (x, y, width + 190, height);
    assert_eq!(frame(&session.window(main.id)), wide);

    session.focus(main.id);
    session.chord(&["Super_L", "Down"]);
    session.settle();
    assert_ne!(frame(&session.window(main.id)), wide);
    session.chord(&["Super_L", "Left"]);
    session.settle();
    assert_eq!(frame(&session.window(main.id)), wide);

    let floating = session.window(main.id);
    session.chord(&["Super_L", "Down"]);
    session.settle();
    let floating = session.window(floating.id);
    session.drag((floating.x + 100, floating.y + 20), (0, HEIGHT / 2));
    session.settle();
    assert_eq!(frame(&session.window(main.id)), wide);
}

#[test]
fn a_tile_preview_growing_on_glass_blurs_what_is_behind_it_once() {
    let folder = tempfile::tempdir().unwrap();
    let log = folder.path().join("pacing");
    let session = Session::configured(|config| {
        config.pacing_log = Some(log.clone());
        config.desktop.glass = true;
        config.desktop.animations = Animations {
            enabled: true,
            speed: 0.25,
            ..Animations::default()
        };
    });
    let (_client, _window, grip) = open(&session);
    point_at(&session, grip);
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    point_at(&session, (200, 300));
    session.settle();
    let seen = std::fs::read_to_string(&log).unwrap().len();
    point_at(&session, (WIDTH / 2, 0));
    session.settle();
    let lines = std::fs::read_to_string(&log).unwrap();
    let output = format!("{WIDTH}x{HEIGHT}:");
    let frames: Vec<&str> = lines[seen..]
        .lines()
        .filter_map(|line| line.strip_prefix("gpu ")?.split(" passes=").nth(1))
        .collect();
    let blurring = frames
        .iter()
        .filter(|passes| passes.split(',').any(|pass| !pass.starts_with(&output)))
        .count();
    assert!(frames.len() > 5, "{frames:?}");
    assert!(
        blurring <= 2,
        "blurred again in {blurring} frames: {frames:?}"
    );
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
}

#[test]
fn bordered_tiles_side_by_side_resize_together() {
    const BORDER: i32 = 2;
    let session = Session::configured(|config| {
        config.desktop.look.border = Some(WindowBorder {
            width: BORDER,
            colors: None,
        });
    });
    let (_left_client, left, grip) = open(&session);
    session.drag(grip, (0, 300));
    session.settle();
    let (_right_client, right) = session.open_window(Solid::new("beside", 0x00FF00).size(300, 200));
    session.move_window(right.id, 600, 300);
    session.settle();
    session.drag((750, 320), (WIDTH - 1, 300));
    session.settle();
    let (x, y, width, height) = tile((0, 3), (0, 6));
    let inside = |(x, y, width, height): (i32, i32, i32, i32)| {
        (
            x + BORDER,
            y + BORDER,
            width - 2 * BORDER,
            height - 2 * BORDER,
        )
    };
    let beside = inside(tile((3, 6), (0, 6)));
    assert_eq!(
        frame(&session.window(left.id)),
        inside((x, y, width, height))
    );
    assert_eq!(frame(&session.window(right.id)), beside);

    session.drag((x + width + 3, HEIGHT / 2), (x + width + 63, HEIGHT / 2));
    session.settle();
    let (x, y, width, height) = inside((x, y, width, height));
    assert_eq!(frame(&session.window(left.id)), (x, y, width + 60, height));
    assert_eq!(
        frame(&session.window(right.id)),
        (beside.0 + 60, beside.1, beside.2 - 60, beside.3)
    );
}
