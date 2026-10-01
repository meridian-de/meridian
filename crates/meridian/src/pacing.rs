//! Content updates held back until they are due: until the update before
//! is shown (fifo), as games presenting in FIFO mode ask, or until a time
//! (commit-timing), as video players ask. What is due is let through as
//! each frame is drawn, for windows not shown too, whose apps would
//! otherwise stall.

use std::time::{Duration, Instant};

use smithay::{
    desktop::{PopupManager, layer_map_for_output},
    input::pointer::CursorImageStatus,
    reexports::wayland_server::{Client, Resource, protocol::wl_surface::WlSurface},
    utils::{Clock, Monotonic, Time},
    wayland::{
        commit_timing::{CommitTimerBarrierStateUserData, Timestamp},
        compositor::{TraversalAction, with_surface_tree_downward},
        fifo::FifoBarrierCachedState,
    },
};

use crate::state::{ClientState, State};

impl State {
    pub(crate) fn release_due_updates(&mut self, period: Duration) -> (bool, Option<Instant>) {
        let now = Clock::<Monotonic>::new().now();
        let due = now + period;
        let mut released: Vec<Client> = Vec::new();
        let mut next: Option<Timestamp> = None;
        for root in self.client_roots() {
            with_surface_tree_downward(
                &root,
                (),
                |_, _, ()| TraversalAction::DoChildren(()),
                |surface, states, ()| {
                    let barrier = states
                        .cached_state
                        .get::<FifoBarrierCachedState>()
                        .current()
                        .barrier
                        .take();
                    let mut signalled = barrier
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

    fn client_roots(&self) -> Vec<WlSurface> {
        let mut roots: Vec<WlSurface> = self
            .shell
            .windows
            .iter()
            .map(|window| window.wl_surface().clone())
            .collect();
        for output in &self.shell.outputs {
            roots.extend(
                layer_map_for_output(output)
                    .layers()
                    .map(|layer| layer.wl_surface().clone()),
            );
            roots.extend(
                self.shell
                    .locked
                    .as_ref()
                    .and_then(|locked| locked.surface_on(output))
                    .cloned(),
            );
        }
        roots.extend(
            self.shell
                .drag_icon
                .as_ref()
                .map(|icon| icon.surface.clone()),
        );
        if let CursorImageStatus::Surface(surface) = &self.shell.cursor.status {
            roots.push(surface.clone());
        }
        let popups: Vec<WlSurface> = roots
            .iter()
            .flat_map(PopupManager::popups_for_surface)
            .map(|(popup, _)| popup.wl_surface().clone())
            .collect();
        roots.extend(popups);
        roots
    }
}
