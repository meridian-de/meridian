//! A loopback HTTP/1.1 server for tests: each connection answers one
//! request, as the route says, and closes.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
};

/// One request as the server saw it.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) path: String,
    /// Header names in lowercase.
    pub(crate) headers: HashMap<String, String>,
}

/// What the server answers.
pub(crate) enum Reply {
    /// `body`, honoring `Range` requests when `ranges` is true.
    Bytes {
        body: Arc<[u8]>,
        ranges: bool,
    },
    Status(u16),
    Redirect(String),
    /// Closes the connection without answering.
    Reset,
}

pub(crate) struct Loopback {
    pub(crate) base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Loopback {
    pub(crate) fn serve(route: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let base = format!("http://{}", listener.local_addr().expect("its address"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let route = Arc::new(route);
        let log = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let route = Arc::clone(&route);
                let log = Arc::clone(&log);
                thread::spawn(move || answer(stream, &*route, &log));
            }
        });
        Self { base, seen }
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("request log").clone()
    }
}

fn answer(mut stream: TcpStream, route: &dyn Fn(&Seen) -> Reply, log: &Mutex<Vec<Seen>>) {
    let Some(request) = read_request(&stream) else {
        return;
    };
    log.lock().expect("request log").push(request.clone());
    let reply = match route(&request) {
        Reply::Bytes { body, ranges } => bytes_reply(&body, ranges, &request),
        Reply::Status(status) => {
            format!("HTTP/1.1 {status} Status\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .into_bytes()
        }
        Reply::Redirect(location) => format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .into_bytes(),
        Reply::Reset => return,
    };
    // The client may hang up mid-answer, as a dropped reader does.
    stream.write_all(&reply).ok();
}

fn read_request(stream: &TcpStream) -> Option<Seen> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let path = line.split_whitespace().nth(1)?.to_owned();
    let mut headers = HashMap::new();
    loop {
        line.clear();
        reader.read_line(&mut line).ok()?;
        let header = line.trim_end();
        if header.is_empty() {
            return Some(Seen { path, headers });
        }
        let (name, value) = header.split_once(':')?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
    }
}

fn bytes_reply(body: &[u8], ranges: bool, request: &Seen) -> Vec<u8> {
    let total = body.len();
    let range = request
        .headers
        .get("range")
        .filter(|_| ranges)
        .and_then(|range| range.strip_prefix("bytes="))
        .and_then(|range| range.split_once('-'))
        .and_then(|(start, end)| {
            let start: usize = start.parse().ok()?;
            let end = if end.is_empty() {
                total.checked_sub(1)?
            } else {
                end.parse::<usize>().ok()?.min(total.checked_sub(1)?)
            };
            Some((start, end))
        });
    let (head, slice) = match range {
        Some((start, _)) if start >= total => (
            format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\n"
            ),
            &[][..],
        ),
        Some((start, end)) => (
            format!(
                "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\n",
                end + 1 - start
            ),
            &body[start..=end],
        ),
        None => (
            format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\n"),
            body,
        ),
    };
    [head.as_bytes(), b"Connection: close\r\n\r\n", slice].concat()
}
