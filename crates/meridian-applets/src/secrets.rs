//! The secret settings of program applets, kept in the user's default
//! keyring through the Secret Service, one item for each setting of each
//! instance. Only the program the instance runs is handed them.

use std::{cell::Cell, collections::HashMap};

use futures_channel::oneshot;
use gio::{DBusCallFlags, DBusConnection, prelude::*};
use glib::{Variant, variant::ObjectPath};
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

/// The secrets kept for `instance`, by the key of their setting; none
/// while there is no keyring to keep them in.
///
/// # Errors
/// When the Secret Service cannot be reached, or the keyring is locked and
/// the user does not unlock it.
pub async fn read(instance: &str) -> Result<HashMap<String, Zeroizing<String>>, glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::Session).await?;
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
pub async fn store(
    instance: &str,
    key: &str,
    label: &str,
    secret: &str,
) -> Result<(), glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::Session).await?;
    let collection = default_collection(&bus, true)
        .await?
        .ok_or_else(|| failed("no default keyring was made"))?;
    unlock(&bus, &collection).await?;
    let session = open_session(&bus).await?;
    let attributes = HashMap::from([(KEY, key), (INSTANCE, instance), ("xdg:schema", SCHEMA)]);
    let properties = HashMap::from([
        (format!("{ITEM}.Label"), label.to_variant()),
        (format!("{ITEM}.Attributes"), attributes.to_variant()),
    ]);
    let encoded = Variant::tuple_from_iter([
        object(&session).to_variant(),
        Variant::array_from_fixed_array::<u8>(&[]),
        Variant::array_from_fixed_array(secret.as_bytes()),
        "text/plain; charset=utf8".to_variant(),
    ]);
    let arguments = Variant::tuple_from_iter([properties.to_variant(), encoded, true.to_variant()]);
    let created = call(&bus, &collection, COLLECTION, "CreateItem", arguments).await;
    close_session(&bus, &session).await;
    let created = created?;
    if let Some(prompt) = created.child_value(1).get::<ObjectPath>()
        && prompt.as_str() != "/"
    {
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
pub async fn delete(instance: &str, key: Option<&str>) -> Result<(), glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::Session).await?;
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
        let deleted = call(&bus, item.as_str(), ITEM, "Delete", ().to_variant()).await?;
        if let Some(prompt) = deleted.child_value(0).get::<ObjectPath>()
            && prompt.as_str() != "/"
        {
            prompted(&bus, prompt.as_str()).await?;
        }
    }
    Ok(())
}

async fn call(
    bus: &DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    arguments: Variant,
) -> Result<Variant, glib::Error> {
    bus.call_future(
        Some(SECRETS),
        path,
        interface,
        method,
        Some(&arguments),
        None,
        DBusCallFlags::NONE,
        -1,
    )
    .await
}

fn object(path: &str) -> ObjectPath {
    ObjectPath::try_from(path).unwrap_or_else(|_| ObjectPath::try_from("/").expect("/ is a path"))
}

fn failed(message: &str) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::Failed, message)
}

async fn open_session(bus: &DBusConnection) -> Result<String, glib::Error> {
    let opened = call(
        bus,
        SERVICE_PATH,
        SERVICE,
        "OpenSession",
        ("plain", "".to_variant()).to_variant(),
    )
    .await?;
    opened
        .child_value(1)
        .get::<ObjectPath>()
        .map(|session| session.as_str().to_owned())
        .ok_or_else(|| failed("OpenSession answered without a session"))
}

async fn close_session(bus: &DBusConnection, session: &str) {
    if let Err(error) = call(bus, session, SESSION, "Close", ().to_variant()).await {
        tracing::debug!("the secret session stays open: {error}");
    }
}

