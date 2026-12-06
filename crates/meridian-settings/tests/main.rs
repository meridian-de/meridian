//! meridian-settings in a session of its own, placed in the top-left corner,
//! driven with the pointer and keys as a person would, with a window in a
//! titlebar of meridian's beside it.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::collections::BTreeMap;

use meridian_config::groups::{self, AppletValue};
use meridian_testing::{
    Access, Client, Fake, Paster, Role, Service, ServiceBuilder, Session, SessionBuilder,
    Tailscaled, View, Window, WindowId, wait_until,
};

const SETTINGS: &str = env!("CARGO_BIN_EXE_meridian-settings");
const APPLICATION: &str = "meridian-settings";

#[derive(Clone, Copy)]
enum Page {
    Appearance,
    Themes,
    Wifi,
    Network,
    Bluetooth,
    Displays,
    Sound,
    Notifications,
    Panel,
    ControlCenter,
    Dock,
    Search,
    Keyboard,
    Shortcuts,
    Mouse,
    Multitasking,
    Behaviour,
    WindowRules,
    Power,
    ScreenTime,
    DefaultApps,
    DateTime,
    Autostart,
    Streaming,
    Privacy,
    Passwords,
    Users,
    About,
}

impl Page {
    fn name(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Themes => "themes",
            Self::Wifi => "wifi",
            Self::Network => "network",
            Self::Bluetooth => "bluetooth",
            Self::Displays => "displays",
            Self::Sound => "sound",
            Self::Notifications => "notifications",
            Self::Panel => "panel",
            Self::ControlCenter => "control-center",
            Self::Dock => "dock",
            Self::Search => "search",
            Self::Keyboard => "keyboard",
            Self::Shortcuts => "shortcuts",
            Self::Mouse => "mouse",
            Self::Multitasking => "multitasking",
            Self::Behaviour => "behaviour",
            Self::WindowRules => "window-rules",
            Self::Power => "power",
            Self::ScreenTime => "screen-time",
            Self::DefaultApps => "default-apps",
            Self::DateTime => "date-time",
            Self::Autostart => "autostart",
            Self::Streaming => "streaming",
            Self::Privacy => "privacy",
            Self::Passwords => "passwords",
            Self::Users => "users",
            Self::About => "about",
        }
    }
}

// Titlebar buttons of meridian's own decorations: their row, and where the
// first sits from the window's edge, one after another.
const TITLEBAR: i32 = 40;
const FIRST_SLOT: i32 = 18 + 7;
const SLOT_STEP: i32 = 14 + 9;

struct Settings {
    session: Session,
    app: Client,
    window: WindowId,
    beside: WindowId,
    _beside: Window,
}

impl Settings {
    fn start(builder: SessionBuilder) -> Self {
        Self::prepared(builder, |_| {})
    }

    fn prepared(builder: SessionBuilder, prepare: impl FnOnce(&Session)) -> Self {
        let session = builder.accessible().start();
        prepare(&session);
        Self::launched(session, &[])
    }

    fn launched(session: Session, environment: &[(&str, String)]) -> Self {
        let compositor = session.compositor();
        let mut command = session.command(SETTINGS);
        command.env("XDG_DATA_DIRS", system_data(&session));
        command.envs(environment.iter().cloned());
        let app = session.client(command);
        let window = compositor.wait_window("org.meridian.Settings").id;
        compositor.move_window(window, 0, 0);
        let beside_window = Window::open_decorated(compositor, "beside");
        let beside = compositor.wait_window("beside").id;
        compositor.move_window(beside, 1100, 200);
        compositor.focus(window);
        compositor.settle();
        Self {
            session,
            app,
            window,
            beside,
            _beside: beside_window,
        }
    }

    fn standard() -> Self {
        Self::start(Session::builder().size(1600, 900))
    }

    fn tall(self, height: i32) -> Self {
        let compositor = self.session.compositor();
        let width = compositor.window(self.window).width;
        compositor.resize_window(self.window, width, height);
        compositor.settle();
        self
    }

