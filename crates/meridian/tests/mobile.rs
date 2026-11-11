//! Windows on a display in the Mobile layout: held maximized with no room
//! around them, each on a workspace of its own, while dialogs float and
//! another display lays windows out as a desktop does.

mod support;

use meridian::control::{Place, PointerAction, Request, Response, Switch};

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
    let (width, height) = session.size;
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
fn a_window_opening_on_a_mobile_display_goes_right_after_the_one_shown() {
    let session = mobile();
    let (_first_client, first) = session.open_window(Solid::new("first", 0xFF0000));
    let (_second_client, second) = session.open_window(Solid::new("second", 0x00FF00));
    wait_until(|| workspaces(&session) == (2, 2), "two workspaces");
    session.request(Request::Workspaces(Some(1)));
    wait_until(|| workspaces(&session) == (2, 1), "the first shown");
    let (_third_client, third) = session.open_window(Solid::new("third", 0x0000FF));
    wait_until(|| workspaces(&session) == (3, 2), "the third shown second");
    assert_eq!(session.window(first.id).workspace, 1);
    assert_eq!(session.window(third.id).workspace, 2);
    assert_eq!(session.window(second.id).workspace, 3);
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
fn the_window_shown_on_a_mobile_display_closing_shows_the_one_before_it() {
    let session = mobile();
    let (_first_client, first) = session.open_window(Solid::new("first", 0xFF0000));
    let (second_client, _second) = session.open_window(Solid::new("second", 0x00FF00));
    wait_until(|| workspaces(&session) == (2, 2), "two workspaces");
    drop(second_client);
    wait_until(
        || workspaces(&session) == (1, 1),
        "the first window's workspace alone, shown",
    );
    assert!(session.window(first.id).focused);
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
    let (width, height) = session.size;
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

fn slow_drag_up(session: &Session, rise: i32) {
    let (width, height) = session.size;
    let to = |y: i32| {
        session.request(Request::Pointer(PointerAction::MoveTo {
            x: f64::from(width / 2),
            y: f64::from(y),
        }));
    };
    let from = height - 30;
    to(from);
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    for step in 1..=4 {
        to(from - rise * step / 4);
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    std::thread::sleep(std::time::Duration::from_millis(150));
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

#[test]
fn a_drag_up_under_the_cards_of_a_mobile_display_s_overview_takes_the_app_grid_open() {
    let session = mobile();
    let _clients = two_in_the_overview(&session);
    assert!(second_card_shows(&session));
    // Past halfway up the display, as the grid comes under the finger.
    slow_drag_up(&session, session.size.1 * 3 / 5);
    assert!(!second_card_shows(&session), "the cards not fading");
    let_go(&session);
    wait_until(
        || !overview_open(&session),
        "the overview closed under the grid",
    );
    assert_eq!(workspaces(&session), (2, 2), "another window shown");
}

#[test]
fn a_short_drag_up_under_the_cards_of_a_mobile_display_s_overview_lets_the_grid_go_back() {
    let session = mobile();
    let _clients = two_in_the_overview(&session);
    slow_drag_up(&session, 60);
    let_go(&session);
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert!(overview_open(&session), "the overview closed");
    assert!(second_card_shows(&session), "the cards not back");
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
fn a_card_dragged_down_in_a_mobile_display_s_overview_closes_its_window() {
    let session = mobile();
    let _clients = two_in_the_overview(&session);
    let (width, height) = session.size;
    slow_hold(&session, (width / 2, height / 2), (0, height / 2 - 4));
    let_go(&session);
    wait_until(|| session.windows().len() == 1, "the second window closed");
    assert_eq!(session.windows()[0].app_id, "first");
}

#[test]
fn a_card_dragged_down_short_in_a_mobile_display_s_overview_resists_and_goes_back() {
    let session = mobile();
    let _clients = two_in_the_overview(&session);
    let second = session
        .windows()
        .into_iter()
        .find(|window| window.app_id == "second")
        .expect("the second window");
    let place = overview_place(&session, second.id).expect("a place for the card");
    let (width, height) = session.size;
    let down = place.height / 3;
    slow_hold(&session, (width / 2, height / 2), (60, down));
    session.settle();
    let shot = session.screenshot();
    assert!(
        greenish(shot.pixel(width / 2, place.y + down - 4)),
        "the card went down as far as the pointer"
    );
    assert!(
        !greenish(shot.pixel(width / 2, place.y + 2)),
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
fn a_card_thrown_down_whose_app_keeps_it_open_comes_back() {
    let session = mobile();
    let (_first, _) = session.open_window(Solid::new("first", 0xFF0000));
    let (_second, _) = session.open_window(Solid::new("second", 0x00FF00).staying_open());
    wait_until(|| workspaces(&session) == (2, 2), "two workspaces");
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let (width, height) = session.size;
    slow_hold(&session, (width / 2, height / 2), (0, height / 2 - 4));
    let_go(&session);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let middle = session.screenshot().pixel(width / 2, height / 2);
    assert!(!greenish(middle), "the card not thrown away");
    wait_until(|| second_card_shows(&session), "the card back");
    assert_eq!(session.windows().len(), 2);
}

#[test]
fn a_card_thrown_down_goes_on_down_as_its_window_closes() {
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
    slow_hold(&session, (width / 2, height / 2), (0, height / 2 - 4));
    let_go(&session);
    wait_until(|| session.windows().len() == 1, "the second window closed");
    // Where its top is seen, down the middle of the display, as it fades.
    let mut tops = Vec::new();
    for _ in 0..20 {
        let shot = session.screenshot();
        if let Some(top) = (place.y..height)
            .step_by(2)
            .find(|&y| greenish(shot.pixel(width / 2, y)))
        {
            tops.push(top);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let (first, last) = (tops.first(), tops.last());
    assert!(
        first
            .zip(last)
            .is_some_and(|(first, last)| last - first > 20),
        "the card not going on down: {tops:?}"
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
fn a_mobile_window_s_card_holds_its_colour_above_it_as_the_overview_opens() {
    let (session, _bar, _window) = under_a_bar(Some(0.25));
    wait_until(
        || close_to(session.screenshot().pixel(40, BAR / 2), [0x1D, 0x1D, 0x20]),
        "the window's colour under the bar",
    );
    session.request(Request::Overview(Some(Switch::On)));
    let (width, height) = session.size;
    let x = width / 2 + 20;
    let mut flight = 0;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < until {
        let shot = session.screenshot();
        // Down the card's middle, from under the bar to the window: the
        // card shows nothing light, as the room was drawn dark.
        let first_dark = (BAR..height).find(|&y| close_to(shot.pixel(x, y), [0x1D, 0x1D, 0x20]));
        if let Some(dark) = first_dark {
            let lit = (BAR..dark).filter(|&y| shot.pixel(x, y).iter().all(|&c| c > 0x60));
            assert_eq!(
                lit.count(),
                0,
                "a light band over the card at frame {flight}"
            );
        }
        flight += 1;
    }
    assert!(flight > 2, "the overview opened at once");
}
