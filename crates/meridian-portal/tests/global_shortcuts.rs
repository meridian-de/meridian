//! Global shortcuts: an app's shortcuts working whatever window has the
//! keyboard, once the user allows them, and changed in Settings.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gio::{DBusSignalFlags, prelude::*};
use glib::{Variant, VariantDict, variant::ObjectPath};
use meridian_config::groups;
use meridian_testing::wait_until;
use support::{BACKEND, OBJECT, Portal, response};

const INTERFACE: &str = "GlobalShortcuts";
const APP: &str = "org.example.Talk";

type Described = Vec<(String, HashMap<String, Variant>)>;

struct Shortcuts {
    portal: Portal,
    asked: std::cell::Cell<u32>,
    heard: Heard,
}

impl Shortcuts {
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

    fn create(&self, app_id: &str) -> String {
        let (handle, session) = (self.path("request"), self.path("session"));
        let answer = self.portal.call(
            INTERFACE,
            "CreateSession",
            (
                ObjectPath::try_from(handle).unwrap(),
                ObjectPath::try_from(session.clone()).unwrap(),
                app_id,
                VariantDict::new(None),
            )
                .to_variant(),
        );
        assert_eq!(response(&answer).0, 0);
        session
    }

    fn bind(
        &self,
        session: &str,
        shortcuts: &[(&str, &str, &str)],
        keys: Option<&[&str]>,
    ) -> (u32, Described) {
        let asked: Vec<(String, VariantDict)> = shortcuts
            .iter()
            .map(|(id, description, trigger)| {
                let details = VariantDict::new(None);
                details.insert("description", *description);
                if !trigger.is_empty() {
                    details.insert("preferred_trigger", *trigger);
                }
                ((*id).to_owned(), details)
            })
            .collect();
        let answer = self.portal.call(
            INTERFACE,
            "BindShortcuts",
            (
                ObjectPath::try_from(self.path("request")).unwrap(),
                ObjectPath::try_from(session).unwrap(),
                asked,
                "",
                VariantDict::new(None),
            )
                .to_variant(),
        );
        if let Some(keys) = keys {
            self.portal.answer("Shortcuts", keys);
        }
        let (code, results) = response(&answer);
        let described = results
            .get("shortcuts")
            .and_then(Variant::get::<Described>)
            .unwrap_or_default();
        (code, described)
    }

    fn close(&self, session: &str) {
        let closed = self.portal.call_at(session, "Session", "Close", None);
        closed
            .recv_timeout(meridian_testing::PATIENCE)
            .expect("an answer")
            .expect("closed");
    }

    fn kept(&self) -> Vec<String> {
        (self
            .portal
            .session
            .config()
            .get::<groups::Shortcuts>()
            .apps
            .into_iter())
        .map(|shortcut| shortcut.accelerator)
        .collect()
    }
}

fn triggers(described: &Described) -> Vec<(String, String)> {
    described
        .iter()
        .map(|(id, details)| {
            let trigger = details
                .get("trigger_description")
                .and_then(Variant::get::<String>)
                .unwrap_or_default();
            (id.clone(), trigger)
        })
        .collect()
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(id, trigger)| ((*id).to_owned(), (*trigger).to_owned()))
        .collect()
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
                    Some("org.freedesktop.impl.portal.GlobalShortcuts"),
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

    fn wait_used(&self, session: &str, id: &str, count: usize) -> Vec<String> {
        let mut used = Vec::new();
        wait_until("the shortcut used", || {
            while self.context.iteration(false) {}
            used = self
                .signals
                .borrow()
                .iter()
                .filter(|(_, parameters)| {
                    parameters
                        .get::<(ObjectPath, String, u64, HashMap<String, Variant>)>()
                        .is_some_and(|(path, used, ..)| path.as_str() == session && used == id)
                })
                .map(|(name, _)| name.clone())
                .collect();
            used.len() >= count
        });
        used
    }

    fn wait_changed(&self, session: &str) -> Described {
        let mut found = None;
        wait_until("the shortcuts changed", || {
            while self.context.iteration(false) {}
            found = self.signals.borrow().iter().find_map(|(name, parameters)| {
                let (path, described) = parameters.get::<(ObjectPath, Described)>()?;
                (name == "ShortcutsChanged" && path.as_str() == session).then_some(described)
            });
            found.is_some()
        });
        found.expect("found")
    }
}

#[test]
fn shortcuts_allowed_work_in_any_window() {
    let shortcuts = Shortcuts::start();
    let compositor = shortcuts.portal.session.compositor();
    let session = shortcuts.create(APP);
    let (code, described) = shortcuts.bind(
        &session,
        &[
            ("mute", "Mute", "CTRL+ALT+m"),
            ("menu", "Open the menu", ""),
        ],
        Some(&["Tab", "space"]),
    );
    assert_eq!(code, 0);
    assert_eq!(
        triggers(&described),
        pairs(&[("mute", "Ctrl+Alt+M"), ("menu", "")])
    );
    compositor.chord(&["Control_L", "Alt_L", "m"]);
    assert_eq!(
        shortcuts.heard.wait_used(&session, "mute", 2),
        ["Activated", "Deactivated"]
    );
}

#[test]
fn an_app_allowed_once_is_not_asked_again() {
    let shortcuts = Shortcuts::start();
    let first = shortcuts.create(APP);
    shortcuts.bind(
        &first,
        &[("mute", "Mute", "CTRL+ALT+m")],
        Some(&["Tab", "space"]),
    );
    shortcuts.close(&first);
    assert_eq!(shortcuts.kept(), ["<Control><Alt>m"]);

    let second = shortcuts.create(APP);
    let (code, described) = shortcuts.bind(&second, &[("mute", "Mute", "CTRL+ALT+k")], None);
    assert_eq!(code, 0);
    assert_eq!(triggers(&described), pairs(&[("mute", "Ctrl+Alt+M")]));
    assert_eq!(shortcuts.portal.dialogs("Shortcuts"), 0);
}

