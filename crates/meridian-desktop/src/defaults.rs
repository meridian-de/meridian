//! Which apps open which file types, and which opens it by default, as
//! the mimeapps.list files of the config and data folders and the apps'
//! own `MimeType` keys say.

use std::path::{Path, PathBuf};

use crate::{DesktopEntry, KeyFile, entry::current_desktops, mime::Database};

const DEFAULTS: &str = "Default Applications";
const ADDED: &str = "Added Associations";
const REMOVED: &str = "Removed Associations";

/// The config folders, the user's first: `XDG_CONFIG_HOME` (or
/// `~/.config`), then `XDG_CONFIG_DIRS` (or `/etc/xdg`).
pub fn config_folders() -> Vec<PathBuf> {
    std::iter::once(meridian_dirs::config_home())
        .chain(meridian_dirs::config_dirs())
        .collect()
}

/// The file a person's own choices are written to.
pub fn user_list() -> Option<PathBuf> {
    config_folders()
        .into_iter()
        .next()
        .map(|folder| folder.join("mimeapps.list"))
}

/// The mimeapps.list files there are, the one that decides first: the
/// config folders, then the data folders' `applications`, each with the
/// lists of the desktops the session is first.
pub fn lists() -> Vec<PathBuf> {
    let desktops: Vec<String> = current_desktops()
        .iter()
        .map(|desktop| format!("{}-mimeapps.list", desktop.to_lowercase()))
        .chain(["mimeapps.list".to_owned()])
        .collect();
    config_folders()
        .into_iter()
        .chain(crate::apps::application_folders())
        .flat_map(|folder| {
            desktops
                .iter()
                .map(move |name| folder.join(name))
                .collect::<Vec<_>>()
        })
        .filter(|path| path.is_file())
        .collect()
}

/// The choices the lists hold, read once.
#[derive(Debug, Clone, Default)]
pub struct Associations {
    lists: Vec<KeyFile>,
}

impl Associations {
    /// The choices of [`lists`].
    pub fn load() -> Self {
        Self::load_from(&lists())
    }

    /// The choices `paths` hold, the first deciding first.
    pub fn load_from(paths: &[PathBuf]) -> Self {
        Self {
            lists: paths
                .iter()
                .filter_map(|path| KeyFile::load(path).ok())
                .collect(),
        }
    }

    /// The app that opens `kind` by default: the first installed one a
    /// list names as its default, or as the default of a type it is a kind
    /// of; else the first app that opens it.
    pub fn default_for<'a>(
        &self,
        kind: &str,
        apps: &'a [DesktopEntry],
        types: &Database,
    ) -> Option<&'a DesktopEntry> {
        let named = lineage(kind, types).iter().find_map(|kind| {
            self.lists.iter().find_map(|list| {
                listed(list, DEFAULTS, kind, types)
                    .iter()
                    .find_map(|id| installed(apps, id))
            })
        });
        named.or_else(|| self.all_for(kind, apps, types).into_iter().next())
    }

    /// The apps that open `kind` itself, by any of its names, as the lists
    /// add and take away and their `MimeType` keys say, those the lists add
    /// first.
    pub fn recommended_for<'a>(
        &self,
        kind: &str,
        apps: &'a [DesktopEntry],
        types: &Database,
    ) -> Vec<&'a DesktopEntry> {
        let canonical = types.canonical(kind);
        let mut found: Vec<&DesktopEntry> = Vec::new();
        let mut removed: Vec<String> = Vec::new();
        for list in &self.lists {
            for id in listed(list, ADDED, kind, types) {
                if removed.contains(&id) {
                    continue;
                }
                if let Some(app) = installed(apps, &id)
                    && !found.iter().any(|kept| kept.id() == app.id())
                {
                    found.push(app);
                }
            }
            removed.extend(listed(list, REMOVED, kind, types));
        }
        for app in apps {
            let opens = app
                .mime_types()
                .iter()
                .any(|opened| types.canonical(opened) == canonical);
            if opens
                && !removed.iter().any(|id| id == app.id())
                && !found.iter().any(|kept| kept.id() == app.id())
            {
                found.push(app);
            }
        }
        found
    }

    /// The apps that open `kind`, then those that open a type it is a
    /// kind of, each once.
    pub fn all_for<'a>(
        &self,
        kind: &str,
        apps: &'a [DesktopEntry],
        types: &Database,
    ) -> Vec<&'a DesktopEntry> {
        let mut found: Vec<&DesktopEntry> = Vec::new();
        for kind in lineage(kind, types) {
            for app in self.recommended_for(&kind, apps, types) {
                if !found.iter().any(|kept| kept.id() == app.id()) {
                    found.push(app);
                }
            }
        }
        found
    }
}

fn listed(list: &KeyFile, group: &str, kind: &str, types: &Database) -> Vec<String> {
    let canonical = types.canonical(kind);
    let mut ids = list.strings(group, kind).unwrap_or_default();
    for key in list.keys(group) {
        if key != kind && types.canonical(key) == canonical {
            ids.extend(list.strings(group, key).unwrap_or_default());
        }
    }
    ids
}

fn lineage(kind: &str, types: &Database) -> Vec<String> {
    let mut lineage = vec![kind.to_owned()];
    let mut at = 0;
    while at < lineage.len() {
        for parent in types.parents(&lineage[at]) {
            if !lineage.contains(&parent) {
                lineage.push(parent);
            }
        }
        at += 1;
    }
    lineage
}

