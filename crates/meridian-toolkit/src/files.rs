//! Files and folders chosen through the desktop portal's file chooser,
//! opened over the app's window, and the folder an app keeps its own
//! files in.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
};

use futures_util::StreamExt;
use zbus::{
    MatchRule, MessageStream,
    fdo::DBusProxy,
    message::Type,
    zvariant::{OwnedValue, Value},
};

use crate::{bus, export::Exported};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const FILE_CHOOSER: &str = "org.freedesktop.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.portal.Request";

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

/// Why nothing was chosen, other than the person closing the chooser.
#[derive(Debug, thiserror::Error)]
pub enum ChooseError {
    #[error("the session bus cannot be reached: {0}")]
    Bus(#[source] zbus::Error),
    #[error("the file chooser cannot be opened: {0}")]
    Unopened(#[source] zbus::Error),
    #[error("the file chooser went away")]
    Lost,
}

type Options = HashMap<&'static str, Value<'static>>;

type Parent = Box<dyn Fn() -> Option<Exported>>;

thread_local! {
    static PARENT: RefCell<Option<Parent>> = RefCell::default();
}

/// Has the choosers opened from now on go over the window `export` hands
/// out, as `move || display.export(&surface)`.
pub fn over(export: impl Fn() -> Option<Exported> + 'static) {
    PARENT.set(Some(Box::new(export)));
}

/// The paths chosen, none when the chooser was closed without choosing.
///
/// # Errors
/// When the portal cannot be reached or asked, or goes away.
pub async fn open(asked: Asked<'_>) -> Result<Vec<PathBuf>, ChooseError> {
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
pub async fn save(saving: Saving<'_>) -> Result<Option<PathBuf>, ChooseError> {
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

async fn ask(method: &str, title: &str, mut options: Options) -> Result<Vec<PathBuf>, ChooseError> {
    // Its own among the program's requests; the path holds the caller's.
    static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let bus = bus::session().await.map_err(ChooseError::Bus)?;
    let token = format!(
        "meridian_toolkit_{}",
        ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let sender = bus
        .unique_name()
        .map(|name| name.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let request = format!("{PORTAL_PATH}/request/{sender}/{token}");
    // Only the portal answers: paths chosen by anyone else are not taken.
    let portal = DBusProxy::new(&bus)
        .await
        .map_err(ChooseError::Bus)?
        .get_name_owner(PORTAL.try_into().expect("the portal's name"))
        .await
        .map_err(|error| ChooseError::Unopened(error.into()))?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(portal.as_str())
        .and_then(|rule| rule.path(request.as_str()))
        .and_then(|rule| rule.interface(REQUEST))
        .and_then(|rule| rule.member("Response"))
        .map_err(ChooseError::Bus)?
        .build();
    // Listened for before asking, as the answer can come at once.
    let mut responses = MessageStream::for_match_rule(rule, &bus, None)
        .await
        .map_err(ChooseError::Bus)?;
    options.insert("handle_token", Value::from(token));
    options.insert("modal", Value::from(true));
    // Kept until the chooser is gone, as its handle is valid only so long.
    let parent = PARENT.with_borrow(|export| export.as_ref().and_then(|export| export()));
    let parent_window = parent
        .as_ref()
        .map(|parent| format!("wayland:{}", parent.handle()))
        .unwrap_or_default();
    bus.call_method(
        Some(PORTAL),
        PORTAL_PATH,
        Some(FILE_CHOOSER),
        method,
        &(parent_window, title, options),
    )
    .await
    .map_err(ChooseError::Unopened)?;
    let (response, results) = loop {
        let Some(said) = responses.next().await else {
            return Err(ChooseError::Lost);
        };
        if let Ok(said) = said
            && let Ok(answer) = said
                .body()
                .deserialize::<(u32, HashMap<String, OwnedValue>)>()
        {
            break answer;
        }
    };
    drop(parent);
    if response != 0 {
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
