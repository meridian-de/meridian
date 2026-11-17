//! Being the desktop session: what D-Bus and systemd start finds it, and the
//! programs set to start with the desktop are started.

use std::{
    collections::HashMap,
    ffi::OsString,
    path::PathBuf,
    sync::{Mutex, PoisonError, mpsc},
};

use calloop::RegistrationToken;
use gio::prelude::*;
use serde::Serialize;
use tracing::{debug, warn};
use zbus::{
    blocking::Connection,
    proxy::{CacheProperties, MethodFlags},
    zvariant::{DynamicType, OwnedValue, Value},
};

use crate::{
    accent_icons::{self, AccentIcons},
    spawner::Spawner,
};

const EXPORTED: [&str; 11] = [
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "XDG_SESSION_TYPE",
    "MERIDIAN_SOCKET",
    "DESKTOP_SESSION",
    "XCURSOR_THEME",
    "XCURSOR_SIZE",
    USE_PORTAL,
    "XDG_DATA_DIRS",
];

const USE_PORTAL: &str = "GTK_USE_PORTAL";

const DATA_DIRS: &str = "XDG_DATA_DIRS";

const TARGET: &str = "meridian-session.target";

const SSH_SOCKET: &str = "meridian-keyring-ssh.socket";

/// The session's names, as the environment of everything it runs and of
/// what D-Bus and systemd start.
#[derive(Debug)]
pub struct DesktopSession {
    exported: Vec<(String, String)>,
    accent_icons: AccentIcons,
}

impl DesktopSession {
    /// Names the session in `environment`, which everything Meridian runs
    /// gets, then, away from the compositor's thread, tells D-Bus and
    /// systemd and starts the autostart programs, by `spawner` when there
    /// is one.
    pub fn start(environment: &mut Vec<(OsString, OsString)>, spawner: Option<&Spawner>) -> Self {
        let own = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        for (name, value) in [
            ("XDG_CURRENT_DESKTOP", own("XDG_CURRENT_DESKTOP")),
            ("XDG_SESSION_DESKTOP", own("XDG_SESSION_DESKTOP")),
            ("XDG_SESSION_TYPE", Some("wayland".to_owned())),
            ("DESKTOP_SESSION", own("DESKTOP_SESSION")),
        ] {
            let value = value.unwrap_or_else(|| "meridian".to_owned());
            environment.push((name.into(), value.into()));
        }
        let use_portal = own(USE_PORTAL).unwrap_or_else(|| "1".to_owned());
        environment.push((USE_PORTAL.into(), use_portal.into()));
        if let Some(base) = accent_icons::base() {
            let dirs = accent_icons::with_base(&base, own(DATA_DIRS).as_deref());
            environment.push((DATA_DIRS.into(), dirs.into()));
        }
        let mut exported: Vec<(String, String)> = EXPORTED
            .iter()
            .filter_map(|&name| {
                let value = environment
                    .iter()
                    .rev()
                    .find(|(set, _)| set == name)
                    .map(|(_, value)| value.to_string_lossy().into_owned())
                    .or_else(|| own(name))?;
                Some((name.to_owned(), value))
            })
            .collect();
        if let Some(agent) = keyring_agent() {
            environment.push(("SSH_AUTH_SOCK".into(), agent.clone().into()));
            exported.push(("SSH_AUTH_SOCK".to_owned(), agent));
        }
        let session = Self {
            exported,
            accent_icons: AccentIcons::default(),
        };
        let told = spawner.map(|spawner| spawner.start_session(&session.exported));
        if let Some(Err(error)) = &told {
            warn!("the spawner cannot start the session, so Meridian does: {error}");
        }
        if !matches!(told, Some(Ok(()))) {
            let started = session.exported.clone();
            std::thread::spawn(move || begin(&started));
        }
        session
    }

    /// Has the icons apps draw from Meridian's theme in `accent`,
    /// `0xRRGGBB`.
    pub fn follow_accent(&mut self, accent: u32) {
        self.accent_icons.follow(accent);
    }

