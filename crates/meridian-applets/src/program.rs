//! Applets that are programs: a folder with a manifest, `applet.ini`, and
//! the program it names, which the shell runs and talks to in lines of
//! JSON. Found in a source, one runs only once enabled. A source is a
//! folder of applets, or itself an applet's folder.
//!
//! The manifest is a key file:
//!
//! ```ini
//! [Applet]
//! Id=someone/weather
//! Name=Weather
//! Name[de]=Wetter
//! Description=The weather where you are
//! Icon=weather-clear-symbolic
//! Exec=run
//! Places=panel;dock;
//! ```
//!
//! The id is the author and a name; placed more than once, each instance is
//! the id and a number, "someone/weather#2". `Exec` is a path in the folder,
//! run with the folder as its working directory, `MERIDIAN_APPLET_INSTANCE`
//! set to the instance and `MERIDIAN_APPLET_PLACE` to "panel" or "dock"; one
//! that leads out of the folder, by `..` or a link, leaves the applet out.
//! `Places` leaves out the dock unless it names it.
//!
//! The program writes what it shows to its standard output, one JSON
//! object a line, of at most a mebibyte; a longer one is passed over. A
//! line says only what changed; a key left out stays as it was, and null
//! clears it:
//!
//! ```json
//! {"icon": "weather-few-clouds-symbolic", "label": "18°", "tooltip": "Kyiv",
//!  "urgent": false,
//!  "menu": [{"id": "refresh", "label": "Refresh"}, {"separator": true},
//!           {"id": "metric", "label": "Metric", "checked": true},
//!           {"label": "More", "submenu": [{"id": "about", "label": "About"}]}],
//!  "card": {"title": "Kyiv", "widgets": [
//!     {"type": "label", "text": "Partly cloudy", "style": "dim"},
//!     {"type": "row", "icon": "...", "title": "...", "subtitle": "...",
//!      "id": "alerts", "switch": true},
//!     {"type": "row", "title": "...", "id": "open", "button": "Open"},
//!     {"type": "slider", "id": "volume", "value": 0.4, "min": 0, "max": 1, "step": 0.01},
//!     {"type": "progress", "value": 0.7},
//!     {"type": "image", "path": "/a/picture.png"},
//!     {"type": "buttons", "buttons": [{"id": "go", "label": "Go"}]},
//!     {"type": "separator"},
//!     {"type": "list", "id": "city", "items": [{"id": "lviv", "title": "Lviv", "subtitle": "16°"}]}
//!  ]}}
//! ```
//!
//! A widget of a type the shell does not know shows its `text` if it has
//! one, else nothing.
//!
//! An icon is a name from the icon theme or the path of a picture; until
//! the program names one, the manifest's shows. A label shows beside it on
//! the panel; `label_room` is text as wide as the room kept for it, "100%"
//! say, so that its figures changing do not move what is beside it. A
//! primary click opens the card while there is one, else the menu; a
//! secondary click opens the menu. What is done with it comes to the
//! program's standard input, one JSON object a line:
//!
//! ```json
//! {"event": "settings", "settings": {}}
//! {"event": "click", "button": 1}
//! {"event": "scroll", "dx": 0.0, "dy": 1.0}
//! {"event": "menu", "id": "refresh"}
//! {"event": "menu", "id": "metric", "checked": false}
//! {"event": "opened"}
//! {"event": "card", "id": "alerts", "active": false}
//! {"event": "card", "id": "volume", "value": 0.55}
//! {"event": "card", "id": "go"}
//! {"event": "card", "id": "city", "item": "lviv"}
//! {"event": "closed"}
//! ```
//!
//! The settings come first, and again when they change. A click comes only
//! while there is neither card nor menu to open, or with the middle button.
//! A program that ends is started again after a second, then five; one
//! that ends three times in a minute is left broken, its icon showing so
//! and its tooltip and menu the last line it wrote to its standard error,
//! its menu with Restart. A broken one is tried again after five minutes,
//! then every half hour.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use gio::prelude::*;
use glib::Variant;

