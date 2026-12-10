//! The system prompter, asked by clients of the test's own as the keyring
//! and pinentry ask it, and answered at the keyboard. There is no system
//! bus here, so polkit's side gives up and the prompter goes on alone.

use std::{
    io::{BufRead, BufReader, Write},
    process::Stdio,
    thread,
    time::Duration,
};

use meridian_testing::{Client, Session, value, wait_until};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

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

fn message(text: &str) -> (&'static str, OwnedValue) {
    ("message", value(text))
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
    asker.perform("password", &[("warning", value("Not that one"))]);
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
    asker.perform("password", &[message("New"), ("password-new", value(true))]);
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
            ("choice-label", value("Always")),
            ("choice-chosen", value(true)),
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
            .and_then(|chosen| bool::try_from(chosen).ok()),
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
        .clone()
        .close()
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
    let callback = OwnedObjectPath::try_from(crate::support::CALLBACK_PATH).expect("callback path");
    let error = asker
        .service
        .connection()
        .call_method(
            Some(PROMPTER),
            "/org/gnome/keyring/Prompter",
            Some("org.gnome.keyring.internal.Prompter"),
            "UnknownAction",
            &(callback,),
        )
        .expect_err("unknown method must be refused");
    let remote = match &error {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str()),
        _ => None,
    };
    assert_eq!(
        remote,
        Some("org.freedesktop.DBus.Error.UnknownMethod"),
        "{error}"
    );
    assert!(asker.service.calls_to("PromptDone").is_empty());
    asker.perform("password", &[message("Still active")]);
    setup.wait_card();
    asker.stop();
}

fn call_prompter(
    connection: &zbus::blocking::Connection,
    method: &str,
    path: &str,
) -> zbus::Result<()> {
    let callback = OwnedObjectPath::try_from(path).expect("callback path");
    connection
        .call_method(
            Some(PROMPTER),
            "/org/gnome/keyring/Prompter",
            Some("org.gnome.keyring.internal.Prompter"),
            method,
            &(callback,),
        )
        .map(|_| ())
}

#[test]
fn sandboxed_caller_is_refused_on_prompter() {
    let setup = Setup::start();
    let bus_address = setup.session.session_bus().address();
    let info = setup.session.directory().join("sandbox-flatpak-info");
    std::fs::write(&info, "[Application]\nname=org.example.Sandboxed\n")
        .expect("flatpak-info writes");
    let socket_dir = bus_address
        .strip_prefix("unix:path=")
        .and_then(|rest| rest.split(',').next())
        .map(std::path::Path::new)
        .and_then(std::path::Path::parent)
        .expect("bus socket directory");
    let script = r"
import sys, gi
gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
dest = 'org.gnome.keyring.SystemPrompter'
path = '/org/gnome/keyring/Prompter'
iface = 'org.gnome.keyring.internal.Prompter'
callback = '/org/example/sandboxed'

def expect_denied(method, params):
    try:
        bus.call_sync(dest, path, iface, method, params, None, Gio.DBusCallFlags.NONE, 5000, None)
        sys.exit(f'{method} unexpectedly succeeded')
    except GLib.Error as err:
        assert 'AccessDenied' in err.message, f'{method}: {err.message}'

expect_denied('BeginPrompting', GLib.Variant('(o)', (callback,)))
expect_denied('PerformPrompt', GLib.Variant('(osa{sv}s)', (callback, 'password', {}, '')))
expect_denied('StopPrompting', GLib.Variant('(o)', (callback,)))
";
    let output = std::process::Command::new("bwrap")
        .args(["--die-with-parent"])
        .args(["--ro-bind", "/usr", "/usr"])
        .args(["--symlink", "usr/lib64", "/lib64"])
        .args(["--symlink", "usr/lib", "/lib"])
        .args(["--symlink", "usr/bin", "/bin"])
        .args(["--proc", "/proc", "--dev", "/dev"])
        .arg("--bind")
        .args([socket_dir, socket_dir])
        .arg("--ro-bind")
        .arg(&info)
        .arg("/.flatpak-info")
        .env("DBUS_SESSION_BUS_ADDRESS", bus_address)
        .args(["python3", "-c", script])
        .output()
        .expect("bwrap runs");
    assert!(
        output.status.success(),
        "sandboxed check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(setup.cards(), 0);
}

#[test]
fn one_caller_cannot_exceed_per_sender_waiting_limit() {
    let setup = Setup::start();
    let mut first = setup.asker("org.example.First");
    let second = setup.asker("org.example.Second");
    first.begin();
    first.wait_ready();
    first.perform("password", &[message("Hold active slot")]);
    setup.wait_card();

    let conn = first.service.connection();
    for slot in 1..=4 {
        let path = format!("/org/example/prompt/{slot}");
        call_prompter(conn, "BeginPrompting", &path).expect("waiting slot within per-sender limit");
    }
    let overflow = call_prompter(conn, "BeginPrompting", "/org/example/prompt/5")
        .expect_err("fifth waiting prompt from same sender must be refused");
    let remote = match &overflow {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str()),
        _ => None,
    };
    assert_eq!(
        remote,
        Some("org.freedesktop.DBus.Error.Failed"),
        "{overflow}"
    );

    second.begin();
    call_prompter(conn, "StopPrompting", "/org/example/prompt/1")
        .expect("stopping a waiting prompt frees a slot");
    call_prompter(conn, "BeginPrompting", "/org/example/prompt/5")
        .expect("freed waiting slot accepts a new prompt");

    first.stop();
    second.stop();
}
