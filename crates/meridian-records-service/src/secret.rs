//! Account passwords in the session's keyring, through the Secret Service
//! API: one item an account, found by its id. The secrets travel unsealed
//! ("plain"), as the session bus only carries them between the user's own
//! processes.

use glib::{Variant, VariantDict, prelude::*, variant::ObjectPath};

const SERVICE: &str = "org.freedesktop.secrets";
const PATH: &str = "/org/freedesktop/secrets";
const SECRETS: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const SESSION: &str = "org.freedesktop.Secret.Session";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
const SCHEMA: &str = "org.meridian.Records.Account";
const NONE: &str = "/";

/// Why a password could not be kept or read.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the keyring did not answer: {0}")]
    Bus(#[from] glib::Error),
    #[error("the keyring is locked")]
    Locked,
    #[error("the keyring has no default collection to keep passwords in")]
    NoCollection,
    #[error("the keyring was not unlocked")]
    Dismissed,
    #[error("the keyring answered {method} with {got}")]
    Reply { method: &'static str, got: String },
}

pub struct Keyring {
    bus: gio::DBusConnection,
}

/// Unlocks told while it is kept.
pub struct Unlocks(
    #[expect(dead_code, reason = "unsubscribes as it drops")] gio::SignalSubscription,
);

impl Keyring {
    pub fn on(bus: &gio::DBusConnection) -> Self {
        Self { bus: bus.clone() }
    }

    async fn call(
        &self,
        path: &str,
        interface: &str,
        method: &'static str,
        parameters: Option<Variant>,
    ) -> Result<Variant, Error> {
        Ok(self
            .bus
            .call_future(
                Some(SERVICE),
                path,
                interface,
                method,
                parameters.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await?)
    }

    async fn ask<T: glib::variant::FromVariant>(
        &self,
        path: &str,
        interface: &str,
        method: &'static str,
        parameters: Option<Variant>,
    ) -> Result<T, Error> {
        let reply = self.call(path, interface, method, parameters).await?;
        reply.get::<T>().ok_or_else(|| Error::Reply {
            method,
            got: reply.type_().to_string(),
        })
    }

    async fn in_session<T>(
        &self,
        with: impl AsyncFnOnce(&ObjectPath) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let (_, session): (Variant, ObjectPath) = self
            .ask(
                PATH,
                SECRETS,
                "OpenSession",
                Some(("plain", Variant::from_variant(&"".to_variant())).to_variant()),
            )
            .await?;
        let done = with(&session).await;
        if let Err(error) = self.call(session.as_str(), SESSION, "Close", None).await {
            tracing::debug!("a keyring session did not close: {error}");
        }
        done
    }

    fn attributes(account: &str) -> std::collections::HashMap<&str, &str> {
        std::collections::HashMap::from([("xdg:schema", SCHEMA), ("account", account)])
    }

    /// Keeps `password` as the account `account`'s, labeled `label`,
    /// asking for the keyring to be unlocked if it has to be.
    pub async fn keep(&self, account: &str, label: &str, password: &str) -> Result<(), Error> {
        let (collection,): (ObjectPath,) = self
            .ask(PATH, SECRETS, "ReadAlias", Some(("default",).to_variant()))
            .await?;
        if collection.as_str() == NONE {
            return Err(Error::NoCollection);
        }
        self.in_session(async |session| {
            let properties = VariantDict::new(None);
            properties.insert(&format!("{ITEM}.Label"), label);
            properties.insert_value(
                &format!("{ITEM}.Attributes"),
                &Self::attributes(account).to_variant(),
            );
            let secret = (
                session.clone(),
                Vec::<u8>::new(),
                password.as_bytes().to_vec(),
                "text/plain",
            );
            let (_, prompt): (ObjectPath, ObjectPath) = self
                .ask(
                    collection.as_str(),
                    COLLECTION,
                    "CreateItem",
                    Some(Variant::tuple_from_iter([
                        properties.end(),
                        secret.to_variant(),
                        true.to_variant(),
                    ])),
                )
                .await?;
            self.prompted(&prompt).await
        })
        .await
    }

    /// The password of `account`, none when the keyring has none for it;
    /// never asks for the keyring to be unlocked.
    pub async fn password(&self, account: &str) -> Result<Option<String>, Error> {
        let (unlocked, locked): (Vec<ObjectPath>, Vec<ObjectPath>) = self
            .ask(
                PATH,
                SECRETS,
                "SearchItems",
                Some((Self::attributes(account),).to_variant()),
            )
            .await?;
        let Some(item) = unlocked.into_iter().next() else {
            return if locked.is_empty() {
                Ok(None)
            } else {
                Err(Error::Locked)
            };
        };
        self.in_session(async |session| {
            type Secret = (ObjectPath, Vec<u8>, Vec<u8>, String);
            let (secrets,): (std::collections::HashMap<ObjectPath, Secret>,) = self
                .ask(
                    PATH,
                    SECRETS,
                    "GetSecrets",
                    Some((vec![item.clone()], session.clone()).to_variant()),
                )
                .await?;
            Ok(secrets
                .into_values()
                .next()
                .map(|(_, _, value, _)| String::from_utf8_lossy(&value).into_owned()))
        })
        .await
    }

    /// Takes the password of `account` out of the keyring.
    pub async fn forget(&self, account: &str) -> Result<(), Error> {
        let (unlocked, locked): (Vec<ObjectPath>, Vec<ObjectPath>) = self
            .ask(
                PATH,
                SECRETS,
                "SearchItems",
                Some((Self::attributes(account),).to_variant()),
            )
            .await?;
        for item in unlocked.iter().chain(&locked) {
            let (prompt,): (ObjectPath,) = self.ask(item.as_str(), ITEM, "Delete", None).await?;
            self.prompted(&prompt).await?;
        }
        Ok(())
    }

    async fn prompted(&self, prompt: &ObjectPath) -> Result<(), Error> {
        if prompt.as_str() == NONE {
            return Ok(());
        }
        let (told, answer) = async_channel::bounded(1);
        let _completed = self.bus.subscribe_to_signal(
            Some(SERVICE),
            Some(PROMPT),
            Some("Completed"),
            Some(prompt.as_str()),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let dismissed = signal
                    .parameters
                    .get::<(bool, Variant)>()
                    .is_none_or(|(dismissed, _)| dismissed);
                let _ = told.try_send(dismissed);
            },
        );
        self.call(prompt.as_str(), PROMPT, "Prompt", Some(("",).to_variant()))
            .await?;
        match answer.recv().await {
            Ok(false) => Ok(()),
            _ => Err(Error::Dismissed),
        }
    }

    /// Tells `changed` each time a collection of the keyring changes, as it
    /// does when it is unlocked.
    pub fn follow(&self, changed: impl Fn() + 'static) -> Unlocks {
        Unlocks(self.bus.subscribe_to_signal(
            Some(SERVICE),
            Some(SECRETS),
            Some("CollectionChanged"),
            Some(PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |_| changed(),
        ))
    }
}
