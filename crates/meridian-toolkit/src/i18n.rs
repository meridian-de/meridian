//! The toolkit's own strings, from a catalog of its own, so that an
//! app's catalog never needs them.

const EN_US: &str = include_str!("../locale/en-US/meridian-toolkit.ftl");
const RU: &str = include_str!("../locale/ru/meridian-toolkit.ftl");
const UK: &str = include_str!("../locale/uk/meridian-toolkit.ftl");

pub(crate) static CATALOG: meridian_i18n::Catalog =
    meridian_i18n::Catalog::with_builtins("meridian-toolkit", EN_US, &[("ru", RU), ("uk", UK)]);

macro_rules! tr {
    ($($message:tt)+) => {
        meridian_i18n::tr!(@ $crate::i18n::CATALOG, $($message)+)
    };
}

pub(crate) use tr;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{EN_US, RU, UK};

    fn keys(source: &str) -> BTreeSet<&str> {
        source
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| line.split_once('=').map(|(key, _)| key.trim()))
            .collect()
    }

    #[test]
    fn bundled_translations_cover_all_english_keys() {
        let english = keys(EN_US);
        assert_ne!(english, BTreeSet::default());
        assert_eq!(keys(RU), english, "ru keys match en-US");
        assert_eq!(keys(UK), english, "uk keys match en-US");
    }
}
