//! Runtime `CPUWeight`, `MemoryLow`, and `cpu.uclamp.min` management for
//! `session.slice`, its interactive UI services, and `background.slice`.

use std::{
    fs,
    mem::MaybeUninit,
    os::fd::{AsFd, OwnedFd},
    path::{Path, PathBuf},
    sync::mpsc,
    thread::{self, JoinHandle},
};

use meridian_dmem::{MEMORY_LOW_BEFORE, memory_low_for_holder, total_ram_bytes};
use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, eventfd, poll},
    fs::{XattrFlags, inotify},
    io::Errno,
};
use tracing::warn;
use zbus::{blocking::Connection, zvariant::Value};

use super::{
    BEFORE, Event, controls_cpu_below, give_back, keeps_before, lift, lower, restore_weight, set,
    set_property, weight_of,
};

const SESSION_SLICE_WEIGHT: u64 = 500;
const BACKGROUND_SLICE_WEIGHT: u64 = 25;

/// Interactive UI services under `session.slice` kept at the 50% `uclamp.min`
/// floor whenever not on power saver, leaving applets and background services
/// at 0%.
pub(super) const UI_SERVICES: [&str; 4] = [
    "meridian-shell.service",
    "meridian-lock.service",
    "meridian-keyboard.service",
    "meridian-polkit-agent.service",
];

pub(super) struct SlicePolicy {
    session: PathBuf,
    background: PathBuf,
    session_weighted: bool,
    session_memory_low: bool,
    background_weighted: bool,
}

impl SlicePolicy {
    pub(super) fn new(manager: &Path) -> Self {
        Self {
            session: manager.join("session.slice"),
            background: manager.join("background.slice"),
            session_weighted: false,
            session_memory_low: false,
            background_weighted: false,
        }
    }

    pub(super) fn session_path(&self) -> &Path {
        &self.session
    }

    pub(super) fn start(&mut self, bus: &Connection, saving: bool) {
        self.restore_leftovers(bus);
        self.sync(bus, saving);
    }

    pub(super) fn sync(&mut self, bus: &Connection, saving: bool) {
        if self.session.is_dir() {
            if !self.session_weighted && weight_of(&self.session) < SESSION_SLICE_WEIGHT {
                stash_weight(&self.session);
                set(bus, "session.slice", SESSION_SLICE_WEIGHT);
                self.session_weighted = true;
            }
            if !self.session_memory_low
                && let Some(current) = memory_low_of(&self.session)
            {
                let wanted = memory_low_for_holder(total_ram_bytes());
                if wanted > 0 && current < wanted {
                    let _ = rustix::fs::setxattr(
                        &self.session,
                        MEMORY_LOW_BEFORE,
                        current.to_string().as_bytes(),
                        XattrFlags::CREATE,
                    );
                    set_property(bus, "session.slice", "MemoryLow", Value::from(wanted));
                    self.session_memory_low = true;
                }
            }
        }
        if self.background.is_dir()
            && !self.background_weighted
            && weight_of(&self.background) > BACKGROUND_SLICE_WEIGHT
        {
            stash_weight(&self.background);
            set(bus, "background.slice", BACKGROUND_SLICE_WEIGHT);
            self.background_weighted = true;
        }
        self.sync_uclamp(saving);
    }

    /// Lifts or lowers `cpu.uclamp.min` on `session.slice` and the four UI
    /// services according to `saving` and whether `+cpu` is active below
    /// `session.slice`.
    pub(super) fn sync_uclamp(&self, saving: bool) {
        if saving || !controls_cpu_below(&self.session) {
            self.lower_uclamp();
            return;
        }
        for service in UI_SERVICES {
            let path = self.session.join(service);
            if path.is_dir() {
                lift(&path);
            }
        }
        lift(&self.session);
    }

    pub(super) fn lower_uclamp(&self) {
        lower(&self.session);
        for service in UI_SERVICES {
            let path = self.session.join(service);
            if path.is_dir() {
                lower(&path);
            }
        }
    }

    pub(super) fn restore(&mut self, bus: &Connection) {
        self.lower_uclamp();
        if self.session_weighted {
            restore_weight(bus, &self.session, "session.slice");
            self.session_weighted = false;
        }
        if self.session_memory_low {
            restore_memory_low(bus, &self.session, "session.slice");
            self.session_memory_low = false;
        }
        if self.background_weighted {
            restore_weight(bus, &self.background, "background.slice");
            self.background_weighted = false;
        }
    }

