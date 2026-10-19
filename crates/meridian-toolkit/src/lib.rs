//! Meridian's own toolkit: parts of the desktop drawn as canvases on their
//! surfaces, which Meridian renders, animates and composites.

mod display;
mod protocol;
mod surface;

pub use display::{Display, Error};
pub use meridian_canvas as canvas;
pub use surface::{Anchor, KeyboardInteractivity, Layer, LayerOptions, LayerSurface};
