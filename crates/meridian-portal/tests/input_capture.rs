//! Input capture: an app the user allows taking the keyboard and pointer
//! once the pointer crosses a barrier at the edge of the screen, and giving
//! them back.

use crate::support;
use std::{collections::HashMap, os::unix::net::UnixStream};

use meridian_testing::{PATIENCE, value};
use reis::ei::{self, handshake::ContextType};
use support::{BACKEND, OBJECT, Portal, Props, SignalLog, error_name, get, object_path, response};
use zbus::zvariant::OwnedObjectPath;

const INTERFACE: &str = "InputCapture";
const APP: &str = "org.example.Share";
const KEYBOARD_AND_POINTER: u32 = 3;
const RIGHT_EDGE: u32 = 1;
const MIDDLE: u32 = 2;

type Options = Props;

struct Capture {
    portal: Portal,
    asked: std::cell::Cell<u32>,
    heard: Heard,
}

impl Capture {
    fn start() -> Self {
        let portal = Portal::start();
        let heard = Heard::listen(&portal);
        Self {
            portal,
            asked: std::cell::Cell::new(0),
            heard,
        }
    }

    fn path(&self, what: &str) -> String {
        self.asked.set(self.asked.get() + 1);
        format!("{OBJECT}/{what}/test/{}", self.asked.get())
    }

    fn create(&self, keys: &[&str]) -> (String, u32, Options) {
        let (handle, session) = (self.path("request"), self.path("session"));
        let options = HashMap::from([("capabilities".to_owned(), value(KEYBOARD_AND_POINTER))]);
        let answer = self.portal.call(
            INTERFACE,
            "CreateSession",
            (
                object_path(&handle),
                object_path(&session),
                APP.to_owned(),
                String::new(),
                options,
            ),
        );
        self.portal.answer("Input Capture", keys);
        let (code, results) = response(&answer);
        (session, code, results)
    }

    fn zones(&self, session: &str) -> (Vec<(u32, u32, i32, i32)>, u32) {
        let answer = self.portal.call(
            INTERFACE,
            "GetZones",
            (
                object_path(&self.path("request")),
                object_path(session),
                APP.to_owned(),
                Options::new(),
            ),
        );
        let (code, results) = response(&answer);
        assert_eq!(code, 0);
        (
            get(&results["zones"]).expect("zones"),
            get(&results["zone_set"]).expect("a zone set"),
        )
    }

    fn set_barriers(&self, session: &str, barriers: &[(u32, [i32; 4])], zone_set: u32) -> Vec<u32> {
        let barriers: Vec<Options> = barriers
            .iter()
            .map(|&(id, [x1, y1, x2, y2])| {
                HashMap::from([
                    ("barrier_id".to_owned(), value(id)),
                    ("position".to_owned(), value((x1, y1, x2, y2))),
                ])
            })
            .collect();
        let answer = self.portal.call(
            INTERFACE,
            "SetPointerBarriers",
            (
                object_path(&self.path("request")),
                object_path(session),
                APP.to_owned(),
                Options::new(),
                barriers,
                zone_set,
            ),
        );
        let (code, results) = response(&answer);
        assert_eq!(code, 0);
        get(&results["failed_barriers"]).expect("the barriers failed")
    }

    fn call(&self, session: &str, method: &str, options: Options) {
        let answer = self.portal.call(
            INTERFACE,
            method,
            (object_path(session), APP.to_owned(), options),
        );
        assert_eq!(response(&answer).0, 0);
    }
}

struct Heard {
    signals: SignalLog,
}

impl Heard {
    fn listen(portal: &Portal) -> Self {
        let signals = SignalLog::subscribe(
            &portal.connection,
            Some(BACKEND),
            "org.freedesktop.impl.portal.InputCapture",
            None,
            Some(OBJECT),
        );
        portal.version(INTERFACE);
        Self { signals }
    }

    fn wait(&self, session: &str, name: &str) -> Options {
        self.signals.wait(name, |heard, message| {
            let (path, options) = message
                .body()
                .deserialize::<(OwnedObjectPath, Options)>()
                .ok()?;
            (heard == name && path.as_str() == session).then_some(options)
        })
    }
}

#[test]
fn an_app_allowed_takes_the_input_past_its_barrier_and_gives_it_back() {
    let capture = Capture::start();
    let compositor = capture.portal.session.compositor();
    let (session, code, results) = capture.create(&["Tab", "space"]);
    assert_eq!(code, 0);
    assert_eq!(
        get::<u32>(&results["capabilities"]),
        Some(KEYBOARD_AND_POINTER)
    );

    let output = &compositor.outputs()[0];
    let (zones, zone_set) = capture.zones(&session);
    assert_eq!(
        zones,
        [(
            output.width.unsigned_abs(),
            output.height.unsigned_abs(),
            output.x,
            output.y
        )]
    );
    let right = output.x + output.width;
    let bottom = output.y + output.height - 1;
    let failed = capture.set_barriers(
        &session,
        &[
            (RIGHT_EDGE, [right, output.y, right, bottom]),
            (MIDDLE, [right / 2, output.y, right / 2, bottom]),
        ],
        zone_set,
    );
    assert_eq!(failed, [MIDDLE]);
    capture.call(&session, "Enable", Options::new());

    let fd = capture
        .portal
        .call_for_fd(
            INTERFACE,
            "ConnectToEIS",
            (object_path(&session), APP.to_owned(), Options::new()),
        )
        .expect("a connection");
    let context = ei::Context::new(UnixStream::from(fd)).expect("an EI context");
    reis::handshake::ei_handshake_blocking(&context, "portal-test", ContextType::Receiver)
        .expect("a connection to receive input on");

    compositor.move_pointer(right - 10, 300);
    compositor.move_pointer_by(40.0, 0.0);
    let activated = capture.heard.wait(&session, "Activated");
    assert_eq!(get::<u32>(&activated["barrier_id"]), Some(RIGHT_EDGE));
    assert_eq!(
        get::<(f64, f64)>(&activated["cursor_position"]),
        Some((f64::from(right - 1), 300.0))
    );
    let activation: u32 = get(&activated["activation_id"]).expect("an activation");

    let release = HashMap::from([
        ("activation_id".to_owned(), value(activation)),
        ("cursor_position".to_owned(), value((100.0, 120.0))),
    ]);
    capture.call(&session, "Release", release);
    let deactivated = capture.heard.wait(&session, "Deactivated");
    assert_eq!(get::<u32>(&deactivated["activation_id"]), Some(activation));
    assert_eq!(
        get::<(f64, f64)>(&deactivated["cursor_position"]),
        Some((100.0, 120.0))
    );
}

