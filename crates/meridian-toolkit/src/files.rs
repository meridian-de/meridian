//! Files and folders chosen through the desktop portal's file chooser,
//! opened over the app's window, and the folder an app keeps its own
//! files in.

use std::path::{Path, PathBuf};

use zbus::zvariant::Value;

use crate::portal::{self, Answer, Options, PortalError};

const FILE_CHOOSER: &str = "org.freedesktop.portal.FileChooser";

/// The folder the app `id` keeps its own files in:
/// `$XDG_DATA_HOME/ID`, `~/.local/share/ID` where that is not set. It is
/// not made until something is written in it.
pub fn data_folder(id: &str) -> PathBuf {
    meridian_files::user::data_home().join(id)
}

/// What is asked for: files or a folder, one or more, and the patterns
/// files are listed by, each set under its name: globs, or MIME types,
/// which have a slash.
pub struct Asked<'a> {
    pub title: &'a str,
    pub folder: bool,
    pub multiple: bool,
    pub filters: &'a [(&'a str, &'a [&'a str])],
}

/// Where a file is saved: its title, the name offered, the folder it
/// starts in, and the patterns as [`Asked`] has them.
pub struct Saving<'a> {
    pub title: &'a str,
    pub name: &'a str,
    pub folder: Option<&'a Path>,
    pub filters: &'a [(&'a str, &'a [&'a str])],
}

/// The paths chosen, none when the chooser was closed without choosing.
///
/// # Errors
/// When the portal cannot be reached or asked, or goes away.
pub async fn open(asked: Asked<'_>) -> Result<Vec<PathBuf>, PortalError> {
    let mut options = Options::from([
        ("directory", Value::from(asked.folder)),
        ("multiple", Value::from(asked.multiple)),
    ]);
    filtered(&mut options, asked.filters);
    ask("OpenFile", asked.title, options).await
}

/// The path to save to, none when the chooser was closed without one.
///
/// # Errors
/// When the portal cannot be reached or asked, or goes away.
pub async fn save(saving: Saving<'_>) -> Result<Option<PathBuf>, PortalError> {
    let mut options = Options::from([("current_name", Value::from(saving.name.to_owned()))]);
    if let Some(folder) = saving.folder {
        // A path as bytes ending in a nul, as the portal takes it.
        let mut bytes = folder.as_os_str().as_encoded_bytes().to_vec();
        bytes.push(0);
        options.insert("current_folder", Value::from(bytes));
    }
    filtered(&mut options, saving.filters);
    Ok(ask("SaveFile", saving.title, options)
        .await?
        .into_iter()
        .next())
}

fn filtered(options: &mut Options, filters: &[(&str, &[&str])]) {
    if filters.is_empty() {
        return;
    }
    let filters: Vec<(String, Vec<(u32, String)>)> = filters
        .iter()
        .map(|(name, patterns)| {
            (
                (*name).to_owned(),
                patterns
                    .iter()
                    .map(|pattern| (u32::from(pattern.contains('/')), (*pattern).to_owned()))
                    .collect(),
            )
        })
        .collect();
    options.insert("filters", Value::from(filters));
}

async fn ask(method: &str, title: &str, mut options: Options) -> Result<Vec<PathBuf>, PortalError> {
    options.insert("modal", Value::from(true));
    let (answer, results) = portal::request(FILE_CHOOSER, method, options, |parent, options| {
        (parent, title.to_owned(), options)
    })
    .await?;
    if answer == Answer::Declined {
        return Ok(Vec::new());
    }
    let uris = results
        .get("uris")
        .and_then(|uris| uris.try_clone().ok())
        .and_then(|uris| Vec::<String>::try_from(uris).ok())
        .unwrap_or_default();
    Ok(uris
        .iter()
        .filter_map(|uri| meridian_desktop::exec::path_of_uri(uri))
        .collect())
}
