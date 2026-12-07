//! The shell's top bar in a session of its own, with a stand-in logind on
//! a system bus of the session's own; its menus' actions are run over
//! D-Bus, as the shell exports them.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use glib::variant::{Handle, ToVariant};
use meridian_config::groups::{self, AppletValue, DeviceSettings, DeviceType};
use meridian_testing::{
    Client, Fake, Image, Input, KeyAction, Keys, LayerInfo, OutputInfo, Reply, Service, Session,
    SessionBuilder, Song, Switch, TouchAction, Window, WindowId, wait_until,
};
use meridian_toolkit::{
    Anchor, Component, Context, Display, Layer, LayerOptions, Running, Surface, WidgetInput,
    WidgetLayout, WidgetLook, empty, layer,
};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const ALPHA: &str = "org.example.Alpha";
const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const SESSION_PATH: &str = "/org/freedesktop/login1/session/c1";
const MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
  <method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="Inhibit">
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="h" direction="out"/>
  </method>
  <method name="Suspend"><arg type="b" direction="in"/></method>
  <method name="Hibernate"><arg type="b" direction="in"/></method>
  <method name="Reboot"><arg type="b" direction="in"/></method>
  <method name="PowerOff"><arg type="b" direction="in"/></method>
</interface></node>"#;
const CARD: [u8; 3] = [0x29, 0x31, 0x31];
const SESSION_XML: &str = r#"<node><interface name="org.freedesktop.login1.Session">
  <method name="Lock"/>
</interface></node>"#;
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const TRAY_APP: &str = "org.example.Tray";
const TRAY_ID: &str = "example-tray";
const ITEM_PATH: &str = "/StatusNotifierItem";
const ITEM_XML: &str = r#"<node><interface name="org.kde.StatusNotifierItem">
  <method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
  <method name="ProvideXdgActivationToken"><arg type="s" direction="in"/></method>
  <property name="Id" type="s" access="read"/>
  <property name="Status" type="s" access="read"/>
  <property name="IconPixmap" type="a(iiay)" access="read"/>
  <property name="Menu" type="o" access="read"/>
  <property name="ItemIsMenu" type="b" access="read"/>
</interface></node>"#;
const MENU_PATH: &str = "/Menu";
/// Of a day in the calendar, and as far from the next.
const DAY_WIDTH: i32 = 38;
const CAPSULE_SIDES: i32 = 2;
const ICON_ROOM: i32 = 20;
const DOT_ROOM: i32 = 14;
const TRAY_MENU_WIDTH: i32 = 260;
const MENU_XML: &str = r#"<node><interface name="com.canonical.dbusmenu">
  <method name="AboutToShow">
    <arg type="i" direction="in"/><arg type="b" direction="out"/>
  </method>
  <method name="GetLayout">
    <arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="as" direction="in"/>
    <arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/>
  </method>
  <method name="Event">
    <arg type="i" direction="in"/><arg type="s" direction="in"/>
    <arg type="v" direction="in"/><arg type="u" direction="in"/>
  </method>
</interface></node>"#;

struct Panel {
    session: Session,
    logind: Service,
    shell: Client,
    /// Set, logind refuses to suspend and to power off.
    refusing: Arc<AtomicBool>,
}

impl Panel {
    fn start() -> Self {
        Self::start_in(Self::builder())
    }

    fn with_dots() -> Self {
        Self::start_in(
            Self::builder().config::<groups::Panel>(|panel| panel.layouts = dots_layout()),
        )
    }

    fn builder() -> SessionBuilder {
        Session::builder()
            .system_bus()
            // The clock as wide whatever the day, so the rest stays put;
            // along the whole edge, where these tests measure it.
            .config::<groups::Panel>(|panel| {
                panel.clock_date = false;
                panel.style = groups::EdgeStyle::Scheme;
            })
            .dark()
    }

    fn start_animated(speed: f64) -> Self {
        Self::start_in(Self::builder().animated(speed))
    }

    fn start_in(builder: SessionBuilder) -> Self {
        Self::start_beside(builder, |_| ()).0
    }

    fn start_beside<T>(builder: SessionBuilder, before: impl FnOnce(&Session) -> T) -> (Self, T) {
        let session = builder.start();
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
        let refusing = Arc::new(AtomicBool::new(false));
        let refuses = Arc::clone(&refusing);
        let logind = Service::builder(LOGIND)
            .object_passing_fds(MANAGER_PATH, MANAGER_XML, move |call| {
                Ok(match call.method.as_str() {
                    "Suspend" | "PowerOff" if refuses.load(Ordering::Relaxed) => {
                        return Err((
                            "org.freedesktop.DBus.Error.AccessDenied".to_owned(),
                            "refused".to_owned(),
                        ));
                    }
                    "GetSession" => Reply {
                        value: Some(
                            (glib::variant::ObjectPath::try_from(SESSION_PATH).expect("a path"),)
                                .to_variant(),
                        ),
                        fds: Vec::new(),
                    },
                    "Inhibit" => Reply {
                        value: Some((Handle(0),).to_variant()),
                        fds: vec![UnixStream::pair().expect("a socket pair").0.into()],
                    },
                    _ => Reply::default(),
                })
            })
            .object(SESSION_PATH, SESSION_XML, |_| Ok(None))
            .start(session.system_bus().address());
        let started = before(&session);
        let shell = session.client(session.command(SHELL));
        let panel = Self {
            session,
            logind,
            shell,
            refusing,
        };
        wait_until("the panel to take room", || panel.usable_top() > 0);
        let bus = panel.session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        panel.session.compositor().settle();
        (panel, started)
    }

    fn usable_top(&self) -> i32 {
        self.session.compositor().outputs()[0].usable.y
    }

    fn screenshot(&self) -> Image {
        self.session.compositor().screenshot()
    }

    fn activate(&self, action: &str) {
        self.activate_with(action, Vec::new());
    }

    fn activate_with(&self, action: &str, parameters: Vec<glib::Variant>) {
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
        self.ask(action);
        compositor.key(key, KeyAction::Tap);
    }

    fn ask(&self, action: &str) {
        let compositor = self.session.compositor();
        let (x, y) = (20, self.usable_top() + 20);
        let before = compositor.screenshot().pixel(x, y);
        self.activate(action);
        wait_until("the question", || {
            compositor.screenshot().pixel(x, y) != before
        });
        compositor.settle();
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
        let row: Vec<u32> = (40..200)
            .map(|x| {
                image
                    .pixel(x, y)
                    .iter()
                    .map(|&channel| u32::from(channel))
                    .sum()
            })
            .collect();
        // The bar is the darkest along it, glass or not: dark glass over a
        // light wallpaper is about as light as a faint dot on a dark bar.
        let bar = row.iter().copied().min().unwrap_or(0);
        let mut runs: Vec<(i32, i32)> = Vec::new();
        for (x, &sum) in (40..200).zip(&row) {
            let light = sum > bar + 3 * 60;
            match runs.last_mut() {
                Some(run) if light && run.1 == x => run.1 = x + 1,
                _ if light => runs.push((x, x + 1)),
                _ => {}
            }
        }
        runs
    }

    fn accent_span(&self) -> Option<(i32, i32)> {
        let image = self.screenshot();
        let y = self.usable_top() / 2;
        let mut accent = (40..300).filter(|&x| accented(image.pixel(x, y)));
        let first = accent.next()?;
        let mut end = first + 1;
        for x in accent {
            if x - end > 6 {
                break;
            }
            end = x + 1;
        }
        Some((first, end))
    }

    fn next_dot(&self) -> i32 {
        let (_, end) = self.accent_span().expect("the shown workspace's capsule");
        let dot = self
            .dots()
            .into_iter()
            .find(|&(start, _)| start > end)
            .expect("a dot after the capsule");
        dot.0.midpoint(dot.1)
    }

    fn mark_width(&self, x: i32) -> i32 {
        let image = self.screenshot();
        let y = self.usable_top() / 2;
        let bar = image.pixel(x, 2);
        let drawn = |x: i32| {
            let pixel = image.pixel(x, y);
            (0..3)
                .map(|at| u32::from(pixel[at].abs_diff(bar[at])))
                .sum::<u32>()
                > 40
        };
        if !drawn(x) {
            return 0;
        }
        let left = (0..x).rev().find(|&x| !drawn(x)).unwrap_or(0);
        let right = (x..image.width.cast_signed())
            .find(|&x| !drawn(x))
            .unwrap_or(x);
        right - left - 1
    }

    fn workspace_dots(&self) -> Vec<(i32, i32)> {
        let mut dots = self.dots();
        if let Some(last) = dots.windows(2).position(|pair| pair[1].0 - pair[0].1 > 12) {
            dots.truncate(last + 1);
        }
        dots
    }

    fn on_card(image: &Image, x: i32, y: i32) -> bool {
        image
            .pixel(x, y)
            .iter()
            .zip(CARD)
            .all(|(&shown, card)| shown.abs_diff(card) <= 8)
    }

    fn card_top(&self, x: i32) -> Option<i32> {
        self.card_top_below(x, self.usable_top())
    }

    fn card_top_below(&self, x: i32, start: i32) -> Option<i32> {
        let image = self.screenshot();
        (start..i32::try_from(image.height).expect("a height"))
            .find(|&y| Self::on_card(&image, x, y))
    }

    fn menu_top(&self, x: i32) -> Option<i32> {
        self.card_top(x)
            .filter(|&top| top < self.usable_top() + 100)
    }

    fn card_ends(&self, y: i32) -> (i32, i32) {
        let image = self.screenshot();
        let on_card: Vec<i32> = (0..i32::try_from(image.width).expect("a width"))
            .filter(|&x| Self::on_card(&image, x, y))
            .collect();
        (on_card[0], on_card[on_card.len() - 1])
    }

    fn click_clock(&self) {
        let compositor = self.session.compositor();
        compositor.click(compositor.outputs()[0].width / 2, 16);
        compositor.settle();
    }

    fn calendar_bottom(&self) -> i32 {
        let x = self.session.compositor().outputs()[0].width / 2;
        let mut top = None;
        wait_until("the calendar to open", || {
            top = self.menu_top(x);
            top.is_some()
        });
        let top = top.expect("a top") + 60;
        let (left, _) = self.card_ends(top);
        let image = self.screenshot();
        (top..i32::try_from(image.height).expect("a height"))
            .find(|&y| !Self::on_card(&image, left + 8, y))
            .expect("the card to end")
    }
}

fn tray_app(panel: &Panel, labels: &[&str]) -> Service {
    tray_app_calling_it(panel, TRAY_APP, TRAY_ID, labels)
}

fn tray_app_calling_it(panel: &Panel, name: &str, id: &str, labels: &[&str]) -> Service {
    let entries: Vec<_> = (1..)
        .zip(labels)
        .map(|(id, label)| menu_entry(id, Some(label), &[]))
        .collect();
    tray_app_with_menu(panel, name, id, &entries)
}

fn menu_entry(id: i32, label: Option<&str>, children: &[glib::Variant]) -> glib::Variant {
    let properties = glib::VariantDict::new(None);
    match label {
        Some(label) => properties.insert("label", label),
        None => properties.insert("children-display", "submenu"),
    }
    glib::Variant::tuple_from_iter([id.to_variant(), properties.end(), children.to_variant()])
}

fn tray_app_with_menu(panel: &Panel, name: &str, id: &str, entries: &[glib::Variant]) -> Service {
    let pixels: Vec<u8> = [0xFF, 0xFF, 0, 0].repeat(16 * 16);
    let layout = glib::Variant::tuple_from_iter([1u32.to_variant(), menu_entry(0, None, entries)]);
    let app = Service::builder(name)
        .object_with_properties(
            ITEM_PATH,
            ITEM_XML,
            &[
                ("Id", id.to_variant()),
                ("Status", "Active".to_variant()),
                ("IconPixmap", vec![(16i32, 16i32, pixels)].to_variant()),
                (
                    "Menu",
                    glib::variant::ObjectPath::try_from(MENU_PATH)
                        .expect("a path")
                        .to_variant(),
                ),
                ("ItemIsMenu", false.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .object(MENU_PATH, MENU_XML, move |call| {
            Ok(match call.method.as_str() {
                "AboutToShow" => Some((false,).to_variant()),
                "GetLayout" => Some(layout.clone()),
                _ => None,
            })
        })
        .start(panel.session.session_bus().address());
    let bus = panel.session.session_bus();
    let connection = bus.connect();
    wait_until("the tray on the bus", || {
        bus.has_owner(&connection, WATCHER)
    });
    connection
        .call_sync(
            Some(WATCHER),
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
            Some(&(name,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the icon registered");
    app
}

#[track_caller]
fn assert_menu_width(left: i32, right: i32) {
    // Less the edges' blended pixels.
    let width = right - left + 1;
    assert!(
        width.abs_diff(TRAY_MENU_WIDTH) <= 2,
        "the menu is {width} wide"
    );
}

fn red(pixel: [u8; 3]) -> bool {
    pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60
}

fn green(pixel: [u8; 3]) -> bool {
    pixel[1] > 200 && pixel[0] < 60 && pixel[2] < 60
}

impl Panel {
    fn colored_icon(
        &self,
        rows: std::ops::Range<i32>,
        matches: impl Fn([u8; 3]) -> bool,
    ) -> Option<(i32, i32)> {
        let image = self.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        rows.flat_map(|y| (0..width).map(move |x| (x, y)))
            .find(|&(x, y)| matches(image.pixel(x, y)))
            // Its top left corner, to the middle.
            .map(|(x, y)| (x + 8, y + 8))
    }

    fn red_icon(&self, rows: std::ops::Range<i32>) -> Option<(i32, i32)> {
        self.colored_icon(rows, red)
    }

    fn green_icon(&self, rows: std::ops::Range<i32>) -> Option<(i32, i32)> {
        self.colored_icon(rows, green)
    }

    fn card_lines(&self, x: i32) -> Vec<i32> {
        self.card_lines_below(x, self.usable_top())
    }

    fn card_lines_below(&self, x: i32, start: i32) -> Vec<i32> {
        let image = self.screenshot();
        let top = self.card_top_below(x, start).expect("a card");
        let height = i32::try_from(image.height).expect("a height");
        let bottom = (top..height)
            .rev()
            .find(|&y| Self::on_card(&image, x, y))
            .expect("a bottom");
        // Clear of the rounded corners, where what is behind shows.
        let (left, right) = self.card_ends(i32::midpoint(top, bottom));
        let across = left + 4..=right - 4;
        let mut lines: Vec<(i32, i32)> = Vec::new();
        for y in top + 14..bottom - 14 {
            if across.clone().any(|x| Self::lit(&image, x, y)) {
                match lines.last_mut() {
                    Some(line) if line.1 == y => line.1 = y + 1,
                    _ => lines.push((y, y + 1)),
                }
            }
        }
        lines.iter().map(|(start, end)| (start + end) / 2).collect()
    }

    fn card_middle(&self, y: i32) -> i32 {
        let (left, right) = self.card_ends(y);
        i32::midpoint(left, right)
    }

    fn lit(image: &Image, x: i32, y: i32) -> bool {
        image
            .pixel(x, y)
            .iter()
            .map(|&channel| u32::from(channel))
            .sum::<u32>()
            > 3 * 150
    }

    fn hidden_tray_items(&self) -> Vec<String> {
        self.session
            .config()
            .get::<groups::Panel>()
            .hidden_tray_items
    }

    fn change_panel(&self, change: impl FnOnce(&mut groups::Panel)) {
        (self.session.config().update(change)).expect("the panel's settings written");
    }
}

fn dots_layout() -> BTreeMap<String, Vec<(String, String)>> {
    groups::Panel::laid_out(&[
        ("start", "search"),
        ("start", "workspace-dots"),
        ("start", "window"),
        ("center", "clock"),
        ("center", "privacy"),
        ("end", "tray"),
        ("end", "keyboard-layout"),
        ("end", "control-center"),
    ])
}

fn length((start, end): (i32, i32)) -> i32 {
    end - start
}

#[test]
fn windows_fill_the_room_below_it() {
    let panel = Panel::start_in(
        Panel::builder().config::<groups::WindowBorders>(|borders| borders.enabled = false),
    );
    let compositor = panel.session.compositor();
    // Maximized, tiled over what the panel leaves, 8 pixels kept around it.
    let (_big, ids) = panel.open("big", 1);
    compositor.maximize(ids[0], true);
    compositor.settle();
    assert_eq!(compositor.window(ids[0]).y, panel.usable_top() + 8);
}

#[test]
fn floating_it_takes_room_down_to_its_islands() {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Floating)
            .light(),
    );
    let top = panel.usable_top();
    let middle = panel.session.compositor().outputs()[0].width / 2;
    let image = panel.screenshot();
    // The clock's island reaches down to the room left for windows, with
    // the wallpaper below.
    let (island, below) = (image.pixel(middle, top - 2), image.pixel(middle, top + 6));
    let light = |pixel: [u8; 3]| pixel.iter().map(|&channel| i32::from(channel)).sum::<i32>();
    assert!(
        light(island) > light(below) + 30,
        "{island:?} over {below:?}"
    );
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
fn quit_in_the_window_menu_closes_the_app_it_names() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[("start", "window"), ("end", "control-center")]);
    }));
    let compositor = panel.session.compositor();
    let (_stray, stray) = panel.open("stray", 1);
    let (_alpha, alpha) = panel.open(ALPHA, 2);
    compositor.focus(alpha[0]);
    compositor.settle();
    // On its menu, right of its items' labels.
    let x = 116;
    wait_until("the window menu", || {
        compositor.click(30, 16);
        compositor.settle();
        panel.menu_top(x).is_some()
    });
    compositor.focus(stray[0]);
    compositor.settle();
    let top = panel.menu_top(x).expect("the window menu open");
    let image = panel.screenshot();
    let bottom = (top..top + 200)
        .find(|&y| !Panel::on_card(&image, x, y))
        .expect("the menu's bottom");
    // Quit, the last of its items.
    compositor.click(70, bottom - 21);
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

fn power_button_pressed(panel: &Panel) {
    panel.wait_called("Inhibit");
    let inhibit = panel.logind.calls_to("Inhibit");
    let (what, _, _, mode) = inhibit[0]
        .parameters
        .get::<(String, String, String, String)>()
        .expect("what to inhibit");
    assert_eq!(
        (what.as_str(), mode.as_str()),
        ("handle-power-key", "block")
    );
    panel
        .session
        .compositor()
        .key("XF86PowerOff", KeyAction::Tap);
}

#[test]
fn the_power_button_suspends() {
    let panel = Panel::start();
    power_button_pressed(&panel);
    panel.wait_called("Suspend");
    assert!(panel.logind.calls_to("PowerOff").is_empty());
    assert!(panel.logind.calls_to("Hibernate").is_empty());
}

#[test]
fn a_suspend_refused_leaves_the_displays_dark_and_locked() {
    let panel = Panel::start();
    panel.refusing.store(true, Ordering::Relaxed);
    power_button_pressed(&panel);
    panel.wait_called("Suspend");
    wait_until("the displays dark", || {
        panel
            .session
            .compositor()
            .outputs()
            .iter()
            .all(|output| !output.powered)
    });
    panel.wait_called("Lock");
}

#[test]
fn a_suspend_refused_without_the_automatic_lock_only_darkens() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Privacy>(|privacy| {
        privacy.automatic_screen_lock = false;
    }));
    panel.refusing.store(true, Ordering::Relaxed);
    power_button_pressed(&panel);
    wait_until("the displays dark", || {
        panel
            .session
            .compositor()
            .outputs()
            .iter()
            .all(|output| !output.powered)
    });
    assert!(panel.logind.calls_to("Lock").is_empty());
}

#[test]
fn the_power_button_powers_off_when_set_to() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Power>(|power| {
        power.power_button = groups::PowerButton::PowerOff;
    }));
    power_button_pressed(&panel);
    panel.wait_called("PowerOff");
    assert!(panel.logind.calls_to("Suspend").is_empty());
}

fn search_shown(panel: &Panel) -> bool {
    let image = panel.screenshot();
    let width = i32::try_from(image.width).expect("a width");
    let height = i32::try_from(image.height).expect("a height");
    (panel.usable_top()..height / 2).any(|y| Panel::on_card(&image, width / 2 + 200, y))
}

#[test]
fn the_magnifier_first_on_the_bar_opens_search_and_closes_it() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    let magnifier = (20, panel.usable_top() / 2);
    compositor.click(magnifier.0, magnifier.1);
    wait_until("Search to open", || search_shown(&panel));
    compositor.click(magnifier.0, magnifier.1);
    wait_until("Search to close", || !search_shown(&panel));
}

#[test]
fn a_space_keeps_what_comes_after_it_that_far_in() {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[
                    ("start", "space"),
                    ("start", "search"),
                    ("end", "control-center"),
                ]);
            })
            .config::<groups::Panel>(|panel| {
                panel.applet_settings = BTreeMap::from([(
                    "space".to_owned(),
                    BTreeMap::from([("width".to_owned(), AppletValue::Number(100))]),
                )]);
            }),
    );
    let compositor = panel.session.compositor();
    let y = panel.usable_top() / 2;
    compositor.click(118, y);
    wait_until("Search to open from past the Space", || {
        search_shown(&panel)
    });
    compositor.tap("Escape");
    wait_until("Search to close", || !search_shown(&panel));
    let width = compositor.outputs()[0].width;
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.applet_settings = BTreeMap::from([(
                "space".to_owned(),
                BTreeMap::from([
                    ("width".to_owned(), AppletValue::Number(25)),
                    ("unit".to_owned(), AppletValue::Text("percent".to_owned())),
                ]),
            )]);
        })
        .expect("the panel's settings written");
    compositor.settle();
    compositor.click(width / 4 + 18, y);
    wait_until("Search to open past a quarter of the display", || {
        search_shown(&panel)
    });
}

#[test]
fn search_finds_what_the_session_can_be_asked_to_do() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    compositor.chord(&["Super_L", "x"]);
    wait_until("Search to open", || search_shown(&panel));
    compositor.type_text("sleep");
    compositor.settle();
    compositor.key("Return", KeyAction::Tap);
    panel.wait_called("Suspend");
    wait_until("Search to close", || !search_shown(&panel));

    // What closes every window asks first, as from the bar's menu.
    let beside = (20, panel.usable_top() + 20);
    let undimmed = compositor.screenshot().pixel(beside.0, beside.1);
    compositor.chord(&["Super_L", "x"]);
    wait_until("Search to open", || search_shown(&panel));
    compositor.type_text("restart");
    compositor.settle();
    compositor.key("Return", KeyAction::Tap);
    wait_until("the question", || {
        compositor.screenshot().pixel(beside.0, beside.1) != undimmed
    });
    compositor.settle();
    assert!(!search_shown(&panel));
    assert!(panel.logind.calls_to("Reboot").is_empty());
    compositor.key("Return", KeyAction::Tap);
    panel.wait_called("Reboot");
}

