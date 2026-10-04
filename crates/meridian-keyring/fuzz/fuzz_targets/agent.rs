//! What ssh clients and the agent send the proxy, and `.pub` files.

#![no_main]

use libfuzzer_sys::fuzz_target;
use meridian_keyring::agent;

fuzz_target!(|data: &[u8]| {
    let _ = agent::parse_identities(data);
    let _ = agent::signing_key(data);
    let _ = agent::parse_public_key(&String::from_utf8_lossy(data));
    let mut stream = data;
    while let Ok(Some(_)) = agent::read_message(&mut stream) {}
});
