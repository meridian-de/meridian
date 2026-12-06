//! The app in use put first: the focused window's systemd unit gets more of
//! the CPU and keeps more of the graphics memory than the apps next to it,
//! each as the settings ask and where the system lets it.
//!
//! An app is moved into a unit of its own only once it started, so a window
//! focused as it opens may be of a process in no unit yet; its unit is
//! looked for again a few times while it stays focused.

use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use meridian_dmem::Places;

use crate::{
    control::{Prioritized, Response},
    cpu::{Cpu, Target},
    state::State,
    vram::Vram,
    window::WindowId,
};

/// How long after the focus, and after each look before, the focused
/// window's unit is looked for again while it has none.
const LOOKED_FOR_AGAIN: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(4),
];

pub struct Priority {
    places: Places,
    uid: u32,
    cpu: Option<Cpu>,
    vram: Option<Vram>,
    app: Option<(Target, String)>,
    looking_for: Option<WindowId>,
}

impl Priority {
    /// Prioritizes apps in `places`, telling systemd on the session bus at
    /// `address`, or Meridian's own with none, and following the power
    /// profile on the system bus at `system`.
    pub fn start(places: Places, address: Option<String>, system: Option<String>) -> Self {
        let uid = rustix::process::getuid().as_raw();
        Self {
            cpu: Cpu::start(&places, uid, address, system),
            vram: Vram::start(&places, uid),
            places,
            uid,
            app: None,
            looking_for: None,
        }
    }

    fn prioritized(&self, supported: bool, on: bool, unit: Option<&str>) -> Prioritized {
        let app = self
            .app
            .as_ref()
            .filter(|(of, _)| Some(of.unit.as_str()) == unit)
            .map(|(_, app)| app.clone());
        Prioritized {
            supported,
            on,
            unit: unit.map(str::to_owned),
            app,
        }
    }
}

fn target_for_pid(places: &Places, uid: u32, pid: u32) -> Option<Target> {
    let cgroup = places.app_cgroup(uid, pid)?;
    let unit = cgroup
        .components()
        .next()
        .and_then(|first| first.as_os_str().to_str())?
        .to_owned();
    Some(Target { unit, cgroup })
}

impl State {
    pub(crate) fn priority_request(&self) -> Response {
        let behaviour = &self.shell.desktop.behaviour;
        let Some(priority) = &self.priority else {
            return Response::Priority {
                cpu: Prioritized::default(),
                vram: Prioritized::default(),
            };
        };
        let cpu = priority.cpu.as_ref().filter(|cpu| cpu.reachable());
        let vram = priority.vram.as_ref();
        Response::Priority {
            cpu: priority.prioritized(
                cpu.is_some(),
                behaviour.cpu_for_focused_app,
                cpu.and_then(Cpu::weighted),
            ),
            vram: priority.prioritized(
                vram.is_some(),
                behaviour.vram_for_focused_app,
                vram.and_then(Vram::kept_for),
            ),
        }
    }

    pub(crate) fn prioritize(&mut self, focused: Option<WindowId>) {
        if !self.put_first(focused) {
            return;
        }
        let Some((id, priority)) = focused.zip(self.priority.as_mut()) else {
            return;
        };
        if priority.looking_for.replace(id) == Some(id) {
            return;
        }
        let mut looks = LOOKED_FOR_AGAIN.into_iter().skip(1);
        let looking = self.loop_handle.insert_source(
            Timer::from_duration(LOOKED_FOR_AGAIN[0]),
            move |_, (), state| {
                let again = state.focused() == Some(id) && state.put_first(Some(id));
                if let Some(wait) = looks.next().filter(|_| again) {
                    return TimeoutAction::ToDuration(wait);
                }
                if let Some(priority) = &mut state.priority {
                    priority.looking_for.take_if(|looked_for| *looked_for == id);
                }
                TimeoutAction::Drop
            },
        );
        if looking.is_err()
            && let Some(priority) = &mut self.priority
        {
            priority.looking_for = None;
        }
    }

    fn has_open_window_in_unit(&self, unit: &str) -> bool {
        let Some(priority) = &self.priority else {
            return false;
        };
        let places = &priority.places;
        let uid = priority.uid;
        self.shell
            .windows
            .iter()
            .filter(|window| window.mapped && !window.minimized)
            .any(|window| {
                self.app_pid(window)
                    .and_then(|pid| u32::try_from(pid).ok())
                    .and_then(|pid| places.app_unit(uid, pid))
                    .is_some_and(|found| found == unit)
            })
    }

    fn focus_snapshot(
        &self,
        focused: Option<WindowId>,
    ) -> (bool, Option<u32>, Option<String>, bool) {
        let locked = self.locked();
        let window = (!locked)
            .then_some(focused)
            .flatten()
            .and_then(|id| self.shell.window(id));
        let app = window.map(crate::window::Window::app_id);
        let pid = window
            .and_then(|window| self.app_pid(window))
            .and_then(|pid| u32::try_from(pid).ok());
        let prev_unit = self
            .priority
            .as_ref()
            .and_then(|priority| priority.app.as_ref())
            .map(|(target, _)| target.unit.as_str());
        let keep_previous = !locked
            && focused.is_none()
            && prev_unit.is_some_and(|unit| self.has_open_window_in_unit(unit));
        (locked, pid, app, keep_previous)
    }

    fn put_first(&mut self, focused: Option<WindowId>) -> bool {
        let behaviour = &self.shell.desktop.behaviour;
        let (cpu_wanted, vram_wanted) = (
            behaviour.cpu_for_focused_app,
            behaviour.vram_for_focused_app,
        );
        let (locked, pid, app, keep_previous) = self.focus_snapshot(focused);
        let Some(priority) = &mut self.priority else {
            return false;
        };
        if priority.vram.is_none() && priority.places.available(priority.uid) {
            priority.vram = Vram::start(&priority.places, priority.uid);
        }
        let target = if locked {
            None
        } else if let Some(pid) = pid {
            target_for_pid(&priority.places, priority.uid, pid)
        } else if keep_previous {
            priority.app.as_ref().map(|(target, _)| target.clone())
        } else {
            None
        };
        match (&target, app) {
            (Some(target), Some(app)) => priority.app = Some((target.clone(), app)),
            (None, _) => priority.app = None,
            (Some(_), None) => {}
        }
        if let Some(cpu) = &mut priority.cpu {
            cpu.weigh_for(target.clone().filter(|_| cpu_wanted));
        }
        if let Some(vram) = &mut priority.vram {
            vram.keep_for(
                target
                    .as_ref()
                    .map(|target| target.unit.clone())
                    .filter(|_| vram_wanted),
            );
        }
        !locked && pid.is_some() && target.is_none()
    }
}
