use crate::support;
use std::{thread, time::Duration};

use wayland_client::protocol::{wl_output::Transform, wl_shm};

use meridian::geometry::Size;
use meridian::{
    WindowId,
    config::BackendKind,
    control::{Image, Request, Shot, Switch},
    settings::WindowRule,
};

use support::{
    BACKGROUND, Session, Solid,
    capture::{Capture, Captured, Misuse, Source, misuse},
    close_to,
    displays::{self, set_power},
    locker::Locker,
    screencopy::{screencopy, screencopy_in},
    solid::Running,
};

const WIDTH: i32 = 800;
const HEIGHT: i32 = 600;
const RED: [u8; 3] = [0xCC, 0x00, 0x00];
const GREEN: [u8; 3] = [0x00, 0xAA, 0x00];
const BLACK: [u8; 3] = [0x00, 0x00, 0x00];

fn share(image: &Image, color: [u8; 3]) -> usize {
    image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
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

/// What a frame of an output says changed: what the output drew anew
/// since the session's last frame, not all of it.
#[test]
fn an_output_frame_tells_what_changed_since_the_last() {
    let (session, right, _client) = screens();
    let red = session.windows()[0].id;
    let capture = Capture::new(session.connect(), &Source::Output(&right));
    capture.take();
    session.move_window(red, WIDTH + 300, 300);
    session.settle();
    let shot = capture.take();
    let damage: Vec<[i32; 4]> = capture
        .heard()
        .heard()
        .into_iter()
        .filter_map(|heard| match heard {
            Captured::Damage(frame, rect) if frame == shot.id() => Some(rect),
            _ => None,
        })
        .collect();
    let covers = |x: i32, y: i32| {
        damage.iter().any(|&[left, top, width, height]| {
            (left..left + width).contains(&x) && (top..top + height).contains(&y)
        })
    };
    assert!(
        covers(250, 200),
        "where the window was is not damaged: {damage:?}"
    );
    assert!(
        covers(450, 400),
        "where the window is is not damaged: {damage:?}"
    );
    assert!(!covers(10, 10), "all of the output is damaged: {damage:?}");
}

#[test]
fn a_turned_output_is_captured_as_it_is_drawn() {
    let session = Session::start();
    let ask = displays::Ask {
        transform: Some(Transform::_90),
        scale: Some(2.0),
        ..displays::Ask::default()
    };
    displays::configure(session.connect(), "HEADLESS-1", &ask, false);
    let (_client, window) = session.open_window(Solid::new("red", 0xCC0000).size(150, 100));
    session.move_window(window.id, 40, 60);
    session.settle();
    let capture = Capture::new(session.connect(), &Source::Output("HEADLESS-1"));
    let image = capture.take().image();
    let drawn = session.shot(Shot::Drawn("HEADLESS-1".to_owned()));
    assert_eq!((image.width, image.height), (drawn.width, drawn.height));
    let differ = image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(drawn.pixels.as_chunks::<4>().0.iter())
        .filter(|(captured, drawn)| captured[..3] != drawn[..3])
        .count();
    assert_eq!(differ, 0, "pixels unlike those drawn");
    assert!(share(&image, RED) > 0, "the window is not in the frame");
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
        .wait_for("the new size", |heard| *heard == Captured::Size(400, 260));
    let shot = capture.take();
    assert_eq!((shot.width, shot.height), (400, 260));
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
    let shot = capture.shoot();
    capture.heard().wait_for("the frame failed", |heard| {
        *heard == Captured::Failed(shot.id(), "Stopped".to_owned())
    });
}

#[test]
fn a_frame_asked_for_after_the_window_closed_ends_the_session() {
    let (session, [(_red_client, red), _green]) = windows();
    let capture = Capture::new(session.connect(), &Source::Window("red"));
    capture.take();
    session.request(Request::Close(red));
    session.wait_count(1);
    let shot = capture.shoot();
    capture
        .heard()
        .wait_for("the session stopped", |heard| *heard == Captured::Stopped);
    capture.heard().wait_for("the frame failed", |heard| {
        *heard == Captured::Failed(shot.id(), "Stopped".to_owned())
    });
}

#[test]
fn a_capture_asked_for_wrongly_ends_its_client() {
    let (session, right, _client) = screens();
    let source = Source::Output(&right);
    for (asked, object, code) in [
        (Misuse::UnknownOption, "manager", 1),
        (Misuse::SecondFrame, "session", 1),
        (Misuse::NoBuffer, "frame", 1),
        (Misuse::EmptyDamage, "frame", 2),
        (Misuse::DamageLeftOfBuffer, "frame", 2),
        (Misuse::CapturedTwice, "frame", 3),
        (Misuse::AttachedAfter, "frame", 3),
        (Misuse::DamagedAfter, "frame", 3),
        (Misuse::SecondCursorSession, "cursor_session", 1),
    ] {
        let error = misuse(session.connect(), &source, asked)
            .unwrap_or_else(|| panic!("{asked:?} was let through"));
        assert_eq!(
            (error.object_interface, error.code),
            (format!("ext_image_copy_capture_{object}_v1"), code),
            "{asked:?}: {}",
            error.message
        );
    }
    Capture::new(session.connect(), &source).take();
}

#[test]
fn a_frame_into_a_buffer_unlike_those_offered_fails() {
    let (session, right, _client) = screens();
    let capture = Capture::new(session.connect(), &Source::Output(&right));
    for (format, size) in [
        (wl_shm::Format::Abgr8888, (WIDTH, HEIGHT)),
        (wl_shm::Format::Argb8888, (WIDTH - 1, HEIGHT)),
        (wl_shm::Format::Xrgb8888, (WIDTH, HEIGHT + 1)),
    ] {
        let shot = capture.shoot_in(format, size);
        let id = shot.id();
        let heard = capture.heard().wait_for("the frame", |heard| {
            matches!(heard, Captured::Ready(told) | Captured::Failed(told, _) if *told == id)
        });
        assert_eq!(
            heard,
            Captured::Failed(id, "BufferConstraints".to_owned()),
            "{format:?} {size:?}"
        );
    }
    capture.take();
}

#[test]
fn a_frame_of_a_session_let_go_of_fails_as_stopped() {
    let (session, right, _client) = screens();
    let capture = Capture::new(session.connect(), &Source::Output(&right));
    capture.take();
    let shot = capture.shoot();
    capture.end();
    capture.heard().wait_for("the frame failed", |heard| {
        *heard == Captured::Failed(shot.id(), "Stopped".to_owned())
    });
}

#[test]
fn a_frame_asked_for_once_its_session_is_let_go_of_fails_as_stopped() {
    let (session, right, _client) = screens();
    let capture = Capture::new(session.connect(), &Source::Output(&right));
    let shot = capture.shoot_ending();
    capture.heard().wait_for("the frame failed", |heard| {
        *heard == Captured::Failed(shot.id(), "Stopped".to_owned())
    });
}

#[test]
fn a_frame_of_a_dark_output_waits_for_it_to_light() {
    let (session, right, _client) = screens();
    let red = session.windows()[0].id;
    let capture = Capture::new(session.connect(), &Source::Output(&right));
    capture.take();
    // Drawn anew while no frame is asked for, then turned dark.
    session.move_window(red, WIDTH + 300, 300);
    session.settle();
    assert!(set_power(session.connect(), &right, false));
    let shot = capture.shoot();
    thread::sleep(Duration::from_millis(300));
    let id = shot.id();
    let heard = capture.heard().heard();
    assert!(
        !heard.iter().any(
            |heard| matches!(heard, Captured::Ready(told) | Captured::Failed(told, _) if *told == id)
        ),
        "{heard:?}"
    );
    assert!(set_power(session.connect(), &right, true));
    capture.heard().wait_for("the frame once lit", |heard| {
        *heard == Captured::Ready(id.clone())
    });
    assert!(close_to(shot.image().pixel(450, 400), RED));
}

#[test]
fn an_output_is_copied_over_screencopy() {
    let (session, right, _client) = screens();
    let image = screencopy(session.connect(), &right, None, false).expect("a copy");
    assert_eq!((image.width, image.height), (WIDTH as u32, HEIGHT as u32));
    assert!(close_to(image.pixel(250, 200), RED));
}

#[test]
fn a_copy_into_a_buffer_unlike_those_offered_ends_its_client() {
    let (session, right, _client) = screens();
    for (format, size) in [
        (wl_shm::Format::Abgr8888, None),
        (wl_shm::Format::Argb8888, Some((WIDTH - 1, HEIGHT))),
    ] {
        let error = screencopy_in(session.connect(), &right, format, size)
            .unwrap_or_else(|| panic!("{format:?} {size:?} let through"));
        assert_eq!(
            (error.object_interface.as_str(), error.code),
            ("zwlr_screencopy_frame_v1", 1),
            "{}",
            error.message
        );
    }
    assert!(screencopy_in(session.connect(), &right, wl_shm::Format::Xrgb8888, None).is_none());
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
    assert!(set_power(session.connect(), &right, false));
    assert!(screencopy(session.connect(), &right, None, false).is_none());
}

const RED_ONLY: (i32, i32) = (150, 200);
const GREEN_ONLY: (i32, i32) = (450, 350);

#[test]
fn a_window_kept_out_of_captures_is_black_in_them_and_shown_on_the_display() {
    let (session, _windows) = windows();
    session.change_settings(|desktop| {
        desktop.window_rules = vec![WindowRule {
            app_id: "red".to_owned(),
            hidden_from_captures: true,
            ..WindowRule::default()
        }];
    });
    session.settle();
    let output = session.outputs()[0].name.clone();
    let image = Capture::new(session.connect(), &Source::Output(&output))
        .take()
        .image();
    assert!(close_to(image.pixel(RED_ONLY.0, RED_ONLY.1), BLACK));
    assert!(close_to(image.pixel(GREEN_ONLY.0, GREEN_ONLY.1), GREEN));
    let copied = screencopy(session.connect(), &output, None, false).expect("a copy");
    assert!(close_to(copied.pixel(RED_ONLY.0, RED_ONLY.1), BLACK));
    let window = Capture::new(session.connect(), &Source::Window("red"))
        .take()
        .image();
    assert!(close_to(window.pixel(150, 100), BLACK));
    let shown = session.screenshot();
    assert!(close_to(shown.pixel(RED_ONLY.0, RED_ONLY.1), RED));
}

#[test]
fn a_locked_session_is_black_in_captures() {
    let (session, _windows) = windows();
    let locker = Locker::lock(session.connect(), 0x00C0_8020);
    locker.wait_locked();
    session.settle();
    let output = session.outputs()[0].name.clone();
    let copied = screencopy(session.connect(), &output, None, false).expect("a copy");
    for (x, y) in [(10, 10), RED_ONLY, GREEN_ONLY] {
        assert!(
            close_to(copied.pixel(x, y), BLACK),
            "{:?}",
            copied.pixel(x, y)
        );
    }
    assert!(close_to(
        session.screenshot().pixel(10, 10),
        [0xC0, 0x80, 0x20]
    ));
}