    /// Tells D-Bus and systemd of names that changed, for what they start
    /// from now on.
    pub fn rename(&mut self, named: &[(&str, String)]) {
        for (name, value) in named {
            if let Some((_, set)) = self.exported.iter_mut().find(|(set, _)| set == name) {
                set.clone_from(value);
            }
        }
        let renamed: Vec<(String, String)> = named
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect();
        std::thread::spawn(move || {
            if let Some(bus) = session_bus() {
                tell(&bus, &renamed);
            }
        });
    }

    /// Ends the graphical session for systemd, and takes the session's names
    /// back from it, whose services outlive the session.
    pub fn end(&self) {
        let Some(bus) = session_bus() else {
            return;
        };
        let names: Vec<&str> = self
            .exported
            .iter()
            .map(|(name, _)| name.as_str())
            .filter(|&name| name != DATA_DIRS)
            .collect();
        call(&bus, SYSTEMD, "StopUnit", &(TARGET, "replace"));
        call(&bus, SYSTEMD, "UnsetEnvironment", &(names,));
        // Its data directories as they were, which the services that
        // outlive it go on needing, without the accent icons' base.
        if let Some(base) = accent_icons::base()
            && let Some(theirs) = systemd_variable(&bus, DATA_DIRS)
        {
            let left = accent_icons::without_base(&base, &theirs);
            let assignment = format!("{DATA_DIRS}={left}");
            call(&bus, SYSTEMD, "SetEnvironment", &(vec![assignment],));
        }
    }
}

/// Tells the desktop shell to run its actions, from a thread of its own
/// so a slow shell blocks that thread without stalling the compositor. The
/// thread starts with the first action and ends when this is dropped.
#[derive(Debug)]
pub struct ShellActions {
    address: Option<String>,
    sender: Option<mpsc::Sender<(&'static str, Option<OwnedValue>)>>,
    /// Tells an action again and again while its key is held.
    pub repeat: Option<RegistrationToken>,
}

impl ShellActions {
    /// Tells the shell on the session bus `environment` names, or on
    /// Meridian's own when it names none.
    pub fn new(environment: &[(OsString, OsString)]) -> Self {
        Self {
            address: bus_address(environment, BusType::Session),
            sender: None,
            repeat: None,
        }
    }

    pub fn activate(&mut self, action: &'static str) {
        self.activate_with(action, None);
    }

    /// Tells the shell an action, with its parameter when it takes one.
    pub fn activate_with(&mut self, action: &'static str, parameter: Option<OwnedValue>) {
        if self.sender.is_none() {
            let (sender, receiver) = mpsc::channel();
            let address = self.address.clone();
            let started = std::thread::Builder::new()
                .name("shell actions".to_owned())
                .spawn(move || {
                    let Some(shell) = bus(address.as_deref()).and_then(|bus| shell(&bus)) else {
                        return;
                    };
                    for (action, parameter) in receiver {
                        activate(&shell, action, parameter);
                    }
                });
            if let Err(error) = started {
                warn!("cannot start telling the shell its actions: {error}");
                return;
            }
            self.sender = Some(sender);
        }
        if let Some(sender) = &self.sender {
            let _ = sender.send((action, parameter));
        }
    }
}

fn shell(bus: &Connection) -> Option<zbus::blocking::Proxy<'static>> {
    zbus::blocking::proxy::Builder::new(bus)
        .destination(SHELL.name)
        .and_then(|builder| builder.path(SHELL.path))
        .and_then(|builder| builder.interface(SHELL.interface))
        .map(|builder| builder.cache_properties(CacheProperties::No))
        .and_then(zbus::blocking::proxy::Builder::build)
        .inspect_err(|error| warn!("cannot tell the shell its actions: {error}"))
        .ok()
}

fn activate(shell: &zbus::blocking::Proxy<'_>, action: &str, parameter: Option<OwnedValue>) {
    let arguments = (
        action,
        parameter.into_iter().collect::<Vec<_>>(),
        HashMap::<String, OwnedValue>::new(),
    );
    // A shell that is not running has nothing to be told.
    if let Err(error) =
        shell.call_with_flags::<_, _, ()>("Activate", MethodFlags::NoAutoStart.into(), &arguments)
    {
        debug!("the shell did not take {action}: {error}");
    }
}

