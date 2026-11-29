//! Accounts synced with real servers run by the test: `CardDAV` and `CalDAV`
//! by Radicale, IMAP by Dovecot and SMTP by aiosmtpd, with a keyring and
//! notifications standing in for the session's.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gio::prelude::*;
use glib::{Variant, variant::ObjectPath};
use meridian_records::{Card, Records};
use meridian_testing::{Bus, Service};
use tempfile::TempDir;

const SERVICE: &str = env!("CARGO_BIN_EXE_meridian-records");
const SECRETS: &str = "/org/freedesktop/secrets";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const SESSION: &str = "/org/freedesktop/secrets/session/s1";
const ITEM: &str = "/org/freedesktop/secrets/collection/login/i1";
type Secret = (ObjectPath, Vec<u8>, Vec<u8>, String);
const ADA: &str = "YWRhOnNlY3JldA==";

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Server {
    port: u16,
    collections: PathBuf,
    _process: Killed,
}

impl Server {
    fn start(folder: &Path) -> Self {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let collections = folder.join("collections");
        let ada = collections.join("collection-root/ada");
        std::fs::create_dir_all(ada.join("work")).unwrap();
        std::fs::create_dir_all(ada.join("people")).unwrap();
        std::fs::write(
            ada.join("work/.Radicale.props"),
            r##"{"tag": "VCALENDAR", "D:displayname": "Work", "ICAL:calendar-color": "#3584e4ff", "C:supported-calendar-component-set": "VEVENT,VTODO"}"##,
        )
        .unwrap();
        std::fs::write(
            ada.join("work/standup.ics"),
            event("standup", "Standup", "20261120T090000", "20261120T091500"),
        )
        .unwrap();
        std::fs::write(
            ada.join("people/.Radicale.props"),
            r#"{"tag": "VADDRESSBOOK", "D:displayname": "People"}"#,
        )
        .unwrap();
        std::fs::write(
            ada.join("people/grace.vcf"),
            "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:grace\r\nFN:Grace Hopper\r\nN:Hopper;Grace;;;\r\nTEL:+1 555 010 2030\r\nEND:VCARD\r\n",
        )
        .unwrap();
        std::fs::write(folder.join("users"), "ada:secret\n").unwrap();
        let config = folder.join("radicale.conf");
        std::fs::write(
            &config,
            format!(
                "[server]\nhosts = 127.0.0.1:{port}\n[auth]\ntype = htpasswd\nhtpasswd_filename = {}\nhtpasswd_encryption = plain\ndelay = 0\n[rights]\ntype = owner_only\n[storage]\nfilesystem_folder = {}\n[logging]\nlevel = warning\n",
                folder.join("users").display(),
                collections.display()
            ),
        )
        .unwrap();
        let process = Killed(
            Command::new("python3")
                .args(["-m", "radicale", "--config"])
                .arg(&config)
                .stdout(Stdio::null())
                .spawn()
                .expect("Radicale runs: python3 -m radicale"),
        );
        meridian_testing::wait_until("Radicale to listen", || {
            TcpStream::connect(("127.0.0.1", port)).is_ok()
        });
        Self {
            port,
            collections,
            _process: process,
        }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }

    fn ask(&self, method: &str, path: &str, body: &str) -> u16 {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {ADA}\r\nContent-Type: text/calendar; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap()
    }

    fn items(&self, name: &str) -> Vec<String> {
        let folder = self.collections.join("collection-root/ada").join(name);
        let mut items: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                let name = path.file_name()?.to_str()?.to_owned();
                (!name.starts_with('.')).then(|| std::fs::read_to_string(&path).ok())?
            })
            .collect();
        items.sort();
        items
    }
}

