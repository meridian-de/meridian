//! The dock in a session of its own, with two installed apps of which the
//! first is pinned, driven with the pointer as a person would. The apps
//! leave a line in a file of their own each time they start; their windows
//! are the test's.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use glib::prelude::*;
use meridian_config::groups::{self, AppletValue, DeviceType, Mobile};
use meridian_testing::{
    Client, Fake, Image, KeyAction, Keys, OutputInfo, Rect, Service, Session, SessionBuilder, Song,
    TouchAction, Window, WindowId, WindowInfo, wait_until,
};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const ALPHA: &str = "org.example.Alpha";
const BETA: &str = "org.example.Beta";
const GAMMA: &str = "org.example.Gamma";
const CARD: u32 = 0x36_36_3a;
const EDGE_BAND: i32 = 20;
const HOME_FIELD: i32 = 58;
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

fn centre(rect: Rect) -> (i32, i32) {
    (rect.x + rect.width / 2, rect.y + rect.height / 2)
}

fn close_to(pixel: [u8; 3], color: u32, tolerance: u8) -> bool {
    let [_, red, green, blue] = color.to_be_bytes();
    pixel
        .iter()
        .zip([red, green, blue])
        .all(|(&have, want)| have.abs_diff(want) <= tolerance)
}

fn color_of(pixel: [u8; 3]) -> u32 {
    let [red, green, blue] = pixel;
    u32::from_be_bytes([0, red, green, blue])
}

fn pause(msec: u64) {
    thread::sleep(Duration::from_millis(msec));
}

struct Dock {
    session: Session,
    shell: Client,
    width: i32,
    height: i32,
}

/// What the tests have on the dock unless they say otherwise: all but Show
/// Apps and the Trash.
const APPLETS: [&str; 6] = [
    "apps",
    "separator",
    "minimized",
    "separator#2",
    "folders",
    "drives",
];

fn applets(more: &[&str]) -> Vec<(String, String)> {
    list(&APPLETS.iter().chain(more).copied().collect::<Vec<_>>())
}

fn list(items: &[&str]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|item| ("center".to_owned(), (*item).to_owned()))
        .collect()
}

fn lanes(placed: &[(&str, &str)]) -> Vec<(String, String)> {
    placed
        .iter()
        .map(|&(lane, item)| (lane.to_owned(), item.to_owned()))
        .collect()
}

impl Dock {
    /// Icons at rest where they are measured, and the pinned app in the
    /// middle; tests turn the rest on.
    fn builder() -> SessionBuilder {
        Session::builder()
            .size(1280, 800)
            .dark()
            .config::<groups::Dock>(move |dock| {
                dock.favorite_apps = vec![format!("{ALPHA}.desktop")];
            })
            .config::<groups::Dock>(|dock| dock.magnification = false)
            .config::<groups::Dock>(|dock| dock.show_downloads = false)
            .config::<groups::Dock>(|dock| dock.applets = applets(&[]))
    }

    fn start() -> Self {
        Self::start_with(Self::builder())
    }

    fn start_with(builder: SessionBuilder) -> Self {
        Self::start_running(builder, |session| session.command(SHELL))
    }

    fn start_running(builder: SessionBuilder, shell: impl FnOnce(&Session) -> Command) -> Self {
        Self::start_installed(builder, &[ALPHA, BETA], shell)
    }

    fn start_installed(
        builder: SessionBuilder,
        apps: &[&str],
        shell: impl FnOnce(&Session) -> Command,
    ) -> Self {
        let dock = Self::started(builder, apps, shell);
        wait_until("the dock to take room", || {
            let area = dock.usable();
            dock.usable_bottom() < dock.height || area.x > 0 || area.x + area.width < dock.width
        });
        dock.settle();
        dock
    }

    fn start_mobile(builder: SessionBuilder) -> Self {
        Self::start_mobile_with(builder, &[ALPHA, BETA])
    }

    fn start_mobile_with(builder: SessionBuilder, apps: &[&str]) -> Self {
        Self::start_mobile_running(builder, apps, |session| session.command(SHELL))
    }

    fn start_mobile_running(
        builder: SessionBuilder,
        apps: &[&str],
        shell: impl FnOnce(&Session) -> Command,
    ) -> Self {
        let dock = Self::started(builder, apps, shell);
        wait_until("the dock", || {
            dock.session
                .compositor()
                .layers()
                .iter()
                .any(|layer| layer.namespace == "dock" && layer.width > 0)
        });
        dock.settle();
        dock
    }

    fn started(
        builder: SessionBuilder,
        apps: &[&str],
        shell: impl FnOnce(&Session) -> Command,
    ) -> Self {
        let session = builder.start();
        fs::create_dir_all(session.directory().join("data/applications"))
            .expect("the applications directory");
        for app in apps {
            install(&session, app, &mark(&session, app), "");
        }
        let shell = session.client(shell(&session));
        let output = session.compositor().outputs()[0].clone();
        Self {
            session,
            shell,
            width: output.width,
            height: output.height,
        }
    }

    fn settle(&self) {
        self.session.compositor().settle();
    }

    fn first_home_icon(&self) -> Option<(i32, i32)> {
        let image = self.screenshot();
        let wallpaper = image.pixel(2, self.height / 2);
        (60..self.height / 2).find_map(|y| {
            (0..self.width / 4)
                .find(|&x| {
                    image
                        .pixel(x, y)
                        .iter()
                        .zip(wallpaper)
                        .any(|(&channel, wallpaper)| channel.abs_diff(wallpaper) > 40)
                })
                .map(|x| (x, y))
        })
    }

    fn icon_right_of(&self, x: i32, y: i32) -> Option<i32> {
        let image = self.screenshot();
        let wallpaper = image.pixel(2, self.height / 2);
        let differs = |x: i32| {
            image
                .pixel(x, y)
                .iter()
                .zip(wallpaper)
                .any(|(&channel, wallpaper)| channel.abs_diff(wallpaper) > 40)
        };
        let gap = (x..self.width).find(|&x| !differs(x))?;
        (gap..self.width).find(|&x| differs(x))
    }

    fn home_cell(&self, app: &str) -> Option<(u32, u32, u32)> {
        let key = format!("{app}.desktop");
        (self.home().places.into_iter())
            .find(|place| place.key == key)
            .map(|place| (place.page, place.column, place.row))
    }

    fn home(&self) -> groups::MobileHome {
        self.session.config().get()
    }

    fn change_mobile(&self, change: impl FnOnce(&mut Mobile)) {
        self.session
            .config()
            .update(change)
            .expect("the mobile settings written");
    }

    fn middle_of_dock(&self) -> Option<(i32, i32)> {
        let image = self.screenshot();
        let x = self.width / 2;
        let wallpaper = image.pixel(2, self.height - 30);
        let differs = |y: i32| {
            image
                .pixel(x, y)
                .iter()
                .zip(wallpaper)
                .any(|(&channel, wallpaper)| channel.abs_diff(wallpaper) > 40)
        };
        let above = self.height - 200;
        let bottom = (above..self.height - EDGE_BAND - HOME_FIELD)
            .rev()
            .find(|&y| differs(y))?;
        let top = (above..bottom).rev().find(|&y| !differs(y))?;
        Some((x, i32::midpoint(top, bottom)))
    }

    fn usable(&self) -> Rect {
        self.session.compositor().outputs()[0].usable
    }

    fn usable_bottom(&self) -> i32 {
        let usable = self.usable();
        usable.y + usable.height
    }

    fn dock_centre(&self) -> (i32, i32) {
        let top = self.usable_bottom();
        (self.width / 2, top + (self.height - top) / 2)
    }

    fn open(&self, app_id: &str) -> (Window, WindowInfo) {
        let window = Window::open(self.session.compositor(), app_id);
        let info = self.session.compositor().wait_window(app_id);
        (window, info)
    }

    fn info(&self, window: WindowId) -> WindowInfo {
        self.session.compositor().window(window)
    }

    fn focused(&self, window: WindowId) -> bool {
        self.info(window).focused
    }

    #[track_caller]
    fn icon_of(&self, window: WindowId) -> Rect {
        let mut icon = None;
        wait_until("the dock to place the window", || {
            icon = self.info(window).icon;
            icon.is_some()
        });
        icon.expect("an icon")
    }

    #[track_caller]
    fn resting_icon(&self, window: WindowId) -> Rect {
        let mut seen = vec![self.icon_of(window)];
        wait_until("the icon to come to rest", || {
            pause(200);
            seen.push(self.icon_of(window));
            seen[seen.len() - 1] == seen[seen.len() - 2]
        });
        seen[seen.len() - 1]
    }

    #[track_caller]
    fn moved_icon(&self, window: WindowId, icon: Rect) -> Rect {
        wait_until("the window's place in the dock to move", || {
            self.icon_of(window) != icon
        });
        self.settle();
        self.icon_of(window)
    }

    fn screenshot(&self) -> Image {
        self.session.compositor().screenshot()
    }

    fn move_pointer(&self, x: i32, y: i32) {
        self.session.compositor().move_pointer(x, y);
    }

    fn click(&self, (x, y): (i32, i32)) {
        self.session.compositor().click(x, y);
    }

    fn set_device(&self, device_type: DeviceType) {
        (self.session.config())
            .update(|device: &mut groups::DeviceSettings| device.device_type = device_type)
            .expect("the device type written");
    }

    fn motion(&self, change: impl FnOnce(&mut groups::Motion)) {
        (self.session.config())
            .update(change)
            .expect("the motion settings written");
    }

    fn appearance(&self, change: impl FnOnce(&mut groups::Appearance)) {
        (self.session.config())
            .update(change)
            .expect("the appearance written");
    }

    fn dock_settings(&self) -> groups::Dock {
        self.session.config().get()
    }

    fn change_dock(&self, change: impl FnOnce(&mut groups::Dock)) {
        (self.session.config().update(change)).expect("the dock's settings written");
    }

