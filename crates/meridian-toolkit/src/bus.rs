//! The session bus the toolkit asks the desktop portal over: one
//! connection for the whole process.

use std::sync::{Mutex, PoisonError};

use zbus::Connection;

pub(crate) async fn session() -> zbus::Result<Connection> {
    static SESSION: Mutex<Option<Connection>> = Mutex::new(None);
    let kept = || SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(connection) = kept().as_ref() {
        return Ok(connection.clone());
    }
    let connection = Connection::session().await?;
    // Two first askers at once each connect; the first kept is shared.
    Ok(kept().get_or_insert(connection).clone())
}
