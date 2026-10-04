//! Control and askpass requests.

#![no_main]

use libfuzzer_sys::fuzz_target;
use meridian_keyring::{askpass, control};

fuzz_target!(|data: &[u8]| {
    let _ = control::read_request(&mut &data[..]);
    let _ = askpass::read_question(&mut &data[..]);
});