    fn setting(&self, schema: &str, key: &str) -> String {
        let mut command = self.session.command("gsettings");
        command.args(["get", schema, key]);
        let output = command.output().expect("gsettings runs");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn notify(&self, entry: &str, urgency: u8) -> u32 {
        let bus = self.session.session_bus();
        let connection = bus.connect();
        wait_until("the notification server", || {
            bus.has_owner(&connection, NOTIFICATIONS)
        });
        let hints = HashMap::from([
            ("desktop-entry", entry.to_variant()),
            ("urgency", urgency.to_variant()),
        ]);
        let reply = connection
            .call_sync(
                Some(NOTIFICATIONS),
                NOTIFICATIONS_PATH,
                NOTIFICATIONS,
                "Notify",
                Some(
                    &(
                        "",
                        0u32,
                        "",
                        "Hello",
                        "",
                        vec!["default", "Open"],
                        hints,
                        -1i32,
                    )
                        .to_variant(),
                ),
                Some(glib::VariantTy::new("(u)").expect("a type")),
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the notification sent");
        reply.get::<(u32,)>().expect("its id").0
    }

    fn withdraw(&self, id: u32) {
        self.session
            .session_bus()
            .connect()
            .call_sync(
                Some(NOTIFICATIONS),
                NOTIFICATIONS_PATH,
                NOTIFICATIONS,
                "CloseNotification",
                Some(&(id,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the notification taken back");
    }

    fn launches(&self, app: &str) -> usize {
        fs::read_to_string(launched(&self.session, app)).map_or(0, |text| text.lines().count())
    }

    #[track_caller]
    fn wait_launched(&self, app: &str) {
        wait_until(&format!("{app} to start"), || self.launches(app) > 0);
    }

    fn plate_ends(&self) -> (i32, i32) {
        let image = self.screenshot();
        let y = self.dock_centre().1;
        let on_plate: Vec<i32> = (0..self.width)
            .filter(|&x| close_to(image.pixel(x, y), CARD, 8))
            .collect();
        (
            *on_plate.first().expect("a plate"),
            *on_plate.last().expect("a plate"),
        )
    }

    fn card_width(&self) -> i32 {
        let image = self.screenshot();
        let on_card: Vec<i32> = (self.usable().y..self.usable_bottom() - 10)
            .flat_map(|y| (0..self.width).map(move |x| (x, y)))
            .filter(|&(x, y)| close_to(image.pixel(x, y), CARD, 8))
            .map(|(x, _)| x)
            .collect();
        on_card
            .iter()
            .max()
            .map_or(0, |right| right - on_card.iter().min().unwrap_or(right))
    }

    fn card_top(&self, x: i32) -> Option<i32> {
        let image = self.screenshot();
        (self.usable().y..self.usable_bottom() - 10).find(|&y| close_to(image.pixel(x, y), CARD, 8))
    }

    fn card_middle(&self) -> Option<i32> {
        let image = self.screenshot();
        let on_card: Vec<i32> = (self.usable().y..self.usable_bottom() - 10)
            .flat_map(|y| (0..self.width).map(move |x| (x, y)))
            .filter(|&(x, y)| close_to(image.pixel(x, y), CARD, 8))
            .map(|(x, _)| x)
            .collect();
        Some(on_card.iter().min()?.midpoint(*on_card.iter().max()?))
    }
}

fn launched(session: &Session, app: &str) -> PathBuf {
    session.directory().join(format!("{app}.launched"))
}

fn mark(session: &Session, app: &str) -> String {
    format!("echo >> {}", launched(session, app).display())
}

fn install(session: &Session, app: &str, command: &str, more: &str) {
    fs::write(
        session
            .directory()
            .join(format!("data/applications/{app}.desktop")),
        format!(
            "[Desktop Entry]\nType=Application\nName={app}\nExec=sh -c \"{command}\" {app} %u\n\
             Icon=application-x-executable\n{more}"
        ),
    )
    .expect("the app installed");
}

fn handle(session: &Session, kind: &str, app: &str) {
    fs::write(
        session.directory().join("config/mimeapps.list"),
        format!("[Default Applications]\n{kind}={app}.desktop\n"),
    )
    .expect("the default app set");
}

#[test]
fn the_dock_keeps_the_bottom_of_the_display_to_itself() {
    let dock = Dock::start_with(
        Dock::builder().config::<groups::WindowBorders>(|borders| borders.enabled = false),
    );
    let area = dock.usable();
    assert_eq!((area.x, area.width), (0, dock.width));
    assert!(dock.usable_bottom() > dock.height - 150, "{area:?}");
    // Down to the top of its plate, the clear margin above left to the
    // room kept around windows.
    let (left, _) = dock.plate_ends();
    let plate_top = dock.screenshot().pixel(left + 30, dock.usable_bottom() + 2);
    assert!(close_to(plate_top, CARD, 8), "{plate_top:02x?}");

    // Maximized, tiled over what the dock leaves, 8 pixels kept around it.
    let (_big, window) = dock.open("big");
    dock.session.compositor().maximize(window.id, true);
    dock.settle();
    assert_eq!(dock.info(window.id).height, area.height - 16);
}

#[test]
fn a_dock_along_a_side_keeps_that_side_to_itself() {
    let dock = Dock::start_with(
        Dock::builder().config::<groups::Dock>(|dock| dock.edge_landscape = groups::DockEdge::Left),
    );
    let area = dock.usable();
    assert!(area.x > 40 && area.x < 150, "{area:?}");
    assert_eq!(dock.usable_bottom(), dock.height);
    let (_alpha, alpha) = dock.open(ALPHA);
    let icon = dock.resting_icon(alpha.id);
    assert!(
        icon.x + icon.width <= area.x && icon.y > area.y,
        "{icon:?} beside {area:?}"
    );
    dock.change_dock(|dock| dock.edge_landscape = groups::DockEdge::Right);
    wait_until("the dock along the right", || {
        let area = dock.usable();
        area.x == 0 && area.x + area.width < dock.width - 40
    });
    let icon = dock.moved_icon(alpha.id, icon);
    let area = dock.usable();
    assert!(icon.x >= area.x + area.width, "{icon:?} beside {area:?}");
}

#[test]
fn a_display_taller_than_wide_takes_the_portrait_edge() {
    let dock = Dock::start_with(
        Dock::builder()
            .size(800, 1280)
            .config::<groups::Dock>(|dock| dock.edge_landscape = groups::DockEdge::Left)
            .config::<groups::Dock>(|dock| dock.edge_portrait = groups::DockEdge::Right),
    );
    let area = dock.usable();
    assert!(
        area.x == 0 && area.x + area.width < dock.width - 40,
        "{area:?}"
    );
}

#[test]
fn a_dock_moved_to_a_side_keeps_its_size() {
    let dock = Dock::start_with(
        Dock::builder()
            .size(400, 869)
            .config::<groups::Dock>(|dock| dock.applets = list(&["show-apps", "apps"])),
    );
    let from_bottom = dock.height - dock.usable_bottom();
    for (edge, room) in [
        (
            groups::DockEdge::Right,
            Box::new(|area: Rect| dock.width - area.x - area.width) as Box<dyn Fn(Rect) -> i32>,
        ),
        (groups::DockEdge::Left, Box::new(|area: Rect| area.x)),
    ] {
        dock.change_dock(|dock| dock.edge_portrait = edge);
        wait_until("the dock to take room on the side", || {
            dock.usable_bottom() == dock.height && room(dock.usable()) > 0
        });
        dock.settle();
        pause(500);
        assert_eq!(room(dock.usable()), from_bottom, "along the {edge:?}");
    }
}

#[test]
fn a_phone_s_dock_gives_its_room_to_windows_whatever_set() {
    let dock = Dock::start_with(Dock::builder().size(400, 869));
    dock.set_device(DeviceType::Phone);
    let given_back = || {
        let area = dock.usable();
        dock.usable_bottom() == dock.height && area.x + area.width == dock.width
    };
    wait_until("the room given back", given_back);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Always);
    dock.settle();
    pause(500);
    assert!(given_back(), "{:?}", dock.usable());
}

/// A phone's dock holds the pinned apps alone: neither the applets the
/// Dock page places nor apps running that are not pinned.
#[test]
fn a_phone_s_dock_holds_the_pinned_apps_alone() {
    let dock = Dock::start_mobile(
        Dock::builder()
            .device(DeviceType::Phone)
            .config::<groups::Dock>(|dock| dock.applets = list(&["show-apps", "trash", "apps"])),
    );
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_stray_window, stray) = dock.open("stray");
    let icon = dock.resting_icon(alpha.id);
    let middle = icon.x + icon.width / 2;
    assert!(
        (middle - dock.width / 2).abs() <= 2,
        "the pinned app beside others: {icon:?}"
    );
    assert_eq!(
        dock.info(stray.id).icon,
        None,
        "the unpinned app on the dock"
    );
}

fn accented([red, green, blue]: [u8; 3]) -> bool {
    u16::from(blue) > u16::from(red) + 60 && u16::from(blue) > u16::from(green) + 20
}

fn dot_of(icon: Rect) -> (i32, i32) {
    (
        icon.x + icon.width - icon.width / 9,
        icon.y + icon.height / 9,
    )
}

#[test]
fn an_app_with_notifications_listed_has_a_dot_on_its_icon_in_the_dock() {
    let dock = Dock::start();
    let (_window, alpha) = dock.open(ALPHA);
    let (x, y) = dot_of(dock.resting_icon(alpha.id));
    let lit = || {
        dock.settle();
        accented(dock.screenshot().pixel(x, y))
    };
    assert!(!lit(), "a dot with no notification");
    dock.notify(ALPHA, 0);
    pause(300);
    assert!(!lit(), "a dot for a notification of low urgency");
    let id = dock.notify(ALPHA, 1);
    wait_until("the dot", lit);
    dock.withdraw(id);
    wait_until("the dot gone", || !lit());
}

#[test]
fn dots_are_left_off_for_all_apps_or_one_as_set() {
    let dock = Dock::start();
    let (_window, alpha) = dock.open(ALPHA);
    let (x, y) = dot_of(dock.resting_icon(alpha.id));
    let lit = || {
        dock.settle();
        accented(dock.screenshot().pixel(x, y))
    };
    let notifications = |change: fn(&mut meridian_config::groups::Notifications)| {
        (dock.session.config())
            .update(change)
            .expect("the notification settings written");
    };
    notifications(|notifications| notifications.dots = false);
    dock.notify(ALPHA, 1);
    pause(300);
    assert!(!lit(), "a dot with dots off");
    notifications(|notifications| notifications.dots = true);
    wait_until("the dot", lit);
    notifications(|notifications| {
        notifications.apps_without_dots = vec!["org-example-alpha".to_owned()];
    });
    wait_until("the dot gone for the app", || !lit());
}

fn with_a_notification_in_its_menu(head: impl FnOnce(&Dock, (i32, i32))) {
    let dock = Dock::start();
    let (_window, alpha) = dock.open(ALPHA);
    let icon = dock.resting_icon(alpha.id);
    let (x, y) = dot_of(icon);
    let lit = || {
        dock.settle();
        accented(dock.screenshot().pixel(x, y))
    };
    dock.notify(ALPHA, 1);
    wait_until("the dot", lit);
    let (middle_x, middle_y) = centre(icon);
    dock.session.compositor().right_click(middle_x, middle_y);
    wait_until("the menu to open", || dock.card_width() > 0);
    dock.settle();
    let top = dock.card_top(middle_x).expect("the menu's card");
    head(&dock, (middle_x, top + 40));
    wait_until("the notification gone, and the dot", || !lit());
}

#[test]
fn a_click_on_the_notification_heading_an_app_s_menu_opens_it() {
    with_a_notification_in_its_menu(Dock::click);
}

#[test]
fn the_notification_heading_an_app_s_menu_is_thrown_away_sideways() {
    with_a_notification_in_its_menu(|dock, (x, y)| {
        dock.session.compositor().drag((x - 60, y), (x + 140, y));
    });
}

#[test]
fn an_app_s_icon_on_home_has_its_dot() {
    let dock = Dock::start_mobile(
        Dock::builder()
            .size(400, 869)
            .device(DeviceType::Phone)
            .config::<groups::AppGrid>(move |grid| {
                grid.order = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
            }),
    );
    wait_until("an icon on home", || dock.first_home_icon().is_some());
    dock.settle();
    let (_window, beta) = dock.open(BETA);
    let mut icon = None;
    wait_until("the icon's place on home", || {
        icon = dock
            .info(beta.id)
            .icon
            .filter(|icon| icon.y < dock.height / 2);
        icon.is_some()
    });
    let icon = icon.expect("a place on home");
    let (x, y) = dot_of(icon);
    dock.session.compositor().chord(&["Super_L", "a"]);
    wait_until("home", || !dock.focused(beta.id));
    let lit = || {
        dock.settle();
        accented(dock.screenshot().pixel(x, y))
    };
    assert!(!lit(), "a dot with no notification");
    dock.notify(BETA, 1);
    wait_until("the dot", lit);
    // Its menu, under it, starts with the notification, which a click
    // opens.
    let (middle, bottom) = (icon.x + icon.width / 2, icon.y + icon.height);
    dock.session.compositor().right_click(middle, bottom - 10);
    let mut top = None;
    wait_until("the menu", || {
        dock.settle();
        let image = dock.screenshot();
        top = (bottom..dock.height).find(|&y| close_to(image.pixel(middle, y), CARD, 8));
        top.is_some()
    });
    dock.click((middle, top.expect("the menu's card") + 40));
    wait_until("the notification gone, and the dot", || !lit());
}

#[test]
fn a_mobile_display_s_home_starts_the_apps_not_in_its_dock() {
    let dock = Dock::start_mobile(
        Dock::builder()
            .size(400, 869)
            .device(DeviceType::Phone)
            .config::<groups::AppGrid>(move |grid| {
                grid.order = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
            }),
    );
    let home = || {
        dock.session
            .compositor()
            .layers()
            .into_iter()
            .find(|layer| layer.namespace == "home")
    };
    wait_until("home", || home().is_some_and(|home| home.width == 400));
    assert_eq!(home().map(|home| home.layer), Some("bottom".to_owned()));
    dock.settle();
    // The first icon under the bar: of the second app in order, the first
    // being in the dock.
    let drawn = dock.first_home_icon().expect("an icon on home");
    dock.click((drawn.0 + 4, drawn.1 + 12));
    dock.wait_launched(BETA);
    assert_eq!(dock.launches(ALPHA), 0, "the app in the dock started");
    dock.set_device(DeviceType::Desktop);
    wait_until("home gone", || home().is_none());
}

#[test]
fn a_tap_on_home_brings_back_the_window_of_an_app_running() {
    let dock = Dock::start_mobile(
        Dock::builder()
            .size(400, 869)
            .device(DeviceType::Phone)
            .config::<groups::AppGrid>(move |grid| {
                grid.order = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
            }),
    );
    wait_until("an icon on home", || dock.first_home_icon().is_some());
    dock.settle();
    let (x, y) = dock.first_home_icon().expect("an icon on home");
    let (_beta_window, beta) = dock.open(BETA);
    wait_until("the app focused", || dock.focused(beta.id));
    dock.session.compositor().chord(&["Super_L", "a"]);
    wait_until("home", || !dock.focused(beta.id));
    dock.settle();
    dock.click((x + 4, y + 12));
    wait_until("the app's window back", || dock.focused(beta.id));
    pause(500);
    assert_eq!(dock.launches(BETA), 0, "the app started again");
}

#[test]
fn home_tells_where_a_window_s_app_has_its_icon() {
    let dock = Dock::start_mobile(
        Dock::builder()
            .size(400, 869)
            .device(DeviceType::Phone)
            .config::<groups::AppGrid>(move |grid| {
                grid.order = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
            }),
    );
    let mut drawn = None;
    wait_until("an icon on home", || {
        drawn = dock.first_home_icon();
        drawn.is_some()
    });
    dock.settle();
    let (x, y) = dock.first_home_icon().expect("an icon on home");
    let (_beta_window, beta) = dock.open(BETA);
    let (_alpha_window, alpha) = dock.open(ALPHA);
    let (_stray_window, stray) = dock.open("stray");
    wait_until("the icon's place on home", || {
        dock.info(beta.id).icon.is_some_and(|icon| {
            (icon.x..icon.x + icon.width).contains(&(x + 4))
                && (icon.y..icon.y + icon.height).contains(&(y + 4))
        })
    });
    let docked = dock.resting_icon(alpha.id);
    assert!(docked.y > dock.height / 2, "{docked:?}");
    assert_eq!(dock.info(stray.id).icon, None);
}

#[test]
fn a_launch_from_home_that_opens_no_window_goes_back_into_its_icon() {
    let builder = Dock::builder()
        .size(400, 869)
        .device(DeviceType::Phone)
        .animated(1.0)
        .config::<groups::AppGrid>(move |grid| {
            grid.order = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
        });
    let dock = Dock::started(builder, &[ALPHA], |session| session.command(SHELL));
    install(
        &dock.session,
        BETA,
        &format!("sleep 1; {}", mark(&dock.session, BETA)),
        "",
    );
    let mut icon = None;
    wait_until("an icon on home", || {
        icon = dock.first_home_icon();
        icon.is_some()
    });
    dock.settle();
    let (x, y) = dock.first_home_icon().expect("an icon on home");
    let far = (dock.width - 10, dock.height / 2);
    let before = dock.screenshot().pixel(far.0, far.1);
    dock.click((x + 4, y + 12));
    let tapped = std::time::Instant::now();
    wait_until("the card over the display", || {
        dock.screenshot().pixel(far.0, far.1) != before
    });
    dock.wait_launched(BETA);
    wait_until("the card gone", || {
        dock.screenshot().pixel(far.0, far.1) == before
    });
    assert!(
        tapped.elapsed() < Duration::from_secs(5),
        "{:?}",
        tapped.elapsed()
    );
}

#[test]
fn a_name_on_home_takes_the_width_of_its_cell() {
    let dock = Dock::start_mobile_with(
        Dock::builder()
            .size(400, 869)
            .device(DeviceType::Phone)
            .config::<groups::AppGrid>(move |grid| {
                grid.order = vec![format!("{BETA}.desktop"), format!("{GAMMA}.desktop")];
            }),
        &[ALPHA, BETA, GAMMA],
    );
    let mut first = None;
    wait_until("an icon on home", || {
        first = dock.first_home_icon();
        first.is_some()
    });
    dock.settle();
    let (_, top) = dock.first_home_icon().expect("an icon on home");
    let image = dock.screenshot();
    let wallpaper = image.pixel(2, dock.height / 2);
    let differs = |x: i32, y: i32, by: u8| {
        image
            .pixel(x, y)
            .iter()
            .zip(wallpaper)
            .any(|(&channel, wallpaper)| channel.abs_diff(wallpaper) > by)
    };
    let drawn = |x: i32, y: i32| differs(x, y, 40);
    // Across the icons' middles: the first icon, then the second's start.
    let middle = top + 10;
    let left = (0..dock.width)
        .find(|&x| drawn(x, middle))
        .expect("the first icon's start");
    let end = (left..dock.width)
        .find(|&x| !drawn(x, middle))
        .expect("the first icon's end");
    let next = (end..dock.width)
        .find(|&x| drawn(x, middle))
        .expect("a second icon beside the first");
    let (size, pitch) = (end - left, next - left);
    let cell = (left + size / 2 - pitch / 2).max(0)..left + size / 2 + pitch / 2;
    // Thin white letters on the light wallpaper differ from it less.
    let lit = |x: i32, y: i32| differs(x, y, 16);
    let row_lit = |y: i32| cell.clone().any(|x| lit(x, y));
    let below = |from: i32, wanted: bool| {
        (from..dock.height)
            .find(|&y| row_lit(y) == wanted)
            .expect("the icon, then its name, under it")
    };
    let name_top = below(below(top, false), true);
    let name_bottom = below(name_top, false);
    // The name, its own name too long for any cell, under the icon.
    let named: Vec<i32> = (name_top..name_bottom)
        .flat_map(|y| cell.clone().map(move |x| (x, y)))
        .filter(|&(x, y)| lit(x, y))
        .map(|(x, _)| x)
        .collect();
    let width = named.iter().max().expect("a name") - named.iter().min().expect("a name") + 1;
    assert!(
        width > pitch - 12,
        "a name {width} wide in cells {pitch} apart"
    );
}

#[test]
fn home_s_icons_grow_with_fewer_columns() {
    let dock = Dock::start_mobile(Dock::builder().size(400, 869).device(DeviceType::Phone));
    let mut first = None;
    wait_until("an icon on home", || {
        first = dock.first_home_icon();
        first.is_some()
    });
    dock.settle();
    let (x, y) = dock.first_home_icon().expect("an icon on home");
    dock.change_mobile(|mobile| mobile.home_grid = "3x4".to_owned());
    wait_until("the icon larger, further down and right", || {
        dock.first_home_icon()
            .is_some_and(|(across, down)| across > x && down > y)
    });
}

/// A Mobile display's dock holds apps of its own, apart from those pinned
/// to the dock elsewhere.
#[test]
fn a_mobile_display_s_dock_holds_its_own_apps() {
    let dock = Dock::start_mobile(
        Dock::builder()
            .device(DeviceType::Phone)
            .config::<groups::MobileHome>(|home| {
                home.dock_apps = Some(vec![format!("{BETA}.desktop")]);
            }),
    );
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    dock.icon_of(beta.id);
    assert_eq!(dock.info(alpha.id).icon, None, "the app pinned elsewhere");
}

#[test]
fn a_mobile_display_s_dock_stays_on_home_under_the_apps() {
    let dock = Dock::start_mobile(
        Dock::builder()
            .device(DeviceType::Phone)
            .config::<groups::MobileHome>(|home| {
                home.dock_apps = Some(vec![format!("{BETA}.desktop")]);
            }),
    );
    let (_beta, beta) = dock.open(BETA);
    let (_alpha, _) = dock.open(ALPHA);
    let until = std::time::Instant::now() + Duration::from_millis(1500);
    while std::time::Instant::now() < until {
        let icon = dock.icon_of(beta.id);
        assert!(
            icon.y + icon.height <= dock.height,
            "the dock hid: {icon:?}"
        );
        pause(10);
    }
    let layer = dock
        .session
        .compositor()
        .layers()
        .into_iter()
        .find(|layer| layer.namespace == "dock")
        .map(|layer| layer.layer);
    assert_eq!(layer.as_deref(), Some("bottom"));
    assert_eq!(dock.usable_bottom(), dock.height);
}

#[test]
fn show_apps_on_a_mobile_display_goes_home() {
    let dock = Dock::start_mobile(Dock::builder().device(DeviceType::Phone));
    let (_beta, beta) = dock.open(BETA);
    wait_until("the app focused", || dock.info(beta.id).focused);
    let compositor = dock.session.compositor();
    compositor.chord(&["Super_L", "a"]);
    wait_until("home", || !dock.info(beta.id).focused);
    dock.settle();
    let grid_held = compositor
        .layers()
        .into_iter()
        .any(|layer| layer.namespace == "app-grid" && layer.keyboard == "exclusive");
    assert!(!grid_held, "the grid opened");
}

#[test]
fn icons_are_dragged_between_home_and_a_mobile_display_s_dock() {
    let dock = Dock::start_mobile(
        Dock::builder()
            .size(400, 869)
            .device(DeviceType::Phone)
            .config::<groups::MobileHome>(|home| {
                home.dock_apps = Some(vec![format!("{ALPHA}.desktop")]);
            })
            .config::<groups::AppGrid>(move |grid| {
                grid.order = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
            }),
    );
    let mut docked = None;
    wait_until("the dock's app", || {
        docked = dock.middle_of_dock();
        docked.is_some()
    });
    wait_until("an icon on home", || dock.first_home_icon().is_some());
    dock.settle();
    let docked = dock.middle_of_dock().expect("the dock's app");
    let compositor = dock.session.compositor();
    compositor.hold_dragged(docked, (dock.width / 2, dock.height / 3));
    dock.settle();
    compositor.release();
    wait_until("Alpha out of the dock", || {
        dock.home().dock_apps == Some(Vec::new())
    });
    dock.settle();
    let (x, y) = dock.first_home_icon().expect("an icon on home");
    compositor.hold_dragged((x + 4, y + 12), (dock.width / 2 + 16, docked.1));
    compositor.move_pointer(dock.width / 2 + 18, docked.1);
    dock.settle();
    compositor.release();
    wait_until("an app in the dock", || {
        dock.home().dock_apps.is_some_and(|apps| !apps.is_empty())
    });
}

fn home_of_two() -> Dock {
    let builder = Dock::builder()
        .size(400, 869)
        .device(DeviceType::Phone)
        .config::<groups::MobileHome>(|home| home.dock_apps = Some(vec!["none.desktop".to_owned()]))
        .config::<groups::AppGrid>(move |grid| {
            grid.order = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
        });
    let dock = Dock::start_mobile_running(builder, &[ALPHA, BETA], |session| {
        let shared = session.directory().join("shared");
        fs::create_dir_all(&shared).expect("a directory of shared data");
        std::os::unix::fs::symlink("/usr/share/icons", shared.join("icons"))
            .expect("the icon themes linked");
        let mut shell = session.command(SHELL);
        shell.env("XDG_DATA_DIRS", shared);
        shell
    });
    wait_until("an icon on home", || dock.first_home_icon().is_some());
    dock.settle();
    dock
}

#[test]
fn home_s_icons_take_the_size_set_for_them() {
    let dock = home_of_two();
    let (_, medium) = dock.first_home_icon().expect("Alpha on home");
    dock.change_mobile(|mobile| mobile.home_icon_size = groups::IconSize::Large);
    wait_until("Alpha larger", || {
        dock.first_home_icon().is_some_and(|(_, top)| top < medium)
    });
    dock.change_mobile(|mobile| mobile.home_icon_size = groups::IconSize::Small);
    wait_until("Alpha smaller", || {
        dock.first_home_icon().is_some_and(|(_, top)| top > medium)
    });
}

#[test]
fn an_icon_dragged_on_home_stays_where_it_is_let_go_its_cell_left_empty() {
    let dock = home_of_two();
    let (x, y) = dock.first_home_icon().expect("Alpha on home");
    let compositor = dock.session.compositor();
    compositor.hold_dragged((x + 4, y + 12), (x + 4, dock.height / 2));
    compositor.move_pointer(x + 6, dock.height / 2);
    dock.settle();
    compositor.release();
    wait_until("home's cells kept", || dock.home_cell(ALPHA).is_some());
    assert_eq!(dock.home_cell(BETA), Some((0, 1, 0)), "Beta moved");
    let alpha = dock.home_cell(ALPHA).expect("Alpha kept");
    assert_eq!(
        (alpha.0, alpha.1),
        (0, 0),
        "Alpha on another page or column"
    );
    assert!(alpha.2 > 1, "Alpha not taken down: {alpha:?}");
    dock.settle();
    assert_ne!(
        dock.first_home_icon(),
        Some((x, y)),
        "an icon still in the first cell"
    );
}

#[test]
fn an_icon_let_go_on_another_s_cell_moves_that_one_to_the_nearest_free_cell() {
    let dock = home_of_two();
    let (x, y) = dock.first_home_icon().expect("Alpha on home");
    let beta = dock.icon_right_of(x, y + 20).expect("Beta beside Alpha");
    let compositor = dock.session.compositor();
    compositor.hold_dragged((beta + 4, y + 12), (x + 2, y + 12));
    compositor.move_pointer(x + 1, y + 12);
    dock.settle();
    compositor.release();
    wait_until("home's cells kept", || dock.home_cell(BETA).is_some());
    assert_eq!(
        dock.home_cell(BETA),
        Some((0, 0, 0)),
        "Beta not in Alpha's cell"
    );
    assert_eq!(
        dock.home_cell(ALPHA),
        Some((0, 1, 0)),
        "Alpha not in the nearest free cell"
    );
}

#[test]
fn a_phone_on_its_side_has_its_dock_along_the_bottom() {
    let dock = Dock::start_mobile(Dock::builder().device(DeviceType::Phone));
    let compositor = dock.session.compositor();
    let mut along = None;
    wait_until("the dock", || {
        along = compositor
            .layers()
            .into_iter()
            .find(|layer| layer.namespace == "dock" && layer.width > 0)
            .map(|layer| (layer.x, layer.y + layer.height, layer.width));
        along.is_some()
    });
    assert_eq!(along, Some((0, dock.height, dock.width)));
}

#[test]
fn a_space_widens_the_plate_by_its_width() {
    let dock = Dock::start_with(
        Dock::builder()
            .config::<groups::Dock>(|dock| dock.applets = applets(&["space"]))
            .config::<groups::Panel>(|panel| {
                panel.applet_settings = BTreeMap::from([(
                    "space".to_owned(),
                    BTreeMap::from([("width".to_owned(), AppletValue::Number(0))]),
                )]);
            }),
    );
    let (left, right) = dock.plate_ends();
    let before = right - left;
    let widened = |by: i32| {
        dock.settle();
        let (left, right) = dock.plate_ends();
        (right - left - before - by).abs() <= 1
    };
    let space = |settings: &[(&str, AppletValue)]| {
        let settings = (settings.iter())
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect();
        (dock.session.config())
            .update(|panel: &mut groups::Panel| {
                panel.applet_settings = BTreeMap::from([("space".to_owned(), settings)]);
            })
            .expect("the panel's settings written");
    };
    space(&[("width", AppletValue::Number(100))]);
    wait_until("the plate 100 pixels wider", || widened(100));
    space(&[
        ("width", AppletValue::Number(10)),
        ("unit", AppletValue::Text("percent".to_owned())),
    ]);
    wait_until("the plate a tenth of the display wider", || {
        widened(dock.width / 10)
    });
}

/// Default and Solid draw the dock as a bar along the whole bottom edge,
/// Solid in the color chosen; the plate floats clear of it otherwise.
#[test]
fn the_dock_s_default_and_solid_styles_are_a_bar_along_the_whole_edge() {
    const RED: u32 = 0xc0_1c_28;
    let dock = Dock::start();
    let corners =
        |image: &Image| [2, dock.width - 3].map(|x| color_of(image.pixel(x, dock.height - 2)));
    let clear = corners(&dock.screenshot());
    dock.change_dock(|dock| dock.solid_color = "#c01c28".to_owned());
    dock.change_dock(|dock| dock.style = groups::EdgeStyle::Solid);
    wait_until("a red bar from end to end", || {
        let image = dock.screenshot();
        [2, dock.width / 4, dock.width - 3]
            .iter()
            .all(|&x| close_to(image.pixel(x, dock.height - 1), RED, 4))
    });
    dock.change_dock(|dock| dock.style = groups::EdgeStyle::Scheme);
    wait_until("a bar of the style's colours from end to end", || {
        let corners = corners(&dock.screenshot());
        corners[0] == corners[1] && corners != clear && corners[0] != RED
    });
}

#[test]
fn a_mobile_display_s_dock_is_in_its_own_style() {
    const RED: u32 = 0xc0_1c_28;
    let dock = Dock::start_mobile(
        Dock::builder()
            .device(DeviceType::Phone)
            .config::<groups::Dock>(|dock| dock.style = groups::EdgeStyle::Scheme),
    );
    dock.change_mobile(|mobile| {
        mobile.dock_solid_color = "#c01c28".to_owned();
        mobile.dock_style = groups::DockStyle::Solid;
    });
    wait_until("a red bar from end to end", || {
        let image = dock.screenshot();
        [2, dock.width / 4, dock.width - 3]
            .iter()
            .all(|&x| close_to(image.pixel(x, dock.height - 1), RED, 4))
    });
    dock.change_mobile(|mobile| mobile.dock_style = groups::DockStyle::Transparent);
    wait_until("no bar at the edge", || {
        let image = dock.screenshot();
        [2, dock.width - 3]
            .iter()
            .all(|&x| !close_to(image.pixel(x, dock.height - 1), RED, 4))
    });
}

/// Attached hangs the plate from the bottom edge, as wide as its icons.
#[test]
fn an_attached_dock_hangs_from_the_edge() {
    let dock = Dock::start();
    let (left, right) = dock.plate_ends();
    let at_edge = |image: &Image, x: i32| image.pixel(x, dock.height - 1);
    let image = dock.screenshot();
    let (middle, corner) = (at_edge(&image, left.midpoint(right)), at_edge(&image, 2));
    dock.change_dock(|dock| dock.style = groups::EdgeStyle::Attached);
    wait_until("the plate down to the edge, and only there", || {
        let image = dock.screenshot();
        !close_to(at_edge(&image, left.midpoint(right)), color_of(middle), 16)
            && at_edge(&image, 2) == corner
    });
}

#[test]
fn a_dock_along_its_whole_edge_puts_its_start_and_end_at_its_ends() {
    let dock = Dock::start_with(
        Dock::builder()
            .config::<groups::Dock>(|dock| {
                dock.applets = lanes(&[("start", "apps"), ("end", "trash")]);
            })
            .config::<groups::Dock>(|dock| dock.whole_edge = true),
    );
    let (left, right) = dock.plate_ends();
    assert!((left - 8).abs() <= 2, "{left}");
    assert!(
        (dock.width - 1 - right - 8).abs() <= 2,
        "{right} of {}",
        dock.width
    );
    let (_alpha, alpha) = dock.open(ALPHA);
    let icon = dock.resting_icon(alpha.id);
    assert!(icon.x < left + 40, "{icon:?} from {left}");

    // A shorter one has them one after the other in its middle.
    dock.change_dock(|dock| dock.whole_edge = false);
    let icon = dock.moved_icon(alpha.id, icon);
    assert!(icon.x > dock.width / 2 - 100, "{icon:?}");
}

#[test]
fn a_dock_in_floating_islands_parts_its_groups_where_lines_are() {
    let dock = Dock::start_with(
        Dock::builder()
            .config::<groups::Dock>(|dock| dock.applets = list(&["apps", "separator", "trash"])),
    );
    let islands = || {
        let image = dock.screenshot();
        let y = dock.usable_bottom() + 2;
        let on: Vec<i32> = (0..dock.width)
            .filter(|&x| close_to(image.pixel(x, y), CARD, 8))
            .collect();
        1 + on.windows(2).filter(|pair| pair[1] - pair[0] > 1).count()
    };
    assert_eq!(islands(), 1);
    dock.change_dock(|dock| dock.style = groups::EdgeStyle::Floating);
    wait_until("two islands", || islands() == 2);
}

#[test]
fn a_dock_too_wide_for_its_display_shrinks_its_icons_to_fit_in_the_middle() {
    let dock = Dock::start_with(
        Dock::builder()
            .size(240, 600)
            .config::<groups::Dock>(|dock| dock.icon_size = 128)
            .config::<groups::Dock>(move |dock| {
                dock.favorite_apps = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
            }),
    );
    let (left, right) = dock.plate_ends();
    assert!(left > 0 && right < dock.width - 1, "{left}..{right}");
    assert!(
        (left - (dock.width - 1 - right)).abs() <= 2,
        "{left}..{right} of {}",
        dock.width
    );
}

#[test]
fn a_pinned_app_starts_from_the_dock_in_the_overview() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    compositor.tap("Super_L");
    wait_until("the overview to open", || compositor.overview_shown());
    dock.settle();
    dock.click(dock.dock_centre());
    dock.wait_launched(ALPHA);
}

const SYSTEMD_XML: &str = r#"<node>
  <interface name="org.freedesktop.systemd1.Manager">
    <method name="StartTransientUnit">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="a(sv)" direction="in"/>
      <arg type="a(sa(sv))" direction="in"/>
      <arg type="o" direction="out"/>
    </method>
  </interface>
</node>"#;

type TransientUnit = (
    String,
    String,
    Vec<(String, glib::Variant)>,
    Vec<(String, Vec<(String, glib::Variant)>)>,
);

#[test]
fn an_app_started_from_the_dock_runs_in_a_scope_of_its_own() {
    let dock = Dock::start();
    let systemd = Service::builder("org.freedesktop.systemd1")
        .object("/org/freedesktop/systemd1", SYSTEMD_XML, |_| {
            let unit = glib::variant::ObjectPath::try_from("/org/freedesktop/systemd1/unit/app")
                .expect("a path");
            Ok(Some((unit,).to_variant()))
        })
        .start(dock.session.session_bus().address());
    dock.click(dock.dock_centre());
    dock.wait_launched(ALPHA);
    wait_until("a scope asked for", || {
        !systemd.calls_to("StartTransientUnit").is_empty()
    });
    let call = &systemd.calls_to("StartTransientUnit")[0];
    let (name, _, properties, _): TransientUnit = call.parameters.get().expect("the arguments");
    let pid = name
        .strip_prefix("app-meridian-org.example.Alpha-")
        .and_then(|rest| rest.strip_suffix(".scope"))
        .and_then(|pid| pid.parse::<u32>().ok());
    assert!(pid.is_some(), "{name}");
    let property = |key: &str| {
        properties
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(
        property("Slice").and_then(|slice| slice.get::<String>()),
        Some("app.slice".to_owned())
    );
    let pids = property("PIDs").and_then(|pids| pids.get::<Vec<u32>>());
    assert!(
        pids.is_some_and(|pids| pids.len() == 1 && pids[0] > 0),
        "{properties:?}"
    );
}

#[test]
fn a_pinned_app_starts_and_its_minimized_window_comes_back_from_its_place() {
    let dock = Dock::start();
    dock.click(dock.dock_centre());
    dock.wait_launched(ALPHA);
    let (_alpha, window) = dock.open(ALPHA);
    wait_until("the new window to have the focus", || {
        dock.focused(window.id)
    });

    let icon = dock.resting_icon(window.id);
    assert!(icon.y >= dock.usable_bottom(), "{icon:?}");
    assert!(
        (centre(icon).0 - dock.width / 2).abs() < icon.width,
        "{icon:?}"
    );

    // Clicked while the app has the focus, the icon neither puts it away
    // nor starts it again.
    dock.click(centre(icon));
    pause(500);
    assert!(!dock.info(window.id).minimized);
    assert_eq!(dock.launches(ALPHA), 1);

    // Minimized, the window has a place of its own after the apps.
    dock.session.compositor().minimize(window.id, true);
    let place = dock.moved_icon(window.id, icon);
    assert!(place.x > icon.x, "{place:?} is not after {icon:?}");
    dock.click(centre(place));
    wait_until("its place to bring the window back", || {
        let info = dock.info(window.id);
        info.focused && !info.minimized
    });
    wait_until("the window's place to go", || {
        dock.icon_of(window.id) == icon
    });
}

#[test]
fn an_icon_brings_its_apps_windows_forward() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_older, older) = dock.open(ALPHA);
    let _newer = Window::open(compositor, ALPHA);
    let mut windows = Vec::new();
    wait_until("both of the app's windows", || {
        windows = compositor
            .windows()
            .into_iter()
            .filter(|window| window.app_id == ALPHA)
            .map(|window| window.id)
            .collect();
        windows.len() == 2
    });
    let newer = *windows
        .iter()
        .find(|&&id| id != older.id)
        .expect("the newer window");
    dock.settle();
    let icon = dock.icon_of(older.id);
    assert_eq!(dock.icon_of(newer), icon);

    let (_other, other) = dock.open("other");
    // The dock makes room for the other app's icon.
    let icon = dock.moved_icon(older.id, icon);
    dock.click(centre(icon));
    wait_until("the app to come forward", || dock.focused(newer));
    assert!(!dock.focused(other.id));

    for window in [older.id, newer] {
        compositor.minimize(window, true);
    }
    wait_until("the app's windows to be minimized", || {
        dock.info(older.id).minimized && dock.info(newer).minimized
    });

    // Only the window used last comes back from minimized. The app's icon
    // is next to the other app's, which the minimized windows pushed.
    dock.settle();
    let beside = dock.icon_of(other.id);
    dock.click((beside.x - 2 - beside.width / 2, centre(beside).1));
    wait_until("the last window to come back", || dock.focused(newer));
    assert!(dock.info(older.id).minimized);
}

#[test]
fn minimized_windows_show_as_pictures_after_the_apps() {
    let dock = Dock::start_with(
        Dock::builder().config::<groups::Dock>(|dock| dock.hide_minimized_apps = false),
    );
    let (_alpha, alpha) = dock.open(ALPHA);
    let (green_window, green) = dock.open("green");
    green_window.paint(0x30_c0_60);
    dock.settle();
    let icon = dock.resting_icon(green.id);
    dock.session.compositor().minimize(green.id, true);
    let place = dock.moved_icon(green.id, icon);
    // After the two apps and the line.
    assert!(
        place.x > dock.icon_of(alpha.id).x + 2 * icon.width,
        "{place:?}"
    );
    // The window's picture, not an icon: its color in the middle, and
    // the place is the picture's own, the window's shape to its corner.
    let (x, y) = centre(place);
    let image = dock.screenshot();
    assert!(
        close_to(image.pixel(x, y), 0x30_c0_60, 12),
        "the place does not show the window"
    );
    assert!(
        close_to(image.pixel(place.x + 4, place.y + 4), 0x30_c0_60, 12),
        "the place is larger than the picture: {place:?}"
    );
    let shape = |width: i32, height: i32| f64::from(width) / f64::from(height);
    assert!(
        (shape(place.width, place.height) - shape(green.width, green.height)).abs() < 0.1,
        "the place is not the window's shape: {place:?}"
    );

    dock.session.compositor().minimize(green.id, false);
    wait_until("the dock to drop the window's place", || {
        dock.icon_of(green.id) == icon
    });
}

#[test]
fn an_app_that_is_not_pinned_goes_while_its_windows_are_minimized() {
    let dock = Dock::start();
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_green_window, green) = dock.open("green");
    dock.settle();
    let icon = dock.resting_icon(green.id);
    dock.session.compositor().minimize(green.id, true);
    let place = dock.moved_icon(green.id, icon);
    // Its picture right after the pinned app and the line.
    assert!(
        place.x < dock.icon_of(alpha.id).x + 2 * icon.width,
        "{place:?}"
    );
    dock.session.compositor().minimize(green.id, false);
    wait_until("the app to come back", || dock.icon_of(green.id) == icon);
}

