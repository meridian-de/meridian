//! Remote desktops: an app controlling the desktop through the portal, seen
//! by a window that keeps what its seat gets, and sharing the clipboard.

use crate::support;
use std::{
    cell::Cell,
    collections::HashMap,
    io::{Read, Write},
    sync::mpsc,
};

use meridian_testing::{Input, PATIENCE, Session, Window, value, wait_until};
use reis::event::DeviceCapability;
use serde::Serialize;
use support::{
    BACKEND, OBJECT, Portal, Props, SignalLog, emulator::Emulator, get, object_path, response,
};
use zbus::{
    Message,
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue},
};

const KEYBOARD: u32 = 1;
const POINTER: u32 = 2;
const TOUCHSCREEN: u32 = 4;
const SCREEN: (u32, u32) = (960, 640);
const TEXT: &str = "text/plain;charset=utf-8";
const SHARING: &str = "/org/meridian/Sharing";
const KEY_A: u32 = 30;
const KEY_B: u32 = 48;
const KEY_LEFTSHIFT: u32 = 42;
const BUTTON_LEFT: u32 = 272;
const BUTTON_RIGHT: u32 = 273;

#[derive(Default)]
struct Asking {
    devices: u32,
    sources: Option<u32>,
    clipboard: bool,
    persist: bool,
    restore: Option<OwnedValue>,
}

struct Remote {
    portal: Portal,
    asked: Cell<u32>,
    probe: Window,
    surface: (i32, i32),
}

impl Remote {
    fn start() -> Self {
        let portal = Portal::start_in(Session::builder().pipewire().start());
        let compositor = portal.session.compositor();
        let probe = Window::open(compositor, "probe");
        let window = compositor.wait_window("probe");
        compositor.move_window(window.id, 500, 200);
        compositor.focus(window.id);
        compositor.move_pointer(700, 400);
        compositor.settle();
        let window = compositor.wait_window("probe");
        Self {
            portal,
            asked: Cell::new(0),
            probe,
            surface: (window.x, window.y),
        }
    }

    fn next(&self, what: &str) -> OwnedObjectPath {
        self.asked.set(self.asked.get() + 1);
        object_path(&format!("{OBJECT}/{what}/test/{}", self.asked.get()))
    }