#[test]
fn restart_asks_first() {
    let panel = Panel::start();
    panel.ask("restart");
    // Over everything, not a window among the others on the bar and dock.
    assert!(panel.session.compositor().windows().is_empty());
    panel.session.compositor().key("Escape", KeyAction::Tap);
    panel.session.compositor().settle();
    assert!(panel.logind.calls_to("Reboot").is_empty());
    panel.answer("restart", "Return");
    panel.wait_called("Reboot");
}

#[test]
fn a_question_is_answered_by_its_mnemonic_and_left_by_a_click_beside() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    let beside = (20, panel.usable_top() + 20);
    let undimmed = compositor.screenshot().pixel(beside.0, beside.1);
    panel.ask("restart");
    compositor.click(beside.0, beside.1);
    wait_until("the question to go", || {
        compositor.screenshot().pixel(beside.0, beside.1) == undimmed
    });
    assert!(panel.logind.calls_to("Reboot").is_empty());
    panel.ask("restart");
    compositor.chord(&["Alt_L", "r"]);
    panel.wait_called("Reboot");
}

#[test]
fn a_question_s_card_has_its_rim() {
    let panel = Panel::start();
    panel.ask("restart");
    let image = panel.screenshot();
    let (width, height) = (
        i32::try_from(image.width).expect("a width"),
        i32::try_from(image.height).expect("a height"),
    );
    let card = [0x29, 0x31, 0x31];
    let y = height / 2;
    let edge = (0..width / 2)
        .rev()
        .find(|&x| image.pixel(x, y) != card)
        .expect("the card's edge");
    let rim = image.pixel(edge, y);
    assert!(
        rim.iter()
            .zip([0x3d, 0x45, 0x45])
            .all(|(&rim, wanted)| rim.abs_diff(wanted) <= 6),
        "the card ends in {rim:?}"
    );
}

#[test]
fn a_question_left_goes_as_one_with_its_card() {
    let panel = Panel::start_animated(0.25);
    let compositor = panel.session.compositor();
    let before = panel.screenshot();
    panel.ask("restart");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let asked = panel.screenshot();
    let (width, height) = (
        i32::try_from(asked.width).expect("a width"),
        i32::try_from(asked.height).expect("a height"),
    );
    let around: Vec<(i32, i32)> = (height / 2 - 100..height / 2 + 100)
        .flat_map(|y| (width / 2 - 150..width / 2 + 150).map(move |x| (x, y)))
        .collect();
    let bright = |[red, green, blue]: [u8; 3]| red.min(green).min(blue) > 0xD0;
    let words: Vec<(i32, i32)> = around
        .iter()
        .copied()
        .filter(|&(x, y)| bright(asked.pixel(x, y)))
        .collect();
    let card = *around
        .iter()
        .find(|&&(x, y)| {
            asked.pixel(x, y) == [0x29, 0x31, 0x31]
                && before.pixel(x, y).iter().any(|&channel| channel > 0x80)
        })
        .expect("the card");
    assert!(!words.is_empty(), "no words on the card");
    let behind = before.pixel(card.0, card.1);

    compositor.key("Escape", KeyAction::Tap);
    let (mut bare, mut faded) = (false, false);
    wait_until("the question to go", || {
        let image = panel.screenshot();
        let shown = image.pixel(card.0, card.1);
        let card_shows = shown
            .iter()
            .zip(behind)
            .any(|(&now, was)| now.abs_diff(was) > 40);
        faded |= card_shows && shown != [0x29, 0x31, 0x31];
        bare |= card_shows
            && words.iter().all(|&(x, y)| {
                image
                    .pixel(x, y)
                    .iter()
                    .zip(shown)
                    .all(|(&word, card)| word.abs_diff(card) < 24)
            });
        shown
            .iter()
            .zip(behind)
            .all(|(&now, was)| now.abs_diff(was) < 4)
    });
    assert!(faded, "the card was gone at once");
    assert!(!bare, "the words went before the card");
}

#[test]
fn log_out_ends_the_session() {
    let panel = Panel::start();
    panel.answer("log-out", "Return");
    wait_until("meridian to quit", || panel.session.compositor().stopped());
}

#[test]
fn the_shown_workspace_has_the_long_dot() {
    let panel = Panel::with_dots();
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
fn the_dots_are_of_the_workspaces_of_the_panel_s_display() {
    let panel = Panel::start_in(
        Panel::builder()
            .outputs(2)
            .config::<groups::Panel>(|panel| panel.layouts = dots_layout()),
    );
    let compositor = panel.session.compositor();
    let [first, second] = <[_; 2]>::try_from(compositor.outputs()).expect("two displays");
    compositor.move_pointer(first.x + first.width / 2, first.height / 2);
    let (_here, _) = panel.open("here", 1);
    wait_until("two dots", || panel.workspace_dots().len() == 2);

    // Three workspaces on the other display.
    compositor.move_pointer(second.x + second.width / 2, second.height / 2);
    let (_there, there) = panel.open("there", 2);
    compositor.move_to_workspace(there[1], 2);
    compositor.settle();

    compositor.move_pointer(first.x + first.width / 2, first.height / 2);
    compositor.show_workspace(2);
    wait_until("the second dot to grow", || {
        let dots = panel.workspace_dots();
        dots.len() >= 2 && length(dots[1]) > length(dots[0])
    });
    let dots = panel.workspace_dots();
    assert_eq!(dots.len(), 2, "{dots:?}");
}

#[test]
fn the_workspace_dots_open_the_overview() {
    let panel = Panel::with_dots();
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
fn the_wheel_over_the_dots_goes_between_workspaces_in_the_overview_too() {
    let panel = Panel::with_dots();
    let (_first, _) = panel.open("first", 1);
    wait_until("a second workspace on the bar", || panel.dots().len() >= 2);
    let compositor = panel.session.compositor();
    let first = panel.dots()[0];
    let (x, y) = (first.0.midpoint(first.1), panel.usable_top() / 2);
    compositor.click(x, y);
    wait_until("the overview to open", || compositor.overview_shown());
    compositor.move_pointer(x, y);
    compositor.scroll(0.0, 1.0);
    wait_until("the second dot to grow", || {
        let dots = panel.dots();
        length(dots[1]) > length(dots[0])
    });
    assert!(compositor.overview_shown(), "still open");
}

fn on_two_workspaces(panel: &Panel) -> (Vec<Window>, [WindowId; 4]) {
    let compositor = panel.session.compositor();
    let mut windows = Vec::new();
    let mut ids = Vec::new();
    for app_id in ["first", "second", "third", "fourth"] {
        let (opened, id) = panel.open(app_id, 1);
        windows.extend(opened);
        ids.extend(id);
    }
    let ids = <[WindowId; 4]>::try_from(ids).expect("four windows");
    compositor.move_to_workspace(ids[2], 2);
    compositor.move_to_workspace(ids[3], 2);
    compositor.focus(ids[1]);
    compositor.settle();
    (windows, ids)
}

fn is_dot(span: (i32, i32)) -> bool {
    length(span) <= 8
}

fn is_long(span: (i32, i32)) -> bool {
    length(span).abs_diff(22) <= 2
}

fn holds_icons(span: (i32, i32), apps: i32) -> bool {
    length(span).abs_diff(2 * CAPSULE_SIDES + apps * ICON_ROOM + apps - 1) <= 1
}

fn focused(panel: &Panel) -> Option<WindowId> {
    panel
        .session
        .compositor()
        .windows()
        .into_iter()
        .find(|window| window.focused)
        .map(|window| window.id)
}

#[test]
fn the_shown_workspace_s_capsule_holds_an_icon_for_each_app() {
    let panel = Panel::start();
    wait_until("the empty shown workspace's long dot", || {
        panel.accent_span().is_some_and(is_long)
    });
    let (_first, _) = panel.open("first", 1);
    wait_until("one app's capsule", || {
        panel.accent_span().is_some_and(|span| holds_icons(span, 1))
    });
    let (_second, _) = panel.open("second", 2);
    wait_until("two apps' capsule", || {
        panel.accent_span().is_some_and(|span| holds_icons(span, 2))
    });
}

#[test]
fn an_icon_of_the_shown_workspace_focuses_its_app_and_opens_its_menu() {
    let panel = Panel::start();
    let (_windows, ids) = on_two_workspaces(&panel);
    let compositor = panel.session.compositor();
    let mut span = (0, 0);
    wait_until("two apps' capsule", || {
        panel.accent_span().is_some_and(|shown| {
            span = shown;
            holds_icons(shown, 2)
        })
    });
    let (x, y) = (
        span.0 + CAPSULE_SIDES + ICON_ROOM / 2,
        panel.usable_top() / 2,
    );
    compositor.click(x, y);
    wait_until("the first app focused", || focused(&panel) == Some(ids[0]));
    compositor.right_click(x, y);
    wait_until("its menu", || panel.menu_top(x).is_some());
}

#[test]
fn the_pointer_on_a_workspace_s_dot_opens_it_and_a_click_goes_there() {
    let panel = Panel::start();
    let (_windows, ids) = on_two_workspaces(&panel);
    let compositor = panel.session.compositor();
    let y = panel.usable_top() / 2;
    let mut shown = (0, 0);
    wait_until("the shown workspace's capsule", || {
        panel.accent_span().is_some_and(|span| {
            shown = span;
            holds_icons(span, 2)
        })
    });
    let dot = panel.next_dot();
    compositor.move_pointer(dot - 1, y);
    compositor.move_pointer(dot, y);
    wait_until("the shown workspace's capsule a dot", || {
        panel.accent_span().is_some_and(is_dot)
    });
    compositor.move_pointer(dot, 300);
    wait_until("the capsule back", || panel.accent_span() == Some(shown));

    compositor.move_pointer(dot, y);
    wait_until("the second workspace opened", || {
        panel.accent_span().is_some_and(is_dot)
    });
    // Its first icon, where the shown one's capsule began.
    compositor.click(shown.0 + DOT_ROOM + CAPSULE_SIDES + ICON_ROOM / 2, y);
    wait_until("the second workspace shown", || {
        compositor.shown_workspace() == 2
    });
    wait_until("its first app focused", || focused(&panel) == Some(ids[2]));
}

/// Opened by the pointer, a workspace of fewer apps than the shown one is
/// as wide as the shown one was, so that the pointer stays on it as the
/// shown one shrinks to its dot.
#[test]
fn a_workspace_opened_by_the_pointer_stays_under_it() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    let (_first, _) = panel.open("first", 1);
    let (_second, _) = panel.open("second", 1);
    let (_third, third) = panel.open("third", 1);
    compositor.move_to_workspace(third[0], 2);
    compositor.show_workspace(1);
    wait_until("two apps' capsule", || {
        panel.accent_span().is_some_and(|span| holds_icons(span, 2))
    });
    // The dots after the capsule still slide while it grows.
    compositor.settle();
    let (dot, y) = (panel.next_dot(), panel.usable_top() / 2);
    compositor.move_pointer(dot - 1, y);
    compositor.move_pointer(dot, y);
    wait_until("the second workspace opened", || {
        panel.accent_span().is_some_and(is_dot)
    });
    compositor.move_pointer(dot + 1, y);
    compositor.settle();
    compositor.click(dot + 1, y);
    wait_until("a workspace shown", || compositor.shown_workspace() != 1);
    assert_eq!(compositor.shown_workspace(), 2);
}

#[test]
fn an_empty_workspace_s_dot_stretches_under_the_pointer() {
    let panel = Panel::start();
    let (_first, _) = panel.open("first", 1);
    let mut shown = (0, 0);
    wait_until("one app's capsule", || {
        panel.accent_span().is_some_and(|span| {
            shown = span;
            holds_icons(span, 1)
        })
    });
    // The empty workspace after it, past the room beside the capsule.
    let (x, y) = (shown.1 + 4 + DOT_ROOM / 2, panel.usable_top() / 2);
    let dot = panel.mark_width(x);
    assert!((1..=8).contains(&dot), "a dot {dot} wide");
    let compositor = panel.session.compositor();
    compositor.move_pointer(x - 1, y);
    compositor.move_pointer(x, y);
    wait_until("the dot long", || is_long((0, panel.mark_width(x))));
    assert_eq!(panel.accent_span(), Some(shown), "the empty one opened");
    compositor.move_pointer(x, 300);
    wait_until("the dot back", || panel.mark_width(x) <= 8);
}

#[test]
fn the_dot_of_a_workspace_wanting_attention_pulses() {
    // The pulse rests while animations are off, as they are in tests.
    let panel = Panel::start_animated(1.0);
    let compositor = panel.session.compositor();
    let (_first, _) = panel.open("first", 1);
    let (second, ids) = panel.open("second", 1);
    compositor.move_to_workspace(ids[0], 2);
    compositor.show_workspace(1);
    wait_until("one app's capsule", || {
        panel.accent_span().is_some_and(|span| holds_icons(span, 1))
    });
    let (x, y) = (panel.next_dot(), panel.usable_top() / 2);
    second[0].ask_focus();
    wait_until("its dot in the accent", || {
        accented(panel.screenshot().pixel(x, y))
    });
    // How blue its middle gets and how little, over more than a pulse.
    let mut blues = Vec::new();
    for _ in 0..16 {
        blues.push(panel.screenshot().pixel(x, y)[2]);
        std::thread::sleep(Duration::from_millis(100));
    }
    let (least, most) = (blues.iter().min(), blues.iter().max());
    assert!(
        most.zip(least)
            .is_some_and(|(most, least)| most - least > 60),
        "its blue went {blues:?}"
    );
}

#[test]
fn a_middle_click_on_the_switcher_opens_the_overview() {
    let panel = Panel::start();
    let (_first, _) = panel.open("first", 1);
    let mut shown = (0, 0);
    wait_until("the shown workspace's capsule", || {
        panel.accent_span().is_some_and(|span| {
            shown = span;
            true
        })
    });
    let compositor = panel.session.compositor();
    compositor.middle_click(shown.0.midpoint(shown.1), panel.usable_top() / 2);
    wait_until("the overview to open", || compositor.overview_shown());
}

#[test]
fn a_finger_on_the_switcher_only_opens_and_closes_the_overview() {
    let panel = Panel::start();
    let (_windows, ids) = on_two_workspaces(&panel);
    let compositor = panel.session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    let y = panel.usable_top() / 2;
    let mut shown = (0, 0);
    wait_until("the shown workspace's capsule", || {
        panel.accent_span().is_some_and(|span| {
            shown = span;
            holds_icons(span, 2)
        })
    });
    compositor.tap_touch(panel.next_dot(), y);
    wait_until("the overview to open", || compositor.overview_shown());
    compositor.tap_touch(shown.0 + CAPSULE_SIDES + ICON_ROOM / 2, y);
    wait_until("the overview to close", || !compositor.overview_shown());
    compositor.settle();
    assert_eq!(compositor.shown_workspace(), 1, "went to another workspace");
    assert_eq!(focused(&panel), Some(ids[1]), "focused another app");
}

struct FileSource;

impl Component for FileSource {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "file",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 100),
                margins: [300, 0, 0, 300],
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty()
                .background([1.0, 0.0, 0.0, 1.0])
                .draggable_files(vec!["file:///notes.txt".to_owned()], |_| {
                    empty().min_size(1.0, 1.0)
                }),
        )]
    }
}

#[test]
fn a_file_held_on_a_workspace_dot_goes_to_that_workspace() {
    let panel = Panel::with_dots();
    let (_first, _) = panel.open("first", 1);
    wait_until("a second workspace on the bar", || {
        panel.workspace_dots().len() >= 2
    });
    let second = panel.workspace_dots()[1];
    let compositor = panel.session.compositor();
    let running = std::cell::RefCell::new(meridian_loop::Loop::new().expect("a loop"));
    let display = Display::from_socket(compositor.connect()).expect("a connection");
    let _source = Running::new(&display, |_| FileSource);
    let run_until = |what: &str, done: &dyn Fn() -> bool| {
        wait_until(what, || {
            running.borrow_mut().settle().expect("the loop turns");
            done()
        });
    };
    run_until("the file shown", &|| {
        compositor.screenshot().pixel(350, 350) == [0xFF, 0, 0]
    });
    compositor.press(350, 350);
    compositor.move_pointer(370, 350);
    // Off the dot, in the room beside it and above it.
    compositor.move_pointer(second.0 - 1, panel.usable_top() / 2 - 9);
    run_until("the second workspace shown", &|| {
        compositor.shown_workspace() == 2
    });
    compositor.release();
}

fn floating(style: groups::EdgeStyle) -> (Panel, Image) {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Windows>(|windows| windows.edge_tiling = false)
            .light(),
    );
    let solid = panel.usable_top();
    panel.change_panel(|panel| panel.style = style);
    wait_until("the bar to float", || panel.usable_top() != solid);
    panel.session.compositor().settle();
    let image = panel.screenshot();
    (panel, image)
}

fn on_bar(image: &Image, x: i32, y: i32) -> bool {
    image.pixel(x, y).iter().all(|&channel| channel > 235)
}

#[test]
fn a_floating_bar_keeps_windows_as_far_below_as_it_floats() {
    for style in [groups::EdgeStyle::Floating, groups::EdgeStyle::FloatingBar] {
        let (panel, image) = floating(style);
        // Across the left end, past its round corner.
        let bar: Vec<i32> = (0..panel.usable_top())
            .filter(|&y| on_bar(&image, 40, y))
            .collect();
        let (top, bottom) = (bar[0], bar[bar.len() - 1]);
        assert_eq!(panel.usable_top() - bottom - 1, top, "{style:?}");
    }
}

#[test]
fn a_floating_bar_runs_whole_between_its_round_ends() {
    let width = |style| {
        let (panel, image) = floating(style);
        let (y, output) = (
            panel.usable_top() / 2,
            panel.session.compositor().outputs()[0].width,
        );
        // Between the ends and the middle, where islands leave a gap.
        let gap = output / 4;
        let across = (0..output).filter(|&x| on_bar(&image, x, y)).count();
        (on_bar(&image, gap, y), across, output)
    };
    let (islands_at_gap, _, _) = width(groups::EdgeStyle::Floating);
    let (bar_at_gap, across, output) = width(groups::EdgeStyle::FloatingBar);
    assert!(!islands_at_gap, "islands leave the wallpaper between them");
    assert!(bar_at_gap, "the bar runs on between its items");
    assert!(
        across > usize::try_from(output * 9 / 10).unwrap_or(0),
        "{across} pixels of bar across {output}"
    );
}

#[test]
fn a_space_splits_an_island_in_two() {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Windows>(|windows| windows.edge_tiling = false)
            .light()
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Floating)
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[
                    ("start", "search"),
                    ("start", "space"),
                    ("start", "search#2"),
                    ("end", "control-center"),
                ]);
            })
            .config::<groups::Panel>(|panel| {
                panel.applet_settings = BTreeMap::from([(
                    "space".to_owned(),
                    BTreeMap::from([("width".to_owned(), AppletValue::Number(100))]),
                )]);
            }),
    );
    panel.session.compositor().settle();
    let image = panel.screenshot();
    // Along the islands' tops, above what is on them.
    let y = 8;
    let mut islands: Vec<(i32, i32)> = Vec::new();
    for x in 0..400 {
        if !on_bar(&image, x, y) {
            continue;
        }
        match islands.last_mut() {
            Some(island) if island.1 == x - 1 => island.1 = x,
            _ => islands.push((x, x)),
        }
    }
    assert_eq!(islands.len(), 2, "{islands:?}");
    let gap = islands[1].0 - islands[0].1;
    assert!((95..120).contains(&gap), "{gap} pixels between {islands:?}");
}

#[test]
fn a_button_lit_at_an_island_s_end_keeps_clear_of_its_edge() {
    let panel = Panel::start_in(
        Panel::builder().config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Floating),
    );
    let compositor = panel.session.compositor();
    let y = panel.usable_top() / 2;
    compositor.move_pointer(400, 300);
    compositor.settle();
    let before = panel.screenshot();
    let wallpaper = before.pixel(0, y);
    let apart = |pixel: [u8; 3], from: [u8; 3], by: u8| {
        pixel
            .iter()
            .zip(from)
            .any(|(&channel, from)| channel.abs_diff(from) > by)
    };
    let edge = (0..100)
        .find(|&x| apart(before.pixel(x, y), wallpaper, 40))
        .expect("the island");
    compositor.move_pointer(edge + 11, y);
    compositor.move_pointer(edge + 12, y);
    let mut lit = None;
    wait_until("the magnifier to light up", || {
        let after = panel.screenshot();
        lit = (edge..edge + 40).find(|&x| apart(after.pixel(x, y), before.pixel(x, y), 4));
        lit.is_some()
    });
    let gap = lit.expect("lit") - edge;
    assert!(gap >= 3, "lit {gap} px in from the island's edge");
}

#[test]
fn a_bar_floating_no_more_is_as_tall_as_before() {
    let panel = Panel::start();
    let solid = panel.usable_top();
    let set = |style| panel.change_panel(|panel| panel.style = style);
    set(groups::EdgeStyle::Floating);
    wait_until("the bar to float", || panel.usable_top() != solid);
    for style in [groups::EdgeStyle::Solid, groups::EdgeStyle::Scheme] {
        set(style);
        wait_until(&format!("the bar {style:?} as tall as it was"), || {
            panel.usable_top() == solid
        });
        set(groups::EdgeStyle::Floating);
        wait_until("the bar to float", || panel.usable_top() != solid);
    }
}

#[test]
fn the_bar_follows_the_style_or_is_the_colour_chosen() {
    let panel = Panel::start_in(Panel::builder().light());
    let (x, y) = (
        panel.session.compositor().outputs()[0].width / 3,
        panel.usable_top() / 2,
    );
    let light = panel.screenshot().pixel(x, y);
    assert!(light.iter().all(|&channel| channel > 200), "{light:?}");
    panel.change_panel(|panel| panel.style = groups::EdgeStyle::Solid);
    wait_until("the bar to turn black", || {
        panel.screenshot().pixel(x, y) == [0, 0, 0]
    });
    panel.change_panel(|panel| panel.solid_color = "#f6d32d".to_owned());
    wait_until("the bar to turn yellow", || {
        panel.screenshot().pixel(x, y) == [0xf6, 0xd3, 0x2d]
    });
}

#[test]
fn a_transparent_bar_is_drawn_dark_over_light_and_light_over_dark() {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Transparent),
    );
    let (width, top) = (
        panel.session.compositor().outputs()[0].width,
        panel.usable_top(),
    );
    // The darkest and the lightest of the bar's pixels.
    let extremes = || {
        let image = panel.screenshot();
        let mut lightness = (0..top)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| image.pixel(x, y).into_iter().min().unwrap_or(0));
        let first = lightness.next().unwrap_or(0);
        lightness.fold((first, first), |(low, high), pixel| {
            (low.min(pixel), high.max(pixel))
        })
    };
    wait_until("dark text on the light wallpaper", || {
        let (low, high) = extremes();
        low < 60 && high < 230
    });
    (panel.session.config())
        .update::<groups::Wallpaper>(|wallpaper| "#000000".clone_into(&mut wallpaper.color))
        .expect("the wallpaper written");
    wait_until("white text on the black wallpaper", || {
        let (low, high) = extremes();
        low < 20 && high > 235
    });
}

