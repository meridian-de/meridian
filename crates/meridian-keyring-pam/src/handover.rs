//! The hand-over itself: a request to the daemon's control socket, made
//! with the user's own credentials on a thread of its own, so that a
//! module running as root never speaks as root to a socket the user
//! controls. It waits a bounded time and gives up silently.

use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Gid, Uid};
use rustix::thread::{set_thread_groups, set_thread_res_gid, set_thread_res_uid};
use zeroize::Zeroizing;

pub const MAGIC: &[u8; 4] = b"MKC1";
pub const LOGIN: u8 = 1;
pub const UNLOCK: u8 = 2;
pub const CHANGE: u8 = 3;
pub const START: u8 = 4;

const CONNECT_WITHIN: Duration = Duration::from_secs(1);
const ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// Whose keyring, and where their runtime directory is.
pub struct User {
    pub uid: u32,
    pub gid: u32,
    pub runtime: PathBuf,
}

/// Sends `operation` with `fields` to `user`'s keyring; the daemon's
/// one-byte answer, if it gave one in time.
pub fn hand_over(user: &User, operation: u8, fields: &[&[u8]]) -> Option<u8> {
    let request = encode(operation, fields);
    let socket = socket_path(&user.runtime);
    let (uid, gid) = (user.uid, user.gid);
    let (answer, answered) = mpsc::channel();
    thread::Builder::new()
        .name("keyring hand-over".to_owned())
        .spawn(move || {
            let reply = become_user(uid, gid)
                .then(|| exchange(&socket, &request))
                .flatten();
            let _ = answer.send(reply);
        })
        .ok()?;
    answered
        .recv_timeout(CONNECT_WITHIN + ANSWER_WITHIN + Duration::from_secs(1))
        .ok()
        .flatten()
}

fn become_user(uid: u32, gid: u32) -> bool {
    let (uid, gid) = (Uid::from_raw(uid), Gid::from_raw(gid));
    if rustix::process::geteuid() == uid && rustix::process::getegid() == gid {
        return true;
    }
    set_thread_groups(&[gid]).is_ok()
        && set_thread_res_gid(gid, gid, gid).is_ok()
        && set_thread_res_uid(uid, uid, uid).is_ok()
}

fn exchange(socket: &Path, request: &[u8]) -> Option<u8> {
    let deadline = Instant::now() + CONNECT_WITHIN;
    let mut stream = loop {
        match UnixStream::connect(socket) {
            Ok(stream) => break stream,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
    };
    stream.set_read_timeout(Some(ANSWER_WITHIN)).ok()?;
    stream.set_write_timeout(Some(ANSWER_WITHIN)).ok()?;
    stream.write_all(request).ok()?;
    let mut answer = [0];
    stream.read_exact(&mut answer).ok()?;
    Some(answer[0])
}

fn socket_path(runtime: &Path) -> PathBuf {
    runtime.join("meridian").join("keyring").join("control")
}

fn encode(operation: u8, fields: &[&[u8]]) -> Zeroizing<Vec<u8>> {
    // Sized up front: growing would leave copies of the password behind.
    let length = MAGIC.len() + 1 + fields.iter().map(|field| 4 + field.len()).sum::<usize>();
    let mut bytes = Zeroizing::new(Vec::with_capacity(length));
    bytes.extend_from_slice(MAGIC);
    bytes.push(operation);
    for field in fields {
        let len = u32::try_from(field.len()).unwrap_or(u32::MAX);
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(field);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use meridian_keyring::control;

    #[test]
    fn it_speaks_the_daemons_protocol() {
        assert_eq!(super::MAGIC, control::MAGIC);
        assert_eq!(
            [super::LOGIN, super::UNLOCK, super::CHANGE, super::START],
            [
                control::LOGIN,
                control::UNLOCK,
                control::CHANGE,
                control::START
            ]
        );
        assert_eq!(
            *super::encode(super::CHANGE, &[b"old", b"new"]),
            *control::encode(control::CHANGE, &[b"old", b"new"])
        );
        let runtime = std::path::Path::new("/run/user/1000");
        assert_eq!(super::socket_path(runtime), control::socket_path(runtime));
        let sent = super::encode(super::CHANGE, &[b"old", b"new"]);
        let Ok(control::Request::Change { old, new }) = control::read_request(&mut &sent[..])
        else {
            panic!("the daemon read no change of password");
        };
        assert_eq!((&*old, &*new), (&b"old"[..], &b"new"[..]));
    }

    #[test]
    fn no_socket_gives_up_in_time() {
        let directory = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let user = super::User {
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
            runtime: directory.path().to_owned(),
        };
        assert_eq!(super::hand_over(&user, super::START, &[]), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
    }
}