fn event(uid: &str, summary: &str, start: &str, end: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Meridian//Records test//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261114T000000Z\r\nDTSTART:{start}\r\nDTEND:{end}\r\nSUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

fn keyring(bus: &Bus) -> (Service, Arc<Mutex<Option<String>>>) {
    let kept: Arc<Mutex<Option<String>>> = Arc::default();
    let error = |why: &str| {
        Err((
            "org.freedesktop.DBus.Error.Failed".to_owned(),
            why.to_owned(),
        ))
    };
    let (searched, read, created, deleted) = (
        Arc::clone(&kept),
        Arc::clone(&kept),
        Arc::clone(&kept),
        Arc::clone(&kept),
    );
    let service = Service::builder("org.freedesktop.secrets")
        .object(
            SECRETS,
            r#"<node><interface name="org.freedesktop.Secret.Service">
  <method name="OpenSession"><arg type="s" direction="in"/><arg type="v" direction="in"/><arg type="v" direction="out"/><arg type="o" direction="out"/></method>
  <method name="ReadAlias"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="SearchItems"><arg type="a{ss}" direction="in"/><arg type="ao" direction="out"/><arg type="ao" direction="out"/></method>
  <method name="GetSecrets"><arg type="ao" direction="in"/><arg type="o" direction="in"/><arg type="a{o(oayays)}" direction="out"/></method>
  <signal name="CollectionChanged"><arg type="o"/></signal>
</interface></node>"#,
            move |call| match call.method.as_str() {
                "OpenSession" => Ok(Some(
                    (Variant::from_variant(&"".to_variant()), path(SESSION)).to_variant(),
                )),
                "ReadAlias" => Ok(Some((path(LOGIN),).to_variant())),
                "SearchItems" => {
                    let found: Vec<ObjectPath> = searched
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|_| path(ITEM))
                        .collect();
                    Ok(Some((found, Vec::<ObjectPath>::new()).to_variant()))
                }
                "GetSecrets" => {
                    let secrets: std::collections::HashMap<ObjectPath, _> = read
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|password| {
                            (
                                path(ITEM),
                                (
                                    path(SESSION),
                                    Vec::<u8>::new(),
                                    password.as_bytes().to_vec(),
                                    "text/plain".to_owned(),
                                ),
                            )
                        })
                        .collect();
                    Ok(Some((secrets,).to_variant()))
                }
                _ => error("no such method"),
            },
        )
        .object(
            LOGIN,
            r#"<node><interface name="org.freedesktop.Secret.Collection">
  <method name="CreateItem"><arg type="a{sv}" direction="in"/><arg type="(oayays)" direction="in"/><arg type="b" direction="in"/><arg type="o" direction="out"/><arg type="o" direction="out"/></method>
</interface></node>"#,
            move |call| {
                let (_, (_, _, value, _), _): (glib::VariantDict, Secret, bool) =
                    call.parameters.get().unwrap();
                *created.lock().unwrap() = Some(String::from_utf8(value).unwrap());
                Ok(Some((path(ITEM), path("/")).to_variant()))
            },
        )
        .object(
            SESSION,
            r#"<node><interface name="org.freedesktop.Secret.Session"><method name="Close"/></interface></node>"#,
            |_| Ok(None),
        )
        .object(
            ITEM,
            r#"<node><interface name="org.freedesktop.Secret.Item"><method name="Delete"><arg type="o" direction="out"/></method></interface></node>"#,
            move |_| {
                *deleted.lock().unwrap() = None;
                Ok(Some((path("/"),).to_variant()))
            },
        )
        .start(bus.address());
    (service, kept)
}

fn path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path.to_owned()).unwrap()
}

