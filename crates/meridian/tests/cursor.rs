//! The pointer's image, as copies of an output that ask for it show it.

use crate::support;
use std::time::Duration;

use meridian::control::{Fake, Image, KeyAction, PenAction, PointerAction, Request, TouchAction};

use support::{
    BACKGROUND, BLUE, RED, Session, Solid,
    capture::{Capture, Source},
    close_to,
    screencopy::screencopy,
    solid::{Decorations, PointerImage, Running},
    wait_until,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

const BTN_LEFT: u32 = 0x110;

const REACH: i32 = 16;

fn point_at(session: &Session, (x, y): (i32, i32)) {
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(x),
        y: f64::from(y),
    }));
}

fn copy(session: &Session, cursor: bool) -> Image {
    let name = session.outputs()[0].name.clone();
    screencopy(session.connect(), &name, None, cursor).expect("a copy")
}

fn drawn(image: &Image, (x, y): (i32, i32), under: [u8; 3]) -> Vec<bool> {
    (-REACH..REACH)
        .flat_map(|dy| (-REACH..REACH).map(move |dx| (x + dx, y + dy)))
        .map(|(x, y)| !close_to(image.pixel(x, y), under))
        .collect()
}

fn count(drawn: &[bool]) -> usize {
    drawn.iter().filter(|&&drawn| drawn).count()
}

fn pointed(session: &Session, cursor: Option<PointerImage>) -> (Running, (i32, i32)) {
    let solid = Solid::new("pointed", 0x0000FF).decorations(Decorations::Client);
    let solid = match cursor {
        Some(image) => solid.cursor(image),
        None => solid,
    };
    let (client, window) = session.open_window(solid);
    let middle = (window.x + window.width / 2, window.y + window.height / 2);
    point_at(session, middle);
    session.settle();
    (client, middle)
}

#[test]
fn the_cursor_is_drawn_only_into_copies_that_ask_for_it() {
    let session = Session::start();
    let at = (300, 200);
    point_at(&session, at);
    session.settle();
    assert_eq!(count(&drawn(&copy(&session, false), at, BACKGROUND)), 0);
    assert!(count(&drawn(&copy(&session, true), at, BACKGROUND)) > 20);
    assert_eq!(count(&drawn(&session.screenshot(), at, BACKGROUND)), 0);
}

#[test]
fn a_cursor_a_client_draws_is_shown() {
    let session = Session::start();
    let (_client, (x, y)) = pointed(&session, Some(PointerImage::Square(0xFF0000)));
    wait_until(
        || close_to(copy(&session, true).pixel(x + 2, y + 2), RED),
        "the client's cursor",
    );
}

#[test]
fn a_cursor_attached_at_an_offset_moves_its_image_not_the_pointer() {
    let session = Session::start();
    let (_client, (x, y)) = pointed(&session, Some(PointerImage::SquareMoved(0xFF0000, 10, 10)));
    wait_until(
        || close_to(copy(&session, true).pixel(x + 12, y + 12), RED),
        "the cursor moved by its offset",
    );
    assert!(!close_to(copy(&session, true).pixel(x + 2, y + 2), RED));
}

#[test]
fn a_client_can_hide_the_cursor() {
    let session = Session::start();
    let (_client, at) = pointed(&session, Some(PointerImage::Hidden));
    wait_until(
        || count(&drawn(&copy(&session, true), at, BLUE)) == 0,
        "the cursor hidden",
    );
}

#[test]
fn a_client_names_a_shape_from_the_theme() {
    let session = Session::start();
    let arrow = {
        let (_client, at) = pointed(&session, None);
        drawn(&copy(&session, true), at, BLUE)
    };
    session.wait_count(0);
    let (_client, at) = pointed(&session, Some(PointerImage::Shape(Shape::Crosshair)));
    wait_until(
        || {
            let crosshair = drawn(&copy(&session, true), at, BLUE);
            count(&crosshair) > 10 && crosshair != arrow
        },
        "the crosshair",
    );
}

#[test]
fn a_client_names_a_shape_for_a_pen_over_it() {
    let session = Session::start();
    let arrow = {
        let (_client, at) = pointed(&session, None);
        drawn(&copy(&session, true), at, BLUE)
    };
    session.wait_count(0);
    let solid = Solid::new("drawn on", 0x0000FF)
        .decorations(Decorations::Client)
        .pen_cursor(Shape::Crosshair);
    let (_client, window) = session.open_window(solid);
    let at = (window.x + window.width / 2, window.y + window.height / 2);
    session.request(Request::Pen(PenAction::Near {
        x: f64::from(at.0),
        y: f64::from(at.1),
    }));
    wait_until(
        || {
            let crosshair = drawn(&copy(&session, true), at, BLUE);
            count(&crosshair) > 10 && crosshair != arrow
        },
        "the crosshair",
    );
}

