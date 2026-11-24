use crate::support;
use std::{collections::HashMap, time::Duration};

use glib::prelude::*;

use meridian::{
    Config,
    control::{Fake, KeyAction, PointerAction, Request, Response, Slid, Switch, TouchAction},
    settings::WorkspaceCount,
};

use meridian_canvas::{
    Animation, Channel, Curve, Driver, Edit, FillRule, Group, NodeData, NodeId, Paint, Path,
    PathElement, Point, Radii, Rect, Rectangle,
};
use support::{
    Heard, Session, Solid,
    canvas::{Painted, Pulled},
    close_to,
    heard::{Pointing, Touching},
    solid::{self, Layered, Running},
    wait_until,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1,
    zwlr_layer_surface_v1::{self, Anchor},
};

const WIDTH: i32 = 400;
const HEIGHT: i32 = 300;
const COLOR: u32 = 0x3584E4;

struct Probe {
    session: Session,
    client: Running,
    surface: (i32, i32),
}

impl Probe {
    fn start() -> Self {
        Self::with(Session::start(), Solid::new("probe", COLOR))
    }

    fn configured(change: impl FnOnce(&mut Config)) -> Self {
        Self::with(Session::configured(change), Solid::new("probe", COLOR))
    }

    fn with(session: Session, solid: Solid) -> Self {
        session.request(Request::Fake(Fake::Touchscreen(true)));
        let (client, window) = session.open_window(solid.size(WIDTH, HEIGHT).hearing_pointer());
        session.move_window(window.id, 100, 100);
        session.focus(window.id);
        session.settle();
        let window = session.window(window.id);
        let surface = (window.x, window.y + window.height - HEIGHT);
        Self {
            session,
            client,
            surface,
        }
    }

    fn touch(&self, action: TouchAction) {
        self.session.request(Request::Touch(action));
    }

    fn down(&self, finger: u32, (x, y): (f64, f64)) {
        self.touch(TouchAction::Down { finger, x, y });
    }

    fn to(&self, finger: u32, (x, y): (f64, f64)) {
        self.touch(TouchAction::Move { finger, x, y });
    }

    fn up(&self, finger: u32) {
        self.touch(TouchAction::Up { finger });
    }