    fn succeeds<B: Serialize + DynamicType + Send + 'static>(
        &self,
        interface: &str,
        method: &str,
        parameters: B,
    ) {
        let answer = self.portal.call(interface, method, parameters);
        assert_eq!(response(&answer).0, 0, "{method}");
    }

    fn ask(&self, asking: Asking) -> Sharing {
        let session = self.next("session");
        let path = session.as_str().to_owned();
        let app = "org.example.App".to_owned();
        self.succeeds(
            "RemoteDesktop",
            "CreateSession",
            (
                self.next("request"),
                session.clone(),
                app.clone(),
                Props::new(),
            ),
        );
        let mut options = HashMap::from([("types".to_owned(), value(asking.devices))]);
        if asking.persist {
            options.insert("persist_mode".to_owned(), value(2u32));
        }
        if let Some(restore) = asking.restore {
            options.insert("restore_data".to_owned(), restore);
        }
        self.succeeds(
            "RemoteDesktop",
            "SelectDevices",
            (self.next("request"), session.clone(), app.clone(), options),
        );
        if let Some(types) = asking.sources {
            self.succeeds(
                "ScreenCast",
                "SelectSources",
                (
                    self.next("request"),
                    session.clone(),
                    app.clone(),
                    HashMap::from([("types".to_owned(), value(types))]),
                ),
            );
        }
        if asking.clipboard {
            let answer = self.portal.call(
                "Clipboard",
                "RequestClipboard",
                (session.clone(), Props::new()),
            );
            answer
                .recv_timeout(PATIENCE)
                .expect("an answer")
                .expect("the clipboard asked for");
        }
        let answer = self.portal.call(
            "RemoteDesktop",
            "Start",
            (
                self.next("request"),
                session,
                app,
                String::new(),
                Props::new(),
            ),
        );
        Sharing { path, answer }
    }

    fn answer(&self, keys: &[&str]) {
        let compositor = self.portal.session.compositor();
        compositor.wait_window("Remote Desktop");
        compositor.settle();
        for key in keys {
            match key.split_once('+') {
                Some((held, key)) => compositor.chord(&[held, key]),
                None => compositor.tap(key),
            }
            compositor.settle();
        }
    }

    fn allowed(&self, asking: Asking) -> (Sharing, Props) {
        let sharing = self.ask(asking);
        self.answer(&["Tab", "space"]);
        let (code, results) = response(&sharing.answer);
        assert_eq!(code, 0, "{results:?}");
        (sharing, results)
    }

    fn remembered(&self, asking: Asking) -> OwnedValue {
        let sharing = self.ask(Asking {
            persist: true,
            ..asking
        });
        // The switch sits just before the buttons.
        self.answer(&["Shift_L+Tab", "space", "Tab", "Tab", "space"]);
        let (code, results) = response(&sharing.answer);
        assert_eq!(code, 0, "{results:?}");
        results["restore_data"]
            .try_clone()
            .expect("restore_data clones")
    }

    fn notify<B: Serialize + DynamicType + Send + 'static>(
        &self,
        method: &str,
        parameters: B,
    ) -> zbus::Result<()> {
        self.portal
            .call("RemoteDesktop", method, parameters)
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .map(|_| ())
    }

    fn connect(&self, sharing: &Sharing) -> Emulator {
        let fd = self
            .portal
            .call_for_fd(
                "RemoteDesktop",
                "ConnectToEIS",
                (
                    object_path(&sharing.path),
                    "org.example.App".to_owned(),
                    Props::new(),
                ),
            )
            .expect("a connection");
        Emulator::connect(fd)
    }

    fn controlled(&self) -> bool {
        let flag: OwnedValue = self
            .portal
            .connection
            .call_method(
                Some(BACKEND),
                SHARING,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.meridian.Sharing", "Controlled"),
            )
            .expect("the property read")
            .body()
            .deserialize()
            .expect("a variant");
        bool::try_from(flag).expect("a flag")
    }

    fn stop(&self) {
        self.portal
            .connection
            .call_method(
                Some(BACKEND),
                SHARING,
                Some("org.meridian.Sharing"),
                "Stop",
                &(),
            )
            .expect("the sessions stopped");
    }

    fn close(&self, sharing: &Sharing) {
        self.portal
            .call_at(&sharing.path, "Session", "Close", ())
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("the session closed");
    }

    fn seen(&self, since: usize, done: impl Fn(&[Input]) -> bool) -> Vec<Input> {
        wait_until("the input at the probe", || {
            done(&self.probe.input()[since..])
        });
        self.probe.input()[since..].to_vec()
    }

    fn motion(&self, x: i32, y: i32) -> Input {
        Input::Motion {
            x: f64::from(x - self.surface.0),
            y: f64::from(y - self.surface.1),
        }
    }
}

struct Sharing {
    path: String,
    answer: mpsc::Receiver<zbus::Result<Message>>,
}

fn key(code: u32, pressed: bool) -> Input {
    Input::Key { code, pressed }
}

fn in_order(seen: &[Input], expected: &[Input]) -> bool {
    let mut remaining = seen.iter();
    expected
        .iter()
        .all(|wanted| remaining.any(|input| input == wanted))
}

fn mapping(results: &Props) -> (u32, String) {
    let streams: Vec<(u32, Props)> = get(&results["streams"]).expect("streams");
    let (node, properties) = &streams[0];
    (*node, get(&properties["mapping_id"]).expect("a mapping id"))
}

mod notify {
    use super::*;

    #[test]
    fn cancelling_grants_nothing() {
        let remote = Remote::start();
        let sharing = remote.ask(Asking {
            devices: KEYBOARD | POINTER,
            ..Asking::default()
        });
        remote.answer(&["Escape"]);
        assert_eq!(response(&sharing.answer).0, 1);
        assert!(
            remote
                .notify(
                    "NotifyPointerMotion",
                    (object_path(&sharing.path), Props::new(), 1f64, 1f64),
                )
                .is_err()
        );
    }

