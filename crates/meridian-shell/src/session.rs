//! What the session is asked of: logind to lock, suspend, hibernate, restart
//! or power off, or to leave the power button alone, and when it sleeps, and
//! where the pointer is on meridian's displays. All of it away from the
//! shell's main loop.

use std::os::fd::OwnedFd;

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

/// Asks logind, which checks with polkit, to suspend, reboot or power off.
pub fn call_logind(method: &'static str) {
    meridian_loop::spawn(async move {
        if let Err(error) = logind(method).await {
            tracing::warn!("{method} failed: {error}");
        }
    });
}

/// Keeps logind from doing `what` itself, `why`, until the file it hands
/// back is closed.
pub async fn inhibit(what: &str, why: &str) -> zbus::Result<OwnedFd> {
    let (held,): (zbus::zvariant::OwnedFd,) = meridian_loop::bus::system()
        .await?
        .call_method(
            Some(LOGIND),
            LOGIND_PATH,
            Some(LOGIND_MANAGER),
            "Inhibit",
            &(what, "Meridian", why, "block"),
        )
        .await?
        .body()
        .deserialize()?;
    Ok(held.into())
}

/// Why meridian gave no pointer display to go on.
#[derive(Debug, thiserror::Error)]
pub enum AskError {
    #[error(transparent)]
    Control(#[from] meridian_control::AskError),
    #[error("no displays")]
    NoDisplays,
    #[error("a display without a name")]
    Nameless,
}

/// Asks logind, which checks with polkit, to suspend, reboot or power off,
/// and waits for its answer.
pub async fn logind(method: &str) -> zbus::Result<()> {
    let bus = meridian_loop::bus::system().await?;
    let names = (LOGIND, LOGIND_PATH, LOGIND_MANAGER);
    meridian_loop::bus::ask_authorized(&bus, names, method, &(true,)).await
}

/// Asks logind to lock the session the shell is in, which meridian-lock
/// waits to be told.
pub fn lock() {
    meridian_loop::spawn(async {
        if let Err(error) = lock_session().await {
            tracing::warn!("the session was not locked: {error}");
        }
    });
}

async fn lock_session() -> zbus::Result<()> {
    let bus = meridian_loop::bus::system().await?;
    // "auto" is the caller's own session.
    let (session,): (zbus::zvariant::OwnedObjectPath,) = bus
        .call_method(
            Some(LOGIND),
            LOGIND_PATH,
            Some(LOGIND_MANAGER),
            "GetSession",
            &("auto",),
        )
        .await?
        .body()
        .deserialize()?;
    bus.call_method(
        Some(LOGIND),
        session.as_str(),
        Some("org.freedesktop.login1.Session"),
        "Lock",
        &(),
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
    let outputs: serde_json::Value = meridian_control::ask_json(&["output"]).await?;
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