#[test]
fn a_minimized_app_goes_even_pinned_unless_it_can_have_another_window() {
    let dock = Dock::start();
    install(
        &dock.session,
        BETA,
        &mark(&dock.session, BETA),
        "SingleMainWindow=true\n",
    );
    dock.change_dock(|dock| {
        dock.favorite_apps = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
    });
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    let (_green, green) = dock.open("green");
    dock.settle();
    let icon = dock.resting_icon(green.id);
    // How far into the dock the app after the pinned ones is.
    let into = || dock.icon_of(green.id).x - dock.plate_ends().0;
    let pinned_both = into();
    let compositor = dock.session.compositor();

    let alpha_icon = dock.resting_icon(alpha.id);
    compositor.minimize(alpha.id, true);
    dock.moved_icon(alpha.id, alpha_icon);
    dock.resting_icon(green.id);
    assert!(
        (into() - pinned_both).abs() <= 2,
        "Alpha, which can have another window, went"
    );

    let beta_icon = dock.resting_icon(beta.id);
    compositor.minimize(beta.id, true);
    dock.moved_icon(beta.id, beta_icon);
    wait_until("Beta, which keeps to one window, to go", || {
        into() <= pinned_both - icon.width / 2
    });
}

#[test]
fn pictures_leaving_with_their_workspace_stay_before_the_trash() {
    let dock = Dock::start_with(
        Dock::builder()
            .animated(1.0)
            .config::<groups::Dock>(|dock| dock.current_workspace_only = true)
            .config::<groups::Dock>(|dock| dock.applets = applets(&["trash"])),
    );
    dock.motion(|motion| motion.speed = 0.25);
    pause(1000);
    let colors = [0xc0_30_30, 0x30_c0_60, 0x30_30_c0];
    let compositor = dock.session.compositor();
    let mut windows = Vec::new();
    let mut icon_width = 0;
    for (index, &color) in colors.iter().enumerate() {
        let (window, info) = dock.open(&format!("picture{index}"));
        window.paint(color);
        dock.settle();
        let icon = dock.resting_icon(info.id);
        icon_width = icon.width;
        compositor.minimize(info.id, true);
        dock.moved_icon(info.id, icon);
        windows.push((window, info));
    }
    for (_, info) in &windows {
        dock.resting_icon(info.id);
    }
    let (_, right) = dock.plate_ends();
    let trash = right - icon_width;
    let y = dock.dock_centre().1;

    compositor.show_workspace(2);
    let deadline = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline {
        let image = dock.screenshot();
        let past = (trash..dock.width).find(|&x| {
            colors
                .iter()
                .any(|&color| close_to(image.pixel(x, y), color, 12))
        });
        assert_eq!(past, None, "a picture went past the Trash");
    }
}

#[test]
fn only_apps_on_the_workspace_shown_when_set() {
    let dock = Dock::start_with(
        Dock::builder().config::<groups::Dock>(|dock| dock.current_workspace_only = true),
    );
    let (_green_window, green) = dock.open("green");
    dock.settle();
    dock.resting_icon(green.id);
    let compositor = dock.session.compositor();
    compositor.show_workspace(2);
    wait_until("the app to go", || dock.info(green.id).icon.is_none());
    compositor.show_workspace(1);
    wait_until("the app to come back", || {
        dock.info(green.id).icon.is_some()
    });
}

#[test]
fn the_wheel_over_the_dock_goes_between_workspaces() {
    let dock = Dock::start();
    let (_green_window, _) = dock.open("green");
    let compositor = dock.session.compositor();
    wait_until("a second workspace", || compositor.workspaces() >= 2);
    let (x, y) = dock.dock_centre();
    compositor.move_pointer(x, y);
    // The dock hears of the second workspace after the compositor counts
    // it, so a notch before then finds no workspace to go to. There is
    // none past the second either way, so turning again cannot overshoot.
    wait_until("the second workspace shown", || {
        compositor.scroll(0.0, 1.0);
        compositor.shown_workspace() == 2
    });
    wait_until("the first workspace shown again", || {
        compositor.scroll(0.0, -1.0);
        compositor.shown_workspace() == 1
    });
}

#[test]
fn a_minimized_window_is_pictured_live_when_set() {
    let dock =
        Dock::start_with(Dock::builder().config::<groups::Dock>(|dock| dock.live_previews = true));
    let (green_window, green) = dock.open("green");
    green_window.paint(0x30_c0_60);
    dock.settle();
    let icon = dock.resting_icon(green.id);
    dock.session.compositor().minimize(green.id, true);
    dock.moved_icon(green.id, icon);
    let (x, y) = centre(dock.resting_icon(green.id));
    assert!(close_to(dock.screenshot().pixel(x, y), 0x30_c0_60, 12));

    // More times than there are buffers to show pictures in.
    for color in [0xc0_30_30, 0x30_30_c0, 0xc0_c0_30, 0x30_c0_c0, 0xc0_30_c0] {
        green_window.paint(color);
        wait_until("the picture to follow the window", || {
            close_to(dock.screenshot().pixel(x, y), color, 12)
        });
    }
}

#[test]
fn a_window_comes_back_out_of_its_picture_before_its_place_closes() {
    let dock = animated();
    dock.motion(|motion| motion.speed = 0.25);
    // The app's icon, coming back, would widen the dock at once.
    dock.change_dock(|dock| dock.hide_minimized_apps = false);
    pause(1000);
    let (green_window, green) = dock.open("green");
    green_window.paint(0x30_c0_60);
    dock.settle();
    let icon = dock.resting_icon(green.id);
    let compositor = dock.session.compositor();
    compositor.minimize(green.id, true);
    dock.moved_icon(green.id, icon);
    dock.resting_icon(green.id);
    let ends = dock.plate_ends();

    compositor.minimize(green.id, false);
    pause(300);
    assert_eq!(
        dock.plate_ends(),
        ends,
        "the place closed as the window came out of it"
    );
    wait_until("the place to close", || dock.plate_ends() != ends);
}

#[test]
fn apps_that_are_not_pinned_join_the_dock_while_they_have_windows() {
    let dock = Dock::start();
    let (_alpha, alpha) = dock.open(ALPHA);
    dock.settle();
    let pinned = dock.icon_of(alpha.id);

    let (stray_window, stray) = dock.open("stray");
    wait_until("the unpinned app after the pinned one", || {
        dock.icon_of(stray.id).x > dock.icon_of(alpha.id).x
    });
    // The dock grows around its center.
    assert!(dock.icon_of(alpha.id).x < pinned.x);

    drop(stray_window);
    wait_until("the dock to shrink back once it closed", || {
        dock.icon_of(alpha.id) == pinned
    });
}

#[test]
fn with_running_apps_not_shown_only_the_pinned_apps_are_on_the_dock() {
    let dock = Dock::start();
    dock.change_dock(|dock| dock.show_running_apps = false);
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_stray_window, stray) = dock.open("stray");
    dock.icon_of(alpha.id);
    dock.settle();
    pause(300);
    assert_eq!(
        dock.info(stray.id).icon,
        None,
        "the unpinned app on the dock"
    );
}

#[test]
fn a_dialog_goes_under_its_window_s_icon_rather_than_one_of_its_own() {
    let dock = Dock::start();
    let (window, info) = dock.open("stray");
    let icon = dock.resting_icon(info.id);
    window.open_dialog(dock.session.compositor(), "Dialog");
    dock.settle();
    pause(300);
    assert_eq!(dock.resting_icon(info.id), icon);
}

#[test]
fn a_long_window_title_is_cut_short_in_the_menu() {
    let dock = Dock::start();
    let (_window, window) =
        dock.open("A window whose title goes on and on, much further than a menu is wide");
    let (x, y) = centre(dock.resting_icon(window.id));
    dock.session.compositor().right_click(x, y);
    wait_until("the menu to open", || dock.card_width() > 0);
    dock.settle();
    let width = dock.card_width();
    assert!(width < 360, "the menu is {width} wide");
}

#[test]
fn a_right_click_on_another_icon_opens_its_menu_and_a_left_click_only_closes() {
    let dock = Dock::start();
    let (_alpha_window, alpha) = dock.open(ALPHA);
    let (_beta_window, beta) = dock.open(BETA);
    dock.settle();
    let compositor = dock.session.compositor();
    let (alpha_x, y) = centre(dock.resting_icon(alpha.id));
    let (beta_x, _) = centre(dock.resting_icon(beta.id));
    let over = |x: i32| {
        dock.card_middle()
            .is_some_and(|middle| (middle - x).abs() < (beta_x - alpha_x).abs() / 2)
    };
    compositor.right_click(alpha_x, y);
    wait_until("Alpha's menu", || over(alpha_x));
    dock.settle();
    compositor.right_click(beta_x, y);
    wait_until("Beta's menu in its place", || over(beta_x));
    dock.settle();
    compositor.click(alpha_x, y);
    wait_until("the menu to close", || dock.card_width() == 0);
    pause(300);
    dock.settle();
    assert!(dock.card_width() == 0, "a menu opened again");
    assert!(dock.focused(beta.id), "the click went on to Alpha's icon");
}

#[test]
fn a_finger_held_on_an_icon_opens_its_menu() {
    let dock = Dock::start();
    let (_alpha_window, alpha) = dock.open(ALPHA);
    let (_beta_window, beta) = dock.open(BETA);
    dock.settle();
    dock.session.compositor().fake(Fake::Touchscreen(true));
    let (x, y) = centre(dock.resting_icon(alpha.id));
    long_press(&dock, (x, y), (x, y));
    wait_until("Alpha's menu", || {
        dock.card_middle()
            .is_some_and(|middle| (middle - x).abs() < 20)
    });
    assert!(dock.focused(beta.id), "the finger went on to Alpha's icon");
}

#[test]
fn a_finger_held_on_an_icon_and_moved_drags_it_into_order() {
    let dock = Dock::start();
    dock.change_dock(|dock| {
        dock.favorite_apps = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
    });
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    wait_until("the pinned apps in their order", || {
        dock.icon_of(beta.id).x > dock.icon_of(alpha.id).x
    });
    dock.settle();
    dock.session.compositor().fake(Fake::Touchscreen(true));
    let beta_icon = dock.icon_of(beta.id);
    long_press(
        &dock,
        centre(dock.icon_of(alpha.id)),
        (beta_icon.x + beta_icon.width - 4, centre(beta_icon).1),
    );
    wait_until("the icons to change order", || {
        dock.dock_settings().favorite_apps
            == [format!("{BETA}.desktop"), format!("{ALPHA}.desktop")]
    });
    dock.settle();
    assert_eq!(dock.card_width(), 0, "the menu left open");
}

#[test]
fn the_dock_shows_in_the_overview_over_a_fullscreen_window() {
    let dock = Dock::start();
    let (_window, window) = dock.open(ALPHA);
    let compositor = dock.session.compositor();
    let y = dock.dock_centre().1;
    let on_plate = || {
        let image = dock.screenshot();
        (0..dock.width).any(|x| close_to(image.pixel(x, y), CARD, 8))
    };
    wait_until("the plate", on_plate);
    compositor.fullscreen(window.id, true);
    wait_until("the dock hidden", || !on_plate());
    compositor.key("Super_L", KeyAction::Tap);
    wait_until("the overview", || compositor.overview_shown());
    wait_until("the dock over the overview", on_plate);
}

#[test]
fn an_icon_s_menu_has_what_its_app_s_entry_offers() {
    let greeted = |session: &Session| session.directory().join("greeted");
    let dock = Dock::start_running(
        Dock::builder().config::<groups::Dock>(|dock| {
            dock.favorite_apps = vec!["00greeter.desktop".to_owned()];
        }),
        |session| {
            install(
                session,
                "00greeter",
                "true",
                &format!(
                    "Actions=greet;\n\n[Desktop Action greet]\nName=Greet\n\
                     Exec=sh -c \"echo >> {}\"\n",
                    greeted(session).display()
                ),
            );
            session.command(SHELL)
        },
    );
    let compositor = dock.session.compositor();
    let (x, y) = dock.dock_centre();
    compositor.right_click(x, y);
    wait_until("the menu to open", || dock.card_width() > 0);
    dock.settle();
    // The app's own action comes after New Window, with no window open.
    dock.click((x, y - 126));
    wait_until("the app's own action run", || {
        greeted(&dock.session).exists()
    });
}

#[test]
fn a_menu_opens_with_no_item_lit() {
    let dock = Dock::start();
    let (_window, window) = dock.open(ALPHA);
    let (x, y) = centre(dock.resting_icon(window.id));
    dock.session.compositor().right_click(x, y);
    wait_until("the menu to open", || dock.card_width() > 0);
    pause(400);
    dock.settle();
    let image = dock.screenshot();
    // An item lit is a row a tenth lighter than the card; a separator is a
    // line of about the same.
    let lit = (dock.usable().y..dock.usable_bottom())
        .flat_map(|y| (0..dock.width).map(move |x| (x, y)))
        .filter(|&(x, y)| close_to(image.pixel(x, y), 0x4a_4a_4d, 2))
        .count();
    assert!(lit < 1000, "{lit} pixels lit");
}

#[test]
fn a_hidden_dock_gives_its_room_back_and_comes_out_at_the_edge() {
    let dock = Dock::start();
    let (_alpha, window) = dock.open(ALPHA);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Autohide);
    wait_until("the dock to give its room back", || {
        dock.usable_bottom() == dock.height
    });

    dock.move_pointer(dock.width / 2, dock.height / 2);
    wait_until("the dock to hide", || {
        dock.icon_of(window.id).y >= dock.height
    });

    dock.move_pointer(dock.width / 2, dock.height - 1);
    wait_until("the dock to come out at the edge", || {
        let icon = dock.icon_of(window.id);
        icon.y + icon.height <= dock.height
    });

    dock.move_pointer(dock.width / 2, dock.height / 2);
    wait_until("the dock to hide again", || {
        dock.icon_of(window.id).y >= dock.height
    });
}

#[test]
fn a_hidden_dock_comes_out_for_the_overview() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, window) = dock.open(ALPHA);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Autohide);
    dock.move_pointer(dock.width / 2, dock.height / 2);
    let hidden = || dock.icon_of(window.id).y >= dock.height;
    wait_until("the dock to hide", hidden);

    compositor.tap("Super_L");
    wait_until("the overview to open", || compositor.overview_shown());
    wait_until("the dock to come out", || {
        let icon = dock.icon_of(window.id);
        icon.y + icon.height <= dock.height
    });
    pause(1000);
    assert!(!hidden(), "the dock hid again in the overview");

    compositor.tap("Super_L");
    wait_until("the overview to close", || !compositor.overview_shown());
    wait_until("the dock to hide again", hidden);
}

#[test]
fn a_dock_out_of_a_maximized_window_s_way_goes_with_the_overview() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, window) = dock.open(ALPHA);
    compositor.maximize(window.id, true);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Dodge);
    dock.move_pointer(dock.width / 2, dock.height / 2);
    let hidden = || dock.icon_of(window.id).y >= dock.height;
    wait_until("the dock to hide", hidden);

    compositor.tap("Super_L");
    wait_until("the dock to come out", || !hidden());
    compositor.tap("Super_L");
    let closed = Instant::now();
    wait_until("the dock to hide again", hidden);
    // As the overview goes, not after the dock's delay for windows moving
    // over it.
    assert!(
        closed.elapsed() < Duration::from_millis(300),
        "the dock stayed out {:?} after the overview closed",
        closed.elapsed()
    );
}

#[test]
fn a_hidden_dock_rises_with_a_finger_up_from_the_bottom() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, window) = dock.open(ALPHA);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Autohide);
    compositor.fake(Fake::Touchscreen(true));
    dock.move_pointer(dock.width / 2, dock.height / 2);
    let hidden = || dock.icon_of(window.id).y >= dock.height;
    wait_until("the dock to hide", hidden);

    let middle = f64::from(dock.width / 2);
    let bottom = f64::from(dock.height - 2);
    // At a finger's pace: one resting on the edge a while is the app's.
    compositor.touch(TouchAction::Down {
        finger: 0,
        x: middle,
        y: bottom,
    });
    for rise in [10.0, 20.0, 30.0, 40.0] {
        compositor.touch(TouchAction::Move {
            finger: 0,
            x: middle,
            y: bottom - rise,
        });
    }
    let part_way = || {
        let icon = dock.icon_of(window.id);
        icon.y < dock.height && icon.y + icon.height > dock.height
    };
    wait_until("the dock part of the way out", part_way);
    // Held there, not sent on out.
    pause(1000);
    assert!(part_way(), "the dock not where the finger holds it");
    compositor.touch(TouchAction::Up { finger: 0 });
    wait_until("the dock out", || {
        let icon = dock.icon_of(window.id);
        icon.y + icon.height <= dock.height
    });
    wait_until("the dock to hide again", hidden);
}

#[test]
fn the_overview_keeps_its_card_above_the_dock_that_comes_out_for_it() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, window) = dock.open(ALPHA);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Autohide);
    dock.move_pointer(dock.width / 2, dock.height / 2);
    wait_until("the dock to hide", || {
        dock.icon_of(window.id).y >= dock.height
    });

    compositor.tap("Super_L");
    wait_until("the overview to open", || compositor.overview_shown());
    wait_until("the dock to come out", || {
        let icon = dock.icon_of(window.id);
        icon.y + icon.height <= dock.height
    });
    let icon = dock.resting_icon(window.id);
    // Along a column clear of the dock, down to where the card ends.
    let card_bottom = || {
        let shot = dock.screenshot();
        (0..dock.height)
            .rev()
            .find(|&y| !close_to(shot.pixel(dock.width / 2 - 100, y), 0x1e_1e_24, 4))
            .map_or(0, |y| y + 1)
    };
    wait_until("the card to keep above the dock", || {
        card_bottom() <= icon.y - 8
    });
    assert!(
        card_bottom() > dock.height - 300,
        "the card shrank too far: {}",
        card_bottom()
    );
}

const SPIRAL: &str = "io.github.sachesi.spiral";

/// How wide the plate is with `pinned`, or the pins the schema gives, Alpha
/// being the default browser and Beta the default terminal; Spiral is
/// hidden over any the system has unless `spiral`.
fn width_of_pins(pinned: Option<Vec<String>>, spiral: bool) -> i32 {
    let mut builder = Session::builder()
        .size(1280, 800)
        .dark()
        .config::<groups::Dock>(|dock| dock.magnification = false)
        .config::<groups::Dock>(|dock| dock.show_downloads = false)
        .config::<groups::Dock>(|dock| dock.applets = applets(&[]));
    if let Some(pinned) = pinned {
        builder = builder.config::<groups::Dock>(|dock| dock.favorite_apps = pinned);
    }
    let dock = Dock::start_installed(builder, &[ALPHA, BETA], |session| {
        handle(session, "x-scheme-handler/https", ALPHA);
        fs::write(
            session.directory().join("config/xdg-terminals.list"),
            format!("{BETA}.desktop\n"),
        )
        .expect("the terminal listed");
        install(
            session,
            SPIRAL,
            "true",
            if spiral { "" } else { "Hidden=true\n" },
        );
        session.command(SHELL)
    });
    let (left, right) = dock.plate_ends();
    right - left
}

#[test]
fn the_browser_spiral_and_the_terminal_are_pinned_by_default_and_a_missing_one_leaves_no_gap() {
    let all = width_of_pins(None, true);
    let without_spiral = width_of_pins(None, false);
    let two = width_of_pins(
        Some(vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")]),
        false,
    );
    assert!(
        all > without_spiral,
        "Spiral is pinned: {without_spiral} then {all}"
    );
    assert_eq!(
        without_spiral, two,
        "the browser and the terminal, and no empty slot"
    );
}

#[test]
fn a_dodging_dock_hides_only_while_a_window_covers_it() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, window) = dock.open(ALPHA);
    compositor.move_window(window.id, 0, 0);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Dodge);
    wait_until("the dock to give its room back", || {
        dock.usable_bottom() == dock.height
    });
    let shown = || {
        let icon = dock.icon_of(window.id);
        icon.y + icon.height <= dock.height
    };
    let hidden = || dock.icon_of(window.id).y >= dock.height;

    dock.move_pointer(dock.width - 1, 0);
    pause(1000);
    assert!(shown(), "the dock hid with nothing over it");

    compositor.move_window(
        window.id,
        (dock.width - window.width) / 2,
        dock.height - window.height,
    );
    wait_until("the dock to get out of the window's way", hidden);

    dock.move_pointer(dock.width / 2, dock.height - 1);
    wait_until("the dock to come out at the edge", shown);
    dock.move_pointer(dock.width - 1, 0);
    wait_until("the dock to hide under the window again", hidden);

    compositor.minimize(window.id, true);
    wait_until("the dock to come back once the window went", shown);
}

#[test]
fn a_finger_lifted_off_a_dodging_dock_lets_it_hide_under_a_window() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, window) = dock.open(ALPHA);
    compositor.move_window(window.id, 0, 0);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Dodge);
    wait_until("the dock to give its room back", || {
        dock.usable_bottom() == dock.height
    });
    dock.move_pointer(dock.width - 1, 0);
    let hidden = || dock.icon_of(window.id).y >= dock.height;

    compositor.fake(Fake::Touchscreen(true));
    let (x, y) = centre(dock.resting_icon(window.id));
    compositor.touch(TouchAction::Down {
        finger: 0,
        x: f64::from(x),
        y: f64::from(y),
    });
    compositor.touch(TouchAction::Up { finger: 0 });
    pause(500);
    compositor.move_window(
        window.id,
        (dock.width - window.width) / 2,
        dock.height - window.height,
    );
    wait_until("the dock to get out of the window's way", hidden);
}

#[test]
fn a_dodging_dock_hides_under_a_tiled_window_out_of_use_too() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_beta, tiled) = dock.open(BETA);
    let (_alpha, window) = dock.open(ALPHA);
    compositor.move_window(tiled.id, 0, 0);
    compositor.move_window(window.id, dock.width - window.width, 0);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Dodge);
    wait_until("the dock to give its room back", || {
        dock.usable_bottom() == dock.height
    });
    let shown = || {
        let icon = dock.icon_of(window.id);
        icon.y + icon.height <= dock.height
    };
    let hidden = || dock.icon_of(window.id).y >= dock.height;
    dock.move_pointer(dock.width / 2, dock.height / 2);
    pause(1000);
    assert!(shown(), "the dock hid with nothing over it");

    compositor.focus(tiled.id);
    compositor.chord(&["Super_L", "Left"]);
    wait_until("Beta tiled down the left half", || {
        dock.info(tiled.id).height > dock.height / 2
    });
    compositor.focus(window.id);
    wait_until("the dock to hide under the tile", hidden);

    compositor.minimize(tiled.id, true);
    wait_until("the dock to come back once the tile went", shown);
}

#[test]
fn a_dodging_dock_comes_out_as_the_desktop_is_shown() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, window) = dock.open(ALPHA);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Dodge);
    wait_until("the dock to give its room back", || {
        dock.usable_bottom() == dock.height
    });
    let shown = || {
        let icon = dock.icon_of(window.id);
        icon.y + icon.height <= dock.height
    };
    let hidden = || dock.icon_of(window.id).y >= dock.height;
    dock.move_pointer(dock.width / 2, dock.height / 2);
    compositor.maximize(window.id, true);
    wait_until("the dock to hide under the window", hidden);

    compositor.chord(&["Super_L", "d"]);
    wait_until("the dock to come out over the desktop", shown);
}

