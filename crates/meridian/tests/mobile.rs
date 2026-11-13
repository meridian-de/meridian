//! Windows on a display in the Mobile layout: held maximized with no room
//! around them, each on a workspace of its own, while dialogs float and
//! another display lays windows out as a desktop does.

mod support;

use std::path::Path;

use meridian::{
    control::{Place, PointerAction, Request, Response, Switch, TouchAction},
    settings::GestureHandle,
};

use support::{
    BTN_LEFT, Decorations, Heard, Session, Solid, close_to, frame, solid::Running, wait_until,
};

fn mobile() -> Session {
    Session::configured(|config| config.desktop.behaviour.mobile_layout = true)
}

fn workspaces(session: &Session) -> (usize, usize) {
    match session.request(Request::Workspaces(None)) {
        Response::Workspaces { count, active } => (count, active),
        other => panic!("workspaces: {other:?}"),
    }
}

const HANDLE_STRIP: i32 = 20;

fn room(session: &Session) -> (i32, i32) {
    let (width, height) = session.size;
    (width, height - HANDLE_STRIP)
}

#[test]
fn an_app_s_window_fills_a_mobile_display_with_no_room_around_it() {
    let session = mobile();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    let (width, height) = room(&session);
    wait_until(
        || frame(&session.window(window.id)) == (0, 0, width, height),
        "the window filling the display above the strip",
    );
    assert!(session.window(window.id).maximized);
    session.change_settings(|desktop| desktop.behaviour.gesture_handle = None);
    let (width, height) = session.size;
    wait_until(
        || frame(&session.window(window.id)) == (0, 0, width, height),
        "the window down to the bottom",
    );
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
fn an_app_on_a_mobile_display_is_told_its_window_cannot_be_maximized_or_minimized() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200).with_input());
    let heard = client.heard();
    heard.wait_for("maximizable", |heard| *heard == Heard::Maximizable(true));
    heard.wait_for("minimizable", |heard| *heard == Heard::Minimizable(true));
    let mark = heard.mark();
    session.change_settings(|desktop| desktop.behaviour.mobile_layout = true);
    heard.wait_since(mark, "not maximizable", |heard| {
        *heard == Heard::Maximizable(false)
    });
    heard.wait_since(mark, "not minimizable", |heard| {
        *heard == Heard::Minimizable(false)
    });
}

#[test]
fn a_window_framed_by_meridian_has_no_titlebar_on_a_mobile_display() {
    let session = mobile();
    let (_client, window) = session.open_window(
        Solid::new("framed", 0xFF0000)
            .size(300, 200)
            .decorations(Decorations::Server),
    );
    let (width, height) = room(&session);
    wait_until(
        || frame(&session.window(window.id)) == (0, 0, width, height),
        "the window filling the display",
    );
    session.settle();
    let shot = session.screenshot();
    support::assert_color(&shot, (width / 2, 5), support::RED);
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
    let (_client, window) = session.open_window(one_size());
    assert!(!session.window(window.id).maximized);
}

fn one_size() -> Solid {
    Solid::new("fixed", 0xFF0000)
        .size(300, 200)
        .min_size(300, 200)
        .max_size(300, 200)
}

