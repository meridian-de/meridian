//! The bar brought in over a fullscreen window, which covers it: a finger
//! down from the top edge brings it down with it, as one up from the
//! bottom brings the dock; it stays a few moments, and while a menu of it
//! is open, then goes back up.

use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use tracing::warn;

use crate::{
    animation::{Animated, Spring},
    layers::{Layer, layer_geometry, map_of, stacked, top_menu_open},
    outputs::Output,
    state::{Shell, State},
};

const REVEALED: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub struct BarReveal {
    output: String,
    shown: Animated,
    until: Option<Instant>,
}

impl Shell {
    /// How far down the bar brought in over the fullscreen window on
    /// `output` is at `now`, while it is.
    pub fn bar_lowered(&self, output: &Output, now: Instant) -> Option<f64> {
        self.bar_reveal
            .as_ref()
            .filter(|reveal| reveal.output == output.name())
            .filter(|reveal| reveal.shown.target() > 0.0 || !reveal.shown.done(now))
            .map(|reveal| reveal.shown.value(now).clamp(0.0, 1.0))
    }

    pub fn bar_moving(&self, now: Instant) -> bool {
        self.bar_reveal
            .as_ref()
            .is_some_and(|reveal| !reveal.shown.done(now))
    }
}

/// How tall the bar along the top of `output` is: the lowest edge of the
/// top layer's surfaces against it.
pub fn bar_height(output: &Output) -> i32 {
    stacked(&map_of(output), Layer::Top)
        .iter()
        .filter_map(layer_geometry)
        .filter(|geometry| geometry.loc.y == 0)
        .map(|geometry| geometry.size.h)
        .max()
        .unwrap_or(0)
}

impl State {
    pub(crate) fn bar_covered(&self, output: &Output) -> bool {
        !self.shell.layers_above(output).contains(&Layer::Top)
    }

    pub(crate) fn lower_bar(&mut self, output: &Output, down: f64) {
        self.shell.bar_reveal = Some(BarReveal {
            output: output.name(),
            shown: Animated::at(down.clamp(0.0, 1.0)),
            until: None,
        });
        self.queue_frame();
    }

    pub(crate) fn let_go_of_bar(&mut self) {
        let spring = self.shell.desktop.animations.spring(Spring::SWIFT);
        let Some(reveal) = &mut self.shell.bar_reveal else {
            return;
        };
        let now = Instant::now();
        reveal.shown = reveal.shown.toward(1.0, spring, now);
        reveal.until = Some(now + REVEALED);
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(REVEALED),
            |_, (), state: &mut State| {
                state.raise_bar();
                TimeoutAction::Drop
            },
        );
        if let Err(error) = timer {
            warn!("the bar brought in is not timed: {error}");
        }
        self.queue_frame();
    }

    pub(crate) fn raise_bar(&mut self) {
        let Some(reveal) = &self.shell.bar_reveal else {
            return;
        };
        if reveal.until.is_none_or(|until| Instant::now() < until) {
            return;
        }
        let output = self
            .shell
            .outputs
            .iter()
            .find(|output| output.name() == reveal.output)
            .cloned();
        if output.as_ref().is_some_and(top_menu_open) {
            return;
        }
        let spring = self.shell.desktop.animations.spring(Spring::SWIFT);
        if let Some(reveal) = &mut self.shell.bar_reveal {
            reveal.shown = reveal.shown.toward(0.0, spring, Instant::now());
            reveal.until = None;
        }
        self.queue_frame();
    }
}
