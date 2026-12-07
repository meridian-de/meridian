//! ext-session-lock: a locker covers every output and takes every input
//! until it unlocks. One that dies holding the lock leaves the session
//! locked, showing that it was left so, until another takes over; one that
//! lets go before it holds the session gives it back.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use wayland_protocols::ext::session_lock::v1::server::{
    ext_session_lock_manager_v1::{self, ExtSessionLockManagerV1},
    ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, Weak, backend::ClientId,
    protocol::wl_surface::WlSurface,
};

use crate::{
    animation::{Animated, Spring},
    compositor::{add_pre_commit_hook, get_role, give_role, set_role_object, with_states},
    curtain::Curtain,
    dispatch::{Binds, Requests},
    geometry::{Logical, Point, Size},
    layers::has_buffer,
    outputs::Output,
    render::SurfaceHit,
    scene::{self, Id},
    seat::events::InputTime,
    security::unsandboxed,
    serial::Serial,
    shell::output_area,
    state::State,
    stream_session::StreamSession,
};

const VERSION: u32 = 1;
const COVER: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const ABANDONED: [f32; 4] = [115.0 / 255.0, 18.0 / 255.0, 23.0 / 255.0, 1.0];
/// How long the lock waits for its locker to draw before it fades in
/// anyway, over the cover.
const DRAW_WAIT: Duration = Duration::from_millis(300);

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ExtSessionLockManagerV1, _>(VERSION, Manager);
}

/// The session while it is locked.
#[derive(Debug)]
pub struct Locked {
    holder: ExtSessionLockV1,
    told: bool,
    over_abandoned: bool,
    monitors_only: bool,
    surfaces: Vec<Shown>,
    pub cover: Id,
    asked: Instant,
    shown: Option<Animated>,
    spring: Spring,
}

#[derive(Debug)]
struct Shown {
    output: Output,
    surface: WlSurface,
    object: ExtSessionLockSurfaceV1,
}

impl Locked {
    /// Whether it holds the monitors of a session a stream has, and not the
    /// session itself.
    pub fn monitors_only(&self) -> bool {
        self.monitors_only
    }

    /// Tells its client the session no longer needs it.
    pub fn give_up(&self) {
        if self.holder.is_alive() {
            self.holder.finished();
        }
    }

    /// The lock surfaces attached to outputs.
    pub fn surfaces(&self) -> impl Iterator<Item = &WlSurface> {
        self.surfaces.iter().map(|shown| &shown.surface)
    }

    /// Whether the client holding the lock is gone without unlocking.
    pub fn abandoned(&self) -> bool {
        !self.holder.is_alive()
    }

    pub fn cover_color(&self) -> [f32; 4] {
        if self.abandoned() { ABANDONED } else { COVER }
    }

    /// How much the lock covers the session at `now`, from 0 to 1.
    pub fn shown(&self, now: Instant) -> f32 {
        self.shown
            .map_or(0.0, |shown| shown.value(now).clamp(0.0, 1.0) as f32)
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

    /// The lock surface an output shows, once its client drew it. A lock
    /// abandoned shows none: only the cover tells it was left.
    pub fn surface_on(&self, output: &Output) -> Option<&WlSurface> {
        if self.abandoned() {
            return None;
        }
        self.surfaces
            .iter()
            .find(|shown| {
                shown.output == *output && shown.surface.is_alive() && has_buffer(&shown.surface)
            })
            .map(|shown| &shown.surface)
    }

    fn holds(&self, lock: &ExtSessionLockV1) -> bool {
        self.holder == *lock
    }
}

impl State {
    pub fn locked(&self) -> bool {
        self.shell
            .locked
            .as_ref()
            .is_some_and(|locked| !locked.monitors_only)
    }

