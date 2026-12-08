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

use meridian_keyring::{control, exchange::Exchange};
use meridian_testing::{Bus, Client, Reply, Service, value, wait_until};
use zbus::{
    blocking::Connection,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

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

pub fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    arguments: &B,
) -> zbus::Result<zbus::Message> {
    connection.call_method(Some(NAME), path, Some(interface), method, arguments)
}

pub fn property(connection: &Connection, path: &str, interface: &str, name: &str) -> OwnedValue {
    call(
        connection,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(interface, name),
    )
    .unwrap()
    .body()
    .deserialize()
    .unwrap()
}

pub fn error_name(error: &zbus::Error) -> Option<String> {
    match error {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str().to_owned()),
        _ => None,
    }
}

pub fn object(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).unwrap()
}

/// A plain session on `connection`.
pub fn plain_session(connection: &Connection) -> String {
    let reply = call(
        connection,
        ROOT,
        SERVICE,
        "OpenSession",
        &("plain", Value::from("")),
    )
    .unwrap();
    let (_, path): (OwnedValue, OwnedObjectPath) = reply.body().deserialize().unwrap();
    path.as_str().to_owned()
}

pub fn secret(session: &str, bytes: &[u8]) -> (OwnedObjectPath, Vec<u8>, Vec<u8>, String) {
    (
        object(session),
        Vec::new(),
        bytes.to_vec(),
        "text/plain".to_owned(),
    )
}

pub fn create_item(
    connection: &Connection,
    collection: &str,
    session: &str,
    label: &str,
    attributes: &[(&str, &str)],
    bytes: &[u8],
) -> zbus::Result<String> {
    let attributes: HashMap<String, String> = attributes
        .iter()
        .map(|&(name, val)| (name.to_owned(), val.to_owned()))
        .collect();
    let properties = HashMap::from([
        (format!("{ITEM}.Label"), value(label)),
        (format!("{ITEM}.Attributes"), value(attributes)),
    ]);
    let reply = call(
        connection,
        collection,
        COLLECTION,
        "CreateItem",
        &(properties, secret(session, bytes), true),
    )?;
    let (item, _): (OwnedObjectPath, OwnedObjectPath) = reply.body().deserialize().unwrap();
    Ok(item.as_str().to_owned())
}

pub fn search(connection: &Connection, attributes: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
    let attributes: HashMap<String, String> = attributes
        .iter()
        .map(|&(name, val)| (name.to_owned(), val.to_owned()))
        .collect();
    let reply = call(connection, ROOT, SERVICE, "SearchItems", &(attributes,)).unwrap();
    let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
        reply.body().deserialize().unwrap();
    let strings = |paths: Vec<OwnedObjectPath>| {
        paths
            .into_iter()
            .map(|path| path.as_str().to_owned())
            .collect()
    };
    (strings(unlocked), strings(locked))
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

pub type Prompted = HashMap<String, OwnedValue>;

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
        let connection: Arc<OnceLock<Connection>> = Arc::default();
        let calling = Arc::clone(&connection);
        let exchanges: Mutex<HashMap<String, Exchange>> = Mutex::default();
        let service = Service::builder("org.gnome.keyring.SystemPrompter")
            .object("/org/gnome/keyring/Prompter", PROMPTER, move |call| {
                let sender = call.sender.clone().unwrap();
                let mut exchanges = exchanges.lock().unwrap();
                let (path, reply) = match call.method.as_str() {
                    "BeginPrompting" => {
                        let (path,): (OwnedObjectPath,) = call.args();
                        let path = path.as_str().to_owned();
                        let key = format!("{sender}{path}");
                        let exchange = exchanges.entry(key).or_default();
                        (path, Some((String::new(), exchange.begin())))
                    }
                    "PerformPrompt" => {
                        let (path, _, properties, text): (
                            OwnedObjectPath,
                            String,
                            Prompted,
                            String,
                        ) = call.args();
                        let path = path.as_str().to_owned();
                        let key = format!("{sender}{path}");
                        heard.lock().unwrap().push(properties);
                        let exchange = exchanges.get_mut(&key).unwrap();
                        exchange.receive(&text).unwrap();
                        let (reply, password) = script
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or(("no".to_owned(), None));
                        let text = exchange
                            .send(password.as_deref().map(str::as_bytes))
                            .unwrap();
                        (path, Some((reply, text)))
                    }
                    _ => {
                        let (path,): (OwnedObjectPath,) = call.args();
                        (path.as_str().to_owned(), None)
                    }
                };
                // "wait" is a user who never answers.
                if reply.as_ref().is_some_and(|(reply, _)| reply == "wait") {
                    return Ok(Reply::empty());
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
                    match &reply {
                        Some((reply, text)) => {
                            let mut properties = HashMap::<&str, OwnedValue>::new();
                            let reply = if reply == "keep" {
                                properties.insert("choice-chosen", value(true));
                                "yes"
                            } else {
                                reply.as_str()
                            };
                            let _ = connection.call_method(
                                Some(sender.as_str()),
                                path.as_str(),
                                Some(CALLBACK),
                                "PromptReady",
                                &(reply, properties, text.as_str()),
                            );
                        }
                        None => {
                            let _ = connection.call_method(
                                Some(sender.as_str()),
                                path.as_str(),
                                Some(CALLBACK),
                                "PromptDone",
                                &(),
                            );
                        }
                    }
                });
                Ok(Reply::empty())
            })
            .start(home.bus.address());
        let _ = connection.set(service.connection().clone());
        Self { service, asked }
    }

    pub fn asked(&self) -> Vec<Prompted> {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .map(|prompted| {
                prompted
                    .iter()
                    .map(|(k, v)| (k.clone(), v.try_clone().unwrap()))
                    .collect()
            })
            .collect()
    }

    pub fn text(&self, prompt: usize, name: &str) -> String {
        self.asked()[prompt]
            .get(name)
            .and_then(|val| <&str>::try_from(val).ok().map(str::to_owned))
            .unwrap_or_default()
    }
}
