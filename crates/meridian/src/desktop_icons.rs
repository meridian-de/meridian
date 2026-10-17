//! The desktop's icons, which spiral-desktop draws on a layer surface of its
//! own: started with the session while the setting has it and the program is
//! installed, stopped when the setting goes, and started again with a wait
//! that grows while it keeps ending soon after it starts.

use std::{
    ffi::OsString,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use calloop::{
    Interest, Mode, PostAction, RegistrationToken,
    generic::Generic,
    timer::{TimeoutAction, Timer},
};
use tracing::{info, warn};

use crate::{
    spawner::{self, Program},
    state::State,
};

/// What the program is looked for as, on `PATH`.
pub const PROGRAM: &str = "spiral-desktop";
/// The namespace of its layer surfaces.
pub const NAMESPACE: &str = "spiral-desktop";
/// How long to wait before starting it again, at first and at most, the wait
/// doubling each time until it has run for [`STEADY`].
const LEAST_WAIT: Duration = Duration::from_millis(500);
const MOST_WAIT: Duration = Duration::from_secs(30);
const STEADY: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct DesktopIcons {
    allowed: bool,
    program: OsString,
    /// The session's environment is complete, so it can be started.
    ready: bool,
    running: Option<Running>,
    waiting: Option<RegistrationToken>,
    wait: Duration,
}

#[derive(Debug)]
struct Running {
    pid: u32,
    since: Instant,
    watch: RegistrationToken,
}

impl DesktopIcons {
    pub fn new(allowed: bool, program: Option<PathBuf>) -> Self {
        Self {
            allowed,
            program: program.map_or_else(|| PROGRAM.into(), PathBuf::into_os_string),
            ready: false,
            running: None,
            waiting: None,
            wait: LEAST_WAIT,
        }
    }
}

/// Where `program` is, if it is installed: itself when it names a path, or
/// the first place on `PATH` that has it as something to run.
pub fn installed(program: &Path) -> Option<PathBuf> {
    let runs = |path: &Path| {
        path.metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if program.components().count() > 1 {
        return runs(program).then(|| program.to_owned());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join(program))
        .find(|path| runs(path))
}

impl State {
    /// Starts the icons or stops them as the setting has it. Nothing starts
    /// before the session's environment is complete.
    pub fn follow_desktop_icons(&mut self) {
        if !self.desktop_icons.ready {
            return;
        }
        let wanted = self.desktop_icons.allowed
            && self.shell.desktop.behaviour.desktop_icons
            && installed(Path::new(&self.desktop_icons.program)).is_some();
        match (wanted, self.desktop_icons.running.is_some()) {
            (true, false) => self.start_desktop_icons(),
            (false, _) => self.stop_desktop_icons(),
            (true, true) => {}
        }
    }

    /// The session is complete: the icons may start.
    pub fn desktop_icons_ready(&mut self) {
        self.desktop_icons.ready = true;
        self.follow_desktop_icons();
    }

    fn start_desktop_icons(&mut self) {
        if let Some(waiting) = self.desktop_icons.waiting.take() {
            self.loop_handle.remove(waiting);
        }
        let program = Program {
            program: self.desktop_icons.program.clone(),
            args: Vec::new(),
            environment: self.environment.clone(),
            fds: Vec::new(),
        };
        let started = match spawner::run(self.spawner.as_ref(), program) {
            Ok(started) => started,
            Err(error) => {
                warn!("cannot start the desktop icons: {error}");
                self.start_desktop_icons_later();
                return;
            }
        };
        let watch = self.loop_handle.insert_source(
            Generic::new(started.ended, Interest::READ, Mode::Level),
            |_, _, state: &mut State| {
                state.desktop_icons_ended();
                Ok(PostAction::Remove)
            },
        );
        match watch {
            Ok(watch) => {
                info!("the desktop icons run as {}", started.pid);
                self.desktop_icons.running = Some(Running {
                    pid: started.pid,
                    since: Instant::now(),
                    watch,
                });
            }
            Err(error) => warn!("cannot watch the desktop icons: {error}"),
        }
    }

    /// Stops the icons, and does not start them again.
    pub fn stop_desktop_icons(&mut self) {
        if let Some(waiting) = self.desktop_icons.waiting.take() {
            self.loop_handle.remove(waiting);
        }
        self.desktop_icons.wait = LEAST_WAIT;
        if let Some(running) = self.desktop_icons.running.take() {
            self.loop_handle.remove(running.watch);
            let pid = i32::try_from(running.pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw);
            if let Some(pid) = pid {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            }
        }
    }

    fn desktop_icons_ended(&mut self) {
        let Some(running) = self.desktop_icons.running.take() else {
            return;
        };
        if running.since.elapsed() >= STEADY {
            self.desktop_icons.wait = LEAST_WAIT;
        }
        if self.shell.desktop.behaviour.desktop_icons {
            self.start_desktop_icons_later();
        }
    }

    fn start_desktop_icons_later(&mut self) {
        let wait = self.desktop_icons.wait;
        self.desktop_icons.wait = (wait * 2).min(MOST_WAIT);
        warn!("the desktop icons start again in {wait:?}");
        let timer = self
            .loop_handle
            .insert_source(Timer::from_duration(wait), |_, (), state| {
                state.desktop_icons.waiting = None;
                state.follow_desktop_icons();
                TimeoutAction::Drop
            });
        match timer {
            Ok(token) => self.desktop_icons.waiting = Some(token),
            Err(error) => warn!("cannot start the desktop icons again: {error}"),
        }
    }
}