#[derive(Clone, Copy)]
struct Destination {
    name: &'static str,
    path: &'static str,
    interface: &'static str,
}

const BUS: Destination = Destination {
    name: "org.freedesktop.DBus",
    path: "/org/freedesktop/DBus",
    interface: "org.freedesktop.DBus",
};

const SHELL: Destination = Destination {
    name: "org.meridian.Shell",
    path: "/org/meridian/Shell",
    interface: "org.gtk.Actions",
};

const SYSTEMD: Destination = Destination {
    name: "org.freedesktop.systemd1",
    path: "/org/freedesktop/systemd1",
    interface: "org.freedesktop.systemd1.Manager",
};

const WATCHER: Destination = Destination {
    name: "org.kde.StatusNotifierWatcher",
    path: "/StatusNotifierWatcher",
    interface: "org.kde.StatusNotifierWatcher",
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BusType {
    Session,
    System,
}

pub(crate) fn bus_address(environment: &[(OsString, OsString)], kind: BusType) -> Option<String> {
    let variable = match kind {
        BusType::System => "DBUS_SYSTEM_BUS_ADDRESS",
        BusType::Session => "DBUS_SESSION_BUS_ADDRESS",
    };
    environment
        .iter()
        .rev()
        .find(|(name, _)| name == variable)
        .map(|(_, address)| address.to_string_lossy().into_owned())
}

pub(crate) fn bus(address: Option<&str>) -> Option<Connection> {
    match address {
        Some(address) => bus_at(address),
        None => session_bus(),
    }
}

pub(crate) fn system_bus(address: Option<&str>) -> Option<Connection> {
    let Some(address) = address else {
        return shared(BusType::System);
    };
    bus_at(address)
}

fn keyring_agent() -> Option<String> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let agent = runtime.join("meridian/keyring/ssh");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let from = |variable: &str, fallback: &str| {
        std::env::var_os(variable)
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(fallback)))
    };
    // As systemd searches for user units, the first found deciding.
    let unit = [
        from("XDG_CONFIG_HOME", ".config").map(|config| config.join("systemd/user")),
        Some(PathBuf::from("/etc/systemd/user")),
        Some(runtime.join("systemd/user")),
        from("XDG_DATA_HOME", ".local/share").map(|data| data.join("systemd/user")),
        Some(PathBuf::from("/usr/local/lib/systemd/user")),
        Some(PathBuf::from("/usr/lib/systemd/user")),
    ]
    .into_iter()
    .flatten()
    .map(|directory| directory.join(SSH_SOCKET))
    .find(|unit| unit.symlink_metadata().is_ok());
    let installed = unit.is_some_and(|unit| {
        std::fs::canonicalize(unit).is_ok_and(|target| target != std::path::Path::new("/dev/null"))
    });
    (installed || agent.exists()).then(|| agent.to_str().map(ToOwned::to_owned))?
}

fn session_bus() -> Option<Connection> {
    shared(BusType::Session)
}

fn shared(kind: BusType) -> Option<Connection> {
    static SESSION: Mutex<Option<Connection>> = Mutex::new(None);
    static SYSTEM: Mutex<Option<Connection>> = Mutex::new(None);
    let kept = match kind {
        BusType::Session => &SESSION,
        BusType::System => &SYSTEM,
    };
    let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(connection) = kept.as_ref() {
        return Some(connection.clone());
    }
    let connected = match kind {
        BusType::Session => Connection::session(),
        BusType::System => Connection::system(),
    };
    match connected {
        Ok(connection) => Some(kept.insert(connection).clone()),
        Err(error) => {
            warn!("no {kind:?} bus: {error}");
            None
        }
    }
}

fn bus_at(address: &str) -> Option<Connection> {
    zbus::blocking::connection::Builder::address(address)
        .and_then(zbus::blocking::connection::Builder::build)
        .inspect_err(|error| warn!("no bus at {address}: {error}"))
        .ok()
}

fn call(bus: &Connection, to: Destination, method: &str, body: &(impl Serialize + DynamicType)) {
    if let Err(error) = bus.call_method(Some(to.name), to.path, Some(to.interface), method, body) {
        warn!("{}.{method} failed: {error}", to.interface);
    }
}

