//! An app ended outright from a Mobile display's app switcher: every
//! process of a unit of its own, else the process its window is of, while
//! a window of a service that is not its app's own, or of an app with an
//! icon in the tray, is asked to close.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{
    fs,
    os::unix::{
        fs::MetadataExt,
        net::{UnixListener, UnixStream},
        process::ExitStatusExt,
    },
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use gio::prelude::*;
use meridian::control::{PointerAction, Request, Response, Switch};
use meridian_dmem::Places;
use support::{BTN_LEFT, Session, Solid, bus::Bus, wait_until};

const APP: &str = "org.example.Doomed";
const SOCKET: &str = "ENDING_TEST_SOCKET";
const TRAY: &str = "ENDING_TEST_TRAY";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WAIT: Duration = Duration::from_secs(10);

struct Tree {
    directory: tempfile::TempDir,
    places: Places,
    uid: u32,
}

impl Tree {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let uid = fs::metadata(directory.path()).unwrap().uid();
        let places = Places {
            cgroups: directory.path().join("cgroup"),
            processes: directory.path().join("proc"),
        };
        Self {
            directory,
            places,
            uid,
        }
    }

    fn put_in(&self, pid: u32, under: &str, unit: &str) {
        let uid = self.uid;
        let process = self.places.processes.join(pid.to_string());
        fs::create_dir_all(&process).unwrap();
        fs::write(
            process.join("cgroup"),
            format!("0::/user.slice/user-{uid}.slice/user@{uid}.service/{under}/{unit}\n"),
        )
        .unwrap();
    }

    fn session(&self, bus: Option<&Bus>) -> Session {
        let places = self.places.clone();
        let address = bus.map(|bus| bus.address.clone());
        Session::configured(|config| {
            config.desktop.behaviour.mobile_layout = true;
            config.cgroups = Some(places);
            if let Some(address) = address {
                config
                    .environment
                    .push(("DBUS_SESSION_BUS_ADDRESS".into(), address.into()));
            }
        })
    }
}

struct App(Child);

impl App {
    fn start(session: &Session, directory: &Path) -> Self {
        Self::named(session, directory, "app")
    }

    fn named(session: &Session, directory: &Path, name: &str) -> Self {
        Self::spawned(session, directory, name, None)
    }

    fn in_tray(session: &Session, directory: &Path, bus: &Bus) -> Self {
        Self::spawned(session, directory, "app", Some(bus))
    }

    fn spawned(session: &Session, directory: &Path, name: &str, tray: Option<&Bus>) -> Self {
        let socket = directory.join(name);
        let listener = UnixListener::bind(&socket).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "ending::app", "--ignored"])
            .env(SOCKET, &socket)
            .stdout(Stdio::null());
        if let Some(bus) = tray {
            command.env(TRAY, &bus.address);
        }
        let child = command.spawn().unwrap();
        let (stream, _) = listener.accept().unwrap();
        session.add_client(stream);
        Self(child)
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }

    fn ended(&mut self) -> ExitStatus {
        let mut status = None;
        wait_until(
            || {
                status = self.0.try_wait().unwrap();
                status.is_some()
            },
            "the app ended",
        );
        status.unwrap()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "the app the tests end"]
