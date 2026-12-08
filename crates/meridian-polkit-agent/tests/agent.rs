//! The agent against stand-ins for polkitd and logind on a system bus of
//! the test's own. Nothing here authenticates: the password would go to
//! the real PAM stack through polkit's helper, which may count a wrong one
//! against the account.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

use meridian_testing::{Call, Client, PATIENCE, Reply, Service, Session, value, wait_until};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::support::{Asker, PROMPTER};

const NAMESPACE: &str = "authentication";
const SESSION_PATH: &str = "/org/freedesktop/login1/session/c7";
const AGENT: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
const CANCELLED: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";

const MANAGER: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
  <method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
</interface></node>"#;
const LOGIN_SESSION: &str = r#"<node><interface name="org.freedesktop.login1.Session">
  <property name="Id" type="s" access="read"/>
</interface></node>"#;
const AUTHORITY: &str = r#"<node><interface name="org.freedesktop.PolicyKit1.Authority">
  <method name="RegisterAuthenticationAgent">
    <arg type="(sa{sv})" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
  </method>
  <method name="UnregisterAuthenticationAgent">
    <arg type="(sa{sv})" direction="in"/><arg type="s" direction="in"/>
  </method>
</interface></node>"#;

struct Setup {
    agent: Client,
    polkitd: Option<Service>,
    _logind: Service,
    session: Session,
}

fn start_polkitd(address: &str) -> Service {
    let registered = Mutex::new(None::<String>);
    Service::builder("org.freedesktop.PolicyKit1")
        .object(
            "/org/freedesktop/PolicyKit1/Authority",
            AUTHORITY,
            move |call| {
                let mut registered = registered.lock().expect("registered lock");
                match call.method.as_str() {
                    "RegisterAuthenticationAgent" if registered.is_some() => Err((
                        "org.freedesktop.PolicyKit1.Error.Failed".to_owned(),
                        "An authentication agent already exists for the given subject".to_owned(),
                    )),
                    "RegisterAuthenticationAgent" => {
                        registered.clone_from(&call.sender);
                        Ok(Reply::empty())
                    }
                    _ => {
                        *registered = None;
                        Ok(Reply::empty())
                    }
                }
            },
        )
        .start(address)
}

impl Setup {
    fn start() -> Self {
        Self::start_in(Session::builder())
    }

    fn start_in(builder: meridian_testing::SessionBuilder) -> Self {
        let session = builder.system_bus().start();
        let address = session.system_bus().address().to_owned();
        let logind = Service::builder("org.freedesktop.login1")
            // As logind answers a unit of the user's systemd: "auto" is the
            // user's graphical session, and the agent is in no session itself.
            .object("/org/freedesktop/login1", MANAGER, |call| {
                if call.try_args::<(String,)>().ok() != Some(("auto".to_owned(),)) {
                    return Err((
                        "org.freedesktop.login1.NoSuchSession".to_owned(),
                        "no such session".to_owned(),
                    ));
                }
                Ok(Reply::with((
                    OwnedObjectPath::try_from(SESSION_PATH).unwrap(),
                )))
            })
            .properties(SESSION_PATH, LOGIN_SESSION, [("Id", value("c7"))])
            .start(&address);
        let polkitd = start_polkitd(&address);
        let agent = session.client(session.command(env!("CARGO_BIN_EXE_meridian-polkit-agent")));
        let setup = Self {
            agent,
            polkitd: Some(polkitd),
            _logind: logind,
            session,
        };
        wait_until("the agent registering", || setup.registration().is_some());
        setup
    }

    fn polkitd(&self) -> &Service {
        self.polkitd.as_ref().expect("polkitd is running")
    }

    fn registration(&self) -> Option<Call> {
        self.polkitd()
            .calls_to("RegisterAuthenticationAgent")
            .into_iter()
            .next()
    }

    fn begin(&self, cookie: &str) -> mpsc::Receiver<zbus::Result<()>> {
        self.begin_saying(cookie, "Acting needs you to prove who you are.")
    }

