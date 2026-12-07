//! Settings, questions and screenshots.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::mpsc};

use gio::{DBusSignalFlags, prelude::*};
use glib::{Variant, variant::ObjectPath};
use meridian_config::groups::{
    Accent, Fonts, Motion, Sound, Style, Themes, WallpaperAccent, Windows,
};
use meridian_testing::{PATIENCE, Session, SessionBuilder, Window, wait_until};
use support::{BACKEND, OBJECT, Png, Portal, close_to, dialog, response};

const APPEARANCE: &str = "org.freedesktop.appearance";

mod settings {
    use super::*;

    #[test]
    fn the_appearance_namespace_has_the_keys_meridian_holds_settings_for() {
        let portal = Portal::start();
        let namespaces = portal.read_all(&[APPEARANCE]);
        let appearance = &namespaces[APPEARANCE];
        let mut keys: Vec<&str> = appearance.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["accent-color", "color-scheme", "reduced-motion"]);
        assert_eq!(appearance["color-scheme"].get::<u32>(), Some(2));
        assert_eq!(appearance["reduced-motion"].get::<u32>(), Some(0));
        let (red, green, blue) = appearance["accent-color"]
            .get::<(f64, f64, f64)>()
            .expect("a colour");
        assert!(
            blue > red && blue > green,
            "blue by default, not {red} {green} {blue}"
        );
        assert_eq!(namespaces.len(), 1);
    }

    #[test]
    fn a_preference_follows_the_settings() {
        let portal = Portal::start();
        portal.dark();
        wait_until("the scheme read as dark", || {
            portal
                .read_one(APPEARANCE, "color-scheme")
                .is_ok_and(|value| value.get::<u32>() == Some(1))
        });
        portal.appearance(|appearance| appearance.accent = Accent::Orange);
        wait_until("the accent read as orange", || {
            portal
                .read_one(APPEARANCE, "accent-color")
                .ok()
                .and_then(|value| value.get::<(f64, f64, f64)>())
                .is_some_and(|(red, green, blue)| red > green && red > blue)
        });
    }

    #[test]
    fn the_wallpaper_s_accent_is_read_exactly() {
        let portal = Portal::start();
        let accent_is = |expected: u32| {
            let [red, green, blue, _] = meridian_accent::rgba(expected);
            let wanted = (f64::from(red), f64::from(green), f64::from(blue));
            wait_until(&format!("the accent read as {expected:06x}"), || {
                portal
                    .read_one(APPEARANCE, "accent-color")
                    .ok()
                    .and_then(|value| value.get::<(f64, f64, f64)>())
                    == Some(wanted)
            });
        };
        (portal.session.config())
            .update(|wallpaper: &mut WallpaperAccent| {
                "#112233".clone_into(&mut wallpaper.light);
                "#445566".clone_into(&mut wallpaper.dark);
            })
            .expect("the wallpaper's accents written");
        accent_is(0x0f8b8d);
        portal.appearance(|appearance| appearance.accent_from_wallpaper = true);
        accent_is(0x112233);
        portal.dark();
        accent_is(0x445566);
        // Toolkits that know the named accents only are told the nearest.
        let nearest = meridian_accent::nearest_known(0x445566);
        wait_until("the nearest named accent", || {
            portal
                .read_one("org.gnome.desktop.interface", "accent-color")
                .ok()
                .and_then(|value| value.str().map(str::to_owned))
                .is_some_and(|name| name == nearest)
        });
    }

    #[test]
    fn an_unknown_key_is_an_error() {
        let portal = Portal::start();
        assert!(portal.read_one(APPEARANCE, "nonsense").is_err());
        assert!(portal.read_one("org.example.nothing", "nonsense").is_err());
    }

    #[test]
    fn a_key_meridian_holds_no_setting_for_is_not_told() {
        let portal = Portal::start();
        assert!(
            portal
                .read_one("org.gnome.desktop.interface", "cursor-blink")
                .is_err()
        );
        let everything = portal.read_all(&[]);
        assert!(!everything.contains_key("org.gnome.desktop.peripherals.mouse"));
        assert!(!everything["org.gnome.desktop.interface"].contains_key("cursor-blink"));
    }

    #[test]
    fn the_window_buttons_are_read_as_set() {
        let portal = Portal::start();
        let layout = "appmenu:minimize,maximize,close";
        (portal.session.config())
            .update::<Windows>(|windows| layout.clone_into(&mut windows.button_layout))
            .expect("the buttons written");
        wait_until("the buttons read as set", || {
            portal
                .read_one("org.gnome.desktop.wm.preferences", "button-layout")
                .is_ok_and(|value| value.str() == Some(layout))
        });
    }

    #[test]
    fn the_sound_theme_is_told_from_the_sound_settings() {
        let portal = Portal::start();
        let theme = || {
            portal
                .read_one("org.gnome.desktop.sound", "theme-name")
                .ok()
                .and_then(|value| value.str().map(str::to_owned))
        };
        assert_eq!(theme().as_deref(), Some("Meridian"));
        (portal.session.config())
            .update::<Sound>(|sound| {
                sound.theme = "zz-sounds".to_owned();
                sound.event_sounds = false;
            })
            .expect("the sound settings written");
        wait_until("the theme told as set", || {
            theme().as_deref() == Some("zz-sounds")
        });
        let sound = &portal.read_all(&["org.gnome.desktop.sound"])["org.gnome.desktop.sound"];
        assert_eq!(sound["event-sounds"].get::<bool>(), Some(false));
    }

    #[test]
    fn motion_is_told_from_the_motion_settings() {
        let portal = Portal::start();
        let told = || {
            let animations = portal
                .read_one("org.gnome.desktop.interface", "enable-animations")
                .ok()
                .and_then(|value| value.get::<bool>());
            let reduced = portal
                .read_one("org.freedesktop.appearance", "reduced-motion")
                .ok()
                .and_then(|value| value.get::<u32>());
            (animations, reduced)
        };
        (portal.session.config())
            .update::<Motion>(|motion| {
                motion.animations = true;
                motion.reduced_motion = false;
            })
            .expect("the motion written");
        wait_until("animations told", || told() == (Some(true), Some(0)));
        (portal.session.config())
            .update::<Motion>(|motion| {
                motion.animations = false;
                motion.reduced_motion = true;
            })
            .expect("the motion written");
        wait_until("less motion told", || told() == (Some(false), Some(1)));
    }

    #[test]
    fn the_fonts_are_told_from_the_font_settings() {
        let portal = Portal::start();
        let told = |namespace: &str, key: &str| {
            portal
                .read_one(namespace, key)
                .ok()
                .and_then(|value| value.str().map(str::to_owned))
        };
        let titlebar = || told("org.gnome.desktop.wm.preferences", "titlebar-font");
        assert_eq!(titlebar().as_deref(), Some("Inter Variable Bold 11"));
        (portal.session.config())
            .update::<Fonts>(|fonts| {
                fonts.interface = "Serif 12".to_owned();
                fonts.titlebar = "Sans 10".to_owned();
            })
            .expect("the fonts written");
        wait_until("the fonts told as set", || {
            told("org.gnome.desktop.interface", "font-name").as_deref() == Some("Serif 12")
                && titlebar().as_deref() == Some("Sans 10")
        });
    }

    #[test]
    fn the_themes_shown_follow_the_style() {
        let portal = Portal::start();
        for theme in ["paper", "paper-dark", "plain"] {
            let folder = portal.session.directory().join("data/themes").join(theme);
            std::fs::create_dir_all(folder.join("gtk-3.0")).unwrap();
        }
        let told = |key: &str| {
            portal
                .read_one("org.gnome.desktop.interface", key)
                .ok()
                .and_then(|value| value.str().map(str::to_owned))
        };
        let shown = |gtk: &str, cursor: &str| {
            told("gtk-theme").as_deref() == Some(gtk)
                && told("cursor-theme").as_deref() == Some(cursor)
        };
        (portal.session.config())
            .update::<Themes>(|themes| {
                themes.gtk = "paper".to_owned();
                themes.cursor = "day".to_owned();
                themes.dark_cursor = "night".to_owned();
            })
            .expect("the themes written");
        wait_until("the light style's", || shown("paper", "day"));
        portal.dark();
        wait_until("the dark style's", || shown("paper-dark", "night"));
        (portal.session.config())
            .update::<Themes>(|themes| "plain".clone_into(&mut themes.gtk))
            .expect("the themes written");
        wait_until("no dark variant", || shown("plain", "night"));
    }

    #[test]
    fn a_trailing_star_reads_a_whole_subtree() {
        let portal = Portal::start();
        let namespaces = portal.read_all(&["org.gnome.desktop.*"]);
        assert!(namespaces["org.gnome.desktop.interface"].contains_key("gtk-theme"));
        assert!(!namespaces.contains_key(APPEARANCE));
        let everything = portal.read_all(&[]);
        assert!(everything.contains_key(APPEARANCE));
        assert!(everything.contains_key("org.gnome.desktop.interface"));
    }

    #[test]
    fn a_change_is_signalled_under_both_names() {
        let portal = Portal::start();
        let context = glib::MainContext::new();
        let heard = Rc::new(RefCell::new(Vec::new()));
        let hearing = Rc::clone(&heard);
        let _subscription = context
            .with_thread_default(|| {
                portal.connection.subscribe_to_signal(
                    Some(BACKEND),
                    Some("org.freedesktop.impl.portal.Settings"),
                    Some("SettingChanged"),
                    Some(OBJECT),
                    None,
                    DBusSignalFlags::NONE,
                    move |signal| {
                        if let Some(change) = signal.parameters.get::<(String, String, Variant)>() {
                            hearing.borrow_mut().push(change);
                        }
                    },
                )
            })
            .expect("the context taken");
        // The match rule reaches the bus before the change does.
        portal.version("Settings");
        portal.dark();
        let heard_as = |namespace: &str, key: &str, value: &Variant| {
            heard
                .borrow()
                .iter()
                .any(|(n, k, v)| n == namespace && k == key && v == value)
        };
        wait_until("the change under both names", || {
            while context.iteration(false) {}
            heard_as(APPEARANCE, "color-scheme", &1u32.to_variant())
                && heard_as(
                    "org.gnome.desktop.interface",
                    "color-scheme",
                    &"prefer-dark".to_variant(),
                )
        });
        portal.appearance(|appearance| appearance.style = Style::Light);
        wait_until("the light style told as preferred", || {
            while context.iteration(false) {}
            heard_as(APPEARANCE, "color-scheme", &2u32.to_variant())
                && heard_as(
                    "org.gnome.desktop.interface",
                    "color-scheme",
                    &"prefer-light".to_variant(),
                )
        });
    }

    #[test]
    fn the_groups_apps_may_read_are_told_under_meridian_s_namespaces() {
        let portal = Portal::start();
        let namespaces = portal.read_all(&["org.meridian.*"]);
        let mut names: Vec<&str> = namespaces.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "org.meridian.appearance",
                "org.meridian.fonts",
                "org.meridian.glass",
                "org.meridian.motion",
                "org.meridian.panel",
                "org.meridian.surfaces",
                "org.meridian.themes",
                "org.meridian.wallpaper-accent",
            ]
        );
        let appearance = &namespaces["org.meridian.appearance"];
        assert_eq!(appearance["style"].str(), Some("light"));
        assert_eq!(appearance["shell-dark"].get::<bool>(), Some(false));
        assert_eq!(appearance["corners"].str(), Some("default"));
        assert_eq!(appearance["simple-corners"].get::<bool>(), Some(false));
        assert!(
            namespaces["org.meridian.motion"]["speed"]
                .get::<f64>()
                .is_some()
        );
        let mut panel: Vec<&str> = namespaces["org.meridian.panel"]
            .keys()
            .map(String::as_str)
            .collect();
        panel.sort_unstable();
        assert_eq!(
            panel,
            [
                "clock-date",
                "clock-format",
                "clock-seconds",
                "clock-weekday",
                "week-numbers",
                "world-clocks",
            ]
        );
    }

    #[test]
    fn a_change_to_one_of_meridian_s_groups_is_signalled() {
        let portal = Portal::start();
        let context = glib::MainContext::new();
        let heard = Rc::new(RefCell::new(Vec::new()));
        let hearing = Rc::clone(&heard);
        let _subscription = context
            .with_thread_default(|| {
                portal.connection.subscribe_to_signal(
                    Some(BACKEND),
                    Some("org.freedesktop.impl.portal.Settings"),
                    Some("SettingChanged"),
                    Some(OBJECT),
                    None,
                    DBusSignalFlags::NONE,
                    move |signal| {
                        if let Some(change) = signal.parameters.get::<(String, String, Variant)>() {
                            hearing.borrow_mut().push(change);
                        }
                    },
                )
            })
            .expect("the context taken");
        portal.version("Settings");
        (portal.session.config())
            .update::<Motion>(|motion| motion.speed = 2.0)
            .expect("the motion written");
        wait_until("the speed signalled", || {
            while context.iteration(false) {}
            heard.borrow().iter().any(|(namespace, key, value)| {
                namespace == "org.meridian.motion" && key == "speed" && value.get() == Some(2.0)
            })
        });
    }

    #[test]
    fn it_says_which_version_it_implements() {
        assert_eq!(Portal::start().version("Settings"), 1);
    }

    #[test]
    fn settings_are_read_without_a_display() {
        let portal = Portal::launch(Session::start(), |session, mut command| {
            // Unset, it would be wayland-0, which the session's is.
            command.env("WAYLAND_DISPLAY", "nowhere");
            session.program(command)
        });
        assert!(portal.read_one(APPEARANCE, "color-scheme").is_ok());
        let asked = portal.call(
            "Access",
            "AccessDialog",
            dialog(1, "Camera", &HashMap::new()),
        );
        let refusal = asked
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect_err("nothing asked");
        assert!(refusal.to_string().contains("no display"), "{refusal}");
    }

    #[test]
    fn it_ends_with_status_1_once_the_compositor_is_gone() {
        let mut portal = Portal::start();
        portal.session.compositor().quit();
        assert_eq!(portal.wait().code(), Some(1));
    }
}