    fn slide(&self, fingers: &HashMap<u32, (f64, f64)>, (dx, dy): (f64, f64)) {
        const STEPS: u32 = 8;
        for step in 1..=STEPS {
            let part = f64::from(step) / f64::from(STEPS);
            for (&finger, &(x, y)) in fingers {
                self.to(finger, (x + dx * part, y + dy * part));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn at(&self, x: i32, y: i32) -> (f64, f64) {
        (f64::from(self.surface.0 + x), f64::from(self.surface.1 + y))
    }

    fn point(&self, (x, y): (f64, f64)) {
        self.session
            .request(Request::Pointer(PointerAction::MoveTo { x, y }));
    }

    fn pointer_place(&self) -> (f64, f64) {
        match self.session.request(Request::PointerPlace) {
            Response::PointerPlace { x, y, .. } => (x, y),
            other => panic!("pointer place: {other:?}"),
        }
    }

    fn heard_since(&self, mark: usize) -> Vec<Heard> {
        self.session.settle();
        self.client.heard().heard().split_off(mark)
    }

    fn touches_since(&self, mark: usize) -> Vec<Touching> {
        self.heard_since(mark)
            .into_iter()
            .filter_map(|heard| match heard {
                Heard::Touch(touching) => Some(touching),
                _ => None,
            })
            .collect()
    }

    fn shows_window(&self) -> bool {
        let [_, red, green, blue] = COLOR.to_be_bytes();
        self.shows([red, green, blue])
    }

    fn shows(&self, color: [u8; 3]) -> bool {
        let middle = (self.surface.0 + WIDTH / 2, self.surface.1 + HEIGHT / 2);
        close_to(self.session.screenshot().pixel(middle.0, middle.1), color)
    }
}

fn overview_active(session: &Session) -> bool {
    match session.request(Request::Overview(None)) {
        Response::Overview { active, .. } => active,
        other => panic!("overview: {other:?}"),
    }
}

fn workspaces(session: &Session) -> (usize, usize) {
    match session.request(Request::Workspaces(None)) {
        Response::Workspaces { count, active } => (count, active),
        other => panic!("workspaces: {other:?}"),
    }
}

const BOTTOM: f64 = 635.0;

#[test]
fn a_finger_on_a_window_reaches_it_as_touch() {
    let probe = Probe::start();
    let mark = probe.client.heard().mark();
    probe.down(1, probe.at(20, 30));
    probe.to(1, probe.at(40, 50));
    probe.up(1);
    let touches = probe.touches_since(mark);
    assert!(
        matches!(
            touches.as_slice(),
            [
                Touching::Down {
                    x: 20.0,
                    y: 30.0,
                    ..
                },
                Touching::Motion {
                    x: 40.0,
                    y: 50.0,
                    ..
                },
                Touching::Up { .. },
            ]
        ),
        "{touches:?}"
    );
}

#[test]
fn a_window_asking_to_move_by_a_finger_s_press_follows_the_finger() {
    let probe = Probe::with(
        Session::start(),
        Solid::new("probe", COLOR).moving_on_touch(),
    );
    let window = |session: &Session| session.windows().remove(0);
    let before = window(&probe.session);
    let mark = probe.client.heard().mark();
    probe.down(1, probe.at(20, 30));
    probe.session.settle();
    for step in 1..=6 {
        probe.to(1, probe.at(20 + 20 * step, 30 + 10 * step));
    }
    probe.up(1);
    let after = window(&probe.session);
    assert_eq!(
        (after.x - before.x, after.y - before.y),
        (120, 60),
        "the window not where the finger took it"
    );
    let touches = probe.touches_since(mark);
    assert!(
        matches!(
            touches.as_slice(),
            [Touching::Down { .. }, Touching::Cancel]
        ),
        "the window heard the finger it gave away: {touches:?}"
    );
}

#[test]
fn a_window_asking_to_move_once_dragged_keeps_the_point_taken_under_the_finger() {
    let probe = Probe::with(
        Session::start(),
        Solid::new("probe", COLOR).moving_once_dragged(),
    );
    let window = |session: &Session| session.windows().remove(0);
    let before = window(&probe.session);
    probe.down(1, probe.at(20, 30));
    probe.session.settle();
    probe.to(1, probe.at(36, 30));
    probe.session.settle();
    for step in 1..=5 {
        probe.to(1, probe.at(36 + 20 * step, 30 + 10 * step));
    }
    probe.up(1);
    let after = window(&probe.session);
    assert_eq!(
        (after.x - before.x, after.y - before.y),
        (116, 50),
        "the window not where the finger took it"
    );
}

#[test]
fn a_finger_on_meridian_s_titlebar_moves_the_window() {
    let probe = Probe::start();
    let window = |session: &Session| session.windows().remove(0);
    let before = window(&probe.session);
    let on_titlebar = (
        f64::from(probe.surface.0 + WIDTH / 2),
        f64::from(probe.surface.1 - 10),
    );
    probe.down(1, on_titlebar);
    for step in 1..=6 {
        probe.to(
            1,
            (
                on_titlebar.0 + f64::from(20 * step),
                on_titlebar.1 + f64::from(10 * step),
            ),
        );
    }
    probe.up(1);
    probe.session.settle();
    let after = window(&probe.session);
    assert_eq!((after.x - before.x, after.y - before.y), (120, 60));
}

#[test]
fn a_finger_done_with_a_titlebar_puts_the_pointer_back_where_the_mouse_left_it() {
    let probe = Probe::start();
    probe.point((20.0, 20.0));
    let on_titlebar = (
        f64::from(probe.surface.0 + WIDTH / 2),
        f64::from(probe.surface.1 - 10),
    );
    probe.down(1, on_titlebar);
    probe.to(1, (on_titlebar.0 + 60.0, on_titlebar.1 + 30.0));
    probe.up(1);
    assert_eq!(probe.pointer_place(), (20.0, 20.0));
}

#[test]
fn a_finger_takes_the_pointer_off_an_app_until_the_mouse_moves_again() {
    let probe = Probe::start();
    probe.point(probe.at(50, 50));
    probe.session.settle();
    let mark = probe.client.heard().mark();
    probe.down(1, probe.at(200, 150));
    probe.up(1);
    let heard = pointing(probe.heard_since(mark));
    assert_eq!(heard, [Pointing::Left]);
    let mark = probe.client.heard().mark();
    probe.point(probe.at(60, 50));
    let heard = pointing(probe.heard_since(mark));
    assert_eq!(
        heard,
        [Pointing::Motion(50.0, 50.0), Pointing::Motion(60.0, 50.0)]
    );
}

fn touchless() -> Probe {
    Probe::with(Session::start(), Solid::new("probe", COLOR).touchless())
}

fn pointing(heard: Vec<Heard>) -> Vec<Pointing> {
    heard
        .into_iter()
        .filter_map(|heard| match heard {
            Heard::Pointer(pointing) => Some(pointing),
            _ => None,
        })
        .collect()
}

fn buttons(pointing: &[Pointing]) -> Vec<bool> {
    pointing
        .iter()
        .filter_map(|pointing| match pointing {
            Pointing::Button { pressed, .. } => Some(*pressed),
            _ => None,
        })
        .collect()
}

fn scrolled(pointing: &[Pointing]) -> f64 {
    pointing
        .iter()
        .filter_map(|pointing| match pointing {
            Pointing::Axis {
                vertical: true,
                value,
            } => Some(*value),
            _ => None,
        })
        .sum()
}

#[test]
fn a_tap_on_an_app_taking_no_touch_clicks() {
    let probe = touchless();
    let mark = probe.client.heard().mark();
    probe.down(1, probe.at(20, 30));
    probe.up(1);
    let heard = pointing(probe.heard_since(mark));
    assert_eq!(buttons(&heard), [true, false], "{heard:?}");
    assert!(scrolled(&heard).abs() < f64::EPSILON, "{heard:?}");
}

#[test]
fn a_tap_on_an_app_taking_no_touch_leaves_no_pointer_on_it() {
    let probe = touchless();
    probe.point((20.0, 20.0));
    let mark = probe.client.heard().mark();
    probe.down(1, probe.at(20, 30));
    probe.up(1);
    let heard = pointing(probe.heard_since(mark));
    assert_eq!(heard.last(), Some(&Pointing::Left), "{heard:?}");
    assert_eq!(probe.pointer_place(), (20.0, 20.0));
}

#[test]
fn a_finger_dragged_on_an_app_taking_no_touch_scrolls_it() {
    let probe = touchless();
    let mark = probe.client.heard().mark();
    let from = probe.at(200, 250);
    probe.down(1, from);
    probe.slide(&HashMap::from([(1, from)]), (0.0, -100.0));
    probe.up(1);
    let heard = pointing(probe.heard_since(mark));
    assert!(buttons(&heard).is_empty(), "a button: {heard:?}");
    assert!(
        (scrolled(&heard) - 100.0).abs() < 1.0,
        "scrolled {}: {heard:?}",
        scrolled(&heard)
    );
    assert!(
        heard.contains(&Pointing::AxisStop { vertical: true }),
        "not told the finger lifted: {heard:?}"
    );
}

#[test]
fn a_finger_held_still_on_an_app_taking_no_touch_drags_with_the_button() {
    let probe = touchless();
    let mark = probe.client.heard().mark();
    let from = probe.at(100, 100);
    probe.down(1, from);
    std::thread::sleep(Duration::from_millis(700));
    probe.slide(&HashMap::from([(1, from)]), (80.0, 0.0));
    probe.up(1);
    let heard = pointing(probe.heard_since(mark));
    assert_eq!(buttons(&heard), [true, false], "{heard:?}");
    assert!(scrolled(&heard).abs() < f64::EPSILON, "{heard:?}");
    assert!(
        heard
            .iter()
            .any(|pointing| matches!(pointing, Pointing::Motion(x, _) if *x > 170.0)),
        "the pointer did not follow: {heard:?}"
    );
}

#[test]
fn touch_without_a_touchscreen_is_refused() {
    let session = Session::start();
    let answer = session
        .ask(Request::Touch(TouchAction::Up { finger: 1 }))
        .recv()
        .expect("an answer");
    assert!(matches!(answer, Response::Error(_)), "{answer:?}");
}

#[test]
fn two_fingers_on_a_window_both_reach_it() {
    let probe = Probe::start();
    let mark = probe.client.heard().mark();
    probe.down(1, probe.at(100, 100));
    probe.down(2, probe.at(200, 100));
    probe.to(1, probe.at(80, 100));
    probe.to(2, probe.at(220, 100));
    probe.up(1);
    probe.up(2);
    let touches = probe.touches_since(mark);
    let downs = touches
        .iter()
        .filter(|touch| matches!(touch, Touching::Down { .. }))
        .count();
    let ups = touches
        .iter()
        .filter(|touch| matches!(touch, Touching::Up { .. }))
        .count();
    assert_eq!((downs, ups), (2, 2), "{touches:?}");
    assert!(!touches.contains(&Touching::Cancel), "{touches:?}");
}

#[test]
fn three_fingers_up_open_the_overview_taking_the_touch_back_from_the_window() {
    let probe = Probe::start();
    let mark = probe.client.heard().mark();
    let fingers = HashMap::from([
        (1, probe.at(100, 250)),
        (2, probe.at(200, 250)),
        (3, probe.at(300, 250)),
    ]);
    for (&finger, &at) in &fingers {
        probe.down(finger, at);
    }
    probe.slide(&fingers, (0.0, -240.0));
    std::thread::sleep(Duration::from_millis(150));
    for &finger in fingers.keys() {
        probe.up(finger);
    }
    wait_until(|| overview_active(&probe.session), "the overview open");
    let touches = probe.touches_since(mark);
    assert!(touches.contains(&Touching::Cancel), "{touches:?}");
}

#[test]
fn three_fingers_across_go_to_the_next_workspace() {
    let probe = Probe::configured(|config| config.desktop.workspaces = WorkspaceCount::Fixed(2));
    let fingers = HashMap::from([
        (1, probe.at(300, 100)),
        (2, probe.at(300, 150)),
        (3, probe.at(300, 200)),
    ]);
    for (&finger, &at) in &fingers {
        probe.down(finger, at);
    }
    probe.slide(&fingers, (-500.0, 0.0));
    std::thread::sleep(Duration::from_millis(150));
    for &finger in fingers.keys() {
        probe.up(finger);
    }
    wait_until(
        || workspaces(&probe.session) == (2, 2),
        "the second workspace shown",
    );
}

fn spread(probe: &Probe, from: f64, to: f64) {
    const STEPS: u32 = 8;
    let middle = probe.at(WIDTH / 2, HEIGHT / 2);
    let offsets = [(-60.0, -30.0), (60.0, -30.0), (0.0, 60.0)];
    let place = |scale: f64, (dx, dy): (f64, f64)| (middle.0 + dx * scale, middle.1 + dy * scale);
    for (finger, &offset) in (1..).zip(&offsets) {
        probe.down(finger, place(from, offset));
    }
    for step in 1..=STEPS {
        let scale = from + (to - from) * f64::from(step) / f64::from(STEPS);
        for (finger, &offset) in (1..).zip(&offsets) {
            probe.to(finger, place(scale, offset));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    for finger in 1..=3 {
        probe.up(finger);
    }
    probe.session.settle();
}

#[test]
fn three_fingers_spread_make_the_window_in_use_fullscreen_and_a_pinch_takes_it_back() {
    let probe = Probe::start();
    let id = probe.session.windows()[0].id;
    let mark = probe.client.heard().mark();
    spread(&probe, 1.0, 2.0);
    assert!(
        probe.session.window(id).fullscreen,
        "spread: not fullscreen"
    );
    assert!(
        !overview_active(&probe.session),
        "spread: the overview open"
    );
    spread(&probe, 2.0, 1.0);
    assert!(
        !probe.session.window(id).fullscreen,
        "pinched: still fullscreen"
    );
    let touches = probe.touches_since(mark);
    assert!(touches.contains(&Touching::Cancel), "{touches:?}");
}

#[test]
fn a_tap_on_the_top_edge_still_reaches_the_window_there() {
    let probe = Probe::start();
    let id = probe.session.windows()[0].id;
    probe.session.fullscreen(id, Switch::On);
    probe.session.settle();
    let mark = probe.client.heard().mark();
    probe.down(1, (300.0, 5.0));
    probe.up(1);
    let touches = probe.touches_since(mark);
    assert!(
        matches!(
            touches.as_slice(),
            [
                Touching::Down {
                    x: 300.0,
                    y: 5.0,
                    ..
                },
                Touching::Up { .. }
            ]
        ),
        "{touches:?}"
    );
}

#[test]
fn a_finger_beside_a_window_resizes_it_from_further_than_the_pointer() {
    let probe = Probe::start();
    let id = probe.session.windows()[0].id;
    let before = probe.session.window(id);
    let (right, middle) = (
        f64::from(before.x + before.width),
        f64::from(before.y + before.height / 2),
    );
    probe.down(1, (right + 18.0, middle));
    probe.slide(&HashMap::from([(1, (right + 18.0, middle))]), (60.0, 0.0));
    probe.up(1);
    probe.session.settle();
    let after = probe.session.window(id);
    assert_eq!(
        (after.x, after.width),
        (before.x, before.width + 60),
        "{after:?}"
    );
}

#[test]
fn the_sides_are_the_window_s() {
    let probe = Probe::start();
    let id = probe.session.windows()[0].id;
    probe.session.fullscreen(id, Switch::On);
    probe.session.settle();
    let mark = probe.client.heard().mark();
    probe.down(1, (5.0, 300.0));
    probe.to(1, (200.0, 300.0));
    probe.up(1);
    let touches = probe.touches_since(mark);
    assert!(
        matches!(touches.first(), Some(Touching::Down { x: 5.0, .. })),
        "{touches:?}"
    );
}

fn rise(probe: &Probe, rise: f64) {
    probe.down(1, (480.0, BOTTOM));
    probe.slide(&HashMap::from([(1, (480.0, BOTTOM))]), (0.0, -rise));
}

#[test]
fn over_a_fullscreen_window_the_bottom_edge_is_the_window_s() {
    let probe = Probe::start();
    let id = probe.session.windows()[0].id;
    probe.session.fullscreen(id, Switch::On);
    probe.session.settle();
    let mark = probe.client.heard().mark();
    rise(&probe, 250.0);
    probe.up(1);
    probe.session.settle();
    assert!(
        matches!(
            probe.touches_since(mark).first(),
            Some(Touching::Down { .. })
        ),
        "the window not touched"
    );
}

const SHELL_XML: &str = r#"<node><interface name="org.gtk.Actions">
  <method name="Activate">
    <arg type="s" direction="in"/><arg type="av" direction="in"/>
    <arg type="a{sv}" direction="in"/>
  </method>
</interface></node>"#;

struct WithShell {
    probe: Probe,
    shell: meridian_testing::Service,
    _bus: support::bus::Bus,
    _directory: tempfile::TempDir,
}

impl WithShell {
    fn start() -> Self {
        Self::configured(|_| {})
    }

    fn configured(change: impl FnOnce(&mut Config)) -> Self {
        let directory = tempfile::tempdir().expect("a directory for the bus");
        let bus = support::bus::Bus::start(directory.path());
        let shell = meridian_testing::Service::builder("org.meridian.Shell")
            .object("/org/meridian/Shell", SHELL_XML, |_| Ok(None))
            .start(&bus.address);
        let address = bus.address.clone();
        let probe = Probe::configured(|config| {
            config
                .environment
                .push(("DBUS_SESSION_BUS_ADDRESS".into(), address.into()));
            change(config);
        });
        Self {
            probe,
            shell,
            _bus: bus,
            _directory: directory,
        }
    }

    fn told(&self) -> Vec<String> {
        self.shell
            .calls_to("Activate")
            .iter()
            .map(|call| {
                let (action, _, _) = call
                    .parameters
                    .get::<(String, Vec<glib::Variant>, HashMap<String, glib::Variant>)>()
                    .expect("an action");
                action
            })
            .collect()
    }

    fn last_told(&self, told: &str) -> Option<f64> {
        self.shell
            .calls_to("Activate")
            .iter()
            .rev()
            .find_map(|call| {
                let (action, parameters, _) =
                    call.parameters
                        .get::<(String, Vec<glib::Variant>, HashMap<String, glib::Variant>)>()?;
                (action == told).then(|| parameters.first()?.get::<f64>())?
            })
    }

    fn apps_told(&self) -> Vec<String> {
        self.pull_told("apps-pull")
    }

    fn center_told(&self) -> Vec<String> {
        self.pull_told("control-center-pull")
    }

    fn search_told(&self) -> Vec<String> {
        self.pull_told("search-pull")
    }

    fn pull_told(&self, pull: &str) -> Vec<String> {
        self.shell
            .calls_to("Activate")
            .iter()
            .filter_map(|call| {
                let (action, parameters, _) =
                    call.parameters
                        .get::<(String, Vec<glib::Variant>, HashMap<String, glib::Variant>)>()?;
                (action == pull).then(|| parameters.first()?.get::<String>())?
            })
            .collect()
    }

    #[track_caller]
    fn wait_told(&self, action: &str) {
        wait_until(
            || self.told().iter().any(|told| told == action),
            &format!("the shell told {action}"),
        );
    }
}

#[test]
fn a_short_finger_up_from_the_bottom_raises_the_dock_and_lets_it_out_once_lifted() {
    let with = WithShell::start();
    let probe = &with.probe;
    rise(probe, 60.0);
    wait_until(
        || {
            with.last_told("dock-risen")
                .is_some_and(|rise| (rise - 60.0).abs() < 1.0)
        },
        "the dock risen with the finger",
    );
    assert!(
        !with.told().iter().any(|told| told == "reveal-dock"),
        "the dock sent out before the finger let go"
    );
    probe.up(1);
    with.wait_told("reveal-dock");
}

fn swipe_down(probe: &Probe) {
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 150.0));
    probe.up(1);
}

fn opened_control_center(with: &WithShell) -> bool {
    with.told().iter().any(|told| told == "control-center")
}

#[test]
fn a_finger_down_from_the_top_opens_the_control_center() {
    let with = WithShell::start();
    swipe_down(&with.probe);
    with.wait_told("control-center");
}

fn mobile(config: &mut Config) {
    config.desktop.behaviour.mobile_layout = true;
}

#[test]
fn on_a_mobile_display_a_finger_down_from_the_top_takes_the_control_center_open() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 250.0));
    probe.up(1);
    let _center = control_center(&probe.session);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "kept"),
        "the Control Center kept open",
    );
    let told = with.center_told();
    assert!(told[0].starts_with("open "), "{told:?}");
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        !opened_control_center(&with),
        "the Control Center opened at once"
    );
}

/// A finger down from the top edge closes a menu holding the input, which
/// would otherwise stay over what the finger brings.
#[test]
fn a_finger_down_from_the_top_closes_a_menu_on_its_way() {
    let session = Session::configured(mobile);
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (client, window) = session.open_window(Solid::new("app", COLOR).with_menu());
    session.settle();
    let (x, y) = window.center();
    session.click(x, y);
    client
        .heard()
        .wait_for("the menu", |heard| *heard == Heard::PopupShown);
    let touch = |action| session.request(Request::Touch(action));
    touch(TouchAction::Down {
        finger: 1,
        x: 480.0,
        y: 2.0,
    });
    for step in 1..=8 {
        touch(TouchAction::Move {
            finger: 1,
            x: 480.0,
            y: 2.0 + 30.0 * f64::from(step),
        });
        std::thread::sleep(Duration::from_millis(10));
    }
    touch(TouchAction::Up { finger: 1 });
    client.heard().wait_for("the menu dismissed", |heard| {
        *heard == Heard::PopupDismissed
    });
}

#[test]
fn the_motor_ticks_as_a_pull_passes_where_it_opens() {
    for (down, ticks) in [(100.0, 0), (400.0, 1)] {
        let with = WithShell::configured(mobile);
        let probe = &with.probe;
        probe.session.request(Request::Fake(Fake::Motor(true)));
        probe.down(1, (480.0, 2.0));
        probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, down));
        probe.up(1);
        probe.session.settle();
        assert_eq!(felt(&probe.session).len(), ticks, "taken {down} down");
    }
}