    #[test]
    fn relative_motion_buttons_scrolling_and_keys() {
        let remote = Remote::start();
        let (sharing, results) = remote.allowed(Asking {
            devices: KEYBOARD | POINTER,
            ..Asking::default()
        });
        assert_eq!(get::<u32>(&results["devices"]), Some(KEYBOARD | POINTER));
        let since = remote.probe.input().len();
        let session = || object_path(&sharing.path);
        remote
            .notify(
                "NotifyPointerMotion",
                (session(), Props::new(), -10f64, -10f64),
            )
            .expect("NotifyPointerMotion");
        for (method, code, state) in [
            ("NotifyPointerButton", 272i32, 1u32),
            ("NotifyPointerButton", 272, 0),
            ("NotifyKeyboardKeycode", 30, 1),
            ("NotifyKeyboardKeycode", 30, 0),
            ("NotifyKeyboardKeysym", 0x41, 1),
            ("NotifyKeyboardKeysym", 0x41, 0),
        ] {
            if method == "NotifyKeyboardKeycode" && state == 1 {
                remote
                    .notify(
                        "NotifyPointerAxisDiscrete",
                        (session(), Props::new(), 0u32, 1i32),
                    )
                    .expect("NotifyPointerAxisDiscrete");
            }
            remote
                .notify(method, (session(), Props::new(), code, state))
                .unwrap_or_else(|error| panic!("{method}: {error}"));
        }
        let expected = [
            remote.motion(690, 390),
            Input::Button {
                code: BUTTON_LEFT,
                pressed: true,
            },
            Input::Button {
                code: BUTTON_LEFT,
                pressed: false,
            },
            Input::AxisDiscrete {
                vertical: true,
                value: 120,
            },
            key(KEY_A, true),
            key(KEY_A, false),
            key(KEY_LEFTSHIFT, true),
            key(KEY_A, true),
            key(KEY_LEFTSHIFT, false),
        ];
        let seen = remote.seen(since, |seen| in_order(seen, &expected));
        assert!(in_order(&seen, &expected), "{seen:?}");
    }

    #[test]
    fn extreme_discrete_scroll_steps_saturate_without_panicking() {
        let remote = Remote::start();
        let (sharing, _) = remote.allowed(Asking {
            devices: POINTER,
            ..Asking::default()
        });
        let since = remote.probe.input().len();
        for steps in [i32::MAX, i32::MIN] {
            remote
                .notify(
                    "NotifyPointerAxisDiscrete",
                    (object_path(&sharing.path), Props::new(), 0u32, steps),
                )
                .unwrap_or_else(|error| panic!("NotifyPointerAxisDiscrete({steps}): {error}"));
        }
        let expected = [
            Input::AxisDiscrete {
                vertical: true,
                value: i32::MAX,
            },
            Input::AxisDiscrete {
                vertical: true,
                value: i32::MIN,
            },
        ];
        let seen = remote.seen(since, |seen| in_order(seen, &expected));
        assert!(in_order(&seen, &expected), "{seen:?}");
    }

    #[test]
    fn scrolling_stops_when_the_app_says_it_is_finished() {
        let remote = Remote::start();
        let (sharing, _) = remote.allowed(Asking {
            devices: POINTER,
            ..Asking::default()
        });
        let since = remote.probe.input().len();
        let answer = remote.portal.call(
            "RemoteDesktop",
            "NotifyPointerAxis",
            (
                object_path(&sharing.path),
                HashMap::from([("finish".to_owned(), value(true))]),
                0f64,
                10f64,
            ),
        );
        answer
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("scrolled");
        let expected = [
            Input::Axis {
                vertical: true,
                value: 10.0,
            },
            Input::AxisStop { vertical: true },
        ];
        let seen = remote.seen(since, |seen| in_order(seen, &expected));
        assert!(in_order(&seen, &expected), "{seen:?}");
    }

