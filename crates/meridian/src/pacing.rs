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
        let any = !released.is_empty();
        for client in released {
            crate::compositor::blocker_cleared(self, &client);
        }
        any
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
            let wake = wake_for(left, Instant::now(), state.refresh());
            state.come_back_for_timed(wake);
        });
    }

    pub(crate) fn release_timed_updates(&mut self, now: Instant) -> Option<Instant> {
        if self.timed.is_empty() {
            return None;
        }
        let roots = self.client_roots();
        let first = self.shell.outputs.first().cloned();
        let (clock, instant) = (clock::now(), Instant::now());
        let mut released: Vec<Client> = Vec::new();
        let mut wake: Option<Instant> = None;
        for timed in std::mem::take(&mut self.timed) {
            let root = root_of(&timed.surface);
            let output = roots
                .iter()
                .find(|(seen, _)| *seen == root)
                .and_then(|(_, output)| output.clone())
                .or_else(|| first.clone());
            let shown = output
                .and_then(|output| self.backend.next_refresh(&output, now))
                .map_or(now, |(at, _, _)| at);
            let shown = clock + shown.saturating_duration_since(instant);
            // One whose surface is gone goes, not to hold up those after it.
            if shown < timed.due && timed.surface.is_alive() {
                let left = timed.due.saturating_sub(clock);
                if let Some(at) = wake_for(left, instant, self.refresh()) {
                    wake = Some(wake.map_or(at, |wake| wake.min(at)));
                }
                self.timed.push(timed);
                continue;
            }
            timed.barrier.signal();
            let id = timed.surface.id().protocol_id();
            self.backend.log_event("due", format_args!("surface={id}"));
            if let Some(client) = timed.surface.client()
                && !released.iter().any(|seen| seen.id() == client.id())
            {
                released.push(client);
            }
        }
        for client in released {
            crate::compositor::blocker_cleared(self, &client);
        }
        wake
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

fn wake_for(left: Duration, now: Instant, refresh: Duration) -> Option<Instant> {
    now.checked_add(left.saturating_sub(refresh * 2))
}

fn root_of(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFRESH: Duration = Duration::from_millis(10);

    #[test]
    fn an_update_is_looked_at_two_refreshes_before_its_time() {
        let now = Instant::now();
        assert_eq!(
            wake_for(Duration::from_millis(50), now, REFRESH),
            Some(now + Duration::from_millis(30))
        );
        assert_eq!(wake_for(Duration::from_millis(5), now, REFRESH), Some(now));
    }

    #[test]
    fn a_time_further_off_than_the_clock_counts_wakes_nothing() {
        assert_eq!(wake_for(Duration::MAX, Instant::now(), REFRESH), None);
    }
}
