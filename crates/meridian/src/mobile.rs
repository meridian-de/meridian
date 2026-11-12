//! Windows on a display in the Mobile layout: the built-in display, or the
//! only one, while the Layout setting or a phone's own default says so.
//! Each app's own window fills the room the panel and the dock leave and is
//! held maximized, with no room around it: it is not restored, moved or
//! tiled there, it has no titlebar of Meridian's, and its app is told it
//! cannot be maximized or minimized, so that it leaves those buttons out.
//! One of a single size, which cannot fill it, is held in the middle of
//! that room as large as it is, home under the shell's glass around it.
//! Dialogs and pictures in pictures float as they would elsewhere, and a
//! display plugged in lays windows out as a desktop does.
//!
//! Each app's window there has a workspace of its own, so that the row of
//! workspaces is the row of windows; its dialogs go with it.
//!
//! An app whose window will not go as narrow as the display is scaled down
//! until it fits: its client is given smaller pixels than the layout's, so
//! it sees a wider display and lays its window out at a width it takes,
//! and, told a scale as much smaller, it still draws a pixel to each of the
//! display's. It is the whole app, every window of its client, until none
//! of them is held on the Mobile display. X11 apps are left as they are:
//! their server has one scale for all of them.

mod ending;
pub mod handle;
pub(crate) mod homing;
pub mod launch;
mod order;
mod receding;
mod told;

use tracing::debug;
use wayland_server::{Client, Resource};

use crate::{
    compositor::client_scale,
    layers::usable_area,
    outputs::Output,
    state::{ClientState, State},
    tiling::Fit,
    window::{Window, WindowId},
    workspaces::WorkspaceId,
};

const MOST_SCALED: f64 = 2.0;

pub use self::told::Told;

pub(crate) const PACE: f64 = 4.0 / 3.0;

fn fills_on_mobile(window: &Window) -> bool {
    window.parent().is_none() && !window.modal() && !window.picture_in_picture && !window.one_size()
}

fn centred_on_mobile(window: &Window) -> bool {
    window.parent().is_none() && !window.modal() && !window.picture_in_picture && window.one_size()
}

fn owns_workspace(window: &Window) -> bool {
    window.mapped && window.parent().is_none() && !window.picture_in_picture && !window.sticky
}

impl State {
    pub(crate) fn pace_on(&self, output: &Output) -> f64 {
        let pace = self.shell.desktop.animations.pace();
        if self.mobile_output().as_ref() == Some(output) {
            pace * PACE
        } else {
            pace
        }
    }

    pub(crate) fn paced_motion(
        &self,
        id: WindowId,
        kind: crate::animation::Kind,
        from: crate::animation::Pose,
        to: Option<crate::animation::Pose>,
    ) -> Option<crate::animation::Motion> {
        let animations = &self.shell.desktop.animations;
        let mobile = self.mobile_output();
        let on_mobile = self
            .shell
            .window(id)
            .and_then(Window::filling)
            .is_some_and(|output| mobile.as_ref() == Some(output));
        let pace = if on_mobile { PACE } else { 1.0 };
        animations.enabled.then(|| {
            crate::animation::Motion::new(
                kind,
                from,
                to,
                std::time::Instant::now(),
                animations.speed * pace,
            )
            .calmed(animations.reduced)
        })
    }

    pub(crate) fn going_home_motion(
        &self,
        from: crate::animation::Pose,
        to: crate::animation::Pose,
        thrown: Option<[f64; 4]>,
    ) -> Option<crate::animation::Motion> {
        let animations = &self.shell.desktop.animations;
        animations.enabled.then(|| {
            crate::animation::Motion::into_icon(
                from,
                to,
                thrown,
                std::time::Instant::now(),
                animations.speed,
            )
            .calmed(animations.reduced)
        })
    }

    pub(crate) fn mobile_output(&self) -> Option<Output> {
        self.shell
            .desktop
            .behaviour
            .mobile_layout
            .then(|| self.turning_output())
            .flatten()
    }

    pub(crate) fn on_mobile(&self, window: &Window) -> bool {
        self.mobile_output()
            .is_some_and(|mobile| self.home_output(window).as_ref() == Some(&mobile))
    }

    pub(crate) fn mobile_holds(&self, window: &Window) -> bool {
        fills_on_mobile(window) && self.on_mobile(window)
    }

    pub(crate) fn mobile_centres(&self, window: &Window) -> bool {
        centred_on_mobile(window) && self.on_mobile(window)
    }

    pub(crate) fn hold_in_middle(&mut self, id: WindowId) {
        let Some(room) = self.mobile_output().map(|output| usable_area(&output)) else {
            return;
        };
        let Some(window) = self
            .shell
            .window_mut(id)
            .filter(|window| window.held_centred)
        else {
            return;
        };
        let size = window.frame().size;
        window.location = (
            room.loc.x + (room.size.w - size.w) / 2,
            room.loc.y + ((room.size.h - size.h) / 2).max(0),
        )
            .into();
    }

    pub(crate) fn mobile_fit(&self, id: WindowId, fit: Fit) -> Fit {
        let (Some(mobile), Some(window)) = (self.mobile_output(), self.shell.window(id)) else {
            return fit;
        };
        let leaving = fit.output().is_some_and(|output| *output != mobile);
        if leaving || !self.mobile_holds(window) {
            return fit;
        }
        Fit::Maximized {
            output: mobile,
            from: None,
        }
    }

