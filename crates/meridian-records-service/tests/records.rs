//! The records service on a bus of the test's own, asked as apps ask it.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    cell::RefCell,
    collections::HashMap,
    path::Path,
    process::{Child, Command},
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use gio::prelude::*;
use meridian_records::{Card, Changed, Records, State, Way, vcard::Phone};
use meridian_testing::{Bus, Service};
use tempfile::TempDir;

const SERVICE: &str = env!("CARGO_BIN_EXE_meridian-records");

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Running {
    folder: TempDir,
    bus: Bus,
    service: Option<Killed>,
}

impl Running {
    fn start() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let bus = Bus::start(&folder.path().join("bus"));
        let service = Self::spawn(&folder, &bus);
        Self {
            folder,
            bus,
            service: Some(service),
        }
    }

    fn spawn(folder: &TempDir, bus: &Bus) -> Killed {
        let service = Killed(
            Command::new(SERVICE)
                .env("DBUS_SESSION_BUS_ADDRESS", bus.address())
                .env("MERIDIAN_RECORDS_DIR", folder.path().join("records"))
                .spawn()
                .unwrap(),
        );
        let connection = bus.connect();
        meridian_testing::wait_until("the records on the bus", || {
            connection
                .call_sync(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "NameHasOwner",
                    Some(&(meridian_records::NAME,).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                    gio::Cancellable::NONE,
                )
                .ok()
                .and_then(|reply| reply.get::<(bool,)>())
                .is_some_and(|(owned,)| owned)
        });
        service
    }
}

pub(crate) fn records(bus: &Bus) -> Records {
    let connection = zbus::block_on(
        zbus::connection::Builder::address(bus.address())
            .unwrap()
            .build(),
    )
    .unwrap();
    Records::on(&connection)
}

fn follow(
    context: &glib::MainContext,
    records: &Records,
) -> (Rc<RefCell<Vec<Changed>>>, glib::JoinHandle<()>) {
    let told: Rc<RefCell<Vec<Changed>>> = Rc::default();
    let heard = Rc::clone(&told);
    let mut changes = context.block_on(records.follow()).unwrap();
    let following = context.spawn_local(async move {
        while let Some(changed) = changes.next().await {
            heard.borrow_mut().push(changed);
        }
    });
    (told, following)
}

fn card(name: &str, number: &str) -> Card {
    let mut card = Card::new("", name);
    card.phones.push(Phone {
        number: number.to_owned(),
        kind: meridian_records::vcard::Kind::Mobile,
    });
    card
}

fn until(context: &glib::MainContext, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn contacts_saved_are_told_found_by_number_and_joined_into_one_person() {
    let running = Running::start();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let records = records(&running.bus);
            let (told, _following) = follow(&context, &records);
            let home = context
                .block_on(records.save(None, &card("Grace", "+1 555 010 2030")))
                .unwrap();
            let work = context
                .block_on(records.save(None, &card("Grace Hopper", "(555) 010-2030")))
                .unwrap();
            until(&context, "both saves told", || told.borrow().len() == 2);
            assert!(
                told.borrow()
                    .iter()
                    .all(|changed| *changed == Changed::Contacts)
            );

            // Every digit alike beats the last nine alike.
            let named = context
                .block_on(records.named("5550102030"))
                .unwrap()
                .unwrap();
            assert_eq!(named.name, "Grace Hopper");
            let named = context
                .block_on(records.named("+1 555 010 2030"))
                .unwrap()
                .unwrap();
            assert_eq!(named.name, "Grace");
            assert_eq!(context.block_on(records.named("112")).unwrap(), None);

            let suggested = context.block_on(records.suggested()).unwrap();
            assert_eq!(suggested.len(), 1);
            assert!(suggested[0].contains(&home) && suggested[0].contains(&work));
            context
                .block_on(records.join(&[home.clone(), work.clone()]))
                .unwrap();
            let people = context.block_on(records.people()).unwrap();
            assert_eq!(people.len(), 1);
            assert_eq!(people[0].shown_name(), "Grace");
            assert_eq!(people[0].phones().len(), 1);

            let mut renamed = people[0].entries[0].card.clone();
            renamed.name = "Admiral Hopper".to_owned();
            context
                .block_on(records.save(Some(&people[0].entries[0].id), &renamed))
                .unwrap();
            let people = context.block_on(records.people()).unwrap();
            assert!(
                people[0]
                    .entries
                    .iter()
                    .any(|entry| entry.card.name == "Admiral Hopper")
            );
            assert!(
                context
                    .block_on(records.save(Some("nobody"), &renamed))
                    .is_err()
            );
        })
        .unwrap();
}

