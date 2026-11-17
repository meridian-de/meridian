//! What a stream asks of the session on the PC: someone there to allow it, and
//! the machine not to sleep under it.

use std::{
    collections::HashMap,
    os::fd::OwnedFd,
    pin::pin,
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use futures_util::{StreamExt, future::Either};
use meridian_i18n::{gettext, gettext_f};
use meridian_loop::Loop;
use zbus::{Connection, zvariant::Value};

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const ALLOW: &str = "allow";
const PATIENCE: Duration = Duration::from_secs(30);
const BUS_TIMEOUT: Duration = Duration::from_secs(2);

/// Whether someone at the PC is to allow each connection.
pub fn confirm_connections() -> bool {
    meridian_config::Store::desktop()
        .get::<meridian_config::groups::Stream>()
        .confirm_connections
}

/// Asks with a notification whether `device` may have the session: the answer
/// comes on what this returns.
pub fn ask_to_allow(device: String) -> Receiver<bool> {
    let (answer, answered) = mpsc::channel();
    thread::spawn(move || {
        let allowed = allowed_by_someone(&device).unwrap_or_else(|error| {
            tracing::warn!("nobody can be asked about {device}: {error}");
            false
        });
        let _ = answer.send(allowed);
    });
    answered
}

fn allowed_by_someone(device: &str) -> Result<bool, Box<dyn std::error::Error>> {
    let mut main_loop = Loop::new()?;
    let (answer, answered) = mpsc::channel();
    let device = device.to_owned();
    meridian_loop::spawn(async move {
        let _ = answer.send(notify_and_wait(&device).await);
        meridian_loop::quit();
    });
    main_loop.run()?;
    Ok(answered.recv()??)
}

async fn notify_and_wait(device: &str) -> zbus::Result<bool> {
    let bus = zbus::connection::Builder::session()?
        .method_timeout(BUS_TIMEOUT)
        .build()
        .await?;
    // Heard from before the notification is shown, for an answer at once to
    // be heard too.
    let heard = meridian_loop::bus::signals(
        &bus,
        (Some(NOTIFICATIONS), NOTIFICATIONS_PATH, NOTIFICATIONS),
        None,
    )
    .await?;
    let hints = HashMap::from([("urgency", Value::U8(2))]);
    let body = gettext_f(
        "{device} gave the password and is waiting to be let in.",
        &[("device", markup_escaped(device).as_str())],
    );
    let actions = [
        ALLOW.to_owned(),
        gettext("Allow"),
        "refuse".to_owned(),
        gettext("Refuse"),
    ];
    let (id,): (u32,) = bus
        .call_method(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_PATH,
            Some(NOTIFICATIONS),
            "Notify",
            &(
                gettext("Streaming"),
                0_u32,
                "network-transmit-symbolic",
                gettext("A device wants to stream this session"),
                body,
                actions.as_slice(),
                hints,
                i32::try_from(PATIENCE.as_millis()).unwrap_or(i32::MAX),
            ),
        )
        .await?
        .body()
        .deserialize()?;
    let answer = heard.filter_map(|signal| {
        let header = signal.header();
        let answer = match header.member().map(zbus::names::MemberName::as_str) {
            Some("ActionInvoked") => meridian_loop::bus::body::<(u32, String)>(&signal)
                .filter(|(told, _)| *told == id)
                .map(|(_, action)| action == ALLOW),
            Some("NotificationClosed") => meridian_loop::bus::body::<(u32, u32)>(&signal)
                .filter(|(told, _)| *told == id)
                .map(|_| false),
            _ => None,
        };
        std::future::ready(answer)
    });
    let (mut answer, patience) = (pin!(answer), pin!(meridian_loop::sleep(PATIENCE)));
    let allowed = match futures_util::future::select(answer.next(), patience).await {
        Either::Left((answer, _)) => answer.unwrap_or(false),
        Either::Right(_) => false,
    };
    close(&bus, id).await;
    Ok(allowed)
}

async fn close(bus: &Connection, id: u32) {
    // Answered or not, it is no longer asked.
    let _ = bus
        .call_method(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_PATH,
            Some(NOTIFICATIONS),
            "CloseNotification",
            &(id,),
        )
        .await;
}

fn markup_escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\'' => escaped.push_str("&#39;"),
            '"' => escaped.push_str("&quot;"),
            character => escaped.push(character),
        }
    }
    escaped
}

/// Keeps the machine from sleeping until what this returns is closed: with its
/// monitors dark and nobody at them, it would otherwise take itself for idle.
pub fn keep_awake() -> zbus::Result<OwnedFd> {
    let bus = zbus::blocking::connection::Builder::system()?
        .method_timeout(BUS_TIMEOUT)
        .build()?;
    let (fd,): (zbus::zvariant::OwnedFd,) = bus
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "Inhibit",
            &("sleep", "Meridian", "Streaming this session", "block"),
        )?
        .body()
        .deserialize()?;
    Ok(fd.into())
}
