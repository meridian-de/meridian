//! Root's part of prioritizing VRAM for the focused app: the dmem
//! controller turned on down to each user's systemd as users log in, all of
//! each GPU's memory kept for them next to the system's services, and some
//! held outright for each login session, where the compositor runs. Set
//! again as users and sessions come and go.

use std::{mem::MaybeUninit, path::PathBuf, process::ExitCode};

use meridian_dmem::{Places, set_up_users};
use rustix::fs::inotify;

fn main() -> ExitCode {
    let places = Places::system();
    let regions = places.regions();
    if regions.is_empty() {
        eprintln!("meridian-dmem: dmem.capacity lists no VRAM; nothing to prioritize");
        return ExitCode::SUCCESS;
    }
    let watcher = match inotify::init(inotify::CreateFlags::CLOEXEC) {
        Ok(watcher) => watcher,
        Err(error) => {
            eprintln!("meridian-dmem: cannot follow the cgroups: {error}");
            return ExitCode::FAILURE;
        }
    };
    let follow = |cgroup: &PathBuf| {
        inotify::add_watch(
            &watcher,
            cgroup,
            inotify::WatchFlags::CREATE
                | inotify::WatchFlags::DELETE
                | inotify::WatchFlags::ONLYDIR,
        )
    };
    if let Err(error) = follow(&places.cgroups.join("user.slice")) {
        eprintln!("meridian-dmem: cannot follow user.slice: {error}");
        return ExitCode::FAILURE;
    }
    let mut buffer = [MaybeUninit::uninit(); 4096];
    let mut events = inotify::Reader::new(&watcher, &mut buffer);
    loop {
        match set_up_users(&places, &regions) {
            Ok(slices) => {
                for slice in &slices {
                    // Watching one already watched keeps the one watch.
                    let _ = follow(slice);
                }
            }
            Err(error) => {
                eprintln!("meridian-dmem: cannot turn the controller on for users: {error}");
                return ExitCode::FAILURE;
            }
        }
        if let Err(error) = events.next() {
            eprintln!("meridian-dmem: lost track of the cgroups: {error}");
            return ExitCode::FAILURE;
        }
    }
}
