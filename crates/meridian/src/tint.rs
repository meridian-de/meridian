//! Which rows of a window a bar taking its color is filled from.

use wayland_server::protocol::wl_surface::WlSurface;

use crate::{
    geometry::{Logical, Rectangle},
    outputs::Output,
    state::Shell,
    window::Window,
};

const INSET: f64 = 2.0;
const ROWS: f64 = 4.0;

impl Shell {
    /// The rows along the top of the window shown at `at`, on `output`,
    /// whose color a canvas asked for: in from its edges and round its
    /// corners. None over the desktop, in the overview, or where a layer
    /// surface over the windows other than `canvas` is.
    pub fn tinting_rows(
        &self,
        output: &Output,
        at: Rectangle<f64, Logical>,
        canvas: &WlSurface,
    ) -> Option<Rectangle<f64, Logical>> {
        if self.overview.is_some() {
            return None;
        }
        let middle = at.loc + at.size.downscale(2.0).to_point();
        if crate::layers::layer_over(self, output, middle, canvas) {
            return None;
        }
        let window = self
            .windows
            .iter()
            .rev()
            .filter(|window| self.shows(window))
            .find(|window| window.frame().to_f64().overlaps(at))?;
        Some(top_rows(window))
    }
}

fn top_rows(window: &Window) -> Rectangle<f64, Logical> {
    let frame = window.frame().to_f64();
    let side = if window.square() {
        INSET
    } else {
        f64::from(window.corner_radius()).max(INSET)
    };
    Rectangle::new(
        (frame.loc.x + side, frame.loc.y + INSET).into(),
        ((frame.size.w - 2.0 * side).max(1.0), ROWS).into(),
    )
}
