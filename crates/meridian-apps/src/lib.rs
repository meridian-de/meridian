//! The names and icons of apps, kept as they are come across, for Settings
//! to show an app it lists by id, as Screen Time and Notifications do,
//! after the app is removed: a keyfile and a copy of the icon each, in the
//! user's cache.

use std::path::{Path, PathBuf};

use gio::prelude::*;

const GROUP: &str = "App";
/// The size the icon is looked up at, for one of its larger files.
const ICON_SIZE: u32 = 64;

/// An app's name and icon, as they were kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub name: String,
    pub icon: Option<PathBuf>,
    from: Option<PathBuf>,
}

/// Keeps the name and icon of `app` under `id`, the id it is listed by,
/// unless they are kept already, the icon as it is now. The files are
/// written on a thread of their own.
pub fn keep(id: &str, app: &impl IsA<gio::AppInfo>) {
    let Some(file) = file_name(id) else {
        return;
    };
    let name = app.display_name().to_string();
    let icon = app.icon().and_then(|icon| icon_file(&icon));
    if kept(id).is_some_and(|kept| kept.name == name && kept.is_of(icon.as_deref())) {
        return;
    }
    let written = std::thread::Builder::new()
        .name("keep-app".to_owned())
        .spawn(move || {
            if let Err(error) = write(&folder(), &file, &name, icon.as_deref()) {
                tracing::warn!("cannot keep the name and icon of {file}: {error}");
            }
        });
    if let Err(error) = written {
        tracing::warn!("cannot keep the name and icon of {id}: {error}");
    }
}

impl Kept {
    fn is_of(&self, icon: Option<&Path>) -> bool {
        let modified = |path: &Path| path.metadata().and_then(|file| file.modified()).ok();
        self.from.as_deref() == icon
            && match (icon, &self.icon) {
                (None, _) => true,
                (Some(from), Some(copy)) => modified(from) <= modified(copy),
                (Some(_), None) => false,
            }
    }
}

/// The name and icon kept under `id`.
pub fn kept(id: &str) -> Option<Kept> {
    read(&folder(), &file_name(id)?)
}

fn folder() -> PathBuf {
    glib::user_cache_dir().join("meridian").join("apps")
}

fn file_name(id: &str) -> Option<String> {
    let id = id.trim_end_matches(".desktop");
    (!id.is_empty() && !id.starts_with('.') && !id.contains('/')).then(|| id.to_owned())
}

fn icon_file(icon: &gio::Icon) -> Option<PathBuf> {
    if let Some(file) = icon.downcast_ref::<gio::FileIcon>() {
        return file.file().path();
    }
    let names = icon.downcast_ref::<gio::ThemedIcon>()?.names();
    let theme = meridian_icons::IconTheme::load(&theme_name());
    theme.find_first(&names, ICON_SIZE, 1).map(|(_, file)| file)
}

/// The icon theme the session has.
pub fn theme_name() -> String {
    const INTERFACE: &str = "org.gnome.desktop.interface";
    gio::SettingsSchemaSource::default()
        .and_then(|schemas| schemas.lookup(INTERFACE, true))
        .filter(|schema| schema.has_key("icon-theme"))
        .map_or_else(
            || "Adwaita".to_owned(),
            |_| gio::Settings::new(INTERFACE).string("icon-theme").into(),
        )
}

fn write(folder: &Path, file: &str, name: &str, icon: Option<&Path>) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let keyfile = glib::KeyFile::new();
    keyfile.set_string(GROUP, "Name", name);
    if let Some(icon) = icon {
        let extension = icon.extension().and_then(|extension| extension.to_str());
        let copy = folder.join(format!("{file}.{}", extension.unwrap_or("png")));
        std::fs::copy(icon, &copy)?;
        keyfile.set_string(GROUP, "Icon", &copy.to_string_lossy());
        keyfile.set_string(GROUP, "From", &icon.to_string_lossy());
    }
    keyfile
        .save_to_file(folder.join(format!("{file}.ini")))
        .map_err(std::io::Error::other)
}

fn read(folder: &Path, file: &str) -> Option<Kept> {
    let keyfile = glib::KeyFile::new();
    keyfile
        .load_from_file(folder.join(format!("{file}.ini")), glib::KeyFileFlags::NONE)
        .ok()?;
    Some(Kept {
        name: keyfile.string(GROUP, "Name").ok()?.to_string(),
        icon: keyfile
            .string(GROUP, "Icon")
            .ok()
            .map(|icon| PathBuf::from(icon.as_str()))
            .filter(|icon| icon.is_file()),
        from: keyfile
            .string(GROUP, "From")
            .ok()
            .map(|from| PathBuf::from(from.as_str())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_and_icon_are_read_as_kept() {
        let folder = std::env::temp_dir().join(format!("meridian-apps-{}", std::process::id()));
        let icon = folder.join("source.svg");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&icon, "<svg/>").unwrap();
        write(&folder, "org.example.Notes", "Notes", Some(&icon)).unwrap();
        std::fs::remove_file(&icon).unwrap();
        let kept = read(&folder, "org.example.Notes");
        write(&folder, "plain", "Plain", None).unwrap();
        let plain = read(&folder, "plain");
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(
            kept,
            Some(Kept {
                name: "Notes".to_owned(),
                icon: Some(folder.join("org.example.Notes.svg")),
                from: Some(icon),
            })
        );
        assert_eq!(plain.map(|plain| plain.icon), Some(None));
    }

    #[test]
    fn an_icon_changed_since_it_was_kept_is_kept_again() {
        let folder =
            std::env::temp_dir().join(format!("meridian-apps-changed-{}", std::process::id()));
        let (icon, other) = (folder.join("source.svg"), folder.join("other.svg"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&icon, "<svg/>").unwrap();
        std::fs::write(&other, "<svg/>").unwrap();
        write(&folder, "notes", "Notes", Some(&icon)).unwrap();
        let kept = read(&folder, "notes").unwrap();
        let as_kept = kept.is_of(Some(&icon));
        let elsewhere = kept.is_of(Some(&other));
        let lost = kept.is_of(None);
        std::fs::File::options()
            .write(true)
            .open(&icon)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_mins(1))
            .unwrap();
        let updated = kept.is_of(Some(&icon));
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(as_kept);
        assert!(!elsewhere);
        assert!(!lost);
        assert!(!updated);
    }

    #[test]
    fn only_an_id_that_can_name_a_file_is_kept() {
        assert_eq!(
            file_name("org.example.Notes.desktop").as_deref(),
            Some("org.example.Notes")
        );
        assert_eq!(file_name("../escape"), None);
        assert_eq!(file_name("a/b"), None);
        assert_eq!(file_name(".desktop"), None);
    }
}