fn app() {
    let Some(socket) = std::env::var_os(SOCKET) else {
        return;
    };
    let _tray = std::env::var(TRAY).ok().map(|address| {
        let bus = connect(&address);
        bus.call_sync(
            Some(WATCHER),
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
            Some(&("/StatusNotifierItem",).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .unwrap();
        bus
    });
    let stream = UnixStream::connect(socket).unwrap();
    let _running = Solid::new(APP, 0x00CC00).run(stream);
    loop {
        std::thread::park();
    }
}

const SYSTEMD: &str = r#"<node><interface name="org.freedesktop.systemd1.Manager">
<method name="KillUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="i" direction="in"/></method>
</interface></node>"#;

fn connect(address: &str) -> gio::DBusConnection {
    gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap()
}

fn stand_in(
    bus: &Bus,
    (name, path): (&str, &str),
    (xml, interface): (&str, &str),
    called: impl Fn(Option<&str>, glib::Variant) + Send + 'static,
    read: impl Fn(&str) -> glib::Variant + Send + 'static,
) {
    let (ready, readied) = mpsc::channel();
    let (address, name, path) = (bus.address.clone(), name.to_owned(), path.to_owned());
    let (xml, interface) = (xml.to_owned(), interface.to_owned());
    std::thread::spawn(move || {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let bus = connect(&address);
                let node = gio::DBusNodeInfo::for_xml(&xml).unwrap();
                let interface = node.lookup_interface(&interface).unwrap();
                bus.register_object(&path, &interface)
                    .method_call(move |_, sender, _, _, _, arguments, invocation| {
                        called(sender, arguments);
                        invocation.return_value(None);
                    })
                    .property(move |_, _, _, _, property| read(property))
                    .build()
                    .unwrap();
                bus.call_sync(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "RequestName",
                    Some(&(name.as_str(), 4_u32).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                    gio::Cancellable::NONE,
                )
                .unwrap();
                ready.send(()).unwrap();
                glib::MainLoop::new(Some(&context), false).run();
            })
            .unwrap();
    });
    readied.recv_timeout(WAIT).unwrap();
}

fn fake_systemd(bus: &Bus) -> mpsc::Receiver<String> {
    let (told, heard) = mpsc::channel();
    let called = move |_: Option<&str>, arguments: glib::Variant| {
        let (unit, whom, signal) = arguments.get::<(String, String, i32)>().unwrap();
        let _ = told.send(format!("{unit} {whom} {signal}"));
    };
    let name = ("org.freedesktop.systemd1", "/org/freedesktop/systemd1");
    let interface = (SYSTEMD, "org.freedesktop.systemd1.Manager");
    stand_in(bus, name, interface, called, |_| 0_i32.to_variant());
    heard
}

const TRAY_WATCHER: &str = r#"<node><interface name="org.kde.StatusNotifierWatcher">
<method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
<property name="RegisteredStatusNotifierItems" type="as" access="read"/>
</interface></node>"#;

fn fake_watcher(bus: &Bus) {
    let registered = Arc::new(Mutex::new(Vec::<String>::new()));
    let listed = Arc::clone(&registered);
    let called = move |sender: Option<&str>, arguments: glib::Variant| {
        let (path,) = arguments.get::<(String,)>().unwrap();
        let sender = sender.unwrap();
        registered.lock().unwrap().push(format!("{sender}{path}"));
    };
    let name = (WATCHER, "/StatusNotifierWatcher");
    stand_in(bus, name, (TRAY_WATCHER, WATCHER), called, move |_| {
        listed.lock().unwrap().to_variant()
    });
}

fn overview_open(session: &Session) -> bool {
    matches!(
        session.request(Request::Overview(None)),
        Response::Overview { active: true, .. }
    )
}

fn in_the_switcher(session: &Session, tree: &Tree, under: &str, unit: &str) -> App {
    let app = App::start(session, tree.directory.path());
    tree.put_in(app.pid(), under, unit);
    switcher_open(session);
    app
}

fn switcher_open(session: &Session) {
    session.wait_window(APP);
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(session), "the overview open");
    session.settle();
}

fn throw_up(session: &Session) {
    let (width, height) = session.size;
    let to = |y: i32| {
        session.request(Request::Pointer(PointerAction::MoveTo {
            x: f64::from(width / 2),
            y: f64::from(y),
        }));
    };
    to(height / 2);
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    for step in 1..=4 {
        to(height / 2 - (height / 2 - 4) * step / 4);
        std::thread::sleep(Duration::from_millis(40));
    }
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
}

fn gone(session: &Session) {
    wait_until(
        || session.windows().iter().all(|window| window.app_id != APP),
        "the app's window gone",
    );
}