#[test]
fn a_dock_out_over_a_window_stays_while_an_icon_is_dragged() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_beta, still) = dock.open(BETA);
    let (_alpha, window) = dock.open(ALPHA);
    compositor.move_window(still.id, 0, 0);
    compositor.move_window(window.id, 0, 0);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Dodge);
    wait_until("the dock to give its room back", || {
        dock.usable_bottom() == dock.height
    });
    // By the icon not dragged, which keeps its place.
    let shown = || {
        let icon = dock.icon_of(still.id);
        icon.y + icon.height <= dock.height
    };
    let hidden = || dock.icon_of(still.id).y >= dock.height;
    wait_until("the dock out with nothing over it", shown);
    compositor.move_window(
        window.id,
        (dock.width - window.width) / 2,
        dock.height - window.height,
    );
    wait_until("the dock to get out of the window's way", hidden);

    dock.move_pointer(dock.width / 2, dock.height - 1);
    wait_until("the dock to come out at the edge", shown);
    dock.settle();
    let icon = centre(dock.icon_of(window.id));
    compositor.hold_dragged(icon, (icon.0, dock.height / 2));
    pause(1000);
    assert!(shown(), "the dock hid under the icon dragged");
    compositor.release();
    dock.move_pointer(dock.width - 1, 0);
    wait_until("the dock to hide once the drag is over", hidden);
}

#[test]
fn a_dodging_dock_hides_only_for_the_window_in_use() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, over) = dock.open(ALPHA);
    let (_beta, beside) = dock.open(BETA);
    compositor.move_window(
        over.id,
        (dock.width - over.width) / 2,
        dock.height - over.height,
    );
    compositor.move_window(beside.id, 0, 40);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Dodge);
    dock.move_pointer(dock.width - 1, 0);
    let hidden = || dock.icon_of(over.id).y >= dock.height;
    for _ in 0..2 {
        compositor.focus(over.id);
        wait_until("the dock to get out of the window's way", hidden);
        compositor.focus(beside.id);
        wait_until("the dock to come back for the window beside it", || {
            !hidden()
        });
    }
}

#[test]
fn icons_grow_under_the_pointer_over_the_windows_not_into_their_room() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, window) = dock.open(ALPHA);
    dock.change_dock(|dock| dock.magnification = true);
    dock.change_dock(|dock| dock.magnification_scale = 2.5);
    dock.move_pointer(dock.width - 1, 0);
    dock.settle();
    let rest = dock.resting_icon(window.id);
    let usable = dock.usable().height;

    let (x, y) = centre(rest);
    dock.move_pointer(x, y);
    wait_until("the icon to grow as far as set", || {
        f64::from(dock.icon_of(window.id).height) > f64::from(rest.height) * 2.2
    });
    assert_eq!(dock.usable().height, usable);
    dock.move_pointer(dock.width - 1, 0);
    wait_until("the icon to shrink back", || {
        dock.icon_of(window.id) == rest
    });

    // The room the icons grow into still belongs to the window below.
    compositor.maximize(window.id, true);
    let (_other, other) = dock.open("other");
    compositor.move_window(other.id, 0, 0);
    dock.settle();
    dock.click((dock.width / 2, usable - 5));
    wait_until("the window below to take the click", || {
        dock.focused(window.id)
    });
}

#[test]
fn icons_grown_go_back_to_rest_as_a_menu_opens() {
    let dock = Dock::start();
    let (_alpha, window) = dock.open(ALPHA);
    dock.change_dock(|dock| dock.magnification = true);
    dock.change_dock(|dock| dock.magnification_scale = 2.0);
    dock.move_pointer(dock.width - 1, 0);
    dock.settle();
    let rest = dock.resting_icon(window.id);
    let (x, y) = centre(rest);
    dock.move_pointer(x, y);
    wait_until("the icon to grow", || {
        dock.icon_of(window.id).height > rest.height
    });
    dock.session.compositor().right_click(x, y);
    wait_until("the icon back at rest under its menu", || {
        dock.icon_of(window.id) == rest
    });
}

#[test]
fn an_icon_grown_under_the_pointer_bounces_inside_the_dock() {
    let dock = Dock::start_with(Dock::builder().animated(1.0));
    let compositor = dock.session.compositor();
    // Slowed for screenshots, each a good part of a leap, to catch it.
    dock.motion(|motion| motion.speed = 0.25);
    dock.change_dock(|dock| dock.magnification_scale = 2.0);
    dock.change_dock(|dock| dock.magnification = true);
    let (_alpha, window) = dock.open(ALPHA);
    compositor.move_window(window.id, 0, 0);
    let (x, y) = centre(dock.resting_icon(window.id));
    compositor.move_pointer(x, y);
    let grown = dock.resting_icon(window.id);
    let top = compositor
        .layers()
        .into_iter()
        .find(|layer| layer.namespace == "dock")
        .expect("the dock's layer")
        .y;

    // Started again from the dock, the app's icon bounces as it grew: its
    // bottom, over the plate, goes up as far as its top does.
    dock.settle();
    let bottom = grown.y + grown.height - 1;
    let backdrop = color_of(dock.screenshot().pixel(5, grown.y));
    let lowest = |under: i32| {
        let image = dock.screenshot();
        (top..=under).rev().find(|&row| {
            let pixel = image.pixel(x, row);
            !close_to(pixel, CARD, 12) && !close_to(pixel, backdrop, 12)
        })
    };
    let resting = lowest(bottom).expect("the icon");
    compositor.middle_click(x, y);
    let mut lift = 0;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(2800) {
        // Above where the icon rests, clear of the dot, which moves too.
        if let Some(now) = lowest(resting) {
            lift = lift.max(resting - now);
        }
    }
    let highest = grown.y - lift;
    assert!(lift > 4, "the icon did not bounce");
    assert!(highest >= top, "the icon went up to {highest}, past {top}");
}

#[test]
fn icons_are_as_large_at_rest_whether_or_not_they_grow() {
    let dock = Dock::start();
    let (_alpha, window) = dock.open(ALPHA);
    dock.move_pointer(dock.width - 1, 0);
    let still = dock.resting_icon(window.id);

    dock.change_dock(|dock| dock.magnification_scale = 2.5);
    dock.change_dock(|dock| dock.magnification = true);
    pause(500);
    let growing = dock.resting_icon(window.id);
    for (side, have, want) in [
        ("x", growing.x, still.x),
        ("y", growing.y, still.y),
        ("width", growing.width, still.width),
        ("height", growing.height, still.height),
    ] {
        assert!((have - want).abs() <= 1, "{side}: {have} is not {want}");
    }
}

#[test]
fn icons_are_dragged_into_order_and_off_the_dock() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    dock.change_dock(|dock| {
        dock.favorite_apps = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
    });
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    wait_until("the pinned apps in their order", || {
        dock.icon_of(beta.id).x > dock.icon_of(alpha.id).x
    });
    compositor.move_window(alpha.id, 0, 0);
    compositor.move_window(beta.id, 0, 0);
    dock.settle();

    let beta_icon = dock.icon_of(beta.id);
    compositor.drag(
        centre(dock.icon_of(alpha.id)),
        (beta_icon.x + beta_icon.width - 4, centre(beta_icon).1),
    );
    let favorites = || dock.dock_settings().favorite_apps;
    wait_until("the icons to change order", || {
        favorites() == [format!("{BETA}.desktop"), format!("{ALPHA}.desktop")]
    });
    wait_until("the icons to trade places", || {
        dock.icon_of(beta.id).x < dock.icon_of(alpha.id).x
    });

    // Off the dock, a pinned app is unpinned and stays while it runs.
    dock.settle();
    compositor.drag(
        centre(dock.icon_of(beta.id)),
        (dock.width / 2, dock.height / 3),
    );
    wait_until("the icon to be unpinned", || {
        favorites() == [format!("{ALPHA}.desktop")]
    });
    wait_until("the running app to stay on the dock", || {
        dock.icon_of(beta.id).x > dock.icon_of(alpha.id).x
    });
}

#[test]
fn the_default_browser_and_terminal_stay_pinned_as_such() {
    let dock = Dock::start_with(Dock::builder().config::<groups::Dock>(|dock| {
        dock.favorite_apps = vec!["default:browser".to_owned(), "default:terminal".to_owned()];
    }));
    let compositor = dock.session.compositor();
    handle(&dock.session, "x-scheme-handler/https", ALPHA);
    fs::write(
        dock.session.directory().join("config/xdg-terminals.list"),
        format!("{BETA}.desktop\n"),
    )
    .expect("the terminal listed");
    // Opened last, the browser still comes first, where it is pinned.
    let (_beta, beta) = dock.open(BETA);
    let (_alpha, alpha) = dock.open(ALPHA);
    wait_until("the browser before the terminal", || {
        dock.icon_of(alpha.id).x < dock.icon_of(beta.id).x
    });
    compositor.move_window(alpha.id, 0, 0);
    compositor.move_window(beta.id, 0, 0);
    dock.settle();

    let beta_icon = dock.icon_of(beta.id);
    compositor.drag(
        centre(dock.icon_of(alpha.id)),
        (beta_icon.x + beta_icon.width - 4, centre(beta_icon).1),
    );
    let favorites = || dock.dock_settings().favorite_apps;
    wait_until("the defaults to change order", || {
        favorites() == ["default:terminal", "default:browser"]
    });

    dock.settle();
    compositor.drag(
        centre(dock.icon_of(alpha.id)),
        (dock.width / 2, dock.height / 3),
    );
    wait_until("the browser to be unpinned", || {
        favorites() == ["default:terminal"]
    });
}

#[test]
fn an_icon_darkens_while_it_is_pressed() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, alpha) = dock.open(ALPHA);
    compositor.move_window(alpha.id, 0, 0);
    dock.settle();
    let at = centre(dock.resting_icon(alpha.id));
    compositor.move_pointer(at.0, at.1);
    let icon = dock.resting_icon(alpha.id);
    let light = || {
        let image = dock.screenshot();
        (icon.x..icon.x + icon.width)
            .flat_map(|x| (icon.y..icon.y + icon.height).map(move |y| (x, y)))
            .flat_map(|(x, y)| image.pixel(x, y))
            .map(u32::from)
            .sum::<u32>()
    };
    let lit = light();
    compositor.hold_dragged(at, at);
    wait_until("the icon darker under the press", || light() * 10 < lit * 9);
    compositor.release();
}

#[test]
fn an_icon_dropped_goes_from_the_pointer_into_its_place() {
    let dock = Dock::start_with(Dock::builder().animated(1.0));
    dock.motion(|motion| motion.speed = 0.25);
    let compositor = dock.session.compositor();
    dock.change_dock(|dock| {
        dock.favorite_apps = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
    });
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    compositor.move_window(alpha.id, 0, 0);
    compositor.move_window(beta.id, 0, 0);
    let alpha_icon = dock.resting_icon(alpha.id);
    let beta_icon = dock.resting_icon(beta.id);
    let backdrop = color_of(dock.screenshot().pixel(5, beta_icon.y));
    let rim = {
        let (left, _) = dock.plate_ends();
        let image = dock.screenshot();
        (beta_icon.y - 60..beta_icon.y + beta_icon.height)
            .find(|&row| !close_to(image.pixel(left + 12, row), backdrop, 12))
            .expect("the plate")
    };
    // How far above the plate's rim something is drawn over Beta's place.
    let above_rim = || {
        let image = dock.screenshot();
        (rim - 60..rim - 1)
            .find(|&row| {
                (beta_icon.x..beta_icon.x + beta_icon.width)
                    .any(|column| !close_to(image.pixel(column, row), backdrop, 12))
            })
            .map_or(0, |row| rim - row)
    };
    compositor.hold_dragged(
        (centre(alpha_icon).0, alpha_icon.y + alpha_icon.height - 4),
        (beta_icon.x + beta_icon.width - 4, beta_icon.y + 4),
    );
    compositor.release();
    let mut heights = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(600) {
        heights.push(above_rim());
    }
    wait_until("Alpha in Beta's place", || {
        let now = dock.icon_of(alpha.id);
        (now.y - alpha_icon.y).abs() <= 1 && (now.x - beta_icon.x).abs() <= 2
    });
    dock.settle();
    assert_eq!(above_rim(), 0, "Alpha in its place, under the rim");
    assert!(
        heights.iter().any(|&height| height >= 12),
        "Alpha was in its place at once: {heights:?} above the rim"
    );
}

fn drag_apart(magnified: bool) {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    dock.change_dock(|dock| {
        dock.favorite_apps = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
    });
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    wait_until("the pinned apps in their order", || {
        dock.icon_of(beta.id).x > dock.icon_of(alpha.id).x
    });
    compositor.move_window(alpha.id, 0, 0);
    compositor.move_window(beta.id, 0, 0);
    dock.settle();
    let (alpha_icon, beta_icon) = (dock.icon_of(alpha.id), dock.icon_of(beta.id));
    if magnified {
        dock.change_dock(|dock| dock.magnification_scale = 2.5);
        dock.change_dock(|dock| dock.magnification = true);
        dock.settle();
    }

    compositor.hold_dragged(
        centre(alpha_icon),
        (beta_icon.x + beta_icon.width - 4, centre(beta_icon).1),
    );
    wait_until("Beta to move into Alpha's place", || {
        let moved = dock.icon_of(beta.id);
        (moved.x - alpha_icon.x).abs() <= 2 && (moved.width - beta_icon.width).abs() <= 2
    });
    compositor.release();
    wait_until("the icons in their new order", || {
        dock.dock_settings().favorite_apps
            == [format!("{BETA}.desktop"), format!("{ALPHA}.desktop")]
    });
    compositor.move_pointer(0, 0);
    dock.settle();
    wait_until("each where the other was", || {
        (dock.icon_of(alpha.id).x - beta_icon.x).abs() <= 2
            && (dock.icon_of(beta.id).x - alpha_icon.x).abs() <= 2
    });
}

#[test]
fn icons_move_apart_where_one_dragged_would_go() {
    drag_apart(false);
}

#[test]
fn icons_do_not_grow_while_one_is_dragged() {
    drag_apart(true);
}

#[test]
fn icons_grown_shrink_as_a_drag_starts() {
    let dock = Dock::start_with(Dock::builder().animated(1.0));
    let compositor = dock.session.compositor();
    dock.change_dock(|dock| {
        dock.favorite_apps = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
    });
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    compositor.move_window(alpha.id, 0, 0);
    compositor.move_window(beta.id, 0, 0);
    let rest = dock.resting_icon(beta.id);
    dock.change_dock(|dock| dock.magnification_scale = 2.0);
    dock.change_dock(|dock| dock.magnification = true);
    let (x, y) = centre(dock.resting_icon(alpha.id));
    compositor.move_pointer(x, y);
    wait_until("Beta to grow beside the pointer", || {
        dock.icon_of(beta.id).width > rest.width
    });

    // Taken up quickly towards Beta, as a flick does.
    compositor.hold_dragged((x, y), (x, y));
    for step in 1..=4 {
        pause(8);
        compositor.move_pointer(x + 3 * step, y - 5 * step);
    }
    wait_until("Beta back to its size at rest", || {
        dock.icon_of(beta.id).width == rest.width
    });
    compositor.release();
}

#[test]
fn an_icon_held_over_its_place_keeps_it() {
    // Growing under the pointer, as icons do unless turned off.
    let dock = Dock::start_with(
        Dock::builder()
            .animated(1.0)
            .config::<groups::Dock>(move |dock| {
                dock.favorite_apps = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
            })
            .config::<groups::Dock>(|dock| dock.magnification = true),
    );
    let compositor = dock.session.compositor();
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    compositor.move_window(alpha.id, 0, 0);
    compositor.move_window(beta.id, 0, 0);
    compositor.move_pointer(0, 0);
    let beta_icon = dock.resting_icon(beta.id);
    let (x, y) = centre(dock.resting_icon(alpha.id));
    compositor.move_pointer(x, y);
    wait_until("Beta to grow beside the pointer", || {
        dock.icon_of(beta.id).width > beta_icon.width
    });

    compositor.hold_dragged((x, y), (x, y));
    let mut seen = Vec::new();
    for step in 1..=40 {
        compositor.move_pointer(x + step.min(12), y - step.min(4));
        seen.push(dock.icon_of(beta.id).x);
        pause(16);
    }
    compositor.release();
    // Shrinking back to its size at rest, and no further.
    assert!(
        seen.iter().all(|&at| at >= beta_icon.x - 2),
        "Beta went into Alpha's place: {seen:?} from {}",
        beta_icon.x
    );
}

#[test]
fn the_name_of_an_icon_taken_up_stays_away() {
    let dock = animated();
    let compositor = dock.session.compositor();
    dock.change_dock(|dock| {
        dock.favorite_apps = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
    });
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    compositor.move_window(alpha.id, 0, 0);
    compositor.move_window(beta.id, 0, 0);
    dock.resting_icon(beta.id);
    let icon = dock.resting_icon(alpha.id);
    let (x, y) = centre(icon);
    compositor.move_pointer(x, y);
    // Over the first icon its name reaches out past the plate's end.
    let backdrop = color_of(dock.screenshot().pixel(2, icon.y));
    let beside = |image: &Image, rows: std::ops::Range<i32>| {
        rows.flat_map(|y| (icon.x - 70..icon.x - 16).map(move |x| (x, y)))
            .filter(|&(x, y)| !close_to(image.pixel(x, y), backdrop, 40))
            .count()
    };
    wait_until("the name over the icon", || {
        beside(&dock.screenshot(), icon.y - 50..icon.y - 20) > 100
    });
    compositor.hold_dragged((x, y), (x, y));
    let mut most = 0;
    for step in 1..=24 {
        compositor.move_pointer(x + step.min(14), y - 3 * step.min(14));
        // Lower than the name was, where it came back as the place closed.
        most = most.max(beside(&dock.screenshot(), icon.y - 10..icon.y + 30));
    }
    compositor.release();
    assert!(most < 50, "the name is back: {most} pixels of it");
}

#[test]
fn an_icon_taken_up_grown_shrinks_as_it_goes() {
    let dock = animated();
    let compositor = dock.session.compositor();
    let (_alpha, alpha) = dock.open(ALPHA);
    compositor.move_window(alpha.id, 0, 0);
    let rest = dock.resting_icon(alpha.id);
    dock.change_dock(|dock| dock.magnification_scale = 2.0);
    dock.change_dock(|dock| dock.magnification = true);
    dock.motion(|motion| motion.speed = 0.25);
    // The keyfile backend passes changes on at most so often.
    pause(1000);
    let (x, y) = centre(rest);
    compositor.move_pointer(x, y);
    wait_until("the icon to grow under the pointer", || {
        dock.icon_of(alpha.id).width > rest.width * 3 / 2
    });
    pause(1000);

    // Well off the dock, where only what is dragged shows.
    let held = (x + 200, y - 300);
    compositor.hold_dragged((x, y), (x, y));
    compositor.move_pointer(x + 20, y - 30);
    compositor.move_pointer(held.0, held.1);
    // How far across its blue reaches, whichever part the pointer holds.
    let across = |image: &Image| {
        let blue = |x: i32, y: i32| {
            let [red, _, blue] = image.pixel(x, y);
            blue > red.saturating_add(60)
        };
        let drawn: Vec<i32> = (held.0 - 120..held.0 + 120)
            .filter(|&x| (held.1 - 120..held.1 + 120).any(|y| blue(x, y)))
            .collect();
        drawn.last().map_or(0, |last| last - drawn[0] + 1)
    };
    let mut widths = Vec::new();
    wait_until("the icon back to its size at rest", || {
        widths.push(across(&dock.screenshot()));
        widths.last().is_some_and(|&width| width <= rest.width + 2)
    });
    compositor.release();
    assert!(
        widths
            .iter()
            .any(|&width| width > rest.width + 8 && width < rest.width * 2),
        "{widths:?} across, {} at rest",
        rest.width
    );
}

#[test]
fn what_a_drop_off_the_dock_would_do_is_said_on_glass() {
    let dock = glass();
    let compositor = dock.session.compositor();
    let (red_window, red) = dock.open(ALPHA);
    compositor.resize_window(red.id, 400, 400);
    red_window.paint(0xe0_20_20);
    compositor.move_window(red.id, 100, 100);
    dock.settle();
    let icon = dock.resting_icon(red.id);
    // Held by its middle on the window's right edge.
    let held = (500, 300);
    compositor.hold_dragged(centre(icon), held);
    // Through the pill over its word, either side of the edge.
    let row = held.1 - icon.height / 2 - 35;
    wait_until("the pill over the icon", || {
        let [_, green, _] = dock.screenshot().pixel(held.0 - 20, row);
        green > 0x40
    });
    dock.settle();
    let image = dock.screenshot();
    compositor.release();
    let [red_left, green_left, _] = image.pixel(held.0 - 20, row);
    let [red_right, green_right, _] = image.pixel(held.0 + 6, row);
    assert!(
        red_left > green_left.saturating_add(40),
        "the red does not show through the pill"
    );
    assert!(
        red_right > green_right.saturating_add(10),
        "the red is not blurred past where it ends"
    );
}

#[test]
fn what_is_said_over_an_icon_thrown_away_keeps_its_glass_as_it_fades() {
    let dock = Dock::start_with(Dock::builder().glass().light().animated(1.0));
    dock.motion(|motion| motion.speed = 0.25);
    let compositor = dock.session.compositor();
    let (red_window, red) = dock.open(ALPHA);
    compositor.resize_window(red.id, 400, 400);
    red_window.paint(0xe0_20_20);
    compositor.move_window(red.id, 100, 100);
    dock.settle();
    let icon = dock.resting_icon(red.id);
    let held = (500, 300);
    let (x, y) = centre(icon);
    compositor.hold_dragged((x, y), (x, y));
    compositor.move_pointer(x + 20, y - 30);
    compositor.move_pointer(held.0, held.1);
    let row = held.1 - icon.height / 2 - 35;
    // How much of the pill shows over the window, and how far the red
    // spills past the window's edge under it.
    let tint = |image: &Image| i32::from(image.pixel(held.0 - 20, row)[1]) - 0x20;
    let spill = |image: &Image| {
        let [red, green, _] = image.pixel(held.0 + 6, row);
        i32::from(red) - i32::from(green)
    };
    wait_until("the pill over the icon", || tint(&dock.screenshot()) > 60);
    pause(1000);

    compositor.release();
    let mut fading = 0;
    for _ in 0..20 {
        let image = dock.screenshot();
        if tint(&image) <= 20 {
            break;
        }
        fading += 1;
        // The glass fades along with the pill, keeping about the share of
        // the red it shows at rest.
        assert!(
            spill(&image) * 4 > tint(&image),
            "the glass went before the pill"
        );
    }
    assert!(fading >= 2, "the pill was gone at once");
}

#[test]
fn an_icon_let_go_before_its_drag_starts_stays_in_its_place() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    let (_alpha, alpha) = dock.open(ALPHA);
    compositor.move_window(alpha.id, 0, 0);
    let icon = dock.resting_icon(alpha.id);
    let (x, y) = centre(icon);

    // Let go of before the compositor hears of the drag, which it turns
    // down then.
    compositor.hold_dragged((x, y), (x, y));
    dock.shell.while_stopped(|| {
        compositor.move_pointer(x + 8, y - 20);
        compositor.move_pointer(x + 16, y - 60);
        compositor.release();
    });
    pause(1000);
    assert_eq!(dock.resting_icon(alpha.id), icon);
    assert_eq!(
        dock.dock_settings().favorite_apps,
        [format!("{ALPHA}.desktop")]
    );
}

#[test]
fn the_trash_shows_something_is_in_it_and_a_click_opens_it() {
    let dock = Dock::start_running(Dock::builder(), |session| away_from_drives(session, ""));
    install(
        &dock.session,
        "org.example.Trash",
        &mark(&dock.session, "trash"),
        "MimeType=x-scheme-handler/trash;\n",
    );
    handle(&dock.session, "x-scheme-handler/trash", "org.example.Trash");
    let trash = dock.session.directory().join("data/Trash/files");
    fs::create_dir_all(&trash).expect("the Trash");
    dock.change_dock(|dock| dock.applets = applets(&["trash"]));
    pause(1000);
    dock.settle();

    let empty = dock.screenshot();
    fs::write(trash.join("junk.txt"), "junk").expect("something in the Trash");
    wait_until("the Trash to look full", || dock.screenshot() != empty);

    let (_, right) = dock.plate_ends();
    dock.click((right - 30, dock.dock_centre().1));
    dock.wait_launched("trash");
}