#[test]
fn a_window_of_one_size_is_held_in_the_middle_of_a_mobile_display() {
    let session = mobile();
    session.request(Request::Fake(meridian::control::Fake::Touchscreen(true)));
    let (_client, window) = session.open_window(one_size().moving_on_touch());
    let (width, height) = room(&session);
    let middle = ((width - 300) / 2, (height - 200) / 2, 300, 200);
    wait_until(
        || frame(&session.window(window.id)) == middle,
        "the window in the middle",
    );
    let touch = |action| session.request(Request::Touch(action));
    let (x, y) = (f64::from(width / 2), f64::from(height / 2));
    touch(TouchAction::Down { finger: 0, x, y });
    for step in 1..=8 {
        let by = f64::from(step) * 20.0;
        touch(TouchAction::Move {
            finger: 0,
            x: x - by,
            y: y - by,
        });
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(frame(&session.window(window.id)), middle, "moved");
    touch(TouchAction::Up { finger: 0 });
    session.settle();
    assert_eq!(frame(&session.window(window.id)), middle);
}

#[test]
fn a_window_of_one_size_keeps_its_shape_in_its_card() {
    let session = mobile();
    let (_client, window) = session.open_window(one_size());
    let (width, height) = room(&session);
    wait_until(
        || frame(&session.window(window.id)) == ((width - 300) / 2, (height - 200) / 2, 300, 200),
        "the window in the middle",
    );
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let place = overview_place(&session, window.id).expect("a place for the window");
    let card = (f64::from(width) * 0.6).round();
    let scale = card / f64::from(width);
    assert!(
        (f64::from(place.width) - 300.0 * scale).abs() <= 1.0
            && (f64::from(place.height) - 200.0 * scale).abs() <= 1.0,
        "{place:?}"
    );
    assert!(
        (f64::from(place.x) + f64::from(place.width) / 2.0 - f64::from(width) / 2.0).abs() <= 1.0,
        "not in the middle across: {place:?}"
    );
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
fn the_shell_is_told_which_display_is_mobile_as_the_layout_switches() {
    let session = Session::start();
    let mut listener = support::layout::Listener::new(session.connect());
    assert_eq!(listener.told(), [""]);
    let own = session.outputs()[0].name.clone();
    session.change_settings(|desktop| desktop.behaviour.mobile_layout = true);
    wait_until(
        || listener.told().last() == Some(&own),
        "the display told Mobile",
    );
    session.change_settings(|desktop| desktop.behaviour.mobile_layout = false);
    wait_until(
        || listener.told().last().is_some_and(String::is_empty),
        "no display told Mobile",
    );
}

#[test]
fn the_shell_is_told_of_the_built_in_display_going_mobile_as_it_is_plugged_in() {
    let session = mobile();
    let mut listener = support::layout::Listener::new(session.connect());
    let own = session.outputs()[0].name.clone();
    assert_eq!(listener.told(), [own]);
    session.request(Request::Plug {
        name: Some("DSI-1".to_owned()),
        mode: None,
    });
    wait_until(
        || listener.told().last().map(String::as_str) == Some("DSI-1"),
        "the built-in display told Mobile",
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
    let (width, height) = room(&session);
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

#[test]
fn each_window_on_a_mobile_display_opens_on_a_workspace_of_its_own_and_none_is_left_empty() {
    let session = mobile();
    assert_eq!(workspaces(&session), (1, 1));
    let (_first_client, first) = session.open_window(Solid::new("first", 0xFF0000));
    session.settle();
    assert_eq!(
        workspaces(&session),
        (1, 1),
        "an empty workspace after the window"
    );
    let (_second_client, second) = session.open_window(Solid::new("second", 0x00FF00));
    wait_until(
        || workspaces(&session) == (2, 2),
        "the second window on a workspace of its own, shown",
    );
    assert_eq!(session.window(first.id).workspace, 1);
    assert_eq!(session.window(second.id).workspace, 2);
}

#[test]
fn a_mobile_display_s_row_goes_in_the_order_its_apps_were_used() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.animations.enabled = true;
    });
    let (_first_client, first) = session.open_window(Solid::new("first", 0xFF0000));
    let (_second_client, second) = session.open_window(Solid::new("second", 0x00FF00));
    let (_third_client, third) = session.open_window(Solid::new("third", 0x0000FF));
    wait_until(|| workspaces(&session) == (3, 3), "three workspaces");
    session.request(Request::Workspaces(Some(2)));
    wait_until(
        || session.window(second.id).workspace == 3,
        "the second at the end",
    );
    assert_eq!(workspaces(&session), (3, 3));
    session.request(Request::Focus(first.id));
    wait_until(
        || session.window(first.id).workspace == 3,
        "the first at the end",
    );
    assert_eq!(workspaces(&session), (3, 3));
    assert_eq!(session.window(third.id).workspace, 1);
    assert_eq!(session.window(second.id).workspace, 2);
}

fn standing_in() -> Session {
    let session = Session::configured(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.behaviour.bottom_edge_gestures = true;
    });
    session.request(Request::Fake(meridian::control::Fake::Touchscreen(true)));
    session
}

