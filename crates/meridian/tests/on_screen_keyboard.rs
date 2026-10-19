mod support;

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
    Heard, SIZE, Session, Solid, close_to,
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
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let keys = session.open(
        Solid::new("keyboard", KEYS)
            .size(0, KEYS_HEIGHT)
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
            .with_text_field(),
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
fn going_from_one_text_field_to_another_it_stays_up() {
    let session = Session::start();
    let _keys = keyboard(&session);
    let (_first, _) = editor(&session);
    let (_second, second) = session.open_window(
        Solid::new("other editor", EDITOR)
            .size(400, 200)
            .with_text_field(),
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
            }
        )
    });
    let down = heard.contains(&Event::OnScreenKeyboard {
        shown: false,
        available: true,
        output: None,
        height: 0,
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
