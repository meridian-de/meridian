//! The daemon's prompts, answered by a system prompter that stands in for
//! the user: unlocking, the first login keyring, a password changed
//! elsewhere, starting over and changing a password.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

mod support;

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, OnceLock},
    thread,
};

use gio::{DBusCallFlags, DBusConnection, prelude::*};
use glib::Variant;
use meridian_keyring::{control, exchange::Exchange};
use meridian_testing::{Service, wait_until};

use crate::support::*;

const PROMPTER: &str = r#"<node><interface name="org.gnome.keyring.internal.Prompter">
  <method name="BeginPrompting"><arg type="o" direction="in"/></method>
  <method name="PerformPrompt">
    <arg type="o" direction="in"/><arg type="s" direction="in"/>
    <arg type="a{sv}" direction="in"/><arg type="s" direction="in"/>
  </method>
  <method name="StopPrompting"><arg type="o" direction="in"/></method>
</interface></node>"#;
const CALLBACK: &str = "org.gnome.keyring.internal.Prompter.Callback";

type Prompted = HashMap<String, Variant>;

struct User {
    service: Service,
    asked: Arc<Mutex<Vec<Prompted>>>,
}

impl User {
    fn answering(home: &Home, script: &[(&str, Option<&str>)]) -> Self {
        let script: VecDeque<(String, Option<String>)> = script
            .iter()
            .map(|(reply, password)| ((*reply).to_owned(), password.map(str::to_owned)))
            .collect();
        let script = Mutex::new(script);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&asked);
        let connection: Arc<OnceLock<DBusConnection>> = Arc::default();
        let calling = Arc::clone(&connection);
        let exchanges: Mutex<HashMap<String, Exchange>> = Mutex::default();
        let service = Service::builder("org.gnome.keyring.SystemPrompter")
            .object("/org/gnome/keyring/Prompter", PROMPTER, move |call| {
                let sender = call.sender.clone().unwrap();
                let path: String = call.parameters.child_value(0).str().unwrap().to_owned();
                let key = format!("{sender}{path}");
                let mut exchanges = exchanges.lock().unwrap();
                let reply = match call.method.as_str() {
                    "BeginPrompting" => {
                        let exchange = exchanges.entry(key).or_default();
                        Some((String::new(), exchange.begin()))
                    }
                    "PerformPrompt" => {
                        let properties: Prompted = call.parameters.child_value(2).get().unwrap();
                        heard.lock().unwrap().push(properties);
                        let exchange = exchanges.get_mut(&key).unwrap();
                        let text: String = call.parameters.child_value(3).get().unwrap();
                        exchange.receive(&text).unwrap();
                        let (reply, password) = script
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or(("no".to_owned(), None));
                        let text = exchange
                            .send(password.as_deref().map(str::as_bytes))
                            .unwrap();
                        Some((reply, text))
                    }
                    _ => None,
                };
                // "wait" is a user who never answers.
                if reply.as_ref().is_some_and(|(reply, _)| reply == "wait") {
                    return Ok(None);
                }
                let calling = Arc::clone(&calling);
                thread::spawn(move || {
                    wait_until("the prompter's connection", || calling.get().is_some());
                    let connection = calling.get().unwrap();
                    let (method, arguments) = match &reply {
                        Some((reply, text)) => (
                            "PromptReady",
                            Some(Variant::tuple_from_iter([
                                reply.to_variant(),
                                glib::VariantDict::new(None).end(),
                                text.to_variant(),
                            ])),
                        ),
                        None => ("PromptDone", None),
                    };
                    let _ = connection.call_sync(
                        Some(&sender),
                        &path,
                        CALLBACK,
                        method,
                        arguments.as_ref(),
                        None,
                        DBusCallFlags::NONE,
                        -1,
                        gio::Cancellable::NONE,
                    );
                });
                Ok(None)
            })
            .start(home.bus.address());
        let _ = connection.set(service.connection().clone());
        Self { service, asked }
    }

    fn asked(&self) -> Vec<Prompted> {
        self.asked.lock().unwrap().clone()
    }

    fn text(&self, prompt: usize, name: &str) -> String {
        self.asked()[prompt]
            .get(name)
            .and_then(|value| value.str().map(str::to_owned))
            .unwrap_or_default()
    }
}

/// A home whose login keyring holds one secret, its daemon restarted so
/// that it is locked.
fn locked_home(password: &str) -> Home {
    let mut home = Home::new();
    assert_eq!(home.login(password), control::DONE);
    home.secret_tool(&["store", "--label=Mail", "user", "me"], "hunter2");
    home.restart();
    home
}

fn lookup(home: &Home) -> std::process::Output {
    home.command("secret-tool")
        .args(["lookup", "user", "me"])
        .output()
        .unwrap()
}

#[test]
fn an_app_waits_for_the_user_to_unlock() {
    let home = locked_home("correct horse");
    let user = User::answering(&home, &[("yes", Some("correct horse"))]);
    let output = lookup(&home);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hunter2");
    assert_eq!(user.asked().len(), 1);
    assert!(
        user.text(0, "message").contains("Login Keyring"),
        "{:?}",
        user.asked()
    );
    assert_eq!(user.text(0, "meridian-other-label"), "");
    assert_eq!(user.service.calls_to("StopPrompting").len(), 1);
}

#[test]
fn a_wrong_password_is_asked_again_with_a_warning() {
    let home = locked_home("correct horse");
    let user = User::answering(
        &home,
        &[("yes", Some("wrong")), ("yes", Some("correct horse"))],
    );
    let output = lookup(&home);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hunter2");
    assert_eq!(user.asked().len(), 2);
    assert_eq!(user.text(0, "warning"), "");
    assert!(!user.text(1, "warning").is_empty());
}

