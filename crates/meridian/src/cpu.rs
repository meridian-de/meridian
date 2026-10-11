//! CPU time weighted toward the app in use: the focused window's systemd
//! unit weighs more than the apps next to it under app.slice, which counts
//! only while more wants to run than there are CPUs. systemd keeps the
//! weight, as it keeps every unit's, told over the session bus.
//!
//! The weight a unit had before is kept on its cgroup, which goes with the
//! unit, and given back as it loses the focus; a Meridian started again
//! gives back what one before it left weighted.
//!
//! The cgroup is also marked in use or not in the shared
//! `user.xdg.inactive-since` attribute, for resource daemons that watch
//! app.slice and weigh a unit themselves, CPU and IO, each time its cgroup's
//! extended attributes change. Writing the weight-before attribute alone
//! wakes such a daemon too, which then weighs the unit as not in use. The
//! mark is written after the weight, so where one runs its weights are the
//! ones that stay, rather than whichever reached systemd last.

use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use gio::prelude::*;
use meridian_dmem::Places;
use rustix::fs::XattrFlags;
use tracing::{info, warn};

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

pub struct Cpu {
    teller: mpsc::Sender<(String, bool)>,
    weighted: Option<String>,
    reachable: Arc<AtomicBool>,
}

impl Cpu {
    /// Weighs CPU time toward the user's apps, where their systemd can, told
    /// on the session bus at `address`, or Meridian's own with none.
    pub fn start(places: &Places, uid: u32, address: Option<String>) -> Option<Self> {
        if !places.weighs_cpu(uid) {
            info!("CPU is not prioritized: the user's systemd has no cpu controller");
            return None;
        }
        let apps = places.user_manager(uid).join("app.slice");
        let (teller, told) = mpsc::channel::<(String, bool)>();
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
                for (unit, weighted) in told {
                    if weighted {
                        weigh(&bus, &apps, &unit);
                    } else {
                        give_back(&bus, &apps, &unit);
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
        if let Some(previous) = self.weighted.take() {
            let _ = self.teller.send((previous, false));
        }
        if let Some(unit) = &unit {
            let _ = self.teller.send((unit.clone(), true));
        }
        self.weighted = unit;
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

fn weigh(bus: &gio::DBusConnection, apps: &Path, unit: &str) {
    let cgroup = apps.join(unit);
    if !keeps_before(&cgroup) {
        let before = weight_of(&cgroup).to_string();
        // Without it, the unit is given systemd's default back.
        let _ = rustix::fs::setxattr(&cgroup, BEFORE, before.as_bytes(), XattrFlags::CREATE);
    }
    set(bus, unit, WEIGHT);
    mark_inactive_since(&cgroup, -1);
}

fn give_back(bus: &gio::DBusConnection, apps: &Path, unit: &str) {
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

fn set(bus: &gio::DBusConnection, unit: &str, weight: u64) {
    let properties = vec![("CPUWeight", weight.to_variant())];
    if let Err(error) = bus.call_sync(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "SetUnitProperties",
        Some(&(unit, true, properties).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    ) {
        // An app gone meanwhile takes its unit along.
        if gio::DBusError::remote_error(&error).as_deref()
            != Some("org.freedesktop.systemd1.NoSuchUnit")
        {
            warn!("CPU not prioritized for {unit}: {error}");
        }
    }
}
