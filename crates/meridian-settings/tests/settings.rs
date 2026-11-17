//! meridian-settings in a session of its own, placed in the top-left corner,
//! driven with the pointer and keys as a person would, with a window in a
//! titlebar of meridian's beside it.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::collections::BTreeMap;

use meridian_config::groups::{self, AppletValue, DeviceType};
use meridian_testing::{
    Client, Fake, Paster, Service, ServiceBuilder, Session, SessionBuilder, Tailscaled, Window,
    WindowId, wait_until,
};

const SETTINGS: &str = env!("CARGO_BIN_EXE_meridian-settings");

// Where things sit in the settings window, from its top-left corner.
const ROW_X: i32 = 400;
const SWITCH_X: i32 = 840;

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
    Mobile,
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
            Self::Mobile => "mobile",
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
        let session = builder.start();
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

    fn pick(&self, row_y: i32, keys: &[&str]) {
        self.click_to_open(ROW_X, row_y);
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

    fn get(&self, schema: &str, key: &str) -> String {
        let mut command = self.session.command("gsettings");
        command.args(["get", schema, key]);
        let output = command.output().expect("gsettings runs");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn set(&self, schema: &str, key: &str, value: &str) {
        let mut command = self.session.command("gsettings");
        command.args(["set", schema, key, value]);
        assert!(command.status().expect("gsettings runs").success());
    }

    #[track_caller]
    fn wait_value(&self, schema: &str, key: &str, value: &str) {
        wait_until(&format!("{schema} {key} to be {value}"), || {
            self.get(schema, key) == value
        });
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
            if entry.file_name() != "gnome-background-properties" {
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
    // The sidebar's search field, and the first row found, under its page.
    const SEARCH_FIELD: (i32, i32) = (120, 64);
    const FIRST_ROW_FOUND: (i32, i32) = (120, 152);
    // Night Light's switch, its group brought up from the end of the page;
    // the page at its top has another switch there.
    const NIGHT_LIGHT_Y: i32 = 519;
    let settings = Settings::standard().at(Page::Sound);
    settings.click(SEARCH_FIELD.0, SEARCH_FIELD.1);
    let compositor = settings.session.compositor();
    compositor.type_text("night light");
    compositor.settle();
    settings.click(FIRST_ROW_FOUND.0, FIRST_ROW_FOUND.1);
    settings.click(SWITCH_X, NIGHT_LIGHT_Y);
    wait_until("the night light", || displays(&settings).night_light);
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

    // Where the close button sits at the end of the page's header bar.
    const CLOSE: (std::ops::Range<i32>, std::ops::Range<i32>) = (924..948, 11..35);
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
            .any(|(x, y)| brightness(shot.pixel(x, y)) < 600)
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

mod appearance {
    use super::*;

    const LIGHT_CARD: (i32, i32) = (456, 193);
    const DARK_CARD: (i32, i32) = (743, 193);
    // Where the dark card's outline is drawn when it is chosen.
    const DARK_OUTLINE: (i32, i32) = (607, 193);
    const SCHEDULE_SWITCH: (i32, i32) = (814, 343);
    const LATER_FROM: (i32, i32) = (728, 398);
    const ACCENT_Y: i32 = 429;
    const ACCENT_X: i32 = 348;
    const ACCENT_STEP: i32 = 30;
    // After the nine named accents.
    const WALLPAPER_ACCENT: i32 = ACCENT_X + 9 * ACCENT_STEP;
    // The first line of tiles, three across, Add Picture first, and in the
    // first wallpaper's tile its upper left and lower right, and the button
    // of a picture added; the second and third lines, and the button under
    // two lines that shows them all.
    const TILES_Y: i32 = 575;
    const TILE_X: [i32; 3] = [410, 599, 788];
    const UPPER_LEFT: (i32, i32) = (529, 530);
    const LOWER_RIGHT: (i32, i32) = (669, 620);
    const REMOVE_PICTURE: (i32, i32) = (665, 542);
    const SECOND_TILES_Y: i32 = 697;
    const THIRD_TILES_Y: i32 = 819;
    const SHOW_ALL: (i32, i32) = (598, 773);
    // On the toast a picture removed tells of.
    const UNDO: (i32, i32) = (530, 2105);
    // In a window of the usual size, Show All four steps of the wheel
    // down, and three more down, the Dark toggle of the header kept at the
    // top, and the pair's tile.
    const SCROLLED_SHOW_ALL: (i32, i32) = (602, 457);
    const PINNED_DARK: (i32, i32) = (848, 77);
    const SCROLLED_PAIR: (i32, i32) = (410, 270);
    const PICTURE_DIFFERS: (i32, i32) = (840, 669);
    // In the Background group's header while the switch is on.
    const DARK_PICTURE: (i32, i32) = (849, 495);
    const GLASS_SWITCH: (i32, i32) = (840, 898);
    const CLARITY_END: (i32, i32) = (849, 953);
    const TINT_SWITCH: (i32, i32) = (840, 1008);
    const TINT_END: (i32, i32) = (849, 1063);
    const SHELL_DARK_SWITCH: (i32, i32) = (840, 1118);
    const TITLEBAR_BUTTONS: i32 = 1235;
    const BUTTON_PLACEMENT: i32 = 1290;
    const ANIMATIONS_SWITCH: (i32, i32) = (839, 1464);
    const SPEED_END: (i32, i32) = (850, 1518);
    const MINIMIZE_EFFECT: i32 = 1573;
    // On the Themes and Fonts pages.
    const ICONS: i32 = 96;
    const GTK_3: i32 = 151;
    const FIRST_CURSOR: (i32, i32) = (410, 280);
    const CURSOR_DIFFERS: (i32, i32) = (840, 382);
    const CURSOR_SIZE: i32 = 437;
    const HINTING: i32 = 339;
    const ANTIALIASING: i32 = 394;
    const MORE_SCALING: (i32, i32) = (846, 449);
    const FONTS_IN_SIDEBAR: (i32, i32) = (80, 670);
    const INTERFACE_FONT: i32 = 96;
    const TALL_HEIGHT: i32 = 2150;

    const RED: [u8; 4] = [0xE0, 0x40, 0x40, 0xFF];
    const BLUE: [u8; 4] = [0x30, 0x30, 0xA0, 0xFF];
    const GREEN: [u8; 4] = [0x40, 0xA0, 0x40, 0xFF];
    const YELLOW: [u8; 4] = [0xE0, 0xC0, 0x30, 0xFF];
    const GREY: [u8; 4] = [0x80, 0x80, 0x80, 0xFF];

    fn builder() -> SessionBuilder {
        Session::builder()
            .size(1600, 2200)
            .config::<groups::Windows>(|windows| {
                "close,minimize,maximize:".clone_into(&mut windows.button_layout);
            })
    }

    fn settings() -> Settings {
        Settings::start(builder())
            .tall(TALL_HEIGHT)
            .at(Page::Appearance)
    }

    fn picture(path: &std::path::Path, color: [u8; 4]) -> String {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        meridian_testing::Image {
            width: 64,
            height: 40,
            pixels: color.repeat(64 * 40),
        }
        .write_png(path)
        .unwrap();
        format!("file://{}", path.display())
    }

    fn install_wallpapers(session: &Session) -> (String, String, String) {
        let pictures = session.directory().join("share/backgrounds");
        let (day, night, plain) = (
            picture(&pictures.join("day.png"), RED),
            picture(&pictures.join("night.png"), BLUE),
            picture(&pictures.join("plain.png"), GREEN),
        );
        let path = |uri: &str| uri.trim_start_matches("file://").to_owned();
        let list = session
            .directory()
            .join("share/gnome-background-properties/test.xml");
        std::fs::create_dir_all(list.parent().unwrap()).unwrap();
        std::fs::write(
            list,
            format!(
                "<wallpapers>\
                 <wallpaper><name>Pair</name><filename>{}</filename>\
                 <filename-dark>{}</filename-dark></wallpaper>\
                 <wallpaper><name>Plain</name><filename>{}</filename></wallpaper>\
                 </wallpapers>",
                path(&day),
                path(&night),
                path(&plain)
            ),
        )
        .unwrap();
        (day, night, plain)
    }

    fn close_to(pixel: [u8; 3], color: [u8; 4]) -> bool {
        pixel
            .iter()
            .zip(color)
            .all(|(&have, want)| have.abs_diff(want) <= 12)
    }

    fn pictures(session: &Session) -> (String, String) {
        let wallpaper = session.config().get::<groups::Wallpaper>();
        (wallpaper.picture, wallpaper.dark_picture)
    }

    fn wait_pictures(settings: &Settings, what: &str, set: impl Fn((String, String)) -> bool) {
        wait_until(what, || set(pictures(&settings.session)));
    }

    fn set_pictures(session: &Session, light: &str, dark: &str) {
        (session.config())
            .update::<groups::Wallpaper>(|wallpaper| {
                light.clone_into(&mut wallpaper.picture);
                dark.clone_into(&mut wallpaper.dark_picture);
            })
            .expect("the wallpaper written");
    }

    #[test]
    fn dark_style_reaches_the_titlebars() {
        let settings = settings();
        let before = settings.titlebar();
        settings.click(DARK_CARD.0, DARK_CARD.1);
        wait_until("the dark style", || {
            appearance(&settings).style == groups::Style::Dark
        });
        wait_until("the titlebar to darken", || {
            brightness(settings.titlebar()) < brightness(before)
        });
        settings.click(LIGHT_CARD.0, LIGHT_CARD.1);
        wait_until("the light style", || {
            appearance(&settings).style == groups::Style::Light
        });
    }

    #[test]
    fn a_change_made_elsewhere_shows() {
        let settings = settings();
        let before = settings.pixel(DARK_OUTLINE.0, DARK_OUTLINE.1);
        (settings.session.config())
            .update(|appearance: &mut groups::Appearance| appearance.style = groups::Style::Dark)
            .expect("the appearance written");
        wait_until("the dark card to be outlined", || {
            settings.pixel(DARK_OUTLINE.0, DARK_OUTLINE.1) != before
        });
    }

    #[test]
    fn the_dark_style_on_a_schedule() {
        let settings = settings();
        let collapsed = settings.pixel(LATER_FROM.0, LATER_FROM.1);
        settings.click(SCHEDULE_SWITCH.0, SCHEDULE_SWITCH.1);
        wait_until("the schedule on", || {
            appearance(&settings).dark_style_scheduled
        });
        wait_until("the schedule's times", || {
            settings.pixel(LATER_FROM.0, LATER_FROM.1) != collapsed
        });
        settings.click(LATER_FROM.0, LATER_FROM.1);
        wait_until("the schedule from 21:00", || {
            appearance(&settings).dark_style_from == 1260
        });
    }

    #[test]
    fn an_accent_color() {
        let settings = settings();
        settings.click(ACCENT_X + 7 * ACCENT_STEP, ACCENT_Y);
        wait_until("a purple accent", || {
            appearance(&settings).accent == groups::Accent::Purple
        });
    }

    #[test]
    fn the_accent_taken_from_the_wallpaper_and_given_back() {
        let settings = settings();
        settings.click(WALLPAPER_ACCENT, ACCENT_Y);
        wait_until("the wallpaper's accent", || {
            appearance(&settings).accent_from_wallpaper
        });
        settings.click(ACCENT_X + 2 * ACCENT_STEP, ACCENT_Y);
        wait_until("a green accent", || {
            let set = appearance(&settings);
            !set.accent_from_wallpaper && set.accent == groups::Accent::Green
        });
    }

    #[test]
    fn a_schedule_already_on_is_shut() {
        let settings = Settings::start(builder().config(|appearance: &mut groups::Appearance| {
            appearance.dark_style_scheduled = true;
        }))
        .tall(TALL_HEIGHT)
        .at(Page::Appearance);
        settings.click(ACCENT_X + 7 * ACCENT_STEP, ACCENT_Y);
        wait_until("a purple accent", || {
            appearance(&settings).accent == groups::Accent::Purple
        });
    }

    #[test]
    fn a_pair_of_pictures_is_chosen_from_its_tile() {
        let wallpapers = std::cell::OnceCell::new();
        let settings = Settings::prepared(builder(), |session| {
            let _ = wallpapers.set(install_wallpapers(session));
        })
        .tall(TALL_HEIGHT)
        .at(Page::Appearance);
        let (day, night, _) = wallpapers.get().unwrap();
        wait_until("the tile to show the pair", || {
            close_to(settings.pixel(UPPER_LEFT.0, UPPER_LEFT.1), RED)
                && close_to(settings.pixel(LOWER_RIGHT.0, LOWER_RIGHT.1), BLUE)
        });
        settings.click(TILE_X[1], TILES_Y);
        wait_pictures(&settings, "the pair set", |(light, dark)| {
            light == *day && dark == *night
        });
    }

    #[test]
    fn the_dark_style_gets_a_picture_of_its_own_until_the_switch_is_off() {
        let wallpapers = std::cell::OnceCell::new();
        let settings = Settings::prepared(builder(), |session| {
            let _ = wallpapers.set(install_wallpapers(session));
        })
        .tall(TALL_HEIGHT)
        .at(Page::Appearance);
        let (day, night, plain) = wallpapers.get().unwrap();
        wait_until("the tile to show the pair", || {
            close_to(settings.pixel(UPPER_LEFT.0, UPPER_LEFT.1), RED)
        });
        settings.click(TILE_X[1], TILES_Y);
        wait_pictures(&settings, "the pair set", |(light, _)| light == *day);
        settings.click(PICTURE_DIFFERS.0, PICTURE_DIFFERS.1);
        settings.click(DARK_PICTURE.0, DARK_PICTURE.1);
        settings.click(TILE_X[2], TILES_Y);
        wait_pictures(&settings, "a dark picture of its own", |(light, dark)| {
            light == *day && dark == *plain
        });
        // The light style is in use, and its picture is half of the pair.
        settings.click(PICTURE_DIFFERS.0, PICTURE_DIFFERS.1);
        wait_pictures(&settings, "the pair's night", |(_, dark)| dark == *night);
    }

    #[test]
    fn a_wallpaper_set_elsewhere_has_a_tile_while_it_is_set() {
        let wallpapers = std::cell::OnceCell::new();
        let settings = Settings::prepared(builder(), |session| {
            let _ = wallpapers.set(install_wallpapers(session));
        })
        .tall(TALL_HEIGHT)
        .at(Page::Appearance);
        let (_, _, plain) = wallpapers.get().unwrap();
        let other = picture(&settings.session.directory().join("other.png"), YELLOW);
        set_pictures(&settings.session, &other, "");
        wait_until("a tile of its own", || {
            close_to(settings.pixel(TILE_X[1], TILES_Y), YELLOW)
        });
        settings.click(TILE_X[0], SECOND_TILES_Y);
        wait_pictures(&settings, "the plain picture", |(light, _)| light == *plain);
        wait_until("its tile to go", || {
            close_to(settings.pixel(UPPER_LEFT.0, UPPER_LEFT.1), RED)
        });
    }

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const CHOOSER_XML: &str = r#"<node><interface name="org.freedesktop.portal.FileChooser">
  <method name="OpenFile">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
</interface></node>"#;

    fn with_chooser() -> (Settings, Service) {
        use glib::prelude::*;

        let mut portal = None;
        let settings = Settings::prepared(builder(), |session| {
            portal = Some(
                Service::builder(PORTAL)
                    .object(PORTAL_PATH, CHOOSER_XML, |call| {
                        let (_, _, options) = call
                            .parameters
                            .get::<(String, String, glib::VariantDict)>()
                            .unwrap();
                        let token: String = options.lookup("handle_token").unwrap().unwrap();
                        let sender = call.sender.as_deref().unwrap_or_default();
                        let request = format!(
                            "{PORTAL_PATH}/request/{}/{token}",
                            sender.trim_start_matches(':').replace('.', "_")
                        );
                        Ok(Some(
                            (glib::variant::ObjectPath::try_from(request).unwrap(),).to_variant(),
                        ))
                    })
                    .start(session.session_bus().address()),
            );
        })
        .tall(TALL_HEIGHT)
        .at(Page::Appearance);
        (settings, portal.unwrap())
    }

    fn choose(portal: &Service, paths: &[&std::path::Path]) {
        use glib::prelude::*;

        wait_until("the chooser asked", || {
            !portal.calls_to("OpenFile").is_empty()
        });
        let call = portal.calls_to("OpenFile").remove(0);
        let (parent, title, options) = call
            .parameters
            .get::<(String, String, glib::VariantDict)>()
            .unwrap();
        assert!(
            parent
                .strip_prefix("wayland:")
                .is_some_and(|handle| !handle.is_empty()),
            "over no window: {parent:?}"
        );
        assert_eq!(title, "Add Pictures");
        let multiple: bool = options.lookup("multiple").unwrap().unwrap();
        assert!(multiple);
        let token: String = options.lookup("handle_token").unwrap().unwrap();
        let sender = call.sender.unwrap();
        let request = format!(
            "{PORTAL_PATH}/request/{}/{token}",
            sender.trim_start_matches(':').replace('.', "_")
        );
        let uris: Vec<String> = paths
            .iter()
            .map(|path| format!("file://{}", path.display()))
            .collect();
        let results = glib::VariantDict::new(None);
        results.insert("uris", &uris);
        // To the caller alone, as the portal answers.
        portal
            .connection()
            .emit_signal(
                Some(&sender),
                &request,
                "org.freedesktop.portal.Request",
                "Response",
                Some(&glib::Variant::tuple_from_iter([
                    0u32.to_variant(),
                    results.end(),
                ])),
            )
            .unwrap();
        portal
            .connection()
            .flush_sync(gio::Cancellable::NONE)
            .unwrap();
    }

    #[test]
    fn a_picture_is_added() {
        let (settings, portal) = with_chooser();
        let chosen = settings.session.directory().join("holiday.png");
        picture(&chosen, YELLOW);
        settings.click(TILE_X[0], TILES_Y);
        choose(&portal, &[&chosen]);
        let copy = settings
            .session
            .directory()
            .join("data/backgrounds/holiday.png");
        let copied = format!("file://{}", copy.display());
        wait_pictures(&settings, "the copy set", |(light, _)| light == copied);
        assert!(copy.exists());
        wait_until("its tile", || {
            close_to(settings.pixel(TILE_X[1], TILES_Y), YELLOW)
        });
    }

    #[test]
    fn several_pictures_are_added_at_once() {
        let (settings, portal) = with_chooser();
        let folder = settings.session.directory().join("picks");
        let (first, second) = (folder.join("first.png"), folder.join("second.png"));
        picture(&first, YELLOW);
        picture(&second, GREEN);
        settings.click(TILE_X[0], TILES_Y);
        choose(&portal, &[&first, &second]);
        let added = settings.session.directory().join("data/backgrounds");
        let first = format!("file://{}", added.join("first.png").display());
        wait_pictures(&settings, "the first set", |(light, _)| light == first);
        assert!(added.join("second.png").exists());
        // The latest first.
        wait_until("their tiles", || {
            close_to(settings.pixel(TILE_X[1], TILES_Y), GREEN)
                && close_to(settings.pixel(TILE_X[2], TILES_Y), YELLOW)
        });
    }

    #[test]
    fn a_picture_is_set_from_the_command_line() {
        let settings = settings();
        let chosen = settings.session.directory().join("holiday.png");
        picture(&chosen, YELLOW);
        let mut command = settings.session.command(SETTINGS);
        command.args(["--set-wallpaper", &chosen.display().to_string()]);
        assert!(command.status().unwrap().success());
        let copy = format!(
            "file://{}",
            settings
                .session
                .directory()
                .join("data/backgrounds/holiday.png")
                .display()
        );
        wait_pictures(&settings, "the copy set", |(light, dark)| {
            light == copy && dark == copy
        });
        wait_until("its tile", || {
            close_to(settings.pixel(TILE_X[1], TILES_Y), YELLOW)
        });
    }

    #[test]
    fn a_picture_is_set_from_the_command_line_without_a_window() {
        let session = builder().start();
        let chosen = session.directory().join("holiday.png");
        picture(&chosen, YELLOW);
        let mut command = session.command(SETTINGS);
        command.env("XDG_DATA_DIRS", system_data(&session));
        command.args(["--set-wallpaper", &chosen.display().to_string()]);
        assert!(command.status().unwrap().success());
        assert_eq!(
            pictures(&session).0,
            format!(
                "file://{}",
                session
                    .directory()
                    .join("data/backgrounds/holiday.png")
                    .display()
            )
        );
        assert!(session.compositor().windows().is_empty());
        let mut missing = session.command(SETTINGS);
        missing.args(["--set-wallpaper", "/nonexistent/picture.png"]);
        assert!(!missing.status().unwrap().success());
    }

    #[test]
    fn a_picture_removed_is_brought_back_or_put_in_the_trash() {
        let added = std::cell::OnceCell::new();
        let settings = Settings::prepared(builder(), |session| {
            let path = session.directory().join("data/backgrounds/mine.png");
            let uri = picture(&path, YELLOW);
            set_pictures(session, &uri, &uri);
            let _ = added.set(path);
        })
        .tall(TALL_HEIGHT)
        .at(Page::Appearance);
        let path = added.get().unwrap();
        let mine = format!("file://{}", path.display());
        let tile = || close_to(settings.pixel(TILE_X[1], TILES_Y), YELLOW);
        wait_until("its tile", tile);
        settings.click(REMOVE_PICTURE.0, REMOVE_PICTURE.1);
        // The pictures the system sets take its place.
        wait_until("another picture set", || {
            pictures(&settings.session).0 != mine
        });
        wait_until("its tile to go", || !tile());
        assert!(path.exists(), "deleted while it can be brought back");
        settings.click(UNDO.0, UNDO.1);
        wait_pictures(&settings, "it set again", |(light, dark)| {
            light == mine && dark == mine
        });
        wait_until("its tile back", tile);
        settings.click(REMOVE_PICTURE.0, REMOVE_PICTURE.1);
        wait_until("its tile to go again", || !tile());
        // Leaving the page is the last chance to bring it back.
        settings.open(Page::Themes);
        let trashed = settings
            .session
            .directory()
            .join("data/Trash/files/mine.png");
        wait_until("it in the trash", || !path.exists() && trashed.exists());
    }

    #[test]
    fn two_lines_of_tiles_until_all_are_asked_for() {
        let wallpapers = std::cell::OnceCell::new();
        let settings = Settings::prepared(builder(), |session| {
            let _ = wallpapers.set(install_wallpapers(session));
            // Added, the latest first: gray, yellow, blue and red, and then
            // the pair, before the green one installed.
            let folder = session.directory().join("data/backgrounds");
            for (name, color) in [
                ("red", RED),
                ("blue", BLUE),
                ("yellow", YELLOW),
                ("grey", GREY),
            ] {
                picture(&folder.join(format!("{name}.png")), color);
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        })
        .tall(TALL_HEIGHT)
        .at(Page::Appearance);
        let (_, _, plain) = wallpapers.get().unwrap();
        let pair = (TILE_X[2] - 40, SECOND_TILES_Y);
        wait_until("the pair last of the two lines", || {
            close_to(settings.pixel(pair.0, pair.1), RED)
                && close_to(settings.pixel(TILE_X[1], TILES_Y), GREY)
        });
        // Set, the one left out takes the last place shown.
        set_pictures(&settings.session, plain, plain);
        wait_until("the picture set in sight", || {
            close_to(settings.pixel(TILE_X[2], SECOND_TILES_Y), GREEN)
        });
        settings.click(SHOW_ALL.0, SHOW_ALL.1);
        wait_until("every tile in its place", || {
            close_to(settings.pixel(pair.0, pair.1), RED)
                && close_to(settings.pixel(TILE_X[0], THIRD_TILES_Y), GREEN)
        });
    }

    #[test]
    fn the_background_header_stays_over_the_grid_scrolled() {
        let wallpapers = std::cell::OnceCell::new();
        let set = std::cell::OnceCell::new();
        let settings = Settings::prepared(builder(), |session| {
            let _ = wallpapers.set(install_wallpapers(session));
            let folder = session.directory().join("data/backgrounds");
            for (name, color) in [
                ("red", RED),
                ("blue", BLUE),
                ("yellow", YELLOW),
                ("grey", GREY),
            ] {
                picture(&folder.join(format!("{name}.png")), color);
            }
            // A picture of its own for each style, for the toggle to show.
            let elsewhere = session.directory().join("elsewhere");
            let day = picture(&elsewhere.join("day.png"), YELLOW);
            let night = picture(&elsewhere.join("night.png"), GREEN);
            set_pictures(session, &day, &night);
            let _ = set.set(day);
        })
        .at(Page::Appearance);
        let (_, night, _) = wallpapers.get().unwrap();
        let compositor = settings.session.compositor();
        let scroll = |steps| {
            compositor.move_pointer(600, 600);
            compositor.scroll(0.0, steps);
            compositor.settle();
        };
        scroll(4.0);
        settings.click(SCROLLED_SHOW_ALL.0, SCROLLED_SHOW_ALL.1);
        scroll(3.0);
        settings.click(PINNED_DARK.0, PINNED_DARK.1);
        settings.click(SCROLLED_PAIR.0, SCROLLED_PAIR.1);
        let day = set.get().unwrap();
        wait_pictures(&settings, "the pair's night", |(light, dark)| {
            light == *day && dark == *night
        });
    }

    #[test]
    fn a_night_picture_removed_leaves_the_day_s_for_both() {
        let pictures = std::cell::OnceCell::new();
        let settings = Settings::prepared(builder(), |session| {
            let folder = session.directory().join("data/backgrounds");
            let day = picture(&folder.join("day.png"), YELLOW);
            let night = picture(&folder.join("night.png"), GREEN);
            set_pictures(session, &day, &night);
            let _ = pictures.set(day);
        })
        .tall(TALL_HEIGHT)
        .at(Page::Appearance);
        // Each picture has its own tile, the day's first.
        wait_until("the night's tile", || {
            close_to(settings.pixel(TILE_X[1], TILES_Y), GREEN)
        });
        // Set elsewhere, the pictures differ, and the switch says so.
        let [red, _, blue] = settings.pixel(PICTURE_DIFFERS.0 - 12, PICTURE_DIFFERS.1);
        assert!(blue > 180 && red < 120, "the switch is off");
        settings.click(REMOVE_PICTURE.0, REMOVE_PICTURE.1);
        let day = pictures.get().unwrap();
        wait_pictures(&settings, "the day's for both", |(light, dark)| {
            light == *day && dark == *day
        });
    }

    #[test]
    fn pictures_set_elsewhere_with_none_listed_differ() {
        let settings = Settings::prepared(builder(), |session| {
            let folder = session.directory().join("elsewhere");
            let day = picture(&folder.join("day.png"), YELLOW);
            let night = picture(&folder.join("night.png"), GREEN);
            set_pictures(session, &day, &night);
        })
        .tall(TALL_HEIGHT)
        .at(Page::Appearance);
        wait_until("the switch on", || {
            let [red, _, blue] = settings.pixel(PICTURE_DIFFERS.0 - 12, PICTURE_DIFFERS.1);
            blue > 180 && red < 120
        });
    }

    #[test]
    fn glass_clear_and_tinted() {
        let settings = settings();
        settings.click(GLASS_SWITCH.0, GLASS_SWITCH.1);
        wait_until("glass", || glass(&settings).enabled);
        settings.click(CLARITY_END.0, CLARITY_END.1);
        wait_until("clear glass", || glass(&settings).clarity > 0.9);
        settings.click(TINT_SWITCH.0, TINT_SWITCH.1);
        wait_until("tinted glass", || glass(&settings).tint);
        settings.click(TINT_END.0, TINT_END.1);
        wait_until("strongly tinted glass", || {
            glass(&settings).tint_strength > 0.9
        });
    }

    #[test]
    fn a_shell_kept_dark() {
        let settings = settings();
        settings.click(SHELL_DARK_SWITCH.0, SHELL_DARK_SWITCH.1);
        wait_until("the shell kept dark", || appearance(&settings).shell_dark);
    }

    #[test]
    fn a_layout_set_elsewhere_is_kept_until_changed() {
        let settings = settings();
        assert_eq!(windows(&settings).button_layout, "close,minimize,maximize:");
        // Read as buttons on the left, which a new set of buttons keeps.
        settings.pick(TITLEBAR_BUTTONS, &["Home", "Down"]);
        wait_until("the new set", || {
            windows(&settings).button_layout == "close,minimize:appmenu"
        });
    }

    const BORDERS: i32 = 1345;
    const BORDERS_SWITCH: i32 = 812;
    const DEFAULT_COLORS: i32 = 1400;
    const WIDER: (i32, i32) = (848, 1453);
    const FOCUSED_END: (i32, i32) = (724, 1508);
    const FOCUSED_TURNED: (i32, i32) = (848, 1508);
    const PALETTE_RED: (i32, i32) = (480, 1064);

    #[test]
    fn no_window_borders() {
        let settings = settings();
        settings.click(BORDERS_SWITCH, BORDERS);
        wait_until("no borders", || !borders(&settings).enabled);
    }

    #[test]
    fn a_border_of_its_own_for_the_focused_window() {
        let settings = settings();
        settings.click(ROW_X, BORDERS);
        settings.click(SWITCH_X, DEFAULT_COLORS);
        wait_until("colours of its own", || !borders(&settings).default_colors);
        settings.click(WIDER.0, WIDER.1);
        wait_until("a wider border", || borders(&settings).width == 2);
        settings.click(FOCUSED_TURNED.0, FOCUSED_TURNED.1);
        wait_until("the gradient turned", || {
            borders(&settings).focused.angle == 60
        });
        settings.click(FOCUSED_END.0, FOCUSED_END.1);
        settings.click(PALETTE_RED.0, PALETTE_RED.1);
        wait_until("the end colour picked", || {
            let focused = borders(&settings).focused;
            focused.start == "#3584e4" && focused.end != "#9141ac"
        });
    }

    #[test]
    fn the_colours_wait_for_default_colours_to_be_off() {
        let settings = settings();
        settings.click(ROW_X, BORDERS);
        settings.session.compositor().settle();
        settings.click(FOCUSED_TURNED.0, FOCUSED_TURNED.1);
        settings.session.compositor().settle();
        assert_eq!(borders(&settings).focused.angle, 45);
    }

    #[test]
    fn animation_speed() {
        let settings = settings();
        settings.click(ANIMATIONS_SWITCH.0, ANIMATIONS_SWITCH.1);
        wait_until("animations", || motion(&settings).animations);
        settings.click(SPEED_END.0, SPEED_END.1);
        wait_until("animations to be faster", || motion(&settings).speed > 1.8);
    }

    #[test]
    fn minimize_effect() {
        let settings = settings();
        settings.click(ANIMATIONS_SWITCH.0, ANIMATIONS_SWITCH.1);
        wait_until("animations", || motion(&settings).animations);
        let effect = || motion(&settings).minimize_effect;
        settings.pick(MINIMIZE_EFFECT, &["End"]);
        wait_until("the magic lamp", || {
            effect() == groups::MinimizeEffect::MagicLamp
        });
        settings.pick(MINIMIZE_EFFECT, &["Home"]);
        wait_until("scaling", || effect() == groups::MinimizeEffect::Scale);
    }

    #[test]
    fn titlebar_buttons_are_drawn_where_asked() {
        let settings = settings();
        settings.pick(BUTTON_PLACEMENT, &["Home"]);
        wait_until("the buttons on the right", || {
            windows(&settings).button_layout == "appmenu:minimize,maximize,close"
        });
        settings.pick(TITLEBAR_BUTTONS, &["Home", "Down"]);
        wait_until("two buttons", || {
            windows(&settings).button_layout == "appmenu:minimize,close"
        });
        // Right to left: close, then minimize.
        let compositor = settings.session.compositor();
        let beside = compositor.window(settings.beside);
        let right = beside.x + beside.width - FIRST_SLOT;
        compositor.click(right - SLOT_STEP, beside.y + TITLEBAR / 2);
        wait_until("the window beside to minimize", || {
            compositor.window(settings.beside).minimized
        });
    }

    fn open_themes(settings: &Settings) {
        settings.open(Page::Themes);
        wait_until("the themes listed", || {
            let image = settings.session.compositor().screenshot();
            (325..365)
                .flat_map(|x| (88..104).map(move |y| (x, y)))
                .map(|(x, y)| brightness(image.pixel(x, y)))
                .min()
                .is_some_and(|darkest| darkest < 240)
        });
    }

    fn with_themes() -> Settings {
        let settings = Settings::prepared(builder(), |session| {
            let data = session.directory().join("data");
            let file = |path: &str, content: &str| {
                let path = data.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, content).unwrap();
            };
            file(
                "icons/zz-icons/index.theme",
                "[Icon Theme]\nName=Zz Icons\nDirectories=16x16/apps\n",
            );
            file(
                "icons/zz-cursor/index.theme",
                "[Icon Theme]\nName=Zz Cursor\n",
            );
            file("icons/zz-cursor/cursors/left_ptr", "");
            file("themes/Zz/gtk-3.0/gtk.css", "");
        })
        .tall(TALL_HEIGHT);
        open_themes(&settings);
        settings
    }

    fn pick_last_cursor(settings: &Settings) {
        settings.click(FIRST_CURSOR.0, FIRST_CURSOR.1);
        settings.keys(&["End", "Return"]);
    }

    #[test]
    fn themes_installed_are_offered() {
        let settings = with_themes();
        settings.pick(ICONS, &["End"]);
        wait_until("the icons picked", || themes(&settings).icons == "zz-icons");
        pick_last_cursor(&settings);
        wait_until("the cursor picked", || {
            themes(&settings).cursor == "zz-cursor"
        });
        settings.pick(GTK_3, &["End"]);
        wait_until("the GTK 3 theme picked", || themes(&settings).gtk == "Zz");
    }

    #[test]
    fn a_cursor_for_the_light_style_alone_until_the_switch_is_off() {
        let settings = with_themes();
        // The light style is in use, so its cursor is the one shown.
        settings.click(CURSOR_DIFFERS.0, CURSOR_DIFFERS.1);
        pick_last_cursor(&settings);
        let cursors = || {
            let themes = themes(&settings);
            (themes.cursor, themes.dark_cursor)
        };
        wait_until("a cursor for the light style", || {
            cursors() == ("zz-cursor".to_owned(), "Adwaita".to_owned())
        });
        // Off, the cursor of the style in use is the only one.
        settings.click(CURSOR_DIFFERS.0, CURSOR_DIFFERS.1);
        wait_until("one cursor", || {
            cursors() == ("zz-cursor".to_owned(), String::new())
        });
    }

    #[test]
    fn a_larger_cursor() {
        let settings = settings();
        open_themes(&settings);
        settings.pick(CURSOR_SIZE, &["End"]);
        wait_until("the largest cursor", || themes(&settings).cursor_size == 96);
    }

    #[test]
    fn how_text_is_drawn() {
        let settings = settings();
        settings.click(FONTS_IN_SIDEBAR.0, FONTS_IN_SIDEBAR.1);
        settings.pick(HINTING, &["End"]);
        wait_until("full hinting", || {
            fonts(&settings).hinting == groups::Hinting::Full
        });
        settings.pick(ANTIALIASING, &["End"]);
        wait_until("subpixel antialiasing", || {
            fonts(&settings).antialiasing == groups::Antialiasing::Subpixel
        });
        settings.click(MORE_SCALING.0, MORE_SCALING.1);
        wait_until("text a step larger", || {
            (fonts(&settings).text_scaling - 1.05).abs() < 1e-9
        });
    }

    fn search_fonts(settings: &Settings, search: &str) {
        settings.click(FONTS_IN_SIDEBAR.0, FONTS_IN_SIDEBAR.1);
        settings.click_to_open(ROW_X, INTERFACE_FONT);
        settings.session.compositor().type_text(search);
        settings.session.compositor().settle();
    }

    #[test]
    fn the_arrows_pick_a_font_and_return_chooses_it() {
        let settings = settings();
        search_fonts(&settings, "liberation");
        // Mono, Sans, Serif; the font in use is none of them.
        settings.keys(&["Down", "Down", "Down", "Up", "Return"]);
        wait_until("the font chosen", || {
            fonts(&settings).interface == "Liberation Sans 11"
        });
    }

    #[test]
    fn return_chooses_the_first_font_found() {
        let settings = settings();
        search_fonts(&settings, "liberation se");
        settings.keys(&["Return"]);
        wait_until("the font chosen", || {
            fonts(&settings).interface == "Liberation Serif 11"
        });
    }
}

mod displays {
    use super::*;

    const TALL_HEIGHT: i32 = 900;
    // Their arrangement, HEADLESS-2 on the left, whether they mirror and
    // which is primary, then a group each, the first for HEADLESS-1, and the
    // question whether to keep a change.
    const RIGHT_DISPLAY: (i32, i32) = (730, 226);
    const BELOW_LEFT_DISPLAY: (i32, i32) = (469, 371);
    const MIRROR: i32 = 377;
    const PRIMARY_DISPLAY: i32 = 431;
    const FIRST_DISPLAY: i32 = 549;
    // Mirrored there is nothing to drag.
    const MIRRORED: i32 = 137;
    // With one display on there is no arrangement.
    const FIRST_DISPLAY_ALONE: i32 = 136;
    const SCALE_ROW: i32 = 165;
    const ORIENTATION_ROW: i32 = 220;
    const KEEP: (i32, i32) = (563, 498);
    const REVERT: (i32, i32) = (395, 498);

    fn settings() -> Settings {
        let settings =
            Settings::start(Session::builder().size(1600, 900).outputs(2)).tall(TALL_HEIGHT);
        settings.open(Page::Displays);
        settings
    }

    impl Settings {
        fn layouts(&self) -> Vec<Vec<meridian_config::groups::KeptDisplay>> {
            displays(self).layouts
        }

        #[track_caller]
        fn wait_output(
            &self,
            name: &str,
            what: &str,
            check: impl Fn(&meridian_testing::OutputInfo) -> bool,
        ) {
            wait_until(&format!("{name} {what}"), || {
                check(&self.session.compositor().output(name))
            });
        }

        fn keep(&self) {
            self.click(KEEP.0, KEEP.1);
        }
    }

    #[test]
    fn a_scale_that_is_kept() {
        let settings = settings();
        settings.pick(FIRST_DISPLAY + SCALE_ROW, &["Down", "Down", "Down", "Down"]);
        settings.wait_output("HEADLESS-1", "at 200%", |output| {
            (output.scale, output.width, output.height) == (2.0, 800, 450)
        });
        settings.keep();
        let compositor = settings.session.compositor();
        assert!((compositor.output("HEADLESS-1").scale - 2.0).abs() < f64::EPSILON);
        // Still against the display it was beside.
        assert_eq!(compositor.output("HEADLESS-2").x, 800);
        // For the next time these displays are plugged in.
        let kept = meridian_config::groups::KeptDisplay {
            identity: meridian_config::groups::DisplayIdentity {
                connector: "HEADLESS-1".to_owned(),
                ..Default::default()
            },
            enabled: true,
            width: 1600,
            height: 900,
            refresh: 60000,
            x: 0,
            y: 0,
            transform: 0,
            scale: 2.0,
            primary: false,
            variable_refresh_rate: false,
            hdr: false,
        };
        wait_until("the scale to be kept", || {
            settings.layouts().concat().contains(&kept)
        });
    }

    #[test]
    fn an_orientation_that_is_reverted() {
        let settings = settings();
        settings.pick(FIRST_DISPLAY + ORIENTATION_ROW, &["Down"]);
        settings.wait_output("HEADLESS-1", "turned", |output| {
            (output.width, output.height) == (900, 1600)
        });
        settings.click(REVERT.0, REVERT.1);
        settings.wait_output("HEADLESS-1", "turned back", |output| {
            (output.width, output.height) == (1600, 900)
        });
        assert!(settings.layouts().is_empty());
    }

    #[test]
    fn mirroring_and_joining() {
        let settings = settings();
        settings.click(SWITCH_X, MIRROR);
        for name in ["HEADLESS-1", "HEADLESS-2"] {
            settings.wait_output(name, "at the origin", |output| {
                (output.x, output.y) == (0, 0)
            });
        }
        settings.keep();
        settings.click(SWITCH_X, MIRRORED);
        wait_until("the displays side by side", || {
            let mut xs: Vec<i32> = settings
                .session
                .compositor()
                .outputs()
                .iter()
                .map(|output| output.x)
                .collect();
            xs.sort_unstable();
            xs == [0, 1600]
        });
        settings.keep();
    }

    #[test]
    fn choosing_the_primary_display() {
        let settings = settings();
        // HEADLESS-1, the one after None.
        settings.pick(PRIMARY_DISPLAY, &["Down"]);
        settings.wait_output("HEADLESS-1", "primary", |output| output.primary);
    }

    #[test]
    fn dragging_a_display_below_the_other() {
        let settings = settings();
        // Let go a little off, to line up with the display it goes against.
        settings.session.compositor().drag(
            RIGHT_DISPLAY,
            (BELOW_LEFT_DISPLAY.0 + 10, BELOW_LEFT_DISPLAY.1 - 10),
        );
        settings.wait_output("HEADLESS-2", "below", |output| {
            (output.x, output.y) == (0, 900)
        });
        assert_eq!(settings.session.compositor().output("HEADLESS-1").x, 0);
        settings.keep();
    }

    #[test]
    fn brightness_of_each_display_and_of_all() {
        // One display, its group, then the brightness of all.
        const BRIGHTNESS_CONTROL: i32 = 412;
        const EXTERNAL: i32 = 530;
        const SAME: i32 = 585;
        const LOWEST_UP: (i32, i32) = (845, 640);
        let settings = Settings::start(Session::builder().size(1600, 900)).tall(TALL_HEIGHT);
        settings.open(Page::Displays);
        settings.click(SWITCH_X, BRIGHTNESS_CONTROL);
        wait_until("the brightness left alone", || {
            displays(&settings).brightness_off == ["HEADLESS-1"]
        });
        settings.click(SWITCH_X, BRIGHTNESS_CONTROL);
        wait_until("the brightness set again", || {
            displays(&settings).brightness_off.is_empty()
        });
        settings.click(SWITCH_X, EXTERNAL);
        wait_until("external displays left alone", || {
            !displays(&settings).external_brightness
        });
        settings.click(SWITCH_X, SAME);
        wait_until("the same brightness everywhere", || {
            displays(&settings).same_brightness
        });
        // Shown in percent, kept from 0 to 0.5.
        settings.click(LOWEST_UP.0, LOWEST_UP.1);
        wait_until("the lowest brightness raised", || {
            (displays(&settings).lowest_brightness - 0.05).abs() < 1e-9
        });
    }

    #[test]
    fn turning_a_display_off_and_on() {
        let settings = settings();
        settings.click(SWITCH_X, FIRST_DISPLAY);
        settings.wait_output("HEADLESS-1", "off", |output| output.width == 0);
        settings.keep();
        settings.click(SWITCH_X, FIRST_DISPLAY_ALONE);
        settings.wait_output("HEADLESS-1", "on again, on the right", |output| {
            (output.x, output.width, output.height) == (1600, 1600, 900)
        });
        settings.keep();
    }
}

mod keyboard {
    use super::*;

    // With two input sources: rows 55 px apart, the add row after them.
    const FIRST_SOURCE: i32 = 171;
    const SOURCE_STEP: i32 = 55;
    const MOVE_UP_X: i32 = 806;
    const REMOVE_X: i32 = 846;
    const REPEAT_SWITCH: (i32, i32) = (815, 390);
    const OPENS_SWITCH: (i32, i32) = (840, 508);
    const NUMBER_ROW_SWITCH: (i32, i32) = (840, 563);
    // With no input sources, in a window tall enough for the user's words:
    // the on-screen keyboard's switches for words, 55 px apart, and the
    // first word's button to take it out.
    const WORDS_HEIGHT: i32 = 1400;
    const GLIDE_SWITCH: (i32, i32) = (840, 567);
    const SWITCH_STEP: i32 = 55;
    const FORGET_FIRST_WORD: (i32, i32) = (846, 882);

    fn settings() -> Settings {
        let settings = Settings::start(Session::builder().size(1600, 900).config(
            |keyboard: &mut groups::Keyboard| {
                keyboard.layouts = vec!["us".to_owned(), "de".to_owned()];
            },
        ));
        settings.open(Page::Keyboard);
        settings
    }

    #[track_caller]
    fn wait_layouts(settings: &Settings, wanted: &[&str]) {
        wait_until(&format!("the layouts {wanted:?}"), || {
            keyboard(settings).layouts == wanted
        });
    }

    #[test]
    fn adding_a_layout() {
        let settings = settings();
        settings.click_to_open(ROW_X, FIRST_SOURCE + 2 * SOURCE_STEP);
        settings.session.compositor().type_text("Greek (simple)");
        settings.keys(&["Return"]);
        wait_layouts(&settings, &["us", "de", "gr+simple"]);
    }

    #[test]
    fn moving_a_layout_up_and_removing_one() {
        let settings = settings();
        settings.click(MOVE_UP_X, FIRST_SOURCE + SOURCE_STEP);
        wait_layouts(&settings, &["de", "us"]);
        settings.click(REMOVE_X, FIRST_SOURCE);
        wait_layouts(&settings, &["us"]);
    }

    #[test]
    fn key_repeat() {
        let settings = settings();
        settings.click(REPEAT_SWITCH.0, REPEAT_SWITCH.1);
        wait_until("key repeat off", || !keyboard(&settings).repeat);
    }

    #[test]
    fn the_on_screen_keyboard_s_number_row() {
        let settings = settings();
        settings.click(NUMBER_ROW_SWITCH.0, NUMBER_ROW_SWITCH.1);
        wait_until("the number row", || keyboard(&settings).number_row);
    }

    fn keyboard(settings: &Settings) -> meridian_config::groups::Keyboard {
        settings.session.config().get()
    }

    fn words_settings() -> Settings {
        Settings::start(
            Session::builder()
                .size(1600, WORDS_HEIGHT)
                .config::<meridian_config::groups::Keyboard>(|keyboard| {
                    keyboard.words = vec!["Meridian".to_owned(), "teh".to_owned()];
                }),
        )
        .tall(WORDS_HEIGHT)
        .at(Page::Keyboard)
    }

    #[test]
    fn the_on_screen_keyboard_s_glides_and_words_turned_off() {
        let settings = words_settings();
        let switches: [fn(&meridian_config::groups::Keyboard) -> bool; 4] = [
            |keyboard| keyboard.glide,
            |keyboard| keyboard.glide_trail,
            |keyboard| keyboard.completions,
            |keyboard| keyboard.autocorrect,
        ];
        for (index, on) in (0..).zip(switches) {
            settings.click(GLIDE_SWITCH.0, GLIDE_SWITCH.1 + index * SWITCH_STEP);
            wait_until("switched off", || !on(&keyboard(&settings)));
        }
    }

    #[test]
    fn one_of_the_user_s_words_taken_out() {
        let settings = words_settings();
        settings.click(FORGET_FIRST_WORD.0, FORGET_FIRST_WORD.1);
        wait_until("only teh", || keyboard(&settings).words == ["teh"]);
    }

    #[test]
    fn the_on_screen_keyboard_opening_by_itself() {
        let settings = settings();
        settings.click(OPENS_SWITCH.0, OPENS_SWITCH.1);
        wait_until("the keys opening only when asked", || {
            !keyboard(&settings).opens
        });
    }
}

mod shortcuts {
    use meridian_config::groups::{AppShortcut, CustomShortcut, Shortcuts};

    use super::*;

    const CLOSE_WINDOW: i32 = 137;
    const MINIMIZE_WINDOW: i32 = 411;
    const RESET_SHORTCUT: (i32, i32) = (479, 471);
    const REPLACE_SHORTCUT: (i32, i32) = (537, 471);
    // With the window made tall enough for the System group, below
    // Workspaces.
    const SYSTEM_HEIGHT: i32 = 2125;
    const OPEN_TERMINAL: i32 = 1975;
    const SYSTEM_REPLACE_SHORTCUT: (i32, i32) = (537, 1193);
    // Custom shortcuts, below the rest in a window taller still.
    const TALLER_HEIGHT: i32 = 3681;
    const ADD_CUSTOM: (i32, i32) = (859, 3486);
    const FIRST_CUSTOM: i32 = 3546;
    const SECOND_CUSTOM: i32 = 3601;
    const EDIT_CUSTOM_X: i32 = 805;
    const REMOVE_CUSTOM_X: i32 = 845;
    const TALLER_REPLACE_SHORTCUT: (i32, i32) = (537, 1973);
    // An app's shortcut, below the custom ones, none of which there are.
    const APPS_HEIGHT: i32 = 3855;
    const APP_SHORTCUT: i32 = 3627;
    const REMOVE_APP_X: i32 = 851;

    fn settings() -> Settings {
        let settings = Settings::standard();
        settings.open(Page::Shortcuts);
        settings
    }

    fn kept(settings: &Settings) -> Shortcuts {
        settings.session.config().get()
    }

    fn of(settings: &Settings, action: &str) -> Vec<String> {
        kept(settings).of(action)
    }

    #[track_caller]
    fn wait_action(settings: &Settings, action: &str, wanted: &[&str]) {
        wait_until(&format!("{action} on {wanted:?}"), || {
            of(settings, action) == wanted
        });
    }

    fn customs(listed: &[(&str, &str, &str)]) -> Vec<CustomShortcut> {
        listed
            .iter()
            .map(|&(name, command, accelerator)| CustomShortcut {
                name: name.to_owned(),
                command: command.to_owned(),
                accelerator: accelerator.to_owned(),
            })
            .collect()
    }

    #[track_caller]
    fn wait_custom(settings: &Settings, wanted: &[(&str, &str, &str)]) {
        let wanted = customs(wanted);
        wait_until(&format!("the custom shortcuts {wanted:?}"), || {
            kept(settings).custom == wanted
        });
    }

    fn mute(accelerator: &str) -> AppShortcut {
        AppShortcut {
            app_id: "org.example.Talk".to_owned(),
            id: "mute".to_owned(),
            description: "Mute".to_owned(),
            accelerator: accelerator.to_owned(),
        }
    }

    impl Settings {
        fn chord(&self, keysyms: &[&str]) {
            let compositor = self.session.compositor();
            compositor.chord(keysyms);
            compositor.settle();
        }
    }

    #[test]
    fn recording_a_shortcut() {
        let settings = settings();
        settings.click_to_open(ROW_X, CLOSE_WINDOW);
        settings.chord(&["Shift_L", "Super_L", "q"]);
        wait_action(&settings, "close", &["<Shift><Super>q"]);
    }

    #[test]
    fn a_shortcut_meridian_takes_is_recorded_and_moved_on_replace() {
        let settings = settings();
        settings.click_to_open(ROW_X, MINIMIZE_WINDOW);
        settings.chord(&["Alt_L", "F4"]);
        let windows = settings.session.compositor().windows();
        assert!(
            windows
                .iter()
                .any(|window| window.app_id == "org.meridian.Settings")
        );
        // Close Window has it, until Replace.
        assert_eq!(of(&settings, "minimize"), ["<Super>h"]);
        settings.click(REPLACE_SHORTCUT.0, REPLACE_SHORTCUT.1);
        wait_action(&settings, "minimize", &["<Alt>F4"]);
        assert!(of(&settings, "close").is_empty());
    }

    #[test]
    fn turning_a_shortcut_off_and_resetting_it() {
        let settings = settings();
        settings.click_to_open(ROW_X, MINIMIZE_WINDOW);
        settings.keys(&["BackSpace"]);
        wait_action(&settings, "minimize", &[]);
        // The dialog takes a moment to go.
        settings.session.compositor().settle();
        settings.click_to_open(ROW_X, MINIMIZE_WINDOW);
        settings.click(RESET_SHORTCUT.0, RESET_SHORTCUT.1);
        wait_action(&settings, "minimize", &["<Super>h"]);
        assert!(!kept(&settings).is_set("minimize"));
    }

    fn system() -> Settings {
        let settings =
            Settings::start(Session::builder().size(1600, SYSTEM_HEIGHT)).tall(SYSTEM_HEIGHT);
        settings.open(Page::Shortcuts);
        settings
    }

    #[test]
    fn recording_the_terminal_shortcut() {
        let settings = system();
        settings.click_to_open(ROW_X, OPEN_TERMINAL);
        settings.chord(&["Control_L", "Alt_L", "t"]);
        wait_action(&settings, "terminal", &["<Control><Alt>t"]);
    }

    #[test]
    fn recording_the_shortcut_that_takes_shortcuts_back() {
        let settings = system();
        settings.click_to_open(ROW_X, OPEN_TERMINAL);
        settings.chord(&["Super_L", "Escape"]);
        // Take Back Shortcuts has it, until Replace.
        settings.click(SYSTEM_REPLACE_SHORTCUT.0, SYSTEM_REPLACE_SHORTCUT.1);
        wait_action(&settings, "terminal", &["<Super>Escape"]);
        assert_eq!(of(&settings, "restore-shortcuts"), ["<Super>Insert"]);
    }

    fn custom() -> Settings {
        let settings = Settings::start(Session::builder().size(1600, TALLER_HEIGHT).config(
            |kept: &mut Shortcuts| {
                kept.custom = customs(&[
                    ("Files", "nautilus --new-window", "<Super>n"),
                    ("", "foot -e htop", ""),
                ]);
            },
        ))
        .tall(TALLER_HEIGHT);
        settings.open(Page::Shortcuts);
        settings
    }

    #[test]
    fn adding_a_custom_one() {
        let settings = custom();
        settings.click_to_open(ADD_CUSTOM.0, ADD_CUSTOM.1);
        let compositor = settings.session.compositor();
        compositor.type_text("Top");
        settings.keys(&["Tab"]);
        compositor.type_text("foot -e top");
        settings.keys(&["Return"]);
        wait_custom(
            &settings,
            &[
                ("Files", "nautilus --new-window", "<Super>n"),
                ("", "foot -e htop", ""),
                ("Top", "foot -e top", ""),
            ],
        );
        compositor.settle();
        // Its shortcut is asked for next.
        settings.chord(&["Super_L", "t"]);
        wait_custom(
            &settings,
            &[
                ("Files", "nautilus --new-window", "<Super>n"),
                ("", "foot -e htop", ""),
                ("Top", "foot -e top", "<Super>t"),
            ],
        );
    }

    #[test]
    fn a_custom_one_takes_a_shortcut_from_a_window_action_on_replace() {
        let settings = custom();
        settings.click_to_open(ROW_X, SECOND_CUSTOM);
        settings.chord(&["Super_L", "h"]);
        settings.click(TALLER_REPLACE_SHORTCUT.0, TALLER_REPLACE_SHORTCUT.1);
        wait_custom(
            &settings,
            &[
                ("Files", "nautilus --new-window", "<Super>n"),
                ("", "foot -e htop", "<Super>h"),
            ],
        );
        assert!(of(&settings, "minimize").is_empty());
    }

    #[test]
    fn a_window_action_takes_a_shortcut_from_a_custom_one_on_replace() {
        let settings = custom();
        settings.click_to_open(ROW_X, MINIMIZE_WINDOW);
        settings.chord(&["Super_L", "n"]);
        settings.click(TALLER_REPLACE_SHORTCUT.0, TALLER_REPLACE_SHORTCUT.1);
        wait_action(&settings, "minimize", &["<Super>n"]);
        assert_eq!(
            kept(&settings).custom,
            customs(&[
                ("Files", "nautilus --new-window", ""),
                ("", "foot -e htop", "")
            ])
        );
    }

    #[test]
    fn naming_a_custom_one_and_removing_another() {
        let settings = custom();
        settings.click_to_open(EDIT_CUSTOM_X, SECOND_CUSTOM);
        settings.session.compositor().type_text("Htop");
        settings.keys(&["Return"]);
        wait_custom(
            &settings,
            &[
                ("Files", "nautilus --new-window", "<Super>n"),
                ("Htop", "foot -e htop", ""),
            ],
        );
        settings.session.compositor().settle();
        settings.click(REMOVE_CUSTOM_X, FIRST_CUSTOM);
        wait_custom(&settings, &[("Htop", "foot -e htop", "")]);
    }

    fn apps() -> Settings {
        let settings = Settings::start(
            Session::builder()
                .size(1600, APPS_HEIGHT)
                .config(|kept: &mut Shortcuts| kept.apps = vec![mute("<Control><Alt>m")]),
        )
        .tall(APPS_HEIGHT);
        settings.open(Page::Shortcuts);
        settings
    }

    #[test]
    fn an_apps_shortcut_is_recorded() {
        let settings = apps();
        settings.click_to_open(ROW_X, APP_SHORTCUT);
        settings.chord(&["Control_L", "Alt_L", "j"]);
        wait_until("the app's shortcut moved", || {
            kept(&settings).apps == [mute("<Control><Alt>j")]
        });
    }

    #[test]
    fn an_apps_shortcut_removed_is_asked_for_again() {
        let settings = apps();
        settings.click(REMOVE_APP_X, APP_SHORTCUT);
        wait_until("the app's shortcut gone", || {
            kept(&settings).apps.is_empty()
        });
    }
}

mod mouse {
    use meridian_config::groups::{AccelProfile, Mouse, ScrollMethod};

    use super::*;

    const HIDE_WHILE_TYPING: i32 = 137;
    const HIDE_WHEN_STILL: i32 = 192;
    const PRIMARY_BUTTON: i32 = 310;
    const MOUSE_ACCELERATION: i32 = 420;
    const MOUSE_NATURAL: i32 = 475;
    const TOUCHPAD_SCROLLING: i32 = 868;

    fn settings() -> Settings {
        let settings = Settings::start(Session::builder().size(1600, 1100)).tall(1000);
        settings.open(Page::Mouse);
        settings
    }

    fn mouse(settings: &Settings) -> Mouse {
        settings.session.config().get()
    }

    #[test]
    fn the_primary_button() {
        let settings = settings();
        settings.pick(PRIMARY_BUTTON, &["Down", "Down"]);
        wait_until("the right button primary", || mouse(&settings).left_handed);
    }

    #[test]
    fn acceleration_and_natural_scrolling() {
        let settings = settings();
        settings.click(ROW_X, MOUSE_ACCELERATION);
        wait_until("the mouse's acceleration flat", || {
            mouse(&settings).accel_profile == AccelProfile::Flat
        });
        settings.click(ROW_X, MOUSE_NATURAL);
        wait_until("the mouse's natural scrolling on", || {
            mouse(&settings).natural_scroll
        });
    }

    #[test]
    fn when_the_pointer_hides() {
        let settings = settings();
        settings.click(ROW_X, HIDE_WHILE_TYPING);
        wait_until("the pointer hidden while typing", || {
            mouse(&settings).pointer_hides_while_typing
        });
        settings.pick(HIDE_WHEN_STILL, &["Home", "Down", "Down"]);
        wait_until("the pointer hidden after 3 seconds", || {
            mouse(&settings).pointer_hides_when_still == 3
        });
    }

    #[test]
    fn a_touchpad_scrolling_along_its_edge() {
        let settings = settings();
        settings.pick(TOUCHPAD_SCROLLING, &["Home", "Down"]);
        wait_until("the touchpad scrolling along its edge", || {
            mouse(&settings).touchpad_scrolling == ScrollMethod::Edge
        });
    }
}

mod dock {
    use meridian_config::groups;

    use super::*;

    const VISIBILITY: i32 = 357;
    const ICON_SIZE_END: (i32, i32) = (849, 427);
    const MAGNIFICATION_SIZE_END: (i32, i32) = (849, 537);
    const CURRENT_WORKSPACE_ONLY: (i32, i32) = (840, 593);
    const LIVE_PREVIEWS: (i32, i32) = (840, 648);
    // In a window 1400 high.
    const RESET_APPLETS: (i32, i32) = (805, 727);
    const ADD_APPLET: (i32, i32) = (860, 862);
    const SHOW_APPS_MENU: (i32, i32) = (803, 912);
    const REMOVE_SHOW_APPS: (i32, i32) = (845, 912);
    const APPS_MENU: (i32, i32) = (803, 967);
    const MINIMIZED_MENU: (i32, i32) = (803, 1077);
    const REMOVE_DRIVES: (i32, i32) = (845, 1242);
    // In a window 1700 high.
    const SHOW_DOWNLOADS: (i32, i32) = (840, 1488);
    const REMOVE_FOLDER: (i32, i32) = (845, 1543);
    // In the applet's settings, and in the list of applets to add.
    const SHOW_APPS_SQUARES: (i32, i32) = (528, 722);
    const HIDE_THEIR_APPS: (i32, i32) = (640, 722);
    const SHOW_RUNNING_APPS: (i32, i32) = (640, 722);
    const PICK_SEPARATOR: (i32, i32) = (480, 586);
    const PICK_DRIVES: (i32, i32) = (480, 806);

    fn dock(settings: &Settings) -> groups::Dock {
        settings.session.config().get()
    }

    fn center(items: &[&str]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|item| ("center".to_owned(), (*item).to_owned()))
            .collect()
    }

    fn placed(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|&(lane, item)| (lane.to_owned(), item.to_owned()))
            .collect()
    }

    fn settings() -> Settings {
        let settings = Settings::start(
            Session::builder()
                .size(1600, 900)
                .config::<groups::Dock>(|dock| dock.icon_size = 40)
                .config::<groups::Dock>(|dock| dock.magnification = true),
        );
        settings.open(Page::Dock);
        settings
    }

    fn applets() -> Settings {
        let settings = Settings::start(Session::builder().size(1600, 1500).config::<groups::Dock>(
            |dock| dock.folders = vec!["file:///home/someone/Projects".to_owned()],
        ))
        .tall(1400);
        settings.open(Page::Dock);
        settings
    }

    fn folders() -> Settings {
        let settings = Settings::start(Session::builder().size(1600, 1800).config::<groups::Dock>(
            |dock| dock.folders = vec!["file:///home/someone/Projects".to_owned()],
        ))
        .tall(1700);
        settings.open(Page::Dock);
        settings
    }

    #[test]
    fn the_dock_s_style_and_its_own_colour() {
        const STYLE: i32 = 247;
        const COLOR: (i32, i32) = (600, 317);
        const RED: (i32, i32) = (480, 332);
        let settings = Settings::standard().tall(850).at(Page::Dock);
        settings.pick(STYLE, &["Home", "Down"]);
        wait_until("style", || {
            dock(&settings).style == groups::EdgeStyle::Solid
        });
        settings.click_to_open(COLOR.0, COLOR.1);
        settings.click(RED.0, RED.1);
        wait_until("the dock's colour chosen", || {
            dock(&settings).solid_color != "#000000"
        });
        assert_eq!(panel(&settings).solid_color, "#000000");
    }

    #[test]
    fn the_dock_along_the_right_in_landscape() {
        const LANDSCAPE: i32 = 137;
        let settings = settings();
        settings.pick(LANDSCAPE, &["End"]);
        wait_until("edge-landscape", || {
            dock(&settings).edge_landscape == groups::DockEdge::Right
        });
        assert_eq!(dock(&settings).edge_portrait, groups::DockEdge::Bottom);
    }

    #[test]
    fn hiding_the_dock() {
        let settings = settings();
        settings.pick(VISIBILITY, &["End"]);
        wait_until("visibility", || {
            dock(&settings).visibility == groups::DockVisibility::Autohide
        });
    }

    #[test]
    fn hiding_the_dock_from_windows() {
        let settings = settings();
        settings.pick(VISIBILITY, &["End", "Up"]);
        wait_until("visibility", || {
            dock(&settings).visibility == groups::DockVisibility::Dodge
        });
    }

    /// A phone's dock keeps out of windows' way until set otherwise, and
    /// its row shows so: one down from there hides it always.
    #[test]
    fn a_phone_s_dock_dodges_windows_until_set() {
        // On a phone the window fills the display, its rows further right.
        const AUTO_HIDE_FILLING: (i32, i32) = (700, 400);
        let settings = Settings::start(
            Session::builder()
                .size(1600, 900)
                .config::<groups::Dock>(|dock| dock.icon_size = 40)
                .config::<groups::Dock>(|dock| dock.magnification = true)
                .device(DeviceType::Phone),
        );
        let compositor = settings.session.compositor();
        wait_until("the window filling the display", || {
            compositor.window(settings.window).maximized
        });
        compositor.settle();
        settings.open(Page::Dock);
        settings.click_to_open(AUTO_HIDE_FILLING.0, AUTO_HIDE_FILLING.1);
        settings.keys(&["Down", "Return"]);
        wait_until("visibility", || {
            dock(&settings).visibility == groups::DockVisibility::Autohide
        });
    }

    #[test]
    fn the_magnification_size() {
        let settings = settings();
        settings.click(MAGNIFICATION_SIZE_END.0, MAGNIFICATION_SIZE_END.1);
        wait_until("the icons to grow further", || {
            dock(&settings).magnification_scale > 2.3
        });
    }

    #[test]
    fn the_icon_size() {
        let settings = settings();
        assert_eq!(dock(&settings).icon_size, 40);
        settings.click(ICON_SIZE_END.0, ICON_SIZE_END.1);
        wait_until("the icons to grow larger", || {
            dock(&settings).icon_size > 110
        });
    }

    #[test]
    fn only_apps_on_the_workspace_shown() {
        let settings = settings();
        settings.click(CURRENT_WORKSPACE_ONLY.0, CURRENT_WORKSPACE_ONLY.1);
        wait_until("current-workspace-only", || {
            dock(&settings).current_workspace_only
        });
    }

    #[test]
    fn running_apps_left_off_the_dock() {
        let settings = applets();
        settings.open_applet_settings(APPS_MENU.0, APPS_MENU.1);
        settings.click(SHOW_RUNNING_APPS.0, SHOW_RUNNING_APPS.1);
        wait_until("show-running-apps", || !dock(&settings).show_running_apps);
    }

    #[test]
    fn minimized_apps_kept() {
        let settings = applets();
        settings.open_applet_settings(MINIMIZED_MENU.0, MINIMIZED_MENU.1);
        settings.click(HIDE_THEIR_APPS.0, HIDE_THEIR_APPS.1);
        wait_until("hide-minimized-apps", || {
            !dock(&settings).hide_minimized_apps
        });
    }

    #[test]
    fn minimized_windows_drawing_live() {
        let settings = settings();
        settings.click(LIVE_PREVIEWS.0, LIVE_PREVIEWS.1);
        wait_until("live-previews", || dock(&settings).live_previews);
    }

    #[test]
    fn show_apps_leaves_the_dock() {
        let settings = applets();
        settings.click(REMOVE_SHOW_APPS.0, REMOVE_SHOW_APPS.1);
        wait_until("applets", || {
            dock(&settings).applets
                == center(&[
                    "apps",
                    "separator",
                    "minimized",
                    "separator#2",
                    "folders",
                    "drives",
                    "trash",
                ])
        });
    }

    #[test]
    fn show_apps_takes_another_icon() {
        let settings = applets();
        settings.open_applet_settings(SHOW_APPS_MENU.0, SHOW_APPS_MENU.1);
        settings.click(SHOW_APPS_SQUARES.0, SHOW_APPS_SQUARES.1);
        wait_until("launcher-icon", || {
            dock(&settings).launcher_icon == "view-grid-symbolic"
        });
    }

    #[test]
    fn downloads_leave_the_dock() {
        let settings = folders();
        settings.click(SHOW_DOWNLOADS.0, SHOW_DOWNLOADS.1);
        wait_until("show-downloads", || !dock(&settings).show_downloads);
    }

    #[test]
    fn drives_leave_the_dock_and_come_back_last() {
        let settings = applets();
        settings.click(REMOVE_DRIVES.0, REMOVE_DRIVES.1);
        wait_until("applets", || {
            dock(&settings).applets
                == center(&[
                    "show-apps",
                    "apps",
                    "separator",
                    "minimized",
                    "separator#2",
                    "folders",
                    "trash",
                ])
        });
        settings.click_to_open(ADD_APPLET.0, ADD_APPLET.1);
        settings.click(PICK_DRIVES.0, PICK_DRIVES.1);
        wait_until("applets", || {
            dock(&settings).applets
                == center(&[
                    "show-apps",
                    "apps",
                    "separator",
                    "minimized",
                    "separator#2",
                    "folders",
                    "trash",
                    "drives",
                ])
        });
    }

    #[test]
    fn another_separator_goes_last() {
        let settings = applets();
        settings.click_to_open(ADD_APPLET.0, ADD_APPLET.1);
        settings.click(PICK_SEPARATOR.0, PICK_SEPARATOR.1);
        wait_until("applets", || {
            dock(&settings).applets
                == center(&[
                    "show-apps",
                    "apps",
                    "separator",
                    "minimized",
                    "separator#2",
                    "folders",
                    "drives",
                    "trash",
                    "separator#3",
                ])
        });
    }

    #[test]
    fn the_applets_reset_to_their_defaults() {
        const RESET: (i32, i32) = (563, 750);
        let settings = applets();
        settings.click(REMOVE_DRIVES.0, REMOVE_DRIVES.1);
        settings.click(REMOVE_SHOW_APPS.0, REMOVE_SHOW_APPS.1);
        wait_until("applets", || {
            dock(&settings).applets
                == center(&[
                    "apps",
                    "separator",
                    "minimized",
                    "separator#2",
                    "folders",
                    "trash",
                ])
        });
        settings.click_to_open(RESET_APPLETS.0, RESET_APPLETS.1);
        settings.click(RESET.0, RESET.1);
        wait_until("applets", || {
            dock(&settings).applets == groups::Dock::default().applets
        });
    }

    #[test]
    fn dragging_the_trash_first() {
        const TRASH_HANDLE: (i32, i32) = (343, 1297);
        const ABOVE_FOLDERS: (i32, i32) = (343, 1162);
        let settings = applets();
        settings
            .session
            .compositor()
            .drag(TRASH_HANDLE, ABOVE_FOLDERS);
        wait_until("applets", || {
            dock(&settings).applets
                == center(&[
                    "show-apps",
                    "apps",
                    "separator",
                    "minimized",
                    "separator#2",
                    "trash",
                    "folders",
                    "drives",
                ])
        });
    }

    #[test]
    fn the_trash_goes_to_the_end_of_a_dock_along_its_whole_edge() {
        const WHOLE_EDGE: (i32, i32) = (840, 317);
        const TRASH_MENU: (i32, i32) = (799, 1297);
        const MOVE_TO_END: (i32, i32) = (790, 1246);
        let settings = applets();
        settings.click(WHOLE_EDGE.0, WHOLE_EDGE.1);
        wait_until("whole-edge", || dock(&settings).whole_edge);
        settings.click_to_open(TRASH_MENU.0, TRASH_MENU.1);
        settings.click(MOVE_TO_END.0, MOVE_TO_END.1);
        wait_until("applets", || {
            dock(&settings).applets
                == placed(&[
                    ("center", "show-apps"),
                    ("center", "apps"),
                    ("center", "separator"),
                    ("center", "minimized"),
                    ("center", "separator#2"),
                    ("center", "folders"),
                    ("center", "drives"),
                    ("end", "trash"),
                ])
        });
    }

    #[test]
    fn a_folder_is_listed_and_taken_off() {
        let settings = folders();
        settings.click(REMOVE_FOLDER.0, REMOVE_FOLDER.1);
        wait_until("the folder taken off", || {
            dock(&settings).folders.is_empty()
        });
    }
}

#[test]
fn a_fixed_number_of_workspaces() {
    const DYNAMIC_SWITCH: (i32, i32) = (840, 137);
    const MORE_WORKSPACES: (i32, i32) = (845, 191);
    let settings = Settings::standard();
    settings.open(Page::Multitasking);
    settings.click(DYNAMIC_SWITCH.0, DYNAMIC_SWITCH.1);
    let workspaces = || {
        settings
            .session
            .config()
            .get::<meridian_config::groups::Workspaces>()
    };
    wait_until("workspaces not to be dynamic", || !workspaces().dynamic);
    settings.click(MORE_WORKSPACES.0, MORE_WORKSPACES.1);
    wait_until("five workspaces to be set", || workspaces().count == 5);
    wait_until("meridian to have five workspaces", || {
        settings.session.compositor().workspaces() == 5
    });
}

mod search {
    use super::*;

    #[test]
    fn search_finding_only_apps() {
        let settings = Settings::standard();
        settings.open(Page::Search);
        let finds = || {
            settings
                .session
                .config()
                .get::<meridian_config::groups::Search>()
        };
        settings.click(840, 153);
        wait_until("sums not found", || !finds().sums);
        settings.click(840, 208);
        wait_until("windows not found", || !finds().open_windows);
        settings.click(840, 263);
        wait_until("settings not found", || !finds().settings_pages);
    }
}

mod behaviour {
    use super::*;

    fn settings() -> Settings {
        let settings = Settings::standard();
        settings.open(Page::Behaviour);
        settings
    }

    #[test]
    fn windows_cascaded_as_they_open() {
        let settings = settings();
        settings.click(SWITCH_X, 137);
        wait_until("cascade-windows on", || windows(&settings).cascade_windows);
    }

    #[test]
    fn resizing_with_the_middle_button() {
        let settings = settings();
        settings.click(SWITCH_X, 192);
        wait_until("resize-with-right-button off", || {
            !windows(&settings).resize_with_right_button
        });
    }

    #[test]
    fn no_tiling_at_the_edges() {
        let settings = settings();
        settings.click(SWITCH_X, 247);
        wait_until("edge-tiling off", || !windows(&settings).edge_tiling);
    }

    const GAPS: i32 = 302;
    const GAPS_SWITCH: i32 = 814;

    #[test]
    fn no_gaps_between_windows() {
        let settings = settings();
        settings.click(GAPS_SWITCH, GAPS);
        wait_until("window-gaps off", || !windows(&settings).window_gaps);
    }

    #[test]
    fn more_room_between_and_around_windows() {
        const MORE_BETWEEN: (i32, i32) = (846, 357);
        const MORE_AROUND: (i32, i32) = (846, 412);
        let settings = settings();
        settings.click(ROW_X, GAPS);
        settings.click(MORE_BETWEEN.0, MORE_BETWEEN.1);
        wait_until("9 pixels", || windows(&settings).tile_gap_inner == 9);
        settings.click(MORE_AROUND.0, MORE_AROUND.1);
        wait_until("9 pixels", || windows(&settings).tile_gap_outer == 9);
    }

    #[test]
    fn windows_opened_in_the_terminal_s_place() {
        let settings = settings();
        settings.click(SWITCH_X, 412);
        wait_until("swallow-terminals on", || {
            windows(&settings).swallow_terminals
        });
    }

    #[test]
    fn no_snap_layouts() {
        let settings = settings();
        settings.click(SWITCH_X, 357);
        wait_until("snap-layouts off", || !windows(&settings).snap_layouts);
    }

    #[test]
    fn no_hot_corner() {
        let settings = settings();
        settings.click(SWITCH_X, 530);
        wait_until("hot-corner off", || !windows(&settings).hot_corner);
    }

    #[test]
    fn the_top_bar_hidden_in_the_overview() {
        let settings = Settings::standard().tall(1025);
        settings.open(Page::Behaviour);
        settings.click(SWITCH_X, 585);
        wait_until("overview-hides-top-bar on", || {
            windows(&settings).overview_hides_top_bar
        });
    }

    #[test]
    fn the_dock_hidden_in_the_overview() {
        let settings = Settings::standard().tall(1025);
        settings.open(Page::Behaviour);
        settings.click(SWITCH_X, 640);
        wait_until("overview-hides-dock on", || {
            windows(&settings).overview_hides_dock
        });
    }

    #[test]
    fn one_finger_from_the_bottom_for_three() {
        let settings = Settings::standard().tall(1025);
        settings.open(Page::Behaviour);
        settings.click(SWITCH_X, 695);
        wait_until("bottom-edge-gestures on", || {
            device(&settings).bottom_edge_gestures
        });
    }

    #[test]
    fn frame_rates_shown() {
        let settings = Settings::start(Session::builder().size(1600, 1300)).tall(1260);
        settings.open(Page::Behaviour);
        settings.click(SWITCH_X, 1159);
        wait_until("the overlay on", || performance(&settings).overlay);
    }

    /// Where the CPU row is, below the frame rates, and the VRAM row below
    /// it.
    const CPU: i32 = 1214;
    const VRAM: i32 = 1269;

    fn wait_priority_rows(settings: &Settings) {
        const ON: [u8; 3] = [0x35, 0x84, 0xE4];
        wait_until("the CPU and VRAM rows", || {
            settings.pixel(SWITCH_X - 12, CPU) == ON
        });
    }

    #[test]
    fn cpu_not_prioritized_for_the_focused_app() {
        let settings = Settings::start(Session::builder().size(1600, 1400).cgroups()).tall(1370);
        settings.open(Page::Behaviour);
        wait_priority_rows(&settings);
        settings.click(SWITCH_X, CPU);
        wait_until("CPU priority off", || {
            !performance(&settings).cpu_for_focused_app
        });
    }

    #[test]
    fn vram_not_prioritized_for_the_focused_app() {
        let settings = Settings::start(Session::builder().size(1600, 1400).cgroups()).tall(1370);
        settings.open(Page::Behaviour);
        wait_priority_rows(&settings);
        settings.click(SWITCH_X, VRAM);
        wait_until("VRAM priority off", || {
            !performance(&settings).vram_for_focused_app
        });
    }

    #[test]
    fn no_priority_rows_where_the_system_does_not_support_them() {
        let settings = Settings::start(Session::builder().size(1600, 1400)).tall(1370);
        settings.open(Page::Behaviour);
        settings.session.compositor().settle();
        settings.click(SWITCH_X, CPU);
        settings.click(SWITCH_X, VRAM);
        settings.session.compositor().settle();
        assert_eq!(performance(&settings), groups::Performance::default());
    }

    #[test]
    fn num_lock_off_at_start() {
        const NUM_LOCK: i32 = 1277;
        let settings = Settings::start(Session::builder().size(1600, 1500)).tall(1430);
        settings.open(Page::Behaviour);
        settings.click(SWITCH_X, NUM_LOCK);
        wait_until("num-lock-at-start off", || {
            !device(&settings).num_lock_at_start
        });
    }

    #[test]
    fn screenshots_back_in_the_pictures() {
        const RESET_FOLDER: (i32, i32) = (846, 813);
        let settings = Settings::standard().tall(1025);
        settings.open(Page::Behaviour);
        change_screenshots(&settings, |screenshots| {
            "/tmp/shots".clone_into(&mut screenshots.folder);
        });
        settings.session.compositor().settle();
        settings.click(RESET_FOLDER.0, RESET_FOLDER.1);
        wait_until("the Pictures folder", || {
            screenshots(&settings).folder.is_empty()
        });
    }

    #[test]
    fn screenshots_squeezed_small() {
        const COMPRESSION: i32 = 868;
        let settings = Settings::standard().tall(1025);
        settings.open(Page::Behaviour);
        settings.pick(COMPRESSION, &["Down", "Down"]);
        wait_until("small files", || {
            screenshots(&settings).compression == groups::Compression::Small
        });
    }

    fn recordings() -> Settings {
        let settings = Settings::start(Session::builder().size(1600, 1200)).tall(1170);
        settings.open(Page::Behaviour);
        settings
    }

    #[test]
    fn recordings_back_in_the_videos() {
        const RESET_FOLDER: (i32, i32) = (846, 986);
        let settings = recordings();
        change_screenshots(&settings, |screenshots| {
            "/tmp/recordings".clone_into(&mut screenshots.recording_folder);
        });
        settings.session.compositor().settle();
        settings.click(RESET_FOLDER.0, RESET_FOLDER.1);
        wait_until("the Videos folder", || {
            screenshots(&settings).recording_folder.is_empty()
        });
    }

    #[test]
    fn recordings_of_high_quality() {
        const QUALITY: i32 = 1041;
        let settings = recordings();
        settings.pick(QUALITY, &["Down", "Down"]);
        wait_until("high quality", || {
            screenshots(&settings).recording_quality == groups::RecordingQuality::High
        });
    }
}

mod window_rules {
    use meridian_config::groups;

    use super::*;

    const ADD: (i32, i32) = (859, 91);
    const FIRST_RULE: (i32, i32) = (500, 153);
    const REMOVE_FIRST: (i32, i32) = (845, 153);
    // In the rule's dialog.
    const SAVE: (i32, i32) = (673, 42);
    // In the rule's dialog, with the window 900 tall.
    const SAVE_LOWER: (i32, i32) = (673, 67);
    const NEXT_WORKSPACE: (i32, i32) = (663, 401);
    const ABOVE: (i32, i32) = (658, 683);

    fn with_a_rule() -> Settings {
        let settings = Settings::start(chat_rule(Session::builder().size(1600, 900)));
        settings.open(Page::WindowRules);
        settings
    }

    fn chat_rule(session: SessionBuilder) -> SessionBuilder {
        session.config::<groups::WindowRules>(|kept| {
            kept.rules = vec![groups::WindowRule {
                app_id: "org.example.Chat".to_owned(),
                workspace: Some(2),
                ..groups::WindowRule::default()
            }];
        })
    }

    #[track_caller]
    fn wait_rules(settings: &Settings, what: &str, shows: impl Fn(&[groups::WindowRule]) -> bool) {
        wait_until(what, || {
            shows(&settings.session.config().get::<groups::WindowRules>().rules)
        });
    }

    fn rule(app_id: &str) -> groups::WindowRule {
        groups::WindowRule {
            app_id: app_id.to_owned(),
            ..groups::WindowRule::default()
        }
    }

    #[test]
    fn a_rule_takes_the_app_of_a_window_picked() {
        const PICK: (i32, i32) = (664, 148);
        // Listed by title: beside, then Settings itself.
        const BESIDE: (i32, i32) = (600, 215);
        let settings = with_a_rule();
        settings.click_to_open(ADD.0, ADD.1);
        settings.click_to_open(PICK.0, PICK.1);
        settings.click(BESIDE.0, BESIDE.1);
        settings.click(SAVE.0, SAVE.1);
        wait_rules(&settings, "a rule for the window beside", |rules| {
            rules.iter().any(|rule| rule.app_id == "beside")
        });
    }

    #[test]
    fn adding_a_rule() {
        let settings = with_a_rule().tall(900);
        settings.click_to_open(ADD.0, ADD.1);
        settings.session.compositor().type_text("org.example.Notes");
        settings.click(NEXT_WORKSPACE.0, NEXT_WORKSPACE.1);
        settings.click(NEXT_WORKSPACE.0, NEXT_WORKSPACE.1);
        settings.click(NEXT_WORKSPACE.0, NEXT_WORKSPACE.1);
        settings.click(ABOVE.0, ABOVE.1);
        settings.click(SAVE_LOWER.0, SAVE_LOWER.1);
        wait_rules(&settings, "the rule added after the first", |rules| {
            rules.get(1)
                == Some(&groups::WindowRule {
                    workspace: Some(3),
                    above: true,
                    ..rule("org.example.Notes")
                })
        });
    }

    #[test]
    fn a_rule_for_the_windows_an_app_tags() {
        const TAG: (i32, i32) = (480, 283);
        let settings = with_a_rule().tall(900);
        settings.click_to_open(ADD.0, ADD.1);
        settings.session.compositor().type_text("org.example.Mail");
        settings.click(TAG.0, TAG.1);
        settings.session.compositor().type_text("composer");
        settings.click(ABOVE.0, ABOVE.1);
        settings.click(SAVE_LOWER.0, SAVE_LOWER.1);
        wait_rules(&settings, "a rule for the composer", |rules| {
            rules.get(1)
                == Some(&groups::WindowRule {
                    tag: "composer".to_owned(),
                    above: true,
                    ..rule("org.example.Mail")
                })
        });
    }

    #[test]
    fn editing_a_rule() {
        let settings = with_a_rule().tall(900);
        settings.click_to_open(FIRST_RULE.0, FIRST_RULE.1);
        settings.click(ABOVE.0, ABOVE.1);
        settings.click(SAVE_LOWER.0, SAVE_LOWER.1);
        wait_rules(&settings, "the rule kept above too", |rules| {
            rules
                == [groups::WindowRule {
                    workspace: Some(2),
                    above: true,
                    ..rule("org.example.Chat")
                }]
        });
    }

    #[test]
    fn a_rule_hides_an_app_from_screen_captures() {
        // With the whole dialog shown, in a window taller still.
        const HIDDEN: (i32, i32) = (658, 1121);
        const SAVE_TALL: (i32, i32) = (671, 150);
        let settings = Settings::start(chat_rule(Session::builder().size(1600, 1200)));
        settings.open(Page::WindowRules);
        let settings = settings.tall(1300);
        settings.click_to_open(FIRST_RULE.0, FIRST_RULE.1);
        settings.click(HIDDEN.0, HIDDEN.1);
        settings.click(SAVE_TALL.0, SAVE_TALL.1);
        wait_rules(&settings, "the rule hiding the app", |rules| {
            rules
                == [groups::WindowRule {
                    workspace: Some(2),
                    hidden_from_captures: true,
                    ..rule("org.example.Chat")
                }]
        });
    }

    #[test]
    fn removing_a_rule() {
        let settings = with_a_rule();
        settings.click(REMOVE_FIRST.0, REMOVE_FIRST.1);
        wait_rules(&settings, "the rule removed", <[_]>::is_empty);
    }

    #[test]
    fn named_on_the_command_line_the_page_opens() {
        let settings = Settings::start(chat_rule(Session::builder().size(1600, 900)));
        let mut again = settings.session.command(SETTINGS);
        again.arg("window-rules");
        assert!(again.status().expect("meridian-settings runs").success());
        settings.session.compositor().settle();
        settings.click(REMOVE_FIRST.0, REMOVE_FIRST.1);
        wait_rules(&settings, "the rule removed", <[_]>::is_empty);
    }
}

mod sound {
    use glib::{Variant, prelude::*};
    use meridian_config::groups;

    use super::*;

    fn sound(settings: &Settings) -> groups::Sound {
        settings.session.config().get()
    }

    const DAEMON: &str = "org.meridian.Daemon";
    const AUDIO_PATH: &str = "/org/meridian/Audio";
    const AUDIO_XML: &str = r#"<node><interface name="org.meridian.Audio">
  <method name="SetVolume"><arg type="d" direction="in"/></method>
  <method name="SetMuted"><arg type="b" direction="in"/></method>
  <method name="SetDefaultOutput"><arg type="s" direction="in"/></method>
  <method name="SetInputMuted"><arg type="b" direction="in"/></method>
  <method name="SetDefaultInput"><arg type="s" direction="in"/></method>
  <method name="SetInputVolume"><arg type="d" direction="in"/></method>
  <method name="SetStreamVolume"><arg type="u" direction="in"/><arg type="d" direction="in"/></method>
  <method name="SetStreamMuted"><arg type="u" direction="in"/><arg type="b" direction="in"/></method>
  <method name="SetStreamTarget"><arg type="u" direction="in"/><arg type="s" direction="in"/></method>
  <method name="SetBalance"><arg type="d" direction="in"/></method>
  <method name="SetOutputProfile"><arg type="i" direction="in"/></method>
  <method name="SetInputProfile"><arg type="i" direction="in"/></method>
  <method name="Play"><arg type="s" direction="in"/></method>
  <method name="TestChannel"><arg type="s" direction="in"/></method>
  <method name="WatchLevels"/>
  <method name="UnwatchLevels"/>
  <signal name="Levels"><arg type="d"/><arg type="d"/></signal>
  <property name="Available" type="b" access="read"/>
  <property name="Volume" type="d" access="read"/>
  <property name="Muted" type="b" access="read"/>
  <property name="Outputs" type="a(ss)" access="read"/>
  <property name="DefaultOutput" type="s" access="read"/>
  <property name="HasInput" type="b" access="read"/>
  <property name="InputMuted" type="b" access="read"/>
  <property name="Inputs" type="a(ss)" access="read"/>
  <property name="DefaultInput" type="s" access="read"/>
  <property name="InputVolume" type="d" access="read"/>
  <property name="Streams" type="a(usssdbs)" access="read"/>
  <property name="RecordingStreams" type="a(usssdbs)" access="read"/>
  <property name="Balance" type="d" access="read"/>
  <property name="Channels" type="as" access="read"/>
  <property name="OutputProfiles" type="a(is)" access="read"/>
  <property name="OutputProfile" type="i" access="read"/>
  <property name="InputProfiles" type="a(is)" access="read"/>
  <property name="InputProfile" type="i" access="read"/>
</interface></node>"#;

    fn daemon(session: &Session) -> Service {
        Service::builder(DAEMON)
            .object_with_properties(
                AUDIO_PATH,
                AUDIO_XML,
                &[
                    ("Available", true.to_variant()),
                    ("Volume", 0.5.to_variant()),
                    ("Muted", false.to_variant()),
                    (
                        "Outputs",
                        vec![("one", "Speakers One"), ("two", "Speakers Two")].to_variant(),
                    ),
                    ("DefaultOutput", "one".to_variant()),
                    ("HasInput", true.to_variant()),
                    ("InputMuted", false.to_variant()),
                    (
                        "Inputs",
                        vec![("headset", "Headset"), ("microphone", "Microphone")].to_variant(),
                    ),
                    ("DefaultInput", "microphone".to_variant()),
                    ("InputVolume", 0.5.to_variant()),
                    (
                        "Streams",
                        vec![(42u32, "Player", "", "zz-player", 0.5, false, "")].to_variant(),
                    ),
                    (
                        "RecordingStreams",
                        vec![(43u32, "Recorder", "", "", 0.5, false, "")].to_variant(),
                    ),
                    ("Balance", 0.0.to_variant()),
                    ("Channels", vec!["FL", "FR"].to_variant()),
                    (
                        "OutputProfiles",
                        vec![(2, "Digital Stereo"), (1, "Analog Stereo")].to_variant(),
                    ),
                    ("OutputProfile", 1.to_variant()),
                    ("InputProfiles", Vec::<(i32, String)>::new().to_variant()),
                    ("InputProfile", (-1).to_variant()),
                ],
                |_, _| Ok(None),
            )
            .start(session.session_bus().address())
    }

    fn open() -> (Settings, Service) {
        opened(false)
    }

    fn opened(motor: bool) -> (Settings, Service) {
        let mut started = None;
        let settings = Settings::prepared(Session::builder().size(1600, 1700), |session| {
            if motor {
                session.compositor().fake(Fake::Motor(true));
            }
            started = Some(daemon(session));
            // The player's entry, with a red icon; GIO leaves out an entry
            // whose program is not there.
            let applications = session.directory().join("share/applications");
            std::fs::create_dir_all(&applications).unwrap();
            let icon = applications.join("zz-player.png");
            meridian_testing::Image {
                width: 64,
                height: 64,
                pixels: [0xE0, 0x20, 0x20, 0xFF].repeat(64 * 64),
            }
            .write_png(&icon)
            .unwrap();
            std::fs::write(
                applications.join("zz-player.desktop"),
                format!(
                    "[Desktop Entry]\nType=Application\nName=Player\nExec=true\nIcon={}\n",
                    icon.display()
                ),
            )
            .unwrap();
            let theme = session.directory().join("data/sounds/zz-sounds");
            std::fs::create_dir_all(&theme).unwrap();
            std::fs::write(
                theme.join("index.theme"),
                "[Sound Theme]
Name=Zz Sounds
Directories=stereo
",
            )
            .unwrap();
        })
        .tall(1700);
        settings.open(Page::Sound);
        settings.session.compositor().settle();
        (settings, started.expect("the daemon"))
    }

    const OUTPUT_DEVICE: i32 = 136;
    const OUTPUT_PROFILE: i32 = 191;
    const OUTPUT_VOLUME: (i32, i32) = (782, 240);
    const OUTPUT_LEVEL: (i32, i32) = (582, 240);
    const OUTPUT_TRACK: (i32, i32) = (557, 813);
    const OUTPUT_MUTE: (i32, i32) = (850, 240);
    const BALANCE: (i32, i32) = (640, 301);
    const TEST: (i32, i32) = (835, 356);
    const FRONT_LEFT: (i32, i32) = (370, 866);
    const LOUDER: (i32, i32) = (843, 412);
    const INPUT_DEVICE: i32 = 529;
    const APPS: (i32, i32) = (600, 662);
    const PLAYER_VOLUME: (i32, i32) = (390, 726);
    const PLAYER_MUTE: (i32, i32) = (561, 726);
    const PLAYER_DEVICE: (i32, i32) = (660, 726);
    const SPEAKERS_TWO: (i32, i32) = (660, 842);
    const RECORDER_VOLUME: (i32, i32) = (390, 844);
    const SOUND_THEME: i32 = 835;
    const ALERT_VOLUME: (i32, i32) = (610, 890);

    #[track_caller]
    fn called(daemon: &Service, method: &str) -> Variant {
        wait_until(&format!("{method} called"), || {
            !daemon.calls_to(method).is_empty()
        });
        daemon.calls_to(method).pop().unwrap().parameters
    }

    const VIBRATE_KEYS: (i32, i32) = (840, 1230);
    const STRENGTH: (i32, i32) = (690, 1064);
    const VOLUME_STEP_UP: (i32, i32) = (847, 1064);

    #[test]
    fn on_a_device_with_a_motor_what_vibrates_and_how_strongly_is_set() {
        let (settings, _daemon) = opened(true);
        settings.click(VIBRATE_KEYS.0, VIBRATE_KEYS.1);
        wait_until("keys not vibrating", || !sound(&settings).vibrate_keys);
        settings.click(STRENGTH.0, STRENGTH.1);
        wait_until("weaker", || sound(&settings).vibration_strength < 0.4);
    }

    #[test]
    fn the_strength_is_written_once_let_go() {
        let (settings, _daemon) = opened(true);
        let config = settings.session.config();
        config
            .update::<groups::Sound>(|sound| sound.louder = true)
            .unwrap();
        let compositor = settings.session.compositor();
        compositor.hold_dragged((840, STRENGTH.1), STRENGTH);
        compositor.settle();
        assert!(
            sound(&settings).vibration_strength > 0.99,
            "written while held"
        );
        compositor.release();
        wait_until("weaker", || sound(&settings).vibration_strength < 0.4);
        config.restore("sound").unwrap();
        assert!(sound(&settings).vibration_strength > 0.99);
        assert!(sound(&settings).louder);
    }

    #[test]
    fn on_a_phone_the_volume_slider_goes_to_the_left_edge() {
        // The window fills a phone's display, its rows to the right.
        const VOLUME_SLIDER: (i32, i32) = (900, 1148);
        let mut started = None;
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1700)
                .device(DeviceType::Phone),
            |session| started = Some(daemon(session)),
        )
        .tall(1700);
        settings.open(Page::Sound);
        settings.session.compositor().settle();
        settings.click_to_open(VOLUME_SLIDER.0, VOLUME_SLIDER.1);
        settings.keys(&["End", "Return"]);
        wait_until("the slider at the left edge", || {
            sound(&settings).volume_slider_side == groups::Side::Left
        });
    }

    #[test]
    fn without_a_motor_there_is_nothing_of_vibration() {
        let (settings, _daemon) = opened(false);
        settings.click(VOLUME_STEP_UP.0, VOLUME_STEP_UP.1);
        wait_until("a step of 6", || sound(&settings).volume_step == 6);
    }

    #[test]
    fn a_sound_theme_picked_is_heard() {
        let (settings, daemon) = open();
        // The last found; the default, Meridian's own, is not installed
        // here and is listed after them.
        settings.pick(SOUND_THEME, &["End", "Up"]);
        wait_until("the theme picked", || sound(&settings).theme == "zz-sounds");
        assert_eq!(
            called(&daemon, "Play"),
            ("message-new-instant",).to_variant()
        );
    }

    #[test]
    fn the_alert_volume_turned_down_is_heard() {
        let (settings, daemon) = open();
        settings.click(ALERT_VOLUME.0, ALERT_VOLUME.1);
        assert_eq!(
            called(&daemon, "Play"),
            ("message-new-instant",).to_variant()
        );
        let volume = sound(&settings).alert_volume;
        assert!(volume < 0.2, "turned to {volume}");
    }

    #[test]
    fn an_output_picked() {
        let (settings, daemon) = open();
        settings.pick(OUTPUT_DEVICE, &["Down"]);
        assert_eq!(called(&daemon, "SetDefaultOutput"), ("two",).to_variant());
    }

    #[test]
    fn the_output_turned_up_and_muted() {
        let (settings, daemon) = open();
        settings.click(OUTPUT_VOLUME.0, OUTPUT_VOLUME.1);
        let (volume,): (f64,) = called(&daemon, "SetVolume").get().unwrap();
        assert!(volume > 0.5, "turned to {volume}");
        settings.click(OUTPUT_MUTE.0, OUTPUT_MUTE.1);
        assert_eq!(called(&daemon, "SetMuted"), (true,).to_variant());
    }

    #[test]
    fn louder_than_full() {
        let (settings, _daemon) = open();
        settings.click(LOUDER.0, LOUDER.1);
        wait_until("louder", || sound(&settings).louder);
    }

    fn along(level: f64) -> i32 {
        OUTPUT_TRACK.0 + (f64::from(OUTPUT_TRACK.1 - OUTPUT_TRACK.0) * level) as i32
    }

    #[test]
    fn what_is_louder_than_full_shows_red() {
        let (settings, daemon) = open();
        (settings.session.config())
            .update::<groups::Sound>(|sound| sound.louder = true)
            .unwrap();
        daemon
            .properties(AUDIO_PATH)
            .set("Volume", 1.4.to_variant());
        let red = |level: f64| {
            let [r, g, b] = settings.pixel(along(level / 1.5), OUTPUT_VOLUME.1);
            r > 150 && g < 90 && b < 90
        };
        wait_until("the louder part red", || red(1.2) && !red(0.8));
    }

    #[test]
    fn a_muted_output_shows_its_icon_in_full() {
        let (settings, daemon) = open();
        let darkest = || {
            (OUTPUT_MUTE.0 - 8..OUTPUT_MUTE.0 + 8)
                .flat_map(|x| (OUTPUT_MUTE.1 - 8..OUTPUT_MUTE.1 + 8).map(move |y| (x, y)))
                .map(|(x, y)| settings.pixel(x, y)[0])
                .min()
                .unwrap_or(u8::MAX)
        };
        assert!(darkest() > 0x60, "dim at {}", darkest());
        daemon
            .properties(AUDIO_PATH)
            .set("Muted", true.to_variant());
        wait_until("the icon in full", || darkest() < 0x50);
    }

    #[test]
    fn an_input_picked() {
        let (settings, daemon) = open();
        settings.pick(INPUT_DEVICE, &["Up"]);
        assert_eq!(
            called(&daemon, "SetDefaultInput"),
            ("headset",).to_variant()
        );
    }

    #[test]
    fn a_profile_picked() {
        let (settings, daemon) = open();
        settings.pick(OUTPUT_PROFILE, &["Up"]);
        assert_eq!(called(&daemon, "SetOutputProfile"), (2,).to_variant());
    }

    #[test]
    fn the_balance_is_marked_at_its_middle() {
        let (settings, _daemon) = open();
        assert!(settings.pixel(718, 310)[0] < 200, "no mark");
        assert!(
            settings.pixel(722, 310)[0] > 240,
            "a mark beside the middle"
        );
    }

    #[test]
    fn the_balance_leant_left() {
        let (settings, daemon) = open();
        settings.click(BALANCE.0, BALANCE.1);
        let (balance,): (f64,) = called(&daemon, "SetBalance").get().unwrap();
        assert!(balance < 0.0, "leant to {balance}");
    }

    #[test]
    fn a_speaker_tested() {
        let (settings, daemon) = open();
        settings.click_to_open(TEST.0, TEST.1);
        settings.click(FRONT_LEFT.0, FRONT_LEFT.1);
        assert_eq!(called(&daemon, "TestChannel"), ("FL",).to_variant());
    }

    #[test]
    fn the_level_is_watched_and_shown() {
        let (settings, daemon) = open();
        called(&daemon, "WatchLevels");
        // Lighter than the filled track, which is the accent color.
        let lit = |settings: &Settings| {
            let [r, g, b] = settings.pixel(OUTPUT_LEVEL.0, OUTPUT_LEVEL.1);
            b > 200 && r > 120 && g > 170
        };
        assert!(!lit(&settings));
        wait_until("the level shown", || {
            daemon.emit(
                AUDIO_PATH,
                "org.meridian.Audio",
                "Levels",
                Some(&(1.0, 0.0).to_variant()),
            );
            lit(&settings)
        });
    }

    #[test]
    fn the_level_goes_as_far_as_the_volume_lets_it() {
        let (settings, daemon) = open();
        called(&daemon, "WatchLevels");
        let lit = |level: f64| {
            let [r, g, b] = settings.pixel(along(level), OUTPUT_LEVEL.1);
            b > 200 && r > 120 && g > 170
        };
        // At half the volume, half of full scale lights a quarter.
        wait_until("the level shown", || {
            daemon.emit(
                AUDIO_PATH,
                "org.meridian.Audio",
                "Levels",
                Some(&(0.5, 0.0).to_variant()),
            );
            lit(0.15) && !lit(0.35)
        });
    }

    #[test]
    fn an_app_sent_to_another_output() {
        let (settings, daemon) = open();
        settings.click_to_open(APPS.0, APPS.1);
        settings.click_to_open(PLAYER_DEVICE.0, PLAYER_DEVICE.1);
        settings.click(SPEAKERS_TWO.0, SPEAKERS_TWO.1);
        assert_eq!(
            called(&daemon, "SetStreamTarget"),
            (42u32, "two").to_variant()
        );
    }

    #[test]
    fn an_app_is_shown_with_its_entry_s_icon() {
        let (settings, _daemon) = open();
        settings.click_to_open(APPS.0, APPS.1);
        settings.wait_kept_icon(205..255, PLAYER_VOLUME.1 - 20..PLAYER_VOLUME.1 + 20);
    }

    #[test]
    fn an_app_recording_turned_down() {
        let (settings, daemon) = open();
        settings.click_to_open(APPS.0, APPS.1);
        settings.click(RECORDER_VOLUME.0, RECORDER_VOLUME.1);
        let (id, volume): (u32, f64) = called(&daemon, "SetStreamVolume").get().unwrap();
        assert_eq!(id, 43);
        assert!(volume < 0.5, "turned to {volume}");
    }

    #[test]
    fn an_app_turned_down_and_muted() {
        let (settings, daemon) = open();
        settings.click_to_open(APPS.0, APPS.1);
        settings.click(PLAYER_VOLUME.0, PLAYER_VOLUME.1);
        let (id, volume): (u32, f64) = called(&daemon, "SetStreamVolume").get().unwrap();
        assert_eq!(id, 42);
        assert!(volume < 0.5, "turned to {volume}");
        settings.click(PLAYER_MUTE.0, PLAYER_MUTE.1);
        assert_eq!(
            called(&daemon, "SetStreamMuted"),
            (42u32, true).to_variant()
        );
    }
}

