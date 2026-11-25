use crate::support;
use std::time::Duration;

use meridian::{
    WindowId,
    control::{Event, Fake, KeyAction, Request, Response, Switch, TouchAction},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity},
};

use support::{
    BACKGROUND, Heard, SIZE, Session, Solid, close_to,
    heard::Touching,
    locker::Locker,
    solid::{Layered, Running, TEXT_CURSOR},
    wait_until,
};

const KEYS: u32 = 0x30_A040;
const KEYS_COLOR: [u8; 3] = [0x30, 0xA0, 0x40];
const KEYS_HEIGHT: i32 = 200;
const EDITOR: u32 = 0xFF_FFFF;

fn keyboard(session: &Session) -> Running {
    keyboard_drawn(session, Solid::new("keyboard", KEYS))
}

fn keyboard_drawn(session: &Session, keys: Solid) -> Running {
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let keys = session.open(
        keys.size(0, KEYS_HEIGHT)
            .hearing_pointer()
            .layered(Layered {
                layer: Layer::Overlay,
                anchor: Anchor::Left | Anchor::Right | Anchor::Bottom,
                ..Layered::default()
            }),
    );
    keys.heard()
        .wait_for("the keys drawn", |heard| *heard == Heard::Drawn);
    session.settle();
    keys
}

fn editor(session: &Session) -> (Running, WindowId) {
    let (client, window) = session.open_window(
        Solid::new("editor", EDITOR)
            .size(400, 200)
            .with_newer_text_field()
            .asking_for_keys(),
    );
    session.move_window(window.id, 100, 40);
    session.settle();
    (client, window.id)
}

fn shown(session: &Session) -> bool {
    match session.request(Request::OnScreenKeyboard(None)) {
        Response::OnScreenKeyboard { shown } => shown,
        other => panic!("not the on-screen keyboard: {other:?}"),
    }
}

fn keys_show(session: &Session) -> bool {
    close_to(
        session
            .screenshot()
            .pixel(SIZE.0 / 2, SIZE.1 - KEYS_HEIGHT / 2),
        KEYS_COLOR,
    )
}

fn tap(session: &Session, x: f64, y: f64) {
    session.request(Request::Touch(TouchAction::Down { finger: 1, x, y }));
    session.request(Request::Touch(TouchAction::Up { finger: 1 }));
}

const FLOATING: (i32, i32) = (300, 160);
const FLOATING_MIDDLE: (i32, i32) = (SIZE.0 / 2, SIZE.1 - 60 - FLOATING.1 / 2);

fn floating_keyboard(session: &Session, anchor: Anchor, margin: i32) -> Running {
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let keys = session.open(
        Solid::new("keyboard", KEYS)
            .size(FLOATING.0, FLOATING.1)
            .hearing_pointer()
            .layered(Layered {
                layer: Layer::Overlay,
                anchor,
                margin,
                ..Layered::default()
            }),
    );
    keys.heard()
        .wait_for("the keys drawn", |heard| *heard == Heard::Drawn);
    session.settle();
    keys
}

fn finger_across(session: &Session, (x, y): (f64, f64), to: f64) {
    session.request(Request::Touch(TouchAction::Down { finger: 1, x, y }));
    for step in 1..=8 {
        let x = x + (to - x) * f64::from(step) / 8.0;
        session.request(Request::Touch(TouchAction::Move { finger: 1, x, y }));
    }
}

fn lift(session: &Session) {
    session.request(Request::Touch(TouchAction::Up { finger: 1 }));
}

fn told_floating(events: &std::sync::mpsc::Receiver<Event>) -> Vec<bool> {
    let mut floating = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_millis(300)) {
        if let Event::OnScreenKeyboard { floating: told, .. } = event {
            floating.push(told);
        }
    }
    floating
}

fn keys_at(session: &Session, (x, y): (i32, i32)) -> bool {
    close_to(session.screenshot().pixel(x, y), KEYS_COLOR)
}

