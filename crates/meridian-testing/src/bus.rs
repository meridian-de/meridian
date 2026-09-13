use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use gio::{DBusConnection, DBusConnectionFlags};

use crate::Killed;

/// A bus standing in for the session or the system one. Only services a
/// test puts in its services directory are started on it.
#[derive(Debug)]
pub struct Bus {
    address: String,
    services: PathBuf,
    _daemon: Killed,
}

impl Bus {
    /// Starts one listening in `directory`, where it keeps its files.
    pub fn start(directory: &Path) -> Self {
        let services = directory.join("services");
        fs::create_dir_all(&services).expect("a directory for the bus's services");
        let config = directory.join("bus.conf");
        fs::write(
            &config,
            format!(
                "<busconfig>\n<type>session</type>\n<listen>unix:dir={}</listen>\n\
                 <servicedir>{}</servicedir>\n<auth>EXTERNAL</auth>\n\
                 <policy context=\"default\">\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\
                 <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy>\n</busconfig>\n",
                directory.display(),
                services.display()
            ),
        )
        .expect("the bus's configuration written");
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--nopidfile", "--print-address"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon runs");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().expect("asked for its output"))
            .read_line(&mut address)
            .expect("dbus-daemon tells its address");
        assert!(!address.trim().is_empty(), "dbus-daemon did not start");
        Self {
            address: address.trim().to_owned(),
            services,
            _daemon: Killed(daemon),
        }
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    /// A connection of the test's own.
    pub fn connect(&self) -> DBusConnection {
        DBusConnection::for_address_sync(
            &self.address,
            DBusConnectionFlags::AUTHENTICATION_CLIENT
                | DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
        )
        .expect("a connection to the test's bus")
    }

    /// Lets the bus start `command`, a line of `env` assignments and
    /// arguments, when someone asks for `name`.
    pub fn add_service(&self, name: &str, command: &str) {
        fs::write(
            self.services.join(format!("{name}.service")),
            format!("[D-BUS Service]\nName={name}\nExec=/usr/bin/env -i {command}\n"),
        )
        .expect("the service file written");
    }

    /// Whether someone has `name` on this bus.
    pub fn has_owner(&self, connection: &DBusConnection, name: &str) -> bool {
        use glib::prelude::*;
        connection
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                Some(&(name,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .is_ok_and(|reply| reply.get() == Some((true,)))
    }
}
