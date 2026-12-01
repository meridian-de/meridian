//! Wire protocol between `meridian-daemon` and `meridian-ddc-helper`.
//!
//! Callers name only a DRM connector and a brightness get/set operation; they
//! never specify raw I²C paths, slave addresses or arbitrary VCP codes.

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    time::Duration,
};

use serde::{Deserialize, Serialize};

pub const SOCKET_PATH: &str = "/run/meridian/ddc.sock";
/// Caps a single JSON request or response line on the helper socket.
pub const MAX_LINE_BYTES: usize = 256;
const MAX_CONNECTOR_LEN: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Get { connector: String },
    Set { connector: String, value: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn value(current: u16, max: u16) -> Self {
        Self {
            ok: true,
            current: Some(current),
            max: Some(max),
            kind: None,
            error: None,
        }
    }

    pub fn done() -> Self {
        Self {
            ok: true,
            current: None,
            max: None,
            kind: None,
            error: None,
        }
    }

    pub fn err(error: &io::Error) -> Self {
        let kind = match error.kind() {
            io::ErrorKind::Unsupported => "unsupported",
            io::ErrorKind::NotFound => "not_found",
            io::ErrorKind::PermissionDenied => "permission_denied",
            io::ErrorKind::InvalidInput => "invalid_input",
            _ => "other",
        };
        Self {
            ok: false,
            current: None,
            max: None,
            kind: Some(kind.to_owned()),
            error: Some(error.to_string()),
        }
    }

    pub fn into_io_error(self) -> io::Error {
        let kind = match self.kind.as_deref() {
            Some("unsupported") => io::ErrorKind::Unsupported,
            Some("not_found") => io::ErrorKind::NotFound,
            Some("permission_denied") => io::ErrorKind::PermissionDenied,
            Some("invalid_input") => io::ErrorKind::InvalidInput,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(
            kind,
            self.error
                .unwrap_or_else(|| "DDC helper refused".to_owned()),
        )
    }
}

pub fn socket_path() -> PathBuf {
    std::env::var_os("MERIDIAN_DDC_SOCKET")
        .filter(|value| !value.is_empty())
        .map_or_else(|| PathBuf::from(SOCKET_PATH), PathBuf::from)
}

pub fn valid_connector(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_CONNECTOR_LEN
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Reads a single newline-delimited frame bounded by [`MAX_LINE_BYTES`].
///
/// # Errors
/// Returns an error on I/O failure, EOF, or when the line exceeds the limit.
pub fn read_bounded_line(reader: &mut impl Read) -> io::Result<String> {
    let mut limited = BufReader::new(reader.take((MAX_LINE_BYTES + 1) as u64));
    let mut line = String::new();
    let read = limited.read_line(&mut line)?;
    if read == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "empty request",
        ));
    }
    if line.len() > MAX_LINE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "request exceeds limit",
        ));
    }
    Ok(line)
}

/// Serializes `payload` as one JSON line and flushes it.
///
/// # Errors
/// Returns an error if serialization or writing fails.
pub fn write_line(writer: &mut impl Write, payload: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(payload)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()
}

/// Error communicating with `meridian-ddc-helper` over its Unix socket.
#[derive(Debug)]
pub enum ExchangeError {
    /// Connecting to the helper socket failed.
    Connect(io::Error),
    /// Talking to a connected helper failed.
    Io(io::Error),
}

impl ExchangeError {
    /// Whether the helper socket itself was absent or not accepting connections.
    #[must_use]
    pub fn is_unavailable(&self) -> bool {
        matches!(
            self,
            Self::Connect(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                )
        )
    }

    #[must_use]
    pub fn into_io_error(self) -> io::Error {
        match self {
            Self::Connect(error) | Self::Io(error) => error,
        }
    }
}

/// Connects to `socket`, sends `request`, and reads the helper's response.
///
/// # Errors
/// Returns [`ExchangeError::Connect`] if connecting to `socket` fails, or
/// [`ExchangeError::Io`] if writing, reading, or decoding fails.
pub fn exchange(socket: &std::path::Path, request: &Request) -> Result<Response, ExchangeError> {
    let mut stream = UnixStream::connect(socket).map_err(ExchangeError::Connect)?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(ExchangeError::Io)?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(ExchangeError::Io)?;
    write_line(&mut stream, request).map_err(ExchangeError::Io)?;
    let line = read_bounded_line(&mut stream).map_err(ExchangeError::Io)?;
    serde_json::from_str(&line)
        .map_err(|error| ExchangeError::Io(io::Error::new(io::ErrorKind::InvalidData, error)))
}