#[test]
fn a_finger_in_from_a_side_edge_pulls_the_keys_in_with_it() {
    let session = Session::start();
    let _keys = floating_keyboard(&session, Anchor::Bottom, 60);
    let events = session.subscribe(&["on-screen-keyboard"]);
    session.settle();
    finger_across(&session, (2.0, 300.0), 200.0);
    session.settle();
    let y = FLOATING_MIDDLE.1;
    assert!(keys_at(&session, (150, y)), "the keys not under the finger");
    assert!(!keys_at(&session, (250, y)), "the keys past the finger");
    assert!(
        !keys_at(&session, FLOATING_MIDDLE),
        "the keys at their place"
    );
    lift(&session);
    wait_until(
        || keys_at(&session, FLOATING_MIDDLE),
        "the keys at their place",
    );
    assert!(shown(&session), "the keys down");
    assert_eq!(told_floating(&events).last(), Some(&true));
}

#[test]
fn keys_pulled_in_short_go_back_out() {
    let session = Session::start();
    let _keys = floating_keyboard(&session, Anchor::Bottom, 60);
    let events = session.subscribe(&["on-screen-keyboard"]);
    session.settle();
    finger_across(&session, (f64::from(SIZE.0) - 2.0, 300.0), 900.0);
    session.settle();
    lift(&session);
    wait_until(|| !shown(&session), "the keys down");
    session.settle();
    assert!(
        !keys_at(&session, FLOATING_MIDDLE),
        "the keys at their place"
    );
    let floating = told_floating(&events);
    assert!(
        floating.contains(&true),
        "never told floating: {floating:?}"
    );
    assert_eq!(floating.last(), Some(&false));
}

#[test]
fn keys_pulled_in_show_nothing_until_laid_out_floating() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let events = session.subscribe(&["on-screen-keyboard"]);
    session.settle();
    finger_across(&session, (2.0, 300.0), 600.0);
    session.settle();
    assert!(!keys_show(&session), "the keys along the bottom");
    let heard: Vec<Event> =
        std::iter::from_fn(|| events.recv_timeout(Duration::from_millis(300)).ok()).collect();
    assert!(
        heard.iter().any(|event| matches!(
            event,
            Event::OnScreenKeyboard {
                shown: true,
                floating: true,
                height: 0,
                ..
            }
        )),
        "{heard:?}"
    );
    lift(&session);
    wait_until(|| !shown(&session), "the keys down");
}

#[test]
fn with_the_keys_up_a_side_edge_pulls_nothing() {
    let session = Session::start();
    let _keys = floating_keyboard(&session, Anchor::Bottom, 60);
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    let events = session.subscribe(&["on-screen-keyboard"]);
    session.settle();
    finger_across(&session, (2.0, 300.0), 600.0);
    lift(&session);
    session.settle();
    assert!(shown(&session), "the keys down");
    assert!(!told_floating(&events).contains(&true), "told floating");
}

#[test]
fn along_a_dock_at_a_side_that_edge_is_the_dock_s() {
    let session = Session::start();
    let _dock = session.open(Solid::new("dock", 0x24_1F31).size(60, 0).layered(Layered {
        anchor: Anchor::Left | Anchor::Top | Anchor::Bottom,
        ..Layered::default()
    }));
    let _keys = floating_keyboard(&session, Anchor::Bottom, 60);
    session.settle();
    finger_across(&session, (2.0, 300.0), 600.0);
    lift(&session);
    session.settle();
    assert!(!shown(&session), "pulled in along the dock");
    finger_across(&session, (f64::from(SIZE.0) - 2.0, 300.0), 360.0);
    lift(&session);
    wait_until(|| shown(&session), "the keys pulled in from the other side");
}

#[test]
fn on_a_mobile_display_the_second_finger_from_a_side_pulls_the_keys_over_a_fullscreen_app() {
    let session = Session::configured(|config| config.desktop.behaviour.mobile_layout = true);
    let _keys = floating_keyboard(&session, Anchor::Bottom, 60);
    let (app, window) = session.open_window(Solid::new("game", 0x3584E4).with_input());
    session.fullscreen(window.id, Switch::On);
    session.settle();
    let mark = app.heard().mark();
    finger_across(&session, (2.0, 300.0), 600.0);
    lift(&session);
    session.settle();
    assert!(!shown(&session), "pulled in over the app");
    app.heard().wait_since(mark, "the app touched", |heard| {
        matches!(heard, Heard::Touched { .. })
    });
    finger_across(&session, (2.0, 300.0), 600.0);
    lift(&session);
    wait_until(
        || shown(&session),
        "the keys pulled in by the second finger",
    );
}

