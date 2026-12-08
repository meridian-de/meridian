//! The daemon's brightness over a sysfs of the test's own: a backlight, a
//! built-in display and one plugged in by cable, none of them real.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    cell::RefCell,
    fs,
    os::unix::fs::symlink,
    path::Path,
    process::{Child, Command, Stdio},
    rc::Rc,
};

use gio::{DBusCallFlags, DBusConnection, DBusSignalFlags, prelude::*};
use glib::Variant;
use meridian_config::{Store, groups::Displays};
use meridian_testing::{Bus, Service, wait_until};
use tempfile::TempDir;

const DAEMON: &str = env!("CARGO_BIN_EXE_meridian-daemon");
const NAME: &str = "org.meridian.Daemon";
const PATH: &str = "/org/meridian/Brightness";
const INTERFACE: &str = "org.meridian.Brightness";
const LOGIND_XML: &str = r#"<node><interface name="org.freedesktop.login1.Session">
  <method name="SetBrightness">
    <arg type="s" direction="in"/>
    <arg type="s" direction="in"/>
    <arg type="u" direction="in"/>
  </method>
</interface></node>"#;

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Daemon {
    directory: TempDir,
    _bus: Bus,
    system: Bus,
    address: String,
    connection: DBusConnection,
    _daemon: Killed,
}

