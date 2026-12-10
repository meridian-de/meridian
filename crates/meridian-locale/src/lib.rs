//! The Meridian session's Fluent message catalog.
//!
//! Messages are looked up by id with [`tr!`]: `tr!("search")`, or
//! `tr!("saved-name", name = file_name)` for one with variables. A message
//! kept as an id and translated later is marked with [`tr_noop!`].

#[doc(hidden)]
pub use meridian_i18n as __i18n;
pub use meridian_i18n::{Catalog, tr_noop};

/// The catalog used by the Meridian session's programs.
pub static MERIDIAN: Catalog = Catalog::new(
    "meridian",
    include_str!("../../../locale/en-US/meridian.ftl"),
);

/// Looks up `id` in [`MERIDIAN`], with optional variables:
/// `tr!("saved-name", name = file_name)`, or `tr!("id"; &pairs)` for a
/// slice of name-value text pairs.
#[macro_export]
macro_rules! tr {
    ($($rest:tt)+) => {
        $crate::__i18n::tr!(@ $crate::MERIDIAN, $($rest)+)
    };
}

#[cfg(test)]
mod tests {
    use crate::tr_noop;

    #[test]
    fn tr_macros_resolve_session_messages() {
        let search = crate::tr!("search");
        assert!(!search.is_empty() && search != "search", "{search}");
        assert_eq!(crate::tr!("search",), search);
        assert!(crate::tr!("secret-of-app", app = "demo").contains("demo"));
        assert!(crate::tr!("secret-of-app"; &[("app", "demo")]).contains("demo"));
        assert_eq!(tr_noop!("search"), "search");
    }
}
