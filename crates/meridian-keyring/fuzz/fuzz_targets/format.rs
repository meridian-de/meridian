//! A keyring file: the cleartext header as read, and the body as read once
//! it decrypts, sealed here under the checked-in vector's key.

#![no_main]

use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use meridian_keyring::{crypto, format};

const VECTOR: &[u8] = include_bytes!("../../tests/data/version-1.keyring");

fn master() -> &'static [u8; crypto::KEY_LEN] {
    static MASTER: OnceLock<[u8; crypto::KEY_LEN]> = OnceLock::new();
    MASTER.get_or_init(|| {
        let (header, _) = format::read_header(VECTOR).expect("the vector reads");
        *format::unwrap(&header, b"vector").expect("the vector opens")
    })
}

fuzz_target!(|data: &[u8]| {
    let _ = format::read_header(data);
    let (_, body) = format::read_header(VECTOR).expect("the vector reads");
    let mut file = VECTOR[..body].to_vec();
    file.extend_from_slice(&crypto::seal(master(), data, &VECTOR[..body]));
    let _ = format::read_contents(&file, master());
});
