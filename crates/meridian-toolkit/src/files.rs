//! XDG desktop portal file and folder choosers opened over the active app
//! window, plus per-app data directory lookup.
//!
//! Build options with [`Asked`] or [`Saving`] and pass them to [`open`] or
//! [`save`] inside an async task spawned on [`Sender`](crate::Sender).
//!
//! ```
//! use meridian_toolkit::files::{Asked, Saving};
//!
//! let open_opts = Asked::new("Open Document")
//!     .multiple(true)
//!     .filter("Markdown", ["*.md"]);
//! assert!(open_opts.multiple);
//!
//! let save_opts = Saving::new("Save Copy", "notes.md");
//! assert_eq!(save_opts.name, "notes.md");
//! ```

use std::path::PathBuf;

use zbus::zvariant::Value;

use crate::portal::{self, Answer, Options, PortalError};

const FILE_CHOOSER: &str = "org.freedesktop.portal.FileChooser";

/// The folder the app `id` keeps its own files in:
/// `$XDG_DATA_HOME/ID`, `~/.local/share/ID` where that is not set. It is
/// not made until something is written in it.
pub fn data_folder(id: &str) -> PathBuf {
    meridian_dirs::data_home().join(id)
}

/// Options for opening files or folders through the desktop portal: whether to
/// pick folders, allow multiple choices, start in a specific folder, customize
/// the confirm button label, and filter by globs or MIME types (containing `/`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub struct Asked {
    pub title: String,
    pub folder: bool,
    pub multiple: bool,
    pub filters: Vec<(String, Vec<String>)>,
    pub current_folder: Option<PathBuf>,
    pub accept_label: Option<String>,
}

impl Asked {
    /// Creates an open-chooser request titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    /// Chooses folders instead of files when `folder` is true.
    pub fn folder(mut self, folder: bool) -> Self {
        self.folder = folder;
        self
    }

    /// Allows selecting more than one path when `multiple` is true.
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.multiple = multiple;
        self
    }

    /// Opens the chooser starting in `folder`.
    pub fn current_folder(mut self, folder: impl Into<PathBuf>) -> Self {
        self.current_folder = Some(folder.into());
        self
    }

    /// Overrides the confirmation button label (for example `"Import"`).
    pub fn accept_label(mut self, label: impl Into<String>) -> Self {
        self.accept_label = Some(label.into());
        self
    }

    /// Appends a file filter group named `name` matching `patterns` (globs such
    /// as `"*.png"` or MIME types containing `'/'`).
    pub fn filter(
        mut self,
        name: impl Into<String>,
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.filters
            .push((name.into(), patterns.into_iter().map(Into::into).collect()));
        self
    }
}

/// Options for choosing a save path through the desktop portal: dialog title,
/// suggested filename, starting folder, confirm label, and file filters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub struct Saving {
    pub title: String,
    pub name: String,
    pub folder: Option<PathBuf>,
    pub filters: Vec<(String, Vec<String>)>,
    pub accept_label: Option<String>,
}

impl Saving {
    /// Creates a save-chooser request titled `title` offering filename `name`.
    pub fn new(title: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            name: name.into(),
            ..Self::default()
        }
    }

    /// Opens the chooser starting in `folder`.
    pub fn folder(mut self, folder: impl Into<PathBuf>) -> Self {
        self.folder = Some(folder.into());
        self
    }

    /// Overrides the confirmation button label (for example `"Export"`).
    pub fn accept_label(mut self, label: impl Into<String>) -> Self {
        self.accept_label = Some(label.into());
        self
    }

    /// Appends a file filter group named `name` matching `patterns`.
    pub fn filter(
        mut self,
        name: impl Into<String>,
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.filters
            .push((name.into(), patterns.into_iter().map(Into::into).collect()));
        self
    }
}

/// The paths chosen, none when the chooser was closed without choosing.
///
/// # Errors
/// When the portal cannot be reached or asked, or goes away.
pub async fn open(asked: Asked) -> Result<Vec<PathBuf>, PortalError> {
    let mut options = Options::from([
        ("directory", Value::from(asked.folder)),
        ("multiple", Value::from(asked.multiple)),
    ]);
    if let Some(folder) = &asked.current_folder {
        insert_folder(&mut options, folder);
    }
    if let Some(label) = asked.accept_label {
        options.insert("accept_label", Value::from(label));
    }
    filtered(&mut options, &asked.filters);
    ask("OpenFile", &asked.title, options).await
}

/// The path to save to, none when the chooser was closed without one.
///
/// # Errors
/// When the portal cannot be reached or asked, or goes away.
pub async fn save(saving: Saving) -> Result<Option<PathBuf>, PortalError> {
    let mut options = Options::from([("current_name", Value::from(saving.name))]);
    if let Some(folder) = &saving.folder {
        insert_folder(&mut options, folder);
    }
    if let Some(label) = saving.accept_label {
        options.insert("accept_label", Value::from(label));
    }
    filtered(&mut options, &saving.filters);
    Ok(ask("SaveFile", &saving.title, options)
        .await?
        .into_iter()
        .next())
}

fn insert_folder(options: &mut Options, folder: &std::path::Path) {
    // A path as bytes ending in a nul, as the portal takes it.
    let mut bytes = folder.as_os_str().as_encoded_bytes().to_vec();
    bytes.push(0);
    options.insert("current_folder", Value::from(bytes));
}

fn filtered(options: &mut Options, filters: &[(String, Vec<String>)]) {
    if filters.is_empty() {
        return;
    }
    let filters: Vec<(String, Vec<(u32, String)>)> = filters
        .iter()
        .map(|(name, patterns)| {
            (
                name.clone(),
                patterns
                    .iter()
                    .map(|pattern| (u32::from(pattern.contains('/')), pattern.clone()))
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
