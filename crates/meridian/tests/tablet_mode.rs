mod support;

use std::time::Duration;

use meridian::{
    control::{Chassis, Event, Fake, Request, Response},
    settings::TabletSetting,
};

use support::Session;

fn tablet_mode(session: &Session) -> bool {
    match session.request(Request::TabletMode) {
        Response::TabletMode { on, .. } => on,
        other => panic!("not an answer of tablet mode: {other:?}"),
    }
}

fn fake(session: &Session, fake: Fake) {
    session.request(Request::Fake(fake));
}

#[test]
fn a_tablet_is_in_tablet_mode_until_a_keyboard_is_attached() {
    let session = Session::start();
    fake(&session, Fake::Chassis(Chassis::Detachable));
    assert!(!tablet_mode(&session), "with no touchscreen");
    fake(&session, Fake::Touchscreen(true));
    assert!(tablet_mode(&session));
    fake(&session, Fake::Keyboard(true));
    assert!(!tablet_mode(&session), "with its keyboard on");
    fake(&session, Fake::Keyboard(false));
    assert!(tablet_mode(&session));
}

#[test]
fn a_convertible_follows_its_hinge_whatever_keyboard_it_has() {
    let session = Session::start();
    fake(&session, Fake::Chassis(Chassis::Convertible));
    fake(&session, Fake::Keyboard(true));
    fake(&session, Fake::TabletSwitch(true));
    assert!(tablet_mode(&session));
    fake(&session, Fake::TabletSwitch(false));
    assert!(!tablet_mode(&session));
}

#[test]
fn a_desktop_with_a_touchscreen_and_no_keyboard_stays_a_desktop() {
    let session = Session::start();
    fake(&session, Fake::Chassis(Chassis::Other));
    fake(&session, Fake::Touchscreen(true));
    assert!(!tablet_mode(&session));
}

#[test]
fn the_setting_holds_tablet_mode_on_or_off() {
    let session = Session::start();
    fake(&session, Fake::Chassis(Chassis::Other));
    session.change_settings(|desktop| desktop.behaviour.tablet_mode = TabletSetting::On);
    assert!(tablet_mode(&session));
    fake(&session, Fake::Chassis(Chassis::Tablet));
    fake(&session, Fake::Touchscreen(true));
    session.change_settings(|desktop| desktop.behaviour.tablet_mode = TabletSetting::Off);
    assert!(!tablet_mode(&session));
    session.change_settings(|desktop| desktop.behaviour.tablet_mode = TabletSetting::Auto);
    assert!(tablet_mode(&session));
}

#[test]
fn subscribers_hear_tablet_mode_turn() {
    let session = Session::start();
    fake(&session, Fake::Chassis(Chassis::Other));
    let events = session.subscribe(&["tablet"]);
    session.settle();
    session.change_settings(|desktop| desktop.behaviour.tablet_mode = TabletSetting::On);
    session.settle();
    let mut heard = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_millis(500)) {
        heard.push(event);
    }
    assert!(
        heard.contains(&Event::Tablet {
            on: true,
            device: false
        }),
        "{heard:?}"
    );
}
