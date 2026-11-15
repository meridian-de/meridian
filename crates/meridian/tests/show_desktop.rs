use crate::support;
use std::time::Duration;

use meridian::{
    control::{KeyAction, Request, Response, Switch, WindowInfo, WorkspaceTarget},
    settings::Animations,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity},
};

use support::{
    BACKGROUND, Heard, Session, Solid, close_to,
    heard::Pointing,
    solid::{Layered, Running},
    wait_until,
};

const RED: [u8; 3] = [0xC0, 0x30, 0x30];
const GREEN: [u8; 3] = [0x30, 0xA0, 0x40];

struct Desktop {
    session: Session,
    _clients: Vec<Running>,
    red: WindowInfo,
    green: WindowInfo,
}

impl Desktop {
    fn start() -> Self {
        Self::configured(|_| {})
    }

    fn configured(configure: impl FnOnce(&mut meridian::config::Config)) -> Self {
        Self::with(Session::configured(configure))
    }

    fn with(session: Session) -> Self {
        let (red_client, red) =
            session.open_window(Solid::new("red", 0xC0_3030).size(300, 200).with_input());
        session.move_window(red.id, 60, 100);
        let (green_client, green) =
            session.open_window(Solid::new("green", 0x30_A040).size(300, 200).with_input());
        session.move_window(green.id, 500, 300);
        session.settle();
        Self {
            red: session.window(red.id),
            green: session.window(green.id),
            session,
            _clients: vec![red_client, green_client],
        }
    }

    fn inside(window: &WindowInfo) -> (i32, i32) {
        (window.x + window.width / 2, window.y + window.height / 2)
    }

    fn shows(&self, window: &WindowInfo, color: [u8; 3]) -> bool {
        let (x, y) = Self::inside(window);
        close_to(self.session.screenshot().pixel(x, y), color)
    }

    fn shortcut(&self) {
        self.session.chord(&["Super_L", "d"]);
    }

    #[track_caller]
    fn wait_aside(&self) {
        wait_until(
            || self.shows(&self.red, BACKGROUND) && self.shows(&self.green, BACKGROUND),
            "the windows aside",
        );
    }

    #[track_caller]
    fn wait_aside_over(&self, wallpaper: u32) {
        let [_, r, g, b] = wallpaper.to_be_bytes();
        wait_until(
            || self.shows(&self.red, [r, g, b]) && self.shows(&self.green, [r, g, b]),
            "the windows aside, the desktop showing",
        );
    }

    #[track_caller]
    fn wait_back(&self) {
        wait_until(
            || self.shows(&self.red, RED) && self.shows(&self.green, GREEN),
            "the windows back",
        );
    }
}

#[test]
fn the_shortcut_moves_the_windows_aside_and_back() {
    let desktop = Desktop::start();
    desktop.shortcut();
    desktop.wait_aside();
    let windows = desktop.session.windows();
    assert_eq!(windows.len(), 2);
    assert!(
        windows.iter().all(|window| !window.minimized),
        "asides are not minimized"
    );
    assert!(windows.iter().all(|window| !window.focused));
    desktop.shortcut();
    desktop.wait_back();
    assert!(
        desktop.session.window(desktop.green.id).focused,
        "the window in use before has the focus again"
    );
}

#[test]
fn a_window_that_opens_brings_the_others_back() {
    let desktop = Desktop::start();
    desktop.shortcut();
    desktop.wait_aside();
    let (_client, opened) = desktop
        .session
        .open_window(Solid::new("blue", 0x30_60C0).size(200, 150));
    desktop.wait_back();
    assert!(desktop.session.window(opened.id).focused);
}

#[test]
fn a_window_focused_brings_the_others_back() {
    let desktop = Desktop::start();
    desktop.shortcut();
    desktop.wait_aside();
    desktop.session.focus(desktop.red.id);
    desktop.wait_back();
    assert!(desktop.session.window(desktop.red.id).focused);
}

#[test]
fn the_overview_brings_the_windows_back_to_spread_them() {
    let desktop = Desktop::start();
    desktop.shortcut();
    desktop.wait_aside();
    desktop.session.key("Super_L", KeyAction::Tap);
    wait_until(
        || {
            matches!(
                desktop.session.request(Request::Overview(None)),
                Response::Overview { active: true, ref places, .. } if places.len() == 2
            )
        },
        "both windows in the overview",
    );
}

#[test]
fn a_window_minimized_before_stays_minimized_after() {
    let desktop = Desktop::start();
    desktop
        .session
        .request(Request::Minimize(desktop.red.id, Switch::On));
    desktop.session.settle();
    desktop.shortcut();
    desktop.wait_aside();
    desktop.shortcut();
    wait_until(|| desktop.shows(&desktop.green, GREEN), "green back");
    assert!(desktop.session.window(desktop.red.id).minimized);
    assert!(desktop.shows(&desktop.red, BACKGROUND));
}

fn slow(reduced: bool) -> impl FnOnce(&mut meridian::config::Config) {
    move |config| {
        config.desktop.animations = Animations {
            enabled: true,
            reduced,
            speed: 0.1,
            ..Animations::default()
        };
    }
}

