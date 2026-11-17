use std::process::Command;

use meridian_testing::{Session, wait_until};
use meridian_toolkit::{Component, Context, Program, Surface, WindowOptions, label, window};

const AS_PROGRAM: &str = "MERIDIAN_TOOLKIT_PROGRAM";

const ID: &str = "org.meridian.ToolkitTest";

#[derive(Clone, Debug)]
enum Told {
    Close,
}

#[derive(Default)]
struct Closing {
    closed: bool,
}

impl Component for Closing {
    type Message = Told;

    fn update(&mut self, Told::Close: Told) {
        self.closed = true;
    }

    fn view(&self, _: &Context) -> Vec<Surface<Told>> {
        if self.closed {
            return Vec::new();
        }
        vec![
            window(
                "main",
                WindowOptions {
                    title: "Closing".to_owned(),
                    app_id: ID.to_owned(),
                    ..WindowOptions::default()
                },
                label("Open"),
            )
            .on_close(Told::Close),
        ]
    }
}

#[test]
fn program() {
    if std::env::var_os(AS_PROGRAM).is_none() {
        return;
    }
    let ran = Program::new(ID)
        .on_arguments(|given| {
            given
                .iter()
                .any(|argument| argument == "close")
                .then_some(Told::Close)
                .into_iter()
                .collect()
        })
        .action("close", Told::Close)
        .run(|_, _| Closing::default());
    assert_eq!(ran, std::process::ExitCode::SUCCESS);
}

fn started(session: &Session, arguments: &[&str]) -> Command {
    let mut command = session.command(std::env::current_exe().expect("the test binary"));
    command
        .env(AS_PROGRAM, "1")
        .args([
            "--exact",
            "program::program",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .args(arguments);
    command
}

#[test]
fn a_program_started_again_tells_the_one_running_which_ends_once_it_shows_nothing() {
    let session = Session::start();
    let mut first = session.client(started(&session, &[]));
    wait_until("its window", || !session.compositor().windows().is_empty());
    let mut again = session.client(started(&session, &["close"]));
    assert!(again.wait().success(), "{:?}", again.heard());
    assert!(first.wait().success(), "{:?}", first.heard());
}

#[test]
fn a_program_is_told_the_actions_asked_of_it() {
    let session = Session::start();
    let mut first = session.client(started(&session, &[]));
    wait_until("its window", || !session.compositor().windows().is_empty());
    let bus = session.session_bus().connect();
    let ask = |action: &str| {
        bus.call_sync(
            Some(ID),
            "/org/meridian/ToolkitTest",
            "org.freedesktop.Application",
            "ActivateAction",
            Some(
                &(
                    action,
                    Vec::<glib::Variant>::new(),
                    glib::VariantDict::new(None).end(),
                )
                    .into(),
            ),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
    };
    assert!(ask("missing").is_err(), "an action it does not have");
    ask("close").expect("the action asked for");
    assert!(first.wait().success(), "{:?}", first.heard());
}
