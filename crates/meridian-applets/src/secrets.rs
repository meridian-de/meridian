//! The secret settings of program applets, kept in the user's default
//! keyring through the Secret Service, one item for each setting of each
//! instance. Only the program the instance runs is handed them.

use std::collections::HashMap;

use futures_util::StreamExt;
use meridian_loop::bus;
use zbus::{
    Connection,
    zvariant::{DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Value},
};
use zeroize::Zeroizing;

const SECRETS: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
const SESSION: &str = "org.freedesktop.Secret.Session";
/// The schema the applets' secrets are kept under in the keyring.
pub const SCHEMA: &str = "org.meridian.Applet";
const INSTANCE: &str = "instance";
const KEY: &str = "key";

type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

/// Why the keyring did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Bus(#[from] zbus::Error),
    #[error("no default keyring was made")]
    NoKeyring,
    #[error("prompt canceled")]
    Dismissed,
    #[error("the prompt never completed")]
    Unanswered,
}

/// The secrets kept for `instance`, by the key of their setting; none
/// while there is no keyring to keep them in.
///
/// # Errors
/// When the Secret Service cannot be reached, or the keyring is locked and
/// the user does not unlock it.
pub async fn read(instance: &str) -> Result<HashMap<String, Zeroizing<String>>, Error> {
    let bus = bus::session().await?;
    let Some(collection) = default_collection(&bus, false).await? else {
        return Ok(HashMap::new());
    };
    unlock(&bus, &collection).await?;
    let items = search(&bus, &collection, &[(INSTANCE, instance)]).await?;
    if items.is_empty() {
        return Ok(HashMap::new());
    }
    let session = open_session(&bus).await?;
    let read = secrets_of(&bus, &session, &items).await;
    close_session(&bus, &session).await;
    let mut kept = HashMap::new();
    for (item, secret) in read? {
        if let Some(key) = attributes(&bus, &item).await?.remove(KEY) {
            kept.insert(key, secret);
        }
    }
    Ok(kept)
}

/// Keeps `secret` as the setting `key` of `instance`, in place of what was
/// kept for it, under `label` in the keyring; a keyring is made when there
/// is none.
///
/// # Errors
/// When the Secret Service cannot be reached, or the user does not unlock
/// or make the keyring.
pub async fn store(instance: &str, key: &str, label: &str, secret: &str) -> Result<(), Error> {
    let bus = bus::session().await?;
    let collection = default_collection(&bus, true)
        .await?
        .ok_or(Error::NoKeyring)?;
    unlock(&bus, &collection).await?;
    let session = open_session(&bus).await?;
    let attributes = HashMap::from([(KEY, key), (INSTANCE, instance), ("xdg:schema", SCHEMA)]);
    let properties = HashMap::from([
        (format!("{ITEM}.Label"), Value::from(label)),
        (format!("{ITEM}.Attributes"), Value::from(attributes)),
    ]);
    let encoded = (
        object(&session),
        &[] as &[u8],
        secret.as_bytes(),
        "text/plain; charset=utf8",
    );
    let created = call::<(OwnedObjectPath, OwnedObjectPath)>(
        &bus,
        &collection,
        COLLECTION,
        "CreateItem",
        &(properties, encoded, true),
    )
    .await;
    close_session(&bus, &session).await;
    let (_, prompt) = created?;
    if prompt.as_str() != "/" {
        prompted(&bus, prompt.as_str()).await?;
    }
    Ok(())
}

/// Deletes what is kept for `instance`: the setting `key`'s secret, or with
/// none, all of them.
///
/// # Errors
/// When the Secret Service cannot be reached, or the keyring is locked and
/// the user does not unlock it.
pub async fn delete(instance: &str, key: Option<&str>) -> Result<(), Error> {
    let bus = bus::session().await?;
    let Some(collection) = default_collection(&bus, false).await? else {
        return Ok(());
    };
    let mut wanted = vec![(INSTANCE, instance)];
    wanted.extend(key.map(|key| (KEY, key)));
    let items = search(&bus, &collection, &wanted).await?;
    if items.is_empty() {
        return Ok(());
    }
    unlock(&bus, &collection).await?;
    for item in items {
        let prompt: OwnedObjectPath = call(&bus, item.as_str(), ITEM, "Delete", &()).await?;
        if prompt.as_str() != "/" {
            prompted(&bus, prompt.as_str()).await?;
        }
    }
    Ok(())
}

async fn call<R>(
    bus: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    arguments: &(impl serde::Serialize + DynamicType),
) -> zbus::Result<R>
where
    R: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    bus.call_method(Some(SECRETS), path, Some(interface), method, arguments)
        .await?
        .body()
        .deserialize()
}

fn object(path: &str) -> ObjectPath<'_> {
    ObjectPath::try_from(path).unwrap_or_else(|_| ObjectPath::from_static_str_unchecked("/"))
}