    fn at(self, page: Page) -> Self {
        self.open(page);
        self
    }

    fn open(&self, page: Page) {
        let mut command = self.session.command(SETTINGS);
        command.arg(page.name());
        assert!(command.status().expect("meridian-settings runs").success());
        self.session.compositor().settle();
    }

    fn click(&self, x: i32, y: i32) {
        let compositor = self.session.compositor();
        compositor.click(x, y);
        compositor.settle();
    }

    #[track_caller]
    fn view(&self, within: &[(Role, &str)], role: Role, name: &str) -> View {
        let view = self.access().view_within(APPLICATION, within, role, name);
        let window = self.session.compositor().window(self.window);
        View {
            x: window.x + view.x,
            y: window.y + view.y,
            ..view
        }
    }

    #[track_caller]
    fn views(&self, within: &[(Role, &str)], role: Role, name: &str) -> Vec<View> {
        let window = self.session.compositor().window(self.window);
        (self.access().views_within(APPLICATION, within, role, name))
            .into_iter()
            .map(|view| View {
                x: window.x + view.x,
                y: window.y + view.y,
                ..view
            })
            .collect()
    }

    #[track_caller]
    fn place(&self, role: Role, name: &str) -> (i32, i32) {
        self.view(&[], role, name).middle()
    }

    #[track_caller]
    fn place_within(&self, within: &[(Role, &str)], role: Role, name: &str) -> (i32, i32) {
        self.view(within, role, name).middle()
    }

    #[track_caller]
    fn click_on(&self, role: Role, name: &str) {
        let (x, y) = self.place(role, name);
        self.click(x, y);
    }

    #[track_caller]
    fn click_within(&self, within: &[(Role, &str)], role: Role, name: &str) {
        let (x, y) = self.place_within(within, role, name);
        self.click(x, y);
    }

    fn access(&self) -> &Access {
        self.session.access()
    }

    fn click_to_open(&self, x: i32, y: i32) {
        let compositor = self.session.compositor();
        let before = compositor.screenshot();
        compositor.click(x, y);
        wait_until("something to open", || compositor.screenshot() != before);
        compositor.settle();
    }

    fn keys(&self, keysyms: &[&str]) {
        for keysym in keysyms {
            self.session.compositor().tap(keysym);
        }
        self.session.compositor().settle();
    }

    #[track_caller]
    fn choose(&self, name: &str, keys: &[&str]) {
        let (x, y) = self.place(Role::ComboBox, name);
        self.click_to_open(x, y);
        self.keys(keys);
        self.keys(&["Return"]);
    }

    fn open_applet_settings(&self, x: i32, y: i32) {
        self.click_to_open(x, y);
        let compositor = self.session.compositor();
        let before = compositor.screenshot();
        compositor.tap("Return");
        wait_until("the settings to open", || compositor.screenshot() != before);
        compositor.settle();
    }

    fn titlebar(&self) -> [u8; 3] {
        let compositor = self.session.compositor();
        let beside = compositor.window(self.beside);
        compositor
            .screenshot()
            .pixel(beside.x + beside.width / 2, beside.y + 8)
    }

    fn pixel(&self, x: i32, y: i32) -> [u8; 3] {
        self.session.compositor().screenshot().pixel(x, y)
    }

    fn wait_kept_icon(&self, xs: std::ops::Range<i32>, ys: std::ops::Range<i32>) {
        let red = |[r, g, b]: [u8; 3]| r > 200 && g < 60 && b < 60;
        wait_until("the kept icon", || {
            let image = self.session.compositor().screenshot();
            xs.clone()
                .flat_map(|x| ys.clone().map(move |y| (x, y)))
                .any(|(x, y)| red(image.pixel(x, y)))
        });
    }

    fn wait_still(&self) {
        const CARET: usize = 100;
        let compositor = self.session.compositor();
        let mut before = compositor.screenshot();
        wait_until("the screen to keep still", || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            let now = compositor.screenshot();
            let changed = (before.pixels.chunks(4))
                .zip(now.pixels.chunks(4))
                .filter(|(was, is)| was != is)
                .count();
            before = now;
            changed < CARET
        });
    }
}

