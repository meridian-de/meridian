use crate::support;
use meridian::geometry::Size;
use meridian::{
    WindowId,
    config::BackendKind,
    control::{OutputInfo, PlugMode, PointerAction, Request, Response, Switch, WindowInfo},
    settings::displays::{Identity, Kept, Layout},
};
use wayland_client::protocol::wl_output::Transform;
use wayland_protocols::wp::content_type::v1::client::wp_content_type_v1::Type;
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
};

use support::{
    BACKGROUND, Decorations, Heard, Session, Solid, close_to,
    displays::{self, Ask, Outcome},
    fractional,
    solid::{Layered, Running},
    wait_until,
    wl_outputs::Watcher,
    xdg,
};

const WIDTH: i32 = 800;
const HEIGHT: i32 = 600;

fn two_outputs() -> (Session, String, String) {
    let session = Session::configured(|config| {
        config.backend = BackendKind::Headless { outputs: 2 };
        config.output_size = Some(Size::from((WIDTH, HEIGHT)));
    });
    let mut outputs = session.outputs();
    outputs.sort_by_key(|output| output.x);
    let (left, right) = (outputs[0].name.clone(), outputs[1].name.clone());
    (session, left, right)
}

fn area(output: &OutputInfo) -> (i32, i32, i32, i32) {
    (output.x, output.y, output.width, output.height)
}

fn frame(window: &WindowInfo) -> (i32, i32, i32, i32) {
    (window.x, window.y, window.width, window.height)
}

fn inside(window: &WindowInfo, output: &OutputInfo) -> bool {
    let (x, y) = (window.x + window.width / 2, window.y + window.height / 2);
    (output.x..output.x + output.width).contains(&x)
        && (output.y..output.y + output.height).contains(&y)
}

#[track_caller]
fn wait_area(session: &Session, name: &str, expected: (i32, i32, i32, i32)) {
    wait_until(
        || area(&session.output(name)) == expected,
        &format!("{name} at {expected:?}"),
    );
}

#[track_caller]
fn configure(session: &Session, name: &str, ask: &Ask) {
    let outcome = displays::configure(session.connect(), name, ask, false);
    assert_eq!(outcome, Outcome::Succeeded);
}

#[test]
fn both_outputs_are_listed_side_by_side() {
    let (session, left, right) = two_outputs();
    let displays = displays::list(session.connect());
    let mut names: Vec<&str> = displays
        .iter()
        .map(|display| display.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["HEADLESS-1", "HEADLESS-2"]);
    for display in &displays {
        assert!(display.enabled);
        let (width, height, _) = display.current.expect("a current mode");
        assert_eq!((width, height), (WIDTH, HEIGHT));
    }
    assert_eq!(area(&session.output(&left)), (0, 0, WIDTH, HEIGHT));
    assert_eq!(area(&session.output(&right)), (WIDTH, 0, WIDTH, HEIGHT));
}

#[test]
fn a_dry_run_changes_nothing() {
    let (session, left, _) = two_outputs();
    let ask = Ask {
        position: Some((0, HEIGHT)),
        ..Ask::default()
    };
    let outcome = displays::configure(session.connect(), &left, &ask, true);
    assert_eq!(outcome, Outcome::Succeeded);
    session.settle();
    assert_eq!(area(&session.output(&left)), (0, 0, WIDTH, HEIGHT));
}

#[test]
fn a_nonsense_scale_is_refused() {
    let (session, left, _) = two_outputs();
    let ask = Ask {
        scale: Some(-1.0),
        ..Ask::default()
    };
    let outcome = displays::configure(session.connect(), &left, &ask, false);
    assert_eq!(outcome, Outcome::Failed);
}

