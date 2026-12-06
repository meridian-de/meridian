//! Shell commands run in the session.

use std::{os::unix::process::ExitStatusExt, process::ExitStatus};

use super::State;
use crate::{
    session,
    spawner::{self, Program, Started},
};

impl State {
    /// Runs a shell command in the session, reaped once it ends.
    pub fn spawn(&self, command: &str) {
        self.run_command(command);
    }

    /// Runs a shell command that starts an app in a scope of its own under
    /// `app.slice`, pre-exec via `systemd-run --user --scope` when user
    /// systemd is running and no custom test bus overrides the session bus.
    pub fn spawn_app(&self, command: &str, id: &str) {
        let custom_bus = session::bus_address(&self.environment, session::BusType::Session);
        if custom_bus.is_none() {
            let prefix = format!("app-meridian-{}", meridian_desktop::system::unit_escape(id));
            if let Some((systemd_run, mut args)) =
                meridian_desktop::system::scope_prefix(&prefix, "app.slice", None)
            {
                args.extend(["/bin/sh".into(), "-c".into(), command.into()]);
                let program = Program {
                    program: systemd_run.into_os_string(),
                    args,
                    environment: self.environment.clone(),
                    ..Program::default()
                };
                if let Err(error) = spawner::run(self.spawner.as_ref(), program) {
                    tracing::warn!("could not run {command}: {error}");
                }
                return;
            }
        }
        let Some(started) = self.run_command(command) else {
            return;
        };
        let id = id.to_owned();
        std::thread::spawn(move || {
            if let Some(bus) = session::bus(custom_bus.as_deref()) {
                session::put_in_scope(&bus, &id, started.pid);
            }
        });
    }

    /// Runs a shell command in the session, and quits once it ends, or at
    /// once when it cannot run.
    pub fn spawn_to_end(&self, command: &str) {
        let Some(started) = self.run_command(command) else {
            // As a shell says of a command it cannot run.
            self.startup_status.set(127);
            self.stop();
            return;
        };
        let (ended, heard) = calloop::channel::channel::<Option<ExitStatus>>();
        let inserted = self.loop_handle.insert_source(heard, |event, (), state| {
            if let calloop::channel::Event::Msg(Some(status)) = event {
                state.startup_status.set(status_byte(status));
            }
            state.stop();
        });
        if inserted.is_err() {
            tracing::warn!("cannot follow {command}: quitting");
            self.stop();
            return;
        }
        std::thread::spawn(move || {
            let _ = ended.send(started.wait());
        });
    }

    pub(crate) fn startup_status(&self) -> u8 {
        self.startup_status.get()
    }

    fn run_command(&self, command: &str) -> Option<Started> {
        let program = Program {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), command.into()],
            environment: self.environment.clone(),
            ..Program::default()
        };
        spawner::run(self.spawner.as_ref(), program)
            .inspect_err(|error| tracing::warn!("could not run {command}: {error}"))
            .ok()
    }
}

fn status_byte(status: ExitStatus) -> u8 {
    let code = status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal));
    code.map_or(1, |code| u8::try_from(code & 0xff).unwrap_or(1))
}
