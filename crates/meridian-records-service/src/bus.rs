//! The records on the session bus: one object answering for contacts, calls,
//! messages, calendars, mail and accounts, telling what changed as it
//! changes, and syncing the accounts: a while after start, every quarter
//! hour, when the network comes back or the keyring opens, soon after a
//! change here, and an inbox as soon as its server tells it changed.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    time::Duration,
};

use futures_util::StreamExt;
use meridian_loop::{
    Source, Task,
    bus::{self, INTROSPECTABLE, Outbox, PEER, PROPERTIES, Return, error},
};
use meridian_records::{
    ACCOUNTS, CALENDARS, CALLS, CONTACTS, FOLLOWING, Flag, INTROSPECTION, MAIL, MESSAGES, Outgoing,
    PATH, State, Way, refused,
};
use serde::de::DeserializeOwned;
use zbus::{
    Connection, Message, MessageStream,
    fdo::DBusProxy,
    message::Type as MessageType,
    proxy::CacheProperties,
    zvariant::{OwnedValue, Type},
};

use crate::{
    dav, discover,
    grants::{self, Kind as Granted},
    imap::{self, Imap},
    mail, net,
    net::Server,
    notices,
    secret::Keyring,
    smtp::{self, Smtp},
    store::{Kind, MailAccount, Refused, Store},
    sync,
};

/// How long after start the accounts are first synced.
const FIRST_SYNC: Duration = Duration::from_secs(5);
const SYNC_EVERY: Duration = Duration::from_mins(15);
/// How long after a change here it is sent, for changes made together to
/// go in one sync.
const SEND_AFTER: Duration = Duration::from_secs(2);
const PROBE_WITHIN: Duration = Duration::from_secs(15);
/// How long after the network came back the accounts are synced, for the
/// routes that come together to bring one sync.
const NETWORK_SETTLES: Duration = Duration::from_secs(1);
/// How long after an inbox could not be watched it is watched again, at
/// first and at most.
const WATCH_AGAIN: Duration = Duration::from_secs(30);
const WATCH_AGAIN_MOST: Duration = Duration::from_mins(15);
const TOLD_APART: usize = 3;
const MOST_HELD: usize = 64;
const FAILED: &str = error::FAILED;
const INVALID: &str = error::INVALID_ARGS;

type Unanswered = bus::Refusal;

enum Caller {
    Session,
    App(Option<String>, HashSet<Granted>),
}

enum Verdict {
    Yes,
    No,
    Ask(String, Granted),
}

struct Held {
    interface: String,
    method: String,
    call: Message,
}

/// The records' one object answers every call itself: each is read on the
/// loop's thread in the order it comes, and replies and signals go out in
/// the order they are made.
pub struct Records {
    connection: Connection,
    outbox: Outbox,
    bus: DBusProxy<'static>,
    store: Store,
    keyring: Keyring,
    callers: RefCell<HashMap<String, Caller>>,
    looking_up: RefCell<meridian_desktop::access::Lookups>,
    granted: RefCell<HashMap<(String, Granted), bool>>,
    waiting: RefCell<HashMap<String, VecDeque<Held>>>,
    asking: RefCell<HashMap<(String, Granted), Vec<String>>>,
    asked: Cell<u64>,
    tasks: RefCell<Vec<Task>>,
    syncing: RefCell<HashSet<String>>,
    again: RefCell<HashMap<String, bool>>,
    watching: RefCell<HashMap<String, Task>>,
    noticed: RefCell<HashMap<u32, Option<i64>>>,
    sending: Cell<Option<Source>>,
    settling: Cell<Option<Source>>,
    timers: RefCell<Vec<Source>>,
    sending_attachments: AttachmentLock,
}

#[derive(Default)]
struct AttachmentLock {
    held: Cell<bool>,
    waiters: RefCell<VecDeque<std::task::Waker>>,
}

struct AttachmentGuard<'a>(&'a AttachmentLock);

impl Drop for AttachmentGuard<'_> {
    fn drop(&mut self) {
        self.0.held.set(false);
        for waker in self.0.waiters.borrow_mut().drain(..) {
            waker.wake();
        }
    }
}

impl AttachmentLock {
    async fn acquire(&self) -> AttachmentGuard<'_> {
        std::future::poll_fn(|cx| {
            if !self.held.replace(true) {
                return std::task::Poll::Ready(AttachmentGuard(self));
            }
            let mut waiters = self.waiters.borrow_mut();
            if !waiters.iter().any(|waker| waker.will_wake(cx.waker())) {
                waiters.push_back(cx.waker().clone());
            }
            std::task::Poll::Pending
        })
        .await
    }
}

