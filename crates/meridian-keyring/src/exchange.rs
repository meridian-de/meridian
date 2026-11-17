//! The system prompter's secret exchange, sx-aes-1: each side sends a
//! Diffie-Hellman public key in the 1536-bit MODP group, and a password
//! goes back AES-128-CBC encrypted under the key both reach, as key file
//! text:
//!
//! ```text
//! [sx-aes-1]
//! public=<base64>
//! secret=<base64>
//! iv=<base64>
//! ```

use std::fmt::Write as _;

use crate::{
    crypto,
    dh::{self, MODP_1536, Modp1536},
    sys::Locked,
};
use base64ct::{Base64, Encoding};

const GROUP: &str = "[sx-aes-1]";
const MAX_TEXT: usize = 16 * 1024;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ExchangeError {
    #[error("the exchange is not sx-aes-1 text")]
    Malformed,
    #[error("the exchange has no public key")]
    NoPublicKey,
    #[error(transparent)]
    Peer(#[from] dh::BadPeer),
    #[error("nothing was received from the other side yet")]
    NotDerived,
    #[error(transparent)]
    Ciphertext(#[from] dh::BadCiphertext),
}

pub struct Exchange {
    pair: Modp1536,
    key: Option<Locked>,
}

impl Default for Exchange {
    fn default() -> Self {
        Self::new()
    }
}

impl Exchange {
    pub fn new() -> Self {
        Self {
            pair: Modp1536::generate(MODP_1536),
            key: None,
        }
    }

    /// What starts the exchange: this side's public key.
    pub fn begin(&self) -> String {
        format!(
            "{GROUP}\npublic={}\n",
            Base64::encode_string(&self.pair.public())
        )
    }

    /// Takes in the other side's text: its key, and the secret it sent if
    /// it sent one.
    pub fn receive(&mut self, text: &str) -> Result<Option<Locked>, ExchangeError> {
        let fields = parse(text)?;
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| *key == name)
                .and_then(|(_, value)| crypto::base64_decode(value))
        };
        let public = field("public").ok_or(ExchangeError::NoPublicKey)?;
        let shared = self.pair.shared(&public)?;
        let key = self.key.insert(dh::aes_key(&shared));
        match (field("secret"), field("iv")) {
            (Some(secret), Some(iv)) => Ok(Some(dh::decrypt(key, &iv, &secret)?)),
            _ => Ok(None),
        }
    }

    /// The answer to send: this side's key, and `secret` encrypted.
    pub fn send(&self, secret: Option<&[u8]>) -> Result<String, ExchangeError> {
        let mut text = self.begin();
        if let Some(secret) = secret {
            let key = self.key.as_ref().ok_or(ExchangeError::NotDerived)?;
            let (iv, ciphertext) = dh::encrypt(key, secret);
            let _ = write!(
                text,
                "secret={}\niv={}\n",
                Base64::encode_string(&ciphertext),
                Base64::encode_string(&iv)
            );
        }
        Ok(text)
    }
}

fn parse(text: &str) -> Result<Vec<(&str, &str)>, ExchangeError> {
    if text.len() > MAX_TEXT {
        return Err(ExchangeError::Malformed);
    }
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    if lines.next() != Some(GROUP) {
        return Err(ExchangeError::Malformed);
    }
    lines
        .map(|line| {
            line.split_once('=')
                .map(|(name, value)| (name.trim(), value.trim()))
                .ok_or(ExchangeError::Malformed)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_goes_across() {
        let mut prompter = Exchange::new();
        let mut client = Exchange::new();
        assert!(client.receive(&prompter.begin()).unwrap().is_none());
        assert!(
            prompter
                .receive(&client.send(None).unwrap())
                .unwrap()
                .is_none()
        );
        let reply = prompter.send(Some(b"hunter2")).unwrap();
        assert!(reply.starts_with("[sx-aes-1]\npublic="), "{reply}");
        assert_eq!(&*client.receive(&reply).unwrap().unwrap(), b"hunter2");
    }

    #[test]
    fn nothing_is_sent_before_a_key_is_agreed() {
        assert!(matches!(
            Exchange::new().send(Some(b"x")),
            Err(ExchangeError::NotDerived)
        ));
    }

    #[test]
    fn other_text_is_refused() {
        let mut exchange = Exchange::new();
        for text in [
            "",
            "public=AAAA",
            "[sx-aes-2]\npublic=Ag==\n",
            "[sx-aes-1]\nno equals\n",
        ] {
            assert!(
                matches!(exchange.receive(text), Err(ExchangeError::Malformed)),
                "{text:?}"
            );
        }
        for text in ["[sx-aes-1]\niv=AAAA\n", "[sx-aes-1]\npublic=A\0A\n"] {
            assert!(
                matches!(exchange.receive(text), Err(ExchangeError::NoPublicKey)),
                "{text:?}"
            );
        }
        assert!(matches!(
            exchange.receive("[sx-aes-1]\npublic=AQ==\n"),
            Err(ExchangeError::Peer(_))
        ));
    }
}
