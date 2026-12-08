//! Remote desktops: an app controlling the desktop through the portal, seen
//! by a window that keeps what its seat gets, and sharing the clipboard.

use crate::support;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::{Read, Write},
    rc::Rc,
    sync::mpsc,
};

use gio::{DBusSignalFlags, prelude::*};
use glib::{Variant, variant::ObjectPath};
use meridian_testing::{Input, PATIENCE, Session, Window, wait_until};
use reis::event::DeviceCapability;
use support::{BACKEND, OBJECT, Portal, emulator::Emulator, response};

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
    restore: Option<Variant>,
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

    fn next(&self, what: &str) -> Variant {
        self.asked.set(self.asked.get() + 1);
        ObjectPath::try_from(format!("{OBJECT}/{what}/test/{}", self.asked.get()))
            .expect("an object path")
            .to_variant()
    }

    fn succeeds(&self, interface: &str, method: &str, parameters: Variant) {
        let answer = self.portal.call(interface, method, parameters);
        assert_eq!(response(&answer).0, 0, "{method}");
    }

    fn ask(&self, asking: Asking) -> Sharing {
        let session = self.next("session");
        let path = session.str().expect("a path").to_owned();
        let app = "org.example.App".to_variant();
        let none = HashMap::<&str, Variant>::new().to_variant();
        self.succeeds(
            "RemoteDesktop",
            "CreateSession",
            Variant::tuple_from_iter([
                self.next("request"),
                session.clone(),
                app.clone(),
                none.clone(),
            ]),
        );
        let mut options = HashMap::from([("types", asking.devices.to_variant())]);
        if asking.persist {
            options.insert("persist_mode", 2u32.to_variant());
        }
        if let Some(restore) = asking.restore {
            options.insert("restore_data", restore);
        }
        self.succeeds(
            "RemoteDesktop",
            "SelectDevices",
            Variant::tuple_from_iter([
                self.next("request"),
                session.clone(),
                app.clone(),
                options.to_variant(),
            ]),
        );
        if let Some(types) = asking.sources {
            self.succeeds(
                "ScreenCast",
                "SelectSources",
                Variant::tuple_from_iter([
                    self.next("request"),
                    session.clone(),
                    app.clone(),
                    HashMap::from([("types", types.to_variant())]).to_variant(),
                ]),
            );
        }
        if asking.clipboard {
            let answer = self.portal.call(
                "Clipboard",
                "RequestClipboard",
                Variant::tuple_from_iter([session.clone(), none.clone()]),
            );
            answer
                .recv_timeout(PATIENCE)
                .expect("an answer")
                .expect("the clipboard asked for");
        }
        let answer = self.portal.call(
            "RemoteDesktop",
            "Start",
            Variant::tuple_from_iter([self.next("request"), session, app, "".to_variant(), none]),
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

    fn allowed(&self, asking: Asking) -> (Sharing, HashMap<String, Variant>) {
        let sharing = self.ask(asking);
        self.answer(&["Tab", "space"]);
        let (code, results) = response(&sharing.answer);
        assert_eq!(code, 0, "{results:?}");
        (sharing, results)
    }

    fn remembered(&self, asking: Asking) -> Variant {
        let sharing = self.ask(Asking {
            persist: true,
            ..asking
        });
        // The switch sits just before the buttons.
        self.answer(&["Shift_L+Tab", "space", "Tab", "Tab", "space"]);
        let (code, results) = response(&sharing.answer);
        assert_eq!(code, 0, "{results:?}");
        results["restore_data"].clone()
    }

    fn notify(
        &self,
        sharing: &Sharing,
        method: &str,
        arguments: &[Variant],
    ) -> Result<(), glib::Error> {
        let mut parameters = vec![
            ObjectPath::try_from(sharing.path.clone())
                .expect("an object path")
                .to_variant(),
            HashMap::<&str, Variant>::new().to_variant(),
        ];
        parameters.extend_from_slice(arguments);
        self.portal
            .call(
                "RemoteDesktop",
                method,
                Variant::tuple_from_iter(parameters),
            )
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
                Variant::tuple_from_iter([
                    ObjectPath::try_from(sharing.path.clone())
                        .expect("an object path")
                        .to_variant(),
                    "org.example.App".to_variant(),
                    HashMap::<&str, Variant>::new().to_variant(),
                ]),
            )
            .expect("a connection");
        Emulator::connect(fd)
    }

    fn controlled(&self) -> bool {
        self.portal
            .connection
            .call_sync(
                Some(BACKEND),
                SHARING,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&("org.meridian.Sharing", "Controlled").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the property read")
            .child_value(0)
            .as_variant()
            .and_then(|controlled| controlled.get())
            .expect("a flag")
    }

    fn stop(&self) {
        self.portal
            .connection
            .call_sync(
                Some(BACKEND),
                SHARING,
                "org.meridian.Sharing",
                "Stop",
                None,
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the sessions stopped");
    }

    fn close(&self, sharing: &Sharing) {
        self.portal
            .call_at(&sharing.path, "Session", "Close", None)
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
    answer: mpsc::Receiver<Result<Variant, glib::Error>>,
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

fn mapping(results: &HashMap<String, Variant>) -> (u32, String) {
    let streams: Vec<(u32, HashMap<String, Variant>)> = results["streams"].get().expect("streams");
    let (node, properties) = &streams[0];
    (*node, properties["mapping_id"].get().expect("a mapping id"))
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
                    &sharing,
                    "NotifyPointerMotion",
                    &[1f64.to_variant(), 1f64.to_variant()]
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
        assert_eq!(results["devices"].get::<u32>(), Some(KEYBOARD | POINTER));
        let since = remote.probe.input().len();
        let pressed = |code: i32, state: u32| [code.to_variant(), state.to_variant()];
        for (method, arguments) in [
            (
                "NotifyPointerMotion",
                vec![(-10f64).to_variant(), (-10f64).to_variant()],
            ),
            ("NotifyPointerButton", pressed(272, 1).to_vec()),
            ("NotifyPointerButton", pressed(272, 0).to_vec()),
            (
                "NotifyPointerAxisDiscrete",
                vec![0u32.to_variant(), 1i32.to_variant()],
            ),
            ("NotifyKeyboardKeycode", pressed(30, 1).to_vec()),
            ("NotifyKeyboardKeycode", pressed(30, 0).to_vec()),
            ("NotifyKeyboardKeysym", pressed(0x41, 1).to_vec()),
            ("NotifyKeyboardKeysym", pressed(0x41, 0).to_vec()),
        ] {
            remote
                .notify(&sharing, method, &arguments)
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
                    &sharing,
                    "NotifyPointerAxisDiscrete",
                    &[0u32.to_variant(), steps.to_variant()],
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
        let path = ObjectPath::try_from(sharing.path.clone()).expect("an object path");
        let answer = remote.portal.call(
            "RemoteDesktop",
            "NotifyPointerAxis",
            Variant::tuple_from_iter([
                path.to_variant(),
                HashMap::from([("finish", true.to_variant())]).to_variant(),
                0f64.to_variant(),
                10f64.to_variant(),
            ]),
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
            .notify(&sharing, "NotifyTouchUp", &[0u32.to_variant()])
            .expect_err("no touchscreen");
        assert!(refusal.to_string().contains("NotifyTouch"), "{refusal}");
    }

    #[test]
    fn the_panel_is_told_of_control_and_can_stop_it() {
        let remote = Remote::start();
        let context = glib::MainContext::new();
        let told = Rc::new(RefCell::new(Vec::new()));
        let telling = Rc::clone(&told);
        let _subscription = context
            .with_thread_default(|| {
                remote.portal.connection.subscribe_to_signal(
                    Some(BACKEND),
                    Some("org.freedesktop.DBus.Properties"),
                    Some("PropertiesChanged"),
                    Some(SHARING),
                    None,
                    DBusSignalFlags::NONE,
                    move |signal| {
                        let changed =
                            glib::VariantDict::new(Some(&signal.parameters.child_value(1)));
                        if let Ok(Some(controlled)) = changed.lookup::<bool>("Controlled") {
                            telling.borrow_mut().push(controlled);
                        }
                    },
                )
            })
            .expect("the context taken");
        assert!(!remote.controlled());
        let (sharing, _) = remote.allowed(Asking {
            devices: KEYBOARD,
            ..Asking::default()
        });
        assert!(remote.controlled());
        remote.stop();
        assert!(!remote.controlled());
        wait_until("both changes told", || {
            while context.iteration(false) {}
            *told.borrow() == [true, false]
        });
        let pressed = [KEY_A.cast_signed().to_variant(), 1u32.to_variant()];
        assert!(
            remote
                .notify(&sharing, "NotifyKeyboardKeycode", &pressed)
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
                &sharing,
                "NotifyPointerMotionAbsolute",
                &[node.to_variant(), 760f64.to_variant(), 360f64.to_variant()],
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
                &sharing,
                "NotifyPointerMotionAbsolute",
                &[node.to_variant(), 20f64.to_variant(), 30f64.to_variant()],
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
                    &sharing,
                    "NotifyPointerMotion",
                    &[1f64.to_variant(), 1f64.to_variant()]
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
        assert_eq!(results["clipboard_enabled"].get::<bool>(), Some(true));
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
        context: glib::MainContext,
        signals: Rc<RefCell<Vec<(String, Variant)>>>,
        _subscription: gio::SignalSubscription,
    }

    impl Heard {
        fn listen(remote: &Remote) -> Self {
            let context = glib::MainContext::new();
            let signals: Rc<RefCell<Vec<(String, Variant)>>> = Rc::default();
            let hearing = Rc::clone(&signals);
            let subscription = context
                .with_thread_default(|| {
                    remote.portal.connection.subscribe_to_signal(
                        Some(BACKEND),
                        Some("org.freedesktop.impl.portal.Clipboard"),
                        None,
                        Some(OBJECT),
                        None,
                        DBusSignalFlags::NONE,
                        move |signal| {
                            hearing
                                .borrow_mut()
                                .push((signal.signal_name.to_owned(), signal.parameters.clone()));
                        },
                    )
                })
                .expect("the context taken");
            // The match rule reaches the bus before anything to hear does.
            remote.portal.version("Clipboard");
            Self {
                context,
                signals,
                _subscription: subscription,
            }
        }

        fn wait<T>(&self, what: &str, matches: impl Fn(&str, &Variant) -> Option<T>) -> T {
            let mut found = None;
            wait_until(what, || {
                while self.context.iteration(false) {}
                found = self
                    .signals
                    .borrow()
                    .iter()
                    .find_map(|(name, parameters)| matches(name, parameters));
                found.is_some()
            });
            found.expect("found")
        }
    }

    fn owner(name: &str, parameters: &Variant, mime_type: &str, mine: bool) -> Option<()> {
        let (_, options) = parameters.get::<(ObjectPath, HashMap<String, Variant>)>()?;
        let types: Vec<String> = options.get("mime_types")?.get()?;
        let owned: bool = options.get("session_is_owner")?.get()?;
        (name == "SelectionOwnerChanged"
            && types.iter().any(|kind| kind == mime_type)
            && owned == mine)
            .then_some(())
    }

    fn path(sharing: &Sharing) -> Variant {
        ObjectPath::try_from(sharing.path.clone())
            .expect("an object path")
            .to_variant()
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
        assert_eq!(results["clipboard_enabled"].get::<bool>(), Some(false));
        let refused = remote.portal.call(
            "Clipboard",
            "SetSelection",
            Variant::tuple_from_iter([
                path(&sharing),
                HashMap::from([("mime_types", vec![TEXT].to_variant())]).to_variant(),
            ]),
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
        assert_eq!(results["clipboard_enabled"].get::<bool>(), Some(true));

        let mut copy = remote.portal.session.command("wl-copy");
        copy.arg("from the host");
        let _copied = remote.portal.session.client(copy);
        heard.wait("the host's selection", |name, parameters| {
            owner(name, parameters, TEXT, false)
        });
        let fd = remote
            .portal
            .call_for_fd(
                "Clipboard",
                "SelectionRead",
                Variant::tuple_from_iter([path(&sharing), TEXT.to_variant()]),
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
            Variant::tuple_from_iter([
                path(&sharing),
                HashMap::from([("mime_types", vec![TEXT, "text/plain"].to_variant())]).to_variant(),
            ]),
        );
        set.recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("the selection set");
        heard.wait("the app's selection", |name, parameters| {
            owner(name, parameters, TEXT, true)
        });
        let pasting = std::thread::spawn({
            let mut command = remote.portal.session.command("timeout");
            command.args(["5", "wl-paste", "--no-newline", "--type", "text/plain"]);
            move || command.output().expect("wl-paste runs")
        });
        let serial = heard.wait("a transfer", |name, parameters| {
            let (_, mime_type, serial) = parameters.get::<(ObjectPath, String, u32)>()?;
            (name == "SelectionTransfer" && mime_type == "text/plain").then_some(serial)
        });
        let fd = remote
            .portal
            .call_for_fd(
                "Clipboard",
                "SelectionWrite",
                Variant::tuple_from_iter([path(&sharing), serial.to_variant()]),
            )
            .expect("the end to write to");
        std::fs::File::from(fd)
            .write_all(b"from the app")
            .expect("the selection written");
        remote
            .portal
            .call(
                "Clipboard",
                "SelectionWriteDone",
                Variant::tuple_from_iter([path(&sharing), serial.to_variant(), true.to_variant()]),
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
                Variant::tuple_from_iter([
                    path(&sharing),
                    HashMap::from([("mime_types", vec![TEXT].to_variant())]).to_variant(),
                ]),
            )
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("the selection set");
        heard.wait("the app's selection", |name, parameters| {
            owner(name, parameters, TEXT, true)
        });
        let pasting = std::thread::spawn({
            let mut command = remote.portal.session.command("timeout");
            command.args(["5", "wl-paste", "--no-newline"]);
            move || command.output().expect("wl-paste runs")
        });
        let serial = heard.wait("a transfer", |name, parameters| {
            let (_, _, serial) = parameters.get::<(ObjectPath, String, u32)>()?;
            (name == "SelectionTransfer").then_some(serial)
        });
        remote
            .portal
            .call(
                "Clipboard",
                "SelectionWriteDone",
                Variant::tuple_from_iter([path(&sharing), serial.to_variant(), false.to_variant()]),
            )
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("done");
        let pasted = pasting.join().expect("the paste");
        assert!(pasted.stdout.is_empty(), "{pasted:?}");
    }

    fn set_selection(remote: &Remote, sharing: &Sharing, mime_types: &[String]) {
        let offered: Vec<&str> = mime_types.iter().map(String::as_str).collect();
        remote
            .portal
            .call(
                "Clipboard",
                "SetSelection",
                Variant::tuple_from_iter([
                    path(sharing),
                    HashMap::from([("mime_types", offered.to_variant())]).to_variant(),
                ]),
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
        heard.wait("the app's selection", |name, parameters| {
            owner(name, parameters, TEXT, true)
        });
        let pasting = spawn_paste(remote, seconds);
        let serial = heard.wait("a transfer", |name, parameters| {
            let (_, _, serial) = parameters.get::<(ObjectPath, String, u32)>()?;
            (name == "SelectionTransfer").then_some(serial)
        });
        (pasting, serial)
    }

    fn assert_transfer_unwritable(remote: &Remote, sharing: &Sharing, serial: u32, reason: &str) {
        assert!(
            remote
                .portal
                .call_for_fd(
                    "Clipboard",
                    "SelectionWrite",
                    Variant::tuple_from_iter([path(sharing), serial.to_variant()]),
                )
                .is_err(),
            "{reason}"
        );
    }

    #[test]
    fn replacing_selection_closes_pending_transfers_and_caps_mimes() {
        let (remote, heard, sharing) = start_clipboard_session();
        let many: Vec<String> = (0..100).map(|i| format!("text/x-meridian-{i}")).collect();
        set_selection(&remote, &sharing, &many);
        let offered = heard.wait("capped selection", |name, parameters| {
            let (_, options) = parameters.get::<(ObjectPath, HashMap<String, Variant>)>()?;
            let types: Vec<String> = options.get("mime_types")?.get()?;
            let owned: bool = options.get("session_is_owner")?.get()?;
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
    for (method, arguments) in [
        (
            "NotifyTouchDown",
            vec![
                node.to_variant(),
                0u32.to_variant(),
                700f64.to_variant(),
                300f64.to_variant(),
            ],
        ),
        (
            "NotifyTouchMotion",
            vec![
                node.to_variant(),
                0u32.to_variant(),
                710f64.to_variant(),
                310f64.to_variant(),
            ],
        ),
        ("NotifyTouchUp", vec![0u32.to_variant()]),
    ] {
        remote
            .notify(&sharing, method, &arguments)
            .unwrap_or_else(|error| panic!("{method}: {error}"));
    }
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
