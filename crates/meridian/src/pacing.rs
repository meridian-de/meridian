//! Content updates held back until they are due: until the update before
//! is shown (fifo), as games presenting in FIFO mode ask, or until a time
//! (commit-timing), as video players and Vulkan's FIFO mode ask. Fifo
//! updates are let through as each frame is drawn, for windows not shown
//! too, whose apps would otherwise stall; timed ones as the first frame
//! shown no sooner than their time is drawn. Windows out of sight are let
//! to draw too, only about once a second, as is every surface while the
//! session's terminal is switched away.

use std::time::{Duration, Instant};

use wayland_server::{Client, Resource, protocol::wl_surface::WlSurface};

use crate::{
    backend::RefreshTarget,
    clock,
    compositor::{
        Barrier, SurfaceAttributes, TraversalAction, add_blocker, add_pre_commit_hook, get_parent,
        with_states, with_surface_tree_downward,
    },
    layers::map_of,
    outputs::Output,
    presentation::{self, Presented},
    state::State,
    window::WindowId,
};

pub(crate) mod commit_timing;
pub(crate) mod fifo;

const HIDDEN_PACE: Duration = Duration::from_secs(1);

pub(crate) struct Timed {
    surface: WlSurface,
    due: Duration,
    barrier: Barrier,
}

pub(crate) struct TimedRelease {
    pub wake: Option<Instant>,
    pub applied: bool,
    pub signalled: bool,
}

impl TimedRelease {
    pub(crate) fn queues_frame(&self, has_unfinished: bool) -> bool {
        self.applied || (self.signalled && has_unfinished)
    }
}

impl State {
    pub(crate) fn release_due_updates(&mut self, taking: &[Output]) -> bool {
        if self.fifo_surfaces == 0 {
            return false;
        }
        let mut released: Vec<Client> = Vec::new();
        let mut signalled_on = Vec::new();
        for (root, output) in self.client_roots() {
            if output.is_some_and(|output| !taking.contains(&output)) {
                continue;
            }
            with_surface_tree_downward(
                &root,
                &(),
                |_, _, ()| TraversalAction::DoChildren(()),
                |surface, states, ()| {
                    let signalled = fifo::lower(states);
                    if signalled {
                        signalled_on.push(surface.id().protocol_id());
                    }
                    if signalled
                        && let Some(client) = surface.client()
                        && !released.iter().any(|seen| seen.id() == client.id())
                    {
                        released.push(client);
                    }
                },
                |_, _, ()| true,
            );
        }
        for id in signalled_on {
            self.backend
                .log_event("released", format_args!("surface={id}"));
        }
        let signalled = !released.is_empty();
        let mut applied = false;
        for client in released {
            applied |= crate::compositor::blocker_cleared(self, &client);
        }
        let release = TimedRelease {
            wake: None,
            applied,
            signalled,
        };
        let queue = release.queues_frame(!self.unfinished.is_empty());
        if queue && !applied {
            self.backend.update_let_through();
        }
        queue
    }

    pub(crate) fn time_commits(surface: &WlSurface) {
        add_pre_commit_hook(surface, |state, surface| {
            let Some(due) = with_states(surface, commit_timing::take_timestamp) else {
                return;
            };
            let Some(left) = due.checked_sub(clock::now()).filter(|left| !left.is_zero()) else {
                return;
            };
            state.backend.log_event(
                "timed",
                format_args!(
                    "surface={} in={:.3}",
                    surface.id().protocol_id(),
                    left.as_secs_f64() * 1000.0
                ),
            );
            let barrier = Barrier::new(false);
            add_blocker(surface, barrier.clone());
            state.timed.push(Timed {
                surface: surface.clone(),
                due,
                barrier,
            });
            let instant = Instant::now();
            let roots = state.client_roots();
            let first = state.shell.outputs.first();
            let output = surface_output(surface, &roots, first);
            let target = state.timed_target(output.as_ref(), instant);
            let wake = wake_for(left, instant, target);
            state.come_back_for_timed(wake);
        });
    }