fn along(view: &View, share: f64) -> (i32, i32) {
    let x = view.x + (f64::from(view.width) * share) as i32;
    (x, view.y + view.height / 2)
}

fn kept_app(session: &Session, id: &str) {
    let apps = session.directory().join("cache/meridian/apps");
    std::fs::create_dir_all(&apps).unwrap();
    let icon = apps.join(format!("{id}.png"));
    meridian_testing::Image {
        width: 64,
        height: 64,
        pixels: [0xE0, 0x20, 0x20, 0xFF].repeat(64 * 64),
    }
    .write_png(&icon)
    .unwrap();
    std::fs::write(
        apps.join(format!("{id}.ini")),
        format!("[App]\nName=Gone\nIcon={}\n", icon.display()),
    )
    .unwrap();
}

fn system_data(session: &Session) -> String {
    let folders = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|folders| !folders.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    let mut shown = vec![session.directory().join("share")];
    for (index, folder) in folders.split(':').enumerate() {
        let mirror = session.directory().join(format!("system-data-{index}"));
        std::fs::create_dir_all(&mirror).unwrap();
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.file_name() == "meridian" {
                let meridian = mirror.join("meridian");
                std::fs::create_dir_all(&meridian).unwrap();
                for entry in std::fs::read_dir(entry.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    if entry.file_name() != "wallpapers" {
                        let _ = std::os::unix::fs::symlink(
                            entry.path(),
                            meridian.join(entry.file_name()),
                        );
                    }
                }
            } else {
                let _ = std::os::unix::fs::symlink(entry.path(), mirror.join(entry.file_name()));
            }
        }
        shown.push(mirror);
    }
    std::env::join_paths(shown)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn brightness([red, green, blue]: [u8; 3]) -> u32 {
    u32::from(red) + u32::from(green) + u32::from(blue)
}

#[test]
fn opened_again_the_window_on_another_workspace_wants_attention() {
    let settings = Settings::standard();
    let compositor = settings.session.compositor();
    compositor.move_to_workspace(settings.window, 2);
    compositor.focus(settings.beside);
    compositor.settle();
    assert!(!compositor.window(settings.window).attention);
    settings.open(Page::Power);
    wait_until("the window to want attention", || {
        compositor.window(settings.window).attention
    });
}

#[test]
fn the_app_ends_once_the_compositor_is_gone() {
    let mut settings = Settings::standard();
    settings.session.compositor().quit();
    settings.app.wait();
}

fn dock_applets(settings: &Settings) -> Vec<(String, String)> {
    settings
        .session
        .config()
        .get::<meridian_config::groups::Dock>()
        .applets
}

fn panel(settings: &Settings) -> groups::Panel {
    settings.session.config().get()
}

fn fonts(settings: &Settings) -> groups::Fonts {
    settings.session.config().get()
}

fn themes(settings: &Settings) -> groups::Themes {
    settings.session.config().get()
}

fn borders(settings: &Settings) -> groups::WindowBorders {
    settings.session.config().get()
}

fn appearance(settings: &Settings) -> groups::Appearance {
    settings.session.config().get()
}

fn glass(settings: &Settings) -> groups::Glass {
    settings.session.config().get()
}

fn motion(settings: &Settings) -> groups::Motion {
    settings.session.config().get()
}

fn windows(settings: &Settings) -> groups::Windows {
    settings.session.config().get()
}

fn device(settings: &Settings) -> groups::DeviceSettings {
    settings.session.config().get()
}

fn performance(settings: &Settings) -> groups::Performance {
    settings.session.config().get()
}

fn toggles(settings: &Settings) -> groups::Toggles {
    settings.session.config().get()
}

fn privacy(settings: &Settings) -> groups::Privacy {
    settings.session.config().get()
}

fn power(settings: &Settings) -> groups::Power {
    settings.session.config().get()
}

fn screenshots(settings: &Settings) -> groups::Screenshots {
    settings.session.config().get()
}

