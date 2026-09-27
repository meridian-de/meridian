//! Windows drawn see-through as their apps ask, over alpha-modifier.

mod support;

use support::{BACKGROUND, Heard, Session, Solid, alpha, assert_color};

#[test]
fn a_window_faded_by_its_app_lets_the_desktop_through() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("player", 0x000000).with_input());
    session.settle();
    let Heard::Opened { surface, .. } = client
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    else {
        unreachable!()
    };
    alpha::fade(&surface, 0.5);
    session.settle();
    let middle = (window.x + window.width / 2, window.y + window.height / 2);
    assert_color(
        &session.screenshot(),
        middle,
        BACKGROUND.map(|channel| channel / 2),
    );
}