#[test]
fn calls_messages_and_following_are_kept_across_a_restart() {
    let mut running = Running::start();
    let context = glib::MainContext::new();
    // Asks nothing else, so the service started again knows it only from
    // being asked to tell it.
    let follower = records(&running.bus);
    let records = records(&running.bus);
    let (told, _following) = context
        .with_thread_default(|| {
            let (told, following) = follow(&context, &follower);
            context
                .block_on(records.add_call("+15550102030", Way::Missed, 100, 0))
                .unwrap();
            let (id, added) = context
                .block_on(records.add_text("+15550102030", "call me", 101, State::Received))
                .unwrap();
            assert!(added);
            let again = context
                .block_on(records.add_text("+15550102030", "call me", 101, State::Received))
                .unwrap();
            assert_eq!(again, (id, false));
            until(&context, "the call and the message told", || {
                let told = told.borrow();
                told.contains(&Changed::Calls)
                    && told.contains(&Changed::Messages("+15550102030".to_owned()))
            });
            (told, following)
        })
        .unwrap();

    told.borrow_mut().clear();
    running.service = None;
    running.service = Some(Running::spawn(&running.folder, &running.bus));
    context
        .with_thread_default(|| {
            let calls = context.block_on(records.recent_calls(10)).unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].way, Way::Missed);
            let conversations = context.block_on(records.conversations()).unwrap();
            assert_eq!(conversations.len(), 1);
            assert_eq!(conversations[0].unread, 1);
            context.block_on(records.mark_read("+15550102030")).unwrap();
            let texts = context.block_on(records.texts("+15550102030")).unwrap();
            assert!(texts[0].read);
            context.block_on(records.clear_calls()).unwrap();
            assert!(
                context
                    .block_on(records.recent_calls(10))
                    .unwrap()
                    .is_empty()
            );
            // Following goes on with the service started again.
            until(&context, "the calls cleared told", || {
                told.borrow().contains(&Changed::Calls)
            });
        })
        .unwrap();
}

const STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const APP: &str = "org.example.Boxed";

type Entries = Arc<Mutex<HashMap<String, HashMap<String, Vec<String>>>>>;

fn permission_store(bus: &Bus) -> (Service, Entries) {
    let entries: Entries = Arc::default();
    let kept = Arc::clone(&entries);
    let service = Service::builder(STORE)
        .object(
            STORE_PATH,
            r#"<node><interface name="org.freedesktop.impl.portal.PermissionStore">
  <method name="Lookup"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sas}" direction="out"/><arg type="v" direction="out"/></method>
  <method name="SetPermission"><arg type="s" direction="in"/><arg type="b" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/></method>
  <signal name="Changed"><arg type="s"/><arg type="s"/><arg type="b"/><arg type="v"/><arg type="a{sas}"/></signal>
</interface></node>"#,
            move |call| {
                let mut kept = kept.lock().unwrap();
                if call.method == "Lookup" {
                    let (table, id): (String, String) = call.parameters.get().unwrap();
                    assert_eq!(table, "meridian-records");
                    let Some(apps) = kept.get(&id) else {
                        let missing = "org.freedesktop.portal.Error.NotFound".to_owned();
                        return Err((missing, format!("no entry {id}")));
                    };
                    let data = glib::Variant::from_variant(&"".to_variant());
                    return Ok(Some((apps, data).to_variant()));
                }
                let (_, _, id, app, permissions): (String, bool, String, String, Vec<String>) =
                    call.parameters.get().unwrap();
                kept.entry(id).or_default().insert(app, permissions);
                Ok(None)
            },
        )
        .start(bus.address());
    (service, entries)
}

