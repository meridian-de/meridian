use crate::support;
use std::{
    collections::HashMap,
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
};

use meridian::{
    control::{Event, KeyAction, LayoutSwitch, Request, Response, WindowInfo},
    settings::{Action, KeyRepeat, KeyboardLayout, Shortcut, TileGaps, parse_accelerator},
};
use meridian_config::groups::PowerButton;
use meridian_testing::{Reply, Service};

use support::{Heard, Session, Solid, bus::Bus, solid::Running, wait_until};

const KEY_Y: u32 = 21;
const KEY_Z: u32 = 44;
const KEY_SPACE: u32 = 57;

fn open(session: &Session, title: &str, x: i32) -> (Running, WindowInfo) {
    let (client, window) = session.open_window(Solid::new(title, 0xFF0000).with_input());
    session.move_window(window.id, x, 100);
    session.settle();
    (client, session.window(window.id))
}

fn gone(session: &Session, window: &WindowInfo) -> bool {
    session.windows().iter().all(|other| other.id != window.id)
}

#[test]
fn keys_go_to_the_focused_window() {
    let session = Session::start();
    let (first, first_window) = open(&session, "first", 100);
    let (second, _) = open(&session, "second", 520);
    session.type_text("ab");
    second
        .heard()
        .wait_for("b", |heard| *heard == Heard::Text("b".to_owned()));

    session.click(first_window.x + 20, first_window.y + 60);
    session.settle();
    session.type_text("c");
    first
        .heard()
        .wait_for("c", |heard| *heard == Heard::Text("c".to_owned()));
    assert_eq!(second.heard().typed(), "ab");
}

#[test]
fn capitals_are_typed_with_shift() {
    let session = Session::start();
    let (client, _) = open(&session, "first", 100);
    session.type_text("Hi!");
    client
        .heard()
        .wait_for("!", |heard| *heard == Heard::Text("!".to_owned()));
    assert_eq!(client.heard().typed(), "Hi!");
}

#[test]
fn text_with_characters_no_key_gives_reaches_the_window_and_the_layout_stays() {
    let (session, client) = with_layouts(&["us", "ru"]);
    session.type_text("hello wörld ✓ д é 😀");
    client.heard().wait_for("the last of it", |heard| {
        *heard == Heard::Text("😀".to_owned())
    });
    assert_eq!(client.heard().typed(), "hello wörld ✓ д é 😀");

    // The client reads the seat's keymap again, in the layout that was on.
    let mark = client.heard().mark();
    session.type_text("a");
    client
        .heard()
        .wait_since(mark, "a", |heard| *heard == Heard::Text("a".to_owned()));
    let Response::KeyboardLayouts { active, .. } = session.request(Request::KeyboardLayouts(None))
    else {
        panic!("no layouts");
    };
    assert_eq!(active, 1);
}

#[test]
fn a_character_no_key_gives_keeps_its_key_between_texts() {
    let (session, client) = with_layouts(&[]);
    let pressed = |mark, text: &str| {
        session.type_text(text);
        wait_until(
            || keys_since(&client, mark).len() == 2 * text.chars().count(),
            "the keys of the text",
        );
        keys_since(&client, mark)[0].0
    };
    let first = pressed(client.heard().mark(), "ö");
    assert_eq!(pressed(client.heard().mark(), "ö"), first);
    pressed(client.heard().mark(), "✓");
    assert_eq!(pressed(client.heard().mark(), "ö"), first);
    assert_eq!(client.heard().typed(), "öö✓ö");
}

#[test]
fn text_is_typed_as_it_is_on_a_layout_that_lacks_it() {
    let (session, client) = with_layouts(&["us", "ru"]);
    session.chord(&["Super_L", "space"]);
    client.heard().wait_for("the Russian layout", |heard| {
        matches!(heard, Heard::Modifiers { group: 1, .. })
    });
    // Letters the other layout has, which its keys here would type otherwise.
    session.type_text("ab");
    client
        .heard()
        .wait_for("b", |heard| *heard == Heard::Text("b".to_owned()));
    assert_eq!(client.heard().typed(), "ab");
    let mark = client.heard().mark();
    session.key("Cyrillic_ef", KeyAction::Tap);
    client
        .heard()
        .wait_since(mark, "the layout's own letter", |heard| {
            *heard == Heard::Text("ф".to_owned())
        });
}