    #[test]
    fn touch_is_refused_without_the_touchscreen() {
        let remote = Remote::start();
        let (sharing, _) = remote.allowed(Asking {
            devices: KEYBOARD | POINTER,
            ..Asking::default()
        });
        let refusal = remote
            .notify(
                "NotifyTouchUp",
                (object_path(&sharing.path), Props::new(), 0u32),
            )
            .expect_err("no touchscreen");
        assert!(refusal.to_string().contains("NotifyTouch"), "{refusal}");
    }

    #[test]
    fn the_panel_is_told_of_control_and_can_stop_it() {
        let remote = Remote::start();
        let told = SignalLog::subscribe(
            &remote.portal.connection,
            Some(BACKEND),
            "org.freedesktop.DBus.Properties",
            Some("PropertiesChanged"),
            Some(SHARING),
        );
        assert!(!remote.controlled());
        let (sharing, _) = remote.allowed(Asking {
            devices: KEYBOARD,
            ..Asking::default()
        });
        assert!(remote.controlled());
        remote.stop();
        assert!(!remote.controlled());
        wait_until("both changes told", || {
            let seen: Vec<bool> = told
                .snapshot()
                .into_iter()
                .filter_map(|(_, message)| {
                    let (_, changed, _): (String, Props, Vec<String>) =
                        message.body().deserialize().ok()?;
                    get::<bool>(changed.get("Controlled")?)
                })
                .collect();
            seen == [true, false]
        });
        assert!(
            remote
                .notify(
                    "NotifyKeyboardKeycode",
                    (
                        object_path(&sharing.path),
                        Props::new(),
                        KEY_A.cast_signed(),
                        1u32,
                    ),
                )
                .is_err()
        );
    }

    #[test]
    fn absolute_motion_on_a_screen_stream() {
        let remote = Remote::start();
        let (sharing, results) = remote.allowed(Asking {
            devices: KEYBOARD | POINTER,
            sources: Some(1),
            ..Asking::default()
        });
        let (node, _) = mapping(&results);
        let since = remote.probe.input().len();
        remote
            .notify(
                "NotifyPointerMotionAbsolute",
                (
                    object_path(&sharing.path),
                    Props::new(),
                    node,
                    760f64,
                    360f64,
                ),
            )
            .expect("moved");
        let expected = remote.motion(760, 360);
        let seen = remote.seen(since, |seen| seen.contains(&expected));
        assert!(seen.contains(&expected), "{seen:?}");
    }

    #[test]
    fn absolute_motion_on_a_window_stream_is_within_its_surface() {
        let remote = Remote::start();
        let (sharing, results) = remote.allowed(Asking {
            devices: KEYBOARD | POINTER,
            sources: Some(2),
            ..Asking::default()
        });
        let (node, _) = mapping(&results);
        let since = remote.probe.input().len();
        remote
            .notify(
                "NotifyPointerMotionAbsolute",
                (object_path(&sharing.path), Props::new(), node, 20f64, 30f64),
            )
            .expect("moved");
        let expected = Input::Motion { x: 20.0, y: 30.0 };
        let seen = remote.seen(since, |seen| seen.contains(&expected));
        assert!(seen.contains(&expected), "{seen:?}");
    }

    #[test]
    fn it_says_which_version_it_implements() {
        let remote = Remote::start();
        assert_eq!(remote.portal.version("RemoteDesktop"), 2);
        assert_eq!(remote.portal.version("Clipboard"), 1);
    }
}

mod eis {
    use super::*;

    #[test]
    fn regions_carry_the_streams_mapping_and_notify_is_refused_after() {
        let remote = Remote::start();
        let (sharing, results) = remote.allowed(Asking {
            devices: KEYBOARD | POINTER,
            sources: Some(1),
            ..Asking::default()
        });
        let (_, mapping) = mapping(&results);
        let mut emulator = remote.connect(&sharing);
        assert!(
            emulator
                .regions()
                .contains(&((0, 0), SCREEN, Some(mapping.clone()))),
            "{:?}",
            emulator.regions()
        );
        let since = remote.probe.input().len();
        assert!(emulator.move_to(760.0, 360.0, &mapping));
        assert!(emulator.button(BUTTON_RIGHT, true));
        assert!(emulator.button(BUTTON_RIGHT, false));
        assert!(emulator.key(KEY_B, true));
        assert!(emulator.key(KEY_B, false));
        let expected = [
            remote.motion(760, 360),
            Input::Button {
                code: BUTTON_RIGHT,
                pressed: true,
            },
            key(KEY_B, false),
        ];
        let seen = remote.seen(since, |seen| in_order(seen, &expected));
        assert!(in_order(&seen, &expected), "{seen:?}");
        assert!(
            remote
                .notify(
                    "NotifyPointerMotion",
                    (object_path(&sharing.path), Props::new(), 1f64, 1f64),
                )
                .is_err()
        );
    }

