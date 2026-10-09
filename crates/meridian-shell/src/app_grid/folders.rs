//! The app folders `org.gnome.desktop.app-folders` keeps, shared with other
//! desktops: each a child of it, with a name and the apps it holds by id or
//! by category, less the ones taken out of it.

use std::path::PathBuf;

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_noop};

use crate::search::Searchable;

const FOLDERS: &str = "org.gnome.desktop.app-folders";
const FOLDER: &str = "org.gnome.desktop.app-folders.folder";
const CHILDREN: &str = "folder-children";
const UNTITLED: &str = gettext_noop("Untitled Folder");
/// What a folder made of two apps is called after: the first of these
/// both are in, by the main categories of the desktop entry specification.
const NAMES: &[(&str, &[&str])] = &[
    (gettext_noop("Internet"), &["Network"]),
    (gettext_noop("Media"), &["AudioVideo", "Audio", "Video"]),
    (gettext_noop("Development"), &["Development"]),
    (gettext_noop("Games"), &["Game"]),
    (gettext_noop("Graphics"), &["Graphics"]),
    (gettext_noop("Office"), &["Office"]),
    (gettext_noop("Education"), &["Education", "Science"]),
    (gettext_noop("System"), &["System", "Settings"]),
    (gettext_noop("Utilities"), &["Utility"]),
];

pub struct Folder {
    /// Its child's name among the folders.
    pub id: String,
    pub name: String,
    pub apps: Vec<gio_unix::DesktopAppInfo>,
    hidden: usize,
    settings: gio::Settings,
}

/// `org.gnome.desktop.app-folders`, when it and the schema of its folders
/// are installed.
pub fn settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(FOLDER, true)?;
    crate::motion::settings_if_installed(FOLDERS)
}

fn folder_settings(id: &str) -> gio::Settings {
    gio::Settings::with_path(
        FOLDER,
        &format!("/org/gnome/desktop/app-folders/folders/{id}/"),
    )
}

/// The folders `settings` lists, each with the apps among `apps` it holds,
/// and none empty.
pub fn read(
    settings: &gio::Settings,
    apps: &[(gio_unix::DesktopAppInfo, Searchable)],
) -> Vec<Folder> {
    settings
        .strv(CHILDREN)
        .iter()
        .filter_map(|id| {
            let folder = folder_settings(id);
            let listed = folder.strv("apps");
            let categories = folder.strv("categories");
            let excluded = folder.strv("excluded-apps");
            let listed_at = |app: &gio_unix::DesktopAppInfo| {
                let app_id = gio::prelude::AppInfoExt::id(app).unwrap_or_default();
                listed.iter().position(|kept| *kept == app_id)
            };
            let mut held: Vec<gio_unix::DesktopAppInfo> = apps
                .iter()
                .filter(|(app, searchable)| {
                    let app_id = gio::prelude::AppInfoExt::id(app).unwrap_or_default();
                    !excluded.iter().any(|kept| *kept == app_id)
                        && (listed_at(app).is_some()
                            || categories
                                .iter()
                                .any(|category| searchable.in_category(category)))
                })
                .map(|(app, _)| app.clone())
                .collect();
            // In the order it lists them, those held for a category after.
            held.sort_by_key(|app| listed_at(app).unwrap_or(usize::MAX));
            (!held.is_empty()).then(|| Folder {
                id: id.to_string(),
                name: name_of(&folder),
                apps: held,
                hidden: 0,
                settings: folder,
            })
        })
        .collect()
}

/// What a folder of `first` and `second` is called after, if anything.
pub fn shared_name(first: &Searchable, second: &Searchable) -> Option<&'static str> {
    NAMES
        .iter()
        .find(|(_, categories)| {
            categories
                .iter()
                .any(|category| first.in_category(category) && second.in_category(category))
        })
        .map(|(name, _)| *name)
}