#[test]
fn a_character_past_shift_is_not_typed_with_shift() {
    // The German layout has @ on Q with AltGr.
    let (session, client) = with_layouts(&["de"]);
    session.type_text("@");
    client
        .heard()
        .wait_for("@", |heard| *heard == Heard::Text("@".to_owned()));
    assert_eq!(client.heard().typed(), "@");
}

#[test]
fn more_characters_than_a_keymap_has_keys_for_are_all_typed() {
    let (session, client) = with_layouts(&[]);
    let text: String = (0x4e00..0x4e00 + 450).filter_map(char::from_u32).collect();
    let last = text.chars().last().unwrap().to_string();
    session.type_text(&text);
    client.heard().wait_for("the last of it", |heard| {
        *heard == Heard::Text(last.clone())
    });
    assert_eq!(client.heard().typed(), text);
}

#[test]
fn text_no_key_gives_does_not_pass_the_window_switcher() {
    let session = Session::start();
    let (first, _) = open(&session, "first", 100);
    let (_second, _) = open(&session, "second", 520);
    session.key("Alt_L", KeyAction::Press);
    session.key("Tab", KeyAction::Tap);
    let mark = first.heard().mark();
    let answer = session.answer(Request::Type("ö".to_owned()));
    assert_eq!(
        answer,
        Response::Error("ö was not typed: the window switcher has the keyboard".to_owned())
    );
    session.key("Alt_L", KeyAction::Release);
    session.settle();
    assert_eq!(keys_since(&first, mark), []);
}

#[test]
fn text_with_nothing_to_take_it_is_refused() {
    let session = Session::start();
    let answer = session.answer(Request::Type("ö".to_owned()));
    assert_eq!(
        answer,
        Response::Error("ö was not typed: nothing has the keyboard".to_owned())
    );
}

fn keys_since(client: &Running, mark: usize) -> Vec<(u32, bool)> {
    client.heard().heard()[mark..]
        .iter()
        .filter_map(|heard| match heard {
            Heard::Key { code, pressed } => Some((*code, *pressed)),
            _ => None,
        })
        .collect()
}

const KEY_LEFT_CTRL: u32 = 29;
const KEY_LEFT_SHIFT: u32 = 42;
const KEY_S: u32 = 31;
const KEY_PAGE_DOWN: u32 = 109;
const CONTROL: u32 = 1 << 2;

#[test]
fn a_chain_of_keys_goes_down_in_order_and_up_the_other_way() {
    let (session, client) = with_layouts(&[]);
    let chord = |name: &str| session.key(name, KeyAction::Tap);
    let mark = client.heard().mark();
    chord("ctrl+shift+s");
    wait_until(
        || keys_since(&client, mark).len() == 6,
        "the keys of the chain",
    );
    assert_eq!(
        keys_since(&client, mark),
        [
            (KEY_LEFT_CTRL, true),
            (KEY_LEFT_SHIFT, true),
            (KEY_S, true),
            (KEY_S, false),
            (KEY_LEFT_SHIFT, false),
            (KEY_LEFT_CTRL, false),
        ]
    );
    let heard = client.heard().heard();
    let pressed = heard[mark..]
        .iter()
        .position(|heard| {
            *heard
                == Heard::Key {
                    code: KEY_S,
                    pressed: true,
                }
        })
        .unwrap();
    let held = heard[mark..mark + pressed]
        .iter()
        .rev()
        .find_map(|heard| match heard {
            Heard::Modifiers { depressed, .. } => Some(*depressed),
            _ => None,
        });
    assert_eq!(held.map(|held| held & CONTROL), Some(CONTROL));

    let mark = client.heard().mark();
    chord("ctrl+Page_Down");
    wait_until(
        || keys_since(&client, mark).len() == 4,
        "the keys of the chain",
    );
    assert_eq!(keys_since(&client, mark)[1], (KEY_PAGE_DOWN, true));
}

#[test]
fn a_chain_with_a_wrong_name_leaves_nothing_held() {
    let (session, client) = with_layouts(&[]);
    let mark = client.heard().mark();
    let answer = session.answer(Request::Key {
        keysym: "ctrl+nonsense".to_owned(),
        action: KeyAction::Tap,
    });
    assert_eq!(
        answer,
        Response::Error("unknown keysym nonsense".to_owned())
    );
    session.type_text("x");
    client
        .heard()
        .wait_since(mark, "x", |heard| *heard == Heard::Text("x".to_owned()));
    // The letter comes with its press, a moment before its release.
    client.heard().wait_since(mark, "x let go of", |heard| {
        matches!(heard, Heard::Key { pressed: false, .. })
    });
    assert_eq!(
        keys_since(&client, mark).len(),
        2,
        "only x went down and up"
    );
}