    pub(crate) fn release_timed_updates(&mut self, now: Instant) -> TimedRelease {
        if self.timed.is_empty() {
            return TimedRelease {
                wake: None,
                applied: false,
                signalled: false,
            };
        }
        let roots = self.client_roots();
        let first = self.shell.outputs.first().cloned();
        let (clock, instant) = (clock::now(), Instant::now());
        let mut released: Vec<Client> = Vec::new();
        let mut wake: Option<Instant> = None;
        let mut signalled = false;
        for timed in std::mem::take(&mut self.timed) {
            let output = surface_output(&timed.surface, &roots, first.as_ref());
            let target = self.timed_target(output.as_ref(), now);
            // One whose surface is gone goes, not to hold up those after it.
            if timed.surface.is_alive() && !is_due(timed.due, clock, instant, target) {
                let left = timed.due.saturating_sub(clock);
                if let Some(at) = wake_for(left, instant, target) {
                    wake = Some(wake.map_or(at, |wake| wake.min(at)));
                }
                self.timed.push(timed);
                continue;
            }
            timed.barrier.signal();
            signalled |= timed.surface.is_alive();
            let id = timed.surface.id().protocol_id();
            self.backend.log_event("due", format_args!("surface={id}"));
            if let Some(client) = timed.surface.client()
                && !released.iter().any(|seen| seen.id() == client.id())
            {
                released.push(client);
            }
        }
        let mut applied = false;
        for client in released {
            applied |= crate::compositor::blocker_cleared(self, &client);
        }
        TimedRelease {
            wake,
            applied,
            signalled,
        }
    }

    fn timed_target(&self, output: Option<&Output>, now: Instant) -> Option<RefreshTarget> {
        let output = output?;
        let draws = self.shell.performance.draws(now);
        self.backend
            .refresh_target(output, now, draws, self.cursor_only_expected())
    }

    pub(crate) fn set_timed_wake(&mut self, wake: Option<Instant>) {
        self.timed_wake = None;
        self.come_back_for_timed(wake);
    }

    pub(crate) fn come_back_for_timed(&mut self, wake: Option<Instant>) {
        match wake {
            Some(wake) if wake > Instant::now() => {
                self.timed_wake = Some(self.timed_wake.map_or(wake, |at| at.min(wake)));
            }
            Some(_) => self.queue_frame(),
            None => {}
        }
    }

    /// The time frame callbacks told now on `output` carry, which clients
    /// time their animations by, on the presentation clock: at a fixed rate
    /// its display's last refresh, so callbacks come a whole number of
    /// periods apart; else now. Told once for all told together.
    pub(crate) fn callback_time(&mut self, output: &Output) -> Duration {
        self.backend
            .callback_time(output, Instant::now())
            .map_or_else(clock::now, clock::of)
    }

    pub(crate) fn tell_hidden(&mut self, hidden: &[WindowId]) -> Option<Instant> {
        let output = self.shell.outputs.first()?.clone();
        let windows = || {
            self.shell
                .windows
                .iter()
                .filter(|window| hidden.contains(&window.id))
        };
        let now = Instant::now();
        if now >= self.hidden_told + HIDDEN_PACE {
            self.hidden_told = now;
            let time = clock::now();
            let mut feedback = Presented::new(&output);
            for window in windows() {
                window.send_frame(time);
                window.take_presentation_feedback(&mut feedback);
            }
            feedback.discarded();
        }
        windows()
            .any(|window| awaits_frame(window.wl_surface()))
            .then_some(self.hidden_told + HIDDEN_PACE)
    }

    pub(crate) fn tell_unseen(&mut self) -> Option<Instant> {
        let first = self.shell.outputs.first()?.clone();
        let roots = self.client_roots();
        let now = Instant::now();
        if now >= self.hidden_told + HIDDEN_PACE {
            self.hidden_told = now;
            let time = clock::now();
            for (root, home) in &roots {
                let output = home.as_ref().unwrap_or(&first);
                let mut feedback = Presented::new(output);
                crate::scene::frame_done(root, time);
                feedback.take(root);
                feedback.discarded();
            }
        }
        roots
            .iter()
            .any(|(root, _)| awaits_frame(root))
            .then_some(self.hidden_told + HIDDEN_PACE)
    }

