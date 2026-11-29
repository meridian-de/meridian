//! The apps taken open or shut by the fingers, up from the overview. They
//! slide out of their place with them, only as far as their place shows,
//! down past the bottom edge; let go, they finish the way they went or go
//! back. Meridian poses the layer for as long, and the shell shows it at
//! once, unfaded. As the apps come, what the overview shows rises a little
//! and fades out under it.

use std::time::Instant;

use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use crate::{
    animation::{Animated, Spring},
    gestures::Tracker,
    layers::{Layer, layer_geometry, map_of, stacked},
    outputs::Output,
    serial::Serial,
    shell::output_area,
    state::{Shell, State},
    touch_gestures::TouchGesture,
};

const RISE: f64 = 48.0;
/// How far the fingers take a layer all the way open or shut, in logical
/// pixels.
pub const TRAVEL: f64 = 300.0;
const OPAQUE_AT: f64 = 0.25;
const OPENS: f64 = 0.5;
const APPS: &str = "apps";
const ACTION: &str = "apps-pull";

/// How far the apps are in, from 0 shut to 1 open: held by the fingers, or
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

    /// How far up what is under the apps goes at `now`: none with reduced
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
    Coming,
    Settling(bool),
    Leaving,
}

#[derive(Debug)]
pub struct LayerPull {
    pub output: Output,
    under: bool,
    pull: Pull,
    tracker: Tracker,
    phase: Phase,
    from: f64,
    seen: bool,
}

impl LayerPull {
    pub fn animating(&self, now: Instant) -> bool {
        matches!(self.phase, Phase::Settling(_)) && !self.pull.shown.done(now)
    }

    /// Whether the fingers have it or it is on its way, rather than only
    /// kept out of sight once gone back.
    pub fn under_way(&self) -> bool {
        self.phase != Phase::Leaving
    }
}

impl Shell {
    /// Where the layer `namespace` on `output` is drawn while the fingers
    /// have the apps or they settle from them, their own layers with them:
    /// its opacity, and how many of its own heights it is slid down out of
    /// its place, where nothing of it shows, fading in as it starts to
    /// come. With reduced motion it stays and only fades.
    pub fn layer_pose(&self, output: &Output, namespace: &str, now: Instant) -> Option<(f32, f64)> {
        let pull = (self.layer_pull.as_ref())
            .filter(|pull| pull.output == *output && namespace.starts_with(APPS))?;
        if pull.phase == Phase::Leaving {
            return Some((0.0, 0.0));
        }
        let shown = pull.pull.value(now);
        Some(if pull.pull.reduced {
            (shown as f32, 0.0)
        } else {
            ((shown / OPAQUE_AT).min(1.0) as f32, 1.0 - shown)
        })
    }
}

fn apps_layer(output: &Output) -> Option<crate::layers::LayerSurface> {
    stacked(&map_of(output), Layer::Overlay)
        .into_iter()
        .find(|layer| layer.namespace() == APPS)
}

fn shows(output: &Output) -> bool {
    apps_layer(output).is_some_and(|layer| {
        crate::compositor::with_states(
            layer.wl_surface(),
            |states| match crate::canvas::with_canvas(states, |_| ()) {
                Some(()) => crate::canvas::shown_size(states).is_some(),
                None => crate::scene::view_of(states).is_some(),
            },
        )
    })
}

impl State {
    pub(crate) fn apps_open(&self) -> Option<Output> {
        let layer = self.exclusive_layer()?;
        if layer.namespace() != APPS {
            return None;
        }
        self.shell
            .outputs
            .iter()
            .find(|output| apps_layer(output).as_ref() == Some(&layer))
            .cloned()
    }

    pub(crate) fn nothing_open_on(&self, output: &Output) -> bool {
        let name = output.name();
        let Some(row) = self.shell.workspaces.row(&name) else {
            return false;
        };
        !row.ids().iter().any(|&id| row.is_stream(id))
            && !self.shell.windows.iter().any(|window| {
                !window.aside
                    && self.shell.shows(window)
                    && self.shell.workspaces.output_of(window.workspace) == Some(&name)
            })
    }

    pub(crate) fn apps_pull_begin(&mut self, output: Output) {
        let open = self.apps_open().as_ref() == Some(&output);
        let under = open && !self.nothing_open_on(&output);
        self.layer_pull_begin(output, under, open);
        if under {
            self.open_overview_held();
            self.overview_hold(1.0);
        }
        self.apps_pull_follows();
    }

    pub(crate) fn pull_shut_asked(&mut self, surface: &WlSurface, serial: Serial) {
        let Some(press) = self.seat.touch.held_press(serial) else {
            return;
        };
        let slot = press.slot;
        if !press.focus.0.id().same_client_as(&surface.id())
            || self
                .shell
                .layer_pull
                .as_ref()
                .is_some_and(LayerPull::under_way)
        {
            return;
        }
        let Some(&start) = self.finger_places.get(&slot) else {
            return;
        };
        let found =
            self.shell.outputs.iter().find(|output| {
                apps_layer(output).is_some_and(|layer| layer.wl_surface() == surface)
            });
        let Some(output) = found.cloned() else {
            return;
        };
        self.take_finger_from_client(slot);
        self.touches.remove(&slot);
        self.apps_pull_begin(output);
        self.touch_gesture = Some(TouchGesture::Pulling {
            finger: slot,
            start,
        });
    }

