//! What the session is asked of: logind to lock, suspend, restart or power
//! off, and meridian, over its control socket, to open the overview, end the
//! session, or say which displays there are and take pictures of them; and
//! what meridian tells of itself. All of it away from the shell's main
//! loop.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
};

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

/// A command on meridian's control socket, without waiting for the reply.
pub fn tell_meridian(command: &str) {
    let Some(socket) = std::env::var_os("MERIDIAN_SOCKET") else {
        glib::g_warning!(
            crate::LOG_DOMAIN,
            "MERIDIAN_SOCKET is not set, so meridian cannot be told to {command}"
        );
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
            glib::g_warning!(
                crate::LOG_DOMAIN,
                "could not tell meridian to {command}: {error}"
            );
        }
    });
}

/// Asks logind, which checks with polkit, to suspend, reboot or power off.
pub fn call_logind(method: &'static str) {
    glib::spawn_future_local(async move {
        if let Err(error) = logind(method).await {
            glib::g_warning!(crate::LOG_DOMAIN, "{method} failed: {error}");
        }
    });
}

/// Asks meridian something on its control socket, its words apart by the
/// unit separator, and waits for the answer: a line of JSON.
pub async fn ask_meridian(words: &[&str]) -> Result<String, String> {
    let socket = std::env::var_os("MERIDIAN_SOCKET")
        .ok_or_else(|| "MERIDIAN_SOCKET is not set".to_owned())?;
    let line = format!("{}\n", words.join("\x1f"));
    gio::spawn_blocking(move || {
        let mut stream = UnixStream::connect(&socket)?;
        stream.write_all(line.as_bytes())?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        Ok::<_, std::io::Error>(answer)
    })
    .await
    .map_err(|_| "the question was lost".to_owned())?
    .map_err(|error| format!("meridian did not answer: {error}"))
}

/// Hears what meridian tells those who subscribe, a JSON value a line,
/// until it goes or the task is aborted.
pub fn follow_meridian(heard: impl Fn(&serde_json::Value) + 'static) -> glib::JoinHandle<()> {
    glib::spawn_future_local(async move {
        let Some(socket) = std::env::var_os("MERIDIAN_SOCKET") else {
            glib::g_warning!(
                crate::LOG_DOMAIN,
                "MERIDIAN_SOCKET is not set, so nothing meridian tells is heard"
            );
            return;
        };
        let subscribed = gio::spawn_blocking(move || {
            let mut stream = UnixStream::connect(&socket)?;
            stream.write_all(b"subscribe\n")?;
            let mut reader = BufReader::new(stream);
            let mut answer = String::new();
            reader.read_line(&mut answer)?;
            Ok::<_, std::io::Error>(reader)
        })
        .await;
        let mut reader = match subscribed {
            Ok(Ok(reader)) => reader,
            Ok(Err(error)) => {
                glib::g_warning!(crate::LOG_DOMAIN, "cannot hear meridian: {error}");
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
            glib::g_warning!(crate::LOG_DOMAIN, "the session was not locked: {error}");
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
pub async fn pointer_output() -> Result<String, String> {
    pointer_place().await.map(|(output, _)| output)
}

/// The display the pointer is on, as meridian says, and where on it the
/// pointer is from its top left, when it says.
pub async fn pointer_place() -> Result<(String, Option<(i32, i32)>), String> {
    let answer = ask_meridian(&["outputs"]).await?;
    let outputs: serde_json::Value =
        serde_json::from_str(&answer).map_err(|error| error.to_string())?;
    let output = outputs["outputs"]
        .as_array()
        .and_then(|outputs| {
            outputs
                .iter()
                .find(|output| output["pointer"] == true)
                .or_else(|| outputs.first())
        })
        .ok_or_else(|| "no displays".to_owned())?;
    let name = output["name"]
        .as_str()
        .ok_or_else(|| "a display without a name".to_owned())?;
    let at = output["pointer_at"].as_array().and_then(|at| {
        let coordinate = |index: usize| at.get(index)?.as_i64()?.try_into().ok();
        Some((coordinate(0)?, coordinate(1)?))
    });
    Ok((name.to_owned(), at))
}
