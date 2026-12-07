//! Tailscale as `tailscaled` tells it on its local socket: whether it is up,
//! the tailnet, the exit node in use and those offered; and its two
//! switches, up or down and the exit node, which only its operator may
//! turn.

use std::{
    collections::HashMap,
    ffi::OsStr,
    io,
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStrExt, net::UnixStream},
    },
    path::{Path, PathBuf},
};

use async_io::Async;
use futures_util::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, StreamExt, io::BufReader};
use rustix::fs::inotify;
use serde::Deserialize;

const HOST: &str = "local-tailscaled.sock";

fn socket() -> PathBuf {
    std::env::var_os("MERIDIAN_TAILSCALE_SOCKET").map_or_else(
        || PathBuf::from("/run/tailscale/tailscaled.sock"),
        PathBuf::from,
    )
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("tailscaled cannot be reached: {0}")]
    Unreachable(#[from] io::Error),
    #[error("tailscaled answered {status}: {body}")]
    Refused { status: u16, body: String },
    #[error("tailscaled answered what is not JSON: {0}")]
    Unreadable(#[from] serde_json::Error),
}

/// Tailscale as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tailnet {
    pub state: State,
    /// The tailnet's name, while logged in.
    pub tailnet: String,
    /// This machine's name on the tailnet.
    pub name: String,
    pub addresses: Vec<String>,
    /// The machines offering to be an exit node, by name.
    pub exit_nodes: Vec<Peer>,
    /// The id of the exit node the traffic leaves through.
    pub exit_node: Option<String>,
    pub peers_online: usize,
    /// Whether this user may switch it: its operator, or root.
    pub operator: bool,
}

impl Tailnet {
    pub fn running(&self) -> bool {
        self.state == State::Running
    }

