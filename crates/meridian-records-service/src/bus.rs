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

use gio::{DBusConnection, DBusMethodInvocation, IOErrorEnum, prelude::*};
use glib::Variant;
use meridian_records::{
    ACCOUNTS, CALENDARS, CALLS, CONTACTS, FOLLOWING, Flag, INTROSPECTION, MAIL, MESSAGES, Outgoing,
    PATH, State, Way, refused,
};

use crate::{
    dav, discover,
    grants::{self, Kind as Granted},
    imap::{self, Imap},
    mail,
    net::Server,
    notices,
    secret::{Keyring, Unlocks},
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
/// How long after an inbox could not be watched it is watched again, at
/// first and at most.
const WATCH_AGAIN: Duration = Duration::from_secs(30);
const WATCH_AGAIN_MOST: Duration = Duration::from_mins(15);
const TOLD_APART: usize = 3;
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

type Unanswered = (&'static str, String);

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
    parameters: Variant,
    invocation: DBusMethodInvocation,
}

pub struct Records {
    connection: DBusConnection,
    store: Store,
    keyring: Keyring,
    callers: RefCell<HashMap<String, Caller>>,
    granted: RefCell<HashMap<(String, Granted), bool>>,
    waiting: RefCell<HashMap<String, VecDeque<Held>>>,
    asking: RefCell<HashMap<(String, Granted), Vec<String>>>,
    asked: Cell<u64>,
    answers: RefCell<Option<gio::SignalSubscription>>,
    leaving: RefCell<Option<gio::SignalSubscription>>,
    syncing: RefCell<HashSet<String>>,
    again: RefCell<HashMap<String, bool>>,
    watching: RefCell<HashMap<String, glib::JoinHandle<()>>>,
    noticed: RefCell<HashMap<u32, Option<i64>>>,
    notices: RefCell<Option<gio::SignalSubscription>>,
    sending: Cell<Option<glib::SourceId>>,
    timer: Cell<Option<glib::SourceId>>,
    network: Cell<Option<glib::SignalHandlerId>>,
    unlocks: RefCell<Option<Unlocks>>,
}

impl Records {
    /// Puts the records on `connection`.
    ///
    /// # Errors
    /// When the object cannot be registered.
    pub fn serve(connection: &DBusConnection, store: Store) -> Result<Rc<Self>, glib::Error> {
        let records = Rc::new(Self {
            connection: connection.clone(),
            store,
            keyring: Keyring::on(connection),
            callers: RefCell::default(),
            granted: RefCell::default(),
            waiting: RefCell::default(),
            asking: RefCell::default(),
            asked: Cell::default(),
            answers: RefCell::default(),
            leaving: RefCell::default(),
            syncing: RefCell::default(),
            again: RefCell::default(),
            watching: RefCell::default(),
            noticed: RefCell::default(),
            notices: RefCell::default(),
            sending: Cell::default(),
            timer: Cell::default(),
            network: Cell::default(),
            unlocks: RefCell::default(),
        });
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION)?;
        for interface in [
            FOLLOWING, CONTACTS, CALLS, MESSAGES, CALENDARS, ACCOUNTS, MAIL,
        ] {
            let info = node
                .lookup_interface(interface)
                .ok_or_else(|| glib::Error::new(IOErrorEnum::NotFound, interface))?;
            let weak = Rc::downgrade(&records);
            connection
                .register_object(PATH, &info)
                .method_call(
                    move |_, sender, _, interface, method, parameters, invocation| {
                        if let Some(records) = weak.upgrade() {
                            records.call(
                                sender.unwrap_or_default(),
                                interface.unwrap_or_default(),
                                method,
                                &parameters,
                                invocation,
                            );
                        }
                    },
                )
                .build()?;
        }
        let weak = Rc::downgrade(&records);
        let leaving = connection.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let (Some(records), Some((name, _, new))) = (
                    weak.upgrade(),
                    signal.parameters.get::<(String, String, String)>(),
                ) && new.is_empty()
                {
                    records.callers.borrow_mut().remove(&name);
                    records.waiting.borrow_mut().remove(&name);
                }
            },
        );
        records.leaving.replace(Some(leaving));
        let weak = Rc::downgrade(&records);
        let answers = grants::follow(connection, move |kind| {
            if let Some(records) = weak.upgrade() {
                records
                    .granted
                    .borrow_mut()
                    .retain(|(_, granted), _| *granted != kind);
            }
        });
        records.answers.replace(Some(answers));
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
        records.notices.replace(Some(notices));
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
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(FIRST_SYNC, move || {
            if let Some(records) = weak.upgrade() {
                records.sync_all();
            }
        });
        let weak = Rc::downgrade(self);
        self.timer.set(Some(glib::timeout_add_local(
            SYNC_EVERY,
            move || match weak.upgrade() {
                Some(records) => {
                    records.sync_all();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            },
        )));
        let weak = Rc::downgrade(self);
        self.network.set(Some(
            gio::NetworkMonitor::default().connect_network_changed(move |_, available| {
                if available && let Some(records) = weak.upgrade() {
                    // An inbox watched over the network gone may wait long
                    // for a server that cannot answer: each is watched anew
                    // once synced.
                    for (_, watch) in records.watching.borrow_mut().drain() {
                        watch.abort();
                    }
                    records.sync_all();
                }
            }),
        ));
        let weak = Rc::downgrade(self);
        self.unlocks.replace(Some(self.keyring.follow(move || {
            let Some(records) = weak.upgrade() else {
                return;
            };
            let held = records.store.accounts().unwrap_or_default();
            for (id, _, _, _, problem, ..) in held {
                if !problem.is_empty() {
                    records.sync(&id, false);
                }
            }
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
        glib::spawn_future_local(async move {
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
                        let now = glib::real_time() / 1_000_000;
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
                .set(Some(glib::timeout_add_local_once(SEND_AFTER, move || {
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
        let watch = glib::spawn_future_local(async move {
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
                glib::timeout_future(again).await;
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
        glib::spawn_future_local(async move {
            for (mail, summary, body) in told {
                if let Some(id) = notices::notify(&records.connection, &summary, &body).await {
                    records.noticed.borrow_mut().insert(id, mail);
                }
            }
        });
    }

    fn call(
        self: &Rc<Self>,
        sender: &str,
        interface: &str,
        method: &str,
        parameters: &Variant,
        invocation: DBusMethodInvocation,
    ) {
        let held = Held {
            interface: interface.to_owned(),
            method: method.to_owned(),
            parameters: parameters.clone(),
            invocation,
        };
        if interface == FOLLOWING {
            self.know(sender);
            held.invocation.return_value(None);
            return;
        }
        // Taken in order: a call made while one before it waits for an
        // answer waits behind it.
        if let Some(waiting) = self.waiting.borrow_mut().get_mut(sender) {
            waiting.push_back(held);
            return;
        }
        match self.verdict(sender, interface) {
            Verdict::Yes => self.answer_call(held),
            Verdict::No => held
                .invocation
                .return_dbus_error(DENIED, "a sandboxed app has not been let use these records"),
            Verdict::Ask(app, kind) => {
                self.waiting
                    .borrow_mut()
                    .insert(sender.to_owned(), VecDeque::from([held]));
                let question = (app, kind);
                if let Some(senders) = self.asking.borrow_mut().get_mut(&question) {
                    senders.push(sender.to_owned());
                    return;
                }
                self.asking
                    .borrow_mut()
                    .insert(question.clone(), vec![sender.to_owned()]);
                let records = Rc::clone(self);
                glib::spawn_future_local(async move {
                    let answer = records.answer(&question.0, kind).await;
                    records.answered(question, answer);
                });
            }
        }
    }

    fn verdict(&self, sender: &str, interface: &str) -> Verdict {
        self.know(sender);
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

    fn know(&self, sender: &str) {
        if !self.callers.borrow().contains_key(sender) {
            let caller = self.caller(sender);
            self.callers.borrow_mut().insert(sender.to_owned(), caller);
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

    fn caller(&self, sender: &str) -> Caller {
        // Asked as the first call comes, before it is answered: an answer
        // awaited could let a later call of the same caller go first.
        let pid = self
            .connection
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetConnectionUnixProcessID",
                Some(&(sender,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|reply| reply.get::<(u32,)>())
            .map(|(pid,)| pid);
        match pid {
            Some(pid) if !meridian_records::access::sandboxed(pid) => Caller::Session,
            Some(pid) => Caller::App(meridian_records::access::app_id(pid), HashSet::new()),
            None => Caller::App(None, HashSet::new()),
        }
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
                self.call(
                    &sender,
                    &held.interface,
                    &held.method,
                    &held.parameters,
                    held.invocation,
                );
            }
        }
    }

    fn answer_call(self: &Rc<Self>, held: Held) {
        let Held {
            interface,
            method,
            parameters,
            invocation,
        } = held;
        let (interface, method, parameters) = (interface.as_str(), method.as_str(), &parameters);
        if interface == ACCOUNTS {
            self.accounts(method, parameters, invocation);
            return;
        }
        if interface == MAIL {
            self.mail(method, parameters, invocation);
            return;
        }
        let answered = match interface {
            CONTACTS => self.contacts(method, parameters),
            CALLS => self.calls(method, parameters),
            MESSAGES => self.messages(method, parameters),
            CALENDARS => self.calendars(method, parameters),
            _ => Err(Refused::Asked(format!("no interface {interface}"))),
        };
        answer(answered, interface, method, invocation);
    }

    fn told(&self, interface: &str, parameters: Option<&Variant>) {
        for (name, caller) in self.callers.borrow().iter() {
            if !self.hears(caller, interface) {
                continue;
            }
            if let Err(error) =
                self.connection
                    .emit_signal(Some(name), PATH, interface, "Changed", parameters)
            {
                tracing::warn!("cannot tell {name} what changed in {interface}: {error}");
            }
        }
    }

    fn contacts(
        self: &Rc<Self>,
        method: &str,
        parameters: &Variant,
    ) -> Result<Option<Variant>, Refused> {
        let reply = match method {
            "People" => Some((self.store.people()?,).to_variant()),
            "Save" => {
                let (entry, book, vcard): (String, String, String) = taken(method, parameters)?;
                let saved = self.store.save(&entry, &book, &vcard)?;
                self.told(CONTACTS, None);
                self.send_soon();
                Some((saved,).to_variant())
            }
            "Remove" => {
                let (entry,): (String,) = taken(method, parameters)?;
                self.store.remove(&entry)?;
                self.told(CONTACTS, None);
                self.send_soon();
                None
            }
            "Books" => Some((self.store.books()?,).to_variant()),
            "Show" => {
                let (book, shown): (String, bool) = taken(method, parameters)?;
                self.store.set_shown(Kind::Book, &book, shown)?;
                self.told(CONTACTS, None);
                None
            }
            "Join" => {
                let (entries,): (Vec<String>,) = taken(method, parameters)?;
                let person = self.store.join(&entries)?;
                self.told(CONTACTS, None);
                Some((person,).to_variant())
            }
            "Part" => {
                let (entry,): (String,) = taken(method, parameters)?;
                self.store.part(&entry)?;
                self.told(CONTACTS, None);
                None
            }
            "Suggested" => Some((self.store.suggested()?,).to_variant()),
            "Named" => {
                let (number,): (String,) = taken(method, parameters)?;
                let (person, name) = self.store.named(&number)?.unzip();
                Some(
                    (
                        person.is_some(),
                        person.unwrap_or_default(),
                        name.unwrap_or_default(),
                    )
                        .to_variant(),
                )
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }

    fn calendars(
        self: &Rc<Self>,
        method: &str,
        parameters: &Variant,
    ) -> Result<Option<Variant>, Refused> {
        let reply = match method {
            "Calendars" => Some((self.store.calendars()?,).to_variant()),
            "Occurrences" => {
                let (from, to): (i64, i64) = taken(method, parameters)?;
                Some((self.store.occurrences(from, to)?,).to_variant())
            }
            "Event" => {
                let (event,): (String,) = taken(method, parameters)?;
                Some(self.store.event(&event)?.to_variant())
            }
            "Save" => {
                let (event, calendar, ics): (String, String, String) = taken(method, parameters)?;
                let saved = self.store.save_event(&event, &calendar, &ics)?;
                self.told(CALENDARS, None);
                self.send_soon();
                Some((saved,).to_variant())
            }
            "Remove" => {
                let (event,): (String,) = taken(method, parameters)?;
                self.store.remove_event(&event)?;
                self.told(CALENDARS, None);
                self.send_soon();
                None
            }
            "Show" => {
                let (calendar, shown): (String, bool) = taken(method, parameters)?;
                self.store.set_shown(Kind::Calendar, &calendar, shown)?;
                self.told(CALENDARS, None);
                None
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }

    fn accounts(
        self: &Rc<Self>,
        method: &str,
        parameters: &Variant,
        invocation: DBusMethodInvocation,
    ) {
        match method {
            "Accounts" => answer(
                self.store
                    .accounts()
                    .map(|accounts| Some((accounts,).to_variant())),
                ACCOUNTS,
                method,
                invocation,
            ),
            "Add" => match taken::<(String, String, String, String)>(method, parameters) {
                Ok((name, url, user, password)) => {
                    let records = Rc::clone(self);
                    glib::spawn_future_local(async move {
                        match records.add_account(&name, &url, &user, &password).await {
                            Ok(id) => invocation.return_value(Some(&(id,).to_variant())),
                            Err((name, why)) => invocation.return_dbus_error(name, &why),
                        }
                    });
                }
                Err(refused) => answer(Err(refused), ACCOUNTS, method, invocation),
            },
            "AddMail" => match taken::<(String, String, String, String, String, String, String)>(
                method, parameters,
            ) {
                Ok((name, address, sender, user, password, imap, smtp)) => {
                    let records = Rc::clone(self);
                    glib::spawn_future_local(async move {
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
                        match added {
                            Ok(id) => invocation.return_value(Some(&(id,).to_variant())),
                            Err((name, why)) => invocation.return_dbus_error(name, &why),
                        }
                    });
                }
                Err(refused) => answer(Err(refused), ACCOUNTS, method, invocation),
            },
            "Remove" => match taken::<(String,)>(method, parameters) {
                Ok((id,)) => {
                    let files = self.store.mail_of_account(&id).unwrap_or_default();
                    let removed = self.store.remove_account(&id);
                    if removed.is_ok() {
                        self.store.forget_mail_files(&files);
                        if let Some(watch) = self.watching.borrow_mut().remove(&id) {
                            watch.abort();
                        }
                        self.told(ACCOUNTS, None);
                        self.told(CONTACTS, None);
                        self.told(CALENDARS, None);
                        self.told(MAIL, None);
                        let records = Rc::clone(self);
                        glib::spawn_future_local(async move {
                            if let Err(error) = records.keyring.forget(&id).await {
                                tracing::warn!(
                                    "the password of account {id} stays in the keyring: {error}"
                                );
                            }
                        });
                    }
                    answer(removed.map(|()| None), ACCOUNTS, method, invocation);
                }
                Err(refused) => answer(Err(refused), ACCOUNTS, method, invocation),
            },
            "Sync" => match taken::<(String,)>(method, parameters) {
                Ok((id,)) => {
                    if id.is_empty() {
                        self.sync_all();
                    } else {
                        self.sync(&id, false);
                    }
                    invocation.return_value(None);
                }
                Err(refused) => answer(Err(refused), ACCOUNTS, method, invocation),
            },
            _ => answer(
                Err(Refused::Asked(format!("no method {method}"))),
                ACCOUNTS,
                method,
                invocation,
            ),
        }
    }

    async fn add_account(
        self: &Rc<Self>,
        name: &str,
        url: &str,
        user: &str,
        password: &str,
    ) -> Result<String, (&'static str, String)> {
        let url = dav::with_scheme(url);
        let found = dav::Dav::new(user, password)
            .discover(&url)
            .await
            .map_err(|error| {
                let name = match error {
                    dav::Error::Refused => refused::PASSWORD,
                    dav::Error::NothingFound(_) => refused::NOTHING_FOUND,
                    _ => refused::UNREACHABLE,
                };
                (name, error.to_string())
            })?;
        let id = glib::uuid_string_random().to_string();
        let name = if name.trim().is_empty() {
            glib::Uri::parse(&url, glib::UriFlags::NONE)
                .ok()
                .and_then(|uri| uri.host())
                .map_or_else(|| url.clone(), String::from)
        } else {
            name.trim().to_owned()
        };
        self.keyring
            .keep(&id, &format!("{name} ({user})"), password)
            .await
            .map_err(|error| (refused::KEYRING, error.to_string()))?;
        let kept = self
            .store
            .add_account(&id, &name, &url, user)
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
        let (imap, user) = first_imap(&imap_servers, &users, password).await?;
        let smtp = first_smtp(&smtp_servers, &user, password).await?;
        let id = glib::uuid_string_random().to_string();
        let name = match name.trim() {
            "" => domain.to_owned(),
            name => name.to_owned(),
        };
        let sender = match sender.trim() {
            "" => glib::real_name().to_string_lossy().into_owned(),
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

    fn mail(self: &Rc<Self>, method: &str, parameters: &Variant, invocation: DBusMethodInvocation) {
        match method {
            "OpenAttachment" => {
                match taken::<(i64, u32)>(method, parameters)
                    .and_then(|(id, index)| self.open_attachment(id, index))
                {
                    Ok(file) => {
                        let files = gio::UnixFDList::from_array([std::os::fd::OwnedFd::from(file)]);
                        invocation.return_value_with_unix_fd_list(
                            Some(&(glib::variant::Handle(0),).to_variant()),
                            Some(&files),
                        );
                    }
                    Err(refused) => answer(Err(refused), MAIL, method, invocation),
                }
            }
            "Letter" => match taken::<(i64,)>(method, parameters) {
                Ok((id,)) => {
                    let records = Rc::clone(self);
                    glib::spawn_future_local(async move {
                        match records.letter(id).await {
                            Ok(letter) => invocation.return_value(Some(&letter)),
                            Err((name, why)) => invocation.return_dbus_error(name, &why),
                        }
                    });
                }
                Err(refused) => answer(Err(refused), MAIL, method, invocation),
            },
            "Send" => match taken::<(meridian_records::WireOutgoing,)>(method, parameters) {
                Ok(((account, to, cc, bcc, subject, text, replying, attachments),)) => {
                    let outgoing = Outgoing {
                        account,
                        to,
                        cc,
                        bcc,
                        subject,
                        text,
                        replying: (replying != 0).then_some(replying),
                        attachments,
                    };
                    let records = Rc::clone(self);
                    glib::spawn_future_local(async move {
                        match records.send_mail(&outgoing).await {
                            Ok(()) => invocation.return_value(None),
                            Err((name, why)) => invocation.return_dbus_error(name, &why),
                        }
                    });
                }
                Err(refused) => answer(Err(refused), MAIL, method, invocation),
            },
            _ => answer(self.mail_kept(method, parameters), MAIL, method, invocation),
        }
    }

    fn open_attachment(&self, id: i64, index: u32) -> Result<std::fs::File, Refused> {
        let path = mail::save_attachment(&self.store, id, index, &attachments())
            .map_err(|error| Refused::Asked(error.to_string()))?;
        std::fs::File::open(&path)
            .map_err(|error| Refused::Asked(format!("cannot open {}: {error}", path.display())))
    }

    fn mail_kept(
        self: &Rc<Self>,
        method: &str,
        parameters: &Variant,
    ) -> Result<Option<Variant>, Refused> {
        let reply = match method {
            "Mailboxes" => Some((self.store.mailboxes()?,).to_variant()),
            "Mail" => {
                let (mailbox, before, most): (String, i64, u32) = taken(method, parameters)?;
                Some((self.store.mail(&mailbox, before, most)?,).to_variant())
            }
            "Search" => {
                let (words, most): (String, u32) = taken(method, parameters)?;
                Some((self.store.search_mail(&words, most)?,).to_variant())
            }
            "Attachment" => {
                let (id, index): (i64, u32) = taken(method, parameters)?;
                let path = mail::save_attachment(&self.store, id, index, &attachments())
                    .map_err(|error| Refused::Asked(error.to_string()))?;
                Some((path.to_string_lossy().into_owned(),).to_variant())
            }
            "Mark" => {
                let (ids, flag, on): (Vec<i64>, String, bool) = taken(method, parameters)?;
                let flag =
                    Flag::of(&flag).ok_or_else(|| Refused::Asked(format!("no flag {flag}")))?;
                if !self.store.mark_mail(&ids, flag.wire(), on)?.is_empty() {
                    self.told(MAIL, None);
                    self.send_soon();
                }
                None
            }
            "Move" => {
                let (ids, role): (Vec<i64>, String) = taken(method, parameters)?;
                if !self.store.move_mail(&ids, &role)?.is_empty() {
                    self.told(MAIL, None);
                    self.send_soon();
                }
                None
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }

    async fn letter(self: &Rc<Self>, id: i64) -> Result<Variant, Unanswered> {
        let (account, mailbox, _, _, kept) = self.store.mail_place(id).map_err(unanswered)?;
        if !kept {
            let (settings, password) = self.mail_login(&account).await?;
            mail::fetch_text(&self.store, &settings, &password, id)
                .await
                .map_err(|error| mail_unanswered(&error))?;
            self.told(MAIL, None);
        }
        let letter =
            mail::letter(&self.store, id, &mailbox).map_err(|error| (FAILED, error.to_string()))?;
        Ok((letter,).to_variant())
    }

    async fn send_mail(self: &Rc<Self>, outgoing: &Outgoing) -> Result<(), Unanswered> {
        let (settings, password) = self.mail_login(&outgoing.account).await?;
        let replying = match outgoing.replying {
            Some(mail) => Some(self.thread_of(mail).map_err(unanswered)?),
            None => None,
        };
        let message = mail::compose(&settings, outgoing, replying)
            .map_err(|error| mail_unanswered(&error))?;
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
        let server = mail::smtp_server(&settings).map_err(|error| mail_unanswered(&error))?;
        let sent = async {
            let mut smtp = Smtp::login(&server, &settings.user, &password).await?;
            smtp.send(&settings.address, &to, &message).await?;
            smtp.quit().await;
            Ok::<_, smtp::Error>(())
        };
        sent.await
            .map_err(|error| mail_unanswered(&mail::Error::from(error)))?;
        if let Some(mail) = outgoing.replying {
            match self.store.mark_mail(&[mail], "answered", true) {
                Ok(accounts) if !accounts.is_empty() => self.told(MAIL, None),
                Ok(_) => {}
                Err(error) => tracing::warn!("message {mail} is not marked answered: {error:?}"),
            }
        }
        match self.store.mailbox_for(&outgoing.account, "sent") {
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
        self.sync(&outgoing.account, false);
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

    fn calls(&self, method: &str, parameters: &Variant) -> Result<Option<Variant>, Refused> {
        let reply = match method {
            "Add" => {
                let (number, way, at, talked): (String, u32, i64, i64) = taken(method, parameters)?;
                let id = self.store.add_call(&number, Way::of(way), at, talked)?;
                self.told(CALLS, None);
                Some((id,).to_variant())
            }
            "Recent" => {
                let (most,): (u32,) = taken(method, parameters)?;
                Some((self.store.recent_calls(most)?,).to_variant())
            }
            "Remove" => {
                let (ids,): (Vec<i64>,) = taken(method, parameters)?;
                self.store.remove_calls(&ids)?;
                self.told(CALLS, None);
                None
            }
            "Clear" => {
                self.store.clear_calls()?;
                self.told(CALLS, None);
                None
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }

    fn messages(&self, method: &str, parameters: &Variant) -> Result<Option<Variant>, Refused> {
        let changed = |number: &str| self.told(MESSAGES, Some(&(number,).to_variant()));
        let reply = match method {
            "Add" => {
                let (number, body, at, state): (String, String, i64, u32) =
                    taken(method, parameters)?;
                let (id, added) = self.store.add_text(&number, &body, at, State::of(state))?;
                if added {
                    changed(&number);
                }
                Some((id, added).to_variant())
            }
            "SetState" => {
                let (id, state): (i64, u32) = taken(method, parameters)?;
                let number = self.store.set_text_state(id, State::of(state))?;
                changed(&number);
                None
            }
            "MarkRead" => {
                let (number,): (String,) = taken(method, parameters)?;
                // Told only when something changed: an app marks what it
                // shows read each time it reads it again.
                if self.store.mark_read(&number)? {
                    changed(&number);
                }
                None
            }
            "Conversations" => Some((self.store.conversations()?,).to_variant()),
            "Texts" => {
                let (number,): (String,) = taken(method, parameters)?;
                Some((self.store.texts(&number)?,).to_variant())
            }
            "Remove" => {
                let (ids,): (Vec<i64>,) = taken(method, parameters)?;
                for number in self.store.remove_texts(&ids)? {
                    changed(&number);
                }
                None
            }
            _ => return Err(Refused::Asked(format!("no method {method}"))),
        };
        Ok(reply)
    }
}

fn attachments() -> std::path::PathBuf {
    glib::user_cache_dir()
        .join("meridian-records")
        .join("attachments")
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
            match glib::future_with_timeout(PROBE_WITHIN, Imap::login(server, user, password)).await
            {
                Ok(Ok(imap)) => {
                    imap.logout().await;
                    return Ok((server.clone(), user.clone()));
                }
                Ok(Err(error @ imap::Error::Refused(_))) => {
                    unanswered = (refused::PASSWORD, error.to_string());
                }
                Ok(Err(error)) => {
                    if unanswered.0 != refused::PASSWORD {
                        unanswered = (refused::UNREACHABLE, format!("{}: {error}", server.host));
                    }
                    break;
                }
                Err(_) => {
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
        match glib::future_with_timeout(PROBE_WITHIN, Smtp::login(server, user, password)).await {
            Ok(Ok(smtp)) => {
                smtp.quit().await;
                return Ok(server.clone());
            }
            Ok(Err(error @ smtp::Error::Refused(_))) => {
                unanswered = (refused::PASSWORD, error.to_string());
            }
            Ok(Err(error)) => {
                if unanswered.0 != refused::PASSWORD {
                    unanswered = (refused::UNREACHABLE, format!("{}: {error}", server.host));
                }
            }
            Err(_) => {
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

fn answer(
    answered: Result<Option<Variant>, Refused>,
    interface: &str,
    method: &str,
    invocation: DBusMethodInvocation,
) {
    match answered {
        Ok(reply) => invocation.return_value(reply.as_ref()),
        Err(Refused::Asked(why)) => {
            invocation.return_gerror(glib::Error::new(gio::DBusError::InvalidArgs, &why));
        }
        Err(Refused::Database(error)) => {
            tracing::warn!("{interface}.{method} failed: {error}");
            invocation.return_gerror(glib::Error::new(
                gio::DBusError::Failed,
                &format!("the records could not be read or written: {error}"),
            ));
        }
    }
}

fn taken<T: glib::variant::FromVariant>(method: &str, parameters: &Variant) -> Result<T, Refused> {
    parameters
        .get::<T>()
        .ok_or_else(|| Refused::Asked(format!("{method} does not take {}", parameters.type_())))
}