#[test]
fn a_display_is_told_by_its_mode_now_and_its_place_in_the_layout() {
    let (session, _, right) = two_outputs();
    configure(
        &session,
        &right,
        &Ask {
            scale: Some(1.5),
            transform: Some(Transform::_90),
            custom_mode: Some((1024, 768)),
            ..Ask::default()
        },
    );
    wait_until(|| session.output(&right).width == 512, "the change taken");
    let mut watcher = Watcher::new(session.connect());
    assert!(watcher.watch_logical(&right).is_none());
    let heard = watcher.heard(&right);
    // One when bound, one after what its xdg_output was told.
    assert_eq!(heard.done, 2);
    let shown = session.output(&right);
    // Only the mode now, of the two it has had.
    assert_eq!(heard.modes.len(), 1, "{:?}", heard.modes);
    let (current, _, width, height, _) = heard.modes[0];
    assert!(current);
    assert_eq!((width, height), (1024, 768));
    assert_eq!(heard.scale, Some(2));
    assert_eq!(heard.transform, Some(Transform::_90));
    assert_eq!(heard.position, Some((shown.x, shown.y)));
    assert_eq!(heard.logical_position, Some((shown.x, shown.y)));
    assert_eq!(heard.logical_size, Some((shown.width, shown.height)));
    assert_eq!(heard.xdg_name.as_deref(), Some(right.as_str()));

    let done = heard.done;
    configure(
        &session,
        &right,
        &Ask {
            position: Some((WIDTH, HEIGHT)),
            scale: Some(1.25),
            ..Ask::default()
        },
    );
    wait_area(&session, &right, (WIDTH, HEIGHT, 614, 819));
    let heard = watcher.heard(&right);
    assert_eq!(heard.position, Some((WIDTH, HEIGHT)));
    assert_eq!(heard.logical_position, Some((WIDTH, HEIGHT)));
    assert_eq!(heard.logical_size, Some((614, 819)));
    // Each change told as one.
    assert_eq!(heard.done, done + 1);
    assert_eq!(heard.modes.len(), 1);

    // A scale whose next whole one is the same is told by xdg-output
    // alone, still ended by a done.
    configure(
        &session,
        &right,
        &Ask {
            scale: Some(1.75),
            ..Ask::default()
        },
    );
    wait_area(&session, &right, (WIDTH, HEIGHT, 439, 585));
    let heard = watcher.heard(&right);
    assert_eq!(heard.logical_size, Some((439, 585)));
    assert_eq!(heard.scale, Some(2));
    assert_eq!(heard.done, done + 2);

    configure(
        &session,
        &right,
        &Ask {
            scale: Some(1.0),
            transform: Some(Transform::Normal),
            custom_mode: Some((WIDTH, HEIGHT)),
            ..Ask::default()
        },
    );
    wait_area(&session, &right, (WIDTH, HEIGHT, WIDTH, HEIGHT));
    let heard = watcher.heard(&right);
    assert_eq!(heard.scale, Some(1));
    assert_eq!(heard.transform, Some(Transform::Normal));
    let (current, _, width, height, _) = *heard.modes.last().expect("a mode");
    assert!(current);
    assert_eq!((width, height), (WIDTH, HEIGHT));
    assert_eq!(heard.done, done + 3);
}

#[test]
fn a_display_out_of_the_layout_leaves_what_clients_made_of_it_inert() {
    let session = kept_session(Vec::new(), 3);
    let mut watcher = Watcher::new(session.connect());
    let off = Ask {
        off: true,
        ..Ask::default()
    };
    // Bound as it left, it tells nothing either.
    configure(&session, "HEADLESS-3", &off);
    assert_eq!(watcher.bind_listed(), ["HEADLESS-1", "HEADLESS-2"]);
    // Back in the layout, it is told by objects of its new global.
    configure(&session, "HEADLESS-1", &off);
    configure(&session, "HEADLESS-1", &Ask::default());
    session.request(Request::Unplug("HEADLESS-2".to_owned()));
    session.settle();
    // A panel asking for a display gone is closed, not put elsewhere.
    assert!(watcher.panel_closed_on("HEADLESS-1"));
    for name in ["HEADLESS-1", "HEADLESS-2"] {
        assert!(watcher.watch_logical(name).is_none());
        let heard = watcher.heard(name);
        assert_eq!(
            (heard.logical_position, heard.logical_size),
            (None, None),
            "{name}"
        );
    }
    assert!(session.alive());
}

#[test]
fn a_window_on_a_display_taken_out_is_told_it_left_it() {
    let (session, _, right) = two_outputs();
    let (client, window) = session.open_window(
        Solid::new("moved off", 0xFF0000)
            .size(300, 200)
            .hearing_scales(),
    );
    session.move_window(window.id, WIDTH + 50, 100);
    let heard = client.heard();
    heard.wait_for("the right output entered", |heard| *heard == Heard::Entered);
    session.settle();
    let mark = heard.mark();
    configure(
        &session,
        &right,
        &Ask {
            off: true,
            ..Ask::default()
        },
    );
    heard.wait_since(mark, "the right output left", |heard| *heard == Heard::Left);

    heard.wait_since(mark, "the left output entered", |heard| {
        *heard == Heard::Entered
    });
    // Back in the layout, it is a display the client has not bound again:
    // nothing it holds is of it.
    configure(&session, &right, &Ask::default());
    wait_until(|| session.output(&right).powered, "the output back");
    let mark = heard.mark();
    session.move_window(window.id, WIDTH + 50, 100);
    heard.wait_since(mark, "the left output left", |heard| *heard == Heard::Left);
    session.settle();
    assert!(!heard.heard()[mark..].contains(&Heard::Entered));
}

#[test]
fn a_surface_on_a_display_is_told_so_when_its_client_binds_it_late() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "late", (300, 200), false);
    session.wait_window("late");
    session.settle();
    assert_eq!(window.bind_outputs(), 1);
}

