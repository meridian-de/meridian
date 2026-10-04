//! org.freedesktop.impl.portal.Secret: a secret of each sandboxed app's
//! own, which libsecret in the sandbox keeps the app's passwords under. It
//! is kept in the user's default keyring through the Secret Service, made
//! the first time the app asks, and written to the descriptor the app
//! passed.

use std::{cell::Cell, collections::HashMap, io::Write, os::fd::OwnedFd, rc::Rc};

use futures_channel::oneshot;
use futures_util::lock::Mutex;
use gio::{DBusCallFlags, DBusConnection, DBusMethodInvocation, prelude::*};
use glib::{
    Variant, VariantDict,
    variant::{Handle, ObjectPath},
};
use zeroize::Zeroizing;

use crate::{
    portal::{self, OBJECT_PATH, Registration, Response},
    request::Request,
};

const NAME: &str = "org.freedesktop.impl.portal.Secret";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Secret">
    <method name="RetrieveSecret">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="h" name="fd" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;
const VERSION: u32 = 1;

const SECRETS: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
/// The schema of the apps' secrets in the keyring.
pub const SCHEMA: &str = "org.freedesktop.impl.portal.Secret";
const SECRET_LEN: usize = 64;

pub struct Secret {
    _registration: Registration,
}

impl Secret {
    pub fn export(connection: &DBusConnection) -> Result<Self, glib::Error> {
        let turn = Rc::new(Mutex::new(()));
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .method_call(move |connection, _, _, _, method, parameters, invocation| {
                if method != "RetrieveSecret" {
                    invocation.return_gerror(portal::unknown_method(method));
                    return;
                }
                glib::spawn_future_local(retrieve(
                    connection,
                    parameters,
                    invocation,
                    Rc::clone(&turn),
                ));
            })
            .property(|_, _, _, _, _| VERSION.to_variant())
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
        })
    }
}

async fn retrieve(
    connection: DBusConnection,
    parameters: Variant,
    invocation: DBusMethodInvocation,
    turn: Rc<Mutex<()>>,
) {
    let arguments = portal::arguments::<(ObjectPath, String, Handle, VariantDict)>(
        "RetrieveSecret",
        &parameters,
    );
    let (handle, app_id, Handle(fd), _) = match arguments {
        Ok(arguments) => arguments,
        Err(error) => {
            invocation.return_gerror(error);
            return;
        }
    };
    let fd = invocation
        .message()
        .unix_fd_list()
        .ok_or_else(|| glib::Error::new(gio::DBusError::InvalidArgs, "no descriptor passed"))
        .and_then(|fds| fds.get(fd));
    let fd = match fd {
        Ok(fd) => fd,
        Err(error) => {
            invocation.return_gerror(error);
            return;
        }
    };
    let mut request = match Request::export(&connection, &handle) {
        Ok(request) => request,
        Err(error) => {
            invocation.return_gerror(error);
            return;
        }
    };
    let response = if app_id.is_empty() {
        tracing::warn!("a secret asked for without an app id");
        Response::Other
    } else {
        // One at a time: two first asks of an app would each make it a
        // secret, the second in place of the one the first handed out.
        let secret = async {
            let _turn = turn.lock().await;
            secret_for(&connection, &app_id).await
        };
        match request.unless_closed(secret).await {
            Some(Ok(secret)) => match hand_over(fd, &secret) {
                Ok(()) => Response::Success,
                Err(error) => {
                    tracing::warn!("the secret of {app_id} did not reach it: {error}");
                    Response::Other
                }
            },
            Some(Err(error)) => {
                tracing::warn!("no secret for {app_id}: {error}");
                if error.matches(gio::IOErrorEnum::Cancelled) {
                    Response::Cancelled
                } else {
                    Response::Other
                }
            }
            None => Response::Cancelled,
        }
    };
    invocation.return_value(Some(&portal::response(response, &VariantDict::new(None))));
}

fn hand_over(fd: OwnedFd, secret: &[u8]) -> std::io::Result<()> {
    std::fs::File::from(fd).write_all(secret)
}

