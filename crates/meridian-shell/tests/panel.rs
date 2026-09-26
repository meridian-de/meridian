//! The shell's top bar in a session of its own, with a stand-in logind on
//! a system bus of the session's own; its menus' actions are run over
//! D-Bus, as the shell exports them.

use std::fs;

use glib::variant::ToVariant;
use meridian_testing::{Client, Image, KeyAction, Service, Session, Window, WindowId, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const ALPHA: &str = "org.example.Alpha";
const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const SESSION_PATH: &str = "/org/freedesktop/login1/session/c1";
const MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
  <method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="Suspend"><arg type="b" direction="in"/></method>
  <method name="Reboot"><arg type="b" direction="in"/></method>
  <method name="PowerOff"><arg type="b" direction="in"/></method>
</interface></node>"#;
const CARD: [u8; 3] = [0x36, 0x36, 0x3A];
const SESSION_XML: &str = r#"<node><interface name="org.freedesktop.login1.Session">
  <method name="Lock"/>
</interface></node>"#;

struct Panel {
    session: Session,
    logind: Service,
    _shell: Client,
}

impl Panel {
    fn start() -> Self {
        Self::start_with(&[])
    }

    fn start_with(settings: &[(&str, &str, &str)]) -> Self {
        let session = settings
            .iter()
            .fold(
                Session::builder()
                    .system_bus()
                    // The clock as wide whatever the day, so the rest stays
                    // put.
                    .setting("org/gnome/desktop/interface", "clock-show-date", "false"),
                |builder, &(path, key, value)| builder.setting(path, key, value),
            )
            .start();
        let applications = session.directory().join("data/applications");
        fs::create_dir_all(&applications).expect("the applications directory");
        fs::write(
            applications.join(format!("{ALPHA}.desktop")),
            format!(
                "[Desktop Entry]\nType=Application\nName=Alpha\nExec=sh -c \"echo >> {}\"\n",
                session.directory().join("alpha.launched").display()
            ),
        )
        .expect("the app installed");
        let logind = Service::builder(LOGIND)
            .object(MANAGER_PATH, MANAGER_XML, |call| {
                Ok((call.method == "GetSession").then(|| {
                    (glib::variant::ObjectPath::try_from(SESSION_PATH).expect("a path"),)
                        .to_variant()
                }))
            })
            .object(SESSION_PATH, SESSION_XML, |_| Ok(None))
            .start(session.system_bus().address());
        let shell = session.client(session.command(SHELL));
        let panel = Self {
            session,
            logind,
            _shell: shell,
        };
        wait_until("the panel to take room", || panel.usable_top() > 0);
        let bus = panel.session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        panel.session.compositor().settle();
        panel
    }

    fn usable_top(&self) -> i32 {
        self.session.compositor().outputs()[0].usable.y
    }

    fn screenshot(&self) -> Image {
        self.session.compositor().screenshot()
    }

    fn activate(&self, action: &str) {
        let parameters: Vec<glib::Variant> = Vec::new();
        self.session
            .session_bus()
            .connect()
            .call_sync(
                Some("org.meridian.Shell"),
                "/org/meridian/Shell",
                "org.gtk.Actions",
                "Activate",
                Some(
                    &(
                        action,
                        parameters,
                        std::collections::HashMap::<String, glib::Variant>::new(),
                    )
                        .to_variant(),
                ),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the action run");
    }

    fn open(&self, app_id: &str, count: usize) -> (Vec<Window>, Vec<WindowId>) {
        let compositor = self.session.compositor();
        let windows = (0..count)
            .map(|_| Window::open(compositor, app_id))
            .collect();
        let mut ids = Vec::new();
        wait_until(&format!("{count} {app_id} windows"), || {
            ids = compositor
                .windows()
                .into_iter()
                .filter(|window| window.app_id == app_id)
                .map(|window| window.id)
                .collect();
            ids.len() == count
        });
        (windows, ids)
    }

    fn answer(&self, action: &str, key: &str) {
        let compositor = self.session.compositor();
        let before = compositor.windows().len();
        self.activate(action);
        wait_until("the question", || compositor.windows().len() > before);
        compositor.settle();
        compositor.key(key, KeyAction::Tap);
    }

    #[track_caller]
    fn wait_called(&self, method: &str) {
        wait_until(&format!("logind to be asked to {method}"), || {
            !self.logind.calls_to(method).is_empty()
        });
    }

    fn dots(&self) -> Vec<(i32, i32)> {
        let image = self.screenshot();
        let y = self.usable_top() / 2;
        let mut runs: Vec<(i32, i32)> = Vec::new();
        for x in 0..160 {
            let light = image
                .pixel(x, y)
                .iter()
                .map(|&channel| u32::from(channel))
                .sum::<u32>()
                > 3 * 90;
            match runs.last_mut() {
                Some(run) if light && run.1 == x => run.1 = x + 1,
                _ if light => runs.push((x, x + 1)),
                _ => {}
            }
        }
        runs
    }

    fn on_card(image: &Image, x: i32, y: i32) -> bool {
        image
            .pixel(x, y)
            .iter()
            .zip(CARD)
            .all(|(&shown, card)| shown.abs_diff(card) <= 8)
    }

    fn card_top(&self, x: i32) -> Option<i32> {
        let image = self.screenshot();
        (self.usable_top()..i32::try_from(image.height).expect("a height"))
            .find(|&y| Self::on_card(&image, x, y))
    }

    fn card_ends(&self, y: i32) -> (i32, i32) {
        let image = self.screenshot();
        let on_card: Vec<i32> = (0..i32::try_from(image.width).expect("a width"))
            .filter(|&x| Self::on_card(&image, x, y))
            .collect();
        (on_card[0], on_card[on_card.len() - 1])
    }
}

fn length((start, end): (i32, i32)) -> i32 {
    end - start
}

#[test]
fn windows_fill_the_room_below_it() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    let (_big, ids) = panel.open("big", 1);
    compositor.maximize(ids[0], true);
    compositor.settle();
    assert_eq!(compositor.window(ids[0]).y, panel.usable_top());
}

#[test]
fn quit_closes_every_window_of_the_focused_app() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    let (_stray, _) = panel.open("stray", 1);
    let (_alpha, alpha) = panel.open(ALPHA, 2);
    compositor.focus(alpha[0]);
    compositor.settle();
    panel.activate("quit-app");
    wait_until("only the other app's window to stay", || {
        compositor
            .windows()
            .iter()
            .map(|window| window.app_id.as_str())
            .eq(["stray"])
    });
}

