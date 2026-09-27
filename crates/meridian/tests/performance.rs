//! How fast frames come, shown in a corner of every output when asked.

mod support;

use support::{BACKGROUND, Session, close_to, wait_until};

fn in_corner(session: &Session) -> (i32, i32) {
    (session.size.0 - 16 - 12, 16 + 12)
}

fn shows_panel(session: &Session) -> bool {
    let (x, y) = in_corner(session);
    let pixel = session.screenshot().pixel(x, y);
    pixel.iter().all(|&channel| channel < 0x60)
}

fn shows_nothing(session: &Session) -> bool {
    let (x, y) = in_corner(session);
    close_to(session.screenshot().pixel(x, y), BACKGROUND)
}

#[test]
fn the_overlay_shows_while_the_setting_asks() {
    let session = Session::start();
    session.settle();
    assert!(shows_nothing(&session));
    session.change_settings(|desktop| desktop.behaviour.performance_overlay = true);
    wait_until(|| shows_panel(&session), "the panel");
    session.change_settings(|desktop| desktop.behaviour.performance_overlay = false);
    wait_until(|| shows_nothing(&session), "the panel gone");
}

#[test]
fn the_shortcut_shows_and_hides_it() {
    let session = Session::start();
    session.settle();
    session.chord(&["Shift_L", "Super_L", "F12"]);
    wait_until(|| shows_panel(&session), "the panel");
    session.chord(&["Shift_L", "Super_L", "F12"]);
    wait_until(|| shows_nothing(&session), "the panel gone");
}
