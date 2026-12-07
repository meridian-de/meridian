//! The hand-over itself: a request to the daemon's control socket, made
//! with the user's own credentials (on a joined thread when the caller is
//! root, so a module running as root never speaks as root to a socket the
//! user controls). It waits a bounded time and gives up silently.

use std::{
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    net::{
        AddressFamily, RecvFlags, SendFlags, SocketAddrUnix, SocketFlags, SocketType, connect,
        recv, send, socket_with, sockopt,
    },
    process::{Gid, Uid},
    thread::{set_thread_groups, set_thread_res_gid, set_thread_res_uid},
};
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

/// Whether `path` is a real directory owned by `uid` with mode `0700`.
pub fn valid_runtime_dir(path: &Path, uid: u32) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    metadata.file_type().is_dir() && metadata.uid() == uid && (metadata.mode() & 0o777) == 0o700
}

/// Sends `operation` with `fields` to `user`'s keyring; the daemon's
/// one-byte answer, if it gave one in time.
pub fn hand_over(user: &User, operation: u8, fields: &[&[u8]]) -> Option<u8> {
    if !valid_runtime_dir(&user.runtime, user.uid) {
        return None;
    }
    let request = encode(operation, fields);
    let socket = socket_path(&user.runtime);
    let (uid, gid) = (Uid::from_raw(user.uid), Gid::from_raw(user.gid));
    if rustix::process::geteuid() == uid && rustix::process::getegid() == gid {
        return exchange(&socket, uid, &request);
    }
    // Dropping root with setresuid is irreversible for the calling thread, so
    // isolate the credential change on a dedicated thread and join it before
    // returning.
    thread::Builder::new()
        .name("keyring hand-over".to_owned())
        .spawn(move || {
            become_user(uid, gid)
                .then(|| exchange(&socket, uid, &request))
                .flatten()
        })
        .ok()?
        .join()
        .ok()
        .flatten()
}

fn become_user(uid: Uid, gid: Gid) -> bool {
    set_thread_groups(&[gid]).is_ok()
        && set_thread_res_gid(gid, gid, gid).is_ok()
        && set_thread_res_uid(uid, uid, uid).is_ok()
}