#[test]
fn the_volume_step() {
    // Under the alerts, with no sound to show.
    const MORE_VOLUME_STEP: (i32, i32) = (846, 420);
    let settings = Settings::standard();
    settings.open(Page::Sound);
    settings.click(MORE_VOLUME_STEP.0, MORE_VOLUME_STEP.1);
    wait_until("a step of 6", || {
        (settings.session.config())
            .get::<meridian_config::groups::Sound>()
            .volume_step
            == 6
    });
}

#[test]
fn the_panel_style() {
    const PANEL_STYLE: i32 = 137;
    let settings = Settings::standard();
    settings.open(Page::Panel);
    settings.pick(PANEL_STYLE, &["End"]);
    wait_until("App Color", || {
        panel(&settings).style == groups::EdgeStyle::AppColor
    });
    settings.pick(PANEL_STYLE, &["Home"]);
    wait_until("Default", || {
        panel(&settings).style == groups::EdgeStyle::Scheme
    });
}

#[test]
fn the_panel_height() {
    const HEIGHT_END: (i32, i32) = (850, 192);
    let settings = Settings::standard().at(Page::Panel);
    settings.click(HEIGHT_END.0, HEIGHT_END.1);
    wait_until("the tallest bar", || panel(&settings).height == 64);
}

#[test]
fn the_panel_width() {
    const WIDTH_START: (i32, i32) = (677, 246);
    let settings = Settings::start(
        Session::builder()
            .size(1600, 900)
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::FloatingBar),
    )
    .at(Page::Panel);
    settings.click(WIDTH_START.0, WIDTH_START.1);
    wait_until("the narrowest bar", || panel(&settings).width == 30);
}