use crate::{
    Place,
    settings::Setting,
    sources::{self, Kind},
};

/// The applets enabled, by id, with the source each was enabled from and
/// the commit approved, empty for a folder.
pub const ENABLED: &str = "enabled-applets";
/// The source every user has: applets put in their data folder.
pub const LOCAL_SOURCE: &str = "local";
pub const MANIFEST: &str = "applet.ini";
const GROUP: &str = "Applet";
/// The protocol the shell speaks with programs; a manifest's `Protocol=`
/// names the oldest it works with, the first unless it says.
pub const PROTOCOL: u32 = 2;
/// The shell's action that starts an instance's program again, by the
/// instance's name.
pub const RESTART_ACTION: &str = "restart-applet";
/// What the shell does beyond the first protocol, told to a program
/// written for a later one as it starts.
pub const FEATURES: &[&str] = &[
    "resumed",
    "online",
    "visible",
    "style",
    "gauge",
    "readouts",
    "links",
    "settings_action",
    "notify",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// "author/name", which it is placed by.
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    /// The program, whose folder it runs in.
    pub exec: PathBuf,
    pub places: Vec<Place>,
    /// Whether one shared process serves every instance (`Instances=shared`),
    /// instead of one process per instance.
    pub shared: bool,
    /// The protocol it is written for.
    pub protocol: u32,
    pub folder: PathBuf,
    /// What each instance can be set to, as its `[Setting <key>]` groups
    /// say.
    pub settings: Vec<Setting>,
}

/// Why an applet's manifest was not read.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ManifestError {
    #[error("{}: {source}", .path.display())]
    Unreadable {
        path: PathBuf,
        #[source]
        source: glib::Error,
    },
    #[error("{}: no {key}", .path.display())]
    Missing { path: PathBuf, key: &'static str },
    #[error("{}: the id {id:?} is not author/name", .path.display())]
    Id { path: PathBuf, id: String },
    #[error("{}: the program {exec:?} is not in the applet's folder", .path.display())]
    Outside { path: PathBuf, exec: String },
    #[error("{}: written for protocol {protocol:?}, the shell speaks {PROTOCOL}", .path.display())]
    Protocol { path: PathBuf, protocol: String },
}

impl Manifest {
    /// The manifest in `folder`, translated as the locale has it.
    ///
    /// # Errors
    /// When there is none, or it lacks an id, a name or a program, the id
    /// is not "author/name", or it is written for a later protocol.
    pub fn read(folder: &Path) -> Result<Self, ManifestError> {
        let path = folder.join(MANIFEST);
        let keyfile = glib::KeyFile::new();
        keyfile
            .load_from_file(&path, glib::KeyFileFlags::NONE)
            .map_err(|source| ManifestError::Unreadable {
                path: path.clone(),
                source,
            })?;
        let string = |key: &str| keyfile.string(GROUP, key).ok().map(String::from);
        let localized = |key: &str| {
            keyfile
                .locale_string(GROUP, key, None)
                .ok()
                .map(String::from)
        };
        let missing = |key| ManifestError::Missing {
            path: path.clone(),
            key,
        };
        let id = string("Id").ok_or_else(|| missing("Id"))?;
        let well_formed = id.split_once('/').is_some_and(|(author, name)| {
            !author.is_empty()
                && !name.is_empty()
                && !name.contains('/')
                && !id.contains('#')
                && !id.chars().any(char::is_whitespace)
        });
        if !well_formed {
            return Err(ManifestError::Id { path, id });
        }
        let protocol = match string("Protocol") {
            None => 1,
            Some(protocol) => protocol
                .parse()
                .ok()
                .filter(|protocol| (1..=PROTOCOL).contains(protocol))
                .ok_or(ManifestError::Protocol {
                    path: path.clone(),
                    protocol,
                })?,
        };
        let exec = string("Exec").ok_or_else(|| missing("Exec"))?;
        let exec = inside(folder, &exec).ok_or_else(|| ManifestError::Outside {
            path: path.clone(),
            exec: exec.clone(),
        })?;
        let places = keyfile.string_list(GROUP, "Places").map_or_else(
            |_| vec![Place::Panel],
            |places| {
                places
                    .iter()
                    .filter_map(|place| match place.as_str() {
                        "panel" => Some(Place::Panel),
                        "dock" => Some(Place::Dock),
                        _ => None,
                    })
                    .collect()
            },
        );
        Ok(Self {
            id,
            name: localized("Name").ok_or_else(|| missing("Name"))?,
            description: localized("Description").unwrap_or_default(),
            icon: string("Icon")
                .and_then(|icon| icon_in(folder, icon))
                .unwrap_or_else(|| "application-x-executable-symbolic".to_owned()),
            exec,
            places,
            shared: string("Instances").as_deref() == Some("shared"),
            protocol,
            folder: folder.to_owned(),
            settings: keyfile
                .groups()
                .iter()
                .filter_map(|group| Setting::read(&keyfile, group))
                .collect(),
        })
    }
}

