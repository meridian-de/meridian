mod support;

use meridian::{
    control::{KeyAction, PointerAction, Request, Response, WindowInfo},
    settings::WorkspaceCount,
};

use support::{
    BACKGROUND, Session, Solid, close_to,
    solid::Running,
    wait_until,
    workspaces::{Pager, Workspace},
};

const RED: u32 = 0xC0_3030;
const GREEN: u32 = 0x30_C060;
const BLUE: u32 = 0x30_60C0;

fn rgb(color: u32) -> [u8; 3] {
    let [_, r, g, b] = color.to_be_bytes();
    [r, g, b]
}

fn workspaces(session: &Session, number: Option<usize>) -> (usize, usize) {
    match session.request(Request::Workspaces(number)) {
        Response::Workspaces { count, active } => (count, active),
        other => panic!("workspaces: {other:?}"),
    }
}

fn open(session: &Session, app_id: &str, color: u32) -> (Running, WindowInfo) {
    let (client, window) = session.open_window(Solid::new(app_id, color).size(300, 200));
    wait_until(
        || session.window(window.id).focused,
        &format!("{app_id} focused"),
    );
    session.settle();
    (client, session.window(window.id))
}

fn shows(session: &Session, window: &WindowInfo, color: [u8; 3]) -> bool {
    let (x, y) = window.center();
    close_to(session.screenshot().pixel(x, y), color)
}

fn press(session: &Session, keys: &[&str]) {
    session.chord(keys);
    session.settle();
}

#[test]
fn there_is_always_one_empty_workspace_at_the_end() {
    let session = Session::start();
    assert_eq!(workspaces(&session, None), (1, 1));
    let (_first, first) = open(&session, "first", RED);
    assert_eq!(first.workspace, 1);
    assert_eq!(workspaces(&session, None), (2, 1));
}

#[test]
fn switching_shows_only_that_workspace_s_windows() {
    let session = Session::start();
    let (_first, first) = open(&session, "first", RED);
    assert_eq!(workspaces(&session, Some(2)), (2, 2));
    session.settle();
    assert!(
        shows(&session, &first, BACKGROUND),
        "a window of another workspace is shown"
    );
    assert!(!session.window(first.id).focused);

    let (_second, second) = open(&session, "second", GREEN);
    assert_eq!(second.workspace, 2);
    assert_eq!(workspaces(&session, None), (3, 2));

    workspaces(&session, Some(1));
    session.settle();
    assert!(
        shows(&session, &first, rgb(RED)),
        "the window did not come back"
    );
    wait_until(|| session.window(first.id).focused, "its window focused");
}

#[test]
fn an_empty_workspace_goes_once_it_is_left() {
    let session = Session::start();
    let _first = open(&session, "first", RED);
    workspaces(&session, Some(2));
    let (_second, second) = open(&session, "second", GREEN);
    workspaces(&session, Some(3));
    let _third = open(&session, "third", BLUE);
    assert_eq!(workspaces(&session, Some(2)), (4, 2));
    session.request(Request::Close(second.id));
    wait_until(
        || {
            session
                .windows()
                .iter()
                .all(|window| window.id != second.id)
        },
        "the window closed",
    );
    assert_eq!(workspaces(&session, None), (4, 2));
    assert_eq!(workspaces(&session, Some(1)), (3, 1));
}

#[test]
fn the_shortcuts_switch_and_move_windows() {
    let session = Session::start();
    let (_first, first) = open(&session, "first", RED);
    press(&session, &["Super_L", "Page_Down"]);
    assert_eq!(workspaces(&session, None), (2, 2));
    press(&session, &["Super_L", "Page_Up"]);
    assert_eq!(workspaces(&session, None), (2, 1));

    let (_second, second) = open(&session, "second", GREEN);
    press(&session, &["Super_L", "Shift_L", "Page_Down"]);
    assert_eq!(session.window(second.id).workspace, 2);
    assert_eq!(workspaces(&session, None), (3, 2));
    assert!(session.window(second.id).focused);
    assert_eq!(session.window(first.id).workspace, 1);
}

fn scroll(session: &Session, dy: f64) {
    session.request(Request::Pointer(PointerAction::Scroll { dx: 0.0, dy }));
    session.settle();
}

