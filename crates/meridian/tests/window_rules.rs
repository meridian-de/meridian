//! Window rules: windows of an app, with a title or with a tag, opening
//! where and how the rule says; others as they would.

use crate::support;
use meridian::{
    control::{Request, Response, Switch, WindowInfo},
    settings::WindowRule,
};

use support::{
    BACKGROUND, Decorations, RED, Session, Solid, assert_color, close_to, frame, heard::Heard,
    solid::Running,
};

fn ruled(rule: WindowRule) -> Session {
    let session = Session::start();
    session.change_settings(|desktop| desktop.window_rules = vec![rule]);
    session
}

fn active_workspace(session: &Session) -> usize {
    match session.request(Request::Workspaces(None)) {
        Response::Workspaces { active, .. } => active,
        other => panic!("workspaces: {other:?}"),
    }
}

#[test]
fn a_rule_sizes_and_places_the_windows_of_its_app() {
    let session = ruled(WindowRule {
        app_id: "ruled".to_owned(),
        size: Some((400, 300)),
        position: Some((40, 30)),
        above: true,
        sticky: true,
        ..WindowRule::default()
    });
    let (_ruled, window) = session.open_window(Solid::new("ruled", 0xFF0000).size(200, 150));
    let (_other, other) = session.open_window(Solid::new("other", 0x0000FF).size(200, 150));
    session.settle();
    let window = session.window(window.id);
    assert_eq!(frame(&window), (40, 30, 400, 300 + 40));
    assert!(window.above && window.sticky);
    let other = session.window(other.id);
    assert!(!other.above && !other.sticky);
    assert_eq!((other.width, other.height), (200, 150 + 40));
    // Kept above the window opened after it, which is in front of the rest.
    assert_color(&session.screenshot(), (other.x + 20, other.y + 60), RED);
}

#[test]
fn a_rule_with_a_tag_keeps_only_the_window_given_it() {
    let session = ruled(WindowRule {
        app_id: "mail".to_owned(),
        tag: "composer".to_owned(),
        above: true,
        ..WindowRule::default()
    });
    let _composer = session.open(Solid::new("mail", 0xFF0000).tagged("composer"));
    let _inbox = session.open(Solid::new("mail", 0x0000FF).tagged("main window"));
    session.wait_count(2);
    session.settle();
    let above = |tag: &str| {
        session
            .windows()
            .iter()
            .find(|window| window.tag == tag)
            .map(|window| window.above)
    };
    assert_eq!(above("composer"), Some(true));
    assert_eq!(above("main window"), Some(false));
}

#[test]
fn a_rule_s_place_wins_over_cascading() {
    let session = Session::configured(|config| config.desktop.behaviour.cascade_windows = true);
    session.change_settings(|desktop| {
        desktop.window_rules = vec![WindowRule {
            app_id: "ruled".to_owned(),
            position: Some((40, 30)),
            ..WindowRule::default()
        }];
    });
    let (_other, _) = session.open_window(Solid::new("other", 0x0000FF).size(200, 150));
    let (_ruled, window) = session.open_window(Solid::new("ruled", 0xFF0000).size(200, 150));
    session.settle();
    let window = session.window(window.id);
    assert_eq!((window.x, window.y), (40, 30));
}

#[test]
fn a_rule_s_place_is_where_a_window_maximized_as_it_opened_goes_back_to() {
    let session = ruled(WindowRule {
        app_id: "ruled".to_owned(),
        position: Some((40, 30)),
        ..WindowRule::default()
    });
    let (_client, window) = session.open_window(
        Solid::new("ruled", 0xFF0000)
            .size(200, 150)
            .maximized_at_start(),
    );
    session.settle();
    let (width, height) = session.size;
    let window = session.window(window.id);
    assert_eq!(
        (window.x, window.y, window.width, window.height),
        (8, 8, width - 16, height - 16)
    );
    session.maximize(window.id, Switch::Off);
    session.settle();
    let window = session.window(window.id);
    assert_eq!((window.x, window.y), (40, 30));
}

#[test]
fn a_window_sent_to_another_workspace_leaves_the_user_where_they_are() {
    let session = ruled(WindowRule {
        title: "elsewhere".to_owned(),
        workspace: Some(2),
        ..WindowRule::default()
    });
    let (_client, window) = session.open_window(Solid::new("elsewhere", 0xFF0000).size(200, 150));
    session.settle();
    let window = session.window(window.id);
    assert_eq!(window.workspace, 2);
    assert!(!window.focused);
    assert_eq!(active_workspace(&session), 1);
    assert_color(
        &session.screenshot(),
        (window.x + 100, window.y + 100),
        BACKGROUND,
    );
}

