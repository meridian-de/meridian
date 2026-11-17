//! A layer of the shell taken open or shut by the fingers: the app grid, up
//! from the overview, the Control Center over a Mobile display, down from
//! its top edge or from home, or Search there, up from home. It slides out
//! of its place with them, only as far as its place shows, the grid and
//! Search down past the bottom edge and the Control Center up under the
//! bar; let go, it finishes the way it went or goes back. On a Mobile display the shell has it slid in and out the same way
//! when it is opened or closed otherwise. Meridian poses the layer for as
//! long, and the shell shows it at once, unfaded. As the grid comes, what
//! the overview shows rises a little and fades out under it.

use std::time::Instant;

use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use crate::{
    animation::{Animated, Spring},
    control::{Response, Slid},
    gestures::Tracker,
    layers::{Layer, layer_geometry, map_of, stacked},
    outputs::Output,
    scene::Id,
    serial::Serial,
    shell::output_area,
    state::{Shell, State},
    touch_gestures::TouchGesture,
};

const RISE: f64 = 48.0;
const HOME: &str = "home";
/// How far the fingers take a layer all the way open or shut, in logical
/// pixels.
pub const TRAVEL: f64 = 300.0;
const OPAQUE_AT: f64 = 0.25;
const OPENS: f64 = 0.5;
const SCRIM: f64 = 0.3;
/// How far a finger taking a layer open from home goes before the layer's
/// edge, coming after it faster, is under it, in logical pixels.
const CATCH_UP: f64 = 100.0;

/// Which layer the fingers have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pulled {
    /// The app grid; `under`, the overview was opened under it as it went
    /// shut, to go back to.
    Grid {
        under: bool,
    },
    Center,
    Search,
}

