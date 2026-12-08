//! `meridian output brightness` against a headless compositor, with stand-ins
//! for meridian-daemon and the shell on a bus of the test's own.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use meridian_testing::{Reply, Service, value};
use zbus::zvariant::OwnedValue;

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

fn stand_ins(address: &str) -> (Service, Service) {
    let daemon = Service::builder("org.meridian.Daemon")
        .object_with_properties(
            "/org/meridian/Brightness",
            DAEMON_XML,
            [(
                "Displays",
                value(vec![("DP-1", 0.8_f64, true), ("HEADLESS-1", 0.5_f64, true)]),
            )],
            |call, _| {
                if call.method == "StepDisplayBrightness" {
                    let (_, step): (String, f64) = call.args();
                    Ok(Reply::with((0.5 + step,)))
                } else {
                    Ok(Reply::empty())
                }
            },
        )
        .start(address);
    let shell = Service::builder("org.meridian.Shell")
        .object("/org/meridian/Shell", SHELL_XML, |_| Ok(Reply::empty()))
        .start(address);
    (daemon, shell)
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
    let (daemon, shell) = stand_ins(&address);

    let (status, printed) = output(&control, &address, &["brightness", "up"]);
    assert_eq!(status, Some(0), "{printed}");
    let stepped = daemon.calls_to("StepDisplayBrightness");
    assert_eq!(stepped.len(), 1);
    let (display, step): (String, f64) = stepped[0].args();
    assert_eq!(display, "HEADLESS-1");
    assert!((step - 0.05).abs() < 1e-9, "stepped by {step}");
    let shown = shell.calls_to("Activate");
    assert_eq!(shown.len(), 1);
    let (action, parameters, _): (String, Vec<OwnedValue>, HashMap<String, OwnedValue>) =
        shown[0].args();
    assert_eq!(action, "brightness-osd");
    assert_eq!(parameters[0].downcast_ref::<f64>().ok(), Some(0.5 + step));
    assert!(printed.contains(r#""name":"DP-1""#), "{printed}");

    let (status, _) = output(&control, &address, &["all", "brightness", "40%"]);
    assert_eq!(status, Some(0));
    let set = daemon.calls_to("SetDisplayBrightness");
    assert_eq!(
        set.iter()
            .map(meridian_testing::Call::args::<(String, f64)>)
            .collect::<Vec<_>>(),
        [("DP-1".to_owned(), 0.4), ("HEADLESS-1".to_owned(), 0.4)]
    );

    let (status, printed) = output(&control, &address, &["DP-9", "brightness", "40"]);
    assert_eq!(status, Some(1));
    assert!(printed.contains("no display DP-9"), "{printed}");

    let (status, _) = output(&control, &address, &["brightness", "sideways"]);
    assert_eq!(status, Some(2));
}
