//! The portal started for a test, on a session bus of the test's own,
//! and called the way xdg-desktop-portal calls it.

#![allow(
    dead_code,
    reason = "each test binary uses its own part of the support code"
)]

pub mod consumer;
pub mod emulator;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    thread,
};

use meridian_testing::{Client, PATIENCE, Session, wait_until};
use serde::Serialize;
use zbus::{
    MatchRule, Message,
    blocking::{Connection, MessageIterator},
    message,
    zvariant::{DynamicType, OwnedFd, OwnedObjectPath, OwnedValue, Value},
};

pub const BACKEND: &str = "org.freedesktop.impl.portal.desktop.meridian";
pub const DESKTOP: &str = "org.freedesktop.portal.Desktop";
pub const OBJECT: &str = "/org/freedesktop/portal/desktop";

pub type Namespaces = HashMap<String, HashMap<String, OwnedValue>>;
pub type Props = HashMap<String, OwnedValue>;

pub struct Portal {
    portal: Client,
    pub connection: Connection,
    pub session: Session,
}

impl Portal {
    pub fn start() -> Self {
        Self::start_in(Session::start())
    }

    pub fn start_backend() -> Self {
        Self::launch_with(Session::start(), Session::client, false)
    }

    pub fn start_in(session: Session) -> Self {
        Self::launch(session, Session::client)
    }

    /// The portal run by `run`, which is handed the session and the
    /// command that starts it in there.
    pub fn launch(
        session: Session,
        run: impl FnOnce(&Session, std::process::Command) -> Client,
    ) -> Self {
        Self::launch_with(session, run, true)
    }

    fn launch_with(
        session: Session,
        run: impl FnOnce(&Session, std::process::Command) -> Client,
        claim_desktop_name: bool,
    ) -> Self {
        let mut command = session.command(env!("CARGO_BIN_EXE_xdg-desktop-portal-meridian"));
        // Said when a test fails.
        for variable in ["G_MESSAGES_DEBUG", "RUST_LOG"] {
            if let Some(value) = std::env::var_os(variable) {
                command.env(variable, value);
            }
        }
        let portal = run(&session, command);
        let connection = session.session_bus().connect();
        if claim_desktop_name {
            claim_desktop(&connection);
        }
        wait_until("the portal on the bus", || {
            session.session_bus().has_owner(&connection, BACKEND)
        });
        Self {
            portal,
            connection,
            session,
        }
    }

    pub fn pid(&self) -> u32 {
        self.portal.id()
    }

    /// How it ended, once it has.
    pub fn wait(&mut self) -> std::process::ExitStatus {
        self.portal.wait()
    }

