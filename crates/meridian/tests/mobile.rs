//! Windows on a display in the Mobile layout: held maximized with no room around
//! them, while dialogs float and another display lays windows out as a
//! desktop does.

mod support;

use meridian::control::{Request, Switch};

use support::{Heard, Session, Solid, frame, wait_until};

fn mobile() -> Session {
    Session::configured(|config| config.desktop.behaviour.mobile_layout = true)
}

#[test]
fn an_app_s_window_fills_a_mobile_display_with_no_room_around_it() {
    let session = mobile();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    let (width, height) = session.size;
    wait_until(
        || frame(&session.window(window.id)) == (0, 0, width, height),
        "the window filling the display",
    );
    assert!(session.window(window.id).maximized);
}

#[test]
fn a_window_on_a_mobile_display_stays_maximized_and_in_place() {
    let session = mobile();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    wait_until(
        || session.window(window.id).maximized,
        "the window maximized",
    );
    let held = frame(&session.window(window.id));
    session.maximize(window.id, Switch::Off);
    session.settle();
    session.drag((400, 15), (600, 300));
    session.settle();
    let after = session.window(window.id);
    assert!(after.maximized, "{after:?}");
    assert_eq!(frame(&after), held);
}

#[test]
fn an_app_on_a_mobile_display_is_told_its_window_cannot_be_maximized_and_elsewhere_that_it_can() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200).with_input());
    let heard = client.heard();
    heard.wait_for("maximizable", |heard| *heard == Heard::Maximizable(true));
    session.change_settings(|desktop| desktop.behaviour.mobile_layout = true);
    heard.wait_for("not maximizable", |heard| {
        *heard == Heard::Maximizable(false)
    });
}

#[test]
fn a_dialog_on_a_mobile_display_floats() {
    let session = mobile();
    let (_client, dialog) =
        session.open_window(Solid::new("question", 0xFF0000).size(300, 200).modal());
    session.maximize(dialog.id, Switch::Off);
    session.settle();
    assert!(!session.window(dialog.id).maximized);
}

#[test]
fn a_window_of_one_size_on_a_mobile_display_floats() {
    let session = mobile();
    let (_client, window) = session.open_window(
        Solid::new("fixed", 0xFF0000)
            .size(300, 200)
            .min_size(300, 200)
            .max_size(300, 200),
    );
    assert!(!session.window(window.id).maximized);
}

#[test]
fn switched_to_mobile_the_windows_open_fill_the_display() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    assert!(!window.maximized);
    session.change_settings(|desktop| desktop.behaviour.mobile_layout = true);
    wait_until(
        || session.window(window.id).maximized,
        "the window maximized",
    );
}

#[test]
fn a_window_on_a_display_plugged_in_beside_a_mobile_one_is_laid_out_as_on_a_desktop() {
    let session = mobile();
    let meridian::control::Response::Output(own) = session.request(Request::Plug {
        name: Some("DSI-1".to_owned()),
        mode: None,
    }) else {
        panic!("no display plugged in");
    };
    let monitor = session
        .outputs()
        .into_iter()
        .find(|output| output.name != own.name)
        .expect("the display beside the Mobile one");
    session.request(Request::Pointer(meridian::control::PointerAction::MoveTo {
        x: f64::from(monitor.x + monitor.width / 2),
        y: f64::from(monitor.y + monitor.height / 2),
    }));
    let (_client, window) = session.open_window(Solid::new("elsewhere", 0xFF0000).size(300, 200));
    assert!(!session.window(window.id).maximized);
    session.request(Request::Pointer(meridian::control::PointerAction::MoveTo {
        x: f64::from(own.x + 10),
        y: f64::from(own.y + 10),
    }));
    let (_own_client, held) = session.open_window(Solid::new("held", 0x00FF00).size(300, 200));
    wait_until(
        || session.window(held.id).maximized,
        "the window on the Mobile display maximized",
    );
}

#[test]
fn an_app_too_wide_for_a_mobile_display_is_scaled_down_to_fit_until_it_leaves() {
    let session = mobile();
    let (client, window) = session.open_window(
        Solid::new("wide", 0xFF0000)
            .min_size_drawn(1200, 300)
            .margin(10)
            .hearing_scales(),
    );
    let (width, height) = session.size;
    wait_until(
        || frame(&session.window(window.id)) == (0, 0, width, height),
        "the window fitting the display",
    );
    // 1200 of its pixels across 960: each 1/1.25 of the layout's, told in
    // 120ths.
    let heard = client.heard();
    heard.wait_for("the smaller scale", |heard| {
        *heard == Heard::PreferredScale(96)
    });
    session.settle();
    let last_scale = heard
        .heard()
        .into_iter()
        .rev()
        .find_map(|heard| match heard {
            Heard::PreferredScale(scale) => Some(scale),
            _ => None,
        });
    assert_eq!(last_scale, Some(96), "scaled down further than it takes");
    assert_eq!(frame(&session.window(window.id)), (0, 0, width, height));
    let mark = heard.mark();
    session.change_settings(|desktop| desktop.behaviour.mobile_layout = false);
    heard.wait_since(mark, "the layout's scale", |heard| {
        *heard == Heard::PreferredScale(120)
    });
}
