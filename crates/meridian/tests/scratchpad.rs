//! The scratchpad: windows sent into it leave the workspace, and show over
//! it, floating, while it is called up, the rest of the desktop out of reach
//! under its glass until it goes.

use crate::support;
use std::time::{Duration, Instant};

use meridian::{
    WindowId,
    control::{Request, Response},
    settings::Animations,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

use support::{
    BACKGROUND, Heard, Session, Solid, close_to,
    solid::{Layered, Running},
};

const RED: [u8; 3] = [0xCC, 0x00, 0x00];
const BLUE: [u8; 3] = [0x00, 0x00, 0xCC];

fn red_and_blue(session: &Session) -> [(Running, WindowId); 2] {
    let open = |app_id: &str, color: u32, x: i32| {
        let (client, window) = session.open_window(Solid::new(app_id, color).size(300, 200));
        session.move_window(window.id, x, 120);
        (client, window.id)
    };
    let red = open("red", 0xCC0000, 60);
    let blue = open("blue", 0x0000CC, 500);
    session.focus(blue.1);
    session.settle();
    [red, blue]
}

fn focused(session: &Session) -> Option<WindowId> {
    session
        .windows()
        .into_iter()
        .find(|window| window.focused)
        .map(|window| window.id)
}

fn color_at(session: &Session, id: WindowId) -> [u8; 3] {
    let (x, y) = session.window(id).center();
    session.screenshot().pixel(x, y)
}

fn chord(session: &Session, keys: &[&str]) {
    session.chord(keys);
    session.settle();
}

#[test]
fn a_window_sent_into_the_scratchpad_shows_over_the_workspace_while_it_is_called_up() {
    let session = Session::start();
    let [(_red_client, red), (_blue_client, blue)] = red_and_blue(&session);

    chord(&session, &["Super_L", "Shift_L", "grave"]);
    assert!(close_to(color_at(&session, blue), BACKGROUND));
    assert_eq!(focused(&session), Some(red));

    chord(&session, &["Super_L", "grave"]);
    assert!(close_to(color_at(&session, blue), BLUE));
    assert_eq!(focused(&session), Some(blue));
    // Under the scratchpad's dim, not as it shows by itself.
    assert!(!close_to(color_at(&session, red), RED));

    chord(&session, &["Super_L", "grave"]);
    assert!(close_to(color_at(&session, blue), BACKGROUND));
    assert!(close_to(color_at(&session, red), RED));
    assert_eq!(focused(&session), Some(red));
}

#[test]
fn a_window_sent_out_of_the_scratchpad_stays_on_the_workspace() {
    let session = Session::start();
    let [_red, (_blue_client, blue)] = red_and_blue(&session);
    chord(&session, &["Super_L", "Shift_L", "grave"]);
    chord(&session, &["Super_L", "grave"]);
    chord(&session, &["Super_L", "Shift_L", "grave"]);
    assert_eq!(focused(&session), Some(blue));
    assert!(close_to(color_at(&session, blue), BLUE));
    assert_eq!(session.window(blue).workspace, 1);
    chord(&session, &["Super_L", "grave"]);
    chord(&session, &["Super_L", "grave"]);
    assert!(close_to(color_at(&session, blue), BLUE));
}

fn blue_called_up(session: &Session) -> [(Running, WindowId); 2] {
    let windows = red_and_blue(session);
    chord(session, &["Super_L", "Shift_L", "grave"]);
    chord(session, &["Super_L", "grave"]);
    assert!(close_to(color_at(session, windows[1].1), BLUE));
    windows
}

fn shown_workspace(session: &Session) -> usize {
    match session.request(Request::Workspaces(None)) {
        Response::Workspaces { active, .. } => active,
        other => panic!("workspaces: {other:?}"),
    }
}

fn overview_shown(session: &Session) -> bool {
    match session.request(Request::Overview(None)) {
        Response::Overview { active, .. } => active,
        other => panic!("overview: {other:?}"),
    }
}

#[test]
fn an_empty_scratchpad_is_not_called_up() {
    let session = Session::start();
    let [(_red_client, red), _blue] = red_and_blue(&session);
    chord(&session, &["Super_L", "grave"]);
    assert!(close_to(color_at(&session, red), RED));
    chord(&session, &["Super_L", "Page_Down"]);
    assert_eq!(shown_workspace(&session), 2, "the desktop held");
}

#[test]
fn while_it_is_called_up_the_workspaces_and_the_overview_are_out_of_reach() {
    let session = Session::start();
    let [_red, (_blue_client, blue)] = blue_called_up(&session);
    chord(&session, &["Super_L", "Page_Down"]);
    session.chord(&["Super_L"]);
    session.settle();
    assert_eq!(shown_workspace(&session), 1);
    assert!(!overview_shown(&session));
    assert!(close_to(color_at(&session, blue), BLUE));
}

#[test]
fn a_click_on_its_glass_sends_it_away_and_reaches_nothing_under_it() {
    let session = Session::start();
    let [(red_client, red), (_blue_client, blue)] = blue_called_up(&session);
    let (x, y) = session.window(red).center();
    session.click(x, y);
    session.settle();
    assert!(close_to(color_at(&session, blue), BACKGROUND));
    assert!(close_to(color_at(&session, red), RED));
    assert!(
        !red_client
            .heard()
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Pressed { .. })),
        "the click went through to red"
    );
}

