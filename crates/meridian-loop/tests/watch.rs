//! Watching a service's properties on a bus of the test's own, while it
//! says more of them than a connection holds unread.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    cell::RefCell,
    io::Write,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use meridian_loop::{Loop, bus};

const NAME: &str = "org.example.Flood";
const PATH: &str = "/org/example/Flood";
/// Before each answer to a read of its properties, the service says 200
/// times that they changed, and once after the answer, with a value of its
/// own.
const SERVICE: &str = r#"
import sys
from gi.repository import Gio, GLib

XML = """<node><interface name="org.example.Flood">
  <method name="Invalidate"/>
  <property name="Level" type="u" access="read"/>
</interface></node>"""
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
reads = {"count": 0, "level": 0}

def changed(level, invalidated):
    values = {} if level is None else {"Level": GLib.Variant("u", level)}
    bus.emit_signal(None, "/org/example/Flood", "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        GLib.Variant("(sa{sv}as)", ("org.example.Flood", values, invalidated)))

def after(level):
    changed(level, [])
    return False

def get_property(connection, sender, path, interface, name):
    reads["count"] += 1
    for _ in range(200):
        reads["level"] += 1
        changed(reads["level"], [])
    GLib.idle_add(after, 1000000 * reads["count"])
    return GLib.Variant("u", reads["level"])

def method_call(connection, sender, path, interface, method, parameters, invocation):
    changed(None, ["Level"])
    invocation.return_value(None)

info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
bus.register_object("/org/example/Flood", info, method_call, get_property, None)
Gio.bus_own_name_on_connection(bus, "org.example.Flood", Gio.BusNameOwnerFlags.NONE,
    lambda *_: print("owned", flush=True), None)
GLib.MainLoop().run()
"#;

const HOLDER: &str = r#"
import sys
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
held = []

def asked(message):
    held.append(message)
    print("asked", flush=True)
    return False

def incoming(connection, message, is_incoming):
    if is_incoming and message.get_member() == "GetAll":
        GLib.idle_add(asked, message)
        return None
    return message

def told(source, condition):
    line = sys.stdin.readline().strip()
    if line == "release":
        bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
            "ReleaseName", GLib.Variant("(s)", ("org.example.Flood",)), None,
            Gio.DBusCallFlags.NONE, -1, None)
    elif line == "answer":
        reply = Gio.DBusMessage.new_method_reply(held[0])
        reply.set_body(GLib.Variant("(a{sv})", ({"Level": GLib.Variant("u", 1)},)))
        bus.send_message(reply, Gio.DBusSendMessageFlags.NONE)
    print(line, flush=True)
    return True

bus.add_filter(incoming)
GLib.io_add_watch(sys.stdin, GLib.IO_IN, told)
bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
    "RequestName", GLib.Variant("(su)", ("org.example.Flood", 0)), None,
    Gio.DBusCallFlags.NONE, -1, None)
print("owned", flush=True)
GLib.MainLoop().run()
"#;
const TAKER: &str = r#"
from gi.repository import Gio, GLib

XML = """<node><interface name="org.example.Flood">
  <property name="Level" type="u" access="read"/>
</interface></node>"""
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
bus.register_object("/org/example/Flood", info, None,
    lambda *_: GLib.Variant("u", 2), None)
Gio.bus_own_name_on_connection(bus, "org.example.Flood", Gio.BusNameOwnerFlags.NONE,
    lambda *_: print("owned", flush=True), None)
GLib.MainLoop().run()
"#;

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_bus(folder: &Path) -> (Killed, String) {
    let config = folder.join("bus.conf");
    std::fs::write(
        &config,
        format!(
            "<busconfig><type>session</type><listen>unix:dir={}</listen>\
             <auth>EXTERNAL</auth><policy context=\"default\">\
             <allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
            folder.display()
        ),
    )
    .unwrap();
    let mut daemon = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--nopidfile", "--print-address"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon runs");
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (Killed(daemon), address.trim().to_owned())
}

fn start_service(folder: &Path, address: &str, script: &str) -> (Killed, mpsc::Receiver<String>) {
    let path = folder.join(format!("{}.py", script.len()));
    std::fs::write(&path, script).unwrap();
    let mut service = Command::new("python3")
        .arg(&path)
        .env("DBUS_SESSION_BUS_ADDRESS", address)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3 runs");
    let mut said = BufReader::new(service.stdout.take().unwrap()).lines();
    assert_eq!(said.next().unwrap().unwrap(), "owned");
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in said.map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    (Killed(service), lines)
}

fn connect(address: &str) -> zbus::Connection {
    zbus::block_on(async { zbus::connection::Builder::address(address)?.build().await }).unwrap()
}

