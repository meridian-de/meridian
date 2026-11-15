#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

use gio::prelude::*;
use meridian::{
    control::{Prioritized, Request, Response},
    settings::{Action, Shortcut, parse_accelerator},
};
use meridian_dmem::Places;
use support::{Session, Solid, bus::Bus, wait_until};

struct Tree {
    directory: tempfile::TempDir,
    places: Places,
    uid: u32,
    apps: PathBuf,
}

impl Tree {
    fn new(dmem: bool, cpu: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let uid = fs::metadata(directory.path()).unwrap().uid();
        let places = Places {
            cgroups: directory.path().join("cgroup"),
            processes: directory.path().join("proc"),
        };
        let manager = places.user_manager(uid);
        let apps = manager.join("app.slice");
        for cgroup in [
            manager.clone(),
            apps.clone(),
            manager.join("session.slice"),
            apps.join("app-a.scope"),
            apps.join("app-b.scope"),
        ] {
            fs::create_dir_all(&cgroup).unwrap();
            fs::write(cgroup.join("cgroup.subtree_control"), "").unwrap();
            fs::write(cgroup.join("cpu.uclamp.min"), "25.00").unwrap();
            if dmem {
                fs::write(cgroup.join("dmem.low"), "").unwrap();
            }
        }
        let controllers = if cpu {
            "cpu memory pids\n"
        } else {
            "memory pids\n"
        };
        fs::write(manager.join("cgroup.controllers"), controllers).unwrap();
        fs::write(
            places.cgroups.join("dmem.capacity"),
            "drm/card/vram0 1000\n",
        )
        .unwrap();
        fs::create_dir_all(places.processes.join(std::process::id().to_string())).unwrap();
        Self {
            directory,
            places,
            uid,
            apps,
        }
    }

    fn put_in(&self, name: &str) {
        let uid = self.uid;
        fs::write(
            self.places
                .processes
                .join(std::process::id().to_string())
                .join("cgroup"),
            format!(
                "0::/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/app-{name}.scope\n"
            ),
        )
        .unwrap();
    }

    fn control_cpu_of_apps(&self) {
        fs::write(self.apps.join("cgroup.subtree_control"), "cpu memory pids").unwrap();
    }

    fn unit(&self, name: &str) -> PathBuf {
        self.apps.join(format!("app-{name}.scope"))
    }

    fn session(&self, bus: Option<&Bus>) -> Session {
        let places = self.places.clone();
        let address = bus.map(|bus| bus.address.clone());
        Session::configured(|config| {
            config.cgroups = Some(places);
            if let Some(address) = address {
                config
                    .environment
                    .push(("DBUS_SESSION_BUS_ADDRESS".into(), address.into()));
            }
        })
    }
}

fn read(cgroup: &Path, file: &str) -> String {
    fs::read_to_string(cgroup.join(file)).unwrap()
}

#[track_caller]
fn wait_kept(cgroup: &Path, bytes: u32) {
    let wanted = format!("drm/card/vram0 {bytes}");
    wait_until(
        || read(cgroup, "dmem.low") == wanted,
        &format!("{wanted} kept for {}", cgroup.display()),
    );
}

fn priority(session: &Session) -> (Prioritized, Prioritized) {
    match session.request(Request::Priority) {
        Response::Priority { cpu, vram } => (cpu, vram),
        other => panic!("{other:?}"),
    }
}

fn prioritized(unit: &str, app: &str) -> Prioritized {
    Prioritized {
        supported: true,
        on: true,
        unit: Some(unit.to_owned()),
        app: Some(app.to_owned()),
    }
}

const SYSTEMD: &str = r#"<node><interface name="org.freedesktop.systemd1.Manager">
<method name="SetUnitProperties"><arg type="s" direction="in"/><arg type="b" direction="in"/>
<arg type="a(sv)" direction="in"/></method>
<method name="StartTransientUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="a(sv)" direction="in"/><arg type="a(sa(sv))" direction="in"/></method>
</interface></node>"#;