impl Records {
    /// Puts the records on `connection`, answering the calls in `calls`,
    /// read since before the name was taken, and asking the bus over
    /// `lookup` who callers are.
    ///
    /// # Errors
    /// When the bus cannot be asked who callers are.
    pub async fn serve(
        connection: &Connection,
        lookup: &Connection,
        calls: MessageStream,
        store: Store,
    ) -> zbus::Result<Rc<Self>> {
        let bus = DBusProxy::builder(lookup)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let mut leaving = DBusProxy::builder(connection)
            .cache_properties(CacheProperties::No)
            .build()
            .await?
            .receive_name_owner_changed()
            .await?;
        let records = Rc::new(Self {
            connection: connection.clone(),
            outbox: Outbox::new(connection),
            bus,
            store,
            keyring: Keyring::on(connection),
            callers: RefCell::default(),
            looking_up: RefCell::default(),
            granted: RefCell::default(),
            waiting: RefCell::default(),
            asking: RefCell::default(),
            asked: Cell::default(),
            tasks: RefCell::default(),
            syncing: RefCell::default(),
            again: RefCell::default(),
            watching: RefCell::default(),
            noticed: RefCell::default(),
            sending: Cell::default(),
            settling: Cell::default(),
            timers: RefCell::default(),
            sending_attachments: AttachmentLock::default(),
        });
        let weak = Rc::downgrade(&records);
        let answering = Task::start(async move {
            let mut calls = calls;
            while let Some(message) = calls.next().await {
                let Some(records) = weak.upgrade() else {
                    return;
                };
                if let Ok(message) = message {
                    records.dispatch(message).await;
                }
            }
        });
        let weak = Rc::downgrade(&records);
        let forgetting = Task::start(async move {
            while let Some(signal) = leaving.next().await {
                let (Some(records), Ok(args)) = (weak.upgrade(), signal.args()) else {
                    continue;
                };
                if args.new_owner.is_none() {
                    records.looking_up.borrow_mut().left(args.name.as_str());
                    records.callers.borrow_mut().remove(args.name.as_str());
                    records.waiting.borrow_mut().remove(args.name.as_str());
                }
            }
        });
        let weak = Rc::downgrade(&records);
        let answers = grants::follow(connection, move |kind| {
            if let Some(records) = weak.upgrade() {
                records
                    .granted
                    .borrow_mut()
                    .retain(|(_, granted), _| *granted != kind);
            }
        });
        let weak = Rc::downgrade(&records);
        let notices = notices::follow(connection, move |id, acted| {
            let Some(records) = weak.upgrade() else {
                return;
            };
            let opens = records.noticed.borrow_mut().remove(&id);
            if let Some(mail) = opens.filter(|_| acted) {
                notices::open_mail(&records.connection, mail);
            }
        });
        records
            .tasks
            .borrow_mut()
            .extend([answering, forgetting, answers, notices]);
        // What was opened from mail before is not opened again.
        if let Err(error) = std::fs::remove_dir_all(attachments())
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("cannot take out the attachments opened before: {error}");
        }
        records.bring_syncs_on();
        Ok(records)
    }

    fn bring_syncs_on(self: &Rc<Self>) {
        let mut timers = Vec::new();
        let weak = Rc::downgrade(self);
        timers.push(meridian_loop::after(FIRST_SYNC, move || {
            if let Some(records) = weak.upgrade() {
                records.sync_all();
            }
        }));
        let weak = Rc::downgrade(self);
        timers.push(meridian_loop::every(SYNC_EVERY, move || {
            if let Some(records) = weak.upgrade() {
                records.sync_all();
            }
        }));
        let weak = Rc::downgrade(self);
        match follow_routes(move || {
            if let Some(records) = weak.upgrade() {
                records.network_came_back();
            }
        }) {
            Ok(routes) => timers.push(routes),
            Err(error) => tracing::warn!("the network coming back is not followed: {error}"),
        }
        self.timers.replace(timers);
        let weak = Rc::downgrade(self);
        let unlocks = self.keyring.follow(move || {
            let Some(records) = weak.upgrade() else {
                return;
            };
            let held = records.store.accounts().unwrap_or_default();
            for (id, _, _, _, problem, ..) in held {
                if !problem.is_empty() {
                    records.sync(&id, false);
                }
            }
        });
        self.tasks.borrow_mut().push(unlocks);
    }

    fn network_came_back(self: &Rc<Self>) {
        if let Some(waiting) = self.settling.take() {
            self.settling.set(Some(waiting));
            return;
        }
        let weak = Rc::downgrade(self);
        self.settling
            .set(Some(meridian_loop::after(NETWORK_SETTLES, move || {
                let Some(records) = weak.upgrade() else {
                    return;
                };
                tracing::debug!("the network came back: every account is synced");
                records.settling.set(None);
                records.watching.borrow_mut().clear();
                records.sync_all();
            })));
    }

    fn sync_all(self: &Rc<Self>) {
        match self.store.accounts() {
            Ok(accounts) => {
                for (id, ..) in accounts {
                    self.sync(&id, false);
                }
            }
            Err(error) => tracing::warn!("cannot read the accounts: {error:?}"),
        }
    }

    fn sync(self: &Rc<Self>, id: &str, inbox_only: bool) {
        if !self.syncing.borrow_mut().insert(id.to_owned()) {
            self.again
                .borrow_mut()
                .entry(id.to_owned())
                .and_modify(|only| *only &= inbox_only)
                .or_insert(inbox_only);
            return;
        }
        let (records, id) = (Rc::clone(self), id.to_owned());
        meridian_loop::spawn(async move {
            let mut inbox_only = inbox_only;
            loop {
                let done = sync::account(&records.store, &records.keyring, &id, inbox_only).await;
                let state = match &done {
                    Ok(synced) => {
                        if synced.contacts {
                            records.told(CONTACTS, None);
                        }
                        if synced.calendars {
                            records.told(CALENDARS, None);
                        }
                        if synced.mail {
                            records.told(MAIL, None);
                        }
                        records.tell_arrived(&synced.arrived);
                        records.watch(&id);
                        let now = jiff::Timestamp::now().as_second();
                        records.store.set_account_state(&id, "", Some(now))
                    }
                    Err(problem) => {
                        tracing::info!("account {id} was not synced: {problem}");
                        records
                            .store
                            .set_account_state(&id, &problem.to_string(), None)
                    }
                };
                if let Err(error) = state {
                    tracing::warn!("cannot keep how account {id} synced: {error:?}");
                }
                records.told(ACCOUNTS, None);
                let again = records.again.borrow_mut().remove(&id);
                match again {
                    Some(only) => inbox_only = only,
                    None => break,
                }
            }
            records.syncing.borrow_mut().remove(&id);
        });
    }

    fn send_soon(self: &Rc<Self>) {
        let Some(waiting) = self.sending.take() else {
            let weak = Rc::downgrade(self);
            self.sending
                .set(Some(meridian_loop::after(SEND_AFTER, move || {
                    let Some(records) = weak.upgrade() else {
                        return;
                    };
                    records.sending.set(None);
                    let waiting = records
                        .store
                        .waiting_accounts()
                        .and_then(|dav| Ok((dav, records.store.accounts_with_mail_changes()?)));
                    match waiting {
                        Ok((dav, mail)) => {
                            for id in &dav {
                                records.sync(id, false);
                            }
                            for id in mail.iter().filter(|id| !dav.contains(id)) {
                                records.sync(id, true);
                            }
                        }
                        Err(error) => tracing::warn!("cannot read the changes to send: {error:?}"),
                    }
                })));
            return;
        };
        self.sending.set(Some(waiting));
    }

    fn watch(self: &Rc<Self>, id: &str) {
        if self.watching.borrow().contains_key(id)
            || !matches!(self.store.mail_account(id), Ok(Some(_)))
        {
            return;
        }
        let (weak, account) = (Rc::downgrade(self), id.to_owned());
        let watch = Task::start(async move {
            let mut again = WATCH_AGAIN;
            loop {
                let Some(records) = weak.upgrade() else {
                    return;
                };
                match records.idle(&account, &mut again).await {
                    Ok(()) => break,
                    Err(problem) => {
                        tracing::info!("the inbox of account {account} is not watched: {problem}");
                    }
                }
                drop(records);
                meridian_loop::sleep(again).await;
                again = (again * 2).min(WATCH_AGAIN_MOST);
            }
            if let Some(records) = weak.upgrade() {
                records.watching.borrow_mut().remove(&account);
            }
        });
        self.watching.borrow_mut().insert(id.to_owned(), watch);
    }

    async fn idle(self: &Rc<Self>, id: &str, again: &mut Duration) -> Result<(), sync::Problem> {
        let Some(settings) = self.store.mail_account(id)? else {
            return Ok(());
        };
        let password = self
            .keyring
            .password(id)
            .await?
            .ok_or(sync::Problem::NoPassword)?;
        let server = mail::imap_server(&settings)?;
        let mut imap = Imap::login(&server, &settings.user, &password)
            .await
            .map_err(mail::Error::from)?;
        if !imap.offers("IDLE") {
            tracing::info!("the server of account {id} cannot tell of new mail as it comes");
            imap.logout().await;
            return Ok(());
        }
        imap.select("INBOX").await.map_err(mail::Error::from)?;
        *again = WATCH_AGAIN;
        loop {
            if imap.idle().await.map_err(mail::Error::from)? {
                self.sync(id, true);
            }
        }
    }

    fn tell_arrived(self: &Rc<Self>, arrived: &[i64]) {
        let told: Vec<(Option<i64>, String, String)> = if arrived.len() > TOLD_APART {
            vec![(
                None,
                "Mail".to_owned(),
                format!("{} new messages", arrived.len()),
            )]
        } else {
            arrived
                .iter()
                .filter_map(|&mail| {
                    let (sender, subject) = self.store.mail_heading(mail).ok()?;
                    Some((Some(mail), sender, subject))
                })
                .collect()
        };
        if told.is_empty() {
            return;
        }
        let records = Rc::clone(self);
        meridian_loop::spawn(async move {
            for (mail, summary, body) in told {
                if let Some(id) = notices::notify(&records.connection, &summary, &body).await {
                    records.noticed.borrow_mut().insert(id, mail);
                }
            }
        });
    }

    async fn dispatch(self: &Rc<Self>, call: Message) {
        let header = call.header();
        if header.message_type() != MessageType::MethodCall {
            return;
        }
        let (Some(path), Some(member)) = (header.path(), header.member()) else {
            return;
        };
        let (path, member) = (path.as_str().to_owned(), member.as_str().to_owned());
        let interface = header
            .interface()
            .map_or("", |name| name.as_str())
            .to_owned();
        let sender = header.sender().map_or("", |name| name.as_str()).to_owned();
        drop(header);
        let answer = match interface.as_str() {
            PEER => bus::peer(&member),
            INTROSPECTABLE if member == "Introspect" => {
                Ok(Return::with((bus::introspect(&path, PATH, INTROSPECTION),)))
            }
            _ if path != PATH => Err((error::UNKNOWN_OBJECT, format!("no object {path}"))),
            PROPERTIES => match member.as_str() {
                "GetAll" => Ok(Return::with((HashMap::<String, OwnedValue>::new(),))),
                _ => Err((
                    error::UNKNOWN_PROPERTY,
                    "the records have no properties".to_owned(),
                )),
            },
            interface => match bus::has_method(INTROSPECTION, interface, &member) {
                Ok(()) => {
                    // Asked as the first call comes, before it is answered
                    // and before any later call is read: an answer awaited
                    // elsewhere could let a later call of the same caller
                    // go first.
                    if self.know(&sender).await {
                        self.call(&sender, interface, &member, call);
                    }
                    return;
                }
                Err(unknown) => Err(unknown),
            },
        };
        self.reply(&call, answer);
    }

    fn reply(&self, call: &Message, answer: Result<Return, Unanswered>) {
        self.outbox.reply(call, answer);
    }

    fn call(self: &Rc<Self>, sender: &str, interface: &str, method: &str, call: Message) {
        let held = Held {
            interface: interface.to_owned(),
            method: method.to_owned(),
            call,
        };
        if interface == FOLLOWING {
            self.reply(&held.call, Ok(Return::empty()));
            return;
        }
        let refuse_held = |held: &Held| {
            self.reply(
                &held.call,
                Err((
                    error::LIMITS_EXCEEDED,
                    format!("the app's question is still open, with {MOST_HELD} calls held"),
                )),
            );
        };
        // Taken in order: a call made while one before it waits for an
        // answer waits behind it.
        if self.waiting.borrow().contains_key(sender) {
            let held_now = self
                .question_of(sender)
                .map_or(0, |question| self.held_for(&question));
            if held_now >= MOST_HELD {
                refuse_held(&held);
            } else if let Some(waiting) = self.waiting.borrow_mut().get_mut(sender) {
                waiting.push_back(held);
            }
            return;
        }
        match self.verdict(sender, interface) {
            Verdict::Yes => self.answer_call(held),
            Verdict::No => self.reply(
                &held.call,
                Err((
                    error::ACCESS_DENIED,
                    "a sandboxed app has not been let use these records".to_owned(),
                )),
            ),
            Verdict::Ask(app, kind) => {
                let question = (app, kind);
                if self.held_for(&question) >= MOST_HELD {
                    refuse_held(&held);
                    return;
                }
                self.waiting
                    .borrow_mut()
                    .insert(sender.to_owned(), VecDeque::from([held]));
                if let Some(senders) = self.asking.borrow_mut().get_mut(&question) {
                    senders.push(sender.to_owned());
                    return;
                }
                self.asking
                    .borrow_mut()
                    .insert(question.clone(), vec![sender.to_owned()]);
                let records = Rc::clone(self);
                meridian_loop::spawn(async move {
                    let answer = records.answer(&question.0, kind).await;
                    records.answered(question, answer);
                });
            }
        }
    }

    fn question_of(&self, sender: &str) -> Option<(String, Granted)> {
        let asking = self.asking.borrow();
        let mut questions = asking.iter();
        let (question, _) =
            questions.find(|(_, senders)| senders.iter().any(|waiting| waiting == sender))?;
        Some(question.clone())
    }

    fn held_for(&self, question: &(String, Granted)) -> usize {
        let waiting = self.waiting.borrow();
        self.asking.borrow().get(question).map_or(0, |senders| {
            senders
                .iter()
                .filter_map(|sender| waiting.get(sender))
                .map(VecDeque::len)
                .sum()
        })
    }

    fn verdict(&self, sender: &str, interface: &str) -> Verdict {
        let callers = self.callers.borrow();
        let Some(Caller::App(app, closed)) = callers.get(sender) else {
            return Verdict::Yes;
        };
        let (Some(app), Some(kind)) = (app, Granted::of(interface)) else {
            return Verdict::No;
        };
        if closed.contains(&kind) {
            return Verdict::No;
        }
        match self.granted.borrow().get(&(app.clone(), kind)) {
            Some(true) => Verdict::Yes,
            Some(false) => Verdict::No,
            None => Verdict::Ask(app.clone(), kind),
        }
    }

    async fn know(&self, sender: &str) -> bool {
        if self.callers.borrow().contains_key(sender) {
            return true;
        }
        self.looking_up.borrow_mut().start(sender);
        let caller = self.caller(sender).await;
        let here = self.looking_up.borrow_mut().end(sender);
        match caller {
            Some(caller) if here => {
                self.callers.borrow_mut().insert(sender.to_owned(), caller);
                true
            }
            _ => false,
        }
    }

    fn hears(&self, caller: &Caller, interface: &str) -> bool {
        match caller {
            Caller::Session => true,
            Caller::App(app, _) => {
                app.as_ref()
                    .zip(Granted::of(interface))
                    .is_some_and(|(app, kind)| {
                        self.granted.borrow().get(&(app.clone(), kind)) == Some(&true)
                    })
            }
        }
    }

    async fn caller(&self, sender: &str) -> Option<Caller> {
        let Ok(name) = zbus::names::BusName::try_from(sender) else {
            return Some(Caller::App(None, HashSet::new()));
        };
        caller_of(&self.bus.get_connection_unix_process_id(name).await)
    }

    async fn answer(&self, app: &str, kind: Granted) -> Option<bool> {
        if let Some(kept) = grants::remembered(&self.connection, app, kind).await {
            return Some(kept);
        }
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        let handle = format!("{PATH}/asking/{asked}");
        let granted = grants::ask(&self.connection, &handle, app, kind).await?;
        grants::remember(&self.connection, app, kind, granted).await;
        Some(granted)
    }

    fn answered(self: &Rc<Self>, question: (String, Granted), answer: Option<bool>) {
        let senders = self
            .asking
            .borrow_mut()
            .remove(&question)
            .unwrap_or_default();
        let (app, kind) = question;
        match answer {
            Some(granted) => {
                self.granted.borrow_mut().insert((app, kind), granted);
            }
            None => {
                for sender in &senders {
                    if let Some(Caller::App(_, closed)) = self.callers.borrow_mut().get_mut(sender)
                    {
                        closed.insert(kind);
                    }
                }
            }
        }
        for sender in senders {
            let held = self
                .waiting
                .borrow_mut()
                .remove(&sender)
                .unwrap_or_default();
            for held in held {
                self.call(&sender, &held.interface, &held.method, held.call);
            }
        }
    }

    fn answer_call(self: &Rc<Self>, held: Held) {
        let Held {
            interface,
            method,
            call,
        } = held;
        let (interface, method) = (interface.as_str(), method.as_str());
        if interface == ACCOUNTS {
            self.accounts(method, call);
            return;
        }
        if interface == MAIL {
            self.mail(method, call);
            return;
        }
        let answered = match interface {
            CONTACTS => self.contacts(method, &call),
            CALLS => self.calls(method, &call),
            MESSAGES => self.messages(method, &call),
            CALENDARS => self.calendars(method, &call),
            _ => Err(Refused::Asked(format!("no interface {interface}"))),
        };
        self.respond(&call, answered, interface, method);
    }

    fn told(&self, interface: &str, number: Option<&str>) {
        for (name, caller) in self.callers.borrow().iter() {
            if !self.hears(caller, interface) {
                continue;
            }
            match number {
                Some(number) => {
                    self.outbox
                        .signal_to(Some(name), PATH, interface, "Changed", &(number,));
                }
                None => self
                    .outbox
                    .signal_to(Some(name), PATH, interface, "Changed", &()),
            }
        }
    }

    fn respond(
        &self,
        call: &Message,
        answered: Result<Return, Refused>,
        interface: &str,
        method: &str,
    ) {
        if let Err(Refused::Database(error)) = &answered {
            tracing::warn!("{interface}.{method} failed: {error}");
        }
        self.reply(call, answered.map_err(unanswered));
    }

    fn contacts(self: &Rc<Self>, method: &str, call: &Message) -> Result<Return, Refused> {
        let reply = match method {
            "People" => Return::with((self.store.people()?,)),
            "Save" => {
                let (entry, book, vcard): (String, String, String) = taken(method, call)?;
                let saved = self.store.save(&entry, &book, &vcard)?;
                self.told(CONTACTS, None);
                self.send_soon();
                Return::with((saved,))
            }
            "Remove" => {
                let (entry,): (String,) = taken(method, call)?;
                self.store.remove(&entry)?;
                self.told(CONTACTS, None);
                self.send_soon();
                Return::empty()
            }
            "Books" => Return::with((self.store.books()?,)),
            "Show" => {
                let (book, shown): (String, bool) = taken(method, call)?;
                self.store.set_shown(Kind::Book, &book, shown)?;
                self.told(CONTACTS, None);
                Return::empty()
            }
            "Join" => {
                let (entries,): (Vec<String>,) = taken(method, call)?;
                let person = self.store.join(&entries)?;
                self.told(CONTACTS, None);
                Return::with((person,))
            }
            "Part" => {
                let (entry,): (String,) = taken(method, call)?;
                self.store.part(&entry)?;
                self.told(CONTACTS, None);
                Return::empty()
            }
            "Suggested" => Return::with((self.store.suggested()?,)),
            "Named" => {
                let (number,): (String,) = taken(method, call)?;
                let (person, name) = self.store.named(&number)?.unzip();
                Return::with((
                    person.is_some(),
                    person.unwrap_or_default(),
                    name.unwrap_or_default(),
                ))
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }

    fn calendars(self: &Rc<Self>, method: &str, call: &Message) -> Result<Return, Refused> {
        let reply = match method {
            "Calendars" => Return::with((self.store.calendars()?,)),
            "Occurrences" => {
                let (from, to): (i64, i64) = taken(method, call)?;
                Return::with((self.store.occurrences(from, to)?,))
            }
            "Event" => {
                let (event,): (String,) = taken(method, call)?;
                Return::with(self.store.event(&event)?)
            }
            "Save" => {
                let (event, calendar, ics): (String, String, String) = taken(method, call)?;
                let saved = self.store.save_event(&event, &calendar, &ics)?;
                self.told(CALENDARS, None);
                self.send_soon();
                Return::with((saved,))
            }
            "Remove" => {
                let (event,): (String,) = taken(method, call)?;
                self.store.remove_event(&event)?;
                self.told(CALENDARS, None);
                self.send_soon();
                Return::empty()
            }
            "Show" => {
                let (calendar, shown): (String, bool) = taken(method, call)?;
                self.store.set_shown(Kind::Calendar, &calendar, shown)?;
                self.told(CALENDARS, None);
                Return::empty()
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }

    fn accounts(self: &Rc<Self>, method: &str, call: Message) {
        match method {
            "Accounts" => {
                let accounts = self
                    .store
                    .accounts()
                    .map(|accounts| Return::with((accounts,)));
                self.respond(&call, accounts, ACCOUNTS, method);
            }
            "Add" | "AddInsecure" => match taken::<(String, String, String, String)>(method, &call)
            {
                Ok((name, url, user, password)) => {
                    let allow_insecure = method == "AddInsecure";
                    let records = Rc::clone(self);
                    meridian_loop::spawn(async move {
                        let added = records
                            .add_account(&name, &url, &user, &password, allow_insecure)
                            .await;
                        records.reply(&call, added.map(|id| Return::with((id,))));
                    });
                }
                Err(refused) => self.respond(&call, Err(refused), ACCOUNTS, method),
            },
            "AddMail" => match taken::<(String, String, String, String, String, String, String)>(
                method, &call,
            ) {
                Ok((name, address, sender, user, password, imap, smtp)) => {
                    let records = Rc::clone(self);
                    meridian_loop::spawn(async move {
                        let added = records
                            .add_mail_account(
                                &name,
                                &address,
                                &sender,
                                &user,
                                &password,
                                (&imap, &smtp),
                            )
                            .await;
                        records.reply(&call, added.map(|id| Return::with((id,))));
                    });
                }
                Err(refused) => self.respond(&call, Err(refused), ACCOUNTS, method),
            },
            "Remove" => match taken::<(String,)>(method, &call) {
                Ok((id,)) => {
                    let files = self.store.mail_of_account(&id).unwrap_or_default();
                    let removed = self.store.remove_account(&id);
                    if removed.is_ok() {
                        self.store.forget_mail_files(&files);
                        self.watching.borrow_mut().remove(&id);
                        self.told(ACCOUNTS, None);
                        self.told(CONTACTS, None);
                        self.told(CALENDARS, None);
                        self.told(MAIL, None);
                        let records = Rc::clone(self);
                        meridian_loop::spawn(async move {
                            if let Err(error) = records.keyring.forget(&id).await {
                                tracing::warn!(
                                    "the password of account {id} stays in the keyring: {error}"
                                );
                            }
                        });
                    }
                    self.respond(&call, removed.map(|()| Return::empty()), ACCOUNTS, method);
                }
                Err(refused) => self.respond(&call, Err(refused), ACCOUNTS, method),
            },
            "Sync" => match taken::<(String,)>(method, &call) {
                Ok((id,)) => {
                    if id.is_empty() {
                        self.sync_all();
                    } else {
                        self.sync(&id, false);
                    }
                    self.reply(&call, Ok(Return::empty()));
                }
                Err(refused) => self.respond(&call, Err(refused), ACCOUNTS, method),
            },
            _ => self.respond(
                &call,
                Err(Refused::Asked(format!("no method {method}"))),
                ACCOUNTS,
                method,
            ),
        }
    }

    async fn add_account(
        self: &Rc<Self>,
        name: &str,
        url: &str,
        user: &str,
        password: &str,
        allow_insecure: bool,
    ) -> Result<String, (&'static str, String)> {
        let url = dav::with_scheme(url);
        let found = dav::Dav::new(&url, user, password, allow_insecure)
            .discover(&url)
            .await
            .map_err(|error| {
                let name = match error {
                    dav::Error::Refused => refused::PASSWORD,
                    dav::Error::NothingFound(_) => refused::NOTHING_FOUND,
                    dav::Error::Insecure(_) => refused::INSECURE,
                    _ => refused::UNREACHABLE,
                };
                (name, error.to_string())
            })?;
        let id = uuid::Uuid::new_v4().to_string();
        let name = if name.trim().is_empty() {
            url::Url::parse(&url)
                .ok()
                .and_then(|parsed| parsed.host_str().map(str::to_owned))
                .unwrap_or_else(|| url.clone())
        } else {
            name.trim().to_owned()
        };
        self.keyring
            .keep(&id, &format!("{name} ({user})"), password)
            .await
            .map_err(|error| (refused::KEYRING, error.to_string()))?;
        let kept = self
            .store
            .add_account(&id, &name, &url, user, allow_insecure)
            .and_then(|()| self.store.keep_collections(&id, &found));
        if let Err(error) = kept {
            let _ = self.keyring.forget(&id).await;
            return Err((
                "org.freedesktop.DBus.Error.Failed",
                format!("the account could not be kept: {error:?}"),
            ));
        }
        self.told(ACCOUNTS, None);
        self.told(CONTACTS, None);
        self.told(CALENDARS, None);
        self.sync(&id, false);
        Ok(id)
    }

    async fn add_mail_account(
        self: &Rc<Self>,
        name: &str,
        address: &str,
        sender: &str,
        user: &str,
        password: &str,
        (imap, smtp): (&str, &str),
    ) -> Result<String, Unanswered> {
        let address = address.trim();
        let Some((local, domain)) = address.rsplit_once('@') else {
            return Err((INVALID, format!("{address} is not a mail address")));
        };
        let found = if imap.trim().is_empty() || smtp.trim().is_empty() {
            discover::candidates(address).await
        } else {
            discover::Candidates::default()
        };
        let given = |url: &str, scheme: &str| -> Result<Option<Vec<Server>>, Unanswered> {
            if url.trim().is_empty() {
                return Ok(None);
            }
            Server::parse(url.trim(), scheme)
                .map(|server| Some(vec![server]))
                .ok_or_else(|| (INVALID, format!("{url} names no {scheme} server")))
        };
        let imap_servers = given(imap, "imap")?.unwrap_or(found.imap);
        let smtp_servers = given(smtp, "smtp")?.unwrap_or(found.smtp);
        let mut users: Vec<String> = Vec::new();
        if user.trim().is_empty() {
            for user in found
                .user
                .into_iter()
                .chain([address.to_owned(), local.to_owned()])
            {
                if !users.contains(&user) {
                    users.push(user);
                }
            }
        } else {
            users.push(user.trim().to_owned());
        }
        let (imap_chosen, user) = match first_imap(&imap_servers, &users, password).await {
            Ok(found_imap) => found_imap,
            Err(error) if error.0 != refused::PASSWORD => {
                if let Some(confirm) = external_srv_refusal(
                    &found.external_imap,
                    &found.external_smtp,
                    imap,
                    smtp,
                    None,
                ) {
                    return Err(confirm);
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let smtp = match first_smtp(&smtp_servers, &user, password).await {
            Ok(found_smtp) => found_smtp,
            Err(error) if error.0 != refused::PASSWORD => {
                if let Some(confirm) = external_srv_refusal(
                    &found.external_imap,
                    &found.external_smtp,
                    imap,
                    smtp,
                    Some(&imap_chosen),
                ) {
                    return Err(confirm);
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let imap = imap_chosen;
        let id = uuid::Uuid::new_v4().to_string();
        let name = match name.trim() {
            "" => domain.to_owned(),
            name => name.to_owned(),
        };
        let sender = match sender.trim() {
            "" => meridian_desktop::system::real_name(),
            sender => sender.to_owned(),
        };
        self.keyring
            .keep(&id, &format!("{name} ({address})"), password)
            .await
            .map_err(|error| (refused::KEYRING, error.to_string()))?;
        let account = MailAccount {
            address: address.to_owned(),
            sender: if sender == "Unknown" {
                String::new()
            } else {
                sender
            },
            user,
            imap: imap.url("imap"),
            smtp: smtp.url("smtp"),
        };
        if let Err(error) = self.store.add_mail_account(&id, &name, &account) {
            let _ = self.keyring.forget(&id).await;
            return Err((FAILED, format!("the account could not be kept: {error:?}")));
        }
        self.told(ACCOUNTS, None);
        self.sync(&id, false);
        Ok(id)
    }

    fn mail(self: &Rc<Self>, method: &str, call: Message) {
        match method {
            "OpenAttachment" => {
                let opened = taken::<(i64, u32)>(method, &call)
                    .and_then(|(id, index)| self.open_attachment(id, index))
                    .map(|file| {
                        let file = std::os::fd::OwnedFd::from(file);
                        Return::with((zbus::zvariant::OwnedFd::from(file),))
                    });
                self.respond(&call, opened, MAIL, method);
            }
            "Letter" => match taken::<(i64,)>(method, &call) {
                Ok((id,)) => {
                    let records = Rc::clone(self);
                    meridian_loop::spawn(async move {
                        let letter = records.letter(id).await;
                        records.reply(&call, letter.map(|letter| Return::with((letter,))));
                    });
                }
                Err(refused) => self.respond(&call, Err(refused), MAIL, method),
            },
            "Send" => match taken::<(meridian_records::WireOutgoing,)>(method, &call) {
                Ok(((account, to, cc, bcc, subject, text, replying, attachments),)) => {
                    let outgoing = Outgoing {
                        account,
                        to,
                        cc,
                        bcc,
                        subject,
                        text,
                        replying: (replying != 0).then_some(replying),
                        attachments: Vec::new(),
                    };
                    let attached = attachments
                        .into_iter()
                        .map(|(name, file)| (name, std::os::fd::OwnedFd::from(file)))
                        .collect();
                    let records = Rc::clone(self);
                    meridian_loop::spawn(async move {
                        let sent = records.send_mail(outgoing, attached).await;
                        records.reply(&call, sent.map(|()| Return::empty()));
                    });
                }
                Err(refused) => self.respond(&call, Err(refused), MAIL, method),
            },
            _ => {
                let kept = self.mail_kept(method, &call);
                self.respond(&call, kept, MAIL, method);
            }
        }
    }

    fn open_attachment(&self, id: i64, index: u32) -> Result<std::fs::File, Refused> {
        let path = mail::save_attachment(&self.store, id, index, &attachments())
            .map_err(|error| Refused::Asked(error.to_string()))?;
        std::fs::File::open(&path)
            .map_err(|error| Refused::Asked(format!("cannot open {}: {error}", path.display())))
    }

    fn mail_kept(self: &Rc<Self>, method: &str, call: &Message) -> Result<Return, Refused> {
        let reply = match method {
            "Mailboxes" => Return::with((self.store.mailboxes()?,)),
            "Mail" => {
                let (mailbox, before, most): (String, i64, u32) = taken(method, call)?;
                Return::with((self.store.mail(&mailbox, before, most)?,))
            }
            "Search" => {
                let (words, most): (String, u32) = taken(method, call)?;
                Return::with((self.store.search_mail(&words, most)?,))
            }
            "Attachment" => {
                let (id, index): (i64, u32) = taken(method, call)?;
                let path = mail::save_attachment(&self.store, id, index, &attachments())
                    .map_err(|error| Refused::Asked(error.to_string()))?;
                Return::with((path.to_string_lossy().into_owned(),))
            }
            "Mark" => {
                let (ids, flag, on): (Vec<i64>, String, bool) = taken(method, call)?;
                let flag =
                    Flag::of(&flag).ok_or_else(|| Refused::Asked(format!("no flag {flag}")))?;
                if !self.store.mark_mail(&ids, flag.wire(), on)?.is_empty() {
                    self.told(MAIL, None);
                    self.send_soon();
                }
                Return::empty()
            }
            "Move" => {
                let (ids, role): (Vec<i64>, String) = taken(method, call)?;
                if !self.store.move_mail(&ids, &role)?.is_empty() {
                    self.told(MAIL, None);
                    self.send_soon();
                }
                Return::empty()
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }

    async fn letter(self: &Rc<Self>, id: i64) -> Result<meridian_records::WireLetter, Unanswered> {
        let (account, mailbox, _, _, kept) = self.store.mail_place(id).map_err(unanswered)?;
        if !kept {
            let (settings, password) = self.mail_login(&account).await?;
            mail::fetch_text(&self.store, &settings, &password, id)
                .await
                .map_err(|error| mail_unanswered(&error))?;
            self.told(MAIL, None);
        }
        mail::letter(&self.store, id, &mailbox).map_err(|error| (FAILED, error.to_string()))
    }

    async fn send_mail(
        self: &Rc<Self>,
        outgoing: Outgoing,
        attached: Vec<(String, std::os::fd::OwnedFd)>,
    ) -> Result<(), Unanswered> {
        let _attachment_guard = if attached.is_empty() {
            None
        } else {
            Some(self.sending_attachments.acquire().await)
        };
        let attached = read_attached(attached).await?;
        let (settings, password) = self.mail_login(&outgoing.account).await?;
        let replying = match outgoing.replying {
            Some(mail) => Some(self.thread_of(mail).map_err(unanswered)?),
            None => None,
        };
        let mut addresses = (outgoing.to.iter().chain(&outgoing.cc).chain(&outgoing.bcc))
            .chain(std::iter::once(&settings.address));
        if let Some(unfit) = addresses.find(|text| !mail::writable_address(text)) {
            return Err((
                INVALID,
                format!("the address {unfit:?} holds a control character or an angle bracket"),
            ));
        }
        let to: Vec<String> = outgoing
            .to
            .iter()
            .chain(&outgoing.cc)
            .chain(&outgoing.bcc)
            .map(|text| mail::parse_address(text).1)
            .filter(|address| !address.is_empty())
            .collect();
        if to.is_empty() {
            return Err((INVALID, "the mail is to no one".to_owned()));
        }
        let account = outgoing.account.clone();
        let replied = outgoing.replying;
        let compose_settings = settings.clone();
        let message = meridian_loop::off_thread(move || {
            mail::compose(&compose_settings, &outgoing, replying, &attached)
        })
        .await
        .map_err(|_| (FAILED, "composing the mail failed".to_owned()))?
        .map_err(|error| mail_unanswered(&error))?;
        let server = mail::smtp_server(&settings).map_err(|error| mail_unanswered(&error))?;
        let sent = async {
            let mut smtp = Smtp::login(&server, &settings.user, &password).await?;
            smtp.send(&settings.address, &to, &message).await?;
            smtp.quit().await;
            Ok::<_, smtp::Error>(())
        };
        sent.await
            .map_err(|error| mail_unanswered(&mail::Error::from(error)))?;
        if let Some(mail) = replied {
            match self.store.mark_mail(&[mail], "answered", true) {
                Ok(accounts) if !accounts.is_empty() => self.told(MAIL, None),
                Ok(_) => {}
                Err(error) => tracing::warn!("message {mail} is not marked answered: {error:?}"),
            }
        }
        match self.store.mailbox_for(&account, "sent") {
            Ok(Some((_, sent))) => {
                let kept = async {
                    let server = mail::imap_server(&settings)?;
                    let mut imap = Imap::login(&server, &settings.user, &password).await?;
                    imap.append(&sent, "(\\Seen)", &message).await?;
                    imap.logout().await;
                    Ok::<_, mail::Error>(())
                };
                if let Err(error) = kept.await {
                    tracing::warn!("the mail sent is not kept in {sent}: {error}");
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!("cannot read where sent mail is kept: {error:?}"),
        }
        self.sync(&account, false);
        Ok(())
    }

    fn thread_of(&self, mail: i64) -> Result<(String, String), Refused> {
        let (_, mailbox, _, _, kept) = self.store.mail_place(mail)?;
        if kept && let Ok(letter) = mail::letter(&self.store, mail, &mailbox) {
            return Ok((letter.10, letter.11));
        }
        Ok((self.store.message_id(mail)?, String::new()))
    }

    async fn mail_login(&self, account: &str) -> Result<(MailAccount, String), Unanswered> {
        let settings = self
            .store
            .mail_account(account)
            .map_err(unanswered)?
            .ok_or_else(|| (INVALID, format!("account {account} has no mail")))?;
        let password = self
            .keyring
            .password(account)
            .await
            .map_err(|error| (refused::KEYRING, error.to_string()))?
            .ok_or_else(|| {
                (
                    refused::KEYRING,
                    "the keyring has no password for the account".to_owned(),
                )
            })?;
        Ok((settings, password))
    }

    fn calls(&self, method: &str, call: &Message) -> Result<Return, Refused> {
        let reply = match method {
            "Add" => {
                let (number, way, at, talked): (String, u32, i64, i64) = taken(method, call)?;
                let id = self.store.add_call(&number, Way::of(way), at, talked)?;
                self.told(CALLS, None);
                Return::with((id,))
            }
            "Recent" => {
                let (most,): (u32,) = taken(method, call)?;
                Return::with((self.store.recent_calls(most)?,))
            }
            "Remove" => {
                let (ids,): (Vec<i64>,) = taken(method, call)?;
                self.store.remove_calls(&ids)?;
                self.told(CALLS, None);
                Return::empty()
            }
            "Clear" => {
                self.store.clear_calls()?;
                self.told(CALLS, None);
                Return::empty()
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }

    fn messages(&self, method: &str, call: &Message) -> Result<Return, Refused> {
        let changed = |number: &str| self.told(MESSAGES, Some(number));
        let reply = match method {
            "Add" => {
                let (number, body, at, state): (String, String, i64, u32) = taken(method, call)?;
                let (id, added) = self.store.add_text(&number, &body, at, State::of(state))?;
                if added {
                    changed(&number);
                }
                Return::with((id, added))
            }
            "SetState" => {
                let (id, state): (i64, u32) = taken(method, call)?;
                let number = self.store.set_text_state(id, State::of(state))?;
                changed(&number);
                Return::empty()
            }
            "MarkRead" => {
                let (number,): (String,) = taken(method, call)?;
                // Told only when something changed: an app marks what it
                // shows read each time it reads it again.
                if self.store.mark_read(&number)? {
                    changed(&number);
                }
                Return::empty()
            }
            "Conversations" => Return::with((self.store.conversations()?,)),
            "Texts" => {
                let (number,): (String,) = taken(method, call)?;
                Return::with((self.store.texts(&number)?,))
            }
            "Remove" => {
                let (ids,): (Vec<i64>,) = taken(method, call)?;
                for number in self.store.remove_texts(&ids)? {
                    changed(&number);
                }
                Return::empty()
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }
}

fn follow_routes(mut came: impl FnMut() + 'static) -> std::io::Result<meridian_loop::Source> {
    let mut routes = meridian_network::Routes::follow()?;
    let fd = std::os::fd::AsFd::as_fd(&routes).try_clone_to_owned()?;
    meridian_loop::readable(fd, move || match routes.changed() {
        Ok(changed) => {
            if changed.default_added {
                came();
            }
            true
        }
        Err(error) => {
            tracing::warn!("the routing table is no longer followed: {error}");
            false
        }
    })
}

fn attachments() -> std::path::PathBuf {
    meridian_dirs::cache_home()
        .join("meridian-records")
        .join("attachments")
}

fn external_srv_refusal(
    external_imap: &[Server],
    external_smtp: &[Server],
    given_imap: &str,
    given_smtp: &str,
    chosen_imap: Option<&Server>,
) -> Option<Unanswered> {
    let ext_imap = if given_imap.trim().is_empty() && chosen_imap.is_none() {
        external_imap.first().map(|server| server.url("imap"))
    } else {
        None
    };
    let ext_smtp = if given_smtp.trim().is_empty() {
        external_smtp.first().map(|server| server.url("smtp"))
    } else {
        None
    };
    if ext_imap.is_none() && ext_smtp.is_none() {
        return None;
    }
    let imap_url = ext_imap
        .or_else(|| chosen_imap.map(|server| server.url("imap")))
        .unwrap_or_else(|| given_imap.trim().to_owned());
    let smtp_url = ext_smtp.unwrap_or_else(|| given_smtp.trim().to_owned());
    Some((refused::EXTERNAL_SERVER, format!("{imap_url}\n{smtp_url}")))
}

async fn first_imap(
    servers: &[Server],
    users: &[String],
    password: &str,
) -> Result<(Server, String), Unanswered> {
    let mut unanswered = (
        refused::NOTHING_FOUND,
        "no mail server was found for the address".to_owned(),
    );
    for server in servers {
        for user in users {
            match net::in_time(PROBE_WITHIN, Imap::login(server, user, password)).await {
                Some(Ok(imap)) => {
                    imap.logout().await;
                    return Ok((server.clone(), user.clone()));
                }
                Some(Err(error @ imap::Error::Refused(_))) => {
                    unanswered = (refused::PASSWORD, error.to_string());
                }
                Some(Err(error)) => {
                    if unanswered.0 != refused::PASSWORD {
                        unanswered = (refused::UNREACHABLE, format!("{}: {error}", server.host));
                    }
                    break;
                }
                None => {
                    if unanswered.0 != refused::PASSWORD {
                        unanswered = (
                            refused::UNREACHABLE,
                            format!("{} did not answer in time", server.host),
                        );
                    }
                    break;
                }
            }
        }
    }
    Err(unanswered)
}

async fn first_smtp(servers: &[Server], user: &str, password: &str) -> Result<Server, Unanswered> {
    let mut unanswered = (
        refused::NOTHING_FOUND,
        "no server to send mail by was found for the address".to_owned(),
    );
    for server in servers {
        match net::in_time(PROBE_WITHIN, Smtp::login(server, user, password)).await {
            Some(Ok(smtp)) => {
                smtp.quit().await;
                return Ok(server.clone());
            }
            Some(Err(error @ smtp::Error::Refused(_))) => {
                unanswered = (refused::PASSWORD, error.to_string());
            }
            Some(Err(error)) => {
                if unanswered.0 != refused::PASSWORD {
                    unanswered = (refused::UNREACHABLE, format!("{}: {error}", server.host));
                }
            }
            None => {
                if unanswered.0 != refused::PASSWORD {
                    unanswered = (
                        refused::UNREACHABLE,
                        format!("{} did not answer in time", server.host),
                    );
                }
            }
        }
    }
    Err(unanswered)
}

const MOST_ATTACHED: u64 = 64 << 20;

/// The files a caller handed over to attach, read off the loop: each must
/// be a regular file, as a pipe or a device may never end, and all of them
/// within [`MOST_ATTACHED`]. Each is named by the last part of the name the
/// caller gave, without control characters.
async fn read_attached(
    attached: Vec<(String, std::os::fd::OwnedFd)>,
) -> Result<Vec<(String, Vec<u8>)>, Unanswered> {
    let mut files = Vec::with_capacity(attached.len());
    for (name, file) in attached {
        let file = std::fs::File::from(file);
        if !file.metadata().is_ok_and(|found| found.is_file()) {
            return Err((INVALID, format!("the attachment {name:?} is not a file")));
        }
        let name: String = (name.rsplit('/').next().unwrap_or_default().chars())
            .filter(|letter| !letter.is_control())
            .collect();
        let name = if name.is_empty() {
            "attachment".to_owned()
        } else {
            name
        };
        files.push((name, file));
    }
    let too_long = || {
        (
            INVALID,
            format!(
                "the attachments come to more than {} MiB",
                MOST_ATTACHED >> 20
            ),
        )
    };
    let read = meridian_loop::off_thread(move || {
        use std::io::Read as _;
        // Read one past the most, for a file that grew after it was looked
        // at.
        let mut left = MOST_ATTACHED + 1;
        let mut read = Vec::with_capacity(files.len());
        for (name, file) in files {
            let mut bytes = Vec::new();
            file.take(left).read_to_end(&mut bytes)?;
            left -= bytes.len() as u64;
            read.push((name, bytes));
            if left == 0 {
                break;
            }
        }
        Ok::<_, std::io::Error>((read, left))
    })
    .await
    .map_err(|_| (FAILED, "reading the attachments failed".to_owned()))?;
    match read {
        Ok((_, 0)) => Err(too_long()),
        Ok((read, _)) => Ok(read),
        Err(error) => Err((FAILED, format!("an attachment could not be read: {error}"))),
    }
}

fn caller_of(pid: &zbus::fdo::Result<u32>) -> Option<Caller> {
    match *pid {
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => None,
        Ok(pid) if !meridian_desktop::access::sandboxed(pid) => Some(Caller::Session),
        Ok(pid) => Some(Caller::App(
            meridian_desktop::access::app_id(pid),
            HashSet::new(),
        )),
        Err(_) => Some(Caller::App(None, HashSet::new())),
    }
}

fn mail_unanswered(error: &mail::Error) -> Unanswered {
    let name = match error {
        mail::Error::Imap(imap::Error::Refused(_)) | mail::Error::Smtp(smtp::Error::Refused(_)) => {
            refused::PASSWORD
        }
        mail::Error::Imap(imap::Error::Net(_)) | mail::Error::Smtp(smtp::Error::Net(_)) => {
            refused::UNREACHABLE
        }
        _ => FAILED,
    };
    (name, error.to_string())
}

fn unanswered(refused: Refused) -> Unanswered {
    match refused {
        Refused::Asked(why) => (INVALID, why),
        Refused::Database(error) => (
            FAILED,
            format!("the records could not be read or written: {error}"),
        ),
    }
}

fn taken<T: DeserializeOwned + Type>(method: &str, call: &Message) -> Result<T, Refused> {
    let body = call.body();
    body.deserialize::<T>()
        .map_err(|_| Refused::Asked(format!("{method} does not take {}", body.signature())))
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::{AttachmentLock, Caller, caller_of};

    #[test]
    fn a_caller_gone_from_the_bus_before_it_is_asked_about_is_not_kept() {
        let gone = zbus::fdo::Error::NameHasNoOwner(":1.9".to_owned());
        assert!(caller_of(&Err(gone)).is_none());
        let unanswered = zbus::fdo::Error::Failed("no answer".to_owned());
        assert!(matches!(
            caller_of(&Err(unanswered)),
            Some(Caller::App(None, _))
        ));
        assert!(matches!(
            caller_of(&Ok(std::process::id())),
            Some(Caller::Session)
        ));
    }

    #[test]
    fn attachment_lock_serializes_concurrent_sends() {
        let lock = AttachmentLock::default();
        let mut cx = Context::from_waker(Waker::noop());
        let mut first = pin!(lock.acquire());
        let Poll::Ready(guard) = first.as_mut().poll(&mut cx) else {
            panic!("first acquire should succeed immediately");
        };
        let mut second = pin!(lock.acquire());
        assert!(second.as_mut().poll(&mut cx).is_pending());
        drop(guard);
        assert!(second.as_mut().poll(&mut cx).is_ready());
    }
}