/// A finger taking the Control Center down from home brings the sheet's
/// edge after it faster than it goes, catching up 100 px on and keeping
/// under it from there: from 300 px down, 100 px more takes it past where
/// letting go opens it, which from the top edge it does not.
#[test]
fn on_a_mobile_display_the_control_center_from_home_catches_up_with_the_finger() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    probe.session.request(Request::Fake(Fake::Motor(true)));
    let mut home = home_touched(&with, zwlr_layer_shell_v1::Layer::Bottom, (480.0, 300.0));
    home.pull_open(Pulled::ControlCenter);
    probe.slide(&HashMap::from([(1, (480.0, 300.0))]), (0.0, 100.0));
    assert_eq!(felt(&probe.session), ["edge"], "from home");
    probe.up(1);
}

#[test]
fn on_a_mobile_display_what_the_control_center_does_not_cover_yet_darkens_as_it_comes() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    let session = &probe.session;
    let below = || {
        let shot = session.screenshot();
        let height = i32::try_from(shot.height).expect("a height");
        shot.pixel(480, height - 20)
    };
    let before = below();
    assert!(
        close_to(before, rgb(COLOR)),
        "the window under it: {before:?}"
    );
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 250.0));
    let _center = control_center(session);
    session.settle();
    let darkened = below();
    for (dark, light) in darkened.into_iter().zip(before) {
        let dark = f64::from(dark);
        let light = f64::from(light);
        assert!(
            dark < light * 0.95 && dark > light * 0.7,
            "{darkened:?} against {before:?}"
        );
    }
    probe.slide(&HashMap::from([(1, (480.0, 252.0))]), (0.0, -250.0));
    probe.up(1);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "shut"),
        "the Control Center gone back",
    );
    session.settle();
    assert!(close_to(below(), rgb(COLOR)), "still dark");
}

#[test]
fn on_a_mobile_display_what_the_control_center_does_not_cover_stays_dark_while_it_is_open() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    let session = &probe.session;
    let below = || {
        let shot = session.screenshot();
        let height = i32::try_from(shot.height).expect("a height");
        shot.pixel(480, height - 20)
    };
    let before = below();
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 250.0));
    probe.up(1);
    // Short of the bottom, which shows what is under it.
    let center = session.open(
        Solid::new("control-center", 0x30a050)
            .size(300, 400)
            .layered(Layered {
                layer: zwlr_layer_shell_v1::Layer::Top,
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                keyboard: zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
                zone: -1,
                ..Layered::default()
            }),
    );
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "kept"),
        "the Control Center kept open",
    );
    session.settle();
    let darkened = below();
    for (dark, light) in darkened.into_iter().zip(before) {
        let share = f64::from(dark) / f64::from(light);
        assert!(
            (0.65..0.75).contains(&share),
            "{darkened:?} against {before:?}"
        );
    }
    drop(center);
    session.settle();
    assert!(close_to(below(), before), "still dark once it is gone");
}

#[test]
fn on_a_mobile_display_the_control_center_gone_back_before_it_shows_stays_out_of_sight() {
    const CENTER: u32 = 0x30a050;
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    let session = &probe.session;
    let pull_short = || {
        probe.down(1, (480.0, 2.0));
        probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 60.0));
        std::thread::sleep(Duration::from_millis(150));
        probe.up(1);
    };
    pull_short();
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "shut"),
        "the Control Center gone back",
    );
    session.settle();
    let center = session.open(Solid::new("control-center", CENTER).layered(Layered {
        anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
        keyboard: zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
        zone: -1,
        ..Layered::default()
    }));
    center
        .heard()
        .wait_for("the Control Center drawn", |heard| *heard == Heard::Drawn);
    session.settle();
    let middle = i32::try_from(session.screenshot().height).expect("a height") / 2;
    let shown = session.screenshot().pixel(480, middle);
    assert!(!close_to(shown, rgb(CENTER)), "shown after it went back");
    center.kill();
    session.settle();

    // Gone back again and never shown, it leaves the next finger free.
    pull_short();
    wait_until(
        || with.center_told().len() == 4,
        "the Control Center gone back again",
    );
    let mut home = home_touched(&with, zwlr_layer_shell_v1::Layer::Bottom, (480.0, 200.0));
    home.pull_open(Pulled::ControlCenter);
    probe.slide(&HashMap::from([(1, (480.0, 200.0))]), (0.0, 350.0));
    probe.up(1);
    wait_until(
        || with.center_told().len() == 5,
        "the Control Center taken from home",
    );
}

#[test]
fn on_a_mobile_display_the_control_center_let_go_before_it_shows_comes_in_once_it_does() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 250.0));
    probe.up(1);
    wait_until(
        || !with.center_told().is_empty(),
        "the shell told to open it",
    );
    std::thread::sleep(Duration::from_millis(500));
    probe.session.settle();
    let told = with.center_told();
    assert_eq!(told.len(), 1, "settled before it showed: {told:?}");
    let _center = control_center(&probe.session);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "kept"),
        "the Control Center kept open once shown",
    );
}

fn layer_shown(session: &Session, namespace: &str, layer: zwlr_layer_shell_v1::Layer) -> Running {
    session.open(Solid::new(namespace, 0x30a050).layered(Layered {
        layer,
        anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
        keyboard: zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
        zone: -1,
        ..Layered::default()
    }))
}

fn control_center(session: &Session) -> Running {
    layer_shown(session, "control-center", zwlr_layer_shell_v1::Layer::Top)
}

/// A Mobile display's bar takes no finger, so a pull from anywhere on it
/// brings the Control Center, past the edge's own band.
#[test]
fn on_a_mobile_display_a_finger_down_from_anywhere_on_the_bar_takes_the_control_center_open() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    let _bar = probe
        .session
        .open(Solid::new("bar", BAR).size(300, 40).layered(Layered {
            anchor: Anchor::Top | Anchor::Left | Anchor::Right,
            zone: 40,
            ..Layered::default()
        }));
    probe.session.settle();
    probe.down(1, (480.0, 34.0));
    probe.slide(&HashMap::from([(1, (480.0, 34.0))]), (0.0, 250.0));
    probe.up(1);
    let _center = control_center(&probe.session);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "kept"),
        "the Control Center kept open",
    );
}

#[test]
fn on_a_mobile_display_a_finger_lifted_early_lets_the_control_center_go_back() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 60.0));
    // Still, so that it is not flung.
    std::thread::sleep(Duration::from_millis(150));
    probe.up(1);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "shut"),
        "the Control Center gone back",
    );
}

#[test]
fn a_finger_up_from_the_bottom_takes_the_control_center_shut_before_anything_else() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    let _center = probe
        .session
        .open(Solid::new("control-center", 0x303030).layered(Layered {
            anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            keyboard: zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
            ..Layered::default()
        }));
    probe.session.settle();
    rise(probe, 250.0);
    probe.up(1);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "shut"),
        "the Control Center taken shut",
    );
    assert!(with.center_told()[0].starts_with("open "));
    assert!(
        !with.told().iter().any(|told| told == "reveal-dock"),
        "the dock came out"
    );
    assert!(!overview_active(&probe.session), "the overview opened");
}

const BAR: u32 = 0x202020;

fn rgb(color: u32) -> [u8; 3] {
    let [_, red, green, blue] = color.to_be_bytes();
    [red, green, blue]
}

fn slowed(config: &mut Config) {
    mobile(config);
    config.desktop.animations.enabled = true;
    config.desktop.animations.speed = 0.1;
}

#[test]
fn on_a_mobile_display_the_control_center_slides_up_under_the_bar_as_the_shell_closes_it() {
    const CENTER: u32 = 0x30a050;
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    let _bar = session.open(Solid::new("bar", BAR).size(300, 40).layered(Layered {
        anchor: Anchor::Top | Anchor::Left | Anchor::Right,
        zone: 40,
        ..Layered::default()
    }));
    let _center = session.open(Solid::new("control-center", CENTER).layered(Layered {
        anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
        keyboard: zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
        ..Layered::default()
    }));
    session.settle();
    let middle = i32::try_from(session.screenshot().height).expect("a height") / 2 + 40;
    assert!(close_to(
        session.screenshot().pixel(480, middle),
        rgb(CENTER)
    ));
    let slide = Request::Slide {
        layer: Slid::Center,
        open: false,
        output: None,
    };
    assert_eq!(session.request(slide), Response::Done);
    let mut shot = session.screenshot();
    wait_until(
        || {
            shot = session.screenshot();
            !close_to(shot.pixel(480, middle), rgb(CENTER))
        },
        "the Control Center slid up past the middle",
    );
    assert!(
        close_to(shot.pixel(480, 20), rgb(BAR)),
        "drawn over the bar"
    );
    assert!(
        close_to(shot.pixel(480, 44), rgb(CENTER)),
        "gone from under the bar at once"
    );
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "shut"),
        "the shell told the Control Center is shut",
    );
}

#[test]
fn on_a_mobile_display_search_slides_up_and_back_down_as_the_shell_asks() {
    const SEARCH: u32 = 0x30a050;
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    let slide = |open| Request::Slide {
        layer: Slid::Search,
        open,
        output: None,
    };
    assert_eq!(session.request(slide(true)), Response::Done);
    wait_until(
        || {
            with.search_told()
                .last()
                .is_some_and(|told| told.starts_with("open "))
        },
        "the shell told to open Search",
    );
    let _search = session.open(Solid::new("search", SEARCH).layered(Layered {
        layer: zwlr_layer_shell_v1::Layer::Overlay,
        anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
        keyboard: zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
        zone: -1,
        ..Layered::default()
    }));
    let height = i32::try_from(session.screenshot().height).expect("a height");
    let mut shot = session.screenshot();
    wait_until(
        || {
            shot = session.screenshot();
            close_to(shot.pixel(480, height - 10), rgb(SEARCH))
        },
        "Search came up from the bottom",
    );
    assert!(
        !close_to(shot.pixel(480, 10), rgb(SEARCH)),
        "there at once, top and all"
    );
    wait_until(
        || close_to(session.screenshot().pixel(480, 10), rgb(SEARCH)),
        "Search open over the whole display",
    );
    assert_eq!(session.request(slide(false)), Response::Done);
    wait_until(
        || {
            shot = session.screenshot();
            !close_to(shot.pixel(480, 10), rgb(SEARCH))
        },
        "Search gone down from the top",
    );
    assert!(
        close_to(shot.pixel(480, height - 10), rgb(SEARCH)),
        "gone at once, bottom and all"
    );
    wait_until(
        || with.search_told().last().is_some_and(|told| told == "shut"),
        "the shell told Search is shut",
    );
}

#[test]
fn a_canvas_drawn_by_the_control_center_follows_it_in_and_out() {
    const RED: [u8; 3] = [0xff, 0, 0];
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    let mut bar = Painted::at_top_left(session.connect(), (300, 40));
    let id = |n| NodeId(std::num::NonZeroU32::new(n).expect("not zero"));
    bar.edit(&[
        Edit::Size {
            width: 300,
            height: 40,
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Group(Group::default()),
        },
        Edit::Node {
            id: id(2),
            node: NodeData::Group(Group {
                opacity: 0.0,
                ..Group::default()
            }),
        },
        Edit::Node {
            id: id(3),
            node: NodeData::Rectangle(Rectangle {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 300.0,
                    height: 40.0,
                },
                radii: Radii::default(),
                color: [1.0, 0.0, 0.0, 1.0],
                bottom: None,
                border: None,
            }),
        },
        Edit::Children {
            group: id(2),
            children: vec![id(3)],
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2)],
        },
        Edit::Root(Some(id(1))),
        Edit::Animate(Animation {
            node: id(2),
            channel: Channel::Opacity,
            target: [1.0, 0.0, 0.0, 0.0],
            velocity: None,
            curve: Curve::Driven {
                by: Driver::ControlCenter,
                until: 1.0,
            },
            cookie: 0,
        }),
    ]);
    session.settle();
    let filled = || session.screenshot().pixel(20, 20);
    assert!(!close_to(filled(), RED), "shut, at its start");
    let _center = session.open(Solid::new("control-center", 0x303030).layered(Layered {
        anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
        keyboard: zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
        ..Layered::default()
    }));
    wait_until(|| close_to(filled(), RED), "open, at its end");
    let slide = Request::Slide {
        layer: Slid::Center,
        open: false,
        output: None,
    };
    assert_eq!(session.request(slide), Response::Done);
    let mut between = false;
    wait_until(
        || {
            let [red, ..] = filled();
            between |= (0x40..0xc0).contains(&red);
            !close_to(filled(), RED) && red < 0x40
        },
        "shut again, at its start",
    );
    assert!(between, "between as it slid");
}

