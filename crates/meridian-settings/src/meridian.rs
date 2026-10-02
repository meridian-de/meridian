//! Questions for meridian, on its control socket.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
};

use serde::de::DeserializeOwned;

/// Why meridian gave no answer to go on.
#[derive(Debug, thiserror::Error)]
pub enum AskError {
    #[error("MERIDIAN_SOCKET is not set")]
    NoSocket,
    #[error("the question was lost")]
    Lost,
    #[error("meridian did not answer: {0}")]
    Unanswered(#[source] std::io::Error),
    #[error("meridian's answer was not understood: {0}")]
    Misunderstood(#[source] serde_json::Error),
}

/// Asks meridian `request`, a line of its control protocol, for an answer
/// of the shape `T`.
pub async fn ask<T: DeserializeOwned>(request: &'static str) -> Result<T, AskError> {
    let socket = std::env::var_os("MERIDIAN_SOCKET").ok_or(AskError::NoSocket)?;
    let answer = gio::spawn_blocking(move || {
        let mut stream = UnixStream::connect(&socket)?;
        stream.write_all(format!("{request}\n").as_bytes())?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        Ok::<_, std::io::Error>(answer)
    })
    .await
    .map_err(|_| AskError::Lost)?
    .map_err(AskError::Unanswered)?;
    serde_json::from_str(&answer).map_err(AskError::Misunderstood)
}
