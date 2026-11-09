//! Root's part of prioritizing the focused app. VRAM: the dmem controller
//! turned on down to each user's systemd as users log in, all of each GPU's
//! memory kept for them next to the system's services, and some held
//! outright for each login session, where the compositor runs, and for each
//! user's systemd, where the session's other parts run. CPU: the clamp of
//! each user's slices and systemd lifted, so that the session can lift the
//! focused app's under them. Set again as users, sessions and the
//! controllers their systemds turn on come and go.

use std::{
    mem::MaybeUninit,
    path::{Path, PathBuf},
    process::ExitCode,
};

use meridian_dmem::{Places, children, lift_users_clamps, set_up_users};
use rustix::fs::inotify;

fn main() -> ExitCode {
    log();
    let places = Places::system();
    let regions = places.regions();
    if regions.is_empty() && !lift_users_clamps(&places) {
        tracing::warn!(
            "dmem.capacity lists no VRAM and the CPU has no clamps; nothing to prioritize"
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
    let follow = |cgroup: &Path| {
        inotify::add_watch(
            &watcher,
            cgroup,
            inotify::WatchFlags::CREATE
                | inotify::WatchFlags::DELETE
                | inotify::WatchFlags::ONLYDIR,
        )
    };
    let users = places.cgroups.join("user.slice");
    if let Err(error) = follow(&users) {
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
        let follow_file = |file: PathBuf| {
            let _ = inotify::add_watch(&watcher, file, inotify::WatchFlags::MODIFY);
        };
        // Lowered by something else, as tuned does putting back what a
        // profile it unloads found, a clamp is lifted again.
        follow_file(users.join("cpu.uclamp.min"));
        // Watching one already watched keeps the one watch.
        for slice in children(&users, "user-", ".slice") {
            let _ = follow(&slice);
            follow_file(slice.join("cpu.uclamp.min"));
            for manager in children(&slice, "user@", ".service") {
                // The controllers a user's systemd turns on for its units,
                // which root never writes.
                follow_file(manager.join("cgroup.subtree_control"));
                follow_file(manager.join("cpu.uclamp.min"));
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
