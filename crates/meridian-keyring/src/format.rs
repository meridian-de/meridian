//! A keyring file: one collection, sealed under its own master key.
//!
//! In the clear, each integer little endian:
//!
//! ```text
//! magic         "MERIDIAN KEYRING" (16 bytes)
//! version       u16, 1
//! kdf           Argon2id memory KiB, iterations, lanes (u32 each); salt (32)
//! wrapped key   the master key sealed under the password's key (72),
//!               authenticated with everything before it
//! index key     32 random bytes, the HMAC key of the digests below
//! label         string
//! created       u64 seconds since the epoch
//! modified      u64
//! index         u32 count, then for each item: u32 id, u32 count,
//!               that many 32-byte digests of its attributes
//! ```
//!
//! then the body, sealed under the master key with all of the above as
//! associated data: u32 next id, u32 item count, then for each item u32 id,
//! label, u64 created, u64 modified, u32 attribute count and that many name
//! and value strings, content type, secret. Strings and the secret are a
//! u32 length and bytes.
//!
//! The index lets a locked keyring say which of its items match a search.
//! Unlocking authenticates it with the rest; until then it is taken on
//! trust, and a value that can be guessed can be tested against it.

use std::collections::BTreeMap;

use zeroize::Zeroize;

use crate::{
    crypto::{self, Digest, KEY_LEN, Kdf, SALT_LEN, SEAL_OVERHEAD, Sealed, Unauthentic},
    sys::Locked,
};

const MAGIC: &[u8; 16] = b"MERIDIAN KEYRING";
const VERSION: u16 = 1;
const WRAPPED_LEN: usize = KEY_LEN + SEAL_OVERHEAD;

