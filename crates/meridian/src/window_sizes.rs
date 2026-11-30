//! How large each app's last window was, and whether it was maximized, kept
//! across restarts: a window opens that large, wherever new windows open,
//! and maximized when that one was and no other window of the app is open.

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

/// Caps remembered app entries so clients changing `app_id` cannot grow memory
/// or the persisted `window-sizes` file without bound.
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

fn kept_app(window: &Window) -> Option<String> {
    let app = window.app_id();
    (window.x11().is_none()
        && window.parent().is_none()
        && !window.modal()
        && !window.picture_in_picture
        && valid_group_name(&app))
    .then_some(app)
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
        let as_last = kept_app(window).is_some_and(|app| {
            let open = self
                .shell
                .windows
                .iter()
                .any(|other| other.id != id && other.mapped && other.app_id() == app);
            !open
                && self
                    .shell
                    .window_sizes
                    .get(&app)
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
    fn keyfile_reads_files_written_by_glib() {
        let written = glib::KeyFile::new();
        written.set_string("Sample", "escaped", " leading\tand\nlines\\slash ");
        written.set_value("Sample", "list", r"one;two\;three;four\\five;\ssix\tseven;");
        written.set_integer("org.example.App", "width", 1200);
        written.set_integer("org.example.App", "height", 800);
        written.set_boolean("org.example.App", "maximized", false);
        written.set_boolean("org.example.Wide", "maximized", true);
        written.set_uint64("Sample", "seconds", 987_654_321_012);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window-sizes");
        std::fs::write(&path, written.to_data().as_bytes()).unwrap();

        let parsed = KeyFile::load(&path).unwrap();
        assert_eq!(
            parsed.string("Sample", "escaped").as_deref(),
            Some(written.string("Sample", "escaped").unwrap().as_str())
        );
        assert_eq!(
            parsed.strings("Sample", "list"),
            Some(
                written
                    .string_list("Sample", "list")
                    .unwrap()
                    .iter()
                    .map(|item| item.as_str().to_owned())
                    .collect()
            )
        );
        assert_eq!(
            parsed.uint64("Sample", "seconds"),
            Some(written.uint64("Sample", "seconds").unwrap())
        );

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
}