/// Makes a folder of the apps `first` and `second`, named `name` or, for
/// none, left untitled, and returns its id.
pub fn make(settings: &gio::Settings, first: &str, second: &str, name: Option<&str>) -> String {
    let id = glib::uuid_string_random().to_string();
    let folder = folder_settings(&id);
    let _ = folder.set_string("name", &name.map_or_else(|| gettext(UNTITLED), gettext));
    let _ = folder.set_boolean("translate", false);
    let _ = folder.set_strv("apps", [first, second]);
    let mut children: Vec<String> = settings
        .strv(CHILDREN)
        .iter()
        .map(ToString::to_string)
        .collect();
    children.push(id.clone());
    let _ = settings.set_strv(
        CHILDREN,
        children.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    id
}

impl Folder {
    /// Leaves out of what it shows the apps `hides`.
    pub fn hide(&mut self, hides: impl Fn(&gio_unix::DesktopAppInfo) -> bool) {
        let before = self.apps.len();
        self.apps.retain(|app| !hides(app));
        self.hidden += before - self.apps.len();
    }

    pub fn holds(&self, app_id: &str) -> bool {
        self.apps
            .iter()
            .any(|app| gio::prelude::AppInfoExt::id(app).is_some_and(|id| id == app_id))
    }

    pub fn add(&self, app_id: &str) {
        let mut apps = strings(&self.settings, "apps");
        if !apps.iter().any(|kept| kept == app_id) {
            apps.push(app_id.to_owned());
        }
        set_strings(&self.settings, "apps", &apps);
        let mut excluded = strings(&self.settings, "excluded-apps");
        excluded.retain(|kept| kept != app_id);
        set_strings(&self.settings, "excluded-apps", &excluded);
    }

    /// Lists the apps it shows in `order`, those it lists without showing
    /// them, as apps kept in the dock, after.
    pub fn set_order(&self, order: &[String]) {
        let mut apps = order.to_vec();
        apps.extend(
            strings(&self.settings, "apps")
                .into_iter()
                .filter(|kept| !order.contains(kept)),
        );
        set_strings(&self.settings, "apps", &apps);
    }

    /// Takes the app out, and the folder away once nothing is left in it;
    /// true when it went.
    pub fn take_out(&self, folders: &gio::Settings, app_id: &str) -> bool {
        let mut apps = strings(&self.settings, "apps");
        apps.retain(|kept| kept != app_id);
        set_strings(&self.settings, "apps", &apps);
        // Held for its category, it stays out by being excluded.
        if !self.settings.strv("categories").is_empty() {
            let mut excluded = strings(&self.settings, "excluded-apps");
            excluded.push(app_id.to_owned());
            set_strings(&self.settings, "excluded-apps", &excluded);
        }
        let emptied = self.hidden == 0
            && self
                .apps
                .iter()
                .all(|app| gio::prelude::AppInfoExt::id(app).is_some_and(|id| id == app_id));
        if emptied {
            let mut children = strings(folders, CHILDREN);
            children.retain(|kept| *kept != self.id);
            set_strings(folders, CHILDREN, &children);
            for key in ["name", "translate", "apps", "categories", "excluded-apps"] {
                self.settings.reset(key);
            }
        }
        emptied
    }

    pub fn rename(&self, name: &str) {
        let _ = self.settings.set_string("name", name);
        let _ = self.settings.set_boolean("translate", false);
    }
}

fn strings(settings: &gio::Settings, key: &str) -> Vec<String> {
    settings.strv(key).iter().map(ToString::to_string).collect()
}

fn set_strings(settings: &gio::Settings, key: &str, values: &[String]) {
    let _ = settings.set_strv(key, values.iter().map(String::as_str).collect::<Vec<_>>());
}

fn name_of(folder: &gio::Settings) -> String {
    let name = folder.string("name").to_string();
    if !name.ends_with(".directory") {
        return name;
    }
    let directories: Vec<PathBuf> = std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .map(|directory| directory.join("desktop-directories"))
        .collect();
    let directories: Vec<&std::path::Path> = directories.iter().map(PathBuf::as_path).collect();
    let file = glib::KeyFile::new();
    file.load_from_dirs(&name, &directories, glib::KeyFileFlags::NONE)
        .ok()
        .and_then(|_| file.locale_string("Desktop Entry", "Name", None).ok())
        .map_or_else(
            || name.trim_end_matches(".directory").to_owned(),
            |name| name.to_string(),
        )
}