#[test]
fn alt_f4_closes_the_focused_window() {
    let session = Session::start();
    let (_first_client, _) = open(&session, "first", 100);
    let (_second_client, second) = open(&session, "second", 520);
    session.chord(&["Alt_L", "F4"]);
    wait_until(|| gone(&session, &second), "Alt+F4 closing the window");
    assert_eq!(session.windows().len(), 1);
}

#[test]
fn a_shortcut_is_not_typed_into_the_window() {
    let session = Session::start();
    let (client, _) = open(&session, "first", 100);
    session.chord(&["Super_L", "Up"]);
    session.type_text("x");
    client
        .heard()
        .wait_for("x", |heard| *heard == Heard::Text("x".to_owned()));
    let keys: Vec<u32> = client
        .heard()
        .heard()
        .into_iter()
        .filter_map(|heard| match heard {
            Heard::Key { code, .. } => Some(code),
            _ => None,
        })
        .collect();
    // Super itself, and x; Up neither pressed nor released.
    assert!(!keys.contains(&103), "{keys:?}");
}

#[test]
fn ctrl_alt_function_keys_are_for_virtual_terminals_not_windows() {
    const KEY_F2: u32 = 60;
    let session = Session::start();
    let (client, _) = open(&session, "first", 100);
    session.chord(&["Control_L", "Alt_L", "F2"]);
    session.type_text("x");
    client
        .heard()
        .wait_for("x", |heard| *heard == Heard::Text("x".to_owned()));
    assert!(!client.heard().heard().contains(&Heard::Key {
        code: KEY_F2,
        pressed: true,
    }));
}

#[test]
fn alt_tab_goes_to_the_window_used_longest_ago() {
    let session = Session::start();
    let (_first_client, first) = open(&session, "first", 100);
    let (_second_client, second) = open(&session, "second", 520);
    session.chord(&["Alt_L", "Tab"]);
    session.settle();
    assert!(session.window(first.id).focused);
    session.chord(&["Alt_L", "Tab"]);
    session.settle();
    assert!(session.window(second.id).focused);
}

#[test]
fn alt_tab_brings_back_a_minimized_window() {
    let session = Session::start();
    let (_first_client, first) = open(&session, "first", 100);
    let (_second_client, _) = open(&session, "second", 520);
    session.minimize(first.id, meridian::control::Switch::On);
    session.settle();
    session.chord(&["Alt_L", "Tab"]);
    session.settle();
    let restored = session.window(first.id);
    assert!(!restored.minimized);
    assert!(restored.focused);
}

#[test]
fn shift_alt_tab_goes_back() {
    let session = Session::start();
    let (_first_client, first) = open(&session, "first", 100);
    let (_second_client, second) = open(&session, "second", 520);
    session.chord(&["Alt_L", "Tab"]);
    session.settle();
    assert!(session.window(first.id).focused);
    session.chord(&["Shift_L", "Alt_L", "Tab"]);
    session.settle();
    assert!(session.window(second.id).focused);
    session.chord(&["Alt_L", "Tab"]);
    session.settle();
    assert!(session.window(first.id).focused);
}

#[test]
fn super_h_minimizes() {
    let session = Session::start();
    let (_first_client, first) = open(&session, "first", 100);
    let (_second_client, second) = open(&session, "second", 520);
    session.chord(&["Super_L", "h"]);
    session.settle();
    assert!(session.window(second.id).minimized);
    assert!(session.window(first.id).focused);
}

fn place(window: &WindowInfo) -> (i32, i32, i32, i32) {
    (window.x, window.y, window.width, window.height)
}

#[test]
fn super_up_and_down_maximize_and_restore() {
    let session = Session::start();
    let (_client, window) = open(&session, "first", 100);
    let (width, height) = support::SIZE;
    session.chord(&["Super_L", "Up"]);
    session.settle();
    let maximized = session.window(window.id);
    assert!(maximized.maximized);
    // With the room kept around tiles.
    assert_eq!(place(&maximized), (8, 8, width - 16, height - 16));
    session.chord(&["Super_L", "Down"]);
    session.settle();
    assert_eq!(place(&session.window(window.id)), place(&window));
}

