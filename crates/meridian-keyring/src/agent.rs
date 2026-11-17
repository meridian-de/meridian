//! The ssh agent protocol, as far as the proxy reads it: messages framed by
//! a u32 big-endian length, the identities list and the key a sign request
//! names. Everything else goes through unread.

use std::io::{self, Read, Write};

use base64ct::{Base64, Encoding};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::crypto;

pub const FAILURE: u8 = 5;
pub const REQUEST_IDENTITIES: u8 = 11;
pub const IDENTITIES_ANSWER: u8 = 12;
pub const SIGN_REQUEST: u8 = 13;
pub const REMOVE_IDENTITY: u8 = 18;
pub const SUCCESS: u8 = 6;

/// As OpenSSH's own agent bounds a message.
pub const MAX_MESSAGE: usize = 256 * 1024;
const MAX_IDENTITIES: u32 = 4096;

/// A key the agent offers: its public blob and comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub blob: Vec<u8>,
    pub comment: Vec<u8>,
}

/// The next message, its type byte first; none when the other side closed
/// between messages. Private keys pass through here, so it is zeroed.
pub fn read_message(stream: &mut impl Read) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let mut length = [0; 4];
    match stream.read_exact(&mut length) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("an agent message of {length} bytes"),
        ));
    }
    let mut message = Zeroizing::new(vec![0; length]);
    stream.read_exact(&mut message)?;
    Ok(Some(message))
}

pub fn write_message(stream: &mut impl Write, message: &[u8]) -> io::Result<()> {
    let length = u32::try_from(message.len())
        .ok()
        .filter(|&length| length as usize <= MAX_MESSAGE)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "an agent message too long"))?;
    let mut framed = Zeroizing::new(Vec::with_capacity(4 + message.len()));
    framed.extend_from_slice(&length.to_be_bytes());
    framed.extend_from_slice(message);
    stream.write_all(&framed)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn u32(&mut self) -> Option<u32> {
        let (head, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(u32::from_be_bytes(*head))
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let length = self.u32()? as usize;
        if length > self.0.len() {
            return None;
        }
        let (string, rest) = self.0.split_at(length);
        self.0 = rest;
        Some(string)
    }
}

fn put_string(bytes: &mut Vec<u8>, string: &[u8]) {
    bytes.extend_from_slice(&(string.len() as u32).to_be_bytes());
    bytes.extend_from_slice(string);
}

/// The identities in an identities answer.
pub fn parse_identities(message: &[u8]) -> Option<Vec<Identity>> {
    let (&IDENTITIES_ANSWER, rest) = message.split_first()? else {
        return None;
    };
    let mut reader = Reader(rest);
    let count = reader.u32()?;
    if count > MAX_IDENTITIES {
        return None;
    }
    let identities = (0..count)
        .map(|_| {
            Some(Identity {
                blob: reader.string()?.to_vec(),
                comment: reader.string()?.to_vec(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    reader.0.is_empty().then_some(identities)
}

pub fn identities_answer(identities: &[Identity]) -> Vec<u8> {
    let mut message = vec![IDENTITIES_ANSWER];
    message.extend_from_slice(&(identities.len() as u32).to_be_bytes());
    for identity in identities {
        put_string(&mut message, &identity.blob);
        put_string(&mut message, &identity.comment);
    }
    message
}

/// The public blob of the key a sign request asks to sign with.
pub fn signing_key(message: &[u8]) -> Option<&[u8]> {
    let (&SIGN_REQUEST, rest) = message.split_first()? else {
        return None;
    };
    Reader(rest).string()
}

/// Asks the agent to let go of the key with this public blob.
pub fn remove_identity(blob: &[u8]) -> Vec<u8> {
    let mut message = vec![REMOVE_IDENTITY];
    put_string(&mut message, blob);
    message
}

/// The key in a `.pub` file: its type, the base64 blob, a comment.
pub fn parse_public_key(text: &str) -> Option<Identity> {
    let mut fields = text.trim().splitn(3, char::is_whitespace);
    let kind = fields.next()?;
    let blob = crypto::base64_decode(fields.next()?)?;
    let comment = fields.next().unwrap_or_default().trim();
    // The blob begins with its own type: anything else is not a key.
    (Reader(&blob).string()? == kind.as_bytes()).then(|| Identity {
        comment: comment.as_bytes().to_vec(),
        blob,
    })
}

/// The key's fingerprint as ssh-keygen shows it.
pub fn fingerprint(blob: &[u8]) -> String {
    let digest = Base64::encode_string(&Sha256::digest(blob));
    format!("SHA256:{}", digest.trim_end_matches('='))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED25519: &str = "ssh-ed25519 \
        AAAAC3NzaC1lZDI1NTE5AAAAIN3SvaipDwiyYTAcyWyXFhMzzwotumUSXZJ0Soc2BaIb me@host";

    #[test]
    fn a_public_key_file_reads() {
        let identity = parse_public_key(&format!("{ED25519}\n")).unwrap();
        assert_eq!(identity.comment, b"me@host");
        assert_eq!(identity.blob.len(), 51);
        // As `ssh-keygen -lf` prints it for this key.
        assert_eq!(
            fingerprint(&identity.blob),
            "SHA256:fBKERFIhvirPTam5FEAD/FaBF6V5v9eBftbTZxwwzfs"
        );
    }

    #[test]
    fn a_key_of_another_type_than_it_says_is_refused() {
        let swapped = ED25519.replace("ssh-ed25519", "ssh-rsa");
        assert!(parse_public_key(&swapped).is_none());
        assert!(parse_public_key("").is_none());
        assert!(parse_public_key("ssh-ed25519").is_none());
        assert!(parse_public_key("+\r\0`").is_none());
    }

    #[test]
    fn identities_go_round() {
        let identities = vec![
            Identity {
                blob: b"one".to_vec(),
                comment: b"first".to_vec(),
            },
            Identity {
                blob: b"two".to_vec(),
                comment: Vec::new(),
            },
        ];
        let answer = identities_answer(&identities);
        assert_eq!(parse_identities(&answer), Some(identities));
        for length in 0..answer.len() {
            assert!(parse_identities(&answer[..length]).is_none(), "{length}");
        }
        let mut longer = answer.clone();
        longer.push(0);
        assert!(parse_identities(&longer).is_none());
    }

    #[test]
    fn a_sign_request_names_its_key() {
        let mut request = vec![SIGN_REQUEST];
        put_string(&mut request, b"blob");
        put_string(&mut request, b"data");
        request.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(signing_key(&request), Some(&b"blob"[..]));
        assert_eq!(signing_key(&request[..5]), None);
        assert_eq!(signing_key(&[REQUEST_IDENTITIES]), None);
    }

    #[test]
    fn framing_is_bounded() {
        let mut framed = Vec::new();
        write_message(&mut framed, &[REQUEST_IDENTITIES]).unwrap();
        assert_eq!(framed, [0, 0, 0, 1, REQUEST_IDENTITIES]);
        let message = read_message(&mut &framed[..]).unwrap().unwrap();
        assert_eq!(*message, [REQUEST_IDENTITIES]);
        assert!(read_message(&mut &[][..]).unwrap().is_none());
        for length in [0u32, MAX_MESSAGE as u32 + 1, u32::MAX] {
            let framed = length.to_be_bytes();
            assert!(read_message(&mut &framed[..]).is_err(), "{length}");
        }
        assert!(read_message(&mut &[0, 0, 0, 2, 1][..]).is_err());
    }
}