impl Pulled {
    /// The namespace of its layer, and the layer of the shell it is on.
    pub fn namespace(self) -> &'static str {
        match self {
            Self::Grid { .. } => "app-grid",
            Self::Center => "control-center",
            Self::Search => "search",
        }
    }

    fn layer(self) -> Layer {
        match self {
            Self::Grid { .. } | Self::Search => Layer::Overlay,
            Self::Center => Layer::Top,
        }
    }

    fn action(self) -> &'static str {
        match self {
            Self::Grid { .. } => "app-grid-pull",
            Self::Center => "control-center-pull",
            Self::Search => "search-pull",
        }
    }

    fn away(self) -> f64 {
        match self {
            Self::Grid { .. } | Self::Search => 1.0,
            Self::Center => -1.0,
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
    Coming,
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
    gap: f64,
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

    fn opens(&self) -> f64 {
        if self.from >= OPENS {
            return OPENS;
        }
        let Some(layer) = pulled_layer(&self.output, self.pulled) else {
            return OPENS;
        };
        let extent = crate::compositor::with_states(layer.wl_surface(), |states| {
            crate::canvas::with_canvas(states, |canvas| canvas.pull_extent).flatten()
        });
        let height = layer_geometry(&layer)
            .map(|place| place.size.h)
            .filter(|&height| height > 0);
        match extent.zip(height) {
            Some((extent, height)) => OPENS * (f64::from(extent) / f64::from(height)).min(1.0),
            None => OPENS,
        }
    }
}

impl Shell {
    /// Where the layer `namespace` on `output` is drawn while the fingers
    /// have it or it settles from them, its own layers (the grid's folder)
    /// with it: its opacity, and how many of its own heights it is slid
    /// down out of its place, where nothing of it shows, fading in as it
    /// starts to come. With reduced motion it stays and only fades.
    pub fn layer_pose(&self, output: &Output, namespace: &str, now: Instant) -> Option<(f32, f64)> {
        let pull = self.layer_pull.as_ref().filter(|pull| {
            pull.output == *output && namespace.starts_with(pull.pulled.namespace())
        })?;
        if pull.phase == Phase::Leaving {
            return Some((0.0, 0.0));
        }
        let shown = pull.pull.value(now);
        Some(if pull.pull.reduced {
            (shown as f32, 0.0)
        } else {
            (
                (shown / OPAQUE_AT).min(1.0) as f32,
                pull.pulled.away() * (1.0 - shown),
            )
        })
    }

    /// What darkens what is under the layer `namespace` on `output` at
    /// `now`, while the Control Center or Search slid in there is over it:
    /// with it on its way, and at [`SCRIM`] once it is all the way in, for
    /// as long as it stays open.
    pub fn layer_scrim(&self, output: &Output, namespace: &str, now: Instant) -> Option<(Id, f32)> {
        let pulled = [Pulled::Center, Pulled::Search]
            .into_iter()
            .find(|pulled| pulled.namespace() == namespace)?;
        let shown = match &self.layer_pull {
            Some(pull) if pull.output == *output && pull.pulled == pulled => {
                (pull.phase != Phase::Leaving).then(|| pull.pull.value(now))?
            }
            // Let go of before each frame once it shows nothing.
            _ if self.layer_rested.as_ref() == Some(&(output.clone(), pulled)) => 1.0,
            _ => return None,
        };
        Some((self.layer_scrim, (SCRIM * shown) as f32))
    }

    /// How far in the Control Center is once its sheet is opaque.
    pub fn center_opaque(&self) -> f64 {
        if self.desktop.animations.reduced {
            1.0
        } else {
            OPAQUE_AT
        }
    }
}

impl Shell {
    /// How far the Control Center is in over the whole of `output` at
    /// `now`: as far as the fingers or its slide have it, all the way once
    /// it is open and at rest, else not at all.
    pub fn center_shown(&self, output: &Output, now: Instant) -> f64 {
        match &self.layer_pull {
            Some(pull) if pull.pulled == Pulled::Center && pull.output == *output => {
                if pull.phase == Phase::Leaving {
                    0.0
                } else {
                    pull.pull.value(now)
                }
            }
            _ if shows(output, Pulled::Center) => 1.0,
            _ => 0.0,
        }
    }

    /// How far the Control Center's sheet on `output` is slid out of its
    /// place at `now`, as a share of its height: not at all at rest, or
    /// where it fades in place.
    pub fn center_slid(&self, output: &Output, now: Instant) -> f64 {
        self.layer_pose(output, Pulled::Center.namespace(), now)
            .map_or(0.0, |(_, slid)| slid.abs())
    }
}

fn caught_up(gone: f64, gap: f64) -> f64 {
    if gone >= CATCH_UP {
        gone + gap
    } else {
        gone * (CATCH_UP + gap) / CATCH_UP
    }
}

fn pulled_layer(output: &Output, pulled: Pulled) -> Option<crate::layers::LayerSurface> {
    stacked(&map_of(output), pulled.layer())
        .into_iter()
        .find(|layer| layer.namespace() == pulled.namespace())
}

fn shows(output: &Output, pulled: Pulled) -> bool {
    pulled_layer(output, pulled).is_some_and(|layer| {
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

    pub(crate) fn search_over_mobile(&self) -> bool {
        self.open_on(Pulled::Search)
            .is_some_and(|output| self.mobile_output() == Some(output))
    }

    pub(crate) fn slide_search_shut(&mut self) {
        if self.search_over_mobile() {
            self.layer_slide(Slid::Search, false, None);
        }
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

    pub(crate) fn layer_slide(
        &mut self,
        layer: Slid,
        open: bool,
        output: Option<&str>,
    ) -> Response {
        let pulled = match layer {
            Slid::Center => Pulled::Center,
            Slid::Search => Pulled::Search,
        };
        if self
            .shell
            .layer_pull
            .as_ref()
            .is_some_and(|pull| pull.phase == Phase::Held)
        {
            return Response::error("the fingers have a layer");
        }
        let output = if open {
            match output {
                Some(name) => self.output_named(name),
                None => self.mobile_output(),
            }
        } else {
            self.open_on(pulled)
        };
        let Some(output) = output else {
            return Response::error(format!("{} has nowhere to slide", pulled.namespace()));
        };
        let spring = Spring::SMOOTH.at_speed(self.pace_on(&output));
        self.layer_pull_begin(output, pulled, !open);
        if let Some(pull) = self.shell.layer_pull.as_mut() {
            pull.pull.held = None;
            if open {
                pull.phase = Phase::Coming;
            } else {
                pull.pull.shown = pull.pull.shown.toward(0.0, spring, Instant::now());
                pull.phase = Phase::Settling(false);
            }
        }
        Response::Done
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
        let found = self.shell.outputs.iter().find_map(|output| {
            [
                Pulled::Grid { under: false },
                Pulled::Center,
                Pulled::Search,
            ]
            .into_iter()
            .find(|&pulled| {
                pulled_layer(output, pulled).is_some_and(|layer| layer.wl_surface() == surface)
            })
            .map(|pulled| (output.clone(), pulled))
        });
        let Some((output, pulled)) = found else {
            return;
        };
        self.take_finger_from_client(slot);
        self.touches.remove(&slot);
        match pulled {
            Pulled::Grid { .. } => self.grid_pull_begin(output),
            Pulled::Center | Pulled::Search => {
                let open = self.open_on(pulled).as_ref() == Some(&output);
                self.layer_pull_begin(output, pulled, open);
            }
        }
        self.touch_gesture = Some(TouchGesture::Pulling {
            finger: slot,
            start,
        });
    }

    pub(crate) fn pull_open_asked(&mut self, surface: &WlSurface, serial: Serial, pulled: Pulled) {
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
            || self.open_on(pulled).is_some()
        {
            return;
        }
        let Some(&start) = self.finger_places.get(&slot) else {
            return;
        };
        let Some(output) = self.mobile_output().filter(|output| {
            stacked(&map_of(output), Layer::Bottom)
                .iter()
                .any(|layer| layer.namespace() == HOME && layer.wl_surface() == surface)
        }) else {
            return;
        };
        self.take_finger_from_client(slot);
        self.touches.remove(&slot);
        let area = output_area(&output);
        let (top, bottom) = (f64::from(area.loc.y), f64::from(area.loc.y + area.size.h));
        let gap = match pulled {
            Pulled::Center => start.y - top,
            Pulled::Grid { .. } | Pulled::Search => bottom - start.y,
        };
        self.layer_pull_begin(output, pulled, false);
        if let Some(pull) = self.shell.layer_pull.as_mut() {
            pull.gap = gap.max(0.0);
        }
        self.touch_gesture = Some(TouchGesture::Pulling {
            finger: slot,
            start,
        });
    }

    fn layer_pull_begin(&mut self, output: Output, pulled: Pulled, open: bool) {
        let reduced = self.shell.desktop.animations.reduced;
        let at = if open { 1.0 } else { 0.0 };
        self.shell_actions.activate_with(
            pulled.action(),
            Some(meridian_loop::bus::owned(format!("open {}", output.name()))),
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
            gap: 0.0,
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
        let opens = pull.opens();
        let before = pull.pull.held.unwrap_or(pull.from);
        let shown = (pull.from + by).clamp(0.0, 1.0);
        pull.pull.held = Some(shown);
        pull.tracker.seen(shown, seen);
        self.grid_pull_follows();
        if before < opens && shown >= opens {
            self.feel(crate::haptics::Feel::Edge);
        }
    }

    pub(crate) fn layer_pull_follow(&mut self, down: f64, seen: Instant) {
        let Some(pull) = self.shell.layer_pull.as_ref() else {
            return;
        };
        // Made but not drawn yet, the layer has no height to go by.
        let height = pulled_layer(&pull.output, pull.pulled)
            .and_then(|layer| layer_geometry(&layer))
            .filter(|place| place.size.h > 0)
            .map_or_else(|| output_area(&pull.output).size.h, |place| place.size.h);
        let edge = caught_up(-pull.pulled.away() * down, pull.gap);
        let by = edge / f64::from(height.max(1));
        self.layer_pull_hold(by, seen);
    }

    pub(crate) fn layer_pull_let_go(&mut self, cancelled: bool, seen: Instant) {
        let now = Instant::now();
        let Some(speed) = self
            .shell
            .layer_pull
            .as_ref()
            .map(|pull| self.pace_on(&pull.output))
        else {
            return;
        };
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
            at + velocity * crate::gestures::COAST.as_secs_f64() > pull.opens()
        };
        let to = if open { 1.0 } else { 0.0 };
        pull.pull.held = None;
        // Not shown yet, it would settle unseen and then show at once.
        if open && !shows(&pull.output, pull.pulled) {
            pull.pull.shown = Animated::at(at);
            pull.phase = Phase::Coming;
        } else {
            pull.pull.shown =
                Animated::let_go(at, velocity, to, Spring::SMOOTH.at_speed(speed), now);
            pull.phase = Phase::Settling(open);
        }
        self.grid_pull_follows();
    }

    pub(crate) fn settle_layer_pull(&mut self, now: Instant) {
        if let Some((output, pulled)) = &self.shell.layer_rested
            && !shows(output, *pulled)
        {
            self.shell.layer_rested = None;
        }
        if let Some(pull) = self.shell.layer_pull.as_mut() {
            pull.seen |= shows(&pull.output, pull.pulled);
        }
        let Some(pull) = &self.shell.layer_pull else {
            return;
        };
        let pulled = pull.pulled;
        match pull.phase {
            Phase::Settling(open) if pull.pull.shown.done(now) => {
                if open {
                    self.shell.layer_rested = (self.shell.layer_pull.take())
                        .map(|pull| (pull.output, pull.pulled))
                        .filter(|(_, pulled)| matches!(pulled, Pulled::Center | Pulled::Search));
                    self.shell_actions
                        .activate_with(pulled.action(), Some(meridian_loop::bus::owned("kept")));
                    if matches!(pulled, Pulled::Grid { .. }) {
                        self.close_overview(None);
                    }
                } else {
                    if let Some(pull) = self.shell.layer_pull.as_mut() {
                        pull.phase = Phase::Leaving;
                    }
                    self.shell_actions
                        .activate_with(pulled.action(), Some(meridian_loop::bus::owned("shut")));
                    if pulled == (Pulled::Grid { under: true }) {
                        self.overview_let_go(true, 0.0);
                    }
                }
            }
            Phase::Coming if shows(&pull.output, pulled) => {
                let spring = Spring::SMOOTH.at_speed(self.pace_on(&pull.output));
                if let Some(pull) = self.shell.layer_pull.as_mut() {
                    pull.pull.shown = pull.pull.shown.toward(1.0, spring, now);
                    pull.phase = Phase::Settling(true);
                }
            }
            Phase::Leaving if pull.seen && !shows(&pull.output, pulled) => {
                self.shell.layer_pull = None;
            }
            _ => {}
        }
        if let Some(pull) = self.shell.layer_pull.as_ref() {
            let shown = shows(&pull.output, pull.pulled);
            self.backend.log_event(
                "pull",
                format_args!(
                    "layer={} phase={:?} in={:.3} shows={shown}",
                    pull.pulled.namespace(),
                    pull.phase,
                    pull.pull.value(now)
                ),
            );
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
