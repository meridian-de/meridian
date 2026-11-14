//! The records on the session bus: one object answering for contacts, calls
//! and messages, telling what changed as it changes.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gio::{DBusConnection, DBusMethodInvocation, IOErrorEnum};
use glib::{Variant, prelude::*};
use meridian_records::{CALLS, CONTACTS, INTROSPECTION, MESSAGES, PATH, State, Way};

use crate::store::{Refused, Store};

pub struct Records {
    connection: DBusConnection,
    store: Store,
    allowed: RefCell<HashMap<String, bool>>,
    leaving: RefCell<Option<gio::SignalSubscription>>,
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
            allowed: RefCell::default(),
            leaving: RefCell::default(),
        });
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION)?;
        for interface in [CONTACTS, CALLS, MESSAGES] {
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
        Ok(records)
    }

    fn call(
        &self,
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
        let answered = match interface {
            CONTACTS => self.contacts(method, parameters),
            CALLS => self.calls(method, parameters),
            MESSAGES => self.messages(method, parameters),
            _ => Err(Refused::Asked(format!("no interface {interface}"))),
        };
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

    fn contacts(&self, method: &str, parameters: &Variant) -> Result<Option<Variant>, Refused> {
        let reply = match method {
            "People" => Some((self.store.people()?,).to_variant()),
            "Save" => {
                let (entry, book, vcard): (String, String, String) = taken(method, parameters)?;
                let saved = self.store.save(&entry, &book, &vcard)?;
                self.told(CONTACTS, None);
                Some((saved,).to_variant())
            }
            "Remove" => {
                let (entry,): (String,) = taken(method, parameters)?;
                self.store.remove(&entry)?;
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

fn taken<T: glib::variant::FromVariant>(method: &str, parameters: &Variant) -> Result<T, Refused> {
    parameters
        .get::<T>()
        .ok_or_else(|| Refused::Asked(format!("{method} does not take {}", parameters.type_())))
}
