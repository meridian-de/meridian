//! Global shortcuts: an app's shortcuts working whatever window has the
//! keyboard, once the user allows them, and changed in Settings.

use crate::support;
use std::collections::HashMap;

use meridian_config::groups;
use meridian_testing::{value, wait_until};
use support::{BACKEND, OBJECT, Portal, Props, SignalLog, get, object_path, response};
use zbus::zvariant::OwnedObjectPath;

const INTERFACE: &str = "GlobalShortcuts";
const APP: &str = "org.example.Talk";

type Described = Vec<(String, Props)>;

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
                object_path(&handle),
                object_path(&session),
                app_id.to_owned(),
                Props::new(),
            ),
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
        let asked: Vec<(String, Props)> = shortcuts
            .iter()
            .map(|(id, description, trigger)| {
                let mut details = HashMap::from([("description".to_owned(), value(*description))]);
                if !trigger.is_empty() {
                    details.insert("preferred_trigger".to_owned(), value(*trigger));
                }
                ((*id).to_owned(), details)
            })
            .collect();
        let answer = self.portal.call(
            INTERFACE,
            "BindShortcuts",
            (
                object_path(&self.path("request")),
                object_path(session),
                asked,
                String::new(),
                Props::new(),
            ),
        );
        if let Some(keys) = keys {
            self.portal.answer("Shortcuts", keys);
        }
        let (code, results) = response(&answer);
        let described = results.get("shortcuts").and_then(get).unwrap_or_default();
        (code, described)
    }

    fn close(&self, session: &str) {
        let closed = self.portal.call_at(session, "Session", "Close", ());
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
                .and_then(get::<String>)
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
    signals: SignalLog,
}

impl Heard {
    fn listen(portal: &Portal) -> Self {
        let signals = SignalLog::subscribe(
            &portal.connection,
            Some(BACKEND),
            "org.freedesktop.impl.portal.GlobalShortcuts",
            None,
            Some(OBJECT),
        );
        portal.version(INTERFACE);
        Self { signals }
    }

    fn wait_used(&self, session: &str, id: &str, count: usize) -> Vec<String> {
        let mut used = Vec::new();
        wait_until("the shortcut used", || {
            used = self
                .signals
                .snapshot()
                .iter()
                .filter(|(_, message)| {
                    message
                        .body()
                        .deserialize::<(OwnedObjectPath, String, u64, Props)>()
                        .is_ok_and(|(path, used, ..)| path.as_str() == session && used == id)
                })
                .map(|(name, _)| name.clone())
                .collect();
            used.len() >= count
        });
        used
    }

    fn wait_changed(&self, session: &str) -> Described {
        self.signals.wait("the shortcuts changed", |name, message| {
            let (path, described) = message
                .body()
                .deserialize::<(OwnedObjectPath, Described)>()
                .ok()?;
            (name == "ShortcutsChanged" && path.as_str() == session).then_some(described)
        })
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
    assert_eq!(shortcuts.kept(), [""; 0]);
    compositor.chord(&["Control_L", "Alt_L", "m"]);
    compositor.settle();
    shortcuts.portal.version(INTERFACE);
    assert!(shortcuts.heard.signals.snapshot().is_empty());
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
    let details = HashMap::from([
        ("description".to_owned(), value("Mute")),
        ("preferred_trigger".to_owned(), value("CTRL+ALT+m")),
    ]);
    let asked = vec![("mute".to_owned(), details)];
    let answer = shortcuts.portal.call(
        INTERFACE,
        "BindShortcuts",
        (
            object_path(&shortcuts.path("request")),
            object_path(&session),
            asked,
            String::new(),
            Props::new(),
        ),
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
    let (code, _): (u32, Props) = reply.body().deserialize().expect("response code");
    assert_ne!(code, 0, "closed session must not return Response::Success");
    wait_until("the Shortcuts dialog closed", || {
        shortcuts.portal.dialogs("Shortcuts") == 0
    });
    assert_eq!(shortcuts.kept(), [""; 0]);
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
                object_path(&shortcuts.path("request")),
                object_path(&session),
            ),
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