#[test]
fn scrolling_with_super_held_switches() {
    let session = Session::start();
    let (_first, _) = open(&session, "first", RED);
    scroll(&session, 1.0);
    assert_eq!(workspaces(&session, None), (2, 1));
    session.key("Super_L", KeyAction::Press);
    scroll(&session, 1.0);
    assert_eq!(workspaces(&session, None), (2, 2));
    scroll(&session, 1.0);
    assert_eq!(workspaces(&session, None), (2, 2));
    scroll(&session, -1.0);
    assert_eq!(workspaces(&session, None), (2, 1));
    session.key("Super_L", KeyAction::Release);
    session.settle();
    // Super held to scroll is no tap for the overview.
    assert!(matches!(
        session.request(Request::Overview(None)),
        Response::Overview { active: false, .. }
    ));
}

#[test]
fn switching_windows_stays_on_the_workspace() {
    let session = Session::start();
    let (_first, first) = open(&session, "first", RED);
    workspaces(&session, Some(2));
    let (_second, second) = open(&session, "second", GREEN);
    let (_third, third) = open(&session, "third", BLUE);
    press(&session, &["Alt_L", "Tab"]);
    assert!(session.window(second.id).focused);
    press(&session, &["Alt_L", "Tab"]);
    assert!(session.window(third.id).focused);
    assert_eq!(workspaces(&session, None).1, 2);
    assert!(!session.window(first.id).focused);
}

#[test]
fn focusing_a_window_switches_to_its_workspace() {
    let session = Session::start();
    let (_first, first) = open(&session, "first", RED);
    workspaces(&session, Some(2));
    session.focus(first.id);
    assert_eq!(workspaces(&session, None), (2, 1));
}

#[test]
fn a_dialog_goes_with_its_parent() {
    let session = Session::start();
    let _other = open(&session, "other", RED);
    let _client = session.open(
        Solid::new("parent", GREEN)
            .size(400, 300)
            .with_modal_child(),
    );
    session.wait_count(3);
    session.settle();
    let windows = session.windows();
    assert!(windows.iter().all(|window| window.workspace == 1));
    let parent = windows
        .iter()
        .find(|window| window.app_id == "parent" && window.parent == 0)
        .expect("the parent");
    session.request(Request::MoveToWorkspace {
        window: parent.id,
        workspace: 2,
    });
    for window in session.windows() {
        let wanted = if window.app_id == "other" { 1 } else { 2 };
        assert_eq!(window.workspace, wanted, "{window:?}");
    }
}

#[test]
fn a_fixed_count_is_kept_and_follows_the_setting() {
    let session = Session::configured(|config| {
        config.desktop.workspaces = WorkspaceCount::Fixed(3);
    });
    assert_eq!(workspaces(&session, None), (3, 1));
    let _first = open(&session, "first", RED);
    assert_eq!(workspaces(&session, Some(3)), (3, 3));
    assert_eq!(workspaces(&session, Some(1)), (3, 1));
    session.change_settings(|desktop| desktop.workspaces = WorkspaceCount::Fixed(2));
    wait_until(
        || workspaces(&session, None).0 == 2,
        "the count following the setting",
    );
}

#[test]
fn switching_with_animations_slides_over_to_the_other_workspace() {
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
    });
    let (_first, first) = open(&session, "first", RED);
    workspaces(&session, Some(2));
    session.settle();
    assert!(shows(&session, &first, BACKGROUND));
    session.key("Super_L", KeyAction::Press);
    session.key("Page_Up", KeyAction::Tap);
    session.key("Super_L", KeyAction::Release);
    session.settle();
    assert!(shows(&session, &first, rgb(RED)));
}

fn listed(name: &str, active: bool) -> Workspace {
    let index: u32 = name.parse().unwrap();
    Workspace {
        name: name.to_owned(),
        coordinates: vec![index - 1],
        active,
    }
}

#[test]
fn a_pager_sees_the_workspaces_and_shows_one() {
    let session = Session::start();
    let mut pager = Pager::new(session.connect());
    assert_eq!(pager.workspaces(), [listed("1", true)]);
    assert_eq!(pager.outputs(), 1);
    let _first = open(&session, "first", RED);
    wait_until(
        || pager.workspaces() == [listed("1", true), listed("2", false)],
        "a second workspace listed",
    );
    pager.activate("2");
    assert_eq!(workspaces(&session, None), (2, 2));
    wait_until(
        || pager.workspaces() == [listed("1", false), listed("2", true)],
        "the second one shown",
    );
    let done = pager.done();
    pager.activate("1");
    wait_until(
        || pager.workspaces() == [listed("1", true), listed("2", false)],
        "the first one shown again",
    );
    assert!(pager.done() > done);
}
