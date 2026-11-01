//! `meridian output brightness` against a headless compositor, with stand-ins
//! for meridian-daemon and the shell on a bus of the test's own.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use gio::{DBusConnection, DBusConnectionFlags, DBusNodeInfo, prelude::*};
use glib::Variant;

const DAEMON_XML: &str = r#"<node><interface name="org.meridian.Brightness">
  <method name="SetDisplayBrightness">
    <arg type="s" direction="in"/><arg type="d" direction="in"/>
  </method>
  <method name="StepDisplayBrightness">
    <arg type="s" direction="in"/><arg type="d" direction="in"/>
    <arg type="d" direction="out"/>
  </method>
  <property name="Displays" type="a(sdb)" access="read"/>
</interface></node>"#;
const SHELL_XML: &str = r#"<node><interface name="org.gtk.Actions">
  <method name="Activate">
    <arg type="s" direction="in"/><arg type="av" direction="in"/>
    <arg type="a{sv}" direction="in"/>
  </method>
</interface></node>"#;

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn bus(directory: &Path) -> (Killed, String) {
    let config = directory.join("bus.conf");
    fs::write(
        &config,
        format!(
            "<busconfig>\n<type>session</type>\n<listen>unix:dir={}</listen>\n\
             <auth>EXTERNAL</auth>\n<policy context=\"default\">\
             <allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy>\n</busconfig>\n",
            directory.display()
        ),
    )
    .unwrap();
    let mut daemon = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon runs");
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (Killed(daemon), address.trim().to_owned())
}

type Heard = Arc<Mutex<Vec<(String, Variant)>>>;

fn stand_ins(address: &str) -> Heard {
    let heard: Heard = Arc::default();
    let kept = Arc::clone(&heard);
    let address = address.to_owned();
    let (started, starting) = mpsc::channel();
    thread::spawn(move || {
        let context = glib::MainContext::new();
        let _default = context.acquire().unwrap();
        context
            .with_thread_default(|| {
                let connection = DBusConnection::for_address_sync(
                    &address,
                    DBusConnectionFlags::AUTHENTICATION_CLIENT
                        | DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                    None,
                    gio::Cancellable::NONE,
                )
                .unwrap();
                let mut registrations = Vec::new();
                for (path, xml) in [
                    ("/org/meridian/Brightness", DAEMON_XML),
                    ("/org/meridian/Shell", SHELL_XML),
                ] {
                    let interface = DBusNodeInfo::for_xml(xml).unwrap().interfaces()[0].clone();
                    let heard = Arc::clone(&kept);
                    registrations.push(
                        connection
                            .register_object(path, &interface)
                            .method_call(move |_, _, _, _, method, parameters, invocation| {
                                let stepped = (method == "StepDisplayBrightness").then(|| {
                                    let (_, step) = parameters.get::<(String, f64)>().unwrap();
                                    (0.5 + step,).to_variant()
                                });
                                heard.lock().unwrap().push((method.to_owned(), parameters));
                                invocation.return_value(stepped.as_ref());
                            })
                            .property(|_, _, _, _, _| {
                                vec![("DP-1", 0.8, true), ("HEADLESS-1", 0.5, true)].to_variant()
                            })
                            .build()
                            .unwrap(),
                    );
                }
                for name in ["org.meridian.Daemon", "org.meridian.Shell"] {
                    connection
                        .call_sync(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "RequestName",
                            Some(&(name, 4u32).to_variant()),
                            None,
                            gio::DBusCallFlags::NONE,
                            -1,
                            gio::Cancellable::NONE,
                        )
                        .unwrap();
                }
                started.send(()).unwrap();
                glib::MainLoop::new(Some(&context), false).run();
                drop(registrations);
            })
            .unwrap();
    });
    starting.recv().unwrap();
    heard
}

fn output(control: &Path, address: &str, words: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["output", "--json", "--socket"])
        .arg(control)
        .args(words)
        .env("DBUS_SESSION_BUS_ADDRESS", address)
        .output()
        .expect("meridian runs");
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

#[test]
fn brightness_goes_to_the_display_under_the_pointer_and_shows() {
    let directory = tempfile::tempdir().unwrap();
    let control = directory.path().join("control.sock");
    let _meridian = Killed(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--output-size", "640x480", "--control"])
            .arg(&control)
            .env("XDG_RUNTIME_DIR", directory.path())
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for("the control socket", || control.exists());
    let (_bus, address) = bus(directory.path());
    let heard = stand_ins(&address);
    let calls = |method: &str| -> Vec<Variant> {
        heard
            .lock()
            .unwrap()
            .iter()
            .filter(|(heard, _)| heard == method)
            .map(|(_, parameters)| parameters.clone())
            .collect()
    };

    let (status, printed) = output(&control, &address, &["brightness", "up"]);
    assert_eq!(status, Some(0), "{printed}");
    let stepped = calls("StepDisplayBrightness");
    assert_eq!(stepped.len(), 1);
    let (display, step) = stepped[0].get::<(String, f64)>().unwrap();
    assert_eq!(display, "HEADLESS-1");
    assert!((step - 0.05).abs() < 1e-9, "stepped by {step}");
    let shown = calls("Activate");
    assert_eq!(shown.len(), 1);
    let (action, parameters, _) = shown[0]
        .get::<(
            String,
            Vec<Variant>,
            std::collections::HashMap<String, Variant>,
        )>()
        .unwrap();
    assert_eq!(action, "brightness-osd");
    assert_eq!(parameters[0].get::<f64>(), Some(0.5 + step));
    assert!(printed.contains(r#""name":"DP-1""#), "{printed}");

    let (status, _) = output(&control, &address, &["all", "brightness", "40%"]);
    assert_eq!(status, Some(0));
    let set = calls("SetDisplayBrightness");
    assert_eq!(
        set.iter()
            .map(|call| call.get::<(String, f64)>().unwrap())
            .collect::<Vec<_>>(),
        [("DP-1".to_owned(), 0.4), ("HEADLESS-1".to_owned(), 0.4)]
    );

    let (status, printed) = output(&control, &address, &["DP-9", "brightness", "40"]);
    assert_eq!(status, Some(1));
    assert!(printed.contains("no display DP-9"), "{printed}");

    let (status, _) = output(&control, &address, &["brightness", "sideways"]);
    assert_eq!(status, Some(2));
}