fn until<T>(context: &glib::MainContext, what: &str, mut done: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(found) = done() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        for _ in 0..20 {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The local day `day` of November 2026, in seconds since the epoch.
fn november(day: i32) -> (i64, i64) {
    let start = jiff::civil::date(2026, 11, i8::try_from(day).unwrap())
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .unwrap();
    let end = start.tomorrow().unwrap();
    (start.timestamp().as_second(), end.timestamp().as_second())
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one account's life, from adding it to removing it"
)]
fn an_account_s_calendars_and_contacts_sync_both_ways_until_it_is_removed() {
    let folder: TempDir = tempfile::tempdir().unwrap();
    let server = Server::start(folder.path());
    let bus = Bus::start(&folder.path().join("bus"));
    let (keyring, kept) = keyring(&bus);
    let _service = Killed(
        Command::new(SERVICE)
            .env("DBUS_SESSION_BUS_ADDRESS", bus.address())
            .env("MERIDIAN_RECORDS_DIR", folder.path().join("records"))
            .spawn()
            .unwrap(),
    );
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let records = crate::records::records(&bus);
            let records = &records;
            let refused = until(&context, "the service", || {
                match context.block_on(records.add_account("", &server.url(), "ada", "wrong")) {
                    Err(meridian_records::Error::Bus(zbus::Error::MethodError(name, _, _)))
                        if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" =>
                    {
                        None
                    }
                    told => Some(told),
                }
            });
            assert_eq!(
                refused.unwrap_err().refusal(),
                Some(meridian_records::Refusal::Password)
            );
            assert!(kept.lock().unwrap().is_none());

            let account = context
                .block_on(records.add_account("Home server", &server.url(), "ada", "secret"))
                .unwrap();
            assert_eq!(kept.lock().unwrap().as_deref(), Some("secret"));
            let calendars = context.block_on(records.calendars()).unwrap();
            let work = calendars
                .iter()
                .find(|calendar| calendar.name == "Work")
                .unwrap()
                .clone();
            assert_eq!(work.account.as_deref(), Some(account.as_str()));
            assert_eq!(work.color, "#3584e4ff");

            let (from, to) = november(20);
            let summaries = |records: &Records| -> Vec<String> {
                context
                    .block_on(records.occurrences(from, to))
                    .unwrap()
                    .into_iter()
                    .map(|occurrence| occurrence.summary)
                    .collect()
            };
            until(&context, "the server's event", || {
                (summaries(records) == ["Standup"]).then_some(())
            });
            until(&context, "the server's contact", || {
                let people = context.block_on(records.people()).unwrap();
                people
                    .iter()
                    .any(|person| person.shown_name() == "Grace Hopper")
                    .then_some(())
            });

            let lunch = context
                .block_on(records.save_event(
                    None,
                    &work.id,
                    &event("lunch-1", "Lunch", "20261120T120000", "20261120T130000"),
                ))
                .unwrap();
            until(&context, "the event sent to the server", || {
                server
                    .items("work")
                    .iter()
                    .any(|item| item.contains("SUMMARY:Lunch"))
                    .then_some(())
            });
            let book = context
                .block_on(records.books())
                .unwrap()
                .into_iter()
                .find(|book| book.name == "People")
                .unwrap();
            context
                .block_on(records.save_in(None, &book.id, &Card::new("", "Alan Turing")))
                .unwrap();
            until(&context, "the contact sent to the server", || {
                server
                    .items("people")
                    .iter()
                    .any(|item| item.contains("Alan Turing"))
                    .then_some(())
            });

            assert_eq!(
                server.ask(
                    "PUT",
                    "/ada/work/review.ics",
                    &event("review", "Review", "20261120T150000", "20261120T160000"),
                ),
                201
            );
            context.block_on(records.sync(Some(&account))).unwrap();
            until(&context, "the event added on the server", || {
                (summaries(records) == ["Standup", "Lunch", "Review"]).then_some(())
            });

            context.block_on(records.remove_event(&lunch)).unwrap();
            until(&context, "the event taken off the server", || {
                (!server
                    .items("work")
                    .iter()
                    .any(|item| item.contains("SUMMARY:Lunch")))
                .then_some(())
            });
            assert_eq!(server.ask("DELETE", "/ada/work/standup.ics", ""), 200);
            context.block_on(records.sync(Some(&account))).unwrap();
            until(&context, "the event taken off on the server", || {
                (summaries(records) == ["Review"]).then_some(())
            });
            let synced = context.block_on(records.accounts()).unwrap();
            assert_eq!(synced.len(), 1);
            assert!(synced[0].problem.is_empty(), "{}", synced[0].problem);
            assert!(synced[0].synced > 0);

            context.block_on(records.remove_account(&account)).unwrap();
            until(&context, "the password forgotten", || {
                kept.lock().unwrap().is_none().then_some(())
            });
            assert!(!keyring.calls_to("Delete").is_empty());
            assert!(summaries(records).is_empty());
            let calendars = context.block_on(records.calendars()).unwrap();
            assert_eq!(calendars.len(), 1, "only this device's calendar is left");
            let people = context.block_on(records.people()).unwrap();
            assert!(people.is_empty());
        })
        .unwrap();
}

