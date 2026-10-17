//! xdg-shell, with xdg-decoration and xdg-dialog: the windows and popups of
//! Wayland apps, checked as the protocols ask.

mod decoration;
mod dialog;
mod popup;
mod positioner;
mod requests;
pub(crate) mod surface;
mod toplevel;
mod wm_base;

use smithay::reexports::wayland_server::DisplayHandle;

pub use self::{
    popup::{Popup, popup_of, popups_of},
    positioner::Positioner,
    surface::geometry_of,
    toplevel::{Toplevel, toplevel_of},
};

pub fn create_globals(display: &DisplayHandle) {
    wm_base::create_global(display);
    decoration::create_global(display);
    dialog::create_global(display);
}
