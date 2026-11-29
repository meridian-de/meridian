//! Connections to mail servers: a server as its URL says, reached over TLS
//! from the start or upgraded to it, its certificate checked as the system
//! trusts certificates; lines read off it; and the servers a domain's SRV
//! records name.

#![expect(
    unsafe_code,
    reason = "the C library's resolver is called for SRV records"
)]

use std::{
    future::Future,
    net::{TcpStream, ToSocketAddrs},
    pin::pin,
    sync::{Arc, OnceLock},
    time::Duration,
};

use async_io::Async;
use futures_rustls::{TlsConnector, client::TlsStream, rustls};
use futures_util::{
    AsyncReadExt, AsyncWriteExt,
    future::{Either, select},
};

/// How long a server has to answer before it is given up on.
pub const ANSWER_WITHIN: Duration = Duration::from_mins(1);
/// The longest line a server may send, far past any greeting or reply.
const LONGEST_LINE: usize = 1 << 20;

/// How a connection is kept private.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    /// TLS from the first byte.
    Tls,
    /// Plain text, upgraded to TLS before anything else is said.
    StartTls,
    /// Plain text throughout, only ever to this machine.
    Plain,
}

/// A mail server, as `imaps://host:993`, `imap://host:143` (upgraded),
/// `smtps://host:465` or `smtp://host:587` (upgraded); `+plain` after the
/// scheme, `imap+plain://`, keeps one on this machine in plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

/// Why a server could not be talked to.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Network(#[from] std::io::Error),
    #[error("the server did not answer in time")]
    TimedOut,
    #[error("the server closed the connection")]
    Closed,
    #[error("a password is never sent unencrypted to {0}")]
    Insecure(String),
    #[error("the server sent a line longer than {LONGEST_LINE} bytes")]
    LineTooLong,
    #[error("the server sent a response longer than {0} bytes")]
    ResponseTooLong(usize),
}

impl Server {
    /// The server `url` names, for a protocol whose scheme is `scheme`,
    /// "imap" or "smtp".
    pub fn parse(url: &str, scheme: &str) -> Option<Self> {
        let (given, rest) = url.trim().split_once("://")?;
        let rest = rest.trim_end_matches('/');
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) if !host.ends_with(']') || host.starts_with('[') => {
                (host, port.parse().ok()?)
            }
            _ => (rest, 0),
        };
        let (security, default_port) = match given.strip_prefix(scheme)? {
            "s" => (Security::Tls, if scheme == "imap" { 993 } else { 465 }),
            "" => (Security::StartTls, if scheme == "imap" { 143 } else { 587 }),
            "+plain" => (Security::Plain, if scheme == "imap" { 143 } else { 25 }),
            _ => return None,
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        (!host.is_empty()).then(|| Self {
            host: host.to_owned(),
            port: if port == 0 { default_port } else { port },
            security,
        })
    }

    /// It as a URL of `scheme`.
    pub fn url(&self, scheme: &str) -> String {
        let suffix = match self.security {
            Security::Tls => "s",
            Security::StartTls => "",
            Security::Plain => "+plain",
        };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{scheme}{suffix}://{host}:{}", self.port)
    }

    fn local(&self) -> bool {
        self.host.eq_ignore_ascii_case("localhost")
            || self
                .host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    }
}

/// A connection to a server, read a line or some bytes at a time.
pub struct Line {
    stream: Stream,
    /// What was read and not yet taken.
    pub buffer: Vec<u8>,
    server: Server,
}

enum Stream {
    Plain(Async<TcpStream>),
    Tls(Box<TlsStream<Async<TcpStream>>>),
    Closed,
}

impl Line {
    /// Connects to `server`; one to be upgraded is still in plain text.
    ///
    /// # Errors
    /// When it cannot be reached, or would be talked to in plain text
    /// while it is not this machine.
    pub async fn connect(server: &Server) -> Result<Self, Error> {
        if server.security == Security::Plain && !server.local() {
            return Err(Error::Insecure(server.host.clone()));
        }
        let socket = within(ANSWER_WITHIN, reach(server.host.clone(), server.port)).await??;
        let mut line = Self {
            stream: Stream::Plain(socket),
            buffer: Vec::new(),
            server: server.clone(),
        };
        if server.security == Security::Tls {
            line.start_tls().await?;
        }
        Ok(line)
    }