#[test]
fn shortcuts_not_allowed_are_neither_bound_nor_kept() {
    let shortcuts = Shortcuts::start();
    let compositor = shortcuts.portal.session.compositor();
    let session = shortcuts.create(APP);
    let (code, _) = shortcuts.bind(
        &session,
        &[("mute", "Mute", "CTRL+ALT+m")],
        Some(&["Escape"]),
    );
    assert_eq!(code, 1);
    assert!(shortcuts.kept().is_empty());
    compositor.chord(&["Control_L", "Alt_L", "m"]);
    compositor.settle();
    shortcuts.portal.version(INTERFACE);
    while shortcuts.heard.context.iteration(false) {}
    assert!(shortcuts.heard.signals.borrow().is_empty());
}

#[test]
fn a_shortcut_changed_in_settings_moves_to_its_new_keys() {
    let shortcuts = Shortcuts::start();
    let compositor = shortcuts.portal.session.compositor();
    let session = shortcuts.create(APP);
    shortcuts.bind(
        &session,
        &[("mute", "Mute", "CTRL+ALT+m")],
        Some(&["Tab", "space"]),
    );
    (shortcuts.portal.session.config())
        .update(|kept: &mut groups::Shortcuts| {
            kept.apps = vec![groups::AppShortcut {
                app_id: APP.to_owned(),
                id: "mute".to_owned(),
                description: "Mute".to_owned(),
                accelerator: "<Control><Alt>j".to_owned(),
            }];
        })
        .expect("the shortcuts written");
    let described = shortcuts.heard.wait_changed(&session);
    assert_eq!(triggers(&described), pairs(&[("mute", "Ctrl+Alt+J")]));
    compositor.chord(&["Control_L", "Alt_L", "j"]);
    assert_eq!(
        shortcuts.heard.wait_used(&session, "mute", 2),
        ["Activated", "Deactivated"]
    );
}

#[test]
fn a_shortcut_meridian_has_is_left_without_keys() {
    let shortcuts = Shortcuts::start();
    let session = shortcuts.create(APP);
    let (code, described) = shortcuts.bind(
        &session,
        &[("terminal", "Open a terminal", "LOGO+Return")],
        Some(&["Tab", "space"]),
    );
    assert_eq!(code, 0);
    assert_eq!(triggers(&described), pairs(&[("terminal", "")]));
}

#[test]
fn closing_a_session_cancels_in_flight_bind_without_persisting() {
    let shortcuts = Shortcuts::start();
    let session = shortcuts.create(APP);
    let details = VariantDict::new(None);
    details.insert("description", "Mute");
    details.insert("preferred_trigger", "CTRL+ALT+m");
    let asked = vec![("mute".to_owned(), details)];
    let answer = shortcuts.portal.call(
        INTERFACE,
        "BindShortcuts",
        (
            ObjectPath::try_from(shortcuts.path("request")).expect("request path"),
            ObjectPath::try_from(session.as_str()).expect("session path"),
            asked,
            "",
            VariantDict::new(None),
        )
            .to_variant(),
    );
    shortcuts
        .portal
        .session
        .compositor()
        .wait_window("Shortcuts");
    shortcuts.close(&session);
    let reply = answer
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("BindShortcuts finishes promptly when session closes")
        .expect("BindShortcuts returns a portal response");
    let code: u32 = reply.child_value(0).get().expect("response code");
    assert_ne!(code, 0, "closed session must not return Response::Success");
    wait_until("the Shortcuts dialog closed", || {
        shortcuts.portal.dialogs("Shortcuts") == 0
    });
    assert!(shortcuts.kept().is_empty());
}

#[test]
fn duplicate_shortcut_ids_are_deduplicated_on_bind() {
    let shortcuts = Shortcuts::start();
    let session = shortcuts.create(APP);
    let (code, described) = shortcuts.bind(
        &session,
        &[
            ("mute", "Mute", "CTRL+ALT+m"),
            ("mute", "Mute duplicate", "CTRL+ALT+k"),
        ],
        Some(&["Tab", "space"]),
    );
    assert_eq!(code, 0);
    assert_eq!(triggers(&described), pairs(&[("mute", "Ctrl+Alt+M")]));
    assert_eq!(shortcuts.kept(), ["<Control><Alt>m"]);
}

#[test]
fn disconnecting_caller_closes_global_shortcuts_session() {
    let mut shortcuts = Shortcuts::start();
    let session = shortcuts.create(APP);
    let (code, _) = shortcuts.bind(
        &session,
        &[("mute", "Mute", "CTRL+ALT+m")],
        Some(&["Tab", "space"]),
    );
    assert_eq!(code, 0);

    shortcuts.portal.reconnect_desktop();
    let list_missing = || {
        let answer = shortcuts.portal.call(
            INTERFACE,
            "ListShortcuts",
            (
                ObjectPath::try_from(shortcuts.path("request")).expect("request path"),
                ObjectPath::try_from(session.as_str()).expect("session path"),
            )
                .to_variant(),
        );
        answer
            .recv_timeout(meridian_testing::PATIENCE)
            .expect("ListShortcuts answer")
            .is_err()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !list_missing() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        list_missing(),
        "global shortcuts session stayed open after caller disconnected"
    );
}
