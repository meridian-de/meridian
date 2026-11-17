//! Account passwords in the session's keyring, through the Secret Service
//! API: one item an account, found by its id. The secrets travel unsealed
//! ("plain"), as the session bus only carries them between the user's own
//! processes.

use std::collections::HashMap;

use futures_util::StreamExt;
use meridian_loop::Task;
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection,
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type, Value},
};

use crate::client;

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
    Bus(#[from] zbus::Error),
    #[error("the keyring is locked")]
    Locked,
    #[error("the keyring has no default collection to keep passwords in")]
    NoCollection,
    #[error("the keyring was not unlocked")]
    Dismissed,
}

pub struct Keyring {
    bus: Connection,
}

type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

impl Keyring {
    pub fn on(bus: &Connection) -> Self {
        Self { bus: bus.clone() }
    }

    async fn ask<R: DeserializeOwned + Type>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &(impl Serialize + DynamicType),
    ) -> Result<R, Error> {
        Ok(client::ask(&self.bus, (SERVICE, path, interface), method, body).await?)
    }

    async fn in_session<T>(
        &self,
        with: impl AsyncFnOnce(&OwnedObjectPath) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let (_, session): (OwnedValue, OwnedObjectPath) = self
            .ask(PATH, SECRETS, "OpenSession", &("plain", Value::from("")))
            .await?;
        let done = with(&session).await;
        if let Err(error) = self
            .ask::<()>(session.as_str(), SESSION, "Close", &())
            .await
        {
            tracing::debug!("a keyring session did not close: {error}");
        }
        done
    }

    fn attributes(account: &str) -> HashMap<&str, &str> {
        HashMap::from([("xdg:schema", SCHEMA), ("account", account)])
    }

    /// Keeps `password` as the account `account`'s, labeled `label`,
    /// asking for the keyring to be unlocked if it has to be.
    pub async fn keep(&self, account: &str, label: &str, password: &str) -> Result<(), Error> {
        let (collection,): (OwnedObjectPath,) =
            self.ask(PATH, SECRETS, "ReadAlias", &("default",)).await?;
        if collection.as_str() == NONE {
            return Err(Error::NoCollection);
        }
        self.in_session(async |session| {
            let (label_key, attributes_key) =
                (format!("{ITEM}.Label"), format!("{ITEM}.Attributes"));
            let properties: HashMap<&str, Value<'_>> = HashMap::from([
                (label_key.as_str(), Value::from(label)),
                (
                    attributes_key.as_str(),
                    Value::from(Self::attributes(account)),
                ),
            ]);
            let secret: Secret = (
                session.clone(),
                Vec::new(),
                password.as_bytes().to_vec(),
                "text/plain".to_owned(),
            );
            let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = self
                .ask(
                    collection.as_str(),
                    COLLECTION,
                    "CreateItem",
                    &(properties, secret, true),
                )
                .await?;
            self.prompted(&prompt).await
        })
        .await
    }

    /// The password of `account`, none when the keyring has none for it;
    /// never asks for the keyring to be unlocked.
    pub async fn password(&self, account: &str) -> Result<Option<String>, Error> {
        let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = self
            .ask(PATH, SECRETS, "SearchItems", &(Self::attributes(account),))
            .await?;
        let Some(item) = unlocked.into_iter().next() else {
            return if locked.is_empty() {
                Ok(None)
            } else {
                Err(Error::Locked)
            };
        };
        self.in_session(async |session| {
            let (secrets,): (HashMap<OwnedObjectPath, Secret>,) = self
                .ask(
                    PATH,
                    SECRETS,
                    "GetSecrets",
                    &(vec![item.clone()], session.clone()),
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
        let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = self
            .ask(PATH, SECRETS, "SearchItems", &(Self::attributes(account),))
            .await?;
        for item in unlocked.iter().chain(&locked) {
            let (prompt,): (OwnedObjectPath,) =
                self.ask(item.as_str(), ITEM, "Delete", &()).await?;
            self.prompted(&prompt).await?;
        }
        Ok(())
    }

    async fn prompted(&self, prompt: &OwnedObjectPath) -> Result<(), Error> {
        if prompt.as_str() == NONE {
            return Ok(());
        }
        let completed = meridian_loop::bus::signals(
            &self.bus,
            (Some(SERVICE), prompt.as_str(), PROMPT),
            Some("Completed"),
        )
        .await?;
        let mut completed = std::pin::pin!(completed);
        self.ask::<()>(prompt.as_str(), PROMPT, "Prompt", &("",))
            .await?;
        let answer = completed.next().await;
        match answer.and_then(|signal| meridian_loop::bus::body::<(bool, OwnedValue)>(&signal)) {
            Some((false, _)) => Ok(()),
            _ => Err(Error::Dismissed),
        }
    }

    /// Tells `changed` each time a collection of the keyring changes, as it
    /// does when it is unlocked, for as long as the task is kept.
    pub fn follow(&self, changed: impl Fn() + 'static) -> Task {
        let bus = self.bus.clone();
        Task::start(async move {
            let told = meridian_loop::bus::signals(
                &bus,
                (Some(SERVICE), PATH, SECRETS),
                Some("CollectionChanged"),
            )
            .await;
            match told {
                Ok(told) => {
                    let mut told = std::pin::pin!(told);
                    while told.next().await.is_some() {
                        changed();
                    }
                }
                Err(error) => tracing::warn!("the keyring's unlocks are not followed: {error}"),
            }
        })
    }
}
