//! An account synced with a real `CardDAV` and `CalDAV` server, Radicale, run by
//! the test with a keyring standing in for the session's.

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
    let start = glib::DateTime::from_local(2026, 11, day, 0, 0, 0.0).unwrap();
    (start.to_unix(), start.add_days(1).unwrap().to_unix())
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
            let records = Records::on(&bus.connect());
            let records = &records;
            let refused = until(&context, "the service", || {
                match context.block_on(records.add_account("", &server.url(), "ada", "wrong")) {
                    Err(meridian_records::Error::Bus(error))
                        if error.matches(gio::DBusError::ServiceUnknown) =>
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
