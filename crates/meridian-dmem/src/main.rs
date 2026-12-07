//! Root's part of prioritizing the focused app and Meridian's graphical
//! sessions. VRAM: turns on the dmem controller down to each user's systemd,
//! keeping GPU memory for users and holding a reserve for login sessions and
//! user managers. CPU: lifts `cpu.uclamp.min` on user slices and managers so
//! sessions can lift apps and UI services under them. Memory and OOM: applies
//! runtime `MemoryLow` and `ManagedOOMPreference=avoid` to active Meridian
//! graphical sessions (excluding SSH and plain TTY logins).

mod sessions;

use std::{
    mem::MaybeUninit,
    os::fd::AsFd,
    path::{Path, PathBuf},
    process::ExitCode,
};

use meridian_dmem::{Places, children, lift_users_clamps, set_up_users};
use rustix::fs::inotify;
use sessions::SessionProtector;

fn follow_dir(watcher: impl AsFd, cgroup: &Path) -> rustix::io::Result<i32> {
    inotify::add_watch(
        watcher,
        cgroup,
        inotify::WatchFlags::CREATE | inotify::WatchFlags::DELETE | inotify::WatchFlags::ONLYDIR,
    )
}

fn follow_file(watcher: impl AsFd, file: PathBuf) {
    let _ = inotify::add_watch(watcher, file, inotify::WatchFlags::MODIFY);
}

fn register_watches(watcher: impl AsFd, users: &Path) {
    follow_file(&watcher, users.join("cgroup.subtree_control"));
    follow_file(&watcher, users.join("cpu.uclamp.min"));
    for slice in children(users, "user-", ".slice") {
        let _ = follow_dir(&watcher, &slice);
        follow_file(&watcher, slice.join("cgroup.subtree_control"));
        follow_file(&watcher, slice.join("cpu.uclamp.min"));
        for manager in children(&slice, "user@", ".service") {
            let _ = follow_dir(&watcher, &manager);
            let _ = follow_dir(&watcher, &manager.join("session.slice"));
            follow_file(&watcher, manager.join("cgroup.subtree_control"));
            follow_file(&watcher, manager.join("cpu.uclamp.min"));
        }
    }
}

fn wait_for_event<T>(mut next: impl FnMut() -> rustix::io::Result<T>) -> rustix::io::Result<T> {
    loop {
        match next() {
            Err(rustix::io::Errno::INTR) => {}
            other => return other,
        }
    }
}

fn main() -> ExitCode {
    meridian_log::init();
    let places = Places::system();
    let regions = places.regions();
    let mut protector = SessionProtector::connect();
    if regions.is_empty() && !lift_users_clamps(&places) && protector.is_none() {
        tracing::warn!(
            "dmem.capacity lists no VRAM, the CPU has no clamps, and no system bus is reachable; nothing to prioritize"
        );
        return ExitCode::SUCCESS;
    }
    let watcher = match inotify::init(inotify::CreateFlags::CLOEXEC) {
        Ok(watcher) => watcher,
        Err(error) => {
            tracing::error!("cannot follow the cgroups: {error}");
            return ExitCode::FAILURE;
        }
    };
    let users = places.cgroups.join("user.slice");
    if let Err(error) = follow_dir(&watcher, &users) {
        tracing::error!("cannot follow user.slice: {error}");
        return ExitCode::FAILURE;
    }
    let mut buffer = [MaybeUninit::uninit(); 4096];
    let mut events = inotify::Reader::new(&watcher, &mut buffer);
    loop {
        if !regions.is_empty()
            && let Err(error) = set_up_users(&places, &regions)
        {
            tracing::warn!("cannot turn the controller on for users: {error}");
            return ExitCode::FAILURE;
        }
        lift_users_clamps(&places);
        if let Some(protector) = &mut protector {
            protector.sync(&places);
        }
        register_watches(&watcher, &users);
        if let Err(error) = wait_for_event(|| events.next().map(drop)) {
            tracing::error!("lost track of the cgroups: {error}");
            return ExitCode::FAILURE;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_cgroup_event_wait_on_eintr() {
        let mut attempts = 0;
        let result = wait_for_event(|| {
            attempts += 1;
            if attempts < 3 {
                Err(rustix::io::Errno::INTR)
            } else {
                Ok(42)
            }
        });
        assert_eq!(result, Ok(42));
        assert_eq!(attempts, 3);

        let fatal = wait_for_event::<()>(|| Err(rustix::io::Errno::BADF));
        assert_eq!(fatal, Err(rustix::io::Errno::BADF));
    }
}
