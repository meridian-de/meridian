//! CPU time weighted toward the app in use: the focused window's systemd
//! unit weighs more than the apps next to it under app.slice, which counts
//! only while more wants to run than there are CPUs. systemd keeps the
//! weight, as it keeps every unit's, told over the session bus.
//!
//! The weight a unit had before is kept on its cgroup, which goes with the
//! unit, and given back as it loses the focus; a Meridian started again
//! gives back what one before it left weighted.
//!
//! The unit's cgroup is also given a minimum CPU utilization
//! (`cpu.uclamp.min`), but on power saver: the scheduler cannot see a
//! missed frame, and on a CPU with small cores, or one whose clock follows
//! how busy it is, an app drawing every frame can otherwise settle on a
//! small core or a low clock at half its frame rate. A cgroup's clamp is
//! capped by its parents': app.slice is the session's to lift while its
//! unit is, the parents above it are root's (meridian-dmem). Both are
//! lifted only where the cpu controller is on for their children, which
//! otherwise run at their parent's clamp; systemd turns it on with the
//! weight. Clamps from before are kept on the cgroups as the weight is.
//!
//! The cgroup is also marked in use or not in the shared
//! `user.xdg.inactive-since` attribute, for resource daemons that watch
//! app.slice and weigh a unit themselves, CPU and IO, each time its cgroup's
//! extended attributes change. Writing the weight-before attribute alone
//! wakes such a daemon too, which then weighs the unit as not in use. The
//! mark is written after the weight, so where one runs its weights are the
//! ones that stay, regardless of which update reached systemd last.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use meridian_dmem::{CLAMP_BEFORE, FOCUSED_UCLAMP_MIN, Places};
use rustix::fs::XattrFlags;
use tracing::{info, warn};

use zbus::{
    blocking::{Connection, fdo::PropertiesProxy, proxy},
    zvariant::{OwnedValue, Value},
};

use crate::session;

/// The app in use's weight, against the 100 every unit has by default: four
/// fifths of the CPU against one busy app, and never all of it.
const WEIGHT: u64 = 400;

const DEFAULT: u64 = 100;

const UNSET: u64 = u64::MAX;

/// The extended attribute on a weighted unit's cgroup that keeps the weight
/// it had before.
const BEFORE: &str = "user.meridian.cpu-weight";

const INACTIVE_SINCE: &str = "user.xdg.inactive-since";

const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";

enum Event {
    Weigh(Option<String>),
    Saving(bool),
}

pub struct Cpu {
    teller: mpsc::Sender<Event>,
    weighted: Option<String>,
    reachable: Arc<AtomicBool>,
}

impl Cpu {
    /// Weighs CPU time toward the user's apps, where their systemd can, told
    /// on the session bus at `address`, or Meridian's own with none. The
    /// power profile is followed on the system bus at `system`, or the
    /// system's own where `places` are the system's.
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
        let apps = places.user_manager(uid).join("app.slice");
        let follows_profile = system.is_some() || *places == Places::system();
        let (teller, told) = mpsc::channel();
        let profiles = teller.clone();
        let reachable = Arc::new(AtomicBool::new(true));
        let unreachable = Arc::clone(&reachable);
        thread::Builder::new()
            .name("cpu".to_owned())
            .spawn(move || {
                let Some(bus) = session::bus(address.as_deref()) else {
                    unreachable.store(false, Ordering::Relaxed);
                    return;
                };
                for unit in left_weighted(&apps) {
                    give_back(&bus, &apps, &unit);
                }
                for cgroup in left_lifted(&apps) {
                    lower(&cgroup);
                }
                let system = follows_profile
                    .then(|| session::system_bus(system.as_deref()))
                    .flatten();
                let saving = system.as_ref().is_some_and(power_saver);
                if let Some(system) = &system {
                    follow_profile(system, profiles);
                }
                let mut teller = Teller {
                    bus,
                    apps,
                    saving,
                    weighted: None,
                };
                for told in told {
                    match told {
                        Event::Weigh(unit) => teller.weigh_for(unit),
                        Event::Saving(saving) => teller.profile_told(saving),
                    }
                }
            })
            .ok()?;
        Some(Self {
            teller,
            weighted: None,
            reachable,
        })
    }

    /// Weights `unit` under app.slice, and the one before as it was.
    pub fn weigh_for(&mut self, unit: Option<String>) {
        if unit == self.weighted {
            return;
        }
        self.weighted.clone_from(&unit);
        let _ = self.teller.send(Event::Weigh(unit));
    }

    /// Whether the weights set reach systemd: not without the session bus.
    pub fn reachable(&self) -> bool {
        self.reachable.load(Ordering::Relaxed)
    }

    /// The unit weighted.
    pub fn weighted(&self) -> Option<&str> {
        self.weighted.as_deref()
    }
}

