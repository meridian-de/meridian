//! A session taken over by a stream, as `meridian_frames_v1` asks: everything on
//! a display made for it, the monitors out of the layout, and the lock for
//! someone at the PC.

use crate::support;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use meridian::{
    WindowId,
    control::{Image, LayoutSwitch, PenAction, Request, Response, Shot},
    settings::{KeyboardLayout, WindowRule},
};
use support::{
    Heard, Session, Solid,
    bus::Bus,
    displays::set_power,
    frames::{Taker, Told},
    idle::{self, Idleness},
    locker::{Locker, Locking, Manner},
    screencopy::screencopy,
    solid,
};
use zbus::{
    Message,
    blocking::{MessageIterator, connection},
    message::{self, Flags},
    names::InterfaceName,
    zvariant::ObjectPath,
};

const WINDOW: u32 = 0x33_66_99;
const LOCK: u32 = 0xaa_55_00;
const DISPLAY: &str = "STREAM-1";
const MONITOR: &str = "HEADLESS-1";

fn rgb(color: u32) -> [u8; 3] {
    let [_, r, g, b] = color.to_be_bytes();
    [r, g, b]
}

fn close(got: [u8; 3], wanted: [u8; 3]) -> bool {
    got.iter()
        .zip(wanted)
        .all(|(got, wanted)| got.abs_diff(wanted) <= 6)
}

fn wait_until(mut holds: impl FnMut() -> bool, what: &str) {
    let started = Instant::now();
    while !holds() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "never came to pass: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn outputs(session: &Session) -> Vec<String> {
    session
        .outputs()
        .into_iter()
        .filter(|output| output.width > 0)
        .map(|output| output.name)
        .collect()
}

fn with_window(session: &Session) -> (solid::Running, WindowId) {
    let (client, window) = session.open_window(Solid::new("moved", WINDOW));
    session.request(Request::Move {
        window: window.id,
        x: 90,
        y: 70,
    });
    session.settle();
    (client, window.id)
}

fn take(session: &Session) -> Taker {
    let taker = Taker::take_session(session.connect(), (1600, 900), 90_000, 180);
    let told = taker.client.heard().wait_for("the images", |told| {
        matches!(told, Told::Done | Told::Stopped)
    });
    assert_eq!(told, Told::Done, "no frames from the display made");
    session.settle();
    taker
}

fn shot_of(session: &Session, output: &str) -> Image {
    match session.request(Request::Screenshot(Shot::Output(output.to_owned()))) {
        Response::Screenshot { image, .. } => image,
        other => panic!("no picture of {output}: {other:?}"),
    }
}

fn tap(session: &Session, key: &str) {
    session.chord(&[key]);
}

fn window_shows(session: &Session, id: WindowId, output: &str) -> bool {
    let window = session.window(id);
    let placed = session.output(output);
    let x = window.x + window.width / 2 - placed.x;
    let y = window.y + window.height / 2 - placed.y;
    let shot = shot_of(session, output);
    let at = |v: i32| (f64::from(v) * placed.scale) as i32;
    close(shot.pixel(at(x), at(y)), rgb(WINDOW))
}

#[test]
fn the_session_moves_to_a_display_like_the_clients_and_the_monitors_leave() {
    let session = Session::start();
    let (_client, window) = with_window(&session);
    let _taker = take(&session);
    assert_eq!(outputs(&session), [DISPLAY]);
    let display = session.output(DISPLAY);
    // 1600 x 900 pixels at a scale of 1.5.
    assert_eq!((display.width, display.height), (1067, 600));
    assert!(window_shows(&session, window, DISPLAY));
}

#[test]
fn losing_the_stream_changes_nothing_and_the_next_picks_up() {
    let session = Session::start();
    let (_client, window) = with_window(&session);
    let taker = take(&session);
    let at = session.window(window);
    taker.stop();
    session.settle();
    assert_eq!(outputs(&session), [DISPLAY]);
    assert_eq!(session.window(window).x, at.x);
    let shown = |session: &Session| {
        session
            .outputs()
            .into_iter()
            .find(|output| output.name == DISPLAY)
            .is_some_and(|output| output.powered)
    };
    wait_until(|| !shown(&session), "the display dark with nobody watching");
    let _again = take(&session);
    assert_eq!(outputs(&session), [DISPLAY]);
    wait_until(|| shown(&session), "the display lit for who came back");
    assert!(window_shows(&session, window, DISPLAY));
}