#[test]
fn an_output_moves_scales_turns_and_changes_mode() {
    let (session, name, _) = two_outputs();
    let at = |position: Option<(i32, i32)>| Ask {
        position,
        ..Ask::default()
    };
    configure(&session, &name, &at(Some((0, HEIGHT))));
    wait_area(&session, &name, (0, HEIGHT, WIDTH, HEIGHT));

    configure(
        &session,
        &name,
        &Ask {
            scale: Some(2.0),
            ..Ask::default()
        },
    );
    wait_area(&session, &name, (0, HEIGHT, WIDTH / 2, HEIGHT / 2));
    let image = session.shot(meridian::control::Shot::Output(name.clone()));
    assert_eq!((image.width, image.height), (WIDTH as u32, HEIGHT as u32));

    configure(
        &session,
        &name,
        &Ask {
            scale: Some(1.0),
            transform: Some(Transform::_90),
            ..Ask::default()
        },
    );
    wait_area(&session, &name, (0, HEIGHT, HEIGHT, WIDTH));

    configure(
        &session,
        &name,
        &Ask {
            transform: Some(Transform::Normal),
            custom_mode: Some((1024, 768)),
            ..Ask::default()
        },
    );
    wait_area(&session, &name, (0, HEIGHT, 1024, 768));
    wait_until(
        || {
            displays::list(session.connect()).iter().any(|display| {
                display.name == name && display.current.map(|(w, h, _)| (w, h)) == Some((1024, 768))
            })
        },
        "the mode listed as current",
    );
}

#[test]
fn an_output_turned_off_leaves_the_layout_until_it_is_back() {
    let (session, name, _) = two_outputs();
    let off = Ask {
        off: true,
        ..Ask::default()
    };
    configure(&session, &name, &off);
    wait_until(
        || {
            displays::list(session.connect())
                .iter()
                .any(|display| display.name == name && !display.enabled)
        },
        "the output listed off",
    );
    assert!(!session.output(&name).powered);
    let shot = session.try_shot(meridian::control::Shot::Output(name.clone()));
    assert!(shot.is_err_and(|error| error.contains("turned off")));

    let back = Ask {
        position: Some((2 * WIDTH, 0)),
        ..Ask::default()
    };
    configure(&session, &name, &back);
    wait_area(&session, &name, (2 * WIDTH, 0, WIDTH, HEIGHT));
    session.settle();
    let image = session.shot(meridian::control::Shot::Output(name));
    assert!(close_to(image.pixel(10, 10), BACKGROUND));
}

fn open(session: &Session, app_id: &str, (x, y): (i32, i32)) -> (Running, WindowId) {
    let (client, window) = session.open_window(Solid::new(app_id, 0xFF0000).size(300, 200));
    session.move_window(window.id, x, y);
    session.settle();
    (client, window.id)
}

fn placed(session: &Session, id: WindowId) -> WindowInfo {
    session.settle();
    session.window(id)
}

#[test]
fn filling_windows_follow_their_output() {
    let (session, left, _) = two_outputs();
    session.change_settings(|desktop| desktop.behaviour.edge_tiling = false);
    let (_big_client, big) = open(&session, "big", (100, 100));
    session.maximize(big, Switch::On);
    let (_full_client, full) = open(&session, "full", (200, 200));
    session.fullscreen(full, Switch::On);
    let panel = session.open(
        Solid::new("panel", 0x3060C0)
            .size(300, 40)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: 40,
                ..Layered::default()
            }),
    );
    panel
        .heard()
        .wait_for("the panel drawn", |heard| *heard == Heard::Drawn);
    wait_until(|| session.output(&left).usable.y == 40, "the panel's zone");
    wait_until(
        || frame(&placed(&session, big)) == (0, 40, WIDTH, HEIGHT - 40),
        "the window filling what the panel leaves",
    );
    assert_eq!(frame(&placed(&session, full)), (0, 0, WIDTH, HEIGHT));

    configure(
        &session,
        &left,
        &Ask {
            scale: Some(2.0),
            ..Ask::default()
        },
    );
    wait_until(
        || session.output(&left).width == WIDTH / 2,
        "the scale taken",
    );
    wait_until(
        || frame(&placed(&session, big)) == (0, 40, WIDTH / 2, HEIGHT / 2 - 40),
        "the maximized window scaled with the output",
    );
    assert_eq!(
        frame(&placed(&session, full)),
        (0, 0, WIDTH / 2, HEIGHT / 2)
    );
}

#[test]
fn windows_go_with_their_output_as_it_moves() {
    let (session, _, right) = two_outputs();
    let (_floating_client, floating) = open(&session, "floating", (WIDTH + 200, 150));
    let (_big_client, big) = open(&session, "big", (WIDTH + 100, 100));
    session.maximize(big, Switch::On);
    configure(
        &session,
        &right,
        &Ask {
            position: Some((0, HEIGHT)),
            ..Ask::default()
        },
    );
    wait_area(&session, &right, (0, HEIGHT, WIDTH, HEIGHT));
    let floating = placed(&session, floating);
    assert_eq!((floating.x, floating.y), (200, HEIGHT + 150));
    session.maximize(big, Switch::Off);
    let big = placed(&session, big);
    assert_eq!((big.x, big.y), (100, HEIGHT + 100));
}