#[test]
fn an_app_refused_has_no_session() {
    let capture = Capture::start();
    let (session, code, _) = capture.create(&["Escape"]);
    assert_eq!(code, 1);
    let answer = capture.portal.call(
        INTERFACE,
        "Enable",
        (object_path(&session), APP.to_owned(), Options::new()),
    );
    let error = answer
        .recv_timeout(PATIENCE)
        .expect("an answer")
        .expect_err("no session");
    assert_eq!(
        error_name(&error),
        Some("org.freedesktop.DBus.Error.AccessDenied"),
        "{error}"
    );
}

#[test]
fn barriers_laid_out_for_other_zones_all_fail() {
    let capture = Capture::start();
    let compositor = capture.portal.session.compositor();
    let (session, ..) = capture.create(&["Tab", "space"]);
    let output = &compositor.outputs()[0];
    let (_, zone_set) = capture.zones(&session);
    let right = output.x + output.width;
    let failed = capture.set_barriers(
        &session,
        &[(RIGHT_EDGE, [right, output.y, right, output.y + 10])],
        zone_set + 1,
    );
    assert_eq!(failed, [RIGHT_EDGE]);
}

#[test]
fn concurrent_create_session_for_same_path_is_refused() {
    let capture = Capture::start();
    let session_path = capture.path("session");
    let make_call = |request_path: String| {
        let options = HashMap::from([("capabilities".to_owned(), value(KEYBOARD_AND_POINTER))]);
        capture.portal.call(
            INTERFACE,
            "CreateSession",
            (
                object_path(&request_path),
                object_path(&session_path),
                APP.to_owned(),
                String::new(),
                options,
            ),
        )
    };
    let first = make_call(capture.path("request"));
    capture
        .portal
        .session
        .compositor()
        .wait_window("Input Capture");
    let second = make_call(capture.path("request"));
    let second_error = second
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("duplicate CreateSession must fail immediately without opening a second dialog")
        .expect_err("duplicate CreateSession must be refused");
    assert_eq!(
        error_name(&second_error),
        Some("org.freedesktop.DBus.Error.InvalidArgs"),
        "{second_error}"
    );
    assert_eq!(capture.portal.dialogs("Input Capture"), 1);

    capture.portal.answer("Input Capture", &["Tab", "space"]);
    let (code, _) = response(&first);
    assert_eq!(code, 0);
}

#[test]
fn overlapping_set_pointer_barriers_keep_each_calls_failed_barriers() {
    let capture = Capture::start();
    let compositor = capture.portal.session.compositor();
    let (session, code, _) = capture.create(&["Tab", "space"]);
    assert_eq!(code, 0);
    let output = &compositor.outputs()[0];
    let (_, zone_set) = capture.zones(&session);
    let right = output.x + output.width;
    let bottom = output.y + output.height - 1;

    let call_barrier = |id: u32, x: i32| {
        let barrier = HashMap::from([
            ("barrier_id".to_owned(), value(id)),
            ("position".to_owned(), value((x, output.y, x, bottom))),
        ]);
        capture.portal.call(
            INTERFACE,
            "SetPointerBarriers",
            (
                object_path(&capture.path("request")),
                object_path(&session),
                APP.to_owned(),
                Options::new(),
                vec![barrier],
                zone_set,
            ),
        )
    };

    for round in 0..8 {
        let first_id = 100 + round * 2;
        let second_id = first_id + 1;
        let first = call_barrier(first_id, right / 2);
        let second = call_barrier(second_id, right / 3);
        let (first_code, first_results) = response(&first);
        let (second_code, second_results) = response(&second);
        assert_eq!(first_code, 0);
        assert_eq!(second_code, 0);
        let first_failed: Vec<u32> =
            get(&first_results["failed_barriers"]).expect("first failed_barriers");
        let second_failed: Vec<u32> =
            get(&second_results["failed_barriers"]).expect("second failed_barriers");
        assert_eq!(
            first_failed,
            [first_id],
            "round {round}: first SetPointerBarriers lost its failed barrier"
        );
        assert_eq!(
            second_failed,
            [second_id],
            "round {round}: second SetPointerBarriers lost its failed barrier"
        );
    }
}

#[test]
fn disconnecting_caller_closes_input_capture_session() {
    let mut capture = Capture::start();
    let (session, code, _) = capture.create(&["Tab", "space"]);
    assert_eq!(code, 0);

    capture.portal.reconnect_desktop();
    let session_missing = || {
        let answer = capture.portal.call(
            INTERFACE,
            "GetZones",
            (
                object_path(&capture.path("request")),
                object_path(&session),
                APP.to_owned(),
                Options::new(),
            ),
        );
        answer
            .recv_timeout(PATIENCE)
            .expect("GetZones answer")
            .is_err()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !session_missing() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        session_missing(),
        "input capture session stayed open after caller disconnected"
    );
}
