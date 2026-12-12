//! A player saying more than a connection holds unread while it is first
//! read, on a bus of the test's own.

use std::{
    cell::RefCell,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_loop::Loop;
use meridian_mpris::Players;
use meridian_testing::Bus;

/// Before it answers a read of its player's properties, the player says
/// 200 times that its track changed, and once after the answer.
const PLAYER: &str = r#"
from gi.repository import Gio, GLib

XML = """<node>
<interface name="org.mpris.MediaPlayer2">
  <property name="Identity" type="s" access="read"/>
</interface>
<interface name="org.mpris.MediaPlayer2.Player">
  <property name="PlaybackStatus" type="s" access="read"/>
  <property name="Metadata" type="a{sv}" access="read"/>
  <property name="Position" type="x" access="read"/>
</interface></node>"""
PATH = "/org/mpris/MediaPlayer2"
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
now = {"title": "None"}

def metadata(title):
    return GLib.Variant("a{sv}", {"xesam:title": GLib.Variant("s", title)})

def told(title):
    now["title"] = title
    bus.emit_signal(None, PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged",
        GLib.Variant("(sa{sv}as)",
            ("org.mpris.MediaPlayer2.Player", {"Metadata": metadata(title)}, [])))
    return False

def get_property(connection, sender, path, interface, name):
    if name == "Identity":
        return GLib.Variant("s", "Flood")
    if name == "PlaybackStatus":
        for count in range(1, 201):
            told("Flood %d" % count)
        GLib.idle_add(told, "After")
        return GLib.Variant("s", "Playing")
    if name == "Position":
        return GLib.Variant("x", 42)
    return metadata(now["title"])

for interface in Gio.DBusNodeInfo.new_for_xml(XML).interfaces:
    bus.register_object(PATH, interface, None, get_property, None)
Gio.bus_own_name_on_connection(bus, "org.mpris.MediaPlayer2.flood",
    Gio.BusNameOwnerFlags.NONE, lambda *_: print("owned", flush=True), None)
GLib.MainLoop().run()
"#;

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[expect(
    unsafe_code,
    reason = "the environment is set before any thread reads it"
)]
fn a_player_saying_much_while_it_is_first_read_holds_up_nothing() {
    let folder = tempfile::tempdir().expect("a directory for the bus");
    let bus = Bus::start(folder.path());
    // SAFETY: the only test in its binary, before it connects to any bus.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", bus.address()) };
    let script = folder.path().join("player.py");
    std::fs::write(&script, PLAYER).expect("the player written");
    let mut player = Command::new("python3")
        .arg(&script)
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3 runs");
    let mut owned = String::new();
    BufReader::new(player.stdout.take().expect("asked for its output"))
        .read_line(&mut owned)
        .expect("the player tells it is there");
    assert_eq!(owned.trim(), "owned");
    let _player = Killed(player);

    let mut running = Loop::new().expect("a loop");
    let players = Players::watch(|| ());
    let titles = Rc::new(RefCell::new(Vec::<String>::new()));
    let (told, followed) = (Rc::clone(&titles), Rc::downgrade(&players));
    players.follow(move || {
        let Some(shown) = followed.upgrade().and_then(|players| players.shown()) else {
            return;
        };
        let mut titles = told.borrow_mut();
        if titles.last() != Some(&shown.title) {
            titles.push(shown.title);
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while titles.borrow().last().map(String::as_str) != Some("After") {
        assert!(
            Instant::now() < deadline,
            "timed out with {:?}",
            titles.borrow()
        );
        running
            .turn(Some(Duration::from_millis(5)))
            .expect("the loop turns");
    }
    assert_eq!(*titles.borrow(), ["Flood 200", "After"]);
    assert_eq!(zbus::block_on(players.position()), Some(42));
}