    fn restore_leftovers(&self, bus: &Connection) {
        self.lower_uclamp();
        if keeps_before(&self.session) {
            restore_weight(bus, &self.session, "session.slice");
        }
        if has_xattr(&self.session, MEMORY_LOW_BEFORE) {
            restore_memory_low(bus, &self.session, "session.slice");
        }
        if keeps_before(&self.background) {
            restore_weight(bus, &self.background, "background.slice");
        }
    }
}

pub(super) struct SliceWatcher {
    stop: OwnedFd,
    thread: Option<JoinHandle<()>>,
}

impl SliceWatcher {
    pub(super) fn start(
        manager: PathBuf,
        session: PathBuf,
        teller: mpsc::Sender<Event>,
    ) -> Option<Self> {
        let stop = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
            .inspect_err(|error| warn!("session.slice changes are not watched: {error}"))
            .ok()?;
        let stop_watch = stop
            .try_clone()
            .inspect_err(|error| warn!("session.slice changes are not watched: {error}"))
            .ok()?;
        let thread = thread::Builder::new()
            .name("session uclamp".to_owned())
            .spawn(move || run_watcher(&manager, &session, &stop_watch, &teller))
            .inspect_err(|error| warn!("session.slice changes are not watched: {error}"))
            .ok()?;
        Some(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for SliceWatcher {
    fn drop(&mut self) {
        let _ = rustix::io::write(&self.stop, &1_u64.to_ne_bytes());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch_session_dir(watcher: impl AsFd, session: &Path) {
    if !session.is_dir() {
        return;
    }
    let _ = inotify::add_watch(
        &watcher,
        session,
        inotify::WatchFlags::CREATE | inotify::WatchFlags::ONLYDIR,
    );
    let _ = inotify::add_watch(
        &watcher,
        session.join("cgroup.subtree_control"),
        inotify::WatchFlags::MODIFY,
    );
}

fn run_watcher(manager: &Path, session: &Path, stop: &OwnedFd, teller: &mpsc::Sender<Event>) {
    let Ok(watcher) = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)
    else {
        return;
    };
    if inotify::add_watch(
        &watcher,
        manager,
        inotify::WatchFlags::CREATE | inotify::WatchFlags::ONLYDIR,
    )
    .is_err()
    {
        return;
    }
    watch_session_dir(&watcher, session);
    if (session.is_dir() || manager.join("background.slice").is_dir())
        && teller.send(Event::SessionChanged).is_err()
    {
        return;
    }
    let mut buffer = [MaybeUninit::uninit(); 1024];
    let mut events = inotify::Reader::new(&watcher, &mut buffer);
    loop {
        let mut fds = [
            PollFd::new(&watcher, PollFlags::IN),
            PollFd::new(stop, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(_) => return,
        }
        if fds[1].revents().contains(PollFlags::IN) {
            return;
        }
        while events.next().is_ok() {}
        watch_session_dir(&watcher, session);
        if teller.send(Event::SessionChanged).is_err() {
            return;
        }
    }
}

fn stash_weight(cgroup: &Path) {
    if !keeps_before(cgroup) {
        let before = weight_of(cgroup).to_string();
        let _ = rustix::fs::setxattr(cgroup, BEFORE, before.as_bytes(), XattrFlags::CREATE);
    }
}

fn memory_low_of(cgroup: &Path) -> Option<u64> {
    let text = fs::read_to_string(cgroup.join("memory.low")).ok()?;
    match text.trim() {
        "max" => Some(u64::MAX),
        value => value.parse().ok(),
    }
}

fn restore_memory_low(bus: &Connection, cgroup: &Path, unit: &str) {
    let mut before = [0; 24];
    let previous: u64 = rustix::fs::getxattr(cgroup, MEMORY_LOW_BEFORE, &mut before[..])
        .ok()
        .and_then(|length| std::str::from_utf8(&before[..length]).ok()?.parse().ok())
        .unwrap_or(0);
    set_property(bus, unit, "MemoryLow", Value::from(previous));
    let _ = rustix::fs::removexattr(cgroup, MEMORY_LOW_BEFORE);
}

fn has_xattr(cgroup: &Path, name: &str) -> bool {
    rustix::fs::getxattr(cgroup, name, &mut [0_u8; 0][..]).is_ok()
}

pub(super) fn restore_left_apps(bus: &Connection, apps: &Path) {
    for unit in super::left_weighted(apps) {
        give_back(bus, apps, &unit);
    }
    for cgroup in super::left_lifted(apps) {
        lower(&cgroup);
    }
}