mod panel_applets {
    use super::*;

    // In a window 1500 high.
    const REMOVE_SEARCH: (i32, i32) = (845, 714);
    const SEARCH_HANDLE: (i32, i32) = (346, 714);
    const ADD_TO_CENTER: (i32, i32) = (859, 905);
    // Once Search has left the left lane, which closes up after it.
    const ABOVE_TRAY: (i32, i32) = (346, 1042);
    // In the list of applets to add.
    const PICK_CLOCK: (i32, i32) = (480, 552);
    const PICK_TRAY: (i32, i32) = (480, 662);

    fn settings() -> Settings {
        Settings::start(Session::builder().size(1600, 1500))
            .tall(1500)
            .at(Page::Panel)
    }

    fn layout(settings: &Settings) -> Vec<(String, String)> {
        let mut layouts = panel(settings).layouts;
        layouts.remove("").unwrap_or_default()
    }

    fn placed(lane: &str, instance: &str) -> (String, String) {
        (lane.to_owned(), instance.to_owned())
    }

    fn holds(layout: &[(String, String)], instance: &str) -> bool {
        layout.iter().any(|(_, placed)| placed == instance)
    }

    fn in_a_row(layout: &[(String, String)], run: &[(&str, &str)]) -> bool {
        let run: Vec<(String, String)> = (run.iter())
            .map(|&(lane, instance)| placed(lane, instance))
            .collect();
        layout.windows(run.len()).any(|window| window == run)
    }