/// The program `exec` names in `folder`, if it is there: a path relative to
/// the folder, through nothing that leads out of it, a link included, so
/// that approving a folder or a commit approves what runs.
fn inside(folder: &Path, exec: &str) -> Option<PathBuf> {
    let relative = Path::new(exec);
    if !relative
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }
    let exec = folder.join(relative);
    match exec.canonicalize() {
        Ok(real) => real
            .starts_with(folder.canonicalize().ok()?)
            .then_some(exec),
        // Not there: it fails to start, saying so.
        Err(_) if exec.symlink_metadata().is_err() => Some(exec),
        Err(_) => None,
    }
}

/// The icon `icon` names: the picture in `folder` it names, through
/// nothing that leads out of it, as an absolute path, so that a checkout's
/// own icon shows wherever it was checked out; otherwise an icon of the
/// theme, or a picture by its absolute path. None for a relative path to
/// no file in the folder.
fn icon_in(folder: &Path, icon: String) -> Option<String> {
    if Path::new(&icon).is_absolute() {
        return Some(icon);
    }
    match inside(folder, &icon) {
        Some(picture) if picture.is_file() => Some(picture.to_string_lossy().into_owned()),
        _ if icon.contains('/') => None,
        _ => Some(icon),
    }
}

/// Where applets put in by hand are: `meridian/applets` in the user's data
/// folder.
pub fn local_folder() -> PathBuf {
    glib::user_data_dir().join("meridian").join("applets")
}

/// The applet in `source`, or those in each folder under it, those whose
/// manifest cannot be read left out.
pub fn scan(source: &Path) -> Vec<Manifest> {
    let (found, unread) = scan_all(source);
    for (_, error) in unread {
        tracing::warn!("leaving out an applet: {error}");
    }
    found
}

fn scan_all(source: &Path) -> (Vec<Manifest>, Vec<(PathBuf, ManifestError)>) {
    let folders: Vec<PathBuf> = if source.join(MANIFEST).is_file() {
        vec![source.to_owned()]
    } else {
        let Ok(entries) = std::fs::read_dir(source) else {
            return (Vec::new(), Vec::new());
        };
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|folder| folder.join(MANIFEST).is_file())
            .collect()
    };
    let (mut found, mut unread) = (Vec::new(), Vec::new());
    for folder in folders {
        match Manifest::read(&folder) {
            Ok(manifest) => found.push(manifest),
            Err(error) => unread.push((folder, error)),
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    unread.sort_by(|a, b| a.0.cmp(&b.0));
    (found, unread)
}

/// An applet found in a source.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub source: String,
    /// The commit a repository offers it at, empty in a folder.
    pub commit: String,
    pub manifest: Manifest,
}

/// The folder of an applet in a source whose manifest cannot be read, and
/// why.
#[derive(Debug, Clone)]
pub struct Unreadable {
    pub source: String,
    pub folder: PathBuf,
    pub error: ManifestError,
}

/// Where applets are looked for, and which are enabled from where, as a
/// thread can take it.
#[derive(Debug, Clone)]
pub struct Places {
    local: PathBuf,
    sources: Vec<sources::Source>,
    enabled: HashMap<String, (String, String)>,
}