mod access {
    use super::*;

    #[test]
    fn escape_denies() {
        let portal = Portal::start();
        let asked = portal.call(
            "Access",
            "AccessDialog",
            dialog(1, "Microphone", &HashMap::new()),
        );
        portal.answer("Microphone", &["Escape"]);
        assert_eq!(response(&asked).0, 1);
        wait_until("the dialog gone", || portal.dialogs("Microphone") == 0);
    }

    #[test]
    fn granting_hands_back_the_choices() {
        let portal = Portal::start();
        let choices = vec![(
            "quality",
            "Quality",
            vec![("low", "Low"), ("high", "High")],
            "high",
        )];
        let options = HashMap::from([
            ("grant_label", "Allow".to_variant()),
            ("choices", choices.to_variant()),
        ]);
        let asked = portal.call("Access", "AccessDialog", dialog(2, "Camera", &options));
        portal.answer("Camera", &["Tab", "space"]);
        let (code, results) = response(&asked);
        assert_eq!(code, 0);
        assert_eq!(
            results["choices"].get::<Vec<(String, String)>>(),
            Some(vec![("quality".to_owned(), "high".to_owned())])
        );
    }

    fn brightness(builder: SessionBuilder, at: fn(i32, i32) -> (i32, i32)) -> u32 {
        let portal = Portal::start_in(builder.start());
        let _asked = portal.call(
            "Access",
            "AccessDialog",
            dialog(4, "Camera", &HashMap::new()),
        );
        let compositor = portal.session.compositor();
        let window = compositor.wait_window("Camera");
        compositor.settle();
        let (x, y) = at(window.width, window.height);
        let [red, green, blue] = compositor.screenshot().pixel(window.x + x, window.y + y);
        (u32::from(red) + u32::from(green) + u32::from(blue)) / 3
    }

