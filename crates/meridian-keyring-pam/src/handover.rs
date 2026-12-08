//! The hand-over itself: a request to the daemon's control socket, reached
//! through verified non-symlink directory and socket descriptors and checked
//! against the target user's peer credentials before sending any secret. It
//! waits a bounded time and gives up silently.

use std::{
    os::fd::{AsRawFd, OwnedFd},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{CWD, FileType, Mode, OFlags, fstat, openat},
    io::Errno,
    net::{
        AddressFamily, RecvFlags, SendFlags, SocketAddrUnix, SocketFlags, SocketType, connect,
        recv, send, socket_with, sockopt,
    },
    process::Uid,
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
    pub runtime: PathBuf,
}

fn open_runtime_dir(path: &Path, uid: u32) -> Option<OwnedFd> {
    if !path.is_absolute() {
        return None;
    }
    let fd = openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let stat = fstat(&fd).ok()?;
    let valid = FileType::from_raw_mode(stat.st_mode) == FileType::Directory
        && stat.st_uid == uid
        && (stat.st_mode & 0o777) == 0o700;
    valid.then_some(fd)
}

/// Whether `path` is a real directory owned by `uid` with mode `0700`.
pub fn valid_runtime_dir(path: &Path, uid: u32) -> bool {
    open_runtime_dir(path, uid).is_some()
}

fn open_subdir(dir: &OwnedFd, name: &str, uid: u32) -> Result<OwnedFd, Errno> {
    let fd = openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let stat = fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory || stat.st_uid != uid {
        return Err(Errno::ACCESS);
    }
    Ok(fd)
}

