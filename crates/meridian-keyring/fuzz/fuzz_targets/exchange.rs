//! The prompter's secret exchange text.

#![no_main]

use libfuzzer_sys::fuzz_target;
use meridian_keyring::exchange::Exchange;

fuzz_target!(|data: &[u8]| {
    let _ = Exchange::new().receive(&String::from_utf8_lossy(data));
});