fn access(bus: &Bus) -> (Service, Arc<Mutex<u32>>) {
    let answer = Arc::new(Mutex::new(1));
    let given = Arc::clone(&answer);
    let service = access_answering(bus, move || *given.lock().unwrap());
    (service, answer)
}

fn access_answering(bus: &Bus, answering: impl Fn() -> u32 + Send + 'static) -> Service {
    Service::builder("org.freedesktop.impl.portal.desktop.meridian")
        .object(
            "/org/freedesktop/portal/desktop",
            r#"<node><interface name="org.freedesktop.impl.portal.Access">
  <method name="AccessDialog"><arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="u" direction="out"/><arg type="a{sv}" direction="out"/></method>
</interface></node>"#,
            move |_| Ok(Some((answering(), glib::VariantDict::new(None)).to_variant())),
        )
        .start(bus.address())
}

fn call_boxed(folder: &Path, bus: &Bus, method: &str) -> bool {
    let mut command = boxed(folder, bus);
    command
        .args([
            "gdbus",
            "call",
            "--session",
            "--dest",
            meridian_records::NAME,
        ])
        .args(["--object-path", meridian_records::PATH, "--method", method]);
    let output = command.output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() || error.contains("AccessDenied"),
        "{method} failed: {error}"
    );
    output.status.success()
}

fn boxed(folder: &Path, bus: &Bus) -> Command {
    let info = folder.join("flatpak-info");
    std::fs::write(&info, format!("[Application]\nname={APP}\n")).unwrap();
    let mut command = Command::new("bwrap");
    command
        .args(["--ro-bind", "/usr", "/usr"])
        .args(["--symlink", "usr/lib64", "/lib64"])
        .args(["--symlink", "usr/lib", "/lib"])
        .args(["--symlink", "usr/bin", "/bin"])
        .args(["--proc", "/proc", "--dev", "/dev"])
        .arg("--bind")
        .args([folder, folder])
        .arg("--ro-bind")
        .arg(&info)
        .arg("/.flatpak-info")
        .env("DBUS_SESSION_BUS_ADDRESS", bus.address());
    command
}

fn heard_boxed(folder: &Path, bus: &Bus, follows: impl FnOnce()) -> Vec<String> {
    let listener = folder.join("listen.py");
    std::fs::write(
        &listener,
        r#"import sys
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
bus.signal_subscribe("org.meridian.Records", None, "Changed", "/org/meridian/Records", None,
    Gio.DBusSignalFlags.NONE, lambda *told: print(told[3], flush=True))
bus.call_sync("org.meridian.Records", "/org/meridian/Records", "org.meridian.Records.Following",
    "Follow", None, None, Gio.DBusCallFlags.NONE, -1, None)
print("following", flush=True)
loop = GLib.MainLoop()
GLib.timeout_add(1500, loop.quit)
loop.run()
"#,
    )
    .unwrap();
    let mut command = boxed(folder, bus);
    command
        .arg("python3")
        .arg(&listener)
        .stdout(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().unwrap()));
    assert_eq!(lines.next().unwrap().unwrap(), "following");
    follows();
    let heard = lines.map(Result::unwrap).collect();
    child.wait().unwrap();
    heard
}