#[test]
fn a_control_center_held_a_little_way_in_shows_only_that_far() {
    let with = WithShell::configured(slowed);
    let probe = &with.probe;
    let session = &probe.session;
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 60.0));
    wait_until(
        || !with.center_told().is_empty(),
        "the shell told to open it",
    );
    let shot = session.screenshot();
    let height = i32::try_from(shot.height).expect("a height");
    let bare = shot.pixel(480, height / 2);
    let mut center = Painted::over_all(
        session.connect(),
        "control-center",
        zwlr_layer_shell_v1::Layer::Top,
    );
    session.settle();
    probe.to(1, (480.0, 70.0));
    session.settle();
    let id = NodeId(std::num::NonZeroU32::new(1).expect("not zero"));
    #[expect(clippy::cast_precision_loss, reason = "the size of a display")]
    let (across, down) = (shot.width as f32, shot.height as f32);
    center.edit(&[
        Edit::Size {
            width: shot.width,
            height: shot.height,
        },
        Edit::Node {
            id,
            node: NodeData::Rectangle(Rectangle {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: across,
                    height: down,
                },
                radii: Radii::default(),
                color: [0.2, 0.6, 0.3, 1.0],
                bottom: None,
                border: None,
            }),
        },
        Edit::Root(Some(id)),
    ]);
    session.settle();
    let shot = session.screenshot();
    assert!(
        !close_to(shot.pixel(480, 20), bare),
        "nothing shows at its edge"
    );
    // What it does not cover darkens a little with it, and no more.
    let middle = shot.pixel(480, height / 2);
    let under = middle
        .into_iter()
        .zip(bare)
        .all(|(shown, bare)| shown <= bare && f64::from(shown) >= f64::from(bare) * 0.9);
    assert!(under, "shown further down: {middle:?} against {bare:?}");
    probe.up(1);
}

#[test]
fn a_group_scaled_by_the_control_center_is_sharp_at_either_end() {
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    let mut bar = Painted::at_top_left(session.connect(), (300, 40));
    let id = |n| NodeId(std::num::NonZeroU32::new(n).expect("not zero"));
    let at = |x: f32, scale: f32| {
        NodeData::Group(Group {
            translation: Point { x, y: 5.0 },
            scale: Point { x: scale, y: scale },
            ..Group::default()
        })
    };
    // A slanted edge, which shows a picture stretched from where it is
    // drawn smaller.
    let square = |n| Edit::Node {
        id: id(n),
        node: NodeData::Path(Path {
            elements: vec![
                PathElement::Move(Point { x: 0.0, y: 0.0 }),
                PathElement::Line(Point { x: 10.0, y: 0.0 }),
                PathElement::Line(Point { x: 0.0, y: 10.0 }),
                PathElement::Close,
            ],
            paint: Paint::Fill {
                rule: FillRule::NonZero,
                color: [1.0, 0.0, 0.0, 1.0],
            },
        }),
    };
    let mut edits = vec![
        Edit::Size {
            width: 300,
            height: 40,
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Group(Group::default()),
        },
    ];
    // Driven from 1 to 2, drawn at 2 and drawn at 1.
    for (group, x, scale) in [(2, 20.0, 1.0), (4, 100.0, 2.0), (6, 180.0, 1.0)] {
        edits.extend([
            Edit::Node {
                id: id(group),
                node: at(x, scale),
            },
            square(group + 1),
            Edit::Children {
                group: id(group),
                children: vec![id(group + 1)],
            },
        ]);
    }
    edits.extend([
        Edit::Children {
            group: id(1),
            children: vec![id(2), id(4), id(6)],
        },
        Edit::Root(Some(id(1))),
        Edit::Animate(Animation {
            node: id(2),
            channel: Channel::Scale,
            target: [2.0, 2.0, 0.0, 0.0],
            velocity: None,
            curve: Curve::Driven {
                by: Driver::ControlCenter,
                until: 1.0,
            },
            cookie: 0,
        }),
    ]);
    bar.edit(&edits);
    session.settle();
    let alike = |x: i32| {
        let shot = session.screenshot();
        (0..30)
            .all(|across| (5..30).all(|y| shot.pixel(20 + across, y) == shot.pixel(x + across, y)))
    };
    assert!(alike(180), "shut, as drawn at 1");
    let _center = session.open(Solid::new("control-center", 0x303030).layered(Layered {
        anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
        keyboard: zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
        ..Layered::default()
    }));
    wait_until(|| alike(100), "open, as drawn at 2");
}

#[test]
fn what_the_control_center_moves_by_its_slide_stays_still_as_it_comes() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 318.0));
    wait_until(
        || {
            with.center_told()
                .first()
                .is_some_and(|told| told.starts_with("open "))
        },
        "the Control Center taken open",
    );
    let shot = probe.session.screenshot();
    let mut center = Painted::over_all(
        probe.session.connect(),
        "control-center",
        zwlr_layer_shell_v1::Layer::Top,
    );
    let id = |n| NodeId(std::num::NonZeroU32::new(n).expect("not zero"));
    let rect = |x, y, size: u32, color| {
        NodeData::Rectangle(Rectangle {
            rect: Rect {
                x,
                y,
                width: size as f32,
                height: size as f32,
            },
            radii: Radii::default(),
            color,
            bottom: None,
            border: None,
        })
    };
    #[expect(clippy::cast_precision_loss, reason = "the height of the output")]
    let height = shot.height as f32;
    center.edit(&[
        Edit::Size {
            width: shot.width,
            height: shot.height,
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Group(Group::default()),
        },
        Edit::Node {
            id: id(2),
            node: rect(0.0, 0.0, shot.width.max(shot.height), [0.2, 0.2, 0.2, 1.0]),
        },
        Edit::Node {
            id: id(3),
            node: NodeData::Group(Group {
                translation: Point { x: 0.0, y: 100.0 },
                ..Group::default()
            }),
        },
        Edit::Node {
            id: id(4),
            node: rect(20.0, 0.0, 40, [1.0, 0.0, 0.0, 1.0]),
        },
        Edit::Children {
            group: id(3),
            children: vec![id(4)],
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2), id(3)],
        },
        Edit::Root(Some(id(1))),
        Edit::Animate(Animation {
            node: id(3),
            channel: Channel::Translation,
            target: [0.0, 100.0 + height, 0.0, 0.0],
            velocity: None,
            curve: Curve::Driven {
                by: Driver::CenterSlid,
                until: 1.0,
            },
            cookie: 0,
        }),
    ]);
    // Half way down, the square is where it is laid out rather than half
    // the display up with the sheet.
    wait_until(
        || close_to(probe.session.screenshot().pixel(40, 120), [0xff, 0, 0]),
        "the square where it is laid out",
    );
    probe.up(1);
}

#[test]
fn a_finger_handed_over_by_the_control_center_takes_it_shut() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    let shot = probe.session.screenshot();
    let mut center = Painted::over_all(
        probe.session.connect(),
        "control-center",
        zwlr_layer_shell_v1::Layer::Top,
    );
    let root = NodeId(std::num::NonZeroU32::new(1).expect("not zero"));
    center.edit(&[
        Edit::Size {
            width: shot.width,
            height: shot.height,
        },
        Edit::Node {
            id: root,
            node: NodeData::Group(Group::default()),
        },
        Edit::Root(Some(root)),
    ]);
    probe.session.settle();
    probe.down(1, (480.0, 600.0));
    wait_until(
        || center.told().touched.is_some(),
        "the finger down on the Control Center",
    );
    center.pull_shut();
    probe.slide(&HashMap::from([(1, (480.0, 600.0))]), (0.0, -500.0));
    probe.up(1);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "shut"),
        "the Control Center taken shut",
    );
    assert!(with.center_told()[0].starts_with("open "));
    assert!(center.told().cancelled, "the shell still has the finger");
}

fn center_ending_halfway(with: &WithShell) -> (u32, Painted) {
    let probe = &with.probe;
    let shot = probe.session.screenshot();
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 40.0));
    wait_until(
        || !with.center_told().is_empty(),
        "the shell told to show it",
    );
    let mut center = Painted::over_all(
        probe.session.connect(),
        "control-center",
        zwlr_layer_shell_v1::Layer::Top,
    );
    let root = NodeId(std::num::NonZeroU32::new(1).expect("not zero"));
    center.edit(&[
        Edit::Size {
            width: shot.width,
            height: shot.height,
        },
        Edit::Node {
            id: root,
            node: NodeData::Group(Group::default()),
        },
        Edit::Root(Some(root)),
    ]);
    center.pull_extent(shot.height / 2);
    probe.session.settle();
    (shot.height, center)
}

#[test]
fn on_a_mobile_display_the_control_center_stays_open_once_half_of_what_it_shows_is_out() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    let (height, _center) = center_ending_halfway(&with);
    let down = f64::from(height) * 0.4;
    probe.slide(&HashMap::from([(1, (480.0, 42.0))]), (0.0, down - 40.0));
    std::thread::sleep(Duration::from_millis(150));
    probe.up(1);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "kept"),
        "the Control Center kept open",
    );
}

#[test]
fn on_a_mobile_display_the_control_center_taken_shut_goes_by_its_whole_sheet() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    let (height, mut center) = center_ending_halfway(&with);
    probe.slide(
        &HashMap::from([(1, (480.0, 42.0))]),
        (0.0, f64::from(height) * 0.8),
    );
    probe.up(1);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "kept"),
        "the Control Center kept open",
    );
    let bottom = f64::from(height) - 60.0;
    probe.down(1, (480.0, bottom));
    wait_until(
        || center.told().touched.is_some(),
        "the finger down on the Control Center",
    );
    center.pull_shut();
    probe.slide(
        &HashMap::from([(1, (480.0, bottom))]),
        (0.0, -f64::from(height) * 0.6),
    );
    std::thread::sleep(Duration::from_millis(150));
    probe.up(1);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "shut"),
        "the Control Center taken shut",
    );
}

fn home_touched(with: &WithShell, layer: zwlr_layer_shell_v1::Layer, at: (f64, f64)) -> Painted {
    let probe = &with.probe;
    probe.session.request(Request::Home);
    let shot = probe.session.screenshot();
    let mut home = Painted::over_all(probe.session.connect(), "home", layer);
    let root = NodeId(std::num::NonZeroU32::new(1).expect("not zero"));
    home.edit(&[
        Edit::Size {
            width: shot.width,
            height: shot.height,
        },
        Edit::Node {
            id: root,
            node: NodeData::Group(Group::default()),
        },
        Edit::Root(Some(root)),
    ]);
    probe.session.settle();
    probe.down(1, at);
    wait_until(|| home.told().touched.is_some(), "the finger down on home");
    home
}

#[test]
fn a_finger_handed_over_by_home_takes_search_open() {
    let with = WithShell::configured(mobile);
    let mut home = home_touched(&with, zwlr_layer_shell_v1::Layer::Bottom, (480.0, 400.0));
    home.pull_open(Pulled::Search);
    with.probe
        .slide(&HashMap::from([(1, (480.0, 400.0))]), (0.0, -350.0));
    with.probe.up(1);
    let _search = layer_shown(
        &with.probe.session,
        "search",
        zwlr_layer_shell_v1::Layer::Overlay,
    );
    wait_until(
        || with.search_told().last().is_some_and(|told| told == "kept"),
        "Search taken open",
    );
    assert!(with.search_told()[0].starts_with("open "));
    assert!(home.told().cancelled, "the shell still has the finger");
}

#[test]
fn a_finger_handed_over_by_home_takes_the_control_center_open() {
    let with = WithShell::configured(mobile);
    let mut home = home_touched(&with, zwlr_layer_shell_v1::Layer::Bottom, (480.0, 200.0));
    home.pull_open(Pulled::ControlCenter);
    with.probe
        .slide(&HashMap::from([(1, (480.0, 200.0))]), (0.0, 350.0));
    with.probe.up(1);
    let _center = control_center(&with.probe.session);
    wait_until(
        || with.center_told().last().is_some_and(|told| told == "kept"),
        "the Control Center taken open",
    );
    assert!(home.told().cancelled, "the shell still has the finger");
}