#[test]
fn the_windows_slide_off_their_display_with_animations() {
    let desktop = Desktop::configured(slow(false));
    let (x, y) = Desktop::inside(&desktop.red);
    desktop.shortcut();
    wait_until(
        || !close_to(desktop.session.screenshot().pixel(x, y), RED),
        "the window leaving its place",
    );
    // Not faded, and gone up where nothing was: the top edge of the display
    // is the nearest of the two it is near.
    let shot = desktop.session.screenshot();
    assert!(
        close_to(shot.pixel(x, desktop.red.y - 10), RED),
        "not moving up: {:02x?}",
        shot.pixel(x, desktop.red.y - 10)
    );
    wait_until(
        || {
            close_to(
                desktop.session.screenshot().pixel(x, desktop.red.y - 10),
                BACKGROUND,
            )
        },
        "the window gone",
    );
}

#[test]
fn with_reduced_motion_the_windows_fade_where_they_are() {
    let desktop = Desktop::configured(slow(true));
    let (x, y) = Desktop::inside(&desktop.red);
    desktop.shortcut();
    std::thread::sleep(Duration::from_millis(800));
    let shot = desktop.session.screenshot();
    let color = shot.pixel(x, y);
    assert!(
        !close_to(color, RED) && !close_to(color, BACKGROUND),
        "not half way: {color:02x?}"
    );
    // Nothing moved: what is above the window is what it always was.
    assert!(close_to(shot.pixel(x, desktop.red.y - 20), BACKGROUND));
}

fn desktop_surface(session: &Session, layer: Layer, keyboard: KeyboardInteractivity) -> Running {
    let surface = session.open(Solid::new("desktop", 0x3B4C66).hearing_pointer().layered(
        Layered {
            layer,
            anchor: Anchor::all(),
            keyboard,
            ..Layered::default()
        },
    ));
    surface
        .heard()
        .wait_for("the desktop drawn", |heard| *heard == Heard::Drawn);
    session.settle();
    surface
}

#[test]
fn the_desktop_surface_takes_the_keyboard_when_the_windows_are_aside() {
    for layer in [Layer::Bottom, Layer::Background] {
        let session = Session::start();
        let desktop = desktop_surface(&session, layer, KeyboardInteractivity::OnDemand);
        let desktop_windows = Desktop::with(session);
        desktop_windows.shortcut();
        desktop_windows.wait_aside_over(0x3B4C66);
        let mark = desktop.heard().mark();
        desktop_windows.session.type_text("q");
        desktop.heard().wait_since(
            mark,
            &format!("q typed on the {layer:?} surface"),
            |heard| *heard == Heard::Text("q".to_owned()),
        );
    }
}

#[test]
fn a_press_on_the_desktop_surface_gives_it_the_keyboard_and_the_pointer() {
    let session = Session::start();
    let desktop = desktop_surface(&session, Layer::Bottom, KeyboardInteractivity::OnDemand);
    let windows = Desktop::with(session);
    // Between the windows, on the desktop.
    windows.session.click(450, 60);
    desktop
        .heard()
        .wait_for("the press on the desktop", |heard| {
            matches!(
                heard,
                Heard::Pointer(Pointing::Button { pressed: true, .. })
            )
        });
    let mark = desktop.heard().mark();
    windows.session.type_text("w");
    desktop
        .heard()
        .wait_since(mark, "w typed on the desktop", |heard| {
            *heard == Heard::Text("w".to_owned())
        });
}

#[test]
fn changing_workspace_ends_it_and_the_next_press_hides_the_windows_there() {
    let desktop = Desktop::start();
    let session = &desktop.session;
    // Green goes to the second workspace; red stays on the first.
    session.request(Request::MoveToWorkspace {
        window: desktop.green.id,
        workspace: WorkspaceTarget::Number(2),
    });
    session.request(Request::Workspaces(Some(1)));
    session.settle();
    wait_until(|| desktop.shows(&desktop.red, RED), "red on the first");
    desktop.shortcut();
    wait_until(|| desktop.shows(&desktop.red, BACKGROUND), "red aside");

    session.request(Request::Workspaces(Some(2)));
    session.settle();
    wait_until(
        || desktop.shows(&desktop.green, GREEN),
        "green on the second",
    );
    // Not the windows of the first, unseen, that come back first.
    desktop.shortcut();
    wait_until(|| desktop.shows(&desktop.green, BACKGROUND), "green aside");

    session.request(Request::Workspaces(Some(1)));
    session.settle();
    wait_until(|| desktop.shows(&desktop.red, RED), "red back on the first");
    session.request(Request::Workspaces(Some(2)));
    session.settle();
    wait_until(
        || desktop.shows(&desktop.green, GREEN),
        "green back on the second",
    );
}

#[test]
fn changing_to_a_workspace_with_no_window_ends_it_too() {
    let desktop = Desktop::start();
    let session = &desktop.session;
    desktop.shortcut();
    desktop.wait_aside();
    // The second workspace is empty, so no focus goes to a window there.
    session.request(Request::Workspaces(Some(2)));
    session.settle();
    session.request(Request::Workspaces(Some(1)));
    session.settle();
    desktop.wait_back();
}
