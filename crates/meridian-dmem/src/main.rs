//! Root's part of prioritizing VRAM for the focused app: the dmem
//! controller turned on down to each user's systemd as users log in, all of
//! each GPU's memory kept for them next to the system's services, and some
//! held outright for each login session, where the compositor runs, and for
//! each user's systemd, where the session's other parts run. Set again as
//! users and sessions come and go.

use std::{mem::MaybeUninit, path::PathBuf, process::ExitCode};

use meridian_dmem::{Places, set_up_users};
use rustix::fs::inotify;

fn main() -> ExitCode {
    log();
    let places = Places::system();
    let regions = places.regions();
    if regions.is_empty() {
        tracing::warn!("dmem.capacity lists no VRAM; nothing to prioritize");
        return ExitCode::SUCCESS;
    }
    let watcher = match inotify::init(inotify::CreateFlags::CLOEXEC) {
        Ok(watcher) => watcher,
        Err(error) => {
            tracing::error!("cannot follow the cgroups: {error}");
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
        tracing::error!("cannot follow user.slice: {error}");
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
                tracing::warn!("cannot turn the controller on for users: {error}");
                return ExitCode::FAILURE;
            }
        }
        if let Err(error) = events.next() {
            tracing::error!("lost track of the cgroups: {error}");
            return ExitCode::FAILURE;
        }
    }
}

fn log() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing_subscriber::filter::LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
}
