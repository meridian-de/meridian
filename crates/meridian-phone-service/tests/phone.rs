//! The phone daemon on buses of the test's own, before a modem, logind,
//! the notification server, the sound daemon, the records and the apps it
//! brings up, each a stand-in the test plays.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    collections::HashMap,
    process::{Child, Command},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use glib::{
    Variant,
    variant::{ObjectPath, ToVariant},
};
use meridian_phone::{State, Status, WireStatus};
use meridian_testing::{Bus, Call, Service};
use tempfile::TempDir;

const DAEMON: &str = env!("CARGO_BIN_EXE_meridian-phone");
const MM: &str = "org.freedesktop.ModemManager1";
const MODEM: &str = "/org/freedesktop/ModemManager1/Modem/0";
const RINGING: &str = "/org/freedesktop/ModemManager1/Call/1";
const DIALLED: &str = "/org/freedesktop/ModemManager1/Call/2";
const RECEIVED: &str = "/org/freedesktop/ModemManager1/SMS/1";
const SENDING: &str = "/org/freedesktop/ModemManager1/SMS/2";
const CALL: &str = "org.freedesktop.ModemManager1.Call";
const VOICE: &str = "org.freedesktop.ModemManager1.Modem.Voice";
const SESSION_PATH: &str = "/org/freedesktop/login1/session/c1";
const CALLER: &str = "+15550102030";
const TEXT: &str = r#"call me <b>now</b> at <a href="https://example.org">the office</a>"#;

const OBJECT_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.DBus.ObjectManager">
  <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
</interface></node>"#;
const VOICE_XML: &str = r#"<node><interface name="org.freedesktop.ModemManager1.Modem.Voice">
  <method name="ListCalls"><arg type="ao" direction="out"/></method>
  <method name="CreateCall"><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="DeleteCall"><arg type="o" direction="in"/></method>
  <method name="HoldAndAccept"/>
  <signal name="CallAdded"><arg type="o"/></signal>
</interface></node>"#;
const MESSAGING_XML: &str = r#"<node><interface name="org.freedesktop.ModemManager1.Modem.Messaging">
  <method name="List"><arg type="ao" direction="out"/></method>
  <method name="Create"><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="Delete"><arg type="o" direction="in"/></method>
  <signal name="Added"><arg type="o"/><arg type="b"/></signal>
</interface></node>"#;
const CALL_XML: &str = r#"<node><interface name="org.freedesktop.ModemManager1.Call">
  <method name="Start"/><method name="Accept"/><method name="Hangup"/>
  <method name="SendDtmf"><arg type="s" direction="in"/></method>
  <signal name="StateChanged"><arg type="i"/><arg type="i"/><arg type="u"/></signal>
  <property name="Number" type="s" access="read"/>
  <property name="Direction" type="i" access="read"/>
  <property name="State" type="i" access="read"/>
</interface></node>"#;
const SMS_XML: &str = r#"<node><interface name="org.freedesktop.ModemManager1.Sms">
  <method name="Send"/>
  <property name="Number" type="s" access="read"/>
  <property name="Text" type="s" access="read"/>
  <property name="Timestamp" type="s" access="read"/>
  <property name="State" type="u" access="read"/>
</interface></node>"#;
const LOGIND_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
  <method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
</interface></node>"#;
const LOGIND_SESSION_XML: &str = r#"<node><interface name="org.freedesktop.login1.Session">
  <property name="LockedHint" type="b" access="read"/>
</interface></node>"#;
const NOTIFICATIONS_XML: &str = r#"<node><interface name="org.freedesktop.Notifications">
  <method name="Notify">
    <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
    <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/>
  </method>
  <method name="CloseNotification"><arg type="u" direction="in"/></method>
  <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
</interface></node>"#;
const AUDIO_XML: &str = r#"<node><interface name="org.meridian.Audio">
  <method name="Ring"><arg type="s" direction="in"/></method>
  <method name="StopRinging"/>
</interface></node>"#;
const RECORDS_CONTACTS_XML: &str = r#"<node><interface name="org.meridian.Records.Contacts">
  <method name="Named">
    <arg type="s" direction="in"/><arg type="b" direction="out"/><arg type="s" direction="out"/>
    <arg type="s" direction="out"/>
  </method>
</interface></node>"#;
const RECORDS_CALLS_XML: &str = r#"<node><interface name="org.meridian.Records.Calls">
  <method name="Add">
    <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="x" direction="in"/>
    <arg type="x" direction="in"/><arg type="x" direction="out"/>
  </method>
