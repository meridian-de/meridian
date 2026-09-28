//! Questions for meridian, on its control socket.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
};

use serde::de::DeserializeOwned;

/// Asks meridian `request`, a line of its control protocol, for an answer
/// of the shape `T`.
pub async fn ask<T: DeserializeOwned>(request: &'static str) -> Result<T, String> {
    let socket = std::env::var_os("MERIDIAN_SOCKET")
        .ok_or_else(|| "MERIDIAN_SOCKET is not set".to_owned())?;
    let answer = gio::spawn_blocking(move || {
        let mut stream = UnixStream::connect(&socket)?;
        stream.write_all(format!("{request}\n").as_bytes())?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        Ok::<_, std::io::Error>(answer)
    })
    .await
    .map_err(|_| "the question was lost".to_owned())?
    .map_err(|error| format!("meridian did not answer: {error}"))?;
    serde_json::from_str(&answer)
        .map_err(|error| format!("meridian's answer was not understood: {error}"))
}
