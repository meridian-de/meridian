//! Content updates held back until they are due: until the update before
//! is shown (fifo), as games presenting in FIFO mode ask, or until a time
//! (commit-timing), as video players and Vulkan's FIFO mode ask. Fifo
//! updates are let through as each frame is drawn, for windows not shown
//! too, whose apps would otherwise stall; timed ones on a timer of their
//! own, so they never wait for a frame to come. Windows out of sight are
//! let to draw too, only about once a second, as is every surface while
//! the session's terminal is switched away.

use std::time::{Duration, Instant};

use smithay::{
    desktop::{
        PopupManager, layer_map_for_output,
        utils::{
            OutputPresentationFeedback, send_frames_surface_tree,
            take_presentation_feedback_surface_tree,
        },
    },
    output::Output,
    reexports::{
        calloop::timer::{TimeoutAction, Timer},
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
        wayland_server::{Client, Resource, protocol::wl_surface::WlSurface},
    },
    utils::{Clock, Monotonic, Time},
    wayland::{
        commit_timing::CommitTimerStateUserData,
        compositor::{
            Barrier, CompositorHandler, SurfaceAttributes, SurfaceData, TraversalAction,
            add_blocker, add_pre_commit_hook, get_parent, with_states, with_surface_tree_downward,
        },
        fifo::FifoBarrierCachedState,
    },
};

use crate::{state::State, window::WindowId};

const HIDDEN_PACE: Duration = Duration::from_secs(1);

impl State {
    pub(crate) fn release_due_updates(&mut self, taking: &[Output]) -> bool {
        let mut released: Vec<Client> = Vec::new();
        let mut signalled_on = Vec::new();
        for (root, output) in self.client_roots() {
            if output.is_some_and(|output| !taking.contains(&output)) {
                continue;
            }
            with_surface_tree_downward(
                &root,
                (),
                |_, _, ()| TraversalAction::DoChildren(()),
                |surface, states, ()| {
                    let signalled = states
                        .cached_state
                        .get::<FifoBarrierCachedState>()
                        .current()
                        .barrier
                        .take()
                        .inspect(Barrier::signal)
                        .is_some();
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
        let display = self.display.clone();
        let any = !released.is_empty();
        for client in released {
            self.client_compositor_state(&client)
                .blocker_cleared(self, &display);
        }
        any
    }

    pub(crate) fn time_commits(surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, |state, _, surface| {
            let Some(timestamp) = with_states(surface, |states| {
                states
                    .data_map
                    .get::<CommitTimerStateUserData>()
                    .and_then(|timer| timer.borrow_mut().timestamp.take())
            }) else {
                return;
            };
            let lead = if state.shown_at_once(surface) {
                Duration::ZERO
            } else {
                state.refresh()
            };
            let left = due_in(
                Time::<Monotonic>::from(timestamp).into(),
                Clock::<Monotonic>::new().now().into(),
                lead,
            );
            let Some(left) = left else {
                return;
            };
            let Some(client) = surface.client() else {
                return;
            };
            let barrier = Barrier::new(false);
            let signalled = barrier.clone();
            let id = surface.id().protocol_id();
            let waiting =
                state
                    .loop_handle
                    .insert_source(Timer::from_duration(left), move |_, (), state| {
                        state.backend.log_event("due", format_args!("surface={id}"));
                        signalled.signal();
                        let display = state.display.clone();
                        state
                            .client_compositor_state(&client)
                            .blocker_cleared(state, &display);
                        TimeoutAction::Drop
                    });
            if waiting.is_ok() {
                add_blocker(surface, barrier);
            }
        });
    }

    fn shown_at_once(&self, surface: &WlSurface) -> bool {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        self.shell
            .windows
            .iter()
            .find(|window| window.wl_surface() == &root)
            .and_then(|window| self.home_of(window))
            .is_some_and(|output| self.follows_refresh(&output))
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
            let time = self.started.elapsed();
            let on_output = |_: &WlSurface, _: &SurfaceData| Some(output.clone());
            let flags = |_: &WlSurface, _: &SurfaceData| wp_presentation_feedback::Kind::empty();
            let mut feedback = OutputPresentationFeedback::new(&output);
            for window in windows() {
                window.send_frame(&output, time, Some(Duration::ZERO), on_output);
                window.take_presentation_feedback(&mut feedback, on_output, flags);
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
            let time = self.started.elapsed();
            let flags = |_: &WlSurface, _: &SurfaceData| wp_presentation_feedback::Kind::empty();
            for (root, home) in &roots {
                let output = home.as_ref().unwrap_or(&first);
                let on_output = |_: &WlSurface, _: &SurfaceData| Some(output.clone());
                let mut feedback = OutputPresentationFeedback::new(output);
                send_frames_surface_tree(root, output, time, Some(Duration::ZERO), on_output);
                take_presentation_feedback_surface_tree(root, &mut feedback, on_output, flags);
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
                layer_map_for_output(output)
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
                PopupManager::popups_for_surface(root)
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
        (),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            waits |= !states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .is_empty();
        },
        |_, _, ()| true,
    );
    waits
}

fn due_in(timestamp: Duration, now: Duration, lead: Duration) -> Option<Duration> {
    Some(timestamp.checked_sub(now)?.checked_sub(lead)?).filter(|left| !left.is_zero())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_commit_timed_in_the_past_goes_at_once() {
        assert_eq!(due_in(10 * MS, 15 * MS, Duration::ZERO), None);
        assert_eq!(due_in(15 * MS, 15 * MS, Duration::ZERO), None);
    }

    #[test]
    fn a_commit_timed_later_waits_until_its_time_less_the_lead() {
        assert_eq!(due_in(25 * MS, 15 * MS, Duration::ZERO), Some(10 * MS));
        assert_eq!(due_in(25 * MS, 15 * MS, 7 * MS), Some(3 * MS));
        assert_eq!(due_in(20 * MS, 15 * MS, 7 * MS), None);
    }
}