fn along_the_bottom(session: &Session, x: f64, by: f64) {
    let bottom = f64::from(session.size.1) - 5.0;
    let touch = |action| session.request(Request::Touch(action));
    touch(TouchAction::Down {
        finger: 1,
        x,
        y: bottom,
    });
    for step in 1..=8 {
        touch(TouchAction::Move {
            finger: 1,
            x: x + by * f64::from(step) / 8.0,
            y: bottom,
        });
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::sleep(std::time::Duration::from_millis(150));
    touch(TouchAction::Up { finger: 1 });
}

fn two_back(session: &Session) -> [(Running, meridian::control::WindowInfo); 3] {
    let opened = [
        session.open_window(Solid::new("first", 0xFF0000)),
        session.open_window(Solid::new("second", 0x00FF00)),
        session.open_window(Solid::new("third", 0x0000FF)),
    ];
    wait_until(|| workspaces(session) == (3, 3), "three workspaces");
    along_the_bottom(session, 100.0, 500.0);
    wait_until(|| workspaces(session) == (3, 2), "the second shown");
    session.settle();
    along_the_bottom(session, 100.0, 500.0);
    wait_until(|| workspaces(session) == (3, 1), "the first shown");
    session.settle();
    opened
}

/// Gone to along the bottom edge, an app keeps its place in the row until
/// it is touched, so that the finger goes on back through the apps used
/// before rather than between the last two.
#[test]
fn an_app_gone_to_along_the_bottom_edge_keeps_its_place_until_touched() {
    let session = standing_in();
    let [
        (_first_client, first),
        (_second_client, second),
        (_third_client, third),
    ] = two_back(&session);
    assert_eq!(session.window(first.id).workspace, 1);
    let (width, height) = session.size;
    let touch = |action| session.request(Request::Touch(action));
    touch(TouchAction::Down {
        finger: 1,
        x: f64::from(width / 2),
        y: f64::from(height / 2),
    });
    touch(TouchAction::Up { finger: 1 });
    session.settle();
    assert_eq!(
        session.window(first.id).workspace,
        3,
        "the first not at the end once touched"
    );
    assert_eq!(workspaces(&session), (3, 3));
    assert_eq!(session.window(third.id).workspace, 1);
    assert_eq!(session.window(second.id).workspace, 2);
}

#[test]
fn an_app_gone_to_along_the_bottom_edge_goes_to_the_end_a_while_after() {
    let session = standing_in();
    let [(_first_client, first), _second, _third] = two_back(&session);
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(session.window(first.id).workspace, 1, "the row not held");
    wait_until(
        || session.window(first.id).workspace == 3,
        "the first at the end",
    );
    assert_eq!(workspaces(&session), (3, 3));
}

#[test]
fn a_dialog_on_a_mobile_display_stays_on_its_parent_s_workspace() {
    let session = mobile();
    let _client = session.open(Solid::new("family", 0xFF0000).with_child());
    session.wait_count(2);
    session.settle();
    assert_eq!(workspaces(&session), (1, 1));
    assert!(session.windows().iter().all(|window| window.workspace == 1));
}

#[test]
fn the_window_shown_on_a_mobile_display_closing_leaves_home_showing() {
    let session = mobile();
    let (_first_client, first) = session.open_window(Solid::new("first", 0xFF0000));
    let (second_client, _second) = session.open_window(Solid::new("second", 0x00FF00));
    wait_until(|| workspaces(&session) == (2, 2), "two workspaces");
    drop(second_client);
    wait_until(
        || workspaces(&session) == (1, 1),
        "the first window's workspace alone, shown",
    );
    session.settle();
    assert!(!session.window(first.id).focused);
    let shot = session.screenshot();
    let middle = shot.pixel(session.size.0 / 2, session.size.1 / 2);
    assert_ne!(middle, [0xFF, 0, 0], "the first window came up");
}

#[test]
fn switched_to_mobile_the_windows_sharing_a_workspace_get_one_each() {
    let session = Session::start();
    let (_first_client, first) = session.open_window(Solid::new("first", 0xFF0000).size(300, 200));
    let (_second_client, second) =
        session.open_window(Solid::new("second", 0x00FF00).size(300, 200));
    session.settle();
    session.change_settings(|desktop| desktop.behaviour.mobile_layout = true);
    wait_until(
        || workspaces(&session).0 == 2,
        "a workspace for each window",
    );
    assert_eq!(workspaces(&session), (2, 1));
    assert_eq!(
        session.window(second.id).workspace,
        1,
        "the window used last moved"
    );
    assert_eq!(session.window(first.id).workspace, 2);
}

fn overview_place(session: &Session, id: meridian::WindowId) -> Option<Place> {
    match session.request(Request::Overview(None)) {
        Response::Overview { places, .. } => places.into_iter().find(|place| place.id == id),
        other => panic!("overview: {other:?}"),
    }
}

fn overview_open(session: &Session) -> bool {
    matches!(
        session.request(Request::Overview(None)),
        Response::Overview { active: true, .. }
    )
}

fn two_in_the_overview(session: &Session) -> [support::solid::Running; 2] {
    let (first, _) = session.open_window(Solid::new("first", 0xFF0000));
    let (second, _) = session.open_window(Solid::new("second", 0x00FF00));
    wait_until(|| workspaces(session) == (2, 2), "two workspaces");
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(session), "the overview open");
    session.settle();
    [first, second]
}

#[test]
fn in_the_overview_a_mobile_display_s_window_fills_a_card_three_fifths_as_wide() {
    let session = mobile();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000));
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let (width, height) = room(&session);
    let place = overview_place(&session, window.id).expect("a place for the window");
    let card = (f64::from(width) * 0.6).round() as i32;
    assert_eq!(
        (place.x, place.width),
        ((width - card) / 2, card),
        "{place:?}"
    );
    let shape = f64::from(height) / f64::from(width);
    assert!(
        (f64::from(place.height) / f64::from(place.width) - shape).abs() < 0.01,
        "{place:?}"
    );
}

#[test]
fn a_card_dragged_across_in_a_mobile_display_s_overview_takes_the_row_along() {
    let session = mobile();
    let _clients = two_in_the_overview(&session);
    let (width, height) = session.size;
    let middle = (width / 2, height / 2);
    session.drag(middle, (middle.0 + width / 2, middle.1));
    wait_until(
        || workspaces(&session) == (2, 1),
        "the first window's card shown",
    );
    assert!(overview_open(&session));
    let on: Vec<u32> = session
        .windows()
        .iter()
        .map(|window| window.workspace)
        .collect();
    assert!(on.contains(&1) && on.contains(&2), "a window moved: {on:?}");
}

#[test]
fn a_card_at_the_side_tapped_in_a_mobile_display_s_overview_opens_its_window() {
    let session = mobile();
    let _clients = two_in_the_overview(&session);
    let (_, height) = session.size;
    session.click(40, height / 2);
    wait_until(|| !overview_open(&session), "the overview closed");
    assert_eq!(workspaces(&session), (2, 1));
    let focused = session.windows().into_iter().find(|window| window.focused);
    assert_eq!(
        focused.map(|window| window.app_id).as_deref(),
        Some("first")
    );
}

fn let_go(session: &Session) {
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
}

fn second_card_shows(session: &Session) -> bool {
    session.settle();
    let (width, height) = session.size;
    close_to(
        session.screenshot().pixel(width / 2, height / 2),
        [0x00, 0xFF, 0x00],
    )
}