#[test]
fn connecting_at_another_size_fits_the_display() {
    let session = Session::start();
    drop(take(&session));
    session.settle();
    let taker = Taker::take_session(session.connect(), (800, 600), 60_000, 120);
    taker.client.heard().wait_for("the images", |told| {
        matches!(told, Told::Done | Told::Stopped)
    });
    session.settle();
    let display = session.output(DISPLAY);
    assert_eq!((display.width, display.height), (800, 600));
    assert_eq!(outputs(&session), [DISPLAY]);
}

#[test]
fn a_key_at_the_pc_brings_the_lock_on_the_monitors_alone() {
    let session = Session::start();
    let (client, window) = with_window(&session);
    let _taker = take(&session);
    let mark = client.heard().mark();
    tap(&session, "a");
    session.settle();
    assert!(
        !outputs(&session).contains(&MONITOR.to_owned()),
        "nothing shows on the monitors before the lock"
    );
    let locker = Locker::lock_in(session.connect(), LOCK, Manner::FollowsDisplays);
    locker.wait_locked();
    wait_until(
        || outputs(&session).contains(&MONITOR.to_owned()),
        "the monitors back for the lock",
    );
    wait_until(
        || {
            let shot = shot_of(&session, MONITOR);
            close(shot.pixel(10, 10), rgb(LOCK))
        },
        "the lock on the monitor",
    );
    assert!(
        window_shows(&session, window, DISPLAY),
        "the stream's display goes on showing the session"
    );
    tap(&session, "b");
    locker
        .heard()
        .wait_for("the key", |heard| matches!(heard, Locking::Key(_)));
    session.settle();
    let reached = client.heard().heard().split_off(mark);
    assert!(
        !reached.iter().any(|heard| matches!(heard, Heard::Text(_))),
        "keys at the PC reached the session: {reached:?}"
    );
}

fn logind(address: &str) -> mpsc::Receiver<Message> {
    let bus = connection::Builder::address(address)
        .and_then(|builder| builder.name("org.freedesktop.login1"))
        .and_then(connection::Builder::build)
        .expect("logind's name on the system bus");
    let (heard, hearing) = mpsc::channel();
    std::thread::spawn(move || {
        for message in MessageIterator::from(&bus).flatten() {
            if message.message_type() == message::Type::MethodCall && heard.send(message).is_err() {
                break;
            }
        }
    });
    hearing
}

#[test]
fn a_key_at_the_pc_asks_logind_for_the_lock_without_waiting() {
    let directory = tempfile::tempdir().expect("a directory");
    let system_bus = Bus::start(directory.path());
    let logind = logind(&system_bus.address);
    let address = system_bus.address.clone();
    let session = Session::configured(|config| {
        config
            .environment
            .push(("DBUS_SYSTEM_BUS_ADDRESS".into(), address.into()));
    });
    let (_client, _window) = with_window(&session);
    let _taker = take(&session);
    tap(&session, "a");
    let started = Instant::now();
    let call = loop {
        let left = Duration::from_secs(10).saturating_sub(started.elapsed());
        let call = logind.recv_timeout(left).expect("the lock asked of logind");
        if call
            .header()
            .member()
            .is_some_and(|member| member == "Lock")
        {
            break call;
        }
    };
    let header = call.header();
    assert_eq!(
        header.path().map(ObjectPath::as_str),
        Some("/org/freedesktop/login1/session/auto")
    );
    assert_eq!(
        header.interface().map(InterfaceName::as_str),
        Some("org.freedesktop.login1.Session")
    );
    assert!(
        header.primary().flags().contains(Flags::NoReplyExpected),
        "the lock asked for waits for an answer"
    );
}

#[test]
fn keys_at_the_pc_reach_the_lock_in_the_layout_in_use() {
    let layout = KeyboardLayout::from_layouts(&["us".to_owned(), "de".to_owned()], &[]);
    let session = Session::configured(|config| config.desktop.input.layout = layout);
    session.request(Request::KeyboardLayouts(Some(LayoutSwitch::Next)));
    let _taker = take(&session);
    tap(&session, "a");
    let locker = Locker::lock_in(session.connect(), LOCK, Manner::FollowsDisplays);
    locker.wait_locked();
    wait_until(
        || outputs(&session).contains(&MONITOR.to_owned()),
        "the monitors back for the lock",
    );
    tap(&session, "b");
    locker
        .heard()
        .wait_for("the key", |heard| matches!(heard, Locking::Key(_)));
    let heard = locker.heard().heard();
    let told = heard.iter().find_map(|heard| match heard {
        Locking::Layout(layout) => Some(*layout),
        _ => None,
    });
    assert_eq!(told, Some(1), "the lock was told {heard:?}");
}