#[test]
fn a_sandboxed_app_uses_only_the_kinds_it_was_let_use_asked_once_each() {
    let running = Running::start();
    let (store, entries) = permission_store(&running.bus);
    let (portal, answer) = access(&running.bus);
    let (folder, bus) = (running.folder.path(), &running.bus);
    let asked = || portal.calls_to("AccessDialog").len();

    *answer.lock().unwrap() = 2;
    assert!(!call_boxed(
        folder,
        bus,
        "org.meridian.Records.Contacts.People"
    ));
    assert_eq!(asked(), 1);
    assert!(
        entries.lock().unwrap().is_empty(),
        "a closed question is not kept"
    );

    *answer.lock().unwrap() = 1;
    assert!(!call_boxed(
        folder,
        bus,
        "org.meridian.Records.Contacts.People"
    ));
    assert!(!call_boxed(
        folder,
        bus,
        "org.meridian.Records.Contacts.People"
    ));
    assert_eq!(asked(), 2);
    assert_eq!(
        entries.lock().unwrap()["contacts"][APP],
        vec!["no".to_owned()]
    );

    *answer.lock().unwrap() = 0;
    assert!(call_boxed(
        folder,
        bus,
        "org.meridian.Records.Calendars.Calendars"
    ));
    assert!(call_boxed(
        folder,
        bus,
        "org.meridian.Records.Calendars.Calendars"
    ));
    assert_eq!(asked(), 3);
    let question = &portal.calls_to("AccessDialog")[2].parameters;
    assert_eq!(question.child_value(1).get::<String>().unwrap(), APP);
    assert_eq!(
        question.child_value(4).get::<String>().unwrap(),
        "Allow access to your calendars?"
    );

    assert!(!call_boxed(
        folder,
        bus,
        "org.meridian.Records.Accounts.Accounts"
    ));
    assert_eq!(asked(), 3, "accounts are never asked for");

    // Of what changes, the app is told only of the calendars it may use;
    // the session hears both.
    let context = glib::MainContext::new();
    let (heard, session_heard) = context
        .with_thread_default(|| {
            let records = records(bus);
            let (told, _following) = follow(&context, &records);
            let heard = heard_boxed(folder, bus, || {
                context
                    .block_on(records.show_book(meridian_records::LOCAL_BOOK, true))
                    .unwrap();
                context
                    .block_on(records.show_calendar(meridian_records::LOCAL_CALENDAR, true))
                    .unwrap();
            });
            until(&context, "the session told of both", || {
                let told = told.borrow();
                told.contains(&Changed::Contacts) && told.contains(&Changed::Calendars)
            });
            (heard, told.borrow().len())
        })
        .unwrap();
    assert_eq!(heard, vec![meridian_records::CALENDARS.to_owned()]);
    assert!(session_heard >= 2);

    // Settings forgets the app's answer for contacts.
    entries.lock().unwrap().remove("contacts");
    store.emit(
        STORE_PATH,
        STORE,
        "Changed",
        Some(
            &(
                "meridian-records",
                "contacts",
                true,
                glib::Variant::from_variant(&"".to_variant()),
                HashMap::<String, Vec<String>>::new(),
            )
                .to_variant(),
        ),
    );
    meridian_testing::wait_until("contacts asked for again", || {
        call_boxed(folder, bus, "org.meridian.Records.Contacts.People")
    });
    assert_eq!(asked(), 4);
}

#[test]
fn a_sandboxed_app_waiting_on_its_question_has_at_most_64_calls_held() {
    let running = Running::start();
    let (_store, _entries) = permission_store(&running.bus);
    let open = Arc::new((Mutex::new(true), Condvar::new()));
    let waited = Arc::clone(&open);
    let _portal = access_answering(&running.bus, move || {
        let (still, closed) = &*waited;
        drop(closed.wait_while(still.lock().unwrap(), |still| *still));
        0
    });
    let folder = running.folder.path();
    let caller = folder.join("call.py");
    std::fs::write(
        &caller,
        r#"import os
from gi.repository import Gio, GLib
flags = (Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
    | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION)
address = os.environ["DBUS_SESSION_BUS_ADDRESS"]
buses = [Gio.DBusConnection.new_for_address_sync(address, flags, None, None) for _ in range(2)]
loop = GLib.MainLoop()
told = {"answered": 0, "refused": 0, "other": 0}
def done(source, result):
    try:
        source.call_finish(result)
        told["answered"] += 1
    except GLib.Error as error:
        told["refused" if "LimitsExceeded" in error.message else "other"] += 1
    if told["refused"] == 6 and told["answered"] == 0:
        print("refused", flush=True)
    if sum(told.values()) == 70:
        print(told["answered"], told["refused"], told["other"], flush=True)
        loop.quit()
for at in range(70):
    buses[at % 2].call("org.meridian.Records", "/org/meridian/Records", "org.meridian.Records.Contacts",
        "People", None, None, Gio.DBusCallFlags.NONE, -1, None, done)
loop.run()
"#,
    )
    .unwrap();
    let mut command = boxed(folder, &running.bus);
    command
        .arg("python3")
        .arg(&caller)
        .stdout(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().unwrap()));
    let first = lines.next().unwrap().unwrap();
    let (still, closed) = &*open;
    *still.lock().unwrap() = false;
    closed.notify_all();
    assert_eq!(first, "refused");
    assert_eq!(lines.next().unwrap().unwrap(), "64 6 0");
    child.wait().unwrap();
}

