//! How large each app's last window was, and whether it was maximized, kept
//! across restarts: a window opens that large, wherever new windows open,
//! and maximized when that one was and no other window of the app is open.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use smithay::utils::{Logical, Size};

use crate::{
    layers::usable_area,
    state::State,
    window::{Window, WindowId},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kept {
    size: Size<i32, Logical>,
    maximized: bool,
}

#[derive(Debug, Default)]
pub struct WindowSizes {
    file: Option<PathBuf>,
    by_app: HashMap<String, Kept>,
}

impl WindowSizes {
    pub fn load(file: Option<PathBuf>) -> Self {
        let by_app = file.as_deref().map(read).unwrap_or_default();
        Self { file, by_app }
    }

    fn save(&self) {
        let Some(file) = &self.file else {
            return;
        };
        let keyfile = glib::KeyFile::new();
        let mut apps: Vec<_> = self.by_app.iter().collect();
        apps.sort_by_key(|(app, _)| *app);
        for (app, kept) in apps {
            keyfile.set_integer(app, "width", kept.size.w);
            keyfile.set_integer(app, "height", kept.size.h);
            keyfile.set_boolean(app, "maximized", kept.maximized);
        }
        if let Some(folder) = file.parent()
            && let Err(error) = std::fs::create_dir_all(folder)
        {
            tracing::warn!("cannot make {}: {error}", folder.display());
            return;
        }
        if let Err(error) = keyfile.save_to_file(file) {
            tracing::warn!("cannot keep window sizes in {}: {error}", file.display());
        }
    }
}

fn read(file: &Path) -> HashMap<String, Kept> {
    let keyfile = glib::KeyFile::new();
    if let Err(error) = keyfile.load_from_file(file, glib::KeyFileFlags::NONE) {
        if !error.matches(glib::FileError::Noent) {
            tracing::warn!("cannot read window sizes from {}: {error}", file.display());
        }
        return HashMap::new();
    }
    keyfile
        .groups()
        .iter()
        .filter_map(|app| {
            let int = |key: &str| keyfile.integer(app, key).ok();
            let kept = Kept {
                size: (int("width")?, int("height")?).into(),
                maximized: keyfile.boolean(app, "maximized").unwrap_or(false),
            };
            (kept.size.w > 0 && kept.size.h > 0).then(|| (app.to_string(), kept))
        })
        .collect()
}

fn kept_app(window: &Window) -> Option<String> {
    let app = window.app_id();
    (window.mapped
        && window.parent().is_none()
        && !window.modal()
        && !window.picture_in_picture
        && !app.is_empty())
    .then_some(app)
}

impl State {
    pub(crate) fn remember_window_size(&mut self, id: WindowId) {
        if self.keep_window_size(id) {
            self.shell.window_sizes.save();
        }
    }

    pub(crate) fn remember_window_sizes(&mut self) {
        let order: Vec<WindowId> = self.shell.focus_order.iter().rev().copied().collect();
        let mut kept = false;
        for id in order {
            kept |= self.keep_window_size(id);
        }
        if kept {
            self.shell.window_sizes.save();
        }
    }

    fn keep_window_size(&mut self, id: WindowId) -> bool {
        let Some(window) = self.shell.window(id) else {
            return false;
        };
        let Some(app) = kept_app(window) else {
            return false;
        };
        let maximized = window.maximized();
        // Filled since it opened, it has no size of its own to keep.
        let size = match (window.floating, window.fitted()) {
            (Some(floating), _) => Size::from((
                floating.size.w,
                floating.size.h - window.framed_titlebar_height(),
            )),
            (None, false) => window.surface.geometry().size,
            (None, true) => match self.shell.window_sizes.by_app.get(&app) {
                Some(kept) => kept.size,
                None => return false,
            },
        };
        let kept = Kept { size, maximized };
        self.shell.window_sizes.by_app.insert(app, kept);
        true
    }

    pub(crate) fn last_size(&self, id: WindowId) -> Option<Size<i32, Logical>> {
        let window = self.shell.window(id)?;
        if window.parent().is_some() || window.modal() {
            return None;
        }
        let kept = self.shell.window_sizes.by_app.get(&window.app_id())?;
        let area = usable_area(&self.output_at(self.shell.pointer)?);
        Some(Size::from((
            kept.size.w.min(area.size.w),
            kept.size.h.min(area.size.h - window.titlebar_height()),
        )))
    }

    pub(crate) fn maximize_as_last(&mut self, id: WindowId) {
        let Some(app) = self
            .shell
            .window(id)
            .filter(|window| !window.fitted())
            .and_then(kept_app)
        else {
            return;
        };
        let open = self
            .shell
            .windows
            .iter()
            .any(|other| other.id != id && other.mapped && other.app_id() == app);
        let maximized = self
            .shell
            .window_sizes
            .by_app
            .get(&app)
            .is_some_and(|kept| kept.maximized);
        if maximized && !open {
            self.set_maximized(id, true);
        }
    }
}
