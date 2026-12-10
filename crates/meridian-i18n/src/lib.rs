//! Fluent message catalogs with POSIX locale lookup and English fallback:
//! each catalog's English is built in, translations are read from
//! `locale/<language>/<catalog>.ftl` in the data folders for the
//! languages the session asks for, and each message is taken from the first
//! bundle that has it.
//!
//! Messages are looked up by id with [`tr!`]: `tr!(@ CATALOG, "quit")`, or
//! `tr!(@ CATALOG, "saved-name", name = file_name)` for one with
//! variables. A message kept as an id and translated later is marked with
//! [`tr_noop!`].

use std::{borrow::Cow, path::PathBuf, sync::OnceLock};

use fluent_bundle::{FluentArgs, FluentResource, FluentValue, concurrent::FluentBundle};
use unic_langid::{CharacterDirection, LanguageIdentifier};

/// Looks up `id` in `$catalog`, with optional variables:
/// `tr!(@ CATALOG, "saved-name", name = file_name)`.
/// `tr!(@ CATALOG, "id"; &pairs)` takes them as a slice of names and
/// texts.
#[macro_export]
macro_rules! tr {
    (@ $catalog:expr, $id:expr $(,)?) => {
        $crate::Catalog::text(&$catalog, $id, &[])
    };
    (@ $catalog:expr, $id:expr; $pairs:expr $(,)?) => {
        $crate::Catalog::text_with(&$catalog, $id, $pairs)
    };
    (@ $catalog:expr, $id:expr, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::Catalog::text(
            &$catalog,
            $id,
            &[$((::core::stringify!($name), $crate::Arg::from($value))),+],
        )
    };
    ($($invalid:tt)*) => {
        ::core::compile_error!(
            "tr! requires a catalog: tr!(@ CATALOG, \"id\") or tr!(@ CATALOG, \"id\", key = value)"
        )
    };
}

/// Marks the id of a message kept to be translated where it is shown, as
/// in a constant.
#[macro_export]
macro_rules! tr_noop {
    ($id:literal) => {
        $id
    };
}

/// A variable's value: a text, or a number, which chooses among plural
/// forms and is written as the language writes numbers.
#[derive(Debug, Clone)]
pub enum Arg<'a> {
    Text(Cow<'a, str>),
    Number(f64),
}

impl<'a> From<&'a str> for Arg<'a> {
    fn from(text: &'a str) -> Self {
        Arg::Text(Cow::Borrowed(text))
    }
}

impl<'a> From<&'a String> for Arg<'a> {
    fn from(text: &'a String) -> Self {
        Arg::Text(Cow::Borrowed(text))
    }
}

impl From<String> for Arg<'_> {
    fn from(text: String) -> Self {
        Arg::Text(Cow::Owned(text))
    }
}

impl<'a> From<&'a &str> for Arg<'a> {
    fn from(text: &'a &str) -> Self {
        Arg::Text(Cow::Borrowed(text))
    }
}

impl<'a> From<&'a Cow<'_, str>> for Arg<'a> {
    fn from(text: &'a Cow<'_, str>) -> Self {
        Arg::Text(Cow::Borrowed(text))
    }
}

impl<'a> From<Cow<'a, str>> for Arg<'a> {
    fn from(text: Cow<'a, str>) -> Self {
        Arg::Text(text)
    }
}

macro_rules! numbers {
    ($($number:ty),+) => {
        $(
            impl From<$number> for Arg<'_> {
                fn from(number: $number) -> Self {
                    Arg::Number(f64::from(number))
                }
            }
            impl From<&$number> for Arg<'_> {
                fn from(number: &$number) -> Self {
                    Arg::Number(f64::from(*number))
                }
            }
        )+
    };
}

macro_rules! counts {
    ($($count:ty),+) => {
        $(
            impl From<$count> for Arg<'_> {
                fn from(count: $count) -> Self {
                    Arg::Number(count as f64)
                }
            }
            impl From<&$count> for Arg<'_> {
                fn from(count: &$count) -> Self {
                    Arg::Number(*count as f64)
                }
            }
        )+
    };
}

numbers!(u8, u16, u32, i8, i16, i32, f32, f64);
counts!(u64, usize, i64, isize);

/// A program's messages: its English, and the translations found for the
/// session's languages, read the first time a message is asked for.
pub struct Catalog {
    name: &'static str,
    english: &'static str,
    builtins: &'static [(&'static str, &'static str)],
    bundles: OnceLock<Vec<FluentBundle<FluentResource>>>,
}

