//! The bell an app rings, as terminals do, played from the sound theme.

use std::{fs, os::unix::fs::PermissionsExt};

use meridian_testing::{Session, Window, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");

#[test]
fn a_bell_rung_by_an_app_is_heard() {
    let session = Session::start();
    // Stands in for PipeWire's player, writing down what it plays.
    let heard = session.directory().join("played");
    let player = session.directory().join("bin/pw-play");
    fs::write(
        &player,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", heard.display()),
    )
    .expect("a player");
    fs::set_permissions(&player, fs::Permissions::from_mode(0o755)).expect("the player runs");
    let sounds = session.directory().join("data/sounds/freedesktop/stereo");
    fs::create_dir_all(&sounds).expect("a sound theme");
    fs::write(sounds.join("bell.oga"), "").expect("a bell");

    let _shell = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the shell on the bus", || {
        bus.has_owner(&connection, "org.meridian.Shell")
    });
    let terminal = Window::open(session.compositor(), "Terminal");
    terminal.ring_bell();
    wait_until("the bell played", || {
        fs::read_to_string(&heard).is_ok_and(|heard| heard.contains("bell"))
    });
}
