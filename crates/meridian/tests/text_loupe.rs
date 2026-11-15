use crate::support;
use meridian::control::{Fake, Image, Request, TouchAction};

use support::{Session, Solid};

const EDITOR: u32 = 0xFF_FFFF;
const WIDTH: i32 = 600;
const HEIGHT: i32 = 400;
const LINE: i32 = 200;
const LINE_HEIGHT: i32 = 18;

fn editor(
    session: &Session,
    solid: impl FnOnce(Solid) -> Solid,
) -> (support::solid::Running, (i32, i32)) {
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let solid = solid(
        Solid::new("editor", EDITOR)
            .size(WIDTH, HEIGHT)
            .with_text_field()
            .text_cursor_down(LINE),
    );
    let (client, window) = session.open_window(solid);
    session.move_window(window.id, 180, 100);
    session.settle();
    let window = session.window(window.id);
    let surface = (window.x, window.y + window.height - HEIGHT);
    (client, (surface.0 + 40, surface.1 + LINE))
}

fn drag_along(session: &Session, (x, line): (i32, i32)) {
    let y = f64::from(line + LINE_HEIGHT + 30);
    session.request(Request::Touch(TouchAction::Down {
        finger: 1,
        x: f64::from(x),
        y,
    }));
    for step in 1..=10 {
        session.request(Request::Touch(TouchAction::Move {
            finger: 1,
            x: f64::from(x + step * 15),
            y,
        }));
        session.settle();
    }
}

fn lift(session: &Session) {
    session.request(Request::Touch(TouchAction::Up { finger: 1 }));
    session.settle();
}

fn changed_above(before: &Image, after: &Image, (x, line): (i32, i32)) -> usize {
    (line - 80..line)
        .flat_map(|y| (x - 40..x + 260).map(move |x| (x, y)))
        .filter(|&(x, y)| before.pixel(x, y) != after.pixel(x, y))
        .count()
}

#[test]
fn a_finger_dragging_the_text_cursor_shows_the_loupe_above_the_line_until_it_lifts() {
    let session = Session::start();
    let (_editor, line) = editor(&session, Solid::text_cursor_following);
    shows_the_loupe_until_lifted(&session, line);
}

#[test]
fn a_finger_selecting_where_an_app_points_its_hidden_loupe_shows_the_loupe_there() {
    let session = Session::start();
    let (_editor, line) = editor(&session, Solid::pointing_popup);
    shows_the_loupe_until_lifted(&session, line);
}

fn shows_the_loupe_until_lifted(session: &Session, line: (i32, i32)) {
    let before = session.screenshot();
    drag_along(session, line);
    let dragging = session.screenshot();
    assert!(
        changed_above(&before, &dragging, line) > 500,
        "no loupe over the line"
    );
    lift(session);
    assert_eq!(
        changed_above(&before, &session.screenshot(), line),
        0,
        "the loupe stayed"
    );
}

#[test]
fn a_finger_dragging_while_the_text_cursor_stays_shows_no_loupe() {
    let session = Session::start();
    let (_editor, line) = editor(&session, |solid| solid);
    let before = session.screenshot();
    drag_along(&session, line);
    assert_eq!(
        changed_above(&before, &session.screenshot(), line),
        0,
        "a loupe while scrolling"
    );
    lift(&session);
}
