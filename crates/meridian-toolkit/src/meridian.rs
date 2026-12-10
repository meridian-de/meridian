//! Desktop-specific Wayland canvas extensions used by shell components:
//! layer occlusion, background luminance, top-edge window tint, and output
//! capture.
//!
//! On compositors without the canvas protocol (or inside a sandbox where the
//! app renders in-process with `own-drawing`), [`available`] returns `false`
//! and these hooks emit no events.
//!
//! ```no_run
//! use meridian_toolkit::{Display, meridian};
//!
//! fn check(display: &Display) -> bool {
//!     meridian::available(display)
//! }
//! ```

use crate::{Display, Image};

/// Whether Meridian draws `display`'s canvases, through the global all of
/// this needs.
#[must_use]
pub fn available(display: &Display) -> bool {
    !display.draws_itself()
}

/// Events Meridian reports to a layer surface about its surroundings.
pub trait LayerEvents<M> {
    /// Has a layer's component told what `covered` makes of whether a
    /// window in front covers it whole, as a fullscreen one covers the top
    /// layer, each time that changes: it is not covered until told.
    #[must_use]
    fn on_covered(self, covered: impl Fn(bool) -> M + 'static) -> Self;

    /// Has a layer's component told what `behind` makes of how light what
    /// is behind all of the layer is, from 0 for black to 1 for white, as
    /// the eye judges it: once the compositor first measured it, and as it
    /// changes. A layer with no plate draws over it light or dark by it.
    #[must_use]
    fn on_behind(self, behind: impl Fn(f32) -> M + 'static) -> Self;

    /// Has a layer's component told what `tint` makes of the color along
    /// the top of the window shown up to `below` logical pixels below the
    /// layer, once the compositor first read it and as it changes, or of
    /// none being there: over the desktop, in the overview or under
    /// another layer. A bar is filled with it to run on into the window.
    #[must_use]
    fn on_tint(
        self,
        below: u32,
        tint: impl Fn(Option<meridian_style::Color>) -> M + 'static,
    ) -> Self;
}

/// Pictures of what outputs show.
pub trait OutputPictures {
    /// What the output named `output` shows now, with the pointers on it
    /// when `cursors` says so, told to `ready` once the compositor made
    /// it: none when it cannot, or has no such output.
    fn picture_output(
        &self,
        output: &str,
        cursors: bool,
        ready: impl FnOnce(Option<Image>) + 'static,
    );
}
