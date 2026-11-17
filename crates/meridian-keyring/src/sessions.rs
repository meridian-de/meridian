//! Secret Service sessions: how a client's secrets travel over the bus,
//! in the clear or AES-encrypted under a key agreed by Diffie-Hellman.

use serde::{Deserialize, Serialize};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Type, Value};
use zeroize::Zeroize;

use crate::{
    dh::{self, MODP_1024, Modp1024},
    sys::Locked,
};

pub const PLAIN: &str = "plain";
pub const DH_AES: &str = "dh-ietf1024-sha256-aes128-cbc-pkcs7";

pub struct Session {
    /// The client that opened it; only it may use it.
    pub sender: String,
    pub path: String,
    key: Option<Locked>,
}

/// A secret as the Secret Service sends it, `(oayays)`: the session, the
/// parameters (the AES IV), the value and its content type. The value is
/// wiped when it is dropped.
#[derive(Debug, Serialize, Deserialize, Type)]
pub struct Secret {
    pub session: OwnedObjectPath,
    pub parameters: Vec<u8>,
    pub value: Vec<u8>,
    pub content_type: String,
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("the algorithm {0} is not supported")]
    Algorithm(String),
    #[error("the session's input is not what {0} takes")]
    Input(&'static str),
    #[error(transparent)]
    Peer(#[from] dh::BadPeer),
    #[error("the secret is for another session")]
    OtherSession,
    #[error(transparent)]
    Ciphertext(#[from] dh::BadCiphertext),
}

/// `value` owned; the keyring's values hold no file descriptors, the only
/// values that cannot be.
pub fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    OwnedValue::try_from(value.into())
        .unwrap_or_else(|_| unreachable!("a value with no file descriptor is owned"))
}

impl Session {
    /// Opens a session with `algorithm`, `input` being what the client's
    /// variant held; what to answer the client with goes back with it.
    pub fn open(
        sender: String,
        path: String,
        algorithm: &str,
        input: &Value<'_>,
    ) -> Result<(Self, OwnedValue), SessionError> {
        match algorithm {
            PLAIN => Ok((
                Self {
                    sender,
                    path,
                    key: None,
                },
                owned(""),
            )),
            DH_AES => {
                let peer = input
                    .try_clone()
                    .ok()
                    .and_then(|input| Vec::<u8>::try_from(input).ok())
                    .ok_or(SessionError::Input(DH_AES))?;
                let pair = Modp1024::generate(MODP_1024);
                let shared = pair.shared(&peer)?;
                let key = dh::aes_key(&shared);
                Ok((
                    Self {
                        sender,
                        path,
                        key: Some(key),
                    },
                    owned(pair.public()),
                ))
            }
            other => Err(SessionError::Algorithm(other.to_owned())),
        }
    }

    /// `secret` as the Secret Service sends it.
    pub fn encode(&self, secret: &[u8], content_type: &str) -> Secret {
        let (parameters, value) = match &self.key {
            None => (Vec::new(), secret.to_vec()),
            Some(key) => {
                let (iv, ciphertext) = dh::encrypt(key, secret);
                (iv.to_vec(), ciphertext)
            }
        };
        Secret {
            session: OwnedObjectPath::try_from(self.path.as_str())
                .unwrap_or_else(|_| unreachable!("session paths are valid")),
            parameters,
            value,
            content_type: content_type.to_owned(),
        }
    }

    /// The secret and content type in `encoded`, which must be for this
    /// session.
    pub fn decode(&self, encoded: &Secret) -> Result<(Locked, String), SessionError> {
        if encoded.session.as_str() != self.path {
            return Err(SessionError::OtherSession);
        }
        let secret = match &self.key {
            None => Locked::from_slice(&encoded.value),
            Some(key) => dh::decrypt(key, &encoded.parameters, &encoded.value)?,
        };
        Ok((secret, encoded.content_type.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing() -> Value<'static> {
        Value::from("")
    }

    #[test]
    fn plain_secrets_round_trip() {
        let (session, output) =
            Session::open(":1.1".into(), "/s/1".into(), PLAIN, &nothing()).unwrap();
        assert_eq!(<&str>::try_from(&output).unwrap(), "");
        let encoded = session.encode(b"hunter2", "text/plain");
        let (secret, content_type) = session.decode(&encoded).unwrap();
        assert_eq!(&*secret, b"hunter2");
        assert_eq!(content_type, "text/plain");
    }

    #[test]
    fn dh_sessions_agree_with_the_client() {
        let client = Modp1024::generate(MODP_1024);
        let input = Value::from(client.public());
        let (session, output) =
            Session::open(":1.1".into(), "/s/1".into(), DH_AES, &input).unwrap();
        let server = Vec::<u8>::try_from(output).unwrap();
        let key = dh::aes_key(&client.shared(&server).unwrap());
        let encoded = session.encode(b"hunter2", "text/plain");
        let secret = dh::decrypt(&key, &encoded.parameters, &encoded.value).unwrap();
        assert_eq!(&*secret, b"hunter2");
        assert_eq!(&*session.decode(&encoded).unwrap().0, b"hunter2");
    }

    #[test]
    fn unknown_algorithms_and_bad_keys_are_refused() {
        assert!(matches!(
            Session::open(":1.1".into(), "/s/1".into(), "rot13", &nothing()),
            Err(SessionError::Algorithm(_))
        ));
        let zero = Value::from(vec![0u8]);
        assert!(matches!(
            Session::open(":1.1".into(), "/s/1".into(), DH_AES, &zero),
            Err(SessionError::Peer(_))
        ));
        assert!(matches!(
            Session::open(":1.1".into(), "/s/1".into(), DH_AES, &nothing()),
            Err(SessionError::Input(_))
        ));
    }

    #[test]
    fn a_secret_for_another_session_is_refused() {
        let (one, _) = Session::open(":1.1".into(), "/s/1".into(), PLAIN, &nothing()).unwrap();
        let (other, _) = Session::open(":1.1".into(), "/s/2".into(), PLAIN, &nothing()).unwrap();
        assert!(matches!(
            other.decode(&one.encode(b"x", "")),
            Err(SessionError::OtherSession)
        ));
    }
}