    /// Whether the traffic leaves through an exit node.
    pub fn exiting(&self) -> bool {
        self.running() && self.exit_node.is_some()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    Running,
    Starting,
    #[default]
    Stopped,
    /// Logged out, or never logged in.
    NeedsLogin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub online: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Status {
    backend_state: String,
    #[serde(rename = "Self")]
    this: Option<PeerStatus>,
    current_tailnet: Option<CurrentTailnet>,
    #[serde(deserialize_with = "null_as_empty")]
    peer: HashMap<String, PeerStatus>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct CurrentTailnet {
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct PeerStatus {
    #[serde(rename = "ID")]
    id: String,
    host_name: String,
    #[serde(rename = "DNSName")]
    dns_name: String,
    #[serde(rename = "TailscaleIPs", deserialize_with = "null_as_empty")]
    tailscale_ips: Vec<String>,
    online: bool,
    exit_node: bool,
    exit_node_option: bool,
}

impl PeerStatus {
    fn name(&self) -> String {
        self.dns_name
            .split('.')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.host_name)
            .to_owned()
    }
}

fn null_as_empty<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Prefs {
    operator_user: String,
}

fn tailnet(status: Status, prefs: &Prefs, user: &str, root: bool) -> Tailnet {
    let state = match status.backend_state.as_str() {
        "Running" => State::Running,
        "Starting" => State::Starting,
        "NeedsLogin" | "NeedsMachineAuth" | "NoState" => State::NeedsLogin,
        _ => State::Stopped,
    };
    let mut exit_nodes: Vec<Peer> = status
        .peer
        .values()
        .filter(|peer| peer.exit_node_option || peer.exit_node)
        .map(|peer| Peer {
            id: peer.id.clone(),
            name: peer.name(),
            online: peer.online,
        })
        .collect();
    exit_nodes.sort_by_cached_key(|peer| peer.name.to_lowercase());
    let this = status.this.unwrap_or_default();
    Tailnet {
        state,
        tailnet: status.current_tailnet.unwrap_or_default().name,
        name: this.name(),
        addresses: this.tailscale_ips,
        exit_node: status
            .peer
            .values()
            .find(|peer| peer.exit_node)
            .map(|peer| peer.id.clone()),
        exit_nodes,
        peers_online: status.peer.values().filter(|peer| peer.online).count(),
        operator: root || (!prefs.operator_user.is_empty() && prefs.operator_user == user),
    }
}

/// Tailscale as it is now, or `None` without `tailscaled`.
pub async fn read() -> Option<Tailnet> {
    let status = request("GET", "/localapi/v0/status", None).await;
    let status = match status.and_then(|body| Ok(serde_json::from_slice(&body)?)) {
        Ok(status) => status,
        Err(Error::Unreachable(_)) => return None,
        Err(error) => {
            tracing::warn!("{error}");
            return None;
        }
    };
    let prefs = request("GET", "/localapi/v0/prefs", None)
        .await
        .and_then(|body| Ok(serde_json::from_slice(&body)?))
        .unwrap_or_default();
    Some(tailnet(
        status,
        &prefs,
        &user_name().unwrap_or_default(),
        rustix::process::getuid().is_root(),
    ))
}

/// Brings Tailscale up or down.
///
/// # Errors
/// When `tailscaled` cannot be reached, or refuses a user not its operator.
pub async fn set_running(on: bool) -> Result<(), Error> {
    edit(&serde_json::json!({ "WantRunning": on, "WantRunningSet": true })).await
}

/// Sends the traffic out through the exit node `id`, or through none.
///
/// # Errors
/// As [`set_running`].
pub async fn use_exit_node(id: Option<&str>) -> Result<(), Error> {
    edit(&serde_json::json!({
        "ExitNodeID": id.unwrap_or_default(),
        "ExitNodeIDSet": true,
        "ExitNodeIP": "",
        "ExitNodeIPSet": true,
    }))
    .await
}

async fn edit(prefs: &serde_json::Value) -> Result<(), Error> {
    request("PATCH", "/localapi/v0/prefs", Some(&prefs.to_string()))
        .await
        .map(drop)
}

async fn connect() -> io::Result<Async<UnixStream>> {
    Async::<UnixStream>::connect(socket()).await
}

fn user_name() -> Option<String> {
    meridian_desktop::system::account_of(rustix::process::getuid().as_raw())
        .map(|account| account.login)
}

/// The head of a request to `path`. HTTP/1.0, so that the body comes
/// unchunked and ends with the connection.
fn head(method: &str, path: &str, length: usize) -> String {
    format!("{method} {path} HTTP/1.0\r\nHost: {HOST}\r\nContent-Length: {length}\r\n\r\n")
}

async fn request(method: &str, path: &str, body: Option<&str>) -> Result<Vec<u8>, Error> {
    let mut connection = connect().await?;
    let body = body.unwrap_or_default();
    let request = head(method, path, body.len()) + body;
    connection.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    connection.read_to_end(&mut answer).await?;
    let (status, body) = split(&answer);
    if (200..300).contains(&status) {
        Ok(body.to_vec())
    } else {
        Err(Error::Refused {
            status,
            body: String::from_utf8_lossy(body).trim().to_owned(),
        })
    }
}

fn split(answer: &[u8]) -> (u16, &[u8]) {
    let end = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map_or(answer.len(), |at| at + 4);
    let status = std::str::from_utf8(&answer[..end])
        .ok()
        .and_then(|head| head.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .unwrap_or(0);
    (status, &answer[end..])
}

/// Each time Tailscale may have changed: as `tailscaled` comes and goes,
/// and whatever it says changed while it runs.
pub struct Changes {
    socket: PathBuf,
    made: Option<SocketWatch>,
    stage: Stage,
}

const WATCH_MASK: inotify::WatchFlags = inotify::WatchFlags::CREATE
    .union(inotify::WatchFlags::MOVED_TO)
    .union(inotify::WatchFlags::DELETE_SELF)
    .union(inotify::WatchFlags::MOVE_SELF);

struct SocketWatch {
    fd: Async<OwnedFd>,
    wd: Option<i32>,
    watched: Option<PathBuf>,
}

enum Stage {
    Tell,
    Listen,
    Notices {
        lines: futures_util::io::Lines<BufReader<Async<UnixStream>>>,
        in_head: bool,
    },
    Gone,
}

/// Follows `tailscaled`, for as long as what this returns is kept.
pub fn follow() -> Changes {
    follow_at(socket())
}

fn follow_at(socket: PathBuf) -> Changes {
    let made = SocketWatch::new(&socket)
        .inspect_err(|error| tracing::debug!("tailscaled's socket is not followed: {error}"))
        .ok();
    Changes {
        socket,
        made,
        stage: Stage::Tell,
    }
}

fn socket_folder(socket: &Path) -> &Path {
    match socket.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ if socket.is_absolute() => Path::new("/"),
        _ => Path::new("."),
    }
}

fn watch_target(folder: &Path) -> &Path {
    folder
        .ancestors()
        .find(|above| !above.as_os_str().is_empty() && above.is_dir())
        .unwrap_or_else(|| {
            if folder.is_absolute() {
                Path::new("/")
            } else {
                Path::new(".")
            }
        })
}

impl SocketWatch {
    fn new(socket: &Path) -> io::Result<Self> {
        let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        let mut watch = Self {
            fd: Async::new(fd)?,
            wd: None,
            watched: None,
        };
        watch.arm(socket, true, true);
        Ok(watch)
    }

    fn remove_watch(&self, wd: i32) {
        if let Err(error) = inotify::remove_watch(self.fd.get_ref(), wd)
            && error != rustix::io::Errno::INVAL
        {
            tracing::debug!("removing old tailscale watch failed: {error}");
        }
    }

    fn arm(&mut self, socket: &Path, force: bool, old_ignored: bool) -> bool {
        let folder = socket_folder(socket);
        let desired = watch_target(folder);
        if !force && self.watched.as_deref() == Some(desired) && self.wd.is_some() {
            return false;
        }
        let old_wd = self.wd.take();
        self.watched = None;
        let mut attached_folder = false;
        for above in folder.ancestors() {
            let candidate = if above.as_os_str().is_empty() {
                Path::new(".")
            } else {
                above
            };
            match inotify::add_watch(self.fd.get_ref(), candidate, WATCH_MASK) {
                Ok(wd) => {
                    self.wd = Some(wd);
                    self.watched = Some(candidate.to_owned());
                    attached_folder = candidate == folder;
                    break;
                }
                Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => {}
                Err(error) => {
                    tracing::debug!(
                        "tailscaled's folder {} is not watched: {error}",
                        candidate.display()
                    );
                    break;
                }
            }
        }
        if let Some(old) = old_wd
            && !old_ignored
            && self.wd != Some(old)
        {
            self.remove_watch(old);
        }
        attached_folder
    }

    fn poll_socket(&mut self, socket: &Path) -> bool {
        let folder = socket_folder(socket);
        let watching_folder = self.watched.as_deref() == Some(folder);
        let name = socket.file_name();
        let mut room = [std::mem::MaybeUninit::uninit(); 4096];
        let mut events = inotify::Reader::new(self.fd.get_ref(), &mut room);
        let mut seen_socket = false;
        let mut watch_lost = false;
        let mut old_ignored = false;
        let mut overflowed = false;
        loop {
            let event = match events.next() {
                Ok(event) => event,
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => break,
            };
            let flags = event.events();
            if flags.contains(inotify::ReadFlags::IGNORED) && Some(event.wd()) == self.wd {
                watch_lost = true;
                old_ignored = true;
            }
            if flags.intersects(inotify::ReadFlags::DELETE_SELF | inotify::ReadFlags::MOVE_SELF) {
                watch_lost = true;
            }
            if flags.contains(inotify::ReadFlags::QUEUE_OVERFLOW) {
                overflowed = true;
            }
            if watching_folder
                && event
                    .file_name()
                    .is_some_and(|made| Some(OsStr::from_bytes(made.to_bytes())) == name)
            {
                seen_socket = true;
            }
        }
        let rearmed_folder = self.arm(socket, watch_lost || overflowed, old_ignored);
        seen_socket || overflowed || (rearmed_folder && socket.symlink_metadata().is_ok())
    }
}

impl Changes {
    /// Waits for the next time Tailscale may have changed; none once that
    /// can no longer be told.
    pub async fn next(&mut self) -> Option<()> {
        loop {
            match &mut self.stage {
                Stage::Tell => {
                    self.stage = Stage::Listen;
                    return Some(());
                }
                Stage::Listen => {
                    // What was made before is behind this connection.
                    if let Some(watch) = &mut self.made {
                        watch.poll_socket(&self.socket);
                    }
                    self.stage = match listen(&self.socket).await {
                        Ok(lines) => Stage::Notices {
                            lines,
                            in_head: true,
                        },
                        Err(_) => Stage::Gone,
                    };
                }
                // Once the head is in, notices come of every change, but none
                // of one made while it connected, so its end is told too.
                Stage::Notices { lines, in_head } => {
                    let Some(Ok(line)) = lines.next().await else {
                        self.stage = Stage::Gone;
                        return Some(());
                    };
                    *in_head = *in_head && !line.trim_end().is_empty();
                    if !*in_head {
                        return Some(());
                    }
                }
                Stage::Gone => {
                    let made = self.made.as_ref().filter(|watch| watch.wd.is_some())?;
                    if made.fd.readable().await.is_err() {
                        self.made = None;
                        return None;
                    }
                    if self
                        .made
                        .as_mut()
                        .is_some_and(|watch| watch.poll_socket(&self.socket))
                    {
                        self.stage = Stage::Tell;
                    }
                }
            }
        }
    }
}

async fn listen(
    socket: &Path,
) -> io::Result<futures_util::io::Lines<BufReader<Async<UnixStream>>>> {
    let mut connection = Async::<UnixStream>::connect(socket).await?;
    let request = head("GET", "/localapi/v0/watch-ipn-bus?mask=0", 0);
    connection.write_all(request.as_bytes()).await?;
    Ok(BufReader::new(connection).lines())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{
        "BackendState": "Running",
        "Self": {"ID": "n1", "HostName": "fedora", "DNSName": "desk.tail1234.ts.net.",
                 "TailscaleIPs": ["100.64.0.1", "fd7a:115c:a1e0::1"], "Online": true},
        "CurrentTailnet": {"Name": "someone@example.com", "MagicDNSSuffix": "tail1234.ts.net"},
        "Peer": {
            "k1": {"ID": "n2", "HostName": "router", "DNSName": "home-router.tail1234.ts.net.",
                   "Online": true, "ExitNode": true, "ExitNodeOption": true},
            "k2": {"ID": "n3", "HostName": "phone", "DNSName": "phone.tail1234.ts.net.",
                   "Online": false, "ExitNode": false, "ExitNodeOption": false},
            "k3": {"ID": "n4", "HostName": "vps", "DNSName": "",
                   "Online": true, "ExitNode": false, "ExitNodeOption": true}
        }
    }"#;

    fn read(status: &str, operator: &str) -> Tailnet {
        let prefs = Prefs {
            operator_user: operator.to_owned(),
        };
        tailnet(
            serde_json::from_str(status).expect("a status"),
            &prefs,
            "alex",
            false,
        )
    }

    #[test]
    fn the_exit_node_in_use_and_those_offered_are_read() {
        let tailnet = read(STATUS, "alex");
        assert!(tailnet.exiting());
        assert_eq!(tailnet.exit_node.as_deref(), Some("n2"));
        let offered: Vec<&str> = tailnet.exit_nodes.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(offered, ["home-router", "vps"]);
        assert_eq!(tailnet.name, "desk");
        assert_eq!(tailnet.addresses, ["100.64.0.1", "fd7a:115c:a1e0::1"]);
        assert_eq!(tailnet.tailnet, "someone@example.com");
        assert_eq!(tailnet.peers_online, 2);
        assert!(tailnet.operator);
    }

    #[test]
    fn without_an_exit_node_traffic_does_not_leave_through_tailscale() {
        let tailnet = read(
            &STATUS.replace("\"ExitNode\": true", "\"ExitNode\": false"),
            "",
        );
        assert!(tailnet.running());
        assert!(!tailnet.exiting());
        assert!(!tailnet.operator);
    }

    #[test]
    fn stopped_it_does_not_exit_through_the_node_it_keeps() {
        let tailnet = read(&STATUS.replace("\"Running\"", "\"Stopped\""), "alex");
        assert_eq!(tailnet.state, State::Stopped);
        assert!(!tailnet.exiting());
    }

    #[test]
    fn logged_out_it_needs_a_login() {
        let tailnet = read(
            r#"{"BackendState": "NeedsLogin", "TailscaleIPs": null,
                "Self": {"HostName": "desk", "DNSName": "", "TailscaleIPs": null},
                "CurrentTailnet": null, "Peer": null}"#,
            "",
        );
        assert_eq!(tailnet.state, State::NeedsLogin);
        assert_eq!(tailnet.name, "desk");
    }

    #[test]
    fn tailscaled_is_followed_as_it_starts_tells_and_stops() {
        use std::{
            future::Future,
            io::{BufRead, Write},
            os::unix::net::UnixListener,
            task::{Context, Waker},
        };

        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("tailscaled.sock");
        let mut changes = follow_at(socket.clone());
        assert_eq!(async_io::block_on(changes.next()), Some(()));
        // Not running, it is waited for.
        let listening = {
            let mut started = std::pin::pin!(changes.next());
            let polled = started
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
            assert!(polled.is_pending());
            let listening = UnixListener::bind(&socket).unwrap();
            assert_eq!(async_io::block_on(started), Some(()));
            listening
        };
        let (notice, told) = std::sync::mpsc::channel::<()>();
        let tailscaled = std::thread::spawn(move || {
            let (mut connection, _) = listening.accept().unwrap();
            let mut asked = String::new();
            std::io::BufReader::new(&connection)
                .read_line(&mut asked)
                .unwrap();
            assert!(asked.starts_with("GET /localapi/v0/watch-ipn-bus"));
            connection.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
            told.recv().unwrap();
            connection.write_all(b"{}\n").unwrap();
        });
        notice.send(()).unwrap();
        assert_eq!(async_io::block_on(changes.next()), Some(()), "the notice");
        tailscaled.join().unwrap();
        assert_eq!(async_io::block_on(changes.next()), Some(()), "its end");
    }

    #[test]
    fn an_answer_is_split_into_its_status_and_body() {
        let (status, body) = split(b"HTTP/1.0 403 Forbidden\r\nX: y\r\n\r\naccess denied\n");
        assert_eq!(status, 403);
        assert_eq!(body, b"access denied\n");
    }

    fn serve_one_notice(
        listening: std::os::unix::net::UnixListener,
    ) -> std::thread::JoinHandle<()> {
        use std::io::{BufRead, Write};

        std::thread::spawn(move || {
            let (mut connection, _) = listening.accept().expect("accept");
            let mut asked = String::new();
            std::io::BufReader::new(&connection)
                .read_line(&mut asked)
                .expect("read request");
            assert!(asked.starts_with("GET /localapi/v0/watch-ipn-bus"));
            connection
                .write_all(b"HTTP/1.0 200 OK\r\n\r\n{}\n")
                .expect("write notice");
        })
    }

    fn wait_within<F: std::future::Future + Unpin>(
        future: F,
        timeout: std::time::Duration,
    ) -> Result<F::Output, ()> {
        use futures_util::future::{Either, select};

        async_io::block_on(async {
            match select(future, async_io::Timer::after(timeout)).await {
                Either::Left((value, _)) => Ok(value),
                Either::Right(_) => Err(()),
            }
        })
    }

    #[test]
    fn changes_follows_socket_when_runtime_folder_is_created_later() {
        use std::{
            future::Future,
            os::unix::net::UnixListener,
            task::{Context, Waker},
            time::Duration,
        };

        let folder = tempfile::tempdir().expect("temp dir");
        let runtime = folder.path().join("tailscale");
        let socket = runtime.join("tailscaled.sock");
        let mut changes = follow_at(socket.clone());
        assert_eq!(async_io::block_on(changes.next()), Some(()));

        let listening = {
            let mut waiting = std::pin::pin!(changes.next());
            let polled = waiting
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
            assert!(polled.is_pending());

            std::fs::create_dir(&runtime).expect("create runtime dir");
            let listening = UnixListener::bind(&socket).expect("bind socket");
            assert_eq!(wait_within(waiting, Duration::from_secs(1)), Ok(Some(())));
            listening
        };

        let server = serve_one_notice(listening);
        assert_eq!(
            wait_within(std::pin::pin!(changes.next()), Duration::from_secs(1)),
            Ok(Some(()))
        );
        server.join().expect("server thread");
    }

    #[test]
    fn changes_recovers_after_runtime_folder_is_removed_and_recreated() {
        use std::{
            future::Future,
            os::unix::net::UnixListener,
            task::{Context, Waker},
            time::Duration,
        };

        let folder = tempfile::tempdir().expect("temp dir");
        let runtime = folder.path().join("tailscale");
        std::fs::create_dir(&runtime).expect("create runtime dir");
        let socket = runtime.join("tailscaled.sock");

        let first = serve_one_notice(UnixListener::bind(&socket).expect("bind first"));
        let mut changes = follow_at(socket.clone());
        assert_eq!(async_io::block_on(changes.next()), Some(()));
        assert_eq!(
            wait_within(std::pin::pin!(changes.next()), Duration::from_secs(1)),
            Ok(Some(()))
        );
        assert_eq!(
            wait_within(std::pin::pin!(changes.next()), Duration::from_secs(1)),
            Ok(Some(()))
        );
        first.join().expect("first server");
        assert_eq!(
            wait_within(std::pin::pin!(changes.next()), Duration::from_secs(1)),
            Ok(Some(()))
        );

        std::fs::remove_dir_all(&runtime).expect("remove runtime dir");

        let second_listener = {
            let mut waiting = std::pin::pin!(changes.next());
            let polled = waiting
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
            assert!(polled.is_pending());

            std::fs::create_dir(&runtime).expect("recreate runtime dir");
            let second_listener = UnixListener::bind(&socket).expect("bind second");
            assert_eq!(wait_within(waiting, Duration::from_secs(1)), Ok(Some(())));
            second_listener
        };

        let second = serve_one_notice(second_listener);
        assert_eq!(
            wait_within(std::pin::pin!(changes.next()), Duration::from_secs(1)),
            Ok(Some(()))
        );
        second.join().expect("second server");
    }
}
