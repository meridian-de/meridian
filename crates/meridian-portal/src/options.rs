//! Reading the vardict an app attaches to a portal call. A key missing, or
//! holding something else than it should, is never an error: the app did
//! not care.

use glib::{VariantDict, variant::FromVariant};

pub fn option<T: FromVariant>(options: &VariantDict, key: &str) -> Option<T> {
    options.lookup(key).ok().flatten()
}

pub fn flag(options: &VariantDict, key: &str, fallback: bool) -> bool {
    option(options, key).unwrap_or(fallback)
}

pub fn text(options: &VariantDict, key: &str) -> String {
    option(options, key).unwrap_or_default()
}
