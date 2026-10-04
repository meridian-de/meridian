//! The control socket, `$XDG_RUNTIME_DIR/meridian/keyring/control`, which
//! the PAM module hands the login password to. Only the user and root may
//! connect.
//!
//! A request is "MKC1", an operation byte, then the operation's strings,
//! each a u32 little-endian length and bytes. The answer is one byte.

use std::{
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use zeroize::Zeroizing;

use crate::{service::Daemon, sys::Locked};

pub const MAGIC: &[u8; 4] = b"MKC1";
/// The login password: unlock the login keyring, or make it.
pub const LOGIN: u8 = 1;
/// The password from the lock screen: unlock the login keyring only.
pub const UNLOCK: u8 = 2;
/// The old and the new password, when the login password changes.
pub const CHANGE: u8 = 3;
/// Nothing: only for the daemon to be started by the socket.
pub const START: u8 = 4;

pub const DONE: u8 = 0;
pub const WRONG_PASSWORD: u8 = 1;
pub const FAILED: u8 = 2;
pub const REFUSED: u8 = 3;

const MAX_PASSWORD: usize = 1024;

/// The control socket's directory and path under `runtime`.
pub fn socket_path(runtime: &Path) -> PathBuf {
    runtime.join("meridian").join("keyring").join("control")
}

/// What a client asked for.
pub enum Request {
    Login(Locked),
    Unlock(Locked),
    Change { old: Locked, new: Locked },
    Start,
}

/// Listens at `path`, or on the socket systemd passed in, answering each
/// request through `daemon`.
pub fn listen(path: &Path, daemon: &Rc<Daemon>) -> io::Result<UnixListener> {
    let listener = match crate::sys::passed_socket() {
        Some(socket) => UnixListener::from(socket),
        None => bind(path)?,
    };
    listener.set_nonblocking(true)?;
    let accepting = listener.try_clone()?;
    let weak = Rc::downgrade(daemon);
    glib_unix::unix_fd_add_local(listener.as_raw_fd(), glib::IOCondition::IN, move |_, _| {
        let Some(daemon) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        while let Ok((stream, _)) = accepting.accept() {
            take(stream, &daemon);
        }
        glib::ControlFlow::Continue
    });
    Ok(listener)
}

fn bind(path: &Path) -> io::Result<UnixListener> {
    if let Some(directory) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn take(stream: UnixStream, daemon: &Rc<Daemon>) {
    let allowed = rustix::net::sockopt::socket_peercred(&stream).is_ok_and(|peer| {
        let uid = peer.uid.as_raw();
        uid == 0 || uid == rustix::process::getuid().as_raw()
    });
    let mut stream = stream;
    if !allowed {
        let _ = stream.write_all(&[REFUSED]);
        return;
    }
    let request = stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(Duration::from_secs(2))))
        .map_err(|error| error.to_string())
        .and_then(|()| read_request(&mut stream));
    match request {
        Ok(request) => {
            let daemon = Rc::clone(daemon);
            glib::spawn_future_local(async move {
                let answer = daemon.control(request).await;
                let _ = stream.write_all(&[answer]);
            });
        }
        Err(error) => {
            tracing::warn!("a control request did not read: {error}");
            let _ = stream.write_all(&[FAILED]);
        }
    }
}

fn read_request(stream: &mut impl Read) -> Result<Request, String> {
    let mut head = [0; 5];
    stream
        .read_exact(&mut head)
        .map_err(|error| error.to_string())?;
    if &head[..4] != MAGIC {
        return Err("not a control request".to_owned());
    }
    let mut field = || -> Result<Locked, String> {
        let mut length = [0; 4];
        stream
            .read_exact(&mut length)
            .map_err(|error| error.to_string())?;
        let length = u32::from_le_bytes(length) as usize;
        if length > MAX_PASSWORD {
            return Err(format!("a password of {length} bytes"));
        }
        let mut bytes = Locked::new(length);
        stream
            .read_exact(&mut bytes)
            .map_err(|error| error.to_string())?;
        Ok(bytes)
    };
    match head[4] {
        LOGIN => Ok(Request::Login(field()?)),
        UNLOCK => Ok(Request::Unlock(field()?)),
        CHANGE => Ok(Request::Change {
            old: field()?,
            new: field()?,
        }),
        START => Ok(Request::Start),
        other => Err(format!("no operation {other}")),
    }
}

/// A request as a client sends it.
pub fn encode(operation: u8, fields: &[&[u8]]) -> Zeroizing<Vec<u8>> {
    // Sized up front: growing would leave copies of the password behind.
    let length = MAGIC.len() + 1 + fields.iter().map(|field| 4 + field.len()).sum::<usize>();
    let mut bytes = Zeroizing::new(Vec::with_capacity(length));
    bytes.extend_from_slice(MAGIC);
    bytes.push(operation);
    for field in fields {
        bytes.extend_from_slice(&(field.len() as u32).to_le_bytes());
        bytes.extend_from_slice(field);
    }
    bytes
}