fn change_screenshots(settings: &Settings, change: impl FnOnce(&mut groups::Screenshots)) {
    (settings.session.config().update(change)).expect("the screenshots' settings written");
}

fn displays(settings: &Settings) -> meridian_config::groups::Displays {
    settings.session.config().get()
}

#[test]
fn a_row_searched_for_opens_its_page_scrolled_to_it() {
    let settings = Settings::standard().at(Page::Sound);
    // Typed with nothing else taking it, the text opens the hidden search
    // field and goes into it.
    let compositor = settings.session.compositor();
    compositor.type_text("night light");
    compositor.settle();
    settings.click_on(Role::PageTab, "Night Light");
    // Brought up from the end of the page into the window.
    let switch = settings.view(&[], Role::ToggleButton, "Night Light");
    let window = compositor.window(settings.window);
    assert!(
        switch.y + switch.height <= window.y + window.height,
        "{switch:?} under the window's bottom"
    );
    settings.click(switch.middle().0, switch.middle().1);
    wait_until("the night light", || displays(&settings).night_light);
}

fn searching(settings: &Settings) -> bool {
    (settings.access().views(APPLICATION).iter())
        .any(|view| view.role == Role::Entry as u32 && view.name == "Search Settings")
}

#[test]
fn the_search_field_shows_on_ctrl_f_and_goes_on_escape() {
    let settings = Settings::standard();
    assert!(!searching(&settings));
    let compositor = settings.session.compositor();
    compositor.chord(&["Control_L", "f"]);
    wait_until("the search field", || searching(&settings));
    compositor.tap("Escape");
    wait_until("the search field gone", || !searching(&settings));
}

#[test]
fn the_page_list_pulled_down_past_its_top_shows_the_search_field() {
    let settings = Settings::standard();
    let compositor = settings.session.compositor();
    compositor.request(meridian_testing::Request::Fake(
        meridian_testing::Fake::Touchscreen(true),
    ));
    let (x, y) = settings.view(&[], Role::PageTab, "Displays").middle();
    compositor.touch_drag(&[((x, y), (x, y + 20))], false);
    compositor.settle();
    assert!(!searching(&settings), "shown by a short pull");
    compositor.touch_drag(&[((x, y), (x, y + 120))], false);
    wait_until("the search field", || searching(&settings));
}

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS: &str = "org.freedesktop.portal.Settings";
const PORTAL_SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.portal.Settings">
  <method name="ReadOne">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/>
  </method>
  <signal name="SettingChanged"><arg type="s"/><arg type="s"/><arg type="v"/></signal>
</interface></node>"#;

#[test]
fn the_window_s_buttons_are_those_the_settings_portal_tells_of() {
    use glib::prelude::*;

    // Where the close button sits at the end of the page's toolbar, after
    // the window menu's button, and the share of the window's color its
    // gray circle is drawn in, which the menu's dots are not.
    const CLOSE: (std::ops::Range<i32>, std::ops::Range<i32>) = (928..943, 19..34);
    const WM: &str = "org.gnome.desktop.wm.preferences";
    let mut portal = None;
    let settings = Settings::prepared(Session::builder().size(1600, 900), |session| {
        portal = Some(
            Service::builder(PORTAL)
                .object(PORTAL_PATH, PORTAL_SETTINGS_XML, |call| {
                    let asked = call.parameters.get::<(String, String)>().unwrap();
                    assert_eq!(asked, (WM.to_owned(), "button-layout".to_owned()));
                    Ok(Some(glib::Variant::tuple_from_iter([
                        glib::Variant::from_variant(&":".to_variant()),
                    ])))
                })
                .start(session.session_bus().address()),
        );
    });
    let portal = portal.unwrap();
    let close_shows = || {
        let shot = settings.session.compositor().screenshot();
        CLOSE
            .0
            .flat_map(|x| CLOSE.1.map(move |y| (x, y)))
            .filter(|&(x, y)| (600..690).contains(&brightness(shot.pixel(x, y))))
            .count()
            > 60
    };
    wait_until("the close button gone as the portal leaves it out", || {
        !close_shows()
    });
    portal.emit(
        PORTAL_PATH,
        PORTAL_SETTINGS,
        "SettingChanged",
        Some(&(WM, "button-layout", "appmenu:close".to_variant()).to_variant()),
    );
    wait_until("the close button", close_shows);
}