fn fake_systemd(bus: &Bus) -> mpsc::Receiver<String> {
    let (told, heard) = mpsc::channel();
    let address = bus.address.clone();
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
                .unwrap();
                let node = gio::DBusNodeInfo::for_xml(SYSTEMD).unwrap();
                let interface = node
                    .lookup_interface("org.freedesktop.systemd1.Manager")
                    .unwrap();
                let calls = told.clone();
                bus.register_object("/org/freedesktop/systemd1", &interface)
                    .method_call(move |_, _, _, _, method, arguments, invocation| {
                        if method == "StartTransientUnit" {
                            type Aux = Vec<(String, Vec<(String, glib::Variant)>)>;
                            let (unit, _, properties, _) = arguments
                                .get::<(String, String, Vec<(String, glib::Variant)>, Aux)>()
                                .unwrap();
                            let slice = properties
                                .iter()
                                .find(|(name, _)| name == "Slice")
                                .and_then(|(_, slice)| slice.get::<String>())
                                .unwrap_or_default();
                            let _ = calls.send(format!("{unit} Slice={slice}"));
                            invocation.return_value(None);
                            return;
                        }
                        let (unit, runtime, properties) = arguments
                            .get::<(String, bool, Vec<(String, glib::Variant)>)>()
                            .unwrap();
                        for (name, value) in properties {
                            let weight = value.get::<u64>().unwrap();
                            let _ = calls.send(format!("{unit} {runtime} {name}={weight}"));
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
                .unwrap();
                let _ = told.send("READY".to_owned());
                glib::MainLoop::new(Some(&context), false).run();
            })
            .unwrap();
    });
    assert_eq!(heard.recv_timeout(WAIT).unwrap(), "READY");
    heard
}

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn the_focused_apps_unit_keeps_most_of_the_graphics_memory() {
    let tree = Tree::new(true, false);
    let session = tree.session(None);
    wait_kept(&tree.apps, 1000);
    wait_kept(&tree.apps.with_file_name("session.slice"), 1000);
    // Turned on inside the user's systemd by the session, not by root.
    for cgroup in [tree.apps.parent().unwrap(), &tree.apps] {
        assert_eq!(read(cgroup, "cgroup.subtree_control"), "+dmem");
    }

    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    wait_kept(&tree.unit("a"), 900);
    tree.put_in("b");
    let (_b, _) = session.open_window(Solid::new("b", 0x0000FF));
    wait_kept(&tree.unit("b"), 900);
    wait_kept(&tree.unit("a"), 0);
    assert_eq!(priority(&session).1, prioritized("app-b.scope", "b"));

    session.change_settings(|desktop| desktop.behaviour.vram_for_focused_app = false);
    wait_kept(&tree.unit("b"), 0);
    assert_eq!(
        priority(&session).1,
        Prioritized {
            supported: true,
            ..Prioritized::default()
        }
    );
}

#[test]
fn an_app_moved_into_its_unit_after_its_window_is_focused_is_put_first() {
    let tree = Tree::new(true, false);
    let session = tree.session(None);
    // In no unit yet, as an app is until it is moved into one once started.
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    tree.put_in("a");
    wait_kept(&tree.unit("a"), 900);
}

#[test]
fn without_the_system_service_no_graphics_memory_is_kept() {
    let tree = Tree::new(false, false);
    let session = tree.session(None);
    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    let (cpu, vram) = priority(&session);
    assert!(!cpu.supported && !vram.supported, "{cpu:?} {vram:?}");
    assert_eq!(vram.unit, None);
    for cgroup in [tree.apps.parent().unwrap(), &tree.apps] {
        assert_eq!(read(cgroup, "cgroup.subtree_control"), "");
    }
}

#[test]
fn the_focused_apps_unit_weighs_most_on_the_cpu() {
    let tree = Tree::new(false, true);
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let heard = fake_systemd(&bus);
    let session = tree.session(Some(&bus));
    let next = || heard.recv_timeout(WAIT).expect("a weight set");

    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    assert_eq!(next(), "app-a.scope true CPUWeight=400");
    tree.put_in("b");
    let (_b, _) = session.open_window(Solid::new("b", 0x0000FF));
    // Unset, which gives it systemd's default back.
    assert_eq!(next(), format!("app-a.scope true CPUWeight={}", u64::MAX));
    assert_eq!(next(), "app-b.scope true CPUWeight=400");
    assert_eq!(priority(&session).0, prioritized("app-b.scope", "b"));

    session.change_settings(|desktop| desktop.behaviour.cpu_for_focused_app = false);
    assert_eq!(next(), format!("app-b.scope true CPUWeight={}", u64::MAX));
    let (cpu, _) = priority(&session);
    assert!(cpu.supported && !cpu.on && cpu.unit.is_none(), "{cpu:?}");
}