    /// Upgrades the connection to TLS.
    ///
    /// # Errors
    /// When the handshake fails, as it does for a certificate not trusted.
    pub async fn start_tls(&mut self) -> Result<(), Error> {
        if !matches!(self.stream, Stream::Plain(_)) {
            return Ok(());
        }
        let name = rustls::pki_types::ServerName::try_from(self.server.host.clone())
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
        let connector = connector()?;
        let Stream::Plain(socket) = std::mem::replace(&mut self.stream, Stream::Closed) else {
            unreachable!("a plain connection is upgraded");
        };
        let tls = within(ANSWER_WITHIN, connector.connect(name, socket)).await??;
        self.stream = Stream::Tls(Box::new(tls));
        self.buffer.clear();
        Ok(())
    }

    /// Sends `bytes`.
    ///
    /// # Errors
    /// When the connection fails.
    pub async fn send(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let writing = async {
            match &mut self.stream {
                Stream::Plain(socket) => socket.write_all(bytes).await,
                Stream::Tls(tls) => {
                    tls.write_all(bytes).await?;
                    tls.flush().await
                }
                Stream::Closed => Err(closed()),
            }
        };
        within(ANSWER_WITHIN, writing).await??;
        Ok(())
    }

    /// Reads more into the buffer, waiting at most `within`.
    ///
    /// # Errors
    /// When nothing comes in time, or the connection closes or fails.
    pub async fn read_more(&mut self, limit: Duration) -> Result<(), Error> {
        let mut bytes = vec![0; 16 * 1024];
        let reading = async {
            match &mut self.stream {
                Stream::Plain(socket) => socket.read(&mut bytes).await,
                Stream::Tls(tls) => tls.read(&mut bytes).await,
                Stream::Closed => Err(closed()),
            }
        };
        let read = within(limit, reading).await??;
        if read == 0 {
            return Err(Error::Closed);
        }
        self.buffer.extend_from_slice(&bytes[..read]);
        Ok(())
    }

    /// The next line, without its line end.
    ///
    /// # Errors
    /// As [`Line::read_more`], and when the line is longer than
    /// [`LONGEST_LINE`].
    pub async fn line(&mut self) -> Result<String, Error> {
        let mut scanned = 0;
        loop {
            let found = self.buffer[scanned..]
                .windows(2)
                .position(|pair| pair == b"\r\n");
            if let Some(end) = found.map(|found| scanned + found) {
                let line: Vec<u8> = self.buffer.drain(..end + 2).take(end).collect();
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            if self.buffer.len() > LONGEST_LINE + 1 {
                return Err(Error::LineTooLong);
            }
            // A line end may start with the last byte read.
            scanned = self.buffer.len().saturating_sub(1);
            self.read_more(ANSWER_WITHIN).await?;
        }
    }

    pub async fn close(&mut self) {
        let closing = async {
            match &mut self.stream {
                Stream::Plain(socket) => socket.close().await,
                Stream::Tls(tls) => tls.close().await,
                Stream::Closed => Ok(()),
            }
        };
        if let Ok(Err(error)) = within(ANSWER_WITHIN, closing).await {
            tracing::debug!(
                "a connection to {} did not close: {error}",
                self.server.host
            );
        }
    }
}

fn closed() -> std::io::Error {
    std::io::Error::from(std::io::ErrorKind::NotConnected)
}

/// `future`, unless `limit` passes first.
pub async fn in_time<T>(limit: Duration, future: impl Future<Output = T>) -> Option<T> {
    match select(pin!(future), async_io::Timer::after(limit)).await {
        Either::Left((done, _)) => Some(done),
        Either::Right(_) => None,
    }
}

async fn within<T>(limit: Duration, future: impl Future<Output = T>) -> Result<T, Error> {
    in_time(limit, future).await.ok_or(Error::TimedOut)
}

async fn reach(host: String, port: u16) -> std::io::Result<Async<TcpStream>> {
    let addresses: Vec<_> =
        blocking::unblock(move || (host.as_str(), port).to_socket_addrs().map(Vec::from_iter))
            .await?;
    let mut failed = std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "the server's name has no addresses",
    );
    for address in addresses {
        match Async::<TcpStream>::connect(address).await {
            Ok(socket) => return Ok(socket),
            Err(error) => failed = error,
        }
    }
    Err(failed)
}

fn connector() -> std::io::Result<TlsConnector> {
    static CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    let config = CONFIG.get_or_init(|| {
        use rustls_platform_verifier::ConfigVerifierExt as _;
        rustls::ClientConfig::with_platform_verifier()
            .map(Arc::new)
            .map_err(|error| error.to_string())
    });
    match config {
        Ok(config) => Ok(TlsConnector::from(Arc::clone(config))),
        Err(error) => Err(std::io::Error::other(error.clone())),
    }
}

