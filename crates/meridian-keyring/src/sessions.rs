//! Secret Service sessions: how a client's secrets travel over the bus,
//! in the clear or AES-encrypted under a key agreed by Diffie-Hellman.

use glib::{Variant, prelude::*, variant::ObjectPath};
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

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("the algorithm {0} is not supported")]
    Algorithm(String),
    #[error("the session's input is not what {0} takes")]
    Input(&'static str),
    #[error(transparent)]
    Peer(#[from] dh::BadPeer),
    #[error("the secret is not a (oayays)")]
    Shape,
    #[error("the secret is for another session")]
    OtherSession,
    #[error(transparent)]
    Ciphertext(#[from] dh::BadCiphertext),
}

impl Session {
    /// Opens a session with `algorithm`, `input` being what the client's
    /// variant held; what to answer the client with goes back with it.
    pub fn open(
        sender: String,
        path: String,
        algorithm: &str,
        input: &Variant,
    ) -> Result<(Self, Variant), SessionError> {
        match algorithm {
            PLAIN => Ok((
                Self {
                    sender,
                    path,
                    key: None,
                },
                Variant::from_variant(&"".to_variant()),
            )),
            DH_AES => {
                let peer = input
                    .fixed_array::<u8>()
                    .map_err(|_| SessionError::Input(DH_AES))?;
                let pair = Modp1024::generate(MODP_1024);
                let shared = pair.shared(peer)?;
                let key = dh::aes_key(&shared);
                let public = Variant::array_from_fixed_array(&pair.public());
                Ok((
                    Self {
                        sender,
                        path,
                        key: Some(key),
                    },
                    Variant::from_variant(&public),
                ))
            }
            other => Err(SessionError::Algorithm(other.to_owned())),
        }
    }

    /// `secret` as the Secret Service sends it: (session, parameters,
    /// value, content type).
    pub fn encode(&self, secret: &[u8], content_type: &str) -> Variant {
        let path = ObjectPath::try_from(self.path.as_str()).expect("session paths are valid");
        let (parameters, value) = match &self.key {
            None => (Vec::new(), secret.to_vec()),
            Some(key) => {
                let (iv, ciphertext) = dh::encrypt(key, secret);
                (iv.to_vec(), ciphertext)
            }
        };
        let encoded = Variant::tuple_from_iter([
            path.to_variant(),
            Variant::array_from_fixed_array(&parameters),
            Variant::array_from_fixed_array(&value),
            content_type.to_variant(),
        ]);
        let mut value = value;
        value.zeroize();
        encoded
    }

    /// The secret and content type in `encoded`, which must be for this
    /// session.
    pub fn decode(&self, encoded: &Variant) -> Result<(Locked, String), SessionError> {
        if encoded.type_().as_str() != "(oayays)" {
            return Err(SessionError::Shape);
        }
        let path = encoded.child_value(0);
        if path.str() != Some(self.path.as_str()) {
            return Err(SessionError::OtherSession);
        }
        let parameters = encoded.child_value(1);
        let value = encoded.child_value(2);
        let value = value.fixed_array::<u8>().map_err(|_| SessionError::Shape)?;
        let content_type = encoded.child_value(3).str().unwrap_or_default().to_owned();
        let secret = match &self.key {
            None => Locked::from_slice(value),
            Some(key) => dh::decrypt(
                key,
                parameters
                    .fixed_array::<u8>()
                    .map_err(|_| SessionError::Shape)?,
                value,
            )?,
        };
        Ok((secret, content_type))
    }
}

/// The session path a (oayays) secret names.
pub fn session_of(encoded: &Variant) -> Option<String> {
    (encoded.type_().as_str() == "(oayays)")
        .then(|| encoded.child_value(0).str().map(str::to_owned))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_secrets_round_trip() {
        let (session, output) =
            Session::open(":1.1".into(), "/s/1".into(), PLAIN, &"".to_variant()).unwrap();
        assert_eq!(output.as_variant().unwrap().str(), Some(""));
        let encoded = session.encode(b"hunter2", "text/plain");
        assert_eq!(encoded.type_().as_str(), "(oayays)");
        let (secret, content_type) = session.decode(&encoded).unwrap();
        assert_eq!(&*secret, b"hunter2");
        assert_eq!(content_type, "text/plain");
    }

    #[test]
    fn dh_sessions_agree_with_the_client() {
        let client = Modp1024::generate(MODP_1024);
        let input = Variant::array_from_fixed_array(&client.public());
        let (session, output) =
            Session::open(":1.1".into(), "/s/1".into(), DH_AES, &input).unwrap();
        let server = output.as_variant().unwrap();
        let key = dh::aes_key(&client.shared(server.fixed_array::<u8>().unwrap()).unwrap());
        let encoded = session.encode(b"hunter2", "text/plain");
        let iv = encoded.child_value(1);
        let value = encoded.child_value(2);
        let secret = dh::decrypt(
            &key,
            iv.fixed_array::<u8>().unwrap(),
            value.fixed_array::<u8>().unwrap(),
        )
        .unwrap();
        assert_eq!(&*secret, b"hunter2");
        assert_eq!(&*session.decode(&encoded).unwrap().0, b"hunter2");
    }

    #[test]
    fn unknown_algorithms_and_bad_keys_are_refused() {
        let empty = "".to_variant();
        assert!(matches!(
            Session::open(":1.1".into(), "/s/1".into(), "rot13", &empty),
            Err(SessionError::Algorithm(_))
        ));
        let zero = Variant::array_from_fixed_array(&[0u8]);
        assert!(matches!(
            Session::open(":1.1".into(), "/s/1".into(), DH_AES, &zero),
            Err(SessionError::Peer(_))
        ));
        assert!(matches!(
            Session::open(":1.1".into(), "/s/1".into(), DH_AES, &empty),
            Err(SessionError::Input(_))
        ));
    }

    #[test]
    fn a_secret_for_another_session_is_refused() {
        let (one, _) =
            Session::open(":1.1".into(), "/s/1".into(), PLAIN, &"".to_variant()).unwrap();
        let (other, _) =
            Session::open(":1.1".into(), "/s/2".into(), PLAIN, &"".to_variant()).unwrap();
        assert!(matches!(
            other.decode(&one.encode(b"x", "")),
            Err(SessionError::OtherSession)
        ));
    }
}
