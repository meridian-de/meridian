//! Starting an app from its desktop entry: its command line, in a
//! terminal when it asks for one, or over D-Bus when it is activatable,
//! the activation token handed to it either way.

use std::{
    collections::HashMap,
    os::{fd::OwnedFd, unix::process::CommandExt},
    process::{Command, Stdio},
};

use rustix::process::{Pid, PidfdFlags, pidfd_open};
use zbus::zvariant::Value;

use crate::{Action, DesktopEntry, Target, defaults::Associations, mime::Database, terminal};

const APPLICATION: &str = "org.freedesktop.Application";

/// How an app is started.
#[derive(Default)]
pub struct Launch<'a> {
    /// The token the app takes to come forward, from the compositor.
    pub token: Option<String>,
    /// Variables set, or taken away for none, beside the launcher's own.
    pub environment: Vec<(String, Option<String>)>,
    /// The terminal an app that asks for one runs in.
    pub terminal: Option<&'a DesktopEntry>,
    /// The session bus, to start an app D-Bus activates; without it such
    /// an app is run by its command line, when it has one.
    pub bus: Option<&'a zbus::Connection>,
    /// Start the process inside a systemd scope under `app.slice` pre-exec via
    /// `systemd-run --user --scope` when a user systemd manager is available.
    pub scope: bool,
}

/// A process started for an app.
#[derive(Debug)]
pub struct Launched {
    pub pid: u32,
    /// Readable once the process has ended; none when it ended before it
    /// could be opened.
    pub pidfd: Option<OwnedFd>,
    /// Whether the process was already placed in a systemd scope pre-exec.
    pub scoped: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} has no command line to run")]
    NoCommand(String),
    #[error("{0} asks for a terminal, and there is none")]
    NoTerminal(String),
    #[error("{0} did not start: {1}")]
    Spawn(String, #[source] std::io::Error),
    #[error("{0} was not activated: {1}")]
    Bus(String, #[source] Box<zbus::Error>),
    #[error("nothing opens {0}")]
    NoApp(String),
}

/// Starts `app` on `targets`: the processes started, none when D-Bus
/// started it.
///
/// # Errors
/// When it has no way to be started, or starting it failed.
pub async fn launch(
    app: &DesktopEntry,
    targets: &[Target],
    launch: &Launch<'_>,
) -> Result<Vec<Launched>, Error> {
    if app.dbus_activatable()
        && let Some(bus) = launch.bus
    {
        let data = platform_data(launch.token.as_deref());
        let reply = if targets.is_empty() {
            call(bus, app, "Activate", &(data,)).await
        } else {
            let uris: Vec<String> = targets.iter().map(Target::uri).collect();
            call(bus, app, "Open", &(uris, data)).await
        };
        return reply.map(|()| Vec::new());
    }
    let commands = app
        .commands(targets)
        .ok_or_else(|| Error::NoCommand(app.id().to_owned()))?;
    commands
        .into_iter()
        .map(|command| run(app, command, launch))
        .collect()
}

/// Asks `app` to do `action`, one its desktop entry offers.
///
/// # Errors
/// As [`launch`].
pub async fn launch_action(
    app: &DesktopEntry,
    action: &Action,
    launch: &Launch<'_>,
) -> Result<Vec<Launched>, Error> {
    if app.dbus_activatable()
        && let Some(bus) = launch.bus
    {
        let data = platform_data(launch.token.as_deref());
        let body = (action.id.as_str(), Vec::<Value<'_>>::new(), data);
        return call(bus, app, "ActivateAction", &body)
            .await
            .map(|()| Vec::new());
    }
    let commands = app
        .action_commands(action)
        .ok_or_else(|| Error::NoCommand(format!("{} {}", app.id(), action.id)))?;
    commands
        .into_iter()
        .map(|command| run(app, command, launch))
        .collect()
}

fn platform_data(token: Option<&str>) -> HashMap<&'static str, Value<'_>> {
    token
        .map(|token| {
            HashMap::from([
                ("activation-token", Value::from(token)),
                ("desktop-startup-id", Value::from(token)),
            ])
        })
        .unwrap_or_default()
}

async fn call<B>(
    bus: &zbus::Connection,
    app: &DesktopEntry,
    method: &str,
    body: &B,
) -> Result<(), Error>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let name = app.app_id();
    bus.call_method(
        Some(name),
        object_path(name).as_str(),
        Some(APPLICATION),
        method,
        body,
    )
    .await
    .map(drop)
    .map_err(|error| Error::Bus(app.id().to_owned(), Box::new(error)))
}

/// The object an activatable app is at: its id with `.` as `/` and `-`
/// as `_`.
pub fn object_path(app_id: &str) -> String {
    format!("/{}", app_id.replace('.', "/").replace('-', "_"))
}

fn env_overrides_systemd(environment: &[(String, Option<String>)]) -> bool {
    environment
        .iter()
        .any(|(name, _)| name == "DBUS_SESSION_BUS_ADDRESS" || name == "XDG_RUNTIME_DIR")
}

fn build_command(
    app: &DesktopEntry,
    program: &str,
    arguments: &[String],
    launch: &Launch<'_>,
) -> (Command, bool) {
    let scoped_prefix = if launch.scope && !env_overrides_systemd(&launch.environment) {
        let prefix = format!("app-meridian-{}", crate::system::unit_escape(app.app_id()));
        crate::system::scope_prefix(&prefix, "app.slice", Some(&app.name()))
    } else {
        None
    };
    let scoped = scoped_prefix.is_some();
    let mut process = if let Some((systemd_run, prefix)) = scoped_prefix {
        let mut command = Command::new(systemd_run);
        command.args(prefix).arg(program).args(arguments);
        command
    } else {
        let mut command = Command::new(program);
        command.args(arguments);
        command
    };
    process
        .stdin(Stdio::null())
        // A group of its own, so a signal to the launcher's group does not
        // reach every app it started.
        .process_group(0);
    if let Some(folder) = app.working_folder().filter(|folder| folder.is_dir()) {
        process.current_dir(folder);
    }
    for (name, value) in &launch.environment {
        match value {
            Some(value) => process.env(name, value),
            None => process.env_remove(name),
        };
    }
    if let Some(token) = &launch.token {
        process
            .env("XDG_ACTIVATION_TOKEN", token)
            .env("DESKTOP_STARTUP_ID", token);
    }
    (process, scoped)
}

/// Runs `command` as `app`, as [`launch`] runs its command lines: for
/// one put together of its command line and more.
///
/// # Errors
/// When it asks for a terminal and has none, or did not start.
pub fn run(
    app: &DesktopEntry,
    command: Vec<String>,
    launch: &Launch<'_>,
) -> Result<Launched, Error> {
    let command = if app.terminal() {
        let terminal = launch
            .terminal
            .ok_or_else(|| Error::NoTerminal(app.id().to_owned()))?;
        terminal::wrap(terminal, &command)
            .ok_or_else(|| Error::NoCommand(terminal.id().to_owned()))?
    } else {
        command
    };
    let Some((program, arguments)) = command.split_first() else {
        return Err(Error::NoCommand(app.id().to_owned()));
    };
    let (mut process, scoped) = build_command(app, program, arguments, launch);
    let mut child = process
        .spawn()
        .map_err(|error| Error::Spawn(app.id().to_owned(), error))?;
    let pid = child.id();
    let pidfd =
        Pid::from_raw(pid.cast_signed()).and_then(|pid| pidfd_open(pid, PidfdFlags::empty()).ok());
    // Waited for apart, so it leaves no zombie once it ends.
    let waited = std::thread::Builder::new()
        .name("launched".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    if let Err(error) = waited {
        tracing::warn!("{} is not waited for: {error}", app.id());
    }
    Ok(Launched { pid, pidfd, scoped })
}

/// The app that opens `target` by default, as the session's lists and the
/// installed apps say.
///
/// # Errors
/// When no app opens it.
pub fn opener(target: &Target) -> Result<DesktopEntry, Error> {
    opener_in(
        target,
        &crate::apps::all(),
        &Associations::load(),
        &Database::load(),
    )
    .cloned()
}

/// [`opener`] among `apps`, by `associations` and `types`.
///
/// # Errors
/// When no app opens it.
pub fn opener_in<'a>(
    target: &Target,
    apps: &'a [DesktopEntry],
    associations: &Associations,
    types: &Database,
) -> Result<&'a DesktopEntry, Error> {
    let kind = kind_of(target, types);
    associations
        .default_for(&kind, apps, types)
        .ok_or_else(|| Error::NoApp(format!("{}, a {kind}", target.uri())))
}