#[test]
fn a_rule_maximizes_and_lets_what_is_behind_show_through() {
    let session = ruled(WindowRule {
        app_id: "ruled".to_owned(),
        maximized: true,
        opacity: Some(0.5),
        ..WindowRule::default()
    });
    let (_client, window) = session.open_window(Solid::new("ruled", 0xFF0000).size(200, 150));
    session.settle();
    // Over all the screen, as maximizing tiles windows while they tile at
    // the edges.
    let window = session.window(window.id);
    let (width, height) = session.size;
    assert_eq!(
        (window.x, window.y, window.width, window.height),
        (8, 8, width - 16, height - 16)
    );
    let pixel = session.screenshot().pixel(window.x + 300, window.y + 300);
    assert!(
        !close_to(pixel, RED) && !close_to(pixel, BACKGROUND) && pixel[0] > pixel[1],
        "half red over the background: {pixel:02x?}"
    );
}

#[test]
fn a_rule_puts_a_titlebar_on_or_leaves_the_frame_without_one() {
    let session = Session::start();
    session.change_settings(|desktop| {
        desktop.window_rules = vec![
            WindowRule {
                app_id: "bare".to_owned(),
                titlebar: Some(true),
                ..WindowRule::default()
            },
            WindowRule {
                app_id: "framed".to_owned(),
                titlebar: Some(false),
                ..WindowRule::default()
            },
        ];
    });
    let (framed_client, framed) = session.open_window(
        Solid::new("framed", 0x0000FF)
            .decorations(Decorations::ClientAsked)
            .size(200, 150)
            .margin(10)
            .with_input(),
    );
    assert_eq!(framed.height, 150);
    assert!(shadowed(&session, &framed));
    let image = session.screenshot();
    let blue = [0x00, 0x00, 0xFF];
    let (right, bottom) = (framed.x + framed.width - 2, framed.y + framed.height - 2);
    for (x, y) in [(framed.x + 1, framed.y + 1), (right, bottom)] {
        let corner = image.pixel(x, y);
        assert!(!close_to(corner, blue), "{corner:02x?} at ({x}, {y})");
    }
    assert_color(&image, (framed.x + 15, framed.y + 15), blue);
    assert_eq!(told_framed(&framed_client), Some(true));
    let (_bare, bare) = session.open_window(
        Solid::new("bare", 0xFF0000)
            .decorations(Decorations::Client)
            .size(200, 150),
    );
    assert_eq!(bare.height, 150 + 40);
}

#[test]
fn a_changed_rule_reaches_the_windows_open() {
    let session = Session::start();
    let (client, window) = session.open_window(
        Solid::new("live", 0xFF0000)
            .decorations(Decorations::ClientAsked)
            .size(200, 150)
            .with_input(),
    );
    assert_eq!(told_framed(&client), Some(false));
    session.change_settings(|desktop| {
        desktop.window_rules = vec![WindowRule {
            app_id: "live".to_owned(),
            titlebar: Some(true),
            workspace: Some(2),
            above: true,
            ..WindowRule::default()
        }];
    });
    session.settle();
    let ruled = session.window(window.id);
    assert_eq!(ruled.height, 150 + 40);
    assert_eq!(ruled.workspace, 2);
    assert!(ruled.above);
    assert_eq!(active_workspace(&session), 1);
    assert_eq!(told_framed(&client), Some(true));

    session.change_settings(|desktop| desktop.window_rules = Vec::new());
    session.settle();
    let unruled = session.window(window.id);
    assert_eq!(unruled.height, 150);
    assert_eq!(unruled.workspace, 2, "where it went, it stays");
    assert!(!unruled.above);
    assert_eq!(told_framed(&client), Some(false));
}

fn told_framed(client: &Running) -> Option<bool> {
    client
        .heard()
        .heard()
        .iter()
        .rev()
        .find_map(|heard| match heard {
            Heard::Decorated(framed) => Some(*framed),
            _ => None,
        })
}

fn shadowed(session: &Session, window: &WindowInfo) -> bool {
    let below = session
        .screenshot()
        .pixel(window.x + window.width / 2, window.y + window.height + 3);
    below
        .iter()
        .zip(BACKGROUND)
        .all(|(&below, background)| u16::from(background) >= u16::from(below) + 12)
}