    fn lock(&mut self, lock: ExtSessionLockV1) {
        if self
            .shell
            .locked
            .as_ref()
            .is_some_and(|locked| !locked.abandoned())
        {
            lock.finished();
            return;
        }
        let now = Instant::now();
        let animations = self.shell.desktop.animations;
        // Over a lock left behind, without animations, under a curtain
        // nobody sees the session through, or while another terminal is in
        // front, it covers the session at once: coming back shows only the
        // lock.
        let at_once = !animations.enabled
            || self.shell.locked.is_some()
            || self.shell.curtain.as_ref().is_some_and(Curtain::holding)
            || !self.backend.showing();
        let monitors_only = self
            .stream_session
            .as_ref()
            .is_some_and(StreamSession::awake);
        let at_once = at_once || monitors_only;
        self.shell.locked = Some(Locked {
            holder: lock,
            told: false,
            over_abandoned: self.shell.locked.is_some(),
            monitors_only,
            surfaces: Vec::new(),
            cover: Id::new(),
            asked: now,
            shown: at_once.then(|| Animated::at(1.0)),
            spring: animations.spring(Spring::SMOOTH),
        });
        if monitors_only {
            self.light_monitors();
            return;
        }
        self.pressed_button = None;
        self.give_input_back(None);
        self.close_overview(None);
        self.close_switcher(false);
        self.cancel_touches();
        let time = InputTime::now();
        self.release_menus(time);
        if self.seat.pointer.is_grabbed() {
            self.unset_pointer_grab(time);
        }
        self.unset_keyboard_grab();
        self.repoint(time);
        self.update_keyboard_focus();
        self.prioritize(None);
    }

    fn unlock(&mut self) {
        self.fade_unlock();
        let monitors_only = self
            .shell
            .locked
            .take()
            .is_some_and(|locked| locked.monitors_only);
        self.unlocked_with_stream(monitors_only);
        self.repoint(InputTime::now());
        self.update_keyboard_focus();
        self.prioritize(self.focused());
    }

    pub(crate) fn lock_on_monitors(&self) -> Option<WlSurface> {
        let locked = self.shell.locked.as_ref()?;
        self.shell
            .outputs
            .iter()
            .filter(|output| self.shell.stream_display.as_ref() != Some(*output))
            .find_map(|output| locked.surface_on(output).cloned())
    }

    pub(crate) fn lock_drawn(&mut self) {
        let now = Instant::now();
        let dark = !self.shell.outputs.iter().any(|output| self.lit(output));
        let Some(locked) = &mut self.shell.locked else {
            return;
        };
        locked.surfaces.retain(|shown| shown.surface.is_alive());
        let shows_session = |output: &Output| {
            locked.monitors_only && self.shell.stream_display.as_ref() == Some(output)
        };
        let drawn = self
            .shell
            .outputs
            .iter()
            .filter(|output| !shows_session(output))
            .all(|output| locked.surface_on(output).is_some());
        if locked.shown.is_none() && (drawn || now - locked.asked >= DRAW_WAIT) {
            locked.shown = Some(Animated::at(0.0).toward(1.0, locked.spring, now));
        }
        // Nobody sees it fade in on displays turned off: it covers them at
        // once, and sleep waiting on it goes ahead.
        if dark && locked.shown.is_some() && locked.coming(now) {
            locked.shown = Some(Animated::at(1.0));
        }
        if !locked.coming(now) && !locked.told && !locked.abandoned() {
            locked.told = true;
            locked.holder.locked();
        }
        self.update_keyboard_focus();
    }