    /// Calls `method` of the portal's `interface` on a thread of its own,
    /// since some only return once someone answers a dialog.
    pub fn call<B: Serialize + DynamicType + Send + 'static>(
        &self,
        interface: &str,
        method: &str,
        parameters: B,
    ) -> mpsc::Receiver<zbus::Result<Message>> {
        self.call_at(OBJECT, interface, method, parameters)
    }

    pub fn call_at<B: Serialize + DynamicType + Send + 'static>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        parameters: B,
    ) -> mpsc::Receiver<zbus::Result<Message>> {
        let (connection, path) = (self.connection.clone(), path.to_owned());
        let interface = format!("org.freedesktop.impl.portal.{interface}");
        let method = method.to_owned();
        let (answer, answered) = mpsc::channel();
        thread::spawn(move || {
            let _ = answer.send(connection.call_method(
                Some(BACKEND),
                path.as_str(),
                Some(interface.as_str()),
                method.as_str(),
                &parameters,
            ));
        });
        answered
    }

    /// Closes the simulated `org.freedesktop.portal.Desktop` connection and
    /// reconnects on a fresh unique bus name.
    pub fn reconnect_desktop(&mut self) {
        let fresh = self.session.session_bus().connect();
        let old = std::mem::replace(&mut self.connection, fresh);
        old.close().expect("frontend connection closes");
        wait_until("the previous frontend name clears", || {
            !self
                .session
                .session_bus()
                .has_owner(&self.connection, DESKTOP)
        });
        claim_desktop(&self.connection);
    }

    /// Calls `method` of the portal's `interface`, which answers with a
    /// file descriptor, and hands that over.
    pub fn call_for_fd<B: Serialize + DynamicType + Send + 'static>(
        &self,
        interface: &str,
        method: &str,
        parameters: B,
    ) -> zbus::Result<std::os::fd::OwnedFd> {
        let (connection, method) = (self.connection.clone(), method.to_owned());
        let interface = format!("org.freedesktop.impl.portal.{interface}");
        let (answer, answered) = mpsc::channel();
        thread::spawn(move || {
            let reply = connection
                .call_method(
                    Some(BACKEND),
                    OBJECT,
                    Some(interface.as_str()),
                    method.as_str(),
                    &parameters,
                )
                .and_then(|reply| {
                    let fd: OwnedFd = reply.body().deserialize()?;
                    Ok(std::os::fd::OwnedFd::from(fd))
                });
            let _ = answer.send(reply);
        });
        answered.recv_timeout(PATIENCE).expect("an answer")
    }

    pub fn read<B: Serialize + DynamicType + Send + 'static>(
        &self,
        method: &str,
        parameters: B,
    ) -> zbus::Result<Message> {
        self.call("Settings", method, parameters)
            .recv_timeout(PATIENCE)
            .expect("an answer")
    }

    pub fn read_all(&self, patterns: &[&str]) -> Namespaces {
        let patterns: Vec<String> = patterns.iter().map(|&p| p.to_owned()).collect();
        self.read("ReadAll", (patterns,))
            .expect("the settings read")
            .body()
            .deserialize()
            .expect("namespaces of keys")
    }

    pub fn read_one(&self, namespace: &str, key: &str) -> zbus::Result<OwnedValue> {
        self.read("Read", (namespace.to_owned(), key.to_owned()))
            .and_then(|reply| reply.body().deserialize())
    }

    /// Changes the appearance settings as `change` does.
    pub fn appearance(&self, change: impl FnOnce(&mut meridian_config::groups::Appearance)) {
        (self.session.config())
            .update(change)
            .expect("the appearance written");
    }

    /// Sets the dark style.
    pub fn dark(&self) {
        self.appearance(|appearance| appearance.style = meridian_config::groups::Style::Dark);
    }

    pub fn set(&self, schema: &str, key: &str, value: &str) {
        let mut command = self.session.command("gsettings");
        command.args(["set", schema, key, value]);
        assert!(command.status().expect("gsettings runs").success());
    }

    pub fn version(&self, interface: &str) -> u32 {
        let value: OwnedValue = self
            .connection
            .call_method(
                Some(BACKEND),
                OBJECT,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(
                    format!("org.freedesktop.impl.portal.{interface}"),
                    "version",
                ),
            )
            .expect("the version read")
            .body()
            .deserialize()
            .expect("a variant");
        u32::try_from(value).expect("a number")
    }

    pub fn dialogs(&self, title: &str) -> usize {
        self.session
            .compositor()
            .windows()
            .iter()
            .filter(|window| window.title == title)
            .count()
    }

    /// Answers the dialog titled `title` with `keys` once it is up.
    pub fn answer(&self, title: &str, keys: &[&str]) {
        let compositor = self.session.compositor();
        compositor.wait_window(title);
        compositor.settle();
        for key in keys {
            compositor.tap(key);
        }
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        if thread::panicking() {
            for line in self.portal.heard() {
                eprintln!("portal: {line}");
            }
        }
    }
}

pub fn response(answer: &mpsc::Receiver<zbus::Result<Message>>) -> (u32, Props) {
    answer
        .recv_timeout(PATIENCE)
        .expect("an answer")
        .expect("no error")
        .body()
        .deserialize()
        .expect("a response and results")
}

pub fn get<T>(value: &OwnedValue) -> Option<T>
where
    T: TryFrom<Value<'static>>,
    T::Error: Into<zbus::zvariant::Error>,
{
    Value::from(value.try_clone().ok()?).downcast::<T>().ok()
}

