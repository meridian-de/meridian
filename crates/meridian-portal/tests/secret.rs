//! The Secret portal: each app's secret, kept in a Secret Service that
//! stands in for the keyring, and written to the descriptor the app
//! passed.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{
    collections::HashMap,
    io::Read,
    sync::{Arc, Mutex},
};

use gio::{DBusCallFlags, prelude::*};
use glib::{Variant, variant::ObjectPath};
use meridian_testing::Service;
use support::{BACKEND, OBJECT, Portal};

const SERVICE: &str = r#"<node><interface name="org.freedesktop.Secret.Service">
  <method name="OpenSession">
    <arg type="s" direction="in"/><arg type="v" direction="in"/>
    <arg type="v" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="ReadAlias">
    <arg type="s" direction="in"/><arg type="o" direction="out"/>
  </method>
  <method name="Unlock">
    <arg type="ao" direction="in"/>
    <arg type="ao" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="GetSecrets">
    <arg type="ao" direction="in"/><arg type="o" direction="in"/>
    <arg type="a{o(oayays)}" direction="out"/>
  </method>
</interface></node>"#;
const COLLECTION: &str = r#"<node><interface name="org.freedesktop.Secret.Collection">
  <method name="SearchItems">
    <arg type="a{ss}" direction="in"/><arg type="ao" direction="out"/>
  </method>
  <method name="CreateItem">
    <arg type="a{sv}" direction="in"/><arg type="(oayays)" direction="in"/>
    <arg type="b" direction="in"/>
    <arg type="o" direction="out"/><arg type="o" direction="out"/>
  </method>
</interface></node>"#;
const SESSION: &str = r#"<node><interface name="org.freedesktop.Secret.Session">
  <method name="Close"/>
</interface></node>"#;
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const OPENED: &str = "/org/freedesktop/secrets/session/s1";

type Items = Arc<Mutex<Vec<(HashMap<String, String>, Vec<u8>)>>>;

fn path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path).unwrap()
}

fn item_path(number: usize) -> String {
    format!("{LOGIN}/{number}")
}

fn keyring(portal: &Portal) -> (Service, Items) {
    let items: Items = Arc::default();
    let (searched, created, read) = (Arc::clone(&items), Arc::clone(&items), Arc::clone(&items));
    let service = Service::builder("org.freedesktop.secrets")
        .object("/org/freedesktop/secrets", SERVICE, move |call| {
            Ok(Some(match call.method.as_str() {
                "OpenSession" => ("".to_variant(), path(OPENED)).to_variant(),
                "ReadAlias" => (path(LOGIN),).to_variant(),
                "Unlock" => (vec![path(LOGIN)], path("/")).to_variant(),
                "GetSecrets" => {
                    let (wanted, _): (Vec<ObjectPath>, ObjectPath) = call.parameters.get().unwrap();
                    let items = read.lock().unwrap();
                    let secrets: HashMap<ObjectPath, (ObjectPath, Vec<u8>, Vec<u8>, String)> =
                        wanted
                            .into_iter()
                            .filter_map(|wanted| {
                                let (_, secret) = (0..items.len())
                                    .find(|&number| item_path(number) == wanted.as_str())
                                    .map(|number| &items[number])?;
                                Some((
                                    wanted,
                                    (path(OPENED), Vec::new(), secret.clone(), String::new()),
                                ))
                            })
                            .collect();
                    (secrets,).to_variant()
                }
                _ => return Ok(None),
            }))
        })
        .object(LOGIN, COLLECTION, move |call| {
            Ok(Some(match call.method.as_str() {
                "SearchItems" => {
                    let (wanted,): (HashMap<String, String>,) = call.parameters.get().unwrap();
                    let found: Vec<ObjectPath> = searched
                        .lock()
                        .unwrap()
                        .iter()
                        .enumerate()
                        .filter(|(_, (attributes, _))| {
                            wanted
                                .iter()
                                .all(|(name, value)| attributes.get(name) == Some(value))
                        })
                        .map(|(number, _)| path(&item_path(number)))
                        .collect();
                    (found,).to_variant()
                }
                "CreateItem" => {
                    let properties: HashMap<String, Variant> =
                        call.parameters.child_value(0).get().unwrap();
                    let attributes: HashMap<String, String> =
                        properties["org.freedesktop.Secret.Item.Attributes"]
                            .get()
                            .unwrap();
                    let (_, _, secret, _): (ObjectPath, Vec<u8>, Vec<u8>, String) =
                        call.parameters.child_value(1).get().unwrap();
                    let mut items = created.lock().unwrap();
                    items.push((attributes, secret));
                    (path(&item_path(items.len() - 1)), path("/")).to_variant()
                }
                _ => return Ok(None),
            }))
        })
        .object(OPENED, SESSION, |_| Ok(None))
        .start(portal.session.session_bus().address());
    (service, items)
}