#[test]
fn pulled_keys_sent_down_partly_off_an_edge_slide_out_past_it() {
    let session = Session::configured(|config| config.desktop.animations.enabled = true);
    let _keys = floating_keyboard(&session, Anchor::Left | Anchor::Bottom, -60);
    session.settle();
    finger_across(&session, (f64::from(SIZE.0) - 2.0, 300.0), 400.0);
    lift(&session);
    let shown_at = (100, SIZE.1 - 50);
    wait_until(|| keys_at(&session, shown_at), "the keys at their place");
    session.settle();
    session.request(Request::OnScreenKeyboard(Some(Switch::Off)));
    assert!(keys_at(&session, shown_at), "the keys fading");
    wait_until(|| !keys_at(&session, shown_at), "the keys gone");
}

#[test]
fn it_stays_down_until_asked_for() {
    let session = Session::start();
    let _keys = keyboard(&session);
    assert!(!shown(&session));
    assert!(!keys_show(&session), "the keys up by themselves");
}

#[test]
fn a_text_field_touched_brings_it_up_and_a_key_typed_on_a_keyboard_sends_it_down() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_editor, _) = editor(&session);
    let (_other, _) = session.open_window(Solid::new("other", 0x3584E4).size(200, 100));
    session.settle();
    assert!(!shown(&session), "up for a field not touched");
    tap(&session, 300.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up");
    session.settle();
    assert!(keys_show(&session));
    session.key("XF86AudioRaiseVolume", KeyAction::Tap);
    session.settle();
    assert!(shown(&session), "sent down by a volume key");
    session.key("a", KeyAction::Tap);
    session.settle();
    assert!(!shown(&session));
    assert!(!keys_show(&session), "the keys still up");
}

#[test]
fn a_field_that_cannot_ask_for_it_gets_none_from_a_finger() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_other, other) = session.open_window(Solid::new("other", 0x3584E4).size(200, 100));
    session.move_window(other.id, 600, 400);
    let (_terminal, terminal) = session.open_window(
        Solid::new("terminal", EDITOR)
            .size(400, 200)
            .with_text_field(),
    );
    session.move_window(terminal.id, 100, 40);
    session.settle();
    tap(&session, 700.0, 450.0);
    session.settle();
    tap(&session, 300.0, 140.0);
    session.settle();
    tap(&session, 300.0, 140.0);
    session.settle();
    std::thread::sleep(Duration::from_millis(300));
    session.settle();
    assert!(!shown(&session), "up for a field that cannot ask");
}

#[test]
fn a_text_field_clicked_leaves_it_down() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_editor, _) = editor(&session);
    session.click(300, 140);
    session.settle();
    assert!(!shown(&session));
}

#[test]
fn not_opening_by_itself_a_text_field_touched_leaves_it_down_but_it_comes_up_when_asked_for() {
    let session =
        Session::configured(|config| config.desktop.behaviour.on_screen_keyboard_opens = false);
    let _keys = keyboard(&session);
    let (_editor, _) = editor(&session);
    tap(&session, 300.0, 140.0);
    session.settle();
    assert!(!shown(&session), "up for a field touched");
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    wait_until(|| shown(&session), "the keyboard up when asked for");
    session.settle();
    assert!(keys_show(&session));
}

#[test]
fn a_field_coming_into_use_untouched_leaves_it_down() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_other, other) =
        session.open_window(Solid::new("notes", EDITOR).size(400, 200).with_text_field());
    session.move_window(other.id, 520, 40);
    let (_touched, touched) = editor(&session);
    tap(&session, 300.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up");
    session.request(Request::OnScreenKeyboard(Some(Switch::Off)));
    session.settle();
    session.request(Request::Close(touched));
    session.settle();
    std::thread::sleep(Duration::from_millis(300));
    session.settle();
    assert!(!shown(&session), "up for the field of the window left");
}

#[test]
fn going_from_one_text_field_to_another_it_stays_up() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_first, _) = editor(&session);
    let (_second, second) = session.open_window(
        Solid::new("other editor", EDITOR)
            .size(400, 200)
            .with_newer_text_field()
            .asking_for_keys(),
    );
    session.move_window(second.id, 520, 40);
    session.settle();
    tap(&session, 300.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up");
    session.settle();
    tap(&session, 720.0, 140.0);
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        assert!(shown(&session), "down between the fields");
    }
}

