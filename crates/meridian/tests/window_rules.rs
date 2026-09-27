//! Window rules: windows of an app, or with a title, opening where and how
//! the rule says; others as they would.

mod support;

use meridian::{
    control::{Request, Response},
    settings::WindowRule,
};

use support::{BACKGROUND, RED, Session, Solid, assert_color, close_to, frame};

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
    let window = session.window(window.id);
    assert!(window.maximized);
    let pixel = session.screenshot().pixel(window.x + 300, window.y + 300);
    assert!(
        !close_to(pixel, RED) && !close_to(pixel, BACKGROUND) && pixel[0] > pixel[1],
        "half red over the background: {pixel:02x?}"
    );
}
