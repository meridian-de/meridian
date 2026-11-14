//! The records on the session bus: one object answering for contacts, calls,
//! messages, calendars and accounts, telling what changed as it changes, and
//! syncing the accounts: a while after start, every quarter hour, when the
//! network comes back or the keyring opens, and soon after a change here.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use gio::{DBusConnection, DBusMethodInvocation, IOErrorEnum, prelude::*};
use glib::Variant;
use meridian_records::{
    ACCOUNTS, CALENDARS, CALLS, CONTACTS, INTROSPECTION, MESSAGES, PATH, State, Way, refused,
};

use crate::{
    dav,
    secret::{Keyring, Unlocks},
    store::{Kind, Refused, Store},
    sync,
};

/// How long after start the accounts are first synced.
const FIRST_SYNC: Duration = Duration::from_secs(5);
const SYNC_EVERY: Duration = Duration::from_mins(15);
/// How long after a change here it is sent, for changes made together to
/// go in one sync.
const SEND_AFTER: Duration = Duration::from_secs(2);

pub struct Records {
    connection: DBusConnection,
    store: Store,
    keyring: Keyring,
    allowed: RefCell<HashMap<String, bool>>,
    leaving: RefCell<Option<gio::SignalSubscription>>,
    syncing: RefCell<HashSet<String>>,
    again: RefCell<HashSet<String>>,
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
            allowed: RefCell::default(),
            leaving: RefCell::default(),
            syncing: RefCell::default(),
            again: RefCell::default(),
            sending: Cell::default(),
            timer: Cell::default(),
            network: Cell::default(),
            unlocks: RefCell::default(),
        });
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION)?;
        for interface in [CONTACTS, CALLS, MESSAGES, CALENDARS, ACCOUNTS] {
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
                    records.allowed.borrow_mut().remove(&name);
                }
            },
        );
        records.leaving.replace(Some(leaving));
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
            for (id, _, _, _, problem, _) in held {
                if !problem.is_empty() {
                    records.sync(&id);
                }
            }
        })));
    }

    fn sync_all(self: &Rc<Self>) {
        match self.store.accounts() {
            Ok(accounts) => {
                for (id, ..) in accounts {
                    self.sync(&id);
                }
            }
            Err(error) => tracing::warn!("cannot read the accounts: {error:?}"),
        }
    }

    fn sync(self: &Rc<Self>, id: &str) {
        if !self.syncing.borrow_mut().insert(id.to_owned()) {
            self.again.borrow_mut().insert(id.to_owned());
            return;
        }
        let (records, id) = (Rc::clone(self), id.to_owned());
        glib::spawn_future_local(async move {
            loop {
                let done = sync::account(&records.store, &records.keyring, &id).await;
                let state = match &done {
                    Ok(synced) => {
                        if synced.contacts {
                            records.told(CONTACTS, None);
                        }
                        if synced.calendars {
                            records.told(CALENDARS, None);
                        }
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
                if !records.again.borrow_mut().remove(&id) {
                    break;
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
                    match records.store.waiting_accounts() {
                        Ok(accounts) => {
                            for id in accounts {
                                records.sync(&id);
                            }
                        }
                        Err(error) => tracing::warn!("cannot read the changes to send: {error:?}"),
                    }
                })));
            return;
        };
        self.sending.set(Some(waiting));
    }

    fn call(
        self: &Rc<Self>,
        sender: &str,
        interface: &str,
        method: &str,
        parameters: &Variant,
        invocation: DBusMethodInvocation,
    ) {
        if !self.may_use(sender) {
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.AccessDenied",
                "a sandboxed app has not been let read the records",
            );
            return;
        }
        if interface == ACCOUNTS {
            self.accounts(method, parameters, invocation);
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

    fn may_use(&self, sender: &str) -> bool {
        if let Some(&allowed) = self.allowed.borrow().get(sender) {
            return allowed;
        }
        // Asked once a caller, and in order: an answer awaited could let a
        // later call of the same caller go first.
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
        let allowed = pid.is_some_and(|pid| !meridian_records::access::sandboxed(pid));
        self.allowed.borrow_mut().insert(sender.to_owned(), allowed);
        allowed
    }

    fn told(&self, interface: &str, parameters: Option<&Variant>) {
        if let Err(error) = self
            .connection
            .emit_signal(None, PATH, interface, "Changed", parameters)
        {
            tracing::warn!("cannot tell what changed in {interface}: {error}");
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
                if self.store.set_shown(&book, shown)? != Kind::Book {
                    return Err(Refused::Asked(format!("{book} is a calendar")));
                }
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
                if self.store.set_shown(&calendar, shown)? != Kind::Calendar {
                    return Err(Refused::Asked(format!("{calendar} is an address book")));
                }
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
            "Remove" => match taken::<(String,)>(method, parameters) {
                Ok((id,)) => {
                    let removed = self.store.remove_account(&id);
                    if removed.is_ok() {
                        self.told(ACCOUNTS, None);
                        self.told(CONTACTS, None);
                        self.told(CALENDARS, None);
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
                        self.sync(&id);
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
        self.sync(&id);
        Ok(id)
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
