//! How clients hand over what they draw.

mod support;

use support::{Decorations, Heard, RED, Session, Solid, assert_color};

#[test]
fn a_window_drawn_on_the_gpu_shows() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("gpu", 0xFF0000).dmabuf());
    session.settle();
    let middle = (window.x + window.width / 2, window.y + window.height / 2);
    assert_color(&session.screenshot(), middle, RED);
}

#[test]
fn a_single_pixel_can_fill_a_window() {
    let session = Session::start();
    let (_client, window) = session.open_window(
        Solid::new("pixel", 0xFF0000)
            .decorations(Decorations::Client)
            .single_pixel(),
    );
    session.settle();
    let shot = session.screenshot();
    for (x, y) in [
        (window.x + 2, window.y + 2),
        (window.x + window.width / 2, window.y + window.height / 2),
        (window.x + window.width - 3, window.y + window.height - 3),
    ] {
        assert_color(&shot, (x, y), RED);
    }
}

#[test]
fn clients_hear_when_what_they_drew_is_shown() {
    let session = Session::start();
    let (client, _window) =
        session.open_window(Solid::new("timed", 0xFF0000).hearing_presentation());
    client.heard().wait_for("the frame shown", |heard| {
        matches!(heard, Heard::Presented { .. })
    });
}
