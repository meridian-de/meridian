//! The control socket, `$XDG_RUNTIME_DIR/meridian/keyring/control`, which
//! the PAM module hands the login password to. Only the user and root may
//! connect, and only the login, a process of root's, may hand over a login
//! or a change of password: one of the user's programs could otherwise
//! leave a password of its choosing to wrap the login keyring with. The
//! lock screen, the user's own, only unlocks.
//!
//! A request is "MKC1", an operation byte, then the operation's strings,
//! each a u32 little-endian length and bytes. The answer is one byte.

use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            fs::{DirBuilderExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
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
/// Requests read at once, each on a thread of its own so that a client slow
/// to send holds up nothing else.
const MAX_READING: usize = 16;
/// Names the user id the tests hand logins over from, as they cannot be
/// root. Whoever can set the daemon's environment can as well run another
/// program in its place, so this opens nothing.
pub const LOGIN_UID: &str = "MERIDIAN_KEYRING_LOGIN_UID";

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

/// Listens on the socket systemd `passed` in, or else at `path`, answering
/// each request through `daemon`.
pub fn listen(
    path: &Path,
    passed: Option<OwnedFd>,
    daemon: &Rc<Daemon>,
) -> io::Result<UnixListener> {
    let listener = match passed {
        Some(socket) => UnixListener::from(socket),
        None => bind(path)?,
    };
    listener.set_nonblocking(true)?;
    let accepting = listener.try_clone()?;
    let weak = Rc::downgrade(daemon);
    let reading = Arc::new(AtomicUsize::new(0));
    meridian_loop::readable(listener.as_fd().try_clone_to_owned()?, move || {
        let Some(daemon) = weak.upgrade() else {
            return false;
        };
        while let Ok((stream, _)) = accepting.accept() {
            take(stream, &daemon, &reading);
        }
        true
    })?
    .keep();
    Ok(listener)
}

pub fn bind(path: &Path) -> io::Result<UnixListener> {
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

fn take(mut stream: UnixStream, daemon: &Rc<Daemon>, reading: &Arc<AtomicUsize>) {
    let own = rustix::process::getuid().as_raw();
    let Some(peer) = rustix::net::sockopt::socket_peercred(&stream)
        .ok()
        .filter(|peer| peer.uid.as_raw() == 0 || peer.uid.as_raw() == own)
    else {
        let _ = stream.write_all(&[REFUSED]);
        return;
    };
    let login = is_login_peer(peer, login_uid());
    if reading.fetch_add(1, Ordering::SeqCst) >= MAX_READING {
        reading.fetch_sub(1, Ordering::SeqCst);
        let _ = stream.write_all(&[FAILED]);
        return;
    }
    let (read, request) = futures_channel::oneshot::channel();
    let counted = Arc::clone(reading);
    let spawned = thread::Builder::new()
        .name("keyring control".to_owned())
        .spawn(move || {
            let request = stream
                .set_nonblocking(false)
                .and_then(|()| stream.set_read_timeout(Some(Duration::from_secs(2))))
                .and_then(|()| stream.set_write_timeout(Some(Duration::from_secs(2))))
                .map_err(RequestError::Read)
                .and_then(|()| read_request(&mut stream));
            counted.fetch_sub(1, Ordering::SeqCst);
            let _ = read.send((request, stream));
        });
    if spawned.is_err() {
        reading.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let daemon = Rc::clone(daemon);
    meridian_loop::spawn(async move {
        let Ok((request, mut stream)) = request.await else {
            return;
        };
        let answer = match request {
            Ok(Request::Login(_) | Request::Change { .. }) if !login => {
                tracing::warn!("a login handed over by a program that is not the login");
                REFUSED
            }
            Ok(request) => daemon.control(request).await,
            Err(error) => {
                tracing::warn!("a control request did not read: {error}");
                FAILED
            }
        };
        let _ = stream.write_all(&[answer]);
    });
}

fn login_uid() -> u32 {
    std::env::var(LOGIN_UID)
        .ok()
        .and_then(|uid| uid.parse().ok())
        .unwrap_or(0)
}

fn is_login_peer(peer: rustix::net::UCred, expected: u32) -> bool {
    peer.uid.as_raw() == expected
}

/// Why a control request was not read.
#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    #[error(transparent)]
    Read(#[from] io::Error),
    #[error("not a control request")]
    NotOne,
    #[error("a password of {0} bytes")]
    TooLong(usize),
    #[error("no operation {0}")]
    Operation(u8),
}

pub fn read_request(stream: &mut impl Read) -> Result<Request, RequestError> {
    let mut head = [0; 5];
    stream.read_exact(&mut head)?;
    if &head[..4] != MAGIC {
        return Err(RequestError::NotOne);
    }
    let mut field = || -> Result<Locked, RequestError> {
        let mut length = [0; 4];
        stream.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length) as usize;
        if length > MAX_PASSWORD {
            return Err(RequestError::TooLong(length));
        }
        let mut bytes = Locked::new(length);
        stream.read_exact(&mut bytes)?;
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
        other => Err(RequestError::Operation(other)),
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

#[cfg(test)]
mod tests {
    use rustix::{
        net::UCred,
        process::{Gid, Pid, Uid},
    };

    use super::is_login_peer;

    #[test]
    fn login_peer_uses_peercred_without_reading_proc() {
        let unreadable_pid = Pid::from_raw(i32::MAX).expect("non-zero pid");
        let root_under_hidepid = UCred {
            pid: unreadable_pid,
            uid: Uid::ROOT,
            gid: Gid::ROOT,
        };
        assert!(
            is_login_peer(root_under_hidepid, 0),
            "root peer must be accepted via SO_PEERCRED even when /proc/<pid>/status is unreadable"
        );

        let user_uid = Uid::from_raw(1000);
        let user_group = Gid::from_raw(1000);
        let user_peer = UCred {
            pid: rustix::process::getpid(),
            uid: user_uid,
            gid: user_group,
        };
        assert!(
            !is_login_peer(user_peer, 0),
            "non-root user peer must be rejected when login_uid is root"
        );

        let user_under_hidepid = UCred {
            pid: unreadable_pid,
            uid: user_uid,
            gid: user_group,
        };
        assert!(
            is_login_peer(user_under_hidepid, 1000),
            "configured login_uid peer must be accepted via SO_PEERCRED without /proc"
        );
    }
}
