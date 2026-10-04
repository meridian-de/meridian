//! A keyring file written by the first version of the format, checked in,
//! so that a change to the format that would lock people out of their
//! keyrings fails here.

use std::{collections::BTreeMap, path::PathBuf};

use meridian_keyring::{
    crypto::{self, Kdf, Sealed},
    format::{self, Contents, Header, Item},
    sys::Locked,
};

const PASSWORD: &[u8] = b"vector";

fn vector() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/version-1.keyring")
}

fn attributes() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("server".to_owned(), "mail.example".to_owned()),
        ("user".to_owned(), "me".to_owned()),
    ])
}

#[test]
fn the_first_version_still_reads() {
    let file = std::fs::read(vector()).unwrap();
    let (header, _) = format::read_header(&file).unwrap();
    assert_eq!(header.label, "Vector");
    assert_eq!(
        (header.created, header.modified),
        (1_790_000_000, 1_790_000_100)
    );
    let wanted = format::digests(
        &header.index_key,
        &BTreeMap::from([("user".to_owned(), "me".to_owned())]),
    );
    assert!(format::index_matches(&header.index[0].digests, &wanted));
    let master = format::unwrap(&header, PASSWORD).unwrap();
    let (_, contents) = format::read_contents(&file, &master).unwrap();
    assert_eq!(contents.next_id, 2);
    let item = &contents.items[0];
    assert_eq!((item.id, item.label.as_str()), (1, "Mail"));
    assert_eq!(item.attributes, attributes());
    assert_eq!(item.content_type, "text/plain");
    assert_eq!(&*item.secret.reveal(), b"hunter2");
}

#[test]
#[ignore = "writes the checked-in vector"]
fn write_the_vector() {
    let kdf = Kdf {
        memory_kib: 8,
        iterations: 1,
        lanes: 1,
    };
    let master = Locked::from_slice(&crypto::random::<{ crypto::KEY_LEN }>());
    let (salt, wrapped) = format::wrap(&master, PASSWORD, kdf).unwrap();
    let header = Header {
        kdf,
        salt,
        wrapped,
        index_key: crypto::random(),
        label: "Vector".to_owned(),
        created: 1_790_000_000,
        modified: 1_790_000_100,
        index: Vec::new(),
    };
    let contents = Contents {
        next_id: 2,
        items: vec![Item {
            id: 1,
            label: "Mail".to_owned(),
            created: 1_790_000_050,
            modified: 1_790_000_060,
            attributes: attributes(),
            content_type: "text/plain".to_owned(),
            secret: Sealed::new(b"hunter2"),
        }],
    };
    std::fs::write(vector(), format::write(&header, &master, &contents)).unwrap();
}