    #[test]
    fn a_keyboard_only_session_has_no_pointer() {
        let remote = Remote::start();
        let (sharing, _) = remote.allowed(Asking {
            devices: KEYBOARD,
            ..Asking::default()
        });
        let mut emulator = remote.connect(&sharing);
        assert!(emulator.can(DeviceCapability::Keyboard));
        assert!(!emulator.can(DeviceCapability::Pointer));
        assert!(!emulator.move_by(5.0, 5.0));
    }

    #[test]
    fn closing_the_session_cuts_the_app_off_and_lets_go_of_held_keys() {
        let remote = Remote::start();
        let (sharing, _) = remote.allowed(Asking {
            devices: KEYBOARD,
            ..Asking::default()
        });
        let mut emulator = remote.connect(&sharing);
        let since = remote.probe.input().len();
        assert!(emulator.key(KEY_LEFTSHIFT, true));
        remote.seen(since, |seen| seen.contains(&key(KEY_LEFTSHIFT, true)));
        remote.close(&sharing);
        assert!(emulator.wait_disconnected());
        remote.seen(since, |seen| seen.contains(&key(KEY_LEFTSHIFT, false)));
    }
}

mod remembered {
    use super::*;

    #[test]
    fn the_same_grant_is_given_again_without_asking() {
        let remote = Remote::start();
        let token = remote.remembered(Asking {
            devices: KEYBOARD | POINTER,
            sources: Some(1),
            ..Asking::default()
        });
        let again = remote.ask(Asking {
            devices: KEYBOARD | POINTER,
            sources: Some(1),
            persist: true,
            restore: Some(token),
            ..Asking::default()
        });
        let (code, results) = response(&again.answer);
        assert_eq!(code, 0, "{results:?}");
        assert_eq!(remote.portal.dialogs("Remote Desktop"), 0);
        assert!(results.contains_key("streams"));
    }

    #[test]
    fn asking_for_more_than_was_granted_asks_again() {
        let remote = Remote::start();
        let token = remote.remembered(Asking {
            devices: KEYBOARD,
            ..Asking::default()
        });
        let more = remote.ask(Asking {
            devices: KEYBOARD | POINTER,
            persist: true,
            restore: Some(token),
            ..Asking::default()
        });
        remote.answer(&["Escape"]);
        assert_eq!(response(&more.answer).0, 1);
    }

    #[test]
    fn the_clipboard_is_part_of_what_is_remembered() {
        let remote = Remote::start();
        let token = remote.remembered(Asking {
            devices: KEYBOARD,
            clipboard: true,
            ..Asking::default()
        });
        let again = remote.ask(Asking {
            devices: KEYBOARD,
            clipboard: true,
            persist: true,
            restore: Some(token),
            ..Asking::default()
        });
        let (code, results) = response(&again.answer);
        assert_eq!(code, 0, "{results:?}");
        assert_eq!(get::<bool>(&results["clipboard_enabled"]), Some(true));
        assert_eq!(remote.portal.dialogs("Remote Desktop"), 0);

        let without = remote.remembered(Asking {
            devices: KEYBOARD,
            ..Asking::default()
        });
        let more = remote.ask(Asking {
            devices: KEYBOARD,
            clipboard: true,
            persist: true,
            restore: Some(without),
            ..Asking::default()
        });
        remote.answer(&["Escape"]);
        assert_eq!(response(&more.answer).0, 1);
    }
}

mod clipboard {
    use super::*;

    struct Heard {
        log: SignalLog,
    }