/// Bounds on what a file may hold, so that no file makes the daemon take
/// all memory or time.
pub const MAX_FILE: usize = 64 * 1024 * 1024;
pub const MAX_STRING: usize = 64 * 1024;
pub const MAX_SECRET: usize = 1024 * 1024;
pub const MAX_ITEMS: usize = 100_000;
pub const MAX_ATTRIBUTES: usize = 256;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FormatError {
    #[error("not a keyring file")]
    NotKeyring,
    #[error("keyring file version {0} is not known")]
    Version(u16),
    #[error("the keyring file ends early")]
    Truncated,
    #[error("the keyring file is larger than {MAX_FILE} bytes")]
    TooLarge,
    #[error("the keyring file has {0}")]
    Malformed(&'static str),
    #[error(transparent)]
    Costs(#[from] crypto::BadCosts),
    #[error("the password does not unlock the keyring")]
    WrongPassword,
    #[error("the keyring file does not authenticate")]
    Unauthentic,
}

/// What a keyring file says in the clear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub kdf: Kdf,
    pub salt: [u8; SALT_LEN],
    pub wrapped: [u8; WRAPPED_LEN],
    pub index_key: [u8; KEY_LEN],
    pub label: String,
    pub created: u64,
    pub modified: u64,
    pub index: Vec<IndexEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub id: u32,
    pub digests: Vec<Digest>,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub id: u32,
    pub label: String,
    pub created: u64,
    pub modified: u64,
    pub attributes: BTreeMap<String, String>,
    pub content_type: String,
    pub secret: Sealed,
}

/// What the body holds.
#[derive(Debug, Clone, Default)]
pub struct Contents {
    pub next_id: u32,
    pub items: Vec<Item>,
}

/// A keyring's master key, wrapped under a password for its header.
pub fn wrap(
    master: &[u8],
    password: &[u8],
    kdf: Kdf,
) -> Result<([u8; SALT_LEN], [u8; WRAPPED_LEN]), FormatError> {
    let salt = crypto::random();
    let kek = kdf.check()?.derive(password, &salt)?;
    let sealed = crypto::seal(&kek, master, &wrap_aad(kdf, &salt));
    let wrapped = sealed
        .try_into()
        .expect("a sealed key is the wrapped length");
    Ok((salt, wrapped))
}

/// The master key `password` unwraps from `header`.
pub fn unwrap(header: &Header, password: &[u8]) -> Result<Locked, FormatError> {
    let kek = header.kdf.check()?.derive(password, &header.salt)?;
    let master = crypto::open(&kek, &header.wrapped, &wrap_aad(header.kdf, &header.salt))
        .map_err(|Unauthentic| FormatError::WrongPassword)?;
    if master.len() == KEY_LEN {
        Ok(master)
    } else {
        Err(FormatError::Malformed("a master key of the wrong length"))
    }
}

fn wrap_aad(kdf: Kdf, salt: &[u8; SALT_LEN]) -> Vec<u8> {
    let mut aad = Writer::default();
    aad.bytes(MAGIC);
    aad.u16(VERSION);
    write_kdf(&mut aad, kdf, salt);
    aad.0
}

fn write_kdf(out: &mut Writer, kdf: Kdf, salt: &[u8; SALT_LEN]) {
    out.u32(kdf.memory_kib);
    out.u32(kdf.iterations);
    out.u32(kdf.lanes);
    out.bytes(salt);
}

/// The header of `file`, and where its body starts.
pub fn read_header(file: &[u8]) -> Result<(Header, usize), FormatError> {
    if file.len() > MAX_FILE {
        return Err(FormatError::TooLarge);
    }
    let mut input = Reader { bytes: file, at: 0 };
    if input.take(MAGIC.len()).ok() != Some(&MAGIC[..]) {
        return Err(FormatError::NotKeyring);
    }
    let version = input.u16()?;
    if version != VERSION {
        return Err(FormatError::Version(version));
    }
    let kdf = Kdf {
        memory_kib: input.u32()?,
        iterations: input.u32()?,
        lanes: input.u32()?,
    }
    .check()?;
    let salt = input.array()?;
    let wrapped = input.array()?;
    let index_key = input.array()?;
    let label = input.string()?;
    let created = input.u64()?;
    let modified = input.u64()?;
    let count = input.count(MAX_ITEMS)?;
    let mut index = Vec::with_capacity(count);
    for _ in 0..count {
        let id = input.u32()?;
        let digests = (0..input.count(MAX_ATTRIBUTES)?)
            .map(|_| input.array())
            .collect::<Result<_, _>>()?;
        index.push(IndexEntry { id, digests });
    }
    Ok((
        Header {
            kdf,
            salt,
            wrapped,
            index_key,
            label,
            created,
            modified,
            index,
        },
        input.at,
    ))
}

/// The items of `file`, opened with its master key.
pub fn read_contents(file: &[u8], master: &[u8]) -> Result<(Header, Contents), FormatError> {
    let (header, body) = read_header(file)?;
    let plain = crypto::open(master, &file[body..], &file[..body])
        .map_err(|Unauthentic| FormatError::Unauthentic)?;
    let mut input = Reader {
        bytes: &plain,
        at: 0,
    };
    let next_id = input.u32()?;
    let count = input.count(MAX_ITEMS)?;
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        let id = input.u32()?;
        let label = input.string()?;
        let created = input.u64()?;
        let modified = input.u64()?;
        let mut attributes = BTreeMap::new();
        for _ in 0..input.count(MAX_ATTRIBUTES)? {
            let name = input.string()?;
            let value = input.string()?;
            attributes.insert(name, value);
        }
        let content_type = input.string()?;
        let length = input.length(MAX_SECRET)?;
        let secret = Sealed::new(input.take(length)?);
        if id >= next_id || items.iter().any(|item: &Item| item.id == id) {
            return Err(FormatError::Malformed("an item id out of place"));
        }
        items.push(Item {
            id,
            label,
            created,
            modified,
            attributes,
            content_type,
            secret,
        });
    }
    if input.at != plain.len() {
        return Err(FormatError::Malformed("bytes after the last item"));
    }
    Ok((header, Contents { next_id, items }))
}

/// The digests a locked keyring finds `attributes` by.
pub fn digests(index_key: &[u8; KEY_LEN], attributes: &BTreeMap<String, String>) -> Vec<Digest> {
    attributes
        .iter()
        .map(|(name, value)| crypto::digest(index_key, name, value))
        .collect()
}

/// A whole keyring file: `header`'s key material, label and times, an index
/// made from `contents`, and the body sealed under `master`.
pub fn write(header: &Header, master: &[u8], contents: &Contents) -> Vec<u8> {
    let mut out = Writer::default();
    out.bytes(MAGIC);
    out.u16(VERSION);
    write_kdf(&mut out, header.kdf, &header.salt);
    out.bytes(&header.wrapped);
    out.bytes(&header.index_key);
    out.string(&header.label);
    out.u64(header.created);
    out.u64(header.modified);
    out.u32(len32(contents.items.len()));
    for item in &contents.items {
        out.u32(item.id);
        out.u32(len32(item.attributes.len()));
        for digest in digests(&header.index_key, &item.attributes) {
            out.bytes(&digest);
        }
    }
    let aad = out.0;
    let mut body = Locked::new(body_len(contents));
    let mut at = 0;
    let mut put = |bytes: &[u8]| {
        body[at..at + bytes.len()].copy_from_slice(bytes);
        at += bytes.len();
    };
    put(&contents.next_id.to_le_bytes());
    put(&len32(contents.items.len()).to_le_bytes());
    for item in &contents.items {
        put(&item.id.to_le_bytes());
        put_string(&mut put, item.label.as_bytes());
        put(&item.created.to_le_bytes());
        put(&item.modified.to_le_bytes());
        put(&len32(item.attributes.len()).to_le_bytes());
        for (name, value) in &item.attributes {
            put_string(&mut put, name.as_bytes());
            put_string(&mut put, value.as_bytes());
        }
        put_string(&mut put, item.content_type.as_bytes());
        put_string(&mut put, &item.secret.reveal());
    }
    let sealed = crypto::seal(master, &body, &aad);
    let mut file = aad;
    file.extend_from_slice(&sealed);
    file
}

