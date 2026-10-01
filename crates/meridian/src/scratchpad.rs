//! The scratchpad: a workspace in no row, called up on a shortcut over the
//! one the display with the pointer shows, its windows floating over glass,
//! and sent away the same way.

use std::time::Instant;

use smithay::{
    backend::renderer::element::Id,
    output::Output,
    utils::{Logical, Point},
};

use crate::{
    animation::Spring,
    layers::usable_area,
    outputs::carried,
    shell::output_area,
    state::State,
    window::{WindowId, center},
    workspaces::{Row, SCRATCHPAD},
};

/// What the scratchpad keeps besides its windows.
#[derive(Debug)]
pub struct Scratchpad {
    /// The glass under its windows.
    pub pane: Id,
    before: Option<WindowId>,
}

impl Default for Scratchpad {
    fn default() -> Self {
        Self {
            pane: Id::new(),
            before: None,
        }
    }
}

impl State {
    pub(crate) fn toggle_scratchpad(&mut self) {
        let empty = !self
            .shell
            .windows
            .iter()
            .any(|window| window.workspace == SCRATCHPAD && window.mapped);
        if self.shell.workspaces.scratchpad().is_some() {
            self.hide_scratchpad(true);
        } else if !empty && let Some(output) = self.current_output() {
            self.show_scratchpad(&output);
        }
    }

    pub(crate) fn show_scratchpad(&mut self, output: &Output) {
        self.close_overview(None);
        self.shell.scratchpad.before = self.focused();
        self.shell.workspaces.call_scratchpad_up(output.name());
        let area = usable_area(output);
        let held: Vec<WindowId> = self
            .shell
            .windows
            .iter()
            .filter(|window| window.workspace == SCRATCHPAD && window.mapped)
            .map(|window| window.id)
            .collect();
        for &id in &held {
            let from = self
                .shell
                .window(id)
                .and_then(|window| self.output_at(center(window.frame())))
                .map_or(area, |on| output_area(&on));
            if let Some(window) = self.shell.window_mut(id) {
                let frame = window.frame();
                window.location = carried(frame.loc, frame.size, from, area);
            }
            self.raise(id);
        }
        let last = self
            .shell
            .focus_order
            .iter()
            .copied()
            .find(|id| held.contains(id));
        if last.is_some() {
            self.focus(last);
        }
        self.queue_frame();
    }

    pub(crate) fn hide_scratchpad(&mut self, give_back: bool) {
        let Some(output) = self.shell.workspaces.scratchpad().map(str::to_owned) else {
            return;
        };
        let spring = self.shell.desktop.animations.spring(Spring::SWIFT);
        self.shell
            .workspaces
            .send_scratchpad_away(spring, Instant::now());
        let before = self.shell.scratchpad.before.take();
        if give_back {
            let back = before
                .filter(|&id| {
                    self.shell
                        .window(id)
                        .is_some_and(|window| self.shell.shows(window))
                })
                .or_else(|| self.front_on(&output));
            self.focus(back);
        }
        self.queue_frame();
    }

    pub(crate) fn scratchpad_glass_at(&self, point: Point<f64, Logical>) -> bool {
        self.output_at(point)
            .is_some_and(|output| self.shell.scratchpad_over(&output))
    }

    pub(crate) fn move_to_scratchpad(&mut self) {
        let Some(id) = self.focused() else {
            return;
        };
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let leaving = window.workspace == SCRATCHPAD;
        let output = self.output_at(center(window.frame()));
        let target = if leaving {
            output
                .as_ref()
                .and_then(|output| self.shell.workspaces.row(&output.name()))
                .map_or_else(|| self.current_workspace(), Row::active)
        } else {
            SCRATCHPAD
        };
        for member in self.family(id) {
            if let Some(window) = self.shell.window_mut(member) {
                window.workspace = target;
            }
        }
        if leaving || self.shell.workspaces.scratchpad().is_some() {
            self.focus(Some(id));
        } else {
            let front = output.and_then(|output| self.front_on(&output.name()));
            self.focus(front);
        }
        self.tidy_workspaces();
        self.queue_frame();
    }
}