struct Dovecot {
    port: u16,
    mail: PathBuf,
    config: PathBuf,
    process: Child,
}

impl Dovecot {
    fn start(folder: &Path) -> Self {
        let port = free_port();
        let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned();
        let (run, mail) = (folder.join("dovecot"), folder.join("mail"));
        std::fs::create_dir_all(&run).unwrap();
        let config = folder.join("dovecot.conf");
        std::fs::write(
            &config,
            format!(
                "dovecot_config_version = 2.4.0
dovecot_storage_version = 2.4.0
base_dir = {run}
state_dir = {run}
log_path = {run}/log
protocols = imap
listen = 127.0.0.1
default_internal_user = {user}
default_internal_group = {user}
default_login_user = {user}
ssl = no
auth_allow_cleartext = yes
mail_driver = maildir
mail_path = {mail}/%{{user}}
mail_home = {mail}/%{{user}}
namespace inbox {{
  inbox = yes
  mailbox Sent {{
    special_use = \\Sent
    auto = create
  }}
  mailbox Trash {{
    special_use = \\Trash
    auto = create
  }}
}}
passdb static {{
  password = secret
}}
userdb static {{
  fields {{
    uid = {user}
    gid = {user}
  }}
}}
service imap-login {{
  chroot =
  inet_listener imap {{
    port = {port}
  }}
  inet_listener imaps {{
    port = 0
  }}
}}
service anvil {{
  chroot =
}}
service stats {{
  chroot =
}}
",
                run = run.display(),
                mail = mail.display(),
            ),
        )
        .unwrap();
        let process = Command::new("dovecot")
            .args(["-F", "-c"])
            .arg(&config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("Dovecot runs: dovecot");
        meridian_testing::wait_until("Dovecot to listen", || {
            TcpStream::connect(("127.0.0.1", port)).is_ok()
        });
        Self {
            port,
            mail,
            config,
            process,
        }
    }

    fn deliver(&self, folder: &str, name: &str, message: &str) {
        let mailbox = self.mailbox(folder);
        for part in ["cur", "new", "tmp"] {
            std::fs::create_dir_all(mailbox.join(part)).unwrap();
        }
        let written = mailbox.join("tmp").join(name);
        std::fs::write(&written, message.replace('\n', "\r\n")).unwrap();
        std::fs::rename(&written, mailbox.join("new").join(name)).unwrap();
    }

    fn mailbox(&self, folder: &str) -> PathBuf {
        let ada = self.mail.join("ada");
        if folder.is_empty() {
            ada
        } else {
            ada.join(format!(".{folder}"))
        }
    }

    fn messages(&self, folder: &str) -> Vec<(String, String)> {
        let mailbox = self.mailbox(folder);
        ["cur", "new"]
            .iter()
            .filter_map(|part| std::fs::read_dir(mailbox.join(part)).ok())
            .flatten()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                Some((
                    path.file_name()?.to_str()?.to_owned(),
                    std::fs::read_to_string(&path).ok()?,
                ))
            })
            .collect()
    }

    fn url(&self) -> String {
        format!("imap+plain://127.0.0.1:{}", self.port)
    }
}

impl Drop for Dovecot {
    fn drop(&mut self) {
        let _ = Command::new("dovecot")
            .arg("-c")
            .arg(&self.config)
            .arg("stop")
            .status();
        let _ = self.process.wait();
    }
}

