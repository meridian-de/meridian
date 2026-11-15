#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use meridian::geometry::Size;
use meridian::{
    config::BackendKind,
    control::{
        Image, KeyAction, PointerAction, Request, Response, Shot, Switch, WindowInfo,
        WorkspaceTarget,
    },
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
fn a_minimized_window_comes_back_on_the_workspace_shown() {
    let session = Session::start();
    let (_other, other) = open(&session, "other", RED);
    let (_first, first) = open(&session, "first", GREEN);
    session.minimize(first.id, Switch::On);
    wait_until(|| session.window(first.id).minimized, "first minimized");
    workspaces(&session, Some(2));
    session.focus(first.id);
    wait_until(|| session.window(first.id).focused, "first back");
    assert_eq!(workspaces(&session, None), (3, 2));
    assert_eq!(session.window(first.id).workspace, 2);
    assert_eq!(session.window(other.id).workspace, 1);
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
        workspace: WorkspaceTarget::Number(2),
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

#[test]
fn a_window_past_the_edge_stays_on_its_workspace_as_it_slides_away() {
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.25;
    });
    let (width, _) = session.size;
    let (_first, first) = open(&session, "first", RED);
    // Two thirds of it past the right edge.
    session.move_window(first.id, width - 100, first.y);
    session.settle();
    let y = first.y + first.height / 2;
    let red_along = |image: &Image| {
        (0..width)
            .filter(|&x| close_to(image.pixel(x, y), rgb(RED)))
            .count()
    };
    assert_eq!(red_along(&session.screenshot()), 100);
    session.chord(&["Super_L", "Page_Down"]);
    let mut sliding = 0;
    for _ in 0..40 {
        let red = red_along(&session.screenshot());
        assert!(red <= 100, "{red} red pixels across, sliding away");
        if (1..100).contains(&red) {
            sliding += 1;
        }
    }
    assert!(sliding > 0, "the slide was not seen");
}

#[test]
fn a_window_held_goes_along_to_the_workspace_switched_to() {
    const BTN_LEFT: u32 = 0x110;
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.25;
    });
    let (_stays, stays) = open(&session, "stays", BLUE);
    session.move_window(stays.id, 0, stays.y);
    let (_first, first) = open(&session, "first", RED);
    session.move_window(first.id, 400, first.y);
    session.settle();
    let (stays, first) = (session.window(stays.id), session.window(first.id));
    let (x, y) = first.center();
    let to = |x: i32, y: i32| {
        Request::Pointer(PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        })
    };
    session.key("Super_L", KeyAction::Press);
    session.request(to(x, y));
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    session.request(to(x + 20, y + 10));
    session.key("Page_Down", KeyAction::Tap);
    for _ in 0..20 {
        let shot = session.screenshot();
        assert!(
            close_to(shot.pixel(x + 20, y + 10), rgb(RED)),
            "the window slid away from under the pointer"
        );
    }
    session.request(to(x + 40, y + 20));
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    session.key("Super_L", KeyAction::Release);
    session.settle();
    assert_eq!(workspaces(&session, None).1, 2);
    let carried = session.window(first.id);
    assert_eq!((carried.x, carried.y), (first.x + 40, first.y + 20));
    assert!(carried.focused);
    assert!(shows(&session, &carried, rgb(RED)));
    assert!(shows(&session, &stays, BACKGROUND), "left on the first");
}

#[test]
fn with_reduced_motion_workspaces_fade_over_in_place() {
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.25;
        config.desktop.animations.reduced = true;
    });
    let (_first, first) = open(&session, "first", RED);
    workspaces(&session, Some(2));
    session.settle();
    assert!(shows(&session, &first, BACKGROUND));
    session.chord(&["Super_L", "Page_Up"]);
    let (x, y) = first.center();
    let mut faded = 0;
    for _ in 0..40 {
        let [red, green, _] = session.screenshot().pixel(x, y);
        // Red over the background, neither one nor the other, and not a
        // shadow, which is gray.
        if red > green.saturating_add(20) && green > 0x50 && green < 0xC8 {
            faded += 1;
        }
    }
    assert!(
        faded >= 5,
        "the window was half faded in place {faded} times"
    );
    session.settle();
    assert!(shows(&session, &first, rgb(RED)));
}

fn listed(name: &str, active: bool) -> Workspace {
    let index: u32 = name.parse().unwrap();
    Workspace {
        name: name.to_owned(),
        coordinates: vec![index - 1],
        active,
        urgent: false,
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

const WIDTH: i32 = 800;
const HEIGHT: i32 = 600;

fn two_displays() -> Session {
    Session::configured(|config| {
        config.backend = BackendKind::Headless { outputs: 2 };
        config.output_size = Some(Size::from((WIDTH, HEIGHT)));
    })
}

fn point_at(session: &Session, x: i32) {
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(x),
        y: f64::from(HEIGHT / 2),
    }));
}

fn open_at(session: &Session, x: i32, app_id: &str, color: u32) -> (Running, WindowInfo) {
    point_at(session, x);
    open(session, app_id, color)
}

fn shows_on(session: &Session, window: &WindowInfo, color: [u8; 3]) -> bool {
    let (x, y) = window.center();
    let output = session
        .outputs()
        .into_iter()
        .find(|output| output.x <= x && x < output.x + output.width)
        .expect("a display under the window");
    let shot = session.shot(Shot::Output(output.name));
    close_to(shot.pixel(x - output.x, y - output.y), color)
}