#[test]
fn an_app_color_bar_runs_on_into_the_window_under_it() {
    let panel = Panel::start_in(
        Panel::builder().config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::AppColor),
    );
    let compositor = panel.session.compositor();
    let (width, top) = (compositor.outputs()[0].width, panel.usable_top());
    let wallpaper = panel.screenshot().pixel(width / 3, top + 40);
    // Along the bar's top, above its applets.
    let bar = || panel.screenshot().pixel(width / 3, 1);
    wait_until("the wallpaper through the bar", || bar() == wallpaper);
    let _window = Window::open(compositor, "under");
    let under = compositor.wait_window("under");
    compositor.maximize(under.id, true);
    compositor.settle();
    let color = panel.screenshot().pixel(width / 3, top + 40);
    assert_ne!(color, wallpaper);
    wait_until("the window's colour along the bar", || bar() == color);
    compositor.maximize(under.id, false);
    compositor.minimize(under.id, true);
    wait_until("the wallpaper through the bar again", || bar() == wallpaper);
}

#[test]
fn a_banner_leaves_an_app_color_bar_the_window_s_colour() {
    let panel = Panel::start_in(
        Panel::builder()
            .device(DeviceType::Tablet)
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::AppColor),
    );
    let compositor = panel.session.compositor();
    let (width, top) = (compositor.outputs()[0].width, panel.usable_top());
    let _window = Window::open(compositor, "under");
    let under = compositor.wait_window("under");
    compositor.maximize(under.id, true);
    compositor.settle();
    let color = panel.screenshot().pixel(width / 3, top + 40);
    let bar = || panel.screenshot().pixel(width / 3, 1);
    wait_until("the window's colour along the bar", || bar() == color);
    let mut notify = panel.session.command("gdbus");
    notify.args([
        "call",
        "--session",
        "--dest",
        "org.freedesktop.Notifications",
        "--object-path",
        "/org/freedesktop/Notifications",
        "--method",
        "org.freedesktop.Notifications.Notify",
        "Tester",
        "0",
        "",
        "Something happened",
        "",
        "[]",
        "{}",
        "10000",
    ]);
    let sent = notify.output().expect("gdbus runs");
    assert!(
        sent.status.success(),
        "{}",
        String::from_utf8_lossy(&sent.stderr)
    );
    wait_until("a banner", || {
        panel.screenshot().pixel(width - 200, top + 50) != color
    });
    compositor.settle();
    assert_eq!(bar(), color, "the bar lost the window's colour");
}

/// Centered at the width set, its top corners curving out into the edge it
/// hangs from.
#[test]
fn an_attached_bar_hangs_from_the_edge_as_wide_as_set() {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Attached)
            .config::<groups::Panel>(|panel| panel.width = 50)
            .config::<groups::Windows>(|windows| windows.tile_gap_outer = 8)
            .light(),
    );
    let width = panel.session.compositor().outputs()[0].width;
    let side = 8 + (width - 16) / 4;
    let (top, image) = (panel.usable_top(), panel.screenshot());
    let wallpaper = image.pixel(width / 2, top + 20);
    let bar = |x: i32, y: i32| image.pixel(x, y).iter().all(|&channel| channel > 235);
    assert!(
        bar(width / 2 - 40, top / 2),
        "the bar runs on between its items"
    );
    for x in [side - 30, width - side + 30] {
        assert_eq!(image.pixel(x, top / 2), wallpaper, "at {x}");
    }
    // Across the edge beside the bar's ends, down none of the way beside.
    for (outside, inside) in [(side - 5, side + 3), (width - side + 4, width - side - 4)] {
        assert!(bar(outside, 0), "at {outside}, along the edge");
        assert!(!bar(outside, top - 4), "at {outside}, down the side");
        assert!(bar(inside, top / 2), "at {inside}");
    }
}

#[test]
fn a_bar_at_full_width_lines_up_with_tiled_windows() {
    for style in [groups::EdgeStyle::FloatingBar, groups::EdgeStyle::Attached] {
        let panel = Panel::start_in(
            Panel::builder()
                .config::<groups::Panel>(move |panel| panel.style = style)
                .config::<groups::Windows>(|windows| windows.tile_gap_outer = 20)
                .light(),
        );
        let width = panel.session.compositor().outputs()[0].width;
        let (top, image) = (panel.usable_top(), panel.screenshot());
        // Halfway down the bar, which may float clear of the edge.
        let rows: Vec<i32> = (0..top).filter(|&y| on_bar(&image, width / 3, y)).collect();
        let y = i32::midpoint(rows[0], rows[rows.len() - 1]);
        for (outside, inside) in [(17, 23), (width - 18, width - 24)] {
            assert!(!on_bar(&image, outside, y), "{style:?} at {outside}");
            assert!(on_bar(&image, inside, y), "{style:?} at {inside}");
        }
        if style == groups::EdgeStyle::Attached {
            assert!(on_bar(&image, 17, 0), "curving out along the edge");
            assert!(!on_bar(&image, 4, 0), "short of the display's side");
        }
    }
}

#[test]
fn a_bar_keeps_in_from_the_sides_without_window_gaps() {
    for style in [groups::EdgeStyle::FloatingBar, groups::EdgeStyle::Attached] {
        let panel = Panel::start_in(
            Panel::builder()
                .config::<groups::Panel>(move |panel| panel.style = style)
                .config::<groups::Windows>(|windows| windows.window_gaps = false)
                .light(),
        );
        let width = panel.session.compositor().outputs()[0].width;
        let (top, image) = (panel.usable_top(), panel.screenshot());
        let rows: Vec<i32> = (0..top).filter(|&y| on_bar(&image, width / 3, y)).collect();
        let y = i32::midpoint(rows[0], rows[rows.len() - 1]);
        for (outside, inside) in [(2, 6), (width - 3, width - 7)] {
            assert!(!on_bar(&image, outside, y), "{style:?} at {outside}");
            assert!(on_bar(&image, inside, y), "{style:?} at {inside}");
        }
    }
}

#[test]
fn an_attached_bar_is_glass_flares_and_all() {
    let panel = Panel::start_in(
        Panel::builder()
            .glass()
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Attached)
            .config::<groups::Windows>(|windows| {
                windows.edge_tiling = false;
                windows.tile_gap_outer = 24;
            }),
    );
    let compositor = panel.session.compositor();
    let red_window = Window::open(compositor, "red");
    let red = compositor.wait_window("red");
    red_window.paint(0xe0_20_20);
    compositor.resize_window(red.id, 300, 200);
    compositor.move_window(red.id, 0, 0);
    compositor.settle();
    let image = panel.screenshot();
    let (bar, flare) = (image.pixel(150, 1), image.pixel(20, 0));
    let [red, green, _] = bar;
    assert!(
        red > 100 && i32::from(red) - i32::from(green) > 50,
        "the bar is {bar:?}"
    );
    assert!(
        bar.iter()
            .zip(flare)
            .all(|(&bar, flare)| bar.abs_diff(flare) <= 12),
        "the flare is {flare:?} beside the bar's {bar:?}"
    );
}

#[test]
fn a_bar_without_glass_hides_what_is_under_it() {
    for style in [groups::EdgeStyle::Scheme, groups::EdgeStyle::FloatingBar] {
        let panel = Panel::start_in(
            Panel::builder()
                .config::<groups::Panel>(move |panel| panel.style = style)
                .config::<groups::Windows>(|windows| windows.edge_tiling = false),
        );
        let compositor = panel.session.compositor();
        let width = compositor.outputs()[0].width;
        let under = Window::open(compositor, "under");
        let window = compositor.wait_window("under");
        compositor.resize_window(window.id, width, 200);
        compositor.move_window(window.id, 0, 0);
        let at = (width / 4, panel.usable_top() / 2);
        let mut shown = Vec::new();
        for color in [0xe0_20_20, 0x20_40_e0] {
            under.paint(color);
            compositor.settle();
            shown.push(panel.screenshot().pixel(at.0, at.1));
        }
        assert!(
            shown[0]
                .iter()
                .zip(shown[1])
                .all(|(red, blue)| red.abs_diff(blue) <= 2),
            "{style:?}: the bar is {:?} over red, {:?} over blue",
            shown[0],
            shown[1]
        );
    }
}

#[test]
fn a_bar_set_narrower_than_its_applets_widens_to_hold_them() {
    const SHADOW: i32 = 12;
    for style in [groups::EdgeStyle::FloatingBar, groups::EdgeStyle::Attached] {
        let panel = Panel::start_in(
            Panel::builder()
                .config::<groups::Panel>(move |panel| {
                    panel.style = style;
                    panel.width = 30;
                })
                .config::<groups::Panel>(|panel| panel.clock_date = true)
                .light(),
        );
        let _window = Window::open(panel.session.compositor(), "a window with a long title");
        let width = panel.session.compositor().outputs()[0].width;
        wait_until("the window's title on the bar", || {
            let image = panel.screenshot();
            let y = panel.usable_top() / 2;
            let drawn: Vec<i32> = (0..width)
                .filter(|&x| image.pixel(x, y) != image.pixel(0, y))
                .collect();
            let bar: Vec<i32> = (0..width).filter(|&x| on_bar(&image, x, y)).collect();
            let (Some(first), Some(last)) = (drawn.first(), drawn.last()) else {
                return false;
            };
            let (start, end) = (bar[0], bar[bar.len() - 1]);
            // What is drawn is the bar, what is on it and its shadow, and
            // the bar is wider than set for it.
            end - start > width * 3 / 10
                && start - first <= SHADOW
                && last - end <= SHADOW
                && (start + end - width).abs() <= 2
        });
    }
}

#[test]
fn a_bar_made_narrower_keeps_its_applets_inside_it() {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::FloatingBar)
            .config::<groups::Panel>(|panel| panel.width = 100)
            .light(),
    );
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let y = panel.usable_top() / 2;
    // The applets' dark ink outside the white bar, along its middle.
    let outside = |image: &Image| {
        let bar: Vec<i32> = (0..width).filter(|&x| on_bar(image, x, y)).collect();
        let (Some(&start), Some(&end)) = (bar.first(), bar.last()) else {
            return Vec::new();
        };
        (0..width)
            .filter(|&x| (x < start || x > end) && image.pixel(x, y).iter().all(|&c| c < 90))
            .collect::<Vec<i32>>()
    };
    for step in (30..100).rev().step_by(5) {
        panel.change_panel(|panel| panel.width = step);
        let escaped = outside(&panel.screenshot());
        assert!(
            escaped.is_empty(),
            "at {step}%, applets past the bar at {escaped:?}"
        );
    }
}

#[test]
fn a_bar_short_of_room_holds_what_leaves_it_on_a_card() {
    let width = 400;
    let panel = Panel::start_in(
        Panel::builder()
            .size(width, 640)
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[
                    ("start", "search"),
                    ("start", "clock"),
                    ("start", "clock#2"),
                    ("start", "clock#3"),
                    ("end", "control-center"),
                ]);
            })
            .config::<groups::Panel>(|panel| panel.clock_date = true),
    );
    let compositor = panel.session.compositor();
    compositor.settle();
    wait_until("the Control Center's card from the bar's end", || {
        compositor.click(width - 20, 16);
        compositor.settle();
        panel.menu_top(width - 20).is_some()
    });
    compositor.tap("Escape");
    wait_until("the card to close", || panel.menu_top(width - 20).is_none());
    // The light marks along the bar before its end, the last of which,
    // a few pixels apart, is the button for what left.
    let image = panel.screenshot();
    let y = panel.usable_top() / 2;
    let light: Vec<i32> = (0..width - 60)
        .filter(|&x| {
            image
                .pixel(x, y)
                .iter()
                .map(|&channel| u32::from(channel))
                .sum::<u32>()
                > 3 * 90
        })
        .collect();
    let mut more = vec![*light.last().expect("marks on the bar")];
    for &x in light.iter().rev().skip(1) {
        if more[more.len() - 1] - x > 8 {
            break;
        }
        more.push(x);
    }
    let x = i32::midpoint(more[0], more[more.len() - 1]);
    assert!(more[0] - more[more.len() - 1] < 24, "a button, not a clock");
    let mut top = None;
    wait_until("the card of what left", || {
        compositor.click(x, 16);
        compositor.settle();
        top = panel.menu_top(x);
        top.is_some()
    });
    let top = top.expect("a card");
    let (left, right) = panel.card_ends(top + 10);
    let middle = i32::midpoint(left, right);
    let image = panel.screenshot();
    let bottom = (top..top + 100)
        .find(|&y| !Panel::on_card(&image, middle, y))
        .expect("the card to end");
    compositor.click(middle, i32::midpoint(top, bottom));
    wait_until("the calendar under the card", || {
        let image = panel.screenshot();
        Panel::on_card(&image, middle, top + 4)
            && !Panel::on_card(&image, middle, bottom + 4)
            && (bottom + 20..bottom + 60).any(|y| Panel::on_card(&image, middle, y))
    });
}

#[test]
fn the_bar_places_the_applets_as_the_layout_has_them() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.layouts = groups::Panel::laid_out(&[("start", "clock"), ("end", "clock#2")]);
        })
        .expect("the panel's settings written");
    for x in [40, width - 40] {
        wait_until(&format!("a calendar to open from {x}"), || {
            compositor.click(x, 16);
            compositor.settle();
            panel.menu_top(x).is_some()
        });
        compositor.tap("Escape");
        wait_until("the calendar to close", || panel.menu_top(x).is_none());
    }
    compositor.click(width / 2, 16);
    compositor.settle();
    assert_eq!(panel.menu_top(width / 2), None, "nothing in the middle");
}

#[test]
fn each_display_has_a_bar_of_its_own() {
    let panel = Panel::start_in(Panel::builder().outputs(2));
    let compositor = panel.session.compositor();
    let [first, second] = <[_; 2]>::try_from(compositor.outputs()).expect("two displays");
    wait_until("a bar on the second display", || {
        compositor.output(&second.name).usable.y > second.y
    });
    panel.change_panel(|panel| {
        let placed = |lanes: &[(&str, &str)]| {
            groups::Panel::laid_out(lanes)
                .remove("")
                .unwrap_or_default()
        };
        panel.layouts = BTreeMap::from([
            (
                String::new(),
                placed(&[("start", "clock"), ("end", "control-center")]),
            ),
            (
                second.name.clone(),
                placed(&[("end", "clock"), ("end", "control-center")]),
            ),
        ]);
    });
    // Whether a menu hangs from the bar at `x` along `output`.
    let menu = |output: &OutputInfo, x: i32| {
        let image = compositor.screenshot_of(&output.name);
        (40..140).any(|y| Panel::on_card(&image, x, y))
    };
    let opens = |output: &OutputInfo, x: i32| {
        compositor.click(output.x + x, 16);
        compositor.settle();
        let open = menu(output, x);
        compositor.tap("Escape");
        wait_until("the menu to close", || !menu(output, x));
        open
    };
    wait_until("a calendar on the first display's left", || {
        opens(&first, 40)
    });
    // The clock, before the Control Center there is none of.
    wait_until("a calendar on the second display's right", || {
        opens(&second, second.width - 40)
    });
    assert!(!opens(&second, 40), "nothing on the second display's left");
}

fn clock_beside_the_control_center() -> Panel {
    Panel::start_in(
        Panel::builder()
            .config::<groups::Panel>(|panel| {
                panel.layouts =
                    groups::Panel::laid_out(&[("end", "clock"), ("end", "control-center")]);
            })
            .animated(0.25),
    )
}

fn widen_clock(panel: &Panel) {
    panel
        .session
        .config()
        .update::<groups::Panel>(|panel| panel.clock_date = true)
        .expect("the panel's settings written");
}

#[test]
fn the_end_of_the_bar_stays_as_what_is_before_it_grows() {
    let panel = clock_beside_the_control_center();
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let row = |image: &Image, from: i32, to: i32| -> Vec<[u8; 3]> {
        (from..to).map(|x| image.pixel(x, 16)).collect()
    };
    wait_until("the bar to rest", || {
        let image = panel.screenshot();
        std::thread::sleep(Duration::from_millis(1500));
        row(&image, 0, width) == row(&panel.screenshot(), 0, width)
    });
    let before = panel.screenshot();
    let end = row(&before, width - 50, width);
    // On its way past, the clock may show over them, but they stay.
    let icon: Vec<usize> = (0..end.len()).filter(|&x| end[x][0] > 200).collect();
    assert!(!icon.is_empty(), "no icon there");
    widen_clock(&panel);
    for _ in 0..30 {
        let shown = row(&panel.screenshot(), width - 50, width);
        assert!(
            icon.iter().all(|&x| shown[x][0] > 200),
            "it moved: {shown:?}"
        );
    }
    wait_until("the clock wider", || {
        row(&panel.screenshot(), 0, width - 50) != row(&before, 0, width - 50)
    });
}

#[test]
fn the_control_center_stays_as_what_is_before_it_on_the_bar_grows() {
    let panel = clock_beside_the_control_center();
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let under = width - 120;
    compositor.click(width - 30, 16);
    wait_until("the Control Center to open", || {
        panel.card_top(under).is_some()
    });
    let along = panel.card_top(under).expect("a top") + 60;
    let mut ends = panel.card_ends(along);
    wait_until("the card to rest", || {
        std::thread::sleep(Duration::from_millis(1500));
        std::mem::replace(&mut ends, panel.card_ends(along)) == ends
    });
    widen_clock(&panel);
    for _ in 0..30 {
        assert_eq!(panel.card_ends(along), ends, "it moved");
    }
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
    compositor.click(clock.0, clock.1);
    wait_until("the calendar to open in its place", || {
        panel.menu_top(clock.0).is_some() && panel.menu_top(under).is_none()
    });
    compositor.settle();
    assert_eq!(panel.card_top(clock.0), top);
    let (left, right) = panel.card_ends(top.expect("a top") + 60);
    assert!(
        (left + right - width).abs() <= 2,
        "the calendar runs from {left} to {right}"
    );
}

#[test]
fn a_click_on_another_menu_of_the_bar_opens_it_and_on_the_same_only_closes() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let (clock, control_center) = ((width / 2, 16), (width - 30, 16));
    let calendar_open = || panel.menu_top(clock.0).is_some();
    let control_center_open = || panel.menu_top(width - 120).is_some();
    compositor.click(clock.0, clock.1);
    wait_until("the calendar to open", calendar_open);
    compositor.settle();
    compositor.click(control_center.0, control_center.1);
    wait_until("the Control Center to open in its place", || {
        control_center_open() && !calendar_open()
    });
    compositor.settle();
    compositor.click(control_center.0, control_center.1);
    wait_until("the Control Center to close", || !control_center_open());
    std::thread::sleep(std::time::Duration::from_millis(300));
    compositor.settle();
    assert!(!control_center_open(), "opened again");

    compositor.click(clock.0, clock.1);
    wait_until("the calendar to open", calendar_open);
    compositor.settle();
    compositor.click(20, panel.usable_top() / 2);
    wait_until("the magnifier to open Search", || search_shown(&panel));
}

#[test]
fn a_click_on_the_bar_off_its_menus_only_closes_the_one_open() {
    let panel = Panel::with_dots();
    let compositor = panel.session.compositor();
    let clock = (compositor.outputs()[0].width / 2, 16);
    wait_until("workspaces on the bar", || !panel.dots().is_empty());
    let first = panel.dots()[0];
    compositor.click(clock.0, clock.1);
    wait_until("the calendar to open", || panel.menu_top(clock.0).is_some());
    compositor.settle();
    compositor.click(first.0.midpoint(first.1), panel.usable_top() / 2);
    wait_until("the calendar to close", || {
        panel.menu_top(clock.0).is_none()
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    compositor.settle();
    assert!(!compositor.overview_shown(), "the dots opened the overview");
}

#[test]
fn a_finger_off_the_bar_s_menus_closes_them() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    let width = compositor.outputs()[0].width;
    let clock = (width / 2, 16);
    let window = Window::open(compositor, "other");
    let other = compositor.wait_window("other");
    compositor.move_window(other.id, 100, panel.usable_top() + 300);
    compositor.settle();
    for (x, y) in [(width - 100, 700), (200, panel.usable_top() + 400)] {
        compositor.tap_touch(clock.0, clock.1);
        wait_until("the calendar to open", || panel.menu_top(clock.0).is_some());
        compositor.settle();
        compositor.tap_touch(x, y);
        wait_until(
            &format!("the calendar to close for a finger at {x}, {y}"),
            || panel.menu_top(clock.0).is_none(),
        );
    }
    assert!(
        !window
            .input()
            .iter()
            .any(|input| matches!(input, Input::TouchDown { .. })),
        "the window touched"
    );
}

#[test]
fn the_bar_s_tooltips_are_glass() {
    let panel = Panel::start_in(Panel::builder().glass().dark());
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let red_window = Window::open(compositor, "red");
    let red = compositor.wait_window("red");
    red_window.paint(0xe0_20_20);
    compositor.resize_window(red.id, 300, 200);
    compositor.move_window(red.id, width - 300, panel.usable_top());
    compositor.settle();
    compositor.move_pointer(width - 30, panel.usable_top() / 2);
    let mut text = None;
    wait_until("the tooltip", || {
        text = tooltip_text(&panel.screenshot(), panel.usable_top(), width);
        text.is_some()
    });
    compositor.settle();
    let (left, middle) = text.expect("the tooltip's text");
    let [red, green, _] = panel.screenshot().pixel(left - 4, middle);
    assert!(
        red > 100 && i32::from(red) - i32::from(green) > 50,
        "the tooltip is {:?} beside its text",
        panel.screenshot().pixel(left - 4, middle)
    );
}

#[test]
fn a_button_hovered_on_glass_lights_up_as_much_as_without() {
    let panel = glass_panel();
    let width = panel.session.compositor().outputs()[0].width;
    let lighter = hovered_lighter(&panel, width - 30, width - 120..width);
    assert!(lighter > 0.072, "the button lights up by only {lighter}");
}

#[test]
fn the_workspace_dots_hovered_on_glass_light_up_as_much_as_without() {
    let panel = Panel::start_in(
        Panel::builder()
            .glass()
            .dark()
            .config::<groups::Panel>(|panel| {
                panel.style = groups::EdgeStyle::Floating;
                panel.layouts = dots_layout();
            }),
    );
    wait_until("workspaces on the bar", || !panel.dots().is_empty());
    let first = panel.dots()[0];
    let lighter = hovered_lighter(&panel, first.0.midpoint(first.1), 20..220);
    assert!(lighter > 0.072, "the dots light up by only {lighter}");
}

fn glass_panel() -> Panel {
    Panel::start_in(
        Panel::builder()
            .glass()
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Floating)
            .dark(),
    )
}