#[test]
fn super_f_makes_a_window_fullscreen_and_puts_it_back() {
    let session = Session::start();
    let (_client, window) = open(&session, "first", 100);
    let (width, height) = support::SIZE;
    session.chord(&["Super_L", "f"]);
    session.settle();
    let full = session.window(window.id);
    assert!(full.fullscreen);
    assert_eq!(place(&full), (0, 0, width, height));
    session.chord(&["Super_L", "f"]);
    session.settle();
    assert_eq!(place(&session.window(window.id)), place(&window));
}

#[test]
fn without_room_around_tiles_super_up_and_down_maximize_and_restore() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.tile_gaps = TileGaps::default();
    });
    let (_client, window) = open(&session, "first", 100);
    session.chord(&["Super_L", "Up"]);
    session.settle();
    assert!(session.window(window.id).maximized);
    session.chord(&["Super_L", "Down"]);
    session.settle();
    assert!(!session.window(window.id).maximized);
}

#[test]
fn super_left_and_right_tile_halves_and_come_back() {
    let session = Session::start();
    let (_client, window) = open(&session, "first", 100);
    let (width, height) = support::SIZE;
    let half = (width - 16) / 2;
    session.chord(&["Super_L", "Left"]);
    session.settle();
    assert_eq!(
        place(&session.window(window.id)),
        (8, 8, half - 4, height - 16)
    );
    // The other way, back as it was, then on to the other half.
    session.chord(&["Super_L", "Right"]);
    session.settle();
    assert_eq!(place(&session.window(window.id)), place(&window));
    session.chord(&["Super_L", "Right"]);
    session.settle();
    assert_eq!(
        place(&session.window(window.id)),
        (8 + half + 4, 8, width - 16 - half - 4, height - 16)
    );
}

#[test]
fn shortcuts_follow_the_settings() {
    let session = Session::start();
    let (first_client, first) = open(&session, "first", 100);
    let (_second_client, second) = open(&session, "second", 520);
    session.change_settings(|desktop| {
        let (modifiers, keysym) = parse_accelerator("<Super>q").unwrap();
        let shortcuts = &mut desktop.input.shortcuts;
        shortcuts.retain(|shortcut| shortcut.action != Action::Close);
        shortcuts.push(Shortcut {
            modifiers,
            keysym,
            action: Action::Close,
        });
    });
    session.chord(&["Super_L", "q"]);
    wait_until(|| gone(&session, &second), "Super+Q closing the window");

    // Alt+F4 is the window's own again.
    session.chord(&["Alt_L", "F4"]);
    session.type_text("x");
    first_client
        .heard()
        .wait_for("x", |heard| *heard == Heard::Text("x".to_owned()));
    assert!(!gone(&session, &first));
}

#[test]
fn a_window_inhibiting_shortcuts_has_them_until_they_are_taken_back() {
    let session = Session::start();
    let (_first_client, _) = open(&session, "first", 100);
    let (client, second) =
        session.open_window(Solid::new("second", 0xFF0000).inhibiting_shortcuts());
    session.settle();
    let heard = client.heard();
    heard.wait_for("the shortcuts", |heard| {
        *heard == Heard::ShortcutsInhibited(true)
    });
    session.chord(&["Alt_L", "F4"]);
    session.settle();
    assert!(!gone(&session, &second));

    let mark = heard.mark();
    session.chord(&["Super_L", "Escape"]);
    heard.wait_since(mark, "the shortcuts taken back", |heard| {
        *heard == Heard::ShortcutsInhibited(false)
    });
    // Until the window has the keyboard again.
    session.chord(&["Alt_L", "Tab"]);
    session.settle();
    let mark = heard.mark();
    session.chord(&["Alt_L", "Tab"]);
    heard.wait_since(mark, "the shortcuts again", |heard| {
        *heard == Heard::ShortcutsInhibited(true)
    });
}

