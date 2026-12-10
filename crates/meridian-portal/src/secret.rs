//! org.freedesktop.impl.portal.Secret: a secret of each sandboxed app's
//! own, which libsecret in the sandbox keeps the app's passwords under. It
//! is kept in the user's default keyring through the Secret Service, made
//! the first time the app asks, and written to the descriptor the app
//! passed.

use std::{cell::RefCell, collections::HashMap, io::Write, os::fd::OwnedFd, rc::Rc};

use futures_util::{StreamExt, lock::Mutex};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection,
    zvariant::{self, DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Type, Value},
};
use zeroize::Zeroizing;

use crate::{
    portal::{self, Bus, Call, OBJECT_PATH, Properties, Refusal, Registration, Response, Return},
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
const SESSION: &str = "org.freedesktop.Secret.Session";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
/// The schema of the apps' secrets in the keyring.
pub const SCHEMA: &str = "org.freedesktop.impl.portal.Secret";
const SECRET_LEN: usize = 64;

type Encoded = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

#[derive(Debug, thiserror::Error)]
enum SecretError {
    #[error(transparent)]
    Bus(#[from] zbus::Error),
    #[error("prompt canceled")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

pub struct Secret {
    _registration: Registration,
}

impl Secret {
    pub fn export(bus: &Bus) -> Result<Self, Refusal> {
        let turn = Rc::new(Mutex::new(()));
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            portal::version(VERSION),
            move |call| {
                let method = call.member();
                if method != "RetrieveSecret" {
                    call.reply(Err(portal::unknown_method(&method)));
                    return;
                }
                meridian_loop::spawn(retrieve(call, Rc::clone(&turn)));
            },
        )?;
        Ok(Self {
            _registration: registration,
        })
    }
}

async fn retrieve(call: Call, turn: Rc<Mutex<()>>) {
    let answer = match call.args::<(OwnedObjectPath, String, zvariant::OwnedFd, Properties)>() {
        Ok((handle, app_id, fd, _)) => {
            answer(call.bus(), handle.as_str(), &app_id, fd.into(), &turn).await
        }
        Err(refused) => Err(refused),
    };
    call.reply(answer);
}

#[derive(Default)]
struct Active {
    session: Option<String>,
    prompt: Option<String>,
}

async fn answer(
    bus: &Bus,
    handle: &str,
    app_id: &str,
    fd: OwnedFd,
    turn: &Mutex<()>,
) -> Result<Return, Refusal> {
    let mut request = Request::export(bus, handle)?;
    let response = if app_id.is_empty() {
        tracing::warn!("a secret asked for without an app id");
        Response::Other
    } else {
        retrieve_secret(bus.connection(), &mut request, app_id, fd, turn).await
    };
    Ok(portal::response(response, portal::Results::new()))
}

async fn retrieve_secret(
    connection: &Connection,
    request: &mut Request,
    app_id: &str,
    fd: OwnedFd,
    turn: &Mutex<()>,
) -> Response {
    // One at a time: two first asks of an app would each make it a
    // secret, the second in place of the one the first handed out.
    let Some(_turn) = request.unless_closed(turn.lock()).await else {
        return Response::Cancelled;
    };
    let active = RefCell::new(Active::default());
    let outcome = request
        .unless_closed(secret_for(connection, app_id, &active))
        .await;
    cleanup(connection, &active).await;
    match outcome {
        Some(Ok(secret)) => match hand_over(fd, &secret) {
            Ok(()) => Response::Success,
            Err(error) => {
                tracing::warn!("the secret of {app_id} did not reach it: {error}");
                Response::Other
            }
        },
        Some(Err(error)) => {
            tracing::warn!("no secret for {app_id}: {error}");
            if matches!(error, SecretError::Cancelled) {
                Response::Cancelled
            } else {
                Response::Other
            }
        }
        None => Response::Cancelled,
    }
}

async fn cleanup(connection: &Connection, active: &RefCell<Active>) {
    let (prompt, session) = {
        let mut active = active.borrow_mut();
        (active.prompt.take(), active.session.take())
    };
    if let Some(prompt) = prompt {
        let _ = call::<()>(connection, &prompt, PROMPT, "Dismiss", &()).await;
    }
    if let Some(session) = session {
        let _ = call::<()>(connection, &session, SESSION, "Close", &()).await;
    }
}

fn hand_over(fd: OwnedFd, secret: &[u8]) -> std::io::Result<()> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK)?;
    std::fs::File::from(fd).write_all(secret)
}

async fn call<R: DeserializeOwned + Type>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> Result<R, SecretError> {
    let reply = connection
        .call_method(Some(SECRETS), path, Some(interface), method, body)
        .await?;
    Ok(reply.body().deserialize()?)
}

fn object(path: &str) -> ObjectPath<'_> {
    ObjectPath::try_from(path).unwrap_or_else(|_| ObjectPath::from_static_str_unchecked("/"))
}

async fn secret_for(
    connection: &Connection,
    app_id: &str,
    active: &RefCell<Active>,
) -> Result<Zeroizing<Vec<u8>>, SecretError> {
    let (_, session): (OwnedValue, OwnedObjectPath) = call(
        connection,
        SERVICE_PATH,
        SERVICE,
        "OpenSession",
        &("plain", Value::from("")),
    )
    .await?;
    active.borrow_mut().session = Some(session.as_str().to_owned());
    kept_or_made(connection, session.as_str(), app_id, active).await
}