    fn layer_pull_begin(&mut self, output: Output, under: bool, open: bool) {
        let reduced = self.shell.desktop.animations.reduced;
        let at = if open { 1.0 } else { 0.0 };
        self.shell_actions.activate_with(
            ACTION,
            Some(meridian_loop::bus::owned(format!("open {}", output.name()))),
        );
        self.shell.layer_pull = Some(LayerPull {
            output,
            under,
            pull: Pull {
                shown: Animated::at(at),
                held: Some(at),
                reduced,
            },
            tracker: Tracker::default(),
            phase: Phase::Held,
            from: at,
            seen: false,
        });
    }

    pub(crate) fn layer_pull_hold(&mut self, by: f64, seen: Instant) {
        let Some(pull) = self
            .shell
            .layer_pull
            .as_mut()
            .filter(|pull| pull.phase == Phase::Held)
        else {
            return;
        };
        let before = pull.pull.held.unwrap_or(pull.from);
        let shown = (pull.from + by).clamp(0.0, 1.0);
        pull.pull.held = Some(shown);
        pull.tracker.seen(shown, seen);
        self.apps_pull_follows();
        if before < OPENS && shown >= OPENS {
            self.feel(crate::haptics::Feel::Edge);
        }
    }

    pub(crate) fn layer_pull_follow(&mut self, down: f64, seen: Instant) {
        let Some(pull) = self.shell.layer_pull.as_ref() else {
            return;
        };
        // Made but not drawn yet, the layer has no height to go by.
        let height = apps_layer(&pull.output)
            .and_then(|layer| layer_geometry(&layer))
            .filter(|place| place.size.h > 0)
            .map_or_else(|| output_area(&pull.output).size.h, |place| place.size.h);
        let by = -down / f64::from(height.max(1));
        self.layer_pull_hold(by, seen);
    }

    pub(crate) fn layer_pull_let_go(&mut self, cancelled: bool, seen: Instant) {
        let now = Instant::now();
        let speed = self.shell.desktop.animations.pace();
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
            pull.tracker.speed(seen)
        };
        let open = if cancelled {
            pull.from > OPENS
        } else {
            at + velocity * crate::gestures::COAST.as_secs_f64() > OPENS
        };
        let to = if open { 1.0 } else { 0.0 };
        pull.pull.held = None;
        // Not shown yet, it would settle unseen and then show at once.
        if open && !shows(&pull.output) {
            pull.pull.shown = Animated::at(at);
            pull.phase = Phase::Coming;
        } else {
            pull.pull.shown =
                Animated::let_go(at, velocity, to, Spring::SMOOTH.at_speed(speed), now);
            pull.phase = Phase::Settling(open);
        }
        self.apps_pull_follows();
    }

    pub(crate) fn settle_layer_pull(&mut self, now: Instant) {
        if let Some(pull) = self.shell.layer_pull.as_mut() {
            pull.seen |= shows(&pull.output);
        }
        let Some(pull) = &self.shell.layer_pull else {
            return;
        };
        let under = pull.under;
        match pull.phase {
            Phase::Settling(open) if pull.pull.shown.done(now) => {
                if open {
                    self.shell.layer_pull = None;
                    self.shell_actions
                        .activate_with(ACTION, Some(meridian_loop::bus::owned("kept")));
                    self.close_overview(None);
                } else {
                    if let Some(pull) = self.shell.layer_pull.as_mut() {
                        pull.phase = Phase::Leaving;
                    }
                    self.shell_actions
                        .activate_with(ACTION, Some(meridian_loop::bus::owned("shut")));
                    if under {
                        self.overview_let_go(true, 0.0);
                    }
                }
            }
            Phase::Coming if shows(&pull.output) => {
                let spring = Spring::SMOOTH.at_speed(self.shell.desktop.animations.pace());
                if let Some(pull) = self.shell.layer_pull.as_mut() {
                    pull.pull.shown = pull.pull.shown.toward(1.0, spring, now);
                    pull.phase = Phase::Settling(true);
                }
            }
            Phase::Leaving if pull.seen && !shows(&pull.output) => {
                self.shell.layer_pull = None;
            }
            _ => {}
        }
        if let Some(pull) = self.shell.layer_pull.as_ref() {
            let shown = shows(&pull.output);
            self.backend.log_event(
                "pull",
                format_args!(
                    "layer={APPS} phase={:?} in={:.3} shows={shown}",
                    pull.phase,
                    pull.pull.value(now)
                ),
            );
        }
        self.apps_pull_follows();
    }

    fn apps_pull_follows(&mut self) {
        let pull = self.shell.layer_pull.as_ref().map(|pull| pull.pull);
        if let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        {
            overview.apps = pull;
        }
    }
}