impl Places {
    pub fn of(settings: &gio::Settings) -> Self {
        Self {
            local: local_folder(),
            sources: sources::sources(settings),
            enabled: enabled(settings),
        }
    }

    /// Every applet found: in the user's folder, then in each source added;
    /// and those whose manifest cannot be read. It reads them all, so is
    /// run off the main loop.
    pub fn found(&self) -> (Vec<Found>, Vec<Unreadable>) {
        let (mut found, mut unreadable) = (Vec::new(), Vec::new());
        let mut in_folder = |source: &str, commit: &str, folder: &Path| {
            let (manifests, unread) = scan_all(folder);
            found.extend(manifests.into_iter().map(|manifest| Found {
                source: source.to_owned(),
                commit: commit.to_owned(),
                manifest,
            }));
            unreadable.extend(unread.into_iter().map(|(folder, error)| Unreadable {
                source: source.to_owned(),
                folder,
                error,
            }));
        };
        in_folder(LOCAL_SOURCE, "", &self.local);
        for source in &self.sources {
            let folder = source.folder();
            let commit = match source.kind {
                Kind::Git => match sources::head(&folder) {
                    Some(commit) => commit,
                    None => continue,
                },
                Kind::Folder => String::new(),
            };
            in_folder(&source.name, &commit, &folder);
        }
        (found, unreadable)
    }

    async fn check_out_missing(&self) {
        let mut approved: Vec<(&str, &str)> = (self.enabled.values())
            .map(|(source, commit)| (source.as_str(), commit.as_str()))
            .collect();
        approved.sort_unstable();
        approved.dedup();
        for (source, commit) in approved {
            let from_repository =
                (self.sources.iter()).any(|kept| kept.name == source && kept.kind == Kind::Git);
            let into = sources::checkout_folder(source, commit);
            if !from_repository || !sources::is_commit(commit) || into.is_dir() {
                continue;
            }
            let clone = sources::clone_folder(source);
            if let Err(error) = sources::check_out(&clone, commit, &into).await {
                tracing::warn!("checking out {source} at {commit} again: {error}");
            }
        }
    }

    /// The applets enabled, by id, as found where each was enabled from:
    /// the user's folder, a folder added, or a repository at the commit
    /// approved. Each folder is read once, off the main loop.
    pub fn runnable(&self) -> HashMap<String, Manifest> {
        let mut wanted: HashMap<PathBuf, Vec<&str>> = HashMap::new();
        for (id, (source, commit)) in &self.enabled {
            let folder = if source == LOCAL_SOURCE {
                self.local.clone()
            } else {
                let Some(source) = self.sources.iter().find(|kept| kept.name == *source) else {
                    continue;
                };
                match source.kind {
                    Kind::Git if !sources::is_commit(commit) => continue,
                    Kind::Git => sources::checkout_folder(&source.name, commit),
                    Kind::Folder => source.folder(),
                }
            };
            wanted.entry(folder).or_default().push(id);
        }
        wanted
            .into_iter()
            .flat_map(|(folder, ids)| {
                scan(&folder)
                    .into_iter()
                    .filter(move |manifest| ids.contains(&manifest.id.as_str()))
            })
            .map(|manifest| (manifest.id.clone(), manifest))
            .collect()
    }
}

/// [`Places::found`], read on a thread.
pub async fn found(settings: &gio::Settings) -> (Vec<Found>, Vec<Unreadable>) {
    let places = Places::of(settings);
    gio::spawn_blocking(move || places.found())
        .await
        .inspect_err(|_| tracing::warn!("looking for applets failed; none are offered"))
        .unwrap_or_default()
}

/// [`Places::runnable`], read on a thread once what is approved from a
/// repository and not checked out is checked out again.
pub async fn runnable(settings: &gio::Settings) -> HashMap<String, Manifest> {
    let places = Places::of(settings);
    places.check_out_missing().await;
    gio::spawn_blocking(move || places.runnable())
        .await
        .inspect_err(|_| tracing::warn!("reading the applets enabled failed; none run"))
        .unwrap_or_default()
}