#[test]
fn a_finger_on_a_surface_other_than_home_takes_no_layer_open() {
    let with = WithShell::configured(mobile);
    let mut other = home_touched(&with, zwlr_layer_shell_v1::Layer::Top, (480.0, 400.0));
    other.pull_open(Pulled::Search);
    with.probe
        .slide(&HashMap::from([(1, (480.0, 400.0))]), (0.0, -350.0));
    with.probe.up(1);
    with.probe.session.settle();
    assert!(with.search_told().is_empty(), "{:?}", with.search_told());
    assert!(!other.told().cancelled, "the finger taken from the surface");
}

#[test]
fn over_a_fullscreen_window_a_finger_from_the_top_brings_the_bar_in_first() {
    let with = WithShell::start();
    let session = &with.probe.session;
    let _bar = session.open(Solid::new("bar", BAR).size(300, 32).layered(Layered {
        anchor: Anchor::Top | Anchor::Left | Anchor::Right,
        zone: 32,
        ..Layered::default()
    }));
    session.fullscreen(session.windows()[0].id, Switch::On);
    let bar_shown = || {
        session.settle();
        let [_, red, green, blue] = BAR.to_be_bytes();
        close_to(session.screenshot().pixel(480, 16), [red, green, blue])
    };
    wait_until(|| !bar_shown(), "the bar under the fullscreen window");
    swipe_down(&with.probe);
    wait_until(bar_shown, "the bar brought in");
    assert!(
        !opened_control_center(&with),
        "the Control Center opened with the bar hidden"
    );
    swipe_down(&with.probe);
    with.wait_told("control-center");
    // Let alone, it goes back up.
    wait_until(|| !bar_shown(), "the bar gone back up");
}

#[test]
fn the_bar_brought_in_stays_while_its_menu_is_open() {
    let probe = Probe::start();
    let session = &probe.session;
    let bar = session.open(Solid::new("bar", BAR).size(300, 32).layered(Layered {
        anchor: Anchor::Top | Anchor::Left | Anchor::Right,
        zone: 32,
        popup: true,
        menu: true,
        ..Layered::default()
    }));
    session.fullscreen(session.windows()[0].id, Switch::On);
    let bar_shown = || {
        session.settle();
        let [_, red, green, blue] = BAR.to_be_bytes();
        close_to(session.screenshot().pixel(480, 16), [red, green, blue])
    };
    swipe_down(&probe);
    wait_until(bar_shown, "the bar brought in");
    session.click(18, 16);
    bar.heard()
        .wait_for("the bar's menu", |heard| *heard == Heard::PopupShown);
    std::thread::sleep(Duration::from_secs(4));
    assert!(bar_shown(), "the bar gone up from under its menu");
    session.click(480, 400);
    wait_until(|| !bar_shown(), "the bar gone back up after its menu");
}

#[test]
fn a_finger_up_from_the_bottom_only_brings_the_dock_out() {
    let with = WithShell::start();
    let probe = &with.probe;
    let mark = probe.client.heard().mark();
    rise(probe, 250.0);
    with.wait_told("reveal-dock");
    probe.up(1);
    std::thread::sleep(Duration::from_millis(300));
    probe.session.settle();
    assert!(probe.shows_window(), "the window put aside");
    assert!(!overview_active(&probe.session), "the overview open");
    assert!(probe.touches_since(mark).is_empty(), "the window touched");
}

fn standing_in(config: &mut Config) {
    config.desktop.behaviour.bottom_edge_gestures = true;
}

#[test]
fn standing_in_for_three_fingers_a_finger_let_go_on_its_way_up_goes_home() {
    let with = WithShell::configured(standing_in);
    let probe = &with.probe;
    assert!(probe.shows_window());
    rise(probe, 450.0);
    probe.up(1);
    wait_until(|| !probe.shows_window(), "the window put aside");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!overview_active(&probe.session), "the overview opened");
}

#[test]
fn on_a_mobile_display_a_finger_up_from_the_bottom_brings_no_dock_out() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    rise(probe, 300.0);
    std::thread::sleep(Duration::from_millis(400));
    probe.up(1);
    wait_until(|| overview_active(&probe.session), "the overview open");
    assert!(
        !with.told().iter().any(|told| told == "reveal-dock"),
        "the dock brought out"
    );
}

#[test]
fn on_a_mobile_display_the_switcher_comes_in_once_a_finger_up_from_the_bottom_rests() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    let session = &probe.session;
    let (_green, _) = session.open_window(Solid::new("green", 0x00FF00));
    session.settle();
    let beside = || close_to(session.screenshot().pixel(40, 320), rgb(COLOR));
    rise(probe, 300.0);
    assert!(!beside(), "the card beside came in while the finger moved");
    wait_until(beside, "the card beside come in as the finger rests");
    probe.up(1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(overview_active(session), "the switcher closed");
}

fn felt(session: &Session) -> Vec<String> {
    match session.request(Request::Felt) {
        Response::Felt(felt) => felt,
        other => panic!("felt: {other:?}"),
    }
}

#[test]
fn the_motor_ticks_as_the_switcher_comes_in_under_a_resting_finger() {
    for edges in [true, false] {
        let with = WithShell::configured(|config| {
            mobile(config);
            standing_in(config);
            config.desktop.vibration.edges = edges;
        });
        let probe = &with.probe;
        let session = &probe.session;
        session.request(Request::Fake(Fake::Motor(true)));
        let (_green, _) = session.open_window(Solid::new("green", 0x00FF00));
        session.settle();
        let beside = || close_to(session.screenshot().pixel(40, 320), rgb(COLOR));
        rise(probe, 300.0);
        wait_until(beside, "the card beside come in as the finger rests");
        probe.up(1);
        let expected: &[&str] = if edges { &["edge"] } else { &[] };
        assert_eq!(felt(session), expected, "with ticks for gestures {edges}");
    }
}

#[test]
fn on_a_mobile_display_a_finger_stopping_a_moment_on_its_way_up_opens_the_switcher() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    rise(probe, 300.0);
    std::thread::sleep(Duration::from_millis(150));
    probe.up(1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(overview_active(&probe.session), "no switcher");
}

#[test]
fn on_a_mobile_display_a_finger_far_up_goes_home_though_it_rests() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    let session = &probe.session;
    session.request(Request::Fake(Fake::Motor(true)));
    let (_green, _) = session.open_window(Solid::new("green", 0x00FF00));
    session.settle();
    let beside = || close_to(session.screenshot().pixel(40, 320), rgb(COLOR));
    rise(probe, 450.0);
    std::thread::sleep(Duration::from_millis(400));
    assert!(!beside(), "the card beside came in");
    probe.up(1);
    wait_until(|| !probe.shows_window(), "the app gone home");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!overview_active(session), "the switcher open");
    assert_eq!(felt(session), [] as [&str; 0], "the motor ticked");
}

#[test]
fn on_a_mobile_display_a_flick_read_late_goes_home() {
    const REPORTS: u32 = 6;
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    let session = &probe.session;
    session.request(Request::Fake(Fake::Motor(true)));
    let late = |report: u32| Duration::from_millis(8) * (REPORTS - report);
    let down = TouchAction::Down {
        finger: 1,
        x: 480.0,
        y: BOTTOM,
    };
    let mut reports = vec![Request::LateTouch(down, late(0))];
    reports.extend((1..=REPORTS).map(|report| {
        let y = BOTTOM - 40.0 * f64::from(report);
        Request::LateTouch(
            TouchAction::Move {
                finger: 1,
                x: 480.0,
                y,
            },
            late(report),
        )
    }));
    reports.push(Request::Touch(TouchAction::Up { finger: 1 }));
    // Asked behind a screenshot, they wait while it is drawn, and are read
    // together after it.
    let busy = session.ask(Request::Screenshot(meridian::control::Shot::Screen));
    let answers: Vec<_> = reports
        .into_iter()
        .map(|report| session.ask(report))
        .collect();
    busy.recv().expect("the screenshot");
    for answer in answers {
        let answer = answer.recv().expect("an answer");
        assert!(!matches!(answer, Response::Error(_)), "{answer:?}");
    }
    wait_until(|| !probe.shows_window(), "the app gone home");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!overview_active(session), "the switcher open");
    assert_eq!(felt(session), [] as [&str; 0], "the switcher came in");
}

fn window_area(session: &Session) -> usize {
    let [_, red, green, blue] = COLOR.to_be_bytes();
    let shot = session.screenshot();
    let (width, height) = session.size;
    (0..height)
        .step_by(4)
        .flat_map(|y| (0..width).step_by(4).map(move |x| (x, y)))
        .filter(|&(x, y)| close_to(shot.pixel(x, y), [red, green, blue]))
        .count()
}

#[test]
fn on_a_mobile_display_an_app_flung_home_shrinks_on_from_under_the_finger() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.2;
    });
    let probe = &with.probe;
    rise(probe, 450.0);
    std::thread::sleep(Duration::from_millis(100));
    let held = window_area(&probe.session);
    assert!(held > 0, "the app not shown under the finger");
    probe.up(1);
    let mut areas = Vec::new();
    for _ in 0..30 {
        areas.push(window_area(&probe.session));
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        areas.iter().all(|&area| area <= held + held / 20),
        "grew from {held} under the finger: {areas:?}"
    );
}

fn window_bottom(session: &Session) -> Option<i32> {
    let [_, red, green, blue] = COLOR.to_be_bytes();
    let shot = session.screenshot();
    let (width, height) = session.size;
    (0..height).rev().step_by(2).find(|&y| {
        (0..width)
            .step_by(4)
            .filter(|&x| close_to(shot.pixel(x, y), [red, green, blue]))
            .count()
            > 16
    })
}

fn window_width(session: &Session) -> usize {
    let [_, red, green, blue] = COLOR.to_be_bytes();
    let shot = session.screenshot();
    let (width, height) = session.size;
    (0..height)
        .step_by(4)
        .map(|y| {
            (0..width)
                .filter(|&x| close_to(shot.pixel(x, y), [red, green, blue]))
                .count()
        })
        .max()
        .unwrap_or(0)
}

#[test]
fn on_a_mobile_display_an_app_taken_up_from_the_bottom_stays_under_the_finger() {
    let session = Session::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (_app, _) = session.open_window(Solid::new("probe", COLOR));
    session.settle();
    let (_, height) = session.size;
    assert_eq!(
        window_bottom(&session),
        Some(height - 1),
        "the app fills the display"
    );
    let touch = |action| session.request(Request::Touch(action));
    let to = |y| {
        touch(TouchAction::Move {
            finger: 1,
            x: 480.0,
            y,
        });
        std::thread::sleep(Duration::from_millis(10));
    };
    touch(TouchAction::Down {
        finger: 1,
        x: 480.0,
        y: BOTTOM,
    });
    // The first step decides that it is a swipe: from there on, the app
    // goes as far as the finger does.
    let decided = BOTTOM - 16.0;
    to(decided);
    let mut at = decided;
    let mut checked = Vec::new();
    for rise in [30.0, 40.0, 30.0, 100.0] {
        for _ in 0..5 {
            at -= rise / 5.0;
            to(at);
        }
        std::thread::sleep(Duration::from_millis(60));
        let bottom = window_bottom(&session).expect("the app shown");
        let expected = f64::from(height - 1) - (decided - at);
        checked.push((decided - at, bottom, window_width(&session)));
        assert!(
            (f64::from(bottom) - expected).abs() <= 6.0,
            "{} up: the bottom at {bottom}, not {expected}: {checked:?}",
            decided - at
        );
    }
    let widths: Vec<usize> = checked.iter().map(|&(.., width)| width).collect();
    assert!(
        widths.windows(2).all(|pair| pair[1] < pair[0]),
        "stopped shrinking: {checked:?}"
    );
    touch(TouchAction::Up { finger: 1 });
}

#[test]
fn on_a_mobile_display_an_app_flung_home_goes_on_with_the_finger() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.2;
    });
    let probe = &with.probe;
    rise(probe, 300.0);
    probe.up(1);
    let bottoms: Vec<i32> = (0..12)
        .map_while(|_| window_bottom(&probe.session))
        .collect();
    let first = bottoms
        .first()
        .copied()
        .expect("the app shown as it was let go");
    assert!(
        bottoms.iter().any(|&bottom| bottom < first),
        "stopped where it was let go: {bottoms:?}"
    );
}