fn hovered_lighter(panel: &Panel, x: i32, across: std::ops::Range<i32>) -> f64 {
    let compositor = panel.session.compositor();
    let y = panel.usable_top() / 2;
    compositor.move_pointer(x, 300);
    compositor.settle();
    let before = panel.screenshot();
    // Into it, then along it: the bar sets in what the pointer moves over.
    compositor.move_pointer(x - 1, y);
    compositor.move_pointer(x, y);
    compositor.settle();
    let mut lit = Vec::new();
    wait_until("it to light up", || {
        let after = panel.screenshot();
        lit = across
            .clone()
            .map(|x| luminance(after.pixel(x, y)) - luminance(before.pixel(x, y)))
            .filter(|&lighter| lighter > 0.02)
            .collect();
        lit.len() > 10
    });
    lit.sort_by(f64::total_cmp);
    lit[lit.len() / 2]
}

fn luminance([red, green, blue]: [u8; 3]) -> f64 {
    (0.2126 * f64::from(red) + 0.7152 * f64::from(green) + 0.0722 * f64::from(blue)) / 255.0
}

fn tooltip_text(image: &Image, top: i32, width: i32) -> Option<(i32, i32)> {
    let white: Vec<(i32, i32)> = (top + 2..top + 60)
        .flat_map(|y| (width - 240..width).map(move |x| (x, y)))
        .filter(|&(x, y)| image.pixel(x, y).iter().all(|&channel| channel > 235))
        .collect();
    let left = white.iter().map(|&(x, _)| x).min()?;
    let (low, high) = (
        white.iter().map(|&(_, y)| y).min()?,
        white.iter().map(|&(_, y)| y).max()?,
    );
    Some((left, low.midpoint(high)))
}

#[test]
fn the_calendar_fades_out_as_it_closes() {
    let panel = Panel::start_animated(0.25);
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let clock = (width / 2, 16);
    let backdrop = panel.screenshot().pixel(clock.0, 500);
    compositor.click(clock.0, clock.1);
    wait_until("the calendar to open", || panel.card_top(clock.0).is_some());
    // Past the way in.
    std::thread::sleep(std::time::Duration::from_millis(1600));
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

#[test]
fn tray_icons_show_in_the_bar_with_their_menus_on_a_card() {
    let panel = Panel::start();
    let app = tray_app(
        &panel,
        &[
            "Open",
            "An item whose label goes on much further than a menu is wide",
        ],
    );
    let compositor = panel.session.compositor();
    let bar = 0..panel.usable_top();
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(bar.clone());
        icon.is_some()
    });
    let (x, y) = icon.expect("the icon");
    compositor.right_click(x, y);
    wait_until("the menu to open", || panel.card_top(x).is_some());
    compositor.settle();
    let lines = panel.card_lines(x);
    assert_eq!(lines.len(), 3, "the menu has lines at {lines:?}");
    let (left, right) = panel.card_ends(lines[1]);
    assert_menu_width(left, right);
    // Hide ends the app's own items, with no line before it; clear of the
    // text, the card is bare between them.
    let image = panel.screenshot();
    assert!(
        (lines[1] + 8..lines[2] - 8).all(|row| Panel::on_card(&image, right - 40, row)),
        "a line runs above Hide"
    );
    compositor.click(panel.card_middle(lines[0]), lines[0]);
    wait_until("the app to hear Open chosen", || {
        app.calls_to("Event").iter().any(|call| {
            call.parameters
                .get::<(i32, String, glib::Variant, u32)>()
                .is_some_and(|(id, event, _, _)| id == 1 && event == "clicked")
        })
    });
    wait_until("the menu to close", || panel.card_top(x).is_none());
}

#[test]
fn a_tray_menu_fits_short_labels() {
    let panel = Panel::start();
    let _app = tray_app(&panel, &["Open", "Quit"]);
    let compositor = panel.session.compositor();
    let bar = 0..panel.usable_top();
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(bar.clone());
        icon.is_some()
    });
    let (x, y) = icon.expect("the icon");
    compositor.right_click(x, y);
    wait_until("the menu to open", || panel.card_top(x).is_some());
    compositor.settle();
    let lines = panel.card_lines(x);
    assert_eq!(lines.len(), 3, "the menu has lines at {lines:?}");
    let (left, right) = panel.card_ends(lines[0]);
    let width = right - left + 1;
    assert!(
        width < TRAY_MENU_WIDTH / 2,
        "a menu of short labels is {width} wide, expected narrower than {}",
        TRAY_MENU_WIDTH / 2
    );
}

#[test]
fn a_finger_held_on_a_tray_icon_opens_its_menu() {
    let panel = Panel::start();
    let app = tray_app(&panel, &["Open"]);
    let compositor = panel.session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    let bar = 0..panel.usable_top();
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(bar.clone());
        icon.is_some()
    });
    let (x, y) = icon.expect("the icon");
    compositor.tap_touch(x, y);
    wait_until("the app to hear the tap", || {
        !app.calls_to("Activate").is_empty()
    });
    compositor.touch(TouchAction::Down {
        finger: 0,
        x: f64::from(x),
        y: f64::from(y),
    });
    wait_until("the menu to open", || panel.card_top(x).is_some());
    compositor.touch(TouchAction::Up { finger: 0 });
    compositor.settle();
    assert!(
        panel.card_top(x).is_some(),
        "the menu closed as the finger lifted"
    );
    assert_eq!(
        app.calls_to("Activate").len(),
        1,
        "the hold was taken for a tap"
    );
}

#[test]
fn a_tray_icon_s_app_brings_its_window_from_another_workspace() {
    let panel = Panel::start();
    let app = tray_app(&panel, &["Open"]);
    let (windows, ids) = panel.open("tray-window", 1);
    let (_others, others) = panel.open("other", 1);
    let compositor = panel.session.compositor();
    compositor.move_to_workspace(ids[0], 2);
    compositor.focus(others[0]);
    compositor.settle();
    let bar = 0..panel.usable_top();
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(bar.clone());
        icon.is_some()
    });
    let (x, y) = icon.expect("the icon");
    compositor.click(x, y);
    wait_until("the app to hear the click", || {
        !app.calls_to("Activate").is_empty()
    });
    let calls = app.calls();
    let handed = calls
        .iter()
        .position(|call| call.method == "ProvideXdgActivationToken")
        .expect("a token handed");
    assert!(
        handed
            < calls
                .iter()
                .position(|call| call.method == "Activate")
                .unwrap(),
        "the token came after the click"
    );
    let (token,) = calls[handed].parameters.get::<(String,)>().unwrap();
    windows[0].activate(&token);
    wait_until("the window to come forward", || {
        compositor.window(ids[0]).focused
    });
    assert_eq!(compositor.shown_workspace(), 2);
}

/// Right-clicking a tray icon and picking an item hands the token before the
/// menu event, and brings an app on another workspace forward even when the
/// app ignores `ProvideXdgActivationToken` and asks for focus on its own.
#[test]
fn a_tray_menu_open_switches_to_app_workspace_without_token_forwarding() {
    let panel = Panel::start();
    let app = tray_app(&panel, &["Open"]);
    let (windows, ids) = panel.open("tray-window", 1);
    let (_others, others) = panel.open("other", 1);
    let compositor = panel.session.compositor();
    compositor.move_to_workspace(ids[0], 2);
    compositor.focus(others[0]);
    compositor.settle();
    let bar = 0..panel.usable_top();
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(bar.clone());
        icon.is_some()
    });
    let (x, y) = icon.expect("the icon");
    compositor.right_click(x, y);
    wait_until("the menu to open", || panel.card_top(x).is_some());
    compositor.settle();
    let lines = panel.card_lines(x);
    compositor.click(panel.card_middle(lines[0]), lines[0]);
    wait_until("the app to hear Open chosen", || {
        !app.calls_to("Event").is_empty()
    });
    let calls = app.calls();
    let handed = calls
        .iter()
        .position(|call| call.method == "ProvideXdgActivationToken")
        .expect("a token handed");
    let clicked = calls
        .iter()
        .position(|call| call.method == "Event")
        .expect("the menu click");
    assert!(handed < clicked, "the token came after the menu event");
    // App ignores ProvideXdgActivationToken and asks for focus on its own.
    windows[0].ask_focus();
    wait_until("the window to come forward", || {
        compositor.window(ids[0]).focused
    });
    assert_eq!(compositor.shown_workspace(), 2);
}

#[test]
fn a_tray_menu_open_restores_a_minimized_app() {
    let panel = Panel::start();
    let app = tray_app(&panel, &["Open"]);
    let (windows, ids) = panel.open("tray-window", 1);
    let (_others, others) = panel.open("other", 1);
    let compositor = panel.session.compositor();
    compositor.minimize(ids[0], true);
    compositor.focus(others[0]);
    wait_until("the window minimized", || {
        compositor.window(ids[0]).minimized
    });
    let bar = 0..panel.usable_top();
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(bar.clone());
        icon.is_some()
    });
    let (x, y) = icon.expect("the icon");
    compositor.right_click(x, y);
    wait_until("the menu to open", || panel.card_top(x).is_some());
    compositor.settle();
    let lines = panel.card_lines(x);
    compositor.click(panel.card_middle(lines[0]), lines[0]);
    wait_until("the app to hear Open chosen", || {
        !app.calls_to("Event").is_empty()
    });
    windows[0].ask_focus();
    wait_until("the window restored and focused", || {
        let info = compositor.window(ids[0]);
        !info.minimized && info.focused
    });
}

#[test]
fn the_bar_is_as_tall_as_set_and_its_buttons_with_it() {
    let panel =
        Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| panel.height = 56));
    wait_until("the bar 56 high", || panel.usable_top() == 56);
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let clock = (width / 2, 50);
    assert_eq!(panel.menu_top(clock.0), None);
    compositor.click(clock.0, clock.1);
    wait_until("the calendar open", || panel.menu_top(clock.0).is_some());
}

#[test]
fn a_device_type_changed_while_running_gives_the_shell_its_defaults() {
    let panel = Panel::start();
    let output = || panel.session.compositor().outputs().remove(0);
    let dock_room = || {
        let output = output();
        output.height - (output.usable.y + output.usable.height)
    };
    wait_until("the desktop's bar and dock", || {
        panel.usable_top() == 32 && dock_room() > 0
    });
    let set = |device_type| {
        (panel.session.config())
            .update::<DeviceSettings>(|device| device.device_type = device_type)
            .unwrap();
    };
    set(DeviceType::Tablet);
    wait_until("the tablet's bar 40 high beside the dock", || {
        panel.usable_top() == 40 && dock_room() > 0
    });
}

#[test]
fn a_tray_menu_opens_its_submenus() {
    let panel = Panel::start();
    let app = tray_app_with_menu(
        &panel,
        TRAY_APP,
        TRAY_ID,
        &[
            menu_entry(1, Some("Open"), &[]),
            menu_entry(2, Some("More"), &[menu_entry(3, Some("Deeper"), &[])]),
        ],
    );
    let compositor = panel.session.compositor();
    let bar = 0..panel.usable_top();
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(bar.clone());
        icon.is_some()
    });
    let (x, y) = icon.expect("the icon");
    compositor.right_click(x, y);
    wait_until("the menu to open", || panel.card_top(x).is_some());
    compositor.settle();
    let lines = panel.card_lines(x);
    compositor.click(panel.card_middle(lines[1]), lines[1]);
    compositor.settle();
    wait_until("the submenu", || panel.card_lines(x).len() == 2);
    let lines = panel.card_lines(x);
    compositor.click(panel.card_middle(lines[1]), lines[1]);
    wait_until("the app to hear Deeper chosen", || {
        app.calls_to("Event").iter().any(|call| {
            call.parameters
                .get::<(i32, String, glib::Variant, u32)>()
                .is_some_and(|(id, event, _, _)| id == 3 && event == "clicked")
        })
    });
    let complaints: Vec<String> = panel
        .shell
        .heard()
        .into_iter()
        .filter(|line| line.contains("CRITICAL"))
        .collect();
    assert!(complaints.is_empty(), "GTK complained: {complaints:?}");
}

#[test]
fn tray_icons_come_back_with_the_shell_started_again() {
    let mut panel = Panel::start();
    let app = tray_app(&panel, &["Open"]);
    let bar = 0..panel.usable_top();
    wait_until("the icon in the bar", || {
        panel.red_icon(bar.clone()).is_some()
    });
    panel.shell.terminate();
    let bus = panel.session.session_bus();
    let connection = bus.connect();
    wait_until("the tray to go", || !bus.has_owner(&connection, WATCHER));
    panel.shell = panel.session.client(panel.session.command(SHELL));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !bus.has_owner(&connection, WATCHER) {
        assert!(
            std::time::Instant::now() < deadline,
            "the tray never came back"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    app.connection()
        .call_sync(
            Some(WATCHER),
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
            Some(&(TRAY_APP,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the icon registered again");
    wait_until("the icon back in the bar", || {
        panel.red_icon(bar.clone()).is_some()
    });
}

#[test]
fn a_tray_icon_goes_with_its_app() {
    let panel = Panel::start();
    let app = tray_app(&panel, &["Open"]);
    let bar = 0..panel.usable_top();
    wait_until("the icon in the bar", || {
        panel.red_icon(bar.clone()).is_some()
    });
    let connection = panel.session.session_bus().connect();
    let listed = || {
        connection
            .call_sync(
                Some(WATCHER),
                "/StatusNotifierWatcher",
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&(WATCHER, "RegisteredStatusNotifierItems").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the watcher's icons")
            .child_value(0)
            .as_variant()
            .and_then(|listed| listed.get::<Vec<String>>())
            .expect("a list of icons")
    };
    assert_eq!(listed().len(), 1, "{:?}", listed());
    drop(app);
    wait_until("the icon to go", || panel.red_icon(bar.clone()).is_none());
    assert!(listed().is_empty(), "{:?}", listed());
}

#[test]
fn a_tray_icon_goes_behind_the_chevron_and_back() {
    let panel = Panel::start();
    let _app = tray_app(&panel, &["Open"]);
    let compositor = panel.session.compositor();
    let bar = 0..panel.usable_top();
    let below = panel.usable_top()..panel.usable_top() + 200;
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(bar.clone());
        icon.is_some()
    });
    let (x, y) = icon.expect("the icon");
    compositor.right_click(x, y);
    wait_until("the menu to open", || panel.card_top(x).is_some());
    compositor.settle();
    let hide = *panel.card_lines(x).last().expect("a line");
    compositor.click(panel.card_middle(hide), hide);
    wait_until("the icon to leave the bar", || {
        panel.red_icon(bar.clone()).is_none()
    });
    // Owned by this test client independently of the icon name.
    let kept = panel.hidden_tray_items();
    assert!(
        kept.len() == 1 && !kept.iter().any(|item| item == TRAY_ID),
        "{kept:?}"
    );

    // The chevron takes about the room the icon had.
    compositor.click(x, y);
    let mut behind = None;
    wait_until("the icon behind the chevron", || {
        behind = panel.red_icon(below.clone());
        behind.is_some()
    });
    compositor.settle();
    let (x, y) = behind.expect("the icon");
    let before = panel.screenshot();
    let height = i32::try_from(before.height).expect("a height");
    let chevron_bottom = (y + 12..height)
        .find(|&row| !Panel::on_card(&before, x, row))
        .expect("the chevron's card to end");
    compositor.right_click(x, y);
    wait_until("its menu to open", || {
        panel.card_top_below(x, chevron_bottom).is_some()
    });
    compositor.settle();
    let image = panel.screenshot();
    let top = panel.card_top_below(x, chevron_bottom).expect("a menu");
    // Under the icon's button, the chevron's card ends and what is behind
    // shows before the menu.
    assert!(
        (y + 12..top).any(|row| image.pixel(x, row).iter().all(|&channel| channel > 0x70)),
        "the menu at {top} covers the chevron's card"
    );
    let lines = panel.card_lines_below(x, chevron_bottom);
    let (left, right) = panel.card_ends(lines[0]);
    let width = right - left + 1;
    assert!(
        width < TRAY_MENU_WIDTH / 2,
        "a menu of short labels is {width} wide"
    );
    let show = *lines.last().expect("a line");
    compositor.click(panel.card_middle(show), show);
    wait_until("the icon back in the bar", || {
        panel.red_icon(bar.clone()).is_some()
    });
    assert!(panel.hidden_tray_items().is_empty());
}

#[test]
fn an_icon_hidden_stays_hidden_when_its_app_calls_it_another_way_next_time() {
    let panel = Panel::start();
    let _first = tray_app_calling_it(&panel, TRAY_APP, "run-1", &["Open"]);
    let compositor = panel.session.compositor();
    let bar = 0..panel.usable_top();
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(bar.clone());
        icon.is_some()
    });
    let (x, y) = icon.expect("the icon");
    compositor.right_click(x, y);
    wait_until("the menu to open", || panel.card_top(x).is_some());
    compositor.settle();
    let hide = *panel.card_lines(x).last().expect("a line");
    compositor.click(panel.card_middle(hide), hide);
    wait_until("the icon to leave the bar", || {
        panel.red_icon(bar.clone()).is_none()
    });

    // The same app again, as another run of it would come back.
    let _again = tray_app_calling_it(&panel, "org.example.Tray.Again", "run-2", &["Open"]);
    let behind = panel.usable_top()..panel.usable_top() + 200;
    // Behind the chevron, which takes about the room the icon had.
    compositor.click(x, y);
    wait_until("both icons behind the chevron", || {
        let image = panel.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        let red_pixels = behind
            .clone()
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .filter(|&(x, y)| red(image.pixel(x, y)))
            .count();
        // Two icons of 16 by 16.
        red_pixels >= 2 * 16 * 16
    });
    assert!(panel.red_icon(bar).is_none());
}

const KEYBOARD_LAYOUT: (i32, i32) = (891, 16);
const RUSSIAN: (i32, i32) = (875, 93);

fn layout_name(panel: &Panel) -> Vec<(i32, i32)> {
    let image = panel.screenshot();
    (878..905)
        .flat_map(|x| (8..25).map(move |y| (x, y)))
        .filter(|&(x, y)| image.pixel(x, y)[0] > 0x80)
        .collect()
}

fn with_two_layouts() -> Panel {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Keyboard>(|keyboard| {
                keyboard.layouts = vec!["us".to_owned(), "ru".to_owned()];
            })
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Solid),
    );
    wait_until("the keyboard layout on the bar", || {
        !layout_name(&panel).is_empty()
    });
    panel.session.compositor().settle();
    panel
}

#[test]
fn the_keyboard_layout_goes_after_the_tray() {
    let panel = with_two_layouts();
    let _app = tray_app(&panel, &["Open"]);
    let mut icon = None;
    wait_until("the icon in the bar", || {
        icon = panel.red_icon(0..panel.usable_top());
        icon.is_some()
    });
    panel.session.compositor().settle();
    let (x, _) = icon.expect("the icon");
    let name = layout_name(&panel);
    assert!(!name.is_empty() && name.iter().all(|&(left, _)| left > x + 8));
}

#[test]
fn the_layout_menu_reads_at_the_size_of_other_menus() {
    let panel = with_two_layouts();
    let name = layout_name(&panel);
    let (x, y) = name[name.len() / 2];
    panel.session.compositor().click(x, y);
    // The rows the first choice's name inks, "English (US)" from the
    // parenthesis down past the g: a small key's letters ink far fewer.
    let inked = || {
        let image = panel.screenshot();
        (55..100)
            .filter(|&y| (841..922).any(|x| image.pixel(x, y)[0] > 0xC0))
            .count()
    };
    wait_until("the menu open", || inked() > 0);
    panel.session.compositor().settle();
    let rows = inked();
    assert!(rows >= 11, "{rows} rows");
}

#[test]
fn the_layout_s_name_is_in_the_middle_of_its_button() {
    let panel = with_two_layouts();
    let compositor = panel.session.compositor();
    compositor.move_pointer(KEYBOARD_LAYOUT.0, KEYBOARD_LAYOUT.1);
    compositor.settle();
    let image = panel.screenshot();
    // The name inks light; the button lit under the pointer, dim.
    let (mut name, mut button) = (Vec::new(), Vec::new());
    for x in 860..920 {
        for y in 0..32 {
            match image.pixel(x, y)[0] {
                0x81.. => name.push((x, y)),
                0x1A..=0x80 => button.push((x, y)),
                _ => {}
            }
        }
    }
    let middle = |points: &[(i32, i32)], axis: fn(&(i32, i32)) -> i32| {
        let low = points.iter().map(axis).min().expect("something drawn");
        let high = points.iter().map(axis).max().expect("something drawn");
        f64::from(low + high) / 2.0
    };
    let across = middle(&name, |point| point.0) - middle(&button, |point| point.0);
    let down = middle(&name, |point| point.1) - middle(&button, |point| point.1);
    assert!(across.abs() <= 1.0, "{across} px aside");
    assert!(down.abs() <= 1.5, "{down} px up or down");
    // Letters alone, with no ring drawn around them.
    let tall = name.iter().map(|point| point.1).max().unwrap_or_default()
        - name.iter().map(|point| point.1).min().unwrap_or_default();
    assert!(tall <= 12, "{tall} px tall");
}

#[test]
fn a_single_keyboard_layout_is_not_shown() {
    let panel = Panel::start();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(layout_name(&panel).is_empty());
}

#[test]
fn the_keyboard_layout_is_switched_from_its_menu() {
    let panel = with_two_layouts();
    let compositor = panel.session.compositor();
    compositor.click(KEYBOARD_LAYOUT.0, KEYBOARD_LAYOUT.1);
    wait_until("the layouts' menu", || {
        panel.screenshot().pixel(RUSSIAN.0, RUSSIAN.1 - 20) == CARD
    });
    compositor.click(RUSSIAN.0, RUSSIAN.1);
    wait_until("Russian in use", || {
        compositor.keyboard_layouts(None).1 == 2
    });
}

#[test]
fn the_keyboard_layout_follows_a_switch_made_elsewhere() {
    let panel = with_two_layouts();
    let english = layout_name(&panel);
    panel.session.compositor().keyboard_layouts(Some(2));
    wait_until("the bar to show the other layout", || {
        let now = layout_name(&panel);
        !now.is_empty() && now != english
    });
}

fn keyboard_toggle(panel: &Panel) -> Option<(i32, i32)> {
    let image = panel.screenshot();
    (0..80)
        .flat_map(|x| (4..28).map(move |y| (x, y)))
        .find(|&(x, y)| image.pixel(x, y)[0] > 0x80)
}

#[test]
fn the_on_screen_keyboard_toggle_shows_while_there_are_keys_and_brings_them_up_and_down() {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[("start", "on-screen-keyboard")]);
            })
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Solid),
    );
    let compositor = panel.session.compositor();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(keyboard_toggle(&panel), None, "shown with no keys");
    let _keys = Keys::open(compositor, 200, 0x30_A040);
    let mut toggle = None;
    wait_until("the toggle on the bar", || {
        toggle = keyboard_toggle(&panel);
        toggle.is_some()
    });
    let (x, y) = toggle.expect("the toggle");
    compositor.click(x, y);
    wait_until("the keys up", || compositor.on_screen_keyboard(None));
    compositor.click(x, y);
    wait_until("the keys down", || !compositor.on_screen_keyboard(None));
    // Brought up elsewhere, the toggle is on, and sends them down.
    compositor.on_screen_keyboard(Some(Switch::On));
    compositor.settle();
    std::thread::sleep(Duration::from_millis(300));
    compositor.click(x, y);
    wait_until("the keys down", || !compositor.on_screen_keyboard(None));
}

