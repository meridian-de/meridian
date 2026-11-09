//! Windows on a phone's own display. Each app's own window fills the room
//! the panel and the dock leave and is held maximized, with no room around
//! it: it is not restored, moved or tiled there, and its app is told it
//! cannot be maximized, so that it leaves that button out. Dialogs,
//! pictures in pictures and windows of a single size float as they would
//! elsewhere, and a display plugged in lays windows out as a desktop does.

use crate::{
    outputs::Output,
    state::State,
    tiling::Fit,
    window::{Window, WindowId},
};

fn fills_on_phone(window: &Window) -> bool {
    window.parent().is_none() && !window.modal() && !window.picture_in_picture && !window.one_size()
}

impl State {
    pub(crate) fn phone_output(&self) -> Option<Output> {
        self.shell
            .desktop
            .behaviour
            .phone
            .then(|| self.turning_output())
            .flatten()
    }

    fn on_phone(&self, window: &Window) -> bool {
        self.phone_output()
            .is_some_and(|phone| self.home_output(window).as_ref() == Some(&phone))
    }

    pub(crate) fn phone_holds(&self, window: &Window) -> bool {
        fills_on_phone(window) && self.on_phone(window)
    }

    pub(crate) fn phone_fit(&self, id: WindowId, fit: Fit) -> Fit {
        let (Some(phone), Some(window)) = (self.phone_output(), self.shell.window(id)) else {
            return fit;
        };
        let leaving = fit.output().is_some_and(|output| *output != phone);
        if leaving || !self.phone_holds(window) {
            return fit;
        }
        Fit::Maximized {
            output: phone,
            from: None,
        }
    }

    /// Lays a window out again for where it is now, as displays came or
    /// went or the device type changed: maximized and told it cannot be
    /// otherwise while a phone holds it.
    pub(crate) fn fit_to_phone(&mut self, id: WindowId) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let held = self.phone_holds(window);
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_asked(|state| state.held_maximized = held);
            if toplevel.configured() {
                toplevel.send_pending_configure();
            }
        }
        if held && !window.fills() {
            self.set_maximized(id, true);
        }
    }

    pub(crate) fn fit_all_to_phone(&mut self) {
        let ids: Vec<WindowId> = self.shell.windows.iter().map(|window| window.id).collect();
        for id in ids {
            self.fit_to_phone(id);
        }
    }
}