#[test]
fn the_trash_on_a_drive_fills_the_trash_and_is_emptied_with_it() {
    let dock = start_with_a_drive(
        "for wait in $(seq 600); do [ -e \"$1/trash\" ] && break; sleep 0.1; done
         trash=/media/USB/.Trash-$(id -u)
         mkdir -p \"$trash/files\" \"$trash/info\" && echo junk > \"$trash/files/junk.txt\"
         for wait in $(seq 600); do
             [ -z \"$(ls -A \"$trash/files\")\" ] && touch \"$1/emptied\" && break
             sleep 0.1
         done",
    );
    dock.change_dock(|dock| dock.applets = applets(&["trash"]));
    fs::write(dock.session.directory().join("plug"), "").expect("the drive plugged in");
    pause(1000);
    dock.settle();

    let (_, right) = dock.plate_ends();
    let trash = (right - 30, dock.dock_centre().1);
    let trash_icon = || {
        let image = dock.screenshot();
        (-20..20)
            .flat_map(|dy| (-20..20).map(move |dx| (dx, dy)))
            .map(|(dx, dy)| image.pixel(trash.0 + dx, trash.1 + dy))
            .collect::<Vec<_>>()
    };
    let empty = trash_icon();
    fs::write(dock.session.directory().join("trash"), "").expect("something in its Trash");
    wait_until("the Trash to look full", || trash_icon() != empty);
    dock.settle();

    let compositor = dock.session.compositor();
    let beside = (20, 200);
    let undimmed = compositor.screenshot().pixel(beside.0, beside.1);
    compositor.right_click(trash.0, trash.1);
    wait_until("the menu to open", || dock.card_width() > 0);
    dock.settle();
    let middle = dock.card_middle().expect("the Trash's menu");
    // Empty Trash, the second of its items, just over the dock.
    compositor.click(middle, dock.dock_centre().1 - 71);
    wait_until("the question", || {
        compositor.screenshot().pixel(beside.0, beside.1) != undimmed
    });
    compositor.settle();
    compositor.chord(&["Alt_L", "e"]);
    wait_until("the drive's Trash emptied", || {
        dock.session.directory().join("emptied").exists()
    });
    wait_until("the Trash to look empty", || trash_icon() == empty);
}

/// The shell run as `session.command(SHELL)` is, where every drive of the
/// computer is read-only: so that it finds no Trash on them, and could
/// delete nothing on them if it tried. `then` is run first, in `sh` with
/// the session's directory as `$1`.
fn away_from_drives(session: &Session, then: &str) -> Command {
    let signals = session.directory().display().to_string();
    let mut command = session.command("unshare");
    command
        .args(["--map-current-user", "--mount", "--keep-caps", "sh", "-c"])
        .arg(format!(
            "awk '$4 ~ /(^|,)rw(,|$)/ && $1 ~ /^\\/dev\\// {{ print $2 }}' /proc/self/mounts |
                 while read -r top; do
                     mount -o remount,bind,ro \"$(printf %b \"$top\")\" || exit 1
                 done || exit 1
             {then}
             exec \"$0\""
        ))
        .args([SHELL, &signals]);
    command
}

fn start_with_a_drive(plugged: &str) -> Dock {
    Dock::start_running(Dock::builder(), |session| {
        away_from_drives(
            session,
            &format!(
                "mount -t tmpfs none /media && mkdir /media/USB || exit 1
                 (
                     for wait in $(seq 600); do [ -e \"$1/plug\" ] && break; sleep 0.1; done
                     mount -t ramfs USB /media/USB
                     {plugged}
                 ) &"
            ),
        )
    })
}

const UDISKS_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.DBus.ObjectManager">
  <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
  <signal name="InterfacesAdded"><arg type="o"/><arg type="a{sa{sv}}"/></signal>
  <signal name="InterfacesRemoved"><arg type="o"/><arg type="as"/></signal>
</interface></node>"#;
const FILESYSTEM_XML: &str = r#"<node><interface name="org.freedesktop.UDisks2.Filesystem">
  <method name="Unmount"><arg type="a{sv}" direction="in"/></method>
</interface></node>"#;
const DRIVE_XML: &str = r#"<node><interface name="org.freedesktop.UDisks2.Drive">
  <method name="Eject"><arg type="a{sv}" direction="in"/></method>
  <method name="PowerOff"><arg type="a{sv}" direction="in"/></method>
</interface></node>"#;
const STICK_DRIVE: &str = "/org/freedesktop/UDisks2/drives/Stick";
const STICK_BLOCK: &str = "/org/freedesktop/UDisks2/block_devices/sdb1";

type Interfaces = HashMap<String, HashMap<String, glib::Variant>>;

struct Stick {
    udisks: Service,
    objects: Arc<Mutex<HashMap<glib::variant::ObjectPath, Interfaces>>>,
    root: PathBuf,
}

impl Stick {
    fn start(
        session: &Session,
        unmount: impl Fn(&meridian_testing::Call) -> meridian_testing::Answer + Send + 'static,
    ) -> Self {
        let root = session.directory().join("media/STICK");
        fs::create_dir_all(&root).expect("the stick's folder");
        let objects = Arc::new(Mutex::new(HashMap::new()));
        let managed = Arc::clone(&objects);
        let udisks = Service::builder("org.freedesktop.UDisks2")
            .object("/org/freedesktop/UDisks2", UDISKS_MANAGER_XML, move |_| {
                Ok(Some(
                    (managed.lock().expect("the objects").clone(),).to_variant(),
                ))
            })
            .object(STICK_BLOCK, FILESYSTEM_XML, unmount)
            .object(STICK_DRIVE, DRIVE_XML, |_| Ok(None))
            .start(session.system_bus().address());
        Self {
            udisks,
            objects,
            root,
        }
    }

    fn interfaces(&self) -> [(&'static str, Interfaces); 2] {
        let properties = |pairs: Vec<(&str, glib::Variant)>| {
            pairs
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect::<HashMap<_, _>>()
        };
        let mut mount_point = self.root.as_os_str().as_encoded_bytes().to_vec();
        mount_point.push(0);
        let drive = glib::variant::ObjectPath::try_from(STICK_DRIVE).expect("an object path");
        [
            (
                STICK_DRIVE,
                HashMap::from([(
                    "org.freedesktop.UDisks2.Drive".to_owned(),
                    properties(vec![
                        ("Removable", true.to_variant()),
                        ("Ejectable", true.to_variant()),
                        ("ConnectionBus", "usb".to_variant()),
                    ]),
                )]),
            ),
            (
                STICK_BLOCK,
                HashMap::from([
                    (
                        "org.freedesktop.UDisks2.Block".to_owned(),
                        properties(vec![
                            ("Drive", drive.to_variant()),
                            ("HintSystem", false.to_variant()),
                            ("IdLabel", "STICK".to_variant()),
                        ]),
                    ),
                    (
                        "org.freedesktop.UDisks2.Filesystem".to_owned(),
                        properties(vec![("MountPoints", vec![mount_point].to_variant())]),
                    ),
                ]),
            ),
        ]
    }

    fn plug(&self) {
        for (path, interfaces) in self.interfaces() {
            let path = glib::variant::ObjectPath::try_from(path).expect("an object path");
            self.objects
                .lock()
                .expect("the objects")
                .insert(path.clone(), interfaces.clone());
            self.udisks.emit(
                "/org/freedesktop/UDisks2",
                "org.freedesktop.DBus.ObjectManager",
                "InterfacesAdded",
                Some(&(path, interfaces).to_variant()),
            );
        }
    }

    fn unplug(&self) {
        for (path, interfaces) in self.interfaces() {
            let path = glib::variant::ObjectPath::try_from(path).expect("an object path");
            self.objects.lock().expect("the objects").remove(&path);
            let names: Vec<String> = interfaces.into_keys().collect();
            self.udisks.emit(
                "/org/freedesktop/UDisks2",
                "org.freedesktop.DBus.ObjectManager",
                "InterfacesRemoved",
                Some(&(path, names).to_variant()),
            );
        }
    }
}

fn by_force(call: &meridian_testing::Call) -> bool {
    glib::VariantDict::new(Some(&call.parameters.child_value(0)))
        .lookup::<bool>("force")
        .ok()
        .flatten()
        .unwrap_or(false)
}

#[test]
fn a_drive_plugged_in_joins_the_applets_opens_and_leaves_when_taken_out() {
    let dock = Dock::start_with(Dock::builder().system_bus());
    let stick = Stick::start(&dock.session, |_| Ok(None));
    install(
        &dock.session,
        "org.example.Files",
        &mark(&dock.session, "files"),
        "MimeType=inode/directory;\n",
    );
    handle(&dock.session, "inode/directory", "org.example.Files");
    let before = dock.plate_ends();

    stick.plug();
    wait_until("the drive to join the dock", || {
        let (left, right) = dock.plate_ends();
        right - left > before.1 - before.0
    });
    dock.settle();
    let (_, right) = dock.plate_ends();
    dock.click((right - 30, dock.dock_centre().1));
    dock.wait_launched("files");

    let compositor = dock.session.compositor();
    compositor.right_click(right - 30, dock.dock_centre().1);
    wait_until("the menu to open", || dock.card_width() > 0);
    dock.settle();
    let middle = dock.card_middle().expect("the drive's menu");
    // Eject, the second of its items, just over the dock.
    compositor.click(middle, dock.dock_centre().1 - 71);
    wait_until("the drive unmounted and ejected", || {
        stick.udisks.calls_to("Eject").len() == 1
    });
    assert_eq!(stick.udisks.calls_to("Unmount").len(), 1);
    stick.unplug();
    wait_until("the drive to leave the dock", || {
        dock.plate_ends() == before
    });
}

#[test]
fn a_drive_in_use_names_its_apps_and_is_taken_out_by_force_once_asked() {
    let dock = Dock::start_with(Dock::builder().system_bus());
    let stick = Stick::start(&dock.session, |call| {
        if by_force(call) {
            Ok(None)
        } else {
            Err((
                "org.freedesktop.UDisks2.Error.DeviceBusy".to_owned(),
                "target is busy".to_owned(),
            ))
        }
    });
    let before = dock.plate_ends();
    stick.plug();
    wait_until("the drive to join the dock", || dock.plate_ends() != before);
    pause(1000);
    dock.settle();

    let compositor = dock.session.compositor();
    let beside = (20, 200);
    let undimmed = compositor.screenshot().pixel(beside.0, beside.1);
    let (_, right) = dock.plate_ends();
    compositor.right_click(right - 30, dock.dock_centre().1);
    wait_until("the menu to open", || dock.card_width() > 0);
    dock.settle();
    let middle = dock.card_middle().expect("the drive's menu");
    compositor.click(middle, dock.dock_centre().1 - 71);
    wait_until("the question", || {
        compositor.screenshot().pixel(beside.0, beside.1) != undimmed
    });
    compositor.settle();
    compositor.chord(&["Alt_L", "t"]);
    wait_until("the drive unmounted by force", || {
        stick.udisks.calls_to("Unmount").iter().any(by_force)
    });
}

#[test]
fn a_drive_that_cannot_be_taken_out_says_why() {
    let dock = Dock::start_with(Dock::builder().system_bus());
    let stick = Stick::start(&dock.session, |_| {
        Err((
            "org.freedesktop.UDisks2.Error.Failed".to_owned(),
            "the drive is gone".to_owned(),
        ))
    });
    let before = dock.plate_ends();
    stick.plug();
    wait_until("the drive to join the dock", || dock.plate_ends() != before);
    pause(1000);
    dock.settle();

    let compositor = dock.session.compositor();
    // A banner under the bar, at its right end.
    let banner = (dock.width - 110, 140);
    let backdrop = dock.screenshot().pixel(banner.0, banner.1);
    let (_, right) = dock.plate_ends();
    compositor.right_click(right - 30, dock.dock_centre().1);
    wait_until("the menu to open", || dock.card_width() > 0);
    dock.settle();
    let middle = dock.card_middle().expect("the drive's menu");
    compositor.click(middle, dock.dock_centre().1 - 71);
    wait_until("a banner", || {
        dock.screenshot().pixel(banner.0, banner.1) != backdrop
    });
}

struct Stack {
    dock: Dock,
    folder: PathBuf,
}

impl Stack {
    fn start() -> Self {
        let dock = Dock::start();
        install(
            &dock.session,
            "org.example.Viewer",
            &mark(&dock.session, "viewer"),
            "MimeType=text/plain;\n",
        );
        handle(&dock.session, "text/plain", "org.example.Viewer");
        let folder = dock.session.directory().join("Documents");
        fs::create_dir_all(&folder).expect("the folder");
        for (age, name) in [(0, "notes.txt"), (1, "picture.png")] {
            let path = folder.join(name);
            fs::write(&path, "x").expect("a file in the folder");
            fs::File::options()
                .write(true)
                .open(&path)
                .and_then(|file| {
                    file.set_modified(
                        std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1000 - age),
                    )
                })
                .expect("the file dated");
        }
        dock.change_dock(|dock| dock.folders = vec![format!("file://{}", folder.display())]);
        pause(1000);
        dock.settle();
        Self { dock, folder }
    }

    fn icon(&self) -> (i32, i32) {
        let (_, right) = self.dock.plate_ends();
        (right - 30, self.dock.dock_centre().1)
    }

    fn first_file(&self) -> (i32, i32) {
        let dock = &self.dock;
        let (x, y) = self.icon();
        dock.click((x, y));
        // The grid opens once the folder is read, over the dock.
        let grid_top = |image: &Image| {
            (dock.usable().y..y - 40).find(|&row| close_to(image.pixel(x, row), CARD, 8))
        };
        wait_until("the grid's card", || grid_top(&dock.screenshot()).is_some());
        dock.settle();
        let image = dock.screenshot();
        let top = grid_top(&image).expect("the grid's card");
        let mut card_left = x;
        while close_to(image.pixel(card_left - 1, top + 36), CARD, 8) {
            card_left -= 1;
        }
        (card_left + 12 + 41, top + 69)
    }
}

#[test]
fn the_applets_go_in_the_order_set() {
    let stack = Stack::start();
    let dock = &stack.dock;
    install(
        &dock.session,
        "org.example.Trash",
        &mark(&dock.session, "trash"),
        "MimeType=x-scheme-handler/trash;\n",
    );
    handle(&dock.session, "x-scheme-handler/trash", "org.example.Trash");
    dock.change_dock(|dock| {
        dock.applets = list(&[
            "apps",
            "separator",
            "minimized",
            "separator#2",
            "folders",
            "trash",
        ]);
    });
    pause(1000);
    dock.settle();
    dock.click(stack.icon());
    dock.wait_launched("trash");
    dock.change_dock(|dock| {
        dock.applets = list(&[
            "apps",
            "separator",
            "minimized",
            "separator#2",
            "trash",
            "folders",
        ]);
    });
    pause(1000);
    dock.settle();
    dock.click(stack.icon());
    wait_until("the folder's card", || dock.card_width() > 0);
    assert_eq!(dock.launches("trash"), 1, "the Trash opened again");
}

#[test]
fn separators_draw_one_line_between_what_shows() {
    let dock = Dock::start();
    let width = |applets: &[&str]| {
        dock.change_dock(|dock| dock.applets = list(applets));
        pause(1000);
        dock.settle();
        let (left, right) = dock.plate_ends();
        right - left
    };
    let one = width(&["apps", "separator", "trash"]);
    assert!(width(&["apps", "trash"]) < one);
    for applets in [
        &["apps", "separator", "separator#2", "trash"][..],
        &["apps", "separator", "minimized", "separator#2", "trash"],
        &["separator", "apps", "separator#2", "trash", "separator#3"],
    ] {
        assert_eq!(width(applets), one, "{applets:?}");
    }
}

#[test]
fn show_apps_goes_where_it_is_placed() {
    let dock = Dock::start_with(
        tall().config::<groups::Dock>(|dock| dock.applets = list(&["apps", "trash", "show-apps"])),
    );
    dock.settle();
    let (_, right) = dock.plate_ends();
    dock.click((right - 30, dock.dock_centre().1));
    wait_until("the apps to show", || grid_shown(&dock));
}

#[test]
fn a_window_minimizes_into_its_icon_without_minimized_windows() {
    let dock = Dock::start_with(
        Dock::builder()
            .config::<groups::Dock>(|dock| dock.applets = list(&["apps", "separator", "trash"])),
    );
    let (_green_window, green) = dock.open("green");
    dock.settle();
    let icon = dock.resting_icon(green.id);
    let ends = dock.plate_ends();
    dock.session.compositor().minimize(green.id, true);
    pause(1000);
    dock.settle();
    assert!(dock.info(green.id).minimized);
    assert_eq!(dock.icon_of(green.id), icon);
    assert_eq!(dock.plate_ends(), ends);
}

#[test]
fn without_the_apps_windows_go_to_the_middle_of_the_dock() {
    let dock = Dock::start_with(
        Dock::builder().config::<groups::Dock>(|dock| dock.applets = list(&["folders", "trash"])),
    );
    let (_green_window, green) = dock.open("green");
    dock.settle();
    let icon = dock.resting_icon(green.id);
    let (left, right) = dock.plate_ends();
    assert!(
        (centre(icon).0 - i32::midpoint(left, right)).abs() <= 2,
        "{icon:?} on a plate from {left} to {right}"
    );
}

#[test]
fn the_system_monitor_in_the_dock_opens_its_card() {
    let dock = Dock::start_with(Dock::builder().config::<groups::Dock>(|dock| {
        dock.applets = list(&["apps", "separator", "system-monitor"]);
    }));
    pause(1000);
    dock.settle();
    let (_, right) = dock.plate_ends();
    dock.click((right - 30, dock.dock_centre().1));
    wait_until("its card", || dock.card_width() > 0);
    dock.settle();
    // Its size, kept as the readings go on.
    let size = || {
        let image = dock.screenshot();
        let x = right - 30;
        let top = (dock.usable().y..dock.usable_bottom())
            .find(|&y| close_to(image.pixel(x, y), CARD, 8))
            .expect("the card");
        (dock.card_width(), top)
    };
    let opened = size();
    pause(2500);
    dock.settle();
    assert_eq!(size(), opened, "the card took another size");
}

#[test]
fn the_system_monitor_in_the_dock_is_in_line_with_the_icons() {
    const TILE: u32 = 0x1c_1c_20;
    let dock = Dock::start_with(
        Dock::builder()
            .config::<groups::Dock>(|dock| dock.applets = list(&["trash", "system-monitor"])),
    );
    pause(1000);
    dock.settle();
    let (left, right) = dock.plate_ends();
    let quarter = (right - left) / 4;
    let image = dock.screenshot();
    let top = dock.dock_centre().1 - 40;
    // Where what is drawn in column `x` starts and ends, between the
    // plate's top and bottom edges.
    let span = |x: i32, drawn: &dyn Fn([u8; 3]) -> bool| {
        let plate: Vec<i32> = (top..dock.height)
            .filter(|&y| close_to(image.pixel(x, y), CARD, 8))
            .collect();
        let shown: Vec<i32> = (plate[0]..plate[plate.len() - 1])
            .filter(|&y| drawn(image.pixel(x, y)))
            .collect();
        (shown[0], shown[shown.len() - 1])
    };
    let trash = span(left + quarter, &|pixel| !close_to(pixel, CARD, 8));
    let tile = span(right - quarter, &|pixel| close_to(pixel, TILE, 6));
    assert!(
        (tile.0 + tile.1 - trash.0 - trash.1).abs() <= 4,
        "the tile spans {tile:?}, the Trash {trash:?}"
    );
}

#[test]
fn now_playing_in_the_dock_shows_what_plays() {
    let dock = Dock::start_with(Dock::builder().config::<groups::Dock>(|dock| {
        dock.applets = list(&["apps", "separator", "now-playing"]);
    }));
    pause(1000);
    dock.settle();
    let (_, bare) = dock.plate_ends();
    let cover = dock.session.directory().join("cover.png");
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
    let player = meridian_testing::player(&dock.session, "Tester", &song);
    let y = dock.dock_centre().1;
    let red = || {
        let image = dock.screenshot();
        (bare - 20..dock.width).find(|&x| {
            let [r, g, b] = image.pixel(x, y);
            i32::from(r) > i32::from(g) + 60 && i32::from(r) > i32::from(b) + 60
        })
    };
    wait_until("the pill", || red().is_some());
    dock.settle();
    assert!(dock.plate_ends().1 > bare + 60, "the plate kept its width");
    let x = red().expect("the pill") + 10;
    dock.session.compositor().middle_click(x, y);
    wait_until("the player told to play", || {
        !player.calls_to("PlayPause").is_empty()
    });
    dock.click((x, y));
    wait_until("its card", || dock.card_width() > 0);
}

#[test]
fn an_applet_s_card_holds_a_hidden_dock_out() {
    let dock = Dock::start_with(Dock::builder().config::<groups::Dock>(|dock| {
        dock.applets = list(&["apps", "separator", "system-monitor"]);
    }));
    pause(1000);
    dock.settle();
    let (_, right) = dock.plate_ends();
    let tile = (right - 30, dock.dock_centre().1);
    let on = |(x, y): (i32, i32)| close_to(dock.screenshot().pixel(x, y), CARD, 8);
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Autohide);
    wait_until("the dock to give its room back", || {
        dock.usable_bottom() == dock.height
    });
    dock.move_pointer(tile.0, dock.height - 1);
    wait_until("the dock out", || on((right - 2, tile.1)));
    dock.settle();
    dock.click(tile);
    let on_card = (tile.0, tile.1 - 150);
    wait_until("its card", || on(on_card));
    dock.move_pointer(on_card.0, on_card.1);
    pause(1000);
    dock.settle();
    assert!(on(on_card), "the card went");
    assert!(on((right - 2, tile.1)), "the dock hid under its card");
    dock.session.compositor().key("Escape", KeyAction::Tap);
    wait_until("the dock to hide", || !on((right - 2, tile.1)));
}

#[test]
fn a_folder_shows_what_came_last() {
    let stack = Stack::start();
    let before = stack.dock.screenshot();
    fs::write(stack.folder.join("song.mp3"), "x").expect("a new file");
    wait_until("the folder's icon to change", || {
        stack.dock.screenshot() != before
    });
}

#[test]
fn a_click_on_a_folder_shows_the_newest_first_and_opens_it() {
    let stack = Stack::start();
    let dock = &stack.dock;
    let (x, y) = stack.icon();
    dock.click((x, y));
    dock.settle();
    // The grid is a card over the icon: its top left, then its first file.
    let corner = || {
        let image = dock.screenshot();
        let top =
            (dock.usable().y..dock.height).find(|&row| close_to(image.pixel(x, row), CARD, 8))?;
        let mut left = x;
        // Below the card's rounded corner.
        while close_to(image.pixel(left - 1, top + 36), CARD, 8) {
            left -= 1;
        }
        Some((left, top))
    };
    // The icons grow under the pointer, and the card moves along with its
    // icon until they are done.
    let mut seen = vec![corner()];
    wait_until("the card to come to rest", || {
        pause(200);
        seen.push(corner());
        seen[seen.len() - 1].is_some() && seen[seen.len() - 1] == seen[seen.len() - 2]
    });
    let (left, top) = seen[seen.len() - 1].expect("the grid's card");
    dock.click((left + 12 + 41, top + 69));
    dock.wait_launched("viewer");
}

#[test]
fn a_file_dropped_on_an_app_opens_with_it() {
    let stack = Stack::start();
    let dock = &stack.dock;
    let opened = dock.session.directory().join("opened");
    let script = dock.session.directory().join("bin/opener");
    fs::write(
        &script,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", opened.display()),
    )
    .expect("the opener");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("the opener runs");
    fs::write(
        dock.session
            .directory()
            .join("data/applications/org.example.Opener.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Opener\nExec={} %U\n\
             Icon=application-x-executable\n",
            script.display()
        ),
    )
    .expect("the opener installed");
    dock.change_dock(|dock| dock.favorite_apps = vec!["org.example.Opener.desktop".to_owned()]);
    pause(1000);
    dock.settle();
    let (left, _) = dock.plate_ends();
    let opener_icon = (left + 30, dock.dock_centre().1);
    dock.session
        .compositor()
        .drag(stack.first_file(), opener_icon);
    wait_until("the file opened with the app", || {
        fs::read_to_string(&opened).is_ok_and(|args| args.contains("notes.txt"))
    });
}

#[test]
fn a_file_dropped_on_the_trash_goes_in_it_with_its_info() {
    let stack = Stack::start();
    let dock = &stack.dock;
    let width = |(left, right): (i32, i32)| right - left;
    let before = dock.plate_ends();
    // The Trash just before the folder, which stays last.
    dock.change_dock(|dock| {
        dock.applets = list(&[
            "apps",
            "separator",
            "minimized",
            "separator#2",
            "trash",
            "folders",
        ]);
    });
    pause(1000);
    dock.settle();
    let after = dock.plate_ends();
    let trash_icon = (
        after.1 - 30 - (width(after) - width(before)),
        dock.dock_centre().1,
    );
    dock.session
        .compositor()
        .drag(stack.first_file(), trash_icon);
    let trash = dock.session.directory().join("data/Trash");
    wait_until("the file in the Trash", || {
        trash.join("files/notes.txt").exists()
    });
    assert!(!stack.folder.join("notes.txt").exists());
    assert!(trash.join("info/notes.txt.trashinfo").exists());
}

#[test]
fn a_file_held_on_an_app_brings_its_windows_forward() {
    let stack = Stack::start();
    let dock = &stack.dock;
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_other, other) = dock.open("other");
    wait_until("the other app in front", || dock.focused(other.id));
    dock.settle();
    let icon = dock.icon_of(alpha.id);
    let compositor = dock.session.compositor();
    compositor.hold_dragged(stack.first_file(), centre(icon));
    wait_until("the app held on to come forward", || dock.focused(alpha.id));
    compositor.release();
}

#[test]
fn a_folder_leaves_the_dock_with_its_setting() {
    let stack = Stack::start();
    let before = stack.icon();
    stack.dock.change_dock(|dock| dock.folders = Vec::new());
    wait_until("the folder to leave the dock", || stack.icon() != before);
}

fn show_apps(dock: &Dock) -> (i32, i32) {
    let mut placed = vec!["show-apps"];
    placed.extend(APPLETS);
    dock.change_dock(|dock| dock.applets = list(&placed));
    pause(1000);
    dock.settle();
    let (left, _) = dock.plate_ends();
    let button = (left + 30, dock.dock_centre().1);
    dock.click(button);
    wait_until("the apps to show", || grid_shown(dock));
    dock.settle();
    button
}

