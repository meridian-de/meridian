//! The window menu, which the shell shows on Super and the middle button
//! anywhere on a window, the right button on its titlebar, or its client's
//! asking; and what it offers that nothing else does: keeping a window above
//! the rest, and on every workspace.

use std::collections::HashMap;

use glib::prelude::*;

use crate::{
    geometry::{Logical, Point},
    state::State,
    window::WindowId,
    workspaces::Row,
};

impl State {
    /// Keeps a window, and its dialogs, over the windows that are not, or
    /// among them again.
    pub fn set_above(&mut self, id: WindowId, above: bool) {
        for id in self.family(id) {
            if let Some(window) = self.shell.window_mut(id) {
                window.above = above;
            }
        }
        self.keep_above_on_top();
    }

    /// Shows a window, and its dialogs, on every workspace of its display,
    /// or on the one shown only, where it was last seen.
    pub fn set_sticky(&mut self, id: WindowId, sticky: bool) {
        let Some(active) = self.row_of_window(id).map(Row::active) else {
            return;
        };
        for id in self.family(id) {
            if let Some(window) = self.shell.window_mut(id) {
                window.sticky = sticky;
                window.workspace = active;
            }
        }
        self.tidy_workspaces();
    }

    pub(crate) fn keep_above_on_top(&mut self) {
        let (above, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.shell.windows)
            .into_iter()
            .partition(|window| window.above);
        self.shell.windows = rest;
        self.shell.windows.extend(above);
    }

    pub(crate) fn show_window_menu(&mut self, id: WindowId, point: Point<f64, Logical>) {
        let (Some(window), Some(output)) = (self.shell.window(id), self.output_at(point)) else {
            return;
        };
        let at = point - output.current_location().to_f64();
        let number = u32::try_from(self.workspace_number(window)).unwrap_or_default();
        let count = self
            .row_of_window(id)
            .map_or(0, |row| u32::try_from(row.count()).unwrap_or_default());
        let menu: HashMap<&str, glib::Variant> = HashMap::from([
            ("window", id.0.to_variant()),
            ("output", output.name().to_variant()),
            ("x", at.x.to_variant()),
            ("y", at.y.to_variant()),
            ("above", window.above.to_variant()),
            ("sticky", window.sticky.to_variant()),
            ("maximized", window.maximized().to_variant()),
            ("workspace", number.to_variant()),
            ("workspaces", count.to_variant()),
        ]);
        self.shell_actions
            .activate_with("window-menu", Some(menu.to_variant()));
    }
}
