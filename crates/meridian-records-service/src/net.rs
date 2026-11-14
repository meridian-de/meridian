//! Connections to mail servers: a server as its URL says, reached over TLS
//! from the start or upgraded to it, through gio, so that the session's
//! certificates and proxies are those used; and lines read off it.

use std::time::Duration;

use gio::prelude::*;

/// How long a server has to answer before it is given up on.
pub const ANSWER_WITHIN: Duration = Duration::from_mins(1);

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
    Network(#[from] glib::Error),
    #[error("the server did not answer in time")]
    TimedOut,
    #[error("the server closed the connection")]
    Closed,
    #[error("a password is never sent unencrypted to {0}")]
    Insecure(String),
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
    stream: gio::IOStream,
    /// What was read and not yet taken.
    pub buffer: Vec<u8>,
    server: Server,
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
        let client = gio::SocketClient::new();
        client.set_tls(server.security == Security::Tls);
        let connecting = client.connect_to_host_future(&server.host, server.port);
        let connection = glib::future_with_timeout(ANSWER_WITHIN, connecting)
            .await
            .map_err(|_| Error::TimedOut)??;
        Ok(Self {
            stream: connection.upcast(),
            buffer: Vec::new(),
            server: server.clone(),
        })
    }

    /// Upgrades the connection to TLS.
    ///
    /// # Errors
    /// When the handshake fails, as it does for a certificate not trusted.
    pub async fn start_tls(&mut self) -> Result<(), Error> {
        let identity = gio::NetworkAddress::new(&self.server.host, self.server.port);
        let tls = gio::TlsClientConnection::new(&self.stream, Some(&identity))?;
        let shaking = tls.handshake_future(glib::Priority::DEFAULT);
        glib::future_with_timeout(ANSWER_WITHIN, shaking)
            .await
            .map_err(|_| Error::TimedOut)??;
        self.stream = tls.upcast();
        self.buffer.clear();
        Ok(())
    }

    /// Sends `bytes`.
    ///
    /// # Errors
    /// When the connection fails.
    pub async fn send(&self, bytes: &[u8]) -> Result<(), Error> {
        let writing = self
            .stream
            .output_stream()
            .write_all_future(bytes.to_vec(), glib::Priority::DEFAULT);
        let (_, _, failed) = glib::future_with_timeout(ANSWER_WITHIN, writing)
            .await
            .map_err(|_| Error::TimedOut)?
            .map_err(|(_, error)| error)?;
        failed.map_or(Ok(()), |error| Err(error.into()))
    }

    /// Reads more into the buffer, waiting at most `within`.
    ///
    /// # Errors
    /// When nothing comes in time, or the connection closes or fails.
    pub async fn read_more(&mut self, within: Duration) -> Result<(), Error> {
        let reading = self
            .stream
            .input_stream()
            .read_future(vec![0; 16 * 1024], glib::Priority::DEFAULT);
        let (bytes, read) = glib::future_with_timeout(within, reading)
            .await
            .map_err(|_| Error::TimedOut)?
            .map_err(|(_, error)| error)?;
        if read == 0 {
            return Err(Error::Closed);
        }
        self.buffer.extend_from_slice(&bytes[..read]);
        Ok(())
    }

    /// The next line, without its line end.
    ///
    /// # Errors
    /// As [`Line::read_more`].
    pub async fn line(&mut self) -> Result<String, Error> {
        loop {
            if let Some(end) = self.buffer.windows(2).position(|pair| pair == b"\r\n") {
                let line: Vec<u8> = self.buffer.drain(..end + 2).take(end).collect();
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            self.read_more(ANSWER_WITHIN).await?;
        }
    }

    pub async fn close(&self) {
        if let Err(error) = self.stream.close_future(glib::Priority::DEFAULT).await {
            tracing::debug!(
                "a connection to {} did not close: {error}",
                self.server.host
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Security, Server};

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