    fn dark(builder: SessionBuilder) -> SessionBuilder {
        builder.dark()
    }

    fn inside(_: i32, height: i32) -> (i32, i32) {
        (8, height / 2)
    }

    #[test]
    fn a_question_is_dark_or_light_as_the_system_is() {
        assert!(brightness(Session::builder(), inside) > 200);
        assert!(brightness(dark(Session::builder()), inside) < 80);
    }

    #[test]
    fn with_glass_on_it_is_flat_as_an_apps_dialog() {
        // On glass it would let the desktop through and be rounded as the
        // shell's dialogs are.
        let corner: fn(i32, i32) -> (i32, i32) = |_, _| (4, 4);
        for at in [inside, corner] {
            assert_eq!(
                brightness(dark(Session::builder().glass()), at),
                brightness(dark(Session::builder()), at)
            );
        }
    }

    #[test]
    fn the_frontend_can_take_the_question_back() {
        let portal = Portal::start();
        let asked = portal.call(
            "Access",
            "AccessDialog",
            dialog(3, "Location", &HashMap::new()),
        );
        portal.session.compositor().wait_window("Location");
        portal
            .call_at(
                &format!("{OBJECT}/request/test/3"),
                "Request",
                "Close",
                None,
            )
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("the request closed");
        assert_eq!(response(&asked).0, 2);
        wait_until("the dialog gone", || portal.dialogs("Location") == 0);
    }
}

