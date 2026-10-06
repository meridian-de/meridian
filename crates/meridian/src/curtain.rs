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

use crate::{
    animation::{Animated, Spring},
    state::State,
};

/// How long a session starting waits for its desktop to draw before it
/// comes out anyway.
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub struct Curtain {
    pub id: Id,
    black: Animated,
    held: bool,
    drawn: Instant,
}

impl Curtain {
    fn held(now: Instant) -> Self {
        Self {
            id: Id::new(),
            black: Animated::at(1.0),
            held: true,
            drawn: now,
        }
    }

    fn moving(now: Instant, from: f64, to: f64, spring: Spring) -> Self {
        Self {
            id: Id::new(),
            black: Animated::at(from).toward(to, spring, now),
            held: false,
            drawn: now,
        }
    }

    /// How much black there is at `now`, from 0 to 1.
    pub fn alpha(&self, now: Instant) -> f32 {
        self.black.value(now).clamp(0.0, 1.0) as f32
    }

    /// Whether it is held black, not yet lifting.
    pub fn holding(&self) -> bool {
        self.held
    }

    /// Whether it is lifted all the way.
    pub fn gone(&self, now: Instant) -> bool {
        !self.held && self.black.target() <= 0.0 && self.black.done(now)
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
        if !curtain.held {
            return;
        }
        // Started away from the front, it waits from when it is shown.
        if !self.backend.showing() {
            curtain.drawn = now;
            return;
        }
        let wallpaper = self.shell.picture_uri.is_none() || self.shell.picture.is_some();
        // The desktop's icons are no sign of the shell: shown before its panels, they
        // would be seen moving out of their way.
        let desktop = self.shell.outputs.iter().any(|output| {
            layer_map_for_output(output).layers().any(|layer| {
                layer.namespace() != crate::desktop_icons::NAMESPACE
                    && with_renderer_surface_state(layer.wl_surface(), |state| {
                        state.buffer().is_some()
                    })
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
            let spring = self.shell.desktop.animations.spring(Spring::SLOW);
            self.shell.curtain = Some(Curtain::moving(now, 1.0, 0.0, spring));
            if self.sounds {
                drop(crate::sounds::play(&self.environment, "desktop-login"));
            }
        }
    }

    pub(crate) fn curtain_returning(&mut self) {
        let animations = self.shell.desktop.animations;
        if !animations.enabled || self.shell.curtain.as_ref().is_some_and(Curtain::holding) {
            return;
        }
        let spring = animations.spring(Spring::SMOOTH);
        self.shell.curtain = Some(Curtain::moving(Instant::now(), 1.0, 0.0, spring));
    }

    /// Takes the session under the curtain as it ends, waiting a while at
    /// most for it to be drawn black.
    pub fn go_under_curtain(&mut self, event_loop: &mut EventLoop<'static, State>) {
        let animations = self.shell.desktop.animations;
        if !animations.enabled {
            return;
        }
        let now = Instant::now();
        let curtain = Curtain::moving(now, 0.0, 1.0, animations.spring(Spring::SMOOTH));
        // A frame or so past its end, for the black to be shown.
        let deadline = curtain.black.ends() + Duration::from_millis(100);
        self.shell.curtain = Some(curtain);
        self.queue_frame();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if let Err(error) = self.turn(event_loop, Some(left)) {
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

        let lifting = Curtain::moving(now, 1.0, 0.0, Spring::SLOW);
        let lifted = lifting.alpha(now + Duration::from_millis(160));
        assert!(lifted > 0.3 && lifted < 0.7, "{lifted}");
        assert!(!lifting.gone(now + Duration::from_millis(160)));
        assert!(lifting.alpha(now + PATIENCE) <= 0.0);
        assert!(lifting.gone(now + PATIENCE));
    }

    #[test]
    fn going_under_it_ends_black_and_stays() {
        let now = Instant::now();
        let falling = Curtain::moving(now, 0.0, 1.0, Spring::SMOOTH);
        assert!(falling.alpha(now) <= 0.0);
        assert!(falling.alpha(falling.black.ends()) >= 1.0);
        assert!(!falling.gone(falling.black.ends()));
    }
}
