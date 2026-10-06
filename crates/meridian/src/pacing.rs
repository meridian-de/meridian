//! Content updates held back until they are due: until the update before
//! is shown (fifo), as games presenting in FIFO mode ask, or until a time
//! (commit-timing), as video players ask. What is due is let through as
//! each frame is drawn, for windows not shown too, whose apps would
//! otherwise stall. Windows out of sight are let to draw too, only about
//! once a second.

use std::time::{Duration, Instant};

use smithay::{
    desktop::{PopupManager, layer_map_for_output, utils::OutputPresentationFeedback},
    input::pointer::CursorImageStatus,
    output::Output,
    reexports::{
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
        wayland_server::{Client, Resource, protocol::wl_surface::WlSurface},
    },
    utils::{Clock, Monotonic, Time},
    wayland::{
        commit_timing::{CommitTimerBarrierStateUserData, Timestamp},
        compositor::{SurfaceAttributes, SurfaceData, TraversalAction, with_surface_tree_downward},
        fifo::FifoBarrierCachedState,
    },
};

use crate::{
    state::{ClientState, State},
    window::WindowId,
};

const HIDDEN_PACE: Duration = Duration::from_secs(1);

impl State {
    pub(crate) fn release_due_updates(
        &mut self,
        taking: &[Output],
        period: Duration,
    ) -> (bool, Option<Instant>) {
        let now = Clock::<Monotonic>::new().now();
        let due = now + period;
        let mut released: Vec<Client> = Vec::new();
        let mut next: Option<Timestamp> = None;
        for (root, output) in self.client_roots() {
            let fifo = output.is_none_or(|output| taking.contains(&output));
            with_surface_tree_downward(
                &root,
                (),
                |_, _, ()| TraversalAction::DoChildren(()),
                |surface, states, ()| {
                    let mut signalled = fifo
                        && states
                            .cached_state
                            .get::<FifoBarrierCachedState>()
                            .current()
                            .barrier
                            .take()
                            .inspect(smithay::wayland::compositor::Barrier::signal)
                            .is_some();
                    if let Some(timers) = states.data_map.get::<CommitTimerBarrierStateUserData>()
                        && let Ok(mut timers) = timers.lock()
                    {
                        signalled |= timers.signal_until(due);
                        if let Some(deadline) = timers.next_deadline() {
                            next = Some(next.map_or(deadline, |next| next.min(deadline)));
                        }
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
        let display = self.display.clone();
        let any = !released.is_empty();
        for client in released {
            if let Some(data) = client.get_data::<ClientState>() {
                data.compositor_state.blocker_cleared(self, &display);
            }
        }
        let next = next.map(|next| {
            let left =
                Duration::from(Time::<Monotonic>::from(next)).saturating_sub(Duration::from(now));
            Instant::now() + left
        });
        (any, next)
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
                window
                    .surface
                    .send_frame(&output, time, Some(Duration::ZERO), on_output);
                window
                    .surface
                    .take_presentation_feedback(&mut feedback, on_output, flags);
            }
            feedback.discarded();
        }
        windows()
            .any(|window| awaits_frame(window.wl_surface()))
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
        if let CursorImageStatus::Surface(surface) = &self.shell.cursor.status {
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
