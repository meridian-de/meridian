//! An app ended outright from a Mobile display's app switcher, not asked to
//! close: none stays behind a dialog asking to save, and what it had not
//! saved is lost. An app in a unit of its own goes with every process of
//! the unit; one started otherwise, as from a terminal, with the process its
//! window is of, the terminal staying. A window of Meridian's own, of a
//! stream, or of a service that is not its app's own, is asked to close.

use meridian_dmem::Places;
use rustix::process::{Pid, Signal, kill_process};
use tracing::warn;

use crate::{
    session::{self, unit_escape},
    state::State,
    window::WindowId,
};

#[derive(Debug, PartialEq, Eq)]
enum Ending {
    Unit(String),
    Process(Pid),
    Asked,
}

impl State {
    pub(crate) fn end_app(&mut self, id: WindowId) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let pid = self.app_pid(window);
        let app_id = window.app_id();
        let system = Places::system();
        let places = self
            .priority
            .as_ref()
            .map_or(&system, crate::priority::Priority::places);
        let uid = rustix::process::getuid().as_raw();
        let ending = if self.stream_of_window(id).is_some() {
            Ending::Asked
        } else {
            ending(places, uid, pid, &app_id)
        };
        match ending {
            Ending::Unit(unit) => {
                let address = session::bus_address(&self.environment, gio::BusType::Session);
                session::kill_unit(address, unit);
            }
            Ending::Process(pid) => {
                if let Err(error) = kill_process(pid, Signal::KILL) {
                    warn!("cannot kill {app_id}'s process {pid:?}: {error}");
                }
            }
            Ending::Asked => self.close(id),
        }
    }
}

fn ending(places: &Places, uid: u32, pid: Option<i32>, app_id: &str) -> Ending {
    let Some((pid, raw)) = pid
        .and_then(|pid| Some((Pid::from_raw(pid)?, u32::try_from(pid).ok()?)))
        .filter(|&(_, raw)| raw != std::process::id())
    else {
        return Ending::Asked;
    };
    if let Some(unit) = places
        .app_unit(uid, raw)
        .filter(|unit| names_app(unit, app_id))
    {
        return Ending::Unit(unit);
    }
    let in_a_service = places.cgroup_of(raw).is_some_and(|cgroup| {
        cgroup
            .rsplit('/')
            .next()
            .is_some_and(|unit| unit.ends_with(".service"))
    });
    if in_a_service {
        Ending::Asked
    } else {
        Ending::Process(pid)
    }
}

fn names_app(unit: &str, app_id: &str) -> bool {
    let escaped = unit_escape(app_id);
    let Some(name) = [".scope", ".service", ".slice"]
        .into_iter()
        .find_map(|kind| unit.strip_suffix(kind))
    else {
        return false;
    };
    !app_id.is_empty()
        && name.split('-').any(|part| {
            part.split_once('@')
                .map_or(part, |(before, _)| before)
                .eq(&escaped)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unit_is_an_app_s_when_one_of_its_parts_is_the_app_s_id() {
        assert!(names_app(
            "app-meridian-org.example.App-12.scope",
            "org.example.App"
        ));
        assert!(names_app(
            "app-flatpak-org.example.App-3.scope",
            "org.example.App"
        ));
        assert!(names_app(
            "app-org.example.App@1.service",
            "org.example.App"
        ));
        assert!(names_app("app-meridian-my\\x2dapp-4.scope", "my-app"));
        assert!(!names_app("app-meridian-footclient-1.scope", "foot"));
        assert!(!names_app(
            "app-meridian-org.example.Terminal-5.scope",
            "org.example"
        ));
        assert!(!names_app("app-meridian-org.example.App-12.scope", ""));
        assert!(!names_app("org.example.App", "org.example.App"));
    }
}