#[test]
fn giving_up_leaves_it_locked() {
    let home = locked_home("correct horse");
    let user = User::answering(&home, &[("no", None)]);
    let output = lookup(&home);
    assert!(output.stdout.is_empty());
    assert_eq!(user.asked().len(), 1);
    let connection = home.bus.connect();
    assert_eq!(
        property(&connection, LOGIN, COLLECTION, "Locked").get(),
        Some(true)
    );
}

#[test]
fn without_a_prompter_the_prompt_is_dismissed() {
    let home = locked_home("correct horse");
    let output = lookup(&home);
    assert!(output.stdout.is_empty());
}

#[test]
fn the_first_app_has_the_login_keyring_made_with_a_chosen_password() {
    let mut home = Home::new();
    let user = User::answering(&home, &[("yes", Some("chosen"))]);
    home.secret_tool(&["store", "--label=Mail", "user", "me"], "hunter2");
    assert_eq!(user.asked().len(), 1);
    assert!(user.asked()[0]["password-new"].get::<bool>().unwrap());
    assert!(home.keyrings().join("login.keyring").exists());
    home.restart();
    assert_eq!(home.login("chosen"), control::DONE);
    assert_eq!(home.secret_tool(&["lookup", "user", "me"], ""), "hunter2");
}

#[test]
fn an_empty_password_is_refused() {
    let home = Home::new();
    let user = User::answering(&home, &[("yes", Some("")), ("yes", Some("chosen"))]);
    home.secret_tool(&["store", "--label=Mail", "user", "me"], "hunter2");
    assert_eq!(user.asked().len(), 2);
    assert!(!user.text(1, "warning").is_empty());
}

#[test]
fn a_login_password_changed_elsewhere_is_asked_for_once() {
    let mut home = locked_home("old");
    assert_eq!(home.login("new"), control::WRONG_PASSWORD);
    let user = User::answering(&home, &[("yes", Some("old"))]);
    let output = lookup(&home);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hunter2");
    assert_eq!(user.text(0, "meridian-other-label"), "Start Over");
    assert!(
        user.text(0, "description").contains("previous"),
        "{:?}",
        user.asked()
    );
    home.restart();
    assert_eq!(home.login("new"), control::DONE);
    assert_eq!(home.secret_tool(&["lookup", "user", "me"], ""), "hunter2");
}

#[test]
fn a_password_the_lock_screen_hands_over_is_not_kept() {
    let home = locked_home("old");
    assert_eq!(
        home.control(control::UNLOCK, &[b"new"]),
        control::WRONG_PASSWORD
    );
    let user = User::answering(&home, &[("yes", Some("old"))]);
    let output = lookup(&home);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hunter2");
    assert_eq!(user.text(0, "meridian-other-label"), "");
}

#[test]
fn starting_over_keeps_the_old_keyring_aside() {
    let mut home = locked_home("old");
    assert_eq!(home.login("new"), control::WRONG_PASSWORD);
    let before = std::fs::read(home.keyrings().join("login.keyring")).unwrap();
    let _user = User::answering(&home, &[("other", None)]);
    let output = lookup(&home);
    assert!(output.stdout.is_empty());
    let aside: Vec<_> = std::fs::read_dir(home.keyrings())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("login.keyring.old-"))
        .collect();
    assert_eq!(aside.len(), 1, "{aside:?}");
    assert_eq!(
        std::fs::read(home.keyrings().join(&aside[0])).unwrap(),
        before
    );
    home.restart();
    assert_eq!(home.login("new"), control::DONE);
}

#[test]
fn change_lock_wraps_the_keyring_under_the_new_password() {
    let mut home = Home::new();
    assert_eq!(home.login("old"), control::DONE);
    let user = User::answering(&home, &[("yes", Some("old")), ("yes", Some("new"))]);
    let connection = home.bus.connect();
    let reply = call(
        &connection,
        ROOT,
        SERVICE,
        "ChangeLock",
        Some(&(object(LOGIN),).to_variant()),
    )
    .unwrap();
    let prompt = reply.child_value(0).str().unwrap().to_owned();
    call(
        &connection,
        &prompt,
        "org.freedesktop.Secret.Prompt",
        "Prompt",
        Some(&("",).to_variant()),
    )
    .unwrap();
    wait_until("both passwords asked", || {
        user.service.calls_to("StopPrompting").len() == 1
    });
    assert!(user.asked()[1]["password-new"].get::<bool>().unwrap());
    home.restart();
    assert_eq!(home.login("old"), control::WRONG_PASSWORD);
    assert_eq!(home.login("new"), control::DONE);
}

#[test]
fn a_dismissed_prompt_takes_the_card_down() {
    let home = locked_home("correct horse");
    let user = User::answering(&home, &[("wait", None)]);
    let connection = home.bus.connect();
    let reply = call(
        &connection,
        ROOT,
        SERVICE,
        "Unlock",
        Some(&(vec![object(LOGIN)],).to_variant()),
    )
    .unwrap();
    let prompt = reply.child_value(1).str().unwrap().to_owned();
    let prompting = "org.freedesktop.Secret.Prompt";
    call(
        &connection,
        &prompt,
        prompting,
        "Prompt",
        Some(&("",).to_variant()),
    )
    .unwrap();
    wait_until("the user asked", || user.asked().len() == 1);
    call(&connection, &prompt, prompting, "Dismiss", None).unwrap();
    wait_until("the card taken down", || {
        user.service.calls_to("StopPrompting").len() == 1
    });
    assert_eq!(
        property(&connection, LOGIN, COLLECTION, "Locked").get(),
        Some(true)
    );
}