fn slow_hold(session: &Session, from: (i32, i32), by: (i32, i32)) {
    let to = |(x, y): (i32, i32)| {
        session.request(Request::Pointer(PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        }));
    };
    to(from);
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    for step in 1..=4 {
        to((from.0 + by.0 * step / 4, from.1 + by.1 * step / 4));
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    std::thread::sleep(std::time::Duration::from_millis(150));
}

fn greenish([r, g, b]: [u8; 3]) -> bool {
    u16::from(g) > u16::from(r) + u16::from(b) + 40
}

#[test]
fn a_card_dragged_down_in_a_mobile_display_s_overview_stays() {
    let session = mobile();
    let _clients = two_in_the_overview(&session);
    let second = session
        .windows()
        .into_iter()
        .find(|window| window.app_id == "second")
        .expect("the second window");
    let place = overview_place(&session, second.id).expect("a place for the card");
    let (width, height) = session.size;
    slow_hold(&session, (width / 2, height / 2), (0, height / 2 - 4));
    session.settle();
    assert!(
        greenish(session.screenshot().pixel(width / 2, place.y + 2)),
        "the card went down"
    );
    let_go(&session);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(session.windows().len(), 2, "a window closed");
    assert!(overview_open(&session), "the overview closed");
}

#[test]
fn a_card_dragged_up_short_in_a_mobile_display_s_overview_resists_and_goes_back() {
    let session = mobile();
    let _clients = two_in_the_overview(&session);
    let second = session
        .windows()
        .into_iter()
        .find(|window| window.app_id == "second")
        .expect("the second window");
    let place = overview_place(&session, second.id).expect("a place for the card");
    let (width, height) = session.size;
    let up = place.height / 3;
    slow_hold(&session, (width / 2, height / 2), (60, -up));
    session.settle();
    let shot = session.screenshot();
    let bottom = place.y + place.height;
    assert!(
        greenish(shot.pixel(width / 2, bottom - up + 4)),
        "the card went up as far as the pointer"
    );
    assert!(
        !greenish(shot.pixel(width / 2, bottom - 2)),
        "the card stayed in its place"
    );
    assert!(
        greenish(shot.pixel(place.x + 4, place.y + place.height / 2)),
        "the card was carried across"
    );
    let_go(&session);
    assert!(second_card_shows(&session), "the card not back");
    assert!(overview_open(&session), "the overview closed");
    let mut on: Vec<u32> = session
        .windows()
        .iter()
        .map(|window| window.workspace)
        .collect();
    on.sort_unstable();
    assert_eq!(on, [1, 2], "a window moved");
}

#[test]
fn a_card_thrown_up_whose_window_stays_open_comes_back() {
    let session = mobile();
    let (_first, _) = session.open_window(Solid::new("first", 0xFF0000));
    let (_second, _) = session.open_window(Solid::new("second", 0x00FF00).staying_open());
    wait_until(|| workspaces(&session) == (2, 2), "two workspaces");
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let (width, height) = session.size;
    slow_hold(&session, (width / 2, height / 2), (0, 4 - height / 2));
    let_go(&session);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let middle = session.screenshot().pixel(width / 2, height / 2);
    assert!(!greenish(middle), "the card not thrown away");
    wait_until(|| second_card_shows(&session), "the card back");
    assert_eq!(session.windows().len(), 2);
}

#[test]
fn a_card_thrown_up_goes_on_up_as_its_window_closes() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.1;
    });
    let _clients = two_in_the_overview(&session);
    let second = session
        .windows()
        .into_iter()
        .find(|window| window.app_id == "second")
        .expect("the second window");
    let place = overview_place(&session, second.id).expect("a place for the card");
    let (width, height) = session.size;
    slow_hold(&session, (width / 2, height / 2), (0, 4 - height / 2));
    let_go(&session);
    wait_until(|| session.windows().len() == 1, "the second window closed");
    // Where its bottom is seen, up the middle of the display, as it fades.
    let mut bottoms = Vec::new();
    for _ in 0..20 {
        let shot = session.screenshot();
        if let Some(bottom) = (0..place.y + place.height)
            .rev()
            .step_by(2)
            .find(|&y| greenish(shot.pixel(width / 2, y)))
        {
            bottoms.push(bottom);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let (first, last) = (bottoms.first(), bottoms.last());
    assert!(
        first
            .zip(last)
            .is_some_and(|(first, last)| first - last > 20),
        "the card not going on up: {bottoms:?}"
    );
}

#[test]
fn a_mobile_display_s_app_switcher_goes_home_as_its_last_card_is_thrown_away() {
    let session = mobile();
    let (_client, _window) = session.open_window(Solid::new("only", 0x00FF00));
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let (width, height) = session.size;
    slow_hold(&session, (width / 2, height / 2), (0, 4 - height / 2));
    let_go(&session);
    wait_until(|| session.windows().is_empty(), "the window closed");
    wait_until(|| !overview_open(&session), "the overview closed");
}

#[test]
fn the_app_switcher_shows_the_other_cards_once_one_is_thrown_away() {
    let session = mobile();
    let (_first, _) = session.open_window(Solid::new("first", 0xFF0000));
    let (_second, _) = session.open_window(Solid::new("second", 0x0000FF));
    let (_third, _) = session.open_window(Solid::new("third", 0x00FF00));
    wait_until(|| workspaces(&session) == (3, 3), "three workspaces");
    session.request(Request::Home);
    session.settle();
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let (width, height) = session.size;
    let middle = || session.screenshot().pixel(width / 2, height / 2);
    assert!(greenish(middle()), "the last app's card not in the middle");
    slow_hold(&session, (width / 2, height / 2), (0, 4 - height / 2));
    let_go(&session);
    wait_until(|| session.windows().len() == 2, "the third window closed");
    wait_until(
        || {
            session.settle();
            let [red, _, blue] = middle();
            red > 200 || blue > 200
        },
        "another card in the middle",
    );
    assert!(overview_open(&session), "the overview closed");
}

fn close_all_shows(session: &Session) -> bool {
    let shot = session.screenshot();
    let (width, height) = session.size;
    (height / 2 - 60..height / 2 + 60).step_by(2).any(|y| {
        (0..width)
            .step_by(2)
            .any(|x| shot.pixel(x, y).iter().all(|&channel| channel > 200))
    })
}

#[test]
fn close_all_shows_only_past_the_oldest_card() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.2;
    });
    let (_first, _) = session.open_window(Solid::new("first", 0xFF0000));
    let (_second, _) = session.open_window(Solid::new("second", 0x0000FF));
    let (_third, _) = session.open_window(Solid::new("third", 0x00FF00));
    wait_until(|| workspaces(&session) == (3, 3), "three workspaces");
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    assert!(!close_all_shows(&session), "Close All in sight at first");
    let (width, height) = session.size;
    slow_hold(&session, (width / 2, height / 2), (0, 4 - height / 2));
    let_go(&session);
    wait_until(|| session.windows().len() == 2, "the third window closed");
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(1500) {
        assert!(!close_all_shows(&session), "Close All in sight");
    }
    for _ in 0..2 {
        session.settle();
        assert!(!close_all_shows(&session), "Close All in sight");
        slow_hold(&session, (width / 5, height / 2), (width * 3 / 5, 0));
        let_go(&session);
    }
    wait_until(
        || {
            session.settle();
            close_all_shows(&session)
        },
        "Close All past the oldest card",
    );
}