    fn client_roots(&self) -> Vec<(WlSurface, Option<Output>)> {
        let mut roots: Vec<(WlSurface, Option<Output>)> = self
            .shell
            .windows
            .iter()
            .map(|window| (window.wl_surface().clone(), self.home_of(window)))
            .collect();
        for output in &self.shell.outputs {
            roots.extend(
                map_of(output)
                    .layers()
                    .map(|layer| (layer.wl_surface().clone(), Some(output.clone()))),
            );
            roots.extend(
                self.shell
                    .locked
                    .as_ref()
                    .and_then(|locked| locked.surface_on(output))
                    .map(|surface| (surface.clone(), Some(output.clone()))),
            );
        }
        roots.extend(
            self.shell
                .drag_icon
                .as_ref()
                .map(|icon| (icon.surface.clone(), None)),
        );
        if let crate::cursor::CursorImage::Surface(surface) = &self.shell.cursor.status {
            roots.push((surface.clone(), None));
        }
        roots.extend(
            self.shell
                .text_input
                .popups()
                .iter()
                .map(|popup| (popup.surface.clone(), None)),
        );
        let popups: Vec<(WlSurface, Option<Output>)> = roots
            .iter()
            .flat_map(|(root, output)| {
                crate::xdg::popups_of(root)
                    .into_iter()
                    .map(move |(popup, _)| (popup.wl_surface().clone(), output.clone()))
            })
            .collect();
        roots.extend(popups);
        roots
    }
}

fn awaits_frame(surface: &WlSurface) -> bool {
    let mut waits = false;
    with_surface_tree_downward(
        surface,
        &(),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            waits |= !states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .is_empty()
                || presentation::asked(states)
                || fifo::raised(states);
        },
        |_, _, ()| true,
    );
    waits
}

fn surface_output(
    surface: &WlSurface,
    roots: &[(WlSurface, Option<Output>)],
    first: Option<&Output>,
) -> Option<Output> {
    let root = root_of(surface);
    roots
        .iter()
        .find(|(seen, _)| *seen == root)
        .and_then(|(_, output)| output.clone())
        .or_else(|| first.cloned())
}

fn is_due(due: Duration, clock: Duration, now: Instant, target: Option<RefreshTarget>) -> bool {
    let shown = target.map_or(now, |target| target.shown);
    clock.saturating_add(shown.saturating_duration_since(now)) >= due
}

fn wake_for(left: Duration, now: Instant, target: Option<RefreshTarget>) -> Option<Instant> {
    let due_at = now.checked_add(left)?;
    let Some(target) = target else {
        return Some(due_at);
    };
    if target.shown >= due_at {
        return Some(now);
    }
    if target.variable || target.period.is_zero() {
        return Some(due_at);
    }
    let period_ns = target.period.as_nanos();
    let steps = due_at
        .saturating_duration_since(target.shown)
        .as_nanos()
        .div_ceil(period_ns);
    let offset = u64::try_from(steps.checked_mul(period_ns)?)
        .ok()
        .map(Duration::from_nanos)?;
    let refresh_at = target.shown.checked_add(offset)?;
    let draw_at = refresh_at.checked_sub(target.lead_ahead).unwrap_or(now);
    let prev = refresh_at.checked_sub(target.period).unwrap_or(now);
    let switch_at = prev
        .checked_sub(target.lead_least)
        .and_then(|at| at.checked_add(Duration::from_nanos(1)))
        .unwrap_or(now);
    Some(draw_at.max(switch_at).max(now))
}

