//! What the login screen and mdm say to each other over mdm's socket: one
//! JSON object a line, the login screen asking and mdm answering.

use std::io::{self, BufRead, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use zeroize::Zeroizing;

/// Where the login screen finds mdm's socket.
pub const SOCKET_VARIABLE: &str = "MERIDIAN_DM_SOCKET";
/// Where a session finds the terminal the login screen is on, to go back
/// to as it ends.
pub const LOGIN_VT_VARIABLE: &str = "MERIDIAN_DM_LOGIN_VT";
/// The longest protocol line accepted in bytes: far above any login or PIN
/// request, keeping an unprivileged peer from growing memory without bound.
pub const MOST_LINE_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// The people who can log in.
    Users,
    /// The desktops a session can be.
    Sessions,
    /// Starts logging `user` in; mdm asks for what it needs with prompts.
    LogIn { user: String },
    /// What the last prompt asked for.
    Answer { text: String },
    /// Gives up on the login going on.
    Cancel,
    /// Starts the session of the user just logged in, as the desktop of
    /// that id.
    Start { session: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Users {
        users: Vec<User>,
    },
    Sessions {
        sessions: Vec<Session>,
    },
    /// A question to answer, hidden as it is typed when `secret`.
    Prompt {
        text: String,
        secret: bool,
    },
    /// Something to show, an error or not.
    Message {
        text: String,
        error: bool,
    },
    Authenticated,
    /// The login failed, and why.
    Refused {
        text: String,
    },
    /// The session is starting: the login screen is done.
    Started,
    /// A request that could not be done.
    Failed {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub name: String,
    /// Their full name, when they have one.
    pub real_name: Option<String>,
    /// The path of their picture, when they have one.
    pub icon: Option<String>,
    /// The id of the desktop they last started, when they have.
    #[serde(default)]
    pub last_session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// The name of its desktop file, without `.desktop`.
    pub id: String,
    pub name: String,
}

/// Writes `message` as a line.
///
/// # Errors
/// When the other end is gone.
pub fn send(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut line = Zeroizing::new(serde_json::to_vec(message)?);
    line.push(b'\n');
    to.write_all(&line)?;
    to.flush()
}

/// Reads a line as a message; none once the other end has closed.
///
/// # Errors
/// When the line exceeds [`MOST_LINE_BYTES`], is no such message, or cannot
/// be read.
pub fn receive<T: DeserializeOwned>(from: &mut impl BufRead) -> io::Result<Option<T>> {
    // A password's answer passes through here.
    let mut bytes = Zeroizing::new(Vec::new());
    let limit = u64::try_from(MOST_LINE_BYTES).unwrap_or(u64::MAX);
    let read = from
        .take(limit.saturating_add(1))
        .read_until(b'\n', &mut bytes)?;
    if read == 0 {
        return Ok(None);
    }
    if bytes.len() > MOST_LINE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message exceeds line limit",
        ));
    }
    let line = std::str::from_utf8(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    serde_json::from_str(line)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use super::*;

    #[test]
    fn messages_go_a_line_each_and_come_back_the_same() {
        let mut wire = Vec::new();
        let sent = [
            Request::Users,
            Request::LogIn {
                user: "ada".to_owned(),
            },
            Request::Answer {
                text: "a \"quoted\"\npassword".to_owned(),
            },
        ];
        for request in &sent {
            send(&mut wire, request).unwrap();
        }
        assert_eq!(wire.split(|&byte| byte == b'\n').count(), 4);
        let mut reader = BufReader::new(wire.as_slice());
        for request in sent {
            assert_eq!(receive::<Request>(&mut reader).unwrap(), Some(request));
        }
        assert_eq!(receive::<Request>(&mut reader).unwrap(), None);
    }

    #[test]
    fn requests_are_plain_json() {
        let mut wire = Vec::new();
        send(
            &mut wire,
            &Request::Start {
                session: "meridian".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(wire, b"{\"start\":{\"session\":\"meridian\"}}\n");
        let mut wire = Vec::new();
        send(&mut wire, &Reply::Authenticated).unwrap();
        assert_eq!(wire, b"\"authenticated\"\n");
    }

    #[test]
    fn a_line_of_something_else_is_refused() {
        let mut reader = BufReader::new(&b"{\"reboot\":null}\n"[..]);
        assert_eq!(
            receive::<Request>(&mut reader).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