struct Teller {
    bus: Connection,
    apps: PathBuf,
    saving: bool,
    weighted: Option<String>,
}

impl Teller {
    fn weigh_for(&mut self, unit: Option<String>) {
        if let Some(previous) = self.weighted.take() {
            if !self.saving {
                self.unboost(&previous);
            }
            give_back(&self.bus, &self.apps, &previous);
        }
        if let Some(unit) = &unit {
            weigh(&self.bus, &self.apps, unit);
            if !self.saving {
                self.boost(unit);
            }
        }
        self.weighted = unit;
    }

    fn profile_told(&mut self, saving: bool) {
        if saving == self.saving {
            return;
        }
        self.saving = saving;
        if let Some(unit) = self.weighted.clone() {
            if saving {
                self.unboost(&unit);
            } else {
                self.boost(&unit);
            }
        }
    }

    fn boost(&self, unit: &str) {
        if !controls_cpu_below(&self.apps) {
            return;
        }
        lift(&self.apps.join(unit));
        lift(&self.apps);
    }

    fn unboost(&self, unit: &str) {
        lower(&self.apps);
        lower(&self.apps.join(unit));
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

fn controls_cpu_below(cgroup: &Path) -> bool {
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

fn lift(cgroup: &Path) {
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

fn lower(cgroup: &Path) {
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
    // An app gone meanwhile takes its cgroup along.
    if let Err(error) = fs::write(cgroup.join("cpu.uclamp.min"), clamp)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        warn!("the clamp of {} not set: {error}", cgroup.display());
    }
}

fn left_lifted(apps: &Path) -> Vec<PathBuf> {
    let lifted =
        |cgroup: &Path| rustix::fs::getxattr(cgroup, CLAMP_BEFORE, &mut [0_u8; 0][..]).is_ok();
    let mut cgroups: Vec<PathBuf> = fs::read_dir(apps)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|cgroup| lifted(cgroup))
        .collect();
    if lifted(apps) {
        cgroups.insert(0, apps.to_owned());
    }
    cgroups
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

fn keeps_before(cgroup: &Path) -> bool {
    rustix::fs::getxattr(cgroup, BEFORE, &mut [0_u8; 0][..]).is_ok()
}

fn weigh(bus: &Connection, apps: &Path, unit: &str) {
    let cgroup = apps.join(unit);
    if !keeps_before(&cgroup) {
        let before = weight_of(&cgroup).to_string();
        // Without it, the unit is given systemd's default back.
        let _ = rustix::fs::setxattr(&cgroup, BEFORE, before.as_bytes(), XattrFlags::CREATE);
    }
    set(bus, unit, WEIGHT);
    mark_inactive_since(&cgroup, -1);
}

fn give_back(bus: &Connection, apps: &Path, unit: &str) {
    let cgroup = apps.join(unit);
    let mut before = [0; 20];
    let weight = rustix::fs::getxattr(&cgroup, BEFORE, &mut before[..])
        .ok()
        .and_then(|length| std::str::from_utf8(&before[..length]).ok()?.parse().ok())
        .filter(|&weight| weight != DEFAULT)
        .unwrap_or(UNSET);
    set(bus, unit, weight);
    let _ = rustix::fs::removexattr(&cgroup, BEFORE);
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

fn weight_of(cgroup: &Path) -> u64 {
    fs::read_to_string(cgroup.join("cpu.weight"))
        .ok()
        .and_then(|weight| weight.trim().parse().ok())
        .unwrap_or(DEFAULT)
}

fn set(bus: &Connection, unit: &str, weight: u64) {
    let properties = vec![("CPUWeight", Value::from(weight))];
    let set = bus.call_method(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        Some("org.freedesktop.systemd1.Manager"),
        "SetUnitProperties",
        &(unit, true, properties),
    );
    match set {
        Ok(_) => {}
        // An app gone meanwhile takes its unit along.
        Err(zbus::Error::MethodError(error, _, _))
            if error.as_str() == "org.freedesktop.systemd1.NoSuchUnit" => {}
        Err(error) => warn!("CPU not prioritized for {unit}: {error}"),
    }
}