#[test]
fn a_field_of_another_app_coming_into_use_untouched_sends_it_down() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_editor, _) = editor(&session);
    let (_other, other) = session.open_window(Solid::new("other", 0x3584E4).size(200, 100));
    session.move_window(other.id, 600, 400);
    session.settle();
    tap(&session, 300.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up");
    let (_opened, opened) = session.open_window(
        Solid::new("opened editor", EDITOR)
            .size(400, 200)
            .with_text_field(),
    );
    session.move_window(opened.id, 520, 40);
    wait_until(
        || !shown(&session),
        "the keyboard down for the window opened",
    );
}

#[test]
fn a_field_saying_when_it_wants_it_brings_it_up_and_down_as_it_asks() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_asking, asking) = session.open_window(
        Solid::new("asking", EDITOR)
            .size(400, 200)
            .with_newer_text_field(),
    );
    session.move_window(asking.id, 100, 40);
    let (_other, other) = session.open_window(Solid::new("other", 0x3584E4).size(200, 100));
    session.move_window(other.id, 600, 400);
    session.settle();
    tap(&session, 300.0, 140.0);
    session.settle();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!shown(&session), "up for a finger alone");

    let (_editor, editor) = session.open_window(
        Solid::new("editor", EDITOR)
            .size(400, 200)
            .with_newer_text_field()
            .asking_for_keys(),
    );
    session.move_window(editor.id, 520, 40);
    session.settle();
    tap(&session, 720.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up as asked");
    session.click(720, 140);
    wait_until(|| !shown(&session), "the keyboard down as asked");
}

#[test]
fn a_field_of_the_older_text_input_brings_it_up_and_down_as_it_asks() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_browser, browser) = session.open_window(
        Solid::new("browser", EDITOR)
            .size(400, 200)
            .with_old_text_field()
            .asking_for_keys(),
    );
    session.move_window(browser.id, 100, 40);
    session.settle();
    tap(&session, 300.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up as asked");
    session.click(300, 140);
    wait_until(|| !shown(&session), "the keyboard down as asked");
}

#[test]
fn a_field_with_keys_of_its_own_gets_none() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_editor, _) = editor(&session);
    let (_keypad, keypad) = session.open_window(
        Solid::new("keypad", EDITOR)
            .size(400, 200)
            .with_own_keys()
            .asking_for_keys(),
    );
    session.move_window(keypad.id, 520, 40);
    session.settle();
    tap(&session, 300.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up for the editor");
    tap(&session, 720.0, 140.0);
    wait_until(|| !shown(&session), "the keyboard down for the keypad");
    std::thread::sleep(Duration::from_millis(300));
    session.settle();
    assert!(!shown(&session), "up for the keypad");
}

#[test]
fn a_field_with_keys_of_its_own_beside_another_in_its_app_sends_it_down() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_calculator, calculator) = session.open_window(
        Solid::new("calculator", EDITOR)
            .size(400, 200)
            .with_keypad_field()
            .with_newer_text_field()
            .asking_for_keys(),
    );
    session.move_window(calculator.id, 100, 40);
    session.settle();
    tap(&session, 200.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up for the field");
    tap(&session, 400.0, 140.0);
    wait_until(|| !shown(&session), "the keyboard down for the keypad");
    tap(&session, 200.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up for the field again");
}

#[test]
fn it_is_brought_up_and_sent_down_as_asked_and_subscribers_hear_the_room_it_takes() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let events = session.subscribe(&["on-screen-keyboard"]);
    session.settle();
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    session.settle();
    assert!(keys_show(&session));
    session.request(Request::OnScreenKeyboard(Some(Switch::Toggle)));
    session.settle();
    assert!(!keys_show(&session));
    let mut heard = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_millis(300)) {
        heard.push(event);
    }
    let up = heard.iter().any(|event| {
        matches!(
            event,
            Event::OnScreenKeyboard {
                shown: true,
                available: true,
                output: Some(_),
                height: KEYS_HEIGHT,
                floating: false,
            }
        )
    });
    let down = heard.contains(&Event::OnScreenKeyboard {
        shown: false,
        available: true,
        output: None,
        height: 0,
        floating: false,
    });
    assert!(up && down, "{heard:?}");
}