#[test]
fn windows_leave_an_output_that_is_turned_off() {
    let (session, left, right) = two_outputs();
    session.change_settings(|desktop| desktop.behaviour.edge_tiling = false);
    let (_stay_client, stay) = open(&session, "stay", (100, 100));
    let (_float_client, float) = open(&session, "float", (WIDTH + 100, 100));
    let (_big_client, big) = open(&session, "big", (WIDTH + 200, 100));
    session.maximize(big, Switch::On);
    let (_full_client, full) = open(&session, "full", (WIDTH + 300, 200));
    session.fullscreen(full, Switch::On);
    session.settle();

    let off = Ask {
        off: true,
        ..Ask::default()
    };
    configure(&session, &right, &off);
    wait_until(|| !session.output(&right).powered, "the output off");
    let remaining = session.output(&left);
    for id in [stay, float, big, full] {
        let window = placed(&session, id);
        assert!(inside(&window, &remaining), "{window:?}");
    }
    assert_eq!(
        (placed(&session, stay).x, placed(&session, stay).y),
        (100, 100)
    );
    wait_until(
        || frame(&placed(&session, big)) == (0, 0, WIDTH, HEIGHT),
        "the maximized window on the output left",
    );
    assert_eq!(frame(&placed(&session, full)), (0, 0, WIDTH, HEIGHT));

    // What it had been maximized from lies off the layout now.
    session.maximize(big, Switch::Off);
    assert!(inside(&placed(&session, big), &remaining));
}

#[test]
fn the_session_survives_every_output_turned_off() {
    let (session, left, right) = two_outputs();
    let (_client, window) = open(&session, "window", (100, 100));
    let off = Ask {
        off: true,
        ..Ask::default()
    };
    configure(&session, &right, &off);
    configure(&session, &left, &off);
    wait_until(
        || session.outputs().iter().all(|output| !output.powered),
        "every output off",
    );
    assert!(session.alive());
    configure(&session, &left, &Ask::default());
    wait_until(|| session.output(&left).powered, "the output back");
    assert!(inside(&placed(&session, window), &session.output(&left)));
}

fn powered(session: &Session, name: &str) -> bool {
    session.output(name).powered
}

#[test]
fn displays_go_dark_without_leaving_the_layout() {
    let (session, left, right) = two_outputs();
    let (_client, window) = open(&session, "window", (WIDTH + 100, 100));

    assert!(displays::set_power(session.connect(), &right, false));
    wait_until(|| !powered(&session, &right), "the output dark");
    assert!(powered(&session, &left));
    assert!(
        displays::list(session.connect())
            .iter()
            .any(|display| display.name == right && display.enabled)
    );
    assert_eq!(session.window(window).x, WIDTH + 100);

    assert!(displays::set_power(session.connect(), &right, true));
    wait_until(|| powered(&session, &right), "the output lit");
    session.settle();
    let image = session.shot(meridian::control::Shot::Output(right));
    assert!(close_to(image.pixel(200, 200), [0xFF, 0x00, 0x00]));
}

#[test]
fn input_turns_every_display_back_on() {
    let (session, left, right) = two_outputs();
    for name in [&left, &right] {
        assert!(displays::set_power(session.connect(), name, false));
    }
    wait_until(
        || !powered(&session, &left) && !powered(&session, &right),
        "every output dark",
    );
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: 300.0,
        y: 300.0,
    }));
    wait_until(
        || powered(&session, &left) && powered(&session, &right),
        "every output lit",
    );
}

#[test]
fn an_output_turned_off_by_configuration_stays_off() {
    let (session, left, _) = two_outputs();
    let off = Ask {
        off: true,
        ..Ask::default()
    };
    configure(&session, &left, &off);
    wait_until(|| !powered(&session, &left), "the output off");
    assert!(!displays::set_power(session.connect(), &left, true));
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(WIDTH + 300),
        y: 300.0,
    }));
    session.settle();
    assert!(!powered(&session, &left));
}

fn kept(name: &str, (width, height): (i32, i32), (x, y): (i32, i32), scale: f64) -> Kept {
    Kept {
        identity: Identity {
            connector: name.to_owned(),
            ..Identity::default()
        },
        enabled: true,
        width,
        height,
        refresh: 0,
        x,
        y,
        transform: 0,
        scale,
        primary: false,
        variable_refresh_rate: false,
        hdr: false,
    }
}

fn pair() -> Layout {
    vec![
        kept("HEADLESS-1", (1024, 768), (0, 600), 1.0),
        kept("HEADLESS-2", (800, 600), (0, 0), 2.0),
    ]
}

