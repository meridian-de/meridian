//! A D-Bus bus of a test's own, and what the test runs killed when done.

use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

pub struct Killed(pub Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A session bus that starts services from a directory of its own.
pub struct Bus {
    pub address: String,
    pub services: PathBuf,
    _daemon: Killed,
}

impl Bus {
    pub fn start(directory: &Path) -> Self {
        let services = directory.join("services");
        fs::create_dir_all(&services).unwrap();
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
        .unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon runs");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            address: address.trim().to_owned(),
            services,
            _daemon: Killed(daemon),
        }
    }
}
