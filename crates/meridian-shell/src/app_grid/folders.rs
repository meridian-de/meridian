//! The app grid's folders, kept in the `app-folders` settings: each with a
//! name and the apps it holds by id or by category, less the ones taken out
//! of it.

use meridian_config::groups::{AppFolder, AppFolders};
use meridian_desktop::DesktopEntry;
use meridian_i18n::{tr, tr_noop};

use crate::{config, search::Searchable};

const UNTITLED: &str = tr_noop!("untitled-folder");
/// What a folder made of two apps is called after: the first of these
/// both are in, by the main categories of the desktop entry specification.
const NAMES: &[(&str, &[&str])] = &[
    (tr_noop!("internet"), &["Network"]),
    (tr_noop!("media"), &["AudioVideo", "Audio", "Video"]),
    (tr_noop!("development"), &["Development"]),
    (tr_noop!("games"), &["Game"]),
    (tr_noop!("graphics"), &["Graphics"]),
    (tr_noop!("office"), &["Office"]),
    (tr_noop!("education"), &["Education", "Science"]),
    (tr_noop!("system"), &["System", "Settings"]),
    (tr_noop!("utilities"), &["Utility"]),
];

pub struct Folder {
    /// What the grid's order knows it by.
    pub id: String,
    pub name: String,
    pub apps: Vec<DesktopEntry>,
    hidden: usize,
}

/// Calls `changed` each time the folders are written, until what it gives
/// is dropped.
pub fn follow(changed: impl Fn() + 'static) -> config::Following {
    config::follow::<AppFolders>(move |_| changed())
}

/// The folders kept, each with the apps among `apps` it holds, and none
/// empty.
pub fn read(apps: &[(DesktopEntry, Searchable)]) -> Vec<Folder> {
    (config::get::<AppFolders>().folders.into_iter())
        .filter_map(|folder| {
            let listed_at =
                |app: &DesktopEntry| folder.apps.iter().position(|kept| kept == app.id());
            let mut held: Vec<DesktopEntry> = apps
                .iter()
                .filter(|(app, searchable)| {
                    !folder.excluded_apps.iter().any(|kept| kept == app.id())
                        && (listed_at(app).is_some()
                            || (folder.categories.iter())
                                .any(|category| searchable.in_category(category)))
                })
                .map(|(app, _)| app.clone())
                .collect();
            // In the order it lists them, those held for a category after.
            held.sort_by_key(|app| listed_at(app).unwrap_or(usize::MAX));
            (!held.is_empty()).then_some(Folder {
                id: folder.id,
                name: folder.name,
                apps: held,
                hidden: 0,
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
pub fn make(first: &str, second: &str, name: Option<&str>) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let folder = AppFolder {
        id: id.clone(),
        name: name.map_or_else(|| tr!(UNTITLED), |name| tr!(name)),
        apps: vec![first.to_owned(), second.to_owned()],
        ..AppFolder::default()
    };
    config::change::<AppFolders>(|folders| folders.folders.push(folder));
    id
}

impl Folder {
    /// Leaves out of what it shows the apps `hides`.
    pub fn hide(&mut self, hides: impl Fn(&DesktopEntry) -> bool) {
        let before = self.apps.len();
        self.apps.retain(|app| !hides(app));
        self.hidden += before - self.apps.len();
    }

    pub fn holds(&self, app_id: &str) -> bool {
        self.apps.iter().any(|app| app.id() == app_id)
    }

    fn change(&self, change: impl FnOnce(&mut AppFolder) + Clone + Send + 'static) {
        let id = self.id.clone();
        config::change::<AppFolders>(move |folders| {
            if let Some(kept) = folders.folders.iter_mut().find(|kept| kept.id == id) {
                change(kept);
            }
        });
    }

    pub fn add(&self, app_id: &str) {
        let app_id = app_id.to_owned();
        self.change(move |folder| {
            if !folder.apps.contains(&app_id) {
                folder.apps.push(app_id.clone());
            }
            folder.excluded_apps.retain(|kept| *kept != app_id);
        });
    }

    /// Lists the apps it shows in `order`, those it lists without showing
    /// them, as apps kept in the dock, after.
    pub fn set_order(&self, order: &[String]) {
        let order = order.to_vec();
        self.change(move |folder| {
            let mut apps = order.clone();
            apps.extend(folder.apps.drain(..).filter(|kept| !order.contains(kept)));
            folder.apps = apps;
        });
    }

    /// Takes the app out, and the folder away once nothing is left in it;
    /// true when it went.
    pub fn take_out(&self, app_id: &str) -> bool {
        let emptied = self.hidden == 0 && self.apps.iter().all(|app| app.id() == app_id);
        if emptied {
            let id = self.id.clone();
            config::change::<AppFolders>(move |folders| {
                folders.folders.retain(|kept| kept.id != id);
            });
            return true;
        }
        let app_id = app_id.to_owned();
        self.change(move |folder| {
            folder.apps.retain(|kept| *kept != app_id);
            // Held for its category, it stays out by being excluded.
            if !folder.categories.is_empty() {
                folder.excluded_apps.push(app_id);
            }
        });
        false
    }

    pub fn rename(&self, name: &str) {
        let name = name.to_owned();
        self.change(move |folder| folder.name = name);
    }
}