async fn default_collection(
    bus: &DBusConnection,
    make: bool,
) -> Result<Option<String>, glib::Error> {
    let alias = call(
        bus,
        SERVICE_PATH,
        SERVICE,
        "ReadAlias",
        ("default",).to_variant(),
    )
    .await?;
    if let Some(collection) = alias.child_value(0).get::<ObjectPath>()
        && collection.as_str() != "/"
    {
        return Ok(Some(collection.as_str().to_owned()));
    }
    if !make {
        return Ok(None);
    }
    let label = HashMap::from([(
        "org.freedesktop.Secret.Collection.Label",
        meridian_i18n::gettext("Login").to_variant(),
    )]);
    let created = call(
        bus,
        SERVICE_PATH,
        SERVICE,
        "CreateCollection",
        (label, "default").to_variant(),
    )
    .await?;
    if let Some(collection) = created.child_value(0).get::<ObjectPath>()
        && collection.as_str() != "/"
    {
        return Ok(Some(collection.as_str().to_owned()));
    }
    let prompt = created
        .child_value(1)
        .get::<ObjectPath>()
        .ok_or_else(|| failed("CreateCollection answered without a prompt"))?;
    Ok(prompted(bus, prompt.as_str())
        .await?
        .get::<ObjectPath>()
        .map(|collection| collection.as_str().to_owned())
        .filter(|collection| collection != "/"))
}

async fn unlock(bus: &DBusConnection, collection: &str) -> Result<(), glib::Error> {
    let unlocked = call(
        bus,
        SERVICE_PATH,
        SERVICE,
        "Unlock",
        (vec![object(collection)],).to_variant(),
    )
    .await?;
    if let Some(prompt) = unlocked.child_value(1).get::<ObjectPath>()
        && prompt.as_str() != "/"
    {
        prompted(bus, prompt.as_str()).await?;
    }
    Ok(())
}

async fn search(
    bus: &DBusConnection,
    collection: &str,
    wanted: &[(&str, &str)],
) -> Result<Vec<ObjectPath>, glib::Error> {
    let mut attributes: HashMap<&str, &str> = wanted.iter().copied().collect();
    attributes.insert("xdg:schema", SCHEMA);
    let found = call(
        bus,
        collection,
        COLLECTION,
        "SearchItems",
        (attributes,).to_variant(),
    )
    .await?;
    Ok(found
        .child_value(0)
        .get::<Vec<ObjectPath>>()
        .unwrap_or_default())
}

async fn secrets_of(
    bus: &DBusConnection,
    session: &str,
    items: &[ObjectPath],
) -> Result<Vec<(ObjectPath, Zeroizing<String>)>, glib::Error> {
    let secrets = call(
        bus,
        SERVICE_PATH,
        SERVICE,
        "GetSecrets",
        (items.to_vec(), object(session)).to_variant(),
    )
    .await?;
    let mut read = Vec::new();
    for entry in secrets.child_value(0).iter() {
        let Some(item) = entry.child_value(0).get::<ObjectPath>() else {
            continue;
        };
        let secret = entry.child_value(1);
        let value = secret.try_child_value(2);
        let Some(bytes) = value
            .as_ref()
            .and_then(|value| value.fixed_array::<u8>().ok())
        else {
            continue;
        };
        if let Ok(text) = std::str::from_utf8(bytes) {
            read.push((item, Zeroizing::new(text.to_owned())));
        } else {
            tracing::warn!("the secret at {} is not text", item.as_str());
        }
    }
    Ok(read)
}

async fn attributes(
    bus: &DBusConnection,
    item: &ObjectPath,
) -> Result<HashMap<String, String>, glib::Error> {
    let read = call(
        bus,
        item.as_str(),
        "org.freedesktop.DBus.Properties",
        "Get",
        (ITEM, "Attributes").to_variant(),
    )
    .await?;
    Ok(read
        .child_value(0)
        .as_variant()
        .and_then(|attributes| attributes.get::<HashMap<String, String>>())
        .unwrap_or_default())
}

async fn prompted(bus: &DBusConnection, path: &str) -> Result<Variant, glib::Error> {
    let (done, completed) = oneshot::channel();
    let done = Cell::new(Some(done));
    let subscription = bus.subscribe_to_signal(
        Some(SECRETS),
        Some(PROMPT),
        Some("Completed"),
        Some(path),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let Some(done) = done.take() {
                let _ = done.send(signal.parameters.get::<(bool, Variant)>());
            }
        },
    );
    call(bus, path, PROMPT, "Prompt", ("",).to_variant()).await?;
    let completed = completed.await.ok().flatten();
    drop(subscription);
    match completed {
        Some((false, result)) => Ok(result),
        Some((true, _)) => Err(glib::Error::new(
            gio::IOErrorEnum::Cancelled,
            "the user gave up",
        )),
        None => Err(failed("the prompt never completed")),
    }
}