#[test]
fn each_display_shows_a_workspace_of_its_own() {
    let session = two_displays();
    let (_left, left) = open_at(&session, WIDTH / 2, "left", RED);
    let (_right, right) = open_at(&session, WIDTH + WIDTH / 2, "right", GREEN);
    assert_eq!((left.workspace, right.workspace), (1, 1));
    assert!(left.x < WIDTH && right.x >= WIDTH);

    assert_eq!(workspaces(&session, Some(2)), (2, 2));
    session.settle();
    assert!(
        shows_on(&session, &right, BACKGROUND),
        "the right one stayed"
    );
    assert!(shows_on(&session, &left, rgb(RED)), "the left one went too");

    point_at(&session, WIDTH / 2);
    assert_eq!(workspaces(&session, None), (2, 1));
    let (_other, other) = open(&session, "other", BLUE);
    assert_eq!(other.workspace, 1);
    assert!(shows_on(&session, &right, BACKGROUND));
}

#[test]
fn a_window_moved_to_another_display_goes_to_the_workspace_shown_there() {
    let session = two_displays();
    let (_right, _) = open_at(&session, WIDTH + WIDTH / 2, "right", GREEN);
    assert_eq!(workspaces(&session, Some(2)), (2, 2));
    let (_client, window) = open_at(&session, WIDTH / 2, "moving", RED);
    session.move_window(window.id, WIDTH + 20, 20);
    session.settle();
    let moved = session.window(window.id);
    assert_eq!(moved.workspace, 2);
    assert!(shows_on(&session, &moved, rgb(RED)));
    point_at(&session, WIDTH + WIDTH / 2);
    workspaces(&session, Some(1));
    session.settle();
    assert!(shows_on(&session, &moved, BACKGROUND));
}

#[test]
fn the_shortcuts_work_on_the_display_the_pointer_is_on() {
    let session = two_displays();
    let (_left, left) = open_at(&session, WIDTH / 2, "left", RED);
    let (_right, right) = open_at(&session, WIDTH + WIDTH / 2, "right", GREEN);
    press(&session, &["Super_L", "Page_Down"]);
    assert_eq!(workspaces(&session, None), (2, 2));
    assert!(shows_on(&session, &left, rgb(RED)));
    assert!(shows_on(&session, &right, BACKGROUND));
    point_at(&session, WIDTH / 2);
    assert_eq!(workspaces(&session, None), (2, 1));
}

fn go(session: &Session, output: Option<&str>, target: WorkspaceTarget) -> Response {
    session
        .ask(Request::GoToWorkspace {
            output: output.map(str::to_owned),
            target,
        })
        .recv()
        .unwrap()
}

#[test]
fn workspaces_are_gone_to_by_where_they_are_from_the_one_shown() {
    let session = Session::start();
    let (_first, _) = open(&session, "first", RED);
    assert_eq!(
        go(&session, None, WorkspaceTarget::Back),
        Response::Error("no workspace was shown before".to_owned())
    );
    assert_eq!(
        go(&session, None, WorkspaceTarget::Empty),
        Response::Workspaces {
            count: 2,
            active: 2
        }
    );
    assert_eq!(
        go(&session, None, WorkspaceTarget::Back),
        Response::Workspaces {
            count: 2,
            active: 1
        }
    );
    assert_eq!(
        go(&session, None, WorkspaceTarget::Left),
        Response::Workspaces {
            count: 2,
            active: 1
        },
        "prev stops at the first"
    );
}

#[test]
fn a_workspace_is_gone_to_on_the_display_named() {
    let session = two_displays();
    let (_left, _) = open_at(&session, WIDTH / 2, "left", RED);
    let (_right, _) = open_at(&session, WIDTH + WIDTH / 2, "right", GREEN);
    point_at(&session, WIDTH / 2);
    let right = session.outputs()[1].name.clone();
    assert_eq!(
        go(&session, Some(&right), WorkspaceTarget::Number(2)),
        Response::Workspaces {
            count: 2,
            active: 2
        }
    );
    assert_eq!(workspaces(&session, None), (2, 1), "the left one stayed");
    match session.request(Request::WorkspaceList) {
        Response::WorkspaceList(rows) => {
            let shown: Vec<(usize, bool)> =
                rows.iter().map(|row| (row.active, row.pointer)).collect();
            assert_eq!(shown, [(1, true), (2, false)]);
        }
        other => panic!("workspace list: {other:?}"),
    }
    assert_eq!(
        go(&session, Some("HDMI-9"), WorkspaceTarget::Number(1)),
        Response::Error("no output named HDMI-9".to_owned())
    );
}

#[test]
fn an_unplugged_display_hands_its_workspaces_to_the_first() {
    let session = two_displays();
    let (_first, first) = open_at(&session, WIDTH + WIDTH / 2, "first", GREEN);
    let (_second, second) = open(&session, "second", BLUE);
    session.request(Request::MoveToWorkspace {
        window: second.id,
        workspace: WorkspaceTarget::Number(2),
    });
    assert_eq!(session.window(second.id).workspace, 2);
    let right = session.outputs()[1].name.clone();
    session.request(Request::Unplug(right));
    wait_until(|| session.outputs().len() == 1, "one display left");
    session.settle();
    let (first, second) = (session.window(first.id), session.window(second.id));
    assert_eq!((first.workspace, second.workspace), (1, 2));
    assert!(first.x < WIDTH && second.x < WIDTH);
    assert_eq!(workspaces(&session, None), (3, 1));
    // The second, over the first, is on the workspace not shown.
    assert!(shows_on(&session, &first, rgb(GREEN)));
    assert!(!shows_on(&session, &second, rgb(BLUE)));
}

#[test]
fn a_pager_sees_a_group_for_each_display() {
    let session = two_displays();
    let mut pager = Pager::new(session.connect());
    assert_eq!(pager.workspaces().len(), 2);
    assert_eq!(pager.groups(), 2);
}