mod screenshot {
    use super::*;

    const BACKDROP: u32 = 0xd0d0d0;
    const WINDOW: u32 = 0x3070b0;

    fn screenshot(
        portal: &Portal,
        number: u32,
        options: &HashMap<&str, Variant>,
    ) -> mpsc::Receiver<Result<Variant, glib::Error>> {
        portal.call(
            "Screenshot",
            "Screenshot",
            Variant::tuple_from_iter([
                ObjectPath::try_from(format!("{OBJECT}/request/test/{number}"))
                    .unwrap()
                    .to_variant(),
                "org.example.App".to_variant(),
                "".to_variant(),
                options.to_variant(),
            ]),
        )
    }

    #[test]
    fn asking_first_then_taking_the_picture() {
        let portal = Portal::start();
        let asked = screenshot(&portal, 1, &HashMap::from([("modal", true.to_variant())]));
        portal.answer("Screenshot", &["Tab", "space"]);
        let (code, results) = response(&asked);
        assert_eq!(code, 0);
        let uri: String = results["uri"].get().expect("a uri");
        assert!(uri.starts_with("file://"), "{uri}");
        let path = meridian_desktop::exec::path_of_uri(&uri).expect("a file");
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&path).expect("the picture").permissions(),
        );
        assert_eq!(mode & 0o777, 0o600, "{path:?} readable by others");
        let picture = Png::read(&uri);
        assert_eq!((picture.width, picture.height), (960, 640));
        assert!(
            close_to(picture.pixel(5, 5), BACKDROP),
            "{:?}",
            picture.pixel(5, 5)
        );
        // The question is not in the picture.
        assert!(
            close_to(picture.pixel(480, 320), BACKDROP),
            "{:?}",
            picture.pixel(480, 320)
        );
    }

    #[test]
    fn declining_takes_nothing() {
        let portal = Portal::start();
        let asked = screenshot(&portal, 2, &HashMap::new());
        portal.answer("Screenshot", &["Escape"]);
        let (code, results) = response(&asked);
        assert_eq!(code, 1);
        assert!(!results.contains_key("uri"));
    }

    #[test]
    fn an_interactive_request_is_asked_however_settled() {
        let portal = Portal::start();
        let settled = HashMap::from([
            ("interactive", true.to_variant()),
            ("permission_store_checked", true.to_variant()),
        ]);
        let declined = screenshot(&portal, 4, &settled);
        portal.answer("Screenshot", &["Escape"]);
        let (code, results) = response(&declined);
        assert_eq!(code, 1);
        assert!(!results.contains_key("uri"));
        let taken = screenshot(&portal, 5, &settled);
        portal.answer("Screenshot", &["Tab", "space"]);
        let (code, results) = response(&taken);
        assert_eq!(code, 0);
        assert!(results.contains_key("uri"));
    }

    #[test]
    fn a_settled_permission_skips_the_question_and_shows_the_windows() {
        let portal = Portal::start();
        let _window = Window::open(portal.session.compositor(), "blue");
        let window = portal.session.compositor().wait_window("blue");
        portal.session.compositor().settle();
        let asked = screenshot(
            &portal,
            3,
            &HashMap::from([("permission_store_checked", true.to_variant())]),
        );
        let (code, results) = response(&asked);
        assert_eq!(code, 0);
        let picture = Png::read(&results["uri"].get::<String>().expect("a uri"));
        let center = (
            u32::try_from(window.x + window.width / 2).unwrap(),
            u32::try_from(window.y + window.height / 2).unwrap(),
        );
        assert!(
            close_to(picture.pixel(center.0, center.1), WINDOW),
            "{:?}",
            picture.pixel(center.0, center.1)
        );
    }

    #[test]
    fn a_colour_is_picked_from_the_screen() {
        let portal = Portal::start();
        let _window = Window::open(portal.session.compositor(), "blue");
        let window = portal.session.compositor().wait_window("blue");
        portal.session.compositor().settle();
        let asked = portal.call(
            "Screenshot",
            "PickColor",
            Variant::tuple_from_iter([
                ObjectPath::try_from(format!("{OBJECT}/request/test/4"))
                    .unwrap()
                    .to_variant(),
                "org.example.App".to_variant(),
                "".to_variant(),
                HashMap::<&str, Variant>::new().to_variant(),
            ]),
        );
        let compositor = portal.session.compositor();
        // Clicked until the picking, which the portal asks for, has begun.
        let answer = std::iter::repeat_with(|| {
            compositor.click(window.x + window.width / 2, window.y + window.height / 2);
            asked.recv_timeout(std::time::Duration::from_millis(200))
        })
        .take(50)
        .find_map(Result::ok)
        .expect("an answer");
        let (code, results): (u32, HashMap<String, Variant>) = answer
            .expect("no error")
            .get()
            .expect("a response and results");
        assert_eq!(code, 0);
        let (red, green, blue) = results["color"].get::<(f64, f64, f64)>().expect("a colour");
        let channel = |value: f64| (value * 255.0).round() as u8;
        assert!(
            close_to([channel(red), channel(green), channel(blue)], WINDOW),
            "{red} {green} {blue}"
        );
    }

    #[test]
    fn escape_gives_up_picking_a_colour() {
        let portal = Portal::start();
        let asked = portal.call(
            "Screenshot",
            "PickColor",
            Variant::tuple_from_iter([
                ObjectPath::try_from(format!("{OBJECT}/request/test/5"))
                    .unwrap()
                    .to_variant(),
                "org.example.App".to_variant(),
                "".to_variant(),
                HashMap::<&str, Variant>::new().to_variant(),
            ]),
        );
        let compositor = portal.session.compositor();
        let answer = std::iter::repeat_with(|| {
            compositor.tap("Escape");
            asked.recv_timeout(std::time::Duration::from_millis(200))
        })
        .take(50)
        .find_map(Result::ok)
        .expect("an answer");
        let (code, _): (u32, HashMap<String, Variant>) = answer
            .expect("no error")
            .get()
            .expect("a response and results");
        assert_eq!(code, 1);
    }

    #[test]
    fn it_says_which_version_it_implements() {
        assert_eq!(Portal::start().version("Screenshot"), 2);
    }
}