pub(crate) fn root_of(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    const VRR_PERIOD: Duration = Duration::from_nanos(6_944_444);
    const FIXED_PERIOD: Duration = Duration::from_micros(8_333);

    fn vrr_target(shown: Instant) -> RefreshTarget {
        RefreshTarget {
            shown,
            period: VRR_PERIOD,
            variable: true,
            lead_ahead: Duration::from_micros(2_500),
            lead_least: Duration::from_micros(1_250),
        }
    }

    fn fixed_target(shown: Instant, lead_ahead: Duration, lead_least: Duration) -> RefreshTarget {
        RefreshTarget {
            shown,
            period: FIXED_PERIOD,
            variable: false,
            lead_ahead,
            lead_least,
        }
    }

    #[test]
    fn vrr_wakes_at_requested_due_time() {
        let now = Instant::now();
        let target = Some(vrr_target(now + Duration::from_micros(6_444)));
        let cap60 = Duration::from_micros(16_170);
        let cap120 = Duration::from_micros(7_830);
        assert_eq!(wake_for(cap60, now, target), Some(now + cap60));
        assert_eq!(wake_for(cap120, now, target), Some(now + cap120));
    }

    #[test]
    fn vrr_releases_once_minimum_period_reaches_due() {
        let now = Instant::now();
        let clock = Duration::from_secs(10);
        let target = Some(vrr_target(now + VRR_PERIOD));
        let due = clock + Duration::from_micros(6_444);
        assert!(is_due(due, clock, now, target));
        assert_eq!(
            wake_for(Duration::from_micros(6_444), now, target),
            Some(now)
        );
    }

    #[test]
    fn fixed_refresh_wakes_at_target_draw_deadline() {
        let now = Instant::now();
        let lead_ahead = Duration::from_micros(4_500);
        let lead_least = Duration::from_micros(2_250);
        let first = now + Duration::from_micros(7_833);
        let target = Some(fixed_target(first, lead_ahead, lead_least));
        let due_left = Duration::from_micros(15_666);
        let second = first + FIXED_PERIOD;
        assert_eq!(
            wake_for(due_left, now, target),
            second.checked_sub(lead_ahead)
        );
    }

    #[test]
    fn fixed_refresh_long_lead_waits_for_target_switch() {
        let now = Instant::now();
        let lead_ahead = Duration::from_millis(12);
        let lead_least = Duration::from_millis(2);
        let first = now + Duration::from_millis(7);
        let target = Some(fixed_target(first, lead_ahead, lead_least));
        let expected_switch = first.checked_sub(lead_least).unwrap() + Duration::from_nanos(1);
        assert_eq!(
            wake_for(Duration::from_millis(14), now, target),
            Some(expected_switch)
        );
    }

    #[test]
    fn fixed_refresh_releases_when_drawn_for_reaches_due() {
        let now = Instant::now();
        let clock = Duration::from_secs(10);
        let second = now + FIXED_PERIOD + Duration::from_micros(2_166);
        let target = Some(fixed_target(
            second,
            Duration::from_micros(10_500),
            Duration::from_micros(5_250),
        ));
        let due = clock + Duration::from_millis(10);
        assert!(is_due(due, clock, now, target));
    }

    #[test]
    fn without_output_clock_wakes_at_exact_due() {
        let now = Instant::now();
        let left = Duration::from_millis(25);
        assert_eq!(wake_for(left, now, None), Some(now + left));
    }

    #[test]
    fn a_time_further_off_than_the_clock_counts_wakes_nothing() {
        let now = Instant::now();
        assert_eq!(wake_for(Duration::MAX, now, None), None);
        assert_eq!(
            wake_for(Duration::MAX, now, Some(vrr_target(now + VRR_PERIOD))),
            None
        );
        assert_eq!(
            wake_for(
                Duration::MAX,
                now,
                Some(fixed_target(
                    now + FIXED_PERIOD,
                    Duration::from_millis(3),
                    Duration::from_millis(1),
                )),
            ),
            None
        );
    }

    #[test]
    fn barrier_release_without_applied_or_unfinished_commit_skips_frame_queue() {
        let empty = TimedRelease {
            wake: None,
            applied: false,
            signalled: true,
        };
        assert!(!empty.queues_frame(false));
        assert!(empty.queues_frame(true));
        let applied = TimedRelease {
            wake: None,
            applied: true,
            signalled: true,
        };
        assert!(applied.queues_frame(false));
    }
}