fn smtp_server(folder: &Path) -> (u16, Killed) {
    let port = free_port();
    std::fs::create_dir_all(folder).unwrap();
    let script = r#"
import os, signal, sys
from aiosmtpd.controller import Controller
from aiosmtpd.smtp import AuthResult, LoginPassword

port, out = int(sys.argv[1]), sys.argv[2]

class Handler:
    async def handle_DATA(self, server, session, envelope):
        n = len([name for name in os.listdir(out) if name.endswith(".eml")])
        with open(os.path.join(out, f"{n}.to"), "w") as to:
            to.write("\n".join(envelope.rcpt_tos))
        with open(os.path.join(out, f"{n}.tmp"), "wb") as message:
            message.write(envelope.original_content)
        os.rename(os.path.join(out, f"{n}.tmp"), os.path.join(out, f"{n}.eml"))
        return "250 OK"

def authenticate(server, session, envelope, mechanism, data):
    taken = isinstance(data, LoginPassword) and data.login == b"ada" and data.password == b"secret"
    return AuthResult(success=taken)

Controller(Handler(), hostname="127.0.0.1", port=port, authenticator=authenticate,
           auth_require_tls=False, auth_required=True,
           data_size_limit=128 * 1024 * 1024).start()
signal.pause()
"#;
    let process = Killed(
        Command::new("python3")
            .args(["-c", script, &port.to_string()])
            .arg(folder)
            .stdout(Stdio::null())
            .spawn()
            .expect("aiosmtpd runs: python3 -m aiosmtpd"),
    );
    meridian_testing::wait_until("the SMTP server to listen", || {
        TcpStream::connect(("127.0.0.1", port)).is_ok()
    });
    (port, process)
}