fn close(level: f64, expected: f64) -> bool {
    (level - expected).abs() < 1e-9
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

impl Daemon {
    fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let sysfs = root.join("sys");
        let backlight = sysfs.join("class/backlight/acpi_video0");
        write(&backlight.join("type"), "firmware\n");
        write(&backlight.join("max_brightness"), "100\n");
        write(&backlight.join("actual_brightness"), "40\n");
        let drm = sysfs.join("class/drm");
        write(&drm.join("card0-eDP-1/status"), "connected\n");
        write(&drm.join("card0-DP-1/status"), "connected\n");
        symlink("../../i2c/i2c-3", drm.join("card0-DP-1/ddc")).unwrap();
        // Not an I²C device: the display plugged in by cable never answers.
        write(&root.join("dev/i2c-3"), "");
        let bus = Bus::start(&root.join("bus"));
        let address = bus.address().to_owned();
        let system = Bus::start(&root.join("system-bus"));
        let mut daemon = Self::command(root, &address, DAEMON);
        daemon.env("DBUS_SYSTEM_BUS_ADDRESS", system.address());
        let daemon = Killed(daemon.spawn().expect("the daemon runs"));
        let connection = bus.connect();
        wait_until("the daemon on the bus", || bus.has_owner(&connection, NAME));
        Self {
            directory,
            _bus: bus,
            system,
            address,
            connection,
            _daemon: daemon,
        }
    }

    fn command(root: &Path, address: &str, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_RUNTIME_DIR", root)
            .env("DBUS_SESSION_BUS_ADDRESS", address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", "disabled:")
            .env("GSETTINGS_BACKEND", "keyfile")
            .env("MERIDIAN_SYSFS", root.join("sys"))
            .env("MERIDIAN_DEV", root.join("dev"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    fn change_displays(&self, change: impl FnOnce(&mut Displays)) {
        let root = self.directory.path();
        Store::desktop_in(&root.join("config"), &root.join("state"))
            .update::<Displays>(change)
            .expect("the display settings written");
    }

    fn property(&self, name: &str) -> Variant {
        self.connection
            .call_sync(
                Some(NAME),
                PATH,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&(INTERFACE, name).to_variant()),
                None,
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the property read")
            .child_value(0)
            .as_variant()
            .expect("a value")
    }

    fn logind(&self) -> Service {
        let actual = self
            .directory
            .path()
            .join("sys/class/backlight/acpi_video0/actual_brightness");
        Service::builder("org.freedesktop.login1")
            .object(
                "/org/freedesktop/login1/session/auto",
                LOGIND_XML,
                move |call| {
                    let (_, _, value) = call
                        .parameters
                        .get::<(String, String, u32)>()
                        .expect("a backlight's value");
                    fs::write(&actual, format!("{value}\n")).unwrap();
                    Ok(None)
                },
            )
            .start(self.system.address())
    }

    fn call(&self, method: &str, parameters: &Variant) {
        self.connection
            .call_sync(
                Some(NAME),
                PATH,
                INTERFACE,
                method,
                Some(parameters),
                None,
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the brightness set");
    }

    fn set_main(&self, level: f64) {
        self.call("SetBrightness", &(level,).to_variant());
    }

    fn step(&self, step: f64) -> f64 {
        self.connection
            .call_sync(
                Some(NAME),
                PATH,
                INTERFACE,
                "StepBrightness",
                Some(&(step,).to_variant()),
                None,
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the brightness stepped")
            .get::<(f64,)>()
            .expect("a level")
            .0
    }

    fn set_by_light(&self, level: f64, times_set_by_hand: u32) {
        self.call(
            "SetAutomaticBrightness",
            &(level, times_set_by_hand).to_variant(),
        );
    }

    fn set_by_hand(&self) -> (u32, f64) {
        self.property("SetByHand").get().expect("a count")
    }

    fn told_during(&self, until: f64, act: impl FnOnce()) -> Vec<f64> {
        let context = glib::MainContext::new();
        let _default = context.acquire().expect("the test's own context");
        let told = Rc::new(RefCell::new(Vec::new()));
        let heard = Rc::clone(&told);
        let _subscription = context
            .with_thread_default(|| {
                self.connection.subscribe_to_signal(
                    Some(NAME),
                    Some("org.freedesktop.DBus.Properties"),
                    Some("PropertiesChanged"),
                    Some(PATH),
                    Some(INTERFACE),
                    DBusSignalFlags::NONE,
                    move |signal| {
                        let changed =
                            glib::VariantDict::new(Some(&signal.parameters.child_value(1)));
                        if let Some(level) = changed.lookup::<f64>("Brightness").ok().flatten() {
                            heard.borrow_mut().push(level);
                        }
                    },
                )
            })
            .expect("the context made the default");
        // That the subscription has reached the bus before anything is told.
        self.connection
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetId",
                None,
                None,
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the bus answers");
        act();
        wait_until("the level told", || {
            while context.iteration(false) {}
            told.borrow().last() == Some(&until)
        });
        told.take()
    }

    fn displays(&self) -> Vec<(String, f64, bool)> {
        self.property("Displays").get().expect("displays")
    }

    fn set_display(&self, display: &str, level: f64) -> Result<Variant, glib::Error> {
        self.connection.call_sync(
            Some(NAME),
            PATH,
            INTERFACE,
            "SetDisplayBrightness",
            Some(&(display, level).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
    }
}

#[test]
fn the_built_in_display_is_named_by_its_connector() {
    let daemon = Daemon::start();
    assert_eq!(daemon.displays(), [("eDP-1".to_owned(), 0.4, false)]);
    assert_eq!(daemon.property("Available").get(), Some(true));
    assert_eq!(daemon.property("Brightness").get(), Some(0.4));
}

#[test]
fn a_display_that_is_not_there_cannot_be_set() {
    let daemon = Daemon::start();
    let error = daemon.set_display("DP-9", 0.5).unwrap_err();
    assert!(error.message().contains("no display DP-9"), "{error}");
}

#[test]
fn a_level_set_is_told_only_once_it_is_on_the_backlight() {
    let daemon = Daemon::start();
    let _logind = daemon.logind();
    assert_eq!(daemon.told_during(0.7, || daemon.set_main(0.7)), [0.7]);
    assert_eq!(daemon.property("Brightness").get(), Some(0.7));
}

#[test]
fn a_level_that_rounds_to_the_same_value_is_told_as_asked_for() {
    let daemon = Daemon::start();
    let _logind = daemon.logind();
    daemon.told_during(0.7, || daemon.set_main(0.7));
    assert_eq!(
        daemon.told_during(0.704, || daemon.set_main(0.704)),
        [0.704]
    );
}

#[test]
fn a_level_logind_refuses_is_told_as_it_stays() {
    let daemon = Daemon::start();
    assert_eq!(daemon.told_during(0.4, || daemon.set_main(0.7)), [0.4]);
}

#[test]
fn only_levels_not_by_the_light_count_as_set_by_hand() {
    let daemon = Daemon::start();
    let _logind = daemon.logind();
    assert_eq!(daemon.set_by_hand().0, 0);
    daemon.told_during(0.5, || daemon.set_by_light(0.5, 0));
    assert_eq!(daemon.set_by_hand().0, 0);
    daemon.told_during(0.7, || daemon.set_main(0.7));
    assert_eq!(daemon.set_by_hand(), (1, 0.7));
    daemon.told_during(0.6, || daemon.set_display("eDP-1", 0.6).map(drop).unwrap());
    assert_eq!(daemon.set_by_hand(), (2, 0.6));
}

#[test]
fn a_level_by_the_light_after_one_set_by_hand_it_did_not_know_of_is_dropped() {
    let daemon = Daemon::start();
    let _logind = daemon.logind();
    daemon.told_during(0.7, || daemon.set_main(0.7));
    let told = daemon.told_during(0.3, || {
        daemon.set_by_light(0.2, 0);
        daemon.set_by_light(0.3, 1);
    });
    assert_eq!(told, [0.3]);
    assert_eq!(daemon.property("Brightness").get(), Some(0.3));
}

#[test]
fn a_step_goes_from_what_the_backlight_has_now() {
    let daemon = Daemon::start();
    let _logind = daemon.logind();
    // Moved by another program, and not yet heard of.
    fs::write(
        daemon
            .directory
            .path()
            .join("sys/class/backlight/acpi_video0/actual_brightness"),
        "70\n",
    )
    .unwrap();
    assert!(close(daemon.step(0.1), 0.8));
    wait_until("the level told", || {
        daemon
            .property("Brightness")
            .get()
            .is_some_and(|level| close(level, 0.8))
    });
}

#[test]
fn steps_add_up_before_the_backlight_has_answered() {
    let daemon = Daemon::start();
    let _logind = daemon.logind();
    assert!(close(daemon.step(0.1), 0.5));
    assert!(close(daemon.step(0.1), 0.6));
    wait_until("both steps", || {
        daemon
            .property("Brightness")
            .get()
            .is_some_and(|level| close(level, 0.6))
    });
}

#[test]
fn a_step_stays_between_the_lowest_and_full_and_counts_as_by_hand() {
    let daemon = Daemon::start();
    let _logind = daemon.logind();
    daemon.change_displays(|displays| displays.lowest_brightness = 0.3);
    wait_until("the lowest level", || close(daemon.step(-0.5), 0.3));
    assert!(close(daemon.step(2.0), 1.0));
    assert!(close(daemon.set_by_hand().1, 1.0));
}

#[test]
fn a_level_or_step_that_is_no_number_is_refused() {
    let daemon = Daemon::start();
    let logind = daemon.logind();
    let asked = [
        ("SetBrightness", (f64::NAN,).to_variant()),
        ("SetAutomaticBrightness", (f64::NAN, 0u32).to_variant()),
        (
            "SetDisplayBrightness",
            ("eDP-1", f64::INFINITY).to_variant(),
        ),
        ("StepBrightness", (f64::NAN,).to_variant()),
        (
            "StepDisplayBrightness",
            ("eDP-1", f64::NEG_INFINITY).to_variant(),
        ),
    ];
    for (method, parameters) in asked {
        let error = daemon
            .connection
            .call_sync(
                Some(NAME),
                PATH,
                INTERFACE,
                method,
                Some(&parameters),
                None,
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect_err(method);
        assert!(error.message().contains("InvalidArgs"), "{method}: {error}");
    }
    assert!(logind.calls_to("SetBrightness").is_empty());
    assert_eq!(daemon.property("Brightness").get(), Some(0.4));
}

#[test]
fn a_step_of_a_display_that_is_not_there_fails() {
    let daemon = Daemon::start();
    let error = daemon
        .connection
        .call_sync(
            Some(NAME),
            PATH,
            INTERFACE,
            "StepDisplayBrightness",
            Some(&("DP-9", 0.1).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .unwrap_err();
    assert!(error.message().contains("no display DP-9"), "{error}");
}

#[test]
fn a_display_left_alone_is_not_offered() {
    let daemon = Daemon::start();
    // What a client keeps of the properties, which only announcements
    // change.
    let context = glib::MainContext::new();
    let _default = context.acquire().expect("the test's own context");
    let kept = context
        .with_thread_default(|| {
            gio::DBusProxy::new_sync(
                &daemon.connection,
                gio::DBusProxyFlags::NONE,
                None,
                Some(NAME),
                PATH,
                INTERFACE,
                gio::Cancellable::NONE,
            )
        })
        .expect("the context made the default")
        .expect("a proxy");
    let displays = || {
        while context.iteration(false) {}
        kept.cached_property("Displays")
            .and_then(|displays| displays.get::<Vec<(String, f64, bool)>>())
            .map(|displays| displays.len())
    };
    assert_eq!(displays(), Some(1));
    daemon.change_displays(|displays| displays.brightness_off = vec!["eDP-1".to_owned()]);
    wait_until("the built-in display to go", || displays() == Some(0));
    assert_eq!(daemon.property("Available").get(), Some(false));
    daemon.change_displays(|displays| displays.brightness_off.clear());
    wait_until("the built-in display back", || displays() == Some(1));
}

const STREAMED: &str = "/org/meridian/StreamDisplay";
const STREAMED_XML: &str = r#"<node><interface name="org.meridian.StreamDisplay">
  <method name="SetBrightness"><arg type="d" direction="in"/></method>
  <property name="Display" type="s" access="read"/>
  <property name="Brightness" type="d" access="read"/>
</interface></node>"#;

#[test]
fn a_display_a_stream_shows_is_the_only_one_and_lit_by_the_device_streaming() {
    let daemon = Daemon::start();
    let streamed = Service::builder("org.meridian.StreamDisplay")
        .object_with_properties(
            STREAMED,
            STREAMED_XML,
            &[
                ("Display", "STREAM-1".to_variant()),
                ("Brightness", 0.3.to_variant()),
            ],
            |call, properties| {
                if call.method == "SetBrightness" {
                    properties.set("Brightness", call.parameters.child_value(0));
                }
                Ok(None)
            },
        )
        .start(&daemon.address);
    let only = |name: &str, level: f64| {
        let displays = daemon.displays();
        displays.len() == 1 && displays[0].0 == name && close(displays[0].1, level)
    };
    wait_until("the streamed display alone", || only("STREAM-1", 0.3));

    daemon.set_main(0.6);
    wait_until("the device streaming set", || {
        streamed
            .calls_to("SetBrightness")
            .last()
            .and_then(|call| call.parameters.child_value(0).get::<f64>())
            .is_some_and(|level| close(level, 0.6))
    });
    // The device's own keys.
    streamed
        .properties(STREAMED)
        .set("Brightness", 0.2.to_variant());
    wait_until("the device's level told", || only("STREAM-1", 0.2));
    assert!(close(daemon.property("Brightness").get().unwrap(), 0.2));

    drop(streamed);
    wait_until("the built-in display back", || only("eDP-1", 0.4));
}

#[test]
fn setting_an_unknown_display_fails_even_with_same_brightness() {
    let daemon = Daemon::start();
    let logind = daemon.logind();
    daemon.change_displays(|displays| {
        displays.same_brightness = true;
        displays.brightness_off = vec!["eDP-1".to_owned()];
    });
    wait_until("same_brightness config seen", || {
        daemon.property("Available").get() == Some(false)
    });
    daemon.change_displays(|displays| displays.brightness_off.clear());
    wait_until("built-in display restored", || {
        daemon.property("Available").get() == Some(true)
    });

    let error = daemon
        .connection
        .call_sync(
            Some(NAME),
            PATH,
            INTERFACE,
            "SetDisplayBrightness",
            Some(&("DP-9", 0.8_f64).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect_err("unknown display must fail");
    assert!(error.message().contains("no display DP-9"), "{error}");
    assert!(logind.calls_to("SetBrightness").is_empty());
    assert_eq!(daemon.property("Brightness").get(), Some(0.4));
}