#[test]
fn on_a_mobile_display_home_comes_forward_as_an_app_flung_home_shrinks() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.2;
        config.desktop.glass = false;
    });
    let probe = &with.probe;
    let session = &probe.session;
    let beside = (10, session.size.1 / 2);
    rise(probe, 450.0);
    std::thread::sleep(Duration::from_millis(100));
    probe.up(1);
    let let_go = session.screenshot().pixel(beside.0, beside.1);
    session.settle();
    let bare = session.screenshot().pixel(beside.0, beside.1);
    assert!(
        let_go
            .iter()
            .zip(bare)
            .all(|(&shown, bare)| shown + 12 < bare),
        "home came forward at once: {let_go:?} beside {bare:?}"
    );
}

#[test]
fn on_a_mobile_display_a_finger_flung_up_from_the_bottom_goes_home() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    rise(probe, 450.0);
    probe.up(1);
    wait_until(|| !probe.shows_window(), "the app gone home");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!overview_active(&probe.session), "the switcher open");
}

#[test]
fn on_a_mobile_display_the_second_finger_from_the_bottom_leaves_a_fullscreen_app() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    let id = probe.session.windows()[0].id;
    probe.session.fullscreen(id, Switch::On);
    probe.session.settle();
    let mark = probe.client.heard().mark();
    rise(probe, 450.0);
    probe.up(1);
    probe.session.settle();
    assert!(
        matches!(
            probe.touches_since(mark).first(),
            Some(Touching::Down { .. })
        ),
        "the app not touched"
    );
    assert!(probe.shows_window(), "the app gone");
    rise(probe, 450.0);
    probe.up(1);
    wait_until(|| !probe.shows_window(), "the app gone home");
}

#[test]
fn on_a_mobile_display_a_fullscreen_app_has_its_bottom_edge_again_a_while_after() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    let id = probe.session.windows()[0].id;
    probe.session.fullscreen(id, Switch::On);
    probe.session.settle();
    probe.down(1, (480.0, BOTTOM));
    probe.up(1);
    std::thread::sleep(Duration::from_millis(3200));
    let mark = probe.client.heard().mark();
    rise(probe, 450.0);
    probe.up(1);
    probe.session.settle();
    assert!(
        matches!(
            probe.touches_since(mark).first(),
            Some(Touching::Down { .. })
        ),
        "the app not touched"
    );
    assert!(probe.shows_window(), "the app gone");
}

#[test]
fn on_a_mobile_display_a_finger_up_from_the_bottom_over_the_switcher_goes_home() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    probe.session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_active(&probe.session), "the switcher open");
    probe.session.settle();
    rise(probe, 450.0);
    probe.up(1);
    wait_until(|| !overview_active(&probe.session), "the switcher closed");
    wait_until(|| !probe.shows_window(), "the app gone home");
    assert!(
        !with.told().iter().any(|told| told == "apps-pull"),
        "the apps taken open"
    );
}

#[test]
fn on_a_mobile_display_an_app_under_the_bar_is_round_at_the_top_of_its_card() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    probe.session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_active(&probe.session), "the switcher open");
    probe.session.settle();
    let shot = probe.session.screenshot();
    let [_, red, green, blue] = COLOR.to_be_bytes();
    let app = |x: i32, y: i32| close_to(shot.pixel(x, y), [red, green, blue]);
    let top = (0..640).find(|&y| app(480, y)).expect("the card");
    let bottom = (top..640)
        .take_while(|&y| app(480, y))
        .last()
        .expect("the card");
    let left = (0..960).find(|&x| app(x, 320)).expect("the card");
    let right = (left..960)
        .take_while(|&x| app(x, 320))
        .last()
        .expect("the card");
    for (x, y) in [
        (left + 2, top + 2),
        (right - 2, top + 2),
        (left + 2, bottom - 2),
        (right - 2, bottom - 2),
    ] {
        assert!(!app(x, y), "square at {x}, {y}");
    }
    // Nor does it cast a shadow of its own corners round the card's: none
    // along its edges, as round the corners.
    let behind = shot.pixel(20, 20);
    for (x, y) in [(480, top - 2), (left - 2, 320)] {
        assert!(close_to(shot.pixel(x, y), behind), "a shadow at {x}, {y}");
    }
}

#[test]
fn on_a_mobile_display_a_finger_resting_on_its_way_up_from_home_opens_the_switcher() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    probe.session.request(Request::Home);
    wait_until(|| !probe.shows_window(), "home");
    rise(probe, 300.0);
    std::thread::sleep(Duration::from_millis(500));
    probe.up(1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(overview_active(&probe.session), "no switcher");
    probe.session.settle();
    let [_, red, green, blue] = COLOR.to_be_bytes();
    let middle = probe.session.screenshot().pixel(480, 320);
    assert!(
        close_to(middle, [red, green, blue]),
        "the app not in its card"
    );
    probe.down(1, (480.0, 320.0));
    probe.up(1);
    wait_until(|| !overview_active(&probe.session), "the app chosen");
    probe.session.settle();
    assert!(probe.shows_window(), "the app not back");
}

#[test]
fn on_a_mobile_display_a_finger_up_from_home_shows_no_app_until_it_rests() {
    let with = WithShell::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    let probe = &with.probe;
    probe.session.request(Request::Home);
    wait_until(|| !probe.shows_window(), "home");
    probe.session.settle();
    let home = probe.session.screenshot().pixel(20, 20);
    rise(probe, 100.0);
    assert!(!probe.shows_window(), "the app on the way up");
    let shown = probe.session.screenshot().pixel(20, 20);
    assert!(
        shown.iter().zip(home).all(|(shown, home)| *shown <= home) && !close_to(shown, home),
        "home not receding with the finger: {shown:?}, {home:?}"
    );
    probe.slide(
        &HashMap::from([(1, (480.0, BOTTOM - 100.0))]),
        (0.0, -160.0),
    );
    probe.up(1);
    std::thread::sleep(Duration::from_millis(300));
    probe.session.settle();
    assert!(!overview_active(&probe.session), "the switcher open");
    assert!(!probe.shows_window(), "the app back");

    // Rested, the switcher opens; closed with no card chosen, home stays.
    rise(probe, 100.0);
    std::thread::sleep(Duration::from_millis(500));
    probe.up(1);
    wait_until(|| overview_active(&probe.session), "the switcher open");
    probe.session.settle();
    probe.session.key("Escape", KeyAction::Tap);
    wait_until(|| !overview_active(&probe.session), "the switcher closed");
    probe.session.settle();
    assert!(!probe.shows_window(), "the app back with no card chosen");
}

#[test]
fn on_a_mobile_display_a_finger_up_from_the_bottom_closes_a_menu_on_its_way() {
    let session = Session::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (client, window) = session.open_window(Solid::new("app", COLOR).with_menu());
    session.settle();
    let (x, y) = window.center();
    session.click(x, y);
    client
        .heard()
        .wait_for("the menu", |heard| *heard == Heard::PopupShown);
    let touch = |action| session.request(Request::Touch(action));
    touch(TouchAction::Down {
        finger: 1,
        x: 480.0,
        y: BOTTOM,
    });
    for step in 1..=8 {
        touch(TouchAction::Move {
            finger: 1,
            x: 480.0,
            y: BOTTOM - 40.0 * f64::from(step),
        });
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(500));
    touch(TouchAction::Up { finger: 1 });
    client.heard().wait_for("the menu dismissed", |heard| {
        *heard == Heard::PopupDismissed
    });
    wait_until(|| overview_active(&session), "the switcher open");
}

#[test]
fn on_a_mobile_display_with_no_app_a_finger_up_from_the_bottom_opens_a_switcher_saying_so() {
    let session = Session::configured(|config| {
        mobile(config);
        standing_in(config);
    });
    session.request(Request::Fake(Fake::Touchscreen(true)));
    session.settle();
    let touch = |action| session.request(Request::Touch(action));
    touch(TouchAction::Down {
        finger: 1,
        x: 480.0,
        y: BOTTOM,
    });
    for step in 1..=8 {
        touch(TouchAction::Move {
            finger: 1,
            x: 480.0,
            y: BOTTOM - 40.0 * f64::from(step),
        });
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(500));
    touch(TouchAction::Up { finger: 1 });
    std::thread::sleep(Duration::from_millis(300));
    assert!(overview_active(&session), "no switcher");
    session.settle();
    let (width, height) = session.size;
    let shot = session.screenshot();
    let inked = (height / 2 - 20..height / 2 + 20)
        .flat_map(|y| (width / 2 - 150..width / 2 + 150).map(move |x| (x, y)))
        .filter(|&(x, y)| shot.pixel(x, y).iter().all(|&channel| channel > 0xE0))
        .count();
    assert!(inked > 30, "nothing written in the middle: {inked} pixels");
}

#[test]
fn on_a_mobile_display_a_finger_up_from_the_bottom_edge_alone_brings_no_dock_out() {
    let with = WithShell::configured(mobile);
    let probe = &with.probe;
    rise(probe, 250.0);
    std::thread::sleep(Duration::from_millis(300));
    probe.up(1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !with.told().iter().any(|told| told == "reveal-dock"),
        "the dock brought out"
    );
}

#[test]
fn standing_in_for_three_fingers_a_finger_up_past_the_dock_opens_the_overview() {
    let with = WithShell::configured(standing_in);
    let probe = &with.probe;
    rise(probe, 450.0);
    with.wait_told("reveal-dock");
    std::thread::sleep(Duration::from_millis(150));
    probe.up(1);
    wait_until(|| overview_active(&probe.session), "the overview open");
}

#[test]
fn standing_in_for_three_fingers_a_short_finger_up_still_only_brings_the_dock_out() {
    let with = WithShell::configured(standing_in);
    let probe = &with.probe;
    rise(probe, 60.0);
    probe.up(1);
    with.wait_told("reveal-dock");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!overview_active(&probe.session), "the overview open");
}

#[test]
fn standing_in_for_three_fingers_a_finger_along_the_bottom_goes_to_the_next_workspace() {
    let probe = Probe::configured(|config| {
        standing_in(config);
        config.desktop.workspaces = WorkspaceCount::Fixed(2);
    });
    probe.down(1, (600.0, BOTTOM));
    probe.slide(&HashMap::from([(1, (600.0, BOTTOM))]), (-500.0, 0.0));
    std::thread::sleep(Duration::from_millis(150));
    probe.up(1);
    wait_until(
        || workspaces(&probe.session) == (2, 2),
        "the second workspace shown",
    );
}

#[test]
fn without_standing_in_a_finger_along_the_bottom_stays_on_its_workspace() {
    let probe = Probe::configured(|config| config.desktop.workspaces = WorkspaceCount::Fixed(2));
    probe.down(1, (300.0, BOTTOM));
    probe.slide(&HashMap::from([(1, (300.0, BOTTOM))]), (200.0, 0.0));
    probe.up(1);
    probe.session.settle();
    assert_eq!(workspaces(&probe.session), (2, 1), "the workspace changed");
}

fn dark(session: &Session) -> bool {
    session.outputs().iter().all(|output| !output.powered)
}

fn darkened(handheld: bool, double_tap_to_wake: bool) -> Probe {
    let probe = Probe::configured(|config| {
        config.desktop.behaviour.handheld = handheld;
        config.desktop.behaviour.double_tap_to_wake = double_tap_to_wake;
    });
    probe.session.request(Request::OutputPower {
        output: None,
        on: false,
    });
    wait_until(|| dark(&probe.session), "the screen dark");
    probe
}

fn tap(probe: &Probe, at: (f64, f64)) {
    probe.down(1, at);
    probe.up(1);
}

#[test]
fn two_taps_on_a_handheld_s_dark_screen_light_it_and_reach_no_app() {
    let probe = darkened(true, true);
    let mark = probe.client.heard().mark();
    tap(&probe, probe.at(50, 50));
    probe.session.settle();
    assert!(dark(&probe.session), "one tap lit the screen");
    tap(&probe, probe.at(60, 55));
    wait_until(|| !dark(&probe.session), "the screen lit");
    assert_eq!(probe.touches_since(mark), [], "the taps reached the app");
}

#[test]
fn taps_apart_or_with_double_tap_off_leave_a_handheld_s_screen_dark() {
    let probe = darkened(true, true);
    tap(&probe, probe.at(20, 20));
    tap(&probe, probe.at(300, 250));
    probe.session.settle();
    assert!(dark(&probe.session), "taps far apart lit the screen");

    let probe = darkened(true, false);
    tap(&probe, probe.at(50, 50));
    tap(&probe, probe.at(50, 50));
    probe.session.settle();
    assert!(
        dark(&probe.session),
        "a double tap lit it with the switch off"
    );
}