const PRIVACY_PATH: &str = "/org/meridian/Privacy";
const PRIVACY_XML: &str = r#"<node><interface name="org.meridian.Privacy">
  <property name="Recording" type="as" access="read"/>
  <property name="Filming" type="b" access="read"/>
  <property name="SharingScreen" type="b" access="read"/>
</interface></node>"#;

fn privacy(panel: &Panel) -> Service {
    Service::builder("org.meridian.Daemon")
        .properties(
            PRIVACY_PATH,
            PRIVACY_XML,
            &[
                ("Recording", Vec::<String>::new().to_variant()),
                ("Filming", false.to_variant()),
                ("SharingScreen", false.to_variant()),
            ],
        )
        .start(panel.session.session_bus().address())
}

fn warning_columns(panel: &Panel) -> Vec<i32> {
    let image = panel.screenshot();
    let middle = i32::try_from(image.width).expect("a width") / 2;
    (middle..middle + 160)
        .filter(|&x| {
            let [r, g, b] = image.pixel(x, 16);
            r > 0xB0 && g > 0x70 && g < r && b < 0x40
        })
        .collect()
}

#[test]
fn an_app_recording_sound_shows_beside_the_clock_until_it_stops() {
    let panel = Panel::start();
    let daemon = privacy(&panel);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(warning_columns(&panel).is_empty());
    daemon
        .properties(PRIVACY_PATH)
        .set("Recording", vec!["Recorder"].to_variant());
    wait_until("the microphone beside the clock", || {
        !warning_columns(&panel).is_empty()
    });
    let microphone = warning_columns(&panel).len();
    daemon
        .properties(PRIVACY_PATH)
        .set("SharingScreen", true.to_variant());
    wait_until("the screen shared beside it", || {
        warning_columns(&panel).len() > microphone
    });
    daemon
        .properties(PRIVACY_PATH)
        .set("Recording", Vec::<String>::new().to_variant());
    daemon
        .properties(PRIVACY_PATH)
        .set("SharingScreen", false.to_variant());
    wait_until("nothing beside the clock", || {
        warning_columns(&panel).is_empty()
    });
}

#[test]
fn a_sandboxed_app_recording_is_named_by_its_entry() {
    let panel = Panel::start_in(Panel::builder().accessible());
    let applications = panel.session.directory().join("data/applications");
    fs::write(
        applications.join("org.example.Boxed.desktop"),
        "[Desktop Entry]\nType=Application\nName=Boxed Recorder\nExec=true\n",
    )
    .expect("the app installed");
    let daemon = privacy(&panel);
    daemon
        .properties(PRIVACY_PATH)
        .set("Recording", vec!["org.example.Boxed"].to_variant());
    wait_until("the app named beside the clock", || {
        let views = panel.session.access().views("meridian-shell");
        views
            .iter()
            .any(|view| view.name == "Microphone in use by Boxed Recorder")
    });
}

fn warned_at(image: &Image, points: impl IntoIterator<Item = (i32, i32)>) -> bool {
    points.into_iter().any(|(x, y)| {
        let [r, g, b] = image.pixel(x, y);
        r > 0xB0 && g > 0x70 && g < r && b < 0x40
    })
}

#[test]
fn without_privacy_on_the_bar_the_control_center_button_shows_what_apps_do() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[
            ("start", "search"),
            ("center", "clock"),
            ("end", "control-center"),
        ]);
    }));
    let daemon = privacy(&panel);
    std::thread::sleep(Duration::from_millis(500));
    let at_end = || {
        let image = panel.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        warned_at(&image, (width - 240..width).map(|x| (x, 16)))
    };
    assert!(!at_end());
    daemon
        .properties(PRIVACY_PATH)
        .set("Recording", vec!["Recorder"].to_variant());
    wait_until("the microphone on the Control Center button", at_end);
    assert!(
        warning_columns(&panel).is_empty(),
        "a pill beside the clock"
    );
    daemon
        .properties(PRIVACY_PATH)
        .set("Recording", Vec::<String>::new().to_variant());
    wait_until("nothing on the Control Center button", || !at_end());
}

#[test]
fn over_a_fullscreen_window_a_chip_shows_while_an_app_records() {
    let panel = Panel::start();
    let daemon = privacy(&panel);
    daemon
        .properties(PRIVACY_PATH)
        .set("Recording", vec!["Recorder"].to_variant());
    wait_until("the microphone beside the clock", || {
        !warning_columns(&panel).is_empty()
    });
    // At the top right corner of the display, under the bar's height.
    let chip = || {
        let image = panel.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        warned_at(
            &image,
            (width - 100..width - 8).flat_map(|x| (8..28).map(move |y| (x, y))),
        )
    };
    assert!(!chip(), "a chip over the bar");
    let (_windows, ids) = panel.open("first", 1);
    let compositor = panel.session.compositor();
    compositor.fullscreen(ids[0], true);
    wait_until("the chip over the window", chip);
    daemon
        .properties(PRIVACY_PATH)
        .set("Recording", Vec::<String>::new().to_variant());
    wait_until("the chip gone with the microphone", || !chip());
    daemon
        .properties(PRIVACY_PATH)
        .set("Recording", vec!["Recorder"].to_variant());
    wait_until("the chip again", chip);
    compositor.fullscreen(ids[0], false);
    wait_until("the chip gone with the window", || !chip());
}

const SHARING_PATH: &str = "/org/meridian/Sharing";
const SHARING_XML: &str = r#"<node><interface name="org.meridian.Sharing">
  <method name="Stop"/>
  <property name="Controlled" type="b" access="read"/>
</interface></node>"#;

fn controlling_portal(panel: &Panel) -> Service {
    Service::builder("org.freedesktop.impl.portal.desktop.meridian")
        .object_with_properties(
            SHARING_PATH,
            SHARING_XML,
            &[("Controlled", true.to_variant())],
            |call, properties| {
                if call.method == "Stop" {
                    properties.set("Controlled", false.to_variant());
                }
                Ok(None)
            },
        )
        .start(panel.session.session_bus().address())
}

#[test]
fn only_a_streams_bar_shows_it_with_a_stop_in_a_menu() {
    let panel = Panel::start();
    let _daemon = privacy(&panel);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(warning_columns(&panel).is_empty());
    let compositor = panel.session.compositor();
    let display = compositor.plug("STREAM-1");
    let columns = || -> Vec<i32> {
        let image = compositor.screenshot_of("STREAM-1");
        (0..i32::try_from(image.width).expect("a width"))
            .filter(|&x| {
                let [r, g, b] = image.pixel(x, 16);
                r > 0xB0 && g > 0x70 && g < r && b < 0x40
            })
            .collect()
    };
    wait_until("the pill on the stream's bar", || !columns().is_empty());
    assert!(warning_columns(&panel).is_empty(), "a pill on the monitor");
    let pill = columns();
    let x = pill[pill.len() / 2];
    compositor.click(display.x + x, display.y + 16);
    wait_until("the menu's card", || {
        let image = compositor.screenshot_of("STREAM-1");
        (panel.usable_top()..panel.usable_top() + 100).any(|y| Panel::on_card(&image, x, y))
    });
}

#[test]
fn remote_control_shows_beside_the_clock_and_stops_from_its_menu() {
    let panel = Panel::start();
    let _daemon = privacy(&panel);
    let portal = controlling_portal(&panel);
    wait_until("remote control beside the clock", || {
        !warning_columns(&panel).is_empty()
    });
    let columns = warning_columns(&panel);
    let x = columns[columns.len() / 2];
    let compositor = panel.session.compositor();
    compositor.click(x, 16);
    wait_until("the menu to open", || panel.menu_top(x).is_some());
    compositor.settle();
    // One item: the middle of the card is on it.
    let top = panel.menu_top(x).expect("a menu");
    let image = panel.screenshot();
    let bottom = (top..top + 100)
        .find(|&y| !Panel::on_card(&image, x, y))
        .expect("the card's bottom");
    compositor.click(x, i32::midpoint(top, bottom));
    wait_until("the portal told to stop", || {
        !portal.calls_to("Stop").is_empty()
    });
    wait_until("nothing beside the clock", || {
        warning_columns(&panel).is_empty()
    });
}

#[test]
fn a_microphone_alone_opens_no_menu() {
    let panel = Panel::start();
    let daemon = privacy(&panel);
    daemon
        .properties(PRIVACY_PATH)
        .set("Recording", vec!["Recorder"].to_variant());
    wait_until("the microphone beside the clock", || {
        !warning_columns(&panel).is_empty()
    });
    let columns = warning_columns(&panel);
    let x = columns[columns.len() / 2];
    panel.session.compositor().click(x, 16);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(panel.menu_top(x).is_none());
}

#[test]
fn a_city_kept_has_its_time_under_the_month() {
    let panel = Panel::start();
    panel.click_clock();
    let bare = panel.calendar_bottom();
    panel.click_clock();
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| panel.world_clocks = vec!["Asia/Tokyo".to_owned()])
        .expect("the panel's settings written");
    panel.click_clock();
    wait_until("Tokyo's time to show", || {
        panel.calendar_bottom() > bare + 30
    });
}

#[test]
fn week_numbers_are_a_column_before_the_days() {
    let panel = Panel::start();
    let width = |panel: &Panel| {
        let (left, right) = panel.card_ends(panel.calendar_bottom() - 100);
        right - left
    };
    panel.click_clock();
    let bare = width(&panel);
    panel.click_clock();
    (panel.session.config())
        .update(|panel: &mut groups::Panel| panel.week_numbers = true)
        .expect("the panel's settings written");
    panel.click_clock();
    wait_until("a column of week numbers", || width(&panel) > bare);
}

#[test]
fn the_calendar_keeps_its_size_from_month_to_month() {
    let panel = Panel::start();
    let compositor = panel.session.compositor();
    panel.click_clock();
    let size = || {
        let bottom = panel.calendar_bottom();
        (panel.card_ends(bottom - 100), bottom)
    };
    let first = size();
    let top = panel
        .menu_top(compositor.outputs()[0].width / 2)
        .expect("the calendar open");
    // The arrow on to the next month, at the end of the month's title.
    let next = (first.0.1 - 29, top + 86);
    for _ in 0..12 {
        compositor.click(next.0, next.1);
        compositor.settle();
        assert_eq!(size(), first);
    }
}

fn accented([red, green, blue]: [u8; 3]) -> bool {
    let least = u16::from(green.min(blue));
    least > 90 && least > u16::from(red) + 60
}

fn today_rim(panel: &Panel) -> ((i32, i32), f64) {
    let image = panel.screenshot();
    // Under the bar, where the shown workspace is in the accent too.
    let accent: Vec<(i32, i32)> = (panel.usable_top()..400)
        .flat_map(|y| (0..image.width.cast_signed()).map(move |x| (x, y)))
        .filter(|&(x, y)| accented(image.pixel(x, y)))
        .collect();
    let left = accent.iter().map(|&(x, _)| x).min().expect("today drawn");
    let edge: Vec<i32> = accent
        .iter()
        .filter(|&&(x, _)| x == left)
        .map(|&(_, y)| y)
        .collect();
    let y = edge[edge.len() / 2];
    (
        (left, y),
        luminance(image.pixel(left, y)) - luminance(image.pixel(left + 5, y)),
    )
}

#[test]
fn today_is_set_into_the_calendar_s_glass_chosen_or_not() {
    let panel = glass_panel();
    panel.click_clock();
    std::thread::sleep(Duration::from_millis(300));
    panel.session.compositor().settle();
    let ((left, y), rim) = today_rim(&panel);
    assert!(rim > 0.02, "today's rim {rim:.3} lighter than its fill");
    // A day a week away, in the grid whatever the day.
    let day = jiff::ZonedDateTime::now().day();
    let other = if day > 7 {
        y - DAY_WIDTH
    } else {
        y + DAY_WIDTH
    };
    let compositor = panel.session.compositor();
    compositor.click(left + DAY_WIDTH / 2, other);
    compositor.move_pointer(10, 500);
    std::thread::sleep(Duration::from_millis(300));
    compositor.settle();
    let (_, rim) = today_rim(&panel);
    assert!(
        rim > 0.02,
        "today's rim {rim:.3} lighter than its fill, another day chosen"
    );
}

fn put_applet(session: &Session, name: &str, script: &str) -> PathBuf {
    let folder = session.directory().join("data/meridian/applets").join(name);
    fs::create_dir_all(&folder).expect("the applet's folder");
    fs::write(
        folder.join("applet.ini"),
        format!("[Applet]\nId=someone/{name}\nName={name}\nExec=run\n"),
    )
    .expect("the manifest");
    let run = folder.join("run");
    fs::write(&run, format!("#!/bin/sh\n{script}")).expect("the program");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).expect("the program runs");
    folder
}

fn with_applet(name: &str, script: &str) -> (Panel, PathBuf) {
    Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone(name)),
        |session| put_applet(session, name, script),
    )
}

fn applet_alone(name: &str) -> impl FnOnce(&mut groups::Panel) + 'static {
    let instance = format!("someone/{name}");
    move |panel| {
        panel.layouts = groups::Panel::laid_out(&[("start", &instance)]);
        let local = groups::EnabledApplet {
            source: "local".to_owned(),
            commit: String::new(),
        };
        panel.enabled_applets = BTreeMap::from([(instance, local)]);
    }
}

fn read(path: &std::path::Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn an_applet_s_program_is_started_again_by_its_instance() {
    let (panel, _) = with_applet(
        "restarted",
        "echo started >> \"$HOME/starts\"\nexec cat > /dev/null\n",
    );
    let starts = panel.session.directory().join("starts");
    wait_until("it started", || read(&starts).lines().count() == 1);
    panel.activate_with("restart-applet", vec!["someone/other".to_variant()]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        read(&starts).lines().count(),
        1,
        "another instance's started"
    );
    panel.activate_with("restart-applet", vec!["someone/restarted".to_variant()]);
    wait_until("it started again", || read(&starts).lines().count() == 2);
}

#[test]
fn an_applet_in_a_folder_is_started_again_once_its_program_is_edited() {
    let (panel, folder) = with_applet(
        "edited",
        "echo started >> \"$HOME/starts\"\nexec cat > /dev/null\n",
    );
    let starts = panel.session.directory().join("starts");
    wait_until("it started", || read(&starts).lines().count() == 1);
    let run = folder.join("run");
    let mut program = fs::read_to_string(&run).expect("the program");
    program.push_str("# edited\n");
    fs::write(&run, program).expect("the program edited");
    wait_until("it started again", || read(&starts).lines().count() == 2);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(
        read(&starts).lines().count(),
        2,
        "started again more than once"
    );
}

#[test]
fn an_applet_in_a_folder_is_read_again_once_its_manifest_is_edited() {
    let (panel, folder) = with_applet(
        "reread",
        "while read -r line; do echo \"$line\" >> \"$HOME/events\"; done\n",
    );
    let events = panel.session.directory().join("events");
    wait_until("its settings", || read(&events).contains("\"settings\""));
    let manifest = folder.join("applet.ini");
    let mut text = fs::read_to_string(&manifest).expect("the manifest");
    text.push_str("[Setting city]\nType=text\nName=City\nDefault=Paris\n");
    fs::write(&manifest, text).expect("the manifest edited");
    wait_until("the setting it gained", || read(&events).contains("Paris"));
}

#[test]
fn an_applet_that_is_a_program_hears_what_is_done_with_it() {
    let (panel, folder) = with_applet(
        "echo",
        "echo '{\"icon\": \"weather-clear-symbolic\", \"label\": \"Hi\", \
         \"menu\": [{\"id\": \"refresh\", \"label\": \"Refresh\"}]}'\n\
         while read -r line; do echo \"$line\" >> events; done\n",
    );
    let events = folder.join("events");
    wait_until("the settings sent first", || {
        read(&events).starts_with("{\"event\":\"settings\"")
    });
    let compositor = panel.session.compositor();
    let x = 30;
    compositor.right_click(x, 16);
    wait_until("its menu", || panel.menu_top(x).is_some());
    let top = panel.menu_top(x).expect("a menu");
    compositor.click(x, top + 22);
    wait_until("the pick heard", || {
        read(&events).contains("{\"event\":\"menu\",\"id\":\"refresh\"}")
    });
}

#[test]
fn an_applet_that_is_a_program_hears_the_wheel() {
    let (panel, folder) = with_applet(
        "wheel",
        "echo '{\"icon\": \"weather-clear-symbolic\"}'\n\
         while read -r line; do echo \"$line\" >> events; done\n",
    );
    let events = folder.join("events");
    wait_until("the applet running", || !read(&events).is_empty());
    let compositor = panel.session.compositor();
    compositor.move_pointer(30, 16);
    compositor.settle();
    compositor.scroll(0.0, 1.0);
    wait_until("the wheel heard", || {
        read(&events).contains("{\"dx\":0.0,\"dy\":1.0,\"event\":\"scroll\"}")
    });
}

#[test]
fn an_applet_that_is_a_program_shows_its_card() {
    let (panel, folder) = with_applet(
        "card",
        "echo '{\"label\": \"Card\", \"card\": {\"widgets\": [{\"type\": \"buttons\", \
         \"buttons\": [{\"id\": \"go\", \"label\": \"Go\"}]}]}}'\n\
         while read -r line; do echo \"$line\" >> events; done\n",
    );
    let events = folder.join("events");
    wait_until("the applet running", || !read(&events).is_empty());
    let compositor = panel.session.compositor();
    compositor.click(30, 16);
    wait_until("its card", || panel.menu_top(30).is_some());
    let top = panel.menu_top(30).expect("a card");
    let (left, right) = panel.card_ends(top + 30);
    compositor.click(left.midpoint(right), top + 30);
    wait_until("the button heard", || {
        read(&events).contains("{\"event\":\"card\",\"id\":\"go\"}")
    });
}

#[test]
fn an_applet_card_drops_sliders_with_invalid_bounds_without_panicking() {
    let (panel, folder) = with_applet(
        "badslider",
        "echo '{\"label\": \"Card\", \"card\": {\"widgets\": [{\"type\": \"slider\", \
         \"id\": \"bad\", \"min\": 2}, {\"type\": \"buttons\", \
         \"buttons\": [{\"id\": \"go\", \"label\": \"Go\"}]}]}}'\n\
         while read -r line; do echo \"$line\" >> events; done\n",
    );
    let events = folder.join("events");
    wait_until("the applet running", || !read(&events).is_empty());
    let compositor = panel.session.compositor();
    compositor.click(30, 16);
    wait_until("its card", || panel.menu_top(30).is_some());
    let top = panel.menu_top(30).expect("a card");
    let (left, right) = panel.card_ends(top + 30);
    compositor.click(left.midpoint(right), top + 30);
    compositor.settle();
    let bus = panel.session.session_bus();
    let connection = bus.connect();
    assert!(
        bus.has_owner(&connection, "org.meridian.Shell"),
        "meridian-shell crashed on invalid slider"
    );
    wait_until("the button heard", || {
        read(&events).contains("{\"event\":\"card\",\"id\":\"go\"}")
    });
}

#[test]
fn an_applet_that_is_a_program_shows_its_card_without_widgets_it_does_not_know() {
    let (panel, folder) = with_applet(
        "future",
        "echo '{\"card\": {\"widgets\": [{\"type\": \"future\"}, \
         {\"type\": \"buttons\", \"buttons\": [{\"id\": \"go\", \"label\": \"Go\"}]}]}}'\n\
         while read -r line; do echo \"$line\" >> events; case \"$line\" in *closed*) \
         echo '{\"card\": {\"widgets\": [{\"type\": \"buttons\", \
         \"buttons\": [{\"id\": \"go\", \"label\": \"Go\"}]}]}}'; echo replaced >> events;; esac; done\n",
    );
    let events = folder.join("events");
    wait_until("the applet running", || !read(&events).is_empty());
    let compositor = panel.session.compositor();
    let height = || {
        wait_until("its card", || {
            compositor.click(30, 16);
            compositor.settle();
            panel.menu_top(30).is_some()
        });
        let top = panel.menu_top(30).expect("a card");
        let (left, _) = panel.card_ends(top + 30);
        let image = panel.screenshot();
        let bottom = (top + 30..top + 300)
            .find(|&y| !Panel::on_card(&image, left + 14, y))
            .expect("the card's bottom");
        compositor.tap("Escape");
        wait_until("the card to close", || panel.menu_top(30).is_none());
        bottom - top
    };
    let with_unknown = height();
    wait_until("the card without it", || read(&events).contains("replaced"));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(height(), with_unknown);
}

fn open_card(panel: &Panel) -> i32 {
    let compositor = panel.session.compositor();
    wait_until("its card", || {
        compositor.click(30, 16);
        compositor.settle();
        (0..20).any(|_| {
            let open = panel.menu_top(30).is_some();
            if !open {
                std::thread::sleep(Duration::from_millis(100));
            }
            open
        })
    });
    // Its widgets drawn, after the card's first frame.
    std::thread::sleep(Duration::from_millis(300));
    panel.menu_top(30).expect("a card")
}

#[test]
fn an_applet_card_shows_levels_and_graphs() {
    let (panel, _) = with_applet(
        "levels",
        "echo '{\"card\": {\"widgets\": [\
         {\"type\": \"progress\", \"value\": 1.0, \"level\": \"error\"}, \
         {\"type\": \"graph\", \"values\": [0.2, 0.9, 0.5, 1.0], \"level\": \"success\", \"guide\": 0.5}]}}'\n\
         exec cat > /dev/null\n",
    );
    let top = open_card(&panel);
    let (left, right) = panel.card_ends(top + 30);
    let image = panel.screenshot();
    let on_card = |signal: fn([u8; 3]) -> bool| {
        (left..right).any(|x| (top..top + 150).any(|y| signal(image.pixel(x, y))))
    };
    assert!(
        on_card(|[red, green, blue]| u16::from(red) > u16::from(green.max(blue)) + 80),
        "no progress in the error's red"
    );
    assert!(
        on_card(|[red, green, blue]| u16::from(green) > u16::from(red) + 60 && green > blue),
        "no graph in the success's green"
    );
}

#[test]
fn an_applet_card_shows_a_row_s_value_and_buttons_by_its_title() {
    let (panel, folder) = with_applet(
        "readout",
        "echo '{\"card\": {\"title\": \"T\", \"busy\": true, \
         \"title_buttons\": [{\"id\": \"refresh\", \"icon\": \"view-refresh-symbolic\"}], \
         \"widgets\": [{\"type\": \"row\", \"title\": \"i\", \"value\": \"WWWW\"}]}}'\n\
         while read -r line; do echo \"$line\" >> events; done\n",
    );
    let events = folder.join("events");
    wait_until("the applet running", || !read(&events).is_empty());
    // Its spinner turning, the session never rests.
    panel.session.compositor().click(30, 16);
    wait_until("its card", || panel.menu_top(30).is_some());
    std::thread::sleep(Duration::from_millis(300));
    let top = panel.menu_top(30).expect("a card");
    let (left, right) = panel.card_ends(top + 30);
    let lines = panel.card_lines(30);
    let [title_line, row_line] = lines[..] else {
        panic!("the card's lines are {lines:?}");
    };
    let image = panel.screenshot();
    // The runs of lit columns along `y`, give or take a few rows.
    let runs = |y: i32, xs: std::ops::Range<i32>| {
        let mut runs: Vec<(i32, i32)> = Vec::new();
        for x in xs {
            if (y - 6..y + 6).any(|y| Panel::lit(&image, x, y)) {
                match runs.last_mut() {
                    Some(run) if run.1 == x => run.1 = x + 1,
                    _ => runs.push((x, x + 1)),
                }
            }
        }
        runs
    };
    let middle = left.midpoint(right);
    let value = runs(row_line, middle..right);
    assert!(
        value.first().is_some_and(|run| run.0 > middle + 40),
        "the value is not at the row's end: {value:?}"
    );
    let by_title = runs(title_line, middle..right);
    // The button last; the spinner's arc, turning, can show as more runs.
    let button = *by_title.last().expect("a button by the title");
    assert!(
        by_title[..by_title.len() - 1]
            .iter()
            .any(|run| run.1 > button.0 - 40),
        "no spinner beside the button: {by_title:?}"
    );
    panel
        .session
        .compositor()
        .click(button.0.midpoint(button.1), title_line);
    wait_until("the button by the title heard", || {
        read(&events).contains("{\"event\":\"card\",\"id\":\"refresh\"}")
    });
}

#[test]
fn an_applet_card_widget_shows_its_tooltip() {
    let (panel, _) = with_applet(
        "tip",
        "echo '{\"card\": {\"widgets\": [\
         {\"type\": \"label\", \"text\": \"Disk\", \"tooltip\": \"WWWWWWWW\"}]}}'\n\
         exec cat > /dev/null\n",
    );
    let top = open_card(&panel);
    let (left, right) = panel.card_ends(top + 30);
    let line = panel.card_lines(30)[0];
    let compositor = panel.session.compositor();
    compositor.move_pointer(left + 30, line);
    // White words under the label, where the card has none.
    wait_until("the tooltip", || {
        let image = panel.screenshot();
        (line + 12..line + 120).any(|y| {
            (left..right + 100).any(|x| image.pixel(x, y).iter().all(|&channel| channel > 235))
        })
    });
}

fn browser(session: &Session) -> PathBuf {
    let opened = session.directory().join("opened");
    let applications = session.directory().join("data/applications");
    fs::create_dir_all(&applications).expect("the folder of apps");
    fs::write(
        applications.join("org.example.Browser.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Browser\n\
             Exec=sh -c \"echo $1 ${{XDG_ACTIVATION_TOKEN:-none}} >> {}\" browser %u\n\
             MimeType=x-scheme-handler/https;\nStartupNotify=true\n",
            opened.display()
        ),
    )
    .expect("the browser installed");
    fs::write(
        session.directory().join("config/mimeapps.list"),
        "[Default Applications]\nx-scheme-handler/https=org.example.Browser.desktop\n",
    )
    .expect("the browser made the default");
    opened
}

fn with_applet_and_browser(name: &str, script: &str) -> (Panel, PathBuf) {
    Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone(name)),
        |session| {
            put_applet(session, name, script);
            browser(session)
        },
    )
}

