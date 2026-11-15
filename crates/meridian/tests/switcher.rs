//! Alt+Tab's switcher: a row of the windows, most recently used first, that
//! shows while Alt is held and switches once it is let go.

use crate::support;
use meridian::{
    control::{KeyAction, WindowInfo},
    settings::Animations,
};

use support::{Session, Solid, solid::Running, wait_until};

const RED: u32 = 0xFF0000;
const GREEN: u32 = 0x00FF00;
const BLUE: u32 = 0x0000FF;
const FIRST: (i32, i32) = (268, 302);
const SECOND: (i32, i32) = (480, 302);
const THIRD: (i32, i32) = (692, 302);

fn open(session: &Session, title: &str, color: u32, x: i32) -> (Running, WindowInfo) {
    let (client, window) = session.open_window(Solid::new(title, color));
    session.move_window(window.id, x, 100);
    session.settle();
    (client, session.window(window.id))
}

fn three(session: &Session) -> [(Running, WindowInfo); 3] {
    [
        open(session, "red", RED, 20),
        open(session, "green", GREEN, 280),
        open(session, "blue", BLUE, 540),
    ]
}

fn focused(session: &Session) -> String {
    session
        .windows()
        .into_iter()
        .find(|window| window.focused)
        .map(|window| window.app_id)
        .unwrap_or_default()
}

fn shows(session: &Session, place: (i32, i32), color: u32) -> bool {
    let [_, red, green, blue] = color.to_be_bytes();
    session.screenshot().pixel(place.0, place.1) == [red, green, blue]
}

#[test]
fn the_windows_show_in_a_row_while_alt_is_held() {
    let session = Session::start();
    let _windows = three(&session);
    session.key("Alt_L", KeyAction::Press);
    session.key("Tab", KeyAction::Tap);
    wait_until(
        || {
            shows(&session, FIRST, BLUE)
                && shows(&session, SECOND, GREEN)
                && shows(&session, THIRD, RED)
        },
        "the row, most recently used first",
    );
    assert_eq!(focused(&session), "blue");
    session.key("Alt_L", KeyAction::Release);
    session.settle();
    assert_eq!(focused(&session), "green");
    assert!(!shows(&session, THIRD, RED), "the row is gone");
}

#[test]
fn the_panel_is_glass_as_the_shell_is() {
    let session = Session::start();
    let _windows = three(&session);
    let over_red = |glass: bool| {
        session.change_settings(|desktop| desktop.glass = glass);
        session.key("Alt_L", KeyAction::Press);
        session.key("Tab", KeyAction::Tap);
        wait_until(|| shows(&session, THIRD, RED), "the row");
        session.settle();
        let [red, green, _] = session.screenshot().pixel(160, 215);
        session.key("Escape", KeyAction::Tap);
        session.key("Alt_L", KeyAction::Release);
        wait_until(|| !shows(&session, THIRD, RED), "the row gone");
        i32::from(red) - i32::from(green)
    };
    assert!(over_red(false).abs() < 20, "the solid panel is tinted");
    assert!(over_red(true) > 30, "the red does not show through");
}

#[test]
fn the_row_fades_out_once_let_go_while_the_window_is_switched_to_at_once() {
    let session = Session::start();
    let _windows = three(&session);
    session.change_settings(|desktop| {
        desktop.animations = Animations {
            enabled: true,
            speed: 0.25,
            ..Animations::default()
        };
    });
    session.key("Alt_L", KeyAction::Press);
    session.key("Tab", KeyAction::Tap);
    wait_until(|| shows(&session, THIRD, RED), "the row all in");
    session.key("Alt_L", KeyAction::Release);
    let going = session.screenshot().pixel(THIRD.0, THIRD.1);
    assert_eq!(focused(&session), "green");
    assert!(going[0] > 100, "the row went at once: {going:02x?}");
    session.settle();
    assert!(!shows(&session, THIRD, RED), "the row is gone");
}