fn power(probe: &Probe, on: bool) {
    probe
        .session
        .request(Request::OutputPower { output: None, on });
    wait_until(|| dark(&probe.session) != on, "the screen lit or dark");
}

#[test]
fn a_finger_never_lifted_from_an_edge_as_the_screen_went_dark_holds_nothing_after() {
    let probe = Probe::configured(|config| config.desktop.behaviour.handheld = true);
    probe.down(1, (480.0, 2.0));
    probe.slide(&HashMap::from([(1, (480.0, 2.0))]), (0.0, 150.0));
    power(&probe, false);
    power(&probe, true);
    let mark = probe.client.heard().mark();
    probe.down(2, probe.at(50, 50));
    probe.up(2);
    probe.session.settle();
    assert!(
        matches!(
            probe.touches_since(mark).first(),
            Some(Touching::Down { .. })
        ),
        "the finger after reached nothing"
    );
}

#[test]
fn a_finger_never_lifted_from_the_dark_screen_keeps_no_double_tap_from_lighting_it() {
    let probe = darkened(true, true);
    probe.down(3, probe.at(200, 200));
    power(&probe, true);
    power(&probe, false);
    tap(&probe, probe.at(50, 50));
    tap(&probe, probe.at(55, 50));
    wait_until(|| !dark(&probe.session), "the screen lit");
}

#[test]
fn a_finger_lights_a_computer_s_dark_screen() {
    let probe = darkened(false, false);
    tap(&probe, probe.at(50, 50));
    wait_until(|| !dark(&probe.session), "the screen lit");
}

#[test]
fn the_sound_s_keys_leave_a_dark_screen_dark() {
    let probe = darkened(false, false);
    for key in [
        "XF86AudioRaiseVolume",
        "XF86AudioLowerVolume",
        "XF86AudioMute",
    ] {
        probe.session.key(key, KeyAction::Tap);
    }
    probe.session.settle();
    assert!(dark(&probe.session), "lit by a key for the sound");
    probe.session.key("a", KeyAction::Tap);
    wait_until(|| !dark(&probe.session), "the screen lit");
}

#[test]
fn a_touchscreen_s_wake_up_key_follows_double_tap_to_wake() {
    let probe = darkened(true, false);
    probe.session.key("XF86WakeUp", KeyAction::Tap);
    probe.session.settle();
    assert!(dark(&probe.session), "lit with the switch off");

    let probe = darkened(true, true);
    probe.session.key("XF86WakeUp", KeyAction::Tap);
    wait_until(|| !dark(&probe.session), "the screen lit");
}

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const SENSORS_XML: &str = r#"<node><interface name="net.hadess.SensorProxy">
  <method name="ClaimProximity"/>
  <method name="ReleaseProximity"/>
  <property name="HasProximity" type="b" access="read"/>
  <property name="ProximityNear" type="b" access="read"/>
</interface></node>"#;

struct WithSensors {
    probe: Probe,
    sensors: meridian_testing::Service,
    _bus: support::bus::Bus,
    _directory: tempfile::TempDir,
}

impl WithSensors {
    fn start(near: bool) -> Self {
        Self::reading_in(near, Duration::ZERO)
    }

    fn reading_in(near: bool, reads: Duration) -> Self {
        let directory = tempfile::tempdir().expect("a directory for the bus");
        let bus = support::bus::Bus::start(directory.path());
        let sensors = meridian_testing::Service::builder(SENSORS)
            .object_with_properties(
                SENSORS_PATH,
                SENSORS_XML,
                &[
                    ("HasProximity", true.to_variant()),
                    ("ProximityNear", near.to_variant()),
                ],
                move |call, _| {
                    if call.method == "ClaimProximity" {
                        std::thread::sleep(reads);
                    }
                    Ok(None)
                },
            )
            .start(&bus.address);
        let address = bus.address.clone();
        let probe = Probe::configured(|config| {
            config
                .environment
                .push(("DBUS_SYSTEM_BUS_ADDRESS".into(), address.into()));
            config.desktop.behaviour.handheld = true;
            config.desktop.behaviour.double_tap_to_wake = true;
        });
        Self {
            probe,
            sensors,
            _bus: bus,
            _directory: directory,
        }
    }

    fn calls(&self, method: &str) -> usize {
        self.sensors.calls_to(method).len()
    }

    fn darken(&self) {
        self.probe.session.request(Request::OutputPower {
            output: None,
            on: false,
        });
        wait_until(|| dark(&self.probe.session), "the screen dark");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(self.calls("ClaimProximity"), 0, "claimed while dark");
    }

    fn read(&self, times: usize) {
        wait_until(
            || self.calls("ClaimProximity") == times && self.calls("ReleaseProximity") == times,
            "the proximity sensor read and let go of",
        );
        std::thread::sleep(Duration::from_millis(100));
        self.probe.session.settle();
    }
}

#[test]
fn something_near_a_handheld_s_dark_screen_keeps_double_taps_from_lighting_it() {
    let with = WithSensors::start(true);
    let probe = &with.probe;
    probe.session.settle();
    assert_eq!(with.calls("ClaimProximity"), 0, "claimed while lit");
    with.darken();
    tap(probe, probe.at(50, 50));
    tap(probe, probe.at(50, 50));
    with.read(1);
    assert!(
        dark(&probe.session),
        "a double tap lit it with something near"
    );
    probe.session.key("XF86WakeUp", KeyAction::Tap);
    with.read(2);
    assert!(
        dark(&probe.session),
        "the wake-up key lit it with something near"
    );

    with.sensors
        .properties(SENSORS_PATH)
        .set("ProximityNear", false.to_variant());
    tap(probe, probe.at(50, 50));
    tap(probe, probe.at(50, 50));
    wait_until(|| !dark(&probe.session), "the screen lit by a double tap");
    with.read(3);
}

#[test]
fn a_handheld_s_dark_screen_with_nothing_near_lights_to_its_wake_up_key() {
    let with = WithSensors::start(false);
    with.darken();
    with.probe.session.key("XF86WakeUp", KeyAction::Tap);
    wait_until(|| !dark(&with.probe.session), "the screen lit");
    with.read(1);
}

#[test]
fn a_proximity_sensor_slow_to_read_lets_a_double_tap_light_the_screen() {
    let with = WithSensors::reading_in(true, Duration::from_secs(2));
    let probe = &with.probe;
    with.darken();
    tap(probe, probe.at(50, 50));
    tap(probe, probe.at(50, 50));
    wait_until(|| !dark(&probe.session), "the screen lit");
    with.read(1);
}

/// Three fingers on the touchpad up by `rise`, lifted after a moment so
/// that they let go slowly.
fn three_up(session: &Session, rise: f64) {
    let swipe = |action| session.request(Request::Pointer(action));
    swipe(PointerAction::SwipeBegin { fingers: 3 });
    swipe(PointerAction::SwipeBy { dx: 0.0, dy: -20.0 });
    swipe(PointerAction::SwipeBy {
        dx: 0.0,
        dy: 20.0 - rise,
    });
    std::thread::sleep(Duration::from_millis(150));
    swipe(PointerAction::SwipeEnd { cancelled: false });
}

#[test]
fn three_fingers_up_in_the_overview_take_the_apps_open() {
    let with = WithShell::start();
    let session = &with.probe.session;
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_active(session), "the overview open");
    three_up(session, 220.0);
    let _apps = layer_shown(session, "apps", zwlr_layer_shell_v1::Layer::Overlay);
    wait_until(
        || with.apps_told().last().is_some_and(|told| told == "kept"),
        "the apps kept open",
    );
    let told = with.apps_told();
    assert!(told[0].starts_with("open "), "{told:?}");
    assert_eq!(told.len(), 2, "{told:?}");
    wait_until(|| !overview_active(session), "the overview closed under it");
}

#[test]
fn three_fingers_lifted_early_let_the_apps_go_back() {
    let with = WithShell::start();
    let session = &with.probe.session;
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_active(session), "the overview open");
    three_up(session, 60.0);
    wait_until(
        || with.apps_told().last().is_some_and(|told| told == "shut"),
        "the apps gone back",
    );
    assert!(overview_active(session), "the overview closed");
}

#[test]
fn on_a_mobile_display_an_app_started_from_an_icon_opens_out_of_it() {
    const LAUNCHED: u32 = 0x30a050;
    let with = WithShell::configured(slowed);
    let probe = &with.probe;
    let session = &probe.session;
    let shot = session.screenshot();
    let mut launcher = Painted::over_all(
        session.connect(),
        "launcher",
        zwlr_layer_shell_v1::Layer::Top,
    );
    let root = NodeId(std::num::NonZeroU32::new(1).expect("not zero"));
    launcher.edit(&[
        Edit::Size {
            width: shot.width,
            height: shot.height,
        },
        Edit::Node {
            id: root,
            node: NodeData::Group(Group::default()),
        },
        Edit::Root(Some(root)),
    ]);
    session.settle();
    probe.down(1, (60.0, 60.0));
    wait_until(
        || launcher.told().touched.is_some(),
        "the finger down on the icon",
    );
    probe.up(1);
    let token = launcher.launch_from((40.0, 40.0, 40.0, 40.0));
    launcher.destroy_surface();
    session.settle();
    let _app = session.open(Solid::new("launched", LAUNCHED).started_with(&token));
    session.wait_window("launched");
    let far = (session.size.0 - 40, session.size.1 / 2);
    let first = session.screenshot();
    assert!(
        !close_to(first.pixel(far.0, far.1), rgb(LAUNCHED)),
        "the window filled the display at once"
    );
    wait_until(
        || close_to(session.screenshot().pixel(far.0, far.1), rgb(LAUNCHED)),
        "the window grown to fill the display",
    );
}

fn launch_token(with: &WithShell, icon: (f64, f64, f64, f64), app_id: &str) -> String {
    let token = launch_token_now(with, icon, app_id);
    with.probe.session.settle();
    token
}

fn launch_token_now(with: &WithShell, icon: (f64, f64, f64, f64), app_id: &str) -> String {
    let session = &with.probe.session;
    let shot = session.screenshot();
    let mut launcher = Painted::over_all(
        session.connect(),
        "launcher",
        zwlr_layer_shell_v1::Layer::Top,
    );
    let root = NodeId(std::num::NonZeroU32::new(1).expect("not zero"));
    launcher.edit(&[
        Edit::Size {
            width: shot.width,
            height: shot.height,
        },
        Edit::Node {
            id: root,
            node: NodeData::Group(Group::default()),
        },
        Edit::Root(Some(root)),
    ]);
    session.settle();
    with.probe
        .down(1, (icon.0 + icon.2 / 2.0, icon.1 + icon.3 / 2.0));
    wait_until(
        || launcher.told().touched.is_some(),
        "the finger down on the icon",
    );
    with.probe.up(1);
    let token = launcher.launch_app_from(icon, Some(app_id));
    launcher.destroy_surface();
    token
}

#[test]
fn on_a_mobile_display_an_app_that_quits_shrinks_back_into_its_icon() {
    const LAUNCHED: u32 = 0x30a050;
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    let far = (session.size.0 - 20, 20);
    let before = session.screenshot().pixel(far.0, far.1);
    let token = launch_token(&with, (40.0, 400.0, 40.0, 40.0), "launched");
    let app = session.open(Solid::new("launched", LAUNCHED).started_with(&token));
    session.wait_window("launched");
    wait_until(
        || close_to(session.screenshot().pixel(far.0, far.1), rgb(LAUNCHED)),
        "the window grown to fill the display",
    );
    app.kill();
    let mut shrinking = false;
    let home = settled_after(session, far, |image| {
        let (corner, icon) = (image.pixel(far.0, far.1), image.pixel(60, 420));
        shrinking |= !close_to(corner, rgb(LAUNCHED)) && close_to(icon, rgb(LAUNCHED));
    });
    assert!(shrinking, "the window faded where it was");
    assert!(!close_to(home, before), "the app before it came up");
}

