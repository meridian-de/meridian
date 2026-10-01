//! Where each app's windows were last, kept across restarts: a window opens
//! as large as the last one of its app was, and, when no other window of
//! the app is open, where that one was, maximized if it was, or in the
//! middle if that one was still where Meridian had centered it.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use smithay::utils::{Logical, Point, Rectangle, Size};

use crate::{
    layers::usable_area,
    shell::centered_on,
    state::State,
    titlebar,
    window::{Centred, Window, WindowId, center},
};

#[derive(Debug, Clone, PartialEq)]
struct Place {
    output: String,
    at: Point<i32, Logical>,
    size: Size<i32, Logical>,
    maximized: bool,
    centred: bool,
}

#[derive(Debug, Default)]
pub struct Places {
    file: Option<PathBuf>,
    by_app: HashMap<String, Place>,
}

impl Places {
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
        for (app, place) in apps {
            keyfile.set_string(app, "output", &place.output);
            keyfile.set_integer(app, "x", place.at.x);
            keyfile.set_integer(app, "y", place.at.y);
            keyfile.set_integer(app, "width", place.size.w);
            keyfile.set_integer(app, "height", place.size.h);
            keyfile.set_boolean(app, "maximized", place.maximized);
            keyfile.set_boolean(app, "centred", place.centred);
        }
        if let Some(folder) = file.parent()
            && let Err(error) = std::fs::create_dir_all(folder)
        {
            tracing::warn!("cannot make {}: {error}", folder.display());
            return;
        }
        if let Err(error) = keyfile.save_to_file(file) {
            tracing::warn!(
                "cannot keep where windows are in {}: {error}",
                file.display()
            );
        }
    }
}

fn read(file: &Path) -> HashMap<String, Place> {
    let keyfile = glib::KeyFile::new();
    if let Err(error) = keyfile.load_from_file(file, glib::KeyFileFlags::NONE) {
        if !error.matches(glib::FileError::Noent) {
            tracing::warn!(
                "cannot read where windows were from {}: {error}",
                file.display()
            );
        }
        return HashMap::new();
    }
    keyfile
        .groups()
        .iter()
        .filter_map(|app| {
            let int = |key: &str| keyfile.integer(app, key).ok();
            let place = Place {
                output: keyfile.string(app, "output").ok()?.into(),
                at: (int("x")?, int("y")?).into(),
                size: (int("width")?, int("height")?).into(),
                maximized: keyfile.boolean(app, "maximized").unwrap_or(false),
                centred: keyfile.boolean(app, "centred").unwrap_or(false),
            };
            (place.size.w > 0 && place.size.h > 0).then(|| (app.to_string(), place))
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
    pub(crate) fn remember_place(&mut self, id: WindowId) {
        if self.keep_place(id) {
            self.shell.places.save();
        }
    }

    pub(crate) fn remember_places(&mut self) {
        let order: Vec<WindowId> = self.shell.focus_order.iter().rev().copied().collect();
        let mut kept = false;
        for id in order {
            kept |= self.keep_place(id);
        }
        if kept {
            self.shell.places.save();
        }
    }

    fn keep_place(&mut self, id: WindowId) -> bool {
        let Some(window) = self.shell.window(id) else {
            return false;
        };
        let Some(app) = kept_app(window) else {
            return false;
        };
        let (frame, size) = match window.restore.filter(|_| window.filling.is_some()) {
            Some(restore) => {
                let titlebar = if window.decorated && !window.titlebar_off {
                    titlebar::HEIGHT
                } else {
                    0
                };
                (
                    restore,
                    Size::from((restore.size.w, restore.size.h - titlebar)),
                )
            }
            None => (window.frame(), window.surface.geometry().size),
        };
        let Some(output) = self.output_at(center(frame)) else {
            return false;
        };
        let centred = window.filling.is_none()
            && window
                .centred
                .is_some_and(|centred| centred.at == window.location);
        let place = Place {
            output: output.name(),
            at: frame.loc - usable_area(&output).loc,
            size,
            maximized: window.looks_maximized(),
            centred,
        };
        self.shell.places.by_app.insert(app, place);
        true
    }

    fn last_place(&self, app: &str) -> Option<(Rectangle<i32, Logical>, &Place)> {
        let place = self.shell.places.by_app.get(app)?;
        let output = self
            .shell
            .outputs
            .iter()
            .find(|output| output.name() == place.output)
            .cloned()
            .or_else(|| self.output_at(self.shell.pointer))?;
        Some((usable_area(&output), place))
    }

    pub(crate) fn last_size(&self, id: WindowId) -> Option<Size<i32, Logical>> {
        let window = self.shell.window(id)?;
        if window.parent().is_some() || window.modal() {
            return None;
        }
        let (area, place) = self.last_place(&window.app_id())?;
        let titlebar = window.titlebar_height();
        Some(Size::from((
            place.size.w.min(area.size.w),
            place.size.h.min(area.size.h - titlebar),
        )))
    }

    pub(crate) fn put_where_last(&mut self, id: WindowId) {
        let Some(window) = self
            .shell
            .window(id)
            .filter(|window| window.filling.is_none())
        else {
            return;
        };
        let Some(app) = kept_app(window) else {
            return;
        };
        let size = window.frame().size;
        let open = self
            .shell
            .windows
            .iter()
            .any(|other| other.id != id && other.mapped && other.app_id() == app);
        let Some((area, place)) = self.last_place(&app).filter(|_| !open) else {
            return;
        };
        let maximized = place.maximized;
        if place.centred && !maximized {
            let at = centered_on(size, area);
            if let Some(window) = self.shell.window_mut(id) {
                window.location = at;
                window.centred = Some(Centred {
                    at,
                    middle: at + Point::from((size.w / 2, size.h / 2)),
                });
            }
            return;
        }
        let at = area.loc + place.at;
        let location = Point::from((
            at.x.clamp(area.loc.x, area.loc.x + (area.size.w - size.w).max(0)),
            at.y.clamp(area.loc.y, area.loc.y + (area.size.h - size.h).max(0)),
        ));
        if let Some(window) = self.shell.window_mut(id) {
            window.location = location;
        }
        if maximized {
            self.set_maximized(id, true);
        }
    }
}