#[test]
fn calls_queued_while_the_service_stood_still_are_all_answered() {
    use rustix::process::{Pid, Signal, kill_process};
    let running = Running::start();
    let service = running.service.as_ref().unwrap().0.id();
    let service = Pid::from_raw(service.cast_signed()).unwrap();
    let caller = running.folder.path().join("flood.py");
    std::fs::write(
        &caller,
        r#"from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
loop = GLib.MainLoop()
told = {"answered": 0, "unanswered": 0}
def done(source, result):
    try:
        source.call_finish(result)
        told["answered"] += 1
    except GLib.Error:
        told["unanswered"] += 1
    if sum(told.values()) == 100:
        print(told["answered"], told["unanswered"], flush=True)
        loop.quit()
for _ in range(100):
    bus.call("org.meridian.Records", "/org/meridian/Records", "org.meridian.Records.Contacts",
        "People", None, None, Gio.DBusCallFlags.NONE, 10000, None, done)
bus.flush_sync(None)
print("sent", flush=True)
loop.run()
"#,
    )
    .unwrap();
    kill_process(service, Signal::STOP).unwrap();
    let mut flood = Killed(
        Command::new("python3")
            .arg(&caller)
            .env("DBUS_SESSION_BUS_ADDRESS", running.bus.address())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut lines =
        std::io::BufRead::lines(std::io::BufReader::new(flood.0.stdout.take().unwrap()));
    let sent = lines.next().unwrap().unwrap();
    kill_process(service, Signal::CONT).unwrap();
    assert_eq!(sent, "sent");
    assert_eq!(lines.next().unwrap().unwrap(), "100 0");
}

#[test]
fn attachments_not_files_or_too_large_are_refused() {
    let running = Running::start();
    let folder = running.folder.path();
    let connection = zbus::block_on(
        zbus::connection::Builder::address(running.bus.address())
            .unwrap()
            .build(),
    )
    .unwrap();
    let send = |file: std::fs::File| {
        let wire: meridian_records::WireOutgoing = (
            "nobody".to_owned(),
            vec!["ada@example.org".to_owned()],
            Vec::new(),
            Vec::new(),
            "Plans".to_owned(),
            String::new(),
            0,
            vec![("plans".to_owned(), std::os::fd::OwnedFd::from(file).into())],
        );
        let answered = zbus::block_on(connection.call_method(
            Some(meridian_records::NAME),
            meridian_records::PATH,
            Some(meridian_records::MAIL),
            "Send",
            &(wire,),
        ));
        match answered {
            Err(zbus::Error::MethodError(name, Some(message), _)) => {
                (name.as_str().to_owned(), message)
            }
            other => panic!("{other:?}"),
        }
    };
    let pipe = folder.join("pipe");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe)
        .unwrap();
    let (name, message) = send(pipe);
    assert_eq!(name, "org.freedesktop.DBus.Error.InvalidArgs");
    assert!(message.contains("not a file"), "{message}");

    let large = folder.join("large");
    std::fs::File::create(&large)
        .unwrap()
        .set_len((64 << 20) + 1)
        .unwrap();
    let (name, message) = send(std::fs::File::open(&large).unwrap());
    assert_eq!(name, "org.freedesktop.DBus.Error.InvalidArgs");
    assert!(message.contains("64 MiB"), "{message}");

    zbus::block_on(connection.call_method(
        Some(meridian_records::NAME),
        meridian_records::PATH,
        Some("org.freedesktop.DBus.Peer"),
        "Ping",
        &(),
    ))
    .unwrap();
}