    impl Heard {
        fn listen(remote: &Remote) -> Self {
            let log = SignalLog::subscribe(
                &remote.portal.connection,
                Some(BACKEND),
                "org.freedesktop.impl.portal.Clipboard",
                None,
                Some(OBJECT),
            );
            // The match rule reaches the bus before anything to hear does.
            remote.portal.version("Clipboard");
            Self { log }
        }

        fn wait<T>(&self, what: &str, matches: impl Fn(&str, &Message) -> Option<T>) -> T {
            self.log.wait(what, matches)
        }
    }

    fn owner(name: &str, message: &Message, mime_type: &str, mine: bool) -> Option<()> {
        let (_, options): (OwnedObjectPath, Props) = message.body().deserialize().ok()?;
        let types: Vec<String> = get(options.get("mime_types")?)?;
        let owned: bool = get(options.get("session_is_owner")?)?;
        (name == "SelectionOwnerChanged"
            && types.iter().any(|kind| kind == mime_type)
            && owned == mine)
            .then_some(())
    }

    fn path(sharing: &Sharing) -> OwnedObjectPath {
        object_path(&sharing.path)
    }

    fn paste(remote: &Remote, mime_type: Option<&str>) -> std::process::Output {
        let mut command = remote.portal.session.command("timeout");
        command.args(["5", "wl-paste", "--no-newline"]);
        if let Some(mime_type) = mime_type {
            command.args(["--type", mime_type]);
        }
        remote.portal.session.run(command)
    }

    #[test]
    fn without_asking_for_it_there_is_no_clipboard() {
        let remote = Remote::start();
        let (sharing, results) = remote.allowed(Asking {
            devices: KEYBOARD,
            ..Asking::default()
        });
        assert_eq!(get::<bool>(&results["clipboard_enabled"]), Some(false));
        let refused = remote.portal.call(
            "Clipboard",
            "SetSelection",
            (
                path(&sharing),
                HashMap::from([("mime_types".to_owned(), value(vec![TEXT]))]),
            ),
        );
        assert!(refused.recv_timeout(PATIENCE).expect("an answer").is_err());
    }

    #[test]
    fn the_clipboard_goes_both_ways_until_the_session_ends() {
        let remote = Remote::start();
        let heard = Heard::listen(&remote);
        let (sharing, results) = remote.allowed(Asking {
            devices: KEYBOARD,
            clipboard: true,
            ..Asking::default()
        });
        assert_eq!(get::<bool>(&results["clipboard_enabled"]), Some(true));

        let mut copy = remote.portal.session.command("wl-copy");
        copy.arg("from the host");
        let _copied = remote.portal.session.client(copy);
        heard.wait("the host's selection", |name, message| {
            owner(name, message, TEXT, false)
        });
        let fd = remote
            .portal
            .call_for_fd(
                "Clipboard",
                "SelectionRead",
                (path(&sharing), TEXT.to_owned()),
            )
            .expect("the selection to read");
        let mut read = String::new();
        std::fs::File::from(fd)
            .read_to_string(&mut read)
            .expect("the selection read");
        assert_eq!(read, "from the host");

        let set = remote.portal.call(
            "Clipboard",
            "SetSelection",
            (
                path(&sharing),
                HashMap::from([("mime_types".to_owned(), value(vec![TEXT, "text/plain"]))]),
            ),
        );
        set.recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("the selection set");
        heard.wait("the app's selection", |name, message| {
            owner(name, message, TEXT, true)
        });
        let pasting = std::thread::spawn({
            let mut command = remote.portal.session.command("timeout");
            command.args(["5", "wl-paste", "--no-newline", "--type", "text/plain"]);
            move || command.output().expect("wl-paste runs")
        });
        let serial = heard.wait("a transfer", |name, message| {
            let (_, mime_type, serial): (OwnedObjectPath, String, u32) =
                message.body().deserialize().ok()?;
            (name == "SelectionTransfer" && mime_type == "text/plain").then_some(serial)
        });
        let fd = remote
            .portal
            .call_for_fd("Clipboard", "SelectionWrite", (path(&sharing), serial))
            .expect("the end to write to");
        std::fs::File::from(fd)
            .write_all(b"from the app")
            .expect("the selection written");
        remote
            .portal
            .call(
                "Clipboard",
                "SelectionWriteDone",
                (path(&sharing), serial, true),
            )
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("done");
        let pasted = pasting.join().expect("the paste");
        assert_eq!(String::from_utf8_lossy(&pasted.stdout), "from the app");

        remote.close(&sharing);
        wait_until("the app's selection gone", || {
            !paste(&remote, Some("text/plain")).status.success()
        });
    }

