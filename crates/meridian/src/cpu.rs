//! CPU time weighted toward the app in use, runtime slice weights and memory
//! floors for `session.slice` and `background.slice`, and `cpu.uclamp.min`
//! floors for the focused app and Meridian's interactive UI services.

mod slices;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use meridian_dmem::{CLAMP_BEFORE, FOCUSED_UCLAMP_MIN, Places};
use rustix::fs::XattrFlags;
use slices::{SlicePolicy, SliceWatcher, restore_left_apps};
use tracing::{info, warn};
use zbus::{
    blocking::{Connection, fdo::PropertiesProxy, proxy},
    zvariant::{OwnedValue, Value},
};

use crate::session;

const WEIGHT: u64 = 400;

const DEFAULT: u64 = 100;
const UNSET: u64 = u64::MAX;

/// Maximum directory depth walked below `app.slice` when cleaning up stale
/// clamps from a previous session.
const MAX_CGROUP_DEPTH: usize = 4;

const BUS_RETRIES: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];

const BEFORE: &str = "user.meridian.cpu-weight";
const INACTIVE_SINCE: &str = "user.xdg.inactive-since";

const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";

/// Focused app target: top systemd unit name under `app.slice` and the
/// relative cgroup path down to the process's actual leaf cgroup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub unit: String,
    pub cgroup: PathBuf,
}

enum Event {
    Weigh(Option<Target>),
    Saving(bool),
    SessionChanged,
    Shutdown,
}

