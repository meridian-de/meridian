//! The displays dimmed a while before they turn off when idle, as the lock
//! asks, so that someone reading without touching anything sees it coming
//! and can keep them on. Any input brings them back at once.

use std::time::Instant;

use crate::{
    animation::{Animated, Spring},
    scene::Id,
    state::State,
};

const DEPTH: f64 = 0.75;

#[derive(Debug)]
pub struct IdleDim {
    pub id: Id,
    black: Animated,
}

impl IdleDim {
    /// How much black there is at `now`.
    pub fn alpha(&self, now: Instant) -> f32 {
        self.black.value(now).clamp(0.0, DEPTH) as f32
    }

    pub fn moving(&self, now: Instant) -> bool {
        !self.black.done(now)
    }

    /// Whether it went all the way back.
    pub fn gone(&self, now: Instant) -> bool {
        self.black.target() <= 0.0 && self.black.done(now)
    }
}

impl State {
    pub(crate) fn set_dim(&mut self, dimmed: bool) {
        if !dimmed && self.shell.idle_dim.is_none() {
            return;
        }
        let now = Instant::now();
        let spring = self.shell.desktop.animations.spring(Spring::SLOW);
        let (id, from) = self
            .shell
            .idle_dim
            .as_ref()
            .map_or((Id::new(), 0.0), |dim| (dim.id, dim.black.value(now)));
        let to = if dimmed { DEPTH } else { 0.0 };
        self.shell.idle_dim = Some(IdleDim {
            id,
            black: Animated::at(from).toward(to, spring, now),
        });
        self.queue_frame();
    }

    pub(crate) fn undim(&mut self) {
        if self.shell.idle_dim.take().is_some() {
            self.queue_frame();
        }
    }
}
