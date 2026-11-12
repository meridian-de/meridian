//! The toolkit's own strings, translated from a catalog of its own: an
//! app's catalog, whatever it is called, never needs them, and the
//! toolkit never chooses the process's catalog.

use std::sync::Once;

const DOMAIN: &str = "meridian-toolkit";

pub(crate) fn gettext(msgid: &str) -> String {
    static BOUND: Once = Once::new();
    BOUND.call_once(|| meridian_i18n::bind(DOMAIN));
    meridian_i18n::dgettext(DOMAIN, msgid)
}
