//! Graphics memory kept for the app in use: the focused window's systemd
//! unit keeps most of each GPU's memory over the dmem controller, so what
//! runs behind it is evicted to system memory first. Apps have units of
//! their own under app.slice, as the shell starts them; the rest of the
//! session keeps all of it next to them, the compositor with it.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

use meridian_dmem::{Places, Region, hold, keep, turn_on_below};
use tracing::{info, warn};

/// What the app in use keeps of each GPU's memory.
const SHARE: f64 = 0.9;

pub struct Vram {
    apps: PathBuf,
    writer: mpsc::Sender<(PathBuf, f64)>,
    kept_for: Option<String>,
}

impl Vram {
    /// Keeps graphics memory for the user's apps, where the system lets it.
    pub fn start(places: &Places, uid: u32) -> Option<Self> {
        if !places.available(uid) {
            info!("VRAM is not prioritized: the dmem controller is off for apps");
            return None;
        }
        let regions = places.regions();
        let manager = places.user_manager(uid);
        let apps = manager.join("app.slice");
        let (writer, jobs) = mpsc::channel();
        let written = regions.clone();
        thread::Builder::new()
            .name("vram".to_owned())
            .spawn(move || write_all(&written, &jobs))
            .ok()?;
        // The controller on for each app's unit, down from the user's
        // systemd, which is theirs and running by now; and all of it kept
        // for the apps and the rest of the session alike.
        if let Err(error) = turn_on_below(&manager).and_then(|()| turn_on_below(&apps)) {
            warn!("the dmem controller is not on for apps: {error}");
            return None;
        }
        let session = manager.join("session.slice");
        for slice in [apps.clone(), session.clone()] {
            let _ = writer.send((slice, 1.0));
        }
        // The session's parts run there, held for outright as the login
        // session is; root holds as much for the user's systemd.
        if let Err(error) = hold(&session, &regions, 1) {
            warn!("VRAM not held for the session's parts: {error}");
        }
        // What a Meridian before this one kept for the app it had in use,
        // as when it ended without taking it back.
        for unit in fs::read_dir(&apps)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
        {
            if unit.path().join("dmem.low").exists() {
                let _ = writer.send((unit.path(), 0.0));
            }
        }
        Some(Self {
            apps,
            writer,
            kept_for: None,
        })
    }

    /// Keeps memory for `unit` under app.slice, taking it back from the one
    /// before.
    pub fn keep_for(&mut self, unit: Option<String>) {
        if unit == self.kept_for {
            return;
        }
        if let Some(previous) = self.kept_for.take() {
            let _ = self.writer.send((self.apps.join(previous), 0.0));
        }
        if let Some(unit) = &unit {
            let _ = self.writer.send((self.apps.join(unit), SHARE));
        }
        self.kept_for = unit;
    }

    /// The unit memory is kept for.
    pub fn kept_for(&self) -> Option<&str> {
        self.kept_for.as_deref()
    }
}

fn write_all(regions: &[Region], jobs: &mpsc::Receiver<(PathBuf, f64)>) {
    for (cgroup, share) in jobs {
        write_one(&cgroup, regions, share);
    }
}

fn write_one(cgroup: &Path, regions: &[Region], share: f64) {
    // An app gone meanwhile takes its unit along.
    if let Err(error) = keep(cgroup, regions, share)
        && cgroup.exists()
    {
        warn!("VRAM not prioritized for {}: {error}", cgroup.display());
    }
}