</interface></node>"#;
const RECORDS_MESSAGES_XML: &str = r#"<node><interface name="org.meridian.Records.Messages">
  <method name="Add">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="x" direction="in"/>
    <arg type="u" direction="in"/><arg type="x" direction="out"/><arg type="b" direction="out"/>
  </method>
  <method name="SetState"><arg type="x" direction="in"/><arg type="u" direction="in"/></method>
</interface></node>"#;
const APPLICATION_XML: &str = r#"<node><interface name="org.freedesktop.Application">
  <method name="Activate"><arg type="a{sv}" direction="in"/></method>
  <method name="ActivateAction">
    <arg type="s" direction="in"/><arg type="av" direction="in"/><arg type="a{sv}" direction="in"/>
  </method>
</interface></node>"#;

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path).unwrap()
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "what a stand-in's handler answers with"
)]
fn done() -> Result<Option<Variant>, (String, String)> {
    Ok(None)
}

struct Phone {
    folder: TempDir,
    session: Bus,
    _system: Bus,
    modem: Service,
    logind: Service,
    notifications: Service,
    audio: Service,
    records: Service,
    dialer: Service,
    messages: Service,
    daemon: Killed,
}

impl Phone {
    fn start(locked: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let session = Bus::start(&folder.path().join("session"));
        let system = Bus::start(&folder.path().join("system"));
        let modem = modem(system.address());
        let logind = Service::builder("org.freedesktop.login1")
            .object("/org/freedesktop/login1", LOGIND_XML, |_| {
                Ok(Some((path(SESSION_PATH),).to_variant()))
            })
            .properties(
                SESSION_PATH,
                LOGIND_SESSION_XML,
                &[("LockedHint", locked.to_variant())],
            )
            .start(system.address());
        let told = Arc::new(AtomicU32::new(0));
        let notifications = Service::builder("org.freedesktop.Notifications")
            .object(
                "/org/freedesktop/Notifications",
                NOTIFICATIONS_XML,
                move |call| {
                    Ok((call.method == "Notify")
                        .then(|| (told.fetch_add(1, Ordering::Relaxed) + 1,).to_variant()))
                },
            )
            .start(session.address());
        let audio = Service::builder("org.meridian.Daemon")
            .object("/org/meridian/Audio", AUDIO_XML, |_| done())
            .start(session.address());
        let records = Service::builder("org.meridian.Records")
            .object("/org/meridian/Records", RECORDS_CONTACTS_XML, |_| {
                Ok(Some((true, "person", "Grace").to_variant()))
            })
            .object("/org/meridian/Records", RECORDS_CALLS_XML, |_| {
                Ok(Some((1i64,).to_variant()))
            })
            .object("/org/meridian/Records", RECORDS_MESSAGES_XML, |call| {
                Ok((call.method == "Add").then(|| (7i64, true).to_variant()))
            })
            .start(session.address());
        let app = |name: &str| {
            Service::builder(name)
                .object(
                    &format!("/{}", name.replace('.', "/")),
                    APPLICATION_XML,
                    |_| done(),
                )
                .start(session.address())
        };
        let (dialer, messages) = (app("org.meridian.Dialer"), app("org.meridian.Messages"));
        let runtime = folder.path().join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        let daemon = Killed(
            Command::new(DAEMON)
                .env("DBUS_SESSION_BUS_ADDRESS", session.address())
                .env("DBUS_SYSTEM_BUS_ADDRESS", system.address())
                // No sound server: the call's sound is followed in none.
                .env("XDG_RUNTIME_DIR", &runtime)
                .env_remove("PIPEWIRE_REMOTE")
                .spawn()
                .unwrap(),
        );
        let phone = Self {
            folder,
            session,
            _system: system,
            modem,
            logind,
            notifications,
            audio,
            records,
            dialer,
            messages,
            daemon,
        };
        meridian_testing::wait_until("the phone with its modem", || {
            phone.status().is_some_and(|status| status.modem)
        });
        phone
    }