async fn kept_or_made(
    connection: &Connection,
    session: &str,
    app_id: &str,
    active: &RefCell<Active>,
) -> Result<Zeroizing<Vec<u8>>, SecretError> {
    let collection = default_collection(connection, active).await?;
    let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = call(
        connection,
        SERVICE_PATH,
        SERVICE,
        "Unlock",
        &(vec![object(&collection)],),
    )
    .await?;
    if prompt.as_str() != "/" {
        prompted(connection, prompt.as_str(), active).await?;
    }
    let attributes = HashMap::from([("xdg:schema", SCHEMA), ("app_id", app_id)]);
    let found: Vec<OwnedObjectPath> = call(
        connection,
        &collection,
        COLLECTION,
        "SearchItems",
        &(&attributes,),
    )
    .await?;
    if let Some(item) = found.first() {
        let secrets: HashMap<OwnedObjectPath, Encoded> = call(
            connection,
            SERVICE_PATH,
            SERVICE,
            "GetSecrets",
            &(vec![item.as_ref()], object(session)),
        )
        .await?;
        let (_, _, value, _) = secrets
            .into_iter()
            .find(|(path, _)| path == item)
            .map(|(_, secret)| secret)
            .ok_or_else(|| failed("GetSecrets answered without the secret"))?;
        return Ok(Zeroizing::new(value));
    }
    let mut secret = Zeroizing::new(vec![0; SECRET_LEN]);
    getrandom::fill(&mut secret).map_err(|error| failed(&error.to_string()))?;
    let properties = HashMap::from([
        (
            format!("{ITEM}.Label"),
            Value::from(meridian_locale::tr!("secret-of-app", app = app_id)),
        ),
        (format!("{ITEM}.Attributes"), Value::from(attributes)),
    ]);
    let encoded = (
        object(session),
        Vec::<u8>::new(),
        &secret[..],
        "application/octet-stream",
    );
    let (_, prompt) = call::<(OwnedObjectPath, OwnedObjectPath)>(
        connection,
        &collection,
        COLLECTION,
        "CreateItem",
        &(properties, encoded, true),
    )
    .await?;
    if prompt.as_str() != "/" {
        prompted(connection, prompt.as_str(), active).await?;
    }
    Ok(secret)
}

async fn default_collection(
    connection: &Connection,
    active: &RefCell<Active>,
) -> Result<String, SecretError> {
    let alias: OwnedObjectPath = call(
        connection,
        SERVICE_PATH,
        SERVICE,
        "ReadAlias",
        &("default",),
    )
    .await?;
    if alias.as_str() != "/" {
        return Ok(alias.as_str().to_owned());
    }
    let label = HashMap::from([(
        "org.freedesktop.Secret.Collection.Label",
        Value::from(meridian_locale::tr!("login")),
    )]);
    let (made, prompt): (OwnedObjectPath, OwnedObjectPath) = call(
        connection,
        SERVICE_PATH,
        SERVICE,
        "CreateCollection",
        &(label, "default"),
    )
    .await?;
    if made.as_str() != "/" {
        return Ok(made.as_str().to_owned());
    }
    OwnedObjectPath::try_from(prompted(connection, prompt.as_str(), active).await?)
        .ok()
        .map(|collection| collection.as_str().to_owned())
        .filter(|collection| collection != "/")
        .ok_or_else(|| failed("no default keyring was made"))
}

async fn prompted(
    connection: &Connection,
    path: &str,
    active: &RefCell<Active>,
) -> Result<OwnedValue, SecretError> {
    active.borrow_mut().prompt = Some(path.to_owned());
    let completed =
        meridian_loop::bus::signals(connection, (Some(SECRETS), path, PROMPT), Some("Completed"))
            .await?;
    call::<()>(connection, path, PROMPT, "Prompt", &("",)).await?;
    let completed = std::pin::pin!(completed)
        .next()
        .await
        .and_then(|signal| meridian_loop::bus::body::<(bool, OwnedValue)>(&signal));
    if completed.is_some() {
        active.borrow_mut().prompt = None;
    }
    match completed {
        Some((false, result)) => Ok(result),
        Some((true, _)) => Err(SecretError::Cancelled),
        None => Err(failed("the prompt never completed")),
    }
}

fn failed(message: &str) -> SecretError {
    SecretError::Failed(message.to_owned())
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

    use super::*;

    #[test]
    fn a_secret_is_not_waited_on_by_a_pipe_never_read() {
        let (read, write) = rustix::pipe::pipe().expect("a pipe");
        let flags = fcntl_getfl(&write).expect("its flags");
        fcntl_setfl(&write, flags | OFlags::NONBLOCK).expect("it filled at once");
        let mut file = std::fs::File::from(write);
        while file.write(&[0; 4096]).is_ok() {}
        fcntl_setfl(&file, flags).expect("it blocking, as an app hands it");
        let (handed, outcome) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = handed.send(hand_over(file.into(), &[1; 64]).is_ok());
        });
        assert_eq!(
            outcome.recv_timeout(Duration::from_secs(5)),
            Ok(false),
            "the secret was waited on"
        );
        drop(read);
    }
}
