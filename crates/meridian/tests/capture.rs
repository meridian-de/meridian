mod support;

use std::{thread, time::Duration};

use meridian::{
    WindowId,
    config::BackendKind,
    control::{Image, Request, Switch},
};
use smithay::utils::Size;

use support::{
    BACKGROUND, Session, Solid,
    capture::{Capture, Captured, Source},
    close_to,
    screencopy::screencopy,
    solid::Running,
};

const WIDTH: i32 = 800;
const HEIGHT: i32 = 600;
const RED: [u8; 3] = [0xCC, 0x00, 0x00];
const GREEN: [u8; 3] = [0x00, 0xAA, 0x00];

fn share(image: &Image, color: [u8; 3]) -> usize {
    image
        .pixels
        .chunks_exact(4)
        .filter(|pixel| close_to([pixel[0], pixel[1], pixel[2]], color))
        .count()
}

fn screens() -> (Session, String, Running) {
    let session = Session::configured(|config| {
        config.backend = BackendKind::Headless { outputs: 2 };
        config.output_size = Some(Size::from((WIDTH, HEIGHT)));
    });
    let mut outputs = session.outputs();
    outputs.sort_by_key(|output| output.x);
    let right = outputs[1].name.clone();
    let (client, window) = session.open_window(Solid::new("red", 0xCC0000).size(300, 200));
    session.move_window(window.id, WIDTH + 100, 100);
    session.settle();
    (session, right, client)
}

#[test]
fn an_output_is_captured() {
    let (session, right, _client) = screens();
    let capture = Capture::new(session.connect(), &Source::Output(&right));
    assert_eq!(capture.size(), (WIDTH, HEIGHT));
    let image = capture.take().image();
    assert!(close_to(image.pixel(250, 200), RED));
    assert!(close_to(image.pixel(10, 10), BACKGROUND));
}

#[test]
fn an_output_frame_waits_for_something_to_change() {
    let (session, right, _client) = screens();
    let red = session.windows()[0].id;
    let capture = Capture::new(session.connect(), &Source::Output(&right));
    capture.take();
    let shot = capture.shoot();
    thread::sleep(Duration::from_millis(300));
    assert!(
        !capture
            .heard()
            .heard()
            .contains(&Captured::Ready(shot.id()))
    );
    session.move_window(red, WIDTH + 300, 300);
    capture
        .heard()
        .wait_for("the frame after the move", |heard| {
            *heard == Captured::Ready(shot.id())
        });
    assert!(close_to(shot.image().pixel(450, 400), RED));
}

fn windows() -> (Session, [(Running, WindowId); 2]) {
    let session = Session::start();
    let open = |app_id: &str, color: u32, (x, y): (i32, i32)| {
        let (client, window) = session.open_window(Solid::new(app_id, color).size(300, 200));
        session.move_window(window.id, x, y);
        (client, window.id)
    };
    let red = open("red", 0xCC0000, (100, 100));
    let green = open("green", 0x00AA00, (250, 200));
    session.settle();
    (session, [red, green])
}

#[test]
fn a_covered_window_is_captured_whole() {
    let (session, _windows) = windows();
    let capture = Capture::new(session.connect(), &Source::Window("red"));
    // The client's own surface, without the titlebar drawn around it.
    assert_eq!(capture.size(), (300, 200));
    let image = capture.take().image();
    // Where the green window covers it on screen.
    assert!(close_to(image.pixel(250, 150), RED));
    assert_eq!(share(&image, GREEN), 0);
}

#[test]
fn a_minimized_window_is_still_captured() {
    let (session, [(_red_client, red), _green]) = windows();
    session.minimize(red, Switch::On);
    session.settle();
    let capture = Capture::new(session.connect(), &Source::Window("red"));
    assert!(close_to(capture.take().image().pixel(150, 150), RED));
}

#[test]
fn a_resized_window_comes_in_its_new_size() {
    let (session, [(_red_client, red), _green]) = windows();
    let capture = Capture::new(session.connect(), &Source::Window("red"));
    capture.take();
    session.request(Request::Resize {
        window: red,
        width: 400,
        height: 300,
    });
    // The resize counts the titlebar; the capture is of the client's part.
    capture
        .heard()
        .wait_for("the new size", |heard| *heard == Captured::Size(400, 254));
    let shot = capture.take();
    assert_eq!((shot.width, shot.height), (400, 254));
    assert!(close_to(shot.image().pixel(390, 250), RED));
}

#[test]
fn a_frame_waits_for_the_window_to_change() {
    let (session, [(_red_client, red), _green]) = windows();
    let capture = Capture::new(session.connect(), &Source::Window("red"));
    capture.take();
    let shot = capture.shoot();
    thread::sleep(Duration::from_millis(300));
    let heard = capture.heard().heard();
    assert!(!heard.contains(&Captured::Ready(shot.id())), "{heard:?}");
    // Focused, it draws itself again.
    session.focus(red);
    capture
        .heard()
        .wait_for("the frame after it drew", |heard| {
            *heard == Captured::Ready(shot.id())
        });
}

#[test]
fn a_second_session_on_an_unchanged_window_gets_its_picture() {
    let (session, _windows) = windows();
    let first = Capture::new(session.connect(), &Source::Window("red"));
    first.take();
    let second = Capture::new(session.connect(), &Source::Window("red"));
    let image = second.take().image();
    assert_eq!((image.width, image.height), (300, 200));
}

#[test]
fn a_window_that_closes_ends_the_session() {
    let (session, [(_red_client, red), _green]) = windows();
    let capture = Capture::new(session.connect(), &Source::Window("red"));
    capture.take();
    session.request(Request::Close(red));
    session.wait_count(1);
    capture
        .heard()
        .wait_for("the session stopped", |heard| *heard == Captured::Stopped);
}

#[test]
fn a_frame_asked_for_after_the_window_closed_ends_the_session() {
    let (session, [(_red_client, red), _green]) = windows();
    let capture = Capture::new(session.connect(), &Source::Window("red"));
    capture.take();
    session.request(Request::Close(red));
    session.wait_count(1);
    let _frame = capture.shoot();
    capture
        .heard()
        .wait_for("the session stopped", |heard| *heard == Captured::Stopped);
}

#[test]
fn an_output_is_copied_over_screencopy() {
    let (session, right, _client) = screens();
    let image = screencopy(session.connect(), &right, None, false).expect("a copy");
    assert_eq!((image.width, image.height), (WIDTH as u32, HEIGHT as u32));
    assert!(close_to(image.pixel(250, 200), RED));
}

#[test]
fn a_part_of_an_output_is_copied() {
    let (session, right, _client) = screens();
    // From clear of the window's shadow to inside it.
    let image =
        screencopy(session.connect(), &right, Some((20, 140, 90, 20)), false).expect("a copy");
    assert_eq!((image.width, image.height), (90, 20));
    assert!(close_to(image.pixel(0, 0), BACKGROUND));
    assert!(close_to(image.pixel(89, 19), RED));
}

#[test]
fn a_dark_output_is_not_copied() {
    let (session, right, _client) = screens();
    assert!(support::displays::set_power(
        session.connect(),
        &right,
        false
    ));
    assert!(screencopy(session.connect(), &right, None, false).is_none());
}