#[track_caller]
fn wait_opened(opened: &std::path::Path, uri: &str) {
    wait_until(&format!("{uri} opened"), || !read(opened).is_empty());
    let said = read(opened);
    let (shown, token) = said.trim().split_once(' ').expect("a URI and a token");
    assert_eq!(shown, uri);
    assert_ne!(token, "none", "started without an activation token");
}

#[test]
fn an_applet_card_button_opens_its_uri() {
    let (panel, opened) = with_applet_and_browser(
        "link",
        "echo '{\"card\": {\"widgets\": [{\"type\": \"buttons\", \
         \"buttons\": [{\"label\": \"Go\", \"uri\": \"https://example.org/a\"}]}]}}'\n\
         exec cat > /dev/null\n",
    );
    let top = open_card(&panel);
    let (left, right) = panel.card_ends(top + 30);
    let line = panel.card_lines(30)[0];
    panel.session.compositor().click(left.midpoint(right), line);
    wait_opened(&opened, "https://example.org/a");
    wait_until("the card closed", || panel.menu_top(30).is_none());
}

#[test]
fn an_applet_menu_item_opens_its_uri() {
    let (panel, opened) = with_applet_and_browser(
        "menulink",
        "echo '{\"menu\": [{\"label\": \"Site\", \"uri\": \"https://example.org/b\"}]}'\n\
         exec cat > /dev/null\n",
    );
    let compositor = panel.session.compositor();
    wait_until("its menu", || {
        compositor.click(30, 16);
        compositor.settle();
        panel.menu_top(30).is_some()
    });
    let top = panel.menu_top(30).expect("a menu");
    let (left, right) = panel.card_ends(top + 20);
    compositor.click(left.midpoint(right), top + 20);
    wait_opened(&opened, "https://example.org/b");
    wait_until("the menu closed", || panel.menu_top(30).is_none());
}

#[test]
fn an_applet_card_opens_its_settings() {
    let (panel, opened) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("set")),
        |session| {
            put_applet(
                session,
                "set",
                "echo '{\"card\": {\"title\": \"T\", \"title_buttons\": \
                 [{\"icon\": \"emblem-system-symbolic\", \"action\": \"settings\"}], \
                 \"widgets\": [{\"type\": \"label\", \"text\": \"x\"}]}}'\n\
                 exec cat > /dev/null\n",
            );
            let opened = session.directory().join("opened");
            let applications = session.directory().join("data/applications");
            fs::create_dir_all(&applications).expect("the folder of apps");
            fs::write(
                applications.join("org.meridian.Settings.desktop"),
                format!(
                    "[Desktop Entry]\nType=Application\nName=Settings\n\
                     Exec=sh -c \"echo $1 $2 ${{XDG_ACTIVATION_TOKEN:-none}} >> {}\" settings\n",
                    opened.display()
                ),
            )
            .expect("Settings installed");
            opened
        },
    );
    let top = open_card(&panel);
    let (_, right) = panel.card_ends(top + 30);
    let title_line = panel.card_lines(30)[0];
    let image = panel.screenshot();
    let button = (right / 2..right)
        .rev()
        .find(|&x| (title_line - 6..title_line + 6).any(|y| Panel::lit(&image, x, y)))
        .expect("the button by the title");
    panel.session.compositor().click(button - 6, title_line);
    wait_until("Settings started", || !read(&opened).is_empty());
    let said = read(&opened);
    let words: Vec<&str> = said.split_whitespace().collect();
    assert_eq!(words[..2], ["panel", "someone/set"]);
    assert_ne!(words[2], "none", "started without an activation token");
    wait_until("the card closed", || panel.menu_top(30).is_none());
}

#[test]
fn an_applet_is_given_folders_of_its_own() {
    let (panel, folder) = with_applet(
        "own",
        "echo \"$MERIDIAN_APPLET_CACHE\n$MERIDIAN_APPLET_STATE\n$MERIDIAN_APPLET_RUNTIME\" > told\n\
         exec cat > /dev/null\n",
    );
    let told = folder.join("told");
    wait_until("its folders told", || read(&told).lines().count() == 3);
    let root = panel.session.directory();
    let expected = [
        root.join("cache/meridian/applet-cache/someone%2Fown"),
        root.join("state/meridian/applet-state/someone%2Fown"),
        root.join("runtime/meridian-applets/someone%2Fown"),
    ];
    for (line, expected) in read(&told).lines().zip(expected) {
        assert_eq!(Path::new(line), expected);
        let made = fs::metadata(line).expect("the folder made");
        assert!(made.is_dir());
        assert_eq!(made.permissions().mode() & 0o777, 0o700, "{line}");
    }
}

#[test]
fn an_applet_s_notification_opens_its_card() {
    // A banner under the bar, at its right end.
    const BANNER: (i32, i32) = (850, 140);
    const BANNER_CLICK: (i32, i32) = (850, 120);
    let (panel, folder) = with_applet(
        "notice",
        "while [ ! -e post ]; do sleep 0.05; done\n\
         echo '{\"card\": {\"widgets\": [{\"type\": \"label\", \"text\": \"Hi\"}]}, \
         \"notify\": {\"id\": \"rain\", \"summary\": \"Rain soon\", \"body\": \"In an hour\"}}'\n\
         exec cat > /dev/null\n",
    );
    let compositor = panel.session.compositor();
    compositor.settle();
    let backdrop = panel.screenshot().pixel(BANNER.0, BANNER.1);
    fs::write(folder.join("post"), "").expect("the sign to post it");
    wait_until("a banner", || {
        panel.screenshot().pixel(BANNER.0, BANNER.1) != backdrop
    });
    compositor.settle();
    assert!(panel.menu_top(30).is_none(), "the card opened by itself");
    compositor.click(BANNER_CLICK.0, BANNER_CLICK.1);
    wait_until("its card", || panel.menu_top(30).is_some());
}

#[test]
fn an_applet_s_notification_shows_its_words_as_written() {
    let name = "written";
    let (panel, _) = Panel::start_beside(
        Panel::builder()
            .accessible()
            .config::<groups::Panel>(applet_alone(name)),
        |session| {
            put_applet(
                session,
                name,
                "echo '{\"notify\": {\"id\": \"rain\", \"summary\": \"Rain <i>soon</i>\", \
                 \"body\": \"In <b>an</b> hour\"}}'\n\
                 exec cat > /dev/null\n",
            )
        },
    );
    wait_until("the banner's words", || {
        let views = panel.session.access().views("meridian-shell");
        views.iter().any(|view| view.name == "In <b>an</b> hour")
    });
}

const SECRET_SERVICE_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Service">
  <method name="OpenSession">
    <arg type="s" direction="in"/><arg type="v" direction="in"/>
    <arg type="v" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="ReadAlias">
    <arg type="s" direction="in"/><arg type="o" direction="out"/>
  </method>
  <method name="Unlock">
    <arg type="ao" direction="in"/>
    <arg type="ao" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="GetSecrets">
    <arg type="ao" direction="in"/><arg type="o" direction="in"/>
    <arg type="a{o(oayays)}" direction="out"/>
  </method>
</interface></node>"#;
const SECRET_COLLECTION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Collection">
  <method name="SearchItems">
    <arg type="a{ss}" direction="in"/><arg type="ao" direction="out"/>
  </method>
</interface></node>"#;
const SECRET_SESSION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Session">
  <method name="Close"/>
</interface></node>"#;
const SECRET_ITEM_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Item">
  <property name="Attributes" type="a{ss}" access="read"/>
</interface></node>"#;

fn keyring(
    session: &Session,
    instance: &str,
    key: &str,
    secret: std::sync::Arc<std::sync::Mutex<String>>,
) -> Service {
    use glib::variant::ObjectPath;
    const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
    const ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
    const OPENED: &str = "/org/freedesktop/secrets/session/s1";
    let path = |path: &str| ObjectPath::try_from(path).expect("a path");
    let attributes = HashMap::from([
        ("xdg:schema".to_owned(), "org.meridian.Applet".to_owned()),
        ("instance".to_owned(), instance.to_owned()),
        ("key".to_owned(), key.to_owned()),
    ]);
    let searched = attributes.clone();
    Service::builder("org.freedesktop.secrets")
        .object(
            "/org/freedesktop/secrets",
            SECRET_SERVICE_XML,
            move |call| {
                Ok(Some(match call.method.as_str() {
                    "OpenSession" => ("".to_variant(), path(OPENED)).to_variant(),
                    "ReadAlias" => (path(LOGIN),).to_variant(),
                    "Unlock" => (vec![path(LOGIN)], path("/")).to_variant(),
                    "GetSecrets" => {
                        let secret = secret.lock().expect("the secret").as_bytes().to_vec();
                        let kept = (path(OPENED), Vec::<u8>::new(), secret, "text/plain");
                        (HashMap::from([(path(ITEM), kept)]),).to_variant()
                    }
                    _ => return Ok(None),
                }))
            },
        )
        .object(LOGIN, SECRET_COLLECTION_XML, move |call| {
            let (wanted,): (HashMap<String, String>,) = call.parameters.get().expect("attributes");
            let found = wanted
                .iter()
                .all(|(name, value)| searched.get(name) == Some(value));
            let items = if found { vec![path(ITEM)] } else { Vec::new() };
            Ok(Some((items,).to_variant()))
        })
        .object(OPENED, SECRET_SESSION_XML, |_| Ok(None))
        .properties(
            ITEM,
            SECRET_ITEM_XML,
            &[("Attributes", attributes.to_variant())],
        )
        .start(session.session_bus().address())
}

#[test]
fn an_applet_is_told_its_secret_setting() {
    let secret = std::sync::Arc::new(std::sync::Mutex::new("s3cret".to_owned()));
    let kept = std::sync::Arc::clone(&secret);
    let (panel, (folder, _keyring)) = Panel::start_beside(
        Panel::builder()
            .config::<groups::Panel>(applet_alone("secret"))
            .config::<groups::Panel>(|panel| {
                panel.applet_settings = BTreeMap::from([(
                    "someone/secret".to_owned(),
                    BTreeMap::from([("token".to_owned(), AppletValue::Text("kept 1".to_owned()))]),
                )]);
            }),
        |session| {
            let keyring = keyring(session, "someone/secret", "token", kept);
            let folder = put_applet(
                session,
                "secret",
                "while read -r line; do echo \"$line\" >> events; done\n",
            );
            let manifest = folder.join("applet.ini");
            let mut written = fs::read_to_string(&manifest).expect("the manifest");
            written.push_str("\n[Setting token]\nType=secret\nName=Token\n");
            fs::write(&manifest, written).expect("the manifest with a secret");
            (folder, keyring)
        },
    );
    let events = folder.join("events");
    wait_until("its settings", || read(&events).contains("settings"));
    let heard = read(&events);
    let first = heard.lines().next().expect("a first line");
    assert!(first.contains("\"token\":\"s3cret\""), "first told {first}");
    assert!(!heard.contains("kept 1"));
    "n3w".clone_into(&mut secret.lock().expect("the secret"));
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.applet_settings = BTreeMap::from([(
                "someone/secret".to_owned(),
                BTreeMap::from([("token".to_owned(), AppletValue::Text("kept 2".to_owned()))]),
            )]);
        })
        .expect("the panel's settings written");
    wait_until("told the secret kept anew", || {
        read(&events).contains("\"token\":\"n3w\"")
    });
    assert!(!read(&events).contains("kept 2"));
}

#[test]
fn an_applet_started_again_while_its_card_shows_hears_it_opened() {
    let (panel, folder) = with_applet(
        "again",
        "echo '{\"card\": {\"widgets\": [{\"type\": \"label\", \"text\": \"Hi\"}]}}'\n\
         while read -r line; do echo \"$line\" >> events; case \"$line\" in *opened*) \
         if [ ! -e restarted ]; then touch restarted; exit 1; fi;; esac; done\n",
    );
    let events = folder.join("events");
    wait_until("the applet running", || !read(&events).is_empty());
    let compositor = panel.session.compositor();
    wait_until("its card", || {
        compositor.click(30, 16);
        compositor.settle();
        panel.menu_top(30).is_some()
    });
    wait_until("told again its card shows", || {
        read(&events).matches("{\"event\":\"opened\"}").count() == 2
    });
}

/// Started again as it ends, then left broken once it ended three times in
/// a minute.
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_XML: &str = r#"<node><interface name="org.freedesktop.systemd1.Manager">
  <method name="KillUnit">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="i" direction="in"/>
  </method>
</interface></node>"#;

#[test]
fn an_applet_runs_in_a_scope_killed_with_it() {
    let (panel, (folder, systemd)) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("scoped")),
        |session| {
            let starts = session.directory().join("starts");
            let run = session.directory().join("bin/systemd-run");
            fs::create_dir_all(run.parent().expect("a folder")).expect("the programs' folder");
            fs::write(
                &run,
                format!(
                    "#!/bin/sh\necho \"$@\" >> {}\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
                    starts.display()
                ),
            )
            .expect("the stand-in for systemd-run");
            fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).expect("it runs");
            let manager = session.runtime().join("systemd/private");
            fs::create_dir_all(manager.parent().expect("a folder")).expect("systemd's folder");
            fs::write(&manager, "").expect("systemd's socket");
            let systemd = Service::builder(SYSTEMD)
                .object(SYSTEMD_PATH, SYSTEMD_XML, |_| Ok(None))
                .start(session.session_bus().address());
            let folder = put_applet(
                session,
                "scoped",
                "if [ -e started ]; then cat > /dev/null; exit; fi\n\
                 touch started\n\
                 while [ ! -e end ]; do sleep 0.05; done\n",
            );
            (folder, systemd)
        },
    );
    let killed = |unit: &str| {
        systemd.calls_to("KillUnit").iter().any(|call| {
            call.parameters.get::<(String, String, i32)>()
                == Some((unit.to_owned(), "all".to_owned(), 9))
        })
    };
    let unit = |start: &str| {
        start
            .split(' ')
            .find_map(|word| word.strip_prefix("--unit="))
            .expect("the scope named")
            .to_owned()
    };
    let starts = panel.session.directory().join("starts");
    wait_until("the program started", || !read(&starts).is_empty());
    let first = unit(read(&starts).lines().next().expect("a start"));
    assert!(!killed(&first));
    fs::write(folder.join("end"), "").expect("the program told to end");
    // A second earlier than the program is started again.
    wait_until("the first scope killed", || killed(&first));
    assert_eq!(read(&starts).lines().count(), 1);
    wait_until("the program started again", || {
        read(&starts).lines().count() == 2
    });
    let starts: Vec<String> = read(&starts).lines().map(str::to_owned).collect();
    let second = unit(&starts[1]);
    assert_ne!(first, second);
    for start in &starts {
        assert!(start.starts_with("--user --scope "), "{start}");
        assert!(
            start.contains(" --description=someone/scoped --slice=session-meridian\\x2dapplets.slice -p MemoryHigh=256M -p MemoryMax=512M "),
            "{start}"
        );
        assert!(
            start.ends_with(&format!(" -- {}", folder.join("run").display())),
            "{start}"
        );
    }
    assert!(!killed(&second));
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| panel.layouts = groups::Panel::laid_out(&[]))
        .expect("the panel's settings written");
    wait_until("the second scope killed", || killed(&second));
}

#[test]
fn applets_placed_together_start_apart() {
    let names = ["first", "second", "third"];
    let (_panel, starts) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(move |panel| {
            for name in names {
                let instance = format!("someone/{name}");
                (panel.layouts.entry(String::new()).or_default())
                    .push(("start".to_owned(), instance.clone()));
                let local = groups::EnabledApplet {
                    source: "local".to_owned(),
                    commit: String::new(),
                };
                panel.enabled_applets.insert(instance, local);
            }
        }),
        |session| {
            let starts = session.directory().join("starts");
            for name in names {
                put_applet(
                    session,
                    name,
                    &format!("date +%s%N >> {}\nexec cat > /dev/null\n", starts.display()),
                );
            }
            starts
        },
    );
    wait_until("each started", || read(&starts).lines().count() == 3);
    let times: Vec<u64> = read(&starts)
        .lines()
        .map(|line| line.parse().expect("a time"))
        .collect();
    // Two steps apart, each time read as its program got going, which a
    // busy machine delays by tens of milliseconds.
    let span = Duration::from_nanos(times[2].saturating_sub(times[0]));
    assert!(
        span >= Duration::from_millis(120),
        "{span:?} from first to last"
    );
}

#[test]
fn an_applet_shared_by_its_instances_runs_once() {
    let (panel, folder) = Panel::start_beside(
        Panel::builder()
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[
                    ("start", "someone/twin"),
                    ("end", "someone/twin#2"),
                ]);
            })
            .config::<groups::Panel>(|panel| {
                panel.enabled_applets = BTreeMap::from([(
                    "someone/twin".to_owned(),
                    groups::EnabledApplet {
                        source: "local".to_owned(),
                        commit: String::new(),
                    },
                )]);
            }),
        |session| {
            let folder = put_applet(
                session,
                "twin",
                "echo start >> starts\n\
                 echo '{\"instance\": \"someone/twin#2\", \"menu\": [{\"id\": \"a\", \"label\": \"A\"}]}'\n\
                 echo '{\"icon\": \"weather-clear-symbolic\"}'\n\
                 while read -r line; do echo \"$line\" >> events; done\n",
            );
            let manifest = folder.join("applet.ini");
            let mut text = fs::read_to_string(&manifest).expect("the manifest");
            text.push_str("Instances=shared\n");
            fs::write(&manifest, text).expect("the manifest shared");
            folder
        },
    );
    let events = folder.join("events");
    wait_until("both instances told", || {
        let events = read(&events);
        events.contains(
            "{\"event\":\"settings\",\"instance\":\"someone/twin\",\"place\":\"panel\",\"settings\":{}}",
        ) && events.contains(
            "{\"event\":\"settings\",\"instance\":\"someone/twin#2\",\"place\":\"panel\",\"settings\":{}}",
        )
    });
    let compositor = panel.session.compositor();
    compositor.right_click(930, 16);
    wait_until("the second's menu", || panel.menu_top(930).is_some());
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the menu closed", || panel.menu_top(930).is_none());
    compositor.right_click(30, 16);
    wait_until("the first told of the click", || {
        read(&events).contains("{\"button\":3,\"event\":\"click\",\"instance\":\"someone/twin\"}")
    });
    assert!(panel.menu_top(30).is_none());
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.layouts = groups::Panel::laid_out(&[("start", "someone/twin")]);
        })
        .expect("the panel's settings written");
    wait_until("the second taken away", || {
        read(&events).contains("{\"event\":\"removed\",\"instance\":\"someone/twin#2\"}")
    });
    assert_eq!(read(&folder.join("starts")).lines().count(), 1);
}

#[test]
fn an_applet_for_the_second_protocol_is_told_what_the_shell_does() {
    let (_panel, folder) = Panel::start_beside(
        Panel::builder()
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[
                    ("start", "someone/second"),
                    ("start", "someone/first"),
                ]);
            })
            .config::<groups::Panel>(|panel| {
                panel.enabled_applets = BTreeMap::from([
                    (
                        "someone/second".to_owned(),
                        groups::EnabledApplet {
                            source: "local".to_owned(),
                            commit: String::new(),
                        },
                    ),
                    (
                        "someone/first".to_owned(),
                        groups::EnabledApplet {
                            source: "local".to_owned(),
                            commit: String::new(),
                        },
                    ),
                ]);
            }),
        |session| {
            let script = "while read -r line; do echo \"$line\" >> events; done\n";
            put_applet(session, "first", script);
            let folder = put_applet(session, "second", script);
            let manifest = folder.join("applet.ini");
            let mut text = fs::read_to_string(&manifest).expect("the manifest");
            text.push_str("Protocol=2\n");
            fs::write(&manifest, text).expect("the manifest for the second protocol");
            folder
        },
    );
    let events = folder.join("events");
    wait_until("its settings", || {
        read(&events).contains("\"event\":\"settings\"")
    });
    let told = read(&events);
    let first: serde_json::Value =
        serde_json::from_str(told.lines().next().expect("a line")).expect("an event");
    assert_eq!(first["event"], "hello");
    assert_eq!(first["protocol"], 2);
    assert!(first["features"].is_array());
    let other = folder.with_file_name("first").join("events");
    wait_until("the other's settings", || !read(&other).is_empty());
    assert!(read(&other).starts_with("{\"event\":\"settings\""));
    assert!(!read(&other).contains("hello"));
}