    fn alone(instance: &'static str) -> impl FnOnce(&mut groups::Panel) {
        move |panel| {
            panel.layouts = groups::Panel::laid_out(&[("start", instance)]);
            panel.enabled_applets = enabled_from(instance, "local", "");
        }
    }

    fn settings_of(
        instance: &str,
        values: &[(&str, AppletValue)],
    ) -> BTreeMap<String, BTreeMap<String, AppletValue>> {
        let values = (values.iter())
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect();
        BTreeMap::from([(instance.to_owned(), values)])
    }

    fn lviv() -> AppletValue {
        AppletValue::Text("Lviv".to_owned())
    }

    fn enabled(settings: &Settings) -> BTreeMap<String, groups::EnabledApplet> {
        panel(settings).enabled_applets
    }

    fn enabled_from(
        id: &str,
        source: &str,
        commit: &str,
    ) -> BTreeMap<String, groups::EnabledApplet> {
        let from = groups::EnabledApplet {
            source: source.to_owned(),
            commit: commit.to_owned(),
        };
        BTreeMap::from([(id.to_owned(), from)])
    }

    #[test]
    fn removing_one() {
        let settings = settings();
        assert!(layout(&settings).contains(&placed("start", "search")));
        settings.click(REMOVE_SEARCH.0, REMOVE_SEARCH.1);
        wait_until("Search to go", || !holds(&layout(&settings), "search"));
    }

    #[test]
    fn moving_one_to_a_lane_from_its_menu() {
        const SEARCH_MENU: (i32, i32) = (803, 714);
        // In its menu.
        const MOVE_TO_END: (i32, i32) = (790, 956);
        let settings = settings();
        settings.click_to_open(SEARCH_MENU.0, SEARCH_MENU.1);
        settings.click(MOVE_TO_END.0, MOVE_TO_END.1);
        wait_until("Search at the end", || {
            let layout = layout(&settings);
            layout.contains(&placed("end", "search"))
                && !layout.contains(&placed("start", "search"))
        });
    }

    #[test]
    fn resetting_them() {
        const RESET_APPLETS: (i32, i32) = (802, 602);
        const RESET: (i32, i32) = (563, 800);
        let settings = settings();
        settings.click(REMOVE_SEARCH.0, REMOVE_SEARCH.1);
        wait_until("Search to go", || !holds(&layout(&settings), "search"));
        settings.click_to_open(RESET_APPLETS.0, RESET_APPLETS.1);
        settings.click(RESET.0, RESET.1);
        wait_until("Search back first", || {
            layout(&settings).first() == Some(&placed("start", "search"))
        });
    }

    #[test]
    fn adding_a_second_clock() {
        let settings = settings();
        settings.click_to_open(ADD_TO_CENTER.0, ADD_TO_CENTER.1);
        settings.click(PICK_CLOCK.0, PICK_CLOCK.1);
        wait_until("a second clock", || {
            in_a_row(
                &layout(&settings),
                &[("center", "privacy"), ("center", "clock#2")],
            )
        });
    }

    #[test]
    fn the_tray_is_not_added_twice() {
        let settings = settings();
        let before = layout(&settings);
        settings.click_to_open(ADD_TO_CENTER.0, ADD_TO_CENTER.1);
        settings.click(PICK_TRAY.0, PICK_TRAY.1);
        settings.keys(&["Escape"]);
        assert_eq!(layout(&settings), before);
    }

    #[test]
    fn an_applet_that_cannot_be_read_is_listed_and_not_picked() {
        let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
            let folder = session.directory().join("data/meridian/applets/broken");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/broken\nName=Broken\n",
            )
            .expect("a manifest with no program");
        })
        .tall(1500)
        .at(Page::Panel);
        let before = layout(&settings);
        settings.click_to_open(ADD_TO_CENTER.0, ADD_TO_CENTER.1);
        let warning = || {
            let image = settings.session.compositor().screenshot();
            (100..1400).find_map(|y| {
                (300..700)
                    .find(|&x| {
                        // Amber, in either style.
                        let [r, g, b] = image.pixel(x, y).map(i32::from);
                        r > b + 80 && r >= g && g > b + 30
                    })
                    .map(|x| (x, y))
            })
        };
        wait_until("a warning in the list", || warning().is_some());
        let (_, y) = warning().expect("a warning");
        settings.click(800, y);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(layout(&settings), before);
        assert!(warning().is_some(), "the list closed");
    }

    #[test]
    fn a_display_with_applets_of_its_own() {
        // In a window 1500 high, on the first of two displays.
        const DISPLAY: i32 = 687;
        const OWN_LAYOUT: i32 = 742;
        const REMOVE_SEARCH: (i32, i32) = (845, 860);
        let settings = Settings::start(Session::builder().size(1600, 1500).outputs(2))
            .tall(1500)
            .at(Page::Panel);
        settings.pick(DISPLAY, &["End"]);
        settings.click(SWITCH_X, OWN_LAYOUT);
        let first_on = |connector: &str| {
            let layouts = panel(&settings).layouts;
            layouts
                .get(connector)
                .and_then(|layout| layout.first().cloned())
        };
        wait_until("the second display's own layout", || {
            first_on("HEADLESS-2") == Some(placed("start", "search"))
        });
        settings.click(REMOVE_SEARCH.0, REMOVE_SEARCH.1);
        wait_until("Search to go from the second display only", || {
            first_on("HEADLESS-2") == Some(placed("start", "workspaces"))
                && first_on("") == Some(placed("start", "search"))
        });
    }

    #[test]
    fn a_program_offered_twice_is_enabled_from_the_source_picked() {
        // In the list of applets to add, the second program; then in the
        // question.
        const PICK_FORK: (i32, i32) = (480, 1267);
        const ENABLE: (i32, i32) = (563, 819);
        let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
            let directory = session.directory();
            for (folder, name) in [
                (directory.join("data/meridian/applets/weather"), "Weather"),
                (directory.join("fork"), "Weather Fork"),
            ] {
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    format!("[Applet]\nId=someone/weather\nName={name}\nExec=run\n"),
                )
                .expect("the manifest");
            }
            let fork = groups::AppletSource {
                kind: groups::AppletSourceKind::Folder,
                location: directory.join("fork").display().to_string(),
            };
            (session.config())
                .update(|panel: &mut groups::Panel| {
                    panel.applet_sources = BTreeMap::from([("fork".to_owned(), fork)]);
                })
                .expect("the panel's settings written");
        })
        .tall(1500)
        .at(Page::Panel);
        settings.click_to_open(ADD_TO_CENTER.0, ADD_TO_CENTER.1);
        settings.click_to_open(PICK_FORK.0, PICK_FORK.1);
        settings.click(ENABLE.0, ENABLE.1);
        wait_until("the weather enabled from the fork", || {
            enabled(&settings) == enabled_from("someone/weather", "fork", "")
        });
    }

    fn weather_placed(instances: &[&str]) -> Settings {
        let placed: Vec<(String, String)> = (instances.iter())
            .map(|instance| placed("center", instance))
            .collect();
        Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(move |panel| {
                    panel.layouts = BTreeMap::from([(String::new(), placed)]);
                    panel.enabled_applets = enabled_from("someone/weather", "local", "");
                }),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n",
                )
                .expect("the manifest");
            },
        )
        .tall(1500)
        .at(Page::Panel)
    }

    #[test]
    fn a_program_placed_nowhere_is_no_longer_approved() {
        const REMOVE_WEATHER: (i32, i32) = (845, 778);
        let settings = weather_placed(&["someone/weather"]);
        settings.click(REMOVE_WEATHER.0, REMOVE_WEATHER.1);
        wait_until("the weather no longer approved", || {
            enabled(&settings).is_empty()
        });
    }

    #[test]
    fn a_program_still_placed_stays_approved() {
        const REMOVE_FIRST: (i32, i32) = (845, 778);
        let settings = weather_placed(&["someone/weather", "someone/weather#2"]);
        settings.click(REMOVE_FIRST.0, REMOVE_FIRST.1);
        wait_until("the second weather alone", || {
            layout(&settings) == [placed("center", "someone/weather#2")]
        });
        assert_eq!(
            enabled(&settings),
            enabled_from("someone/weather", "local", "")
        );
    }

    #[test]
    fn a_program_revoked_is_taken_off() {
        const REVOKE: (i32, i32) = (826, 1040);
        // In the question.
        const REVOKE_NOW: (i32, i32) = (563, 807);
        let settings = weather_placed(&["someone/weather"]);
        settings.click_to_open(REVOKE.0, REVOKE.1);
        settings.click(REVOKE_NOW.0, REVOKE_NOW.1);
        wait_until("the weather revoked", || enabled(&settings).is_empty());
        assert!(layout(&settings).is_empty());
    }

    #[test]
    fn adding_a_program_once_it_may_run() {
        // In the list of applets to add, after those of the shell, then in
        // the question.
        const PICK_WEATHER: (i32, i32) = (480, 1239);
        const CANCEL: (i32, i32) = (395, 819);
        const ENABLE: (i32, i32) = (563, 819);
        let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
            let folder = session.directory().join("data/meridian/applets/weather");
            std::fs::create_dir_all(&folder).expect("the applet's folder");
            std::fs::write(
                folder.join("applet.ini"),
                "[Applet]\nId=someone/weather\nName=Weather\n\
                 Description=The weather where you are\nExec=run\n",
            )
            .expect("the manifest");
        })
        .tall(1500)
        .at(Page::Panel);
        settings.click_to_open(ADD_TO_CENTER.0, ADD_TO_CENTER.1);
        settings.click_to_open(PICK_WEATHER.0, PICK_WEATHER.1);
        settings.click(CANCEL.0, CANCEL.1);
        settings.session.compositor().settle();
        assert!(!holds(&layout(&settings), "someone/weather"));
        settings.click_to_open(ADD_TO_CENTER.0, ADD_TO_CENTER.1);
        settings.click_to_open(PICK_WEATHER.0, PICK_WEATHER.1);
        settings.click(ENABLE.0, ENABLE.1);
        wait_until("the weather placed", || {
            layout(&settings).contains(&placed("center", "someone/weather"))
        });
        assert_eq!(
            enabled(&settings),
            enabled_from("someone/weather", "local", "")
        );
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

    fn commit_weather(repository: &std::path::Path, name: &str) -> String {
        std::fs::write(
            repository.join("applet.ini"),
            format!("[Applet]\nId=someone/weather\nName={name}\nExec=run\n"),
        )
        .expect("the manifest");
        git(repository, &["add", "."]);
        git(repository, &["commit", "--quiet", "-m", name]);
        git(repository, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    fn with_repository(session: &Session) -> String {
        let origin = session.directory().join("origin");
        std::fs::create_dir_all(&origin).expect("the repository");
        git(&origin, &["init", "--quiet"]);
        let commit = commit_weather(&origin, "Weather");
        let clone = session.directory().join("cache/meridian/applets/weather");
        std::fs::create_dir_all(clone.parent().expect("a parent")).expect("the cache");
        git(
            session.directory(),
            &[
                "clone",
                "--quiet",
                origin.to_str().expect("a path"),
                clone.to_str().expect("a path"),
            ],
        );
        git(&clone, &["checkout", "--quiet", "--detach"]);
        commit
    }

    fn add_source(session: &Session) {
        let weather = groups::AppletSource {
            kind: groups::AppletSourceKind::Git,
            location: session.directory().join("origin").display().to_string(),
        };
        (session.config())
            .update(|panel: &mut groups::Panel| {
                panel.applet_sources = BTreeMap::from([("weather".to_owned(), weather)]);
            })
            .expect("the panel's settings written");
    }

    #[test]
    fn a_program_from_a_repository_at_the_commit_approved() {
        const PICK_WEATHER: (i32, i32) = (480, 1239);
        const ENABLE: (i32, i32) = (563, 828);
        let mut commit = String::new();
        let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
            commit = with_repository(session);
            add_source(session);
        })
        .tall(1500)
        .at(Page::Panel);
        settings.click_to_open(ADD_TO_CENTER.0, ADD_TO_CENTER.1);
        settings.click_to_open(PICK_WEATHER.0, PICK_WEATHER.1);
        settings.click(ENABLE.0, ENABLE.1);
        wait_until("the weather enabled at commit", || {
            enabled(&settings) == enabled_from("someone/weather", "weather", &commit)
        });
        assert!(
            settings
                .session
                .directory()
                .join("state/meridian/applets/weather")
                .join(&commit)
                .join("applet.ini")
                .is_file()
        );
    }

    fn enabled_from_repository(session: &Session) {
        let commit = with_repository(session);
        add_source(session);
        (session.config())
            .update(|panel: &mut groups::Panel| {
                panel.enabled_applets = enabled_from("someone/weather", "weather", &commit);
            })
            .expect("the panel's settings written");
    }

    const UPDATE_SOURCE: (i32, i32) = (803, 1373);
    // In the update's question.
    const APPROVE_UPDATE: (i32, i32) = (563, 858);

    #[test]
    fn a_repository_updated_once_its_commits_are_approved() {
        let settings =
            Settings::prepared(Session::builder().size(1600, 1500), enabled_from_repository)
                .tall(1500)
                .at(Page::Panel);
        let newer = commit_weather(&settings.session.directory().join("origin"), "Weather 2");
        settings.click_to_open(UPDATE_SOURCE.0, UPDATE_SOURCE.1);
        settings.click(APPROVE_UPDATE.0, APPROVE_UPDATE.1);
        wait_until("the weather enabled at newer", || {
            enabled(&settings) == enabled_from("someone/weather", "weather", &newer)
        });
        let checkouts = settings
            .session
            .directory()
            .join("state/meridian/applets/weather");
        assert!(checkouts.join(&newer).join("applet.ini").is_file());
    }

    #[test]
    fn an_update_leaving_an_applet_out_says_so() {
        // Lower than in an update that keeps it, under what it says.
        const APPROVE: (i32, i32) = (563, 895);
        let settings =
            Settings::prepared(Session::builder().size(1600, 1500), enabled_from_repository)
                .tall(1500)
                .at(Page::Panel);
        let origin = settings.session.directory().join("origin");
        std::fs::write(
            origin.join("applet.ini"),
            "[Applet]\nId=someone/clouds\nName=Clouds\nExec=run\n",
        )
        .expect("the manifest");
        git(&origin, &["commit", "--quiet", "-am", "Clouds"]);
        let newer = git(&origin, &["rev-parse", "HEAD"]).trim().to_owned();
        settings.click_to_open(UPDATE_SOURCE.0, UPDATE_SOURCE.1);
        settings.click(APPROVE.0, APPROVE.1);
        wait_until("the weather enabled at newer", || {
            enabled(&settings) == enabled_from("someone/weather", "weather", &newer)
        });
    }

    #[test]
    fn an_update_s_changes_are_shown_before_it_is_taken() {
        const SHOW_CHANGES: (i32, i32) = (479, 798);
        let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
            enabled_from_repository(session);
            let directory = session.directory();
            let viewer = directory.join("viewer");
            std::fs::write(
                &viewer,
                format!(
                    "#!/bin/sh\ncp \"$1\" '{}'\n",
                    directory.join("shown").display()
                ),
            )
            .expect("the viewer");
            std::fs::set_permissions(&viewer, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .expect("its mode");
            let applications = directory.join("data/applications");
            std::fs::create_dir_all(&applications).expect("the applications");
            std::fs::write(
                applications.join("viewer.desktop"),
                format!(
                    "[Desktop Entry]\nType=Application\nName=Viewer\nExec={} %f\n\
                     MimeType=text/x-patch;\n",
                    viewer.display()
                ),
            )
            .expect("its entry");
            std::fs::create_dir_all(directory.join("config")).expect("the configuration");
            std::fs::write(
                directory.join("config/mimeapps.list"),
                "[Default Applications]\ntext/x-patch=viewer.desktop\n",
            )
            .expect("the default");
        })
        .tall(1500)
        .at(Page::Panel);
        let newer = commit_weather(&settings.session.directory().join("origin"), "Weather 2");
        settings.click_to_open(UPDATE_SOURCE.0, UPDATE_SOURCE.1);
        settings.click(SHOW_CHANGES.0, SHOW_CHANGES.1);
        let shown = settings.session.directory().join("shown");
        wait_until("the changes shown", || {
            std::fs::read_to_string(&shown).is_ok_and(|shown| shown.contains("+Name=Weather 2"))
        });
        settings.click(APPROVE_UPDATE.0, APPROVE_UPDATE.1);
        wait_until("the weather enabled at newer", || {
            enabled(&settings) == enabled_from("someone/weather", "weather", &newer)
        });
    }

    #[test]
    fn adding_a_repository() {
        const ADD_SOURCE: (i32, i32) = (859, 1296);
        const ADD_REPOSITORY: (i32, i32) = (860, 1337);
        let settings = Settings::prepared(Session::builder().size(1600, 1500), |session| {
            let origin = session.directory().join("origin");
            std::fs::create_dir_all(&origin).expect("the repository");
            git(&origin, &["init", "--quiet"]);
            commit_weather(&origin, "Weather");
        })
        .tall(1500)
        .at(Page::Panel);
        let origin = settings.session.directory().join("origin");
        settings.click_to_open(ADD_SOURCE.0, ADD_SOURCE.1);
        settings.click_to_open(ADD_REPOSITORY.0, ADD_REPOSITORY.1);
        settings
            .session
            .compositor()
            .type_text(origin.to_str().expect("a path"));
        settings.keys(&["Return"]);
        wait_until("the repository added", || {
            let sources = panel(&settings).applet_sources;
            sources.len() == 1
                && sources.get("origin").is_some_and(|source| {
                    source.kind == groups::AppletSourceKind::Git
                        && source.location == origin.display().to_string()
                })
        });
        let clone = settings
            .session
            .directory()
            .join("cache/meridian/applets/origin");
        wait_until("the repository cloned", || {
            clone.join("applet.ini").is_file()
        });
    }

    #[test]
    fn an_unencrypted_repository_is_added_after_a_warning() {
        const ADD_SOURCE: (i32, i32) = (859, 1296);
        const ADD_REPOSITORY: (i32, i32) = (860, 1337);
        const ADD_ANYWAY: (i32, i32) = (563, 828);
        const ADDRESS: &str = "http://example.org/weather";
        let session = Session::builder().size(1600, 1500).start();
        let origin = session.directory().join("origin");
        std::fs::create_dir_all(&origin).expect("the repository");
        git(&origin, &["init", "--quiet"]);
        commit_weather(&origin, "Weather");
        // The address is fetched from the repository here.
        let settings = Settings::launched(
            session,
            &[
                ("GIT_CONFIG_COUNT", "1".to_owned()),
                (
                    "GIT_CONFIG_KEY_0",
                    format!("url.{}.insteadOf", origin.display()),
                ),
                ("GIT_CONFIG_VALUE_0", ADDRESS.to_owned()),
            ],
        )
        .tall(1500)
        .at(Page::Panel);
        settings.click_to_open(ADD_SOURCE.0, ADD_SOURCE.1);
        settings.click_to_open(ADD_REPOSITORY.0, ADD_REPOSITORY.1);
        settings.session.compositor().type_text(ADDRESS);
        settings.keys(&["Return"]);
        settings.wait_still();
        assert!(panel(&settings).applet_sources.is_empty());
        settings.click(ADD_ANYWAY.0, ADD_ANYWAY.1);
        wait_until("the repository added", || {
            let sources = panel(&settings).applet_sources;
            sources.len() == 1
                && sources
                    .get("weather")
                    .is_some_and(|source| source.location == ADDRESS)
        });
        let clone = settings
            .session
            .directory()
            .join("cache/meridian/applets/weather");
        wait_until("the repository cloned", || {
            clone.join("applet.ini").is_file()
        });
    }

    #[test]
    fn the_focused_window_shown_without_its_icon() {
        const WINDOW_MENU: (i32, i32) = (803, 838);
        // In its settings.
        const SHOW_ICON: (i32, i32) = (640, 745);
        let settings = settings();
        settings.open_applet_settings(WINDOW_MENU.0, WINDOW_MENU.1);
        settings.click(SHOW_ICON.0, SHOW_ICON.1);
        wait_until("the icon hidden", || !panel(&settings).window_icon);
    }

    #[test]
    fn a_program_set_as_its_manifest_says() {
        const WEATHER_MENU: (i32, i32) = (803, 714);
        // In its settings, after its city and its units.
        const ALERTS: (i32, i32) = (640, 828);
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(alone("someone/weather")),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                     [Setting city]\nType=text\nName=City\nDefault=Kyiv\n\n\
                     [Setting units]\nType=choice\nName=Units\nChoices=metric;imperial;\n\n\
                     [Setting alerts]\nType=switch\nName=Alerts\nDefault=true\n",
                )
                .expect("the manifest");
            },
        )
        .tall(1500)
        .at(Page::Panel);
        settings.open_applet_settings(WEATHER_MENU.0, WEATHER_MENU.1);
        settings.click(ALERTS.0, ALERTS.1);
        wait_until("alerts kept", || {
            panel(&settings).applet_settings
                == settings_of("someone/weather", &[("alerts", AppletValue::Switch(false))])
        });
    }

    #[test]
    fn a_program_removed_has_its_folders_deleted() {
        const REMOVE_WEATHER: (i32, i32) = (845, 714);
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(|panel| {
                    panel.layouts = groups::Panel::laid_out(&[
                        ("start", "someone/weather"),
                        ("start", "someone/weather#2"),
                    ]);
                })
                .config::<groups::Panel>(|panel| {
                    panel.enabled_applets = BTreeMap::from([(
                        "someone/weather".to_owned(),
                        groups::EnabledApplet {
                            source: "local".to_owned(),
                            commit: String::new(),
                        },
                    )]);
                }),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n",
                )
                .expect("the manifest");
            },
        )
        .tall(1500)
        .at(Page::Panel);
        let states = settings
            .session
            .directory()
            .join("state/meridian/applet-state");
        let (state, other) = (
            states.join("someone%2Fweather"),
            states.join("someone%2Fweather%232"),
        );
        for folder in [&state, &other] {
            std::fs::create_dir_all(folder).expect("a state folder");
            std::fs::write(folder.join("kept"), "x").expect("what it kept");
        }
        settings.click(REMOVE_WEATHER.0, REMOVE_WEATHER.1);
        wait_until("its folder deleted", || !state.exists());
        assert!(other.join("kept").exists());
    }

    #[test]
    fn a_secret_setting_is_kept_in_the_keyring() {
        use std::collections::HashMap;

        use glib::{prelude::*, variant::ObjectPath};

        const SERVICE_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Service">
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
</interface></node>"#;
        const COLLECTION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Collection">
  <method name="CreateItem">
    <arg type="a{sv}" direction="in"/><arg type="(oayays)" direction="in"/>
    <arg type="b" direction="in"/>
    <arg type="o" direction="out"/><arg type="o" direction="out"/>
  </method>
</interface></node>"#;
        const SESSION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Session">
  <method name="Close"/>
</interface></node>"#;
        const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
        const OPENED: &str = "/org/freedesktop/secrets/session/s1";
        // The secret's row, first in the applet's settings.
        const TOKEN: (i32, i32) = (480, 772);
        let path = |path: &str| ObjectPath::try_from(path).expect("a path");
        let mut keyring = None;
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(alone("someone/weather")),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                     [Setting token]\nType=secret\nName=Token\n",
                )
                .expect("the manifest");
                keyring = Some(
                    Service::builder("org.freedesktop.secrets")
                        .object("/org/freedesktop/secrets", SERVICE_XML, move |call| {
                            Ok(Some(match call.method.as_str() {
                                "OpenSession" => ("".to_variant(), path(OPENED)).to_variant(),
                                "ReadAlias" => (path(LOGIN),).to_variant(),
                                "Unlock" => (vec![path(LOGIN)], path("/")).to_variant(),
                                _ => return Ok(None),
                            }))
                        })
                        .object(LOGIN, COLLECTION_XML, move |_| {
                            Ok(Some((path(&format!("{LOGIN}/1")), path("/")).to_variant()))
                        })
                        .object(OPENED, SESSION_XML, |_| Ok(None))
                        .start(session.session_bus().address()),
                );
            },
        )
        .tall(1500);
        let keyring = keyring.expect("the keyring");
        let mut again = settings.session.command(SETTINGS);
        again.args(["panel", "someone/weather"]);
        assert!(again.status().expect("meridian-settings runs").success());
        settings.session.compositor().settle();
        settings.click_to_open(TOKEN.0, TOKEN.1);
        settings.session.compositor().type_text("s3cret");
        settings.keys(&["Return"]);
        wait_until("the secret kept", || {
            !keyring.calls_to("CreateItem").is_empty()
        });
        let created = keyring.calls_to("CreateItem").remove(0).parameters;
        let properties: HashMap<String, glib::Variant> =
            created.child_value(0).get().expect("its properties");
        let attributes: HashMap<String, String> =
            properties["org.freedesktop.Secret.Item.Attributes"]
                .get()
                .expect("its attributes");
        assert_eq!(attributes["instance"], "someone/weather");
        assert_eq!(attributes["key"], "token");
        assert_eq!(attributes["xdg:schema"], "org.meridian.Applet");
        let secret = created.child_value(1).child_value(2);
        assert_eq!(secret.fixed_array::<u8>().expect("bytes"), b"s3cret");
        let token = || {
            let mut kept = panel(&settings).applet_settings;
            kept.remove("someone/weather")
                .and_then(|mut kept| kept.remove("token"))
        };
        wait_until(
            "a mark of it kept",
            || matches!(token(), Some(AppletValue::Text(mark)) if mark.starts_with("kept ")),
        );
        assert!(!format!("{:?}", panel(&settings).applet_settings).contains("s3cret"));
    }

    #[test]
    fn a_program_removed_has_its_secrets_deleted() {
        use std::collections::HashMap;

        use glib::{prelude::*, variant::ObjectPath};

        const SERVICE_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Service">
  <method name="ReadAlias">
    <arg type="s" direction="in"/><arg type="o" direction="out"/>
  </method>
  <method name="Unlock">
    <arg type="ao" direction="in"/>
    <arg type="ao" direction="out"/><arg type="o" direction="out"/>
  </method>
</interface></node>"#;
        const COLLECTION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Collection">
  <method name="SearchItems">
    <arg type="a{ss}" direction="in"/><arg type="ao" direction="out"/>
  </method>
</interface></node>"#;
        const ITEM_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Item">
  <method name="Delete"><arg type="o" direction="out"/></method>
</interface></node>"#;
        const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
        const ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
        const REMOVE_WEATHER: (i32, i32) = (845, 714);
        let path = |path: &str| ObjectPath::try_from(path).expect("a path");
        let mut keyring = None;
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(alone("someone/weather"))
                .config::<groups::Panel>(|panel| {
                    panel.applet_settings = BTreeMap::from([(
                        "someone/weather".to_owned(),
                        BTreeMap::from([(
                            "token".to_owned(),
                            AppletValue::Text("kept 1".to_owned()),
                        )]),
                    )]);
                }),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                     [Setting token]\nType=secret\nName=Token\n",
                )
                .expect("the manifest");
                keyring = Some(
                    Service::builder("org.freedesktop.secrets")
                        .object("/org/freedesktop/secrets", SERVICE_XML, move |call| {
                            Ok(Some(match call.method.as_str() {
                                "ReadAlias" => (path(LOGIN),).to_variant(),
                                "Unlock" => (vec![path(LOGIN)], path("/")).to_variant(),
                                _ => return Ok(None),
                            }))
                        })
                        .object(LOGIN, COLLECTION_XML, move |call| {
                            let (wanted,): (HashMap<String, String>,) =
                                call.parameters.get().expect("attributes");
                            let found = wanted.get("instance").map(String::as_str)
                                == Some("someone/weather");
                            let items = if found { vec![path(ITEM)] } else { Vec::new() };
                            Ok(Some((items,).to_variant()))
                        })
                        .object(ITEM, ITEM_XML, move |_| Ok(Some((path("/"),).to_variant())))
                        .start(session.session_bus().address()),
                );
            },
        )
        .tall(1500)
        .at(Page::Panel);
        let keyring = keyring.expect("the keyring");
        settings.click(REMOVE_WEATHER.0, REMOVE_WEATHER.1);
        wait_until("its secret deleted", || {
            keyring
                .calls_to("Delete")
                .iter()
                .any(|call| call.path == ITEM)
        });
    }

    #[test]
    fn a_program_moved_to_the_dock_keeps_its_settings() {
        const WEATHER_MENU: (i32, i32) = (803, 714);
        // In its menu.
        const MOVE_TO_DOCK: (i32, i32) = (790, 1056);
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(alone("someone/weather"))
                .config::<groups::Panel>(|panel| {
                    panel.applet_settings = BTreeMap::from([(
                        "someone/weather".to_owned(),
                        BTreeMap::from([("city".to_owned(), AppletValue::Text("Lviv".to_owned()))]),
                    )]);
                }),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nExec=run\nPlaces=panel;dock;\n\n\
                     [Setting city]\nType=text\nName=City\nDefault=Kyiv\n",
                )
                .expect("the manifest");
            },
        )
        .tall(1500)
        .at(Page::Panel);
        settings.click_to_open(WEATHER_MENU.0, WEATHER_MENU.1);
        settings.click(MOVE_TO_DOCK.0, MOVE_TO_DOCK.1);
        wait_until("the weather in the dock", || {
            dock_applets(&settings)
                .iter()
                .any(|(_, applet)| applet == "someone/weather")
        });
        assert!(!holds(&layout(&settings), "someone/weather"));
        assert_eq!(
            panel(&settings).applet_settings,
            settings_of("someone/weather", &[("city", lviv())])
        );
    }

    #[test]
    fn a_program_placed_elsewhere_moved_to_the_dock_is_copied() {
        const WEATHER_MENU: (i32, i32) = (803, 714);
        const MOVE_TO_DOCK: (i32, i32) = (790, 1056);
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(|panel| {
                    panel.layouts = BTreeMap::from([
                        (
                            String::new(),
                            groups::Panel::laid_out(&[("start", "someone/weather")])
                                .remove("")
                                .unwrap_or_default(),
                        ),
                        (
                            "OTHER-1".to_owned(),
                            groups::Panel::laid_out(&[("end", "someone/weather")])
                                .remove("")
                                .unwrap_or_default(),
                        ),
                    ]);
                })
                .config::<groups::Panel>(|panel| {
                    panel.enabled_applets = BTreeMap::from([(
                        "someone/weather".to_owned(),
                        groups::EnabledApplet {
                            source: "local".to_owned(),
                            commit: String::new(),
                        },
                    )]);
                })
                .config::<groups::Panel>(|panel| {
                    panel.applet_settings = BTreeMap::from([(
                        "someone/weather".to_owned(),
                        BTreeMap::from([("city".to_owned(), AppletValue::Text("Lviv".to_owned()))]),
                    )]);
                }),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nExec=run\nPlaces=panel;dock;\n\n\
                     [Setting city]\nType=text\nName=City\nDefault=Kyiv\n",
                )
                .expect("the manifest");
            },
        )
        .tall(1500)
        .at(Page::Panel);
        settings.click_to_open(WEATHER_MENU.0, WEATHER_MENU.1);
        settings.click(MOVE_TO_DOCK.0, MOVE_TO_DOCK.1);
        wait_until("another weather in the dock", || {
            dock_applets(&settings)
                .iter()
                .any(|(_, applet)| applet == "someone/weather#2")
        });
        let mut kept = settings_of("someone/weather", &[("city", lviv())]);
        kept.extend(settings_of("someone/weather#2", &[("city", lviv())]));
        assert_eq!(panel(&settings).applet_settings, kept);
    }

    #[test]
    fn an_instance_removed_but_placed_elsewhere_keeps_its_settings() {
        const REMOVE_WEATHER: (i32, i32) = (845, 714);
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(|panel| {
                    panel.layouts = BTreeMap::from([
                        (
                            String::new(),
                            groups::Panel::laid_out(&[("start", "someone/weather")])
                                .remove("")
                                .unwrap_or_default(),
                        ),
                        (
                            "OTHER-1".to_owned(),
                            groups::Panel::laid_out(&[("end", "someone/weather")])
                                .remove("")
                                .unwrap_or_default(),
                        ),
                    ]);
                })
                .config::<groups::Panel>(|panel| {
                    panel.enabled_applets = BTreeMap::from([(
                        "someone/weather".to_owned(),
                        groups::EnabledApplet {
                            source: "local".to_owned(),
                            commit: String::new(),
                        },
                    )]);
                })
                .config::<groups::Panel>(|panel| {
                    panel.applet_settings = BTreeMap::from([(
                        "someone/weather".to_owned(),
                        BTreeMap::from([("city".to_owned(), AppletValue::Text("Lviv".to_owned()))]),
                    )]);
                }),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                     [Setting city]\nType=text\nName=City\nDefault=Kyiv\n",
                )
                .expect("the manifest");
            },
        )
        .tall(1500)
        .at(Page::Panel);
        settings.click(REMOVE_WEATHER.0, REMOVE_WEATHER.1);
        wait_until("the weather gone from every display's layout", || {
            !holds(&layout(&settings), "someone/weather")
        });
        settings.wait_still();
        assert_eq!(
            panel(&settings).applet_settings,
            settings_of("someone/weather", &[("city", lviv())])
        );
    }

    #[test]
    fn a_program_s_own_icon_shows_on_its_row() {
        // Where the row of the applet placed is.
        const ROW_Y: i32 = 714;
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(alone("someone/weather")),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nIcon=red.png\nExec=run\n",
                )
                .expect("the manifest");
                meridian_testing::Image {
                    width: 32,
                    height: 32,
                    pixels: [0xE0, 0x20, 0x20, 0xFF].repeat(32 * 32),
                }
                .write_png(&folder.join("red.png"))
                .expect("the icon");
            },
        )
        .tall(1500)
        .at(Page::Panel);
        wait_until("the red icon on the applet's row", || {
            let image = settings.session.compositor().screenshot();
            (ROW_Y - 15..ROW_Y + 15).any(|y| {
                (300..800).any(|x| {
                    let [red, green, blue] = image.pixel(x, y);
                    red > 200 && green < 60 && blue < 60
                })
            })
        });
    }

    #[test]
    fn an_applet_named_on_the_command_line_has_its_settings_open() {
        // In its settings, after its city and its units.
        const ALERTS: (i32, i32) = (640, 828);
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(alone("someone/weather")),
            |session| {
                let folder = session.directory().join("data/meridian/applets/weather");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/weather\nName=Weather\nExec=run\n\n\
                     [Setting city]\nType=text\nName=City\nDefault=Kyiv\n\n\
                     [Setting units]\nType=choice\nName=Units\nChoices=metric;imperial;\n\n\
                     [Setting alerts]\nType=switch\nName=Alerts\nDefault=true\n",
                )
                .expect("the manifest");
            },
        )
        .tall(1500);
        let mut again = settings.session.command(SETTINGS);
        again.args(["panel", "someone/weather"]);
        assert!(again.status().expect("meridian-settings runs").success());
        settings.session.compositor().settle();
        settings.click(ALERTS.0, ALERTS.1);
        wait_until("alerts kept", || {
            panel(&settings).applet_settings
                == settings_of("someone/weather", &[("alerts", AppletValue::Switch(false))])
        });
    }

    fn band(image: &meridian_testing::Image, top: i32, height: i32) -> Vec<[u8; 3]> {
        (top..top + height)
            .flat_map(|y| (380..700).map(move |x| (x, y)))
            .map(|(x, y)| image.pixel(x, y))
            .collect()
    }

    #[test]
    fn an_applet_put_in_while_another_page_shows_is_there_once_back() {
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(alone("someone/weather")),
            |session| {
                std::fs::create_dir_all(session.directory().join("data/meridian/applets"))
                    .expect("the applets folder");
            },
        )
        .tall(1500)
        .at(Page::Panel);
        let compositor = settings.session.compositor();
        let not_found = band(&compositor.screenshot(), 692, 45);
        settings.open(Page::Mouse);
        let folder = settings
            .session
            .directory()
            .join("data/meridian/applets/weather");
        std::fs::create_dir_all(&folder).expect("the applet's folder");
        std::fs::write(
            folder.join("applet.ini"),
            "[Applet]\nId=someone/weather\nName=Weather\nDescription=The weather\nExec=run\n",
        )
        .expect("the manifest");
        settings.open(Page::Panel);
        wait_until("the row naming the weather", || {
            band(&compositor.screenshot(), 692, 45) != not_found
        });
    }

    #[test]
    fn a_program_s_file_setting_is_cleared() {
        const PICTURE_MENU: (i32, i32) = (803, 714);
        // At the end of its row, in its settings.
        const CLEAR: (i32, i32) = (646, 772);
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(alone("someone/picture"))
                .config::<groups::Panel>(|panel| {
                    panel.applet_settings = BTreeMap::from([(
                        "someone/picture".to_owned(),
                        BTreeMap::from([(
                            "picture".to_owned(),
                            AppletValue::Text("/a/picture.png".to_owned()),
                        )]),
                    )]);
                }),
            |session| {
                let folder = session.directory().join("data/meridian/applets/picture");
                std::fs::create_dir_all(&folder).expect("the applet's folder");
                std::fs::write(
                    folder.join("applet.ini"),
                    "[Applet]\nId=someone/picture\nName=Picture\nExec=run\n\n\
                     [Setting picture]\nType=file\nName=Picture\nFilters=image/png;\n",
                )
                .expect("the manifest");
            },
        )
        .tall(1500)
        .at(Page::Panel);
        settings.open_applet_settings(PICTURE_MENU.0, PICTURE_MENU.1);
        settings.click(CLEAR.0, CLEAR.1);
        wait_until("picture kept", || {
            panel(&settings).applet_settings
                == settings_of(
                    "someone/picture",
                    &[("picture", AppletValue::Text(String::new()))],
                )
        });
    }

    #[test]
    fn an_applet_put_in_while_the_page_is_open() {
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 1500)
                .config::<groups::Panel>(alone("someone/weather")),
            |session| {
                std::fs::create_dir_all(session.directory().join("data/meridian/applets"))
                    .expect("the applets folder");
            },
        )
        .tall(1500)
        .at(Page::Panel);
        let compositor = settings.session.compositor();
        let not_found = band(&compositor.screenshot(), 692, 45);
        let folder = settings
            .session
            .directory()
            .join("data/meridian/applets/weather");
        std::fs::create_dir_all(&folder).expect("the applet's folder");
        std::fs::write(
            folder.join("applet.ini"),
            "[Applet]\nId=someone/weather\nName=Weather\nDescription=The weather\nExec=run\n",
        )
        .expect("the manifest");
        wait_until("the row naming the weather", || {
            band(&compositor.screenshot(), 692, 45) != not_found
        });
    }

    #[test]
    fn the_rows_make_way_for_one_dragged() {
        let settings = settings();
        let compositor = settings.session.compositor();
        // Workspaces, under Search.
        let workspaces = band(&compositor.screenshot(), 747, 45);
        compositor.hold_dragged(SEARCH_HANDLE, ABOVE_TRAY);
        wait_until("Workspaces where Search was", || {
            band(&compositor.screenshot(), 692, 45) == workspaces
        });
        compositor.release();
    }

    #[test]
    fn one_let_go_of_nowhere_stays() {
        let settings = settings();
        let compositor = settings.session.compositor();
        let before = layout(&settings);
        let search = band(&compositor.screenshot(), 692, 45);
        compositor.drag(SEARCH_HANDLE, (1250, 400));
        wait_until("Search back in its place", || {
            band(&compositor.screenshot(), 692, 45) == search
        });
        assert_eq!(layout(&settings), before);
    }

    #[test]
    fn dragging_one_on_a_scrolled_page() {
        let settings = settings();
        let compositor = settings.session.compositor();
        let search = band(&compositor.screenshot(), 692, 45);
        let width = compositor.window(settings.window).width;
        compositor.resize_window(settings.window, width, 1100);
        compositor.settle();
        compositor.move_pointer(600, 800);
        compositor.scroll(0.0, 3.0);
        let mut top = None;
        wait_until("the page scrolled", || {
            let image = compositor.screenshot();
            top = (0..600).find(|&y| band(&image, y, 45) == search);
            top.is_some()
        });
        let up = 692 - top.expect("Search's row");
        compositor.drag(
            (SEARCH_HANDLE.0, SEARCH_HANDLE.1 - up),
            (ABOVE_TRAY.0, ABOVE_TRAY.1 - up),
        );
        wait_until("Search to go before the tray", || {
            in_a_row(
                &layout(&settings),
                &[("center", "privacy"), ("end", "search"), ("end", "tray")],
            )
        });
    }

    #[test]
    fn a_finger_on_a_row_scrolls_rather_than_drags() {
        let settings = settings();
        let compositor = settings.session.compositor();
        compositor.request(meridian_testing::Request::Fake(
            meridian_testing::Fake::Touchscreen(true),
        ));
        let width = compositor.window(settings.window).width;
        compositor.resize_window(settings.window, width, 1100);
        compositor.settle();
        let before = layout(&settings);
        let search = band(&compositor.screenshot(), 692, 45);
        let row = (SEARCH_HANDLE.0 + 200, SEARCH_HANDLE.1);
        compositor.touch_drag(&[(row, (row.0, row.1 - 300))], false);
        wait_until("the page scrolled", || {
            band(&compositor.screenshot(), 692, 45) != search
        });
        compositor.settle();
        assert_eq!(layout(&settings), before);
    }

    #[test]
    fn dragging_one_to_another_lane() {
        let settings = settings();
        settings
            .session
            .compositor()
            .drag(SEARCH_HANDLE, ABOVE_TRAY);
        wait_until("Search to go before the tray", || {
            in_a_row(
                &layout(&settings),
                &[("center", "privacy"), ("end", "search"), ("end", "tray")],
            )
        });
    }
}