fn has_flag(name: &str, flag: char) -> bool {
    name.split_once(":2,")
        .is_some_and(|(_, flags)| flags.contains(flag))
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn notifications(bus: &Bus) -> Service {
    let told = Arc::new(std::sync::atomic::AtomicU32::new(0));
    Service::builder("org.freedesktop.Notifications")
        .object(
            "/org/freedesktop/Notifications",
            r#"<node><interface name="org.freedesktop.Notifications">
  <method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
</interface></node>"#,
            move |_| {
                let id = told.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                Ok(Some((id,).to_variant()))
            },
        )
        .start(bus.address())
}

fn mail_app(bus: &Bus) -> Service {
    Service::builder("org.meridian.Mail")
        .object(
            "/org/meridian/Mail",
            r#"<node><interface name="org.freedesktop.Application">
  <method name="Activate"><arg type="a{sv}" direction="in"/></method>
  <method name="ActivateAction"><arg type="s" direction="in"/><arg type="av" direction="in"/><arg type="a{sv}" direction="in"/></method>
</interface></node>"#,
            |_| Ok(None),
        )
        .start(bus.address())
}

fn forge_action(bus: &Bus, id: u32) {
    let forger = bus.connect();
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
    let (service,) = ask_bus(
        "GetNameOwner",
        Some(&("org.meridian.Records",).to_variant()),
    )
    .get::<(String,)>()
    .unwrap();
    for destination in [None, Some(service.as_str())] {
        forger
            .emit_signal(
                destination,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "ActionInvoked",
                Some(&(id, "default").to_variant()),
            )
            .unwrap();
    }
    ask_bus("GetId", None);
}

fn message(id: &str, date: &str, subject: &str, body: &str) -> String {
    format!(
        "From: Grace Hopper <grace@example.org>\nTo: Ada <ada@example.org>\nSubject: {subject}\nDate: {date}\nMessage-ID: <{id}@example.org>\nContent-Type: text/plain; charset=utf-8\n\n{body}\n"
    )
}

fn date_now() -> String {
    jiff::Timestamp::now()
        .strftime("%a, %d %b %Y %H:%M:%S +0000")
        .to_string()
}

/// What a mail sent carries attached, short enough to be written as it is.
const MENU: &str = "Soup, then bread.";

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one mail account's life, from adding it to removing it"
)]
fn mail_is_read_kept_marked_moved_sent_and_told_as_it_comes() {
    let folder: TempDir = tempfile::tempdir().unwrap();
    let dovecot = Dovecot::start(folder.path());
    let (smtp_port, _smtp) = smtp_server(&folder.path().join("sent"));
    dovecot.deliver(
        "",
        "1.old",
        &message(
            "old",
            "Mon, 2 Mar 2020 09:00:00 +0000",
            "Engines",
            "The old plans.",
        ),
    );
    dovecot.deliver(
        "",
        "2.new",
        &format!(
            "From: Grace Hopper <grace@example.org>\nTo: Ada <ada@example.org>\nSubject: Compilers\nDate: {}\nMessage-ID: <new@example.org>\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/plain\n\nA first compiler, attached.\n--b\nContent-Type: text/plain; name=a0.txt\nContent-Disposition: attachment; filename=a0.txt\n\nPRINT 1\n--b--\n",
            date_now()
        ),
    );
    let bus = Bus::start(&folder.path().join("bus"));
    let (_keyring, kept) = keyring(&bus);
    let notified = notifications(&bus);
    let mail_app = mail_app(&bus);
    let _service = Killed(
        Command::new(SERVICE)
            .env("DBUS_SESSION_BUS_ADDRESS", bus.address())
            .env("MERIDIAN_RECORDS_DIR", folder.path().join("records"))
            .env("XDG_CACHE_HOME", folder.path().join("cache"))
            .spawn()
            .unwrap(),
    );
    let smtp = format!("smtp+plain://127.0.0.1:{smtp_port}");
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let records = crate::records::records(&bus);
            let records = &records;
            let refused = until(&context, "the service", || {
                match context.block_on(records.add_mail_account(
                    "",
                    "ada@example.org",
                    "Ada Lovelace",
                    "ada",
                    "wrong",
                    &dovecot.url(),
                    &smtp,
                )) {
                    Err(meridian_records::Error::Bus(zbus::Error::MethodError(name, _, _)))
                        if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" =>
                    {
                        None
                    }
                    told => Some(told),
                }
            });
            assert_eq!(
                refused.unwrap_err().refusal(),
                Some(meridian_records::Refusal::Password)
            );
            assert!(kept.lock().unwrap().is_none());

            let account = context
                .block_on(records.add_mail_account(
                    "",
                    "ada@example.org",
                    "Ada Lovelace",
                    "ada",
                    "secret",
                    &dovecot.url(),
                    &smtp,
                ))
                .unwrap();
            let accounts = context.block_on(records.accounts()).unwrap();
            assert_eq!(accounts[0].name, "example.org");
            assert_eq!(accounts[0].address, "ada@example.org");

            let mailboxes = until(&context, "the mailboxes", || {
                let mailboxes = context.block_on(records.mailboxes()).unwrap();
                (mailboxes.len() == 3 && mailboxes[0].total == 2).then_some(mailboxes)
            });
            let roles: Vec<&str> = mailboxes
                .iter()
                .map(|mailbox| mailbox.role.as_str())
                .collect();
            assert_eq!(roles, ["inbox", "sent", "trash"]);
            let inbox = mailboxes[0].id.clone();
            assert_eq!(mailboxes[0].unread, 2);
            let listed = context.block_on(records.mail(&inbox, 0, 50)).unwrap();
            let subjects: Vec<&str> = listed.iter().map(|mail| mail.subject.as_str()).collect();
            assert_eq!(subjects, ["Compilers", "Engines"]);
            let (new, old) = (listed[0].clone(), listed[1].clone());
            assert_eq!(new.sender, "Grace Hopper");
            assert!(new.attached);
            assert_eq!(new.snippet, "A first compiler, attached.");
            assert!(old.snippet.is_empty(), "old mail's text waits to be opened");

            let letter = context.block_on(records.letter(old.id)).unwrap();
            assert_eq!(letter.text.trim(), "The old plans.");
            assert_eq!(letter.from, "Grace Hopper <grace@example.org>");
            let letter = context.block_on(records.letter(new.id)).unwrap();
            assert_eq!(letter.attachments.len(), 1);
            assert_eq!(letter.attachments[0].name, "a0.txt");
            let path = context.block_on(records.attachment(new.id, 0)).unwrap();
            assert!(path.starts_with(folder.path().join("cache").to_str().unwrap()));
            assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "PRINT 1");
            let mut opened = String::new();
            std::io::Read::read_to_string(
                &mut context
                    .block_on(records.open_attachment(new.id, 0))
                    .unwrap(),
                &mut opened,
            )
            .unwrap();
            assert_eq!(opened.trim(), "PRINT 1");
            let found = context.block_on(records.search_mail("compil", 10)).unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].id, new.id);

            context
                .block_on(records.mark(&[old.id], meridian_records::Flag::Seen, true))
                .unwrap();
            until(&context, "the old mail marked seen on the server", || {
                dovecot
                    .messages("")
                    .iter()
                    .any(|(name, text)| text.contains("old plans") && has_flag(name, 'S'))
                    .then_some(())
            });

            // No sync is asked: the server tells of the new mail itself.
            dovecot.deliver(
                "",
                "3.lunch",
                &message("lunch", &date_now(), "Lunch?", "Tomorrow at noon."),
            );
            let lunch = until(&context, "the mail come in", || {
                context
                    .block_on(records.mail(&inbox, 0, 50))
                    .unwrap()
                    .into_iter()
                    .find(|mail| mail.subject == "Lunch?")
            });
            until(&context, "the mail told", || {
                notified
                    .calls_to("Notify")
                    .iter()
                    .any(|call| {
                        call.parameters.child_value(3).str() == Some("Grace Hopper")
                            && call.parameters.child_value(4).str() == Some("Lunch?")
                    })
                    .then_some(())
            });
            opened_from_the_server_alone(
                &context,
                &dovecot,
                (records, &inbox),
                &bus,
                (&notified, &mail_app),
            );

            let menu = folder.path().join("menu.txt");
            std::fs::write(&menu, MENU).unwrap();
            // A line break in an address would start a command of its own.
            let refused = context
                .block_on(records.send(&meridian_records::Outgoing {
                    account: account.clone(),
                    to: vec!["grace@example.org\r\nRCPT TO:<eve@example.org>".to_owned()],
                    subject: "Lunch".to_owned(),
                    ..meridian_records::Outgoing::default()
                }))
                .unwrap_err();
            assert!(
                matches!(
                    &refused,
                    meridian_records::Error::Bus(zbus::Error::MethodError(name, _, _))
                        if name.as_str() == "org.freedesktop.DBus.Error.InvalidArgs"
                ),
                "{refused}"
            );
            context
                .block_on(records.send(&meridian_records::Outgoing {
                    account: account.clone(),
                    to: vec!["Grace Hopper <grace@example.org>".to_owned()],
                    bcc: vec!["babbage@example.org".to_owned()],
                    subject: "Re: Lunch?".to_owned(),
                    text: "Yes, gladly.".to_owned(),
                    replying: Some(lunch.id),
                    attachments: vec![menu.display().to_string()],
                    ..meridian_records::Outgoing::default()
                }))
                .unwrap();
            let sent_folder = folder.path().join("sent");
            let sent = std::fs::read_to_string(sent_folder.join("0.eml")).unwrap();
            assert!(sent.contains("menu.txt"), "{sent}");
            assert!(sent.contains(MENU), "the attachment's own bytes: {sent}");
            let to = std::fs::read_to_string(sent_folder.join("0.to")).unwrap();
            assert_eq!(to, "grace@example.org\nbabbage@example.org");
            assert!(!sent.contains("babbage"), "Bcc is never written: {sent}");
            assert!(sent.contains("In-Reply-To: <lunch@example.org>"), "{sent}");
            assert!(
                sent.contains("From: \"Ada Lovelace\" <ada@example.org>"),
                "{sent}"
            );
            let kept_sent = dovecot.messages("Sent");
            assert_eq!(kept_sent.len(), 1);
            assert!(has_flag(&kept_sent[0].0, 'S'), "{}", kept_sent[0].0);
            until(&context, "the mail answered marked on the server", || {
                dovecot
                    .messages("")
                    .iter()
                    .any(|(name, text)| text.contains("Tomorrow at noon") && has_flag(name, 'R'))
                    .then_some(())
            });
            until(&context, "the sent mail listed", || {
                let mailboxes = context.block_on(records.mailboxes()).unwrap();
                (mailboxes[1].total == 1).then_some(())
            });

            context
                .block_on(records.move_mail(&[new.id], "trash"))
                .unwrap();
            let listed = context.block_on(records.mail(&inbox, 0, 50)).unwrap();
            assert!(
                listed.iter().all(|mail| mail.id != new.id),
                "moved at once here"
            );
            until(&context, "the mail moved on the server", || {
                (dovecot.messages("Trash").len() == 1 && dovecot.messages("").len() == 3)
                    .then_some(())
            });

            // Two sends with 32 MiB attachments started together both arrive whole.
            let large_size: usize = 32 << 20;
            let first_blob = folder.path().join("first.bin");
            let second_blob = folder.path().join("second.bin");
            std::fs::write(&first_blob, vec![b'A'; large_size]).unwrap();
            std::fs::write(&second_blob, vec![b'B'; large_size]).unwrap();
            let first_mail = meridian_records::Outgoing {
                account: account.clone(),
                to: vec!["grace@example.org".to_owned()],
                subject: "Large one".to_owned(),
                text: "First.".to_owned(),
                attachments: vec![first_blob.display().to_string()],
                ..meridian_records::Outgoing::default()
            };
            let second_mail = meridian_records::Outgoing {
                account: account.clone(),
                to: vec!["grace@example.org".to_owned()],
                subject: "Large two".to_owned(),
                text: "Second.".to_owned(),
                attachments: vec![second_blob.display().to_string()],
                ..meridian_records::Outgoing::default()
            };
            let (first_res, second_res) = context.block_on(async {
                futures_util::future::join(records.send(&first_mail), records.send(&second_mail))
                    .await
            });
            first_res.unwrap();
            second_res.unwrap();
            let first_len = std::fs::metadata(sent_folder.join("1.eml")).unwrap().len();
            let second_len = std::fs::metadata(sent_folder.join("2.eml")).unwrap().len();
            assert!(first_len > large_size as u64, "{first_len}");
            assert!(second_len > large_size as u64, "{second_len}");

            context.block_on(records.remove_account(&account)).unwrap();
            until(&context, "the password forgotten", || {
                kept.lock().unwrap().is_none().then_some(())
            });
            assert!(context.block_on(records.mailboxes()).unwrap().is_empty());
            let files =
                std::fs::read_dir(folder.path().join("records/mail")).map_or(0, Iterator::count);
            assert_eq!(files, 0, "the mail kept here goes with the account");
        })
        .unwrap();
}

