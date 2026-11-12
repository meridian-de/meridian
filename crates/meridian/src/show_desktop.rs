//! Showing the desktop: the windows of the workspaces shown move aside, off
//! the nearest edge of their display, or on a Mobile display into their
//! icons on home, and come back when the shortcut is used again, or when a
//! window opens or is focused.

use std::time::Instant;

use crate::{
    animation::{Kind, Pose},
    geometry::{Logical, Rectangle},
    layers::{BELOW, KeyboardInteractivity, map_of, stacked},
    shell::output_area,
    state::State,
    window::{WindowId, center},
};

const REACH: i32 = 48;

impl State {
    pub(crate) fn toggle_show_desktop(&mut self) {
        if !self.end_show_desktop() {
            self.show_desktop();
        }
    }

    fn show_desktop(&mut self) {
        // An overview closing, as a finger going home let go of it, gives
        // way; one open holds the windows itself.
        let closing = self.shell.overview.take_if(|overview| !overview.active);
        if self.shell.overview.is_some() {
            return;
        }
        let ids: Vec<WindowId> = self
            .shell
            .windows
            .iter()
            .filter(|window| self.shell.shows(window))
            .map(|window| window.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let now = Instant::now();
        for id in ids {
            let from = self.shell.window(id).map(|window| {
                let pose = window.pose(now);
                closing
                    .as_ref()
                    .and_then(|overview| overview.pose(id, now, pose))
                    .unwrap_or(pose)
            });
            let home = from.and_then(|from| self.mobile_home(id, from));
            let motion = match (from, home) {
                // Flung home, it sets out as fast as the finger carried it.
                (Some(from), Some(home)) => self.going_home_motion(
                    from,
                    home,
                    closing.as_ref().map(|overview| overview.carried_rate(now)),
                ),
                (Some(from), None) => self
                    .aside_pose(id)
                    .and_then(|to| self.paced_motion(id, Kind::Minimize, from, Some(to))),
                (None, _) => None,
            };
            if let Some(window) = self.shell.window_mut(id) {
                window.aside = true;
                window.set_out(motion.as_ref());
            }
        }
        self.focus(None);
        self.focus_desktop_layer();
    }

    pub(crate) fn put_aside_at_once(&mut self, output: &str) {
        let workspaces = &self.shell.workspaces;
        let mut any = false;
        for window in &mut self.shell.windows {
            if window.shown()
                && workspaces.shows(window)
                && workspaces.output_of(window.workspace) == Some(output)
            {
                window.aside = true;
                window.set_out(None);
                any = true;
            }
        }
        if any {
            self.focus(None);
            self.focus_desktop_layer();
        }
    }

    pub(crate) fn end_show_desktop(&mut self) -> bool {
        let ids: Vec<WindowId> = self
            .shell
            .windows
            .iter()
            .filter(|window| window.aside)
            .map(|window| window.id)
            .collect();
        if ids.is_empty() {
            return false;
        }
        let now = Instant::now();
        for id in ids {
            // On a Mobile display an app comes back out of the card a tap on
            // its icon shows, or else from where it went home.
            let from = match self.shell.window(id) {
                Some(window) if window.motion.is_some() => Some(window.pose(now)),
                Some(window) => self
                    .launch_pose(id, now)
                    .or_else(|| self.mobile_home(id, window.rest_pose()))
                    .or_else(|| self.aside_pose(id)),
                None => None,
            };
            let motion = from.and_then(|from| self.paced_motion(id, Kind::Restore, from, None));
            if let Some(window) = self.shell.window_mut(id) {
                window.aside = false;
                window.set_out(motion.as_ref());
            }
        }
        self.focus(self.front());
        true
    }

    pub(crate) fn end_show_desktop_at_once(&mut self) {
        for window in self.shell.windows.iter_mut().filter(|window| window.aside) {
            window.aside = false;
            window.set_out(None);
        }
        self.focus(self.front());
    }

    pub(crate) fn end_show_desktop_elsewhere(&mut self) {
        let left = self
            .shell
            .windows
            .iter()
            .any(|window| window.aside && !self.shell.workspaces.shows(window));
        if left {
            self.end_show_desktop();
        }
    }

    fn aside_pose(&self, id: WindowId) -> Option<Pose> {
        let window = self.shell.window(id)?;
        let rest = window.rest_pose();
        let frame = window.frame();
        let output = self.output_at(center(frame))?;
        let area = output_area(&output);
        let beyond = |aside: Rectangle<i32, Logical>| {
            !self
                .shell
                .outputs
                .iter()
                .any(|other| *other != output && output_area(other).overlaps(aside))
        };
        let size = frame.size;
        [
            (area.loc.x - size.w - REACH, frame.loc.y),
            (area.loc.x + area.size.w + REACH, frame.loc.y),
            (frame.loc.x, area.loc.y - size.h - REACH),
            (frame.loc.x, area.loc.y + area.size.h + REACH),
        ]
        .into_iter()
        .map(|at| Rectangle::new(at.into(), size))
        .filter(|&aside| beyond(aside))
        .min_by_key(|aside| (aside.loc.x - frame.loc.x).abs() + (aside.loc.y - frame.loc.y).abs())
        .map(|aside| Pose {
            frame: aside.to_f64(),
            alpha: 0.0,
            ..rest
        })
        .or(Some(Pose { alpha: 0.0, ..rest }))
    }

    pub(crate) fn focus_desktop_layer(&mut self) {
        let Some(output) = self.output_at(self.shell.pointer) else {
            return;
        };
        let desktop = {
            let map = map_of(&output);
            BELOW.iter().find_map(|&layer| {
                stacked(&map, layer).into_iter().find(|surface| {
                    surface.asked().keyboard_interactivity != KeyboardInteractivity::None
                        && !self.shell.layer_hidden(surface.namespace(), &output)
                })
            })
        };
        if let Some(desktop) = desktop {
            self.press_layer(&desktop);
        }
    }
}