#[test]
fn with_no_keyboard_running_nothing_comes_up() {
    let session = Session::start();
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    assert!(!shown(&session));
}

#[test]
fn over_the_lock_screen_it_shows_and_takes_fingers() {
    let session = Session::start();
    let keys = keyboard(&session);
    let locker = Locker::lock(session.connect(), 0xC0_1C28);
    locker.wait_locked();
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    session.settle();
    assert!(keys_show(&session), "the keys under the lock screen");
    let mark = keys.heard().mark();
    tap(
        &session,
        f64::from(SIZE.0 / 2),
        f64::from(SIZE.1 - KEYS_HEIGHT / 2),
    );
    keys.heard()
        .wait_since(mark, "the finger on the keys", |heard| {
            matches!(heard, Heard::Touch(Touching::Down { .. }))
        });
}

#[test]
fn a_maximized_window_is_fitted_above_the_keys_and_back() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_editor, editor) = editor(&session);
    session.maximize(editor, Switch::On);
    session.settle();
    let full = session.window(editor).height;
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    wait_until(
        || session.window(editor).height == full - KEYS_HEIGHT,
        "the window fitted above the keys",
    );
    session.request(Request::OnScreenKeyboard(Some(Switch::Off)));
    wait_until(
        || session.window(editor).height == full,
        "the window filling the display again",
    );
}

#[test]
fn it_is_there_at_once_and_fades_out_taking_no_fingers_as_it_goes() {
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.1;
    });
    let keys = keyboard(&session);
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    assert!(keys_show(&session), "the keys not there at once");

    session.request(Request::OnScreenKeyboard(Some(Switch::Off)));
    std::thread::sleep(Duration::from_millis(500));
    let middle = session
        .screenshot()
        .pixel(SIZE.0 / 2, SIZE.1 - KEYS_HEIGHT / 2);
    assert!(
        !close_to(middle, KEYS_COLOR) && middle != [0, 0, 0] && middle[1] > 0x20,
        "the keys not part way faded: {middle:?}"
    );
    tap(
        &session,
        f64::from(SIZE.0 / 2),
        f64::from(SIZE.1 - KEYS_HEIGHT / 2),
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !keys
            .heard()
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Touch(_))),
        "the keys took a finger going down"
    );
    wait_until(|| !keys_show(&session), "the keys gone");
}

#[test]
fn a_floating_window_moves_up_to_keep_its_cursor_above_the_keys_and_back() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_editor, editor) = editor(&session);
    session.move_window(editor, 100, 400);
    session.settle();
    let window = session.window(editor);
    let (_, cursor_y, _, cursor_height) = TEXT_CURSOR;
    // Below the window's titlebar, where its surface starts.
    let cursor_bottom = |window: &meridian::control::WindowInfo| {
        window.y + window.height - 200 + cursor_y + cursor_height
    };
    let keys_top = SIZE.1 - KEYS_HEIGHT;
    assert!(
        cursor_bottom(&window) > keys_top,
        "the cursor above the keys already"
    );
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    session.settle();
    let glided = session.window(editor);
    assert!(
        cursor_bottom(&glided) < keys_top && glided.height == window.height,
        "{glided:?}"
    );
    session.request(Request::OnScreenKeyboard(Some(Switch::Off)));
    wait_until(
        || session.window(editor).y == window.y,
        "the window back where it was",
    );
}

#[test]
fn keys_for_a_field_of_another_app_move_no_window() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_editor, editor) = editor(&session);
    session.move_window(editor, 100, 400);
    session.settle();
    let window = session.window(editor);
    let _search = session.open(
        Solid::new("search", 0x80_8080)
            .size(300, 60)
            .with_newer_text_field()
            .layered(Layered {
                layer: Layer::Top,
                anchor: Anchor::Top,
                keyboard: KeyboardInteractivity::Exclusive,
                ..Layered::default()
            }),
    );
    session.settle();
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    wait_until(|| shown(&session), "the keyboard up");
    std::thread::sleep(Duration::from_millis(700));
    session.settle();
    assert_eq!(
        session.window(editor).y,
        window.y,
        "moved for the search's field"
    );
}