#[test]
fn new_window_starts_the_focused_app_again() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    let (_alpha, alpha) = panel.open(ALPHA, 1);
    compositor.focus(alpha[0]);
    compositor.settle();
    panel.activate("new-window");
    let launched = panel.session.directory().join("alpha.launched");
    wait_until("the app to start again", || launched.exists());
}

#[test]
fn lock_and_suspend_are_asked_of_logind() {
    let panel = Panel::start();
    panel.activate("lock");
    panel.wait_called("Lock");
    panel.activate("suspend");
    panel.wait_called("Suspend");
    let suspend = panel.logind.calls_to("Suspend");
    assert_eq!(suspend[0].parameters.get::<(bool,)>(), Some((true,)));
}

#[test]
fn restart_asks_first() {
    let panel = Panel::start();
    panel.answer("restart", "Escape");
    panel.session.compositor().settle();
    assert!(panel.logind.calls_to("Reboot").is_empty());
    panel.answer("restart", "Return");
    panel.wait_called("Reboot");
}

#[test]
fn log_out_ends_the_session() {
    let panel = Panel::start();
    panel.answer("log-out", "Return");
    wait_until("meridian to quit", || panel.session.compositor().stopped());
}

#[test]
fn the_shown_workspace_has_the_long_dot() {
    let panel = Panel::start();
    let (_first, _) = panel.open("first", 1);
    wait_until("a second workspace on the bar", || panel.dots().len() >= 2);
    let dots = panel.dots();
    assert!(
        length(dots[0]) > length(dots[1]),
        "the shown workspace's dot is not long: {dots:?}"
    );
    panel.session.compositor().show_workspace(2);
    wait_until("the second dot to grow", || {
        let dots = panel.dots();
        length(dots[1]) > length(dots[0])
    });
}