fn alone() -> Layout {
    vec![kept("HEADLESS-1", (800, 600), (0, 0), 2.0)]
}

fn kept_session(layouts: Vec<Layout>, outputs: usize) -> Session {
    Session::configured(|config| {
        config.backend = BackendKind::Headless { outputs };
        config.output_size = Some(Size::from((WIDTH, HEIGHT)));
        config.desktop.layouts = layouts;
    })
}

#[test]
fn clients_are_paced_by_the_refresh_rate_of_their_output() {
    let mut fast = alone();
    fast[0].refresh = 144_000;
    let session = kept_session(vec![fast], 1);
    let (client, _window) =
        session.open_window(Solid::new("timed", 0xFF0000).hearing_presentation());
    client.heard().wait_for("a frame shown at 144 Hz", |heard| {
        matches!(heard, Heard::Presented { refresh: 6_944_444 })
    });
}

#[test]
fn a_kept_layout_comes_back_when_meridian_starts() {
    let session = kept_session(vec![pair()], 2);
    wait_area(&session, "HEADLESS-1", (0, 600, 1024, 768));
    wait_area(&session, "HEADLESS-2", (0, 0, 400, 300));
}

#[test]
fn each_set_of_displays_has_its_own() {
    let session = kept_session(vec![alone(), pair()], 1);
    wait_area(&session, "HEADLESS-1", (0, 0, 400, 300));
    let Response::Output(plugged) = session.request(Request::Plug {
        name: None,
        mode: None,
    }) else {
        panic!("no output plugged in");
    };
    assert_eq!(plugged.name, "HEADLESS-2");
    wait_area(&session, "HEADLESS-1", (0, 600, 1024, 768));
    wait_area(&session, "HEADLESS-2", (0, 0, 400, 300));
    session.request(Request::Unplug("HEADLESS-2".to_owned()));
    wait_area(&session, "HEADLESS-1", (0, 0, 400, 300));
    assert_eq!(session.outputs().len(), 1);
}

#[test]
fn a_display_plugged_in_at_a_mode_is_that_size() {
    let session = kept_session(vec![alone()], 1);
    let Response::Output(plugged) = session.request(Request::Plug {
        name: Some("VIRTUAL-1".to_owned()),
        mode: Some(PlugMode {
            width: 1440,
            height: 900,
            millihertz: 90_000,
        }),
    }) else {
        panic!("no output plugged in");
    };
    assert_eq!(plugged.name, "VIRTUAL-1");
    assert_eq!(
        (
            f64::from(plugged.width) * plugged.scale,
            f64::from(plugged.height) * plugged.scale
        ),
        (1440.0, 900.0)
    );
}

#[test]
fn displays_without_a_layout_are_left_as_they_come() {
    let session = kept_session(vec![alone()], 2);
    session.settle();
    let mut areas: Vec<_> = session.outputs().iter().map(area).collect();
    areas.sort_unstable();
    assert_eq!(areas, [(0, 0, WIDTH, HEIGHT), (WIDTH, 0, WIDTH, HEIGHT)]);
}

#[test]
fn a_layout_kept_while_running_is_taken_up() {
    let session = kept_session(Vec::new(), 2);
    session.change_settings(|desktop| desktop.layouts = vec![pair()]);
    wait_area(&session, "HEADLESS-1", (0, 600, 1024, 768));
}

#[test]
fn what_a_display_cannot_do_leaves_the_rest_as_kept() {
    let mut layout = alone();
    layout[0].variable_refresh_rate = true;
    layout[0].hdr = true;
    let session = kept_session(vec![layout], 1);
    wait_area(&session, "HEADLESS-1", (0, 0, 400, 300));
    let output = session.output("HEADLESS-1");
    assert!(!output.adaptive_sync);
    assert!(!output.hdr);
}

#[test]
fn a_display_kept_off_stays_off() {
    let mut layout = pair();
    layout[1].enabled = false;
    let session = kept_session(vec![layout], 2);
    wait_until(|| !session.output("HEADLESS-2").powered, "HEADLESS-2 off");
    wait_area(&session, "HEADLESS-1", (0, 600, 1024, 768));
}

#[test]
fn the_primary_display_takes_panels_that_choose_none() {
    let mut layout = vec![
        kept("HEADLESS-1", (WIDTH, HEIGHT), (0, 0), 1.0),
        kept("HEADLESS-2", (WIDTH, HEIGHT), (WIDTH, 0), 1.0),
    ];
    layout[1].primary = true;
    let session = kept_session(vec![layout], 2);
    wait_until(
        || session.output("HEADLESS-2").primary,
        "HEADLESS-2 primary",
    );
    assert!(!session.output("HEADLESS-1").primary);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: 100.0,
        y: 100.0,
    }));
    let _panel = session.open(
        Solid::new("panel", 0x3060C0)
            .size(300, 40)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: 40,
                ..Layered::default()
            }),
    );
    wait_until(
        || session.output("HEADLESS-2").usable.y == 40,
        "the panel on the primary display",
    );
    assert_eq!(session.output("HEADLESS-1").usable.y, 0);
}