fn retrieve(portal: &Portal, app_id: &str) -> (u32, Vec<u8>) {
    retrieve_on(&portal.connection, "t1", app_id)
}

fn retrieve_on(connection: &gio::DBusConnection, token: &str, app_id: &str) -> (u32, Vec<u8>) {
    let (read, write) = rustix::pipe::pipe().unwrap();
    let fds = gio::UnixFDList::from_array([write]);
    let reply = connection.call_with_unix_fd_list_sync(
        Some(BACKEND),
        OBJECT,
        "org.freedesktop.impl.portal.Secret",
        "RetrieveSecret",
        Some(
            &(
                path(&format!(
                    "/org/freedesktop/portal/desktop/request/1_1/{token}"
                )),
                app_id,
                glib::variant::Handle(0),
                HashMap::<String, Variant>::new(),
            )
                .to_variant(),
        ),
        None,
        DBusCallFlags::NONE,
        i32::MAX,
        Some(&fds),
        gio::Cancellable::NONE,
    );
    drop(fds);
    let (reply, _) = reply.unwrap();
    let (response, _): (u32, HashMap<String, Variant>) = reply.get().unwrap();
    let mut secret = Vec::new();
    std::fs::File::from(read).read_to_end(&mut secret).unwrap();
    (response, secret)
}

#[test]
fn an_app_keeps_the_secret_it_was_given() {
    let portal = Portal::start();
    let (_service, items) = keyring(&portal);
    let (response, first) = retrieve(&portal, "org.example.App");
    assert_eq!(response, 0);
    assert_eq!(first.len(), 64);
    let (response, again) = retrieve(&portal, "org.example.App");
    assert_eq!(response, 0);
    assert_eq!(again, first);
    let items = items.lock().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].0["app_id"], "org.example.App");
    assert_eq!(
        items[0].0["xdg:schema"],
        "org.freedesktop.impl.portal.Secret"
    );
}

#[test]
fn an_app_asking_twice_at_once_is_given_one_secret() {
    let portal = Portal::start();
    let (_service, items) = keyring(&portal);
    let (one, other) = std::thread::scope(|scope| {
        let ask = |token: &'static str| {
            let connection = portal.connection.clone();
            scope.spawn(move || retrieve_on(&connection, token, "org.example.App"))
        };
        let (one, other) = (ask("t1"), ask("t2"));
        (one.join().unwrap(), other.join().unwrap())
    });
    assert_eq!((one.0, other.0), (0, 0));
    assert_eq!(one.1, other.1);
    assert_eq!(items.lock().unwrap().len(), 1);
}

#[test]
fn each_app_has_a_secret_of_its_own() {
    let portal = Portal::start();
    let (_service, _) = keyring(&portal);
    let (_, one) = retrieve(&portal, "org.example.One");
    let (_, other) = retrieve(&portal, "org.example.Other");
    assert_eq!(other.len(), 64);
    assert_ne!(one, other);
}

#[test]
fn no_app_no_secret() {
    let portal = Portal::start();
    let (_service, items) = keyring(&portal);
    let (response, secret) = retrieve(&portal, "");
    assert_eq!(response, 2);
    assert!(secret.is_empty());
    assert!(items.lock().unwrap().is_empty());
}

#[test]
fn without_a_keyring_the_app_has_none() {
    let portal = Portal::start();
    let (response, secret) = retrieve(&portal, "org.example.App");
    assert_eq!(response, 2);
    assert!(secret.is_empty());
}