fn installed<'a>(apps: &'a [DesktopEntry], id: &str) -> Option<&'a DesktopEntry> {
    apps.iter().find(|app| app.id() == id)
}

/// Makes the app `id` open each type in `kinds` by default, in the person's
/// own list.
///
/// # Errors
/// When the list cannot be written.
pub fn set_default(kinds: &[&str], id: &str) -> std::io::Result<()> {
    let path = user_list().ok_or_else(|| std::io::Error::other("no config folder"))?;
    set_default_in(&path, kinds, id)
}

/// [`set_default`] in the list at `path`: the default, first of the apps
/// added for each type, and out of those taken away from it.
///
/// # Errors
/// When the list cannot be written.
pub fn set_default_in(path: &Path, kinds: &[&str], id: &str) -> std::io::Result<()> {
    if kinds.is_empty() {
        return Ok(());
    }
    let mut list = KeyFile::load(path).unwrap_or_default();
    for &kind in kinds {
        list.set_strings(DEFAULTS, kind, &[id]);
        let mut added = list.strings(ADDED, kind).unwrap_or_default();
        added.retain(|kept| kept != id);
        added.insert(0, id.to_owned());
        list.set_strings(ADDED, kind, &added);
        let mut removed = list.strings(REMOVED, kind).unwrap_or_default();
        if removed.iter().any(|kept| kept == id) {
            removed.retain(|kept| kept != id);
            if removed.is_empty() {
                list.remove(REMOVED, kind);
            } else {
                list.set_strings(REMOVED, kind, &removed);
            }
        }
    }
    list.save(path)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn app(id: &str, types: &str) -> DesktopEntry {
        DesktopEntry::of(
            id,
            Path::new("/usr/share/applications").join(id).as_path(),
            KeyFile::parse(&format!(
                "[Desktop Entry]\nType=Application\nName={id}\nExec=x\nMimeType={types}\n"
            )),
        )
        .unwrap()
    }

    fn database(root: &Path) -> Database {
        let mime = root.join("mime");
        fs::create_dir_all(&mime).unwrap();
        fs::write(
            mime.join("subclasses"),
            "text/markdown text/plain\napplication/x-compressed-tar application/gzip\n",
        )
        .unwrap();
        fs::write(mime.join("aliases"), "text/x-markdown text/markdown\n").unwrap();
        Database::load_from(&[mime])
    }

    fn ids(apps: &[&DesktopEntry]) -> Vec<String> {
        apps.iter().map(|app| app.id().to_owned()).collect()
    }

    #[test]
    fn lists_add_take_away_and_choose_apps_for_a_type() {
        let root = tempfile::tempdir().unwrap();
        let types = database(root.path());
        let apps = [
            app("editor.desktop", "text/plain;"),
            app("notes.desktop", "text/markdown;"),
            app("viewer.desktop", "text/markdown;text/plain;"),
            app("archiver.desktop", "application/gzip;"),
        ];
        let (user, system) = (
            root.path().join("user.list"),
            root.path().join("system.list"),
        );
        fs::write(
            &user,
            "[Added Associations]\ntext/markdown=editor.desktop;\n\
             [Removed Associations]\ntext/markdown=viewer.desktop;\n",
        )
        .unwrap();
        fs::write(
            &system,
            "[Default Applications]\ntext/markdown=missing.desktop;viewer.desktop;\n\
             [Added Associations]\ntext/markdown=viewer.desktop;\n",
        )
        .unwrap();
        let associations = Associations::load_from(&[user.clone(), system]);
        assert_eq!(
            ids(&associations.recommended_for("text/markdown", &apps, &types)),
            ["editor.desktop", "notes.desktop"]
        );
        // The default named, though taken away from the associations.
        assert_eq!(
            associations
                .default_for("text/x-markdown", &apps, &types)
                .map(DesktopEntry::id),
            Some("viewer.desktop")
        );
        assert_eq!(
            ids(&associations.all_for("text/markdown", &apps, &types)),
            ["editor.desktop", "notes.desktop", "viewer.desktop"]
        );
        // None named: the first that opens it, or a type it is a kind of.
        assert_eq!(
            associations
                .default_for("application/x-compressed-tar", &apps, &types)
                .map(DesktopEntry::id),
            Some("archiver.desktop")
        );
        assert_eq!(associations.default_for("image/png", &apps, &types), None);

        set_default_in(&user, &["text/markdown"], "notes.desktop").unwrap();
        set_default_in(&user, &["text/markdown"], "viewer.desktop").unwrap();
        let associations = Associations::load_from(std::slice::from_ref(&user));
        assert_eq!(
            associations
                .default_for("text/markdown", &apps, &types)
                .map(DesktopEntry::id),
            Some("viewer.desktop")
        );
        assert_eq!(
            ids(&associations.recommended_for("text/markdown", &apps, &types)),
            ["viewer.desktop", "notes.desktop", "editor.desktop"]
        );
        let written = fs::read_to_string(&user).unwrap();
        assert!(
            !written.contains("Removed Associations]\ntext/markdown"),
            "{written}"
        );

        set_default_in(&user, &["text/markdown", "text/plain"], "notes.desktop").unwrap();
        let associations = Associations::load_from(std::slice::from_ref(&user));
        assert_eq!(
            associations
                .default_for("text/markdown", &apps, &types)
                .map(DesktopEntry::id),
            Some("notes.desktop")
        );
        assert_eq!(
            associations
                .default_for("text/plain", &apps, &types)
                .map(DesktopEntry::id),
            Some("notes.desktop")
        );
    }
}