fn export(exported: &[(String, String)]) {
    let Some(bus) = session_bus() else {
        return;
    };
    tell(&bus, exported);
    // Only once systemd has the names, for the services it starts with the
    // session to find it.
    call(&bus, SYSTEMD, "StartUnit", &(TARGET, "replace"));
}

fn tell(bus: &Connection, exported: &[(String, String)]) {
    let base = accent_icons::base();
    let exported: Vec<(String, String)> = exported
        .iter()
        .map(|(name, value)| match &base {
            Some(base) if name == DATA_DIRS => {
                let theirs = systemd_variable(bus, DATA_DIRS);
                let dirs = accent_icons::with_base(base, Some(theirs.as_deref().unwrap_or(value)));
                (name.clone(), dirs)
            }
            _ => (name.clone(), value.clone()),
        })
        .collect();
    let activation: HashMap<&str, &str> = exported
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    call(bus, BUS, "UpdateActivationEnvironment", &(activation,));
    let assignments: Vec<String> = exported
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    call(bus, SYSTEMD, "SetEnvironment", &(assignments,));
}

fn systemd_variable(bus: &Connection, name: &str) -> Option<String> {
    let environment: OwnedValue = bus
        .call_method(
            Some(SYSTEMD.name),
            SYSTEMD.path,
            Some(PROPERTIES),
            "Get",
            &(SYSTEMD.interface, "Environment"),
        )
        .and_then(|reply| reply.body().deserialize())
        .inspect_err(|error| debug!("systemd's environment unread: {error}"))
        .ok()?;
    let assignments = Vec::<String>::try_from(environment).ok()?;
    let prefix = format!("{name}=");
    assignments
        .iter()
        .rev()
        .find_map(|assignment| assignment.strip_prefix(&prefix).map(str::to_owned))
}

pub(crate) fn begin(exported: &[(String, String)]) {
    export(exported);
    autostart(exported);
}

fn autostart(exported: &[(String, String)]) {
    let desktops: Vec<&str> = exported
        .iter()
        .find(|(name, _)| name == "XDG_CURRENT_DESKTOP")
        .map(|(_, value)| value.split(':').collect())
        .unwrap_or_default();
    let context = gio::AppLaunchContext::new();
    for (name, value) in exported {
        context.setenv(name, value);
    }
    if let Some(bus) = session_bus() {
        context.connect_launched(move |_, app, platform_data| {
            let pid = glib::VariantDict::new(Some(platform_data))
                .lookup::<i32>("pid")
                .ok()
                .flatten()
                .and_then(|pid| u32::try_from(pid).ok());
            let id = app.id().or_else(|| {
                app.downcast_ref::<gio_unix::DesktopAppInfo>()?
                    .filename()?
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into())
            });
            if let (Some(pid), Some(id)) = (pid, id) {
                put_in_scope(&bus, id.trim_end_matches(".desktop"), pid);
            }
        });
    }
    let directories = std::iter::once(glib::user_config_dir())
        .chain(glib::system_config_dirs())
        .map(|directory| directory.join("autostart"));
    let mut seen = std::collections::HashSet::new();
    for directory in directories {
        let Ok(listing) = std::fs::read_dir(&directory) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = listing
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "desktop")
            })
            .collect();
        entries.sort();
        for path in entries {
            if path
                .file_name()
                .is_some_and(|name| seen.insert(name.to_owned()))
            {
                launch(&path, &desktops, &context);
            }
        }
    }
}

const PROCESS_GONE: &str = "org.freedesktop.DBus.Error.UnixProcessIdUnknown";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

