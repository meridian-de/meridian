//! `meridian --session`, as a display manager starts it, with a D-Bus session
//! bus of its own and two directories of configuration standing in for the
//! user's and the system's.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use gio::prelude::*;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(10);

#[path = "support/bus.rs"]
mod bus;

use bus::{Bus, Killed};

struct Desktop {
    meridian: Killed,
    bus: Bus,
    directory: TempDir,
}

impl Desktop {
    fn start(entries: &[(&str, &str, &str)], prepare: impl FnOnce(&Path, &Bus)) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for (dir, file, entry) in entries {
            let autostart = root.join(dir).join("autostart");
            fs::create_dir_all(&autostart).unwrap();
            fs::write(autostart.join(format!("{file}.desktop")), entry).unwrap();
        }
        let bus = Bus::start(root);
        prepare(root, &bus);
        let meridian = Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args([
                "--session",
                "--headless",
                "--output-size",
                "640x480",
                "--control",
            ])
            .arg(root.join("control.sock"))
            .env("XDG_RUNTIME_DIR", root)
            .env("XDG_CONFIG_HOME", root.join("home"))
            .env(
                "XDG_CONFIG_DIRS",
                format!(
                    "{}:{}",
                    root.join("first").display(),
                    root.join("second").display()
                ),
            )
            .env("XDG_CURRENT_DESKTOP", "")
            .env("GSETTINGS_SCHEMA_DIR", root.join("schemas"))
            .env(
                "XDG_DATA_DIRS",
                concat!(env!("CARGO_MANIFEST_DIR"), "/../../data:/usr/share"),
            )
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env("GSETTINGS_BACKEND", "memory")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("XDG_SESSION_DESKTOP")
            .env_remove("DESKTOP_SESSION")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs");
        Self {
            meridian: Killed(meridian),
            bus,
            directory,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn wayland_display(&self) -> String {
        wait_until(|| self.socket().is_some(), "the Wayland socket");
        self.socket().unwrap()
    }

    fn socket(&self) -> Option<String> {
        fs::read_dir(self.directory.path())
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .find(|name| {
                name.starts_with("wayland-")
                    && Path::new(name)
                        .extension()
                        .is_none_or(|extension| extension != "lock")
            })
    }

    fn ask(&self, request: &str) -> serde_json::Value {
        let control = self.path("control.sock");
        wait_until(|| control.exists(), "the control socket");
        let mut stream = UnixStream::connect(&control).unwrap();
        stream.write_all(format!("{request}\n").as_bytes()).unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn quit(&mut self) {
        let control = self.path("control.sock");
        wait_until(|| control.exists(), "the control socket");
        let mut stream = UnixStream::connect(&control).unwrap();
        stream.write_all(b"quit\n").unwrap();
        let mut line = String::new();
        let _ = BufReader::new(stream).read_line(&mut line);
        let deadline = Instant::now() + WAIT;
        while self.meridian.0.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "meridian never quit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn wait_until(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + WAIT;
    while !condition() {
        assert!(Instant::now() < deadline, "never got {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn entry(command: &str, extra: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName=Test\nExec=/bin/sh -c '{command}'\n{extra}\n")
}

#[test]
fn the_autostart_programs_for_this_desktop_start() {
    let directory = tempfile::tempdir().unwrap();
    let ran = directory.path().join("ran");
    let run = |name: &str| format!("echo {name} >> {}", ran.display());
    let entries = [
        (
            "first",
            "shown",
            entry(&run("shown"), "OnlyShowIn=meridian;"),
        ),
        (
            "first",
            "elsewhere",
            entry(&run("elsewhere"), "OnlyShowIn=Other;"),
        ),
        ("first", "hidden", entry(&run("hidden"), "Hidden=true")),
        (
            "first",
            "missing",
            entry(&run("missing"), "TryExec=/nonexistent/program"),
        ),
        ("first", "overridden", entry(&run("replacement"), "")),
        ("second", "overridden", entry(&run("overridden"), "")),
        ("second", "brief", entry(&run("brief"), "")),
    ];
    let entries: Vec<(&str, &str, &str)> = entries
        .iter()
        .map(|(dir, file, entry)| (*dir, *file, entry.as_str()))
        .collect();
    let desktop = Desktop::start(&entries, |_, _| {});
    let lines = || -> Vec<String> {
        let mut lines: Vec<String> = fs::read_to_string(&ran)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        lines.sort();
        lines
    };
    wait_until(|| lines().len() >= 3, "the programs run");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(lines(), ["brief", "replacement", "shown"]);

    let pid = desktop.meridian.0.id().to_string();
    let zombies: Vec<String> = fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let stat = fs::read_to_string(entry.ok()?.path().join("stat")).ok()?;
            let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
            (fields.first() == Some(&"Z") && fields.get(1) == Some(&pid.as_str()))
                .then(|| stat.clone())
        })
        .collect();
    assert_eq!(zombies, Vec::<String>::new());
}

#[test]
fn an_autostart_program_runs_in_a_scope_of_its_own() {
    let (tx, rx) = mpsc::channel();
    let entries = [("first", "org.example.Starter", entry("true", ""))];
    let entries: Vec<(&str, &str, &str)> = entries
        .iter()
        .map(|(dir, file, entry)| (*dir, *file, entry.as_str()))
        .collect();
    let _desktop = Desktop::start(&entries, |_, bus| {
        tx.send(fake_systemd(&bus.address, &[])).unwrap();
    });
    let heard = rx.recv().unwrap();
    let mut scopes = Vec::new();
    while let Ok(call) = heard.recv_timeout(WAIT) {
        if call.starts_with("StartTransientUnit") {
            let last = call.contains("org.example.Starter");
            scopes.push(call);
            if last {
                break;
            }
        }
    }
    let [scope] = scopes.as_slice() else {
        panic!("scopes asked for: {scopes:?}");
    };
    let pid = scope
        .strip_prefix("StartTransientUnit app-meridian-org.example.Starter-")
        .and_then(|rest| rest.strip_suffix(".scope fail"))
        .expect(scope);
    assert!(pid.parse::<u32>().is_ok(), "{scope}");
}

#[test]
fn what_the_bus_starts_finds_the_session() {
    let (tx, rx) = mpsc::channel();
    let desktop = Desktop::start(&[], |root, bus| {
        fs::write(
            bus.services.join("org.meridian.test.Probe.service"),
            format!(
                "[D-BUS Service]\nName=org.meridian.test.Probe\n\
                 Exec=/bin/sh -c 'echo $WAYLAND_DISPLAY $XDG_CURRENT_DESKTOP \
                 $DESKTOP_SESSION $XCURSOR_SIZE > {}'\n",
                root.join("found").display()
            ),
        )
        .unwrap();
        tx.send(fake_systemd(&bus.address, &[])).unwrap();
    });
    let heard = rx.recv().unwrap();
    // Told after the bus is.
    let set = heard.recv_timeout(WAIT).expect("SetEnvironment");
    assert!(set.starts_with("SetEnvironment"), "{set}");
    let _ = Command::new("dbus-send")
        .arg(format!("--bus={}", desktop.bus.address))
        .args([
            "--type=method_call",
            "--dest=org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus.StartServiceByName",
            "string:org.meridian.test.Probe",
            "uint32:0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let found = desktop.path("found");
    wait_until(|| found.exists(), "the probe run");
    let found = fs::read_to_string(&found).unwrap();
    let words: Vec<&str> = found.split_whitespace().collect();
    assert_eq!(
        words[..3],
        [desktop.wayland_display().as_str(), "meridian", "meridian"]
    );
    assert!(
        words.get(3).is_some_and(|size| size.parse::<u32>().is_ok()),
        "no cursor size in {found}"
    );
}

fn told_systemd(prepare: impl FnOnce(&Path)) -> (Desktop, String) {
    let (tx, rx) = mpsc::channel();
    let desktop = Desktop::start(&[], |root, bus| {
        prepare(root);
        tx.send(fake_systemd(&bus.address, &[])).unwrap();
    });
    let heard = rx.recv().unwrap();
    let set = std::iter::from_fn(|| heard.recv_timeout(WAIT).ok())
        .find(|call| call.starts_with("SetEnvironment"))
        .expect("SetEnvironment");
    (desktop, set)
}

fn ssh_socket_unit(root: &Path) -> PathBuf {
    let units = root.join("home/systemd/user");
    fs::create_dir_all(&units).unwrap();
    units.join("meridian-keyring-ssh.socket")
}

#[test]
fn ssh_finds_the_keyrings_agent_before_it_listens() {
    let (desktop, set) = told_systemd(|root| {
        fs::write(ssh_socket_unit(root), "[Socket]\n").unwrap();
    });
    let agent = desktop.path("meridian/keyring/ssh");
    assert!(
        set.contains(&format!(" SSH_AUTH_SOCK={}", agent.display())),
        "{set}"
    );
}

#[test]
fn a_masked_agent_is_not_given_to_ssh() {
    let (_desktop, set) = told_systemd(|root| {
        std::os::unix::fs::symlink("/dev/null", ssh_socket_unit(root)).unwrap();
    });
    assert!(!set.contains("SSH_AUTH_SOCK="), "{set}");
}

const SYSTEMD: &str = r#"<node><interface name="org.freedesktop.systemd1.Manager">
<method name="SetEnvironment"><arg type="as" direction="in"/></method>
<method name="UnsetEnvironment"><arg type="as" direction="in"/></method>
<method name="StartUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="o" direction="out"/></method>
<method name="StopUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="o" direction="out"/></method>
<method name="StartTransientUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="a(sv)" direction="in"/><arg type="a(sa(sv))" direction="in"/>
<arg type="o" direction="out"/></method>
<property name="Environment" type="as" access="read"/>
</interface></node>"#;

/// Stands in for systemd's manager on the bus, once it has the name,
/// telling what it is asked, its environment `environment` until it is
/// set otherwise.
fn fake_systemd(address: &str, environment: &[&str]) -> mpsc::Receiver<String> {
    let (told, heard) = mpsc::channel();
    let address = address.to_owned();
    let environment: Vec<String> = environment.iter().map(|&set| set.to_owned()).collect();
    std::thread::spawn(move || {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let bus = gio::DBusConnection::for_address_sync(
                    &address,
                    gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                    None,
                    gio::Cancellable::NONE,
                )
                .expect("the bus");
                let node = gio::DBusNodeInfo::for_xml(SYSTEMD).unwrap();
                let interface = node
                    .lookup_interface("org.freedesktop.systemd1.Manager")
                    .unwrap();
                let calls = told.clone();
                let environment = std::rc::Rc::new(std::cell::RefCell::new(environment));
                let read = std::rc::Rc::clone(&environment);
                bus.register_object("/org/freedesktop/systemd1", &interface)
                    .property(move |_, _, _, _, _| read.borrow().to_variant())
                    .method_call(move |_, _, _, _, method, arguments, invocation| {
                        let unit_and_mode = (method == "StartTransientUnit")
                            .then(|| {
                                Some((
                                    arguments.try_child_value(0)?.get::<String>()?,
                                    arguments.try_child_value(1)?.get::<String>()?,
                                ))
                            })
                            .flatten()
                            .or_else(|| arguments.get::<(String, String)>());
                        if let Some((unit, mode)) = unit_and_mode {
                            let _ = calls.send(format!("{method} {unit} {mode}"));
                            let job = glib::variant::ObjectPath::try_from(
                                "/org/freedesktop/systemd1/job/1",
                            )
                            .unwrap();
                            invocation.return_value(Some(&(job,).to_variant()));
                            return;
                        }
                        let (names,): (Vec<String>,) = arguments.get().unwrap_or_default();
                        let _ = calls.send(format!("{method} {}", names.join(" ")));
                        let mut environment = environment.borrow_mut();
                        for name in &names {
                            let variable = name.split_once('=').map_or(name.as_str(), |(n, _)| n);
                            environment.retain(|set| {
                                set.split_once('=').map(|(n, _)| n) != Some(variable)
                            });
                            if method == "SetEnvironment" {
                                environment.push(name.clone());
                            }
                        }
                        invocation.return_value(None);
                    })
                    .build()
                    .unwrap();
                bus.call_sync(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "RequestName",
                    Some(&("org.freedesktop.systemd1", 4_u32).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                    gio::Cancellable::NONE,
                )
                .expect("the systemd name");
                let _ = told.send("READY".to_owned());
                glib::MainLoop::new(Some(&context), false).run();
            })
            .unwrap();
    });
    assert_eq!(heard.recv_timeout(WAIT).unwrap(), "READY");
    heard
}

#[test]
fn systemd_is_told_of_the_session_starts_it_and_forgets_it_after() {
    let (tx, rx) = mpsc::channel();
    let mut desktop = Desktop::start(&[], |_, bus| {
        tx.send(fake_systemd(&bus.address, &[])).unwrap();
    });
    let heard = rx.recv().unwrap();
    let set = heard.recv_timeout(WAIT).expect("SetEnvironment");
    let display = desktop.wayland_display();
    assert!(
        set.starts_with(&format!(
            "SetEnvironment WAYLAND_DISPLAY={display} DISPLAY=:"
        )) && set.contains(
            " XDG_CURRENT_DESKTOP=meridian XDG_SESSION_DESKTOP=meridian \
             XDG_SESSION_TYPE=wayland MERIDIAN_SOCKET="
        ),
        "{set}"
    );
    assert!(
        set.contains(" DESKTOP_SESSION=meridian XCURSOR_THEME=") && set.contains(" XCURSOR_SIZE="),
        "{set}"
    );
    assert_eq!(
        heard.recv_timeout(WAIT).expect("StartUnit"),
        "StartUnit meridian-session.target replace"
    );
    desktop.quit();
    assert_eq!(
        heard.recv_timeout(WAIT).expect("StopUnit"),
        "StopUnit meridian-session.target replace"
    );
    // Where meridian-keyring is installed the session points ssh at its
    // agent too, and takes that back with the rest.
    let agent = if set.contains(" SSH_AUTH_SOCK=") {
        " SSH_AUTH_SOCK"
    } else {
        ""
    };
    assert_eq!(
        heard.recv_timeout(WAIT).expect("UnsetEnvironment"),
        format!(
            "UnsetEnvironment WAYLAND_DISPLAY DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_DESKTOP \
             XDG_SESSION_TYPE MERIDIAN_SOCKET DESKTOP_SESSION XCURSOR_THEME XCURSOR_SIZE{agent}"
        )
    );
}

#[test]
fn what_systemd_starts_finds_the_accent_icons_first_then_its_own_directories() {
    let (tx, rx) = mpsc::channel();
    let mut desktop = Desktop::start(&[], |_, bus| {
        let systemd = fake_systemd(
            &bus.address,
            &["XDG_DATA_DIRS=/opt/exports/share:/usr/share"],
        );
        tx.send(systemd).unwrap();
    });
    let heard = rx.recv().unwrap();
    let set = heard.recv_timeout(WAIT).expect("SetEnvironment");
    let base = desktop.path("meridian");
    assert!(
        set.contains(&format!(
            " XDG_DATA_DIRS={}:/opt/exports/share:/usr/share",
            base.display()
        )),
        "{set}"
    );
    assert_eq!(
        heard.recv_timeout(WAIT).expect("StartUnit"),
        "StartUnit meridian-session.target replace"
    );
    let folder = base.join("icons/Meridian/scalable/places/folder.svg");
    wait_until(
        || fs::read_to_string(&folder).is_ok_and(|icon| icon.contains("!important")),
        "the folder copied in the accent",
    );
    desktop.quit();
    assert_eq!(
        heard.recv_timeout(WAIT).expect("StopUnit"),
        "StopUnit meridian-session.target replace"
    );
    let unset = heard.recv_timeout(WAIT).expect("UnsetEnvironment");
    assert!(
        unset.starts_with("UnsetEnvironment ") && !unset.contains("XDG_DATA_DIRS"),
        "{unset}"
    );
    assert_eq!(
        heard.recv_timeout(WAIT).expect("the directories set back"),
        "SetEnvironment XDG_DATA_DIRS=/opt/exports/share:/usr/share"
    );
}

#[test]
fn the_desktops_own_defaults_are_the_compositors_too() {
    let desktop = Desktop::start(&[], |root, _| {
        let schemas = root.join("schemas");
        fs::create_dir(&schemas).unwrap();
        // The system's schemas, with Meridian's and its defaults as they
        // are in the tree.
        for directory in [
            Path::new("/usr/share/glib-2.0/schemas"),
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data")),
        ] {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy();
                if [".gschema.xml", ".enums.xml", ".gschema.override"]
                    .iter()
                    .any(|kind| name.ends_with(kind))
                {
                    fs::copy(&path, schemas.join(&*name)).unwrap();
                }
            }
        }
        let compiled = Command::new("glib-compile-schemas")
            .arg(&schemas)
            .status()
            .unwrap();
        assert!(compiled.success(), "glib-compile-schemas: {compiled}");
    });
    let style = desktop.ask("style");
    assert_eq!(style["icon"], "Meridian", "{style}");
    assert_eq!(style["sound"], "Meridian", "{style}");
}