#[test]
fn show_apps_on_the_dock_opens_the_apps_and_a_click_there_closes_them() {
    let dock = Dock::start_with(tall());
    let button = show_apps(&dock);
    dock.click(button);
    wait_until("the apps gone", || !grid_shown(&dock));
}

#[test]
fn super_a_opens_the_apps_and_closes_them() {
    let dock = Dock::start_with(tall());
    open_grid(&dock);
    dock.session.compositor().chord(&["Super_L", "a"]);
    wait_until("the apps gone", || !grid_shown(&dock));
}

#[test]
fn a_click_on_nothing_closes_the_apps() {
    let dock = Dock::start_with(tall());
    open_grid(&dock);
    dock.click((10, dock.usable().y + 10));
    wait_until("the apps gone", || !grid_shown(&dock));
}

fn glass() -> Dock {
    Dock::start_with(Dock::builder().glass().light())
}

fn plate_top(dock: &Dock, image: &Image) -> i32 {
    // Where the column looked down steps from one row to the next: a
    // shadow above the plate, the dock's or a window's, darkens a little
    // a row, and light glass can be as close to the backdrop as that.
    let x = dock.width / 2 + 6;
    (dock.usable_bottom() - 20..dock.height)
        .find(|&y| !close_to(image.pixel(x, y), color_of(image.pixel(x, y - 1)), 8))
        .expect("the plate's top")
}

#[test]
fn the_plate_is_glass() {
    let dock = glass();
    let compositor = dock.session.compositor();
    let x = dock.width / 2;
    // Red up to the middle of the dock, the gray backdrop past it. The
    // pinned app's, so that no other icon moves the dock.
    let (red_window, red) = dock.open(ALPHA);
    compositor.resize_window(red.id, 400, 400);
    red_window.paint(0xe0_20_20);
    compositor.move_window(red.id, x - 400, dock.height - 400);
    dock.settle();
    let image = dock.screenshot();
    let top = plate_top(&dock, &image);
    let [red_left, green_left, _] = image.pixel(x - 6, top + 4);
    let [red_right, green_right, _] = image.pixel(x + 6, top + 4);
    assert!(
        red_left > green_left.saturating_add(40),
        "the red does not show through the plate"
    );
    assert!(
        red_right > green_right.saturating_add(10),
        "the red is not blurred past where it ends"
    );
}

#[test]
fn the_plate_takes_the_accent_when_glass_is_tinted() {
    let dock =
        Dock::start_with(dark_glass(Dock::builder()).config(
            |appearance: &mut groups::Appearance| appearance.accent = groups::Accent::Green,
        ));
    dock.settle();
    let at = |image: &Image| {
        let top = plate_top(&dock, image);
        image.pixel(dock.width / 2 + 6, top + 4)
    };
    let [red, green, blue] = at(&dock.screenshot());
    (dock.session.config())
        .update(|glass: &mut groups::Glass| {
            glass.tint = true;
            glass.tint_strength = 1.0;
        })
        .expect("the glass settings written");
    wait_until("the plate tinted green", || {
        let [tinted_red, tinted_green, tinted_blue] = at(&dock.screenshot());
        tinted_green > green.saturating_add(2)
            && tinted_red <= red.saturating_add(1)
            && tinted_blue.abs_diff(blue) < 20
    });
}

#[test]
fn a_menu_keeps_its_glass_as_it_fades_away() {
    let dock = Dock::start_with(Dock::builder().glass().light().animated(1.0));
    dock.motion(|motion| motion.speed = 0.25);
    let compositor = dock.session.compositor();
    let (red_window, red) = dock.open(ALPHA);
    let icon = dock.resting_icon(red.id);
    compositor.resize_window(red.id, 400, 600);
    red_window.paint(0xe0_20_20);
    let (x, icon_y) = centre(icon);
    compositor.move_window(red.id, x - 400, dock.height - 700);
    dock.settle();
    compositor.right_click(x, icon_y);
    wait_until("the menu to open", || dock.card_width() > 0);
    pause(1000);
    let spill = |image: &Image, y: i32| {
        let [red, green, _] = image.pixel(x + 4, y);
        i32::from(red) - i32::from(green)
    };
    let tint = |image: &Image, y: i32| i32::from(image.pixel(x - 30, y)[1]) - 0x20;
    // A row well inside the card, where the red spills past the edge.
    let open = dock.screenshot();
    let rows: Vec<i32> = (icon.y - 300..icon.y)
        .filter(|&y| spill(&open, y) > 30 && tint(&open, y) > 40)
        .collect();
    let y = *rows
        .get(rows.len() / 2)
        .expect("the red blurred into the card");

    compositor.key("Escape", KeyAction::Tap);
    let mut fading = 0;
    for _ in 0..20 {
        let image = dock.screenshot();
        if tint(&image, y) <= 20 {
            break;
        }
        fading += 1;
        assert!(
            spill(&image, y) > 8,
            "the card fades without its glass: {:?} past the edge",
            image.pixel(x + 4, y)
        );
    }
    assert!(fading > 0, "the menu was gone before it was seen fading");
}

#[test]
fn the_plate_follows_the_dark_style() {
    let dock = glass();
    let x = dock.width / 2;
    let brightness = |image: &Image| {
        image
            .pixel(x + 6, plate_top(&dock, image) + 4)
            .iter()
            .map(|&channel| u32::from(channel))
            .sum::<u32>()
    };
    let light = brightness(&dock.screenshot());
    dock.appearance(|appearance| appearance.style = groups::Style::Dark);
    wait_until("the plate to darken in the dark style", || {
        brightness(&dock.screenshot()) + 150 < light
    });
}

#[test]
fn a_shell_kept_dark_stays_dark_in_the_light_style() {
    let dock = glass();
    let x = dock.width / 2;
    let brightness = |image: &Image| {
        image
            .pixel(x + 6, plate_top(&dock, image) + 4)
            .iter()
            .map(|&channel| u32::from(channel))
            .sum::<u32>()
    };
    let light = brightness(&dock.screenshot());
    dock.appearance(|appearance| appearance.shell_dark = true);
    wait_until("the plate to darken while the shell is kept dark", || {
        brightness(&dock.screenshot()) + 150 < light
    });
}

#[test]
fn show_apps_is_of_light_glass_in_the_light_style_and_dark_in_the_dark() {
    let dock = Dock::start_with(tall().glass().light());
    let beside = (40, dock.height / 2);
    let brightness = |image: &Image| {
        image
            .pixel(beside.0, beside.1)
            .iter()
            .map(|&channel| u32::from(channel))
            .sum::<u32>()
    };
    let before = brightness(&dock.screenshot());
    dock.settle();
    dock.session.compositor().chord(&["Super_L", "a"]);
    wait_until("the apps shown", || {
        brightness(&dock.screenshot()) != before
    });
    dock.settle();
    let light = brightness(&dock.screenshot());
    assert!(
        light > 3 * 150,
        "the backdrop dark in the light style: {light}"
    );
    dock.appearance(|appearance| appearance.style = groups::Style::Dark);
    wait_until("the backdrop to darken in the dark style", || {
        brightness(&dock.screenshot()) + 150 < light
    });
}

fn animated() -> Dock {
    Dock::start_with(Dock::builder().animated(1.0))
}

fn icon_top(dock: &Dock, x: i32, start: i32) -> i32 {
    let image = dock.screenshot();
    let backdrop = color_of(image.pixel(x, start));
    (start..dock.height)
        .find(|&y| {
            let pixel = image.pixel(x, y);
            !close_to(pixel, backdrop, 20) && !close_to(pixel, CARD, 20)
        })
        .unwrap_or(dock.height)
}

fn highest(dock: &Dock, x: i32, start: i32, msec: u64) -> i32 {
    let started = Instant::now();
    let mut highest = dock.height;
    while started.elapsed() < Duration::from_millis(msec) {
        highest = highest.min(icon_top(dock, x, start));
    }
    highest
}

#[test]
fn an_icon_leaps_while_its_app_starts() {
    let dock = animated();
    let (x, y) = dock.dock_centre();
    let rest = icon_top(&dock, x, dock.height / 2);
    dock.click((x, y));
    dock.move_pointer(dock.width - 1, 0);
    let highest = highest(&dock, x, dock.height / 2, 1500);
    assert!(
        highest < rest - 12,
        "the icon did not leap: {highest}, at rest {rest}"
    );
}

#[test]
fn an_icon_finishes_its_leap_when_the_window_comes_at_once() {
    let dock = animated();
    let (x, y) = dock.dock_centre();
    // Below where the window opens.
    let start = dock.usable_bottom() - 60;
    let rest = icon_top(&dock, x, start);
    dock.click((x, y));
    dock.move_pointer(dock.width - 1, 0);
    dock.wait_launched(ALPHA);
    let (_alpha, _) = dock.open(ALPHA);
    let highest = highest(&dock, x, start, 1000);
    assert!(
        highest < rest - 12,
        "the icon came down as the window showed: {highest}, at rest {rest}"
    );
}

#[test]
fn a_window_goes_into_its_icon_and_out_again() {
    let dock = animated();
    let compositor = dock.session.compositor();
    let (_alpha, window) = dock.open(ALPHA);
    let icon = dock.resting_icon(window.id);
    wait_until("the window to have the focus", || dock.focused(window.id));
    for effect in [
        groups::MinimizeEffect::Scale,
        groups::MinimizeEffect::MagicLamp,
    ] {
        dock.motion(|motion| motion.minimize_effect = effect);
        compositor.minimize(window.id, true);
        wait_until(&format!("the window to minimize ({effect:?})"), || {
            dock.info(window.id).minimized
        });
        dock.click(centre(dock.moved_icon(window.id, icon)));
        wait_until(&format!("the icon to bring it back ({effect:?})"), || {
            dock.focused(window.id)
        });
        dock.settle();
        assert!(
            close_to(
                dock.screenshot().pixel(window.x + 20, window.y + 60),
                0x30_70_b0,
                12
            ),
            "the window is not drawn where it came back to ({effect:?})"
        );
        wait_until("the window's place to go", || {
            dock.icon_of(window.id) == icon
        });
    }
}

fn lamp(dock: &Dock) {
    dock.motion(|motion| {
        motion.minimize_effect = groups::MinimizeEffect::MagicLamp;
        motion.speed = 0.25;
    });
    // The keyfile backend passes changes on at most so often.
    pause(1000);
}

#[test]
fn a_window_coming_back_bends_out_above_the_window_in_front() {
    let dock = animated();
    let compositor = dock.session.compositor();
    let (behind_window, behind) = dock.open("behind");
    behind_window.paint(0xc0_30_30);
    compositor.resize_window(behind.id, 500, 360);
    let (front_window, front) = dock.open("front");
    front_window.paint(0x30_c0_60);
    dock.settle();
    let front = dock.info(front.id);
    dock.icon_of(front.id);
    lamp(&dock);
    compositor.minimize(front.id, true);
    wait_until("the window behind to have the focus", || {
        dock.focused(behind.id)
    });
    pause(2000);
    compositor.minimize(front.id, false);
    // Past half way its top has come back where it was, over the other.
    pause(1300);
    let x = front.x + front.width / 2;
    assert!(
        close_to(dock.screenshot().pixel(x, front.y + 60), 0x30_c0_60, 12),
        "the window came back behind the one in front"
    );
}

#[test]
fn a_bending_window_has_smooth_sides() {
    let dock = animated();
    let compositor = dock.session.compositor();
    let (bent_window, window) = dock.open("bent");
    bent_window.paint(0xc0_30_30);
    compositor.resize_window(window.id, 500, 360);
    dock.settle();
    let window = dock.info(window.id);
    dock.icon_of(window.id);
    lamp(&dock);
    compositor.minimize(window.id, true);
    pause(600);
    let image = dock.screenshot();
    let backdrop = color_of(image.pixel(2, window.y + 100));
    let rows = window.y + 80..window.y + 200;
    let count = rows.len();
    let smooth = rows
        .filter(|&y| {
            (window.x - 20..window.x + window.width / 2)
                .map(|x| image.pixel(x, y))
                .find(|&pixel| !close_to(pixel, backdrop, 12))
                .is_some_and(|edge| !close_to(edge, 0xc0_30_30, 12))
        })
        .count();
    assert!(smooth > count / 2, "the sides of the bend are jagged");
}

#[test]
fn a_bending_window_pours_into_its_picture_as_the_dock_makes_room_for_it() {
    let dock = animated();
    let compositor = dock.session.compositor();
    let (bent_window, window) = dock.open(ALPHA);
    bent_window.paint(0xc0_30_30);
    compositor.resize_window(window.id, 500, 360);
    // Two more apps between its app's icon and where the pictures go, out
    // of its way.
    let _others = [("one", 0), ("two", 140)].map(|(name, x)| {
        let (other_window, other) = dock.open(name);
        compositor.resize_window(other.id, 120, 120);
        compositor.move_window(other.id, x, 40);
        other_window
    });
    dock.settle();
    let app = dock.icon_of(window.id);
    lamp(&dock);
    compositor.minimize(window.id, true);
    // The row right over the dock, which only the window's neck crosses.
    let row = app.y - 14;
    let mut poured = None;
    wait_until("the window pouring into the dock", || {
        let image = dock.screenshot();
        let neck: Vec<i32> = (0..dock.width)
            .filter(|&x| close_to(image.pixel(x, row), 0xc0_30_30, 40))
            .collect();
        let (Some(left), Some(right), Some(place)) =
            (neck.first(), neck.last(), compositor.window(window.id).icon)
        else {
            return false;
        };
        poured = Some(((left + right) / 2, place.x + place.width / 2));
        true
    });
    let (neck, place) = poured.expect("the neck");
    let icon = app.x + app.width / 2;
    assert!(
        place > icon + 60,
        "the picture at {place}, the icon at {icon}"
    );
    assert!(
        (neck - place).abs() < 16,
        "pouring in at {neck}, the picture at {place}, the app's icon at {icon}"
    );
}

#[test]
fn a_window_on_another_display_minimizes_to_the_one_dock() {
    let session = Session::builder()
        .outputs(2)
        .config::<groups::Dock>(|dock| dock.favorite_apps = Vec::new())
        .start();
    let compositor = session.compositor();
    let _shell = session.client(session.command(SHELL));
    // Room kept at the bottom; each display has a bar at the top.
    let docked =
        |output: &OutputInfo| output.usable.y + output.usable.height < output.y + output.height;
    wait_until("the dock on the first display", || {
        compositor.outputs().first().is_some_and(docked)
    });
    let outputs = compositor.outputs();
    let (home, away) = (&outputs[0], &outputs[1]);
    assert!(!docked(away), "a dock on the second display");

    let _alpha = Window::open(compositor, ALPHA);
    let window = compositor.wait_window(ALPHA);
    compositor.move_window(window.id, away.x + 20, away.y + 20);
    compositor.settle();
    wait_until("the icon on the dock", || {
        compositor
            .window(window.id)
            .icon
            .is_some_and(|icon| home.x <= icon.x && icon.x < home.x + home.width)
    });
    assert!(!compositor.outputs().iter().skip(1).any(docked));
}

#[test]
fn a_window_of_no_installed_app_shows_the_icon_it_set() {
    let dock = Dock::start();
    let (stray_window, stray) = dock.open("stray");
    stray_window.set_icon(0x30_c0_60);
    dock.move_pointer(dock.width - 1, 0);
    let (x, y) = centre(dock.icon_of(stray.id));
    wait_until("the dock to show the window's own icon", || {
        close_to(dock.screenshot().pixel(x, y - 4), 0x30_c0_60, 8)
    });
}

fn tall() -> SessionBuilder {
    // Nothing pinned, so that every app shows in the grid.
    Dock::builder()
        .size(1600, 1200)
        .config::<groups::Dock>(|dock| dock.favorite_apps = Vec::new())
}

fn in_a_folder(builder: SessionBuilder) -> SessionBuilder {
    builder
        .setting(
            "org/gnome/desktop/app-folders",
            "folder-children",
            "['Tools']",
        )
        .setting(
            "org/gnome/desktop/app-folders/folders/Tools",
            "name",
            "'Tools'",
        )
        .setting(
            "org/gnome/desktop/app-folders/folders/Tools",
            "apps",
            &format!("['{ALPHA}.desktop', '{BETA}.desktop']"),
        )
}

fn with_a_folder() -> Dock {
    Dock::start_with(in_a_folder(tall()))
}

fn dark_glass(builder: SessionBuilder) -> SessionBuilder {
    builder.glass().dark()
}

fn grid_shown(dock: &Dock) -> bool {
    dock.screenshot().pixel(40, dock.height / 2)[0] < 120
}

fn open_grid(dock: &Dock) {
    dock.settle();
    dock.session.compositor().chord(&["Super_L", "a"]);
    wait_until("the apps to show", || grid_shown(dock));
    dock.settle();
}

fn folder_open(dock: &Dock) -> bool {
    (40..70).contains(&dock.screenshot().pixel(800, 700)[0])
}

const TOOLS: (i32, i32) = (212, 360);
const TOOLS_ALPHA: (i32, i32) = (721, 605);
const TOOLS_BETA: (i32, i32) = (879, 605);

#[test]
fn a_folder_s_icon_without_glass_is_a_card() {
    let dock = Dock::start_with(in_a_folder(tall()));
    open_grid(&dock);
    wait_until("the folder's icon", || {
        // Its bottom right, where a folder of two shows no app.
        close_to(dock.screenshot().pixel(TOOLS.0 + 30, TOOLS.1 + 20), CARD, 6)
    });
}

#[test]
fn a_folder_taken_away_in_the_settings_is_gone_from_show_apps_next_time() {
    let dock = Dock::start_with(in_a_folder(tall()));
    open_grid(&dock);
    let card = || close_to(dock.screenshot().pixel(TOOLS.0 + 30, TOOLS.1 + 20), CARD, 6);
    wait_until("the folder's icon", card);
    let mut written = dock.session.command("dconf");
    written.args([
        "write",
        "/org/gnome/desktop/app-folders/folder-children",
        "@as []",
    ]);
    let written = written.output().expect("dconf runs");
    assert!(written.status.success(), "{written:?}");
    dock.session.compositor().key("Escape", KeyAction::Tap);
    wait_until("the apps gone", || !grid_shown(&dock));
    open_grid(&dock);
    assert!(!card(), "the folder still shows");
}

#[test]
fn show_apps_finds_an_app_typed_and_starts_it() {
    let dock = with_a_folder();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    compositor.type_text("beta");
    dock.settle();
    compositor.key("Return", KeyAction::Tap);
    dock.wait_launched(BETA);
    wait_until("the apps gone", || !grid_shown(&dock));
    assert_eq!(dock.launches(ALPHA), 0);
}

#[test]
fn a_folder_opens_over_the_icons_and_starts_what_is_in_it() {
    let dock = with_a_folder();
    open_grid(&dock);
    dock.click(TOOLS);
    wait_until("the folder open", || folder_open(&dock));
    dock.settle();
    dock.click(TOOLS_ALPHA);
    dock.wait_launched(ALPHA);
    wait_until("the apps gone", || !grid_shown(&dock));
}

#[test]
fn escape_closes_the_folder_then_the_icons() {
    let dock = with_a_folder();
    open_grid(&dock);
    dock.click(TOOLS);
    wait_until("the folder open", || folder_open(&dock));
    let compositor = dock.session.compositor();
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the folder closed", || !folder_open(&dock));
    assert!(grid_shown(&dock));
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the apps gone", || !grid_shown(&dock));
}

#[test]
fn a_folder_s_card_is_glass_over_the_icons_behind_it() {
    let names: Vec<String> = (0..40).map(|number| format!("00page{number:02}")).collect();
    let apps: Vec<&str> = [ALPHA, BETA]
        .into_iter()
        .chain(names.iter().map(String::as_str))
        .collect();
    let dock = Dock::start_installed(dark_glass(in_a_folder(tall())), &apps, |session| {
        session.command(SHELL)
    });
    open_grid(&dock);
    dock.click(TOOLS);
    dock.settle();
    // The card's padding above its name, over the tops of the icons of the
    // second row, on both sides of the name.
    let image = dock.screenshot();
    let sharp = (670..930)
        .filter(|x| !(760..840).contains(x))
        .flat_map(|x| (494..504).map(move |y| (x, y)))
        .filter(|&(x, y)| {
            let (here, next) = (image.pixel(x, y), image.pixel(x + 1, y));
            here.iter().zip(next).any(|(&a, b)| a.abs_diff(b) > 12)
        })
        .count();
    assert_eq!(sharp, 0, "edges behind the card drawn sharp");
}

fn two_pages() -> Dock {
    two_pages_kept(&[])
}

fn two_pages_kept(order: &[&str]) -> Dock {
    let names: Vec<String> = (0..40).map(|number| format!("00page{number:02}")).collect();
    let apps: Vec<&str> = names.iter().map(String::as_str).collect();
    Dock::start_installed(
        tall()
            .setting("org/gnome/desktop/app-folders", "folder-children", "@as []")
            .config::<groups::AppGrid>({
                let order: Vec<String> = order.iter().map(|&key| key.to_owned()).collect();
                move |grid| grid.order = order
            }),
        &apps,
        |session| session.command(SHELL),
    )
}

fn tile(column: i32, row: i32) -> (i32, i32) {
    (212 + 168 * column, 360 + 152 * row)
}

fn unlike(image: &Image, first: (i32, i32), second: (i32, i32), size: i32) -> usize {
    (0..size)
        .flat_map(|dy| (0..size).map(move |dx| (dx, dy)))
        .filter(|&(dx, dy)| {
            let one = image.pixel(first.0 + dx, first.1 + dy);
            let other = image.pixel(second.0 + dx, second.1 + dy);
            one.iter().zip(other).any(|(a, b)| a.abs_diff(b) > 24)
        })
        .count()
}

#[test]
fn show_apps_shows_the_wallpaper_alone_under_its_glass() {
    let dock = Dock::start_with(dark_glass(tall()));
    let compositor = dock.session.compositor();
    let (red_window, red) = dock.open(BETA);
    compositor.resize_window(red.id, 600, 600);
    red_window.paint(0xe0_20_20);
    // Clear of where the grid is looked for.
    compositor.move_window(red.id, 0, 700);
    dock.settle();
    let reddish = |[red, green, _]: [u8; 3]| red > green.saturating_add(30);
    assert!(
        reddish(dock.screenshot().pixel(40, 900)),
        "the red window not there"
    );
    open_grid(&dock);
    let pixel = dock.screenshot().pixel(40, 900);
    assert!(!reddish(pixel), "the red window shows through: {pixel:?}");
}

#[test]
fn a_sandboxed_app_is_marked_on_its_icon_in_show_apps() {
    let dock = Dock::start_installed(
        tall().setting("org/gnome/desktop/app-folders", "folder-children", "@as []"),
        &["00a", "00b"],
        |session| session.command(SHELL),
    );
    install(&dock.session, "00c", "true", "X-Flatpak=00c\n");
    dock.session.compositor().move_pointer(1500, 700);
    open_grid(&dock);
    // The second icon and the third, which differ at their lower end
    // corner alone.
    let (plain, sandboxed) = (tile(1, 0), tile(2, 0));
    let top = |(x, y): (i32, i32)| (x - 48, y - 62);
    let corner = |(x, y): (i32, i32)| (x + 4, y - 4);
    wait_until("the third icon marked", || {
        let image = dock.screenshot();
        unlike(&image, top(plain), top(sandboxed), 40) == 0
            && unlike(&image, corner(plain), corner(sandboxed), 40) > 40
    });
}

fn grid_order(dock: &Dock) -> Vec<String> {
    dock.session.config().get::<groups::AppGrid>().order
}

fn first_tile_light(dock: &Dock) -> u8 {
    dock.screenshot().pixel(TOOLS.0 - 62, TOOLS.1)[0]
}

#[test]
fn the_arrows_move_a_highlight_and_enter_opens_what_it_is_on() {
    let dock = two_pages();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    let plain = first_tile_light(&dock);
    compositor.key("Right", KeyAction::Tap);
    wait_until("the first tile chosen", || {
        first_tile_light(&dock) > plain.saturating_add(15)
    });
    compositor.key("Down", KeyAction::Tap);
    wait_until("the highlight gone from the first", || {
        first_tile_light(&dock) == plain
    });
    compositor.key("Down", KeyAction::Tap);
    compositor.key("Up", KeyAction::Tap);
    compositor.key("Right", KeyAction::Tap);
    compositor.key("Return", KeyAction::Tap);
    dock.wait_launched("00page09");
    wait_until("the apps gone", || !grid_shown(&dock));
}

#[test]
fn an_arrow_at_the_edge_of_a_page_turns_it() {
    let dock = two_pages();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    // Onto the first, along its row, and past its end.
    for _ in 0..9 {
        compositor.key("Right", KeyAction::Tap);
    }
    compositor.key("Return", KeyAction::Tap);
    dock.wait_launched("00page32");
    wait_until("the apps gone", || !grid_shown(&dock));

    open_grid(&dock);
    for _ in 0..9 {
        compositor.key("Right", KeyAction::Tap);
    }
    // Back by the edge it came in at, to the end of the same row.
    compositor.key("Left", KeyAction::Tap);
    compositor.key("Return", KeyAction::Tap);
    dock.wait_launched("00page07");
}

