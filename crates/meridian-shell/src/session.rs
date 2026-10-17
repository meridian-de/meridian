//! What the session is asked of: logind to lock, suspend, hibernate, restart
//! or power off, or to leave the power button alone, and when it sleeps, and meridian, over its
//! control socket, to open the overview, end the session, or say which
//! displays there are and take pictures of them; and what meridian tells of
//! itself. All of it away from the shell's main loop.

use std::{
    io::{BufRead, BufReader, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
};

use gio::prelude::*;
use glib::variant::Handle;

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

/// A command on meridian's control socket, without waiting for the reply.
pub fn tell_meridian(command: &str) {
    let Some(socket) = std::env::var_os("MERIDIAN_SOCKET") else {
        tracing::warn!("MERIDIAN_SOCKET is not set, so meridian cannot be told to {command}");
        return;
    };
    let command = command.to_owned();
    glib::spawn_future_local(async move {
        let line = format!("{command}\n");
        let sent = gio::spawn_blocking(move || {
            UnixStream::connect(&socket).and_then(|mut stream| stream.write_all(line.as_bytes()))
        })
        .await;
        if let Ok(Err(error)) = sent {
            tracing::warn!("could not tell meridian to {command}: {error}");
        }
    });
}

/// Asks logind, which checks with polkit, to suspend, reboot or power off.
pub fn call_logind(method: &'static str) {
    glib::spawn_future_local(async move {
        if let Err(error) = logind(method).await {
            tracing::warn!("{method} failed: {error}");
        }
    });
}

/// Has `told` hear when the machine is about to sleep, with true, and once
/// it woke, with false, for as long as the subscription is kept.
pub async fn follow_sleep(
    told: impl Fn(bool) + 'static,
) -> Result<gio::SignalSubscription, glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::System).await?;
    Ok(bus.subscribe_to_signal(
        Some(LOGIND),
        Some(LOGIND_MANAGER),
        Some("PrepareForSleep"),
        Some(LOGIND_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let Some((sleeping,)) = signal.parameters.get::<(bool,)>() {
                told(sleeping);
            }
        },
    ))
}