fn top_panel(session: &Session) -> Running {
    session.open(
        Solid::new("panel", 0x3060C0)
            .size(300, 40)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: 40,
                ..Layered::default()
            }),
    )
}

#[track_caller]
fn wait_panel_on(session: &Session, name: &str) {
    wait_until(
        || {
            session
                .outputs()
                .iter()
                .all(|output| (output.usable.y == 40) == (output.name == name))
        },
        &format!("the panel on {name} alone"),
    );
}

#[test]
fn a_panel_that_chooses_no_display_follows_the_primary_one() {
    let session = kept_session(Vec::new(), 2);
    let _panel = top_panel(&session);
    wait_panel_on(&session, "HEADLESS-1");
    let mut layout = vec![
        kept("HEADLESS-1", (WIDTH, HEIGHT), (0, 0), 1.0),
        kept("HEADLESS-2", (WIDTH, HEIGHT), (WIDTH, 0), 1.0),
    ];
    layout[1].primary = true;
    session.change_settings(|desktop| desktop.layouts = vec![layout]);
    wait_panel_on(&session, "HEADLESS-2");
}

#[test]
fn a_panel_moves_off_a_display_unplugged_and_waits_out_having_none() {
    let session = kept_session(Vec::new(), 2);
    let _panel = top_panel(&session);
    wait_panel_on(&session, "HEADLESS-1");
    session.request(Request::Unplug("HEADLESS-1".to_owned()));
    wait_panel_on(&session, "HEADLESS-2");
    session.request(Request::Unplug("HEADLESS-2".to_owned()));
    session.settle();
    let Response::Output(plugged) = session.request(Request::Plug {
        name: None,
        mode: None,
    }) else {
        panic!("no output plugged in");
    };
    // A panel closed would have gone for good.
    wait_panel_on(&session, &plugged.name);
}

fn desktop_layer(session: &Session, name: &str, layer: Layer) -> Running {
    let client = session.open(Solid::new(name, 0x3B4C66).layered(Layered {
        layer,
        anchor: Anchor::all(),
        ..Layered::default()
    }));
    client
        .heard()
        .wait_for("the layer surface drawn", |heard| *heard == Heard::Drawn);
    client
}

#[track_caller]
fn wait_layers_on(session: &Session, output: &str) {
    wait_until(
        || {
            let Response::Layers(layers) = session.request(Request::Layers) else {
                panic!("not the layers");
            };
            layers.len() == 2 && layers.iter().all(|layer| layer.output == output)
        },
        &format!("both layers on {output}"),
    );
}

#[test]
fn a_background_and_a_bottom_surface_that_choose_no_display_are_kept_on_the_primary_one() {
    let mut layout = vec![
        kept("HEADLESS-1", (WIDTH, HEIGHT), (0, 0), 1.0),
        kept("HEADLESS-2", (WIDTH, HEIGHT), (WIDTH, 0), 1.0),
    ];
    layout[1].primary = true;
    let session = kept_session(vec![layout], 2);
    wait_until(
        || session.output("HEADLESS-2").primary,
        "HEADLESS-2 primary",
    );
    let _background = desktop_layer(&session, "background", Layer::Background);
    let _bottom = desktop_layer(&session, "bottom", Layer::Bottom);
    wait_layers_on(&session, "HEADLESS-2");
    let mut layout = vec![
        kept("HEADLESS-1", (WIDTH, HEIGHT), (0, 0), 1.0),
        kept("HEADLESS-2", (WIDTH, HEIGHT), (WIDTH, 0), 1.0),
    ];
    layout[0].primary = true;
    session.change_settings(|desktop| desktop.layouts = vec![layout]);
    wait_layers_on(&session, "HEADLESS-1");
}

fn tearing(session: &Session) -> bool {
    session.outputs()[0].tearing
}

#[test]
fn a_fullscreen_window_that_asks_is_shown_as_soon_as_it_is_drawn() {
    let session = Session::start();
    let (_client, game) = session.open_window(Solid::new("game", 0x00FF00).tearing());
    assert!(!tearing(&session), "tearing before it filled the output");
    session.fullscreen(game.id, Switch::On);
    session.settle();
    assert!(tearing(&session));
    session.fullscreen(game.id, Switch::Off);
    session.settle();
    assert!(!tearing(&session));
}

