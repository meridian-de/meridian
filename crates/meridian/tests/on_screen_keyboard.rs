mod support;

use std::time::Duration;

use meridian::{
    WindowId,
    control::{Event, Fake, KeyAction, Request, Response, Switch, TouchAction},
    settings::TabletSetting,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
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
fn in_tablet_mode_any_text_field_brings_it_up_and_it_goes_with_the_field() {
    let session = Session::start();
    let _keys = keyboard(&session);
    session.change_settings(|desktop| desktop.behaviour.tablet_mode = TabletSetting::On);
    let (_other, other) = session.open_window(Solid::new("other", 0x3584E4).size(300, 200));
    let (_editor, editor) = editor(&session);
    session.focus(editor);
    wait_until(|| shown(&session), "the keyboard up");
    session.focus(other.id);
    wait_until(|| !shown(&session), "the keyboard down");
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
fn it_is_brought_up_and_sent_down_as_asked_and_subscribers_hear() {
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
    assert!(
        heard.contains(&Event::OnScreenKeyboard { shown: true })
            && heard.contains(&Event::OnScreenKeyboard { shown: false }),
        "{heard:?}"
    );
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
fn a_maximized_window_glided_up_stays_so_until_it_draws_fitted_above_the_keys() {
    const BLUE: u32 = 0x20_60_C0;
    let session = Session::configured(|config| config.desktop.animations.enabled = true);
    let _keys = keyboard(&session);
    // Its cursor low, under where the keys come; and slow to take a size.
    let (_editor, window) = session.open_window(
        Solid::new("editor", BLUE)
            .with_text_field()
            .text_cursor_down(500)
            .lagging(10),
    );
    session.maximize(window.id, Switch::On);
    wait_until(
        || session.window(window.id).height > SIZE.1 - 50,
        "the window maximized",
    );
    session.settle();
    let full = session.window(window.id).height;
    // Its own color at the top of the display, rather than its titlebar.
    let content_on_top = || {
        close_to(
            session.screenshot().pixel(SIZE.0 / 2, 8),
            [0x20, 0x60, 0xC0],
        )
    };
    assert!(!content_on_top(), "no titlebar to begin with");
    session.request(Request::OnScreenKeyboard(Some(Switch::On)));
    wait_until(content_on_top, "the titlebar glided off the top");
    // Each picture taken before the size it is read against.
    loop {
        let on_top = content_on_top();
        if session.window(window.id).height != full {
            break;
        }
        assert!(on_top, "moved before it drew at its new size");
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_until(|| !content_on_top(), "the titlebar back at the top");
    assert_eq!(session.window(window.id).height, full - KEYS_HEIGHT);
}

#[test]
fn a_floating_window_glides_up_to_keep_its_cursor_above_the_keys_and_back() {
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
