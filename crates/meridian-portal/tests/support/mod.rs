//! The portal started for a test, on a session bus of the test's own,
//! and called the way xdg-desktop-portal calls it.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]
#![allow(
    dead_code,
    reason = "each test binary uses its own part of the support code"
)]

pub mod consumer;
pub mod emulator;

use std::{collections::HashMap, sync::mpsc, thread};

use gio::{DBusCallFlags, DBusConnection, prelude::*};
use glib::{Variant, variant::ObjectPath};
use meridian_testing::{Client, PATIENCE, Session, wait_until};

pub const BACKEND: &str = "org.freedesktop.impl.portal.desktop.meridian";
pub const DESKTOP: &str = "org.freedesktop.portal.Desktop";
pub const OBJECT: &str = "/org/freedesktop/portal/desktop";

pub type Namespaces = HashMap<String, HashMap<String, Variant>>;

pub struct Portal {
    portal: Client,
    pub connection: DBusConnection,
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
    pub fn call(
        &self,
        interface: &str,
        method: &str,
        parameters: Variant,
    ) -> mpsc::Receiver<Result<Variant, glib::Error>> {
        self.call_at(OBJECT, interface, method, Some(parameters))
    }

    pub fn call_at(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        parameters: Option<Variant>,
    ) -> mpsc::Receiver<Result<Variant, glib::Error>> {
        let (connection, path) = (self.connection.clone(), path.to_owned());
        let interface = format!("org.freedesktop.impl.portal.{interface}");
        let method = method.to_owned();
        let (answer, answered) = mpsc::channel();
        thread::spawn(move || {
            let _ = answer.send(connection.call_sync(
                Some(BACKEND),
                &path,
                &interface,
                &method,
                parameters.as_ref(),
                None,
                DBusCallFlags::NONE,
                i32::MAX,
                gio::Cancellable::NONE,
            ));
        });
        answered
    }

    /// Closes the simulated `org.freedesktop.portal.Desktop` connection and
    /// reconnects on a fresh unique bus name.
    pub fn reconnect_desktop(&mut self) {
        self.connection
            .close_sync(gio::Cancellable::NONE)
            .expect("frontend connection closes");
        let fresh = self.session.session_bus().connect();
        wait_until("the previous frontend name clears", || {
            !self.session.session_bus().has_owner(&fresh, DESKTOP)
        });
        claim_desktop(&fresh);
        self.connection = fresh;
    }

    /// Calls `method` of the portal's `interface`, which answers with a
    /// file descriptor, and hands that over.
    pub fn call_for_fd(
        &self,
        interface: &str,
        method: &str,
        parameters: Variant,
    ) -> Result<std::os::fd::OwnedFd, glib::Error> {
        let (connection, method) = (self.connection.clone(), method.to_owned());
        let interface = format!("org.freedesktop.impl.portal.{interface}");
        let (answer, answered) = mpsc::channel();
        thread::spawn(move || {
            let reply = connection.call_with_unix_fd_list_sync(
                Some(BACKEND),
                OBJECT,
                &interface,
                &method,
                Some(&parameters),
                None,
                DBusCallFlags::NONE,
                i32::MAX,
                None::<&gio::UnixFDList>,
                gio::Cancellable::NONE,
            );
            let _ = answer.send(reply.and_then(|(_, fds)| {
                fds.ok_or_else(|| glib::Error::new(gio::IOErrorEnum::Failed, "no descriptor"))?
                    .get(0)
            }));
        });
        answered.recv_timeout(PATIENCE).expect("an answer")
    }

    pub fn read(&self, method: &str, parameters: Variant) -> Result<Variant, glib::Error> {
        self.call("Settings", method, parameters)
            .recv_timeout(PATIENCE)
            .expect("an answer")
    }

    pub fn read_all(&self, patterns: &[&str]) -> Namespaces {
        let (namespaces,) = self
            .read("ReadAll", (patterns,).to_variant())
            .expect("the settings read")
            .get::<(Namespaces,)>()
            .expect("namespaces of keys");
        namespaces
    }

    pub fn read_one(&self, namespace: &str, key: &str) -> Result<Variant, glib::Error> {
        self.read("Read", (namespace, key).to_variant())
            .map(|value| value.child_value(0).as_variant().expect("a value"))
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
        self.connection
            .call_sync(
                Some(BACKEND),
                OBJECT,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(
                    &(
                        format!("org.freedesktop.impl.portal.{interface}"),
                        "version",
                    )
                        .to_variant(),
                ),
                None,
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the version read")
            .child_value(0)
            .as_variant()
            .and_then(|version| version.get())
            .expect("a number")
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

pub fn response(
    answer: &mpsc::Receiver<Result<Variant, glib::Error>>,
) -> (u32, HashMap<String, Variant>) {
    answer
        .recv_timeout(PATIENCE)
        .expect("an answer")
        .expect("no error")
        .get()
        .expect("a response and results")
}

pub fn dialog(number: u32, title: &str, options: &HashMap<&str, Variant>) -> Variant {
    Variant::tuple_from_iter([
        ObjectPath::try_from(format!("{OBJECT}/request/test/{number}"))
            .unwrap()
            .to_variant(),
        "org.example.App".to_variant(),
        "".to_variant(),
        title.to_variant(),
        format!("Allow access to the {}?", title.to_lowercase()).to_variant(),
        "".to_variant(),
        options.to_variant(),
    ])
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
        let path = gio::File::for_uri(uri).path().expect("a local file");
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

fn claim_desktop(connection: &DBusConnection) {
    const DO_NOT_QUEUE: u32 = 4;
    const PRIMARY_OWNER: u32 = 1;
    let reply = connection
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(DESKTOP, DO_NOT_QUEUE).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("RequestName for org.freedesktop.portal.Desktop succeeds");
    assert_eq!(
        reply.get::<(u32,)>(),
        Some((PRIMARY_OWNER,)),
        "test harness must own {DESKTOP}"
    );
}