#[test]
fn a_window_goes_fullscreen_on_the_output_it_asks_for() {
    let (session, left, right) = two_outputs();
    let left = session.output(&left);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(left.x + WIDTH / 2),
        y: f64::from(left.y + HEIGHT / 2),
    }));
    let (_client, game) = session.open_window(
        Solid::new("game", 0x00FF00)
            .size(300, 200)
            .fullscreen_on(&right),
    );
    let right = session.output(&right);
    wait_until(
        || frame(&placed(&session, game.id)) == area(&right),
        "fullscreen on the output asked for",
    );

    // Fullscreen since before it opened, it floats after at two thirds of
    // the output, in the middle of it.
    session.fullscreen(game.id, Switch::Off);
    let (width, height) = (right.width * 2 / 3, right.height * 2 / 3);
    let middle = (
        right.x + (right.width - width) / 2,
        right.y + (right.height - height) / 2,
        width,
        height,
    );
    wait_until(
        || frame(&placed(&session, game.id)) == middle,
        "two thirds of the output, in its middle",
    );
}

#[test]
fn a_frameless_window_over_all_the_output_that_asks_is_shown_as_soon_as_it_is_drawn() {
    let session = Session::start();
    let (width, height) = session.size;
    let _game = session.open_window(
        Solid::new("game", 0x00FF00)
            .tearing()
            .decorations(Decorations::Client)
            .size(width, height),
    );
    session.settle();
    assert!(tearing(&session));
}

#[test]
fn a_fullscreen_window_asking_on_a_subsurface_is_shown_as_soon_as_it_is_drawn() {
    let session = Session::start();
    let (_client, game) = session.open_window(Solid::new("game", 0x00FF00).tearing_on_subsurface());
    assert!(!tearing(&session), "tearing before it filled the output");
    session.fullscreen(game.id, Switch::On);
    session.settle();
    assert!(tearing(&session));
    session.fullscreen(game.id, Switch::Off);
    session.settle();
    assert!(!tearing(&session));
}

#[test]
fn windows_that_do_not_ask_wait_for_the_display() {
    let session = Session::start();
    let (_client, video) = session.open_window(Solid::new("video", 0x00FF00));
    session.fullscreen(video.id, Switch::On);
    session.settle();
    assert!(!tearing(&session));
}

#[test]
fn a_surface_has_one_tearing_control_at_a_time_and_can_reattach_after_destroy() {
    let session = Session::start();
    let error = tearing_reattach_then_duplicate(session.connect())
        .expect("duplicate get_tearing_control must post a protocol error");
    assert_eq!(error.object_interface, "wp_tearing_control_manager_v1");
    assert_eq!(
        error.code,
        wayland_protocols::wp::tearing_control::v1::client::wp_tearing_control_manager_v1::Error::TearingControlExists as u32
    );
}

struct TearingClient;

impl
    wayland_client::Dispatch<
        wayland_client::protocol::wl_registry::WlRegistry,
        wayland_client::globals::GlobalListContents,
    > for TearingClient
{
    fn event(
        _: &mut Self,
        _: &wayland_client::protocol::wl_registry::WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &wayland_client::globals::GlobalListContents,
        _: &wayland_client::Connection,
        _: &wayland_client::QueueHandle<Self>,
    ) {
    }
}

macro_rules! ignore_tearing {
    ($($interface:ty),*) => {$(
        impl wayland_client::Dispatch<$interface, ()> for TearingClient {
            fn event(
                _: &mut Self,
                _: &$interface,
                _: <$interface as wayland_client::Proxy>::Event,
                (): &(),
                _: &wayland_client::Connection,
                _: &wayland_client::QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

ignore_tearing!(
    wayland_client::protocol::wl_compositor::WlCompositor,
    wayland_client::protocol::wl_surface::WlSurface,
    wayland_protocols::wp::tearing_control::v1::client::wp_tearing_control_manager_v1::WpTearingControlManagerV1,
    wayland_protocols::wp::tearing_control::v1::client::wp_tearing_control_v1::WpTearingControlV1
);

fn tearing_reattach_then_duplicate(
    stream: std::os::unix::net::UnixStream,
) -> Option<wayland_client::backend::protocol::ProtocolError> {
    use wayland_client::{
        Connection, DispatchError, backend::WaylandError, globals::registry_queue_init,
        protocol::wl_compositor::WlCompositor,
    };
    use wayland_protocols::wp::tearing_control::v1::client::wp_tearing_control_manager_v1::WpTearingControlManagerV1;

    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, mut queue) =
        registry_queue_init::<TearingClient>(&connection).expect("the globals");
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 1..=6, ()).expect("wl_compositor");
    let manager: WpTearingControlManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_tearing_control_manager_v1");
    let surface = compositor.create_surface(&handle, ());
    let first = manager.get_tearing_control(&surface, &handle, ());
    queue
        .roundtrip(&mut TearingClient)
        .expect("first attachment");
    first.destroy();
    queue.roundtrip(&mut TearingClient).expect("detached");
    let _second = manager.get_tearing_control(&surface, &handle, ());
    queue
        .roundtrip(&mut TearingClient)
        .expect("re-attach after destroy");
    let _duplicate = manager.get_tearing_control(&surface, &handle, ());
    match queue.roundtrip(&mut TearingClient) {
        Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
        _ => None,
    }
}

fn surface_of(client: &Running) -> wayland_client::protocol::wl_surface::WlSurface {
    let Heard::Opened { surface, .. } = client
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    else {
        unreachable!()
    };
    surface
}

#[test]
fn a_surface_given_its_fractional_scale_object_again_is_told_its_scale_at_once() {
    let session = Session::start();
    let (client, _window) = session.open_window(Solid::new("scaled", 0xFF0000).with_input());
    let surface = surface_of(&client);
    assert_eq!(fractional::ask(&surface).ok(), Some(Some(120)));
    session.settle();
    assert_eq!(fractional::ask(&surface).ok(), Some(Some(120)));
}

#[test]
fn a_surface_shown_nowhere_is_told_the_scale_of_the_output_with_the_pointer() {
    let (session, _, right) = two_outputs();
    configure(
        &session,
        &right,
        &Ask {
            scale: Some(1.5),
            ..Ask::default()
        },
    );
    wait_until(|| session.output(&right).width == 533, "the scale taken");
    let (client, _window) = session.open_window(Solid::new("scaled", 0xFF0000).with_input());
    let surface = surface_of(&client);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(WIDTH + 100),
        y: 100.0,
    }));
    session.settle();
    assert_eq!(
        fractional::ask_for_a_new_surface(&surface).ok(),
        Some(Some(180))
    );
}