fn watch(connection: &zbus::Connection) -> Rc<RefCell<Vec<Option<u32>>>> {
    let levels = Rc::new(RefCell::new(Vec::new()));
    let (told, watched) = (Rc::clone(&levels), connection.clone());
    meridian_loop::spawn(async move {
        let watching = bus::watch_properties(&watched, (NAME, PATH, NAME), false).await;
        let mut watching = std::pin::pin!(watching.unwrap());
        while let Some(properties) = watching.next().await {
            told.borrow_mut()
                .push(bus::get::<u32>(&properties, "Level"));
        }
    });
    levels
}

fn wait(running: &mut Loop, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        running.turn(Some(Duration::from_millis(5))).unwrap();
    }
}

#[test]
fn properties_said_while_they_are_read_hold_up_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let (_daemon, address) = start_bus(folder.path());
    let _service = start_service(folder.path(), &address, SERVICE);
    let mut running = Loop::new().unwrap();
    let connection = connect(&address);
    let levels = watch(&connection);
    let last = |level: u32| levels.borrow().last() == Some(&Some(level));
    wait(&mut running, "the first read", || last(1_000_000));

    let invalidating = connection.clone();
    meridian_loop::spawn(async move {
        invalidating
            .call_method(Some(NAME), PATH, Some(NAME), "Invalidate", &())
            .await
            .unwrap();
    });
    wait(&mut running, "the second read", || last(2_000_000));
    assert_eq!(
        *levels.borrow(),
        [Some(200), Some(1_000_000), Some(400), Some(2_000_000)]
    );

    let pinged = Rc::new(RefCell::new(None));
    let answered = Rc::clone(&pinged);
    meridian_loop::spawn(async move {
        let ping = connection
            .call_method(
                Some(NAME),
                PATH,
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            )
            .await;
        answered.replace(Some(ping.is_ok()));
    });
    wait(&mut running, "the ping", || pinged.borrow().is_some());
    assert_eq!(*pinged.borrow(), Some(true));
}

#[test]
fn properties_read_while_another_takes_the_name_are_read_from_it() {
    let folder = tempfile::tempdir().unwrap();
    let (_daemon, address) = start_bus(folder.path());
    let (mut holder, held) = start_service(folder.path(), &address, HOLDER);
    let mut running = Loop::new().unwrap();
    let connection = connect(&address);
    let levels = watch(&connection);
    let heard = |running: &mut Loop, line: &str| {
        wait(running, line, || {
            held.try_recv().is_ok_and(|said| said == line)
        });
    };
    heard(&mut running, "asked");
    writeln!(holder.0.stdin.as_mut().unwrap(), "release").unwrap();
    heard(&mut running, "release");
    let (_taker, _) = start_service(folder.path(), &address, TAKER);
    writeln!(holder.0.stdin.as_mut().unwrap(), "answer").unwrap();
    wait(&mut running, "the taker's level", || {
        levels.borrow().last() == Some(&Some(2))
    });
}

fn say(connection: &zbus::Connection, destination: Option<&str>, text: &str) {
    zbus::block_on(connection.emit_signal(destination, PATH, NAME, "Said", &text)).unwrap();
}

fn hear<S: futures_util::Stream<Item = zbus::Message> + 'static>(
    running: &mut Loop,
    following: impl Future<Output = zbus::Result<S>> + 'static,
) -> Rc<RefCell<Option<Vec<String>>>> {
    let heard = Rc::new(RefCell::new(None));
    let told = Rc::clone(&heard);
    meridian_loop::spawn(async move {
        let mut said = std::pin::pin!(following.await.unwrap());
        told.replace(Some(Vec::new()));
        while let Some(message) = said.next().await {
            let text = message.body().deserialize::<String>().unwrap();
            told.borrow_mut().as_mut().unwrap().push(text);
        }
    });
    wait(running, "the follower", || heard.borrow().is_some());
    heard
}

fn sent(connection: &zbus::Connection) {
    zbus::block_on(connection.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetId",
        &(),
    ))
    .unwrap();
}

fn owned(connection: &zbus::Connection) {
    zbus::block_on(connection.request_name(NAME)).unwrap();
}

#[test]
fn signals_of_a_name_are_heard_from_its_owner_alone() {
    let folder = tempfile::tempdir().unwrap();
    let (_daemon, address) = start_bus(folder.path());
    let (service, forger) = (connect(&address), connect(&address));
    owned(&service);
    let mut running = Loop::new().unwrap();
    let follower = connect(&address);
    let following = follower.clone();
    let heard = hear(&mut running, async move {
        bus::signals(&following, (Some(NAME), PATH, NAME), Some("Said")).await
    });
    say(&forger, None, "forged");
    say(
        &forger,
        follower.unique_name().map(|name| name.as_str()),
        "forged",
    );
    sent(&forger);
    say(&service, None, "own");
    wait(&mut running, "the service", || {
        heard.borrow().as_ref().unwrap().last().map(String::as_str) == Some("own")
    });
    assert_eq!(*heard.borrow(), Some(vec!["own".to_owned()]));
}