mod wallpaper {
    use super::*;

    fn picture(path: &std::path::Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 64, 48);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let pixels: Vec<u8> = [0xf0, 0xd0, 0x30].repeat(64 * 48);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
    }

    fn set(
        portal: &Portal,
        number: u32,
        path: &std::path::Path,
        options: &HashMap<&str, Variant>,
    ) -> mpsc::Receiver<Result<Variant, glib::Error>> {
        portal.call(
            "Wallpaper",
            "SetWallpaperURI",
            Variant::tuple_from_iter([
                ObjectPath::try_from(format!("{OBJECT}/request/test/{number}"))
                    .unwrap()
                    .to_variant(),
                "org.example.App".to_variant(),
                "".to_variant(),
                meridian_desktop::exec::uri_of_path(path).to_variant(),
                options.to_variant(),
            ]),
        )
    }

    fn code(answer: &mpsc::Receiver<Result<Variant, glib::Error>>) -> u32 {
        let (code,): (u32,) = answer
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("no error")
            .get()
            .expect("a response");
        code
    }

    fn shown(portal: &Portal) -> (String, String) {
        let wallpaper = portal
            .session
            .config()
            .get::<meridian_config::groups::Wallpaper>();
        (wallpaper.picture, wallpaper.dark_picture)
    }

    #[test]
    fn a_picture_is_shown_with_both_styles_as_a_copy_of_its_own() {
        let portal = Portal::start();
        let path = portal.session.directory().join("holiday.png");
        picture(&path);
        assert_eq!(code(&set(&portal, 1, &path, &HashMap::new())), 0);
        let copy = meridian_desktop::exec::uri_of_path(
            &portal
                .session
                .directory()
                .join("data/backgrounds/holiday.png"),
        );
        assert_eq!(shown(&portal), (copy.clone(), copy));
    }

    #[test]
    fn a_preview_asked_for_shows_the_picture_and_declined_sets_nothing() {
        let portal = Portal::start();
        let path = portal.session.directory().join("holiday.png");
        picture(&path);
        let preview = HashMap::from([("show-preview", true.to_variant())]);
        let asked = set(&portal, 1, &path, &preview);
        portal.answer("Wallpaper", &["Escape"]);
        assert_eq!(code(&asked), 1);
        assert_eq!(shown(&portal), (String::new(), String::new()));
        let asked = set(&portal, 2, &path, &preview);
        portal.answer("Wallpaper", &["Tab", "space"]);
        assert_eq!(code(&asked), 0);
        assert!(shown(&portal).0.ends_with("/holiday.png"));
    }

    #[test]
    fn a_picture_for_the_lock_screen_alone_or_not_on_this_computer_is_refused() {
        let portal = Portal::start();
        let path = portal.session.directory().join("holiday.png");
        picture(&path);
        let lock = HashMap::from([("set-on", "lockscreen".to_variant())]);
        assert_eq!(code(&set(&portal, 1, &path, &lock)), 2);
        let asked = portal.call(
            "Wallpaper",
            "SetWallpaperURI",
            Variant::tuple_from_iter([
                ObjectPath::try_from(format!("{OBJECT}/request/test/2"))
                    .unwrap()
                    .to_variant(),
                "org.example.App".to_variant(),
                "".to_variant(),
                "https://example.org/holiday.png".to_variant(),
                HashMap::<&str, Variant>::new().to_variant(),
            ]),
        );
        assert_eq!(code(&asked), 2);
        assert_eq!(shown(&portal), (String::new(), String::new()));
    }
}