#[test]
fn the_arrows_go_into_a_folder_with_enter_and_back_out_with_escape() {
    let dock = with_a_folder();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    compositor.key("Right", KeyAction::Tap);
    compositor.key("Return", KeyAction::Tap);
    wait_until("the folder open", || folder_open(&dock));
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the folder closed", || !folder_open(&dock));
    // Still on the folder.
    compositor.key("Return", KeyAction::Tap);
    wait_until("the folder open again", || folder_open(&dock));
    dock.settle();
    compositor.key("Right", KeyAction::Tap);
    compositor.key("Return", KeyAction::Tap);
    dock.wait_launched(BETA);
    assert_eq!(dock.launches(ALPHA), 0);
}

#[test]
fn the_arrows_choose_among_what_was_found() {
    let dock = Dock::start_with(tall());
    open_grid(&dock);
    let compositor = dock.session.compositor();
    compositor.type_text("org.example");
    dock.settle();
    compositor.key("Right", KeyAction::Tap);
    compositor.key("Return", KeyAction::Tap);
    dock.wait_launched(BETA);
    assert_eq!(dock.launches(ALPHA), 0);
}

/// How far under the middle of a tile the items of its menu are: the
/// first, and each after it; a rule between two adds a little.
const MENU_FIRST: i32 = 113;
const MENU_NEXT: i32 = 44;
const MENU_RULE: i32 = 9;
const SORT_UNDER: i32 = 50;

#[test]
fn a_tile_s_menu_opens_its_app_and_pins_it_to_the_dock() {
    let dock = two_pages();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    let pin = MENU_FIRST + 2 * MENU_NEXT + 2 * MENU_RULE;
    compositor.right_click(TOOLS.0, TOOLS.1);
    dock.settle();
    dock.click((TOOLS.0, TOOLS.1 + pin));
    wait_until("the app pinned", || {
        dock.dock_settings()
            .favorite_apps
            .iter()
            .any(|id| id == "00page00.desktop")
    });
    assert!(grid_shown(&dock), "pinning closed the apps");
    // In the dock now, it leaves the grid, and comes back once unpinned.
    dock.settle();
    compositor.right_click(TOOLS.0, TOOLS.1);
    dock.settle();
    dock.click((TOOLS.0, TOOLS.1 + MENU_FIRST));
    dock.wait_launched("00page01");
    dock.change_dock(|dock| dock.favorite_apps = Vec::new());
    open_grid(&dock);
    compositor.right_click(TOOLS.0, TOOLS.1);
    dock.settle();
    dock.click((TOOLS.0, TOOLS.1 + MENU_FIRST));
    dock.wait_launched("00page00");
    wait_until("the apps gone", || !grid_shown(&dock));
}

#[test]
fn a_tile_s_menu_has_what_its_app_s_entry_offers() {
    let greeted = |session: &Session| session.directory().join("greeted");
    let dock = Dock::start_running(
        tall().setting("org/gnome/desktop/app-folders", "folder-children", "@as []"),
        |session| {
            install(
                session,
                "00greeter",
                "true",
                &format!(
                    "Actions=greet;\n\n[Desktop Action greet]\nName=Greet\n\
                     Exec=sh -c \"echo >> {}\"\n",
                    greeted(session).display()
                ),
            );
            session.command(SHELL)
        },
    );
    open_grid(&dock);
    dock.session.compositor().right_click(TOOLS.0, TOOLS.1);
    dock.settle();
    dock.click((TOOLS.0, TOOLS.1 + MENU_FIRST + 2 * MENU_NEXT + MENU_RULE));
    wait_until("the app's own action run", || {
        greeted(&dock.session).exists()
    });
    wait_until("the apps gone", || !grid_shown(&dock));
}

fn with_a_store(store_sandboxed: bool) -> (Dock, PathBuf) {
    let mut asked = PathBuf::new();
    let dock = Dock::start_running(
        tall().setting("org/gnome/desktop/app-folders", "folder-children", "@as []"),
        |session| {
            asked = session.directory().join("store.asked");
            install(session, "00notes", "true", "");
            let sandbox = if store_sandboxed {
                "X-Flatpak=zzstore\n"
            } else {
                ""
            };
            install(
                session,
                "zzstore",
                &format!("echo $1 >> {}", asked.display()),
                &format!("MimeType=x-scheme-handler/appstream;\n{sandbox}"),
            );
            handle(session, "x-scheme-handler/appstream", "zzstore");
            session.command(SHELL)
        },
    );
    open_grid(&dock);
    (dock, asked)
}

#[test]
fn a_tile_s_menu_opens_its_app_s_page_in_the_software_manager() {
    let (dock, asked) = with_a_store(false);
    dock.session.compositor().right_click(TOOLS.0, TOOLS.1);
    dock.settle();
    // Past Open and New Window, and Pin to Dock.
    dock.click((
        TOOLS.0,
        TOOLS.1 + MENU_FIRST + 3 * MENU_NEXT + 2 * MENU_RULE,
    ));
    wait_until("the app's page asked for", || {
        fs::read_to_string(&asked).is_ok_and(|asked| asked.trim() == "appstream://00notes")
    });
}

/// A sandboxed software manager cannot show an app of the system's own, so
/// the menu has no App Details for one.
#[test]
fn a_sandboxed_software_manager_offers_no_page_of_an_app_of_the_system() {
    let (dock, asked) = with_a_store(true);
    dock.session.compositor().right_click(TOOLS.0, TOOLS.1);
    dock.settle();
    dock.click((
        TOOLS.0,
        TOOLS.1 + MENU_FIRST + 3 * MENU_NEXT + 2 * MENU_RULE,
    ));
    pause(1000);
    assert!(!asked.exists(), "the software manager asked");
}

#[test]
fn an_app_leaves_its_folder_from_its_menu_for_the_place_after_it() {
    let dock = Dock::start_with(
        in_a_folder(tall())
            .config::<groups::AppGrid>(|grid| grid.order = vec!["folder:Tools".to_owned()]),
    );
    open_grid(&dock);
    dock.click(TOOLS);
    wait_until("the folder open", || folder_open(&dock));
    dock.settle();
    dock.session
        .compositor()
        .right_click(TOOLS_ALPHA.0, TOOLS_ALPHA.1);
    dock.settle();
    // Past Open and New Window, and Pin to Dock.
    dock.click((
        TOOLS_ALPHA.0,
        TOOLS_ALPHA.1 + MENU_FIRST + 3 * MENU_NEXT + 2 * MENU_RULE,
    ));
    wait_until("Alpha out of the folder", || {
        folder_key(&dock, "Tools", "apps") == format!("['{BETA}.desktop']")
    });
    assert_eq!(
        grid_order(&dock),
        ["folder:Tools".to_owned(), format!("{ALPHA}.desktop")]
    );
}

#[test]
fn escape_closes_a_tile_s_menu_and_leaves_the_apps_open() {
    let dock = two_pages();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    let on_menu = || {
        close_to(
            dock.screenshot().pixel(TOOLS.0 + 40, TOOLS.1 + MENU_FIRST),
            CARD,
            8,
        )
    };
    compositor.right_click(TOOLS.0, TOOLS.1);
    wait_until("the menu open", on_menu);
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the menu closed", || !on_menu());
    dock.settle();
    assert!(grid_shown(&dock));
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the apps gone", || !grid_shown(&dock));
}

fn folder_key(dock: &Dock, id: &str, key: &str) -> String {
    let mut command = dock.session.command("gsettings");
    command.args([
        "get",
        &format!(
            "org.gnome.desktop.app-folders.folder:/org/gnome/desktop/app-folders/folders/{id}/"
        ),
        key,
    ]);
    let output = command.output().expect("gsettings runs");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

const FIRST_FOUND: (i32, i32) = (212, 360);
const SECOND_FOUND: (i32, i32) = (380, 360);

#[test]
fn an_app_dropped_on_another_makes_a_folder_of_both() {
    let dock = Dock::start_with(tall().setting(
        "org/gnome/desktop/app-folders",
        "folder-children",
        "@as []",
    ));
    open_grid(&dock);
    dock.session.compositor().type_text("org.example");
    dock.settle();
    dock.session.compositor().drag(SECOND_FOUND, FIRST_FOUND);
    let mut children = String::new();
    wait_until("a folder made", || {
        children = dock.setting("org.gnome.desktop.app-folders", "folder-children");
        children != "@as []"
    });
    let id = children.trim_matches(&['[', ']', '\''][..]).to_owned();
    assert_eq!(
        folder_key(&dock, &id, "apps"),
        format!("['{ALPHA}.desktop', '{BETA}.desktop']")
    );
    assert_eq!(folder_key(&dock, &id, "name"), "'Untitled Folder'");
}

#[test]
fn an_app_dragged_out_of_its_folder_leaves_it() {
    let dock = with_a_folder();
    open_grid(&dock);
    dock.click(TOOLS);
    wait_until("the folder open", || folder_open(&dock));
    dock.settle();
    dock.session.compositor().drag(TOOLS_ALPHA, (400, 950));
    wait_until("Alpha out of the folder", || {
        folder_key(&dock, "Tools", "apps") == format!("['{BETA}.desktop']")
    });
}

#[test]
fn an_app_carried_onto_another_of_its_folder_takes_its_place() {
    let dock = with_a_folder();
    open_grid(&dock);
    dock.click(TOOLS);
    wait_until("the folder open", || folder_open(&dock));
    dock.settle();
    // Past Beta's middle: after it.
    dock.session
        .compositor()
        .drag(TOOLS_ALPHA, (TOOLS_BETA.0 + 30, TOOLS_BETA.1));
    wait_until("Beta first in the folder", || {
        folder_key(&dock, "Tools", "apps") == format!("['{BETA}.desktop', '{ALPHA}.desktop']")
    });
}

fn a_folder_and_two_apps() -> Dock {
    Dock::start_installed(
        in_a_folder(tall()),
        &[ALPHA, BETA, "00delta", "00gamma"],
        |session| session.command(SHELL),
    )
}

#[test]
fn an_app_carried_off_its_folder_s_card_goes_among_the_icons_where_let_go() {
    let dock = a_folder_and_two_apps();
    open_grid(&dock);
    dock.click(TOOLS);
    wait_until("the folder open", || folder_open(&dock));
    dock.settle();
    let compositor = dock.session.compositor();
    compositor.hold_dragged(TOOLS_ALPHA, (TOOLS_ALPHA.0, 950));
    dock.settle();
    wait_until("the folder closed", || !folder_open(&dock));
    // The gap opens after the folder; past the far side of 00delta, now
    // third, after it.
    let (x, y) = tile(2, 0);
    compositor.move_pointer(x + 60, y);
    dock.settle();
    compositor.move_pointer(x + 58, y);
    dock.settle();
    compositor.release();
    wait_until("Alpha out of the folder", || {
        folder_key(&dock, "Tools", "apps") == format!("['{BETA}.desktop']")
    });
    wait_until("Alpha before 00gamma", || {
        grid_order(&dock).starts_with(&[
            "folder:Tools".to_owned(),
            "00delta.desktop".to_owned(),
            format!("{ALPHA}.desktop"),
            "00gamma.desktop".to_owned(),
        ])
    });
}

#[test]
fn an_app_held_on_a_folder_opens_it_and_goes_in_where_let_go() {
    let dock = a_folder_and_two_apps();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    compositor.hold_dragged(tile(1, 0), (TOOLS.0 + 4, TOOLS.1));
    compositor.move_pointer(TOOLS.0 + 6, TOOLS.1);
    pause(1200);
    dock.settle();
    // Now three across: before Alpha, the first.
    compositor.move_pointer(632 - 60, 605);
    dock.settle();
    compositor.move_pointer(632 - 58, 605);
    dock.settle();
    compositor.release();
    wait_until("00delta first in the folder", || {
        folder_key(&dock, "Tools", "apps")
            == format!("['00delta.desktop', '{ALPHA}.desktop', '{BETA}.desktop']")
    });
}

#[test]
fn an_app_carried_from_its_folder_into_another_leaves_the_emptied_one_behind() {
    let dock = Dock::start_with(
        tall()
            .setting(
                "org/gnome/desktop/app-folders",
                "folder-children",
                "['Games', 'Tools']",
            )
            .setting(
                "org/gnome/desktop/app-folders/folders/Games",
                "name",
                "'Games'",
            )
            .setting(
                "org/gnome/desktop/app-folders/folders/Games",
                "apps",
                &format!("['{BETA}.desktop']"),
            )
            .setting(
                "org/gnome/desktop/app-folders/folders/Tools",
                "name",
                "'Tools'",
            )
            .setting(
                "org/gnome/desktop/app-folders/folders/Tools",
                "apps",
                &format!("['{ALPHA}.desktop']"),
            ),
    );
    open_grid(&dock);
    // Games first, by name, then Tools.
    dock.click(tile(1, 0));
    wait_until("Tools open", || folder_open(&dock));
    dock.settle();
    let compositor = dock.session.compositor();
    compositor.hold_dragged((800, 605), (800, 950));
    dock.settle();
    wait_until("Tools closed", || !folder_open(&dock));
    compositor.move_pointer(tile(0, 0).0, tile(0, 0).1);
    compositor.move_pointer(tile(0, 0).0 + 2, tile(0, 0).1);
    pause(1200);
    dock.settle();
    // After Beta, the first of Games.
    compositor.move_pointer(TOOLS_BETA.0 + 30, TOOLS_BETA.1);
    dock.settle();
    compositor.move_pointer(TOOLS_BETA.0 + 32, TOOLS_BETA.1);
    dock.settle();
    compositor.release();
    wait_until("Alpha in Games", || {
        folder_key(&dock, "Games", "apps") == format!("['{BETA}.desktop', '{ALPHA}.desktop']")
    });
    assert_eq!(
        dock.setting("org.gnome.desktop.app-folders", "folder-children"),
        "['Games']"
    );
    let order = grid_order(&dock);
    assert!(
        order.first().is_some_and(|first| first == "folder:Games")
            && !order.iter().any(|key| key == "folder:Tools"),
        "{order:?}"
    );
}

#[test]
fn a_folder_is_renamed_from_its_title() {
    let dock = with_a_folder();
    open_grid(&dock);
    dock.click(TOOLS);
    wait_until("the folder open", || folder_open(&dock));
    dock.settle();
    let compositor = dock.session.compositor();
    compositor.click(748, 521);
    dock.settle();
    compositor.chord(&["Control_L", "a"]);
    compositor.type_text("Work");
    compositor.key("Return", KeyAction::Tap);
    wait_until("the folder renamed", || {
        folder_key(&dock, "Tools", "name") == "'Work'"
    });
}

const KEYS_BUTTON: (i32, i32) = (892, 514);

#[test]
fn a_folder_renamed_by_a_finger_brings_up_the_keys_from_beside_its_name() {
    let dock = Dock::start_with(
        in_a_folder(tall()).config(|keyboard: &mut groups::Keyboard| keyboard.opens = false),
    );
    let compositor = dock.session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    let _keys = Keys::open(compositor, 200, 0x30_A040);
    open_grid(&dock);
    dock.click(TOOLS);
    wait_until("the folder open", || folder_open(&dock));
    dock.settle();
    let card = dock.screenshot().pixel(KEYS_BUTTON.0, KEYS_BUTTON.1);
    compositor.click(748, 521);
    dock.settle();
    assert_eq!(
        dock.screenshot().pixel(KEYS_BUTTON.0, KEYS_BUTTON.1),
        card,
        "a button for the pointer"
    );
    compositor.key("Escape", KeyAction::Tap);
    dock.settle();
    compositor.tap_touch(748, 521);
    wait_until("the button beside the name", || {
        dock.screenshot().pixel(KEYS_BUTTON.0, KEYS_BUTTON.1) != card
    });
    dock.settle();
    compositor.tap_touch(KEYS_BUTTON.0, KEYS_BUTTON.1);
    wait_until("the keys up", || compositor.on_screen_keyboard(None));
    // The name kept the focus.
    compositor.chord(&["Control_L", "a"]);
    compositor.type_text("Work");
    compositor.key("Return", KeyAction::Tap);
    wait_until("the folder renamed", || {
        folder_key(&dock, "Tools", "name") == "'Work'"
    });
}

#[test]
fn an_icon_dragged_past_others_stays_where_it_is_let_go() {
    let dock = two_pages();
    open_grid(&dock);
    let (x, y) = tile(2, 0);
    // To the far side of the third: after it.
    dock.session.compositor().drag(tile(0, 0), (x + 50, y));
    wait_until("the order kept", || {
        grid_order(&dock).starts_with(&[
            "00page01.desktop".to_owned(),
            "00page02.desktop".to_owned(),
            "00page00.desktop".to_owned(),
            "00page03.desktop".to_owned(),
        ])
    });
    dock.settle();
    dock.click(tile(2, 0));
    dock.wait_launched("00page00");
}

#[test]
fn an_icon_let_go_goes_from_the_pointer_into_its_place() {
    let names: Vec<String> = (0..12).map(|number| format!("00page{number:02}")).collect();
    let apps: Vec<&str> = names.iter().map(String::as_str).collect();
    let dock = Dock::start_installed(
        tall()
            .setting("org/gnome/desktop/app-folders", "folder-children", "@as []")
            .animated(1.0),
        &apps,
        |session| session.command(SHELL),
    );
    dock.motion(|motion| motion.speed = 0.25);
    open_grid(&dock);
    pause(1500);
    let (x, y) = tile(2, 0);
    let compositor = dock.session.compositor();
    // Past the middle of the third, which it goes after.
    compositor.hold_dragged(tile(0, 0), (x + 50, y));
    compositor.move_pointer(x + 52, y);
    pause(1500);
    compositor.release();
    // Between the icons of the third place and the fourth, where the one let
    // go is drawn on its way, and nothing is at rest.
    let between = |image: &Image| {
        (y - 40..y).any(|y| {
            let [red, _, blue] = image.pixel(x + 82, y);
            blue > red.saturating_add(60)
        })
    };
    let mut on_its_way = false;
    wait_until("the icon in its place", || {
        let image = dock.screenshot();
        let there = between(&image);
        on_its_way |= there;
        on_its_way && !there
    });
    assert!(grid_order(&dock).starts_with(&[
        "00page01.desktop".to_owned(),
        "00page02.desktop".to_owned(),
        "00page00.desktop".to_owned(),
        "00page03.desktop".to_owned()
    ]));
}

/// A touchscreen, then the apps: the shell draws the grid only after
/// reading of the touchscreen, so it has asked for touch by then.
fn touchscreen_then_grid(dock: &Dock) {
    dock.session.compositor().fake(Fake::Touchscreen(true));
    open_grid(dock);
}

fn long_press(dock: &Dock, at: (i32, i32), to: (i32, i32)) {
    let compositor = dock.session.compositor();
    let point = |(x, y): (i32, i32)| (f64::from(x), f64::from(y));
    let (x, y) = point(at);
    compositor.touch(TouchAction::Down { finger: 0, x, y });
    pause(900);
    dock.settle();
    for step in 1..=10 {
        let (x, y) = point((
            at.0 + (to.0 - at.0) * step / 10,
            at.1 + (to.1 - at.1) * step / 10,
        ));
        compositor.touch(TouchAction::Move { finger: 0, x, y });
        pause(16);
    }
    compositor.touch(TouchAction::Up { finger: 0 });
    dock.settle();
}

#[test]
fn a_long_press_on_a_tile_opens_its_menu_rather_than_its_app() {
    let dock = two_pages();
    touchscreen_then_grid(&dock);
    let compositor = dock.session.compositor();
    let on_menu = || {
        close_to(
            dock.screenshot().pixel(TOOLS.0 + 40, TOOLS.1 + MENU_FIRST),
            CARD,
            8,
        )
    };
    long_press(&dock, TOOLS, TOOLS);
    wait_until("the menu open", on_menu);
    assert_eq!(dock.launches("00page00"), 0, "the app started");
    // A tap beside it closes the menu alone.
    compositor.tap_touch(800, 1000);
    wait_until("the menu closed", || !on_menu());
    dock.settle();
    assert!(grid_shown(&dock), "the apps closed");
    long_press(&dock, TOOLS, TOOLS);
    pause(300);
    compositor.tap_touch(TOOLS.0, TOOLS.1 + MENU_FIRST);
    dock.wait_launched("00page00");
    assert_eq!(
        dock.launches("00page08"),
        0,
        "the tile under the menu started"
    );
}

fn flick(dock: &Dock, y: i32) {
    let compositor = dock.session.compositor();
    let x = tile(5, 1).0;
    compositor.touch(TouchAction::Down {
        finger: 0,
        x: f64::from(x),
        y: f64::from(y),
    });
    for step in 1..=12 {
        pause(8);
        compositor.touch(TouchAction::Move {
            finger: 0,
            x: f64::from(x - step * 40),
            y: f64::from(y),
        });
    }
    compositor.touch(TouchAction::Up { finger: 0 });
    pause(800);
    dock.settle();
}

fn dots_shown(dock: &Dock) -> bool {
    let shot = dock.screenshot();
    (740..860).any(|x| shot.pixel(x, 1080)[0] > 200)
}

#[test]
fn the_dots_go_while_what_is_found_shows() {
    let dock = two_pages();
    open_grid(&dock);
    assert!(dots_shown(&dock), "no dots to begin with");
    dock.session.compositor().type_text("page39");
    wait_until("the dots gone", || !dots_shown(&dock));
    dock.session.compositor().key("BackSpace", KeyAction::Tap);
    for _ in 0..5 {
        dock.session.compositor().key("BackSpace", KeyAction::Tap);
    }
    wait_until("the dots back", || dots_shown(&dock));
}

#[test]
fn a_finger_flicked_from_a_tile_turns_the_page_and_carries_nothing() {
    let dock = two_pages();
    touchscreen_then_grid(&dock);
    flick(&dock, tile(5, 1).1);
    assert!(grid_order(&dock).is_empty(), "a tile was carried");
    dock.session.compositor().tap_touch(TOOLS.0, TOOLS.1);
    dock.wait_launched("00page32");
}

#[test]
fn a_finger_held_on_a_tile_and_moved_carries_it_elsewhere() {
    let dock = two_pages();
    touchscreen_then_grid(&dock);
    let (x, y) = tile(2, 0);
    long_press(&dock, tile(0, 0), (x + 50, y));
    wait_until("the order kept", || {
        grid_order(&dock).starts_with(&[
            "00page01.desktop".to_owned(),
            "00page02.desktop".to_owned(),
            "00page00.desktop".to_owned(),
            "00page03.desktop".to_owned(),
        ])
    });
    assert_eq!(dock.launches("00page00"), 0, "the app started");
}

#[test]
fn the_icons_come_in_the_order_kept_with_the_rest_after_them() {
    let dock = two_pages_kept(&["00page05.desktop", "00page03.desktop"]);
    open_grid(&dock);
    dock.click(tile(1, 0));
    dock.wait_launched("00page03");
    wait_until("the apps gone", || !grid_shown(&dock));
    open_grid(&dock);
    dock.click(tile(2, 0));
    dock.wait_launched("00page00");
}

#[test]
fn the_menu_of_the_pages_sorts_the_icons_by_name_again() {
    let dock = two_pages_kept(&["00page05.desktop"]);
    open_grid(&dock);
    let beside = (40, 400);
    dock.session.compositor().right_click(beside.0, beside.1);
    dock.settle();
    dock.click((beside.0 + 60, beside.1 + SORT_UNDER));
    wait_until("the order let go of", || grid_order(&dock).is_empty());
    dock.settle();
    assert!(grid_shown(&dock), "sorting closed the apps");
    dock.click(tile(0, 0));
    dock.wait_launched("00page00");
}

#[test]
fn a_folder_is_dragged_among_the_icons_as_they_are() {
    let dock = Dock::start_installed(
        in_a_folder(tall()),
        &[ALPHA, BETA, "00delta", "00gamma"],
        |session| session.command(SHELL),
    );
    open_grid(&dock);
    let (x, y) = tile(1, 0);
    // Onto the middle of an app, which a folder goes beside, not into.
    dock.session.compositor().drag(tile(0, 0), (x + 10, y));
    wait_until("the order kept", || {
        grid_order(&dock).starts_with(&[
            "00delta.desktop".to_owned(),
            "folder:Tools".to_owned(),
            "00gamma.desktop".to_owned(),
        ])
    });
    dock.settle();
    dock.click(tile(1, 0));
    wait_until("the folder open", || folder_open(&dock));
}

#[test]
fn an_icon_carried_shows_once() {
    let dock = Dock::start_installed(tall(), &[ALPHA, BETA, "00delta", "00gamma"], |session| {
        session.command(SHELL)
    });
    open_grid(&dock);
    let compositor = dock.session.compositor();
    // Places whose icon is the backdrop beside the grid, in their row.
    let empty_places = || {
        let image = compositor.screenshot();
        (0..4)
            .flat_map(|row| (0..8).map(move |column| tile(column, row)))
            .filter(|&(x, y)| unlike(&image, (x - 20, y - 30), (20, y - 30), 40) == 0)
            .count()
    };
    let before = empty_places();
    // Below the last row, clear of every place.
    let (x, _) = tile(4, 0);
    compositor.hold_dragged(tile(0, 0), (x - 60, 1000));
    wait_until("the place it would go left empty", || {
        empty_places() == before + 1
    });
    compositor.release();
}

#[test]
fn an_icon_let_go_on_the_middle_of_another_makes_a_folder_where_that_was() {
    let dock = two_pages_kept(&["00page05.desktop", "00page03.desktop", "00page07.desktop"]);
    open_grid(&dock);
    dock.session.compositor().drag(tile(2, 0), tile(1, 0));
    let mut children = String::new();
    wait_until("a folder made", || {
        children = dock.setting("org.gnome.desktop.app-folders", "folder-children");
        children != "@as []"
    });
    let id = children.trim_matches(&['[', ']', '\''][..]).to_owned();
    assert_eq!(
        folder_key(&dock, &id, "apps"),
        "['00page03.desktop', '00page07.desktop']"
    );
    wait_until("the folder in the app's place", || {
        grid_order(&dock).starts_with(&["00page05.desktop".to_owned(), format!("folder:{id}")])
    });
}

#[test]
fn an_icon_held_at_the_side_turns_the_page_and_stays_on_the_next() {
    let dock = two_pages();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    compositor.hold_dragged(tile(0, 0), (dock.width / 2, 400));
    dock.settle();
    // Beside the last column, well off the display's edge, long enough for
    // the page to turn once but not twice.
    compositor.move_pointer(dock.width - 100, 400);
    pause(1000);
    // Away from the side before the page turns again: before the first of
    // this one, by its near side.
    let (x, y) = tile(0, 0);
    compositor.move_pointer(x - 55, y);
    dock.settle();
    compositor.move_pointer(x - 54, y);
    dock.settle();
    compositor.release();
    let order = kept_after_drop(&dock);
    let run = [
        "00page31.desktop",
        "",
        "00page00.desktop",
        "00page32.desktop",
    ];
    assert!(
        order.windows(run.len()).any(|keys| keys == run),
        "{order:?}"
    );
}

fn kept_after_drop(dock: &Dock) -> Vec<String> {
    wait_until("the order kept", || !grid_order(dock).is_empty());
    grid_order(dock)
}

#[test]
fn an_icon_held_at_the_side_of_the_last_page_goes_on_a_new_one() {
    let dock = two_pages();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    compositor.hold_dragged(tile(0, 0), (dock.width / 2, 400));
    dock.settle();
    // Long enough to turn past every page there is, up to the new one.
    compositor.move_pointer(dock.width - 100, 400);
    pause(6000);
    let (x, y) = tile(3, 2);
    compositor.move_pointer(x, y);
    dock.settle();
    compositor.move_pointer(x + 1, y);
    dock.settle();
    compositor.release();
    let order = kept_after_drop(&dock);
    assert!(
        order.ends_with(&[String::new(), "00page00.desktop".to_owned()]),
        "{order:?}"
    );
}

#[test]
fn a_pinned_app_dragged_off_the_dock_says_it_would_be_removed() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    dock.change_dock(|dock| dock.favorite_apps = vec![format!("{ALPHA}.desktop")]);
    let (_alpha, alpha) = dock.open(ALPHA);
    compositor.move_window(alpha.id, 0, 0);
    dock.settle();
    let icon = centre(dock.icon_of(alpha.id));
    // Somewhere across the pill above the dragged icon, "Remove" on it.
    let hint_over = |(x, y): (i32, i32)| {
        let image = compositor.screenshot();
        (x - 30..x + 30).any(|x| close_to(image.pixel(x, y - 50), CARD, 8))
    };
    let off = (dock.width / 2, dock.height / 3);
    compositor.hold_dragged(icon, off);
    wait_until("Remove over the icon dragged off", || hint_over(off));

    // Back over the dock, which stays as wide as the one icon it had, it
    // stays pinned.
    let back = (icon.0 + 20, icon.1);
    for step in 1..=10 {
        compositor.move_pointer(back.0, off.1 + (back.1 - off.1) * step / 10);
        compositor.settle();
    }
    compositor.move_pointer(back.0 + 2, back.1);
    wait_until("Remove gone with the icon back on the dock", || {
        !hint_over(back)
    });
    compositor.release();
    dock.settle();
    assert_eq!(
        dock.dock_settings().favorite_apps,
        [format!("{ALPHA}.desktop")]
    );
}

