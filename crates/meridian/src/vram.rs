//! Graphics memory kept for the app in use: the focused window's systemd
//! unit keeps most of each GPU's memory over the dmem controller, so what
//! runs behind it is evicted to system memory first. Apps have units of
//! their own under app.slice, as the shell starts them; the rest of the
//! session keeps all of it next to them, the compositor with it.

use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

use meridian_dmem::{Places, Region, keep, turn_on_below};
use smithay::reexports::wayland_server::Resource;
use tracing::{info, warn};

use crate::{control::Response, state::State, window::WindowId};

/// What the app in use keeps of each GPU's memory.
const SHARE: f64 = 0.9;

pub struct Vram {
    places: Places,
    uid: u32,
    apps: PathBuf,
    writer: mpsc::Sender<(PathBuf, f64)>,
    kept_for: Option<PathBuf>,
}

impl Vram {
    /// Keeps graphics memory for the user's apps, where the system lets it.
    pub fn start(places: Places) -> Option<Self> {
        let uid = rustix::process::getuid().as_raw();
        if !places.available(uid) {
            info!("VRAM is not prioritized: the dmem controller is off for apps");
            return None;
        }
        let regions = places.regions();
        let manager = places.user_manager(uid);
        let apps = manager.join("app.slice");
        let (writer, jobs) = mpsc::channel();
        thread::Builder::new()
            .name("vram".to_owned())
            .spawn(move || write_all(&regions, &jobs))
            .ok()?;
        // The controller on for each app's unit, down from the user's
        // systemd, which is theirs and running by now; and all of it kept
        // for the apps and the rest of the session alike.
        if let Err(error) = turn_on_below(&manager).and_then(|()| turn_on_below(&apps)) {
            warn!("the dmem controller is not on for apps: {error}");
            return None;
        }
        for slice in [apps.clone(), manager.join("session.slice")] {
            let _ = writer.send((slice, 1.0));
        }
        Some(Self {
            places,
            uid,
            apps,
            writer,
            kept_for: None,
        })
    }

    fn unit_of(&self, pid: u32) -> Option<PathBuf> {
        let cgroup = self.places.cgroup_of(pid)?;
        let apps = format!(
            "/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/",
            uid = self.uid
        );
        let unit = cgroup.strip_prefix(&apps)?.split('/').next()?;
        (!unit.is_empty()).then(|| self.apps.join(unit))
    }

    fn keep_for(&mut self, unit: Option<PathBuf>) {
        if unit == self.kept_for {
            return;
        }
        if let Some(previous) = self.kept_for.take() {
            let _ = self.writer.send((previous, 0.0));
        }
        if let Some(unit) = &unit {
            let _ = self.writer.send((unit.clone(), SHARE));
        }
        self.kept_for = unit;
    }

    /// The name of the unit memory is kept for.
    pub fn kept_for(&self) -> Option<String> {
        let unit = self.kept_for.as_ref()?.file_name()?;
        Some(unit.to_string_lossy().into_owned())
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

impl State {
    pub(crate) fn vram_request(&self) -> Response {
        Response::Vram {
            available: self.vram.is_some(),
            kept_for: self.vram.as_ref().and_then(Vram::kept_for),
        }
    }

    pub(crate) fn keep_vram(&mut self, focused: Option<WindowId>) {
        let wanted = self.shell.desktop.behaviour.vram_for_focused_app;
        let pid = focused
            .and_then(|id| self.shell.window(id))
            .and_then(|window| self.display.get_client(window.wl_surface().id()).ok())
            .and_then(|client| client.get_credentials(&self.display).ok())
            .and_then(|credentials| u32::try_from(credentials.pid).ok());
        let Some(vram) = &mut self.vram else {
            return;
        };
        if !wanted {
            vram.keep_for(None);
            return;
        }
        // Nothing focused, as over the desktop: the app last used keeps it.
        if let Some(pid) = pid {
            let unit = vram.unit_of(pid);
            vram.keep_for(unit);
        }
    }
}
