//! Which rows of a window a bar taking its color is filled from.

use wayland_server::protocol::wl_surface::WlSurface;

use crate::{
    geometry::{Logical, Physical, Rectangle},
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

    /// Each window held filling `output`, a Mobile display, that shows
    /// there: the room above it is drawn in the color along its top.
    pub fn held_on<'a>(&'a self, output: &'a Output) -> impl Iterator<Item = &'a Window> + 'a {
        self.windows.iter().filter(move |window| {
            window.held_filling && self.shows(window) && window.filling() == Some(output)
        })
    }
}

/// The rows along the top of what `window`'s client draws, from its top
/// left, in from its edges and round its corners. Read from the window
/// drawn alone, they are the same wherever and however large it shows: as
/// it grows out of its icon, slides with its workspace or shrinks into its
/// card.
pub fn own_top_rows(window: &Window) -> Rectangle<i32, Physical> {
    let side = if window.square() {
        INSET
    } else {
        f64::from(window.corner_radius()).max(INSET)
    };
    let width = f64::from(window.geometry().size.w);
    #[expect(clippy::cast_possible_truncation, reason = "pixels of a window")]
    Rectangle::new(
        (side as i32, INSET as i32).into(),
        (((width - 2.0 * side).max(1.0)) as i32, ROWS as i32).into(),
    )
}

/// The same rows along its bottom.
pub fn own_bottom_rows(window: &Window) -> Rectangle<i32, Physical> {
    let mut rows = own_top_rows(window);
    let height = window.geometry().size.h;
    #[expect(clippy::cast_possible_truncation, reason = "pixels of a window")]
    {
        rows.loc.y = (height - (INSET + ROWS) as i32).max(0);
    }
    rows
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
