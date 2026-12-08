//! A secret as a client sends it over the bus, in a plain session.

#![no_main]

use libfuzzer_sys::fuzz_target;
use meridian_keyring::sessions::{Secret, Session};
use zbus::zvariant::{Endian, Value, serialized};

fuzz_target!(|data: &[u8]| {
    let Ok((session, _)) = Session::open(
        ":1.1".to_owned(),
        "/org/freedesktop/secrets/session/s1".to_owned(),
        "plain",
        &Value::from(""),
    ) else {
        return;
    };
    let context = serialized::Context::new_dbus(Endian::Little, 0);
    let encoded = serialized::Data::new(data, context);
    if let Ok((secret, _)) = encoded.deserialize::<Secret>() {
        let _ = session.decode(&secret);
    }
});
