//! How large each app's last window was, and whether it was maximized, kept
//! across restarts (scoped by `xdg-toplevel-tag` when set): a window opens that
//! large, wherever new windows open, and maximized when that one was and no
//! other window with the same key is open.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use meridian_desktop::KeyFile;

use crate::{
    disk::Disk,
    geometry::{Logical, Size},
    layers::zones_leave,
    state::State,
    window::{Window, WindowId},
};

/// Caps remembered entries so clients changing `app_id` or tag cannot grow
/// memory or the persisted `window-sizes` file without bound.
const MAX_APPS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kept {
    /// Of what the client draws, the titlebar aside; none for a window
    /// filling an output since it opened.
    size: Option<Size<i32, Logical>>,
    maximized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    kept: Kept,
    last_used: u64,
}

#[derive(Debug, Default)]
pub struct WindowSizes {
    file: Option<PathBuf>,
    by_app: HashMap<String, Entry>,
    clock: u64,
}

impl WindowSizes {
    pub fn load(file: Option<PathBuf>) -> Self {
        let by_app = file.as_deref().map(read).unwrap_or_default();
        let clock = by_app
            .values()
            .map(|entry| entry.last_used)
            .max()
            .unwrap_or(0);
        Self {
            file,
            by_app,
            clock,
        }
    }

    fn get(&self, app: &str) -> Option<&Kept> {
        self.by_app.get(app).map(|entry| &entry.kept)
    }

    fn insert(&mut self, app: String, kept: Kept) {
        self.clock = self.clock.saturating_add(1);
        let last_used = self.clock;
        if let Some(entry) = self.by_app.get_mut(&app) {
            entry.kept = kept;
            entry.last_used = last_used;
            return;
        }
        if self.by_app.len() >= MAX_APPS
            && let Some(oldest) = self
                .by_app
                .iter()
                .min_by_key(|(name, entry)| (entry.last_used, name.as_str()))
                .map(|(name, _)| name.clone())
        {
            self.by_app.remove(&oldest);
        }
        self.by_app.insert(app, Entry { kept, last_used });
    }

    fn save(&self, disk: &mut Disk) {
        let Some(file) = &self.file else {
            return;
        };
        let mut keyfile = KeyFile::new();
        let mut apps: Vec<_> = self.by_app.iter().collect();
        apps.sort_by_key(|(app, _)| *app);
        for (app, entry) in apps {
            if let Some(size) = entry.kept.size {
                keyfile.set_integer(app, "width", size.w);
                keyfile.set_integer(app, "height", size.h);
            }
            keyfile.set_boolean(app, "maximized", entry.kept.maximized);
        }
        disk.save(file, keyfile.to_string().as_bytes(), "window sizes");
    }
}

fn read(file: &Path) -> HashMap<String, Entry> {
    let keyfile = match KeyFile::load(file) {
        Ok(keyfile) => keyfile,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("cannot read window sizes from {}: {error}", file.display());
            }
            return HashMap::new();
        }
    };
    keyfile
        .groups()
        .filter_map(|app| {
            let int = |key: &str| keyfile.integer(app, key);
            let size = int("width")
                .zip(int("height"))
                .filter(|&(width, height)| width > 0 && height > 0)
                .map(Size::from);
            let kept = Kept {
                size,
                maximized: keyfile.boolean(app, "maximized").unwrap_or(false),
            };
            (kept.size.is_some() || kept.maximized).then(|| (app.to_owned(), kept))
        })
        .take(MAX_APPS)
        .enumerate()
        .map(|(index, (app, kept))| {
            (
                app,
                Entry {
                    kept,
                    last_used: index as u64 + 1,
                },
            )
        })
        .collect()
}

pub(crate) fn valid_group_name(app: &str) -> bool {
    !app.is_empty()
        && !app
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '[' | ']'))
}

fn kept_key(app: &str, tag: &str) -> Option<String> {
    if !valid_group_name(app) {
        return None;
    }
    if tag.is_empty() {
        return Some(app.to_owned());
    }
    valid_group_name(tag).then(|| format!("{app}:{tag}"))
}

fn kept_app(window: &Window) -> Option<String> {
    if window.x11().is_some()
        || window.parent().is_some()
        || window.modal()
        || window.picture_in_picture
    {
        return None;
    }
    kept_key(&window.app_id(), &window.tag())
}

impl State {
    pub(crate) fn remember_window_size(&mut self, id: WindowId) {
        if self.keep_window_size(id) {
            self.shell.window_sizes.save(&mut self.shell.disk);
        }
    }

    pub(crate) fn remember_window_sizes(&mut self) {
        let order: Vec<WindowId> = self.shell.focus_order.iter().rev().copied().collect();
        let mut kept = false;
        for id in order {
            kept |= self.keep_window_size(id);
        }
        if kept {
            self.shell.window_sizes.save(&mut self.shell.disk);
        }
    }

    fn keep_window_size(&mut self, id: WindowId) -> bool {
        let Some(window) = self.shell.window(id) else {
            return false;
        };
        let Some(app) = kept_app(window).filter(|_| window.mapped) else {
            return false;
        };
        let maximized = window.maximized();
        // Filled since it opened, it has no size of its own to keep.
        let size = match (window.floating, window.fitted()) {
            (Some(floating), _) => Some(Size::from((
                floating.size.w,
                floating.size.h - window.framed_titlebar_height(),
            ))),
            (None, false) => Some(window.geometry().size),
            (None, true) => self.shell.window_sizes.get(&app).and_then(|kept| kept.size),
        };
        if size.is_none() && !maximized {
            return self.shell.window_sizes.by_app.remove(&app).is_some();
        }
        let kept = Kept { size, maximized };
        self.shell.window_sizes.insert(app, kept);
        true
    }