impl Catalog {
    /// The catalog `name`, with `english` as its own messages, the
    /// contents of its `en-US/<name>.ftl`.
    pub const fn new(name: &'static str, english: &'static str) -> Self {
        Self::with_builtins(name, english, &[])
    }

    /// The catalog `name`, with `english` and embedded fallback translations
    /// `(language_tag, ftl_source)` used when no on-disk file exists for that
    /// language.
    pub const fn with_builtins(
        name: &'static str,
        english: &'static str,
        builtins: &'static [(&'static str, &'static str)],
    ) -> Self {
        Self {
            name,
            english,
            builtins,
            bundles: OnceLock::new(),
        }
    }

    /// The message `id` with `args`; the id itself, and a warning, for a
    /// message no catalog has.
    pub fn text(&self, id: &str, args: &[(&str, Arg)]) -> String {
        let mut fluent = FluentArgs::with_capacity(args.len());
        for (name, value) in args {
            let value = match value {
                Arg::Text(text) => FluentValue::from(text.as_ref()),
                Arg::Number(number) => FluentValue::from(*number),
            };
            fluent.set(*name, value);
        }
        for bundle in self.bundles() {
            let Some(pattern) = bundle.get_message(id).and_then(|message| message.value()) else {
                continue;
            };
            let mut errors = Vec::new();
            let text = bundle.format_pattern(pattern, Some(&fluent), &mut errors);
            if !errors.is_empty() {
                tracing::warn!("the message {id} of {} has errors: {errors:?}", self.name);
            }
            return text.into_owned();
        }
        tracing::warn!("{} has no message {id}", self.name);
        id.to_owned()
    }

    /// [`Catalog::text`] with variables that are all texts.
    pub fn text_with(&self, id: &str, pairs: &[(&str, &str)]) -> String {
        let args: Vec<(&str, Arg)> = pairs
            .iter()
            .map(|(name, value)| (*name, Arg::from(*value)))
            .collect();
        self.text(id, &args)
    }

    fn bundles(&self) -> &[FluentBundle<FluentResource>] {
        self.bundles.get_or_init(|| {
            let variable = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
            let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .find_map(variable);
            self.load(
                &languages(locale.as_deref(), variable("LANGUAGE").as_deref()),
                &meridian_dirs::data_folders(),
            )
        })
    }

    fn load(
        &self,
        languages: &[LanguageIdentifier],
        folders: &[PathBuf],
    ) -> Vec<FluentBundle<FluentResource>> {
        let mut bundles: Vec<_> = languages
            .iter()
            .filter_map(|language| self.translation(language, folders))
            .collect();
        let english: LanguageIdentifier = "en-US".parse().expect("English");
        bundles.extend(bundle(english, self.english.to_owned(), self.name));
        bundles
    }

    fn translation(
        &self,
        language: &LanguageIdentifier,
        folders: &[PathBuf],
    ) -> Option<FluentBundle<FluentResource>> {
        let file = format!("locale/{language}/{}.ftl", self.name);
        if let Some(path) = folders
            .iter()
            .map(|folder| folder.join(&file))
            .find(|path| path.is_file())
        {
            let text = std::fs::read_to_string(&path)
                .inspect_err(|error| tracing::warn!("{} is not read: {error}", path.display()))
                .ok()?;
            return bundle(language.clone(), text, &path.display().to_string());
        }
        let exact = language.to_string();
        let base = language.language.as_str();
        let (_, text) = self
            .builtins
            .iter()
            .find(|(tag, _)| tag.eq_ignore_ascii_case(&exact))
            .or_else(|| {
                self.builtins
                    .iter()
                    .find(|(tag, _)| tag.eq_ignore_ascii_case(base))
            })?;
        bundle(language.clone(), (*text).to_owned(), self.name)
    }
}

fn bundle(
    language: LanguageIdentifier,
    text: String,
    from: &str,
) -> Option<FluentBundle<FluentResource>> {
    let resource = FluentResource::try_new(text).unwrap_or_else(|(resource, errors)| {
        tracing::warn!("{from} is read in part: {errors:?}");
        resource
    });
    // Variables are set apart from the text around them only where the
    // language is written right to left, so that a name in another
    // direction does not reorder it.
    let isolating = language.character_direction() == CharacterDirection::RTL;
    let mut bundle = FluentBundle::new_concurrent(vec![language]);
    bundle.set_use_isolating(isolating);
    bundle
        .add_resource(resource)
        .inspect_err(|errors| tracing::warn!("{from} repeats messages: {errors:?}"))
        .ok()?;
    Some(bundle)
}