fn cursor_at(session: &Session, (x, y): (i32, i32)) -> Vec<bool> {
    let (with, without) = (copy(session, true), copy(session, false));
    (-REACH..REACH)
        .flat_map(|dy| (-REACH..REACH).map(move |dx| (x + dx, y + dy)))
        .map(|(x, y)| !close_to(with.pixel(x, y), without.pixel(x, y)))
        .collect()
}

fn cursor_shown(session: &Session, at: (i32, i32)) -> bool {
    count(&cursor_at(session, at)) > 20
}

#[test]
fn a_finger_hides_the_cursor_until_a_pointing_device_moves_it() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (_client, (x, y)) = pointed(&session, None);
    assert!(cursor_shown(&session, (x, y)));
    let (x_at, y_at) = (f64::from(x), f64::from(y));
    for action in [
        TouchAction::Down {
            finger: 0,
            x: x_at,
            y: y_at,
        },
        TouchAction::Up { finger: 0 },
    ] {
        session.request(Request::Touch(action));
    }
    wait_until(
        || !cursor_shown(&session, (x, y)),
        "the cursor hidden by a finger",
    );
    point_at(&session, (x + 20, y));
    wait_until(
        || cursor_shown(&session, (x + 20, y)),
        "the cursor back as the pointer moves",
    );
}

#[test]
fn typing_hides_the_cursor_once_set_to() {
    let session = Session::start();
    let (_client, at) = pointed(&session, None);
    session.key("a", KeyAction::Tap);
    session.settle();
    assert!(
        cursor_shown(&session, at),
        "hidden by typing while not set to"
    );
    session.change_settings(|desktop| desktop.behaviour.pointer_hides_while_typing = true);
    session.key("Shift_L", KeyAction::Tap);
    session.settle();
    assert!(cursor_shown(&session, at), "hidden by a modifier alone");
    session.key("a", KeyAction::Tap);
    wait_until(
        || !cursor_shown(&session, at),
        "the cursor hidden by typing",
    );
}

#[test]
fn a_pointer_lying_still_hides_once_set_to() {
    let session = Session::start();
    let (_client, (x, y)) = pointed(&session, None);
    session.change_settings(|desktop| {
        desktop.behaviour.pointer_hides_when_still = Some(Duration::from_secs(2));
    });
    point_at(&session, (x + 20, y));
    assert!(cursor_shown(&session, (x + 20, y)), "hidden as it moved");
    wait_until(
        || !cursor_shown(&session, (x + 20, y)),
        "the cursor hidden once still",
    );
    point_at(&session, (x, y));
    assert!(cursor_shown(&session, (x, y)), "still hidden as it moved");
}

#[test]
fn the_border_of_a_window_shows_it_resizes_there() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("framed", 0x0000FF).size(300, 200));
    let away = (window.x + window.width + 150, window.y + window.height / 2);
    point_at(&session, away);
    session.settle();
    let arrow = cursor_at(&session, away);
    assert!(count(&arrow) > 10, "no arrow");

    let corner = (window.x + window.width + 4, window.y + window.height + 4);
    point_at(&session, corner);
    session.settle();
    let resize = cursor_at(&session, corner);
    assert!(
        count(&resize) > 10 && resize != arrow,
        "the arrow on the corner"
    );

    // Held while the corner is dragged, wherever the pointer goes.
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    let dragged = (corner.0 + 60, corner.1 + 40);
    point_at(&session, dragged);
    session.settle();
    assert_eq!(cursor_at(&session, dragged), resize);
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));

    point_at(&session, away);
    session.settle();
    assert_eq!(cursor_at(&session, away), arrow);
}

fn covered(image: &Image, (x, y): (i32, i32), reach: i32) -> usize {
    (-reach..reach)
        .flat_map(|dy| (-reach..reach).map(move |dx| (x + dx, y + dy)))
        .filter(|&(x, y)| !close_to(image.pixel(x, y), BACKGROUND))
        .count()
}

#[test]
fn the_cursor_follows_the_theme_and_size_set() {
    let session = Session::start();
    let at = (300, 200);
    point_at(&session, at);
    session.settle();
    let shown = || copy(&session, true);
    let usual = covered(&shown(), at, 64);
    session.change_settings(|desktop| desktop.look.cursor_size = 48);
    wait_until(
        || covered(&shown(), at, 64) > usual * 3,
        "a cursor twice as large",
    );
    let large = drawn(&shown(), at, BACKGROUND);
    session.change_settings(|desktop| desktop.look.cursor_theme = "none such".to_owned());
    wait_until(
        || drawn(&shown(), at, BACKGROUND) != large,
        "the arrow of no theme",
    );
}

