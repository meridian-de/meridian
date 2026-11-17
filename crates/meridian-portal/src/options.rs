//! Reading the vardict an app attaches to a portal call. A key missing, or
//! holding something else than it should, is never an error: the app did
//! not care.

use meridian_loop::bus::Properties;
use zbus::zvariant::OwnedValue;

pub fn option<T: TryFrom<OwnedValue>>(options: &Properties, key: &str) -> Option<T> {
    meridian_loop::bus::get(options, key)
}

pub fn flag(options: &Properties, key: &str, fallback: bool) -> bool {
    option(options, key).unwrap_or(fallback)
}

pub fn text(options: &Properties, key: &str) -> String {
    option(options, key).unwrap_or_default()
}
