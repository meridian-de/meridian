//! A secret as a client sends it over the bus, in a plain session.

#![no_main]

use glib::prelude::*;
use libfuzzer_sys::fuzz_target;
use meridian_keyring::sessions::Session;

fuzz_target!(|data: &[u8]| {
    let Ok((session, _)) = Session::open(
        ":1.1".to_owned(),
        "/org/freedesktop/secrets/session/s1".to_owned(),
        "plain",
        &"".to_variant(),
    ) else {
        return;
    };
    let secret = glib::Variant::from_data_with_type(
        data.to_vec(),
        glib::VariantTy::new("(oayays)").unwrap(),
    );
    let _ = session.decode(&secret.normal_form());
});
