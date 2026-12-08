//! A `tailscaled` of a test's own, on the socket the session's programs
//! look for it at: it answers with the status the test gives, keeps the
//! edits asked of it, and tells those watching whenever either changes.

use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use crate::Session;

const WATCHING: &[u8] = b"HTTP/1.0 200 OK\r\n\r\n";

#[derive(Default)]
struct Shared {
    status: String,
    reads: usize,
    prefs: String,
    edits: Vec<String>,
    refusing: bool,
    watchers: Vec<UnixStream>,
    held: Option<Vec<UnixStream>>,
}

impl Shared {
    fn tell(&mut self) {
        self.watchers
            .retain_mut(|watcher| watcher.write_all(b"{}\n").is_ok());
    }
}

pub struct Tailscaled {
    path: PathBuf,
    shared: Arc<Mutex<Shared>>,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Tailscaled {
    /// Answers with `status`, the JSON of `/localapi/v0/status`; this user
    /// its operator if `operator`.
    pub fn start(session: &Session, status: &str, operator: bool) -> Self {
        Self::started(session, status, operator, None)
    }

    /// As [`Tailscaled::start`], leaving those who come to watch unanswered
    /// and untold until [`Tailscaled::let_watchers_in`].
    pub fn start_holding_watchers(session: &Session, status: &str, operator: bool) -> Self {
        Self::started(session, status, operator, Some(Vec::new()))
    }

    fn started(
        session: &Session,
        status: &str,
        operator: bool,
        held: Option<Vec<UnixStream>>,
    ) -> Self {
        Self::bind_at(
            session.runtime().join("tailscaled.sock"),
            status,
            operator,
            held,
        )
    }

    fn bind_at(path: PathBuf, status: &str, operator: bool, held: Option<Vec<UnixStream>>) -> Self {
        let listener = UnixListener::bind(&path).expect("the socket bound");
        let user = std::env::var("USER").unwrap_or_default();
        let shared = Arc::new(Mutex::new(Shared {
            status: status.to_owned(),
            prefs: format!(
                r#"{{"OperatorUser": "{}"}}"#,
                if operator { user.as_str() } else { "" }
            ),
            held,
            ..Shared::default()
        }));
        let serving = Arc::clone(&shared);
        let stopping = Arc::new(AtomicBool::new(false));
        let accept_stopping = Arc::clone(&stopping);
        let thread = thread::spawn(move || {
            for stream in listener.incoming() {
                if accept_stopping.load(Ordering::Acquire) {
                    break;
                }
                let Ok(stream) = stream else {
                    return;
                };
                let shared = Arc::clone(&serving);
                thread::spawn(move || answer(stream, &shared));
            }
        });
        Self {
            path,
            shared,
            stopping,
            thread: Some(thread),
        }
    }

    /// Answers with `status` from now on, and tells those watching.
    pub fn set_status(&self, status: &str) {
        let mut shared = self.shared.lock().expect("not poisoned");
        status.clone_into(&mut shared.status);
        shared.tell();
    }

    /// Answers those held back from watching, and tells them from now on.
    pub fn let_watchers_in(&self) {
        let mut shared = self.shared.lock().expect("not poisoned");
        for mut watcher in shared.held.take().unwrap_or_default() {
            if watcher.write_all(WATCHING).is_ok() {
                shared.watchers.push(watcher);
            }
        }
    }

    /// How many times the status was read.
    pub fn reads(&self) -> usize {
        self.shared.lock().expect("not poisoned").reads
    }

    /// Refuses the edits asked from now on, as `tailscaled` does those of
    /// a user not its operator, telling nobody.
    pub fn refuse_edits(&self) {
        self.shared.lock().expect("not poisoned").refusing = true;
    }

    /// The bodies of the edits asked, in order.
    pub fn edits(&self) -> Vec<String> {
        self.shared.lock().expect("not poisoned").edits.clone()
    }
}

impl Drop for Tailscaled {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        let _ = UnixStream::connect(&self.path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.path);
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        shared.watchers.clear();
        shared.held = None;
    }
}

fn answer(stream: UnixStream, shared: &Mutex<Shared>) {
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line.trim_end().is_empty() {
            break;
        }
        head.push(line);
    }
    let length = head
        .iter()
        .find_map(|line| line.strip_prefix("Content-Length:"))
        .and_then(|length| length.trim().parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let mut stream = reader.into_inner();
    let request: Vec<&str> = head
        .first()
        .map(|line| line.split_whitespace().collect())
        .unwrap_or_default();
    let mut shared = shared.lock().expect("not poisoned");
    let reply = match request.as_slice() {
        ["GET", path, ..] if path.starts_with("/localapi/v0/watch-ipn-bus") => {
            if let Some(held) = &mut shared.held {
                held.push(stream);
            } else if stream.write_all(WATCHING).is_ok() {
                shared.watchers.push(stream);
            }
            return;
        }
        ["GET", "/localapi/v0/status", ..] => {
            shared.reads += 1;
            shared.status.clone()
        }
        ["GET", "/localapi/v0/prefs", ..] => shared.prefs.clone(),
        ["PATCH", "/localapi/v0/prefs", ..] if shared.refusing => {
            let _ = stream.write_all(b"HTTP/1.0 403 Forbidden\r\n\r\naccess denied\n");
            return;
        }
        ["PATCH", "/localapi/v0/prefs", ..] => {
            shared
                .edits
                .push(String::from_utf8_lossy(&body).into_owned());
            shared.tell();
            shared.prefs.clone()
        }
        _ => {
            let _ = stream.write_all(b"HTTP/1.0 404 Not Found\r\n\r\n");
            return;
        }
    };
    drop(shared);
    let _ = write!(
        stream,
        "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
        reply.len()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_tailscaled_stops_its_accept_thread() {
        let dir = tempfile::tempdir().expect("temp dir");
        let socket = dir.path().join("tailscaled.sock");
        let server = Tailscaled::bind_at(socket.clone(), "{}", false, None);
        let shared = Arc::downgrade(&server.shared);
        assert!(shared.strong_count() >= 2);
        drop(server);
        assert_eq!(
            shared.strong_count(),
            0,
            "accept thread still holds Tailscaled shared state after drop"
        );
        assert!(!socket.exists());
    }
}