#[test]
fn a_card_thrown_up_kills_its_app_started_outside_a_unit_of_its_own() {
    let tree = Tree::new();
    let session = tree.session(None);
    let mut app = in_the_switcher(&session, &tree, "session.slice", "vte-spawn-1.scope");
    throw_up(&session);
    assert_eq!(app.ended().signal(), Some(libc::SIGKILL));
    gone(&session);
}

#[test]
fn a_card_thrown_up_kills_every_process_of_its_app_s_own_unit() {
    let tree = Tree::new();
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let killed = fake_systemd(&bus);
    let session = tree.session(Some(&bus));
    let unit = format!("app-meridian-{APP}-7.scope");
    let _app = in_the_switcher(&session, &tree, "app.slice", &unit);
    throw_up(&session);
    assert_eq!(
        killed.recv_timeout(WAIT).unwrap(),
        format!("{unit} all {}", libc::SIGKILL)
    );
}

#[test]
fn a_card_thrown_up_asks_a_window_of_another_s_service_to_close() {
    let tree = Tree::new();
    let session = tree.session(None);
    let mut app = in_the_switcher(&session, &tree, "session.slice", "meridian-portal.service");
    throw_up(&session);
    gone(&session);
    assert!(app.0.try_wait().unwrap().is_none(), "the service ended");
}

#[test]
fn a_card_thrown_up_asks_an_app_with_a_tray_icon_in_its_own_unit_to_close() {
    let tree = Tree::new();
    let bus = Bus::start(&tree.directory.path().join("bus"));
    let killed = fake_systemd(&bus);
    fake_watcher(&bus);
    let session = tree.session(Some(&bus));
    let mut app = App::in_tray(&session, tree.directory.path(), &bus);
    tree.put_in(
        app.pid(),
        "app.slice",
        &format!("app-meridian-{APP}-7.scope"),
    );
    switcher_open(&session);
    throw_up(&session);
    gone(&session);
    assert!(app.0.try_wait().unwrap().is_none(), "the app ended");
    assert!(killed.try_recv().is_err(), "its unit was killed");
}

#[test]
fn a_card_thrown_up_asks_an_app_with_a_tray_icon_started_outside_a_unit_to_close() {
    let tree = Tree::new();
    let bus = Bus::start(&tree.directory.path().join("bus"));
    fake_watcher(&bus);
    let session = tree.session(Some(&bus));
    let mut app = App::in_tray(&session, tree.directory.path(), &bus);
    tree.put_in(app.pid(), "session.slice", "vte-spawn-1.scope");
    switcher_open(&session);
    throw_up(&session);
    gone(&session);
    assert!(app.0.try_wait().unwrap().is_none(), "the app ended");
}

fn card_middle(session: &Session) -> (i32, i32) {
    match session.request(Request::Overview(None)) {
        Response::Overview { places, .. } => {
            let place = places.first().expect("a card");
            (session.size.0 / 2, place.y + place.height / 2)
        }
        other => panic!("overview: {other:?}"),
    }
}

#[test]
fn close_all_before_the_oldest_card_ends_every_app_and_goes_home() {
    let tree = Tree::new();
    let session = tree.session(None);
    let mut first = App::named(&session, tree.directory.path(), "first");
    tree.put_in(first.pid(), "session.slice", "vte-spawn-1.scope");
    wait_until(|| session.windows().len() == 1, "the first app's window");
    let mut second = App::named(&session, tree.directory.path(), "second");
    tree.put_in(second.pid(), "session.slice", "vte-spawn-2.scope");
    wait_until(|| session.windows().len() == 2, "the second app's window");
    session.request(Request::Overview(Some(Switch::On)));
    wait_until(|| overview_open(&session), "the overview open");
    session.settle();
    let (width, _) = session.size;
    let middle = card_middle(&session);
    for _ in 0..2 {
        session.drag((40, middle.1), (width - 40, middle.1));
        session.settle();
    }
    session.click(middle.0, middle.1);
    assert_eq!(first.ended().signal(), Some(libc::SIGKILL));
    assert_eq!(second.ended().signal(), Some(libc::SIGKILL));
    gone(&session);
    wait_until(|| !overview_open(&session), "the overview closed");
}