pub fn error_name(error: &zbus::Error) -> Option<&str> {
    match error {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str()),
        _ => None,
    }
}

pub fn object_path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).expect("valid object path")
}

pub type DialogArgs = (
    OwnedObjectPath,
    String,
    String,
    String,
    String,
    String,
    Props,
);

pub fn dialog(number: u32, title: &str, options: Props) -> DialogArgs {
    (
        object_path(&format!("{OBJECT}/request/test/{number}")),
        "org.example.App".to_owned(),
        String::new(),
        title.to_owned(),
        format!("Allow access to the {}?", title.to_lowercase()),
        String::new(),
        options,
    )
}

pub struct SignalLog {
    signals: Arc<Mutex<Vec<(String, Message)>>>,
}

impl SignalLog {
    pub fn subscribe(
        connection: &Connection,
        sender: Option<&str>,
        interface: &str,
        member: Option<&str>,
        path: Option<&str>,
    ) -> Self {
        let mut builder = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .interface(interface)
            .expect("valid signal interface");
        if let Some(sender) = sender {
            builder = builder.sender(sender).expect("valid signal sender");
        }
        if let Some(member) = member {
            builder = builder.member(member).expect("valid signal member");
        }
        if let Some(path) = path {
            builder = builder.path(path).expect("valid signal path");
        }
        let iter = MessageIterator::for_match_rule(builder.build(), connection, None)
            .expect("signal match rule registered");
        let signals = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&signals);
        thread::spawn(move || {
            for message in iter.flatten() {
                if let Some(name) = message.header().member() {
                    sink.lock()
                        .expect("signal log lock")
                        .push((name.as_str().to_owned(), message));
                }
            }
        });
        Self { signals }
    }

    pub fn snapshot(&self) -> Vec<(String, Message)> {
        self.signals.lock().expect("signal log lock").clone()
    }

    pub fn wait<T>(&self, what: &str, matches: impl Fn(&str, &Message) -> Option<T>) -> T {
        let mut found = None;
        wait_until(what, || {
            found = self
                .signals
                .lock()
                .expect("signal log lock")
                .iter()
                .find_map(|(name, message)| matches(name, message));
            found.is_some()
        });
        found.expect("found")
    }
}

/// The colors of a PNG the portal wrote, by where it is.
pub struct Png {
    pub width: u32,
    pub height: u32,
    channels: usize,
    pixels: Vec<u8>,
}

impl Png {
    pub fn read(uri: &str) -> Self {
        let path = meridian_desktop::exec::path_of_uri(uri).expect("a local file");
        let decoder = png::Decoder::new(std::io::BufReader::new(
            std::fs::File::open(&path).expect("the picture there"),
        ));
        let mut reader = decoder.read_info().expect("a PNG");
        let mut pixels = vec![0; reader.output_buffer_size().expect("a size")];
        let info = reader.next_frame(&mut pixels).expect("the pixels");
        assert_eq!(info.bit_depth, png::BitDepth::Eight);
        Self {
            width: info.width,
            height: info.height,
            channels: info.color_type.samples(),
            pixels,
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let start = (y * self.width + x) as usize * self.channels;
        [
            self.pixels[start],
            self.pixels[start + 1],
            self.pixels[start + 2],
        ]
    }
}

pub fn close_to(color: [u8; 3], expected: u32) -> bool {
    let [_, red, green, blue] = expected.to_be_bytes();
    meridian_testing::close_to(color, [red, green, blue], 3)
}

fn claim_desktop(connection: &Connection) {
    const DO_NOT_QUEUE: u32 = 4;
    const PRIMARY_OWNER: u32 = 1;
    let reply: u32 = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RequestName",
            &(DESKTOP, DO_NOT_QUEUE),
        )
        .expect("RequestName for org.freedesktop.portal.Desktop succeeds")
        .body()
        .deserialize()
        .expect("RequestName reply code");
    assert_eq!(reply, PRIMARY_OWNER, "test harness must own {DESKTOP}");
}
