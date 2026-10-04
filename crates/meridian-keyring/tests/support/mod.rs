//! The daemon in a home of its own, on a session bus of the test's own,
//! and what tests call it with.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]
#![allow(
    dead_code,
    reason = "each test binary uses its own part of the support code"
)]

use std::{
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use gio::{DBusCallFlags, DBusConnection, prelude::*};
use glib::{Variant, variant::ObjectPath};
use meridian_keyring::control;
use meridian_testing::{Bus, Client, wait_until};

pub const NAME: &str = "org.freedesktop.secrets";
pub const ROOT: &str = "/org/freedesktop/secrets";
pub const SERVICE: &str = "org.freedesktop.Secret.Service";
pub const COLLECTION: &str = "org.freedesktop.Secret.Collection";
pub const ITEM: &str = "org.freedesktop.Secret.Item";
pub const LOGIN: &str = "/org/freedesktop/secrets/collection/login";

pub struct Home {
    pub directory: tempfile::TempDir,
    pub bus: Bus,
    pub daemon: Option<Client>,
}

impl Home {
    pub fn new() -> Self {
        let mut home = Self::empty();
        home.start();
        home
    }

    /// The home and its bus, the daemon not started yet.
    pub fn empty() -> Self {
        let directory = tempfile::tempdir().unwrap();
        for part in ["home", "data", "runtime", "bus"] {
            std::fs::create_dir(directory.path().join(part)).unwrap();
        }
        std::fs::set_permissions(
            directory.path().join("runtime"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let bus = Bus::start(&directory.path().join("bus"));
        Self {
            directory,
            bus,
            daemon: None,
        }
    }

    pub fn path(&self, part: &str) -> PathBuf {
        self.directory.path().join(part)
    }

    pub fn keyrings(&self) -> PathBuf {
        self.path("data").join("meridian").join("keyrings")
    }

    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.path("home"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_RUNTIME_DIR", self.path("runtime"))
            .env("DBUS_SESSION_BUS_ADDRESS", self.bus.address())
            .env("LANG", "C.UTF-8");
        command
    }

    /// The daemon, taking logins from the test as from the login.
    pub fn spawn_daemon(&self) -> Client {
        let mut command = self.command(env!("CARGO_BIN_EXE_meridian-keyring"));
        command.env(
            control::LOGIN_UID,
            rustix::process::getuid().as_raw().to_string(),
        );
        Client::start(command, None)
    }

    /// Starts the daemon and waits for it to take its name and socket.
    pub fn start(&mut self) {
        self.start_with(self.spawn_daemon());
    }

    /// Waits for `daemon` to take its name and socket.
    pub fn start_with(&mut self, daemon: Client) {
        self.daemon = Some(daemon);
        let connection = self.bus.connect();
        wait_until("the daemon on the bus", || {
            self.bus.has_owner(&connection, NAME) && self.control_socket().exists()
        });
    }

    pub fn restart(&mut self) {
        if let Some(mut daemon) = self.daemon.take() {
            assert!(daemon.terminate().success());
        }
        self.start();
    }

    pub fn control_socket(&self) -> PathBuf {
        control::socket_path(&self.path("runtime"))
    }

    pub fn control(&self, operation: u8, fields: &[&[u8]]) -> u8 {
        let mut stream = UnixStream::connect(self.control_socket()).unwrap();
        stream
            .write_all(&control::encode(operation, fields))
            .unwrap();
        let mut answer = [0];
        stream.read_exact(&mut answer).unwrap();
        answer[0]
    }

    pub fn login(&self, password: &str) -> u8 {
        self.control(control::LOGIN, &[password.as_bytes()])
    }

    pub fn secret_tool(&self, arguments: &[&str], input: &str) -> String {
        let mut child = self
            .command("secret-tool")
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "secret-tool {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

pub fn call(
    connection: &DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    arguments: Option<&Variant>,
) -> Result<Variant, glib::Error> {
    connection.call_sync(
        Some(NAME),
        path,
        interface,
        method,
        arguments,
        None,
        DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    )
}

pub fn property(connection: &DBusConnection, path: &str, interface: &str, name: &str) -> Variant {
    call(
        connection,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&(interface, name).to_variant()),
    )
    .unwrap()
    .child_value(0)
    .as_variant()
    .unwrap()
}

pub fn error_name(error: &glib::Error) -> Option<String> {
    gio::DBusError::remote_error(error).map(|name| name.to_string())
}

pub fn object(path: &str) -> ObjectPath {
    ObjectPath::try_from(path).unwrap()
}

/// A plain session on `connection`.
pub fn plain_session(connection: &DBusConnection) -> String {
    let reply = call(
        connection,
        ROOT,
        SERVICE,
        "OpenSession",
        Some(&("plain", "".to_variant()).to_variant()),
    )
    .unwrap();
    reply.child_value(1).str().unwrap().to_owned()
}

pub fn secret(session: &str, value: &[u8]) -> Variant {
    Variant::tuple_from_iter([
        object(session).to_variant(),
        Variant::array_from_fixed_array::<u8>(&[]),
        Variant::array_from_fixed_array(value),
        "text/plain".to_variant(),
    ])
}

pub fn create_item(
    connection: &DBusConnection,
    collection: &str,
    session: &str,
    label: &str,
    attributes: &[(&str, &str)],
    value: &[u8],
) -> Result<String, glib::Error> {
    let properties = glib::VariantDict::new(None);
    properties.insert_value(&format!("{ITEM}.Label"), &label.to_variant());
    let attributes: std::collections::HashMap<String, String> = attributes
        .iter()
        .map(|&(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    properties.insert_value(&format!("{ITEM}.Attributes"), &attributes.to_variant());
    let reply = call(
        connection,
        collection,
        COLLECTION,
        "CreateItem",
        Some(&Variant::tuple_from_iter([
            properties.end(),
            secret(session, value),
            true.to_variant(),
        ])),
    )?;
    Ok(reply.child_value(0).str().unwrap().to_owned())
}

pub fn search(
    connection: &DBusConnection,
    attributes: &[(&str, &str)],
) -> (Vec<String>, Vec<String>) {
    let attributes: std::collections::HashMap<String, String> = attributes
        .iter()
        .map(|&(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let reply = call(
        connection,
        ROOT,
        SERVICE,
        "SearchItems",
        Some(&(attributes,).to_variant()),
    )
    .unwrap();
    let paths = |index| {
        reply
            .child_value(index)
            .get::<Vec<ObjectPath>>()
            .unwrap()
            .into_iter()
            .map(|path| path.as_str().to_owned())
            .collect()
    };
    (paths(0), paths(1))
}

pub fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}