#[test]
fn signals_of_a_name_follow_only_the_bus_telling_its_owner() {
    let folder = tempfile::tempdir().unwrap();
    let (_daemon, address) = start_bus(folder.path());
    let (service, forger) = (connect(&address), connect(&address));
    owned(&service);
    let mut running = Loop::new().unwrap();
    let follower = connect(&address);
    let following = follower.clone();
    let heard = hear(&mut running, async move {
        bus::signals(&following, (Some(NAME), PATH, NAME), Some("Said")).await
    });
    let follower = follower.unique_name().map(|name| name.as_str());
    let taken = (
        NAME,
        service.unique_name().unwrap().as_str(),
        forger.unique_name().unwrap().as_str(),
    );
    zbus::block_on(forger.emit_signal(
        follower,
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameOwnerChanged",
        &taken,
    ))
    .unwrap();
    say(&forger, follower, "forged");
    sent(&forger);
    say(&service, None, "own");
    wait(&mut running, "the service", || {
        heard.borrow().as_ref().unwrap().last().map(String::as_str) == Some("own")
    });
    assert_eq!(*heard.borrow(), Some(vec!["own".to_owned()]));
}

#[test]
fn signals_of_a_name_follow_it_from_owner_to_owner_in_order() {
    let folder = tempfile::tempdir().unwrap();
    let (_daemon, address) = start_bus(folder.path());
    let (first, second) = (connect(&address), connect(&address));
    owned(&first);
    let mut running = Loop::new().unwrap();
    let follower = connect(&address);
    let following = follower.clone();
    let heard = hear(&mut running, async move {
        bus::signals_of(&following, NAME).await
    });
    let unique = follower.unique_name().unwrap().to_string();
    say(&first, None, "first");
    zbus::block_on(first.release_name(NAME)).unwrap();
    say(&first, Some(&unique), "gone");
    owned(&second);
    say(&second, None, "second");
    wait(&mut running, "the second service", || {
        heard.borrow().as_ref().unwrap().last().map(String::as_str) == Some("second")
    });
    assert_eq!(
        *heard.borrow(),
        Some(vec!["first".to_owned(), "second".to_owned()])
    );
}

#[test]
fn unpolled_signals_and_owners_never_stall_the_shared_connection() {
    let folder = tempfile::tempdir().unwrap();
    let (_daemon, address) = start_bus(folder.path());
    let sender = connect(&address);
    let receiver = connect(&address);
    owned(&sender);

    let (_signals, mut owners) = zbus::block_on(async {
        let signals = bus::signals(&receiver, (Some(NAME), PATH, NAME), Some("Said"))
            .await
            .unwrap();
        let owners = bus::owners(&receiver, NAME).await.unwrap();
        (signals, Box::pin(owners))
    });
    assert_eq!(
        zbus::block_on(owners.next()),
        Some(sender.unique_name().map(ToString::to_string))
    );

    // Flood well past zbus's 64-message channel bound while neither stream is polled.
    for i in 0..400 {
        say(&sender, None, &format!("msg-{i}"));
    }
    for _ in 0..80 {
        zbus::block_on(sender.release_name(NAME)).unwrap();
        owned(&sender);
    }
    sent(&sender);

    // The shared connection still answers method calls immediately.
    let answered = zbus::block_on(async {
        let call = receiver.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetId",
            &(),
        );
        let timeout = async_io::Timer::after(Duration::from_secs(3));
        matches!(
            futures_util::future::select(std::pin::pin!(call), std::pin::pin!(timeout)).await,
            futures_util::future::Either::Left((Ok(_), _))
        )
    });
    assert!(answered, "shared zbus connection stalled on unread streams");

    // Owners preserves the loss transition and converges to the latest owner without stalling.
    assert_eq!(zbus::block_on(owners.next()), Some(None));
    assert_eq!(
        zbus::block_on(owners.next()),
        Some(sender.unique_name().map(ToString::to_string))
    );
}

const BURST_SERVICE: &str = r#"
from gi.repository import Gio, GLib

XML = """<node><interface name="org.example.Flood">
  <method name="Burst"/>
  <property name="Level" type="u" access="read"/>
</interface></node>"""
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
state = {"level": 0}

def get_property(connection, sender, path, interface, name):
    return GLib.Variant("u", state["level"])