mod clock {
    use super::*;

    fn settings() -> Settings {
        let settings = Settings::standard().tall(860);
        settings.open(Page::Panel);
        settings
    }

    #[test]
    fn am_pm() {
        let settings = settings();
        settings.pick(309, &["End"]);
        wait_until("a 12-hour clock", || {
            panel(&settings).clock_format == groups::HourFormat::TwelveHour
        });
    }

    #[test]
    fn no_date() {
        let settings = settings();
        settings.click(SWITCH_X, 364);
        wait_until("no date", || !panel(&settings).clock_date);
    }

    #[test]
    fn the_weekday_and_seconds() {
        let settings = settings();
        settings.click(SWITCH_X, 419);
        wait_until("the weekday", || panel(&settings).clock_weekday);
        settings.click(SWITCH_X, 474);
        wait_until("the seconds", || panel(&settings).clock_seconds);
    }

    #[test]
    fn week_numbers_in_the_calendar() {
        let settings = settings();
        settings.click(SWITCH_X, 529);
        wait_until("week numbers on", || panel(&settings).week_numbers);
    }
}

mod power {
    use std::collections::HashMap;

    use glib::prelude::*;

    use super::*;

    const BLANK_DELAY: i32 = 137;
    const SUSPEND_PLUGGED_IN: i32 = 270;

    fn settings() -> Settings {
        let settings = Settings::start(
            Session::builder()
                .size(1600, 900)
                .config::<groups::Power>(|power| power.blank_screen_delay = 420),
        )
        .tall(900);
        settings.open(Page::Power);
        settings
    }

    #[test]
    fn a_delay_not_offered_is_kept_and_listed() {
        let settings = settings();
        assert_eq!(power(&settings).blank_screen_delay, 420);
        // Seven minutes is an item of its own after Never.
        settings.pick(BLANK_DELAY, &["End", "Up"]);
        wait_until("the screen never blanked", || {
            power(&settings).blank_screen_delay == 0
        });
    }

    #[test]
    fn suspending_while_plugged_in() {
        let settings = settings();
        assert_eq!(power(&settings).idle_suspend_plugged_in, 0);
        settings.pick(SUSPEND_PLUGGED_IN, &["Home", "Down"]);
        wait_until("ten minutes", || {
            power(&settings).idle_suspend_plugged_in == 600
        });
    }

    const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
    const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
    const PROFILES_XML: &str = r#"<node><interface name="org.freedesktop.UPower.PowerProfiles">
  <property name="ActiveProfile" type="s" access="readwrite"/>
  <property name="Profiles" type="aa{sv}" access="read"/>
</interface></node>"#;
    const BATTERY_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
    const BATTERY_XML: &str = r#"<node><interface name="org.freedesktop.UPower.Device">
  <property name="IsPresent" type="b" access="read"/>
  <property name="Percentage" type="d" access="read"/>
  <property name="State" type="u" access="read"/>
  <property name="TimeToEmpty" type="x" access="read"/>
  <property name="TimeToFull" type="x" access="read"/>
</interface></node>"#;
    const UPOWER_PATH: &str = "/org/freedesktop/UPower";
    const UPOWER_XML: &str = r#"<node><interface name="org.freedesktop.UPower">
  <method name="EnumerateDevices"><arg type="ao" direction="out"/></method>
  <property name="OnBattery" type="b" access="read"/>
</interface></node>"#;
    const CELL_PATH: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
    const CELL_XML: &str = r#"<node><interface name="org.freedesktop.UPower.Device">
  <method name="EnableChargeThreshold"><arg type="b" direction="in"/></method>
  <property name="Type" type="u" access="read"/>
  <property name="PowerSupply" type="b" access="read"/>
  <property name="Capacity" type="d" access="read"/>
  <property name="ChargeCycles" type="i" access="read"/>
  <property name="ChargeThresholdSupported" type="b" access="read"/>
  <property name="ChargeThresholdEnabled" type="b" access="read"/>
  <property name="ChargeStartThreshold" type="u" access="read"/>
  <property name="ChargeEndThreshold" type="u" access="read"/>
</interface></node>"#;

    fn with_services(services: &mut Vec<Service>) -> Settings {
        let settings = Settings::prepared(
            Session::builder().size(1600, 1400).system_bus(),
            |session| {
                let bus = session.system_bus().address();
                let profiles = ["power-saver", "balanced", "performance"]
                    .iter()
                    .map(|profile| HashMap::from([("Profile", profile.to_variant())]))
                    .collect::<Vec<_>>();
                services.push(
                    Service::builder(PROFILES)
                        .properties(
                            PROFILES_PATH,
                            PROFILES_XML,
                            &[
                                ("ActiveProfile", "balanced".to_variant()),
                                ("Profiles", profiles.to_variant()),
                            ],
                        )
                        .start(bus),
                );
                services.push(
                    Service::builder("org.freedesktop.UPower")
                        .properties(
                            BATTERY_PATH,
                            BATTERY_XML,
                            &[
                                ("IsPresent", true.to_variant()),
                                ("Percentage", 77.0.to_variant()),
                                // Discharging, three hours and twenty
                                // minutes left.
                                ("State", 2u32.to_variant()),
                                ("TimeToEmpty", 12_000i64.to_variant()),
                                ("TimeToFull", 0i64.to_variant()),
                            ],
                        )
                        .object_with_properties(
                            UPOWER_PATH,
                            UPOWER_XML,
                            &[("OnBattery", true.to_variant())],
                            |_, _| {
                                let paths = vec![
                                    glib::variant::ObjectPath::try_from(CELL_PATH).expect("a path"),
                                ];
                                Ok(Some((paths,).to_variant()))
                            },
                        )
                        .object_with_properties(
                            CELL_PATH,
                            CELL_XML,
                            &[
                                ("Type", 2u32.to_variant()),
                                ("PowerSupply", true.to_variant()),
                                ("Capacity", 96.0.to_variant()),
                                ("ChargeCycles", 145i32.to_variant()),
                                ("ChargeThresholdSupported", true.to_variant()),
                                ("ChargeThresholdEnabled", false.to_variant()),
                                ("ChargeStartThreshold", 75u32.to_variant()),
                                ("ChargeEndThreshold", 80u32.to_variant()),
                            ],
                            |call, properties| {
                                if let Some((on,)) = call.parameters.get::<(bool,)>() {
                                    properties.set("ChargeThresholdEnabled", on.to_variant());
                                }
                                Ok(None)
                            },
                        )
                        .start(bus),
                );
            },
        )
        .tall(1400);
        settings.open(Page::Power);
        settings
    }

    const PERFORMANCE: i32 = 136;
    const BALANCED: i32 = 191;
    const POWER_SAVER: i32 = 246;
    const LIMIT_CHARGING: i32 = 522;
    const BATTERY_PERCENTAGE: i32 = 577;
    const PERCENTAGE_PLACE: i32 = 632;
    const LOW_AT: i32 = 708;
    const POWER_SAVER_WHEN_LOW: i32 = 764;
    const CRITICAL_AT: i32 = 818;
    const SUSPEND_ON_BATTERY: i32 = 1068;
    const CHECK_X: i32 = 342;
    const CHECKED: [u8; 3] = [0x35, 0x84, 0xE4];

    #[track_caller]
    fn wait_mode(services: &[Service], mode: &str) {
        wait_until(&format!("the {mode} mode"), || {
            services[0].properties(PROFILES_PATH).get("ActiveProfile") == Some(mode.to_variant())
        });
    }

    #[test]
    fn the_power_saver_mode() {
        let mut services = Vec::new();
        let settings = with_services(&mut services);
        settings.click(ROW_X, POWER_SAVER);
        wait_mode(&services, "power-saver");
    }

    #[test]
    fn a_mode_set_elsewhere_is_checked() {
        let mut services = Vec::new();
        let settings = with_services(&mut services);
        services[0]
            .properties(PROFILES_PATH)
            .set("ActiveProfile", "performance".to_variant());
        wait_until("performance checked", || {
            settings.pixel(CHECK_X, PERFORMANCE) == CHECKED
        });
        settings.click(ROW_X, BALANCED);
        wait_mode(&services, "balanced");
    }

    #[test]
    fn the_battery_percentage_in_the_top_bar_inside_the_battery() {
        let mut services = Vec::new();
        let settings = with_services(&mut services);
        settings.click(SWITCH_X, BATTERY_PERCENTAGE);
        wait_until("the percentage shown", || {
            panel(&settings).battery_percentage
        });
        settings.pick(PERCENTAGE_PLACE, &["End"]);
        wait_until("the percentage inside", || {
            panel(&settings).battery_percentage_place == groups::BatteryPercentagePlace::Inside
        });
    }

    #[test]
    fn the_limit_to_the_battery_s_charge() {
        let mut services = Vec::new();
        let settings = with_services(&mut services);
        let enabled = || {
            services[1]
                .properties(CELL_PATH)
                .get("ChargeThresholdEnabled")
                .and_then(|on| on.get::<bool>())
        };
        assert_eq!(enabled(), Some(false));
        settings.click(SWITCH_X, LIMIT_CHARGING);
        wait_until("the limit on", || enabled() == Some(true));
        settings.click(SWITCH_X, LIMIT_CHARGING);
        wait_until("the limit off", || enabled() == Some(false));
    }

    #[test]
    fn the_battery_s_low_and_critical_levels() {
        let mut services = Vec::new();
        let settings = with_services(&mut services);
        assert_eq!(power(&settings).low_battery_level, 20);
        settings.pick(LOW_AT, &["Home"]);
        wait_until("low at 10%", || power(&settings).low_battery_level == 10);
        settings.click(SWITCH_X, POWER_SAVER_WHEN_LOW);
        wait_until("no Power Saver", || {
            !power(&settings).low_battery_power_saver
        });
        settings.pick(CRITICAL_AT, &["End"]);
        wait_until("critical at 10%", || {
            power(&settings).critical_battery_level == 10
        });
    }

    #[test]
    fn suspending_on_battery() {
        let mut services = Vec::new();
        let settings = with_services(&mut services);
        assert_eq!(power(&settings).idle_suspend_on_battery, 900);
        settings.pick(SUSPEND_ON_BATTERY, &["Home"]);
        wait_until("five minutes", || {
            power(&settings).idle_suspend_on_battery == 300
        });
    }

    const POWER_BUTTON: i32 = 348;

    #[test]
    fn the_power_button_suspends_or_powers_off() {
        let settings = settings();
        assert_eq!(power(&settings).power_button, groups::PowerButton::Suspend);
        settings.pick(POWER_BUTTON, &["Home"]);
        wait_until("Power Off", || {
            power(&settings).power_button == groups::PowerButton::PowerOff
        });
    }
}

mod notifications {
    use super::*;

    fn own(settings: &Settings) -> meridian_config::groups::Notifications {
        settings.session.config().get()
    }

    fn with_an_app() -> Settings {
        with_an_app_and(false)
    }

    fn with_an_app_and(motor: bool) -> Settings {
        let settings = Settings::prepared(
            Session::builder()
                .size(1600, 900)
                .config(|notifying: &mut groups::NotifyingApps| {
                    notifying.apps = vec![groups::NotifyingApp {
                        name: "tester".to_owned(),
                        id: "Tester".to_owned(),
                    }];
                }),
            |session| {
                if motor {
                    session.compositor().fake(Fake::Motor(true));
                }
            },
        );
        settings.open(Page::Notifications);
        settings
    }

    #[test]
    fn notification_dots_off() {
        const DOTS: (i32, i32) = (840, 97);
        let settings = with_an_app();
        settings.click(DOTS.0, DOTS.1);
        wait_until("dots to be off", || !own(&settings).dots);
    }

    #[test]
    fn do_not_disturb_by_hand() {
        const DO_NOT_DISTURB: (i32, i32) = (840, 152);
        let settings = with_an_app();
        settings.click(DO_NOT_DISTURB.0, DO_NOT_DISTURB.1);
        wait_until("Do Not Disturb on", || toggles(&settings).do_not_disturb);
    }

    #[test]
    fn do_not_disturb_on_a_schedule() {
        const SCHEDULED: (i32, i32) = (815, 207);
        // Once it is, the hour it starts at, a step later.
        const LATER_FROM: (i32, i32) = (728, 262);
        let settings = with_an_app();
        settings.click(SCHEDULED.0, SCHEDULED.1);
        wait_until("the schedule to be on", || {
            own(&settings).do_not_disturb_scheduled
        });
        settings.click(LATER_FROM.0, LATER_FROM.1);
        wait_until("it to start at eleven", || {
            own(&settings).do_not_disturb_from == 23 * 60
        });
    }

    const TESTER: (i32, i32) = (600, 396);

    #[test]
    fn an_app_kept_quiet() {
        // Under it, once it is open: Notifications, Banners, then Sound.
        const SOUND: (i32, i32) = (840, 561);
        let settings = with_an_app();
        settings.click(TESTER.0, TESTER.1);
        settings.click(SOUND.0, SOUND.1);
        wait_until("the tester quiet", || {
            own(&settings).apps_without_sound == ["tester"]
        });
    }

    #[test]
    fn an_app_without_its_dot() {
        // Under it, after On the Lock Screen.
        const DOT: (i32, i32) = (840, 671);
        let settings = with_an_app();
        settings.click(TESTER.0, TESTER.1);
        settings.click(DOT.0, DOT.1);
        wait_until("the app without its dot", || {
            own(&settings).apps_without_dots == ["tester"]
        });
    }

    #[test]
    fn an_app_whose_notifications_do_not_vibrate() {
        // Under it on a device with a motor, after Sound.
        const VIBRATE: (i32, i32) = (840, 616);
        let settings = with_an_app_and(true);
        settings.click(TESTER.0, TESTER.1);
        settings.click(VIBRATE.0, VIBRATE.1);
        wait_until("the app without vibration", || {
            own(&settings).apps_without_vibration == ["tester"]
        });
    }
}

mod screen_time {
    use super::*;

    fn keep_screen_time(session: &Session) {
        (session.config())
            .update(|privacy: &mut groups::Privacy| privacy.screen_time = true)
            .expect("the privacy settings written");
    }

    fn write_days(session: &Session, days: &[&[(&str, u64)]]) {
        let keyfile = glib::KeyFile::new();
        let today = jiff::ZonedDateTime::now().date();
        for (back, apps) in (0..).zip(days) {
            let day = today
                .checked_sub(jiff::Span::new().days(back))
                .unwrap()
                .to_string();
            let total: u64 = apps.iter().map(|(_, seconds)| seconds).sum();
            keyfile.set_uint64(&day, "total", total);
            for (app, seconds) in *apps {
                keyfile.set_uint64(&day, app, *seconds);
            }
        }
        let folder = session.directory().join("state/meridian");
        std::fs::create_dir_all(&folder).unwrap();
        keyfile.save_to_file(folder.join("screen-time")).unwrap();
    }

    fn kept(days: &[&[(&str, u64)]]) -> Settings {
        let settings = Settings::prepared(Session::builder().size(1600, 900), |session| {
            keep_screen_time(session);
            write_days(session, days);
        })
        .tall(900);
        settings.open(Page::ScreenTime);
        settings
    }

    const KEEP: i32 = 104;
    const TODAY_X: i32 = 829;
    const YESTERDAY_X: i32 = 753;
    /// Up the chart, where a bar of two hours reaches and one of one does
    /// not.
    const HIGH: i32 = 243;
    const LOW: i32 = 313;
    /// The second app's row, the page's background once there is none.
    const SECOND_APP: (i32, i32) = (400, 540);
    const EMPTY: (i32, i32) = (400, 640);
    const CHOSEN: [u8; 3] = [0x35, 0x84, 0xE4];

    fn two_days() -> Settings {
        kept(&[
            &[("org.meridian.Settings", 5400), ("beside", 1800)],
            &[("beside", 3600)],
        ])
    }

    #[test]
    fn a_removed_app_shows_by_its_kept_icon() {
        let settings = Settings::prepared(Session::builder().size(1600, 900), |session| {
            keep_screen_time(session);
            let keyfile = glib::KeyFile::new();
            let today = jiff::ZonedDateTime::now().date().to_string();
            keyfile.set_uint64(&today, "total", 600);
            keyfile.set_uint64(&today, "org.example.Gone", 600);
            let folder = session.directory().join("state/meridian");
            std::fs::create_dir_all(&folder).unwrap();
            keyfile.save_to_file(folder.join("screen-time")).unwrap();
            kept_app(session, "org.example.Gone");
        })
        .tall(900);
        settings.open(Page::ScreenTime);
        settings.wait_kept_icon(320..400, 440..520);
    }

    #[test]
    fn keeping_screen_time() {
        let settings = Settings::standard().tall(900);
        settings.open(Page::ScreenTime);
        settings.click(SWITCH_X, KEEP);
        wait_until("screen time kept", || privacy(&settings).screen_time);
    }

    #[test]
    fn turning_screen_time_off_asks_first() {
        let settings = two_days();
        settings.click_to_open(SWITCH_X, KEEP);
        assert!(privacy(&settings).screen_time);
        settings.keys(&["Escape"]);
        settings.wait_still();
        assert!(privacy(&settings).screen_time);
        assert_eq!(settings.pixel(TODAY_X, HIGH), CHOSEN, "the week went");
        settings.click_to_open(SWITCH_X, KEEP);
        settings.keys(&["Tab", "Return"]);
        wait_until("screen time forgotten", || !privacy(&settings).screen_time);
    }

    #[test]
    fn each_day_has_a_bar_as_long_as_its_time() {
        let settings = two_days();
        assert_eq!(settings.pixel(TODAY_X, HIGH), CHOSEN);
        assert_ne!(settings.pixel(YESTERDAY_X, HIGH), CHOSEN);
        assert_ne!(
            settings.pixel(YESTERDAY_X, LOW),
            settings.pixel(EMPTY.0, EMPTY.1)
        );
    }

    #[test]
    fn the_days_follow_what_is_written_down_while_shown() {
        let settings = kept(&[&[("beside", 3600)], &[("beside", 7200)]]);
        assert_ne!(settings.pixel(TODAY_X, HIGH), CHOSEN);
        write_days(
            &settings.session,
            &[&[("beside", 7200)], &[("beside", 7200)]],
        );
        wait_until("today's bar grown", || {
            settings.pixel(TODAY_X, HIGH) == CHOSEN
        });
    }

    #[test]
    fn a_day_chosen_shows_its_apps() {
        let settings = two_days();
        assert_ne!(
            settings.pixel(SECOND_APP.0, SECOND_APP.1),
            settings.pixel(EMPTY.0, EMPTY.1)
        );
        settings.click(YESTERDAY_X, LOW);
        wait_until("yesterday chosen", || {
            settings.pixel(YESTERDAY_X, LOW) == CHOSEN
        });
        assert_eq!(
            settings.pixel(SECOND_APP.0, SECOND_APP.1),
            settings.pixel(EMPTY.0, EMPTY.1)
        );
    }
}

mod night_light {
    use super::*;

    // Under the one display and the brightness.
    const NIGHT_LIGHT: i32 = 758;
    const ONLY_AT_NIGHT: i32 = 813;

    fn settings() -> Settings {
        let settings = Settings::standard().tall(900);
        settings.open(Page::Displays);
        settings
    }

    #[test]
    fn night_light_turned_on() {
        let settings = settings();
        settings.click(SWITCH_X, NIGHT_LIGHT);
        wait_until("the night light", || displays(&settings).night_light);
    }

    #[test]
    fn night_light_only_at_night_is_chosen() {
        let settings = settings();
        // All the time unless chosen, and not to be chosen while off.
        settings.click(SWITCH_X, ONLY_AT_NIGHT);
        settings.session.compositor().settle();
        assert!(!displays(&settings).night_light_scheduled);
        settings.click(SWITCH_X, NIGHT_LIGHT);
        wait_until("the night light", || displays(&settings).night_light);
        settings.click(SWITCH_X, ONLY_AT_NIGHT);
        wait_until("only at night", || {
            displays(&settings).night_light_scheduled
        });
    }
}

mod default_apps {
    use super::*;

    const WEB: (i32, i32) = (600, 152);
    const FOUND: (i32, i32) = (855, 224);
    const SEARCH_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

    fn with_browsers(session: &Session) {
        let applications = session.directory().join("data").join("applications");
        std::fs::create_dir_all(&applications).unwrap();
        for (id, name) in [("alpha", "Alpha Browser"), ("beta", "Beta Browser")] {
            std::fs::write(
                applications.join(format!("{id}.desktop")),
                format!(
                    "[Desktop Entry]\nType=Application\nName={name}\nExec=true %u\n\
                     MimeType=x-scheme-handler/http;x-scheme-handler/https;text/html;\n"
                ),
            )
            .unwrap();
        }
        // As update-desktop-database leaves it, which GIO finds types by.
        std::fs::write(
            applications.join("mimeinfo.cache"),
            "[MIME Cache]\nx-scheme-handler/http=alpha.desktop;beta.desktop;\n\
             x-scheme-handler/https=alpha.desktop;beta.desktop;\n\
             text/html=alpha.desktop;beta.desktop;\n",
        )
        .unwrap();
        std::fs::write(
            session.directory().join("config").join("mimeapps.list"),
            "[Default Applications]\nx-scheme-handler/http=alpha.desktop\n",
        )
        .unwrap();
    }

    fn with_terminals(session: &Session) {
        with_browsers(session);
        let applications = session.directory().join("data").join("applications");
        for (id, name) in [
            ("first-term", "First Terminal"),
            ("second-term", "Second Terminal"),
        ] {
            std::fs::write(
                applications.join(format!("{id}.desktop")),
                format!(
                    "[Desktop Entry]\nType=Application\nName={name}\nExec=true\n\
                     Categories=System;TerminalEmulator;\n"
                ),
            )
            .unwrap();
        }
        let program = session.directory().join("bin").join("xdg-terminal-exec");
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        std::fs::write(
            session
                .directory()
                .join("config")
                .join("xdg-terminals.list"),
            "first-term.desktop\nother.desktop\n",
        )
        .unwrap();
    }

    fn mimeapps(settings: &Settings) -> String {
        std::fs::read_to_string(settings.session.directory().join("config/mimeapps.list"))
            .unwrap_or_default()
    }

    #[test]
    fn another_browser_opens_links() {
        let settings =
            Settings::prepared(Session::builder().size(1600, 900), with_browsers).tall(900);
        settings.open(Page::DefaultApps);
        settings.click_to_open(WEB.0, WEB.1);
        settings.session.compositor().type_text("beta");
        // The search filters a moment after the typing stops.
        std::thread::sleep(SEARCH_DELAY);
        settings.session.compositor().settle();
        settings.click(FOUND.0, FOUND.1);
        wait_until("Beta opening links", || {
            let list = mimeapps(&settings);
            [
                "x-scheme-handler/http",
                "x-scheme-handler/https",
                "text/html",
            ]
            .iter()
            .all(|kind| list.contains(&format!("{kind}=beta.desktop")))
        });
    }

    #[test]
    fn the_terminal_chosen_heads_the_list() {
        const TERMINAL: (i32, i32) = (600, 207);
        const FOUND: (i32, i32) = (855, 279);
        let settings =
            Settings::prepared(Session::builder().size(1600, 900), with_terminals).tall(900);
        settings.open(Page::DefaultApps);
        settings.click_to_open(TERMINAL.0, TERMINAL.1);
        settings.session.compositor().type_text("second");
        std::thread::sleep(SEARCH_DELAY);
        settings.session.compositor().settle();
        settings.click(FOUND.0, FOUND.1);
        let list = settings
            .session
            .directory()
            .join("config/xdg-terminals.list");
        wait_until("Second Terminal first", || {
            std::fs::read_to_string(&list).is_ok_and(|listed| {
                listed == "second-term.desktop\nfirst-term.desktop\nother.desktop\n"
            })
        });
    }
}

mod date_time {
    use glib::prelude::*;

    use super::*;

    const TIMEDATED: &str = "org.freedesktop.timedate1";
    const TIMEDATED_PATH: &str = "/org/freedesktop/timedate1";
    const TIMEDATED_XML: &str = r#"<node><interface name="org.freedesktop.timedate1">
  <property name="Timezone" type="s" access="read"/>
  <property name="NTP" type="b" access="read"/>
  <property name="CanNTP" type="b" access="read"/>
  <method name="SetNTP"><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
  <method name="SetTimezone"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
  <method name="SetTime"><arg type="x" direction="in"/><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
  <method name="ListTimezones"><arg type="as" direction="out"/></method>
</interface></node>"#;
    const AUTOMATIC: (i32, i32) = (840, 97);
    const NOW: (i32, i32) = (600, 152);
    const TIME_ZONE: (i32, i32) = (600, 207);
    const ADD_CLOCK: (i32, i32) = (859, 280);
    const HOUR_UP: (i32, i32) = (455, 575);
    const SET: (i32, i32) = (479, 632);
    const WEEK: i32 = 36;

    fn with_timedated(ntp: bool) -> (Settings, Service) {
        let mut services = Vec::new();
        let settings =
            Settings::prepared(Session::builder().size(1600, 900).system_bus(), |session| {
                services.push(
                    Service::builder(TIMEDATED)
                        .object_with_properties(
                            TIMEDATED_PATH,
                            TIMEDATED_XML,
                            &[
                                ("Timezone", "Europe/Berlin".to_variant()),
                                ("NTP", ntp.to_variant()),
                                ("CanNTP", true.to_variant()),
                            ],
                            |call, properties| match call.method.as_str() {
                                "ListTimezones" => Ok(Some(
                                    (vec!["America/New_York", "Europe/Berlin", "Europe/Kyiv"],)
                                        .to_variant(),
                                )),
                                "SetNTP" => {
                                    let (on, _): (bool, bool) = call.parameters.get().unwrap();
                                    properties.set("NTP", on.to_variant());
                                    Ok(None)
                                }
                                _ => Ok(None),
                            },
                        )
                        .start(session.system_bus().address()),
                );
            })
            .tall(900);
        settings.open(Page::DateTime);
        (settings, services.pop().unwrap())
    }

    #[track_caller]
    fn wait_call(timedated: &Service, method: &str) -> glib::Variant {
        wait_until(&format!("timedated asked to {method}"), || {
            !timedated.calls_to(method).is_empty()
        });
        timedated.calls_to(method).remove(0).parameters
    }

    #[test]
    fn setting_the_time_from_the_network_turned_off() {
        let (settings, timedated) = with_timedated(true);
        settings.click(AUTOMATIC.0, AUTOMATIC.1);
        assert_eq!(
            wait_call(&timedated, "SetNTP").get::<(bool, bool)>(),
            Some((false, true))
        );
    }

    #[test]
    fn a_time_zone_found_by_typing() {
        let (settings, timedated) = with_timedated(true);
        settings.click_to_open(TIME_ZONE.0, TIME_ZONE.1);
        settings.session.compositor().type_text("kyiv");
        settings.session.compositor().settle();
        settings.keys(&["Return"]);
        assert_eq!(
            wait_call(&timedated, "SetTimezone").get::<(String, bool)>(),
            Some(("Europe/Kyiv".to_owned(), true))
        );
    }

    #[test]
    fn a_city_found_by_typing_is_kept_for_the_calendar() {
        let (settings, _timedated) = with_timedated(true);
        settings.click_to_open(ADD_CLOCK.0, ADD_CLOCK.1);
        settings.session.compositor().type_text("kyiv");
        settings.session.compositor().settle();
        settings.keys(&["Return"]);
        wait_until("Kyiv kept", || {
            panel(&settings).world_clocks == ["Europe/Kyiv"]
        });
    }

    #[test]
    fn the_time_set_by_hand_an_hour_on() {
        let (settings, timedated) = with_timedated(false);
        let now = jiff::ZonedDateTime::now();
        let hour = now.hour();
        let first = now.date().first_of_month();
        let days = i64::from(first.days_in_month());
        let weeks = (i64::from(first.weekday().to_monday_zero_offset()) + days + 6) / 7;
        // The dialog stays centered, so each week more moves what is below by half.
        let lower = (i32::try_from(weeks).unwrap() - 5) * WEEK / 2;
        settings.click_to_open(NOW.0, NOW.1);
        settings.click(HOUR_UP.0, HOUR_UP.1 + lower);
        settings.click(SET.0, SET.1 + lower);
        let (usec, relative, _): (i64, bool, bool) =
            wait_call(&timedated, "SetTime").get().unwrap();
        assert!(!relative);
        let set = jiff::Timestamp::from_microsecond(usec)
            .unwrap()
            .to_zoned_datetime(jiff::tz::TimeZone::system());
        assert_eq!(set.hour(), (hour + 1) % 24);
    }
}

mod about {
    use glib::prelude::*;

    use super::*;

    const HOSTNAMED: &str = "org.freedesktop.hostname1";
    const HOSTNAMED_PATH: &str = "/org/freedesktop/hostname1";
    const HOSTNAMED_XML: &str = r#"<node><interface name="org.freedesktop.hostname1">
  <property name="Hostname" type="s" access="read"/>
  <property name="StaticHostname" type="s" access="read"/>
  <property name="PrettyHostname" type="s" access="read"/>
  <method name="SetPrettyHostname"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
  <method name="SetStaticHostname"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
</interface></node>"#;
    const NAME: (i32, i32) = (600, 280);
    const COPY: (i32, i32) = (598, 885);