mod inhibit {
    use super::*;
    use std::{
        io::Read as _,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use glib::variant::Handle;
    use meridian_testing::{Reply, Service};
    use wayland_client::{
        Connection, Dispatch, QueueHandle,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{wl_registry, wl_seat::WlSeat},
    };
    use wayland_protocols::ext::idle_notify::v1::client::{
        ext_idle_notification_v1::{self, ExtIdleNotificationV1},
        ext_idle_notifier_v1::ExtIdleNotifierV1,
    };

    const LOGIND_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
      <method name="Inhibit">
        <arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="h" direction="out"/>
      </method>
    </interface></node>"#;

    #[derive(Default)]
    struct IdleWatch {
        idle: bool,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for IdleWatch {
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

    impl Dispatch<ExtIdleNotificationV1, ()> for IdleWatch {
        fn event(
            state: &mut Self,
            _: &ExtIdleNotificationV1,
            event: ext_idle_notification_v1::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                ext_idle_notification_v1::Event::Idled => state.idle = true,
                ext_idle_notification_v1::Event::Resumed => state.idle = false,
                _ => {}
            }
        }
    }

    wayland_client::delegate_noop!(IdleWatch: ExtIdleNotifierV1);
    wayland_client::delegate_noop!(IdleWatch: ignore WlSeat);

    #[test]
    fn idle_and_suspend_inhibitions_release_on_request_close() {
        let session = Session::builder().system_bus().start();
        let readers = Arc::new(Mutex::new(Vec::new()));
        let handed = Arc::clone(&readers);
        let logind = Service::builder("org.freedesktop.login1")
            .object_passing_fds("/org/freedesktop/login1", LOGIND_XML, move |_call| {
                let (reader, writer) = rustix::pipe::pipe().unwrap();
                handed.lock().unwrap().push(reader);
                Ok(Reply {
                    value: Some((Handle(0),).to_variant()),
                    fds: vec![writer],
                })
            })
            .start(session.system_bus().address());
        let portal = Portal::start_in(session);

        // Connect an idle watcher directly to the test compositor (300 ms).
        let stream = portal.session.compositor().connect();
        let connection = Connection::from_socket(stream).unwrap();
        let (globals, mut queue) = registry_queue_init::<IdleWatch>(&connection).unwrap();
        let handle = queue.handle();
        let notifier: ExtIdleNotifierV1 = globals.bind(&handle, 1..=1, ()).unwrap();
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).unwrap();
        let _watch = notifier.get_idle_notification(300, &seat, &handle, ());
        let mut watch_state = IdleWatch::default();
        queue.roundtrip(&mut watch_state).unwrap();

        let req_path = format!("{OBJECT}/request/test/inhibit1");
        let options = HashMap::from([("reason", "Playing movie".to_variant())]);
        let reply = portal
            .call(
                "Inhibit",
                "Inhibit",
                Variant::tuple_from_iter([
                    ObjectPath::try_from(req_path.as_str())
                        .unwrap()
                        .to_variant(),
                    "org.example.Player".to_variant(),
                    "".to_variant(),
                    (4u32 | 8u32).to_variant(),
                    options.to_variant(),
                ]),
            )
            .recv_timeout(PATIENCE)
            .unwrap();
        assert!(reply.is_ok(), "Inhibit failed: {reply:?}");

        wait_until("logind received sleep inhibit", || {
            !logind.calls_to("Inhibit").is_empty()
        });
        let call = &logind.calls_to("Inhibit")[0];
        assert_eq!(
            call.parameters.get::<(String, String, String, String)>(),
            Some((
                "sleep".to_owned(),
                "org.example.Player".to_owned(),
                "Playing movie".to_owned(),
                "block".to_owned(),
            ))
        );

        // Compositor stays not-idle well past the 300 ms watch timeout.
        std::thread::sleep(Duration::from_millis(600));
        queue.roundtrip(&mut watch_state).unwrap();
        assert!(
            !watch_state.idle,
            "idle fired while portal inhibition was held"
        );

        // Close the Request object -> both logind fd and compositor idle hold release.
        let closed = portal
            .call_at(&req_path, "Request", "Close", None)
            .recv_timeout(PATIENCE)
            .unwrap();
        assert!(closed.is_ok(), "Request.Close failed: {closed:?}");

        let reader = readers.lock().unwrap().pop().unwrap();
        let mut file = std::fs::File::from(reader);
        let mut buf = [0u8; 1];
        assert_eq!(
            file.read(&mut buf).unwrap(),
            0,
            "logind sleep fd must close"
        );

        wait_until("compositor goes idle after inhibition released", || {
            queue.roundtrip(&mut watch_state).unwrap();
            watch_state.idle
        });
    }

    type MonitorStates = Rc<RefCell<Vec<(bool, u32)>>>;

    fn subscribe_monitor_states(
        portal: &Portal,
        context: &glib::MainContext,
        expected_path: String,
    ) -> (MonitorStates, gio::SignalSubscription) {
        let states = Rc::new(RefCell::new(Vec::<(bool, u32)>::new()));
        let sink = Rc::clone(&states);
        let subscription = context
            .with_thread_default(|| {
                portal.connection.subscribe_to_signal(
                    Some(BACKEND),
                    Some("org.freedesktop.impl.portal.Inhibit"),
                    Some("StateChanged"),
                    Some(OBJECT),
                    None,
                    DBusSignalFlags::NONE,
                    move |signal| {
                        let Some((path, state)) = signal
                            .parameters
                            .get::<(ObjectPath, HashMap<String, Variant>)>()
                        else {
                            return;
                        };
                        if path.as_str() != expected_path {
                            return;
                        }
                        if let (Some(locked), Some(session_state)) = (
                            state
                                .get("screensaver-active")
                                .and_then(Variant::get::<bool>),
                            state.get("session-state").and_then(Variant::get::<u32>),
                        ) {
                            sink.borrow_mut().push((locked, session_state));
                        }
                    },
                )
            })
            .expect("the context taken");
        (states, subscription)
    }

    #[test]
    fn create_monitor_reports_live_lock_and_shutdown_state() {
        const SCREENSAVER_XML: &str = r#"<node><interface name="org.freedesktop.ScreenSaver">
          <method name="GetActive"><arg type="b" direction="out"/></method>
          <signal name="ActiveChanged"><arg type="b"/></signal>
        </interface></node>"#;
        const LOGIND_SHUTDOWN_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
          <signal name="PrepareForShutdown"><arg type="b"/></signal>
        </interface></node>"#;

        let session = Session::builder().system_bus().start();
        let screensaver = Service::builder("org.freedesktop.ScreenSaver")
            .object("/org/freedesktop/ScreenSaver", SCREENSAVER_XML, |_call| {
                Ok(Some((false,).to_variant()))
            })
            .start(session.session_bus().address());
        let logind = Service::builder("org.freedesktop.login1")
            .object("/org/freedesktop/login1", LOGIND_SHUTDOWN_XML, |_call| {
                Ok(None)
            })
            .start(session.system_bus().address());
        let portal = Portal::start_in(session);

        let context = glib::MainContext::new();
        let session_path = format!("{OBJECT}/session/test/inhibit_mon1");
        let (states, _subscription) =
            subscribe_monitor_states(&portal, &context, session_path.clone());

        let req_path = format!("{OBJECT}/request/test/inhibit_mon1");
        let reply = portal
            .call(
                "Inhibit",
                "CreateMonitor",
                Variant::tuple_from_iter([
                    ObjectPath::try_from(req_path.as_str())
                        .unwrap()
                        .to_variant(),
                    ObjectPath::try_from(session_path.as_str())
                        .unwrap()
                        .to_variant(),
                    "org.example.App".to_variant(),
                    "".to_variant(),
                ]),
            )
            .recv_timeout(PATIENCE)
            .unwrap();
        assert!(reply.is_ok(), "CreateMonitor failed: {reply:?}");

        wait_until("initial StateChanged arrives", || {
            while context.iteration(false) {}
            states.borrow().last().copied() == Some((false, 1))
        });

        screensaver.emit(
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "ActiveChanged",
            Some(&(true,).to_variant()),
        );
        wait_until("lock state transition arrives", || {
            while context.iteration(false) {}
            states.borrow().last().copied() == Some((true, 1))
        });

        logind.emit(
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForShutdown",
            Some(&(true,).to_variant()),
        );
        wait_until("shutdown state transition arrives", || {
            while context.iteration(false) {}
            states.borrow().last().copied() == Some((true, 3))
        });

        let closed = portal
            .call_at(&session_path, "Session", "Close", None)
            .recv_timeout(PATIENCE)
            .unwrap();
        assert!(closed.is_ok(), "Session.Close failed: {closed:?}");

        let count_after_close = states.borrow().len();
        screensaver.emit(
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "ActiveChanged",
            Some(&(false,).to_variant()),
        );
        std::thread::sleep(Duration::from_millis(150));
        while context.iteration(false) {}
        assert_eq!(
            states.borrow().len(),
            count_after_close,
            "closed monitor must not emit StateChanged"
        );
    }
}

mod authorization {
    use super::*;

