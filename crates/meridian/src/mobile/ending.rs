//! An app ended outright from a Mobile display's app switcher, not asked to
//! close: none stays behind a dialog asking to save, and what it had not
//! saved is lost. An app in a unit of its own goes with every process of
//! the unit; one started otherwise, as from a terminal, with the process its
//! window is of, the terminal staying. A window of Meridian's own, of a
//! stream, or of a service that is not its app's own, is asked to close,
//! and so is one of an app with an icon in the tray, which goes on running
//! there.

use calloop::channel;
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
        if ending == Ending::Asked {
            self.close(id);
        } else {
            self.end_unless_in_tray(id, ending, (places.clone(), uid), app_id);
        }
    }

    fn end_unless_in_tray(
        &self,
        id: WindowId,
        ending: Ending,
        (places, uid): (Places, u32),
        app_id: String,
    ) {
        let address = session::bus_address(&self.environment, session::BusType::Session);
        let (in_tray, heard) = channel::channel();
        let inserted = self
            .loop_handle
            .insert_source(heard, move |event, (), state| {
                if let channel::Event::Msg(()) = event {
                    state.close(id);
                }
            });
        if let Err(error) = inserted {
            warn!("cannot end {app_id}: {error}");
            return;
        }
        let ended = std::thread::Builder::new()
            .name("end-app".to_owned())
            .spawn(move || {
                let bus = session::bus(address.as_deref());
                let owners = bus.as_ref().map(session::tray_owners).unwrap_or_default();
                if owners
                    .into_iter()
                    .any(|owner| ending.takes(&places, uid, owner))
                {
                    let _ = in_tray.send(());
                    return;
                }
                match ending {
                    Ending::Unit(unit) => {
                        if let Some(bus) = bus {
                            session::kill_unit(&bus, &unit);
                        }
                    }
                    Ending::Process(pid) => {
                        if let Err(error) = kill_process(pid, Signal::KILL) {
                            warn!("cannot kill {app_id}'s process {pid:?}: {error}");
                        }
                    }
                    Ending::Asked => {}
                }
            });
        if let Err(error) = ended {
            warn!("cannot end an app: {error}");
        }
    }
}

impl Ending {
    fn takes(&self, places: &Places, uid: u32, pid: u32) -> bool {
        match self {
            Self::Unit(unit) => places.app_unit(uid, pid).as_ref() == Some(unit),
            Self::Process(process) => {
                i32::try_from(pid).is_ok_and(|pid| pid == process.as_raw_nonzero().get())
            }
            Self::Asked => false,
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
