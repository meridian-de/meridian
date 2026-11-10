//! The app grid taken open or shut by the fingers. As they go up from the
//! overview the grid fades in and settles from a little large, while what
//! the overview shows rises a little and fades out under it; let go, it
//! finishes the way it went or goes back. Meridian poses the grid's layer
//! while the fingers have it, and the shell shows it at once, unfaded, for
//! as long.

use std::time::Instant;

use glib::prelude::*;

use crate::{
    animation::{Animated, Spring},
    gestures::Tracker,
    layers::{Layer, map_of, stacked},
    outputs::Output,
    state::{Shell, State},
};

/// The namespace of the grid's layer.
pub const NAMESPACE: &str = "app-grid";
const ZOOMED: f64 = 1.06;
const RISE: f64 = 48.0;
/// How far the fingers take the grid all the way open or shut, in logical
/// pixels.
pub const TRAVEL: f64 = 300.0;

/// How far the grid is in, from 0 shut to 1 open: held by the fingers, or
/// on its way once they let go.
#[derive(Debug, Clone, Copy)]
pub struct Pull {
    shown: Animated,
    held: Option<f64>,
    reduced: bool,
}

impl Pull {
    pub fn value(&self, now: Instant) -> f64 {
        self.held
            .unwrap_or_else(|| self.shown.value(now))
            .clamp(0.0, 1.0)
    }

    /// How far up what is under the grid goes at `now`: none with reduced
    /// motion, where the two only cross-fade.
    pub fn rise(&self, now: Instant) -> f64 {
        if self.reduced {
            0.0
        } else {
            RISE * self.value(now)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Held,
    Settling(bool),
    Leaving,
}

#[derive(Debug)]
pub struct GridPull {
    pub output: Output,
    pull: Pull,
    tracker: Tracker,
    phase: Phase,
    from: f64,
    under: bool,
}

impl GridPull {
    pub fn animating(&self, now: Instant) -> bool {
        matches!(self.phase, Phase::Settling(_)) && !self.pull.shown.done(now)
    }
}

impl Shell {
    /// Where the grid's layer on `output` is drawn while the fingers have
    /// it or it settles from them: its opacity, and how much larger than
    /// it is, about the middle of the output.
    pub fn grid_pose(&self, output: &Output, now: Instant) -> Option<(f32, f64)> {
        let pull = self
            .grid_pull
            .as_ref()
            .filter(|pull| pull.output == *output)?;
        let shown = if pull.phase == Phase::Leaving {
            0.0
        } else {
            pull.pull.value(now)
        };
        let zoom = if pull.pull.reduced {
            1.0
        } else {
            ZOOMED - (ZOOMED - 1.0) * shown
        };
        Some((shown as f32, zoom))
    }
}

fn grid_layer(output: &Output) -> Option<crate::layers::LayerSurface> {
    stacked(&map_of(output), Layer::Overlay)
        .into_iter()
        .find(|layer| layer.namespace() == NAMESPACE)
}

fn grid_shows(output: &Output) -> bool {
    grid_layer(output).is_some_and(|layer| {
        crate::compositor::with_states(layer.wl_surface(), |states| {
            crate::canvas::shown_size(states).is_some()
        })
    })
}

impl State {
    pub(crate) fn grid_open(&self) -> Option<Output> {
        let layer = self.exclusive_layer()?;
        if layer.namespace() != NAMESPACE {
            return None;
        }
        self.shell
            .outputs
            .iter()
            .find(|output| grid_layer(output).as_ref() == Some(&layer))
            .cloned()
    }

    pub(crate) fn nothing_open_on(&self, output: &Output) -> bool {
        let name = output.name();
        let Some(row) = self.shell.workspaces.row(&name) else {
            return false;
        };
        !row.ids().iter().any(|&id| row.is_stream(id))
            && !self
                .shell
                .windows
                .iter()
                .any(|window| self.shell.workspaces.output_of(window.workspace) == Some(&name))
    }

    pub(crate) fn grid_pull_begin(&mut self, output: Output) {
        let open = self.grid_open().as_ref() == Some(&output);
        let reduced = self.shell.desktop.animations.reduced;
        let at = if open { 1.0 } else { 0.0 };
        let under = open && !self.nothing_open_on(&output);
        self.shell_actions.activate_with(
            "app-grid-pull",
            Some(format!("open {}", output.name()).to_variant()),
        );
        self.shell.grid_pull = Some(GridPull {
            output,
            pull: Pull {
                shown: Animated::at(at),
                held: Some(at),
                reduced,
            },
            tracker: Tracker::default(),
            phase: Phase::Held,
            from: at,
            under,
        });
        if under {
            self.open_overview_held();
            self.overview_hold(1.0);
        }
        self.grid_pull_follows();
    }

    pub(crate) fn grid_pull_hold(&mut self, by: f64, now: Instant) {
        let Some(pull) = self
            .shell
            .grid_pull
            .as_mut()
            .filter(|pull| pull.phase == Phase::Held)
        else {
            return;
        };
        let shown = (pull.from + by).clamp(0.0, 1.0);
        pull.pull.held = Some(shown);
        pull.tracker.seen(shown, now);
        self.grid_pull_follows();
    }

    pub(crate) fn grid_pull_let_go(&mut self, cancelled: bool, now: Instant) {
        let speed = self.overview_speed();
        let Some(pull) = self
            .shell
            .grid_pull
            .as_mut()
            .filter(|pull| pull.phase == Phase::Held)
        else {
            return;
        };
        let at = pull.pull.value(now);
        let velocity = if cancelled {
            0.0
        } else {
            pull.tracker.speed(now)
        };
        let open = if cancelled {
            pull.from > 0.5
        } else {
            at + velocity * crate::gestures::COAST.as_secs_f64() > 0.5
        };
        let to = if open { 1.0 } else { 0.0 };
        pull.pull.held = None;
        pull.pull.shown = Animated::let_go(at, velocity, to, Spring::SMOOTH.at_speed(speed), now);
        pull.phase = Phase::Settling(open);
        self.grid_pull_follows();
    }

    pub(crate) fn settle_grid_pull(&mut self, now: Instant) {
        let Some(pull) = &self.shell.grid_pull else {
            return;
        };
        match pull.phase {
            Phase::Settling(open) if pull.pull.shown.done(now) => {
                let under = pull.under;
                if open {
                    self.shell.grid_pull = None;
                    self.shell_actions
                        .activate_with("app-grid-pull", Some("kept".to_variant()));
                    self.close_overview(None);
                } else {
                    if let Some(pull) = self.shell.grid_pull.as_mut() {
                        pull.phase = Phase::Leaving;
                    }
                    self.shell_actions
                        .activate_with("app-grid-pull", Some("shut".to_variant()));
                    if under {
                        self.overview_let_go(true, 0.0);
                    }
                }
            }
            Phase::Leaving if !grid_shows(&pull.output) => self.shell.grid_pull = None,
            _ => {}
        }
        self.grid_pull_follows();
    }

    fn grid_pull_follows(&mut self) {
        let pull = self.shell.grid_pull.as_ref().map(|pull| pull.pull);
        if let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        {
            overview.grid = pull;
        }
    }
}