    fn call_raw(
        connection: &gio::DBusConnection,
        path: &str,
        interface: &str,
        method: &str,
        parameters: Option<&Variant>,
    ) -> Result<Variant, glib::Error> {
        connection.call_sync(
            Some(BACKEND),
            path,
            interface,
            method,
            parameters,
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        )
    }

    fn assert_denied(result: Result<Variant, glib::Error>, label: &str) {
        let Err(error) = result else {
            panic!("{label} must be refused");
        };
        assert!(
            error.matches(gio::DBusError::AccessDenied),
            "{label} must fail with AccessDenied, got {error}"
        );
    }

    fn object_path(path: &str) -> Variant {
        ObjectPath::try_from(path)
            .expect("valid object path")
            .to_variant()
    }

    fn assert_direct_impl_calls_denied(other: &gio::DBusConnection) {
        assert_denied(
            call_raw(
                other,
                OBJECT,
                "org.freedesktop.impl.portal.Settings",
                "ReadAll",
                Some(&(&[APPEARANCE][..],).to_variant()),
            ),
            "Settings.ReadAll",
        );

        let mut shot_options: HashMap<&str, Variant> = HashMap::new();
        shot_options.insert("interactive", false.to_variant());
        shot_options.insert("permission_store_checked", true.to_variant());
        assert_denied(
            call_raw(
                other,
                OBJECT,
                "org.freedesktop.impl.portal.Screenshot",
                "Screenshot",
                Some(&Variant::tuple_from_iter([
                    object_path(&format!("{OBJECT}/request/other/shot")),
                    "org.example.Forged".to_variant(),
                    "".to_variant(),
                    shot_options.to_variant(),
                ])),
            ),
            "Screenshot.Screenshot",
        );

        assert_denied(
            call_raw(
                other,
                OBJECT,
                "org.freedesktop.impl.portal.ScreenCast",
                "CreateSession",
                Some(&Variant::tuple_from_iter([
                    object_path(&format!("{OBJECT}/request/other/cast")),
                    object_path(&format!("{OBJECT}/session/other/cast")),
                    "org.example.Forged".to_variant(),
                    HashMap::<&str, Variant>::new().to_variant(),
                ])),
            ),
            "ScreenCast.CreateSession",
        );
    }

    fn assert_direct_wallpaper_and_secret_props_denied(other: &gio::DBusConnection) {
        let mut wallpaper_options: HashMap<&str, Variant> = HashMap::new();
        wallpaper_options.insert("show-preview", false.to_variant());
        assert_denied(
            call_raw(
                other,
                OBJECT,
                "org.freedesktop.impl.portal.Wallpaper",
                "SetWallpaperURI",
                Some(&Variant::tuple_from_iter([
                    object_path(&format!("{OBJECT}/request/other/wall")),
                    "org.example.Forged".to_variant(),
                    "".to_variant(),
                    "file:///tmp/unused.png".to_variant(),
                    wallpaper_options.to_variant(),
                ])),
            ),
            "Wallpaper.SetWallpaperURI",
        );

        assert_denied(
            call_raw(
                other,
                OBJECT,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&("org.freedesktop.impl.portal.Secret", "version").to_variant()),
            ),
            "Properties.Get on Secret",
        );
    }