async fn open_session(bus: &Connection) -> zbus::Result<String> {
    let (_, session): (OwnedValue, OwnedObjectPath) = call(
        bus,
        SERVICE_PATH,
        SERVICE,
        "OpenSession",
        &("plain", Value::from("")),
    )
    .await?;
    Ok(session.as_str().to_owned())
}

async fn close_session(bus: &Connection, session: &str) {
    if let Err(error) = call::<()>(bus, session, SESSION, "Close", &()).await {
        tracing::debug!("the secret session stays open: {error}");
    }
}

async fn default_collection(bus: &Connection, make: bool) -> Result<Option<String>, Error> {
    let alias: OwnedObjectPath =
        call(bus, SERVICE_PATH, SERVICE, "ReadAlias", &("default",)).await?;
    if alias.as_str() != "/" {
        return Ok(Some(alias.as_str().to_owned()));
    }
    if !make {
        return Ok(None);
    }
    let label = HashMap::from([(
        "org.freedesktop.Secret.Collection.Label",
        Value::from(meridian_locale::tr!("login")),
    )]);
    let (collection, prompt): (OwnedObjectPath, OwnedObjectPath) = call(
        bus,
        SERVICE_PATH,
        SERVICE,
        "CreateCollection",
        &(label, "default"),
    )
    .await?;
    if collection.as_str() != "/" {
        return Ok(Some(collection.as_str().to_owned()));
    }
    Ok(
        OwnedObjectPath::try_from(prompted(bus, prompt.as_str()).await?)
            .ok()
            .map(|collection| collection.as_str().to_owned())
            .filter(|collection| collection != "/"),
    )
}

async fn unlock(bus: &Connection, collection: &str) -> Result<(), Error> {
    let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = call(
        bus,
        SERVICE_PATH,
        SERVICE,
        "Unlock",
        &(vec![object(collection)],),
    )
    .await?;
    if prompt.as_str() != "/" {
        prompted(bus, prompt.as_str()).await?;
    }
    Ok(())
}

async fn search(
    bus: &Connection,
    collection: &str,
    wanted: &[(&str, &str)],
) -> zbus::Result<Vec<OwnedObjectPath>> {
    let mut attributes: HashMap<&str, &str> = wanted.iter().copied().collect();
    attributes.insert("xdg:schema", SCHEMA);
    call(bus, collection, COLLECTION, "SearchItems", &(attributes,)).await
}

async fn secrets_of(
    bus: &Connection,
    session: &str,
    items: &[OwnedObjectPath],
) -> zbus::Result<Vec<(OwnedObjectPath, Zeroizing<String>)>> {
    let secrets: HashMap<OwnedObjectPath, Secret> = call(
        bus,
        SERVICE_PATH,
        SERVICE,
        "GetSecrets",
        &(items, object(session)),
    )
    .await?;
    let mut read = Vec::new();
    for (item, (_, _, value, _)) in secrets {
        let value = Zeroizing::new(value);
        if let Ok(text) = std::str::from_utf8(&value) {
            read.push((item, Zeroizing::new(text.to_owned())));
        } else {
            tracing::warn!("the secret at {} is not text", item.as_str());
        }
    }
    Ok(read)
}

async fn attributes(
    bus: &Connection,
    item: &OwnedObjectPath,
) -> zbus::Result<HashMap<String, String>> {
    let read: OwnedValue = call(
        bus,
        item.as_str(),
        bus::PROPERTIES,
        "Get",
        &(ITEM, "Attributes"),
    )
    .await?;
    Ok(HashMap::try_from(read).unwrap_or_default())
}

async fn prompted(bus: &Connection, path: &str) -> Result<OwnedValue, Error> {
    // Only the Secret Service itself says a prompt is done, which it can
    // say before it answers; what else it says meanwhile is let go.
    let mut said = Box::pin(bus::signals_of(bus, SECRETS).await?);
    let mut done = None;
    let prompt = call::<()>(bus, path, PROMPT, "Prompt", &("",));
    bus::draining(prompt, &mut said, |signal| {
        done = done.take().or_else(|| completion(&signal, path));
    })
    .await?;
    if let Some(done) = done {
        return done;
    }
    while let Some(signal) = said.next().await {
        if let Some(done) = completion(&signal, path) {
            return done;
        }
    }
    Err(Error::Unanswered)
}

fn completion(signal: &zbus::Message, path: &str) -> Option<Result<OwnedValue, Error>> {
    let header = signal.header();
    let completed = header.path().is_some_and(|at| at.as_str() == path)
        && header
            .interface()
            .is_some_and(|name| name.as_str() == PROMPT)
        && header
            .member()
            .is_some_and(|name| name.as_str() == "Completed");
    completed.then(|| match bus::body::<(bool, OwnedValue)>(signal) {
        Some((false, result)) => Ok(result),
        Some((true, _)) => Err(Error::Dismissed),
        None => Err(Error::Unanswered),
    })
}