    fn begin_saying(&self, cookie: &str, message: &str) -> mpsc::Receiver<zbus::Result<()>> {
        let uid = rustix::process::getuid().as_raw();
        self.ask(
            "BeginAuthentication",
            &(
                "org.example.act",
                message,
                "",
                std::collections::HashMap::<&str, &str>::new(),
                cookie,
                vec![(
                    "unix-user",
                    std::collections::HashMap::from([("uid", value(uid))]),
                )],
            ),
        )
    }

    fn withdraw(&self, cookie: &str) {
        self.ask("CancelAuthentication", &(cookie,))
            .recv_timeout(PATIENCE)
            .expect("an answer")
            .expect("the withdrawal taken");
    }

    fn ask<B: serde::Serialize + zbus::zvariant::DynamicType>(
        &self,
        method: &str,
        parameters: &B,
    ) -> mpsc::Receiver<zbus::Result<()>> {
        self.ask_from(self.polkitd().connection(), method, parameters)
    }

    fn ask_from<B: serde::Serialize + zbus::zvariant::DynamicType>(
        &self,
        connection: &zbus::blocking::Connection,
        method: &str,
        parameters: &B,
    ) -> mpsc::Receiver<zbus::Result<()>> {
        let registration = self.registration().expect("the agent registered");
        let agent = registration.sender.clone().expect("the agent's name");
        let (_, _, path): (
            (String, std::collections::HashMap<String, OwnedValue>),
            String,
            String,
        ) = registration.args();
        let message = zbus::Message::method_call(path.as_str(), method)
            .expect("valid method call")
            .destination(agent.as_str())
            .expect("valid destination")
            .interface(AGENT)
            .expect("valid interface")
            .build(parameters)
            .expect("serializable call");
        let serial = message.primary_header().serial_num();
        let replies = zbus::blocking::MessageIterator::from(connection);
        let sent = connection.send(&message);
        let (answer, answered) = mpsc::channel();
        thread::spawn(move || {
            if let Err(error) = sent {
                let _ = answer.send(Err(error));
                return;
            }
            for incoming in replies {
                let reply = match incoming {
                    Ok(reply) if reply.header().reply_serial() == Some(serial) => reply,
                    Ok(_) => continue,
                    Err(error) => {
                        let _ = answer.send(Err(error));
                        return;
                    }
                };
                let outcome = match reply.message_type() {
                    zbus::message::Type::MethodReturn => Ok(()),
                    zbus::message::Type::Error => Err(zbus::Error::from(reply)),
                    _ => continue,
                };
                let _ = answer.send(outcome);
                return;
            }
        });
        answered
    }

    fn dialogs(&self) -> usize {
        self.session
            .compositor()
            .layers()
            .iter()
            .filter(|layer| layer.namespace == NAMESPACE)
            .count()
    }

    fn wait_dialog(&self) {
        let compositor = self.session.compositor();
        // A dialog just answered is gone by the time the client is quiet.
        compositor.settle();
        wait_until("a dialog", || {
            compositor
                .layers()
                .iter()
                .any(|layer| layer.namespace == NAMESPACE && layer.keyboard == "exclusive")
        });
        compositor.settle();
    }
}

fn refused_with(answer: &mpsc::Receiver<zbus::Result<()>>, name: &str) {
    let error = answer
        .recv_timeout(PATIENCE)
        .expect("an answer")
        .expect_err("a refusal");
    let remote = match &error {
        zbus::Error::MethodError(error_name, _, _) => Some(error_name.as_str()),
        _ => None,
    };
    assert_eq!(remote, Some(name), "{error}");
}

#[test]
fn it_registers_for_its_login_session() {
    let setup = Setup::start();
    let registration = setup.registration().unwrap();
    let ((kind, details), _, _): (
        (String, std::collections::HashMap<String, OwnedValue>),
        String,
        String,
    ) = registration.args();
    assert_eq!(kind, "unix-session");
    assert_eq!(
        String::try_from(details["session-id"].try_clone().unwrap())
            .ok()
            .as_deref(),
        Some("c7")
    );
}