#[test]
fn tab_moves_along_and_escape_goes_back() {
    let session = Session::start();
    let _windows = three(&session);
    session.key("Alt_L", KeyAction::Press);
    session.key("Tab", KeyAction::Tap);
    session.key("Tab", KeyAction::Tap);
    session.key("Escape", KeyAction::Tap);
    session.key("Alt_L", KeyAction::Release);
    session.settle();
    assert_eq!(focused(&session), "blue");

    session.key("Alt_L", KeyAction::Press);
    session.key("Tab", KeyAction::Tap);
    session.key("Tab", KeyAction::Tap);
    session.key("Alt_L", KeyAction::Release);
    session.settle();
    assert_eq!(focused(&session), "red");
}

#[test]
fn a_picture_clicked_is_switched_to() {
    let session = Session::start();
    let _windows = three(&session);
    session.key("Alt_L", KeyAction::Press);
    session.key("Tab", KeyAction::Tap);
    wait_until(|| shows(&session, THIRD, RED), "the row");
    session.click(THIRD.0, THIRD.1);
    session.settle();
    assert_eq!(focused(&session), "red");
    session.key("Alt_L", KeyAction::Release);
    session.settle();
    assert_eq!(focused(&session), "red");
}

#[test]
fn the_key_above_tab_keeps_to_the_app_in_use() {
    let session = Session::start();
    let _other = open(&session, "other", BLUE, 540);
    let twin = |title: &str, color: u32| {
        let client = session.open(Solid {
            title: title.to_owned(),
            ..Solid::new("twin", color)
        });
        let window = session.wait_window(title);
        session.settle();
        (client, window)
    };
    let _first = twin("first twin", RED);
    let _second = twin("second twin", GREEN);
    let title = |session: &Session| {
        session
            .windows()
            .into_iter()
            .find(|window| window.focused)
            .map(|window| window.title)
            .unwrap_or_default()
    };
    session.chord(&["Alt_L", "grave"]);
    session.settle();
    assert_eq!(title(&session), "first twin");
    session.chord(&["Alt_L", "grave"]);
    session.settle();
    assert_eq!(title(&session), "second twin");
}

fn glass_switcher(session: &Session, dark: bool) -> meridian::control::Image {
    session.change_settings(|desktop| {
        desktop.glass = true;
        desktop.look.dark = dark;
    });
    session.key("Alt_L", KeyAction::Press);
    session.key("Tab", KeyAction::Tap);
    wait_until(|| shows(session, THIRD, RED), "the row");
    session.settle();
    let shot = session.screenshot();
    session.key("Escape", KeyAction::Tap);
    session.key("Alt_L", KeyAction::Release);
    wait_until(|| !shows(session, THIRD, RED), "the row gone");
    shot
}

fn lightness([red, green, blue]: [u8; 3]) -> i32 {
    i32::from(red) + i32::from(green) + i32::from(blue)
}

#[test]
fn the_glass_is_light_or_dark_as_the_style_is() {
    let session = Session::start();
    let _windows = three(&session);
    let beside = (158, 300);
    let light = lightness(glass_switcher(&session, false).pixel(beside.0, beside.1));
    let dark = lightness(glass_switcher(&session, true).pixel(beside.0, beside.1));
    assert!(light > dark + 120, "light {light}, dark {dark}");
}

#[test]
fn the_glass_has_a_rim() {
    let session = Session::start();
    let _windows = three(&session);
    for dark in [true, false] {
        let shot = glass_switcher(&session, dark);
        let rim = |rows: std::ops::RangeInclusive<i32>, x: i32| {
            let rows = rows.map(|y| lightness(shot.pixel(x, y)));
            if dark { rows.max() } else { rows.min() }.unwrap_or(0)
        };
        let past = |rim: i32, inside: i32| if dark { rim - inside } else { inside - rim };
        let (rim_at, inside) = (rim(207..=208, 480), lightness(shot.pixel(480, 214)));
        assert!(
            past(rim_at, inside) > 15,
            "the rim {rim_at}, inside {inside}, dark {dark}"
        );
        // The highlight around the second picture is a pane of its own.
        let highlight = rim(218..=220, SECOND.0);
        let in_it = lightness(shot.pixel(SECOND.0, 224));
        assert!(
            past(highlight, in_it) > 15,
            "the highlight's rim {highlight}, in it {in_it}, dark {dark}"
        );
    }
}
