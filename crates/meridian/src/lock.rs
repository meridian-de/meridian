//! ext-session-lock: a locker covers every output and takes every input
//! until it unlocks. One that dies holding the lock leaves the session
//! locked, showing that it was left so, until another takes over.

use std::time::{Duration, Instant};

use smithay::{
    backend::{input::InputTime, renderer::element::Id},
    output::Output,
    reexports::{
        wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1,
        wayland_server::{
            Resource,
            protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::session_lock::{
        LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
    },
};

use crate::{
    animation::ease_out, curtain::Curtain, layers::has_buffer, render::SurfaceHit,
    shell::output_area, state::State,
};

const COVER: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const ABANDONED: [f32; 4] = [115.0 / 255.0, 18.0 / 255.0, 23.0 / 255.0, 1.0];
const FADE: Duration = Duration::from_millis(300);
/// How long the lock waits for its locker to draw before it fades in
/// anyway, over the cover.
const DRAW_WAIT: Duration = Duration::from_millis(300);

/// The session while it is locked.
#[derive(Debug)]
pub struct Locked {
    holder: ExtSessionLockV1,
    confirmation: Option<SessionLocker>,
    surfaces: Vec<(Output, LockSurface)>,
    pub cover: Id,
    asked: Instant,
    shown_since: Option<Instant>,
    fade: Duration,
}

impl Locked {
    /// Whether the client holding the lock is gone without unlocking.
    pub fn abandoned(&self) -> bool {
        !self.holder.is_alive()
    }

    pub fn cover_color(&self) -> [f32; 4] {
        if self.abandoned() { ABANDONED } else { COVER }
    }

    /// How much the lock covers the session at `now`, from 0 to 1.
    pub fn shown(&self, now: Instant) -> f32 {
        let Some(since) = self.shown_since else {
            return 0.0;
        };
        let along = now.saturating_duration_since(since).as_secs_f64()
            / self.fade.as_secs_f64().max(f64::EPSILON);
        ease_out(along.min(1.0)) as f32
    }

    /// Whether it has yet to cover the session whole.
    pub fn coming(&self, now: Instant) -> bool {
        self.shown(now) < 1.0
    }

    /// Whether its own surfaces are drawn over every one of `outputs`, with
    /// nothing of the session showing through.
    pub fn covers(&self, outputs: &[Output], now: Instant) -> bool {
        !self.coming(now)
            && outputs
                .iter()
                .all(|output| self.surface_on(output).is_some())
    }

    /// The lock surface an output shows, once its client drew it.
    pub fn surface_on(&self, output: &Output) -> Option<&WlSurface> {
        self.surfaces
            .iter()
            .map(|(on, surface)| (on, surface.wl_surface()))
            .find(|&(on, surface)| on == output && surface.is_alive() && has_buffer(surface))
            .map(|(_, surface)| surface)
    }
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // Only a locker that died holding the lock is taken over from; the
        // confirmation dropped refuses the lock.
        if self
            .shell
            .locked
            .as_ref()
            .is_some_and(|locked| !locked.abandoned())
        {
            return;
        }
        let now = Instant::now();
        let animations = self.shell.desktop.animations;
        // Over a lock left behind, without animations, or under a curtain
        // nobody sees the session through, it covers the session at once.
        let at_once = !animations.enabled
            || self.shell.locked.is_some()
            || self.shell.curtain.as_ref().is_some_and(Curtain::holding);
        self.shell.locked = Some(Locked {
            holder: confirmation.ext_session_lock().clone(),
            confirmation: Some(confirmation),
            surfaces: Vec::new(),
            cover: Id::new(),
            asked: now,
            shown_since: at_once.then_some(now),
            fade: if at_once {
                Duration::ZERO
            } else {
                FADE.div_f64(animations.speed.max(0.01))
            },
        });
        self.pressed_button = None;
        self.close_overview(None);
        self.cancel_touches();
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        let time = InputTime::now();
        if pointer.is_grabbed() {
            pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
        }
        self.repoint(time);
        self.update_keyboard_focus();
    }

    fn unlock(&mut self) {
        self.fade_unlock();
        self.shell.locked = None;
        self.repoint(InputTime::now());
        self.update_keyboard_focus();
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(locked) = &mut self.shell.locked else {
            return;
        };
        if locked.holder != *surface.ext_session_lock() {
            return;
        }
        let Some(output) = Output::from_resource(&output) else {
            return;
        };
        fit(&output, &surface);
        locked.surfaces.push((output, surface));
    }
}

fn fit(output: &Output, surface: &LockSurface) {
    let size = output_area(output).size;
    surface.with_pending_state(|state| {
        state.size = Some((size.w.unsigned_abs(), size.h.unsigned_abs()).into());
    });
}

impl State {
    pub fn locked(&self) -> bool {
        self.shell.locked.is_some()
    }

    pub(crate) fn lock_drawn(&mut self) {
        let now = Instant::now();
        let Some(locked) = &mut self.shell.locked else {
            return;
        };
        locked.surfaces.retain(|(_, surface)| surface.alive());
        let drawn = self
            .shell
            .outputs
            .iter()
            .all(|output| locked.surface_on(output).is_some());
        if locked.shown_since.is_none() && (drawn || now - locked.asked >= DRAW_WAIT) {
            locked.shown_since = Some(now);
        }
        if !locked.coming(now)
            && let Some(confirmation) = locked.confirmation.take()
        {
            confirmation.lock();
        }
        self.update_keyboard_focus();
    }

    pub(crate) fn fit_lock(&self) {
        for (output, surface) in self.shell.locked.iter().flat_map(|locked| &locked.surfaces) {
            fit(output, surface);
            surface.send_configure();
        }
    }

    pub(crate) fn lock_focus(&self) -> Option<WlSurface> {
        let locked = self.shell.locked.as_ref()?;
        let shown: Vec<&WlSurface> = self
            .shell
            .outputs
            .iter()
            .filter_map(|output| locked.surface_on(output))
            .collect();
        let focused = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        focused
            .filter(|surface| shown.contains(&surface))
            .or_else(|| {
                self.output_at(self.shell.pointer)
                    .and_then(|output| locked.surface_on(&output).cloned())
            })
            .or_else(|| shown.first().copied().cloned())
    }

    pub(crate) fn lock_surface_under(&self, point: Point<f64, Logical>) -> Option<SurfaceHit> {
        let locked = self.shell.locked.as_ref()?;
        let output = self.output_at(point)?;
        let surface = locked.surface_on(&output)?;
        Some((surface.clone(), output_area(&output).loc.to_f64()))
    }

    pub(crate) fn press_lock(&mut self, point: Point<f64, Logical>) {
        let Some((surface, _)) = self.lock_surface_under(point) else {
            return;
        };
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        if keyboard.current_focus().as_ref() != Some(&surface) {
            keyboard.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
        }
    }
}
