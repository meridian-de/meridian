//! The locale data file: `MERIDIAN_LOCALE_DATA` when it is set, for a build
//! not installed, else `meridian/locale-data.postcard` in the data folders.

use std::{path::PathBuf, sync::OnceLock};

use icu_datetime::{
    DateTimeFormatter, DateTimeFormatterLoadError, DateTimeFormatterPreferences,
    fieldsets::enums::CompositeDateTimeFieldSet,
};
use icu_locale::{Locale, fallback::LocaleFallbacker};
use icu_provider_adapters::fallback::LocaleFallbackProvider;
use icu_provider_blob::BlobDataProvider;

type Provider = LocaleFallbackProvider<BlobDataProvider>;

fn provider() -> Option<&'static Provider> {
    static PROVIDER: OnceLock<Option<Provider>> = OnceLock::new();
    PROVIDER
        .get_or_init(|| {
            let path = file()?;
            let read = std::fs::read(&path)
                .map_err(|error| error.to_string())
                .and_then(|bytes| {
                    // Kept for as long as the process runs, shared by its
                    // threads.
                    let bytes: &'static [u8] = Box::leak(bytes.into_boxed_slice());
                    BlobDataProvider::try_new_from_static_blob(bytes)
                        .map_err(|error| error.to_string())
                })
                .and_then(|blob| {
                    let fallbacker = LocaleFallbacker::try_new_with_buffer_provider(&blob)
                        .map_err(|error| error.to_string())?;
                    Ok(LocaleFallbackProvider::new(blob, fallbacker))
                });
            read.inspect_err(|error| {
                tracing::warn!(
                    "the locale data in {} was not read: {error}",
                    path.display()
                );
            })
            .ok()
        })
        .as_ref()
}

fn file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MERIDIAN_LOCALE_DATA") {
        return Some(PathBuf::from(path));
    }
    let found = meridian_dirs::data_folders()
        .into_iter()
        .map(|folder| folder.join("meridian/locale-data.postcard"))
        .find(|path| path.is_file());
    if found.is_none() {
        tracing::warn!("no locale data: dates are written in English");
    }
    found
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum FormatError {
    #[error("no locale data")]
    NoLocaleData,
    #[error(transparent)]
    Load(#[from] DateTimeFormatterLoadError),
}

pub(crate) fn formatter(
    preferences: DateTimeFormatterPreferences,
    field_set: CompositeDateTimeFieldSet,
) -> Result<DateTimeFormatter<CompositeDateTimeFieldSet>, FormatError> {
    let provider = provider().ok_or(FormatError::NoLocaleData)?;
    Ok(DateTimeFormatter::try_new_with_buffer_provider(
        provider,
        preferences,
        field_set,
    )?)
}

pub(crate) fn first_weekday(locale: &Locale) -> jiff::civil::Weekday {
    use icu_calendar::types::Weekday as Day;
    use jiff::civil::Weekday;
    let first = provider().and_then(|provider| {
        icu_calendar::week::WeekInformation::try_new_with_buffer_provider(provider, locale.into())
            .ok()
    });
    match first.map(|week| week.first_weekday) {
        Some(Day::Sunday) => Weekday::Sunday,
        Some(Day::Tuesday) => Weekday::Tuesday,
        Some(Day::Wednesday) => Weekday::Wednesday,
        Some(Day::Thursday) => Weekday::Thursday,
        Some(Day::Friday) => Weekday::Friday,
        Some(Day::Saturday) => Weekday::Saturday,
        Some(Day::Monday) | None => Weekday::Monday,
    }
}