#[test]
fn a_floating_keyboard_takes_no_room_and_moves_no_window() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let keys = session.open(
        Solid::new("keyboard", KEYS)
            .size(300, KEYS_HEIGHT)
            .layered(Layered {
                layer: Layer::Overlay,
                anchor: Anchor::Left | Anchor::Bottom,
                margin: 40,
                ..Layered::default()
            }),
    );
    keys.heard()
        .wait_for("the keys drawn", |heard| *heard == Heard::Drawn);
    let (_editor, editor) = editor(&session);
    session.move_window(editor, 100, 400);
    session.maximize(editor, Switch::On);
    session.settle();
    let full = session.window(editor);
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    std::thread::sleep(Duration::from_millis(700));
    session.settle();
    let up = session.window(editor);
    assert_eq!((up.y, up.height), (full.y, full.height), "fitted or moved");
}

fn layer_height(session: &Session, namespace: &str) -> Option<i32> {
    let Response::Layers(layers) = session.request(Request::Layers) else {
        panic!("no layers");
    };
    layers
        .into_iter()
        .find(|layer| layer.namespace == namespace)
        .map(|layer| layer.height)
}

#[test]
fn a_prompt_typed_into_is_kept_above_the_keys() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let every_edge = Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right;
    let _prompt = session.open(Solid::new("prompt", 0x80_8080).layered(Layered {
        layer: Layer::Overlay,
        anchor: every_edge,
        keyboard: KeyboardInteractivity::Exclusive,
        zone: -1,
        ..Layered::default()
    }));
    let _bar = session.open(Solid::new("bar", 0x20_2020).size(0, 40).layered(Layered {
        layer: Layer::Top,
        anchor: Anchor::Left | Anchor::Right | Anchor::Bottom,
        ..Layered::default()
    }));
    session.settle();
    assert_eq!(layer_height(&session, "prompt"), Some(SIZE.1));
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    wait_until(
        || layer_height(&session, "prompt") == Some(SIZE.1 - KEYS_HEIGHT),
        "the prompt above the keys",
    );
    assert_eq!(layer_height(&session, "bar"), Some(40));
    session.request(Request::OnScreenKeyboard(Some(Switch::Off)));
    wait_until(
        || layer_height(&session, "prompt") == Some(SIZE.1),
        "the prompt back to the whole display",
    );
}

#[test]
fn a_window_opened_while_the_keys_are_up_is_told_the_whole_display() {
    let session = Session::start();
    let _keys = keyboard(&session);
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    wait_until(|| shown(&session), "the keyboard up");
    // Past the time the room the keys take settles in.
    std::thread::sleep(Duration::from_millis(400));
    session.settle();
    let (_client, window) = session.open_window(Solid::new("sized", 0x40_40C0).filling_bounds());
    session.settle();
    session.request(Request::OnScreenKeyboard(Some(Switch::Off)));
    wait_until(
        || session.window(window.id).height == SIZE.1,
        "the window as tall as the display once the keys are down",
    );
}

const DOCK_COLOR: [u8; 3] = [0x30, 0x60, 0xC0];
const DOCK_HEIGHT: i32 = 60;