    #[test]
    fn a_transfer_the_app_turns_down_pastes_nothing() {
        let remote = Remote::start();
        let heard = Heard::listen(&remote);
        let (sharing, _) = remote.allowed(Asking {
            devices: KEYBOARD,
            clipboard: true,
            ..Asking::default()
        });
        remote
            .portal
            .call(
                "Clipboard",
                "SetSelection",
                (
                    path(&sharing),
                    HashMap::from([("mime_types".to_owned(), value(vec![TEXT]))]),
                ),
            )
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("the selection set");
        heard.wait("the app's selection", |name, message| {
            owner(name, message, TEXT, true)
        });
        let pasting = std::thread::spawn({
            let mut command = remote.portal.session.command("timeout");
            command.args(["5", "wl-paste", "--no-newline"]);
            move || command.output().expect("wl-paste runs")
        });
        let serial = heard.wait("a transfer", |name, message| {
            let (_, _, serial): (OwnedObjectPath, String, u32) =
                message.body().deserialize().ok()?;
            (name == "SelectionTransfer").then_some(serial)
        });
        remote
            .portal
            .call(
                "Clipboard",
                "SelectionWriteDone",
                (path(&sharing), serial, false),
            )
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("done");
        let pasted = pasting.join().expect("the paste");
        assert!(pasted.stdout.is_empty(), "{pasted:?}");
    }

    fn set_selection(remote: &Remote, sharing: &Sharing, mime_types: &[String]) {
        remote
            .portal
            .call(
                "Clipboard",
                "SetSelection",
                (
                    path(sharing),
                    HashMap::from([("mime_types".to_owned(), value(mime_types.to_vec()))]),
                ),
            )
            .recv_timeout(PATIENCE)
            .expect("SetSelection answer")
            .expect("SetSelection succeeds");
    }

    fn spawn_paste(
        remote: &Remote,
        seconds: &str,
    ) -> std::thread::JoinHandle<std::process::Output> {
        let mut command = remote.portal.session.command("timeout");
        command.args([seconds, "wl-paste", "--no-newline"]);
        std::thread::spawn(move || command.output().expect("wl-paste runs"))
    }

    fn start_clipboard_session() -> (Remote, Heard, Sharing) {
        let remote = Remote::start();
        let heard = Heard::listen(&remote);
        let (sharing, _) = remote.allowed(Asking {
            devices: KEYBOARD,
            clipboard: true,
            ..Asking::default()
        });
        (remote, heard, sharing)
    }

    fn begin_paste(
        remote: &Remote,
        heard: &Heard,
        sharing: &Sharing,
        seconds: &str,
    ) -> (std::thread::JoinHandle<std::process::Output>, u32) {
        set_selection(remote, sharing, &[TEXT.to_owned()]);
        heard.wait("the app's selection", |name, message| {
            owner(name, message, TEXT, true)
        });
        let pasting = spawn_paste(remote, seconds);
        let serial = heard.wait("a transfer", |name, message| {
            let (_, _, serial): (OwnedObjectPath, String, u32) =
                message.body().deserialize().ok()?;
            (name == "SelectionTransfer").then_some(serial)
        });
        (pasting, serial)
    }

    fn assert_transfer_unwritable(remote: &Remote, sharing: &Sharing, serial: u32, reason: &str) {
        assert!(
            remote
                .portal
                .call_for_fd("Clipboard", "SelectionWrite", (path(sharing), serial))
                .is_err(),
            "{reason}"
        );
    }

