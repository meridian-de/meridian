use std::process::Command;

use meridian_testing::{Session, wait_until};
use meridian_toolkit::{
    App, Body, Component, Context, Page, Program, Sender, Surface, WindowOptions, label, window,
};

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
    if std::env::var_os(AS_PROGRAM).is_none_or(|test| test != "program::program") {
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
        .run_component(|_, _| Closing::default());
    assert_eq!(ran, std::process::ExitCode::SUCCESS);
}

struct Saving {
    sender: Sender<Asked>,
    asked: u32,
}

#[derive(Clone)]
enum Asked {
    Close,
}

impl App for Saving {
    type Message = Asked;

    fn update(&mut self, Asked::Close: Asked) {
        self.asked += 1;
        if self.asked == 2 {
            self.sender.close();
        }
    }

    fn body(&self, _: &Context) -> Body<Asked> {
        Body::page(Page::new(label("Unsaved"))).on_close(Asked::Close)
    }
}

#[test]
fn app() {
    if std::env::var_os(AS_PROGRAM).is_none_or(|test| test != "program::app") {
        return;
    }
    let ran = Program::new(ID)
        .name("Saving")
        .size(300, 200)
        .run(|sender| Saving { sender, asked: 0 });
    assert_eq!(ran, std::process::ExitCode::SUCCESS);
}

fn started(session: &Session, arguments: &[&str]) -> Command {
    started_as(session, "program::program", arguments)
}

fn started_as(session: &Session, test: &str, arguments: &[&str]) -> Command {
    let mut command = session.command(std::env::current_exe().expect("the test binary"));
    command
        .env(AS_PROGRAM, test)
        .args(["--exact", test, "--nocapture", "--test-threads", "1"])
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

#[test]
fn an_app_asked_to_close_is_told_first_and_closes_its_window_itself() {
    let session = Session::start();
    let compositor = session.compositor();
    let mut app = session.client(started_as(&session, "program::app", &[]));
    wait_until("its window, named as the program is", || {
        compositor
            .windows()
            .iter()
            .any(|window| window.title == "Saving" && window.app_id == ID)
    });
    compositor.settle();
    compositor.chord(&["Control_L", "w"]);
    compositor.settle();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !compositor.windows().is_empty(),
        "asked first, the window stays"
    );
    compositor.chord(&["Control_L", "w"]);
    assert!(app.wait().success(), "{:?}", app.heard());
    assert!(compositor.windows().is_empty());
}

#[test]
fn a_program_maps_its_window_without_a_session_bus() {
    let session = Session::start();
    let compositor = session.compositor();
    let mut command = started_as(&session, "program::app", &[]);
    command.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus");
    let mut app = session.client(command);
    wait_until("its window maps without a session bus", || {
        compositor
            .windows()
            .iter()
            .any(|window| window.title == "Saving" && window.app_id == ID)
    });
    compositor.settle();
    compositor.chord(&["Control_L", "w"]);
    compositor.settle();
    compositor.chord(&["Control_L", "w"]);
    assert!(app.wait().success(), "{:?}", app.heard());
}
