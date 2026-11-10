//! Windows on a display in the Mobile layout: the built-in display, or the
//! only one, while the Layout setting or a phone's own default says so.
//! Each app's own window fills the room the panel and the dock leave and is
//! held maximized, with no room around it: it is not restored, moved or
//! tiled there, and its app is told it cannot be maximized, so that it
//! leaves that button out. Dialogs, pictures in pictures and windows of a
//! single size float as they would elsewhere, and a display plugged in lays
//! windows out as a desktop does.
//!
//! An app whose window will not go as narrow as the display is scaled down
//! until it fits: its client is given smaller pixels than the layout's, so
//! it sees a wider display and lays its window out at a width it takes,
//! and, told a scale as much smaller, it still draws a pixel to each of the
//! display's. It is the whole app, every window of its client, until none
//! of them is held on the Mobile display. X11 apps are left as they are:
//! their server has one scale for all of them.

use tracing::debug;
use wayland_server::{Client, Resource};

use crate::{
    compositor::client_scale,
    layers::usable_area,
    outputs::Output,
    state::{ClientState, State},
    tiling::Fit,
    window::{Window, WindowId},
};

const MOST_SCALED: f64 = 2.0;

fn fills_on_mobile(window: &Window) -> bool {
    window.parent().is_none() && !window.modal() && !window.picture_in_picture && !window.one_size()
}

impl State {
    pub(crate) fn mobile_output(&self) -> Option<Output> {
        self.shell
            .desktop
            .behaviour
            .mobile_layout
            .then(|| self.turning_output())
            .flatten()
    }

    fn on_mobile(&self, window: &Window) -> bool {
        self.mobile_output()
            .is_some_and(|mobile| self.home_output(window).as_ref() == Some(&mobile))
    }

    pub(crate) fn mobile_holds(&self, window: &Window) -> bool {
        fills_on_mobile(window) && self.on_mobile(window)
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
        let fills = window.fills();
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
        if held && !fills {
            self.set_maximized(id, true);
        }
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
    }
}