#[test]
fn a_window_inhibiting_shortcuts_lets_them_go_with_the_keyboard() {
    let session = Session::start();
    let (_first_client, first) = open(&session, "first", 100);
    let (client, second) =
        session.open_window(Solid::new("second", 0xFF0000).inhibiting_shortcuts());
    session.move_window(second.id, 520, 100);
    session.settle();
    let heard = client.heard();
    heard.wait_for("the shortcuts", |heard| {
        *heard == Heard::ShortcutsInhibited(true)
    });

    let mark = heard.mark();
    session.click(first.x + 20, first.y + 60);
    heard.wait_since(mark, "the shortcuts let go of", |heard| {
        *heard == Heard::ShortcutsInhibited(false)
    });
    let second = session.window(second.id);
    let mark = heard.mark();
    session.click(second.x + 20, second.y + 60);
    heard.wait_since(mark, "the shortcuts back", |heard| {
        *heard == Heard::ShortcutsInhibited(true)
    });
}

fn wait_for_file(path: &Path, what: &str) {
    wait_until(|| path.exists(), what);
}

#[test]
fn super_return_runs_the_terminal() {
    let directory = tempfile::tempdir().unwrap();
    let ran = directory.path().join("terminal");
    let session = Session::configured(|config| {
        config
            .environment
            .push(("TERMINAL".into(), format!("touch {}", ran.display()).into()));
    });
    session.chord(&["Super_L", "Return"]);
    wait_for_file(&ran, "the terminal");
}

#[test]
fn a_custom_shortcut_runs_its_command() {
    let directory = tempfile::tempdir().unwrap();
    let ran = directory.path().join("custom");
    let session = Session::start();
    session.change_settings(|desktop| {
        let (modifiers, keysym) = parse_accelerator("<Super>b").unwrap();
        desktop.input.shortcuts.push(Shortcut {
            modifiers,
            keysym,
            action: Action::Command(format!("touch {}", ran.display())),
        });
    });
    session.chord(&["Super_L", "b"]);
    wait_for_file(&ran, "the command");
}

#[test]
fn ctrl_alt_backspace_ends_the_session() {
    let session = Session::start();
    session.key("Control_L", KeyAction::Press);
    session.key("Alt_L", KeyAction::Press);
    session.key("BackSpace", KeyAction::Tap);
    wait_until(|| !session.alive(), "the session ending");
}

fn with_layouts(layouts: &[&str]) -> (Session, Running) {
    let layouts: Vec<String> = layouts.iter().map(|&layout| layout.to_owned()).collect();
    let layout = KeyboardLayout::from_layouts(&layouts, &[]);
    let session = Session::configured(|config| config.desktop.input.layout = layout);
    let (client, _) = open(&session, "probe", 100);
    client
        .heard()
        .wait_for("the keyboard", |heard| *heard == Heard::Focus(true));
    (session, client)
}

fn typed(session: &Session, client: &Running, keysym: &str) -> u32 {
    let mark = client.heard().mark();
    session.key(keysym, KeyAction::Tap);
    match client.heard().wait_since(mark, "a key", |heard| {
        matches!(heard, Heard::Key { pressed: true, .. })
    }) {
        Heard::Key { code, .. } => code,
        _ => unreachable!(),
    }
}

#[test]
fn the_layout_comes_from_the_settings() {
    let (session, client) = with_layouts(&["de"]);
    assert_eq!(typed(&session, &client, "z"), KEY_Y);
}

#[test]
fn a_new_layout_applies_at_once() {
    let (session, client) = with_layouts(&[]);
    assert_eq!(typed(&session, &client, "z"), KEY_Z);
    session.change_settings(|desktop| {
        desktop.input.layout = KeyboardLayout::from_layouts(&["de+nodeadkeys".to_owned()], &[]);
    });
    wait_until(
        || typed(&session, &client, "z") == KEY_Y,
        "z where the German layout has it",
    );
}

#[test]
fn super_space_goes_through_the_layouts() {
    let (session, client) = with_layouts(&["us", "de"]);
    session.chord(&["Super_L", "space"]);
    client.heard().wait_for("the second layout", |heard| {
        matches!(heard, Heard::Modifiers { group: 1, .. })
    });
    let mark = client.heard().mark();
    session.chord(&["Shift_L", "Super_L", "space"]);
    client
        .heard()
        .wait_since(mark, "the first layout", |heard| {
            matches!(heard, Heard::Modifiers { group: 0, .. })
        });
    // Neither went to the client as a key press.
    assert!(!client.heard().heard().contains(&Heard::Key {
        code: KEY_SPACE,
        pressed: true
    }));
}