    fn with_hostnamed() -> (Settings, Service) {
        let mut services = Vec::new();
        let settings = Settings::prepared(
            Session::builder().size(1600, 1000).system_bus(),
            |session| {
                services.push(
                    Service::builder(HOSTNAMED)
                        .object_with_properties(
                            HOSTNAMED_PATH,
                            HOSTNAMED_XML,
                            &[
                                ("Hostname", "desk".to_variant()),
                                ("StaticHostname", "desk".to_variant()),
                                ("PrettyHostname", "Desk".to_variant()),
                            ],
                            |_, _| Ok(None),
                        )
                        .start(session.system_bus().address()),
                );
            },
        )
        .tall(1000);
        settings.open(Page::About);
        (settings, services.pop().unwrap())
    }

    #[test]
    fn the_details_copied_name_the_device_and_what_it_runs_on() {
        let (settings, _hostnamed) = with_hostnamed();
        let paster = Paster::new(settings.session.compositor());
        settings.click(COPY.0, COPY.1);
        wait_until("the details copied", || !paster.pasted().is_empty());
        let copied = paster.pasted().remove(0);
        assert!(copied.starts_with("Device Name: Desk\n"), "{copied}");
        let version = format!("\nMeridian: {}\n", env!("CARGO_PKG_VERSION"));
        for line in [
            version.as_str(),
            "\nProcessor: ",
            "\nMemory: ",
            "\nGraphics: ",
        ] {
            assert!(copied.contains(line), "{line:?} in {copied}");
        }
    }

    #[test]
    fn the_device_renamed_for_people_and_for_the_network() {
        let (settings, hostnamed) = with_hostnamed();
        settings.click(NAME.0, NAME.1);
        let compositor = settings.session.compositor();
        compositor.chord(&["Control_L", "a"]);
        compositor.type_text("Studio PC");
        compositor.settle();
        settings.keys(&["Return"]);
        for (method, name) in [
            ("SetPrettyHostname", "Studio PC"),
            ("SetStaticHostname", "studio-pc"),
        ] {
            wait_until(&format!("hostnamed asked to {method}"), || {
                !hostnamed.calls_to(method).is_empty()
            });
            assert_eq!(
                hostnamed.calls_to(method)[0]
                    .parameters
                    .get::<(String, bool)>(),
                Some((name.to_owned(), true)),
                "{method}"
            );
        }
    }
}

mod autostart {
    use super::*;

    const SWITCH: (i32, i32) = (840, 153);
    const REMOVE: (i32, i32) = (793, 153);
    const ADD: (i32, i32) = (840, 91);

    fn entry(name: &str) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName={name}\nComment=Notes to self\nExec=true\n"
        )
    }

    fn with_entries(session: &Session) {
        let autostart = session.directory().join("config").join("autostart");
        std::fs::create_dir_all(&autostart).unwrap();
        std::fs::write(autostart.join("notes.desktop"), entry("Notes")).unwrap();
        let applications = session.directory().join("data").join("applications");
        std::fs::create_dir_all(&applications).unwrap();
        std::fs::write(applications.join("zeta-chat.desktop"), entry("Zeta Chat")).unwrap();
    }

    fn open() -> Settings {
        let settings =
            Settings::prepared(Session::builder().size(1600, 900), with_entries).tall(900);
        settings.open(Page::Autostart);
        settings
    }

    fn user_entry(settings: &Settings, name: &str) -> Option<String> {
        std::fs::read_to_string(
            settings
                .session
                .directory()
                .join("config/autostart")
                .join(name),
        )
        .ok()
    }

    #[test]
    fn an_app_turned_off_is_hidden_from_the_session() {
        let settings = open();
        settings.click(SWITCH.0, SWITCH.1);
        wait_until("Notes hidden", || {
            user_entry(&settings, "notes.desktop")
                .is_some_and(|entry| entry.contains("Hidden=true"))
        });
    }

    #[test]
    fn an_app_removed_starts_no_more() {
        let settings = open();
        settings.click(REMOVE.0, REMOVE.1);
        wait_until("Notes gone", || {
            user_entry(&settings, "notes.desktop").is_none()
        });
    }

    #[test]
    fn an_app_found_by_typing_is_added() {
        let settings = open();
        settings.click_to_open(ADD.0, ADD.1);
        settings.session.compositor().type_text("zeta");
        settings.session.compositor().settle();
        settings.keys(&["Return"]);
        wait_until("Zeta Chat added", || {
            user_entry(&settings, "zeta-chat.desktop")
                .is_some_and(|entry| entry.contains("Name=Zeta Chat") && !entry.contains("Hidden"))
        });
    }
}

mod network {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    use glib::{Variant, prelude::*, variant::ObjectPath};
    use meridian_testing::Properties;

    use super::*;

    const NM: &str = "/org/freedesktop/NetworkManager";
    const WIRED: &str = "/org/freedesktop/NetworkManager/Devices/1";
    const WIFI: &str = "/org/freedesktop/NetworkManager/Devices/2";
    const PORT: &str = "/org/freedesktop/NetworkManager/Devices/3";
    const PHONE: &str = "/org/freedesktop/NetworkManager/Devices/4";
    const HOME: &str = "/org/freedesktop/NetworkManager/AccessPoint/1";
    const CAFE: &str = "/org/freedesktop/NetworkManager/AccessPoint/2";
    const OFFICE: &str = "/org/freedesktop/NetworkManager/AccessPoint/3";
    const ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";
    const SAVED_HOME: &str = "/org/freedesktop/NetworkManager/Settings/1";
    const SAVED_WORK: &str = "/org/freedesktop/NetworkManager/Settings/2";
    const SAVED_WIRED: &str = "/org/freedesktop/NetworkManager/Settings/3";
    const WIRED_IP4: &str = "/org/freedesktop/NetworkManager/IP4Config/1";
    const MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager">
  <method name="ActivateConnection">
    <arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
  <method name="AddAndActivateConnection">
    <arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="in"/>
    <arg type="o" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="DeactivateConnection"><arg type="o" direction="in"/></method>
  <property name="Devices" type="ao" access="read"/>
  <property name="ActiveConnections" type="ao" access="read"/>
  <property name="WirelessEnabled" type="b" access="readwrite"/>
</interface></node>"#;
    const DEVICE_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device">
  <method name="Disconnect"/>
  <property name="DeviceType" type="u" access="read"/>
  <property name="State" type="u" access="read"/>
  <property name="Managed" type="b" access="read"/>
  <property name="ActiveConnection" type="o" access="read"/>
  <property name="Udi" type="s" access="read"/>
  <property name="Ip4Config" type="o" access="read"/>
</interface></node>"#;
    const ETHERNET_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device.Wired">
  <property name="Speed" type="u" access="read"/>
</interface></node>"#;
    const IP4_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.IP4Config">
  <property name="AddressData" type="aa{sv}" access="read"/>
  <property name="Gateway" type="s" access="read"/>
  <property name="NameserverData" type="aa{sv}" access="read"/>
</interface></node>"#;
    const NM_BLUETOOTH_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device.Bluetooth">
  <property name="Name" type="s" access="read"/>
</interface></node>"#;
    const WIRELESS_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device.Wireless">
  <property name="AccessPoints" type="ao" access="read"/>
  <property name="ActiveAccessPoint" type="o" access="read"/>
</interface></node>"#;
    const ACCESS_POINT_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.AccessPoint">
  <property name="Ssid" type="ay" access="read"/>
  <property name="Strength" type="y" access="read"/>
  <property name="Flags" type="u" access="read"/>
  <property name="WpaFlags" type="u" access="read"/>
  <property name="RsnFlags" type="u" access="read"/>
</interface></node>"#;
    const ACTIVE_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Connection.Active">
  <property name="Id" type="s" access="read"/>
  <property name="Connection" type="o" access="read"/>
</interface></node>"#;
    const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings">
  <method name="ListConnections"><arg type="ao" direction="out"/></method>
</interface></node>"#;
    const CONNECTION_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings.Connection">
  <method name="GetSettings"><arg type="a{sa{sv}}" direction="out"/></method>
  <method name="GetSecrets"><arg type="s" direction="in"/><arg type="a{sa{sv}}" direction="out"/></method>
  <method name="Update"><arg type="a{sa{sv}}" direction="in"/></method>
  <method name="Delete"/>
</interface></node>"#;

    const AIRPLANE_SWITCH: (i32, i32) = (840, 98);
    const USB_SWITCH: (i32, i32) = (840, 231);
    const USB_DETAILS: (i32, i32) = (792, 231);
    const PROXY_MODE: i32 = 521;
    const HTTP_PROXY: (i32, i32) = (600, 577);
    const VIRTUAL_NETWORK: (i32, i32) = (600, 656);
    const VIRTUAL_MACHINE: (i32, i32) = (600, 711);
    const CONNECT_ON_ITS_OWN: (i32, i32) = (649, 632);
    const PHONE_SWITCH: (i32, i32) = (840, 286);
    const WIFI_SWITCH: (i32, i32) = (853, 87);
    const HOME_ROW: (i32, i32) = (600, 137);
    const OFFICE_ROW: (i32, i32) = (600, 192);
    const CAFE_ROW: (i32, i32) = (600, 247);
    const HOME_DETAILS: (i32, i32) = (844, 437);
    const OTHER_NETWORK: (i32, i32) = (600, 307);
    const METERED_SWITCH: (i32, i32) = (649, 478);
    const SHOW_PASSWORD: (i32, i32) = (636, 610);
    const FORGET_HOME: (i32, i32) = (479, 728);
    const JOIN_HIDDEN: (i32, i32) = (653, 455);
    const WORK_SWITCH: (i32, i32) = (840, 404);
    const WORK_DETAILS: (i32, i32) = (792, 404);
    const REMOVE_WORK: (i32, i32) = (479, 639);
    const BLUETOOTH_SWITCH: (i32, i32) = (853, 92);
    const HEADPHONES_ROW: (i32, i32) = (600, 153);
    const HEADPHONES_DETAILS: (i32, i32) = (844, 153);
    const COMPUTER_NAME: (i32, i32) = (600, 231);
    const SPEAKER_ROW: (i32, i32) = (600, 365);
    const TRUSTED_SWITCH: (i32, i32) = (640, 688);
    const FORGET_HEADPHONES: (i32, i32) = (478, 760);
    const TAILSCALE_SWITCH: (i32, i32) = (853, 471);
    const EXIT_NODE: (i32, i32) = (830, 570);
    const ROUTER_CHOICE: (i32, i32) = (832, 652);

    const ADAPTER: &str = "/org/bluez/hci0";
    const HEADPHONES: &str = "/org/bluez/hci0/dev_00_11_22_33_44_55";
    const SPEAKER: &str = "/org/bluez/hci0/dev_66_77_88_99_AA_BB";
    const OBJECT_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.DBus.ObjectManager">
  <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
</interface></node>"#;
    const ADAPTER_XML: &str = r#"<node><interface name="org.bluez.Adapter1">
  <method name="StartDiscovery"/>
  <method name="StopDiscovery"/>
  <method name="RemoveDevice"><arg type="o" direction="in"/></method>
  <property name="Powered" type="b" access="readwrite"/>
  <property name="Alias" type="s" access="readwrite"/>
  <property name="Discoverable" type="b" access="readwrite"/>
</interface></node>"#;
    const DEVICE_BLUETOOTH_XML: &str = r#"<node><interface name="org.bluez.Device1">
  <method name="Connect"/>
  <method name="Disconnect"/>
  <method name="Pair"/>
  <property name="Alias" type="s" access="readwrite"/>
  <property name="Trusted" type="b" access="readwrite"/>
</interface></node>"#;

    fn path(path: &str) -> ObjectPath {
        ObjectPath::try_from(path.to_owned()).unwrap()
    }

    fn paths(list: &[&str]) -> Variant {
        list.iter()
            .map(|each| path(each))
            .collect::<Vec<_>>()
            .to_variant()
    }

