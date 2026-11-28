//! Connections to a session's X11 display showing the cookie its
//! Xauthority file holds, as an X11 app finds it by `XAUTHORITY`, or
//! showing none.

use std::{fs, os::unix::net::UnixStream, path::Path};

use x11rb::{
    errors::ConnectError,
    rust_connection::{DefaultStream, RustConnection},
};

const COOKIE_NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";

/// The cookie of the first entry of the Xauthority file at `authority`.
pub fn cookie(authority: &Path) -> Vec<u8> {
    let file = fs::read(authority).expect("the Xauthority file");
    // Past the family, each field its length and its bytes.
    let mut at = 2;
    let mut field = || {
        let len = usize::from(u16::from_be_bytes([file[at], file[at + 1]]));
        let read = file[at + 2..at + 2 + len].to_vec();
        at += 2 + len;
        read
    };
    let (_address, _number, name, data) = (field(), field(), field(), field());
    assert_eq!(name, COOKIE_NAME);
    data
}

/// A connection to `display`, a colon and its number, on its first
/// screen, showing `cookie`, or nothing.
pub fn connect(display: &str, cookie: Option<Vec<u8>>) -> Result<RustConnection, ConnectError> {
    let number = display.trim_start_matches(':');
    let stream = UnixStream::connect(format!("/tmp/.X11-unix/X{number}"))?;
    let (stream, _) = DefaultStream::from_unix_stream(stream)?;
    let (name, data) =
        cookie.map_or_else(Default::default, |cookie| (COOKIE_NAME.to_vec(), cookie));
    RustConnection::connect_to_stream_with_auth_info(stream, 0, name, data)
}

/// A connection to `display` showing the cookie at `authority`, as the
/// session's X11 apps connect.
pub fn connect_with(display: &str, authority: &Path) -> RustConnection {
    connect(display, Some(cookie(authority))).expect("the X11 display")
}