#[test]
fn only_polkitd_is_answered() {
    let setup = Setup::start();
    let pretender = setup.session.system_bus().connect();
    let uid = rustix::process::getuid().as_raw();
    let asked = setup.ask_from(
        &pretender,
        "BeginAuthentication",
        &(
            "org.example.act",
            "Type your password.",
            "",
            std::collections::HashMap::<&str, &str>::new(),
            "pretended",
            vec![(
                "unix-user",
                std::collections::HashMap::from([("uid", value(uid))]),
            )],
        ),
    );
    refused_with(&asked, "org.freedesktop.DBus.Error.AccessDenied");
    let answer = setup.begin("one");
    setup.wait_dialog();
    let withdrawn = setup.ask_from(&pretender, "CancelAuthentication", &("one",));
    refused_with(&withdrawn, "org.freedesktop.DBus.Error.AccessDenied");
    assert_eq!(setup.dialogs(), 1);
    setup.session.compositor().tap("Escape");
    refused_with(&answer, CANCELLED);
}

#[test]
fn dismissing_the_dialog_answers_the_request() {
    let setup = Setup::start();
    let answer = setup.begin("one");
    setup.wait_dialog();
    setup.session.compositor().tap("Escape");
    refused_with(&answer, CANCELLED);
    wait_until("the dialog gone", || setup.dialogs() == 0);
}

#[test]
fn the_dialog_goes_with_the_request() {
    let setup = Setup::start();
    let answer = setup.begin("one");
    setup.wait_dialog();
    setup.withdraw("one");
    refused_with(&answer, CANCELLED);
    wait_until("the dialog gone", || setup.dialogs() == 0);
}

#[test]
fn requests_are_asked_one_at_a_time() {
    let setup = Setup::start();
    let first = setup.begin("one");
    setup.wait_dialog();
    let second = setup.begin("two");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(setup.dialogs(), 1);
    setup.session.compositor().tap("Escape");
    refused_with(&first, CANCELLED);
    setup.wait_dialog();
    assert!(second.try_recv().is_err(), "the second answered early");
    setup.session.compositor().tap("Escape");
    refused_with(&second, CANCELLED);
    wait_until("the dialogs gone", || setup.dialogs() == 0);
}

#[test]
fn a_request_withdrawn_while_waiting_is_never_asked() {
    let setup = Setup::start();
    let first = setup.begin("one");
    setup.wait_dialog();
    let second = setup.begin("two");
    setup.withdraw("two");
    refused_with(&second, CANCELLED);
    setup.session.compositor().tap("Escape");
    refused_with(&first, CANCELLED);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(setup.dialogs(), 0);
}

#[test]
fn a_second_agent_for_the_same_session_is_refused() {
    let setup = Setup::start();
    let mut second = setup.session.client(
        setup
            .session
            .command(env!("CARGO_BIN_EXE_meridian-polkit-agent")),
    );
    assert_eq!(second.wait().code(), Some(1));
    second.wait_for("cannot register with polkitd");
}

#[test]
fn an_agent_told_to_stop_answers_what_is_open_and_unregisters() {
    let mut setup = Setup::start();
    let answer = setup.begin("one");
    setup.wait_dialog();
    assert!(setup.agent.terminate().success());
    refused_with(&answer, CANCELLED);
    assert_eq!(
        setup
            .polkitd()
            .calls_to("UnregisterAuthenticationAgent")
            .len(),
        1
    );
}

#[test]
fn the_card_is_glass_while_glass_is_on() {
    let setup = Setup::start_in(Session::builder().glass());
    let _answer = setup.begin("one");
    setup.wait_dialog();
    // Left of the heading, inside the card: not the solid white it is
    // without glass.
    let [red, green, blue] = setup.session.compositor().screenshot().pixel(310, 170);
    assert!(
        red < 0xF0 && green < 0xF0 && blue < 0xF0,
        "{red:02x}{green:02x}{blue:02x}"
    );
}

#[test]
fn a_long_message_wraps_on_a_narrow_card() {
    let setup = Setup::start();
    let _answer = setup.begin_saying(
        "one",
        "Authentication is required to change the configuration of the system services \
         and to install the software packages that were asked for, signed or not.",
    );
    setup.wait_dialog();
    let picture = setup.session.compositor().screenshot();
    let (width, height) = (picture.width.cast_signed(), picture.height.cast_signed());
    // Above the card: the screen dimmed.
    let dimmed = picture.pixel(2, 2);
    // Its shadow only darkens the screen around it a little.
    let card = (0..width)
        .filter(|&x| {
            picture
                .pixel(x, height / 2)
                .iter()
                .zip(dimmed)
                .any(|(&shown, dimmed)| shown.abs_diff(dimmed) > 40)
        })
        .collect::<Vec<_>>();
    let (first, last) = (card[0], card[card.len() - 1]);
    assert!(last - first < 480, "a card {} wide", last - first);
}