    fn run_in_sandbox(portal: &Portal, script: &str) {
        let bus_address = portal.session.session_bus().address();
        let info = portal.session.directory().join("sandbox-flatpak-info");
        std::fs::write(&info, "[Application]\nname=org.example.Sandboxed\n")
            .expect("flatpak-info writes");
        let socket_dir = bus_address
            .strip_prefix("unix:path=")
            .and_then(|rest| rest.split(',').next())
            .map(std::path::Path::new)
            .and_then(std::path::Path::parent)
            .expect("bus socket directory");
        let output = std::process::Command::new("bwrap")
            .args(["--die-with-parent"])
            .args(["--ro-bind", "/usr", "/usr"])
            .args(["--symlink", "usr/lib64", "/lib64"])
            .args(["--symlink", "usr/lib", "/lib"])
            .args(["--symlink", "usr/bin", "/bin"])
            .args(["--proc", "/proc", "--dev", "/dev"])
            .arg("--bind")
            .args([socket_dir, socket_dir])
            .arg("--ro-bind")
            .arg(&info)
            .arg("/.flatpak-info")
            .env("DBUS_SESSION_BUS_ADDRESS", bus_address)
            .args(["python3", "-c", script])
            .output()
            .expect("bwrap runs");
        assert!(
            output.status.success(),
            "sandboxed check failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn direct_non_desktop_caller_is_refused_on_impl_interfaces() {
        let portal = Portal::start();
        let other = portal.session.session_bus().connect();

        assert_direct_impl_calls_denied(&other);
        assert_direct_wallpaper_and_secret_props_denied(&other);

        let desktop_request = format!("{OBJECT}/request/test/90");
        let asked = portal.call(
            "Access",
            "AccessDialog",
            dialog(90, "Camera", &HashMap::new()),
        );
        portal.session.compositor().wait_window("Camera");
        assert_denied(
            call_raw(
                &other,
                &desktop_request,
                "org.freedesktop.impl.portal.Request",
                "Close",
                None,
            ),
            "Request.Close by non-owner",
        );
        portal
            .call_at(&desktop_request, "Request", "Close", None)
            .recv_timeout(PATIENCE)
            .expect("Close answered")
            .expect("Desktop owner closes its request");
        assert_eq!(response(&asked).0, 2);

        let controlled = call_raw(
            &other,
            "/org/meridian/Sharing",
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&("org.meridian.Sharing", "Controlled").to_variant()),
        );
        assert!(
            controlled.is_ok(),
            "unsandboxed Sharing.Controlled failed: {controlled:?}"
        );
        let stopped = call_raw(
            &other,
            "/org/meridian/Sharing",
            "org.meridian.Sharing",
            "Stop",
            None,
        );
        assert!(
            stopped.is_ok(),
            "unsandboxed Sharing.Stop failed: {stopped:?}"
        );
    }

    #[test]
    fn unsandboxed_caller_can_open_and_close_its_own_access_dialog() {
        let portal = Portal::start();
        let caller = portal.session.session_bus().connect();
        let peer = portal.session.session_bus().connect();
        let handle = format!("{OBJECT}/request/compositor/91");
        let (done_tx, done_rx) = mpsc::channel();
        let caller_handle = handle.clone();
        std::thread::spawn(move || {
            let reply = call_raw(
                &caller,
                OBJECT,
                "org.freedesktop.impl.portal.Access",
                "AccessDialog",
                Some(&Variant::tuple_from_iter([
                    object_path(&caller_handle),
                    "org.example.App".to_variant(),
                    "".to_variant(),
                    "Shortcuts".to_variant(),
                    "Allow shortcuts?".to_variant(),
                    "".to_variant(),
                    HashMap::<&str, Variant>::new().to_variant(),
                ])),
            );
            let _ = done_tx.send(reply);
        });
        portal.session.compositor().wait_window("Shortcuts");
        let closed = call_raw(
            &peer,
            &handle,
            "org.freedesktop.impl.portal.Request",
            "Close",
            None,
        );
        assert!(closed.is_ok(), "same-PID Request.Close failed: {closed:?}");
        assert_eq!(response(&done_rx).0, 2);
    }

    #[test]
    fn sandboxed_caller_is_refused_on_sharing_and_access() {
        let portal = Portal::start();
        let script = r"
import sys, gi
gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
backend = 'org.freedesktop.impl.portal.desktop.meridian'

def expect_denied(path, iface, method, params=None):
    try:
        bus.call_sync(backend, path, iface, method, params, None, Gio.DBusCallFlags.NONE, 5000, None)
        sys.exit(f'{iface}.{method} unexpectedly succeeded')
    except GLib.Error as err:
        assert 'AccessDenied' in err.message, f'{iface}.{method}: {err.message}'

expect_denied('/org/meridian/Sharing', 'org.meridian.Sharing', 'Stop')
expect_denied(
    '/org/meridian/Sharing',
    'org.freedesktop.DBus.Properties',
    'Get',
    GLib.Variant('(ss)', ('org.meridian.Sharing', 'Controlled')),
)
expect_denied(
    '/org/freedesktop/portal/desktop',
    'org.freedesktop.impl.portal.Access',
    'AccessDialog',
    GLib.Variant('(osssssa{sv})', ('/org/freedesktop/portal/desktop/request/box/1', 'org.example.Box', '', 'T', 'S', 'B', {})),
)
expect_denied(
    '/org/freedesktop/portal/desktop',
    'org.freedesktop.impl.portal.Settings',
    'ReadAll',
    GLib.Variant('(as)', (['org.freedesktop.appearance'],)),
)
";
        run_in_sandbox(&portal, script);
    }
}