    pub(crate) fn fit_lock(&self) {
        for shown in self.shell.locked.iter().flat_map(|locked| &locked.surfaces) {
            configure(&shown.object, output_area(&shown.output).size);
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
        let focused = self.seat.keyboard.current_focus().cloned();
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
        self.set_keyboard_focus(Some(surface));
    }

    pub(crate) fn lock_surface_committed(surface: &WlSurface) {
        let Some(object) = lock_surface_of(surface) else {
            return;
        };
        let Some(view) = scene::view(surface) else {
            return;
        };
        let acked = object
            .data::<Role>()
            .and_then(|role| role.configures.lock().expect("the configures").acked);
        if acked != Some(view.dst) {
            object.post_error(
                ext_session_lock_surface_v1::Error::DimensionsMismatch,
                format!(
                    "the surface is {}x{}, not the size acknowledged",
                    view.dst.w, view.dst.h
                ),
            );
        }
    }
}

fn configure(object: &ExtSessionLockSurfaceV1, size: Size<i32, Logical>) {
    let Some(role) = object.data::<Role>() else {
        return;
    };
    let mut configures = role.configures.lock().expect("the configures");
    let asked = configures
        .sent
        .last()
        .map(|&(_, size)| size)
        .or(configures.acked);
    if asked == Some(size) {
        return;
    }
    let serial = Serial::next();
    configures.sent.push((serial, size));
    object.configure(serial.into(), size.w.unsigned_abs(), size.h.unsigned_abs());
}

fn lock_surface_of(surface: &WlSurface) -> Option<ExtSessionLockSurfaceV1> {
    with_states(surface, |states| {
        states
            .data_map
            .get::<LockRole>()
            .and_then(|role| role.0.lock().expect("the lock role").upgrade().ok())
    })
    .filter(Resource::is_alive)
}

#[derive(Debug)]
struct LockRole(Mutex<Weak<ExtSessionLockSurfaceV1>>);

/// Refuses a commit made before the first configure was acknowledged, or
/// one that takes the buffer away.
fn check_commit(_state: &mut State, surface: &WlSurface) {
    let Some(object) = lock_surface_of(surface) else {
        return;
    };
    let acked = object.data::<Role>().is_some_and(|role| {
        role.configures
            .lock()
            .expect("the configures")
            .acked
            .is_some()
    });
    if !acked {
        object.post_error(
            ext_session_lock_surface_v1::Error::CommitBeforeFirstAck,
            "the surface was committed before its first configure was acknowledged",
        );
        return;
    }
    let removed = with_states(surface, |states| {
        crate::compositor::attaches(states) == Some(false)
    });
    if removed {
        object.post_error(
            ext_session_lock_surface_v1::Error::NullBuffer,
            "the surface was committed with a null buffer",
        );
    }
}

#[derive(Debug)]
struct Manager;

impl Binds<ExtSessionLockManagerV1> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtSessionLockManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

impl Requests<ExtSessionLockManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ExtSessionLockManagerV1,
        request: ext_session_lock_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_session_lock_manager_v1::Request::Lock { id } = request {
            let lock = data_init.init(id, Lock::default());
            state.lock(lock);
        }
    }
}

#[derive(Debug, Default)]
struct Lock {
    surfaces: Mutex<Vec<ExtSessionLockSurfaceV1>>,
}

impl Lock {
    fn refusal(
        &self,
        surface: &WlSurface,
        output: Option<&Output>,
    ) -> Option<(ext_session_lock_v1::Error, &'static str)> {
        let role = get_role(surface);
        if role.is_some_and(|role| role != crate::compositor::Role::Lock)
            || lock_surface_of(surface).is_some()
        {
            return Some((ext_session_lock_v1::Error::Role, "the surface has a role"));
        }
        let taken = output.is_some_and(|output| {
            self.surfaces
                .lock()
                .expect("the lock surfaces")
                .iter()
                .any(|held| {
                    held.is_alive()
                        && held
                            .data::<Role>()
                            .is_some_and(|role| role.output.as_ref() == Some(output))
                })
        });
        if taken {
            return Some((
                ext_session_lock_v1::Error::DuplicateOutput,
                "the output has a lock surface",
            ));
        }
        let attached = with_states(surface, |states| {
            crate::compositor::attaches(states) == Some(true)
        });
        if attached || has_buffer(surface) {
            return Some((
                ext_session_lock_v1::Error::AlreadyConstructed,
                "the surface has a buffer",
            ));
        }
        None
    }
}