fn animated() -> meridian_testing::SessionBuilder {
    Session::builder().animated(0.25)
}

#[test]
fn the_dialog_fades_in() {
    let setup = Setup::start_in(animated());
    let compositor = setup.session.compositor();
    // Above the card, where the screen is only dimmed.
    let light = || {
        compositor
            .screenshot()
            .pixel(2, 2)
            .iter()
            .map(|&channel| u32::from(channel))
            .sum::<u32>()
    };
    let bare = light();
    let dimmed = bare * 7 / 10;
    let _answer = setup.begin("one");
    let mut seen = Vec::new();
    wait_until("the screen dimmed", || {
        seen.push(light());
        seen.last().is_some_and(|&now| now <= dimmed + 6)
    });
    assert!(
        seen.iter().any(|&now| now < bare - 40 && now > dimmed + 40),
        "the screen went from {bare} by {seen:?}"
    );
}

#[test]
fn the_dialog_answers_at_once_and_fades_out_with_the_keyboard_let_go() {
    let setup = Setup::start_in(animated());
    let answer = setup.begin("one");
    setup.wait_dialog();
    setup.session.compositor().tap("Escape");
    refused_with(&answer, CANCELLED);
    wait_until("the dialog going, the keyboard let go", || {
        setup
            .session
            .compositor()
            .layers()
            .iter()
            .any(|layer| layer.namespace == NAMESPACE && layer.keyboard == "none")
    });
    wait_until("the dialog gone", || setup.dialogs() == 0);
}

impl Setup {
    fn asker(&self) -> Asker {
        let connection = self.session.session_bus().connect();
        wait_until("the prompter on the bus", || {
            self.session.session_bus().has_owner(&connection, PROMPTER)
        });
        Asker::start(self.session.session_bus().address(), "org.example.Asker")
    }
}

#[test]
fn a_prompt_waits_while_polkit_asks() {
    let setup = Setup::start();
    let answer = setup.begin("one");
    setup.wait_dialog();
    let mut asker = setup.asker();
    asker.begin();
    thread::sleep(Duration::from_millis(500));
    assert_eq!(asker.readies(), 0);
    setup.session.compositor().tap("Escape");
    refused_with(&answer, CANCELLED);
    asker.wait_ready();
}

#[test]
fn polkit_waits_while_a_prompt_is_up() {
    let setup = Setup::start();
    let mut asker = setup.asker();
    asker.begin();
    asker.wait_ready();
    asker.perform("password", &[("message", value("Unlock"))]);
    setup.wait_dialog();
    let answer = setup.begin("one");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(setup.dialogs(), 1);
    asker.stop();
    setup.wait_dialog();
    setup.session.compositor().tap("Escape");
    refused_with(&answer, CANCELLED);
}

#[test]
fn polkitd_restart_cancels_pending_dialogs_and_reregisters() {
    let mut setup = Setup::start();
    let _first = setup.begin("one");
    setup.wait_dialog();
    let _second = setup.begin("two");
    assert_eq!(setup.dialogs(), 1);

    setup.polkitd.take();
    wait_until("dialogs cancelled after polkitd exits", || {
        setup.dialogs() == 0
    });

    let address = setup.session.system_bus().address().to_owned();
    setup.polkitd = Some(start_polkitd(&address));
    wait_until("agent re-registers with restarted polkitd", || {
        setup.registration().is_some()
    });
    assert_eq!(
        setup
            .polkitd()
            .calls_to("RegisterAuthenticationAgent")
            .len(),
        1
    );

    let after = setup.begin("three");
    setup.wait_dialog();
    setup.session.compositor().tap("Escape");
    refused_with(&after, CANCELLED);
    wait_until("the dialog gone", || setup.dialogs() == 0);
}
