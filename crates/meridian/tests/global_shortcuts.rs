//! Shortcuts taken from the session for apps, as the global shortcuts
//! portal binds them: their keys reach the portal whatever window has the
//! keyboard, and not that window.

use crate::support;
use support::{
    Heard, Session, Solid,
    locker::Locker,
    shortcuts::{Shortcuts, Told},
};

const KEY_M: u32 = 50;
const KEY_B: u32 = 48;
const AMBER: u32 = 0xFFBF00;

fn pressed(heard: &Heard, code: u32) -> bool {
    *heard
        == Heard::Key {
            code,
            pressed: true,
        }
}

#[test]
fn a_bound_shortcut_hears_its_keys_and_the_window_does_not() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("editor", 0xFFFFFF).with_input());
    session.focus(window.id);
    let mut shortcuts = Shortcuts::connect(session.connect());
    let (mute, told) = shortcuts.bind("<Control><Alt>m");
    assert_eq!(told, Told::Bound);

    session.chord(&["Control_L", "Alt_L", "m"]);
    shortcuts.wait_told(&mute, &[Told::Pressed, Told::Released]);
    session.type_text("b");
    client
        .heard()
        .wait_for("the key after", |heard| pressed(heard, KEY_B));
    assert!(
        !client
            .heard()
            .heard()
            .iter()
            .any(|heard| pressed(heard, KEY_M))
    );
}

#[test]
fn keys_that_type_or_are_taken_are_refused() {
    let session = Session::start();
    let mut shortcuts = Shortcuts::connect(session.connect());
    for accelerator in [
        "m",
        "<Shift>m",
        "<Super>Return",
        "<Control><Alt>BackSpace",
        "",
        "<Control>nokey",
    ] {
        assert_eq!(
            shortcuts.bind(accelerator).1,
            Told::Refused,
            "{accelerator}"
        );
    }
    assert_eq!(shortcuts.bind("F9").1, Told::Bound);
    assert_eq!(shortcuts.bind("<Super>F9").1, Told::Bound);
    assert_eq!(shortcuts.bind("F9").1, Told::Refused);
}

#[test]
fn keys_given_back_reach_the_window_again() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("editor", 0xFFFFFF).with_input());
    session.focus(window.id);
    let mut shortcuts = Shortcuts::connect(session.connect());
    let (mute, _) = shortcuts.bind("<Control><Alt>m");
    shortcuts.unbind(&mute);
    session.chord(&["Control_L", "Alt_L", "m"]);
    client
        .heard()
        .wait_for("the shortcut's key", |heard| pressed(heard, KEY_M));
}

#[test]
fn bound_shortcuts_rest_while_the_session_is_locked() {
    let session = Session::start();
    let mut shortcuts = Shortcuts::connect(session.connect());
    let (mute, _) = shortcuts.bind("<Control><Alt>m");
    let locker = Locker::lock(session.connect(), AMBER);
    locker.wait_locked();
    session.chord(&["Control_L", "Alt_L", "m"]);
    session.settle();
    drop(locker);
    shortcuts.bind("F9");
    assert_eq!(shortcuts.told(&mute), [Told::Bound]);
}

#[test]
fn a_window_keeping_the_shortcuts_gets_their_keys() {
    let session = Session::start();
    let mut shortcuts = Shortcuts::connect(session.connect());
    let (mute, _) = shortcuts.bind("<Control><Alt>m");
    let (client, _) = session.open_window(
        Solid::new("remote", 0xFF0000)
            .with_input()
            .inhibiting_shortcuts(),
    );
    client.heard().wait_for("the shortcuts", |heard| {
        *heard == Heard::ShortcutsInhibited(true)
    });
    session.chord(&["Control_L", "Alt_L", "m"]);
    client
        .heard()
        .wait_for("the shortcut's key", |heard| pressed(heard, KEY_M));
    assert_eq!(shortcuts.told(&mute), [Told::Bound]);
}
