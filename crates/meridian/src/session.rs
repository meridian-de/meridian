//! Being the desktop session: what D-Bus and systemd start finds it, and the
//! programs set to start with the desktop are started.

use std::{collections::HashMap, ffi::OsString, path::PathBuf};

use gio::prelude::*;
use tracing::warn;

const EXPORTED: [&str; 5] = [
    "WAYLAND_DISPLAY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "XDG_SESSION_TYPE",
    "MERIDIAN_SOCKET",
];

/// The session's names, as the environment of everything it runs and of
/// what D-Bus and systemd start.
#[derive(Debug)]
pub struct DesktopSession {
    exported: Vec<(String, String)>,
}

impl DesktopSession {
    /// Names the session in `environment`, which everything Meridian runs
    /// gets, then, away from the compositor's thread, tells D-Bus and
    /// systemd and starts the autostart programs.
    pub fn start(environment: &mut Vec<(OsString, OsString)>) -> Self {
        let own = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        for (name, value) in [
            ("XDG_CURRENT_DESKTOP", own("XDG_CURRENT_DESKTOP")),
            ("XDG_SESSION_DESKTOP", own("XDG_SESSION_DESKTOP")),
            ("XDG_SESSION_TYPE", Some("wayland".to_owned())),
        ] {
            let value = value.unwrap_or_else(|| "meridian".to_owned());
            environment.push((name.into(), value.into()));
        }
        let exported: Vec<(String, String)> = EXPORTED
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
        let session = Self { exported };
        let started = session.exported.clone();
        std::thread::spawn(move || {
            export(&started);
            autostart(&started);
        });
        session
    }

    /// Takes the session's names back from systemd, whose services outlive
    /// it.
    pub fn end(&self) {
        let Some(bus) = session_bus() else {
            return;
        };
        let names: Vec<&str> = self
            .exported
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        call(&bus, SYSTEMD, "UnsetEnvironment", &(names,).to_variant());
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

const SYSTEMD: Destination = Destination {
    name: "org.freedesktop.systemd1",
    path: "/org/freedesktop/systemd1",
    interface: "org.freedesktop.systemd1.Manager",
};

fn session_bus() -> Option<gio::DBusConnection> {
    match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(bus) => {
            // The bus going away is no reason for the compositor to.
            bus.set_exit_on_close(false);
            Some(bus)
        }
        Err(error) => {
            warn!("no session bus for the session's environment: {error}");
            None
        }
    }
}

fn call(bus: &gio::DBusConnection, to: Destination, method: &str, arguments: &glib::Variant) {
    if let Err(error) = bus.call_sync(
        Some(to.name),
        to.path,
        to.interface,
        method,
        Some(arguments),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    ) {
        warn!("{}.{method} failed: {error}", to.interface);
    }
}

fn export(exported: &[(String, String)]) {
    let Some(bus) = session_bus() else {
        return;
    };
    let activation: HashMap<&str, &str> = exported
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    call(
        &bus,
        BUS,
        "UpdateActivationEnvironment",
        &(activation,).to_variant(),
    );
    let assignments: Vec<String> = exported
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    call(
        &bus,
        SYSTEMD,
        "SetEnvironment",
        &(assignments,).to_variant(),
    );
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