/// Where a weighted unit's weight from before is kept.
const BEFORE: &str = "user.meridian.cpu-weight";

fn kept_before(cgroup: &Path) -> Option<String> {
    let mut before = [0; 20];
    let length = rustix::fs::getxattr(cgroup, BEFORE, &mut before[..]).ok()?;
    Some(String::from_utf8_lossy(&before[..length]).into_owned())
}

fn inactive_since(cgroup: &Path) -> Option<i64> {
    let mut since = [0; 24];
    let length = rustix::fs::getxattr(cgroup, "user.xdg.inactive-since", &mut since[..]).ok()?;
    std::str::from_utf8(&since[..length]).ok()?.parse().ok()
}

#[test]
fn the_unit_in_use_is_marked_for_resource_daemons() {
    let tree = Tree::new(false, true);
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let heard = fake_systemd(&bus);
    let session = tree.session(Some(&bus));
    let next = || heard.recv_timeout(WAIT).expect("a weight set");

    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    assert_eq!(next(), "app-a.scope true CPUWeight=400");
    wait_until(
        || inactive_since(&tree.unit("a")) == Some(-1),
        "a marked in use",
    );
    tree.put_in("b");
    let (_b, _) = session.open_window(Solid::new("b", 0x0000FF));
    next();
    next();
    wait_until(
        || inactive_since(&tree.unit("b")) == Some(-1),
        "b marked in use",
    );
    assert!(inactive_since(&tree.unit("a")).is_some_and(|since| since > 0));
}

#[test]
fn a_unit_has_its_own_weight_back_once_its_app_loses_the_focus() {
    let tree = Tree::new(false, true);
    fs::write(tree.unit("a").join("cpu.weight"), "50\n").unwrap();
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let heard = fake_systemd(&bus);
    let session = tree.session(Some(&bus));
    let next = || heard.recv_timeout(WAIT).expect("a weight set");

    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    assert_eq!(next(), "app-a.scope true CPUWeight=400");
    assert_eq!(kept_before(&tree.unit("a")).as_deref(), Some("50"));
    tree.put_in("b");
    let (_b, _) = session.open_window(Solid::new("b", 0x0000FF));
    assert_eq!(next(), "app-a.scope true CPUWeight=50");
    assert_eq!(next(), "app-b.scope true CPUWeight=400");
    assert_eq!(kept_before(&tree.unit("a")), None);
}

#[test]
fn a_unit_left_weighted_by_a_meridian_before_has_its_weight_back() {
    let tree = Tree::new(false, true);
    rustix::fs::setxattr(
        tree.unit("b"),
        BEFORE,
        b"50",
        rustix::fs::XattrFlags::CREATE,
    )
    .unwrap();
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let heard = fake_systemd(&bus);
    let _session = tree.session(Some(&bus));
    assert_eq!(
        heard.recv_timeout(WAIT).expect("a weight set"),
        "app-b.scope true CPUWeight=50"
    );
    wait_until(
        || kept_before(&tree.unit("b")).is_none(),
        "the weight from before let go of",
    );
}

#[test]
fn memory_kept_by_a_meridian_before_is_taken_back() {
    let tree = Tree::new(true, false);
    fs::write(tree.unit("a").join("dmem.low"), "drm/card/vram0 900").unwrap();
    let _session = tree.session(None);
    wait_kept(&tree.unit("a"), 0);
}

#[test]
fn without_the_session_bus_no_cpu_is_prioritized() {
    let tree = Tree::new(false, true);
    let session = Session::configured(|config| {
        config.cgroups = Some(tree.places.clone());
        let nowhere = tree.directory.path().join("no-bus");
        config.environment.push((
            "DBUS_SESSION_BUS_ADDRESS".into(),
            format!("unix:path={}", nowhere.display()).into(),
        ));
    });
    wait_until(
        || !priority(&session).0.supported,
        "CPU told as not supported",
    );
}