#[test]
fn someone_at_the_pc_keeps_the_session_from_idling() {
    let session = Session::start();
    let _taker = take(&session);
    let idleness = idle::watch(session.connect(), 500, true);
    idleness
        .heard()
        .wait_for("the session idle", |heard| *heard == Idleness::Idled);
    tap(&session, "a");
    idleness
        .heard()
        .wait_for("the session used again", |heard| {
            *heard == Idleness::Resumed
        });
}

#[test]
fn a_key_at_the_pc_lights_monitors_turned_dark_under_the_lock() {
    let session = Session::start();
    let _taker = take(&session);
    tap(&session, "a");
    let locker = Locker::lock_in(session.connect(), LOCK, Manner::FollowsDisplays);
    locker.wait_locked();
    wait_until(
        || outputs(&session).contains(&MONITOR.to_owned()),
        "the monitors back for the lock",
    );
    let powered = |session: &Session| session.output(MONITOR).powered;
    assert!(set_power(session.connect(), MONITOR, false));
    wait_until(|| !powered(&session), "the monitor dark");
    tap(&session, "b");
    wait_until(|| powered(&session), "the monitor lit again");
}

#[test]
fn unlocking_at_the_pc_hands_everything_back_where_it_was() {
    let session = Session::start();
    let (_client, window) = with_window(&session);
    let before = session.window(window);
    let taker = take(&session);
    tap(&session, "a");
    let locker = Locker::lock(session.connect(), LOCK);
    locker.wait_locked();
    wait_until(
        || outputs(&session).contains(&MONITOR.to_owned()),
        "the monitors back for the lock",
    );
    locker.unlock();
    taker
        .client
        .heard()
        .wait_for("the frames ended", |told| *told == Told::Stopped);
    session.settle();
    assert_eq!(outputs(&session), [MONITOR]);
    let after = session.window(window);
    assert_eq!((after.x, after.y), (before.x, before.y));
    assert!(window_shows(&session, window, MONITOR));
}

#[test]
fn a_lock_held_opens_for_a_stream() {
    let session = Session::start();
    let (_client, window) = with_window(&session);
    let locker = Locker::lock(session.connect(), LOCK);
    locker.wait_locked();
    let _taker = take(&session);
    locker
        .heard()
        .wait_for("the lock let go", |heard| *heard == Locking::Finished);
    assert!(window_shows(&session, window, DISPLAY));
}

#[test]
fn a_lock_from_the_streams_side_shows_on_its_display_and_it_goes_on() {
    let session = Session::start();
    let (_client, window) = with_window(&session);
    let taker = take(&session);
    let locker = Locker::lock(session.connect(), LOCK);
    locker.wait_locked();
    wait_until(
        || close(shot_of(&session, DISPLAY).pixel(10, 10), rgb(LOCK)),
        "the lock on the stream's display",
    );
    let mark = taker.client.heard().mark();
    locker.unlock();
    session.request(Request::Move {
        window,
        x: 120,
        y: 90,
    });
    session.settle();
    assert_eq!(outputs(&session), [DISPLAY], "it stays with the stream");
    wait_until(
        || {
            taker.client.heard().heard()[mark..]
                .iter()
                .any(|told| matches!(told, Told::Frame { .. }))
        },
        "frames going on",
    );
    assert!(window_shows(&session, window, DISPLAY));
}

#[test]
fn frames_go_on_while_a_window_is_kept_out_of_captures() {
    let session = Session::start();
    let (_client, window) = with_window(&session);
    session.change_settings(|desktop| {
        desktop.window_rules = vec![WindowRule {
            app_id: "moved".to_owned(),
            hidden_from_captures: true,
            ..WindowRule::default()
        }];
    });
    let taker = take(&session);
    let mark = taker.client.heard().mark();
    session.request(Request::Move {
        window,
        x: 140,
        y: 90,
    });
    wait_until(
        || {
            taker.client.heard().heard()[mark..]
                .iter()
                .any(|told| matches!(told, Told::Frame { .. }))
        },
        "a frame told",
    );
}