def method_call(connection, sender, path, interface, method, parameters, invocation):
    for _ in range(400):
        state["level"] += 1
        bus.emit_signal(None, "/org/example/Flood", "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            GLib.Variant("(sa{sv}as)", ("org.example.Flood", {"Level": GLib.Variant("u", state["level"])}, [])))
    invocation.return_value(None)

info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
bus.register_object("/org/example/Flood", info, method_call, get_property, None)
Gio.bus_own_name_on_connection(bus, "org.example.Flood", Gio.BusNameOwnerFlags.NONE,
    lambda *_: print("owned", flush=True), None)
GLib.MainLoop().run()
"#;

#[test]
fn watch_properties_rereads_after_unread_signal_overflow() {
    let folder = tempfile::tempdir().unwrap();
    let (_daemon, address) = start_bus(folder.path());
    let _service = start_service(folder.path(), &address, BURST_SERVICE);
    let connection = connect(&address);
    let trigger = connect(&address);

    let mut watched = zbus::block_on(async {
        Box::pin(
            bus::watch_properties(&connection, (NAME, PATH, NAME), false)
                .await
                .unwrap(),
        )
    });
    let initial = zbus::block_on(watched.next()).unwrap();
    assert_eq!(bus::get::<u32>(&initial, "Level"), Some(0));

    // Trigger 400 PropertiesChanged signals while watched is not polled.
    zbus::block_on(trigger.call_method(Some(NAME), PATH, Some(NAME), "Burst", &())).unwrap();
    sent(&trigger);

    // The shared connection still answers method calls immediately.
    let ping = zbus::block_on(async {
        let call = connection.call_method(
            Some(NAME),
            PATH,
            Some("org.freedesktop.DBus.Peer"),
            "Ping",
            &(),
        );
        let timeout = async_io::Timer::after(Duration::from_secs(3));
        matches!(
            futures_util::future::select(std::pin::pin!(call), std::pin::pin!(timeout)).await,
            futures_util::future::Either::Left((Ok(_), _))
        )
    });
    assert!(ping, "shared zbus connection stalled during property burst");

    // Polling after overflow rereads and converges to the latest value.
    let latest = zbus::block_on(async {
        let mut level = None;
        while let Some(props) = watched.next().await {
            level = bus::get::<u32>(&props, "Level");
            if level == Some(400) {
                break;
            }
        }
        level
    });
    assert_eq!(latest, Some(400));
}

#[test]
fn owners_and_presence_preserve_loss_before_reacquire() {
    let folder = tempfile::tempdir().unwrap();
    let (_daemon, address) = start_bus(folder.path());
    let (first, second, watcher) = (connect(&address), connect(&address), connect(&address));
    owned(&first);

    let (mut owners, mut presence) = zbus::block_on(async {
        let owners = Box::pin(bus::owners(&watcher, NAME).await.unwrap());
        let presence = Box::pin(bus::presence(&watcher, NAME).await.unwrap());
        (owners, presence)
    });
    assert_eq!(
        zbus::block_on(owners.next()),
        Some(first.unique_name().map(ToString::to_string))
    );
    assert_eq!(zbus::block_on(presence.next()), Some(true));

    zbus::block_on(first.release_name(NAME)).unwrap();
    owned(&second);
    sent(&second);
    sent(&watcher);
    std::thread::sleep(Duration::from_millis(50));

    assert_eq!(zbus::block_on(owners.next()), Some(None));
    assert_eq!(
        zbus::block_on(owners.next()),
        Some(second.unique_name().map(ToString::to_string))
    );
    assert_eq!(zbus::block_on(presence.next()), Some(false));
    assert_eq!(zbus::block_on(presence.next()), Some(true));
}

#[test]
fn when_gone_fires_when_name_is_released_and_reacquired_before_poll() {
    let folder = tempfile::tempdir().unwrap();
    let (_daemon, address) = start_bus(folder.path());
    let (first, second, watcher) = (connect(&address), connect(&address), connect(&address));
    owned(&first);

    let mut running = Loop::new().unwrap();
    let gone = Rc::new(std::cell::Cell::new(false));
    let marked = Rc::clone(&gone);
    let _watch = bus::when_gone(&watcher, NAME.to_owned(), move || marked.set(true));
    for _ in 0..10 {
        running.turn(Some(Duration::from_millis(10))).unwrap();
    }
    assert!(!gone.get());

    zbus::block_on(first.release_name(NAME)).unwrap();
    owned(&second);
    sent(&second);
    sent(&watcher);
    std::thread::sleep(Duration::from_millis(50));

    wait(&mut running, "when_gone fired", || gone.get());
}