#[test]
fn a_pinned_app_let_go_off_the_dock_fades_there_rather_than_going_back() {
    let dock = animated();
    dock.motion(|motion| motion.speed = 0.25);
    let compositor = dock.session.compositor();
    dock.change_dock(|dock| dock.favorite_apps = vec![format!("{ALPHA}.desktop")]);
    let (_alpha, alpha) = dock.open(ALPHA);
    compositor.move_window(alpha.id, 0, 0);
    dock.settle();
    let icon = centre(dock.resting_icon(alpha.id));
    let off = (dock.width / 2, dock.height / 3);
    let before = compositor.screenshot();
    // Whether the pill above the dragged icon shows this many tenths of
    // the way back to the dock from where it is let go.
    let shows = |image: &Image, tenths: i32| {
        let x = off.0 + (icon.0 - off.0) * tenths / 10;
        let y = off.1 + (icon.1 - off.1) * tenths / 10 - 50;
        (x - 30..x + 30).any(|x| {
            let (now, then) = (image.pixel(x, y), before.pixel(x, y));
            now.iter()
                .zip(then)
                .any(|(now, then)| now.abs_diff(then) > 8)
        })
    };
    compositor.hold_dragged(icon, off);
    wait_until("Remove over the icon dragged off", || {
        shows(&compositor.screenshot(), 0)
    });
    compositor.release();
    // Going back, it is a third of the way within the second, and half
    // way before it fades.
    let let_go = Instant::now();
    while let_go.elapsed() < Duration::from_secs(2) {
        let image = compositor.screenshot();
        assert!(
            !(3..=5).any(|tenths| shows(&image, tenths)),
            "the icon went back towards the dock"
        );
    }
    dock.settle();
    assert!(!shows(&compositor.screenshot(), 0));
    assert!(dock.dock_settings().favorite_apps.is_empty());
}

#[test]
fn an_app_dragged_from_show_apps_to_the_dock_is_pinned() {
    let dock = with_a_folder();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    compositor.type_text("beta");
    dock.settle();
    let (x, y) = dock.dock_centre();
    compositor.hold_dragged(FIRST_FOUND, (x + 16, y));
    compositor.move_pointer(x + 18, y);
    dock.settle();
    compositor.release();
    wait_until("Beta pinned", || {
        dock.dock_settings().favorite_apps == [format!("{BETA}.desktop")]
    });
    dock.settle();
    assert!(grid_shown(&dock), "the apps went with the drop");
}

#[test]
fn a_folder_dragged_from_show_apps_to_the_dock_is_not_pinned() {
    let dock = with_a_folder();
    open_grid(&dock);
    let compositor = dock.session.compositor();
    let (x, y) = dock.dock_centre();
    compositor.hold_dragged(TOOLS, (x + 16, y));
    compositor.move_pointer(x + 18, y);
    dock.settle();
    compositor.release();
    pause(500);
    dock.settle();
    assert!(dock.dock_settings().favorite_apps.is_empty());
}

#[test]
fn an_app_dragged_from_a_folder_to_the_dock_is_pinned() {
    let dock = with_a_folder();
    let (x, y) = dock.dock_centre();
    open_grid(&dock);
    dock.click(TOOLS);
    wait_until("the folder open", || folder_open(&dock));
    dock.settle();
    let compositor = dock.session.compositor();
    // Off the folder's card, which closes, to the dock over the icons.
    compositor.hold_dragged((TOOLS_ALPHA.0 + 156, TOOLS_ALPHA.1), (x + 16, y));
    compositor.move_pointer(x + 18, y);
    dock.settle();
    compositor.move_pointer(x + 20, y);
    dock.settle();
    compositor.release();
    wait_until("Beta pinned", || {
        dock.dock_settings().favorite_apps == [format!("{BETA}.desktop")]
    });
    dock.settle();
    assert!(grid_shown(&dock), "the apps went with the drop");
}

#[test]
fn a_hidden_dock_shows_over_show_apps_and_starts_what_is_clicked() {
    let dock = Dock::start_with(tall().config::<groups::Dock>(move |dock| {
        dock.favorite_apps = vec![format!("{ALPHA}.desktop")];
    }));
    let alpha = dock.dock_centre();
    dock.change_dock(|dock| dock.visibility = groups::DockVisibility::Autohide);
    wait_until("the dock to give its room back", || {
        dock.usable_bottom() == dock.height
    });
    dock.move_pointer(dock.width / 2, dock.height / 2);
    pause(1000);
    open_grid(&dock);
    dock.click(alpha);
    wait_until("Alpha started", || dock.launches(ALPHA) == 1);
    wait_until("the apps gone", || !grid_shown(&dock));
}

#[test]
fn the_dock_stays_over_show_apps_as_it_goes() {
    let dock = Dock::start_with(Dock::builder().animated(1.0));
    dock.motion(|motion| motion.speed = 0.25);
    let (_alpha, alpha) = dock.open(ALPHA);
    let icon = centre(dock.resting_icon(alpha.id));
    open_grid(&dock);
    pause(1500);
    let over = dock.screenshot().pixel(icon.0, icon.1);
    dock.session.compositor().key("Escape", KeyAction::Tap);
    let mut frames = 0;
    while grid_shown(&dock) {
        let now = dock.screenshot().pixel(icon.0, icon.1);
        assert!(
            now.iter()
                .zip(over)
                .all(|(&now, over)| now.abs_diff(over) <= 12),
            "the icon went from {over:02x?} to {now:02x?} as the apps went"
        );
        frames += 1;
    }
    assert!(frames >= 2, "the apps were gone at once");
}

#[test]
fn show_apps_opened_over_the_overview_closes_it_underneath() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    dock.settle();
    compositor.key("Super_L", KeyAction::Tap);
    wait_until("the overview open", || compositor.overview_shown());
    dock.settle();
    compositor.chord(&["Super_L", "a"]);
    wait_until("the apps to show", || grid_shown(&dock));
    wait_until("the overview closed", || !compositor.overview_shown());
    dock.settle();
    assert!(grid_shown(&dock), "the apps went with it");
}

/// Let go anywhere on the dock past the pinned apps, by the separator or
/// on the near half of the Trash, a pinned icon moves to the end instead
/// of unpinning; on the Trash's far half it unpins.
#[test]
fn a_pinned_icon_let_go_past_the_others_goes_to_their_end() {
    let dock = Dock::start();
    let compositor = dock.session.compositor();
    install(
        &dock.session,
        "org.example.Trash",
        &mark(&dock.session, "trash"),
        "MimeType=x-scheme-handler/trash;\n",
    );
    handle(&dock.session, "x-scheme-handler/trash", "org.example.Trash");
    fs::create_dir_all(dock.session.directory().join("data/Trash/files")).expect("the Trash");
    dock.change_dock(|dock| dock.applets = applets(&["trash"]));
    let both = vec![format!("{ALPHA}.desktop"), format!("{BETA}.desktop")];
    dock.change_dock(|dock| dock.favorite_apps.clone_from(&both));
    let (_alpha, alpha) = dock.open(ALPHA);
    let (_beta, beta) = dock.open(BETA);
    for window in [&alpha, &beta] {
        compositor.move_window(window.id, 0, 0);
    }
    pause(1000);
    dock.settle();
    let favorites = || dock.dock_settings().favorite_apps;
    let last = dock.icon_of(beta.id);
    let (x, y) = centre(last);
    // The middle of the Trash, the green right of the last app.
    let image = dock.screenshot();
    let green = |x: i32| {
        let [red, green, blue] = image.pixel(x, y + 10);
        green > red.saturating_add(40) && green > blue.saturating_add(20)
    };
    let trash_from = (last.x + last.width..dock.width)
        .find(|&x| green(x))
        .expect("the Trash");
    let trash_to = (trash_from..dock.width)
        .find(|&x| !green(x))
        .unwrap_or(dock.width);
    let trash = i32::midpoint(trash_from, trash_to);
    let let_go = |at: i32| {
        dock.settle();
        compositor.hold_dragged(centre(dock.icon_of(alpha.id)), (x, y - 20));
        dock.settle();
        compositor.move_pointer(at, y);
        dock.settle();
        compositor.move_pointer(at + 1, y);
        dock.settle();
        compositor.release();
    };
    for (what, at) in [
        ("by the separator", last.x + last.width + 12),
        ("on the Trash's near half", trash - 18),
    ] {
        let_go(at);
        wait_until(&format!("alpha last, still pinned, {what}"), || {
            favorites() == [format!("{BETA}.desktop"), format!("{ALPHA}.desktop")]
        });
        dock.change_dock(|dock| dock.favorite_apps.clone_from(&both));
        wait_until("alpha first again", || {
            dock.icon_of(alpha.id).x < dock.icon_of(beta.id).x
        });
    }
    let_go(trash + 18);
    wait_until("alpha unpinned", || {
        favorites() == [format!("{BETA}.desktop")]
    });
}

fn in_a_full_folder(builder: SessionBuilder, names: &[String]) -> SessionBuilder {
    let listed: Vec<String> = [ALPHA, BETA]
        .into_iter()
        .chain(names.iter().map(String::as_str))
        .map(|app| format!("'{app}.desktop'"))
        .collect();
    builder
        .setting(
            "org/gnome/desktop/app-folders",
            "folder-children",
            "['Tools']",
        )
        .setting(
            "org/gnome/desktop/app-folders/folders/Tools",
            "name",
            "'Tools'",
        )
        .setting(
            "org/gnome/desktop/app-folders/folders/Tools",
            "apps",
            &format!("[{}]", listed.join(", ")),
        )
}

fn full_folder_open() -> (Dock, Vec<String>) {
    let names: Vec<String> = (0..12)
        .map(|number| format!("00infolder{number:02}"))
        .collect();
    let apps: Vec<&str> = [ALPHA, BETA]
        .into_iter()
        .chain(names.iter().map(String::as_str))
        .collect();
    let dock = Dock::start_installed(in_a_full_folder(tall(), &names), &apps, |session| {
        session.command(SHELL)
    });
    open_grid(&dock);
    dock.click(TOOLS);
    // Between the first two columns of its icons.
    wait_until("the folder open", || {
        dock.screenshot().pixel(716, 600)[0] < 55
    });
    dock.settle();
    (dock, names)
}

const FULL_FIRST: (i32, i32) = (632, 440);

#[test]
fn a_full_folder_turns_its_page_with_the_wheel() {
    let (dock, names) = full_folder_open();
    let compositor = dock.session.compositor();
    compositor.move_pointer(800, 600);
    compositor.scroll(0.0, 1.0);
    dock.settle();
    std::thread::sleep(std::time::Duration::from_millis(600));
    dock.click(FULL_FIRST);
    dock.wait_launched(&names[7]);
    assert_eq!(dock.launches(ALPHA), 0);
}

#[test]
fn the_arrows_turn_a_full_folder_s_page_at_its_side() {
    let (dock, names) = full_folder_open();
    let compositor = dock.session.compositor();
    // Onto the first, then past the end of its row.
    for key in ["Down", "Right", "Right", "Right"] {
        compositor.key(key, KeyAction::Tap);
    }
    dock.settle();
    compositor.key("Return", KeyAction::Tap);
    dock.wait_launched(&names[7]);
}

#[test]
fn page_down_turns_a_full_folder_s_page() {
    let (dock, names) = full_folder_open();
    let compositor = dock.session.compositor();
    compositor.key("Down", KeyAction::Tap);
    compositor.key("Page_Down", KeyAction::Tap);
    dock.settle();
    compositor.key("Return", KeyAction::Tap);
    dock.wait_launched(&names[7]);
}

#[test]
fn an_app_held_at_the_side_of_a_full_folder_goes_on_its_next_page() {
    let (dock, _) = full_folder_open();
    let compositor = dock.session.compositor();
    compositor.hold_dragged(FULL_FIRST, (800, 600));
    dock.settle();
    // Inside the card, by its right side, long enough for one turn.
    compositor.move_pointer(1050, 600);
    pause(1000);
    compositor.move_pointer(FULL_FIRST.0 - 20, FULL_FIRST.1);
    dock.settle();
    compositor.move_pointer(FULL_FIRST.0 - 18, FULL_FIRST.1);
    dock.settle();
    compositor.release();
    wait_until("Alpha first on the second page", || {
        folder_key(&dock, "Tools", "apps").contains(&format!(
            "'00infolder07.desktop', '{ALPHA}.desktop', '00infolder08.desktop'"
        ))
    });
}

#[test]
fn a_folder_s_icon_shows_its_apps_from_the_top_left() {
    let dock = with_a_folder();
    open_grid(&dock);
    let shot = dock.screenshot();
    let blue = |[red, _, blue]: [u8; 3]| blue > red + 60;
    // Alpha and Beta at the top of the icon, its middle left clear.
    assert!(blue(shot.pixel(184, 319)), "{:?}", shot.pixel(184, 319));
    assert!(blue(shot.pixel(212, 319)), "{:?}", shot.pixel(212, 319));
    assert!(!blue(shot.pixel(212, 346)), "{:?}", shot.pixel(212, 346));
}

#[test]
fn a_folder_s_name_is_renamed_in_a_field_on_its_glass() {
    let dock = Dock::start_with(dark_glass(in_a_folder(tall())));
    open_grid(&dock);
    dock.click(TOOLS);
    // Its glass card is lighter than the plain one `folder_open` looks for.
    pause(800);
    dock.settle();
    // Twice, to start renaming.
    dock.click((800, 515));
    dock.click((800, 515));
    dock.settle();
    pause(300);
    // The field's left end, clear of the name in its middle: a field drawn
    // as GTK's own is near black.
    let field = dock.screenshot().pixel(730, 515);
    assert!(field.iter().all(|&channel| channel > 0x40), "{field:?}");
}

#[test]
fn an_icon_dragged_in_a_folder_draws_no_outline_around_its_icons() {
    let dock = Dock::start_with(dark_glass(in_a_folder(tall())));
    open_grid(&dock);
    dock.click(TOOLS);
    pause(800);
    dock.settle();
    let compositor = dock.session.compositor();
    compositor.hold_dragged(TOOLS_ALPHA, (TOOLS_BETA.0 - 30, TOOLS_BETA.1 + 10));
    pause(300);
    // Where the top of an outline would run, between the name and the
    // icons.
    let image = dock.screenshot();
    compositor.release();
    let blue = (700..900)
        .flat_map(|x| (540..552).map(move |y| (x, y)))
        .map(|(x, y)| image.pixel(x, y))
        .find(|&[red, _, blue]| blue > red.saturating_add(60));
    assert_eq!(blue, None);
}

#[test]
fn an_applet_that_is_a_program_hears_a_click_in_the_dock() {
    let (dock, events) = program_in_dock(r#"{"icon": "emblem-ok-symbolic", "tooltip": "Knock"}"#);
    let (_, right) = dock.plate_ends();
    dock.click((right - 30, dock.dock_centre().1));
    wait_until("the click heard", || {
        fs::read_to_string(&events)
            .is_ok_and(|events| events.contains("{\"button\":1,\"event\":\"click\"}"))
    });
}

#[test]
fn an_applet_that_is_a_program_hears_the_wheel_in_the_dock() {
    let (dock, events) = program_in_dock(r#"{"icon": "emblem-ok-symbolic", "tooltip": "Knock"}"#);
    let (_, right) = dock.plate_ends();
    let compositor = dock.session.compositor();
    compositor.move_pointer(right - 30, dock.dock_centre().1);
    compositor.settle();
    compositor.scroll(0.0, 1.0);
    wait_until("the wheel heard", || {
        fs::read_to_string(&events)
            .is_ok_and(|events| events.contains("{\"dx\":0.0,\"dy\":1.0,\"event\":\"scroll\"}"))
    });
}

const MENU_FIRST_ITEM: i32 = 34;
const MENU_ITEM: i32 = 44;
const MENU_LINE: i32 = 9;
const CARD_SWITCH: (i32, i32) = (49, 39);

#[test]
fn a_program_s_menu_opens_its_submenu_in_its_place_and_its_card_tells_what_is_done() {
    let (dock, events) = program_in_dock(
        r#"{"icon": "emblem-ok-symbolic", "menu": [{"label": "More", "submenu": [{"id": "inner", "label": "Inner"}]}, {"separator": true}, {"id": "refresh", "label": "Refresh"}], "card": {"widgets": [{"type": "row", "id": "alerts", "title": "Alerts", "switch": false}]}}"#,
    );
    let heard = |line: &str| fs::read_to_string(&events).is_ok_and(|events| events.contains(line));
    let compositor = dock.session.compositor();
    let (_, right) = dock.plate_ends();
    let applet = (right - 30, dock.dock_centre().1);
    // The card's left, top and right.
    let card = || {
        let image = dock.screenshot();
        let on = |x: i32, y: i32| close_to(image.pixel(x, y), CARD, 8);
        let rows = dock.usable().y..dock.usable_bottom() - 10;
        let top = rows.clone().find(|&y| on(applet.0, y))?;
        let across: Vec<i32> = rows
            .flat_map(|y| (0..dock.width).map(move |x| (x, y)))
            .filter(|&(x, y)| on(x, y))
            .map(|(x, _)| x)
            .collect();
        Some((*across.iter().min()?, top, *across.iter().max()? + 1))
    };
    compositor.right_click(applet.0, applet.1);
    wait_until("the menu", || card().is_some());
    dock.settle();
    let (_, top, _) = card().expect("the menu");
    let menu = dock.screenshot();
    dock.click((applet.0, top + MENU_FIRST_ITEM));
    wait_until("the submenu in its place", || {
        dock.screenshot().pixels != menu.pixels
    });
    dock.settle();
    let (_, top, _) = card().expect("the submenu");
    // Under its title and the line after it.
    dock.click((applet.0, top + MENU_FIRST_ITEM + MENU_ITEM + MENU_LINE));
    wait_until("the item chosen", || {
        heard("{\"event\":\"menu\",\"id\":\"inner\"}")
    });
    wait_until("the menu closed", || card().is_none());
    dock.click(applet);
    wait_until("the card", || heard("{\"event\":\"opened\"}"));
    dock.settle();
    let (_, top, right) = card().expect("the card");
    dock.click((right - CARD_SWITCH.0, top + CARD_SWITCH.1));
    wait_until("the switch turned on", || {
        heard("{\"active\":true,\"event\":\"card\",\"id\":\"alerts\"}")
    });
    dock.click((dock.width / 2, dock.height / 2));
    wait_until("the card closed", || heard("{\"event\":\"closed\"}"));
    let heard = fs::read_to_string(&events).expect("what it heard");
    let closed: Vec<_> = heard.match_indices("{\"event\":\"closed\"}").collect();
    assert_eq!(closed.len(), 1, "only the card's closing is told: {heard}");
    assert!(heard.find("{\"event\":\"opened\"}") < Some(closed[0].0));
}

fn program_in_dock(shown: &str) -> (Dock, PathBuf) {
    let mut folder = PathBuf::new();
    let dock = Dock::start_running(
        Dock::builder()
            .config::<groups::Dock>(|dock| {
                dock.applets = list(&["apps", "separator", "someone/knock"]);
            })
            .config::<groups::Panel>(|panel| {
                panel.enabled_applets = BTreeMap::from([(
                    "someone/knock".to_owned(),
                    groups::EnabledApplet {
                        source: "local".to_owned(),
                        commit: String::new(),
                    },
                )]);
            }),
        |session| {
            folder = session.directory().join("data/meridian/applets/knock");
            fs::create_dir_all(&folder).expect("the applet's folder");
            fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/knock\nName=Knock\nExec=run\nPlaces=dock;\n",
            )
            .expect("the manifest");
            fs::write(folder.join("shown"), format!("{shown}\n")).expect("what it shows");
            let run = folder.join("run");
            fs::write(
                &run,
                "#!/bin/sh\ncat shown\nwhile read -r line; do echo \"$line\" >> events; done\n",
            )
            .expect("the program");
            fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).expect("it runs");
            session.command(SHELL)
        },
    );
    let events = folder.join("events");
    wait_until("the applet running", || {
        fs::read_to_string(&events).is_ok_and(|events| !events.is_empty())
    });
    (dock, events)
}

#[test]
fn a_transparent_dock_s_line_is_dark_over_light_and_light_over_dark() {
    let dock = Dock::start_with(
        Dock::builder()
            .config::<groups::Dock>(|dock| dock.style = groups::EdgeStyle::Transparent)
            .config::<groups::Dock>(|dock| dock.applets = list(&["apps", "separator", "trash"])),
    );
    // Between the one pinned app and the trash, along the middle.
    let line = || {
        let image = dock.screenshot();
        let y = dock.dock_centre().1;
        (dock.width / 2 - 4..=dock.width / 2 + 4)
            .map(|x| image.pixel(x, y))
            .collect::<Vec<_>>()
    };
    wait_until("a dark line on the light wallpaper", || {
        line()
            .iter()
            .any(|pixel| pixel.iter().all(|&channel| channel < 0xD0 - 20))
    });
    (dock.session.config())
        .update::<groups::Wallpaper>(|wallpaper| "#000000".clone_into(&mut wallpaper.color))
        .expect("the wallpaper written");
    wait_until("a light line on the black wallpaper", || {
        line()
            .iter()
            .any(|pixel| pixel.iter().all(|&channel| channel > 30))
    });
}
