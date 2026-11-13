//! Files and folders chosen through the desktop portal's file chooser,
//! opened over the app's window.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use futures_channel::oneshot;
use gio::prelude::*;
use glib::Variant;

use crate::export::Exported;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const FILE_CHOOSER: &str = "org.freedesktop.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.portal.Request";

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
    Bus(#[source] glib::Error),
    #[error("the file chooser cannot be opened: {0}")]
    Unopened(#[source] glib::Error),
    #[error("the file chooser went away")]
    Lost,
}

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
    let options = glib::VariantDict::new(None);
    options.insert("directory", asked.folder);
    options.insert("multiple", asked.multiple);
    filtered(&options, asked.filters);
    ask("OpenFile", asked.title, options).await
}

/// The path to save to, none when the chooser was closed without one.
///
/// # Errors
/// When the portal cannot be reached or asked, or goes away.
pub async fn save(saving: Saving<'_>) -> Result<Option<PathBuf>, ChooseError> {
    let options = glib::VariantDict::new(None);
    options.insert("current_name", saving.name);
    if let Some(folder) = saving.folder {
        // A path as bytes ending in a nul, as the portal takes it.
        let mut bytes = folder.as_os_str().as_encoded_bytes().to_vec();
        bytes.push(0);
        options.insert("current_folder", bytes);
    }
    filtered(&options, saving.filters);
    Ok(ask("SaveFile", saving.title, options)
        .await?
        .into_iter()
        .next())
}

fn filtered(options: &glib::VariantDict, filters: &[(&str, &[&str])]) {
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
    options.insert("filters", &filters);
}

async fn ask(
    method: &str,
    title: &str,
    options: glib::VariantDict,
) -> Result<Vec<PathBuf>, ChooseError> {
    let bus = gio::bus_get_future(gio::BusType::Session)
        .await
        .map_err(ChooseError::Bus)?;
    let token = format!("meridian_toolkit_{}", glib::random_int());
    let sender = bus
        .unique_name()
        .map(|name| name.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let request = format!("{PORTAL_PATH}/request/{sender}/{token}");
    let (told, answer) = oneshot::channel::<(u32, HashMap<String, Variant>)>();
    let told = Rc::new(RefCell::new(Some(told)));
    // Listened for before asking, as the answer can come at once.
    let subscription = bus.subscribe_to_signal(
        Some(PORTAL),
        Some(REQUEST),
        Some("Response"),
        Some(&request),
        None,
        gio::DBusSignalFlags::NO_MATCH_RULE,
        move |signal| {
            if let Some(answer) = signal.parameters.get::<(u32, HashMap<String, Variant>)>()
                && let Some(told) = told.borrow_mut().take()
            {
                let _ = told.send(answer);
            }
        },
    );
    options.insert("handle_token", &token);
    options.insert("modal", true);
    // Kept until the chooser is gone, as its handle is valid only so long.
    let parent = PARENT.with_borrow(|export| export.as_ref().and_then(|export| export()));
    let parent_window = parent
        .as_ref()
        .map(|parent| format!("wayland:{}", parent.handle()))
        .unwrap_or_default();
    let asked = bus
        .call_future(
            Some(PORTAL),
            PORTAL_PATH,
            FILE_CHOOSER,
            method,
            Some(&Variant::tuple_from_iter([
                parent_window.to_variant(),
                title.to_variant(),
                options.end(),
            ])),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await;
    let result = match asked {
        Ok(_) => answer.await.map_err(|_| ChooseError::Lost),
        Err(error) => Err(ChooseError::Unopened(error)),
    };
    drop(subscription);
    drop(parent);
    let (response, results) = result?;
    if response != 0 {
        return Ok(Vec::new());
    }
    let uris = results
        .get("uris")
        .and_then(glib::Variant::get::<Vec<String>>)
        .unwrap_or_default();
    Ok(uris
        .iter()
        .filter_map(|uri| gio::File::for_uri(uri).path())
        .collect())
}
