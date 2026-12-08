use crate::support;
use std::{
    thread,
    time::{Duration, Instant},
};

use meridian::control::{KeyAction, PointerAction, Request, Switch, WindowInfo};
use wayland_client::Proxy;

use support::{
    BACKGROUND, Heard, Session, Solid, close_to,
    heard::Running,
    idle::{Idleness, watch},
    locker::Locker,
    solid,
};

const TIMEOUT_MS: u32 = 300;
/// Longer than the timeout by enough that idle would have come.
const QUIET: Duration = Duration::from_millis(900);

fn watching(session: &Session, input_only: bool) -> Running<Idleness> {
    watch(session.connect(), TIMEOUT_MS, input_only)
}

fn idled(watcher: &Running<Idleness>) -> bool {
    watcher.heard().heard().contains(&Idleness::Idled)
}

fn inhibitor(session: &Session) -> (solid::Running, WindowInfo) {
    let (client, window) = session.open_window(Solid::new("inhibitor", 0x3584E4).inhibiting_idle());
    client.heard().wait_for("idle held off", |heard| {
        matches!(heard, Heard::HoldingIdle(_))
    });
    session.settle();
    (client, window)
}

#[test]
fn idle_comes_and_input_ends_it() {
    let session = Session::start();
    let watcher = watching(&session, false);
    watcher
        .heard()
        .wait_for("idle", |heard| *heard == Idleness::Idled);

    let mark = watcher.heard().mark();
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: 100.0,
        y: 100.0,
    }));
    watcher
        .heard()
        .wait_since(mark, "the pointer ending idle", |heard| {
            *heard == Idleness::Resumed
        });
    watcher
        .heard()
        .wait_since(mark, "idle again", |heard| *heard == Idleness::Idled);

    let mark = watcher.heard().mark();
    session.key("a", KeyAction::Tap);
    watcher
        .heard()
        .wait_since(mark, "a key ending idle", |heard| {
            *heard == Idleness::Resumed
        });
}

#[test]
fn a_shown_inhibitor_holds_idle_off() {
    let session = Session::start();
    let (_client, window) = inhibitor(&session);
    let watcher = watching(&session, false);
    thread::sleep(QUIET);
    assert!(!idled(&watcher));

    session.minimize(window.id, Switch::On);
    watcher
        .heard()
        .wait_for("idle once minimized", |heard| *heard == Idleness::Idled);
}

#[test]
fn an_inhibitor_behind_the_lock_does_not_count() {
    let session = Session::start();
    let (_client, _window) = inhibitor(&session);
    let watcher = watching(&session, false);
    thread::sleep(QUIET);
    assert!(!idled(&watcher));

    let locker = Locker::lock(session.connect(), 0xC01C28);
    locker.wait_locked();
    watcher
        .heard()
        .wait_for("idle once locked", |heard| *heard == Idleness::Idled);
}

#[test]
fn input_idle_ignores_inhibitors() {
    let session = Session::start();
    let (_client, _window) = inhibitor(&session);
    let watcher = watching(&session, true);
    watcher
        .heard()
        .wait_for("idle", |heard| *heard == Idleness::Idled);
}

fn destroy_inhibitor(client: &solid::Running) {
    let Heard::HoldingIdle(inhibitor) = client.heard().wait_for("the inhibitor", |heard| {
        matches!(heard, Heard::HoldingIdle(_))
    }) else {
        unreachable!()
    };
    inhibitor.destroy();
    let backend = inhibitor
        .backend()
        .upgrade()
        .expect("the client is connected");
    wayland_client::Connection::from_backend(backend)
        .flush()
        .expect("the inhibitor let go of");
}

#[test]
fn letting_go_of_the_inhibitor_lets_idle_come() {
    let session = Session::start();
    let (client, _window) = inhibitor(&session);
    let watcher = watching(&session, false);
    thread::sleep(QUIET);
    assert!(!idled(&watcher));

    destroy_inhibitor(&client);
    watcher
        .heard()
        .wait_for("idle once let go of", |heard| *heard == Idleness::Idled);
}

#[test]
fn destroying_an_active_surface_inhibitor_waits_a_full_idle_timeout() {
    let session = Session::start();
    let (client, _window) = inhibitor(&session);
    let watcher = watch(session.connect(), 600, false);
    thread::sleep(Duration::from_millis(450));
    assert!(!idled(&watcher));

    let released_at = Instant::now();
    destroy_inhibitor(&client);
    watcher
        .heard()
        .wait_for("idle after active inhibitor destroyed", |heard| {
            *heard == Idleness::Idled
        });
    let elapsed = released_at.elapsed();
    assert!(
        elapsed >= Duration::from_millis(500),
        "idle fired {elapsed:?} after destroying an active 600ms inhibitor"
    );
}

#[test]
fn destroying_a_hidden_surface_inhibitor_does_not_extend_idle_timeout() {
    let session = Session::start();
    let (client, window) = inhibitor(&session);
    session.minimize(window.id, Switch::On);
    session.settle();

    let watcher = watch(session.connect(), 600, false);
    thread::sleep(Duration::from_millis(450));
    assert!(!idled(&watcher));

    let released_at = Instant::now();
    destroy_inhibitor(&client);
    watcher
        .heard()
        .wait_for("idle after hidden inhibitor destroyed", |heard| {
            *heard == Idleness::Idled
        });
    let elapsed = released_at.elapsed();
    assert!(
        elapsed < Duration::from_millis(450),
        "destroying a hidden inhibitor extended idle wait to {elapsed:?}"
    );
}

#[test]
fn dimmed_the_displays_show_a_quarter_as_bright_until_input() {
    let session = Session::start();
    let middle = || session.screenshot().pixel(480, 400);
    session.request(Request::Dim(true));
    session.settle();
    let dimmed = middle();
    let quarter = BACKGROUND.map(|channel| channel / 4);
    assert!(close_to(dimmed, quarter), "{dimmed:?}, not {quarter:?}");

    session.request(Request::Pointer(PointerAction::MoveTo {
        x: 100.0,
        y: 100.0,
    }));
    session.settle();
    let lit = middle();
    assert!(close_to(lit, BACKGROUND), "{lit:?} after input");

    session.request(Request::Dim(true));
    session.request(Request::Dim(false));
    session.settle();
    assert!(close_to(middle(), BACKGROUND));
}