#[test]
fn apps_looked_at_in_the_app_switcher_keep_their_place_in_the_row() {
    let session = mobile();
    let (_first_client, first) = session.open_window(Solid::new("first", 0xFF0000));
    let (_second_client, second) = session.open_window(Solid::new("second", 0x0000FF));
    let (_third_client, third) = session.open_window(Solid::new("third", 0x00FF00));
    wait_until(|| workspaces(&session) == (3, 3), "three workspaces");
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let (width, height) = session.size;
    slow_hold(&session, (width / 5, height / 2), (width * 3 / 5, 0));
    let_go(&session);
    wait_until(
        || workspaces(&session) == (3, 2),
        "the second card looked at",
    );
    session.request(Request::Overview(Some(Switch::Off)));
    wait_until(|| !overview_open(&session), "the overview closed");
    wait_until(|| workspaces(&session) == (3, 3), "the third app back");
    session.settle();
    let focused = session.windows().into_iter().find(|window| window.focused);
    assert_eq!(focused.map(|window| window.id), Some(third.id));
    assert_eq!(session.window(third.id).workspace, 3, "the third moved");
    assert_eq!(session.window(second.id).workspace, 2, "the second moved");
    assert_eq!(session.window(first.id).workspace, 1, "the first moved");
}

#[test]
fn a_card_close_all_threw_up_whose_window_stays_comes_back() {
    let session = mobile();
    let (_client, window) = session.open_window(Solid::new("kept", 0x00FF00).staying_open());
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let place = overview_place(&session, window.id).expect("a place for the card");
    let (width, _) = session.size;
    let middle = place.y + place.height / 2;
    session.drag((40, middle), (width - 40, middle));
    session.settle();
    // On Close All, the card peeks in at the right, its left edge where
    // its right one was and the gap between cards.
    let side = place.x + place.width + 40;
    assert!(
        greenish(session.screenshot().pixel(side, middle)),
        "the card not at the side"
    );
    session.click(width / 2, middle);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !greenish(session.screenshot().pixel(side, middle)),
        "the card not thrown up"
    );
    wait_until(
        || {
            session.settle();
            greenish(session.screenshot().pixel(side, middle))
        },
        "the card back",
    );
    assert_eq!(session.windows().len(), 1);
    assert!(overview_open(&session), "the overview closed");
}

#[test]
fn a_card_in_a_mobile_display_s_app_switcher_has_no_close_button() {
    let session = mobile();
    let (_client, window) = session.open_window(Solid::new("only", 0x00FF00));
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let place = overview_place(&session, window.id).expect("a place for the card");
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(place.x + place.width / 2),
        y: f64::from(place.y + place.height / 2),
    }));
    session.settle();
    // Within the card's rounding, where a close button would be.
    let corner = (place.x + place.width - 20, place.y + 20);
    assert!(
        greenish(session.screenshot().pixel(corner.0, corner.1)),
        "a close button over the card's corner"
    );
}

const HOME: [u8; 3] = [0x3B, 0x4C, 0x66];

