//! What only Meridian's canvas global serves, for the desktop's own parts:
//! a layer told when a window covers it, how light what is behind it is
//! and the color of the window below it; a finger pulling a layer of the
//! shell open or shut; and pictures of what outputs show. Where there is
//! no canvas global, on another compositor or sandboxed on Meridian, the
//! app draws itself and none of this happens: a layer is never told, a
//! pull drags nothing, and an output pictured comes back as none.

use crate::{Display, Image, Pulled, Swipe};

/// Whether Meridian draws `display`'s canvases, through the global all of
/// this needs.
#[must_use]
pub fn available(display: &Display) -> bool {
    !display.draws_itself()
}

/// What Meridian tells a layer surface of where it is.
pub trait LayerTold<M> {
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

    /// Has what the compositor measures behind and below a layer taken
    /// over its top `height` logical pixels alone, for a bar whose surface
    /// reaches further down than its plate.
    #[must_use]
    fn measured_over(self, height: u32) -> Self;
}

/// A view a finger pulls one of the shell's layers open or shut by.
pub trait Pulls {
    /// Has a finger dragged over it the way `swipe` goes hand its layer to
    /// the compositor, which takes it shut with the finger as an edge pull
    /// does: on what drags no other way, and where no list under the
    /// finger scrolls that way any more.
    #[must_use]
    fn shut_by(self, swipe: Swipe) -> Self;

    /// Has a finger dragged over it the way `swipe` goes hand itself to the
    /// compositor, which takes the shell's layer `pulled` open with it as
    /// an edge pull does: on what drags no other way.
    #[must_use]
    fn opens_by(self, swipe: Swipe, pulled: Pulled) -> Self;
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