#[test]
fn the_bar_stays_under_its_glass_and_out_of_reach() {
    let session = Session::start();
    let bar = session.open(Solid::new("bar", 0x00CC00).size(0, 40).layered(Layered {
        anchor: Anchor::Top | Anchor::Left | Anchor::Right,
        ..Layered::default()
    }));
    bar.heard()
        .wait_for("the bar drawn", |heard| *heard == Heard::Drawn);
    let [_red, (_blue_client, blue)] = blue_called_up(&session);
    let green = [0x00, 0xCC, 0x00];
    assert!(
        !close_to(session.screenshot().pixel(20, 20), green),
        "the bar over the glass"
    );
    session.click(20, 20);
    session.settle();
    assert!(close_to(color_at(&session, blue), BACKGROUND));
    assert!(close_to(session.screenshot().pixel(20, 20), green));
    assert!(
        !bar.heard()
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Pressed { .. })),
        "the click went through to the bar"
    );
}

#[test]
fn it_fades_out_as_it_goes() {
    let session = Session::configured(|config| {
        config.desktop.animations = Animations {
            enabled: true,
            speed: 0.25,
            ..Animations::default()
        };
    });
    let [_red, (_blue_client, blue)] = blue_called_up(&session);
    std::thread::sleep(Duration::from_millis(500));
    let (x, y) = session.window(blue).center();
    session.chord(&["Super_L", "grave"]);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut faded = 0;
    while Instant::now() < deadline {
        let [red, green, blue] = session.screenshot().pixel(x, y);
        // Blue over the background, neither one nor the other.
        if blue > red.saturating_add(20) && blue < 0xC0 && green > 0x20 {
            faded += 1;
        }
    }
    assert!(faded >= 3, "seen half gone {faded} times");
    session.settle();
    assert!(close_to(session.screenshot().pixel(x, y), BACKGROUND));
}

#[test]
fn turning_to_a_window_of_the_workspace_sends_the_scratchpad_away() {
    let session = Session::start();
    let [(_red_client, red), (_blue_client, blue)] = red_and_blue(&session);
    chord(&session, &["Super_L", "Shift_L", "grave"]);
    chord(&session, &["Super_L", "grave"]);
    session.focus(red);
    session.settle();
    assert!(close_to(color_at(&session, red), RED));
    assert!(close_to(color_at(&session, blue), BACKGROUND));
}
