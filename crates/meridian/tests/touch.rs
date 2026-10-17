mod support;

use std::{collections::HashMap, time::Duration};

use meridian::{
    Config,
    control::{Fake, Request, Response, Switch, TouchAction},
    settings::{TabletSetting, WorkspaceCount},
};

use support::{
    BACKGROUND, Heard, SIZE, Session, Solid, close_to,
    heard::{Pointing, Touching},
    solid::Running,
    wait_until,
};

const WIDTH: i32 = 400;
const HEIGHT: i32 = 300;
const COLOR: u32 = 0x3584E4;
const BTN_SIDE: u32 = 0x113;
const KEY_ESC: u32 = 1;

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

    fn tablet(&self) {
        self.session
            .change_settings(|desktop| desktop.behaviour.tablet_mode = TabletSetting::On);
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
const RIGHT: f64 = 955.0;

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
fn an_app_taking_no_touch_hears_a_finger_as_the_pointer() {
    let probe = Probe::with(Session::start(), Solid::new("probe", COLOR).touchless());
    let mark = probe.client.heard().mark();
    probe.down(1, probe.at(20, 30));
    probe.up(1);
    let heard = probe.heard_since(mark);
    assert!(
        heard.iter().any(|heard| matches!(
            heard,
            Heard::Pointer(Pointing::Button { pressed: true, .. })
        )),
        "no press: {heard:?}"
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
fn outside_tablet_mode_the_sides_are_the_window_s() {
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
fn a_finger_up_from_the_bottom_let_go_on_its_way_goes_home_in_tablet_mode_or_not() {
    let probe = Probe::start();
    rise(&probe, 250.0);
    probe.up(1);
    wait_until(|| probe.shows(BACKGROUND), "the window aside");
}

#[test]
fn over_a_fullscreen_window_a_finger_up_from_the_bottom_shows_a_handle_first() {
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
    let [_, red, green, blue] = COLOR.to_be_bytes();
    let handle = probe.session.screenshot().pixel(480, BOTTOM as i32 - 5);
    assert!(!close_to(handle, [red, green, blue]), "no handle");
    assert!(probe.shows_window(), "the window put aside");

    rise(&probe, 250.0);
    probe.up(1);
    wait_until(|| probe.shows(BACKGROUND), "the window aside");
}

#[test]
fn a_short_finger_up_from_the_bottom_shows_the_dock_and_leaves_the_window() {
    let with = WithShell::start();
    let probe = &with.probe;
    rise(probe, 60.0);
    wait_until(
        || with.risen().is_some_and(|rise| (rise - 60.0).abs() < 1.0),
        "the dock risen with the finger",
    );
    assert!(
        !with.told().iter().any(|told| told == "reveal-dock"),
        "the dock sent out before the finger let go"
    );
    probe.up(1);
    with.wait_told("reveal-dock");
    std::thread::sleep(Duration::from_millis(300));
    probe.session.settle();
    assert!(probe.shows_window(), "the window put aside");
    assert!(!overview_active(&probe.session), "the overview open");
}

#[test]
fn a_finger_up_from_the_bottom_held_still_opens_the_overview() {
    let probe = Probe::start();
    rise(&probe, 250.0);
    wait_until(|| overview_active(&probe.session), "the overview open");
    probe.up(1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(overview_active(&probe.session), "the overview closed");
    assert!(probe.shows_window(), "the window put aside");
}

#[test]
fn the_window_s_picture_shrinks_and_follows_a_finger_up_from_the_bottom() {
    let probe = Probe::start();
    probe.tablet();
    probe.session.settle();
    rise(&probe, 250.0);
    let shot = probe.session.screenshot();
    let [_, red, green, blue] = COLOR.to_be_bytes();
    assert!(
        close_to(shot.pixel(40, 60), BACKGROUND),
        "the corner still covered"
    );
    assert!(
        close_to(shot.pixel(480, BOTTOM as i32 - 270), [red, green, blue]),
        "the window not over the finger"
    );
    probe.up(1);
}

#[test]
fn in_tablet_mode_a_finger_up_from_the_bottom_puts_the_windows_aside() {
    let probe = Probe::start();
    probe.tablet();
    probe.session.settle();
    assert!(probe.shows_window());
    probe.down(1, (480.0, BOTTOM));
    probe.slide(&HashMap::from([(1, (480.0, BOTTOM))]), (0.0, -200.0));
    probe.up(1);
    wait_until(|| probe.shows(BACKGROUND), "the window aside");
}

#[test]
fn in_tablet_mode_a_finger_in_from_a_side_goes_back_in_the_window() {
    let probe = Probe::start();
    probe.tablet();
    let mark = probe.client.heard().mark();
    probe.down(1, (RIGHT, 300.0));
    probe.slide(&HashMap::from([(1, (RIGHT, 300.0))]), (-120.0, 0.0));
    let shot = probe.session.screenshot();
    probe.up(1);
    let heard = probe.heard_since(mark);
    assert!(
        heard.contains(&Heard::Pointer(Pointing::Button {
            button: BTN_SIDE,
            pressed: true
        })),
        "{heard:?}"
    );
    assert!(
        !heard.iter().any(|heard| matches!(heard, Heard::Touch(_))),
        "{heard:?}"
    );
    // The arrow, whole, in from the edge beside the finger.
    let arrow = shot.pixel(SIZE.0 - 36, 300);
    assert!(!close_to(arrow, BACKGROUND), "{arrow:02x?}");
}

#[test]
fn in_tablet_mode_going_back_from_a_dialog_is_escape() {
    let probe = Probe::with(
        Session::start(),
        Solid::new("probe", COLOR).with_child().with_input(),
    );
    probe.session.wait_count(2);
    let dialog = probe
        .session
        .windows()
        .into_iter()
        .max_by_key(|window| window.id);
    probe.session.focus(dialog.expect("the dialog").id);
    probe.tablet();
    probe.session.settle();
    let mark = probe.client.heard().mark();
    probe.down(1, (5.0, 300.0));
    probe.slide(&HashMap::from([(1, (5.0, 300.0))]), (120.0, 0.0));
    probe.up(1);
    let heard = probe.heard_since(mark);
    assert!(
        heard.contains(&Heard::Key {
            code: KEY_ESC,
            pressed: true
        }),
        "{heard:?}"
    );
}

#[test]
fn a_finger_short_of_going_back_goes_nowhere() {
    let probe = Probe::start();
    probe.tablet();
    let mark = probe.client.heard().mark();
    probe.down(1, (RIGHT, 300.0));
    probe.slide(&HashMap::from([(1, (RIGHT, 300.0))]), (-40.0, 0.0));
    probe.up(1);
    let heard = probe.heard_since(mark);
    assert!(
        !heard
            .iter()
            .any(|heard| matches!(heard, Heard::Pointer(Pointing::Button { .. }))),
        "{heard:?}"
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

    fn risen(&self) -> Option<f64> {
        self.shell
            .calls_to("Activate")
            .iter()
            .rev()
            .find_map(|call| {
                let (action, parameters, _) =
                    call.parameters
                        .get::<(String, Vec<glib::Variant>, HashMap<String, glib::Variant>)>()?;
                (action == "dock-risen").then(|| parameters.first()?.get::<f64>())?
            })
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
fn a_finger_down_from_the_top_opens_the_control_center() {
    let with = WithShell::start();
    let probe = &with.probe;
    probe.down(1, (700.0, 5.0));
    probe.slide(&HashMap::from([(1, (700.0, 5.0))]), (0.0, 100.0));
    with.wait_told("control-center");
    probe.up(1);
}

#[test]
fn two_fingers_held_up_from_the_bottom_show_the_dock() {
    let with = WithShell::start();
    let probe = &with.probe;
    let fingers = HashMap::from([(1, (440.0, BOTTOM)), (2, (520.0, BOTTOM))]);
    for (&finger, &at) in &fingers {
        probe.down(finger, at);
    }
    probe.slide(&fingers, (0.0, -60.0));
    with.wait_told("reveal-dock");
    for &finger in fingers.keys() {
        probe.up(finger);
    }
    assert!(probe.shows_window(), "the window put aside");
}