fn home_of(configure: impl FnOnce(&mut meridian::Config)) -> (Session, Running) {
    use support::solid::Layered;
    use wayland_protocols_wlr::layer_shell::v1::client::{
        zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
    };
    let session = Session::configured(configure);
    let home = session.open(Solid::new("home", 0x3B4C66).layered(Layered {
        layer: Layer::Bottom,
        anchor: Anchor::all(),
        ..Layered::default()
    }));
    let (width, height) = session.size;
    wait_until(
        || close_to(session.screenshot().pixel(width / 2, height / 2), HOME),
        "home drawn",
    );
    (session, home)
}

fn home_under_a_window(glass: bool, log: Option<&Path>) -> (Session, Running, Running) {
    let (session, home) = home_of(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.glass = glass;
        config.pacing_log = log.map(Path::to_path_buf);
    });
    let (window, _) = session.open_window(Solid::new("red", 0xFF0000));
    (session, home, window)
}

#[test]
fn home_recedes_around_a_window_of_one_size() {
    let (session, _home) = home_of(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.glass = false;
    });
    let (_client, window) = session.open_window(one_size());
    let (width, height) = room(&session);
    wait_until(
        || frame(&session.window(window.id)) == ((width - 300) / 2, (height - 200) / 2, 300, 200),
        "the window in the middle",
    );
    session.settle();
    let beside = session.screenshot().pixel(40, height / 2);
    assert!(
        !close_to(beside, HOME) && beside.iter().zip(HOME).all(|(&got, home)| got <= home),
        "{beside:02x?} beside the window, not home receded"
    );
}

fn beside_the_switcher(glass: bool) -> [u8; 3] {
    let (session, _home, _window) = home_under_a_window(glass, None);
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let (_, height) = session.size;
    session.screenshot().pixel(60, height / 2)
}

const BEHIND_THE_SWITCHER: f32 = 0.4;

#[test]
fn home_shows_darkened_behind_a_mobile_display_s_app_switcher() {
    let beside = beside_the_switcher(false);
    let darkened = HOME.map(|channel| (f32::from(channel) * BEHIND_THE_SWITCHER).round() as u8);
    assert!(
        close_to(beside, darkened),
        "{beside:02x?} beside the card, not home darkened, {darkened:02x?}"
    );
}

#[test]
fn home_shows_through_the_shell_s_glass_behind_a_mobile_display_s_app_switcher() {
    let beside = beside_the_switcher(true);
    let (desktop, _home) = home_of(|config| config.desktop.glass = true);
    let (_window, window) = desktop.open_window(Solid::new("red", 0xFF0000).size(100, 100));
    desktop.focus(window.id);
    desktop.chord(&["Super_L", "Shift_L", "grave"]);
    desktop.settle();
    desktop.chord(&["Super_L", "grave"]);
    desktop.settle();
    let (_, height) = desktop.size;
    let through = desktop.screenshot().pixel(60, height / 2);
    assert_ne!(through, HOME, "the scratchpad's glass is not over home");
    assert!(
        close_to(beside, through),
        "{beside:02x?} beside the card, not home through the glass, {through:02x?}"
    );
}

#[test]
fn a_tap_beside_the_cards_of_a_mobile_display_s_app_switcher_goes_home() {
    let (session, _home, _window) = home_under_a_window(false, None);
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let (width, height) = session.size;
    session.click(60, height / 2);
    wait_until(|| !overview_open(&session), "the overview closed");
    wait_until(
        || close_to(session.screenshot().pixel(width / 2, height / 2), HOME),
        "home shown",
    );
    assert!(session.windows().iter().all(|window| !window.focused));
}

fn switcher_opened_again(glass: bool) -> (Vec<String>, (i32, i32)) {
    let folder = tempfile::tempdir().expect("a folder for the log");
    let log = folder.path().join("pacing");
    let (session, _home, _window) = home_under_a_window(glass, Some(&log));
    let (_, height) = session.size;
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    session.click(60, height / 2);
    wait_until(|| !overview_open(&session), "the overview closed");
    session.settle();
    let seen = std::fs::read_to_string(&log).expect("the log").len();
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open again");
    session.settle();
    let lines = std::fs::read_to_string(&log).expect("the log");
    let frames: Vec<String> = lines[seen..]
        .lines()
        .filter_map(|line| line.strip_prefix("gpu ")?.split(" passes=").nth(1))
        .map(str::to_owned)
        .collect();
    assert!(!frames.is_empty(), "no frame drawn");
    (frames, session.size)
}

#[test]
fn a_mobile_display_s_app_switcher_opened_again_over_home_does_not_picture_it_again() {
    let (frames, (width, height)) = switcher_opened_again(false);
    let whole = format!("{width}x{height}:");
    assert!(
        frames.iter().all(|passes| {
            passes
                .split(',')
                .filter_map(|pass| pass.strip_prefix(&whole)?.split('/').nth(1))
                .all(|count| count == "1")
        }),
        "home pictured again: {frames:?}"
    );
}

#[test]
fn a_mobile_display_s_app_switcher_opened_again_over_home_does_not_blur_it_again() {
    let (frames, (width, height)) = switcher_opened_again(true);
    let halved = format!("{}x{}:", width / 2, height / 2);
    assert!(
        frames
            .iter()
            .all(|passes| !passes.split(',').any(|pass| pass.starts_with(&halved))),
        "home blurred again: {frames:?}"
    );
}

const BAR: i32 = 43;

