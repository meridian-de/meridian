//! Input capture: an app the user allows taking the keyboard and pointer
//! once the pointer crosses a barrier at the edge of the screen, and giving
//! them back.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{cell::RefCell, collections::HashMap, os::unix::net::UnixStream, rc::Rc};

use gio::{DBusSignalFlags, prelude::*};
use glib::{Variant, VariantDict, variant::ObjectPath};
use meridian_testing::{PATIENCE, wait_until};
use reis::ei::{self, handshake::ContextType};
use support::{BACKEND, OBJECT, Portal, response};

const INTERFACE: &str = "InputCapture";
const APP: &str = "org.example.Share";
const KEYBOARD_AND_POINTER: u32 = 3;
const RIGHT_EDGE: u32 = 1;
const MIDDLE: u32 = 2;

type Options = HashMap<String, Variant>;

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
        let options = VariantDict::new(None);
        options.insert("capabilities", KEYBOARD_AND_POINTER);
        let answer = self.portal.call(
            INTERFACE,
            "CreateSession",
            (
                ObjectPath::try_from(handle).unwrap(),
                ObjectPath::try_from(session.clone()).unwrap(),
                APP,
                "",
                options,
            )
                .to_variant(),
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
                ObjectPath::try_from(self.path("request")).unwrap(),
                ObjectPath::try_from(session).unwrap(),
                APP,
                VariantDict::new(None),
            )
                .to_variant(),
        );
        let (code, results) = response(&answer);
        assert_eq!(code, 0);
        (
            results["zones"].get().expect("zones"),
            results["zone_set"].get().expect("a zone set"),
        )
    }

    fn set_barriers(&self, session: &str, barriers: &[(u32, [i32; 4])], zone_set: u32) -> Vec<u32> {
        let barriers: Vec<VariantDict> = barriers
            .iter()
            .map(|&(id, [x1, y1, x2, y2])| {
                let barrier = VariantDict::new(None);
                barrier.insert("barrier_id", id);
                barrier.insert("position", (x1, y1, x2, y2));
                barrier
            })
            .collect();
        let answer = self.portal.call(
            INTERFACE,
            "SetPointerBarriers",
            (
                ObjectPath::try_from(self.path("request")).unwrap(),
                ObjectPath::try_from(session).unwrap(),
                APP,
                VariantDict::new(None),
                barriers,
                zone_set,
            )
                .to_variant(),
        );
        let (code, results) = response(&answer);
        assert_eq!(code, 0);
        results["failed_barriers"]
            .get()
            .expect("the barriers failed")
    }

    fn call(&self, session: &str, method: &str, options: &VariantDict) {
        let answer = self.portal.call(
            INTERFACE,
            method,
            (ObjectPath::try_from(session).unwrap(), APP, options).to_variant(),
        );
        assert_eq!(response(&answer).0, 0);
    }
}

struct Heard {
    context: glib::MainContext,
    signals: Rc<RefCell<Vec<(String, Variant)>>>,
    _subscription: gio::SignalSubscription,
}

impl Heard {
    fn listen(portal: &Portal) -> Self {
        let context = glib::MainContext::new();
        let signals: Rc<RefCell<Vec<(String, Variant)>>> = Rc::default();
        let hearing = Rc::clone(&signals);
        let subscription = context
            .with_thread_default(|| {
                portal.connection.subscribe_to_signal(
                    Some(BACKEND),
                    Some("org.freedesktop.impl.portal.InputCapture"),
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
        portal.version(INTERFACE);
        Self {
            context,
            signals,
            _subscription: subscription,
        }
    }

    fn wait(&self, session: &str, name: &str) -> Options {
        let mut found = None;
        wait_until(name, || {
            while self.context.iteration(false) {}
            found = self
                .signals
                .borrow()
                .iter()
                .find_map(|(heard, parameters)| {
                    let (path, options) = parameters.get::<(ObjectPath, Options)>()?;
                    (heard == name && path.as_str() == session).then_some(options)
                });
            found.is_some()
        });
        found.expect("found")
    }
}

#[test]
fn an_app_allowed_takes_the_input_past_its_barrier_and_gives_it_back() {
    let capture = Capture::start();
    let compositor = capture.portal.session.compositor();
    let (session, code, results) = capture.create(&["Tab", "space"]);
    assert_eq!(code, 0);
    assert_eq!(
        results["capabilities"].get::<u32>(),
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
    capture.call(&session, "Enable", &VariantDict::new(None));

    let fd = capture
        .portal
        .call_for_fd(
            INTERFACE,
            "ConnectToEIS",
            (
                ObjectPath::try_from(session.as_str()).unwrap(),
                APP,
                VariantDict::new(None),
            )
                .to_variant(),
        )
        .expect("a connection");
    let context = ei::Context::new(UnixStream::from(fd)).expect("an EI context");
    reis::handshake::ei_handshake_blocking(&context, "portal-test", ContextType::Receiver)
        .expect("a connection to receive input on");

    compositor.move_pointer(right - 10, 300);
    compositor.move_pointer_by(40.0, 0.0);
    let activated = capture.heard.wait(&session, "Activated");
    assert_eq!(activated["barrier_id"].get::<u32>(), Some(RIGHT_EDGE));
    assert_eq!(
        activated["cursor_position"].get::<(f64, f64)>(),
        Some((f64::from(right - 1), 300.0))
    );
    let activation: u32 = activated["activation_id"].get().expect("an activation");

    let release = VariantDict::new(None);
    release.insert("activation_id", activation);
    release.insert("cursor_position", (100.0, 120.0));
    capture.call(&session, "Release", &release);
    let deactivated = capture.heard.wait(&session, "Deactivated");
    assert_eq!(deactivated["activation_id"].get::<u32>(), Some(activation));
    assert_eq!(
        deactivated["cursor_position"].get::<(f64, f64)>(),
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
        (
            ObjectPath::try_from(session).unwrap(),
            APP,
            VariantDict::new(None),
        )
            .to_variant(),
    );
    let error = answer
        .recv_timeout(PATIENCE)
        .expect("an answer")
        .expect_err("no session");
    assert!(error.matches(gio::DBusError::AccessDenied));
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
