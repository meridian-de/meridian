//! Meridian's own toolkit: parts of the desktop drawn as canvases on their
//! surfaces, which Meridian renders, animates and composites.

mod app;
mod display;
mod draw;
mod layout;
mod protocol;
mod seat;
mod surface;
mod tree;
mod view;

pub use app::{App, Component, Surface, layer};
pub use display::{Display, Error};
pub use meridian_canvas as canvas;
pub use meridian_motion::Spring;
pub use surface::{Anchor, KeyboardInteractivity, Layer, LayerOptions, LayerSurface};
pub use view::{
    Align, Axis, BoxShadow, DEFAULT_FONT, Glass, Key, Sides, View, column, empty, grid, icon,
    label, overlay, row, stack,
};