    fn status(&self) -> Option<Status> {
        self.session
            .connect()
            .call_sync(
                Some(meridian_phone::NAME),
                meridian_phone::PATH,
                meridian_phone::INTERFACE,
                "Status",
                None,
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()?
            .get::<(WireStatus,)>()
            .map(|(status,)| Status::of(status))
    }

    fn ask(&self, method: &str, parameters: Option<&Variant>) -> Result<Variant, glib::Error> {
        self.session.connect().call_sync(
            Some(meridian_phone::NAME),
            meridian_phone::PATH,
            meridian_phone::INTERFACE,
            method,
            parameters,
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
    }

    fn wait_for(what: &str, service: &Service, method: &str) -> Vec<Call> {
        meridian_testing::wait_until(what, || !service.calls_to(method).is_empty());
        service.calls_to(method)
    }

    fn kept_calls(&self) -> Vec<(String, u32, i64, i64)> {
        meridian_testing::wait_until("a call kept", || {
            self.records
                .calls_to("Add")
                .iter()
                .any(|call| call.parameters.get::<(String, u32, i64, i64)>().is_some())
        });
        self.records
            .calls_to("Add")
            .iter()
            .filter_map(|call| call.parameters.get())
            .collect()
    }

    fn call_goes(&self, call: &str, state: i32) {
        self.modem
            .properties_of(call, CALL)
            .set_quietly("State", state.to_variant());
        self.modem.emit(
            call,
            CALL,
            "StateChanged",
            Some(&(0i32, state, 0u32).to_variant()),
        );
    }

    fn ring(&self) {
        self.modem.emit(
            MODEM,
            VOICE,
            "CallAdded",
            Some(&(path(RINGING),).to_variant()),
        );
    }

    fn told(&self, category: &str) -> Vec<Call> {
        self.notifications
            .calls_to("Notify")
            .into_iter()
            .filter(|call| category_of(call).as_deref() == Some(category))
            .collect()
    }

    fn told_id(&self, category: &str) -> Option<u32> {
        let at = (self.notifications.calls_to("Notify").iter())
            .position(|call| category_of(call).as_deref() == Some(category))?;
        u32::try_from(at + 1).ok()
    }

    fn invoke(&self, id: u32, action: &str) {
        self.notifications.emit(
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
            Some(&(id, action).to_variant()),
        );
    }
}

fn category_of(call: &Call) -> Option<String> {
    glib::VariantDict::new(Some(&call.parameters.child_value(6)))
        .lookup::<String>("category")
        .ok()
        .flatten()
}

fn forge(session: &Bus, id: u32, action: &str) {
    let forger = session.connect();
    let ask_bus = |method: &str, parameters: Option<&Variant>| {
        forger
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                parameters,
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .unwrap()
    };
    let (phone,) = ask_bus("GetNameOwner", Some(&(meridian_phone::NAME,).to_variant()))
        .get::<(String,)>()
        .unwrap();
    for destination in [None, Some(phone.as_str())] {
        forger
            .emit_signal(
                destination,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "ActionInvoked",
                Some(&(id, action).to_variant()),
            )
            .unwrap();
    }
    ask_bus("GetId", None);
}

fn modem(address: &str) -> Service {
    let dialled = Arc::new(AtomicBool::new(false));
    let listed = Arc::clone(&dialled);
    let objects = HashMap::from([(
        path(MODEM),
        HashMap::from([
            (VOICE.to_owned(), HashMap::<String, Variant>::new()),
            (
                "org.freedesktop.ModemManager1.Modem.Messaging".to_owned(),
                HashMap::new(),
            ),
        ]),
    )]);
    Service::builder(MM)
        .object(
            "/org/freedesktop/ModemManager1",
            OBJECT_MANAGER_XML,
            move |_| Ok(Some((objects.clone(),).to_variant())),
        )
        .object(MODEM, VOICE_XML, move |call| {
            Ok(match call.method.as_str() {
                "ListCalls" => {
                    let calls: Vec<ObjectPath> = if listed.load(Ordering::Relaxed) {
                        vec![path(DIALLED)]
                    } else {
                        Vec::new()
                    };
                    Some((calls,).to_variant())
                }
                "CreateCall" => {
                    dialled.store(true, Ordering::Relaxed);
                    Some((path(DIALLED),).to_variant())
                }
                _ => None,
            })
        })
        .object(MODEM, MESSAGING_XML, |call| {
            Ok(match call.method.as_str() {
                "List" => Some((vec![path(RECEIVED)],).to_variant()),
                "Create" => Some((path(SENDING),).to_variant()),
                _ => None,
            })
        })
        .object_with_properties(
            RINGING,
            CALL_XML,
            &[
                ("Number", CALLER.to_variant()),
                ("Direction", 1i32.to_variant()),
                ("State", 3i32.to_variant()),
            ],
            |_, _| done(),
        )
        .object_with_properties(
            DIALLED,
            CALL_XML,
            &[
                ("Number", "5550100".to_variant()),
                ("Direction", 2i32.to_variant()),
                ("State", 1i32.to_variant()),
            ],
            |_, _| done(),
        )
        .object_with_properties(
            RECEIVED,
            SMS_XML,
            &[
                ("Number", CALLER.to_variant()),
                ("Text", TEXT.to_variant()),
                ("Timestamp", "2026-11-14T09:30:00+01".to_variant()),
                ("State", 3u32.to_variant()),
            ],
            |_, _| done(),
        )
        .object_with_properties(
            SENDING,
            SMS_XML,
            &[
                ("Number", CALLER.to_variant()),
                ("Text", "on my way".to_variant()),
                ("Timestamp", "".to_variant()),
                ("State", 1u32.to_variant()),
            ],
            |call, properties| {
                if call.method == "Send" {
                    properties.set_quietly("State", 5u32.to_variant());
                }
                done()
            },
        )
        .start(address)
}

#[test]
fn a_text_waiting_is_kept_told_and_taken_off_the_modem_and_one_is_sent() {
    let phone = Phone::start(false);
    let added = Phone::wait_for("the text kept", &phone.records, "Add");
    let (number, text, at, state) = added[0]
        .parameters
        .get::<(String, String, i64, u32)>()
        .unwrap();
    assert_eq!((number.as_str(), text.as_str()), (CALLER, TEXT));
    assert_eq!((at, state), (1_794_645_000, 0), "received at its stamp");
    let deleted = Phone::wait_for("the text taken off", &phone.modem, "Delete");
    assert_eq!(
        deleted[0]
            .parameters
            .get::<(ObjectPath,)>()
            .unwrap()
            .0
            .as_str(),
        RECEIVED
    );
    meridian_testing::wait_until("the text told", || !phone.told("im.received").is_empty());
    let told = &phone.told("im.received")[0];
    assert_eq!(told.parameters.child_get::<String>(3), "Grace");
    assert_eq!(
        told.parameters.child_get::<String>(4),
        "call me &lt;b&gt;now&lt;/b&gt; at \
         &lt;a href=&quot;https://example.org&quot;&gt;the office&lt;/a&gt;",
        "shown as written"
    );
    phone.invoke(1, "default");
    let opened = Phone::wait_for("Messages opened", &phone.messages, "ActivateAction");
    let (action, targets, _) = opened[0]
        .parameters
        .get::<(String, Vec<Variant>, HashMap<String, Variant>)>()
        .unwrap();
    assert_eq!(action, "open");
    assert_eq!(targets[0].get::<String>().as_deref(), Some(CALLER));

    let sent = phone
        .ask("Send", Some(&(CALLER, "on my way").to_variant()))
        .unwrap();
    assert_eq!(sent.get::<(i64,)>(), Some((7,)));
    let states = Phone::wait_for("the text told sent", &phone.records, "SetState");
    assert_eq!(states[0].parameters.get::<(i64, u32)>(), Some((7, 2)));
    assert_eq!(phone.modem.calls_to("Send").len(), 1);
}

#[test]
fn a_call_rings_is_answered_from_its_notification_and_is_kept_once_ended() {
    let phone = Phone::start(false);
    phone.ring();
    let rung = Phone::wait_for("the ring", &phone.audio, "Ring");
    assert_eq!(
        rung[0].parameters.get::<(String,)>().unwrap().0,
        "phone-incoming-call"
    );
    Phone::wait_for("the Dialer brought up", &phone.dialer, "Activate");
    meridian_testing::wait_until("the call told", || !phone.told("call.incoming").is_empty());
    let status = phone.status().unwrap();
    assert_eq!(
        status.ringing().map(|call| call.number.as_str()),
        Some(CALLER)
    );
    let told = &phone.told("call.incoming")[0];
    // The waiting text's notice may be told before or after the call's.
    let id = phone.told_id("call.incoming").unwrap();
    assert_eq!(
        told.parameters.child_get::<Vec<String>>(5),
        ["decline", "Decline", "answer", "Answer"]
    );
    forge(&phone.session, id, "decline");
    phone.invoke(id, "answer");
    Phone::wait_for("the call accepted", &phone.modem, "Accept");
    assert!(
        phone.modem.calls_to("Hangup").is_empty(),
        "hung up as an app said"
    );
    phone.call_goes(RINGING, 4);
    Phone::wait_for("the ring stopped", &phone.audio, "StopRinging");
    Phone::wait_for(
        "the notification closed",
        &phone.notifications,
        "CloseNotification",
    );
    meridian_testing::wait_until("the call shown under way", || {
        phone.status().is_some_and(|status| {
            status
                .calls
                .first()
                .is_some_and(|call| call.state == State::Active && call.answered.is_some())
        })
    });
    phone.call_goes(RINGING, 7);
    let (number, way, _, _) = phone.kept_calls().remove(0);
    assert_eq!((number.as_str(), way), (CALLER, 1), "incoming");
    Phone::wait_for("the call let go", &phone.modem, "DeleteCall");
    assert!(phone.status().unwrap().calls.is_empty());

    let dialled = phone.ask("Dial", Some(&("5550100",).to_variant())).unwrap();
    assert_eq!(dialled.get::<(String,)>().unwrap().0, DIALLED);
    Phone::wait_for("the call started", &phone.modem, "Start");
}

#[test]
fn a_call_missed_while_locked_leaves_the_dialer_down_and_is_told_missed() {
    let phone = Phone::start(true);
    phone.ring();
    meridian_testing::wait_until("the call shown ringing", || {
        phone
            .status()
            .is_some_and(|status| status.ringing().is_some())
    });
    Phone::wait_for("the ring", &phone.audio, "Ring");
    phone.call_goes(RINGING, 7);
    assert_eq!(phone.kept_calls()[0].1, 2, "missed");
    meridian_testing::wait_until("the call told missed", || {
        !phone.told("call.missed").is_empty()
    });
    assert!(
        phone.dialer.calls_to("Activate").is_empty(),
        "the lock screen shows a call while locked"
    );
    // Unlocked during a call, the Dialer takes it over.
    phone
        .modem
        .properties_of(RINGING, CALL)
        .set_quietly("State", 3i32.to_variant());
    phone.ring();
    meridian_testing::wait_until("the second call ringing", || {
        phone
            .status()
            .is_some_and(|status| status.ringing().is_some())
    });
    phone
        .logind
        .properties(SESSION_PATH)
        .set("LockedHint", false.to_variant());
    Phone::wait_for("the Dialer brought up", &phone.dialer, "Activate");
}

#[test]
fn a_follower_is_told_each_change_of_the_status() {
    let phone = Phone::start(false);
    let (told, heard) = std::sync::mpsc::channel();
    let address = phone.session.address().to_owned();
    std::thread::spawn(move || {
        zbus::block_on(async move {
            let connection = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            let mut changes = meridian_phone::Phone::on(&connection)
                .follow()
                .await
                .unwrap();
            told.send(None).unwrap();
            while let Some(status) = changes.next().await {
                if told.send(Some(status)).is_err() {
                    return;
                }
            }
        });
    });
    let within = std::time::Duration::from_secs(10);
    assert_eq!(heard.recv_timeout(within).unwrap(), None, "following");
    phone.ring();
    let rings = std::iter::from_fn(|| heard.recv_timeout(within).ok().flatten())
        .find(|status| status.ringing().is_some_and(|call| call.number == CALLER));
    assert!(rings.is_some(), "the ringing call told");
}

#[test]
fn calls_queued_while_the_daemon_stood_still_are_all_answered() {
    let phone = Phone::start(false);
    let daemon = phone.daemon.0.id().to_string();
    let signal = |name: &str| {
        let sent = Command::new("kill").args([name, &daemon]).status().unwrap();
        assert!(sent.success(), "kill {name}");
    };
    let caller = phone.folder.path().join("flood.py");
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
    bus.call("org.meridian.Phone", "/org/meridian/Phone", "org.meridian.Phone", "Status",
        None, None, Gio.DBusCallFlags.NONE, 10000, None, done)
bus.flush_sync(None)
print("sent", flush=True)
loop.run()
"#,
    )
    .unwrap();
    signal("-STOP");
    let mut flood = Killed(
        Command::new("python3")
            .arg(&caller)
            .env("DBUS_SESSION_BUS_ADDRESS", phone.session.address())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut lines =
        std::io::BufRead::lines(std::io::BufReader::new(flood.0.stdout.take().unwrap()));
    let sent = lines.next().unwrap().unwrap();
    signal("-CONT");
    assert_eq!(sent, "sent");
    assert_eq!(lines.next().unwrap().unwrap(), "100 0");
}