/// The servers `domain`'s SRV records name for `service` over TCP, the
/// likeliest first: by priority, then by weight. None when it has none or
/// the resolver cannot be asked.
pub async fn services(service: &str, domain: &str) -> Vec<(String, u16)> {
    let name = format!("_{service}._tcp.{domain}");
    blocking::unblock(move || srv(&name))
        .await
        .inspect_err(|error| tracing::debug!("no SRV records: {error}"))
        .unwrap_or_default()
}

/// RFC 1035's class of Internet records, and RFC 2782's type of SRV ones.
const CLASS_IN: libc::c_int = 1;
const TYPE_SRV: libc::c_int = 33;

unsafe extern "C" {
    fn res_query(
        name: *const libc::c_char,
        class: libc::c_int,
        kind: libc::c_int,
        answer: *mut u8,
        length: libc::c_int,
    ) -> libc::c_int;
}

fn srv(name: &str) -> Result<Vec<(String, u16)>, String> {
    let asked = std::ffi::CString::new(name).map_err(|error| error.to_string())?;
    let mut answer = vec![0_u8; 64 * 1024];
    let length = libc::c_int::try_from(answer.len()).unwrap_or(libc::c_int::MAX);
    // SAFETY: `asked` is a NUL-ended string and `answer` holds `length`
    // bytes, which is all res_query writes.
    let got = unsafe {
        res_query(
            asked.as_ptr(),
            CLASS_IN,
            TYPE_SRV,
            answer.as_mut_ptr(),
            length,
        )
    };
    let got = usize::try_from(got).map_err(|_| format!("{name} has no SRV records"))?;
    answer.truncate(got.min(answer.len()));
    let packet = simple_dns::Packet::parse(&answer).map_err(|error| error.to_string())?;
    let mut found: Vec<(u16, u16, String, u16)> = packet
        .answers
        .iter()
        .filter_map(|record| match &record.rdata {
            simple_dns::rdata::RData::SRV(srv) => {
                Some((srv.priority, srv.weight, srv.target.to_string(), srv.port))
            }
            _ => None,
        })
        .collect();
    // Heavier first within a priority: the order RFC 2782's weighted pick
    // most often lands on, kept the same each time.
    found.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    Ok(found
        .into_iter()
        .map(|(_, _, target, port)| (target, port))
        .collect())
}

/// A line to a server on this machine that sends `pieces` one after
/// another, then closes.
#[cfg(test)]
pub fn served(pieces: Vec<Vec<u8>>) -> Line {
    use std::{io::Write as _, net::TcpListener, thread};
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("its address").port();
    thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("a client");
        for piece in pieces {
            if socket
                .write_all(&piece)
                .and_then(|()| socket.flush())
                .is_err()
            {
                return;
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    let server = Server::parse(&format!("imap+plain://127.0.0.1:{port}"), "imap").unwrap();
    async_io::block_on(Line::connect(&server)).expect("connected")
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{Error, LONGEST_LINE, Security, Server, served};

    #[test]
    fn lines_are_read_whole_across_reads() {
        let mut line = served(vec![b"* OK ready\r".to_vec(), b"\nA1 OK\r\n".to_vec()]);
        assert_eq!(async_io::block_on(line.line()).unwrap(), "* OK ready");
        assert_eq!(async_io::block_on(line.line()).unwrap(), "A1 OK");
    }

    #[test]
    fn a_line_longer_than_the_longest_is_refused() {
        let endless = vec![b'x'; 2 * LONGEST_LINE];
        let mut line = served(vec![b"* OK\r\n".to_vec(), endless]);
        assert_eq!(async_io::block_on(line.line()).unwrap(), "* OK");
        let started = Instant::now();
        assert!(matches!(
            async_io::block_on(line.line()),
            Err(Error::LineTooLong)
        ));
        assert!(started.elapsed().as_secs() < 5);
    }

    #[test]
    fn a_server_is_read_from_its_url_with_the_port_its_scheme_has() {
        let tls = Server::parse("imaps://mail.example.org", "imap").unwrap();
        assert_eq!((tls.port, tls.security), (993, Security::Tls));
        let upgraded = Server::parse("smtp://mail.example.org:2525", "smtp").unwrap();
        assert_eq!(
            (upgraded.port, upgraded.security),
            (2525, Security::StartTls)
        );
        let local = Server::parse("imap+plain://[::1]:1143", "imap").unwrap();
        assert_eq!(local.host, "::1");
        assert_eq!(local.url("imap"), "imap+plain://[::1]:1143");
        assert!(local.local());
        assert!(Server::parse("smtps://mail.example.org", "imap").is_none());
        assert!(
            !Server::parse("imap+plain://example.org", "imap")
                .unwrap()
                .local()
        );
    }
}
