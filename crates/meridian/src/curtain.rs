//! Black over every output, the pointer too, that the session comes out
//! from under as it starts and as its terminal comes back to the front, and
//! goes under as it ends: from one session to the next, the displays go
//! through black instead of cutting directly from one to the other. And black over one
//! output at once, but for the pointer, as a window there goes fullscreen
//! or comes back, which it does in the dark, where it is, the black then
//! fading.

use std::time::{Duration, Instant};

use smithay::{
    backend::renderer::{element::Id, utils::with_renderer_surface_state},
    desktop::layer_map_for_output,
    output::Output,
    reexports::{
        calloop::EventLoop, wayland_protocols::xdg::shell::server::xdg_toplevel::State as XdgState,
    },
    utils::{Logical, Point, Size},
};
use tracing::warn;

use crate::{
    animation::{Animated, Spring},
    state::State,
    window::WindowId,
};

/// How long a session starting waits for its desktop to draw before it
/// comes out anyway.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long a dip waits for its window to draw its new shape before it
/// lifts anyway.
const DIP_PATIENCE: Duration = Duration::from_millis(1500);
/// How long a window keeps its new size before the dip lifts: browsers lay
/// their page out again in the frames after they take it.
const DIP_SETTLE: Duration = Duration::from_millis(200);
/// How long a dip stays black at least, so that it reads as one for a
/// window quick to take its new shape too.
const DIP_HOLD: Duration = Duration::from_millis(350);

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

/// Black over one output while a window there goes fullscreen or back.
#[derive(Debug)]
pub struct Dip {
    pub id: Id,
    pub output: Output,
    window: WindowId,
    fullscreen: bool,
    black: Animated,
    lifting: bool,
    started: Instant,
    settled: Option<(Size<i32, Logical>, Instant)>,
}

impl Dip {
    /// How much black there is at `now`, from 0 to 1.
    pub fn alpha(&self, now: Instant) -> f32 {
        self.black.value(now).clamp(0.0, 1.0) as f32
    }

    /// Whether it is lifted all the way.
    pub fn gone(&self, now: Instant) -> bool {
        self.lifting && self.black.done(now)
    }
}

impl State {
    pub(crate) fn dip(&mut self, id: WindowId, fullscreen: bool, at: Point<f64, Logical>) -> bool {
        let animations = self.shell.desktop.animations;
        let Some(output) = self.output_at(at).filter(|_| animations.enabled) else {
            return false;
        };
        let now = Instant::now();
        self.shell.dip = Some(Dip {
            id: Id::new(),
            output,
            window: id,
            fullscreen,
            black: Animated::at(1.0),
            lifting: false,
            started: now,
            settled: None,
        });
        true
    }

    pub(crate) fn lift_dip(&mut self, now: Instant) {
        let spring = self.shell.desktop.animations.spring(Spring::SLOW);
        let Some(dip) = self.shell.dip.as_ref().filter(|dip| !dip.lifting) else {
            return;
        };
        let taken = self.shell.window(dip.window).map(|window| {
            let toplevel = window.toplevel();
            let state = toplevel.with_committed_state(|state| {
                state.is_some_and(|state| {
                    state.states.contains(XdgState::Fullscreen) == dip.fullscreen
                })
            });
            let size = window.surface.geometry().size;
            let asked = toplevel.with_pending_state(|state| state.size);
            (state && asked.is_none_or(|asked| asked == size)).then_some(size)
        });
        let Some(dip) = self.shell.dip.as_mut() else {
            return;
        };
        let settled = match taken {
            None => true,
            Some(None) => {
                dip.settled = None;
                false
            }
            Some(Some(size)) => {
                let since = match dip.settled {
                    Some((settled, since)) if settled == size => since,
                    _ => now,
                };
                dip.settled = Some((size, since));
                now.saturating_duration_since(since) >= DIP_SETTLE
            }
        };
        let since = now.saturating_duration_since(dip.started);
        let held = since >= DIP_HOLD.div_f64(self.shell.desktop.animations.speed.max(0.01));
        let waited = since >= DIP_PATIENCE;
        if dip.black.done(now) && settled && held || waited {
            dip.black = dip.black.toward(0.0, spring, now);
            dip.lifting = true;
        }
    }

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
            let spring = Spring::SLOW.at_speed(self.shell.desktop.animations.speed);
            self.shell.curtain = Some(Curtain::moving(now, 1.0, 0.0, spring));
        }
    }

    pub(crate) fn curtain_returning(&mut self) {
        let animations = self.shell.desktop.animations;
        if !animations.enabled || self.shell.curtain.as_ref().is_some_and(Curtain::holding) {
            return;
        }
        let spring = Spring::SMOOTH.at_speed(animations.speed);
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
        let curtain = Curtain::moving(now, 0.0, 1.0, Spring::SMOOTH.at_speed(animations.speed));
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
