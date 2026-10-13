mod support;

use std::{thread, time::Duration};

use meridian::{
    control::{Chassis, Event, Fake, PointerAction, Request, Response, Switch},
    settings::{Action, TabletSetting, WindowButton},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
};

use support::{BACKGROUND, Heard, Session, Solid, close_to, frame, solid::Layered, wait_until};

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

#[test]
fn subscribers_hear_each_going_home() {
    let session = Session::start();
    let events = session.subscribe(&["home"]);
    session.settle();
    for _ in 0..2 {
        session.request(Request::Action(Action::Home));
    }
    let mut heard = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_millis(500)) {
        heard.push(event);
    }
    assert_eq!(heard, [Event::Home, Event::Home]);
}

fn hold_tablet_mode(session: &Session, on: bool) {
    let setting = if on {
        TabletSetting::On
    } else {
        TabletSetting::Off
    };
    session.change_settings(|desktop| desktop.behaviour.tablet_mode = setting);
    session.settle();
}

#[test]
fn windows_fill_their_display_in_tablet_mode_and_are_put_back_after() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("app", 0x3584E4).size(300, 200));
    session.move_window(window.id, 100, 80);
    session.settle();
    let before = frame(&session.window(window.id));
    hold_tablet_mode(&session, true);
    wait_until(
        || session.window(window.id).maximized,
        "the window maximized",
    );
    hold_tablet_mode(&session, false);
    wait_until(
        || {
            let window = session.window(window.id);
            !window.maximized && frame(&window) == before
        },
        "the window back where it was",
    );
}

#[test]
fn windows_put_aside_by_going_home_come_back_as_tablet_mode_ends() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("app", 0x3584E4).size(300, 200));
    session.move_window(window.id, 100, 80);
    session.settle();
    let before = frame(&session.window(window.id));
    hold_tablet_mode(&session, true);
    session.request(Request::Action(Action::Home));
    wait_until(
        || !session.window(window.id).focused,
        "the window put aside",
    );
    hold_tablet_mode(&session, false);
    wait_until(
        || {
            let window = session.window(window.id);
            window.focused && frame(&window) == before
        },
        "the window back where it was, with the keyboard",
    );
    let (x, y, width, height) = before;
    assert!(close_to(
        session.screenshot().pixel(x + width / 2, y + height / 2),
        [0x35, 0x84, 0xE4]
    ));
}

#[test]
fn a_window_opening_in_tablet_mode_is_maximized_and_stays_so() {
    let session = Session::start();
    hold_tablet_mode(&session, true);
    let (_client, window) = session.open_window(Solid::new("app", 0x3584E4).size(300, 200));
    assert!(session.window(window.id).maximized);
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert!(
        session.window(window.id).maximized,
        "put back in tablet mode"
    );
}

#[test]
fn dialogs_and_windows_of_one_size_keep_their_own_in_tablet_mode() {
    let session = Session::start();
    hold_tablet_mode(&session, true);
    let _family = session.open(Solid::new("family", 0x3584E4).size(500, 400).with_child());
    session.wait_count(2);
    session.settle();
    let windows = session.windows();
    let dialog = windows
        .iter()
        .max_by_key(|window| window.id)
        .expect("a dialog");
    assert!(!dialog.maximized, "the dialog maximized");
    let fixed = Solid {
        min_size: Some((300, 200)),
        max_size: Some((300, 200)),
        ..Solid::new("fixed", 0x30A040).size(300, 200)
    };
    let (_client, window) = session.open_window(fixed);
    assert!(!session.window(window.id).maximized, "one size maximized");
}

#[test]
fn the_desktop_icons_are_out_of_sight_in_tablet_mode() {
    const ICONS: u32 = 0x30A040;
    let session = Session::start();
    let icons = session.open(
        Solid::new("spiral-desktop", ICONS)
            .size(100, 0)
            .layered(Layered {
                layer: Layer::Bottom,
                anchor: Anchor::Left | Anchor::Top | Anchor::Bottom,
                ..Layered::default()
            }),
    );
    icons
        .heard()
        .wait_for("the icons drawn", |heard| *heard == Heard::Drawn);
    session.settle();
    let at = |session: &Session| session.screenshot().pixel(50, 320);
    assert!(close_to(at(&session), [0x30, 0xA0, 0x40]), "no icons");
    hold_tablet_mode(&session, true);
    assert!(close_to(at(&session), BACKGROUND), "the icons shown");
    hold_tablet_mode(&session, false);
    assert!(close_to(at(&session), [0x30, 0xA0, 0x40]), "the icons gone");
}

#[test]
fn a_window_fullscreen_as_tablet_mode_begins_comes_out_of_it_maximized() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("app", 0x3584E4).size(300, 200));
    session.move_window(window.id, 100, 80);
    session.settle();
    let before = frame(&session.window(window.id));
    session.fullscreen(window.id, Switch::On);
    session.settle();
    hold_tablet_mode(&session, true);
    session.fullscreen(window.id, Switch::Off);
    session.settle();
    let shown = session.window(window.id);
    assert!(!shown.fullscreen && shown.maximized);
    hold_tablet_mode(&session, false);
    wait_until(
        || {
            let window = session.window(window.id);
            !window.maximized && frame(&window) == before
        },
        "the window back where it was",
    );
}

#[test]
fn a_window_held_maximized_in_tablet_mode_offers_no_snap_layouts() {
    let session = Session::start();
    session.change_settings(|desktop| {
        desktop.look.buttons.right = vec![WindowButton::Close, WindowButton::Maximize];
    });
    hold_tablet_mode(&session, true);
    let (_client, window) = session.open_window(Solid::new("app", 0x3584E4).size(300, 200));
    session.settle();
    let (x, y, width, _) = frame(&session.window(window.id));
    let maximize = (x + width - 52, y + 20);
    // Where the layouts under the button would show.
    let under = (maximize.0 - 40, maximize.1 + 80);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(maximize.0),
        y: f64::from(maximize.1),
    }));
    thread::sleep(Duration::from_millis(500));
    session.settle();
    let shown = session.screenshot().pixel(under.0, under.1);
    assert!(
        close_to(shown, [0x35, 0x84, 0xE4]),
        "layouts shown: {shown:?}"
    );
}
