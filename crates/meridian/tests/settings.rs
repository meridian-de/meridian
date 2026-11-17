//! The session's settings, through a keyfile as `GSettings` keeps them.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

use meridian::{
    config::SettingsSource,
    control::{
        Fake, KeyAction, Request, Response, StyleAsk, StyleInUse, StyleKind, StyleSide, Switch,
        TouchAction,
    },
};
use meridian_config::groups::{
    DeviceSettings, DeviceType, DisplayIdentity, Displays, KeptDisplay, Sound, Windows, Workspaces,
};
use tempfile::TempDir;

use support::{
    Heard, Session, Solid, compiled_schemas,
    haptics::{Feel, Haptics},
    toplevels::{Dock, Iconic, Told},
    wait_until,
};

const TITLEBAR: i32 = 40;
const KEY_Y: u32 = 21;

struct Keyfile {
    _directory: TempDir,
    path: PathBuf,
    config: meridian_config::Store,
}

impl Keyfile {
    fn new(groups: &[(&str, &[(&str, &str)])]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("keyfile");
        let config = meridian_config::Store::at(directory.path());
        // No picture over the color, whatever the system's default is.
        config
            .update::<meridian_config::groups::Wallpaper>(|wallpaper| {
                wallpaper.placement = meridian_config::groups::Placement::None;
                "#d0d0d0".clone_into(&mut wallpaper.color);
            })
            .unwrap();
        let keyfile = Self {
            _directory: directory,
            path,
            config,
        };
        keyfile.write(groups);
        keyfile
    }

    fn write(&self, groups: &[(&str, &[(&str, &str)])]) {
        let mut text = String::new();
        for (group, keys) in groups {
            writeln!(text, "[{group}]").unwrap();
            for (key, value) in *keys {
                writeln!(text, "{key}={value}").unwrap();
            }
        }
        let written = self.path.with_extension("new");
        std::fs::write(&written, text).unwrap();
        std::fs::rename(written, &self.path).unwrap();
    }

    fn session(&self) -> Session {
        let file = self.path.clone();
        let store = self.config.clone();
        Session::configured(|config| {
            config.settings = SettingsSource::Keyfile {
                file,
                schemas: compiled_schemas(),
                config: store,
            };
        })
    }
}

fn gone(session: &Session, id: meridian::WindowId) -> bool {
    session.windows().iter().all(|window| window.id != id)
}

#[test]
fn the_background_is_the_session_s_colour() {
    let keyfile = Keyfile::new(&[]);
    (keyfile.config)
        .update::<meridian_config::groups::Wallpaper>(|wallpaper| {
            "#305070".clone_into(&mut wallpaper.color);
        })
        .unwrap();
    let session = keyfile.session();
    wait_until(
        || session.screenshot().pixel(10, 10) == [0x30, 0x50, 0x70],
        "the background colour",
    );
}

fn style_of(session: &Session, ask: StyleAsk) -> Response {
    session.request(Request::Style(ask))
}

