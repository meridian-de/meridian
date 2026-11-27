use crate::support;
use std::{
    thread,
    time::{Duration, Instant},
};

use meridian::settings::Animations;
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
};

use support::{
    BACKGROUND, Heard, Session, Solid, assert_color, close_to, locker::Locker, solid::Layered,
    wait_until,
};

const AMBER: u32 = 0xC01C28;

const MIDDLE: (i32, i32) = (480, 400);

#[test]
fn a_session_starting_comes_out_of_black_once_its_desktop_drew() {
    let started = Instant::now();
    let session = Session::configured(|config| {
        config.fade_in = true;
        config.desktop.animations = Animations {
            enabled: true,
            ..Animations::default()
        };
    });
    thread::sleep(Duration::from_millis(500));
    assert_color(&session.screenshot(), MIDDLE, [0, 0, 0]);

    let panel = session.open(
        Solid::new("panel", 0x3060C0)
            .size(300, 32)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: 32,
                ..Layered::default()
            }),
    );
    panel
        .heard()
        .wait_for("the panel drawn", |heard| *heard == Heard::Drawn);
    wait_until(
        || close_to(session.screenshot().pixel(MIDDLE.0, MIDDLE.1), BACKGROUND),
        "the desktop out of black",
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "it came out as the desktop drew, not once it gave up waiting"
    );
}

#[test]
fn a_session_starting_waits_for_the_shell_rather_than_the_desktop_icons() {
    let session = Session::configured(|config| {
        config.fade_in = true;
        config.desktop.animations = Animations {
            enabled: true,
            ..Animations::default()
        };
    });
    let icons = session.open(
        Solid::new("spiral-desktop", AMBER)
            .size(0, 0)
            .layered(Layered {
                layer: Layer::Bottom,
                anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                ..Layered::default()
            }),
    );
    icons
        .heard()
        .wait_for("the icons drawn", |heard| *heard == Heard::Drawn);
    thread::sleep(Duration::from_millis(800));
    assert_color(&session.screenshot(), MIDDLE, [0, 0, 0]);

    let panel = session.open(
        Solid::new("panel", 0x3060C0)
            .size(300, 32)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: 32,
                ..Layered::default()
            }),
    );
    panel
        .heard()
        .wait_for("the panel drawn", |heard| *heard == Heard::Drawn);
    wait_until(
        || {
            close_to(
                session.screenshot().pixel(MIDDLE.0, MIDDLE.1),
                [0xC0, 0x1C, 0x28],
            )
        },
        "the desktop out of black",
    );
}

#[test]
fn a_login_screen_comes_out_of_black_onto_its_lock_and_never_the_desktop() {
    let started = Instant::now();
    let session = Session::configured(|config| {
        config.fade_in = true;
        config.desktop.animations = Animations {
            enabled: true,
            ..Animations::default()
        };
    });
    thread::sleep(Duration::from_millis(500));
    assert_color(&session.screenshot(), MIDDLE, [0, 0, 0]);

    let _locker = Locker::lock(session.connect(), AMBER);
    wait_until(
        || {
            let middle = session.screenshot().pixel(MIDDLE.0, MIDDLE.1);
            assert!(
                !close_to(middle, BACKGROUND),
                "the desktop showed on the way to the lock: {middle:?}"
            );
            close_to(middle, [0xC0, 0x1C, 0x28])
        },
        "the lock out of black",
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "it came out as the lock covered the outputs, not once it gave up waiting"
    );
}
