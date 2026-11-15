//! What an app's views are, read and acted on from the `meridian` command.

use std::process::Output;

use meridian_testing::{Session, wait_until};
use meridian_toolkit::{
    App, Component, Context, Display, Surface, WidgetInput, WidgetLayout, WindowOptions, label,
    window,
};

struct Pressable;

impl Component for Pressable {
    type Message = ();

    fn update(&mut self, (): ()) {
        println!("pressed");
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![window(
            "main",
            WindowOptions::default(),
            label("Press me").min_size(200.0, 80.0).on_press(()),
        )]
    }
}

#[test]
#[ignore = "the app the test below runs and reads, in its own process"]
fn the_app_read() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display = Display::connect().unwrap();
            let _app = App::new(&display, |_| Pressable);
            glib::MainLoop::new(Some(&context), false).run();
        })
        .unwrap();
}

struct BusLauncher(meridian_testing::Client);

impl Drop for BusLauncher {
    fn drop(&mut self) {
        let pid = rustix::process::Pid::from_raw(self.0.id().cast_signed());
        if let Some(pid) = pid {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let _ = self.0.wait();
    }
}

fn bus_launcher() -> String {
    let service = std::fs::read_to_string("/usr/share/dbus-1/services/org.a11y.Bus.service")
        .expect("at-spi2-core installed");
    service
        .lines()
        .find_map(|line| line.strip_prefix("Exec="))
        .expect("the program it runs")
        .to_owned()
}

#[test]
fn the_views_of_an_app_are_listed_and_one_is_activated_by_name() {
    let session = Session::start();
    let meridian = |words: &[&str]| -> Output {
        session
            .command(env!("CARGO_BIN_EXE_meridian"))
            .args(words)
            .output()
            .unwrap()
    };
    let _bus = BusLauncher(session.program(session.command(bus_launcher())));
    wait_until("the accessibility bus", || {
        meridian(&["test", "ui"]).status.success()
    });

    let mut app = session.command(std::env::current_exe().unwrap());
    app.args([
        "--ignored",
        "--exact",
        "access::the_app_read",
        "--nocapture",
    ]);
    let app = session.client(app);
    let listed = || -> Vec<serde_json::Value> {
        let answer: serde_json::Value =
            serde_json::from_slice(&meridian(&["test", "ui", "-j"]).stdout).unwrap();
        answer["elements"].as_array().unwrap().clone()
    };
    wait_until("the view told", || {
        listed().iter().any(|view| view["name"] == "Press me")
    });
    let views = listed();
    let view = views
        .iter()
        .find(|view| view["name"] == "Press me" && view["actions"][0] == "click")
        .expect("the view that can be pressed");
    assert_ne!(view["role"], "unknown");
    assert_ne!(view["role"], "invalid");
    assert_eq!(view["width"], 200);
    assert_eq!(view["height"], 80);

    let refused = meridian(&["test", "activate", "Nothing"]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("0 views called Nothing"));

    let activated = meridian(&["test", "activate", "Press me"]);
    assert!(activated.status.success(), "{activated:?}");
    app.wait_for("pressed");
}