fn in_use(session: &Session) -> StyleInUse {
    match style_of(session, StyleAsk::InUse) {
        Response::StyleInUse(in_use) => *in_use,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_style_goes_to_the_setting_and_a_window_follows() {
    let keyfile = Keyfile::new(&[]);
    let session = keyfile.session();
    let (_client, window) = session.open_window(Solid::new("solid", 0xFF0000).size(300, 200));
    let spot = (window.x + window.width / 2, window.y + TITLEBAR / 2);
    let dark_titlebar = |session: &Session| {
        session
            .screenshot()
            .pixel(spot.0, spot.1)
            .iter()
            .all(|&channel| channel < 80)
    };
    assert_eq!(in_use(&session).style, "light");
    assert_eq!(
        style_of(&session, StyleAsk::Go(Switch::On)),
        Response::StyleIs { dark: true }
    );
    wait_until(|| dark_titlebar(&session), "the titlebar turning dark");
    assert_eq!(in_use(&session).style, "dark");
    assert_eq!(
        style_of(&session, StyleAsk::Go(Switch::Toggle)),
        Response::StyleIs { dark: false }
    );
    wait_until(|| !dark_titlebar(&session), "the titlebar turning light");
}

#[test]
fn the_shortcut_toggles_the_style() {
    let keyfile = Keyfile::new(&[]);
    let session = keyfile.session();
    session.chord(&["Control_L", "Super_L", "t"]);
    wait_until(|| in_use(&session).style == "dark", "the dark style");
    session.chord(&["Control_L", "Super_L", "t"]);
    wait_until(|| in_use(&session).style == "light", "the light style");
}

#[test]
fn a_cursor_theme_not_there_is_refused_and_a_size_is_kept() {
    let keyfile = Keyfile::new(&[]);
    let session = keyfile.session();
    let refused = session
        .ask(Request::Style(StyleAsk::Cursor {
            name: Some("no-such-theme".to_owned()),
            side: Some(StyleSide::Dark),
            size: None,
        }))
        .recv()
        .unwrap();
    assert!(matches!(refused, Response::Error(_)), "{refused:?}");
    assert_eq!(
        style_of(
            &session,
            StyleAsk::Cursor {
                name: None,
                side: None,
                size: Some(48),
            }
        ),
        Response::Done
    );
    assert_eq!(in_use(&session).cursor.size, 48);
}

#[test]
fn an_accent_is_picked_by_name_and_listed_in_use() {
    let keyfile = Keyfile::new(&[]);
    let session = keyfile.session();
    style_of(
        &session,
        StyleAsk::Pick(StyleKind::Accent, "green".to_owned()),
    );
    assert_eq!(in_use(&session).accent, "green");
    let Response::StyleChoices(choices) = style_of(&session, StyleAsk::Choices(StyleKind::Accent))
    else {
        panic!("no choices");
    };
    let marked: Vec<_> = choices
        .iter()
        .filter(|choice| !choice.uses.is_empty())
        .map(|choice| choice.id.as_str())
        .collect();
    assert_eq!(marked, ["green"]);
    style_of(
        &session,
        StyleAsk::Pick(StyleKind::Accent, "wallpaper".to_owned()),
    );
    assert_eq!(in_use(&session).accent, "wallpaper");
}

#[test]
fn the_titlebar_buttons_follow_the_setting() {
    fn layout(layout: &'static str) -> impl FnOnce(&mut Windows) {
        move |windows| layout.clone_into(&mut windows.button_layout)
    }
    let keyfile = Keyfile::new(&[]);
    (keyfile.config)
        .update(layout("close,minimize,maximize:"))
        .expect("the buttons written");
    let session = keyfile.session();
    let (_client, window) = session.open_window(Solid::new("solid", 0xFF0000).size(300, 200));
    // The second slot from the left: minimize.
    let slot = (window.x + 18 + 7 + 23, window.y + TITLEBAR / 2);
    let before = session.screenshot().pixel(slot.0, slot.1);

    (keyfile.config)
        .update(layout(":close"))
        .expect("the buttons written");
    wait_until(
        || session.screenshot().pixel(slot.0, slot.1) != before,
        "the titlebar changing",
    );
    session.click(slot.0, slot.1);
    session.settle();
    assert!(!session.window(window.id).minimized);
    session.click(window.x + window.width - 18 - 7, slot.1);
    wait_until(|| gone(&session, window.id), "the close button closing");
}

#[test]
fn hidden_titlebar_buttons_are_not_drawn_or_pressed() {
    let keyfile = Keyfile::new(&[]);
    let session = keyfile.session();
    let (_client, window) = session.open_window(Solid::new("solid", 0xFF0000).size(300, 200));
    // The first slot from the left: close.
    let slot = (window.x + 18 + 7, window.y + TITLEBAR / 2);
    let before = session.screenshot().pixel(slot.0, slot.1);

    (keyfile.config)
        .update(|buttons: &mut meridian_config::groups::WindowButtons| buttons.hidden = true)
        .expect("the buttons hidden");
    wait_until(
        || session.screenshot().pixel(slot.0, slot.1) != before,
        "the titlebar changing",
    );
    session.click(slot.0, slot.1);
    session.settle();
    assert!(!gone(&session, window.id), "closed by a hidden button");
}

#[test]
fn shortcuts_come_from_their_file() {
    use meridian_config::groups::Shortcuts;
    let keyfile = Keyfile::new(&[]);
    (keyfile.config)
        .update(|shortcuts: &mut Shortcuts| shortcuts.set("close", vec!["<Super>q".to_owned()]))
        .expect("the shortcuts written");
    let session = keyfile.session();
    let (client, window) = session.open_window(Solid::new("solid", 0xFF0000).with_input());
    session.chord(&["Alt_L", "F4"]);
    session.type_text("x");
    client
        .heard()
        .wait_for("x", |heard| *heard == Heard::Text("x".to_owned()));
    assert!(!gone(&session, window.id));
    session.chord(&["Super_L", "q"]);
    wait_until(|| gone(&session, window.id), "Super+Q closing the window");
}

#[test]
fn a_custom_shortcut_from_its_file_runs_its_command() {
    use meridian_config::groups::{CustomShortcut, Shortcuts};
    let directory = tempfile::tempdir().unwrap();
    let ran = directory.path().join("ran");
    let command = format!("touch {}", ran.display());
    let keyfile = Keyfile::new(&[]);
    (keyfile.config)
        .update(|shortcuts: &mut Shortcuts| {
            shortcuts.custom = vec![CustomShortcut {
                name: "Probe".to_owned(),
                command,
                accelerator: "<Super>b".to_owned(),
            }];
        })
        .expect("the shortcuts written");
    let session = keyfile.session();
    session.chord(&["Super_L", "b"]);
    wait_until(|| Path::new(&ran).exists(), "the command running");
}

#[test]
fn the_keyboard_follows_its_file() {
    use meridian_config::groups::Keyboard;
    let keyfile = Keyfile::new(&[]);
    (keyfile.config)
        .update(|keyboard: &mut Keyboard| keyboard.layouts = vec!["de".to_owned()])
        .expect("the keyboard settings written");
    let session = keyfile.session();
    let (client, _) = session.open_window(Solid::new("probe", 0xFF0000).with_input());
    let heard = client.heard();
    heard.wait_for("the keyboard", |heard| *heard == Heard::Focus(true));
    let mark = heard.mark();
    session.key("z", KeyAction::Tap);
    heard.wait_since(mark, "z where the German layout has it", |heard| {
        *heard
            == Heard::Key {
                code: KEY_Y,
                pressed: true,
            }
    });

    (keyfile.config)
        .update(|keyboard: &mut Keyboard| {
            keyboard.repeat_interval = 50;
            keyboard.repeat_delay = 300;
        })
        .expect("the keyboard settings written");
    heard.wait_for("the repeat from the file", |heard| {
        *heard
            == Heard::Repeat {
                rate: 20,
                delay: 300,
            }
    });
}

const NUM_LOCK: u32 = 1 << 4;

fn num_locked(heard: &Heard) -> bool {
    matches!(heard, Heard::Modifiers { locked, .. } if locked & NUM_LOCK != 0)
}

#[test]
fn num_lock_is_on_from_the_start_and_through_a_new_layout() {
    let keyfile = Keyfile::new(&[]);
    let session = keyfile.session();
    let (client, _) = session.open_window(Solid::new("probe", 0xFF0000).with_input());
    let heard = client.heard();
    heard.wait_for("Num Lock on", num_locked);

    (keyfile.config)
        .update(|keyboard: &mut meridian_config::groups::Keyboard| {
            keyboard.layouts = vec!["de".to_owned()];
        })
        .expect("the keyboard settings written");
    wait_until(
        || {
            let mark = heard.mark();
            session.key("z", KeyAction::Tap);
            heard.wait_since(mark, "a key", |heard| {
                matches!(heard, Heard::Key { pressed: true, .. })
            }) == Heard::Key {
                code: KEY_Y,
                pressed: true,
            }
        },
        "z where the German layout has it",
    );
    let modifiers = heard
        .heard()
        .into_iter()
        .rev()
        .find(|heard| matches!(heard, Heard::Modifiers { .. }));
    assert!(
        modifiers.as_ref().is_some_and(num_locked),
        "Num Lock off: {modifiers:?}"
    );
}

#[test]
fn num_lock_stays_off_when_set_to() {
    let keyfile = Keyfile::new(&[]);
    keyfile
        .config
        .update(|device: &mut DeviceSettings| device.num_lock_at_start = false)
        .expect("the device's settings written");
    let session = keyfile.session();
    let (client, _) = session.open_window(Solid::new("probe", 0xFF0000).with_input());
    let heard = client.heard();
    heard.wait_for("the keyboard", |heard| *heard == Heard::Focus(true));
    session.type_text("a");
    heard.wait_for("a", |heard| *heard == Heard::Text("a".to_owned()));
    assert!(!heard.heard().iter().any(num_locked));
}

#[test]
fn the_wallpaper_is_the_session_s() {
    let directory = tempfile::tempdir().unwrap();
    let picture = directory.path().join("red.png");
    support::write_png(&picture, 20, 10, |_, _| [0xFF, 0x00, 0x00, 0xFF]);
    let keyfile = Keyfile::new(&[]);
    (keyfile.config)
        .update::<meridian_config::groups::Wallpaper>(|wallpaper| {
            "#102030".clone_into(&mut wallpaper.color);
            wallpaper.picture = format!("file://{}", picture.display());
            wallpaper.placement = meridian_config::groups::Placement::Centered;
        })
        .unwrap();
    let session = keyfile.session();
    let (width, height) = session.size;
    wait_until(
        || {
            let shot = session.screenshot();
            shot.pixel(width / 2, height / 2) == [0xFF, 0x00, 0x00]
                && shot.pixel(10, 10) == [0x10, 0x20, 0x30]
        },
        "the picture centred on the colour",
    );
}

#[test]
fn displays_are_set_up_as_the_session_kept_them() {
    let keyfile = Keyfile::new(&[]);
    let kept = KeptDisplay {
        identity: DisplayIdentity {
            connector: "HEADLESS-1".to_owned(),
            ..DisplayIdentity::default()
        },
        enabled: true,
        width: 0,
        height: 0,
        refresh: 0,
        x: 0,
        y: 0,
        transform: 0,
        scale: 2.0,
        primary: false,
        variable_refresh_rate: false,
        hdr: false,
    };
    keyfile
        .config
        .update::<Displays>(|displays| displays.layouts = vec![vec![kept]])
        .unwrap();
    let session = keyfile.session();
    let (width, height) = session.size;
    wait_until(
        || {
            let output = &session.outputs()[0];
            (output.width, output.height) == (width / 2, height / 2)
        },
        "the output at the scale kept",
    );
}

#[test]
fn fixed_workspaces_are_as_many_as_set() {
    let keyfile = Keyfile::new(&[]);
    keyfile
        .config
        .update::<Workspaces>(|workspaces| {
            workspaces.dynamic = false;
            workspaces.count = 3;
        })
        .unwrap();
    let session = keyfile.session();
    let count = || match session.request(meridian::control::Request::Workspaces(None)) {
        meridian::control::Response::Workspaces { count, .. } => count,
        other => panic!("workspaces: {other:?}"),
    };
    wait_until(|| count() == 3, "three workspaces");
    keyfile
        .config
        .update::<Workspaces>(|workspaces| workspaces.count = 2)
        .unwrap();
    wait_until(|| count() == 2, "the count following the setting");
}

#[test]
fn a_kind_of_tick_switched_off_in_the_sound_settings_is_not_felt() {
    let keyfile = Keyfile::new(&[]);
    keyfile
        .config
        .update::<Sound>(|sound| sound.vibrate_keys = false)
        .unwrap();
    let session = keyfile.session();
    session.request(Request::Fake(Fake::Motor(true)));
    let mut haptics = Haptics::connect(session.connect());
    let felt = |haptics: &mut Haptics, feel: Feel| {
        haptics.feel(feel);
        match session.request(Request::Felt) {
            Response::Felt(felt) => felt,
            other => panic!("felt: {other:?}"),
        }
    };
    assert_eq!(felt(&mut haptics, Feel::Key), Vec::<String>::new());
    assert_eq!(felt(&mut haptics, Feel::Control), ["control"]);
    keyfile
        .config
        .update::<Sound>(|sound| sound.vibrate_keys = true)
        .unwrap();
    wait_until(
        || felt(&mut haptics, Feel::Key) == ["key"],
        "keys felt once switched on",
    );
}

#[test]
fn windows_minimize_the_way_set() {
    let keyfile = Keyfile::new(&[]);
    (keyfile.config)
        .update(|motion: &mut meridian_config::groups::Motion| {
            motion.animations = true;
            motion.minimize_effect = meridian_config::groups::MinimizeEffect::MagicLamp;
            motion.speed = 0.25;
        })
        .expect("the motion settings written");
    let session = keyfile.session();
    let iconic = Iconic::new(&session, 0x3060C0);
    session.settle();
    assert!(iconic.seen_bent(&session, true, [0x30, 0x60, 0xC0]));
}

#[test]
fn minimized_windows_draw_on_for_docks_when_set() {
    let keyfile = Keyfile::new(&[]);
    keyfile
        .config
        .update::<meridian_config::groups::Dock>(|dock| dock.live_previews = true)
        .unwrap();
    let session = keyfile.session();
    let dock = Dock::new(session.connect());
    let (client, window) = session.open_window(Solid::new("live", 0x3060C0).hearing_frames());
    session.minimize(window.id, Switch::On);
    dock.heard()
        .wait_for("a preview", |told| matches!(told, Told::Preview { .. }));
    session.settle();
    let mark = client.heard().mark();
    session.request(Request::Resize {
        window: window.id,
        width: 600,
        height: 300,
    });
    client
        .heard()
        .wait_since(mark, "asked to draw while minimized", |heard| {
            matches!(heard, Heard::Framed(_))
        });
}

fn left_half(windows: impl FnOnce(&mut Windows)) -> (i32, i32, i32, i32) {
    left_half_of(|borders| borders.enabled = false, windows)
}

fn left_half_of(
    borders: impl FnOnce(&mut meridian_config::groups::WindowBorders),
    windows: impl FnOnce(&mut Windows),
) -> (i32, i32, i32, i32) {
    let keyfile = Keyfile::new(&[]);
    keyfile
        .config
        .update(borders)
        .expect("the window borders written");
    keyfile
        .config
        .update(windows)
        .expect("the window settings written");
    let session = keyfile.session();
    let (_client, window) = session.open_window(Solid::new("tiled", 0xFF0000).size(300, 200));
    session.move_window(window.id, 300, 200);
    session.settle();
    session.drag((450, 220), (0, 300));
    session.settle();
    support::frame(&session.window(window.id))
}

#[test]
fn without_gaps_a_tile_touches_the_screen_s_edges() {
    let (_, height) = support::SIZE;
    let room = |windows: &mut Windows| windows.window_gaps = false;
    assert_eq!(left_half(room), (0, 0, support::SIZE.0 / 2, height));
}

#[test]
fn with_gaps_a_tile_keeps_a_pixel_of_room_at_least() {
    let (width, height) = support::SIZE;
    let room = |windows: &mut Windows| {
        windows.tile_gap_inner = 0;
        windows.tile_gap_outer = 0;
    };
    // An odd pixel between tiles goes to the one on the right.
    assert_eq!(left_half(room), (1, 1, width / 2 - 1, height - 2));
}

#[test]
fn a_tile_makes_room_for_the_border_set() {
    let (_, height) = support::SIZE;
    let border = |borders: &mut meridian_config::groups::WindowBorders| {
        borders.enabled = true;
        borders.width = 3;
        borders.default_colors = false;
    };
    let (x, y, _, tall) = left_half_of(border, |_| {});
    assert_eq!((x, y, tall), (11, 11, height - 22));
}

fn along_the_bottom(session: &Session, x: f64, by: f64) {
    const BOTTOM: f64 = 635.0;
    let touch = |action| session.request(Request::Touch(action));
    touch(TouchAction::Down {
        finger: 1,
        x,
        y: BOTTOM,
    });
    for step in 1..=8 {
        touch(TouchAction::Move {
            finger: 1,
            x: x + by * f64::from(step) / 8.0,
            y: BOTTOM,
        });
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::sleep(std::time::Duration::from_millis(150));
    touch(TouchAction::Up { finger: 1 });
}

fn phone() -> Keyfile {
    let keyfile = Keyfile::new(&[]);
    keyfile
        .config
        .update(|device: &mut DeviceSettings| device.device_type = DeviceType::Phone)
        .expect("the device's settings written");
    keyfile
}

#[test]
fn on_a_phone_one_finger_along_the_bottom_goes_between_windows_until_set_not_to() {
    let keyfile = phone();
    let session = keyfile.session();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let active = || match session.request(Request::Workspaces(None)) {
        Response::Workspaces { count, active } => (count, active),
        other => panic!("workspaces: {other:?}"),
    };
    let (_first_client, first) = session.open_window(Solid::new("first", 0xFF0000));
    let (_second_client, _second) = session.open_window(Solid::new("second", 0x00FF00));
    wait_until(|| active() == (2, 2), "a workspace for each window");
    along_the_bottom(&session, 100.0, 500.0);
    wait_until(|| active() == (2, 1), "the first window shown");
    // Written on a phone's defaults, as Settings writes it there.
    (keyfile.config.clone().on(meridian_config::Device::Phone))
        .update(|device: &mut DeviceSettings| device.bottom_edge_gestures = false)
        .expect("the device's settings written");
    std::thread::sleep(std::time::Duration::from_millis(500));
    along_the_bottom(&session, 600.0, -500.0);
    session.settle();
    assert!(
        session.window(first.id).focused,
        "the window shown changed with the gesture set off"
    );
}

#[test]
fn set_as_a_phone_the_session_fills_its_display_with_each_window() {
    let keyfile = phone();
    let session = keyfile.session();
    let (_client, window) = session.open_window(Solid::new("held", 0xFF0000));
    wait_until(
        || {
            session
                .windows()
                .iter()
                .any(|shown| shown.id == window.id && shown.maximized)
        },
        "the window maximized",
    );
}

#[test]
fn a_phone_fills_its_display_with_each_window_and_a_tablet_does_not() {
    let keyfile = phone();
    let session = keyfile.session();
    let (_client, window) = session.open_window(Solid::new("held", 0xFF0000).size(300, 200));
    let maximized = |session: &Session, id| {
        session
            .windows()
            .iter()
            .any(|shown| shown.id == id && shown.maximized)
    };
    wait_until(|| maximized(&session, window.id), "the window maximized");
    keyfile
        .config
        .update(|device: &mut DeviceSettings| device.device_type = DeviceType::Tablet)
        .expect("the device's settings written");
    std::thread::sleep(std::time::Duration::from_millis(500));
    let (_other, free) = session.open_window(Solid::new("free", 0x00FF00).size(300, 200));
    session.settle();
    assert!(
        !maximized(&session, free.id),
        "a window maximized on a tablet"
    );
}