    pub(crate) fn last_size(&self, id: WindowId) -> Option<Size<i32, Logical>> {
        let window = self.shell.window(id)?;
        let size = self.shell.window_sizes.get(&kept_app(window)?)?.size?;
        let area = zones_leave(&self.output_at(self.shell.pointer)?);
        Some(Size::from((
            size.w.min(area.size.w),
            size.h.min(area.size.h - window.titlebar_height()),
        )))
    }

    pub(crate) fn maximize_as_opening(&mut self, id: WindowId) {
        let Some(window) = self
            .shell
            .window(id)
            .filter(|window| !window.fitted() && window.parent().is_none() && !window.modal())
        else {
            return;
        };
        let as_last = kept_app(window).is_some_and(|key| {
            let open = self.shell.windows.iter().any(|other| {
                other.id != id && other.mapped && kept_app(other).as_deref() == Some(key.as_str())
            });
            !open
                && self
                    .shell
                    .window_sizes
                    .get(&key)
                    .is_some_and(|kept| kept.maximized)
        });
        if as_last || self.ruled_maximized(id) {
            self.set_maximized(id, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyfile_roundtrips_escaped_values_and_window_sizes() {
        let mut written = KeyFile::new();
        written.set_string("Sample", "escaped", " leading\tand\nlines\\slash ");
        written.set_raw("Sample", "list", r"one;two\;three;four\\five;\ssix\tseven;");
        written.set_integer("org.example.App", "width", 1200);
        written.set_integer("org.example.App", "height", 800);
        written.set_boolean("org.example.App", "maximized", false);
        written.set_boolean("org.example.Wide", "maximized", true);
        written.set_uint64("Sample", "seconds", 987_654_321_012);

        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("window-sizes");
        written.save(&path).expect("keyfile saved");

        let parsed = KeyFile::load(&path).expect("keyfile loaded");
        assert_eq!(
            parsed.string("Sample", "escaped").as_deref(),
            Some(" leading\tand\nlines\\slash ")
        );
        assert_eq!(
            parsed.strings("Sample", "list"),
            Some(vec![
                "one".to_owned(),
                "two;three".to_owned(),
                "four\\five".to_owned(),
                " six\tseven".to_owned(),
            ])
        );
        assert_eq!(parsed.uint64("Sample", "seconds"), Some(987_654_321_012));

        let loaded = WindowSizes::load(Some(path));
        assert_eq!(
            loaded.get("org.example.App"),
            Some(&Kept {
                size: Some(Size::from((1200, 800))),
                maximized: false,
            })
        );
        assert_eq!(
            loaded.get("org.example.Wide"),
            Some(&Kept {
                size: None,
                maximized: true,
            })
        );
    }

    #[test]
    fn window_sizes_evict_least_recently_used_beyond_cap() {
        let mut sizes = WindowSizes::default();
        let kept = Kept {
            size: Some(Size::from((800, 600))),
            maximized: false,
        };
        for i in 0..MAX_APPS {
            sizes.insert(format!("org.example.App{i}"), kept);
        }
        // Refresh App0 so App1 becomes the least recently used entry.
        sizes.insert("org.example.App0".to_owned(), kept);
        sizes.insert("org.example.Newest".to_owned(), kept);
        assert_eq!(sizes.by_app.len(), MAX_APPS);
        assert!(sizes.get("org.example.App0").is_some());
        assert!(sizes.get("org.example.App1").is_none());
        assert!(sizes.get("org.example.Newest").is_some());
    }

    #[test]
    fn kept_key_scopes_valid_tags_and_rejects_invalid_ones() {
        assert_eq!(
            kept_key("org.example.App", "").as_deref(),
            Some("org.example.App")
        );
        assert_eq!(
            kept_key("org.example.App", "inspector").as_deref(),
            Some("org.example.App:inspector")
        );
        assert_eq!(
            kept_key("org.example.App", "main window").as_deref(),
            Some("org.example.App:main window")
        );
        assert_eq!(kept_key("org.example.App", "bad]tag"), None);
        assert_eq!(kept_key("org.example.App", "bad[tag"), None);
        assert_eq!(kept_key("org.example.App", "bad\ntag"), None);
        assert_eq!(kept_key("org.example.App", "bad\0tag"), None);
        assert_eq!(kept_key("", "inspector"), None);
        assert_eq!(kept_key("bad]app", "inspector"), None);

        let mut written = KeyFile::new();
        let key = kept_key("org.example.App", "inspector").expect("tagged key");
        written.set_integer(&key, "width", 420);
        written.set_integer(&key, "height", 310);
        written.set_boolean(&key, "maximized", false);

        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("window-sizes");
        written.save(&path).expect("keyfile saved");

        let loaded = WindowSizes::load(Some(path));
        assert_eq!(
            loaded.get(&key),
            Some(&Kept {
                size: Some(Size::from((420, 310))),
                maximized: false,
            })
        );
    }
}
