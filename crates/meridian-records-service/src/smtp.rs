//! Sending mail by SMTP submission (RFC 6409): logged in, over a connection
//! of `net`.

use crate::net::{self, Line, Security, Server};

/// Why mail could not be sent.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Net(#[from] net::Error),
    #[error("the server turned the user name or password down: {0}")]
    Refused(String),
    #[error("the server did not take the message: {0}")]
    NotTaken(String),
    #[error("the server offers no way to log in that is known here")]
    NoLogin,
}

struct Reply {
    code: u16,
    text: String,
}

pub struct Smtp {
    line: Line,
    offered: Vec<String>,
}

impl Smtp {
    /// Connects and logs in to `server` as `user`.
    ///
    /// # Errors
    /// When it cannot be reached, or turns the login down.
    pub async fn login(server: &Server, user: &str, password: &str) -> Result<Self, Error> {
        let mut smtp = Self {
            line: Line::connect(server).await?,
            offered: Vec::new(),
        };
        smtp.expect(220).await?;
        smtp.hello().await?;
        if server.security == Security::StartTls {
            smtp.say("STARTTLS").await?;
            smtp.expect(220).await?;
            smtp.line.start_tls().await?;
            smtp.hello().await?;
        }
        let ways = smtp
            .offered
            .iter()
            .find_map(|line| {
                let upper = line.to_ascii_uppercase();
                upper.strip_prefix("AUTH").map(|ways| {
                    ways.trim_start_matches([' ', '='])
                        .split(' ')
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
            })
            .unwrap_or_default();
        let reply = if ways.iter().any(|way| way == "PLAIN") {
            use base64ct::{Base64, Encoding};
            let plain = Base64::encode_string(format!("\0{user}\0{password}").as_bytes());
            smtp.say(&format!("AUTH PLAIN {plain}")).await?;
            smtp.reply().await?
        } else if ways.iter().any(|way| way == "LOGIN") {
            use base64ct::{Base64, Encoding};
            smtp.say("AUTH LOGIN").await?;
            smtp.expect(334).await?;
            smtp.say(&Base64::encode_string(user.as_bytes())).await?;
            smtp.expect(334).await?;
            smtp.say(&Base64::encode_string(password.as_bytes()))
                .await?;
            smtp.reply().await?
        } else {
            return Err(Error::NoLogin);
        };
        if reply.code != 235 {
            return Err(Error::Refused(reply.text));
        }
        Ok(smtp)
    }

    async fn hello(&mut self) -> Result<(), Error> {
        self.say("EHLO localhost").await?;
        let reply = self.reply().await?;
        if reply.code != 250 {
            return Err(Error::NotTaken(reply.text));
        }
        self.offered = reply.text.lines().skip(1).map(str::to_owned).collect();
        Ok(())
    }

    async fn say(&mut self, command: &str) -> Result<(), Error> {
        Ok(self.line.send(format!("{command}\r\n").as_bytes()).await?)
    }

    async fn reply(&mut self) -> Result<Reply, Error> {
        let mut text = Vec::new();
        loop {
            let line = self.line.line().await?;
            let code = line
                .get(..3)
                .and_then(|code| code.parse().ok())
                .unwrap_or(0);
            text.push(line.get(4..).unwrap_or("").to_owned());
            if line.as_bytes().get(3) != Some(&b'-') {
                return Ok(Reply {
                    code,
                    text: text.join("\n"),
                });
            }
        }
    }

    async fn expect(&mut self, code: u16) -> Result<Reply, Error> {
        let reply = self.reply().await?;
        if reply.code == code {
            Ok(reply)
        } else {
            Err(Error::NotTaken(format!("{} {}", reply.code, reply.text)))
        }
    }

    /// Sends `message` from `from` to each of `to`.
    ///
    /// # Errors
    /// When the server takes the message or a recipient not.
    pub async fn send(&mut self, from: &str, to: &[String], message: &[u8]) -> Result<(), Error> {
        self.say(&format!("MAIL FROM:<{from}>")).await?;
        self.expect(250).await?;
        for address in to {
            self.say(&format!("RCPT TO:<{address}>")).await?;
            let reply = self.reply().await?;
            if !(250..=251).contains(&reply.code) {
                return Err(Error::NotTaken(format!("{address}: {}", reply.text)));
            }
        }
        self.say("DATA").await?;
        self.expect(354).await?;
        self.line.send(&dot_stuffed(message)).await?;
        self.expect(250).await?;
        Ok(())
    }

    pub async fn quit(mut self) {
        if self.say("QUIT").await.is_ok() {
            let _ = self.reply().await;
        }
        self.line.close().await;
    }
}

fn dot_stuffed(message: &[u8]) -> Vec<u8> {
    let mut stuffed = Vec::with_capacity(message.len() + 64);
    let mut rest = message;
    while !rest.is_empty() {
        // A bare CR ends a line too: one left inside a line would let a
        // server that ends lines at it read "\r.\r\n" as the end of DATA.
        let end = (rest.iter())
            .position(|&byte| byte == b'\n' || byte == b'\r')
            .unwrap_or(rest.len());
        let (line, after) = rest.split_at(end);
        if line.first() == Some(&b'.') {
            stuffed.push(b'.');
        }
        stuffed.extend_from_slice(line);
        stuffed.extend_from_slice(b"\r\n");
        rest = match after {
            [b'\r', b'\n', more @ ..] | [_, more @ ..] => more,
            [] => after,
        };
    }
    stuffed.extend_from_slice(b".\r\n");
    stuffed
}

#[cfg(test)]
mod tests {
    use super::dot_stuffed;

    #[test]
    fn a_line_starting_with_a_dot_is_carried_whole() {
        assert_eq!(
            dot_stuffed(b"Hi\n.hidden\r\nend\r\n"),
            b"Hi\r\n..hidden\r\nend\r\n.\r\n"
        );
        assert_eq!(dot_stuffed(b"no end"), b"no end\r\n.\r\n");
        assert_eq!(dot_stuffed(b"a\r.\r\nb"), b"a\r\n..\r\nb\r\n.\r\n");
        assert_eq!(dot_stuffed(b"a\n\nb\r"), b"a\r\n\r\nb\r\n.\r\n");
    }
}
