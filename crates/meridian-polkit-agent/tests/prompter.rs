//! The system prompter, asked by clients of the test's own as the keyring
//! and pinentry ask it, and answered at the keyboard. There is no system
//! bus here, so polkit's side gives up and the prompter goes on alone.

use std::{
    io::{BufRead, BufReader, Write},
    process::Stdio,
    thread,
    time::Duration,
};

use glib::prelude::*;
use meridian_testing::{Client, Session, wait_until};

use crate::support::{Asker, PROMPTER};

const NAMESPACE: &str = "authentication";

struct Setup {
    session: Session,
    _agent: Client,
}

impl Setup {
    fn start() -> Self {
        let session = Session::builder().start();
        let agent = session.client(session.command(env!("CARGO_BIN_EXE_meridian-polkit-agent")));
        let connection = session.session_bus().connect();
        wait_until("the prompter on the bus", || {
            session.session_bus().has_owner(&connection, PROMPTER)
        });
        Self {
            session,
            _agent: agent,
        }
    }

    fn asker(&self, name: &str) -> Asker {
        Asker::start(self.session.session_bus().address(), name)
    }

    fn cards(&self) -> usize {
        self.session
            .compositor()
            .layers()
            .iter()
            .filter(|layer| layer.namespace == NAMESPACE)
            .count()
    }

    fn wait_card(&self) {
        let compositor = self.session.compositor();
        compositor.settle();
        wait_until("a card", || {
            compositor
                .layers()
                .iter()
                .any(|layer| layer.namespace == NAMESPACE && layer.keyboard == "exclusive")
        });
        compositor.settle();
    }
}

fn message(text: &str) -> (&'static str, glib::Variant) {
    ("message", text.to_variant())
}

#[test]
fn a_typed_password_crosses_the_bus_encrypted() {
    let setup = Setup::start();
    let mut asker = setup.asker("org.example.Asker");
    asker.begin();
    asker.wait_ready();
    asker.perform("password", &[message("Unlock the Keyring")]);
    setup.wait_card();
    setup.session.compositor().type_text("hunter2");
    setup.session.compositor().tap("Return");
    let answer = asker.wait_answer();
    assert_eq!(answer.reply, "yes");
    assert_eq!(&*answer.password.unwrap(), b"hunter2");
    assert!(!answer.text.contains("hunter2"), "{}", answer.text);
}

#[test]
fn escape_answers_no_and_the_card_waits_for_the_client() {
    let setup = Setup::start();
    let mut asker = setup.asker("org.example.Asker");
    asker.begin();
    asker.wait_ready();
    asker.perform("password", &[message("Unlock")]);
    setup.wait_card();
    setup.session.compositor().tap("Escape");
    let answer = asker.wait_answer();
    assert_eq!(answer.reply, "no");
    assert!(answer.password.is_none());
    assert_eq!(setup.cards(), 1);
    asker.stop();
    wait_until("the card gone", || setup.cards() == 0);
    wait_until("the client told", || {
        !asker.service.calls_to("PromptDone").is_empty()
    });
}

#[test]
fn escape_on_a_card_waiting_for_its_client_takes_it_down() {
    let setup = Setup::start();
    let mut asker = setup.asker("org.example.Asker");
    asker.begin();
    asker.wait_ready();
    asker.perform("password", &[message("Unlock")]);
    setup.wait_card();
    setup.session.compositor().type_text("hunter2");
    setup.session.compositor().tap("Return");
    asker.wait_answer();
    setup.session.compositor().tap("Escape");
    wait_until("the card gone", || setup.cards() == 0);
    wait_until("the client told", || {
        !asker.service.calls_to("PromptDone").is_empty()
    });
}

#[test]
fn a_wrong_password_is_asked_again_on_the_same_card() {
    let setup = Setup::start();
    let mut asker = setup.asker("org.example.Asker");
    asker.begin();
    asker.wait_ready();
    asker.perform("password", &[message("Unlock")]);
    setup.wait_card();
    setup.session.compositor().type_text("wrong");
    setup.session.compositor().tap("Return");
    assert_eq!(&*asker.wait_answer().password.unwrap(), b"wrong");
    asker.perform("password", &[("warning", "Not that one".to_variant())]);
    setup.wait_card();
    assert_eq!(setup.cards(), 1);
    setup.session.compositor().type_text("right");
    setup.session.compositor().tap("Return");
    assert_eq!(&*asker.wait_answer().password.unwrap(), b"right");
}