#[test]
fn docked_keys_take_the_dock_s_place_and_give_it_back() {
    let session = Session::start();
    let dock = session.open(
        Solid::new("dock", 0x30_60C0)
            .size(300, DOCK_HEIGHT)
            .layered(Layered {
                anchor: Anchor::Bottom,
                zone: DOCK_HEIGHT,
                ..Layered::default()
            }),
    );
    dock.heard()
        .wait_for("the dock drawn", |heard| *heard == Heard::Drawn);
    // Clear, showing what is under them.
    let _keys = keyboard_drawn(&session, Solid::new("keyboard", KEYS).tint(0));
    let (_editor, editor) = editor(&session);
    session.maximize(editor, Switch::On);
    session.settle();
    let under_dock = (SIZE.0 / 2, SIZE.1 - DOCK_HEIGHT / 2);
    assert!(close_to(
        session.screenshot().pixel(under_dock.0, under_dock.1),
        DOCK_COLOR
    ));
    let maximized = session.window(editor);
    let gap = SIZE.1 - DOCK_HEIGHT - (maximized.y + maximized.height);

    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    let Response::Layers(layers) = session.request(Request::Layers) else {
        panic!("no layers");
    };
    let keys = layers
        .iter()
        .find(|layer| layer.namespace == "keyboard")
        .expect("the keys placed");
    assert_eq!(keys.y + keys.height, SIZE.1, "the keys above the dock");
    assert!(
        close_to(
            session.screenshot().pixel(under_dock.0, under_dock.1),
            BACKGROUND
        ),
        "the dock under the keys"
    );
    wait_until(
        || {
            let window = session.window(editor);
            window.y + window.height == SIZE.1 - KEYS_HEIGHT - gap
        },
        "the window fitted right above the keys",
    );

    session.request(Request::OnScreenKeyboard(Some(Switch::Off)));
    wait_until(
        || {
            close_to(
                session.screenshot().pixel(under_dock.0, under_dock.1),
                DOCK_COLOR,
            )
        },
        "the dock back",
    );
}

#[test]
fn a_finger_on_the_bottom_edge_over_the_keys_reaches_them_at_once() {
    let session = Session::start();
    let keys = keyboard(&session);
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    wait_until(|| shown(&session), "the keyboard up");
    session.request(Request::Touch(TouchAction::Down {
        finger: 1,
        x: f64::from(SIZE.0 / 2),
        y: f64::from(SIZE.1 - 2),
    }));
    // Well short of the time a finger rests on the edge before it is
    // handed to what is under it.
    std::thread::sleep(Duration::from_millis(100));
    let reached = keys
        .heard()
        .heard()
        .iter()
        .any(|heard| matches!(heard, Heard::Touch(_)));
    session.request(Request::Touch(TouchAction::Up { finger: 1 }));
    assert!(reached, "the finger held back from the keys");
}

#[test]
fn on_a_mobile_display_a_finger_up_from_under_the_keys_opens_the_overview() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.mobile_layout = true;
        config.desktop.behaviour.bottom_edge_gestures = true;
    });
    let keys = keyboard(&session);
    // With nothing open the swipe would go on to the apps.
    let (_editor, _) = editor(&session);
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    wait_until(|| shown(&session), "the keyboard up");
    let x = f64::from(SIZE.0 / 2);
    let bottom = f64::from(SIZE.1 - 2);
    session.request(Request::Touch(TouchAction::Down {
        finger: 1,
        x,
        y: bottom,
    }));
    for step in 1..=6 {
        let y = bottom - 45.0 * f64::from(step);
        session.request(Request::Touch(TouchAction::Move { finger: 1, x, y }));
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(150));
    session.request(Request::Touch(TouchAction::Up { finger: 1 }));
    wait_until(
        || {
            matches!(
                session.request(Request::Overview(None)),
                Response::Overview { active: true, .. }
            )
        },
        "the overview open",
    );
    let touched = keys
        .heard()
        .heard()
        .iter()
        .any(|heard| matches!(heard, Heard::Touch(Touching::Down { .. })));
    assert!(!touched, "the keys touched");
}

/// Pinned, the keys stay up as a key is typed on a hardware keyboard and
/// as the text field goes out of use, and go down only when sent down.
#[test]
fn pinned_it_stays_up_until_sent_down() {
    let session =
        Session::configured(|config| config.desktop.behaviour.on_screen_keyboard_pinned = true);
    let _keys = keyboard(&session);
    let (_editor, _) = editor(&session);
    let (_other, other) = session.open_window(Solid::new("other", 0x3584E4).size(200, 100));
    session.move_window(other.id, 600, 200);
    session.settle();
    tap(&session, 300.0, 140.0);
    wait_until(|| shown(&session), "the keyboard up");
    session.key("a", KeyAction::Tap);
    session.settle();
    assert!(shown(&session), "sent down by a key typed");
    tap(&session, 700.0, 250.0);
    // Past the wait for another field to come into use.
    std::thread::sleep(Duration::from_millis(400));
    session.settle();
    assert!(shown(&session), "sent down as the field went out of use");
    session.request(Request::OnScreenKeyboard(Some(Switch::Off)));
    wait_until(|| !shown(&session), "the keyboard sent down");
}