fn theme_of_one_colour(argb: u32) -> tempfile::TempDir {
    const SIDE: u32 = 8;
    const IMAGE: u32 = 0xFFFD_0002;
    let directory = tempfile::tempdir().expect("a directory for the theme");
    let words = [
        // The file: its header's length, version and count of chunks, then
        // where the one chunk is.
        16,
        0x1_0000,
        1,
        IMAGE,
        SIDE,
        28,
        // The chunk: its header's length, then the image's version, width,
        // height, hotspot and delay.
        36,
        IMAGE,
        SIDE,
        1,
        SIDE,
        SIDE,
        SIDE / 2,
        SIDE / 2,
        0,
    ]
    .into_iter()
    .chain(std::iter::repeat_n(argb, (SIDE * SIDE) as usize));
    let mut file = b"Xcur".to_vec();
    file.extend(words.flat_map(u32::to_le_bytes));
    let cursors = directory.path().join("cursors");
    std::fs::create_dir(&cursors).expect("the theme's cursors");
    std::fs::write(cursors.join("default"), file).expect("the theme's arrow");
    directory
}

#[test]
fn a_theme_s_cursor_keeps_its_colours() {
    let session = Session::start();
    let at = (300, 200);
    point_at(&session, at);
    session.settle();
    let theme = theme_of_one_colour(0xFFFF_0000);
    session.change_settings(|desktop| {
        desktop.look.cursor_theme = theme.path().to_string_lossy().into_owned();
        desktop.look.cursor_size = 8;
    });
    let mut seen = BACKGROUND;
    wait_until(
        || {
            seen = copy(&session, true).pixel(at.0, at.1);
            seen != BACKGROUND
        },
        "the theme's cursor",
    );
    assert!(close_to(seen, RED), "red is shown as {seen:?}");
}

#[test]
fn frames_of_an_output_show_the_cursor_only_where_asked_for() {
    let session = Session::start();
    let (_client, (x, y)) = pointed(&session, None);
    let window = session.windows()[0].id;
    let name = session.outputs()[0].name.clone();
    let with = Capture::with_cursor(session.connect(), &Source::Output(&name));
    let without = Capture::new(session.connect(), &Source::Output(&name));
    for step in 0..3 {
        let at = (x + step * 4, y);
        point_at(&session, at);
        session.settle();
        let shown = with.take().image();
        assert!(
            count(&drawn(&shown, at, BLUE)) > 0,
            "no cursor in frame {step}"
        );
    }
    // Moved with the pointer, the window changes what shows without it.
    let window_at = session.window(window);
    session.move_window(window, window_at.x + 2, window_at.y);
    let at = (x + 10, y);
    point_at(&session, at);
    session.settle();
    let bare = without.take().image();
    assert_eq!(count(&drawn(&bare, at, BLUE)), 0, "a cursor in the frame");
}

#[test]
fn the_room_between_tiles_shows_they_resize_there_over_a_window_behind() {
    let session = Session::start();
    let (_behind_client, behind) =
        session.open_window(Solid::new("behind", 0xFF0000).size(400, 300));
    let (width, height) = support::SIZE;
    session.move_window(behind.id, width / 2 - 200, height / 2 - 150);
    session.settle();
    let side = (width / 2 - 204, height / 2);
    point_at(&session, side);
    session.settle();
    let resize = cursor_at(&session, side);
    assert!(count(&resize) > 10, "no cursor on the side of a window");

    let (_left_client, left) = session.open_window(Solid::new("left", 0x0000FF).size(300, 200));
    session.move_window(left.id, 300, 200);
    session.settle();
    session.drag((450, 220), (0, 300));
    session.settle();
    let (_right_client, right) = session.open_window(Solid::new("right", 0x00FF00).size(300, 200));
    session.move_window(right.id, 600, 300);
    session.settle();
    session.drag((750, 320), (width - 1, 300));
    session.settle();
    let left = session.window(left.id);
    let between = (left.x + left.width + 4, height / 2);
    // Shaded by the tiles' shadows.
    let [red, green, blue] = session.screenshot().pixel(between.0, between.1);
    assert!(
        red > 0x80 && green < 0x20 && blue < 0x20,
        "the window behind not seen between the tiles"
    );
    point_at(&session, between);
    session.settle();
    // Its edge blends a little otherwise over the window behind.
    let got = cursor_at(&session, between);
    let differing = got.iter().zip(&resize).filter(|(a, b)| a != b).count();
    assert!(differing < 8, "{differing} pixels unlike the resize cursor");
}