pub(crate) fn put_in_scope(bus: &Connection, id: &str, pid: u32) {
    let name = format!("app-meridian-{}-{pid}.scope", unit_escape(id));
    let properties = vec![
        ("PIDs", Value::from(vec![pid])),
        ("Slice", Value::from("app.slice")),
        ("CollectMode", Value::from("inactive-or-failed")),
    ];
    let aux: Vec<(String, Vec<(String, Value<'_>)>)> = Vec::new();
    let started = bus.call_method(
        Some(SYSTEMD.name),
        SYSTEMD.path,
        Some(SYSTEMD.interface),
        "StartTransientUnit",
        &(name.as_str(), "fail", properties, aux),
    );
    match started {
        Ok(_) => {}
        // A program that ran and ended at once is gone before its pid can be moved.
        Err(zbus::Error::MethodError(error, _, _)) if error.as_str() == PROCESS_GONE => {
            debug!("{id} ended before it could be put in a scope");
        }
        Err(error) => warn!("{}.StartTransientUnit failed: {error}", SYSTEMD.interface),
    }
}

pub(crate) fn kill_unit(bus: &Connection, unit: &str) {
    call(bus, SYSTEMD, "KillUnit", &(unit, "all", libc::SIGKILL));
}

pub(crate) fn tray_owners(bus: &Connection) -> Vec<u32> {
    let watcher = zbus::blocking::proxy::Builder::<zbus::blocking::Proxy<'_>>::new(bus)
        .destination(WATCHER.name)
        .and_then(|builder| builder.path(WATCHER.path))
        .and_then(|builder| builder.interface(PROPERTIES))
        .map(|builder| builder.cache_properties(CacheProperties::No))
        .and_then(zbus::blocking::proxy::Builder::build);
    let listed = watcher.and_then(|watcher| {
        watcher.call_with_flags::<_, _, OwnedValue>(
            "Get",
            MethodFlags::NoAutoStart.into(),
            &(WATCHER.interface, "RegisteredStatusNotifierItems"),
        )
    });
    let items = match listed {
        Ok(items) => items
            .and_then(|items| Vec::<String>::try_from(items).ok())
            .unwrap_or_default(),
        Err(error) => {
            debug!("no tray icons read: {error}");
            return Vec::new();
        }
    };
    let Ok(names) = zbus::blocking::fdo::DBusProxy::new(bus) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            // A bus name, then the path of the icon's object on it.
            let service = item.split_once('/').map_or(item.as_str(), |(name, _)| name);
            names
                .get_connection_unix_process_id(service.try_into().ok()?)
                .ok()
        })
        .collect()
}

pub(crate) fn unit_escape(name: &str) -> String {
    name.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b':' | b'_' | b'.' => {
                char::from(byte).to_string()
            }
            _ => format!("\\x{byte:02x}"),
        })
        .collect()
}

fn launch(path: &std::path::Path, desktops: &[&str], context: &gio::AppLaunchContext) {
    // None too when its TryExec is not installed.
    let Some(info) = gio_unix::DesktopAppInfo::from_filename(path) else {
        return;
    };
    let list = |key: &str| -> Vec<String> {
        info.string(key)
            .map(|value| {
                value
                    .split(';')
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let (only, not) = (list("OnlyShowIn"), list("NotShowIn"));
    if info.is_hidden() || !shown_in(&only, &not, desktops) {
        return;
    }
    if let Err(error) = info.launch(&[], Some(context)) {
        warn!("cannot autostart {}: {error}", path.display());
    }
}

fn shown_in(only: &[impl AsRef<str>], not: &[impl AsRef<str>], desktops: &[&str]) -> bool {
    for &desktop in desktops {
        if only.iter().any(|name| name.as_ref() == desktop) {
            return true;
        }
        if not.iter().any(|name| name.as_ref() == desktop) {
            return false;
        }
    }
    only.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: [&str; 0] = [];

    #[test]
    fn entries_for_no_desktop_in_particular_show_everywhere() {
        assert!(shown_in(&NONE, &NONE, &["meridian"]));
        assert!(shown_in(&NONE, &NONE, &[]));
    }

    #[test]
    fn only_the_desktops_named_show_an_entry() {
        assert!(shown_in(&["meridian"], &NONE, &["meridian"]));
        assert!(!shown_in(&["Other"], &NONE, &["meridian"]));
        assert!(shown_in(&["Other"], &NONE, &["meridian", "Other"]));
    }

    #[test]
    fn the_first_desktop_named_decides() {
        assert!(!shown_in(&NONE, &["meridian"], &["meridian"]));
        assert!(shown_in(&["meridian"], &["Other"], &["meridian", "Other"]));
        assert!(!shown_in(&["Other"], &["meridian"], &["meridian", "Other"]));
    }
}