/// The applets enabled, by id: the source and the commit approved.
pub fn enabled(settings: &gio::Settings) -> HashMap<String, (String, String)> {
    settings
        .value(ENABLED)
        .get::<HashMap<String, (String, String)>>()
        .unwrap_or_default()
}

/// Moves every applet enabled from the source `source` to `commit`, at
/// once, for none to run from one commit while others run from the next.
pub fn move_enabled(settings: &gio::Settings, source: &str, commit: &str) {
    let mut enabled = enabled(settings);
    for (from, at) in enabled.values_mut() {
        if from == source {
            commit.clone_into(at);
        }
    }
    let value: Variant = enabled.to_variant();
    if let Err(error) = settings.set_value(ENABLED, &value) {
        tracing::warn!("keeping the applets enabled: {error}");
    }
}

/// Disables the applets enabled that are placed nowhere, on no display's
/// panel and not in the dock, for placing one again to ask again.
pub fn disable_unplaced(panel: &gio::Settings, dock: Option<&gio::Settings>) {
    let mut enabled = enabled(panel);
    let before = enabled.len();
    enabled.retain(|id, _| {
        let placed = crate::placed_anywhere(panel, dock, |instance| crate::kind(instance) == id);
        // The folders a program shared by its instances had.
        if !placed {
            crate::folders::delete(id);
        }
        placed
    });
    if enabled.len() == before {
        return;
    }
    let value: Variant = enabled.to_variant();
    if let Err(error) = panel.set_value(ENABLED, &value) {
        tracing::warn!("keeping the applets enabled: {error}");
    }
}