fn under_a_bar(speed: Option<f64>) -> (Session, support::layer_shell::Placed, Running) {
    use support::layer_shell::{Asked, Placed};
    use wayland_protocols_wlr::layer_shell::v1::client::{
        zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
    };
    let session = Session::configured(|config| {
        config.desktop.behaviour.mobile_layout = true;
        if let Some(speed) = speed {
            config.desktop.animations.enabled = true;
            config.desktop.animations.speed = speed;
        }
    });
    let mut bar = Placed::new(
        session.connect(),
        "panel",
        Layer::Top,
        Asked {
            size: (10, BAR as u32),
            anchor: Anchor::Top,
            zone: BAR,
            ..Asked::default()
        },
    );
    bar.draw((10, BAR));
    let (client, window) =
        session.open_window(Solid::new("dark", 0x1D1D20).decorations(Decorations::Client));
    wait_until(
        || session.window(window.id).y == BAR,
        "the window under the bar",
    );
    (session, bar, client)
}

#[test]
fn the_room_under_a_mobile_display_s_bar_takes_the_colour_of_the_window_below() {
    let (session, _bar, _window) = under_a_bar(None);
    wait_until(
        || close_to(session.screenshot().pixel(40, BAR / 2), [0x1D, 0x1D, 0x20]),
        "the window's colour under the bar",
    );
}

#[test]
fn the_gesture_handle_s_strip_takes_the_colour_of_the_window_above() {
    let session = mobile();
    let (_client, _window) = session.open_window(Solid::new("dark", 0x1D1D20));
    let (_, height) = session.size;
    wait_until(
        || {
            close_to(
                session.screenshot().pixel(40, height - HANDLE_STRIP / 2),
                [0x1D, 0x1D, 0x20],
            )
        },
        "the window's colour under it",
    );
}

#[test]
fn the_gesture_handle_s_strip_takes_the_colour_of_a_drawn_window_s_bottom() {
    use meridian_canvas::{Edit, Group, NodeData, NodeId, Rect, Rectangle};
    let session = mobile();
    // As large as the room it is held in: the test's client takes no size
    // it is asked to.
    let (width, height) = room(&session);
    #[expect(clippy::cast_precision_loss, reason = "a display's pixels")]
    let (across, down) = (width as f32, height as f32);
    let id = |n| NodeId(std::num::NonZeroU32::new(n).unwrap());
    let filled = |y, tall, color| {
        NodeData::Rectangle(Rectangle {
            rect: Rect {
                x: 0.0,
                y,
                width: across,
                height: tall,
            },
            radii: [0.0; 4],
            color,
            bottom: None,
            border: None,
        })
    };
    let mut painted = support::canvas::Painted::window(session.connect(), "drawn", 0);
    painted.edit(&[
        Edit::Size {
            width: width.cast_unsigned(),
            height: height.cast_unsigned(),
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Group(Group::default()),
        },
        Edit::Node {
            id: id(2),
            node: filled(0.0, down, [0.9, 0.9, 0.9, 1.0]),
        },
        Edit::Node {
            id: id(3),
            node: filled(
                down - 40.0,
                40.0,
                [
                    f32::from(0x2Au8) / 255.0,
                    f32::from(0x10u8) / 255.0,
                    f32::from(0x40u8) / 255.0,
                    1.0,
                ],
            ),
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2), id(3)],
        },
        Edit::Root(Some(id(1))),
    ]);
    session.wait_window("drawn");
    let (_, bottom) = session.size;
    wait_until(
        || {
            close_to(
                session.screenshot().pixel(40, bottom - HANDLE_STRIP / 2),
                [0x2A, 0x10, 0x40],
            )
        },
        "the window's colour under it",
    );
}

fn lightness([red, green, blue]: [u8; 3]) -> u16 {
    (u16::from(red) + u16::from(green) + u16::from(blue)) / 3
}

#[test]
fn the_gesture_handle_is_light_over_a_dark_app_and_dark_over_a_light_one() {
    let session = mobile();
    let (width, height) = session.size;
    let handle = || {
        session
            .screenshot()
            .pixel(width / 2, height - HANDLE_STRIP / 2)
    };
    let (_dark_client, _dark) = session.open_window(Solid::new("dark", 0x1D1D20));
    wait_until(|| lightness(handle()) > 200, "a light handle");
    let (_light_client, _light) = session.open_window(Solid::new("light", 0xF0F0F0));
    wait_until(|| lightness(handle()) < 60, "a dark handle");
}

#[test]
fn with_the_gesture_handle_off_none_is_drawn() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.behaviour.gesture_handle = None;
    });
    let (width, height) = session.size;
    let (_client, window) = session.open_window(Solid::new("dark", 0x1D1D20));
    wait_until(
        || frame(&session.window(window.id)) == (0, 0, width, height),
        "the window down to the bottom",
    );
    session.settle();
    support::assert_color(
        &session.screenshot(),
        (width / 2, height - HANDLE_STRIP / 2),
        [0x1D, 0x1D, 0x20],
    );
}