#[test]
fn an_applet_for_the_second_protocol_hears_the_session() {
    let (panel, folder) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("awake")),
        |session| {
            let folder = put_applet(
                session,
                "awake",
                "while read -r line; do echo \"$line\" >> events; done\n",
            );
            let manifest = folder.join("applet.ini");
            let mut text = fs::read_to_string(&manifest).expect("the manifest");
            text.push_str("Protocol=2\n");
            fs::write(&manifest, text).expect("the manifest for the second protocol");
            folder
        },
    );
    let events = folder.join("events");
    wait_until("whether it is online", || {
        read(&events).contains("\"event\":\"online\"")
    });
    wait_until("the computer woken", || {
        panel.logind.emit(
            MANAGER_PATH,
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            Some(&(false,).to_variant()),
        );
        read(&events).contains("{\"event\":\"resumed\"}")
    });
}

#[test]
fn an_applet_for_the_second_protocol_hears_its_panel_covered() {
    let (panel, folder) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("seen")),
        |session| {
            let folder = put_applet(
                session,
                "seen",
                "while read -r line; do echo \"$line\" >> events; done\n",
            );
            let manifest = folder.join("applet.ini");
            let mut text = fs::read_to_string(&manifest).expect("the manifest");
            text.push_str("Protocol=2\n");
            fs::write(&manifest, text).expect("the manifest for the second protocol");
            folder
        },
    );
    let events = folder.join("events");
    wait_until("its settings", || !read(&events).is_empty());
    let (_windows, ids) = panel.open("first", 1);
    let compositor = panel.session.compositor();
    compositor.fullscreen(ids[0], true);
    wait_until("the panel covered", || {
        read(&events).contains("{\"event\":\"visible\",\"visible\":false}")
    });
    compositor.fullscreen(ids[0], false);
    wait_until("the panel in sight", || {
        read(&events).contains("{\"event\":\"visible\",\"visible\":true}")
    });
}

#[test]
fn an_applet_for_the_second_protocol_hears_the_style() {
    let (panel, folder) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("styled")),
        |session| {
            let folder = put_applet(
                session,
                "styled",
                "while read -r line; do echo \"$line\" >> events; done\n",
            );
            let manifest = folder.join("applet.ini");
            let mut text = fs::read_to_string(&manifest).expect("the manifest");
            text.push_str("Protocol=2\n");
            fs::write(&manifest, text).expect("the manifest for the second protocol");
            folder
        },
    );
    let events = folder.join("events");
    let style = |scheme: &str| {
        read(&events).lines().any(|line| {
            serde_json::from_str::<serde_json::Value>(line).is_ok_and(|event| {
                event["event"] == "style"
                    && event["scheme"] == scheme
                    && event["accent"]
                        .as_str()
                        .is_some_and(|accent| accent.starts_with('#'))
            })
        })
    };
    wait_until("the dark style", || style("dark"));
    (panel.session.config())
        .update(|appearance: &mut groups::Appearance| appearance.style = groups::Style::Light)
        .expect("the appearance written");
    wait_until("the light style", || style("light"));
}

#[test]
fn an_applet_that_keeps_ending_is_given_up_on() {
    let (_panel, folder) = with_applet(
        "ending",
        "echo start >> starts\necho '{\"label\": \"x\"}'\necho oops >&2\nexit 1\n",
    );
    let starts = folder.join("starts");
    wait_until("three starts", || read(&starts).lines().count() == 3);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(read(&starts).lines().count(), 3);
}

#[test]
fn a_broken_applet_comes_back_from_its_menu() {
    let (panel, folder) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("flaky")),
        |session| {
            let folder = put_applet(
                session,
                "flaky",
                "echo start >> starts\n\
                 if [ -e fail ]; then echo 'no network' >&2; exit 1; fi\n\
                 echo '{\"menu\": [{\"id\": \"fine\", \"label\": \"Fine\"}]}'\n\
                 while read -r line; do echo \"$line\" >> events; done\n",
            );
            fs::write(folder.join("fail"), "").expect("the failure");
            folder
        },
    );
    let starts = folder.join("starts");
    wait_until("three starts", || read(&starts).lines().count() == 3);
    let compositor = panel.session.compositor();
    let menu = || {
        wait_until("its menu", || {
            compositor.right_click(30, 16);
            compositor.settle();
            panel.menu_top(30).is_some()
        });
        let top = panel.menu_top(30).expect("a menu");
        let (left, right) = panel.card_ends(top + 30);
        let image = panel.screenshot();
        // Right of its labels, clear of its round corners, from below its
        // line between sections.
        let bottom = (top + 10..top + 300)
            .rev()
            .find(|&y| Panel::on_card(&image, right - 20, y))
            .expect("the menu's bottom")
            + 1;
        (left.midpoint(right), top, bottom)
    };
    fs::remove_file(folder.join("fail")).expect("what it lacked there");
    let (x, _, bottom) = menu();
    // Restart, its last item.
    compositor.click(x, bottom - 28);
    wait_until("a fourth start", || read(&starts).lines().count() == 4);
    let events = folder.join("events");
    wait_until("it running", || !read(&events).is_empty());
    let (x, top, _) = menu();
    compositor.click(x, top + 34);
    wait_until("its own item heard", || {
        read(&events).contains("{\"event\":\"menu\",\"id\":\"fine\"}")
    });
}

#[test]
fn an_applet_that_is_a_program_hears_its_settings() {
    let (panel, folder) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("units")),
        |session| {
            let folder = put_applet(
                session,
                "units",
                "echo '{\"label\": \"U\"}'\nwhile read -r line; do echo \"$line\" >> events; done\n",
            );
            let manifest = folder.join("applet.ini");
            let mut text = fs::read_to_string(&manifest).expect("the manifest");
            text.push_str("\n[Setting units]\nType=choice\nName=Units\nChoices=metric;imperial;\n");
            fs::write(&manifest, text).expect("the manifest with a setting");
            folder
        },
    );
    let events = folder.join("events");
    wait_until("the default settings", || {
        read(&events).starts_with("{\"event\":\"settings\",\"settings\":{\"units\":\"metric\"}}")
    });
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.applet_settings = BTreeMap::from([(
                "someone/units".to_owned(),
                BTreeMap::from([("units".to_owned(), AppletValue::Text("imperial".to_owned()))]),
            )]);
        })
        .expect("the panel's settings written");
    wait_until("the settings as set", || {
        read(&events).contains("{\"event\":\"settings\",\"settings\":{\"units\":\"imperial\"}}")
    });
}

#[test]
fn an_applet_that_reads_nothing_is_kept_only_so_many_lines() {
    let (panel, folder) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("deaf")),
        |session| {
            let folder = put_applet(session, "deaf", "exec python3 deaf.py\n");
            // Its standard input holds a page, so the shell keeps the rest.
            fs::write(
                folder.join("deaf.py"),
                "import fcntl, os, sys, time\n\
                 fcntl.fcntl(0, 1031, 4096)\n\
                 print('{\"label\": \"D\", \"menu\": [{\"id\": \"a\", \"label\": \"A\"}]}', \
                 flush=True)\n\
                 open('ready', 'w').close()\n\
                 while not os.path.exists('go'):\n    time.sleep(0.05)\n\
                 for line in sys.stdin:\n    open('events', 'a').write(line)\n",
            )
            .expect("the program");
            let manifest = folder.join("applet.ini");
            let mut text = fs::read_to_string(&manifest).expect("the manifest");
            text.push_str("\n[Setting note]\nType=text\nName=Note\n");
            fs::write(&manifest, text).expect("the manifest with a setting");
            folder
        },
    );
    wait_until("the program reading nothing", || {
        folder.join("ready").exists()
    });
    let note = |count: usize| {
        let value = format!("{count:02}").repeat(1000);
        panel.change_panel(|panel| {
            panel.applet_settings = BTreeMap::from([(
                "someone/deaf".to_owned(),
                BTreeMap::from([("note".to_owned(), AppletValue::Text(value))]),
            )]);
        });
    };
    for count in 1..=10 {
        note(count);
    }
    let compositor = panel.session.compositor();
    compositor.move_pointer(30, 16);
    compositor.settle();
    for _ in 0..300 {
        compositor.scroll(0.0, 1.0);
    }
    // Once its menu shows, every turn of the wheel before was told.
    compositor.right_click(30, 16);
    wait_until("its menu", || panel.menu_top(30).is_some());
    note(11);
    fs::write(folder.join("go"), "").expect("the program told to read");
    let events = folder.join("events");
    let newest = format!("\"note\":\"{}\"", "11".repeat(1000));
    wait_until("the newest settings", || read(&events).contains(&newest));
    std::thread::sleep(Duration::from_millis(500));
    let events = read(&events);
    let settings = events.matches("\"event\":\"settings\"").count();
    let scrolls = events.matches("\"event\":\"scroll\"").count();
    // A page of lines is in the pipe, and one more on its way into it.
    assert!(settings <= 5, "{settings} settings");
    assert!(scrolls <= 4096 / 38 + 1 + 64, "{scrolls} scrolls");
}

#[test]
fn an_applet_from_a_repository_runs_at_the_commit_approved() {
    fn checked_out(folder: &std::path::Path) {
        fs::create_dir_all(folder).expect("the checkout");
        fs::write(
            folder.join("applet.ini"),
            "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n",
        )
        .expect("the manifest");
        let run = folder.join("run");
        fs::write(&run, "#!/bin/sh\ntouch ran\nexec cat > /dev/null\n").expect("the program");
        fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).expect("the program runs");
    }

    const FIRST: &str = "1111111111111111111111111111111111111111";
    const SECOND: &str = "2222222222222222222222222222222222222222";
    let (panel, checkouts) = Panel::start_beside(
        Panel::builder()
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[("start", "someone/weather")]);
            })
            .config::<groups::Panel>(|panel| {
                panel.applet_sources = BTreeMap::from([(
                    "weather".to_owned(),
                    groups::AppletSource {
                        kind: groups::AppletSourceKind::Git,
                        location: "https://example.org/weather.git".to_owned(),
                    },
                )]);
            })
            .config::<groups::Panel>(|panel| {
                panel.enabled_applets = BTreeMap::from([(
                    "someone/weather".to_owned(),
                    groups::EnabledApplet {
                        source: "weather".to_owned(),
                        commit: FIRST.to_owned(),
                    },
                )]);
            }),
        |session| {
            let checkouts = session.directory().join("state/meridian/applets/weather");
            checked_out(&checkouts.join(FIRST));
            checkouts
        },
    );
    wait_until("the first commit run", || {
        checkouts.join(FIRST).join("ran").is_file()
    });
    // As Settings checks the next commit out, then moves the applet there.
    checked_out(&checkouts.join(SECOND));
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.enabled_applets = BTreeMap::from([(
                "someone/weather".to_owned(),
                groups::EnabledApplet {
                    source: "weather".to_owned(),
                    commit: SECOND.to_owned(),
                },
            )]);
        })
        .expect("the panel's settings written");
    wait_until("the second commit run", || {
        checkouts.join(SECOND).join("ran").is_file()
    });
    wait_until("the first commit's checkout deleted", || {
        !checkouts.join(FIRST).exists()
    });
    assert!(checkouts.join(SECOND).is_dir());
}

fn git(folder: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=A", "-c", "user.email=a@example.org"])
        .args(args)
        .current_dir(folder)
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).expect("git writes text")
}

#[test]
fn an_applet_whose_checkout_is_gone_is_checked_out_again() {
    let (_panel, checkout) = Panel::start_beside(
        Panel::builder()
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[("start", "someone/weather")]);
            })
            .config::<groups::Panel>(|panel| {
                panel.applet_sources = BTreeMap::from([(
                    "weather".to_owned(),
                    groups::AppletSource {
                        kind: groups::AppletSourceKind::Git,
                        location: "https://example.org/weather.git".to_owned(),
                    },
                )]);
            }),
        |session| {
            let origin = session.directory().join("origin");
            fs::create_dir_all(&origin).expect("the repository");
            git(&origin, &["init", "--quiet"]);
            fs::write(
                origin.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n",
            )
            .expect("the manifest");
            fs::write(
                origin.join("run"),
                "#!/bin/sh\ntouch ran\nexec cat > /dev/null\n",
            )
            .expect("the program");
            fs::set_permissions(origin.join("run"), fs::Permissions::from_mode(0o755))
                .expect("the program runs");
            git(&origin, &["add", "."]);
            git(&origin, &["commit", "--quiet", "-m", "Weather"]);
            let commit = git(&origin, &["rev-parse", "HEAD"]).trim().to_owned();
            let clone = session.directory().join("cache/meridian/applets/weather");
            fs::create_dir_all(clone.parent().expect("a parent")).expect("the cache");
            git(
                session.directory(),
                &[
                    "clone",
                    "--quiet",
                    origin.to_str().expect("a path"),
                    clone.to_str().expect("a path"),
                ],
            );
            session
                .config()
                .update(|panel: &mut groups::Panel| {
                    panel.enabled_applets = BTreeMap::from([(
                        "someone/weather".to_owned(),
                        groups::EnabledApplet {
                            source: "weather".to_owned(),
                            commit: commit.clone(),
                        },
                    )]);
                })
                .expect("the panel's settings written");
            session
                .directory()
                .join("state/meridian/applets/weather")
                .join(commit)
        },
    );
    wait_until("the checkout run", || checkout.join("ran").is_file());
}

#[test]
fn an_applet_that_is_a_program_writing_a_broken_line_is_still_heard() {
    let (panel, _) = with_applet(
        "broken",
        "printf '\\377\\376\\n'\n\
         echo '{\"label\": \"After\", \"menu\": [{\"id\": \"after\", \"label\": \"After\"}]}'\n\
         exec cat > /dev/null\n",
    );
    let compositor = panel.session.compositor();
    let x = 30;
    wait_until("its menu, from the line after", || {
        compositor.right_click(x, 16);
        let open = panel.menu_top(x).is_some();
        if !open {
            compositor.tap("Escape");
        }
        open
    });
}

#[test]
fn an_applet_that_is_a_program_printing_other_lines_floods_no_log() {
    let (panel, _) = with_applet(
        "chatty",
        "for i in $(seq 100); do printf 'debug %0500d\\n' $i; done\n\
         echo '{\"label\": \"After\", \"menu\": [{\"id\": \"after\", \"label\": \"After\"}]}'\n\
         exec cat > /dev/null\n",
    );
    let compositor = panel.session.compositor();
    let x = 30;
    wait_until("its menu, from the line after", || {
        compositor.right_click(x, 16);
        let open = panel.menu_top(x).is_some();
        if !open {
            compositor.tap("Escape");
        }
        open
    });
    let logged: Vec<String> = panel
        .shell
        .heard()
        .into_iter()
        .filter(|line| line.contains("someone/chatty"))
        .collect();
    assert!(logged.len() <= 4, "{} lines logged", logged.len());
    assert!(logged.iter().all(|line| line.len() < 400), "{logged:?}");
}

#[test]
fn an_applet_that_is_a_program_shows_a_picture_as_its_icon() {
    let (panel, _) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("picture")),
        |session| {
            let picture = session.directory().join("red.png");
            meridian_testing::Image {
                width: 64,
                height: 64,
                pixels: [0xE0, 0x20, 0x20, 0xFF].repeat(64 * 64),
            }
            .write_png(&picture)
            .expect("the picture");
            put_applet(
                session,
                "picture",
                &format!(
                    "echo '{{\"icon\": \"{}\"}}'\nexec cat > /dev/null\n",
                    picture.display()
                ),
            )
        },
    );
    let compositor = panel.session.compositor();
    wait_until("the red picture on the bar", || {
        let shown = compositor.screenshot();
        (4..60).any(|x| {
            (4..28).any(|y| {
                let [red, green, blue] = shown.pixel(x, y);
                red > 200 && green < 80 && blue < 80
            })
        })
    });
}

#[test]
fn an_applet_that_is_a_program_with_a_picture_shows_it_asks_for_attention() {
    let (panel, ()) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("urgent")),
        |session| {
            let picture = session.directory().join("red.png");
            meridian_testing::Image {
                width: 64,
                height: 64,
                pixels: [0xE0, 0x20, 0x20, 0xFF].repeat(64 * 64),
            }
            .write_png(&picture)
            .expect("the picture");
            put_applet(
                session,
                "urgent",
                &format!(
                    "echo '{{\"icon\": \"{}\", \"urgent\": true}}'\nexec cat > /dev/null\n",
                    picture.display()
                ),
            );
        },
    );
    let compositor = panel.session.compositor();
    wait_until("the accent under the picture", || {
        let shown = compositor.screenshot();
        (4..60).any(|x| (20..32).any(|y| accented(shown.pixel(x, y))))
    });
}

#[test]
fn an_applet_that_is_a_program_shows_its_manifest_s_icon_until_it_names_one() {
    let (panel, ()) = Panel::start_beside(
        Panel::builder().config::<groups::Panel>(applet_alone("quiet")),
        |session| {
            let picture = session.directory().join("red.png");
            meridian_testing::Image {
                width: 64,
                height: 64,
                pixels: [0xE0, 0x20, 0x20, 0xFF].repeat(64 * 64),
            }
            .write_png(&picture)
            .expect("the picture");
            let folder = put_applet(session, "quiet", "exec cat > /dev/null\n");
            fs::write(
                folder.join("applet.ini"),
                format!(
                    "[Applet]\nId=someone/quiet\nName=Quiet\nIcon={}\nExec=run\n",
                    picture.display()
                ),
            )
            .expect("the manifest");
        },
    );
    let compositor = panel.session.compositor();
    wait_until("the manifest's red picture on the bar", || {
        let shown = compositor.screenshot();
        (4..60).any(|x| {
            (4..28).any(|y| {
                let [red, green, blue] = shown.pixel(x, y);
                red > 200 && green < 80 && blue < 80
            })
        })
    });
}

#[test]
fn an_applet_that_is_a_program_shows_its_label() {
    let (panel, _) = with_applet(
        "label",
        "echo '{\"icon\": \"weather-clear-symbolic\", \"label\": \"WWWWWW\"}'\n\
         exec cat > /dev/null\n",
    );
    let compositor = panel.session.compositor();
    wait_until("the label beside the icon", || {
        let shown = compositor.screenshot();
        (60..120).any(|x| shown.pixel(x, 16).iter().all(|&channel| channel > 200))
    });
}

#[test]
fn an_applet_that_is_a_program_shows_a_gauge_under_its_icon() {
    let (panel, folder) = with_applet(
        "gauge",
        "echo '{\"icon\": {\"name\": \"weather-clear-symbolic\", \"gauge\": 1.0, \"level\": \"error\"}}'\n\
         while [ ! -e plain ]; do sleep 0.05; done\n\
         echo '{\"icon\": \"weather-clear-symbolic\"}'\n\
         exec cat > /dev/null\n",
    );
    let compositor = panel.session.compositor();
    let gauge_shown = || {
        let shown = compositor.screenshot();
        (4..60).any(|x| {
            (16..32).any(|y| {
                let [red, green, blue] = shown.pixel(x, y);
                u16::from(red) > u16::from(green.max(blue)) + 80
            })
        })
    };
    wait_until("the red meter under the icon", gauge_shown);
    fs::write(folder.join("plain"), "").expect("the sign to show no meter");
    wait_until("the meter gone", || !gauge_shown());
}

#[test]
fn a_toggle_on_sits_on_a_pill_in_the_accent() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[("start", "keep-awake")]);
    }));
    let compositor = panel.session.compositor();
    let accent = |image: &Image| {
        (0..80)
            .flat_map(|x| (2..30).map(move |y| (x, y)))
            .filter(|&(x, y)| accented(image.pixel(x, y)))
            .count()
    };
    assert!(accent(&panel.screenshot()) < 50, "in the accent while off");
    compositor.click(20, 16);
    wait_until("a pill in the accent", || accent(&panel.screenshot()) > 300);
}

fn resident(pid: u32) -> u64 {
    fs::read_to_string(format!("/proc/{pid}/status"))
        .expect("the process's status")
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|value| value.trim().trim_end_matches("kB").trim().parse().ok())
        .expect("its resident memory")
}

#[test]
fn an_applet_writing_without_a_pause_leaves_the_shell_drawing() {
    let (panel, _folder) = with_applet(
        "talker",
        "echo '{\"label\": \"T\", \"menu\": [{\"id\": \"a\", \"label\": \"A\"}]}'\n\
         exec yes '{\"label\": \"T\"}'\n",
    );
    let compositor = panel.session.compositor();
    compositor.right_click(30, 16);
    wait_until("its menu", || panel.menu_top(30).is_some());
}

#[test]
fn an_applet_that_is_a_program_writing_without_end_takes_no_memory_for_it() {
    let (panel, folder) = with_applet(
        "endless",
        "while [ ! -e stop ]; do head -c 1048576 /dev/zero | tr '\\0' x; done\n\
         echo\n\
         echo '{\"label\": \"After\", \"menu\": [{\"id\": \"after\", \"label\": \"After\"}]}'\n\
         exec cat > /dev/null\n",
    );
    let pid = panel.shell.id();
    // Past what the shell takes as it starts, a couple of seconds in, which
    // is the same with an applet writing nothing.
    std::thread::sleep(Duration::from_secs(4));
    let mut before = resident(pid);
    for _ in 0..10 {
        std::thread::sleep(Duration::from_secs(1));
        let now = resident(pid);
        let settled = now.abs_diff(before) < 4 * 1024;
        before = now;
        if settled {
            break;
        }
    }
    std::thread::sleep(Duration::from_secs(3));
    let grown = resident(pid).saturating_sub(before);
    fs::write(folder.join("stop"), "").expect("the program told to stop");
    assert!(grown < 64 * 1024, "the shell grew by {grown} kB");
    let compositor = panel.session.compositor();
    let x = 30;
    wait_until("its menu, from the line after", || {
        compositor.right_click(x, 16);
        let open = panel.menu_top(x).is_some();
        if !open {
            compositor.tap("Escape");
        }
        open
    });
}