#[test]
fn shortcuts_are_found_while_a_layout_without_latin_keys_is_active() {
    let (session, client) = with_layouts(&["us", "ru"]);
    session.chord(&["Super_L", "space"]);
    client.heard().wait_for("the Russian layout", |heard| {
        matches!(heard, Heard::Modifiers { group: 1, .. })
    });
    // h in the US layout: the Russian one has no h to type.
    session.key("Super_L", KeyAction::Press);
    session.key("Cyrillic_er", KeyAction::Tap);
    session.key("Super_L", KeyAction::Release);
    wait_until(
        || session.windows()[0].minimized,
        "Super+H minimizing the window",
    );
}

#[test]
fn repeat_follows_the_settings() {
    let (session, client) = with_layouts(&[]);
    let heard = client.heard();
    heard.wait_for("the repeat", |heard| {
        *heard
            == Heard::Repeat {
                rate: 33,
                delay: 500,
            }
    });
    session.change_settings(|desktop| {
        desktop.input.repeat = KeyRepeat::from_settings(true, 50, 300);
    });
    heard.wait_for("a faster repeat", |heard| {
        *heard
            == Heard::Repeat {
                rate: 20,
                delay: 300,
            }
    });
    session.change_settings(|desktop| {
        desktop.input.repeat = KeyRepeat::from_settings(false, 50, 300);
    });
    heard.wait_for("no repeat", |heard| {
        *heard
            == Heard::Repeat {
                rate: 0,
                delay: 300,
            }
    });
}

#[test]
fn subscribers_hear_the_layout_in_use_change() {
    let (session, client) = with_layouts(&["us", "de"]);
    let events = session.subscribe(&["keyboard-layout"]);
    session.request(Request::KeyboardLayouts(Some(LayoutSwitch::Next)));
    let heard = events
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the layout told");
    let Event::KeyboardLayout {
        layouts,
        short,
        active,
    } = heard
    else {
        panic!("not the layout: {heard:?}");
    };
    assert_eq!((layouts.len(), active), (2, 2));
    assert_eq!(short, ["EN", "DE"]);
    drop(client);
}

#[test]
fn the_layouts_are_told_and_switched_on_request() {
    let (session, client) = with_layouts(&["us", "de"]);
    let layouts = |switch| match session.request(Request::KeyboardLayouts(switch)) {
        Response::KeyboardLayouts { names, active, .. } => (names.len(), active),
        other => panic!("not the layouts: {other:?}"),
    };
    assert_eq!(layouts(None), (2, 1));
    assert_eq!(layouts(Some(LayoutSwitch::Number(2))), (2, 2));
    assert_eq!(typed(&session, &client, "z"), KEY_Y);
    assert_eq!(layouts(Some(LayoutSwitch::Next)), (2, 1));
    assert_eq!(layouts(Some(LayoutSwitch::Previous)), (2, 2));
}

const LOGIND_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
  <method name="Inhibit">
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="h" direction="out"/>
  </method>
  <method name="Suspend"><arg type="b" direction="in"/></method>
  <method name="PowerOff"><arg type="b" direction="in"/></method>
</interface></node>"#;

fn holding_the_power_button(
    button: PowerButton,
    refusing: bool,
    handheld: bool,
) -> (Session, Service, Bus, tempfile::TempDir) {
    let directory = tempfile::tempdir().expect("a directory");
    let bus = Bus::start(directory.path());
    let logind = Service::builder("org.freedesktop.login1")
        .object("/org/freedesktop/login1", LOGIND_XML, move |call| {
            if refusing && call.method != "Inhibit" {
                return Err((
                    "org.freedesktop.DBus.Error.AccessDenied".to_owned(),
                    "refused".to_owned(),
                ));
            }
            Ok(if call.method == "Inhibit" {
                let fd = OwnedFd::from(UnixStream::pair().expect("a socket pair").0);
                Reply::with((zbus::zvariant::OwnedFd::from(fd),))
            } else {
                Reply::empty()
            })
        })
        .start(&bus.address);
    let address = bus.address.clone();
    let session = Session::configured(|config| {
        config.power_key = true;
        config.shortcuts = false;
        config.desktop.behaviour.power_button = button;
        config.desktop.behaviour.handheld = handheld;
        config
            .environment
            .push(("DBUS_SYSTEM_BUS_ADDRESS".into(), address.into()));
    });
    wait_until(
        || !logind.calls_to("Inhibit").is_empty(),
        "the power button taken from logind",
    );
    let inhibit = logind.calls_to("Inhibit");
    let (what, _, _, mode): (String, String, String, String) = inhibit[0].args();
    assert_eq!(
        (what.as_str(), mode.as_str()),
        ("handle-power-key", "block")
    );
    (session, logind, bus, directory)
}