    /// Lays a window out again for where it is now, as displays came or
    /// went or the layout changed: maximized and told it cannot be
    /// otherwise while the Mobile display holds it.
    pub(crate) fn fit_to_layout(&mut self, id: WindowId) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let held = self.mobile_holds(window);
        let centred = self.mobile_centres(window);
        let fills = window.fills();
        let retitled = window.held_filling != held || window.held_centred != centred;
        let client = window.toplevel().and_then(|toplevel| {
            toplevel.with_asked(|state| state.held_maximized = held);
            if toplevel.configured() {
                toplevel.send_pending_configure();
            }
            toplevel.wl_surface().client()
        });
        if let Some(client) = client {
            self.unfit_app(&client);
        }
        if let Some(window) = self.shell.window_mut(id) {
            window.held_filling = held;
            window.held_centred = centred;
        }
        if held && !fills {
            self.set_maximized(id, true);
        } else if retitled {
            self.refit(id);
        }
        self.hold_in_middle(id);
    }

    pub(crate) fn fit_app_to_mobile(&mut self, id: WindowId) {
        let (Some(mobile), Some(window)) = (self.mobile_output(), self.shell.window(id)) else {
            return;
        };
        let Some(toplevel) = window.toplevel().filter(|_| self.mobile_holds(window)) else {
            return;
        };
        let Some(client) = toplevel.wl_surface().client() else {
            return;
        };
        let asked = toplevel.with_asked(|state| state.size);
        let answered = toplevel.committed().and_then(|state| state.size) == asked;
        let drawn = window.geometry().size.w;
        let (least, _) = toplevel.size_limits();
        let needed = least.w.max(if answered { drawn } else { 0 });
        let room = usable_area(&mobile).size.w;
        if needed <= room {
            return;
        }
        let scale = client_scale(&client);
        // In 120ths, as fractional scales are told, rounded up to fit.
        let fitting =
            ((scale * f64::from(needed) / f64::from(room) * 120.0).ceil() / 120.0).min(MOST_SCALED);
        if fitting > scale {
            self.scale_app(&client, fitting);
        }
    }

    pub(crate) fn unfit_app(&mut self, client: &Client) {
        if client_scale(client).total_cmp(&1.0).is_eq() {
            return;
        }
        let held = self.shell.windows.iter().any(|window| {
            window.mapped
                && window
                    .toplevel()
                    .and_then(|toplevel| toplevel.wl_surface().client())
                    .is_some_and(|of| of == *client)
                && self.mobile_holds(window)
        });
        if !held {
            self.scale_app(client, 1.0);
        }
    }

    fn scale_app(&mut self, client: &Client, scale: f64) {
        let Some(data) = client.get_data::<ClientState>() else {
            return;
        };
        debug!("an app's pixels are 1/{scale} of the layout's, to fit a Mobile display");
        data.compositor.set_client_scale(scale);
        for output in &self.shell.outputs {
            output.change_current_state(None, None, None, None);
        }
        self.tell_outputs();
        for window in &self.shell.windows {
            if let Some(toplevel) = window.toplevel()
                && toplevel.wl_surface().client().as_ref() == Some(client)
                && toplevel.configured()
            {
                toplevel.send_configure();
            }
        }
    }

    pub(crate) fn fit_all_to_layout(&mut self) {
        let ids: Vec<WindowId> = self.shell.windows.iter().map(|window| window.id).collect();
        for id in ids {
            self.fit_to_layout(id);
        }
        self.tidy_workspaces();
    }

    fn shared_workspace(&self, id: WindowId) -> Option<WorkspaceId> {
        let mobile = self.mobile_output()?.name();
        let window = self
            .shell
            .window(id)
            .filter(|window| owns_workspace(window))?;
        let workspace = window.workspace;
        (self.shell.workspaces.output_of(workspace) == Some(mobile.as_str())).then_some(())?;
        self.shell
            .windows
            .iter()
            .any(|other| other.id != id && other.workspace == workspace && owns_workspace(other))
            .then_some(workspace)
    }

    pub(crate) fn give_own_workspace(&mut self, id: WindowId) {
        let Some(shared) = self.shared_workspace(id) else {
            return;
        };
        let Some(own) = self.shell.workspaces.add_after(shared) else {
            return;
        };
        self.send_to_workspace(id, own);
        // One whose launch a finger sent home opens in the row unseen.
        if !self.opens_at_home(id) {
            self.activate_workspace(own, None);
        }
    }

    pub(crate) fn spread_on_mobile(&mut self) {
        loop {
            let crowded = self.shell.focus_order.iter().rev().find_map(|&id| {
                let shared = self.shared_workspace(id)?;
                let used_last = self.shell.focus_order.iter().copied().find(|&other| {
                    self.shell
                        .window(other)
                        .is_some_and(|window| window.workspace == shared && owns_workspace(window))
                });
                (used_last != Some(id)).then_some((id, shared))
            });
            let Some((id, shared)) = crowded else {
                return;
            };
            let Some(own) = self.shell.workspaces.add_after(shared) else {
                return;
            };
            self.send_to_workspace(id, own);
        }
    }
}
