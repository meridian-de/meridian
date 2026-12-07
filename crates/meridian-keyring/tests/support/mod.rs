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
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, OnceLock},
    thread,
};

use gio::{DBusCallFlags, DBusConnection, prelude::*};
use glib::{Variant, variant::ObjectPath};
use meridian_keyring::{control, exchange::Exchange};
use meridian_testing::{Bus, Client, Service, wait_until};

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
            .env("SSH_AUTH_SOCK", self.ssh_socket())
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
            self.bus.has_owner(&connection, NAME)
                && self.control_socket().exists()
                && self.ssh_socket().exists()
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

    pub fn ssh_socket(&self) -> PathBuf {
        meridian_keyring::ssh::socket_path(&self.path("runtime"))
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

pub const PROMPTER: &str = r#"<node><interface name="org.gnome.keyring.internal.Prompter">
  <method name="BeginPrompting"><arg type="o" direction="in"/></method>
  <method name="PerformPrompt">
    <arg type="o" direction="in"/><arg type="s" direction="in"/>
    <arg type="a{sv}" direction="in"/><arg type="s" direction="in"/>
  </method>
  <method name="StopPrompting"><arg type="o" direction="in"/></method>
</interface></node>"#;
pub const CALLBACK: &str = "org.gnome.keyring.internal.Prompter.Callback";

pub type Prompted = HashMap<String, Variant>;

/// The user, as a prompter answering from a script: a reply and the
/// password typed, for each prompt in turn, "no" once it runs out. "keep"
/// is a yes with the prompt's choice ticked.
pub struct User {
    pub service: Service,
    asked: Arc<Mutex<Vec<Prompted>>>,
}

impl User {
    pub fn answering(home: &Home, script: &[(&str, Option<&str>)]) -> Self {
        Self::answering_with_gate(home, script, None)
    }

    pub fn answering_when(
        home: &Home,
        script: &[(&str, Option<&str>)],
        release: std::sync::mpsc::Receiver<()>,
    ) -> Self {
        Self::answering_with_gate(home, script, Some(Arc::new(Mutex::new(release))))
    }

    fn answering_with_gate(
        home: &Home,
        script: &[(&str, Option<&str>)],
        release: Option<Arc<Mutex<std::sync::mpsc::Receiver<()>>>>,
    ) -> Self {
        let script: VecDeque<(String, Option<String>)> = script
            .iter()
            .map(|(reply, password)| ((*reply).to_owned(), password.map(str::to_owned)))
            .collect();
        let script = Mutex::new(script);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&asked);
        let connection: Arc<OnceLock<DBusConnection>> = Arc::default();
        let calling = Arc::clone(&connection);
        let exchanges: Mutex<HashMap<String, Exchange>> = Mutex::default();
        let service = Service::builder("org.gnome.keyring.SystemPrompter")
            .object("/org/gnome/keyring/Prompter", PROMPTER, move |call| {
                let sender = call.sender.clone().unwrap();
                let path: String = call.parameters.child_value(0).str().unwrap().to_owned();
                let key = format!("{sender}{path}");
                let mut exchanges = exchanges.lock().unwrap();
                let reply = match call.method.as_str() {
                    "BeginPrompting" => {
                        let exchange = exchanges.entry(key).or_default();
                        Some((String::new(), exchange.begin()))
                    }
                    "PerformPrompt" => {
                        let properties: Prompted = call.parameters.child_value(2).get().unwrap();
                        heard.lock().unwrap().push(properties);
                        let exchange = exchanges.get_mut(&key).unwrap();
                        let text: String = call.parameters.child_value(3).get().unwrap();
                        exchange.receive(&text).unwrap();
                        let (reply, password) = script
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or(("no".to_owned(), None));
                        let text = exchange
                            .send(password.as_deref().map(str::as_bytes))
                            .unwrap();
                        Some((reply, text))
                    }
                    _ => None,
                };
                // "wait" is a user who never answers.
                if reply.as_ref().is_some_and(|(reply, _)| reply == "wait") {
                    return Ok(None);
                }
                let gate = if call.method == "PerformPrompt" {
                    release.clone()
                } else {
                    None
                };
                let calling = Arc::clone(&calling);
                thread::spawn(move || {
                    if let Some(gate) = gate {
                        let _ = gate.lock().expect("prompt release lock").recv();
                    }
                    wait_until("the prompter's connection", || calling.get().is_some());
                    let connection = calling.get().unwrap();
                    let (method, arguments) = match &reply {
                        Some((reply, text)) => {
                            let properties = glib::VariantDict::new(None);
                            let reply = if reply == "keep" {
                                properties.insert("choice-chosen", true);
                                "yes"
                            } else {
                                reply.as_str()
                            };
                            (
                                "PromptReady",
                                Some(Variant::tuple_from_iter([
                                    reply.to_variant(),
                                    properties.end(),
                                    text.to_variant(),
                                ])),
                            )
                        }
                        None => ("PromptDone", None),
                    };
                    let _ = connection.call_sync(
                        Some(&sender),
                        &path,
                        CALLBACK,
                        method,
                        arguments.as_ref(),
                        None,
                        DBusCallFlags::NONE,
                        -1,
                        gio::Cancellable::NONE,
                    );
                });
                Ok(None)
            })
            .start(home.bus.address());
        let _ = connection.set(service.connection().clone());
        Self { service, asked }
    }

    pub fn asked(&self) -> Vec<Prompted> {
        self.asked.lock().unwrap().clone()
    }

    pub fn text(&self, prompt: usize, name: &str) -> String {
        self.asked()[prompt]
            .get(name)
            .and_then(|value| value.str().map(str::to_owned))
            .unwrap_or_default()
    }
}