impl Requests<ExtSessionLockV1> for Lock {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ExtSessionLockV1,
        request: ext_session_lock_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let held = state
            .shell
            .locked
            .as_ref()
            .filter(|locked| locked.holds(resource));
        match request {
            ext_session_lock_v1::Request::GetLockSurface {
                id,
                surface,
                output,
            } => {
                let output = Output::from_resource(&output);
                let object = data_init.init(
                    id,
                    Role {
                        output: output.clone(),
                        configures: Mutex::default(),
                    },
                );
                if let Some((error, message)) = self.refusal(&surface, output.as_ref()) {
                    resource.post_error(error, message);
                    return;
                }
                give_role(&surface, crate::compositor::Role::Lock)
                    .expect("a surface with no other role");
                set_role_object(&surface, &object);
                let first = with_states(&surface, |states| {
                    let first = states
                        .data_map
                        .insert_if_missing(|| LockRole(Mutex::new(object.downgrade())));
                    if !first {
                        let role = states.data_map.get::<LockRole>().expect("the lock role");
                        *role.0.lock().expect("the lock role") = object.downgrade();
                    }
                    first
                });
                if first {
                    add_pre_commit_hook(&surface, check_commit);
                }
                let mut surfaces = self.surfaces.lock().expect("the lock surfaces");
                surfaces.retain(Resource::is_alive);
                surfaces.push(object.clone());
                drop(surfaces);
                // Only the holder's surfaces are shown, each on an output
                // still there.
                let Some(output) = output else {
                    return;
                };
                let Some(locked) = state
                    .shell
                    .locked
                    .as_mut()
                    .filter(|locked| locked.holds(resource))
                else {
                    return;
                };
                configure(&object, output_area(&output).size);
                locked.surfaces.push(Shown {
                    output,
                    surface,
                    object,
                });
            }
            ext_session_lock_v1::Request::UnlockAndDestroy => {
                if held.is_some_and(|locked| locked.told) {
                    state.unlock();
                } else {
                    resource.post_error(
                        ext_session_lock_v1::Error::InvalidUnlock,
                        "the lock was never told it holds the session",
                    );
                }
            }
            ext_session_lock_v1::Request::Destroy => match held {
                Some(locked) if locked.told => resource.post_error(
                    ext_session_lock_v1::Error::InvalidDestroy,
                    "the lock holds the session: only unlocking lets go of it",
                ),
                // Given up before it held the session, the lock gives it
                // back as it was.
                Some(locked) if !locked.over_abandoned => state.unlock(),
                _ => {}
            },
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ExtSessionLockV1) {
        if state
            .shell
            .locked
            .as_ref()
            .is_some_and(|locked| locked.holds(resource))
        {
            // Left behind: the cover shows it.
            state.queue_frame();
            state.update_keyboard_focus();
        }
    }
}

#[derive(Debug)]
struct Role {
    output: Option<Output>,
    configures: Mutex<Configures>,
}

#[derive(Debug, Default)]
struct Configures {
    sent: Vec<(Serial, Size<i32, Logical>)>,
    acked: Option<Size<i32, Logical>>,
}

impl Requests<ExtSessionLockSurfaceV1> for Role {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &ExtSessionLockSurfaceV1,
        request: ext_session_lock_surface_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let ext_session_lock_surface_v1::Request::AckConfigure { serial } = request else {
            return;
        };
        let serial = Serial::from(serial);
        let mut configures = self.configures.lock().expect("the configures");
        // Acknowledging one consumes it and every older one.
        let Some(at) = configures.sent.iter().position(|&(sent, _)| sent == serial) else {
            resource.post_error(
                ext_session_lock_surface_v1::Error::InvalidSerial,
                format!(
                    "no configure awaits acknowledging with serial {}",
                    u32::from(serial)
                ),
            );
            return;
        };
        configures.acked = Some(configures.sent[at].1);
        configures.sent.drain(..=at);
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ExtSessionLockSurfaceV1) {
        let Some(locked) = &mut state.shell.locked else {
            return;
        };
        let before = locked.surfaces.len();
        locked.surfaces.retain(|shown| shown.object != *resource);
        if locked.surfaces.len() != before {
            // The output falls back to the cover.
            state.queue_frame();
            state.update_keyboard_focus();
        }
    }
}