/// How long the file `write` makes of a keyring labeled `label` holding
/// `contents` is.
pub fn file_len(label: &str, contents: &Contents) -> usize {
    let index: usize = contents
        .items
        .iter()
        .map(|item| 8 + item.attributes.len() * crypto::DIGEST_LEN)
        .sum();
    MAGIC.len()
        + 2
        + 12
        + SALT_LEN
        + WRAPPED_LEN
        + KEY_LEN
        + 4
        + label.len()
        + 16
        + 4
        + index
        + body_len(contents)
        + SEAL_OVERHEAD
}

fn put_string(put: &mut impl FnMut(&[u8]), bytes: &[u8]) {
    put(&len32(bytes.len()).to_le_bytes());
    put(bytes);
}

fn body_len(contents: &Contents) -> usize {
    let string = |text: &str| 4 + text.len();
    8 + contents
        .items
        .iter()
        .map(|item| {
            4 + string(&item.label)
                + 16
                + 4
                + item
                    .attributes
                    .iter()
                    .map(|(name, value)| string(name) + string(value))
                    .sum::<usize>()
                + string(&item.content_type)
                + 4
                + item.secret.len()
        })
        .sum::<usize>()
}

/// Lengths are bounded well below u32 by the limits above.
fn len32(len: usize) -> u32 {
    u32::try_from(len).expect("lengths in a keyring fit in 32 bits")
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn u16(&mut self, value: u16) {
        self.bytes(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.bytes(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    fn string(&mut self, text: &str) {
        self.u32(len32(text.len()));
        self.bytes(text.as_bytes());
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], FormatError> {
        let end = self.at.checked_add(len).ok_or(FormatError::Truncated)?;
        let taken = self.bytes.get(self.at..end).ok_or(FormatError::Truncated)?;
        self.at = end;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], FormatError> {
        Ok(self.take(N)?.try_into().expect("taken N bytes"))
    }

    fn u16(&mut self) -> Result<u16, FormatError> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, FormatError> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, FormatError> {
        self.array().map(u64::from_le_bytes)
    }

    fn length(&mut self, max: usize) -> Result<usize, FormatError> {
        let len = self.u32()? as usize;
        if len > max {
            return Err(FormatError::Malformed("a length over its bound"));
        }
        Ok(len)
    }

    /// A count of things that take at least a byte each, so a count larger
    /// than what is left is caught before anything is reserved for it.
    fn count(&mut self, max: usize) -> Result<usize, FormatError> {
        let count = self.length(max)?;
        if count > self.bytes.len() - self.at {
            return Err(FormatError::Truncated);
        }
        Ok(count)
    }

    fn string(&mut self) -> Result<String, FormatError> {
        let len = self.length(MAX_STRING)?;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|error| {
            error.into_bytes().zeroize();
            FormatError::Malformed("a string that is not UTF-8")
        })
    }
}

/// The digest of every attribute of `wanted` is among `digests`.
pub fn index_matches(digests: &[Digest], wanted: &[Digest]) -> bool {
    wanted.iter().all(|digest| {
        digests
            .iter()
            .any(|have| subtle::ConstantTimeEq::ct_eq(&have[..], &digest[..]).into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::DIGEST_LEN;

    /// Cheap costs, for tests only.
    pub(crate) const QUICK: Kdf = Kdf {
        memory_kib: 8,
        iterations: 1,
        lanes: 1,
    };

    fn keyring() -> (Header, Locked, Contents) {
        let master = Locked::from_slice(&crypto::random::<KEY_LEN>());
        let (salt, wrapped) = wrap(&master, b"password", QUICK).unwrap();
        let header = Header {
            kdf: QUICK,
            salt,
            wrapped,
            index_key: crypto::random(),
            label: "Login".to_owned(),
            created: 10,
            modified: 20,
            index: Vec::new(),
        };
        let contents = Contents {
            next_id: 3,
            items: vec![Item {
                id: 2,
                label: "Mail".to_owned(),
                created: 11,
                modified: 12,
                attributes: BTreeMap::from([
                    ("user".to_owned(), "me".to_owned()),
                    ("server".to_owned(), "mail.example".to_owned()),
                ]),
                content_type: "text/plain".to_owned(),
                secret: Sealed::new(b"hunter2"),
            }],
        };
        (header, master, contents)
    }

    #[test]
    fn a_keyring_reads_back_as_written() {
        let (header, master, contents) = keyring();
        let file = write(&header, &master, &contents);
        let (read, _) = read_header(&file).unwrap();
        assert_eq!(read.label, "Login");
        assert_eq!(read.index.len(), 1);
        assert_eq!(read.index[0].id, 2);
        let unwrapped = unwrap(&read, b"password").unwrap();
        assert_eq!(&*unwrapped, &*master);
        let (_, back) = read_contents(&file, &unwrapped).unwrap();
        assert_eq!(back.next_id, 3);
        let item = &back.items[0];
        assert_eq!(item.label, "Mail");
        assert_eq!(item.attributes, contents.items[0].attributes);
        assert_eq!(&*item.secret.reveal(), b"hunter2");
        assert_eq!((item.created, item.modified), (11, 12));
    }

    #[test]
    fn the_length_of_a_file_is_known_before_writing_it() {
        let (header, master, mut contents) = keyring();
        assert_eq!(
            file_len(&header.label, &contents),
            write(&header, &master, &contents).len()
        );
        contents.items.clear();
        assert_eq!(
            file_len(&header.label, &contents),
            write(&header, &master, &contents).len()
        );
    }

    #[test]
    fn a_wrong_password_says_so() {
        let (header, master, contents) = keyring();
        let file = write(&header, &master, &contents);
        let (read, _) = read_header(&file).unwrap();
        assert_eq!(
            unwrap(&read, b"wrong").unwrap_err(),
            FormatError::WrongPassword
        );
    }

    #[test]
    fn a_locked_keyring_finds_items_by_their_attributes() {
        let (header, master, contents) = keyring();
        let file = write(&header, &master, &contents);
        let (read, _) = read_header(&file).unwrap();
        let wanted = |pairs: &[(&str, &str)]| {
            let attributes = pairs
                .iter()
                .map(|&(name, value)| (name.to_owned(), value.to_owned()))
                .collect();
            digests(&read.index_key, &attributes)
        };
        assert!(index_matches(
            &read.index[0].digests,
            &wanted(&[("user", "me")])
        ));
        assert!(!index_matches(
            &read.index[0].digests,
            &wanted(&[("user", "you")])
        ));
        assert!(index_matches(&read.index[0].digests, &wanted(&[])));
    }

    #[test]
    fn every_flipped_bit_or_cut_fails_and_never_panics() {
        let (header, master, contents) = keyring();
        let file = write(&header, &master, &contents);
        for bit in 0..file.len() * 8 {
            let mut changed = file.clone();
            changed[bit / 8] ^= 1 << (bit % 8);
            assert!(read_contents(&changed, &master).is_err(), "bit {bit}");
        }
        for len in 0..file.len() {
            assert!(
                read_contents(&file[..len], &master).is_err(),
                "cut at {len}"
            );
        }
    }

    #[test]
    fn counts_larger_than_the_file_are_caught_before_reserving() {
        let (header, master, contents) = keyring();
        let file = write(&header, &master, &contents);
        let (_, body) = read_header(&file).unwrap();
        // The index count, before the one entry: its id, count and two digests.
        let at = body - (4 + 4 + 2 * DIGEST_LEN) - 4;
        let mut changed = file.clone();
        changed[at..at + 4].copy_from_slice(&50_000u32.to_le_bytes());
        assert_eq!(read_header(&changed).unwrap_err(), FormatError::Truncated);
    }

    #[test]
    fn other_files_are_not_keyrings() {
        assert_eq!(read_header(b"").unwrap_err(), FormatError::NotKeyring);
        assert_eq!(
            read_header(b"[keyring]\nlabel=Login\n").unwrap_err(),
            FormatError::NotKeyring
        );
        let mut later = MAGIC.to_vec();
        later.extend_from_slice(&2u16.to_le_bytes());
        assert_eq!(read_header(&later).unwrap_err(), FormatError::Version(2));
    }
}