#[test]
fn the_clock_moves_aside_for_the_readings_it_would_cover() {
    let panel = Panel::start_in(
        Panel::builder()
            .size(500, 900)
            .config::<groups::Panel>(|panel| panel.clock_date = true)
            .config::<groups::Panel>(|panel| {
                panel.layouts = groups::Panel::laid_out(&[("center", "clock")]);
            }),
    );
    let leftmost = || {
        let image = panel.screenshot();
        let middle = panel.usable_top() / 2;
        (0..500).find(|&x| (middle - 6..middle + 6).any(|y| Panel::lit(&image, x, y)))
    };
    wait_until("the clock", || leftmost().is_some());
    let alone = leftmost().expect("the clock");
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.layouts =
                groups::Panel::laid_out(&[("center", "clock"), ("end", "system-monitor")]);
        })
        .expect("the panel's settings written");
    wait_until("the clock moved aside", || {
        leftmost().is_some_and(|left| left < alone - 20)
    });
}

#[test]
fn the_system_monitor_shows_its_readings_and_its_card() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[("end", "system-monitor")]);
    }));
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let end = || {
        let image = panel.screenshot();
        (0..30)
            .flat_map(|y| (width - 300..width).map(move |x| (x, y)))
            .map(|(x, y)| image.pixel(x, y))
            .collect::<Vec<_>>()
    };
    // Graphs are in color, numbers are not.
    let coloured = |pixels: &[[u8; 3]]| {
        pixels
            .iter()
            .any(|pixel| i32::from(pixel[2]) > i32::from(pixel[0]) + 60)
    };
    wait_until("the readings", || end().iter().any(|pixel| pixel[0] > 200));
    assert!(!coloured(&end()), "numbers in colour");
    // Where the readout starts, the short names first.
    let start = || {
        let image = panel.screenshot();
        (width - 300..width).find(|&x| (0..30).any(|y| Panel::lit(&image, x, y)))
    };
    let labelled = start().expect("the readout");
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.applet_settings = BTreeMap::from([(
                "system-monitor".to_owned(),
                BTreeMap::from([("labels".to_owned(), AppletValue::Switch(false))]),
            )]);
        })
        .expect("the panel's settings written");
    wait_until("the names gone", || {
        start().is_some_and(|start| start > labelled + 40)
    });
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.applet_settings = BTreeMap::from([(
                "system-monitor".to_owned(),
                BTreeMap::from([(
                    "shown-as".to_owned(),
                    AppletValue::Text("graphs".to_owned()),
                )]),
            )]);
        })
        .expect("the panel's settings written");
    wait_until("the graphs", || coloured(&end()));
    let x = (width - 300..width)
        .rev()
        .find(|&x| (0..30).any(|y| Panel::lit(&panel.screenshot(), x, y)))
        .expect("the readout")
        - 10;
    wait_until("its card", || {
        compositor.click(x, 16);
        compositor.settle();
        panel.menu_top(x).is_some()
    });
}

#[test]
fn now_playing_shows_what_plays_and_its_card() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[("end", "now-playing")]);
    }));
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let red = || {
        let image = panel.screenshot();
        (width - 300..width).find(|&x| {
            let [r, g, b] = image.pixel(x, 16);
            i32::from(r) > i32::from(g) + 60 && i32::from(r) > i32::from(b) + 60
        })
    };
    let lit = || {
        let image = panel.screenshot();
        (width - 300..width).any(|x| Panel::lit(&image, x, 16))
    };
    compositor.settle();
    assert!(!lit(), "a pill with nothing playing");
    panel
        .session
        .config()
        .update(|panel: &mut groups::Panel| {
            panel.applet_settings = BTreeMap::from([(
                "now-playing".to_owned(),
                BTreeMap::from([("always-shown".to_owned(), AppletValue::Switch(true))]),
            )]);
        })
        .expect("the panel's settings written");
    wait_until("the pill shown while nothing plays", lit);
    let cover = panel.session.directory().join("cover.png");
    Image {
        width: 8,
        height: 8,
        pixels: [255, 0, 0, 255].repeat(64),
    }
    .write_png(&cover)
    .expect("the cover written");
    let song = Song {
        cover: Some(cover),
        playing: false,
        ..Song::new()
    };
    let player = meridian_testing::player(&panel.session, "Tester", &song);
    wait_until("the pill", || red().is_some());
    let x = red().expect("the pill") + 10;
    compositor.middle_click(x, 16);
    wait_until("the player told to play", || {
        !player.calls_to("PlayPause").is_empty()
    });
    wait_until("its card", || {
        compositor.click(x, 16);
        compositor.settle();
        panel.menu_top(x).is_some()
    });
}

fn now_playing_bar() -> (Panel, impl Fn(&Panel) -> bool) {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[("end", "now-playing")]);
    }));
    let width = panel.session.compositor().outputs()[0].width;
    let lit = move |panel: &Panel| {
        let image = panel.screenshot();
        (width - 300..width).any(|x| Panel::lit(&image, x, 16))
    };
    (panel, lit)
}

fn between_tracks(player: &meridian_testing::Service) {
    let properties = player.properties_of(
        meridian_testing::PLAYER_PATH,
        "org.mpris.MediaPlayer2.Player",
    );
    properties.set("PlaybackStatus", "Stopped".to_variant());
    properties.set(
        "Metadata",
        HashMap::<String, glib::Variant>::new().to_variant(),
    );
}

fn quit(player: &meridian_testing::Service) {
    player
        .connection()
        .close_sync(gio::Cancellable::NONE)
        .expect("the player gone");
}

#[test]
fn now_playing_leaves_out_a_player_that_never_had_a_track() {
    let (panel, lit) = now_playing_bar();
    let _browser = meridian_testing::idle_player(&panel.session, "Browser");
    let other = meridian_testing::player(&panel.session, "Tester", &Song::new());
    wait_until("the pill", || lit(&panel));
    quit(&other);
    wait_until("the pill gone with the player", || !lit(&panel));
}

#[test]
fn now_playing_keeps_a_player_s_last_track_until_another_plays() {
    let (panel, lit) = now_playing_bar();
    let browser = meridian_testing::player(&panel.session, "Browser", &Song::new());
    wait_until("the pill", || lit(&panel));
    between_tracks(&browser);
    for _ in 0..10 {
        panel.session.compositor().settle();
        assert!(lit(&panel), "the pill gone between tracks");
    }
    let other = meridian_testing::player(&panel.session, "Tester", &Song::new());
    wait_until("the other player shown", || lit(&panel));
    quit(&other);
    wait_until("the pill gone with the one that played", || !lit(&panel));
}

#[test]
fn now_playing_s_card_keeps_its_size() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[("end", "now-playing")]);
    }));
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let song = Song {
        playing: false,
        ..Song::new()
    };
    let _tester = meridian_testing::player(&panel.session, "Tester", &song);
    let x = {
        let mut found = None;
        wait_until("the pill", || {
            let image = panel.screenshot();
            found = (width - 300..width).find(|&x| Panel::lit(&image, x, 16));
            found.is_some()
        });
        found.expect("the pill") + 20
    };
    wait_until("its card", || {
        compositor.click(x, 16);
        compositor.settle();
        panel.menu_top(x).is_some()
    });
    // Off the pill, whose tooltip would come over the card's top.
    compositor.move_pointer(x, 300);
    compositor.settle();
    let size = || {
        let top = panel.menu_top(x).expect("the card open");
        let (left, right) = panel.card_ends(top + 40);
        let image = panel.screenshot();
        // Below its rounded corners.
        let bottom = (top + 40..i32::try_from(image.height).expect("a height"))
            .find(|&y| !Panel::on_card(&image, left + 4, y))
            .expect("the card to end");
        (right - left, bottom - top)
    };
    let before = size();
    let long = Song {
        title: "A Song Whose Title Runs On Far Longer Than The Card Is Wide".to_owned(),
        length: Some(215_000_000),
        position: 72_000_000,
        playing: false,
        ..Song::new()
    };
    let _music = meridian_testing::player(&panel.session, "Music", &long);
    // Not settled: the long title slides along the pill for as long as it
    // shows.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(size(), before, "the card took another size");
}

#[test]
fn do_not_disturb_on_the_bar_mutes_banners_and_shows_so() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[("end", "do-not-disturb")]);
    }));
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let quiet = || {
        panel
            .session
            .config()
            .get::<groups::Toggles>()
            .do_not_disturb
    };
    // On, its icon is in the accent color.
    let on = || {
        let image = panel.screenshot();
        (width - 100..width).any(|x| accented(image.pixel(x, 16)))
    };
    let x = (width - 100..width)
        .rev()
        .find(|&x| Panel::lit(&panel.screenshot(), x, 16))
        .expect("the applet")
        - 6;
    assert!(!on());
    compositor.click(x, 16);
    wait_until("banners muted", quiet);
    wait_until("it shown on", on);
    (panel.session.config())
        .update(|toggles: &mut groups::Toggles| toggles.do_not_disturb = false)
        .expect("the toggles written");
    wait_until("it shown off", || !on());
}

#[test]
fn clipboard_on_the_bar_opens_the_history() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[("end", "clipboard")]);
    }));
    let compositor = panel.session.compositor();
    let width = compositor.outputs()[0].width;
    let x = (width - 100..width)
        .rev()
        .find(|&x| Panel::lit(&panel.screenshot(), x, 16))
        .expect("the applet")
        - 6;
    // Its card hangs from the pointer, kept on the display, to the left.
    assert_eq!(panel.card_top(x - 100), None);
    compositor.click(x, 16);
    wait_until("the history", || panel.card_top(x - 100).is_some());
}

fn casting(style: groups::EdgeStyle, glass: bool) -> (Panel, LayerInfo, Image) {
    let panel = Panel::start_in(
        Panel::builder()
            .config::<groups::Glass>(move |set| set.enabled = glass)
            .config::<groups::Panel>(move |panel| panel.style = style)
            .light(),
    );
    let compositor = panel.session.compositor();
    let layer = || {
        compositor
            .layers()
            .into_iter()
            .find(|layer| layer.namespace == "panel")
    };
    wait_until("the bar", || layer().is_some());
    compositor.settle();
    let (layer, image) = (layer().expect("the bar"), panel.screenshot());
    (panel, layer, image)
}

#[test]
fn a_bar_s_shadow_fades_out_inside_its_window() {
    let light = |image: &Image, x: i32, y: i32| -> u32 {
        image
            .pixel(x, y)
            .iter()
            .map(|&channel| u32::from(channel))
            .sum()
    };
    for style in [groups::EdgeStyle::Floating, groups::EdgeStyle::Attached] {
        let mut casts = Vec::new();
        for glass in [true, false] {
            let (_panel, layer, image) = casting(style, glass);
            let below = layer.height + 4;
            let background = light(&image, layer.width / 2, below);
            // Under the bar or its first island, by the start.
            let x = (0..layer.width / 2)
                .find(|&x| light(&image, x, layer.height / 3).abs_diff(background) > 30)
                .expect("the bar")
                + 30;
            let column: Vec<u32> = (0..below).map(|y| light(&image, x, y)).collect();
            let edge = column[layer.height as usize - 1];
            assert!(
                edge.abs_diff(background) <= 3,
                "{style:?}, glass {glass}: {column:?} down to {background}"
            );
            casts.push(column.iter().copied().min().unwrap_or(background));
        }
        assert!(
            casts.iter().all(|&darkest| darkest + 20 < 624),
            "{style:?} casts {casts:?}"
        );
    }
}

#[test]
fn clicks_under_a_bar_s_shadow_reach_the_window_there() {
    let (panel, layer, _) = casting(groups::EdgeStyle::Floating, false);
    let compositor = panel.session.compositor();
    let window = Window::open(compositor, "under");
    let under = compositor.wait_window("under");
    compositor.resize_window(under.id, 400, 300);
    compositor.move_window(under.id, 0, 0);
    compositor.settle();
    compositor.click(200, layer.height - 3);
    wait_until("the click on the window", || {
        window
            .input()
            .iter()
            .any(|input| matches!(input, Input::Button { pressed: true, .. }))
    });
}

struct ChildGuard {
    child: std::process::Child,
    _sandbox: tempfile::TempDir,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn write_red_png(path: &Path) {
    let file = fs::File::create(path).expect("red png file");
    let mut encoder = png::Encoder::new(file, 16, 16);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    let pixels = [255u8, 0, 0, 255].repeat(16 * 16);
    writer.write_image_data(&pixels).expect("png pixels");
}

const BOXED_TRAY_SCRIPT: &str = r#"
import sys
from gi.repository import Gio, GLib

host_file, host_dir = sys.argv[1], sys.argv[2]
xml = """<node><interface name="org.kde.StatusNotifierItem">
  <property name="Id" type="s" access="read"/>
  <property name="Status" type="s" access="read"/>
  <property name="IconName" type="s" access="read"/>
  <property name="IconThemePath" type="s" access="read"/>
  <property name="IconPixmap" type="a(iiay)" access="read"/>
  <property name="Menu" type="o" access="read"/>
  <property name="ItemIsMenu" type="b" access="read"/>
</interface></node>"""

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
info = Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0]
green = bytes([0xff, 0x00, 0xff, 0x00] * 16 * 16)
items = {
    "/PathItem": {
        "Id": GLib.Variant("s", "boxed-path"),
        "Status": GLib.Variant("s", "Active"),
        "IconName": GLib.Variant("s", host_file),
        "IconThemePath": GLib.Variant("s", ""),
        "IconPixmap": GLib.Variant("a(iiay)", []),
        "Menu": GLib.Variant("o", "/"),
        "ItemIsMenu": GLib.Variant("b", False),
    },
    "/ThemeItem": {
        "Id": GLib.Variant("s", "boxed-theme"),
        "Status": GLib.Variant("s", "Active"),
        "IconName": GLib.Variant("s", "host-red"),
        "IconThemePath": GLib.Variant("s", host_dir),
        "IconPixmap": GLib.Variant("a(iiay)", []),
        "Menu": GLib.Variant("o", "/"),
        "ItemIsMenu": GLib.Variant("b", False),
    },
    "/PixmapItem": {
        "Id": GLib.Variant("s", "boxed-pixmap"),
        "Status": GLib.Variant("s", "Active"),
        "IconName": GLib.Variant("s", ""),
        "IconThemePath": GLib.Variant("s", ""),
        "IconPixmap": GLib.Variant("a(iiay)", [(16, 16, green)]),
        "Menu": GLib.Variant("o", "/"),
        "ItemIsMenu": GLib.Variant("b", False),
    },
}
seen = set()
pixmap_sent = False

def register(path):
    bus.call_sync("org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher",
        "org.kde.StatusNotifierWatcher", "RegisterStatusNotifierItem",
        GLib.Variant("(s)", (path,)), None, Gio.DBusCallFlags.NONE, -1, None)

def on_get(_conn, _sender, path, _iface, prop):
    global pixmap_sent
    seen.add(path)
    if "/PathItem" in seen and "/ThemeItem" in seen and not pixmap_sent:
        pixmap_sent = True
        GLib.idle_add(lambda: (register("/PixmapItem"), False)[1])
    return items[path][prop]

for path in items:
    bus.register_object(path, info, None, on_get, None)
register("/PathItem")
register("/ThemeItem")
GLib.MainLoop().run()
"#;

const HOST_ITEM_XML: &str = r#"<node><interface name="org.kde.StatusNotifierItem">
  <property name="Id" type="s" access="read"/>
  <property name="Status" type="s" access="read"/>
  <property name="IconName" type="s" access="read"/>
  <property name="IconThemePath" type="s" access="read"/>
  <property name="IconPixmap" type="a(iiay)" access="read"/>
  <property name="Menu" type="o" access="read"/>
  <property name="ItemIsMenu" type="b" access="read"/>
</interface></node>"#;

fn spawn_boxed_tray_items(session: &Session, host_file: &Path, host_dir: &Path) -> ChildGuard {
    let sandbox = tempfile::tempdir().expect("sandbox folder");
    let info = sandbox.path().join("flatpak-info");
    fs::write(&info, "[Application]\nname=org.example.BoxedTray\n").expect("flatpak-info written");
    let address = session.session_bus().address();
    let socket = address
        .strip_prefix("unix:path=")
        .and_then(|rest| rest.split(',').next())
        .map(Path::new)
        .and_then(Path::parent)
        .expect("bus socket dir");
    let child = std::process::Command::new("bwrap")
        .arg("--die-with-parent")
        .args(["--ro-bind", "/usr", "/usr"])
        .args(["--symlink", "usr/lib64", "/lib64"])
        .args(["--symlink", "usr/lib", "/lib"])
        .args(["--symlink", "usr/bin", "/bin"])
        .args(["--proc", "/proc", "--dev", "/dev"])
        .arg("--bind")
        .args([socket, socket])
        .arg("--ro-bind")
        .arg(&info)
        .arg("/.flatpak-info")
        .env("DBUS_SESSION_BUS_ADDRESS", address)
        .args(["python3", "-c", BOXED_TRAY_SCRIPT])
        .arg(host_file)
        .arg(host_dir)
        .spawn()
        .expect("bwrap tray app spawns");
    ChildGuard {
        child,
        _sandbox: sandbox,
    }
}

#[test]
fn sandboxed_tray_items_cannot_load_host_icon_paths_or_theme_folders() {
    let host_dir = tempfile::tempdir().expect("host icon dir");
    let host_file = host_dir.path().join("host-red.png");
    write_red_png(&host_file);

    let panel = Panel::start();
    let bus = panel.session.session_bus();
    let connection = bus.connect();
    wait_until("the tray on the bus", || {
        bus.has_owner(&connection, WATCHER)
    });
    let bar = 0..panel.usable_top();

    let boxed = spawn_boxed_tray_items(&panel.session, &host_file, host_dir.path());
    wait_until("sandboxed pixmap icon in the bar", || {
        panel.green_icon(bar.clone()).is_some()
    });
    panel.session.compositor().settle();
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        panel.red_icon(bar.clone()).is_none(),
        "sandboxed tray item loaded host IconName path or IconThemePath"
    );
    drop(boxed);
    wait_until("sandboxed icon gone", || {
        panel.green_icon(bar.clone()).is_none()
    });

    let _host_app = Service::builder("org.example.HostTray")
        .object_with_properties(
            ITEM_PATH,
            HOST_ITEM_XML,
            &[
                ("Id", "host-tray".to_variant()),
                ("Status", "Active".to_variant()),
                (
                    "IconName",
                    host_file.to_string_lossy().as_ref().to_variant(),
                ),
                ("IconThemePath", "".to_variant()),
                ("IconPixmap", Vec::<(i32, i32, Vec<u8>)>::new().to_variant()),
                (
                    "Menu",
                    glib::variant::ObjectPath::try_from("/")
                        .expect("root path")
                        .to_variant(),
                ),
                ("ItemIsMenu", false.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(bus.address());
    connection
        .call_sync(
            Some(WATCHER),
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
            Some(&("org.example.HostTray",).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("host tray item registered");
    wait_until("unsandboxed host icon path shown", || {
        panel.red_icon(bar.clone()).is_some()
    });
}

mod idle_watch {
    use std::os::unix::net::UnixStream;

    use wayland_client::{
        Connection, Dispatch, EventQueue, Proxy, QueueHandle,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{wl_registry, wl_seat::WlSeat},
    };
    use wayland_protocols::ext::idle_notify::v1::client::{
        ext_idle_notification_v1::{self, ExtIdleNotificationV1},
        ext_idle_notifier_v1::ExtIdleNotifierV1,
    };

    #[derive(Default)]
    struct State {
        idled: bool,
    }

    impl Dispatch<ExtIdleNotificationV1, ()> for State {
        fn event(
            state: &mut Self,
            _: &ExtIdleNotificationV1,
            event: ext_idle_notification_v1::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if matches!(event, ext_idle_notification_v1::Event::Idled) {
                state.idled = true;
            }
        }
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    macro_rules! ignore {
        ($($iface:ty),* $(,)?) => {$(
            impl Dispatch<$iface, ()> for State {
                fn event(
                    _: &mut Self,
                    _: &$iface,
                    _: <$iface as Proxy>::Event,
                    (): &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {}
            }
        )*};
    }

    ignore!(ExtIdleNotifierV1, WlSeat);

    pub struct IdleWatch {
        connection: Connection,
        queue: EventQueue<State>,
        state: State,
    }

    impl IdleWatch {
        pub fn start(stream: UnixStream, timeout_ms: u32) -> Self {
            let connection = Connection::from_socket(stream).expect("wayland connection");
            let (globals, mut queue) =
                registry_queue_init::<State>(&connection).expect("wayland globals");
            let handle = queue.handle();
            let notifier: ExtIdleNotifierV1 = globals
                .bind(&handle, 1..=2, ())
                .expect("ext_idle_notifier_v1");
            let seat: WlSeat = globals.bind(&handle, 1..=9, ()).expect("wl_seat");
            notifier.get_idle_notification(timeout_ms, &seat, &handle, ());
            let mut state = State::default();
            queue.roundtrip(&mut state).expect("idle watch roundtrip");
            Self {
                connection,
                queue,
                state,
            }
        }

        pub fn idled(&mut self) -> bool {
            let _ = self.connection.flush();
            self.queue
                .roundtrip(&mut self.state)
                .expect("idle watch roundtrip");
            self.state.idled
        }
    }
}

#[test]
fn keep_awake_stays_active_when_its_output_disconnects() {
    let panel = Panel::start_in(Panel::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[("start", "keep-awake")]);
    }));
    let compositor = panel.session.compositor();
    let first = compositor.outputs()[0].name.clone();
    let second = compositor.plug("HEADLESS-2").name;
    wait_until("bars on both outputs", || {
        compositor
            .layers()
            .iter()
            .filter(|layer| layer.namespace == "panel")
            .count()
            == 2
    });

    compositor.click(20, 16);
    wait_until("Keep Awake pill active", || {
        let image = panel.screenshot();
        (0..80)
            .flat_map(|x| (2..30).map(move |y| (x, y)))
            .filter(|&(x, y)| accented(image.pixel(x, y)))
            .count()
            > 300
    });

    let mut watch = idle_watch::IdleWatch::start(compositor.connect(), 300);
    std::thread::sleep(Duration::from_millis(550));
    assert!(
        !watch.idled(),
        "Keep Awake should inhibit idle while both outputs are connected"
    );

    compositor.request(meridian_testing::Request::Unplug(first));
    wait_until("bar remains on second output", || {
        compositor.outputs().len() == 1
            && compositor
                .layers()
                .iter()
                .filter(|layer| layer.namespace == "panel")
                .count()
                == 1
    });
    compositor.settle();
    std::thread::sleep(Duration::from_millis(650));
    assert!(
        !watch.idled(),
        "Keep Awake should stay active on remaining output after primary disconnects"
    );

    compositor.request(meridian_testing::Request::Unplug(second));
    wait_until("zero outputs remain", || compositor.outputs().is_empty());
    let third = compositor.plug("HEADLESS-3").name;
    wait_until("bar on replacement output", || {
        compositor
            .outputs()
            .iter()
            .any(|output| output.name == third)
            && compositor
                .layers()
                .iter()
                .any(|layer| layer.namespace == "panel")
    });
    compositor.settle();
    let mut reattached = idle_watch::IdleWatch::start(compositor.connect(), 300);
    std::thread::sleep(Duration::from_millis(550));
    assert!(
        !reattached.idled(),
        "Keep Awake should re-inhibit once a replacement output connects"
    );
}