    fn access_point(name: &str, strength: u8, secured: bool) -> [(&'static str, Variant); 5] {
        [
            ("Ssid", name.as_bytes().to_vec().to_variant()),
            ("Strength", strength.to_variant()),
            ("Flags", u32::from(secured).to_variant()),
            ("WpaFlags", 0u32.to_variant()),
            ("RsnFlags", 0u32.to_variant()),
        ]
    }

    fn network_manager(session: &Session) -> Service {
        let builder = Service::builder("org.freedesktop.NetworkManager")
            .object_with_properties(
                NM,
                MANAGER_XML,
                &[
                    ("Devices", paths(&[PORT, WIRED, PHONE, WIFI])),
                    ("ActiveConnections", paths(&[ACTIVE])),
                    ("WirelessEnabled", true.to_variant()),
                ],
                |call, _| Ok(manager_called(call)),
            )
            .object_with_properties(
                WIRED,
                DEVICE_XML,
                &[
                    ("DeviceType", 1u32.to_variant()),
                    ("State", 100u32.to_variant()),
                    ("Managed", true.to_variant()),
                    ("ActiveConnection", path(ACTIVE).to_variant()),
                    (
                        "Udi",
                        "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/net/usb0"
                            .to_variant(),
                    ),
                    ("Ip4Config", path(WIRED_IP4).to_variant()),
                ],
                |_, _| Ok(None),
            )
            .properties(
                PORT,
                DEVICE_XML,
                &[
                    ("DeviceType", 1u32.to_variant()),
                    ("State", 20u32.to_variant()),
                    ("Managed", true.to_variant()),
                    ("ActiveConnection", path("/").to_variant()),
                    (
                        "Udi",
                        "/sys/devices/pci0000:00/0000:00:1f.6/net/enp0s31f6".to_variant(),
                    ),
                ],
            )
            .properties(
                PHONE,
                DEVICE_XML,
                &[
                    ("DeviceType", 5u32.to_variant()),
                    ("State", 30u32.to_variant()),
                    ("Managed", true.to_variant()),
                    ("ActiveConnection", path("/").to_variant()),
                ],
            )
            .properties(PHONE, NM_BLUETOOTH_XML, &[("Name", "Pixel".to_variant())])
            .properties(
                WIFI,
                DEVICE_XML,
                &[
                    ("DeviceType", 2u32.to_variant()),
                    ("State", 30u32.to_variant()),
                    ("Managed", true.to_variant()),
                    ("ActiveConnection", path("/").to_variant()),
                ],
            )
            .properties(
                WIFI,
                WIRELESS_XML,
                &[
                    ("AccessPoints", paths(&[HOME, CAFE, OFFICE])),
                    ("ActiveAccessPoint", path("/").to_variant()),
                ],
            )
            .properties(HOME, ACCESS_POINT_XML, &access_point("Home", 80, true))
            .properties(CAFE, ACCESS_POINT_XML, &access_point("Cafe", 40, false))
            .properties(OFFICE, ACCESS_POINT_XML, &access_point("Office", 60, true))
            .properties(
                ACTIVE,
                ACTIVE_XML,
                &[
                    ("Id", "Wired connection 1".to_variant()),
                    ("Connection", path(SAVED_WIRED).to_variant()),
                ],
            )
            .object(&format!("{NM}/Settings"), SETTINGS_XML, |_| {
                Ok(Some(
                    (vec![path(SAVED_HOME), path(SAVED_WORK)],).to_variant(),
                ))
            });
        wired(home(work(builder))).start(session.system_bus().address())
    }

    fn wired(builder: ServiceBuilder) -> ServiceBuilder {
        let address = |address: &str| HashMap::from([("address", address.to_variant())]);
        builder
            .properties(WIRED, ETHERNET_XML, &[("Speed", 1000u32.to_variant())])
            .properties(
                WIRED_IP4,
                IP4_XML,
                &[
                    ("AddressData", vec![address("192.168.1.20")].to_variant()),
                    ("Gateway", "192.168.1.1".to_variant()),
                    ("NameserverData", vec![address("192.168.1.1")].to_variant()),
                ],
            )
            .object(SAVED_WIRED, CONNECTION_XML, |call| {
                Ok((call.method == "GetSettings").then(|| {
                    let settings: HashMap<&str, HashMap<&str, Variant>> = HashMap::from([(
                        "connection",
                        HashMap::from([
                            ("id", "Wired connection 1".to_variant()),
                            ("type", "802-3-ethernet".to_variant()),
                        ]),
                    )]);
                    (settings,).to_variant()
                }))
            })
    }

    fn home(builder: ServiceBuilder) -> ServiceBuilder {
        builder.object(SAVED_HOME, CONNECTION_XML, |call| {
            let settings: HashMap<&str, HashMap<&str, Variant>> = match call.method.as_str() {
                "GetSettings" => HashMap::from([
                    (
                        "connection",
                        HashMap::from([
                            ("id", "Home".to_variant()),
                            ("type", "802-11-wireless".to_variant()),
                        ]),
                    ),
                    (
                        "802-11-wireless",
                        HashMap::from([("ssid", b"Home".to_vec().to_variant())]),
                    ),
                    (
                        "802-11-wireless-security",
                        HashMap::from([("key-mgmt", "wpa-psk".to_variant())]),
                    ),
                ]),
                "GetSecrets" => HashMap::from([(
                    "802-11-wireless-security",
                    HashMap::from([("psk", "correct horse".to_variant())]),
                )]),
                _ => return Ok(None),
            };
            Ok(Some((settings,).to_variant()))
        })
    }

    fn manager_called(call: &meridian_testing::Call) -> Option<Variant> {
        match call.method.as_str() {
            "ActivateConnection" => Some((path(ACTIVE),).to_variant()),
            "DeactivateConnection" => None,
            _ => Some((path(SAVED_HOME), path(ACTIVE)).to_variant()),
        }
    }

    fn work(builder: ServiceBuilder) -> ServiceBuilder {
        builder.object(SAVED_WORK, CONNECTION_XML, |call| {
            Ok((call.method == "GetSettings").then(|| {
                let settings: HashMap<&str, HashMap<&str, Variant>> = HashMap::from([(
                    "connection",
                    HashMap::from([
                        ("id", "Work".to_variant()),
                        ("type", "wireguard".to_variant()),
                    ]),
                )]);
                (settings,).to_variant()
            }))
        })
    }

    fn bluez(session: &Session) -> Service {
        let adapter = [
            ("Powered", true.to_variant()),
            ("Alias", "Desk".to_variant()),
            ("Discoverable", false.to_variant()),
        ];
        let managed = |interface: &str, properties: &[(&str, Variant)]| {
            HashMap::from([(
                interface.to_owned(),
                properties
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), value.clone()))
                    .collect::<HashMap<String, Variant>>(),
            )])
        };
        let objects = HashMap::from([
            (path(ADAPTER), managed("org.bluez.Adapter1", &adapter)),
            (
                path(HEADPHONES),
                [
                    managed(
                        "org.bluez.Device1",
                        &[
                            ("Alias", "Headphones".to_variant()),
                            ("Name", "Headphones".to_variant()),
                            ("Address", "00:11:22:33:44:55".to_variant()),
                            ("Paired", true.to_variant()),
                            ("Connected", false.to_variant()),
                            ("Trusted", false.to_variant()),
                            ("Icon", "audio-headphones".to_variant()),
                        ],
                    ),
                    managed("org.bluez.Battery1", &[("Percentage", 80u8.to_variant())]),
                ]
                .into_iter()
                .flatten()
                .collect(),
            ),
            (
                path(SPEAKER),
                managed(
                    "org.bluez.Device1",
                    &[
                        ("Alias", "Speaker".to_variant()),
                        ("Name", "Speaker".to_variant()),
                        ("Paired", false.to_variant()),
                        ("Connected", false.to_variant()),
                    ],
                ),
            ),
        ]);
        // The adapter as it is now, once the service has it.
        let live: Arc<Mutex<Option<Properties>>> = Arc::default();
        let read = Arc::clone(&live);
        let service = Service::builder("org.bluez")
            .object("/", OBJECT_MANAGER_XML, move |_| {
                let mut objects = objects.clone();
                if let Some(now) = read.lock().unwrap().as_ref() {
                    let kept = objects
                        .get_mut(&path(ADAPTER))
                        .and_then(|interfaces| interfaces.get_mut("org.bluez.Adapter1"))
                        .expect("the adapter");
                    for (name, value) in kept.iter_mut() {
                        *value = now.get(name).unwrap_or_else(|| value.clone());
                    }
                }
                Ok(Some((objects,).to_variant()))
            })
            .object_with_properties(ADAPTER, ADAPTER_XML, &adapter, |_, _| Ok(None))
            .object_with_properties(
                HEADPHONES,
                DEVICE_BLUETOOTH_XML,
                &[
                    ("Alias", "Headphones".to_variant()),
                    ("Trusted", false.to_variant()),
                ],
                |_, _| Ok(None),
            )
            .object_with_properties(
                SPEAKER,
                DEVICE_BLUETOOTH_XML,
                &[
                    ("Alias", "Speaker".to_variant()),
                    ("Trusted", false.to_variant()),
                ],
                |_, _| Ok(None),
            )
            .start(session.system_bus().address());
        live.lock()
            .unwrap()
            .replace(service.properties_of(ADAPTER, "org.bluez.Adapter1").clone());
        service
    }

    struct Page {
        settings: Settings,
        network: Service,
        bluetooth: Service,
    }

    fn open(page: super::Page) -> Page {
        open_prepared(page, |_| {})
    }

    const TAILNET: &str = r#"{"BackendState": "Running",
        "Self": {"HostName": "desk", "DNSName": "desk.example.ts.net.", "TailscaleIPs": ["100.64.0.1"]},
        "Peer": {
            "a": {"ID": "n2", "DNSName": "router.example.ts.net.", "Online": true, "ExitNodeOption": true},
            "b": {"ID": "n3", "DNSName": "phone.example.ts.net.", "Online": true}
        }}"#;

    fn open_with_tailscale(operator: bool) -> (Page, Tailscaled) {
        let mut tailscaled = None;
        let page = open_prepared(super::Page::Network, |session| {
            tailscaled = Some(Tailscaled::start(session, TAILNET, operator));
        });
        let tailscaled = tailscaled.unwrap();
        wait_until("Tailscale read", || tailscaled.reads() > 0);
        page.settings.session.compositor().settle();
        (page, tailscaled)
    }

    fn open_prepared(page: super::Page, prepare: impl FnOnce(&Session)) -> Page {
        let mut services = Vec::new();
        let settings = Settings::prepared(
            Session::builder().size(1600, 1100).system_bus(),
            |session| {
                services.push(network_manager(session));
                services.push(bluez(session));
                // No virtual networks, whatever this computer has.
                fake_virsh(session, "#!/bin/sh\nexit 1\n");
                prepare(session);
            },
        )
        .tall(1100);
        settings.open(page);
        let bluetooth = services.pop().unwrap();
        let network = services.pop().unwrap();
        // The last each is asked before the page shows what it has.
        if matches!(page, super::Page::Bluetooth) {
            wait_until("the devices read", || {
                !bluetooth.calls_to("GetManagedObjects").is_empty()
            });
        } else {
            wait_until("the networks read", || {
                !network.calls_to("GetSettings").is_empty()
            });
        }
        settings.session.compositor().settle();
        Page {
            settings,
            network,
            bluetooth,
        }
    }

    #[track_caller]
    fn wait_call(service: &Service, path: &str, method: &str) -> Variant {
        wait_until(&format!("{method} called on {path}"), || {
            service
                .calls_to(method)
                .iter()
                .any(|call| call.path == path)
        });
        service
            .calls_to(method)
            .into_iter()
            .find(|call| call.path == path)
            .unwrap()
            .parameters
    }

    #[track_caller]
    fn wait_set(service: &Service, path: &str, name: &str, value: &Variant) {
        wait_until(&format!("{name} set to {value}"), || {
            service.calls_to("Set").iter().any(|call| {
                call.path == path
                    && call.parameters.get::<(String, Variant)>()
                        == Some((name.to_owned(), value.clone()))
            })
        });
    }

    fn joined(page: &Page) -> (HashMap<String, HashMap<String, Variant>>, String, String) {
        let (settings, device, point): (
            HashMap<String, HashMap<String, Variant>>,
            ObjectPath,
            ObjectPath,
        ) = wait_call(&page.network, NM, "AddAndActivateConnection")
            .get()
            .unwrap();
        (settings, device.to_string(), point.to_string())
    }

    #[test]
    fn a_vpn_brought_up() {
        let page = open(super::Page::Network);
        page.settings.click(WORK_SWITCH.0, WORK_SWITCH.1);
        let (saved, _, _): (ObjectPath, ObjectPath, ObjectPath) =
            wait_call(&page.network, NM, "ActivateConnection")
                .get()
                .unwrap();
        assert_eq!(saved.as_str(), SAVED_WORK);
    }

    #[test]
    fn a_cable_s_connection_kept_from_joining_by_itself() {
        let page = open(super::Page::Network);
        page.settings.click(USB_DETAILS.0, USB_DETAILS.1);
        wait_call(&page.network, SAVED_WIRED, "GetSettings");
        page.settings.session.compositor().settle();
        page.settings
            .click(CONNECT_ON_ITS_OWN.0, CONNECT_ON_ITS_OWN.1);
        let (settings,): (HashMap<String, HashMap<String, Variant>>,) =
            wait_call(&page.network, SAVED_WIRED, "Update")
                .get()
                .unwrap();
        assert_eq!(
            settings["connection"]["autoconnect"].get::<bool>(),
            Some(false)
        );
    }

    fn fake_virsh(session: &Session, script: &str) {
        let bin = session.directory().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("virsh"), script).unwrap();
        std::fs::set_permissions(
            bin.join("virsh"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
    }

    const VIRSH: &str = r#"#!/bin/sh
shift 3
case "$1" in
net-list) echo default ;;
net-info) printf 'Name: default\nActive: yes\nBridge: virbr0\n' ;;
net-dumpxml) echo "<network><ip address='192.168.122.1' netmask='255.255.255.0'/></network>" ;;
list) echo fedora ;;
domiflist) printf ' Interface Type Source Model MAC\n----\n vnet0 network default virtio 52:54:00:00:00:01\n' ;;
esac
"#;

    #[test]
    fn a_virtual_network_shows_its_machines() {
        let page = open_prepared(super::Page::Network, |session| fake_virsh(session, VIRSH));
        let compositor = page.settings.session.compositor();
        let under = |image: &meridian_testing::Image| {
            (VIRTUAL_MACHINE.0 - 100..VIRTUAL_MACHINE.0 + 100)
                .map(|x| image.pixel(x, VIRTUAL_MACHINE.1))
                .collect::<Vec<_>>()
        };
        // Listed once the page is shown and libvirt read.
        wait_until("the network listed", || {
            let shot = compositor.screenshot();
            shot.pixel(VIRTUAL_NETWORK.0, VIRTUAL_NETWORK.1)
                != shot.pixel(VIRTUAL_NETWORK.0, VIRTUAL_NETWORK.1 + 200)
        });
        compositor.settle();
        let folded = under(&compositor.screenshot());
        page.settings.click(VIRTUAL_NETWORK.0, VIRTUAL_NETWORK.1);
        wait_until("Fedora under it", || {
            under(&compositor.screenshot()) != folded
        });
    }

    #[test]
    fn airplane_mode_is_switched_on_the_network_page() {
        let page = open(super::Page::Network);
        let airplane_mode = || {
            (page.settings.session.config())
                .get::<groups::Toggles>()
                .airplane_mode
        };
        page.settings.click(AIRPLANE_SWITCH.0, AIRPLANE_SWITCH.1);
        wait_until("Airplane Mode on", airplane_mode);
        page.settings.click(AIRPLANE_SWITCH.0, AIRPLANE_SWITCH.1);
        wait_until("Airplane Mode off", || !airplane_mode());
    }

    #[test]
    fn a_proxy_found_automatically() {
        let page = open(super::Page::Network);
        // From Off, the item chosen.
        page.settings.pick(PROXY_MODE, &["Down"]);
        page.settings
            .wait_value("org.gnome.system.proxy", "mode", "'auto'");
    }

    #[test]
    fn a_proxy_given_by_hand() {
        let page = open(super::Page::Network);
        page.settings
            .set("org.gnome.system.proxy", "mode", "'manual'");
        page.settings.session.compositor().settle();
        page.settings.click(HTTP_PROXY.0, HTTP_PROXY.1);
        page.settings
            .session
            .compositor()
            .type_text("proxy.example.com:3128");
        page.settings.keys(&["Return"]);
        page.settings
            .wait_value("org.gnome.system.proxy.http", "host", "'proxy.example.com'");
        assert_eq!(
            page.settings.get("org.gnome.system.proxy.http", "port"),
            "3128"
        );
    }

    #[test]
    fn a_vpn_removed() {
        let page = open(super::Page::Network);
        page.settings.click(WORK_DETAILS.0, WORK_DETAILS.1);
        wait_call(&page.network, SAVED_WORK, "GetSettings");
        page.settings.session.compositor().settle();
        page.settings.click(REMOVE_WORK.0, REMOVE_WORK.1);
        wait_call(&page.network, SAVED_WORK, "Delete");
    }

    #[test]
    fn wifi_switched_off() {
        let page = open(super::Page::Wifi);
        page.settings.click(WIFI_SWITCH.0, WIFI_SWITCH.1);
        assert_eq!(
            wait_call(&page.network, NM, "Set").get::<(String, Variant)>(),
            Some(("WirelessEnabled".to_owned(), false.to_variant()))
        );
    }

    #[test]
    fn a_known_network_joined_as_saved() {
        let page = open(super::Page::Wifi);
        page.settings.click(HOME_ROW.0, HOME_ROW.1);
        let (saved, device, point): (ObjectPath, ObjectPath, ObjectPath) =
            wait_call(&page.network, NM, "ActivateConnection")
                .get()
                .unwrap();
        assert_eq!(
            (saved.as_str(), device.as_str(), point.as_str()),
            (SAVED_HOME, WIFI, HOME)
        );
    }

    #[test]
    fn an_open_network_joined() {
        let page = open(super::Page::Wifi);
        page.settings.click(CAFE_ROW.0, CAFE_ROW.1);
        let (settings, device, point) = joined(&page);
        assert!(settings.is_empty());
        assert_eq!((device.as_str(), point.as_str()), (WIFI, CAFE));
    }

    #[test]
    fn a_network_joined_with_its_password() {
        let page = open(super::Page::Wifi);
        page.settings.click_to_open(OFFICE_ROW.0, OFFICE_ROW.1);
        page.settings
            .session
            .compositor()
            .type_text("correct horse");
        page.settings.session.compositor().settle();
        page.settings.keys(&["Return"]);
        let (settings, device, point) = joined(&page);
        let security = &settings["802-11-wireless-security"];
        assert_eq!(security["psk"].str(), Some("correct horse"));
        assert_eq!(security["key-mgmt"].str(), Some("wpa-psk"));
        assert_eq!((device.as_str(), point.as_str()), (WIFI, OFFICE));
    }

    fn open_home_details(page: &Page) {
        page.settings.click(HOME_DETAILS.0, HOME_DETAILS.1);
        wait_call(&page.network, SAVED_HOME, "GetSettings");
        page.settings.session.compositor().settle();
    }

    #[test]
    fn a_known_network_forgotten() {
        let page = open(super::Page::Wifi);
        open_home_details(&page);
        page.settings.click(FORGET_HOME.0, FORGET_HOME.1);
        wait_call(&page.network, SAVED_HOME, "Delete");
    }

    #[test]
    fn a_known_network_made_metered() {
        let page = open(super::Page::Wifi);
        open_home_details(&page);
        page.settings.click(METERED_SWITCH.0, METERED_SWITCH.1);
        let (settings,): (HashMap<String, HashMap<String, Variant>>,) =
            wait_call(&page.network, SAVED_HOME, "Update")
                .get()
                .unwrap();
        assert_eq!(settings["connection"]["metered"].get::<i32>(), Some(1));
        // The rest is written back as it was saved.
        assert_eq!(
            settings["802-11-wireless"]["ssid"].get::<Vec<u8>>(),
            Some(b"Home".to_vec())
        );
    }

    #[test]
    fn a_known_network_s_password_shown() {
        let page = open(super::Page::Wifi);
        open_home_details(&page);
        page.settings.click(SHOW_PASSWORD.0, SHOW_PASSWORD.1);
        let (setting,): (String,) = wait_call(&page.network, SAVED_HOME, "GetSecrets")
            .get()
            .unwrap();
        assert_eq!(setting, "802-11-wireless-security");
    }

    #[test]
    fn a_hidden_network_joined() {
        let page = open(super::Page::Wifi);
        page.settings
            .click_to_open(OTHER_NETWORK.0, OTHER_NETWORK.1);
        page.settings.session.compositor().type_text("Attic");
        page.settings.session.compositor().settle();
        page.settings.click(JOIN_HIDDEN.0, JOIN_HIDDEN.1);
        let (settings, device, point) = joined(&page);
        let wireless = &settings["802-11-wireless"];
        assert_eq!(wireless["ssid"].get::<Vec<u8>>(), Some(b"Attic".to_vec()));
        assert_eq!(wireless["hidden"].get::<bool>(), Some(true));
        assert!(!settings.contains_key("802-11-wireless-security"));
        assert_eq!((device.as_str(), point.as_str()), (WIFI, "/"));
    }

    #[test]
    fn bluetooth_turned_off() {
        let page = open(super::Page::Bluetooth);
        page.settings.click(BLUETOOTH_SWITCH.0, BLUETOOTH_SWITCH.1);
        wait_set(&page.bluetooth, ADAPTER, "Powered", &false.to_variant());
    }

    #[test]
    fn paired_headphones_connected() {
        let page = open(super::Page::Bluetooth);
        page.settings.click(HEADPHONES_ROW.0, HEADPHONES_ROW.1);
        wait_call(&page.bluetooth, HEADPHONES, "Connect");
    }

    #[test]
    fn paired_headphones_forgotten() {
        let page = open(super::Page::Bluetooth);
        page.settings
            .click_to_open(HEADPHONES_DETAILS.0, HEADPHONES_DETAILS.1);
        page.settings
            .click(FORGET_HEADPHONES.0, FORGET_HEADPHONES.1);
        let (device,): (ObjectPath,) = wait_call(&page.bluetooth, ADAPTER, "RemoveDevice")
            .get()
            .unwrap();
        assert_eq!(device.as_str(), HEADPHONES);
    }

    #[test]
    fn paired_headphones_trusted() {
        let page = open(super::Page::Bluetooth);
        page.settings
            .click_to_open(HEADPHONES_DETAILS.0, HEADPHONES_DETAILS.1);
        page.settings.click(TRUSTED_SWITCH.0, TRUSTED_SWITCH.1);
        assert_eq!(
            wait_call(&page.bluetooth, HEADPHONES, "Set").get::<(String, Variant)>(),
            Some(("Trusted".to_owned(), true.to_variant()))
        );
    }

    #[test]
    fn the_computer_renamed() {
        let page = open(super::Page::Bluetooth);
        page.settings.click(COMPUTER_NAME.0, COMPUTER_NAME.1);
        page.settings
            .keys(&["End", "BackSpace", "BackSpace", "BackSpace", "BackSpace"]);
        page.settings.session.compositor().type_text("Studio");
        page.settings.keys(&["Return"]);
        wait_set(&page.bluetooth, ADAPTER, "Alias", &"Studio".to_variant());
    }

    #[test]
    fn a_name_left_unapplied_shows_its_pencil_again() {
        let page = open(super::Page::Bluetooth);
        let pencil = |settings: &Settings| {
            let shot = settings.session.compositor().screenshot();
            (790..820).any(|x| (215..245).any(|y| shot.pixel(x, y)[0] < 100))
        };
        page.settings.click(COMPUTER_NAME.0, COMPUTER_NAME.1);
        page.settings.session.compositor().type_text("x");
        page.settings.session.compositor().settle();
        assert!(!pencil(&page.settings), "a pencil while typed in");
        page.settings.keys(&["Tab"]);
        wait_until("the pencil back", || pencil(&page.settings));
    }

    #[test]
    fn visible_while_open() {
        let page = open(super::Page::Bluetooth);
        wait_set(&page.bluetooth, ADAPTER, "Discoverable", &true.to_variant());
    }

    #[test]
    fn hidden_again_as_the_window_closes() {
        let mut page = open(super::Page::Bluetooth);
        wait_set(&page.bluetooth, ADAPTER, "Discoverable", &true.to_variant());
        page.settings
            .session
            .compositor()
            .close(page.settings.window);
        assert!(page.settings.app.wait().success());
        wait_set(
            &page.bluetooth,
            ADAPTER,
            "Discoverable",
            &false.to_variant(),
        );
    }

    #[test]
    fn visible_again_once_bluez_hides_it() {
        let page = open(super::Page::Bluetooth);
        wait_set(&page.bluetooth, ADAPTER, "Discoverable", &true.to_variant());
        let adapter = page.bluetooth.properties_of(ADAPTER, "org.bluez.Adapter1");
        adapter.set("Discoverable", true.to_variant());
        // Read as visible, past the page's wait for changes to settle.
        std::thread::sleep(std::time::Duration::from_millis(500));
        // BlueZ's discoverable timeout running out.
        adapter.set("Discoverable", false.to_variant());
        wait_until("visibility asked again", || {
            page.bluetooth
                .calls_to("Set")
                .iter()
                .filter(|call| {
                    call.path == ADAPTER
                        && call.parameters.get::<(String, Variant)>()
                            == Some(("Discoverable".to_owned(), true.to_variant()))
                })
                .count()
                == 2
        });
    }

    #[test]
    fn a_speaker_nearby_paired_and_connected() {
        let page = open(super::Page::Bluetooth);
        page.settings.click(SPEAKER_ROW.0, SPEAKER_ROW.1);
        wait_call(&page.bluetooth, SPEAKER, "Connect");
        let calls: Vec<_> = page
            .bluetooth
            .calls()
            .into_iter()
            .filter(|call| call.path == SPEAKER)
            .map(|call| call.method)
            .collect();
        assert_eq!(calls, ["Pair", "Set", "Connect"]);
    }

    #[test]
    fn looked_around_while_open() {
        let page = open(super::Page::Bluetooth);
        wait_call(&page.bluetooth, ADAPTER, "StartDiscovery");
    }

    #[test]
    fn tailscale_brought_down() {
        let (page, tailscaled) = open_with_tailscale(true);
        page.settings.click(TAILSCALE_SWITCH.0, TAILSCALE_SWITCH.1);
        wait_until("Tailscale asked down", || {
            tailscaled
                .edits()
                .iter()
                .any(|edit| edit.contains(r#""WantRunning":false"#))
        });
    }

    #[test]
    fn tailscale_shown_as_it_is_once_refused() {
        let (page, tailscaled) = open_with_tailscale(true);
        tailscaled.refuse_edits();
        let before = tailscaled.reads();
        page.settings.click(TAILSCALE_SWITCH.0, TAILSCALE_SWITCH.1);
        wait_until("Tailscale read again", || tailscaled.reads() > before);
    }

    #[test]
    fn an_exit_node_chosen() {
        let (page, tailscaled) = open_with_tailscale(true);
        page.settings.click_to_open(EXIT_NODE.0, EXIT_NODE.1);
        page.settings.click(ROUTER_CHOICE.0, ROUTER_CHOICE.1);
        wait_until("Router asked for", || {
            tailscaled
                .edits()
                .iter()
                .any(|edit| edit.contains(r#""ExitNodeID":"n2""#))
        });
    }

    #[test]
    fn a_phone_sharing_over_usb_is_taken_down() {
        let page = open(super::Page::Network);
        page.settings.click(USB_SWITCH.0, USB_SWITCH.1);
        wait_call(&page.network, WIRED, "Disconnect");
    }

    #[test]
    fn a_phone_is_brought_up_over_bluetooth() {
        let page = open(super::Page::Network);
        page.settings.click(PHONE_SWITCH.0, PHONE_SWITCH.1);
        let (_, device, _): (ObjectPath, ObjectPath, ObjectPath) =
            wait_call(&page.network, NM, "ActivateConnection")
                .get()
                .unwrap();
        assert_eq!(device.as_str(), PHONE);
    }
}

mod mobile_network {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    use glib::{Variant, prelude::*, variant::ObjectPath};
    use meridian_config::groups::{AccessPoint, MobileNetwork};
    use meridian_testing::{ICCID, MODEM_PATH, ModemManager, NETWORKS, PIN};

    use super::*;

    fn mine(apn: &str) -> AccessPoint {
        AccessPoint {
            operator: "26201".to_owned(),
            name: "Mine".to_owned(),
            apn: apn.to_owned(),
            ..AccessPoint::default()
        }
    }

    const NM: &str = "/org/freedesktop/NetworkManager";
    const DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/1";
    const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
    const SAVED: &str = "/org/freedesktop/NetworkManager/Settings/1";
    const ADDED: &str = "/org/freedesktop/NetworkManager/Settings/2";
    const MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager">
  <method name="ActivateConnection">
    <arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
  <property name="Devices" type="ao" access="read"/>
  <property name="ActiveConnections" type="ao" access="read"/>
  <property name="WirelessEnabled" type="b" access="readwrite"/>
</interface></node>"#;
    const DEVICE_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device">
  <method name="Disconnect"/>
  <property name="Autoconnect" type="b" access="readwrite"/>
  <property name="DeviceType" type="u" access="read"/>
  <property name="State" type="u" access="read"/>
  <property name="Managed" type="b" access="read"/>
  <property name="ActiveConnection" type="o" access="read"/>
  <property name="Udi" type="s" access="read"/>
</interface></node>"#;
    const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings">
  <method name="ListConnections"><arg type="ao" direction="out"/></method>
  <method name="AddConnection">
    <arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="out"/>
  </method>
</interface></node>"#;
    const SAVED_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings.Connection">
  <method name="GetSettings"><arg type="a{sa{sv}}" direction="out"/></method>
  <method name="Update"><arg type="a{sa{sv}}" direction="in"/></method>
  <method name="Delete"/>
</interface></node>"#;

    type Saved = HashMap<String, HashMap<String, Variant>>;

    fn path(path: &str) -> ObjectPath {
        ObjectPath::try_from(path.to_owned()).unwrap()
    }

    type Kept = Arc<Mutex<Vec<(String, Variant)>>>;

    fn saved(builder: ServiceBuilder, at: &'static str, kept: &Kept) -> ServiceBuilder {
        let kept = Arc::clone(kept);
        builder.object_with_properties(at, SAVED_XML, &[], move |call, properties| {
            let mut kept = kept.lock().unwrap();
            let place = kept.iter().position(|(path, _)| path == at);
            let answer = match (call.method.as_str(), place) {
                ("GetSettings", Some(place)) => {
                    return Ok(Some(Variant::tuple_from_iter([kept[place].1.clone()])));
                }
                ("Update", Some(place)) => {
                    kept[place].1 = call.parameters.child_value(0);
                    Ok(None)
                }
                ("Delete", Some(place)) => {
                    kept.remove(place);
                    Ok(None)
                }
                _ => Err((
                    "org.freedesktop.DBus.Error.UnknownObject".to_owned(),
                    format!("no connection at {at}"),
                )),
            };
            // Whoever follows the service reads it again.
            properties.set("Unsaved", false.to_variant());
            answer
        })
    }

    fn network_manager(session: &Session, set_up: bool) -> (Service, Kept) {
        let settings: Saved = HashMap::from([
            (
                "connection".to_owned(),
                HashMap::from([
                    ("id".to_owned(), "Home Mobile".to_variant()),
                    ("type".to_owned(), "gsm".to_variant()),
                ]),
            ),
            (
                "gsm".to_owned(),
                HashMap::from([
                    ("apn".to_owned(), "internet".to_variant()),
                    ("sim-id".to_owned(), ICCID.to_variant()),
                    ("home-only".to_owned(), true.to_variant()),
                ]),
            ),
        ]);
        let kept: Kept = Arc::new(Mutex::new(
            set_up
                .then(|| (SAVED.to_owned(), settings.to_variant()))
                .into_iter()
                .collect(),
        ));
        let (listed, added) = (Arc::clone(&kept), Arc::clone(&kept));
        let builder = Service::builder("org.freedesktop.NetworkManager")
            .object_with_properties(
                NM,
                MANAGER_XML,
                &[
                    ("Devices", vec![path(DEVICE)].to_variant()),
                    ("ActiveConnections", Vec::<ObjectPath>::new().to_variant()),
                    ("WirelessEnabled", true.to_variant()),
                ],
                |_, _| Ok(Some((path("/"),).to_variant())),
            )
            .object_with_properties(
                DEVICE,
                DEVICE_XML,
                &[
                    ("DeviceType", 8u32.to_variant()),
                    ("State", 100u32.to_variant()),
                    ("Managed", true.to_variant()),
                    ("ActiveConnection", path("/").to_variant()),
                    ("Udi", MODEM_PATH.to_variant()),
                ],
                |_, properties| {
                    properties.set("State", 30u32.to_variant());
                    Ok(None)
                },
            )
            .object_with_properties(SETTINGS_PATH, SETTINGS_XML, &[], move |call, properties| {
                if call.method == "ListConnections" {
                    let paths: Vec<ObjectPath> = (listed.lock().unwrap().iter())
                        .map(|(saved, _)| path(saved))
                        .collect();
                    return Ok(Some((paths,).to_variant()));
                }
                (added.lock().unwrap()).push((ADDED.to_owned(), call.parameters.child_value(0)));
                properties.set("CanModify", true.to_variant());
                Ok(Some((path(ADDED),).to_variant()))
            });
        let service =
            saved(saved(builder, SAVED, &kept), ADDED, &kept).start(session.system_bus().address());
        (service, kept)
    }

    struct Page {
        settings: Settings,
        network: Service,
        modem: Option<ModemManager>,
        kept: Kept,
    }

    impl Page {
        fn own_points(&self) -> Vec<AccessPoint> {
            (self.settings.session.config())
                .get::<MobileNetwork>()
                .access_points
        }

        fn setting(&self, at: &str, group: &str, key: &str) -> Option<Variant> {
            let kept = self.kept.lock().unwrap();
            let (_, settings) = kept.iter().find(|(path, _)| path == at)?;
            settings.get::<Saved>()?.get(group)?.get(key).cloned()
        }

        fn modem(&self) -> &Service {
            self.modem.as_ref().expect("a modem").service()
        }

        #[track_caller]
        fn wait_told(&self, plain: &meridian_testing::Image) {
            let compositor = self.settings.session.compositor();
            compositor.settle();
            self.settings.wait_still();
            assert!(compositor.screenshot() != *plain, "nothing is told");
            self.settings.keys(&["Escape"]);
            wait_until("the question to close", || {
                compositor.screenshot() == *plain
            });
        }

        fn plain(&self, (x, y): (i32, i32)) -> meridian_testing::Image {
            let compositor = self.settings.session.compositor();
            compositor.move_pointer(x, y);
            compositor.settle();
            self.settings.wait_still();
            compositor.screenshot()
        }

        fn type_at(&self, (x, y): (i32, i32), text: &str) {
            self.settings.click(x, y);
            self.settings.session.compositor().type_text(text);
            self.settings.session.compositor().settle();
        }
    }

    fn started(
        set_up: bool,
        shown: &str,
        modem: impl FnOnce(&Session) -> Option<ModemManager>,
    ) -> Page {
        let mut services = None;
        let settings = Settings::prepared(
            Session::builder().size(1600, 1100).system_bus(),
            |session| {
                operators(session);
                services = Some((network_manager(session, set_up), modem(session)));
            },
        )
        .tall(1100);
        let ((network, kept), modem) = services.unwrap();
        let mut command = settings.session.command(SETTINGS);
        command.arg(shown);
        assert!(command.status().expect("meridian-settings runs").success());
        wait_until("the connections read", || {
            !network.calls_to("ListConnections").is_empty()
        });
        settings.session.compositor().settle();
        Page {
            settings,
            network,
            modem,
            kept,
        }
    }

    fn open_with(set_up: bool, modem: impl FnOnce(&Session) -> ModemManager) -> Page {
        started(set_up, "mobile-network", |session| Some(modem(session)))
    }

    fn open() -> Page {
        open_with(true, ModemManager::start)
    }

    fn operators(session: &Session) {
        let folder = session
            .directory()
            .join("data/mobile-broadband-provider-info");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("serviceproviders.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE serviceproviders SYSTEM "serviceproviders.2.dtd">
<serviceproviders format="2.0"><country code="de"><provider>
  <name>Home Mobile</name>
  <gsm>
    <network-id mcc="262" mnc="01"/>
    <apn value="internet"><name>Contract</name><usage type="internet"/></apn>
    <apn value="prepaid"><name>Prepaid</name><usage type="internet"/><username>pre</username><password>paid</password></apn>
  </gsm>
</provider></country></serviceproviders>"#,
        )
        .unwrap();
    }

    const SIDEBAR_ROW: (i32, i32) = (118, 231);
    const DATA_SWITCH: (i32, i32) = (840, 98);
    const ROAMING_SWITCH: (i32, i32) = (840, 153);
    const NETWORK_TYPE: i32 = 271;
    const OPERATOR: (i32, i32) = (600, 326);
    const ACCESS_POINT: (i32, i32) = (600, 381);
    const LOCK_SWITCH: (i32, i32) = (840, 499);
    const SIM: i32 = 499;
    const CHANGE_PIN: (i32, i32) = (600, 552);
    const UNLOCK: (i32, i32) = (820, 98);
    const AUTOMATIC: (i32, i32) = (480, 491);
    const NEAR_MOBILE: (i32, i32) = (480, 601);
    const SHUT_MOBILE: (i32, i32) = (480, 656);
    const CONTRACT: (i32, i32) = (480, 530);
    const PREPAID: (i32, i32) = (480, 585);
    const ADD_ACCESS_POINT: (i32, i32) = (480, 649);
    const CHANGE_OWN: (i32, i32) = (606, 612);
    const REMOVE_OWN: (i32, i32) = (646, 612);
    const APN_FIELD: (i32, i32) = (478, 561);
    const SAVE: (i32, i32) = (655, 401);
    const NEW_PIN: (i32, i32) = (479, 588);
    const NEW_PIN_AGAIN: (i32, i32) = (479, 643);
    const CHANGE: (i32, i32) = (645, 428);
    const LINK_SWITCH: (i32, i32) = (840, 176);
    const SIM_PATH: &str = "/org/freedesktop/ModemManager1/SIM/0";

    #[track_caller]
    fn wait_call(service: &Service, at: &str, method: &str) -> Variant {
        let called = || {
            (service.calls_to(method).into_iter())
                .rev()
                .find(|call| call.path == at)
        };
        wait_until(&format!("{method} called on {at}"), || called().is_some());
        called().unwrap().parameters
    }

    #[test]
    fn mobile_data_is_switched_off_for_good_and_on_again() {
        let page = open();
        page.settings.click(DATA_SWITCH.0, DATA_SWITCH.1);
        wait_call(&page.network, DEVICE, "Disconnect");
        wait_until("the connection kept from coming up", || {
            page.setting(SAVED, "connection", "autoconnect") == Some(false.to_variant())
        });
        page.settings.session.compositor().settle();
        page.settings.click(DATA_SWITCH.0, DATA_SWITCH.1);
        let up = wait_call(&page.network, NM, "ActivateConnection");
        assert_eq!(up, (path(SAVED), path(DEVICE), path("/")).to_variant());
        wait_until("the connection coming up by itself", || {
            page.setting(SAVED, "connection", "autoconnect") == Some(true.to_variant())
        });
        assert_eq!(
            page.network.properties(DEVICE).get("Autoconnect"),
            Some(true.to_variant())
        );
    }

    #[test]
    fn data_on_other_operators_networks_is_allowed_by_its_switch() {
        let page = open();
        page.settings.click(ROAMING_SWITCH.0, ROAMING_SWITCH.1);
        wait_until("roaming allowed", || {
            page.setting(SAVED, "gsm", "home-only") == Some(false.to_variant())
        });
        page.settings.session.compositor().settle();
        page.settings.click(ROAMING_SWITCH.0, ROAMING_SWITCH.1);
        wait_until("the connection staying at home", || {
            page.setting(SAVED, "gsm", "home-only") == Some(true.to_variant())
        });
    }

    #[test]
    fn the_modem_is_kept_to_older_networks() {
        let page = open();
        // From LTE, the one under it: up to 3G.
        page.settings.pick(NETWORK_TYPE, &["Down"]);
        let kept_to = wait_call(page.modem(), MODEM_PATH, "SetCurrentModes");
        assert_eq!(kept_to, ((6u32, 0u32),).to_variant());
    }

    #[test]
    fn the_modem_is_kept_to_an_operator_in_reach_and_let_choose_again() {
        let page = open();
        page.settings.click(OPERATOR.0, OPERATOR.1);
        wait_call(page.modem(), MODEM_PATH, "Scan");
        page.settings.wait_still();
        page.settings.click(NEAR_MOBILE.0, NEAR_MOBILE.1);
        let (code, _) = NETWORKS[1];
        let registered = wait_call(page.modem(), MODEM_PATH, "Register");
        assert_eq!(registered, (code,).to_variant());
        wait_until("the connection kept to the network", || {
            page.setting(SAVED, "gsm", "network-id") == Some(code.to_variant())
        });
        page.settings.wait_still();
        page.settings.click(OPERATOR.0, OPERATOR.1);
        wait_until("the networks looked for again", || {
            page.modem().calls_to("Scan").len() == 2
        });
        page.settings.wait_still();
        page.settings.click(AUTOMATIC.0, AUTOMATIC.1);
        wait_until("the modem let choose", || {
            wait_call(page.modem(), MODEM_PATH, "Register") == ("",).to_variant()
        });
        wait_until("the connection kept to no network", || {
            page.setting(SAVED, "gsm", "network-id").is_none()
        });
    }

    #[test]
    fn an_operator_that_turns_the_sim_away_is_told_and_not_kept() {
        let page = open();
        let plain = page.plain(SHUT_MOBILE);
        page.settings.click(OPERATOR.0, OPERATOR.1);
        wait_call(page.modem(), MODEM_PATH, "Scan");
        page.settings.wait_still();
        page.settings.click(SHUT_MOBILE.0, SHUT_MOBILE.1);
        wait_call(page.modem(), MODEM_PATH, "Register");
        page.wait_told(&plain);
        assert_eq!(page.setting(SAVED, "gsm", "network-id"), None);
    }

    #[test]
    fn mobile_data_moves_to_another_access_point_of_the_operator() {
        let page = open();
        page.settings.click(ACCESS_POINT.0, ACCESS_POINT.1);
        page.settings.click(PREPAID.0, PREPAID.1);
        wait_call(&page.network, SETTINGS_PATH, "AddConnection");
        wait_call(&page.network, SAVED, "Delete");
        let text = |key: &str| page.setting(ADDED, "gsm", key);
        assert_eq!(text("apn"), Some("prepaid".to_variant()));
        assert_eq!(text("username"), Some("pre".to_variant()));
        assert_eq!(text("password"), Some("paid".to_variant()));
        // The SIM's own still, and at home as before.
        assert_eq!(text("sim-id"), Some(ICCID.to_variant()));
        assert_eq!(text("home-only"), Some(true.to_variant()));
        let up = wait_call(&page.network, NM, "ActivateConnection");
        assert_eq!(up, (path(ADDED), path(DEVICE), path("/")).to_variant());
    }

    #[test]
    fn an_access_point_of_one_s_own_is_kept_and_used() {
        let page = open();
        page.settings.click(ACCESS_POINT.0, ACCESS_POINT.1);
        page.settings.click(ADD_ACCESS_POINT.0, ADD_ACCESS_POINT.1);
        page.settings.session.compositor().type_text("Mine");
        page.type_at(APN_FIELD, "my.apn");
        page.settings.click(SAVE.0, SAVE.1);
        wait_until("the access point to be kept", || {
            page.own_points() == [mine("my.apn")]
        });
        wait_call(&page.network, SETTINGS_PATH, "AddConnection");
        assert_eq!(
            page.setting(ADDED, "gsm", "apn"),
            Some("my.apn".to_variant())
        );
        assert_eq!(page.setting(ADDED, "gsm", "password"), None);
    }

    #[test]
    fn an_access_point_of_one_s_own_is_changed_and_removed() {
        let page = open();
        (page.settings.session.config())
            .update::<MobileNetwork>(|network| network.access_points = vec![mine("my.apn")])
            .unwrap();
        page.settings.click(ACCESS_POINT.0, ACCESS_POINT.1);
        page.settings.click(CHANGE_OWN.0, CHANGE_OWN.1);
        page.settings.click(APN_FIELD.0, APN_FIELD.1);
        page.settings.keys(&["End"]);
        page.settings.session.compositor().type_text(".two");
        page.settings.session.compositor().settle();
        page.settings.click(SAVE.0, SAVE.1);
        wait_until("the access point to be changed", || {
            page.own_points() == [mine("my.apn.two")]
        });
        page.settings.wait_still();
        page.settings.click(REMOVE_OWN.0, REMOVE_OWN.1);
        wait_until("the access point to be removed", || {
            page.own_points().is_empty()
        });
        // It was not the one in use, which stays.
        assert!(page.network.calls_to("AddConnection").is_empty());
    }

    #[test]
    fn a_sim_with_no_connection_gets_one_through_the_access_point_picked() {
        let page = open_with(false, ModemManager::start);
        // Nothing to switch yet.
        page.settings.click(DATA_SWITCH.0, DATA_SWITCH.1);
        page.settings.click(ACCESS_POINT.0, ACCESS_POINT.1);
        page.settings.click(CONTRACT.0, CONTRACT.1);
        wait_call(&page.network, SETTINGS_PATH, "AddConnection");
        assert_eq!(
            page.setting(ADDED, "gsm", "apn"),
            Some("internet".to_variant())
        );
        assert_eq!(
            page.setting(ADDED, "gsm", "sim-id"),
            Some(ICCID.to_variant())
        );
        assert_eq!(
            page.setting(ADDED, "connection", "autoconnect"),
            Some(true.to_variant())
        );
        assert!(page.network.calls_to("Disconnect").is_empty());
    }

    #[test]
    fn the_sim_is_locked_with_its_pin_and_the_pin_changed() {
        let page = open();
        page.settings.click(LOCK_SWITCH.0, LOCK_SWITCH.1);
        page.settings.session.compositor().type_text(PIN);
        page.settings.keys(&["Return"]);
        let locked = wait_call(page.modem(), SIM_PATH, "EnablePin");
        assert_eq!(locked, (PIN, true).to_variant());
        // The row to change it comes with the lock.
        page.settings.wait_still();
        page.settings.click(CHANGE_PIN.0, CHANGE_PIN.1);
        page.settings.session.compositor().type_text(PIN);
        page.type_at(NEW_PIN, "4321");
        page.type_at(NEW_PIN_AGAIN, "4321");
        page.settings.click(CHANGE.0, CHANGE.1);
        let changed = wait_call(page.modem(), SIM_PATH, "ChangePin");
        assert_eq!(changed, (PIN, "4321").to_variant());
    }

    #[test]
    fn a_wrong_pin_is_told() {
        let page = open();
        let plain = page.plain(LOCK_SWITCH);
        page.settings.click(LOCK_SWITCH.0, LOCK_SWITCH.1);
        page.settings.session.compositor().type_text("0000");
        page.settings.keys(&["Return"]);
        wait_call(page.modem(), SIM_PATH, "EnablePin");
        page.wait_told(&plain);
    }

    #[test]
    fn a_sim_that_waits_for_its_pin_is_unlocked_from_the_page() {
        let page = open_with(true, ModemManager::start_locked);
        page.settings.click(UNLOCK.0, UNLOCK.1);
        page.settings.session.compositor().type_text(PIN);
        page.settings.keys(&["Return"]);
        let unlocked = wait_call(page.modem(), SIM_PATH, "SendPin");
        assert_eq!(unlocked, (PIN,).to_variant());
    }

    #[test]
    fn the_sim_in_another_slot_is_put_in_use() {
        let page = open_with(true, ModemManager::start_with_two_sims);
        page.settings.pick(SIM, &["Down"]);
        let slot = wait_call(page.modem(), MODEM_PATH, "SetPrimarySimSlot");
        assert_eq!(slot, (2u32,).to_variant());
    }

    #[test]
    fn a_modem_has_its_page_in_the_sidebar_and_leaves_the_network_page() {
        let page = started(true, "network", |session| {
            Some(ModemManager::start(session))
        });
        // Where the Network page would list the modem.
        page.settings.click(LINK_SWITCH.0, LINK_SWITCH.1);
        page.settings.click(SIDEBAR_ROW.0, SIDEBAR_ROW.1);
        page.settings.session.compositor().settle();
        assert!(page.network.calls_to("Disconnect").is_empty());
        page.settings.click(DATA_SWITCH.0, DATA_SWITCH.1);
        wait_call(&page.network, DEVICE, "Disconnect");
    }

    #[test]
    fn a_modem_nothing_tells_more_of_stays_on_the_network_page() {
        let page = started(true, "wifi", |_| None);
        // Under Wi-Fi, where the modem's page would be listed.
        page.settings.click(SIDEBAR_ROW.0, SIDEBAR_ROW.1);
        page.settings.session.compositor().settle();
        page.settings.click(LINK_SWITCH.0, LINK_SWITCH.1);
        wait_call(&page.network, DEVICE, "Disconnect");
    }
}

mod privacy {
    use std::sync::{Arc, Mutex};

    use glib::prelude::*;

    use super::*;

    const STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
    const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
    const STORE_XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.PermissionStore">
  <method name="List"><arg type="s" direction="in"/><arg type="as" direction="out"/></method>
  <method name="Lookup">
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="a{sas}" direction="out"/><arg type="v" direction="out"/>
  </method>
  <method name="Delete"><arg type="s" direction="in"/><arg type="s" direction="in"/></method>
  <method name="DeletePermission">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
  </method>
</interface></node>"#;
    const FORGET: (i32, i32) = (845, 498);
    const AUTOMATIC_LOCK: i32 = 137;
    const LOCK_ON_SWITCH_AWAY: i32 = 247;
    const CLIPBOARD_HISTORY: i32 = 364;

    fn settings() -> Settings {
        let settings = Settings::standard().tall(900);
        settings.open(Page::Privacy);
        settings
    }

    #[test]
    fn automatic_lock() {
        let settings = settings();
        settings.click(ROW_X, AUTOMATIC_LOCK);
        wait_until("the automatic lock off", || {
            !privacy(&settings).automatic_screen_lock
        });
    }

    #[test]
    fn locking_on_switching_away() {
        let settings = settings();
        settings.click(ROW_X, LOCK_ON_SWITCH_AWAY);
        wait_until("left unlocked on switching away", || {
            !privacy(&settings).lock_on_switch_away
        });
    }

    #[test]
    fn clipboard_history() {
        let settings = settings();
        settings.click(ROW_X, CLIPBOARD_HISTORY);
        wait_until("the clipboard history off", || {
            !privacy(&settings).clipboard_history
        });
    }

    fn store(session: &Session) -> Service {
        store_with(
            session,
            ("screencast", "token", "org.example.Recorder"),
            "yes",
        )
    }

    fn store_with(
        session: &Session,
        (table, id, app): (&str, &str, &str),
        permission: &str,
    ) -> Service {
        let permission = permission.to_owned();
        let entries = Arc::new(Mutex::new(vec![(
            table.to_owned(),
            id.to_owned(),
            app.to_owned(),
        )]));
        Service::builder(STORE)
            .object(STORE_PATH, STORE_XML, move |call| {
                let mut entries = entries.lock().unwrap();
                Ok(match call.method.as_str() {
                    "List" => {
                        let (table,) = call.parameters.get::<(String,)>().unwrap();
                        let ids: Vec<String> = entries
                            .iter()
                            .filter(|(kept, _, _)| *kept == table)
                            .map(|(_, id, _)| id.clone())
                            .collect();
                        Some((ids,).to_variant())
                    }
                    "Lookup" => {
                        let (table, id) = call.parameters.get::<(String, String)>().unwrap();
                        let apps: std::collections::HashMap<String, Vec<String>> = entries
                            .iter()
                            .filter(|(kept, kept_id, _)| *kept == table && *kept_id == id)
                            .map(|(_, _, app)| (app.clone(), vec![permission.clone()]))
                            .collect();
                        Some((apps, 0u32.to_variant()).to_variant())
                    }
                    "Delete" => {
                        let (table, id) = call.parameters.get::<(String, String)>().unwrap();
                        entries.retain(|(kept, kept_id, _)| *kept != table || *kept_id != id);
                        None
                    }
                    "DeletePermission" => {
                        let forgotten = call.parameters.get::<(String, String, String)>().unwrap();
                        entries.retain(|kept| *kept != forgotten);
                        None
                    }
                    _ => None,
                })
            })
            .start(session.session_bus().address())
    }

    /// An app removed since it was allowed to share shows as it was kept.
    #[test]
    fn a_removed_app_shows_by_its_kept_icon() {
        let mut store = None;
        let settings = Settings::prepared(Session::builder().size(1600, 1000), |session| {
            store = Some(super::privacy::store(session));
            kept_app(session, "org.example.Recorder");
        })
        .tall(1000);
        settings.open(Page::Privacy);
        settings.wait_kept_icon(300..420, FORGET.1 - 30..FORGET.1 + 30);
    }

    #[test]
    fn a_remembered_screen_share_is_forgotten() {
        let mut store = None;
        let settings = Settings::prepared(Session::builder().size(1600, 1000), |session| {
            store = Some(super::privacy::store(session));
        })
        .tall(1000);
        let store = store.unwrap();
        settings.open(Page::Privacy);
        wait_until("the share listed", || !store.calls_to("Lookup").is_empty());
        settings.session.compositor().settle();
        let before = settings.session.compositor().screenshot();
        settings.click(FORGET.0, FORGET.1);
        wait_until("the share forgotten", || {
            store.calls_to("Delete").iter().any(|call| {
                call.parameters.get::<(String, String)>()
                    == Some(("screencast".to_owned(), "token".to_owned()))
            })
        });
        wait_until("the row gone", || {
            settings.session.compositor().screenshot() != before
        });
    }

    #[test]
    fn an_app_kept_from_the_contacts_is_forgotten() {
        let mut store = None;
        let settings = Settings::prepared(Session::builder().size(1600, 1000), |session| {
            store = Some(store_with(
                session,
                ("meridian-records", "contacts", "org.example.Boxed"),
                "no",
            ));
        })
        .tall(1000);
        let store = store.unwrap();
        settings.open(Page::Privacy);
        wait_until("the app listed", || {
            store.calls_to("Lookup").iter().any(|call| {
                call.parameters.get::<(String, String)>()
                    == Some(("meridian-records".to_owned(), "contacts".to_owned()))
            })
        });
        settings.session.compositor().settle();
        let before = settings.session.compositor().screenshot();
        settings.click(FORGET.0, FORGET.1);
        wait_until("the answer forgotten", || {
            store.calls_to("DeletePermission").iter().any(|call| {
                call.parameters.get::<(String, String, String)>()
                    == Some((
                        "meridian-records".to_owned(),
                        "contacts".to_owned(),
                        "org.example.Boxed".to_owned(),
                    ))
            })
        });
        assert!(store.calls_to("Delete").is_empty());
        wait_until("the row gone", || {
            settings.session.compositor().screenshot() != before
        });
    }
}

mod passwords {
    use std::collections::HashMap;

    use glib::{prelude::*, variant::ObjectPath};

    use super::*;

    const SERVICE: &str = r#"<node><interface name="org.freedesktop.Secret.Service">
  <method name="Lock">
    <arg type="ao" direction="in"/><arg type="ao" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="Unlock">
    <arg type="ao" direction="in"/><arg type="ao" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="ChangeLock"><arg type="o" direction="in"/><arg type="o" direction="out"/></method>
  <property name="Collections" type="ao" access="read"/>
</interface></node>"#;
    const COLLECTION: &str = r#"<node><interface name="org.freedesktop.Secret.Collection">
  <property name="Label" type="s" access="read"/>
  <property name="Locked" type="b" access="read"/>
  <property name="Items" type="ao" access="read"/>
</interface></node>"#;
    const ITEM: &str = r#"<node><interface name="org.freedesktop.Secret.Item">
  <method name="Delete"><arg type="o" direction="out"/></method>
  <property name="Label" type="s" access="read"/>
  <property name="Attributes" type="a{ss}" access="read"/>
  <property name="Modified" type="t" access="read"/>
</interface></node>"#;
    const KEYRING: &str = r#"<node><interface name="org.meridian.Keyring1">
  <method name="SshKeys"><arg type="a(ssb)" direction="out"/></method>
  <method name="LockSshKey"><arg type="s" direction="in"/></method>
</interface></node>"#;
    const PROMPT: &str = r#"<node><interface name="org.freedesktop.Secret.Prompt">
  <method name="Prompt"><arg type="s" direction="in"/></method>
</interface></node>"#;
    const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
    const MAIL: &str = "/org/freedesktop/secrets/collection/login/1";
    const NEW_PASSWORD: &str = "/org/freedesktop/secrets/prompt/1";

    fn path(path: &str) -> ObjectPath {
        ObjectPath::try_from(path).unwrap()
    }

    fn keyring(session: &Session, locks_keys: bool) -> Service {
        let none = || path("/");
        Service::builder("org.freedesktop.secrets")
            .object_with_properties(
                "/org/freedesktop/secrets",
                SERVICE,
                &[("Collections", vec![path(LOGIN)].to_variant())],
                move |call, _| {
                    Ok(Some(match call.method.as_str() {
                        "Lock" | "Unlock" => (vec![path(LOGIN)], none()).to_variant(),
                        "ChangeLock" => (path(NEW_PASSWORD),).to_variant(),
                        _ => return Ok(None),
                    }))
                },
            )
            .properties(
                LOGIN,
                COLLECTION,
                &[
                    ("Label", "Login".to_variant()),
                    ("Locked", false.to_variant()),
                    ("Items", vec![path(MAIL)].to_variant()),
                ],
            )
            .object_with_properties(
                MAIL,
                ITEM,
                &[
                    ("Label", "Mail account".to_variant()),
                    (
                        "Attributes",
                        HashMap::from([("application", "Mail")]).to_variant(),
                    ),
                    ("Modified", 1_700_000_000u64.to_variant()),
                ],
                move |call, _| Ok((call.method == "Delete").then(|| (none(),).to_variant())),
            )
            .object(NEW_PASSWORD, PROMPT, |_| Ok(None))
            .object("/org/meridian/Keyring", KEYRING, move |call| {
                match call.method.as_str() {
                    "SshKeys" => Ok(Some(
                        (vec![("/home/me/.ssh/id_ed25519", "me@host", true)],).to_variant(),
                    )),
                    "LockSshKey" if !locks_keys => Err((
                        "org.freedesktop.DBus.Error.Failed".to_owned(),
                        "the agent did not answer".to_owned(),
                    )),
                    _ => Ok(None),
                }
            })
            .start(session.session_bus().address())
    }

    fn opened() -> (Settings, Service) {
        opened_with(true)
    }

    fn opened_with(locks_keys: bool) -> (Settings, Service) {
        let mut keyring = None;
        let settings = Settings::prepared(Session::builder().size(1600, 1100), |session| {
            keyring = Some(super::passwords::keyring(session, locks_keys));
        })
        .tall(1100);
        let keyring = keyring.unwrap();
        settings.open(Page::Passwords);
        wait_until("the keys read", || !keyring.calls_to("SshKeys").is_empty());
        settings.session.compositor().settle();
        (settings, keyring)
    }

    // On the login keyring's row, its saved password's, the ssh key's, and
    // the question that deleting the password asks.
    const LOCK: (i32, i32) = (802, 597);
    const CHANGE_PASSWORD: (i32, i32) = (845, 597);
    const DELETE: (i32, i32) = (847, 749);
    const LOCK_KEY: (i32, i32) = (845, 884);
    const CONFIRM: (i32, i32) = (546, 591);
    const CANCEL: (i32, i32) = (413, 591);
    // The failure's one button, and a bare part of the page that the
    // failure dims.
    const CLOSE: (i32, i32) = (480, 591);
    const BLANK: (i32, i32) = (600, 1000);

    fn ask_to_delete(settings: &Settings) {
        settings.click_to_open(DELETE.0, DELETE.1);
        wait_until("the question", || {
            let [red, green, _] = settings.pixel(CONFIRM.0, CONFIRM.1);
            red > green.saturating_add(20)
        });
        settings.session.compositor().settle();
    }

    #[test]
    fn a_saved_password_is_deleted_once_confirmed() {
        let (settings, keyring) = opened();
        ask_to_delete(&settings);
        settings.click(CONFIRM.0, CONFIRM.1);
        wait_until("the password deleted", || {
            keyring
                .calls_to("Delete")
                .iter()
                .any(|call| call.path == MAIL)
        });
    }

    #[test]
    fn the_signals_of_one_change_read_the_keyrings_once() {
        let (_settings, keyring) = opened();
        let read = || keyring.calls_to("SshKeys").len();
        let before = read();
        for _ in 0..5 {
            keyring.emit(
                LOGIN,
                "org.freedesktop.Secret.Collection",
                "ItemChanged",
                Some(&(path(MAIL),).to_variant()),
            );
        }
        wait_until("the keyrings read again", || read() > before);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(read(), before + 1);
    }

    #[test]
    fn a_saved_password_is_kept_when_not_confirmed() {
        let (settings, keyring) = opened();
        ask_to_delete(&settings);
        settings.click(CANCEL.0, CANCEL.1);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(keyring.calls_to("Delete").is_empty());
    }

    #[test]
    fn a_keyring_is_locked() {
        let (settings, keyring) = opened();
        settings.click(LOCK.0, LOCK.1);
        wait_until("the keyring locked", || {
            keyring.calls_to("Lock").iter().any(|call| {
                call.parameters.get::<(Vec<ObjectPath>,)>() == Some((vec![path(LOGIN)],))
            })
        });
    }

    #[test]
    fn a_keyring_is_given_a_new_password() {
        let (settings, keyring) = opened();
        settings.click(CHANGE_PASSWORD.0, CHANGE_PASSWORD.1);
        wait_until("the new password asked for", || {
            keyring
                .calls_to("ChangeLock")
                .iter()
                .any(|call| call.parameters.get::<(ObjectPath,)>() == Some((path(LOGIN),)))
        });
        wait_until("the keyring's prompt shown", || {
            keyring
                .calls_to("Prompt")
                .iter()
                .any(|call| call.path == NEW_PASSWORD)
        });
    }

    #[test]
    fn an_unlocked_ssh_key_is_locked() {
        let (settings, keyring) = opened();
        settings.click(LOCK_KEY.0, LOCK_KEY.1);
        wait_until("the key locked", || {
            keyring.calls_to("LockSshKey").iter().any(|call| {
                call.parameters.get::<(String,)>() == Some(("/home/me/.ssh/id_ed25519".to_owned(),))
            })
        });
    }

    #[test]
    fn a_key_the_keyring_cannot_lock_says_so() {
        let (settings, keyring) = opened_with(false);
        let dimmed = || settings.pixel(BLANK.0, BLANK.1)[0] < 235;
        settings.click(LOCK_KEY.0, LOCK_KEY.1);
        wait_until("the key asked to lock", || {
            !keyring.calls_to("LockSshKey").is_empty()
        });
        wait_until("the failure shown", dimmed);
        settings.session.compositor().settle();
        settings.click(CLOSE.0, CLOSE.1);
        wait_until("the failure closed", || !dimmed());
    }
}

mod mobile {
    use meridian_config::groups::{self, Mobile};

    use super::*;

    const UNDER_DOCK: (i32, i32) = (140, 891);
    const SWITCH_X: i32 = 1190;
    const CLOCK: i32 = 198;
    const BATTERY: i32 = 252;
    const HEIGHT: (i32, i32) = (1114, 308);
    const SIDE_ROOM: (i32, i32) = (1114, 362);
    const SEARCH_FIELD: i32 = 481;
    const HOME_GRID: (i32, i32) = (1150, 535);
    const ICON_SIZE: (i32, i32) = (1150, 590);
    const DOCK_STYLE: (i32, i32) = (1150, 708);

    fn mobile(settings: &Settings) -> Mobile {
        settings.session.config().get()
    }

    fn on_a_phone() -> Settings {
        on_a_phone_this_tall(900)
    }

    fn on_a_phone_this_tall(height: i32) -> Settings {
        Settings::start(
            Session::builder()
                .size(1600, height)
                .device(DeviceType::Phone),
        )
    }

    #[test]
    fn in_the_mobile_layout_its_page_follows_the_dock_s() {
        let settings = on_a_phone_this_tall(1000).at(Page::Dock);
        settings.click(UNDER_DOCK.0, UNDER_DOCK.1);
        settings.click(SWITCH_X, BATTERY);
        wait_until("the percentage written", || {
            mobile(&settings).battery_percentage
        });
    }

    #[test]
    fn out_of_the_mobile_layout_its_page_is_not_listed() {
        // Settings keeps the size it filled the display at, a little in.
        const UNDER_DOCK: (i32, i32) = (148, 900);
        const DO_NOT_DISTURB: (i32, i32) = (1190, 162);
        let settings = on_a_phone_this_tall(1000).at(Page::Dock);
        (settings.session.config())
            .update(|device: &mut groups::DeviceSettings| {
                device.device_type = DeviceType::Desktop;
            })
            .expect("the device type written");
        settings.session.compositor().settle();
        settings.click(UNDER_DOCK.0, UNDER_DOCK.1);
        settings.click(DO_NOT_DISTURB.0, DO_NOT_DISTURB.1);
        wait_until("Do Not Disturb on", || toggles(&settings).do_not_disturb);
        assert!(!mobile(&settings).battery_percentage);
    }

    #[test]
    fn the_clock_leaves_the_system_s_format_for_its_own() {
        let settings = on_a_phone().at(Page::Mobile);
        settings.click(SWITCH_X, CLOCK);
        wait_until("12 hours", || {
            mobile(&settings).clock_format == groups::ClockFormat::TwelveHour
        });
        settings.click(SWITCH_X, CLOCK);
        wait_until("24 hours", || {
            mobile(&settings).clock_format == groups::ClockFormat::TwentyFourHour
        });
    }

    #[test]
    fn side_room_is_set_by_its_slider() {
        let settings = on_a_phone().at(Page::Mobile);
        settings.click(SIDE_ROOM.0, SIDE_ROOM.1);
        wait_until("side room about half its most", || {
            (40..=56).contains(&mobile(&settings).side_room)
        });
    }

    #[test]
    fn the_bar_s_height_is_its_own() {
        let settings = on_a_phone().at(Page::Mobile);
        settings.click(HEIGHT.0, HEIGHT.1);
        wait_until("the height about halfway", || {
            (44..=52).contains(&mobile(&settings).bar_height)
        });
        assert_eq!(
            panel(&settings).height,
            groups::Panel::default().height,
            "the panel's height"
        );
    }

    #[test]
    fn home_s_search_field_is_switched_off() {
        let settings = on_a_phone().at(Page::Mobile);
        settings.click(SWITCH_X, SEARCH_FIELD);
        wait_until("no search field", || !mobile(&settings).home_search);
    }

    #[test]
    fn home_s_grid_is_chosen() {
        let settings = on_a_phone().at(Page::Mobile);
        settings.click_to_open(HOME_GRID.0, HOME_GRID.1);
        settings.keys(&["End", "Return"]);
        wait_until("6x6", || mobile(&settings).home_grid == "6x6");
    }

    #[test]
    fn home_s_icon_size_is_chosen() {
        let settings = on_a_phone().at(Page::Mobile);
        settings.click_to_open(ICON_SIZE.0, ICON_SIZE.1);
        settings.keys(&["End", "Return"]);
        wait_until("large icons", || {
            mobile(&settings).home_icon_size == groups::IconSize::Large
        });
    }

    #[test]
    fn the_dock_s_style_is_kept() {
        let settings = on_a_phone().at(Page::Mobile);
        settings.click_to_open(DOCK_STYLE.0, DOCK_STYLE.1);
        settings.keys(&["End", "Return"]);
        wait_until("a solid dock", || {
            mobile(&settings).dock_style == groups::DockStyle::Solid
        });
    }
}

mod control_center {
    use meridian_config::groups::{ControlCenter, CustomTile};

    use super::*;

    const ADD: (i32, i32) = (859, 389);
    const FIRST_TILE: i32 = 458;
    const EDIT_X: i32 = 799;
    const REMOVE_X: i32 = 845;

    fn lamp() -> CustomTile {
        CustomTile {
            id: "t".to_owned(),
            title: "Lamp".to_owned(),
            icon: "weather-clear-symbolic".to_owned(),
            kind: "toggle".to_owned(),
            command: "touch on".to_owned(),
            off_command: "rm on".to_owned(),
            check: "test -e on".to_owned(),
        }
    }

    fn laid_out(tiles: &[(&str, &str)]) -> Vec<(String, String)> {
        (tiles.iter())
            .map(|&(id, size)| (id.to_owned(), size.to_owned()))
            .collect()
    }

    fn with_lamp() -> Settings {
        Settings::start(
            Session::builder()
                .size(1600, 900)
                .config::<ControlCenter>(|center| {
                    center.custom_tiles = vec![lamp()];
                    center.layout = laid_out(&[("network", "medium"), ("custom:t", "small")]);
                }),
        )
        .at(Page::ControlCenter)
    }

    fn center(settings: &Settings) -> ControlCenter {
        settings.session.config().get()
    }

    #[test]
    fn the_rows_of_a_page_go_up_and_down_within_their_range() {
        const UP: (i32, i32) = (848, 198);
        const DOWN: (i32, i32) = (808, 198);
        let settings = with_lamp();
        let rows = || center(&settings).visible_rows;
        settings.click(UP.0, UP.1);
        wait_until("five rows", || rows() == 5);
        settings.click(UP.0, UP.1);
        wait_until("six rows", || rows() == 6);
        settings.click(UP.0, UP.1);
        settings.session.compositor().settle();
        assert_eq!(rows(), 6);
        settings.click(DOWN.0, DOWN.1);
        wait_until("five rows again", || rows() == 5);
    }

    #[test]
    fn the_card_s_switches_are_kept() {
        const SWITCH_X: i32 = 840;
        let settings = with_lamp();
        settings.click(SWITCH_X, 253);
        wait_until("tiles not tinted", || !center(&settings).tint_tiles);
        settings.click(SWITCH_X, 308);
        wait_until("the top row backed", || center(&settings).top_row_glass);
    }

    #[test]
    fn a_tile_added_goes_at_the_end_of_the_card() {
        let settings = with_lamp();
        settings.click_to_open(ADD.0, ADD.1);
        let compositor = settings.session.compositor();
        compositor.type_text("Fan");
        settings.keys(&["Tab"]);
        compositor.type_text("fan on");
        settings.keys(&["Return"]);
        wait_until("the tile kept", || {
            center(&settings).custom_tiles.len() == 2
        });
        let kept = center(&settings);
        let fan = &kept.custom_tiles[1];
        assert_eq!(
            (fan.title.as_str(), fan.kind.as_str(), fan.command.as_str()),
            ("Fan", "button", "fan on")
        );
        assert_eq!(
            kept.layout,
            laid_out(&[
                ("network", "medium"),
                ("custom:t", "small"),
                (&format!("custom:{}", fan.id), "small"),
            ]),
            "not put at the end"
        );
    }

    #[test]
    fn a_tile_edited_keeps_its_id_and_its_other_commands() {
        let settings = with_lamp();
        settings.click_to_open(EDIT_X, FIRST_TILE);
        // Its title is chosen, and goes as it is typed over.
        settings.session.compositor().type_text("Desk Lamp");
        settings.keys(&["Return"]);
        let edited = CustomTile {
            title: "Desk Lamp".to_owned(),
            ..lamp()
        };
        wait_until("the tile edited", || {
            center(&settings).custom_tiles == [edited.clone()]
        });
    }

    #[test]
    fn a_tile_removed_leaves_the_card() {
        let settings = with_lamp();
        settings.click(REMOVE_X, FIRST_TILE);
        wait_until("the tile gone", || {
            let center = center(&settings);
            center.custom_tiles.is_empty() && center.layout == laid_out(&[("network", "medium")])
        });
    }
}

mod users {
    use meridian_dm::pin::{self, Pins};

    use super::*;

    const PASSWORD: &str = "kept secret";
    const SET_UP: i32 = 318;
    const REMOVE_X: i32 = 845;

    fn with_pins() -> (Settings, Pins) {
        let session = Session::builder().size(1600, 900).start();
        let socket = session.directory().join("pin");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let pins = Pins::new(session.directory().join("pins"));
        let served = pins.clone();
        let uid = rustix::process::getuid().as_raw();
        std::thread::spawn(move || {
            pin::serve(
                &listener,
                &served,
                move |asking| (asking == uid).then(|| "person".to_owned()),
                |_, password| password == PASSWORD,
            );
        });
        let environment = [(pin::SOCKET_VARIABLE, socket.display().to_string())];
        let settings = Settings::launched(session, &environment).tall(900);
        settings.open(Page::Users);
        (settings, pins)
    }

    fn pin_length(pins: &Pins) -> Option<u8> {
        let uid = rustix::process::getuid().as_raw();
        match pins.answer(uid, "person", pin::Request::State, |_, _| false) {
            pin::Reply::State { length, .. } => length,
            reply => panic!("no state of the PIN: {reply:?}"),
        }
    }

    fn fill(settings: &Settings, password: &str, pin: Option<&str>) {
        let compositor = settings.session.compositor();
        compositor.type_text(password);
        if let Some(pin) = pin {
            settings.keys(&["Tab"]);
            compositor.type_text(pin);
            settings.keys(&["Tab"]);
            compositor.type_text(pin);
        }
        settings.keys(&["Return"]);
    }

    const ACCOUNTS: &str = "org.freedesktop.Accounts";
    const ACCOUNTS_PATH: &str = "/org/freedesktop/Accounts";
    const ACCOUNTS_XML: &str = r#"<node><interface name="org.freedesktop.Accounts">
  <method name="FindUserByName"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="ListCachedUsers"><arg type="ao" direction="out"/></method>
  <method name="CreateUser">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="i" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
  <method name="DeleteUser"><arg type="x" direction="in"/><arg type="b" direction="in"/></method>
</interface></node>"#;
    const USER_XML: &str = r#"<node><interface name="org.freedesktop.Accounts.User">
  <method name="SetRealName"><arg type="s" direction="in"/></method>
  <method name="SetIconFile"><arg type="s" direction="in"/></method>
  <method name="SetAccountType"><arg type="i" direction="in"/></method>
  <method name="SetPassword"><arg type="s" direction="in"/><arg type="s" direction="in"/></method>
  <property name="UserName" type="s" access="read"/>
  <property name="RealName" type="s" access="read"/>
  <property name="AccountType" type="i" access="read"/>
  <property name="IconFile" type="s" access="read"/>
  <property name="Uid" type="t" access="read"/>
  <property name="SystemAccount" type="b" access="read"/>
</interface></node>"#;
    const OWN_PATH: &str = "/org/freedesktop/Accounts/User1000";
    const OTHER_PATH: &str = "/org/freedesktop/Accounts/User1001";
    const MADE_PATH: &str = "/org/freedesktop/Accounts/User1002";
    const PASSWD: &str = r#"#!/bin/sh
printf 'Current password: '
read -r current
if [ "$current" != "kept secret" ]; then
  printf '\npasswd: Authentication token manipulation error\npasswd: password unchanged\n'
  exit 10
fi
printf '\nNew password: '
read -r new
case ${#new} in [0-7])
  printf '\nBAD PASSWORD: The password is shorter than 8 characters\npasswd: password unchanged\n'
  exit 1;;
esac
printf '\nRetype new password: '
read -r again
[ "$new" = "$again" ] || exit 1
printf '%s' "$new" > "$0.changed"
printf '\npasswd: all authentication tokens updated successfully.\n'
"#;

    fn user(
        login: &str,
        name: &str,
        administrator: bool,
        uid: u64,
    ) -> Vec<(&'static str, glib::Variant)> {
        use glib::prelude::*;

        vec![
            ("UserName", login.to_variant()),
            ("RealName", name.to_variant()),
            ("AccountType", i32::from(administrator).to_variant()),
            ("IconFile", String::new().to_variant()),
            ("Uid", uid.to_variant()),
            ("SystemAccount", false.to_variant()),
        ]
    }

    fn with_accounts(administrator: bool) -> (Settings, Service, std::path::PathBuf) {
        use glib::prelude::*;

        let session = Session::builder().size(1600, 900).system_bus().start();
        let own = glib::user_name().to_string_lossy().into_owned();
        let other = |method: &str| {
            Err((
                "org.freedesktop.DBus.Error.UnknownMethod".to_owned(),
                format!("no method {method}"),
            ))
        };
        let path = |path: &str| glib::variant::ObjectPath::try_from(path.to_owned()).unwrap();
        let found = own.clone();
        let accounts = Service::builder(ACCOUNTS)
            .object(ACCOUNTS_PATH, ACCOUNTS_XML, move |call| {
                match call.method.as_str() {
                    "FindUserByName" => {
                        let (login,) = call.parameters.get::<(String,)>().unwrap();
                        match login.as_str() {
                            login if login == found => Ok(Some((path(OWN_PATH),).to_variant())),
                            "grace" => Ok(Some((path(OTHER_PATH),).to_variant())),
                            _ => Err((
                                "org.freedesktop.Accounts.Error.Failed".to_owned(),
                                "no such user".to_owned(),
                            )),
                        }
                    }
                    "ListCachedUsers" => {
                        Ok(Some((vec![path(OWN_PATH), path(OTHER_PATH)],).to_variant()))
                    }
                    "CreateUser" => Ok(Some((path(MADE_PATH),).to_variant())),
                    "DeleteUser" => Ok(None),
                    method => other(method),
                }
            })
            .object_with_properties(
                OWN_PATH,
                USER_XML,
                &user(&own, "Ada Lovelace", administrator, 1000),
                |call, properties| {
                    if call.method == "SetRealName" {
                        let (name,) = call.parameters.get::<(String,)>().unwrap();
                        properties.set("RealName", name.to_variant());
                    }
                    Ok(None)
                },
            )
            .object_with_properties(
                OTHER_PATH,
                USER_XML,
                &user("grace", "Grace Hopper", false, 1001),
                |call, properties| {
                    if call.method == "SetAccountType" {
                        let (kind,) = call.parameters.get::<(i32,)>().unwrap();
                        properties.set("AccountType", kind.to_variant());
                    }
                    Ok(None)
                },
            )
            .object_with_properties(
                MADE_PATH,
                USER_XML,
                &user("made", "", false, 1002),
                |_, _| Ok(None),
            )
            .start(session.system_bus().address());
        let passwd = session.directory().join("passwd");
        std::fs::write(&passwd, PASSWD).unwrap();
        std::fs::set_permissions(&passwd, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let environment = [("MERIDIAN_PASSWD", passwd.display().to_string())];
        let settings = Settings::launched(session, &environment).tall(900);
        settings.open(Page::Users);
        wait_until("the accounts read", || {
            !accounts.calls_to("ListCachedUsers").is_empty()
        });
        settings.wait_still();
        (settings, accounts, passwd.with_extension("changed"))
    }

    const NAME_Y: i32 = 201;
    const PASSWORD_Y: i32 = 245;
    const GRACE_Y: i32 = 494;
    const ADMINISTRATOR_X: i32 = 793;
    const ADD_Y: i32 = 546;
    const KEEP_FILES: (i32, i32) = (479, 498);
    const FULL_NAME_Y: i32 = 377;
    const NEW_PASSWORD_Y: i32 = 542;
    const NEW_AGAIN_Y: i32 = 597;
    const MADE_ADMINISTRATOR: (i32, i32) = (639, 488);

    fn heard(accounts: &Service, method: &str) -> Vec<meridian_testing::Call> {
        accounts.calls_to(method)
    }

    #[test]
    fn your_name_is_changed_through_the_account_service() {
        let (settings, accounts, _) = with_accounts(false);
        settings.click(ROW_X, NAME_Y);
        settings.session.compositor().chord(&["Control_L", "a"]);
        settings.session.compositor().type_text("Ada King");
        settings.keys(&["Return"]);
        wait_until("the name changed", || {
            heard(&accounts, "SetRealName").iter().any(|call| {
                call.path == OWN_PATH
                    && call.parameters.get::<(String,)>() == Some(("Ada King".to_owned(),))
            })
        });
    }

    #[test]
    fn the_password_is_changed_through_passwd_once_the_current_one_is_right() {
        let (settings, _accounts, changed) = with_accounts(false);
        settings.click_to_open(ROW_X, PASSWORD_Y);
        let compositor = settings.session.compositor();
        compositor.type_text("not it");
        for typed in ["a new secret", "a new secret"] {
            settings.keys(&["Tab"]);
            compositor.type_text(typed);
        }
        settings.keys(&["Return"]);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!changed.exists(), "changed with the wrong password");
        // The new password typed stays; the current one is asked again.
        compositor.type_text("kept secret");
        settings.keys(&["Return"]);
        wait_until("the password changed", || {
            std::fs::read_to_string(&changed).is_ok_and(|new| new == "a new secret")
        });
    }

    #[test]
    fn a_standard_account_sees_no_other_accounts() {
        let (settings, accounts, _) = with_accounts(false);
        let compositor = settings.session.compositor();
        let before = compositor.screenshot();
        settings.click(ADMINISTRATOR_X, GRACE_Y);
        settings.click(ROW_X, ADD_Y);
        std::thread::sleep(std::time::Duration::from_millis(500));
        compositor.settle();
        assert!(compositor.screenshot() == before, "something opened");
        assert!(heard(&accounts, "SetAccountType").is_empty());
    }

    #[test]
    fn an_administrator_makes_another_account_an_administrator_and_removes_it() {
        let (settings, accounts, _) = with_accounts(true);
        settings.click(ADMINISTRATOR_X, GRACE_Y);
        wait_until("Grace made an administrator", || {
            heard(&accounts, "SetAccountType").iter().any(|call| {
                call.path == OTHER_PATH && call.parameters.get::<(i32,)>() == Some((1,))
            })
        });
        settings.click_to_open(845, GRACE_Y);
        settings.click(KEEP_FILES.0, KEEP_FILES.1);
        wait_until("Grace removed, her files kept", || {
            heard(&accounts, "DeleteUser")
                .iter()
                .any(|call| call.parameters.get::<(i64, bool)>() == Some((1001, false)))
        });
    }

    #[test]
    fn an_administrator_adds_an_account_with_its_password_hashed() {
        let (settings, accounts, _) = with_accounts(true);
        settings.click_to_open(ROW_X, ADD_Y);
        let compositor = settings.session.compositor();
        settings.click(ROW_X, FULL_NAME_Y);
        compositor.type_text("Katherine Johnson");
        settings.click(MADE_ADMINISTRATOR.0, MADE_ADMINISTRATOR.1);
        for y in [NEW_PASSWORD_Y, NEW_AGAIN_Y] {
            settings.click(ROW_X, y);
            compositor.type_text("a new secret");
        }
        settings.keys(&["Return"]);
        wait_until("the account made", || {
            heard(&accounts, "CreateUser").iter().any(|call| {
                call.parameters.get::<(String, String, i32)>()
                    == Some(("katherine".to_owned(), "Katherine Johnson".to_owned(), 1))
            })
        });
        wait_until("its password set", || {
            heard(&accounts, "SetPassword").iter().any(|call| {
                call.path == MADE_PATH
                    && call
                        .parameters
                        .get::<(String, String)>()
                        .is_some_and(|(hashed, _)| {
                            hashed.starts_with('$') && !hashed.contains("secret")
                        })
            })
        });
    }

    #[test]
    fn a_pin_set_with_the_password_and_removed() {
        let (settings, pins) = with_pins();
        settings.click_to_open(ROW_X, SET_UP);
        fill(&settings, "not it", Some("2468"));
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(pin_length(&pins), None, "set with a wrong password");
        // The PIN typed stays; the password is asked again.
        fill(&settings, PASSWORD, None);
        wait_until("the PIN set", || pin_length(&pins) == Some(4));
        settings.click_to_open(REMOVE_X, SET_UP);
        fill(&settings, PASSWORD, None);
        wait_until("the PIN removed", || pin_length(&pins).is_none());
    }
}

mod streaming {
    use std::collections::HashMap;

    use glib::prelude::ToVariant;

    use super::*;

    const ALLOW: (i32, i32) = (840, 152);
    const CONFIRM: (i32, i32) = (840, 207);
    const FORGET_FIRST: (i32, i32) = (846, 267);
    const PAIR: (i32, i32) = (600, 374);
    const DESK: (i32, i32) = (500, 505);
    const CONNECT_DESK: (i32, i32) = (794, 504);
    const PAIR_PC: (i32, i32) = (600, 557);
    const LIVE_PREVIEWS: (i32, i32) = (840, 616);
    const SIZE_Y: i32 = 372;
    const QUALITY_Y: i32 = 482;
    const CONNECT: (i32, i32) = (480, 554);
    const FORGET_PC: (i32, i32) = (480, 608);

    const ACTIONS_XML: &str = r#"<node>
      <interface name="org.gtk.Actions">
        <method name="Activate">
          <arg type="s" direction="in"/><arg type="av" direction="in"/>
          <arg type="a{sv}" direction="in"/>
        </method>
      </interface>
    </node>"#;

    const SYSTEMD_XML: &str = r#"<node>
      <interface name="org.freedesktop.systemd1.Manager">
        <method name="GetUnitFileState">
          <arg type="s" direction="in"/><arg type="s" direction="out"/>
        </method>
        <method name="EnableUnitFiles">
          <arg type="as" direction="in"/><arg type="b" direction="in"/><arg type="b" direction="in"/>
        </method>
        <method name="DisableUnitFiles">
          <arg type="as" direction="in"/><arg type="b" direction="in"/>
        </method>
        <method name="Reload"/>
        <method name="StartUnit">
          <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/>
        </method>
        <method name="StopUnit">
          <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/>
        </method>
      </interface>
    </node>"#;

    /// systemd, with the unit turned off until told otherwise.
    fn systemd(session: &Session) -> Service {
        let on = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        Service::builder("org.freedesktop.systemd1")
            .object("/org/freedesktop/systemd1", SYSTEMD_XML, move |call| {
                use std::sync::atomic::Ordering;
                let job = || {
                    let job = glib::variant::ObjectPath::try_from("/job/1").expect("a path");
                    Some((job,).to_variant())
                };
                Ok(match call.method.as_str() {
                    "GetUnitFileState" => {
                        let state = if on.load(Ordering::SeqCst) {
                            "enabled"
                        } else {
                            "disabled"
                        };
                        Some((state,).to_variant())
                    }
                    "EnableUnitFiles" => {
                        on.store(true, Ordering::SeqCst);
                        None
                    }
                    "DisableUnitFiles" => {
                        on.store(false, Ordering::SeqCst);
                        None
                    }
                    "StartUnit" | "StopUnit" => job(),
                    _ => None,
                })
            })
            .start(session.session_bus().address())
    }

    fn stand_in_program(session: &Session) -> String {
        let directory = session.directory().join("bin");
        std::fs::create_dir_all(&directory).unwrap();
        let program = directory.join("meridian-stream");
        let running = session.directory().join("pairing");
        let entered = session.directory().join("entered");
        let laptop = session.directory().join("data/meridian-stream/pcs/cd34");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = pair-enter ]; then\n  read code\n  \
             echo \"$* $code\" > {}\n  printf 'Laptop\\nlaptop.lan\\n' > {}\n  exit 0\nfi\n\
             echo $$ > {}\necho 123456\nexec sleep 60\n",
            entered.display(),
            laptop.display(),
            running.display()
        );
        std::fs::write(&program, script).unwrap();
        let mut permissions = std::fs::metadata(&program).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&program, permissions).unwrap();
        format!("{}:{}", directory.display(), std::env::var("PATH").unwrap())
    }

    fn open() -> (Settings, Service) {
        let session = Session::builder().size(1600, 900).start();
        let devices = session.directory().join("data/meridian-stream/devices");
        std::fs::create_dir_all(&devices).unwrap();
        std::fs::write(devices.join("abcd"), "Tablet\n").unwrap();
        std::fs::write(devices.join("ef01"), "Laptop\n").unwrap();
        let pcs = session.directory().join("data/meridian-stream/pcs");
        std::fs::create_dir_all(&pcs).unwrap();
        std::fs::write(pcs.join("ab12"), "Desk\ndesk.lan\nauto\n\nauto\n2\n").unwrap();
        let systemd = systemd(&session);
        let path = stand_in_program(&session);
        let settings = Settings::launched(session, &[("PATH", path)]).tall(900);
        settings.open(Page::Streaming);
        (settings, systemd)
    }

    #[test]
    fn allowing_it_starts_the_unit_for_this_session_and_the_next() {
        let (settings, systemd) = open();
        settings.click(ALLOW.0, ALLOW.1);
        wait_until("the unit started", || {
            !systemd.calls_to("StartUnit").is_empty()
        });
        assert_eq!(systemd.calls_to("EnableUnitFiles").len(), 1);
        settings.click(ALLOW.0, ALLOW.1);
        wait_until("the unit stopped", || {
            !systemd.calls_to("DisableUnitFiles").is_empty()
        });
        assert_eq!(systemd.calls_to("StopUnit").len(), 1);
    }

    #[test]
    fn asking_each_time_is_kept_in_settings() {
        let (settings, _systemd) = open();
        settings.click(CONFIRM.0, CONFIRM.1);
        wait_until("asking each time to be kept", || {
            settings
                .session
                .config()
                .get::<meridian_config::groups::Stream>()
                .confirm_connections
        });
    }

    #[test]
    fn a_device_forgotten_has_no_file_left() {
        let (settings, _systemd) = open();
        let devices = settings
            .session
            .directory()
            .join("data/meridian-stream/devices");
        settings.click(FORGET_FIRST.0, FORGET_FIRST.1);
        wait_until("Laptop forgotten", || !devices.join("ef01").exists());
        assert!(devices.join("abcd").exists());
    }

    fn desk(settings: &Settings) -> std::path::PathBuf {
        settings
            .session
            .directory()
            .join("data/meridian-stream/pcs/ab12")
    }

    #[test]
    fn a_pc_is_paired_with_by_the_code_it_shows() {
        let (settings, _systemd) = open();
        settings.click_to_open(PAIR_PC.0, PAIR_PC.1);
        let compositor = settings.session.compositor();
        compositor.type_text("laptop.lan");
        settings.keys(&["Tab"]);
        compositor.type_text("654321");
        settings.keys(&["Return"]);
        let entered = settings.session.directory().join("entered");
        wait_until("the code entered", || {
            std::fs::read_to_string(&entered).is_ok_and(|said| !said.is_empty())
        });
        assert_eq!(
            std::fs::read_to_string(&entered).unwrap(),
            "pair-enter -- laptop.lan 654321\n"
        );
    }

    #[test]
    fn what_a_pc_is_shown_at_is_kept_in_its_file() {
        let (settings, _systemd) = open();
        settings.click_to_open(DESK.0, DESK.1);
        settings.pick(SIZE_Y, &["End"]);
        settings.pick(QUALITY_Y, &["End"]);
        let desk = desk(&settings);
        wait_until("half the size, faster", || {
            std::fs::read_to_string(&desk).unwrap() == "Desk\ndesk.lan\n1/2\n\nfaster\n2"
        });
    }

    fn asked_of_the_shell(press: impl FnOnce(&Settings)) -> (String, Vec<String>) {
        let (settings, _systemd) = open();
        let shell = Service::builder("org.meridian.Shell")
            .object("/org/meridian/Shell", ACTIONS_XML, |_| Ok(None))
            .start(settings.session.session_bus().address());
        press(&settings);
        wait_until("the shell asked", || !shell.calls_to("Activate").is_empty());
        let (action, said, _): (String, Vec<glib::Variant>, HashMap<String, glib::Variant>) =
            shell.calls_to("Activate")[0].parameters.get().unwrap();
        (action, said.iter().filter_map(glib::Variant::get).collect())
    }

    #[test]
    fn connecting_to_a_pc_is_left_to_the_shell() {
        let asked = asked_of_the_shell(|settings| {
            settings.click_to_open(DESK.0, DESK.1);
            settings.click(CONNECT.0, CONNECT.1);
        });
        assert_eq!(
            asked,
            ("stream-connect".to_owned(), vec!["ab12".to_owned()])
        );
    }

    #[test]
    fn a_pc_is_connected_to_from_its_row() {
        let asked = asked_of_the_shell(|settings| settings.click(CONNECT_DESK.0, CONNECT_DESK.1));
        assert_eq!(
            asked,
            ("stream-connect".to_owned(), vec!["ab12".to_owned()])
        );
    }

    #[test]
    fn a_pc_forgotten_has_no_file_left() {
        let (settings, _systemd) = open();
        settings.click_to_open(DESK.0, DESK.1);
        settings.click(FORGET_PC.0, FORGET_PC.1);
        let desk = desk(&settings);
        wait_until("Desk forgotten", || !desk.exists());
    }

    #[test]
    fn live_previews_are_kept_in_settings() {
        let (settings, _systemd) = open();
        settings.click(LIVE_PREVIEWS.0, LIVE_PREVIEWS.1);
        wait_until("live previews to be kept", || {
            settings
                .session
                .config()
                .get::<meridian_config::groups::Stream>()
                .live_previews
        });
    }

    #[test]
    fn a_code_shows_while_pairing_and_closing_stops_it() {
        let (settings, _systemd) = open();
        let running = settings.session.directory().join("pairing");
        settings.click_to_open(PAIR.0, PAIR.1);
        wait_until("the program started", || running.exists());
        let pid = std::fs::read_to_string(&running).unwrap();
        let alive = || std::path::Path::new("/proc").join(pid.trim()).exists();
        assert!(alive());
        settings.session.compositor().settle();
        settings.keys(&["Escape"]);
        wait_until("the program stopped", || !alive());
    }
}