const DINNER: &str = r#"Dinner <b>at eight</b>? <a href="https://example.org">Menu</a>"#;

fn opened_from_the_server_alone(
    context: &glib::MainContext,
    dovecot: &Dovecot,
    (records, inbox): (&Records, &str),
    bus: &Bus,
    (notified, mail_app): (&Service, &Service),
) {
    dovecot.deliver(
        "",
        "4.dinner",
        &message("dinner", &date_now(), DINNER, "At eight."),
    );
    let dinner = until(context, "the mail come in", || {
        context
            .block_on(records.mail(inbox, 0, 50))
            .unwrap()
            .into_iter()
            .find(|mail| mail.subject == DINNER)
    });
    let told_as = |subject: &str| {
        until(context, "the mail told", || {
            let at = notified
                .calls_to("Notify")
                .iter()
                .position(|call| call.parameters.child_value(4).str() == Some(subject))?;
            u32::try_from(at + 1).ok()
        })
    };
    let dinner_told = told_as(
        "Dinner &lt;b&gt;at eight&lt;/b&gt;? \
         &lt;a href=&quot;https://example.org&quot;&gt;Menu&lt;/a&gt;",
    );
    let lunch = told_as("Lunch?");
    forge_action(bus, lunch);
    notified.emit(
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "ActionInvoked",
        Some(&(dinner_told, "default").to_variant()),
    );
    until(context, "the Mail app brought up", || {
        (!mail_app.calls_to("Activate").is_empty()).then_some(())
    });
    let opened: Vec<i64> = mail_app
        .calls_to("ActivateAction")
        .iter()
        .filter_map(|call| {
            call.parameters
                .child_value(1)
                .child_value(0)
                .as_variant()?
                .get()
        })
        .collect();
    assert_eq!(opened, [dinner.id], "opened as an app said");
}
