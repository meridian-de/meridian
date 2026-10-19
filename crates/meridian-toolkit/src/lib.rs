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
pub use surface::{Anchor, KeyboardInteractivity, Layer, LayerOptions, LayerSurface};
pub use view::{Align, Axis, DEFAULT_FONT, Key, Sides, View, column, empty, label, overlay, row};