fn languages(locale: Option<&str>, listed: Option<&str>) -> Vec<LanguageIdentifier> {
    // As gettext does, LANGUAGE is followed only beside a locale that is
    // not C.
    let Some(locale) = locale.filter(|locale| posix_language(locale).is_some()) else {
        return Vec::new();
    };
    let mut languages = Vec::new();
    for name in listed.unwrap_or_default().split(':').chain([locale]) {
        let Some(language) = posix_language(name) else {
            continue;
        };
        let alone = LanguageIdentifier::from_parts(language.language, None, None, &[]);
        for candidate in [language, alone] {
            if !languages.contains(&candidate) {
                languages.push(candidate);
            }
        }
    }
    languages
}

/// The language of a POSIX locale, as in `pt_BR.UTF-8@euro`; none for the
/// C locale.
fn posix_language(posix: &str) -> Option<LanguageIdentifier> {
    let name = posix.split(['.', '@']).next().unwrap_or_default();
    if matches!(name, "C" | "POSIX" | "") {
        return None;
    }
    name.replace('_', "-").parse().ok()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Catalog, languages};

    const ENGLISH: &str = "\
saved-name = Saved { $name }
files-left =
    { $count ->
        [one] One file left
       *[other] { $count } files left
    }
quit = Quit
";

    fn with_german(german: &str) -> (Catalog, tempfile::TempDir) {
        let data = tempfile::tempdir().expect("a folder");
        let folder = data.path().join("locale/de");
        std::fs::create_dir_all(&folder).expect("the language's folder");
        std::fs::write(folder.join("test.ftl"), german).expect("the translation");
        let catalog = Catalog::new("test", ENGLISH);
        let chosen = languages(Some("de_DE.UTF-8"), None);
        let loaded = catalog.load(&chosen, &[PathBuf::from(data.path())]);
        assert!(catalog.bundles.set(loaded).is_ok());
        (catalog, data)
    }

    #[test]
    fn a_message_is_taken_from_the_translation_and_english_where_it_has_none() {
        let (catalog, _data) = with_german("saved-name = { $name } gespeichert\n");
        assert_eq!(
            crate::tr!(@ catalog, "saved-name", name = "notes.txt"),
            "notes.txt gespeichert"
        );
        assert_eq!(crate::tr!(@ catalog, "quit"), "Quit");
        assert_eq!(crate::tr!(@ catalog, "quit",), "Quit");
        assert_eq!(crate::tr!(@ catalog, "nowhere"), "nowhere");
    }

    #[test]
    fn tr_accepts_catalog_expressions_and_borrowed_numbers() {
        struct Holder {
            catalog: Catalog,
        }
        let (catalog, _data) = with_german("");
        let holder = Holder { catalog };
        let one = 1_u32;
        let three = 3_usize;
        assert_eq!(crate::tr!(@ &holder.catalog, "quit"), "Quit");
        assert_eq!(
            crate::tr!(@ holder.catalog, "saved-name"; &[("name", "a.txt")]),
            "Saved a.txt"
        );
        assert_eq!(
            crate::tr!(@ holder.catalog, "files-left", count = &one),
            "One file left"
        );
        assert_eq!(
            crate::tr!(@ holder.catalog, "files-left", count = &three,),
            "3 files left"
        );
    }

    #[test]
    fn a_count_chooses_the_form_its_language_has_for_it() {
        let (catalog, _data) = with_german("");
        assert_eq!(
            crate::tr!(@ catalog, "files-left", count = 1),
            "One file left"
        );
        assert_eq!(
            crate::tr!(@ catalog, "files-left", count = 3_usize),
            "3 files left"
        );
    }

    #[test]
    fn languages_are_tried_as_listed_then_the_locale_s_each_then_alone() {
        let names = |chosen: Vec<unic_langid::LanguageIdentifier>| {
            chosen.iter().map(ToString::to_string).collect::<Vec<_>>()
        };
        assert_eq!(
            names(languages(Some("pt_BR.UTF-8"), Some("fr_CA:de"))),
            ["fr-CA", "fr", "de", "pt-BR", "pt"]
        );
        assert_eq!(languages(Some("C.UTF-8"), Some("de")), [""; 0]);
        assert_eq!(languages(None, None), [""; 0]);
    }
}