#[test]
fn the_gesture_handle_s_strip_and_the_handle_are_as_tall_and_wide_as_set() {
    let session = mobile();
    let (width, height) = session.size;
    let (_client, window) = session.open_window(Solid::new("dark", 0x1D1D20));
    session.change_settings(|desktop| {
        desktop.behaviour.gesture_handle = Some(GestureHandle {
            room: 36,
            width: 200,
        });
    });
    wait_until(
        || frame(&session.window(window.id)) == (0, 0, width, height - 36),
        "the window ending above the taller strip",
    );
    wait_until(
        || {
            let shot = session.screenshot();
            let light = |x| lightness(shot.pixel(x, height - 18)) > 200;
            light(width / 2 - 95)
                && light(width / 2 + 95)
                && !light(width / 2 - 105)
                && !light(width / 2 + 105)
        },
        "a handle 200 wide in the middle of the strip",
    );
}

#[test]
fn the_strip_and_the_handle_go_over_to_a_new_colour() {
    use meridian_canvas::{Edit, NodeData, NodeId, Rect, Rectangle};
    let session = Session::configured(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.2;
    });
    let (width, height) = room(&session);
    let id = NodeId(std::num::NonZeroU32::new(1).unwrap());
    #[expect(clippy::cast_precision_loss, reason = "a display's pixels")]
    let filled = |color| Edit::Node {
        id,
        node: NodeData::Rectangle(Rectangle {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: width as f32,
                height: height as f32,
            },
            radii: [0.0; 4],
            color,
            bottom: None,
            border: None,
        }),
    };
    let mut painted = support::canvas::Painted::window(session.connect(), "drawn", 0);
    painted.edit(&[
        Edit::Size {
            width: width.cast_unsigned(),
            height: height.cast_unsigned(),
        },
        filled([0.1, 0.1, 0.1, 1.0]),
        Edit::Root(Some(id)),
    ]);
    session.wait_window("drawn");
    let (_, bottom) = session.size;
    let under = |x| lightness(session.screenshot().pixel(x, bottom - HANDLE_STRIP / 2));
    let (strip, handle) = (40, width / 2);
    wait_until(
        || under(strip) < 40 && under(handle) > 200,
        "a dark strip and a light handle",
    );
    painted.edit(&[filled([0.95, 0.95, 0.95, 1.0])]);
    wait_until(
        || (60..200).contains(&under(strip)),
        "the strip between the two",
    );
    wait_until(
        || (60..200).contains(&under(handle)),
        "the handle between the two",
    );
    wait_until(
        || under(strip) > 230 && under(handle) < 60,
        "a light strip and a dark handle",
    );
}

#[test]
fn a_mobile_window_s_card_holds_its_colour_above_it_as_the_overview_opens() {
    const DARK: [u8; 3] = [0x1D, 0x1D, 0x20];
    let (session, _bar, _window) = under_a_bar(Some(0.25));
    wait_until(
        || close_to(session.screenshot().pixel(40, BAR / 2), DARK),
        "the window's colour under the bar",
    );
    let window = session.windows()[0].id;
    session.request(Request::Overview(Some(Switch::On)));
    let place = overview_place(&session, window).expect("a place for the card");
    let (width, height) = session.size;
    let x = width / 2 + 20;
    let mut flight = 0;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < until {
        let shot = session.screenshot();
        // The card grows out of the display: as far along as its left edge
        // is, its top is.
        let left = (0..width / 2).find(|&x| close_to(shot.pixel(x, height / 2), DARK));
        if let Some(left) = left.filter(|&left| left > 0) {
            let along = f64::from(left) / f64::from(place.x);
            let top = (along * f64::from(place.y)).round() as i32;
            let first_dark = (top.max(BAR)..height).find(|&y| close_to(shot.pixel(x, y), DARK));
            assert!(
                first_dark.is_some_and(|dark| dark <= top.max(BAR) + 2),
                "{first_dark:?}, not the card's top {top}, dark at frame {flight}"
            );
        }
        flight += 1;
    }
    assert!(flight > 2, "the overview opened at once");
}

#[test]
fn a_mobile_display_s_app_switcher_comes_at_a_phone_s_pace() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.1;
    });
    let (_app, _) = session.open_window(Solid::new("app", 0xFF0000));
    session.settle();
    let (width, height) = session.size;
    let start = std::time::Instant::now();
    session.request(Request::Overview(Some(Switch::On)));
    std::thread::sleep(std::time::Duration::from_millis(1200).saturating_sub(start.elapsed()));
    let shot = session.screenshot();
    let shown = (0..width)
        .filter(|&x| close_to(shot.pixel(x, height / 2), [255, 0, 0]))
        .count() as f64;
    // From the whole width to 60% of it.
    let along = (1.0 - shown / f64::from(width)) / 0.4;
    assert!(along > 0.64, "{along:.2} of the way after 1.2 s");
}

#[test]
fn a_window_in_a_mobile_display_s_overview_is_as_round_as_its_card() {
    let session = mobile();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000));
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let place = overview_place(&session, window.id).expect("a place for the window");
    let shot = session.screenshot();
    // Five pixels in from a corner each way is outside a card's rounding
    // and inside a window's own, a quarter as round.
    for (x, y) in [
        (place.x + 5, place.y + 5),
        (place.x + place.width - 6, place.y + place.height - 6),
    ] {
        let shown = shot.pixel(x, y);
        assert!(!close_to(shown, [0xFF, 0, 0]), "{shown:02x?} at {x}, {y}");
    }
    let middle = place.center();
    assert!(close_to(shot.pixel(middle.0, middle.1), [0xFF, 0, 0]));
}