    #[test]
    fn replacing_selection_closes_pending_transfers_and_caps_mimes() {
        let (remote, heard, sharing) = start_clipboard_session();
        let many: Vec<String> = (0..100).map(|i| format!("text/x-meridian-{i}")).collect();
        set_selection(&remote, &sharing, &many);
        let offered = heard.wait("capped selection", |name, message| {
            let (_, options): (OwnedObjectPath, Props) = message.body().deserialize().ok()?;
            let types: Vec<String> = get(options.get("mime_types")?)?;
            let owned: bool = get(options.get("session_is_owner")?)?;
            (name == "SelectionOwnerChanged" && owned && !types.is_empty()).then_some(types)
        });
        assert!(
            offered.len() <= 64,
            "expected MIME types to be capped at 64, got {}",
            offered.len()
        );

        let (pasting, serial) = begin_paste(&remote, &heard, &sharing, "5");
        let started = std::time::Instant::now();
        set_selection(&remote, &sharing, &[]);
        let pasted = pasting.join().expect("paste after clear joins");
        assert!(
            pasted.status.success() && started.elapsed() < std::time::Duration::from_secs(3),
            "pending transfer stayed open after SetSelection cleared source: {pasted:?}"
        );
        assert_transfer_unwritable(
            &remote,
            &sharing,
            serial,
            "cleared transfer serial must no longer be writable",
        );
    }

    #[test]
    fn cancelling_selection_closes_pending_transfers() {
        let (remote, heard, sharing) = start_clipboard_session();
        let (pasting, serial) = begin_paste(&remote, &heard, &sharing, "5");
        let started = std::time::Instant::now();
        let mut copy = remote.portal.session.command("wl-copy");
        copy.arg("taken by host");
        let _copied = remote.portal.session.client(copy);
        let pasted = pasting.join().expect("paste after cancel joins");
        assert!(
            pasted.status.success() && started.elapsed() < std::time::Duration::from_secs(3),
            "pending transfer stayed open after Source::Cancelled: {pasted:?}"
        );
        assert_transfer_unwritable(
            &remote,
            &sharing,
            serial,
            "cancelled transfer serial must no longer be writable",
        );
    }

    #[test]
    fn an_unanswered_transfer_expires_and_closes_the_pipe() {
        let (remote, heard, sharing) = start_clipboard_session();
        let (pasting, serial) = begin_paste(&remote, &heard, &sharing, "10");
        let pasted = pasting.join().expect("expired paste joins");
        assert!(
            pasted.status.success(),
            "unanswered transfer never closed the pipe: {pasted:?}"
        );
        assert!(pasted.stdout.is_empty(), "{pasted:?}");
        assert_transfer_unwritable(
            &remote,
            &sharing,
            serial,
            "expired transfer serial must no longer be writable",
        );
    }
}

#[test]
fn touch_goes_to_the_stream_it_is_on() {
    let remote = Remote::start();
    let (sharing, results) = remote.allowed(Asking {
        devices: TOUCHSCREEN,
        sources: Some(1),
        ..Asking::default()
    });
    let (node, _) = mapping(&results);
    let since = remote.probe.input().len();
    let session = || object_path(&sharing.path);
    remote
        .notify(
            "NotifyTouchDown",
            (session(), Props::new(), node, 0u32, 700f64, 300f64),
        )
        .expect("NotifyTouchDown");
    remote
        .notify(
            "NotifyTouchMotion",
            (session(), Props::new(), node, 0u32, 710f64, 310f64),
        )
        .expect("NotifyTouchMotion");
    remote
        .notify("NotifyTouchUp", (session(), Props::new(), 0u32))
        .expect("NotifyTouchUp");
    let on_surface = |x: i32, y: i32| {
        (
            f64::from(x - remote.surface.0),
            f64::from(y - remote.surface.1),
        )
    };
    let ((down_x, down_y), (moved_x, moved_y)) = (on_surface(700, 300), on_surface(710, 310));
    let expected = [
        Input::TouchDown {
            x: down_x,
            y: down_y,
        },
        Input::TouchMotion {
            x: moved_x,
            y: moved_y,
        },
        Input::TouchUp,
    ];
    let seen = remote.seen(since, |seen| in_order(seen, &expected));
    assert!(in_order(&seen, &expected), "{seen:?}");
}