#[test]
fn on_a_mobile_display_an_app_sent_home_shrinks_back_into_its_icon() {
    const LAUNCHED: u32 = 0x30a050;
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    let token = launch_token(&with, (40.0, 400.0, 40.0, 40.0), "launched");
    let _app = session.open(Solid::new("launched", LAUNCHED).started_with(&token));
    session.wait_window("launched");
    let corner = (20, 60);
    wait_until(
        || {
            close_to(
                session.screenshot().pixel(corner.0, corner.1),
                rgb(LAUNCHED),
            )
        },
        "the window grown to fill the display",
    );
    assert_eq!(session.request(Request::Home), Response::Done);
    let mut shrinking = false;
    settled_after(session, corner, |image| {
        let (top, icon) = (image.pixel(corner.0, corner.1), image.pixel(60, 420));
        shrinking |= !close_to(top, rgb(LAUNCHED)) && close_to(icon, rgb(LAUNCHED));
    });
    assert!(shrinking, "the window went off the edge");
}

#[test]
fn on_a_mobile_display_an_app_brought_back_from_home_grows_out_of_its_icon() {
    const LAUNCHED: u32 = 0x30a050;
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    let icon = (40.0, 400.0, 40.0, 40.0);
    let token = launch_token(&with, icon, "launched");
    let app = session.open(
        Solid::new("launched", LAUNCHED)
            .started_with(&token)
            .with_input(),
    );
    session.wait_window("launched");
    let corner = (20, 60);
    wait_until(
        || {
            close_to(
                session.screenshot().pixel(corner.0, corner.1),
                rgb(LAUNCHED),
            )
        },
        "the window grown to fill the display",
    );
    assert_eq!(session.request(Request::Home), Response::Done);
    settled_after(session, corner, |_| {});
    // Started under another name, its card is the style's color, and the
    // window can be told from it.
    let again = launch_token(&with, icon, "again");
    solid::activate(&app, &again);
    // Below the icon, clear of the card's own icon on its way to the middle.
    let below = (300, 520);
    let green = |pixel: [u8; 3]| {
        i32::from(pixel[1]) - i32::midpoint(i32::from(pixel[0]), i32::from(pixel[2]))
    };
    let mut from_the_edge = false;
    wait_until(
        || {
            let image = session.screenshot();
            let (edge, near) = (
                image.pixel(corner.0, corner.1),
                image.pixel(below.0, below.1),
            );
            from_the_edge |= green(edge) > green(near) + 24;
            close_to(edge, rgb(LAUNCHED)) && close_to(near, rgb(LAUNCHED))
        },
        "the window back",
    );
    assert!(!from_the_edge, "the window came in from the edge");
}

fn settled_after(
    session: &Session,
    at: (i32, i32),
    mut seen: impl FnMut(&meridian::control::Image),
) -> [u8; 3] {
    let mut last = Vec::new();
    wait_until(
        || {
            let image = session.screenshot();
            seen(&image);
            last.push(image.pixel(at.0, at.1));
            let count = last.len();
            count > 3
                && last[count - 3..]
                    .iter()
                    .all(|pixel| *pixel == last[count - 1])
                && !close_to(last[count - 1], rgb(0x30a050))
        },
        "the display settled",
    );
    last[last.len() - 1]
}

#[test]
fn on_a_mobile_display_home_darkens_behind_an_app_going_back_into_its_icon() {
    const LAUNCHED: u32 = 0x30a050;
    let with = WithShell::configured(|config| {
        slowed(config);
        config.desktop.glass = false;
    });
    let session = &with.probe.session;
    let far = (session.size.0 - 20, session.size.1 / 2);
    let token = launch_token(&with, (40.0, 400.0, 40.0, 40.0), "launched");
    let app = session.open(Solid::new("launched", LAUNCHED).started_with(&token));
    session.wait_window("launched");
    wait_until(
        || close_to(session.screenshot().pixel(far.0, far.1), rgb(LAUNCHED)),
        "the window grown to fill the display",
    );
    app.kill();
    let mut seen = Vec::new();
    let bare = settled_after(session, far, |image| seen.push(image.pixel(far.0, far.1)));
    let darker = |pixel: &[u8; 3]| {
        pixel
            .iter()
            .zip(bare)
            .all(|(&shown, bare)| shown + 12 < bare)
    };
    assert!(
        seen.iter()
            .any(|shown| darker(shown) && !close_to(*shown, rgb(LAUNCHED))),
        "home never darkened: {seen:?} beside {bare:?}"
    );
}

#[test]
fn on_a_mobile_display_a_launch_fills_the_display_with_a_card_until_its_app_ends() {
    let with = WithShell::configured(|config| {
        mobile(config);
        config.desktop.animations.enabled = true;
    });
    let session = &with.probe.session;
    let far = (session.size.0 - 20, session.size.1 - 20);
    let before = session.screenshot().pixel(far.0, far.1);
    let token = launch_token(&with, (40.0, 400.0, 40.0, 40.0), "org.example.Launched");
    // Ended, it goes well before its token would run out.
    let asked = std::time::Instant::now();
    wait_until(
        || !close_to(session.screenshot().pixel(far.0, far.1), before),
        "the card grown to the display's corner",
    );
    let card = session.screenshot().pixel(far.0, far.1);
    let corner = session.screenshot().pixel(20, 20);
    assert!(close_to(corner, card), "{corner:?} beside {card:?}");
    session.request(Request::LaunchEnded(token));
    wait_until(
        || close_to(session.screenshot().pixel(far.0, far.1), before),
        "the card gone back into its icon",
    );
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "{:?}",
        asked.elapsed()
    );
}

#[test]
fn on_a_mobile_display_a_finger_up_from_the_bottom_sends_a_launch_home() {
    const LAUNCHED: u32 = 0x30a050;
    let with = WithShell::configured(|config| {
        slowed(config);
        standing_in(config);
    });
    let session = &with.probe.session;
    let far = (session.size.0 - 20, 20);
    let before = session.screenshot().pixel(far.0, far.1);
    let token = launch_token_now(&with, (40.0, 400.0, 40.0, 40.0), "launched");
    std::thread::sleep(Duration::from_millis(200));
    rise(&with.probe, 300.0);
    with.probe.up(1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!overview_active(session), "the switcher opened");
    wait_until(
        || close_to(session.screenshot().pixel(far.0, far.1), before),
        "the card back into its icon",
    );
    let _app = session.open(Solid::new("launched", LAUNCHED).started_with(&token));
    session.wait_window("launched");
    session.settle();
    assert!(
        !close_to(session.screenshot().pixel(far.0, far.1), rgb(LAUNCHED)),
        "the app came up: {:?}",
        session.windows()
    );
    assert!(
        !session
            .windows()
            .iter()
            .any(|window| window.app_id == "launched" && window.focused),
        "the app took the keyboard"
    );
}

#[test]
fn on_a_mobile_display_a_launched_window_fades_in_over_its_card() {
    launched_window_fades_in_over_its_card(true);
}

#[test]
fn on_a_mobile_display_a_window_of_a_launched_app_fades_in_over_its_card_without_the_token() {
    launched_window_fades_in_over_its_card(false);
}

fn launched_window_fades_in_over_its_card(with_token: bool) {
    const LAUNCHED: u32 = 0x30a050;
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    let far = (session.size.0 - 20, session.size.1 - 20);
    let before = session.screenshot().pixel(far.0, far.1);
    let token = launch_token(&with, (40.0, 400.0, 40.0, 40.0), "launched");
    wait_until(
        || !close_to(session.screenshot().pixel(far.0, far.1), before),
        "the card grown to the display's corner",
    );
    let app = Solid::new("launched", LAUNCHED);
    let _app = session.open(if with_token {
        app.started_with(&token)
    } else {
        app
    });
    session.wait_window("launched");
    // Fading in whole, it shows as much at the far corner as at the bottom
    // middle, nearer its icon, at every frame.
    let middle = (session.size.0 / 2, session.size.1 - 20);
    let mut between = false;
    wait_until(
        || {
            let image = session.screenshot();
            let (shown, nearer) = (image.pixel(far.0, far.1), image.pixel(middle.0, middle.1));
            assert!(close_to(shown, nearer), "{shown:?} far, {nearer:?} nearer");
            between |= !close_to(shown, rgb(LAUNCHED)) && !close_to(shown, before);
            close_to(shown, rgb(LAUNCHED))
        },
        "the window in over the card",
    );
    assert!(between, "the window was in at once");
}

/// A window opening while its launch's card still grows takes the card's
/// motion over: it goes on growing as the card did, never slowing to start
/// again, so the card never shows out from under it.
#[test]
fn on_a_mobile_display_a_window_opening_mid_launch_grows_on_as_its_card_did() {
    const LAUNCHED: u32 = 0x30a050;
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    // Through the icon, so inside the card all along, and clear of the
    // probe's window.
    let row = 580;
    let token = launch_token_now(&with, (40.0, 560.0, 40.0, 40.0), "launched");
    std::thread::sleep(Duration::from_millis(300));
    let _app = session.open(Solid::new("launched", LAUNCHED).started_with(&token));
    session.wait_window("launched");
    let across = session.size.0;
    let green = |pixel: [u8; 3]| {
        i32::from(pixel[1]) - i32::midpoint(i32::from(pixel[0]), i32::from(pixel[2]))
    };
    let mut seen = Vec::new();
    for _ in 0..30 {
        let image = session.screenshot();
        // Home, beyond the card while it has yet to reach the edge.
        let home = image.pixel(across - 1, row);
        let (mut window, mut card) = (0, 0);
        for x in 0..across {
            let pixel = image.pixel(x, row);
            if green(pixel) > 24 {
                window += 1;
            } else if !close_to(pixel, home) {
                card += 1;
            }
        }
        seen.push((window, card));
        if window > across / 2 {
            break;
        }
    }
    let shown: Vec<_> = seen.iter().filter(|&&(window, _)| window > 20).collect();
    assert!(!shown.is_empty(), "the window never showed: {seen:?}");
    assert!(
        shown.iter().all(|&&(_, card)| card <= 8),
        "the card showed out from under the window: {seen:?}"
    );
}

#[test]
fn on_a_mobile_display_an_app_grows_from_its_icon_with_its_colour_above_it() {
    const LAUNCHED: u32 = 0x30a050;
    const ROOM: i32 = 40;
    let with = WithShell::configured(slowed);
    let session = &with.probe.session;
    let _bar = session.open(Solid::new("bar", BAR).size(10, 40).layered(Layered {
        anchor: Anchor::Top,
        zone: ROOM,
        ..Layered::default()
    }));
    let shot = session.screenshot();
    let mut launcher = Painted::over_all(
        session.connect(),
        "launcher",
        zwlr_layer_shell_v1::Layer::Top,
    );
    let root = NodeId(std::num::NonZeroU32::new(1).expect("not zero"));
    launcher.edit(&[
        Edit::Size {
            width: shot.width,
            height: shot.height,
        },
        Edit::Node {
            id: root,
            node: NodeData::Group(Group::default()),
        },
        Edit::Root(Some(root)),
    ]);
    session.settle();
    with.probe.down(1, (60.0, 60.0));
    wait_until(
        || launcher.told().touched.is_some(),
        "the finger down on the icon",
    );
    with.probe.up(1);
    let token = launcher.launch_from((40.0, 400.0, 40.0, 40.0));
    launcher.destroy_surface();
    session.settle();
    let _app = session.open(Solid::new("launched", LAUNCHED).started_with(&token));
    session.wait_window("launched");
    let (wide, high) = (
        i32::try_from(shot.width).expect("a width"),
        i32::try_from(shot.height).expect("a height"),
    );
    let mut grown = 0;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < until {
        let image = session.screenshot();
        let filled: Vec<(i32, i32)> = (0..high)
            .step_by(2)
            .flat_map(|y| (0..wide).step_by(2).map(move |x| (x, y)))
            .filter(|&(x, y)| close_to(image.pixel(x, y), rgb(LAUNCHED)))
            .collect();
        let extent = |of: fn(&(i32, i32)) -> i32| {
            let along = filled.iter().map(of);
            along.clone().max().unwrap_or(0) - along.min().unwrap_or(0)
        };
        let (across, down) = (extent(|at| at.0), extent(|at| at.1));
        if across >= wide - 4 {
            break;
        }
        if across > wide * 3 / 10 {
            grown += 1;
            let shaped = across * high / wide;
            assert!(
                (down - shaped).abs() <= 6,
                "{across}x{down} filled, not the display's shape ({shaped} down)"
            );
        }
    }
    assert!(grown > 2, "too few frames of the window growing: {grown}");
}