#[test]
fn text_is_set_as_large_as_the_session_scales_it() {
    let settings = Settings::standard();
    // The sidebar's titles, dark on its light background.
    let ink = || {
        let shot = settings.session.compositor().screenshot();
        (40..240)
            .flat_map(|x| (60..260).map(move |y| (x, y)))
            .filter(|&(x, y)| brightness(shot.pixel(x, y)) < 384)
            .count()
    };
    let before = ink();
    assert!(before > 100, "no titles in the sidebar");
    (settings.session.config())
        .update::<groups::Fonts>(|fonts| fonts.text_scaling = 1.5)
        .unwrap();
    wait_until("the titles larger", || ink() > before * 13 / 10);
}

mod appearance;

mod displays;

mod keyboard;

mod shortcuts;

mod mouse;

mod dock;

#[test]
fn a_fixed_number_of_workspaces() {
    let settings = Settings::standard();
    settings.open(Page::Multitasking);
    settings.click_on(Role::ToggleButton, "Dynamic Workspaces");
    let workspaces = || {
        settings
            .session
            .config()
            .get::<meridian_config::groups::Workspaces>()
    };
    wait_until("workspaces not to be dynamic", || !workspaces().dynamic);
    settings.click_on(Role::Button, "Increase");
    wait_until("five workspaces to be set", || workspaces().count == 5);
    wait_until("meridian to have five workspaces", || {
        settings.session.compositor().workspaces() == 5
    });
}

mod search;

mod behaviour;

mod window_rules;

mod sound;

#[test]
fn the_volume_step() {
    let settings = Settings::standard();
    settings.open(Page::Sound);
    settings.click_within(&[(Role::Panel, "Volume Keys")], Role::Button, "Increase");
    wait_until("a step of 6", || {
        (settings.session.config())
            .get::<meridian_config::groups::Sound>()
            .volume_step
            == 6
    });
}

#[test]
fn the_panel_style() {
    let settings = Settings::standard();
    settings.open(Page::Panel);
    settings.choose("Style", &["Home"]);
    wait_until("Bar", || {
        panel(&settings).style == groups::EdgeStyle::Scheme
    });
    settings.choose("Style", &["End"]);
    wait_until("Transparent", || {
        panel(&settings).style == groups::EdgeStyle::Transparent
    });
}

#[test]
fn the_panel_height() {
    let settings = Settings::standard().at(Page::Panel);
    let (x, y) = along(&settings.view(&[], Role::Slider, "Height"), 0.97);
    settings.click(x, y);
    wait_until("the tallest bar", || panel(&settings).height == 64);
}

#[test]
fn the_panel_width() {
    let settings = Settings::start(
        Session::builder()
            .size(1600, 900)
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::FloatingBar),
    )
    .at(Page::Panel);
    let (x, y) = along(&settings.view(&[], Role::Slider, "Width"), 0.03);
    settings.click(x, y);
    wait_until("the narrowest bar", || panel(&settings).width == 30);
}

#[test]
fn the_panel_width_is_hidden_for_transparent_style() {
    let settings = Settings::start(
        Session::builder()
            .size(1600, 900)
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Transparent),
    )
    .at(Page::Panel);
    settings.view(&[], Role::Slider, "Height");
    assert!(
        !settings
            .access()
            .views(APPLICATION)
            .iter()
            .any(|view| view.role == Role::Slider as u32 && view.name == "Width")
    );
}

mod panel_applets;

mod clock;

mod power;

mod notifications;

mod screen_time;

mod night_light;

mod default_apps;

mod date_time;

mod about;

mod autostart;

mod network;

mod mobile_network;

mod privacy;

mod passwords;

mod control_center;

mod users;

mod streaming;