/// The type a target is opened as: the scheme of an address other than a
/// file's, else the file's type.
pub fn kind_of(target: &Target, types: &Database) -> String {
    if let Some(path) = target.local_path() {
        return types.guess_file(&path);
    }
    let uri = target.uri();
    let scheme = uri
        .split_once(':')
        .map_or(uri.as_str(), |(scheme, _)| scheme);
    format!("x-scheme-handler/{}", scheme.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_opens_by_its_scheme_and_a_file_by_its_type() {
        let types = Database::load_from(&[]);
        let kind = |target| kind_of(&target, &types);
        assert_eq!(
            kind(Target::Uri("HTTPS://example.org/a:b".to_owned())),
            "x-scheme-handler/https"
        );
        assert_eq!(
            kind(Target::Uri("mailto:a@example.org".to_owned())),
            "x-scheme-handler/mailto"
        );
        assert_eq!(kind(Target::Uri("file:///".to_owned())), "inode/directory");
        assert_eq!(object_path("org.example.Bus-App"), "/org/example/Bus_App");
    }

    #[test]
    fn env_overrides_systemd_blocks_runtime_dir_and_bus_changes() {
        assert!(env_overrides_systemd(&[(
            "XDG_RUNTIME_DIR".to_owned(),
            Some("/tmp/isolated".to_owned()),
        )]));
        assert!(env_overrides_systemd(&[(
            "XDG_RUNTIME_DIR".to_owned(),
            None,
        )]));
        assert!(env_overrides_systemd(&[(
            "DBUS_SESSION_BUS_ADDRESS".to_owned(),
            Some("unix:path=/tmp/bus".to_owned()),
        )]));
        assert!(!env_overrides_systemd(&[
            ("WAYLAND_DISPLAY".to_owned(), Some("wayland-1".to_owned())),
            ("WATCHDOG_USEC".to_owned(), None),
        ]));
    }
}
