//! A layer of the shell taken open or shut by the fingers: the app grid, up
//! from the overview, or the Control Center over a Mobile display, down
//! from its top edge. It fades in and settles from a little zoomed as they
//! go; let go, it finishes the way it went or goes back. Meridian poses the
//! layer while the fingers have it, and the shell shows it at once, unfaded,
//! for as long. As the grid comes, what the overview shows rises a little
//! and fades out under it.

use std::time::Instant;

use glib::prelude::*;

use crate::{
    animation::{Animated, Spring},
    gestures::Tracker,
    layers::{Layer, map_of, stacked},
    outputs::Output,
    state::{Shell, State},
};

const RISE: f64 = 48.0;
/// How far the fingers take a layer all the way open or shut, in logical
/// pixels.
pub const TRAVEL: f64 = 300.0;

/// Which layer the fingers have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pulled {
    /// The app grid; `under`, the overview was opened under it as it went
    /// shut, to go back to.
    Grid {
        under: bool,
    },
    Center,
}

impl Pulled {
    /// The namespace of its layer, and the layer of the shell it is on.
    pub fn namespace(self) -> &'static str {
        match self {
            Self::Grid { .. } => "app-grid",
            Self::Center => "control-center",
        }
    }

    fn layer(self) -> Layer {
        match self {
            Self::Grid { .. } => Layer::Overlay,
            Self::Center => Layer::Top,
        }
    }

    fn action(self) -> &'static str {
        match self {
            Self::Grid { .. } => "app-grid-pull",
            Self::Center => "control-center-pull",
        }
    }

    fn zoomed(self) -> f64 {
        match self {
            Self::Grid { .. } => 1.06,
            Self::Center => 0.94,
        }
    }
}

/// How far a layer is in, from 0 shut to 1 open: held by the fingers, or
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
pub struct LayerPull {
    pub output: Output,
    pub pulled: Pulled,
    pull: Pull,
    tracker: Tracker,
    phase: Phase,
    from: f64,
}

impl LayerPull {
    pub fn animating(&self, now: Instant) -> bool {
        matches!(self.phase, Phase::Settling(_)) && !self.pull.shown.done(now)
    }
}

impl Shell {
    /// Where the layer `namespace` on `output` is drawn while the fingers
    /// have it or it settles from them, its own layers (the grid's folder)
    /// with it: its opacity, and how much larger than it is, about the
    /// middle of the output.
    pub fn layer_pose(&self, output: &Output, namespace: &str, now: Instant) -> Option<(f32, f64)> {
        let pull = self.layer_pull.as_ref().filter(|pull| {
            pull.output == *output && namespace.starts_with(pull.pulled.namespace())
        })?;
        let shown = if pull.phase == Phase::Leaving {
            0.0
        } else {
            pull.pull.value(now)
        };
        let zoomed = pull.pulled.zoomed();
        let zoom = if pull.pull.reduced {
            1.0
        } else {
            zoomed - (zoomed - 1.0) * shown
        };
        Some((shown as f32, zoom))
    }
}

fn pulled_layer(output: &Output, pulled: Pulled) -> Option<crate::layers::LayerSurface> {
    stacked(&map_of(output), pulled.layer())
        .into_iter()
        .find(|layer| layer.namespace() == pulled.namespace())
}

fn shows(output: &Output, pulled: Pulled) -> bool {
    pulled_layer(output, pulled).is_some_and(|layer| {
        crate::compositor::with_states(layer.wl_surface(), |states| {
            crate::canvas::shown_size(states).is_some()
        })
    })
}

impl State {
    fn open_on(&self, pulled: Pulled) -> Option<Output> {
        let layer = self.exclusive_layer()?;
        if layer.namespace() != pulled.namespace() {
            return None;
        }
        self.shell
            .outputs
            .iter()
            .find(|output| pulled_layer(output, pulled).as_ref() == Some(&layer))
            .cloned()
    }

    pub(crate) fn grid_open(&self) -> Option<Output> {
        self.open_on(Pulled::Grid { under: false })
    }

    pub(crate) fn center_open(&self) -> Option<Output> {
        self.open_on(Pulled::Center)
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
        let under = open && !self.nothing_open_on(&output);
        self.layer_pull_begin(output, Pulled::Grid { under }, open);
        if under {
            self.open_overview_held();
            self.overview_hold(1.0);
        }
        self.grid_pull_follows();
    }

    pub(crate) fn center_pull_begin(&mut self, output: Output) {
        let open = self.center_open().as_ref() == Some(&output);
        self.layer_pull_begin(output, Pulled::Center, open);
    }

    fn layer_pull_begin(&mut self, output: Output, pulled: Pulled, open: bool) {
        let reduced = self.shell.desktop.animations.reduced;
        let at = if open { 1.0 } else { 0.0 };
        self.shell_actions.activate_with(
            pulled.action(),
            Some(format!("open {}", output.name()).to_variant()),
        );
        self.shell.layer_pull = Some(LayerPull {
            output,
            pulled,
            pull: Pull {
                shown: Animated::at(at),
                held: Some(at),
                reduced,
            },
            tracker: Tracker::default(),
            phase: Phase::Held,
            from: at,
        });
    }

    pub(crate) fn layer_pull_hold(&mut self, by: f64, now: Instant) {
        let Some(pull) = self
            .shell
            .layer_pull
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

    pub(crate) fn layer_pull_let_go(&mut self, cancelled: bool, now: Instant) {
        let speed = self.overview_speed();
        let Some(pull) = self
            .shell
            .layer_pull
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

    pub(crate) fn settle_layer_pull(&mut self, now: Instant) {
        let Some(pull) = &self.shell.layer_pull else {
            return;
        };
        let pulled = pull.pulled;
        match pull.phase {
            Phase::Settling(open) if pull.pull.shown.done(now) => {
                if open {
                    self.shell.layer_pull = None;
                    self.shell_actions
                        .activate_with(pulled.action(), Some("kept".to_variant()));
                    if matches!(pulled, Pulled::Grid { .. }) {
                        self.close_overview(None);
                    }
                } else {
                    if let Some(pull) = self.shell.layer_pull.as_mut() {
                        pull.phase = Phase::Leaving;
                    }
                    self.shell_actions
                        .activate_with(pulled.action(), Some("shut".to_variant()));
                    if pulled == (Pulled::Grid { under: true }) {
                        self.overview_let_go(true, 0.0);
                    }
                }
            }
            Phase::Leaving if !shows(&pull.output, pulled) => self.shell.layer_pull = None,
            _ => {}
        }
        self.grid_pull_follows();
    }

    fn grid_pull_follows(&mut self) {
        let pull = self
            .shell
            .layer_pull
            .as_ref()
            .filter(|pull| matches!(pull.pulled, Pulled::Grid { .. }))
            .map(|pull| pull.pull);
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