#[test]
fn a_program_a_shortcut_starts_runs_in_a_scope_of_its_own() {
    let tree = Tree::new(false, true);
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let heard = fake_systemd(&bus);
    let session = tree.session(Some(&bus));
    session.change_settings(|desktop| {
        let (modifiers, keysym) = parse_accelerator("<Super>b").unwrap();
        desktop.input.shortcuts.push(Shortcut {
            modifiers,
            keysym,
            action: Action::Command("/usr/bin/true --and-more".to_owned()),
        });
    });
    session.chord(&["Super_L", "b"]);
    let started = heard.recv_timeout(WAIT).expect("a unit started");
    let pid = started
        .strip_prefix("app-meridian-true-")
        .and_then(|rest| rest.strip_suffix(".scope Slice=app.slice"))
        .unwrap_or_else(|| panic!("{started}"));
    assert!(pid.parse::<u32>().is_ok(), "{started}");
}

#[track_caller]
fn wait_clamp(cgroup: &Path, clamp: &str) {
    wait_until(
        || read(cgroup, "cpu.uclamp.min") == clamp,
        &format!("a clamp of {clamp} on {}", cgroup.display()),
    );
}

#[test]
fn the_focused_apps_unit_and_app_slice_are_clamped_up_and_given_theirs_back() {
    let tree = Tree::new(false, true);
    tree.control_cpu_of_apps();
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let heard = fake_systemd(&bus);
    let session = tree.session(Some(&bus));
    let next = || heard.recv_timeout(WAIT).expect("a weight set");

    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    next();
    wait_clamp(&tree.unit("a"), "50");
    wait_clamp(&tree.apps, "50");
    tree.put_in("b");
    let (_b, _) = session.open_window(Solid::new("b", 0x0000FF));
    next();
    next();
    wait_clamp(&tree.unit("b"), "50");
    wait_clamp(&tree.unit("a"), "25.00");
    wait_clamp(&tree.apps, "50");

    session.change_settings(|desktop| desktop.behaviour.cpu_for_focused_app = false);
    next();
    wait_clamp(&tree.unit("b"), "25.00");
    wait_clamp(&tree.apps, "25.00");
}

#[test]
fn without_the_cpu_controller_below_app_slice_no_clamp_is_lifted() {
    let tree = Tree::new(false, true);
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let heard = fake_systemd(&bus);
    let session = tree.session(Some(&bus));
    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    assert_eq!(
        heard.recv_timeout(WAIT).expect("a weight set"),
        "app-a.scope true CPUWeight=400"
    );
    std::thread::sleep(Duration::from_millis(200));
    // The apps would run at app.slice's clamp.
    assert_eq!(read(&tree.apps, "cpu.uclamp.min"), "25.00");
    assert_eq!(read(&tree.unit("a"), "cpu.uclamp.min"), "25.00");
}

const PROFILES: &str = r#"<node><interface name="org.freedesktop.UPower.PowerProfiles">
  <property name="ActiveProfile" type="s" access="read"/>
</interface></node>"#;

#[test]
fn on_power_saver_no_clamp_is_lifted() {
    let tree = Tree::new(false, true);
    tree.control_cpu_of_apps();
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let system = Bus::start(&tree.directory.path().join("system"));
    let profiles = meridian_testing::Service::builder("org.freedesktop.UPower.PowerProfiles")
        .object_with_properties(
            "/org/freedesktop/UPower/PowerProfiles",
            PROFILES,
            &[("ActiveProfile", "power-saver".to_variant())],
            |_, _| Ok(None),
        )
        .start(&system.address);
    let heard = fake_systemd(&bus);
    let places = tree.places.clone();
    let (address, system_address) = (bus.address.clone(), system.address.clone());
    let session = Session::configured(|config| {
        config.cgroups = Some(places);
        config
            .environment
            .push(("DBUS_SESSION_BUS_ADDRESS".into(), address.into()));
        config
            .environment
            .push(("DBUS_SYSTEM_BUS_ADDRESS".into(), system_address.into()));
    });
    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    heard.recv_timeout(WAIT).expect("a weight set");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(read(&tree.unit("a"), "cpu.uclamp.min"), "25.00");

    profiles
        .properties("/org/freedesktop/UPower/PowerProfiles")
        .set("ActiveProfile", "balanced".to_variant());
    wait_clamp(&tree.unit("a"), "50");
    wait_clamp(&tree.apps, "50");
    profiles
        .properties("/org/freedesktop/UPower/PowerProfiles")
        .set("ActiveProfile", "power-saver".to_variant());
    wait_clamp(&tree.unit("a"), "25.00");
    wait_clamp(&tree.apps, "25.00");
}