#[test]
fn a_surface_has_one_fractional_scale_object_at_a_time() {
    let session = Session::start();
    let (client, _window) =
        session.open_window(Solid::new("scaled", 0xFF0000).with_input().hearing_scales());
    let error = fractional::ask(&surface_of(&client)).expect_err("the second object refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_fractional_scale_manager_v1", 0)
    );
}

#[test]
fn a_window_tells_what_it_shows() {
    let session = Session::start();
    let (_client, game) = session.open_window(Solid::new("game", 0x00FF00).content(Type::Game));
    let (_client, plain) = session.open_window(Solid::new("plain", 0x0000FF));
    assert_eq!(session.window(game.id).content, "game");
    assert_eq!(session.window(plain.id).content, "none");
}

#[test]
fn a_display_without_a_variable_refresh_rate_refuses_one() {
    let (session, left, _) = two_outputs();
    let ask = Ask {
        variable_refresh_rate: Some(true),
        ..Ask::default()
    };
    let outcome = displays::configure(session.connect(), &left, &ask, false);
    assert_eq!(outcome, Outcome::Failed);
    assert!(!session.output(&left).adaptive_sync);
}

#[test]
fn a_window_is_told_the_outputs_it_is_on_and_their_scale() {
    let (session, _, right) = two_outputs();
    configure(
        &session,
        &right,
        &Ask {
            scale: Some(1.5),
            ..Ask::default()
        },
    );
    wait_until(|| session.output(&right).width == 533, "the scale taken");
    let (client, window) = session.open_window(
        Solid::new("scaled", 0xFF0000)
            .size(300, 200)
            .hearing_scales(),
    );
    let heard = client.heard();
    heard.wait_for("the left output entered", |heard| *heard == Heard::Entered);
    heard.wait_for("its scale", |heard| *heard == Heard::PreferredScale(120));
    let mark = heard.mark();
    session.move_window(window.id, WIDTH + 50, 100);
    heard.wait_since(mark, "the right output's scale", |heard| {
        *heard == Heard::PreferredScale(180)
    });
    heard.wait_since(mark, "whole buffers at 2", |heard| {
        *heard == Heard::BufferScale(2)
    });
    heard.wait_since(mark, "the left output left", |heard| *heard == Heard::Left);
    // Told once of each, however many frames it was drawn in.
    session.settle();
    let told = heard.heard();
    let count = |which: &Heard| told.iter().filter(|heard| *heard == which).count();
    assert_eq!((count(&Heard::Entered), count(&Heard::Left)), (2, 1));
}

#[test]
fn a_layer_surface_is_told_the_output_it_is_on_and_its_new_scale() {
    let session = Session::start();
    let name = session.outputs()[0].name.clone();
    let client = session.open(
        Solid::new("panel", 0x3B4C66)
            .size(300, 30)
            .hearing_scales()
            .layered(Layered {
                anchor: Anchor::Top,
                ..Layered::default()
            }),
    );
    let heard = client.heard();
    heard.wait_for("the output entered", |heard| *heard == Heard::Entered);
    heard.wait_for("its scale", |heard| *heard == Heard::PreferredScale(120));
    let mark = heard.mark();
    configure(
        &session,
        &name,
        &Ask {
            scale: Some(1.5),
            ..Ask::default()
        },
    );
    heard.wait_since(mark, "the new scale", |heard| {
        *heard == Heard::PreferredScale(180)
    });
}
