//! The records service on a bus of the test's own, asked as apps ask it.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    cell::RefCell,
    process::{Child, Command},
    rc::Rc,
    time::{Duration, Instant},
};

use gio::prelude::*;
use meridian_records::{Card, Changed, Records, State, Way, vcard::Phone};
use meridian_testing::Bus;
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
            let records = Records::on(&running.bus.connect());
            let told: Rc<RefCell<Vec<Changed>>> = Rc::default();
            let heard = Rc::clone(&told);
            let _following = records.follow(move |changed| heard.borrow_mut().push(changed));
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
fn calls_and_messages_are_kept_across_a_restart() {
    let mut running = Running::start();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let records = Records::on(&running.bus.connect());
            let told: Rc<RefCell<Vec<Changed>>> = Rc::default();
            let heard = Rc::clone(&told);
            let _following = records.follow(move |changed| heard.borrow_mut().push(changed));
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
        })
        .unwrap();

    running.service = None;
    running.service = Some(Running::spawn(&running.folder, &running.bus));
    context
        .with_thread_default(|| {
            let records = Records::on(&running.bus.connect());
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
        })
        .unwrap();
}
