//! The toolkit's own strings, from a catalog of its own, so that an
//! app's catalog never needs them.

pub(crate) static CATALOGUE: meridian_i18n::Catalogue = meridian_i18n::Catalogue::new(
    "meridian-toolkit",
    include_str!("../locale/en-US/meridian-toolkit.ftl"),
);

macro_rules! tr {
    ($($message:tt)+) => {
        meridian_i18n::tr!(@ $crate::i18n::CATALOGUE, $($message)+)
    };
}

pub(crate) use tr;