fn open_control_socket(runtime: &OwnedFd, uid: u32) -> Result<OwnedFd, Errno> {
    let meridian = open_subdir(runtime, "meridian", uid)?;
    let keyring = open_subdir(&meridian, "keyring", uid)?;
    let control = openat(
        &keyring,
        "control",
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let stat = fstat(&control)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Socket || stat.st_uid != uid {
        return Err(Errno::ACCESS);
    }
    Ok(control)
}

/// Sends `operation` with `fields` to `user`'s keyring; the daemon's
/// one-byte answer, if it gave one in time.
pub fn hand_over(user: &User, operation: u8, fields: &[&[u8]]) -> Option<u8> {
    let runtime = open_runtime_dir(&user.runtime, user.uid)?;
    let request = encode(operation, fields);
    let fd = connect_within(&runtime, user.uid, Instant::now() + CONNECT_WITHIN)?;
    exchange(&fd, Uid::from_raw(user.uid), &request)
}

fn try_connect(control: &OwnedFd, deadline: Instant) -> Option<OwnedFd> {
    let path = format!("/proc/self/fd/{}", control.as_raw_fd());
    let address = SocketAddrUnix::new(path.as_bytes()).ok()?;
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .ok()?;
    match connect(&fd, &address) {
        Ok(()) => Some(fd),
        Err(Errno::INPROGRESS)
            if wait_ready(&fd, PollFlags::OUT, deadline)
                && sockopt::socket_error(&fd) == Ok(Ok(())) =>
        {
            Some(fd)
        }
        Err(_) => None,
    }
}

fn connect_within(runtime: &OwnedFd, uid: u32, deadline: Instant) -> Option<OwnedFd> {
    loop {
        match open_control_socket(runtime, uid) {
            Ok(control) => {
                if let Some(fd) = try_connect(&control, deadline) {
                    return Some(fd);
                }
            }
            Err(Errno::NOENT) => {}
            Err(_) => return None,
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

fn exchange(fd: &OwnedFd, expected_uid: Uid, request: &[u8]) -> Option<u8> {
    let peer = sockopt::socket_peercred(fd).ok()?;
    if peer.uid != expected_uid {
        return None;
    }
    let deadline = Instant::now() + ANSWER_WITHIN;
    send_all_within(fd, request, deadline)
        .then(|| recv_byte_within(fd, deadline))
        .flatten()
}

#[cfg(test)]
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
        message: &str,
    ) {
        let (heard, thread) = spawn_one_shot_listener(socket);
        let user = super::User { uid, runtime };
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
            "secret was sent through a symlinked runtime directory",
        );
    }

    #[test]
    fn exchange_refuses_peer_with_mismatched_uid() {
        let directory = tempfile::tempdir().expect("tempdir creates");
        let uid = rustix::process::geteuid().as_raw();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("runtime permissions set");
        let socket = super::socket_path(directory.path());
        std::fs::create_dir_all(socket.parent().expect("socket parent"))
            .expect("socket dir creates");
        let (heard, listener_thread) = spawn_one_shot_listener(&socket);
        let request = super::encode(super::UNLOCK, &[b"secret"]);
        let runtime =
            super::open_runtime_dir(directory.path(), uid).expect("valid runtime directory");
        let fd = super::connect_within(
            &runtime,
            uid,
            std::time::Instant::now() + super::CONNECT_WITHIN,
        )
        .expect("connects via verified descriptor");
        let other_uid = rustix::process::Uid::from_raw(uid.wrapping_add(1));
        assert_eq!(super::exchange(&fd, other_uid, &request), None);
        drop(fd);
        listener_thread.join().expect("listener joins");
        assert!(
            !heard.load(std::sync::atomic::Ordering::Acquire),
            "secret bytes were written to a peer with mismatched UID"
        );
    }

    #[test]
    fn hand_over_rejects_symlinked_subdirectories_and_socket() {
        let directory = tempfile::tempdir().expect("tempdir creates");
        let uid = rustix::process::geteuid().as_raw();

        let outside = directory.path().join("outside");
        std::fs::create_dir_all(outside.join("keyring")).expect("outside dir creates");

        let runtime_meridian_link = directory.path().join("rt-meridian");
        std::fs::create_dir(&runtime_meridian_link).expect("runtime creates");
        std::fs::set_permissions(
            &runtime_meridian_link,
            std::fs::Permissions::from_mode(0o700),
        )
        .expect("runtime permissions set");
        std::os::unix::fs::symlink(&outside, runtime_meridian_link.join("meridian"))
            .expect("meridian symlink creates");
        assert_runtime_rejected(
            runtime_meridian_link,
            &outside.join("keyring").join("control"),
            uid,
            "secret was sent through a symlinked meridian directory",
        );

        let runtime_keyring_link = directory.path().join("rt-keyring");
        std::fs::create_dir_all(runtime_keyring_link.join("meridian"))
            .expect("runtime/meridian creates");
        std::fs::set_permissions(
            &runtime_keyring_link,
            std::fs::Permissions::from_mode(0o700),
        )
        .expect("runtime permissions set");
        let outside_keyring = directory.path().join("outside-keyring");
        std::fs::create_dir(&outside_keyring).expect("outside keyring creates");
        std::os::unix::fs::symlink(
            &outside_keyring,
            runtime_keyring_link.join("meridian").join("keyring"),
        )
        .expect("keyring symlink creates");
        assert_runtime_rejected(
            runtime_keyring_link,
            &outside_keyring.join("control"),
            uid,
            "secret was sent through a symlinked keyring directory",
        );

        let runtime_socket_link = directory.path().join("rt-socket");
        std::fs::create_dir_all(runtime_socket_link.join("meridian").join("keyring"))
            .expect("runtime/meridian/keyring creates");
        std::fs::set_permissions(&runtime_socket_link, std::fs::Permissions::from_mode(0o700))
            .expect("runtime permissions set");
        let outside_socket = directory.path().join("outside-control");
        std::os::unix::fs::symlink(
            &outside_socket,
            runtime_socket_link
                .join("meridian")
                .join("keyring")
                .join("control"),
        )
        .expect("control symlink creates");
        assert_runtime_rejected(
            runtime_socket_link,
            &outside_socket,
            uid,
            "secret was sent through a symlinked control socket",
        );
    }
}