#[test]
fn it_says_which_version_it_implements() {
    let portal = Portal::start();
    assert_eq!(portal.version("Secret"), 1);
}

const PROMPT_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Prompt">
  <method name="Prompt"><arg type="s" direction="in"/></method>
  <method name="Dismiss"/>
</interface></node>"#;
const PROMPT_PATH: &str = "/org/freedesktop/secrets/prompt/p1";

#[derive(Default)]
struct LeakCounts {
    open_sessions: usize,
    closed_sessions: usize,
    open_prompts: usize,
    dismissed_prompts: usize,
}

fn locked_service_call(
    method: &str,
    counts: &Mutex<LeakCounts>,
) -> Result<Option<Variant>, (String, String)> {
    Ok(Some(match method {
        "OpenSession" => {
            counts.lock().expect("counts lock").open_sessions += 1;
            ("".to_variant(), path(OPENED)).to_variant()
        }
        "ReadAlias" => (path(LOGIN),).to_variant(),
        "Unlock" => {
            let mut state = counts.lock().expect("counts lock");
            if state.open_prompts >= 16 {
                return Err((
                    "org.freedesktop.DBus.Error.LimitsExceeded".to_owned(),
                    "too many open prompts".to_owned(),
                ));
            }
            state.open_prompts += 1;
            (Vec::<ObjectPath>::new(), path(PROMPT_PATH)).to_variant()
        }
        _ => return Ok(None),
    }))
}

fn locked_keyring(
    portal: &Portal,
) -> (
    Service,
    Arc<Mutex<LeakCounts>>,
    std::sync::mpsc::Receiver<()>,
) {
    let counts: Arc<Mutex<LeakCounts>> = Arc::default();
    let (service_counts, session_counts, prompt_counts) = (
        Arc::clone(&counts),
        Arc::clone(&counts),
        Arc::clone(&counts),
    );
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let service = Service::builder("org.freedesktop.secrets")
        .object("/org/freedesktop/secrets", SERVICE, move |call| {
            locked_service_call(call.method.as_str(), &service_counts)
        })
        .object(OPENED, SESSION, move |call| {
            if call.method == "Close" {
                let mut state = session_counts.lock().expect("counts lock");
                state.open_sessions = state.open_sessions.saturating_sub(1);
                state.closed_sessions += 1;
            }
            Ok(None)
        })
        .object(PROMPT_PATH, PROMPT_XML, move |call| {
            match call.method.as_str() {
                "Prompt" => {
                    let _ = started_tx.send(());
                }
                "Dismiss" => {
                    let mut state = prompt_counts.lock().expect("counts lock");
                    state.open_prompts = state.open_prompts.saturating_sub(1);
                    state.dismissed_prompts += 1;
                }
                _ => {}
            }
            Ok(None)
        })
        .start(portal.session.session_bus().address());
    (service, counts, started_rx)
}

#[test]
fn canceling_a_locked_secret_request_dismisses_prompt_and_closes_session() {
    const ROUNDS: usize = 18;
    let portal = Portal::start();
    let (_service, counts, prompt_started) = locked_keyring(&portal);

    for round in 0..ROUNDS {
        let token = format!("cancel_{round}");
        let handle = format!("/org/freedesktop/portal/desktop/request/1_1/{token}");
        let connection = portal.connection.clone();
        let worker =
            std::thread::spawn(move || retrieve_on(&connection, &token, "org.example.App"));

        prompt_started
            .recv_timeout(meridian_testing::PATIENCE)
            .expect("prompt started");
        portal
            .call_at(&handle, "Request", "Close", None)
            .recv_timeout(meridian_testing::PATIENCE)
            .expect("Close answered")
            .expect("Close succeeds");

        let (response, secret) = worker.join().expect("RetrieveSecret finishes");
        assert_eq!(response, 1, "round {round} must report Cancelled");
        assert!(secret.is_empty());
    }

    let state = counts.lock().expect("counts lock");
    assert_eq!(state.open_prompts, 0, "canceled prompts leaked");
    assert_eq!(state.dismissed_prompts, ROUNDS);
    assert_eq!(state.open_sessions, 0, "canceled sessions leaked");
    assert_eq!(state.closed_sessions, ROUNDS);
}