#[test]
fn the_workspace_dots_open_the_overview() {
    let panel = Panel::start();
    wait_until("workspaces on the bar", || !panel.dots().is_empty());
    let first = panel.dots()[0];
    panel
        .session
        .compositor()
        .click(first.0.midpoint(first.1), panel.usable_top() / 2);
    wait_until("the overview to open", || {
        panel.session.compositor().overview_shown()
    });
}

#[test]
fn a_floating_bar_keeps_windows_as_far_below_as_it_floats() {
    let panel = Panel::start();
    let solid = panel.usable_top();
    let mut command = panel.session.command("gsettings");
    command.args(["set", "org.meridian.panel", "style", "floating"]);
    assert!(command.status().expect("gsettings runs").success());
    wait_until("the bar to float", || panel.usable_top() != solid);
    panel.session.compositor().settle();
    let image = panel.screenshot();
    // Across the left island, past its round end.
    let island: Vec<i32> = (0..panel.usable_top())
        .filter(|&y| image.pixel(40, y).iter().all(|&channel| channel > 235))
        .collect();
    let (top, bottom) = (island[0], island[island.len() - 1]);
    assert_eq!(panel.usable_top() - bottom - 1, top);
}

#[test]
fn the_bar_is_black_or_follows_the_style() {
    let panel = Panel::start();
    let (x, y) = (
        panel.session.compositor().outputs()[0].width / 3,
        panel.usable_top() / 2,
    );
    assert_eq!(panel.screenshot().pixel(x, y), [0, 0, 0]);
    let mut command = panel.session.command("gsettings");
    command.args(["set", "org.meridian.panel", "style", "scheme"]);
    assert!(command.status().expect("gsettings runs").success());
    wait_until("the bar to follow the style", || {
        panel
            .screenshot()
            .pixel(x, y)
            .iter()
            .map(|&channel| u32::from(channel))
            .sum::<u32>()
            > 3 * 200
    });
}

#[test]
fn the_calendar_hangs_under_the_clock_as_far_down_as_the_control_center() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let (clock, control_center) = ((width / 2, 16), (width - 30, 16));
    // Clear of the Control Center's rounded corners.
    let under = width - 120;
    compositor.click(control_center.0, control_center.1);
    wait_until("the Control Center to open", || {
        panel.card_top(under).is_some()
    });
    compositor.settle();
    let top = panel.card_top(under);
    // The first click only closes the Control Center.
    compositor.click(clock.0, clock.1);
    wait_until("the Control Center to close", || {
        panel.card_top(under).is_none()
    });
    compositor.click(clock.0, clock.1);
    wait_until("the calendar to open", || panel.card_top(clock.0).is_some());
    compositor.settle();
    assert_eq!(panel.card_top(clock.0), top);
    let (left, right) = panel.card_ends(top.expect("a top") + 60);
    assert!(
        (left + right - width).abs() <= 2,
        "the calendar runs from {left} to {right}"
    );
}

#[test]
fn the_calendar_fades_out_as_it_closes() {
    let panel = Panel::start_with(&[("org/gnome/desktop/interface", "enable-animations", "true")]);
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let clock = (width / 2, 16);
    let backdrop = panel.screenshot().pixel(clock.0, 500);
    compositor.click(clock.0, clock.1);
    wait_until("the calendar to open", || panel.card_top(clock.0).is_some());
    // Past the way in.
    std::thread::sleep(std::time::Duration::from_millis(400));
    compositor.settle();
    let inside = (clock.0, panel.card_top(clock.0).expect("a card") + 8);
    let card = panel.screenshot().pixel(inside.0, inside.1);
    compositor.click(100, 500);
    let far = |pixel: [u8; 3], from: [u8; 3]| {
        pixel
            .iter()
            .zip(from)
            .any(|(&channel, from)| channel.abs_diff(from) > 16)
    };
    let mut between = false;
    wait_until("the calendar to go", || {
        let pixel = panel.screenshot().pixel(inside.0, inside.1);
        between |= far(pixel, card) && far(pixel, backdrop);
        !far(pixel, backdrop)
    });
    assert!(between, "the calendar went at once");
}