fn connect_within(socket: &Path, deadline: Instant) -> Option<OwnedFd> {
    let address = SocketAddrUnix::new(socket.as_os_str().as_bytes()).ok()?;
    loop {
        let fd = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .ok()?;
        match connect(&fd, &address) {
            Ok(()) => return Some(fd),
            Err(Errno::INPROGRESS) => {
                if wait_ready(&fd, PollFlags::OUT, deadline)
                    && sockopt::socket_error(&fd) == Ok(Ok(()))
                {
                    return Some(fd);
                }
            }
            Err(_) => {}
        }
        let remaining = deadline.checked_duration_since(Instant::now())?;
        if remaining.is_zero() {
            return None;
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

fn wait_ready(fd: &OwnedFd, events: PollFlags, deadline: Instant) -> bool {
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if remaining.is_zero() {
            return false;
        }
        let Ok(timeout) = Timespec::try_from(remaining) else {
            return false;
        };
        let mut fds = [PollFd::new(fd, events)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return false,
            Ok(_) => return true,
            Err(Errno::INTR) => {}
            Err(_) => return false,
        }
    }
}

fn send_all_within(fd: &OwnedFd, mut bytes: &[u8], deadline: Instant) -> bool {
    while !bytes.is_empty() {
        match send(fd, bytes, SendFlags::NOSIGNAL) {
            Ok(0) => return false,
            Ok(written) => bytes = &bytes[written..],
            Err(Errno::INTR) => {
                if Instant::now() >= deadline {
                    return false;
                }
            }
            Err(Errno::AGAIN) => {
                if !wait_ready(fd, PollFlags::OUT, deadline) {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    true
}

fn recv_byte_within(fd: &OwnedFd, deadline: Instant) -> Option<u8> {
    let mut answer = [0u8; 1];
    loop {
        match recv(fd, &mut answer[..], RecvFlags::empty()) {
            Ok((0, _)) => return None,
            Ok(_) => return Some(answer[0]),
            Err(Errno::INTR) => {
                if Instant::now() >= deadline {
                    return None;
                }
            }
            Err(Errno::AGAIN) => {
                if !wait_ready(fd, PollFlags::IN, deadline) {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
}

fn exchange(socket: &Path, expected_uid: Uid, request: &[u8]) -> Option<u8> {
    let fd = connect_within(socket, Instant::now() + CONNECT_WITHIN)?;
    let peer = sockopt::socket_peercred(&fd).ok()?;
    if peer.uid != expected_uid {
        return None;
    }
    let deadline = Instant::now() + ANSWER_WITHIN;
    send_all_within(&fd, request, deadline)
        .then(|| recv_byte_within(&fd, deadline))
        .flatten()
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
    use std::os::unix::fs::PermissionsExt as _;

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
        let directory = tempfile::tempdir().expect("tempdir creates");
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("runtime permissions set");
        let started = std::time::Instant::now();
        let user = super::User {
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
            runtime: directory.path().to_owned(),
        };
        assert_eq!(super::hand_over(&user, super::START, &[]), None);
        let elapsed = started.elapsed();
        assert!(elapsed >= super::CONNECT_WITHIN);
        assert!(elapsed < std::time::Duration::from_secs(3));
    }

    fn accept_until_returned(
        listener: &std::os::unix::net::UnixListener,
        returned: &std::sync::mpsc::Receiver<()>,
    ) -> Option<std::os::unix::net::UnixStream> {
        loop {
            match listener.accept() {
                Ok((stream, _)) => return Some(stream),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    match returned.recv_timeout(std::time::Duration::from_millis(10)) {
                        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            return None;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                Err(_) => return None,
            }
        }
    }

    fn trickle_peer(
        listener: std::os::unix::net::UnixListener,
        returned: std::sync::mpsc::Receiver<()>,
        expected_len: usize,
    ) -> std::thread::JoinHandle<usize> {
        listener
            .set_nonblocking(true)
            .expect("listener non-blocking");
        std::thread::spawn(move || {
            let Some(mut stream) = accept_until_returned(&listener, &returned) else {
                return 0;
            };
            let mut buffer = [0u8; 16 * 1024];
            let mut total = 0;
            while returned
                .recv_timeout(std::time::Duration::from_millis(1500))
                .is_err()
            {
                match std::io::Read::read(&mut stream, &mut buffer) {
                    Ok(0) | Err(_) => return total,
                    Ok(read) => {
                        total += read;
                        if total >= expected_len {
                            return total;
                        }
                    }
                }
            }
            while total < expected_len {
                match std::io::Read::read(&mut stream, &mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => total += read,
                }
            }
            total
        })
    }

    #[test]
    fn slow_peer_gives_up_without_leaving_a_thread() {
        const PAYLOAD_LEN: usize = 2 * 1024 * 1024;
        let directory = tempfile::tempdir().expect("tempdir creates");
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("runtime permissions set");
        let socket = super::socket_path(directory.path());
        std::fs::create_dir_all(socket.parent().expect("socket has parent"))
            .expect("socket directory creates");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("listener binds");
        let payload = vec![b'a'; PAYLOAD_LEN];
        let expected_len = super::encode(super::UNLOCK, &[&payload]).len();
        let (tell_returned, returned) = std::sync::mpsc::channel();
        let peer = trickle_peer(listener, returned, expected_len);

        let user = super::User {
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
            runtime: directory.path().to_owned(),
        };
        let started = std::time::Instant::now();
        let reply = super::hand_over(&user, super::UNLOCK, &[&payload]);
        let elapsed = started.elapsed();

        let _ = tell_returned.send(());
        let total_read = peer.join().expect("peer thread exits");

        assert_eq!(reply, None);
        assert!(total_read > 0, "hand_over never connected to the slow peer");
        assert!(
            total_read < expected_len,
            "hand_over left a live thread that finished sending all {total_read} bytes after returning"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(6),
            "hand_over exceeded the answer deadline: {elapsed:?}"
        );
    }

    fn spawn_one_shot_listener(
        socket: &std::path::Path,
    ) -> (
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = std::os::unix::net::UnixListener::bind(socket).expect("listener binds");
        listener
            .set_nonblocking(true)
            .expect("listener non-blocking");
        let received = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&received);
        let handle = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
            while std::time::Instant::now() < deadline {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 16];
                    if std::io::Read::read(&mut stream, &mut buf).is_ok_and(|n| n > 0) {
                        flag.store(true, std::sync::atomic::Ordering::Release);
                    }
                    let _ = std::io::Write::write_all(&mut stream, &[0]);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        });
        (received, handle)
    }

    fn assert_runtime_rejected(
        runtime: std::path::PathBuf,
        socket: &std::path::Path,
        uid: u32,
        gid: u32,
        message: &str,
    ) {
        let (heard, thread) = spawn_one_shot_listener(socket);
        let user = super::User { uid, gid, runtime };
        assert_eq!(super::hand_over(&user, super::UNLOCK, &[b"secret"]), None);
        thread.join().expect("listener joins");
        assert!(
            !heard.load(std::sync::atomic::Ordering::Acquire),
            "{message}"
        );
    }

    #[test]
    fn hand_over_rejects_insecure_and_symlinked_runtime_dir() {
        let directory = tempfile::tempdir().expect("tempdir creates");
        let uid = rustix::process::geteuid().as_raw();
        let gid = rustix::process::getegid().as_raw();

        let wide_runtime = directory.path().join("wide");
        let wide_socket = super::socket_path(&wide_runtime);
        std::fs::create_dir_all(wide_socket.parent().expect("socket parent"))
            .expect("wide socket dir creates");
        std::fs::set_permissions(&wide_runtime, std::fs::Permissions::from_mode(0o755))
            .expect("wide permissions set");
        assert_runtime_rejected(
            wide_runtime,
            &wide_socket,
            uid,
            gid,
            "secret was sent through a mode 0755 runtime directory",
        );

        let target_runtime = directory.path().join("target");
        let target_socket = super::socket_path(&target_runtime);
        std::fs::create_dir_all(target_socket.parent().expect("socket parent"))
            .expect("target socket dir creates");
        std::fs::set_permissions(&target_runtime, std::fs::Permissions::from_mode(0o700))
            .expect("target permissions set");
        let link_runtime = directory.path().join("link");
        std::os::unix::fs::symlink(&target_runtime, &link_runtime).expect("symlink creates");
        assert_runtime_rejected(
            link_runtime,
            &target_socket,
            uid,
            gid,
            "secret was sent through a symlinked runtime directory",
        );
    }

    #[test]
    fn exchange_refuses_peer_with_mismatched_uid() {
        let directory = tempfile::tempdir().expect("tempdir creates");
        let socket = super::socket_path(directory.path());
        std::fs::create_dir_all(socket.parent().expect("socket parent"))
            .expect("socket dir creates");
        let (heard, listener_thread) = spawn_one_shot_listener(&socket);
        let request = super::encode(super::UNLOCK, &[b"secret"]);
        let other_uid =
            rustix::process::Uid::from_raw(rustix::process::geteuid().as_raw().wrapping_add(1));
        assert_eq!(super::exchange(&socket, other_uid, &request), None);
        listener_thread.join().expect("listener joins");
        assert!(
            !heard.load(std::sync::atomic::Ordering::Acquire),
            "secret bytes were written to a peer with mismatched UID"
        );
    }
}
