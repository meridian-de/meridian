//! Tests of what GTK draws need a display: each runs as a client of a
//! headless session, in a process of its own.

use std::{process::Command, time::Duration};

use adw::prelude::*;
use meridian_testing::Session;

const IN_SESSION: &str = "MERIDIAN_SHELL_PROBE";

/// Runs `body` on a main thread with a display and animations, or, outside
/// the session, runs the calling test there and fails with what it said.
pub fn in_session(body: impl FnOnce()) {
    in_session_with(&[], body);
}

/// As [`in_session`], the session's settings set as `settings` say: a
/// path, key and value each.
pub fn in_session_with(settings: &[(&str, &str, &str)], body: impl FnOnce()) {
    if std::env::var_os(IN_SESSION).is_some() {
        gtk::init().expect("a display");
        adw::init().expect("libadwaita");
        gtk::Settings::default()
            .expect("settings")
            .set_gtk_enable_animations(true);
        body();
        return;
    }
    let test = std::thread::current().name().unwrap_or_default().to_owned();
    let session = settings
        .iter()
        .fold(Session::builder(), |builder, (path, key, value)| {
            builder.setting(path, key, value)
        })
        .start();
    let mut command: Command = session.command(std::env::current_exe().expect("the test binary"));
    command
        .args(["--exact", &test, "--nocapture", "--test-threads=1"])
        .env(IN_SESSION, "1");
    let output = session.run(command);
    assert!(
        output.status.success(),
        "{test} in the session:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A window showing `child`, up and mapped.
pub fn show(child: &impl IsA<gtk::Widget>) -> gtk::Window {
    let window = gtk::Window::builder()
        .default_width(300)
        .default_height(200)
        .build();
    window.set_child(Some(child));
    window.present();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !child.is_mapped() {
        assert!(
            std::time::Instant::now() < deadline,
            "the window never mapped"
        );
        glib::MainContext::default().iteration(false);
    }
    window
}

/// Runs the main loop for `length`.
pub fn spin(length: Duration) {
    let context = glib::MainContext::default();
    let deadline = std::time::Instant::now() + length;
    while std::time::Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Runs the main loop until `condition` holds, failing with `what` if it
/// does not within five seconds.
pub fn spin_until(what: &str, mut condition: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}
