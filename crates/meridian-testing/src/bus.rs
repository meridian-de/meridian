use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Command, Stdio},
};

use zbus::blocking::Connection;

use crate::Killed;

/// A bus standing in for the session or the system one. It starts no
/// services: its services directory stays empty.
#[derive(Debug)]
pub struct Bus {
    address: String,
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
            _daemon: Killed(daemon),
        }
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    /// A connection of the test's own.
    pub fn connect(&self) -> Connection {
        zbus::blocking::connection::Builder::address(self.address.as_str())
            .expect("the bus's address is valid")
            .build()
            .expect("a connection to the test's bus")
    }

    /// Whether someone has `name` on this bus.
    pub fn has_owner(&self, connection: &Connection, name: &str) -> bool {
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &(name,),
            )
            .ok()
            .and_then(|reply| reply.body().deserialize::<bool>().ok())
            .unwrap_or(false)
    }
}