pub struct Cpu {
    teller: mpsc::Sender<Event>,
    weighted: Option<Target>,
    reachable: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Cpu {
    /// Weighs CPU time toward the focused app and Meridian's session slices
    /// where the user's systemd delegates the cpu controller.
    pub fn start(
        places: &Places,
        uid: u32,
        address: Option<String>,
        system: Option<String>,
    ) -> Option<Self> {
        if !places.weighs_cpu(uid) {
            info!("CPU is not prioritized: the user's systemd has no cpu controller");
            return None;
        }
        let manager = places.user_manager(uid);
        let follows_profile = system.is_some() || *places == Places::system();
        let (teller, told) = mpsc::channel();
        let sender = teller.clone();
        let reachable = Arc::new(AtomicBool::new(true));
        let status = Arc::clone(&reachable);
        let worker = thread::Builder::new()
            .name("cpu".to_owned())
            .spawn(move || {
                run_worker(
                    &manager,
                    address.as_deref(),
                    system.as_deref(),
                    follows_profile,
                    sender,
                    &told,
                    &status,
                );
            })
            .ok()?;
        Some(Self {
            teller,
            weighted: None,
            reachable,
            worker: Some(worker),
        })
    }

    /// Weights `target` under `app.slice` and restores the previous unit.
    pub fn weigh_for(&mut self, target: Option<Target>) {
        if target == self.weighted {
            return;
        }
        self.weighted.clone_from(&target);
        let _ = self.teller.send(Event::Weigh(target));
    }

    /// Whether updates reach the user's systemd over the session bus.
    pub fn reachable(&self) -> bool {
        self.reachable.load(Ordering::Relaxed)
    }

    /// The unit currently weighted.
    pub fn weighted(&self) -> Option<&str> {
        self.weighted.as_ref().map(|target| target.unit.as_str())
    }
}

impl Drop for Cpu {
    fn drop(&mut self) {
        let _ = self.teller.send(Event::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run_worker(
    manager: &Path,
    address: Option<&str>,
    system: Option<&str>,
    follows_profile: bool,
    sender: mpsc::Sender<Event>,
    told: &mpsc::Receiver<Event>,
    reachable: &AtomicBool,
) {
    let Some((bus, pending)) = connect_session_bus(address, told, reachable) else {
        return;
    };
    let apps = manager.join("app.slice");
    restore_left_apps(&bus, &apps);
    let system_bus = follows_profile
        .then(|| session::system_bus(system))
        .flatten();
    let saving = system_bus.as_ref().is_some_and(power_saver);
    if let Some(system_bus) = &system_bus {
        follow_profile(system_bus, sender.clone());
    }
    let mut slices = SlicePolicy::new(manager);
    slices.start(&bus, saving);
    let watcher = SliceWatcher::start(manager.to_owned(), slices.session_path().to_owned(), sender);

    let mut teller = Teller {
        bus,
        apps,
        slices,
        saving,
        weighted: None,
    };
    if let Some(target) = pending {
        teller.weigh_for(Some(target));
    }
    for event in told {
        match event {
            Event::Weigh(target) => teller.weigh_for(target),
            Event::Saving(saving) => teller.profile_told(saving),
            Event::SessionChanged => teller.slices.sync(&teller.bus, teller.saving),
            Event::Shutdown => break,
        }
    }
    drop(watcher);
    teller.shutdown();
}

fn connect_session_bus(
    address: Option<&str>,
    told: &mpsc::Receiver<Event>,
    reachable: &AtomicBool,
) -> Option<(Connection, Option<Target>)> {
    if let Some(bus) = session::bus(address) {
        return Some((bus, None));
    }
    reachable.store(false, Ordering::Relaxed);
    let mut pending = None;
    for wait in BUS_RETRIES {
        let deadline = std::time::Instant::now() + wait;
        while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
            match told.recv_timeout(left) {
                Ok(Event::Weigh(target)) => pending = target,
                Ok(Event::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Ok(Event::Saving(_) | Event::SessionChanged) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => break,
            }
        }
        if let Some(bus) = session::bus(address) {
            reachable.store(true, Ordering::Relaxed);
            return Some((bus, pending));
        }
    }
    None
}

struct Teller {
    bus: Connection,
    apps: PathBuf,
    slices: SlicePolicy,
    saving: bool,
    weighted: Option<Target>,
}

impl Teller {
    fn weigh_for(&mut self, next: Option<Target>) {
        let previous = self.weighted.take();
        match (previous, next) {
            (Some(prev), Some(next)) => {
                if prev.unit != next.unit {
                    weigh(&self.bus, &self.apps, &next.unit);
                }
                if !self.saving {
                    self.boost_app(&next.cgroup);
                }
                if prev.cgroup != next.cgroup && !self.saving {
                    lower_chain(&self.apps, &prev.cgroup, Some(&next.cgroup));
                }
                if prev.unit != next.unit {
                    give_back(&self.bus, &self.apps, &prev.unit);
                }
                self.weighted = Some(next);
            }
            (None, Some(next)) => {
                weigh(&self.bus, &self.apps, &next.unit);
                if !self.saving {
                    self.boost_app(&next.cgroup);
                }
                self.weighted = Some(next);
            }
            (Some(prev), None) => {
                if !self.saving {
                    lower(&self.apps);
                    lower_chain(&self.apps, &prev.cgroup, None);
                }
                give_back(&self.bus, &self.apps, &prev.unit);
            }
            (None, None) => {}
        }
    }

    fn profile_told(&mut self, saving: bool) {
        if saving == self.saving {
            return;
        }
        self.saving = saving;
        self.slices.sync_uclamp(saving);
        if let Some(target) = self.weighted.clone() {
            if saving {
                lower(&self.apps);
                lower_chain(&self.apps, &target.cgroup, None);
            } else {
                self.boost_app(&target.cgroup);
            }
        }
    }

    fn shutdown(&mut self) {
        self.weigh_for(None);
        self.slices.restore(&self.bus);
    }

    /// Lifts `cpu.uclamp.min` along every cgroup from `app.slice` down to the
    /// process's leaf cgroup where the parent delegates the `cpu` controller.
    fn boost_app(&self, relative: &Path) {
        if !controls_cpu_below(&self.apps) {
            return;
        }
        let mut parent = self.apps.clone();
        for component in relative.components() {
            let child = parent.join(component);
            if !controls_cpu_below(&parent) {
                break;
            }
            lift(&child);
            parent = child;
        }
        lift(&self.apps);
    }
}

fn lower_chain(apps: &Path, relative: &Path, keep: Option<&Path>) {
    let shared = keep.map_or(0, |kept| {
        relative
            .components()
            .zip(kept.components())
            .take_while(|(a, b)| a == b)
            .count()
    });
    let mut chain = Vec::new();
    let mut current = apps.to_owned();
    for component in relative.components() {
        current = current.join(component);
        chain.push(current.clone());
    }
    for cgroup in chain.into_iter().skip(shared).rev() {
        lower(&cgroup);
    }
}

fn follow_profile(bus: &Connection, teller: mpsc::Sender<Event>) {
    let Some(changes) = profile_changes(bus) else {
        return;
    };
    let followed = thread::Builder::new()
        .name("cpu profile".to_owned())
        .spawn(move || {
            forward_profile_changes(changes, |saving| teller.send(Event::Saving(saving)).is_ok());
        });
    if let Err(error) = followed {
        warn!("the power profile is not followed: {error}");
    }
}

/// Watches the system power profile on a background thread and invokes
/// `on_change` initially and whenever `ActiveProfile` enters or leaves
/// `power-saver`. Stops when `on_change` returns `false`.
pub fn watch_power_saver(mut on_change: impl FnMut(bool) -> bool + Send + 'static) {
    let spawned = thread::Builder::new()
        .name("power profile".to_owned())
        .spawn(move || {
            let Some(bus) = session::system_bus(None) else {
                return;
            };
            if !on_change(power_saver(&bus)) {
                return;
            }
            if let Some(changes) = profile_changes(&bus) {
                forward_profile_changes(changes, on_change);
            }
        });
    if let Err(error) = spawned {
        warn!("the display power profile is not followed: {error}");
    }
}

fn profile_changes(bus: &Connection) -> Option<zbus::blocking::fdo::PropertiesChangedIterator> {
    PropertiesProxy::builder(bus)
        .destination(PROFILES)
        .and_then(|builder| builder.path(PROFILES_PATH))
        .and_then(proxy::Builder::build)
        .and_then(|proxy| proxy.receive_properties_changed())
        .inspect_err(|error| warn!("the power profile is not followed: {error}"))
        .ok()
}

fn forward_profile_changes(
    changes: zbus::blocking::fdo::PropertiesChangedIterator,
    mut on_change: impl FnMut(bool) -> bool,
) {
    for change in changes {
        let saving = change
            .args()
            .ok()
            .filter(|args| args.interface_name() == PROFILES)
            .and_then(|args| {
                args.changed_properties()
                    .get("ActiveProfile")
                    .and_then(|value| <&str>::try_from(value).ok())
                    .map(|profile| profile == "power-saver")
            });
        if let Some(saving) = saving
            && !on_change(saving)
        {
            return;
        }
    }
}

fn power_saver(bus: &Connection) -> bool {
    bus.call_method(
        Some(PROFILES),
        PROFILES_PATH,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(PROFILES, "ActiveProfile"),
    )
    .and_then(|reply| reply.body().deserialize::<OwnedValue>())
    .ok()
    .and_then(|profile| String::try_from(profile).ok())
    .is_some_and(|profile| profile == "power-saver")
}

pub(super) fn controls_cpu_below(cgroup: &Path) -> bool {
    fs::read_to_string(cgroup.join("cgroup.subtree_control"))
        .is_ok_and(|controllers| controllers.split_whitespace().any(|name| name == "cpu"))
}

fn clamp_of(cgroup: &Path) -> Option<f64> {
    let clamp = fs::read_to_string(cgroup.join("cpu.uclamp.min")).ok()?;
    match clamp.trim() {
        "max" => Some(100.0),
        clamp => clamp.parse().ok(),
    }
}

pub(super) fn lift(cgroup: &Path) {
    let Some(clamp) = clamp_of(cgroup) else {
        return;
    };
    let kept = rustix::fs::getxattr(cgroup, CLAMP_BEFORE, &mut [0_u8; 0][..]).is_ok();
    if !kept {
        let before = format!("{clamp:.2}");
        if let Err(error) =
            rustix::fs::setxattr(cgroup, CLAMP_BEFORE, before.as_bytes(), XattrFlags::CREATE)
        {
            warn!("the clamp of {} not lifted: {error}", cgroup.display());
            return;
        }
    }
    if clamp < f64::from(FOCUSED_UCLAMP_MIN) {
        write_clamp(cgroup, &FOCUSED_UCLAMP_MIN.to_string());
    }
}

pub(super) fn lower(cgroup: &Path) {
    let mut before = [0; 16];
    let Ok(length) = rustix::fs::getxattr(cgroup, CLAMP_BEFORE, &mut before[..]) else {
        return;
    };
    if let Ok(before) = std::str::from_utf8(&before[..length]) {
        write_clamp(cgroup, before);
    }
    let _ = rustix::fs::removexattr(cgroup, CLAMP_BEFORE);
}

fn write_clamp(cgroup: &Path, clamp: &str) {
    if let Err(error) = fs::write(cgroup.join("cpu.uclamp.min"), clamp)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        warn!("the clamp of {} not set: {error}", cgroup.display());
    }
}

fn left_lifted(apps: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    collect_lifted(apps, 0, &mut found);
    found
}

fn collect_lifted(cgroup: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if rustix::fs::getxattr(cgroup, CLAMP_BEFORE, &mut [0_u8; 0][..]).is_ok() {
        found.push(cgroup.to_owned());
    }
    if depth >= MAX_CGROUP_DEPTH {
        return;
    }
    for entry in fs::read_dir(cgroup).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_lifted(&path, depth + 1, found);
        }
    }
}

fn left_weighted(apps: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(apps) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| keeps_before(&entry.path()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

pub(super) fn keeps_before(cgroup: &Path) -> bool {
    rustix::fs::getxattr(cgroup, BEFORE, &mut [0_u8; 0][..]).is_ok()
}

fn weigh(bus: &Connection, apps: &Path, unit: &str) {
    let cgroup = apps.join(unit);
    if !keeps_before(&cgroup) {
        let before = weight_of(&cgroup).to_string();
        let _ = rustix::fs::setxattr(&cgroup, BEFORE, before.as_bytes(), XattrFlags::CREATE);
    }
    set(bus, unit, WEIGHT);
    mark_inactive_since(&cgroup, -1);
}

pub(super) fn restore_weight(bus: &Connection, cgroup: &Path, unit: &str) {
    let mut before = [0; 20];
    let weight = rustix::fs::getxattr(cgroup, BEFORE, &mut before[..])
        .ok()
        .and_then(|length| std::str::from_utf8(&before[..length]).ok()?.parse().ok())
        .filter(|&weight| weight != DEFAULT)
        .unwrap_or(UNSET);
    set(bus, unit, weight);
    let _ = rustix::fs::removexattr(cgroup, BEFORE);
}

pub(super) fn give_back(bus: &Connection, apps: &Path, unit: &str) {
    let cgroup = apps.join(unit);
    restore_weight(bus, &cgroup, unit);
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    mark_inactive_since(&cgroup, now.tv_sec * 1_000_000 + now.tv_nsec / 1000);
}

fn mark_inactive_since(cgroup: &Path, microseconds: i64) {
    let _ = rustix::fs::setxattr(
        cgroup,
        INACTIVE_SINCE,
        microseconds.to_string().as_bytes(),
        XattrFlags::empty(),
    );
}

pub(super) fn weight_of(cgroup: &Path) -> u64 {
    fs::read_to_string(cgroup.join("cpu.weight"))
        .ok()
        .and_then(|weight| weight.trim().parse().ok())
        .unwrap_or(DEFAULT)
}

pub(super) fn set(bus: &Connection, unit: &str, weight: u64) {
    set_property(bus, unit, "CPUWeight", Value::from(weight));
}

pub(super) fn set_property(bus: &Connection, unit: &str, property: &str, value: Value<'_>) {
    let properties = vec![(property, value)];
    let applied = bus.call_method(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        Some("org.freedesktop.systemd1.Manager"),
        "SetUnitProperties",
        &(unit, true, properties),
    );
    match applied {
        Ok(_) => {}
        Err(zbus::Error::MethodError(error, _, _))
            if error.as_str() == "org.freedesktop.systemd1.NoSuchUnit" => {}
        Err(error) => warn!("{property} not set for {unit}: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_cgroup(path: &Path) {
        fs::create_dir_all(path).expect("create cgroup dir");
        fs::write(path.join("cgroup.subtree_control"), "cpu\n").expect("write subtree_control");
        fs::write(path.join("cpu.uclamp.min"), "25.00").expect("write uclamp");
    }

    fn read_clamp(path: &Path) -> String {
        fs::read_to_string(path.join("cpu.uclamp.min"))
            .expect("read uclamp")
            .trim()
            .to_owned()
    }

    fn target(cgroup: &str) -> Target {
        Target {
            unit: "app-shared.slice".to_owned(),
            cgroup: PathBuf::from(cgroup),
        }
    }

    #[test]
    fn weigh_for_preserves_shared_ancestors_when_switching_between_cgroups() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bus = meridian_testing::Bus::start(dir.path());
        let conn = zbus::blocking::connection::Builder::address(bus.address())
            .expect("bus address")
            .build()
            .expect("bus connection");

        let apps = dir.path().join("app.slice");
        let shared = apps.join("app-shared.slice");
        let scope_a = shared.join("a.scope");
        let worker_a = scope_a.join("worker");
        let scope_b = shared.join("b.scope");
        for path in [&apps, &shared, &scope_a, &worker_a, &scope_b] {
            init_cgroup(path);
        }

        let mut teller = Teller {
            bus: conn,
            apps: apps.clone(),
            slices: SlicePolicy::new(&dir.path().join("user")),
            saving: false,
            weighted: None,
        };

        teller.weigh_for(Some(target("app-shared.slice/a.scope")));
        assert_eq!(read_clamp(&apps), "50");
        assert_eq!(read_clamp(&shared), "50");
        assert_eq!(read_clamp(&scope_a), "50");

        teller.weigh_for(Some(target("app-shared.slice/b.scope")));
        assert_eq!(read_clamp(&scope_a), "25.00");
        assert_eq!(read_clamp(&shared), "50");
        assert_eq!(read_clamp(&scope_b), "50");
        assert_eq!(read_clamp(&apps), "50");

        teller.weigh_for(Some(target("app-shared.slice/a.scope")));
        teller.weigh_for(Some(target("app-shared.slice/a.scope/worker")));
        assert_eq!(read_clamp(&shared), "50");
        assert_eq!(read_clamp(&scope_a), "50");
        assert_eq!(read_clamp(&worker_a), "50");

        teller.weigh_for(Some(target("app-shared.slice/a.scope")));
        assert_eq!(read_clamp(&worker_a), "25.00");
        assert_eq!(read_clamp(&scope_a), "50");
        assert_eq!(read_clamp(&shared), "50");

        teller.weigh_for(None);
        for path in [&apps, &shared, &scope_a, &worker_a, &scope_b] {
            assert_eq!(read_clamp(path), "25.00");
        }
    }
}