async fn call(
    connection: &DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    arguments: Variant,
) -> Result<Variant, glib::Error> {
    connection
        .call_future(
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

async fn secret_for(
    connection: &DBusConnection,
    app_id: &str,
) -> Result<Zeroizing<Vec<u8>>, glib::Error> {
    let opened = call(
        connection,
        SERVICE_PATH,
        SERVICE,
        "OpenSession",
        ("plain", "".to_variant()).to_variant(),
    )
    .await?;
    let session = opened
        .child_value(1)
        .get::<ObjectPath>()
        .ok_or_else(|| failed("OpenSession answered without a session"))?;
    let secret = kept_or_made(connection, session.as_str(), app_id).await;
    let _ = call(
        connection,
        session.as_str(),
        "org.freedesktop.Secret.Session",
        "Close",
        ().to_variant(),
    )
    .await;
    secret
}

async fn kept_or_made(
    connection: &DBusConnection,
    session: &str,
    app_id: &str,
) -> Result<Zeroizing<Vec<u8>>, glib::Error> {
    let collection = default_collection(connection).await?;
    let unlocked = call(
        connection,
        SERVICE_PATH,
        SERVICE,
        "Unlock",
        (vec![object(&collection)],).to_variant(),
    )
    .await?;
    if let Some(prompt) = unlocked.child_value(1).get::<ObjectPath>()
        && prompt.as_str() != "/"
    {
        prompted(connection, prompt.as_str()).await?;
    }
    let attributes = HashMap::from([("xdg:schema", SCHEMA), ("app_id", app_id)]);
    let found = call(
        connection,
        &collection,
        COLLECTION,
        "SearchItems",
        (attributes.clone(),).to_variant(),
    )
    .await?;
    let found = found
        .child_value(0)
        .get::<Vec<ObjectPath>>()
        .unwrap_or_default();
    if let Some(item) = found.first() {
        let secrets = call(
            connection,
            SERVICE_PATH,
            SERVICE,
            "GetSecrets",
            (vec![item.clone()], object(session)).to_variant(),
        )
        .await?;
        let secret = secrets
            .child_value(0)
            .iter()
            .find(|entry| entry.child_value(0).str() == Some(item.as_str()))
            .map(|entry| entry.child_value(1))
            .ok_or_else(|| failed("GetSecrets answered without the secret"))?;
        let value = secret.try_child_value(2);
        let value = value
            .as_ref()
            .and_then(|value| value.fixed_array::<u8>().ok())
            .ok_or_else(|| failed("the secret is not (oayays)"))?;
        return Ok(Zeroizing::new(value.to_vec()));
    }
    let mut secret = Zeroizing::new(vec![0; SECRET_LEN]);
    getrandom::fill(&mut secret).map_err(|error| failed(&error.to_string()))?;
    let properties = HashMap::from([
        (
            format!("{ITEM}.Label"),
            meridian_i18n::gettext_f("Secret of {app}", &[("app", app_id)]).to_variant(),
        ),
        (format!("{ITEM}.Attributes"), attributes.to_variant()),
    ]);
    let encoded = Variant::tuple_from_iter([
        object(session).to_variant(),
        Variant::array_from_fixed_array::<u8>(&[]),
        Variant::array_from_fixed_array(&secret[..]),
        "application/octet-stream".to_variant(),
    ]);
    let arguments = Variant::tuple_from_iter([properties.to_variant(), encoded, true.to_variant()]);
    call(connection, &collection, COLLECTION, "CreateItem", arguments).await?;
    Ok(secret)
}

async fn default_collection(connection: &DBusConnection) -> Result<String, glib::Error> {
    let alias = call(
        connection,
        SERVICE_PATH,
        SERVICE,
        "ReadAlias",
        ("default",).to_variant(),
    )
    .await?;
    if let Some(collection) = alias.child_value(0).get::<ObjectPath>()
        && collection.as_str() != "/"
    {
        return Ok(collection.as_str().to_owned());
    }
    let label = HashMap::from([(
        "org.freedesktop.Secret.Collection.Label",
        meridian_i18n::gettext("Login").to_variant(),
    )]);
    let created = call(
        connection,
        SERVICE_PATH,
        SERVICE,
        "CreateCollection",
        (label, "default").to_variant(),
    )
    .await?;
    let made = created.child_value(0).get::<ObjectPath>();
    match made {
        Some(collection) if collection.as_str() != "/" => Ok(collection.as_str().to_owned()),
        _ => {
            let prompt = created
                .child_value(1)
                .get::<ObjectPath>()
                .ok_or_else(|| failed("CreateCollection answered without a prompt"))?;
            prompted(connection, prompt.as_str())
                .await?
                .get::<ObjectPath>()
                .map(|collection| collection.as_str().to_owned())
                .filter(|collection| collection != "/")
                .ok_or_else(|| failed("no default keyring was made"))
        }
    }
}

async fn prompted(connection: &DBusConnection, path: &str) -> Result<Variant, glib::Error> {
    let (done, completed) = oneshot::channel();
    let done = Cell::new(Some(done));
    let subscription = connection.subscribe_to_signal(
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
    call(connection, path, PROMPT, "Prompt", ("",).to_variant()).await?;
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

fn failed(message: &str) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::Failed, message)
}