#[test]
fn a_new_password_is_typed_twice_alike() {
    let setup = Setup::start();
    let mut asker = setup.asker("org.example.Asker");
    asker.begin();
    asker.wait_ready();
    asker.perform(
        "password",
        &[message("New"), ("password-new", true.to_variant())],
    );
    setup.wait_card();
    let compositor = setup.session.compositor();
    compositor.type_text("one");
    compositor.tap("Return");
    compositor.type_text("two");
    compositor.tap("Return");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(asker.readies(), 1, "answered with the passwords apart");
    compositor.chord(&["Control_L", "a"]);
    compositor.type_text("one");
    compositor.tap("Return");
    assert_eq!(&*asker.wait_answer().password.unwrap(), b"one");
}

#[test]
fn a_confirm_prompt_answers_without_a_password() {
    let setup = Setup::start();
    let mut asker = setup.asker("org.example.Asker");
    asker.begin();
    asker.wait_ready();
    asker.perform(
        "confirm",
        &[
            message("Use this key?"),
            ("choice-label", "Always".to_variant()),
            ("choice-chosen", true.to_variant()),
        ],
    );
    setup.wait_card();
    setup.session.compositor().tap("Return");
    let answer = asker.wait_answer();
    assert_eq!(answer.reply, "yes");
    assert!(answer.password.is_none());
    assert_eq!(
        answer
            .properties
            .get("choice-chosen")
            .and_then(glib::Variant::get::<bool>),
        Some(true)
    );
}

#[test]
fn a_client_that_leaves_takes_its_card_along() {
    let setup = Setup::start();
    let mut asker = setup.asker("org.example.Asker");
    asker.begin();
    asker.wait_ready();
    asker.perform("password", &[message("Unlock")]);
    setup.wait_card();
    asker
        .service
        .connection()
        .close_sync(gio::Cancellable::NONE)
        .expect("the client's connection closed");
    wait_until("the card gone", || setup.cards() == 0);
}

#[test]
fn clients_wait_their_turn() {
    let setup = Setup::start();
    let mut first = setup.asker("org.example.First");
    let mut second = setup.asker("org.example.Second");
    first.begin();
    first.wait_ready();
    second.begin();
    first.perform("password", &[message("First")]);
    setup.wait_card();
    thread::sleep(Duration::from_millis(500));
    assert_eq!(second.readies(), 0);
    first.stop();
    second.wait_ready();
}

#[test]
fn a_client_that_turns_its_turn_down_lets_the_next_have_it() {
    let setup = Setup::start();
    let refusing = Asker::refusing(setup.session.session_bus().address(), "org.example.Broken");
    let mut second = setup.asker("org.example.Second");
    refusing.begin();
    wait_until("the first told it is ready", || refusing.readies() == 1);
    second.begin();
    second.wait_ready();
}

#[test]
fn pinentry_asks_through_it() {
    let setup = Setup::start();
    let mut command = setup.session.command("pinentry-gnome3");
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut pinentry = command.spawn().unwrap();
    let mut input = pinentry.stdin.take().unwrap();
    let mut output = BufReader::new(pinentry.stdout.take().unwrap());
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert!(line.starts_with("OK"), "{line}");
    writeln!(input, "SETDESC A key wants its passphrase").unwrap();
    output.read_line(&mut line).unwrap();
    writeln!(input, "GETPIN").unwrap();
    setup.wait_card();
    setup.session.compositor().type_text("1234");
    setup.session.compositor().tap("Return");
    let mut heard = Vec::new();
    for _ in 0..2 {
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        heard.push(line);
    }
    assert!(
        heard.iter().any(|line| line.trim() == "D 1234"),
        "{heard:?}"
    );
    let _ = pinentry.kill();
    let _ = pinentry.wait();
}

#[test]
fn an_idle_caller_times_out_and_yields_to_the_next_client() {
    let setup = Setup::start();
    let mut idle = setup.asker("org.example.Idle");
    let mut second = setup.asker("org.example.Second");
    idle.begin();
    idle.wait_ready();
    second.begin();
    second.wait_ready();
    wait_until("the idle client told it is done", || {
        !idle.service.calls_to("PromptDone").is_empty()
    });
}

#[test]
fn an_unknown_method_returns_unknown_method_without_stopping_prompt() {
    let setup = Setup::start();
    let mut asker = setup.asker("org.example.Asker");
    asker.begin();
    asker.wait_ready();
    let callback =
        glib::variant::ObjectPath::try_from(crate::support::CALLBACK_PATH).expect("callback path");
    let error = asker
        .service
        .connection()
        .call_sync(
            Some(PROMPTER),
            "/org/gnome/keyring/Prompter",
            "org.gnome.keyring.internal.Prompter",
            "UnknownAction",
            Some(&(callback,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect_err("unknown method must be refused");
    assert_eq!(
        gio::DBusError::remote_error(&error).as_deref(),
        Some("org.freedesktop.DBus.Error.UnknownMethod"),
        "{error}"
    );
    assert!(asker.service.calls_to("PromptDone").is_empty());
    asker.perform("password", &[message("Still active")]);
    setup.wait_card();
    asker.stop();
}