/// Enables the applet `id` as approved: from a source, at a commit; with
/// none, disables it.
pub fn set_enabled(settings: &gio::Settings, id: &str, approved: Option<(&str, &str)>) {
    let mut enabled = enabled(settings);
    match approved {
        Some((source, commit)) => {
            enabled.insert(id.to_owned(), (source.to_owned(), commit.to_owned()));
        }
        None => {
            enabled.remove(id);
        }
    }
    let value: Variant = enabled.to_variant();
    if let Err(error) = settings.set_value(ENABLED, &value) {
        tracing::warn!("keeping the applets enabled: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder_with(manifest: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("a folder");
        std::fs::write(folder.path().join(MANIFEST), manifest).expect("the manifest");
        folder
    }

    #[test]
    fn a_manifest_names_its_applet_and_program() {
        let folder = folder_with(
            "[Applet]\nId=someone/weather\nName=Weather\nIcon=weather-clear-symbolic\n\
             Exec=run.sh\nPlaces=panel;dock;\n",
        );
        let manifest = Manifest::read(folder.path()).expect("a manifest");
        assert_eq!(manifest.id, "someone/weather");
        assert_eq!(manifest.name, "Weather");
        assert_eq!(manifest.exec, folder.path().join("run.sh"));
        assert_eq!(manifest.places, [Place::Panel, Place::Dock]);
    }

    #[test]
    fn an_id_is_an_author_and_a_name() {
        for id in [
            "weather",
            "someone/",
            "a/b/c",
            "someone/weather#2",
            "some one/x",
        ] {
            let folder = folder_with(&format!("[Applet]\nId={id}\nName=X\nExec=run\n"));
            assert!(Manifest::read(folder.path()).is_err(), "{id}");
        }
    }

    #[test]
    fn a_program_out_of_the_applet_s_folder_is_refused() {
        let folder = folder_with("[Applet]\nId=someone/x\nName=X\nExec=run\n");
        std::fs::write(folder.path().join("run"), "#!/bin/sh\n").expect("the program");
        assert!(Manifest::read(folder.path()).is_ok());
        for exec in ["/bin/true", "../run", "./../run"] {
            std::fs::write(
                folder.path().join(MANIFEST),
                format!("[Applet]\nId=someone/x\nName=X\nExec={exec}\n"),
            )
            .expect("the manifest");
            assert!(Manifest::read(folder.path()).is_err(), "{exec}");
        }
        std::os::unix::fs::symlink("/bin/true", folder.path().join("linked")).expect("a link");
        std::fs::write(
            folder.path().join(MANIFEST),
            "[Applet]\nId=someone/x\nName=X\nExec=linked\n",
        )
        .expect("the manifest");
        assert!(matches!(
            Manifest::read(folder.path()),
            Err(ManifestError::Outside { .. })
        ));
    }

    #[test]
    fn an_icon_shipped_in_the_folder_is_found_there() {
        let folder = folder_with("");
        let icon = |icon: &str| {
            std::fs::write(
                folder.path().join(MANIFEST),
                format!("[Applet]\nId=someone/x\nName=X\nIcon={icon}\nExec=run\n"),
            )
            .expect("the manifest");
            Manifest::read(folder.path()).expect("a manifest").icon
        };
        std::fs::create_dir(folder.path().join("icons")).expect("a folder of icons");
        for picture in ["x.svg", "icons/x.png"] {
            std::fs::write(folder.path().join(picture), "").expect("the icon");
            let found = folder.path().join(picture);
            assert_eq!(icon(picture), found.to_string_lossy());
        }
        assert_eq!(icon("weather-clear-symbolic"), "weather-clear-symbolic");
        assert_eq!(icon("/usr/share/x.svg"), "/usr/share/x.svg");
        for elsewhere in ["../x.svg", "icons/none.svg"] {
            assert_eq!(icon(elsewhere), "application-x-executable-symbolic");
        }
    }

    #[test]
    fn a_manifest_for_a_later_protocol_is_refused() {
        let manifest = |protocol: &str| {
            let folder = folder_with(&format!(
                "[Applet]\nId=someone/x\nName=X\nExec=run\n{protocol}"
            ));
            Manifest::read(folder.path()).map(|manifest| manifest.protocol)
        };
        assert_eq!(manifest("").ok(), Some(1));
        assert_eq!(
            manifest(&format!("Protocol={PROTOCOL}\n")).ok(),
            Some(PROTOCOL)
        );
        for later in [
            format!("Protocol={}\n", PROTOCOL + 1),
            "Protocol=two\n".to_owned(),
        ] {
            assert!(
                matches!(manifest(&later), Err(ManifestError::Protocol { .. })),
                "{later}"
            );
        }
    }

    #[test]
    fn a_manifest_that_cannot_be_read_is_told_with_why_and_a_folder_without_one_is_not() {
        let source = tempfile::tempdir().expect("a source");
        for (name, manifest) in [
            (
                "good",
                Some("[Applet]\nId=someone/good\nName=Good\nExec=run\n"),
            ),
            ("broken", Some("[Applet]\nId=someone/broken\nName=Broken\n")),
            ("other", None),
        ] {
            let folder = source.path().join(name);
            std::fs::create_dir(&folder).expect("a folder");
            if let Some(manifest) = manifest {
                std::fs::write(folder.join(MANIFEST), manifest).expect("the manifest");
            }
        }
        let (found, unread) = scan_all(source.path());
        let found: Vec<&str> = found.iter().map(|manifest| manifest.id.as_str()).collect();
        assert_eq!(found, ["someone/good"]);
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].0, source.path().join("broken"));
        assert!(matches!(
            unread[0].1,
            ManifestError::Missing { key: "Exec", .. }
        ));
    }

    #[test]
    fn an_odd_setting_in_one_applet_leaves_the_others_found() {
        let source = tempfile::tempdir().expect("a source");
        for (name, setting) in [
            ("good", ""),
            ("odd", "[Setting every]\nType=number\nMin=10\nMax=5\n"),
        ] {
            let folder = source.path().join(name);
            std::fs::create_dir(&folder).expect("an applet folder");
            std::fs::write(
                folder.join(MANIFEST),
                format!("[Applet]\nId=someone/{name}\nName={name}\nExec=run\n{setting}"),
            )
            .expect("the manifest");
        }
        let found: Vec<String> = scan(source.path())
            .into_iter()
            .map(|manifest| manifest.id)
            .collect();
        assert_eq!(found, ["someone/good", "someone/odd"]);
    }
}