/// Keeps logind from doing `what` itself, `why`, until the file it hands
/// back is closed.
pub async fn inhibit(what: &str, why: &str) -> Result<OwnedFd, glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::System).await?;
    let (reply, fds) = bus
        .call_with_unix_fd_list_future(
            Some(LOGIND),
            LOGIND_PATH,
            LOGIND_MANAGER,
            "Inhibit",
            Some(&(what, "Meridian", why, "block").to_variant()),
            Some(glib::VariantTy::new("(h)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::UnixFDList>,
        )
        .await?;
    let (Handle(index),) = reply.get::<(Handle,)>().expect("a handle, as asked");
    fds.ok_or_else(|| glib::Error::new(gio::IOErrorEnum::InvalidData, "no file passed"))?
        .get(index)
}

/// Why meridian gave no answer to go on.
#[derive(Debug, thiserror::Error)]
pub enum AskError {
    #[error("MERIDIAN_SOCKET is not set")]
    NoSocket,
    #[error("the question was lost")]
    Lost,
    #[error("meridian did not answer: {0}")]
    Unanswered(#[source] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("meridian answered {answer:?}: {source}")]
    Unreadable {
        answer: String,
        #[source]
        source: serde_json::Error,
    },
    /// An answer without what was asked for.
    #[error("meridian answered {0}")]
    Unexpected(String),
    /// What meridian said it could not do.
    #[error("{0}")]
    Refused(String),
    #[error("no displays")]
    NoDisplays,
    #[error("a display without a name")]
    Nameless,
}

/// Asks meridian something on its control socket, its words apart by the
/// unit separator, and waits for the answer: a line of JSON.
pub async fn ask_meridian(words: &[&str]) -> Result<String, AskError> {
    let socket = std::env::var_os("MERIDIAN_SOCKET").ok_or(AskError::NoSocket)?;
    let line = format!("{}\n", words.join("\x1f"));
    gio::spawn_blocking(move || {
        let mut stream = UnixStream::connect(&socket)?;
        stream.write_all(line.as_bytes())?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        Ok::<_, std::io::Error>(answer)
    })
    .await
    .map_err(|_| AskError::Lost)?
    .map_err(AskError::Unanswered)
}

/// Hears what meridian tells of the events of `kinds`, a JSON value a
/// line, until it goes or the task is aborted.
pub fn follow_meridian(
    kinds: &[&str],
    heard: impl Fn(&serde_json::Value) + 'static,
) -> glib::JoinHandle<()> {
    let line = format!(
        "{}\n",
        ["event"]
            .iter()
            .chain(kinds)
            .copied()
            .collect::<Vec<_>>()
            .join("\x1f")
    );
    glib::spawn_future_local(async move {
        let Some(socket) = std::env::var_os("MERIDIAN_SOCKET") else {
            tracing::warn!("MERIDIAN_SOCKET is not set, so nothing meridian tells is heard");
            return;
        };
        let subscribed = gio::spawn_blocking(move || {
            let mut stream = UnixStream::connect(&socket)?;
            stream.write_all(line.as_bytes())?;
            let mut reader = BufReader::new(stream);
            let mut answer = String::new();
            reader.read_line(&mut answer)?;
            Ok::<_, std::io::Error>(reader)
        })
        .await;
        let mut reader = match subscribed {
            Ok(Ok(reader)) => reader,
            Ok(Err(error)) => {
                tracing::warn!("cannot hear meridian: {error}");
                return;
            }
            Err(_) => return,
        };
        loop {
            let read = gio::spawn_blocking(move || {
                let mut line = String::new();
                let read = reader.read_line(&mut line);
                (reader, read.map(|length| (length, line)))
            })
            .await;
            let Ok((back, Ok((length, line)))) = read else {
                return;
            };
            if length == 0 {
                return;
            }
            reader = back;
            if let Ok(value) = serde_json::from_str(&line) {
                heard(&value);
            }
        }
    })
}

async fn logind(method: &str) -> Result<(), glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::System).await?;
    bus.call_future(
        Some(LOGIND),
        LOGIND_PATH,
        LOGIND_MANAGER,
        method,
        Some(&(true,).into()),
        None,
        gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
        -1,
    )
    .await?;
    Ok(())
}

/// Asks logind to lock the session the shell is in, which meridian-lock
/// waits to be told.
pub fn lock() {
    glib::spawn_future_local(async {
        if let Err(error) = lock_session().await {
            tracing::warn!("the session was not locked: {error}");
        }
    });
}

async fn lock_session() -> Result<(), glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::System).await?;
    // "auto" is the caller's own session.
    let reply = bus
        .call_future(
            Some(LOGIND),
            LOGIND_PATH,
            LOGIND_MANAGER,
            "GetSession",
            Some(&("auto",).into()),
            Some(glib::VariantTy::new("(o)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await?;
    let (session,) = reply
        .get::<(glib::variant::ObjectPath,)>()
        .expect("an object path, as asked");
    bus.call_future(
        Some(LOGIND),
        session.as_str(),
        "org.freedesktop.login1.Session",
        "Lock",
        None,
        None,
        gio::DBusCallFlags::NONE,
        -1,
    )
    .await?;
    Ok(())
}

/// The display the pointer is on, as meridian says.
pub async fn pointer_output() -> Result<String, AskError> {
    pointer_place().await.map(|(output, _)| output)
}

/// The display the pointer is on, as meridian says, and where on it the
/// pointer is from its top left, when it says.
pub async fn pointer_place() -> Result<(String, Option<(i32, i32)>), AskError> {
    let answer = ask_meridian(&["output"]).await?;
    let outputs: serde_json::Value = serde_json::from_str(&answer)?;
    let output = outputs["outputs"]
        .as_array()
        .and_then(|outputs| {
            outputs
                .iter()
                .find(|output| output["pointer"] == true)
                .or_else(|| outputs.first())
        })
        .ok_or(AskError::NoDisplays)?;
    let name = output["name"].as_str().ok_or(AskError::Nameless)?;
    let at = output["pointer_at"].as_array().and_then(|at| {
        let coordinate = |index: usize| at.get(index)?.as_i64()?.try_into().ok();
        Some((coordinate(0)?, coordinate(1)?))
    });
    Ok((name.to_owned(), at))
}
