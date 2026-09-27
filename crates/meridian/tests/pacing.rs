//! Updates that wait before they are shown: games presenting in FIFO mode
//! have each frame shown, one a refresh, and players timing their frames
//! have them shown no sooner than asked.

mod support;

use std::time::{Duration, Instant};

use support::{Heard, Session, Solid, pacing, solid::Running};
use wayland_client::protocol::wl_surface::WlSurface;

fn surface(client: &Running) -> WlSurface {
    match client
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    {
        Heard::Opened { surface, .. } => surface,
        _ => unreachable!(),
    }
}

#[test]
fn updates_in_fifo_are_each_shown_a_refresh_apart() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("game", 0x30C060).with_input());
    session.settle();
    let started = Instant::now();
    let shown = pacing::fifo_commits(&surface(&client), 6);
    assert_eq!((shown.presented, shown.discarded), (6, 0), "{shown:?}");
    let took = shown.last.expect("shown") - started;
    assert!(
        took >= Duration::from_millis(60),
        "all shown within {took:?}"
    );
}

#[test]
fn an_update_timed_for_later_is_shown_no_sooner() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    session.settle();
    let started = Instant::now();
    let shown = pacing::timed_commit(&surface(&client), Duration::from_millis(300));
    assert_eq!(shown.presented, 1, "{shown:?}");
    let took = shown.last.expect("shown") - started;
    assert!(took >= Duration::from_millis(280), "shown after {took:?}");
}
