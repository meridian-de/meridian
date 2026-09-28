//! Black over every output, the pointer too, that the session comes out
//! from under as it starts and as its terminal comes back to the front, and
//! goes under as it ends: from one session to the next, the displays go
//! through black instead of cutting directly from one to the other.

use std::time::{Duration, Instant};

use smithay::{
    backend::renderer::{element::Id, utils::with_renderer_surface_state},
    desktop::layer_map_for_output,
    reexports::calloop::EventLoop,
};
use tracing::warn;

use crate::{animation::ease_both, state::State};

const ARRIVAL: Duration = Duration::from_millis(700);
/// How long a session starting waits for its desktop to draw before it
/// comes out anyway.
const PATIENCE: Duration = Duration::from_secs(3);
const RETURN: Duration = Duration::from_millis(350);
const DEPARTURE: Duration = Duration::from_millis(450);

#[derive(Debug)]
pub struct Curtain {
    pub id: Id,
    from: f64,
    to: f64,
    since: Option<Instant>,
    length: Duration,
    drawn: Instant,
}

impl Curtain {
    fn held(now: Instant) -> Self {
        Self {
            id: Id::new(),
            from: 1.0,
            to: 0.0,
            since: None,
            length: ARRIVAL,
            drawn: now,
        }
    }

    fn moving(now: Instant, from: f64, to: f64, length: Duration) -> Self {
        Self {
            id: Id::new(),
            from,
            to,
            since: Some(now),
            length,
            drawn: now,
        }
    }

    /// How much black there is at `now`, from 0 to 1.
    pub fn alpha(&self, now: Instant) -> f32 {
        let Some(since) = self.since else {
            return self.from as f32;
        };
        let along = now.saturating_duration_since(since).as_secs_f64()
            / self.length.as_secs_f64().max(f64::EPSILON);
        (self.from + (self.to - self.from) * ease_both(along.min(1.0))) as f32
    }

    /// Whether it is held black, not yet lifting.
    pub fn holding(&self) -> bool {
        self.since.is_none()
    }

    fn done(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|since| now.saturating_duration_since(since) >= self.length)
    }

    /// Whether it is lifted all the way.
    pub fn gone(&self, now: Instant) -> bool {
        self.to == 0.0 && self.done(now)
    }
}

impl State {
    pub(crate) fn draw_curtain(&mut self) {
        if self.shell.desktop.animations.enabled {
            self.shell.curtain = Some(Curtain::held(Instant::now()));
        }
    }

    pub(crate) fn lift_curtain(&mut self, now: Instant) {
        let Some(curtain) = &mut self.shell.curtain else {
            return;
        };
        if curtain.since.is_some() {
            return;
        }
        // Started away from the front, it waits from when it is shown.
        if !self.backend.showing() {
            curtain.drawn = now;
            return;
        }
        let wallpaper = self.shell.picture_uri.is_none() || self.shell.picture.is_some();
        let desktop = self.shell.outputs.iter().any(|output| {
            layer_map_for_output(output).layers().any(|layer| {
                with_renderer_surface_state(layer.wl_surface(), |state| state.buffer().is_some())
                    .unwrap_or(false)
            })
        });
        // A lock hides the wallpaper and the layers alike.
        let locked = self
            .shell
            .locked
            .as_ref()
            .is_some_and(|locked| locked.covers(&self.shell.outputs, now));
        let waited = now.saturating_duration_since(curtain.drawn) >= PATIENCE;
        if wallpaper && desktop || locked || waited {
            let length = ARRIVAL.div_f64(self.shell.desktop.animations.speed.max(0.01));
            self.shell.curtain = Some(Curtain::moving(now, 1.0, 0.0, length));
        }
    }

    pub(crate) fn curtain_returning(&mut self) {
        let animations = self.shell.desktop.animations;
        if !animations.enabled
            || self
                .shell
                .curtain
                .as_ref()
                .is_some_and(|curtain| curtain.since.is_none())
        {
            return;
        }
        let length = RETURN.div_f64(animations.speed.max(0.01));
        self.shell.curtain = Some(Curtain::moving(Instant::now(), 1.0, 0.0, length));
    }

    /// Takes the session under the curtain as it ends, waiting a while at
    /// most for it to be drawn black.
    pub fn go_under_curtain(&mut self, event_loop: &mut EventLoop<'static, State>) {
        let animations = self.shell.desktop.animations;
        if !animations.enabled {
            return;
        }
        let now = Instant::now();
        let length = DEPARTURE.div_f64(animations.speed.max(0.01));
        self.shell.curtain = Some(Curtain::moving(now, 0.0, 1.0, length));
        // A frame or so past its end, for the black to be shown.
        let deadline = now + length + Duration::from_millis(100);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if let Err(error) = event_loop.dispatch(Some(left), self) {
                warn!("the session did not go dark: {error}");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_it_stays_black_and_lifted_it_goes() {
        let now = Instant::now();
        let held = Curtain::held(now);
        assert!(held.alpha(now + PATIENCE) >= 1.0);
        assert!(!held.gone(now + PATIENCE));

        let lifting = Curtain::moving(now, 1.0, 0.0, ARRIVAL);
        let halfway = lifting.alpha(now + ARRIVAL / 2);
        assert!(halfway > 0.4 && halfway < 0.6, "{halfway}");
        assert!(lifting.alpha(now + ARRIVAL) <= 0.0);
        assert!(lifting.gone(now + ARRIVAL));
    }

    #[test]
    fn going_under_it_ends_black_and_stays() {
        let now = Instant::now();
        let falling = Curtain::moving(now, 0.0, 1.0, DEPARTURE);
        assert!(falling.alpha(now) <= 0.0);
        assert!(falling.alpha(now + DEPARTURE * 2) >= 1.0);
        assert!(!falling.gone(now + DEPARTURE * 2));
    }
}