#[test]
fn the_power_button_held_from_logind_suspends() {
    let (session, logind, _bus, _directory) =
        holding_the_power_button(PowerButton::Suspend, false, false);
    session.key("XF86PowerOff", KeyAction::Tap);
    wait_until(|| !logind.calls_to("Suspend").is_empty(), "a suspend");
    assert_eq!(logind.calls_to("Suspend")[0].args::<(bool,)>(), (true,));
    assert!(logind.calls_to("PowerOff").is_empty());
}

#[test]
fn the_power_button_held_from_logind_powers_off_when_set_to() {
    let (session, logind, _bus, _directory) =
        holding_the_power_button(PowerButton::PowerOff, false, false);
    session.key("XF86PowerOff", KeyAction::Tap);
    wait_until(|| !logind.calls_to("PowerOff").is_empty(), "a power off");
    assert!(logind.calls_to("Suspend").is_empty());
}

#[test]
fn a_handheld_s_power_button_turns_the_screen_off_and_on() {
    let (session, logind, _bus, _directory) =
        holding_the_power_button(PowerButton::Suspend, false, true);
    let dark = || session.outputs().iter().all(|output| !output.powered);
    session.key("XF86PowerOff", KeyAction::Tap);
    wait_until(dark, "the screen dark");
    session.key("XF86PowerOff", KeyAction::Tap);
    wait_until(|| !dark(), "the screen lit");
    session.settle();
    assert!(!dark(), "the press that lit the screen turned it off again");
    assert!(logind.calls_to("Suspend").is_empty());
}

const SHELL_XML: &str = r#"<node><interface name="org.gtk.Actions">
  <method name="Activate">
    <arg type="s" direction="in"/><arg type="av" direction="in"/>
    <arg type="a{sv}" direction="in"/>
  </method>
</interface></node>"#;

#[test]
fn a_handheld_s_power_button_held_opens_the_power_menu() {
    let directory = tempfile::tempdir().expect("a directory");
    let bus = Bus::start(directory.path());
    let shell = Service::builder("org.meridian.Shell")
        .object("/org/meridian/Shell", SHELL_XML, |_| Ok(Reply::empty()))
        .start(&bus.address);
    let address = bus.address.clone();
    let session = Session::configured(|config| {
        config.desktop.behaviour.handheld = true;
        config
            .environment
            .push(("DBUS_SESSION_BUS_ADDRESS".into(), address.into()));
    });
    let told = || -> Vec<String> {
        shell
            .calls_to("Activate")
            .iter()
            .filter_map(|call| {
                call.try_args::<(
                    String,
                    Vec<zbus::zvariant::OwnedValue>,
                    HashMap<String, zbus::zvariant::OwnedValue>,
                )>()
                .ok()
                .map(|(action, _, _)| action)
            })
            .collect()
    };
    session.key("XF86PowerOff", KeyAction::Press);
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert!(told().is_empty(), "acted on while held: {:?}", told());
    wait_until(
        || told() == ["power-menu"],
        "the power menu opened by the button held",
    );
    session.key("XF86PowerOff", KeyAction::Release);
    session.key("XF86PowerOff", KeyAction::Tap);
    wait_until(
        || told() == ["power-menu", "power-button"],
        "a press let go of at once",
    );
}

#[test]
fn a_suspend_logind_refuses_leaves_the_displays_dark() {
    let (session, logind, _bus, _directory) =
        holding_the_power_button(PowerButton::Suspend, true, false);
    session.key("XF86PowerOff", KeyAction::Press);
    wait_until(|| !logind.calls_to("Suspend").is_empty(), "a suspend");
    let dark = || session.outputs().iter().all(|output| !output.powered);
    wait_until(dark, "the displays dark");
    session.key("XF86PowerOff", KeyAction::Release);
    session.settle();
    assert!(dark(), "letting go of the button lit the displays");
}