#[test]
fn stopping_a_stream_ends_its_frames_and_keeps_the_display() {
    let session = Session::start();
    let (_client, window) = with_window(&session);
    let taker = take(&session);
    session.request(Request::StopStream);
    taker
        .client
        .heard()
        .wait_for("the stream stopped", |told| *told == Told::Stopped);
    drop(taker);
    session.settle();
    assert_eq!(outputs(&session), [DISPLAY]);
    let again = take(&session);
    assert_eq!(outputs(&session), [DISPLAY]);
    wait_until(
        || window_shows(&session, window, DISPLAY),
        "the window where it was",
    );
    drop(again);
}

fn framed_in(client: &solid::Running, span: Duration) -> usize {
    let mark = client.heard().mark();
    std::thread::sleep(span);
    client.heard().heard()[mark..]
        .iter()
        .filter(|heard| matches!(heard, Heard::Framed(_)))
        .count()
}

fn take_with_window_drawing(session: &Session) -> Taker {
    let taker = Taker::take_session(session.connect(), (1600, 900), 90_000, 180);
    let told = taker.client.heard().wait_for("the images", |told| {
        matches!(told, Told::Done | Told::Stopped)
    });
    assert_eq!(told, Told::Done, "no frames from the display made");
    std::thread::sleep(Duration::from_millis(500));
    taker
}

#[test]
fn with_nobody_watching_a_window_draws_about_once_a_second() {
    let session = Session::start();
    let client = session.open(Solid::new("game", WINDOW).playing().with_input());
    session.wait_count(1);
    let taker = take_with_window_drawing(&session);
    let shown = framed_in(&client, Duration::from_secs(1));
    drop(taker);
    std::thread::sleep(Duration::from_millis(500));
    let dark = framed_in(&client, Duration::from_secs(3));
    let again = take_with_window_drawing(&session);
    let back = framed_in(&client, Duration::from_secs(1));
    drop(again);
    assert!(shown >= 30, "{shown} in a second watched");
    assert!(
        (1..=4).contains(&dark),
        "{dark} in 3 s with nobody watching"
    );
    assert!(back > shown / 2, "{back} in a second, {shown} before");
}

#[test]
fn a_key_at_the_pc_leaves_a_display_nobody_watches_dark() {
    let session = Session::start();
    let client = session.open(Solid::new("game", WINDOW).playing().with_input());
    session.wait_count(1);
    drop(take_with_window_drawing(&session));
    std::thread::sleep(Duration::from_millis(500));
    tap(&session, "a");
    std::thread::sleep(Duration::from_millis(500));
    let dark = framed_in(&client, Duration::from_secs(3));
    assert!(
        (1..=4).contains(&dark),
        "{dark} in 3 s after a key at the PC"
    );
}

#[test]
fn another_capture_of_a_streams_display_shows_the_lock_black() {
    let session = Session::start();
    let (_client, _window) = with_window(&session);
    let taker = take(&session);
    let mark = taker.client.heard().mark();
    let locker = Locker::lock(session.connect(), LOCK);
    locker.wait_locked();
    session.settle();
    wait_until(
        || {
            taker.client.heard().heard()[mark..]
                .iter()
                .any(|told| matches!(told, Told::Frame { .. }))
        },
        "the stream shown the lock",
    );
    let copied = screencopy(session.connect(), DISPLAY, None, false).expect("a copy");
    assert!(
        close(copied.pixel(10, 10), [0, 0, 0]),
        "{:?}",
        copied.pixel(10, 10)
    );
}

#[test]
fn a_pen_at_the_pc_brings_the_lock_and_does_not_reach_the_stream() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("canvas", WINDOW).with_input());
    session.request(Request::Move {
        window: window.id,
        x: 90,
        y: 70,
    });
    session.settle();
    let _taker = take(&session);
    let info = session.window(window.id);
    let mark = client.heard().mark();

    let (x, y) = (
        f64::from(info.x + info.width / 2),
        f64::from(info.y + info.height / 2),
    );
    session.request(Request::Pen(PenAction::Near { x, y }));
    session.request(Request::Pen(PenAction::Tip(true)));
    session.request(Request::Pen(PenAction::Tip(false)));
    session.request(Request::Pen(PenAction::Away));
    session.settle();

    let reached = client.heard().heard().split_off(mark);
    assert!(
        !reached
            .iter()
            .any(|heard| matches!(heard, Heard::Pressed { .. })),
        "pen input at the PC reached the stream session: {reached:?}"
    );
    let locker = Locker::lock_in(session.connect(), LOCK, Manner::FollowsDisplays);
    locker.wait_locked();
    wait_until(
        || outputs(&session).contains(&MONITOR.to_owned()),
        "the monitors back for the lock",
    );
}
