//! The pointer held by the compositor while it moves or resizes a window.

use wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge;

use crate::{
    cursor::CursorIcon,
    geometry::{Logical, Point, Rectangle, Size},
    state::State,
    window::WindowId,
};

/// The edges of a frame being dragged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
    /// The edges across move too, as far the other way, so that the frame
    /// keeps its middle: a modal dialog stays where it was put.
    pub centred: bool,
}

impl Edges {
    /// The edges nearest a point in a frame: the corner of its quarter.
    pub fn nearest(frame: Rectangle<i32, Logical>, point: Point<f64, Logical>) -> Self {
        let middle = crate::window::center(frame);
        Self {
            left: point.x < middle.x,
            right: point.x >= middle.x,
            top: point.y < middle.y,
            bottom: point.y >= middle.y,
            centred: false,
        }
    }

    /// The cursor shape that shows these edges being dragged.
    pub fn cursor(self) -> CursorIcon {
        match (self.left, self.right, self.top, self.bottom) {
            (true, _, true, _) => CursorIcon::NwResize,
            (_, true, true, _) => CursorIcon::NeResize,
            (true, _, _, true) => CursorIcon::SwResize,
            (_, true, _, true) => CursorIcon::SeResize,
            (true, ..) => CursorIcon::WResize,
            (_, true, ..) => CursorIcon::EResize,
            (_, _, true, _) => CursorIcon::NResize,
            (_, _, _, true) => CursorIcon::SResize,
            _ => CursorIcon::Default,
        }
    }

    /// A frame of `grabbed`'s size dragged by `delta` at these edges, never
    /// less than a pixel across.
    pub fn resized(
        self,
        grabbed: Size<i32, Logical>,
        delta: Point<i32, Logical>,
    ) -> Size<i32, Logical> {
        let delta = if self.centred { delta + delta } else { delta };
        let width = if self.left {
            grabbed.w - delta.x
        } else if self.right {
            grabbed.w + delta.x
        } else {
            grabbed.w
        };
        let height = if self.top {
            grabbed.h - delta.y
        } else if self.bottom {
            grabbed.h + delta.y
        } else {
            grabbed.h
        };
        (width.max(1), height.max(1)).into()
    }

    /// Where a frame of `size` goes, the edges opposite the dragged ones
    /// staying where they were in `grabbed`.
    pub fn anchored(
        self,
        grabbed: Rectangle<i32, Logical>,
        size: Size<i32, Logical>,
    ) -> Point<i32, Logical> {
        let x = if self.centred && (self.left || self.right) {
            grabbed.loc.x + (grabbed.size.w - size.w) / 2
        } else if self.left {
            grabbed.loc.x + grabbed.size.w - size.w
        } else {
            grabbed.loc.x
        };
        let y = if self.centred && (self.top || self.bottom) {
            grabbed.loc.y + (grabbed.size.h - size.h) / 2
        } else if self.top {
            grabbed.loc.y + grabbed.size.h - size.h
        } else {
            grabbed.loc.y
        };
        (x, y).into()
    }
}

impl From<ResizeEdge> for Edges {
    fn from(edge: ResizeEdge) -> Self {
        let (left, right, top, bottom) = match edge {
            ResizeEdge::Top => (false, false, true, false),
            ResizeEdge::Bottom => (false, false, false, true),
            ResizeEdge::Left => (true, false, false, false),
            ResizeEdge::Right => (false, true, false, false),
            ResizeEdge::TopLeft => (true, false, true, false),
            ResizeEdge::TopRight => (false, true, true, false),
            ResizeEdge::BottomLeft => (true, false, false, true),
            ResizeEdge::BottomRight => (false, true, false, true),
            _ => (false, false, false, false),
        };
        Self {
            left,
            right,
            top,
            bottom,
            centred: false,
        }
    }
}

/// A window following the pointer.
pub struct MoveGrab {
    /// Where the pointer was when the grab began.
    pub start: Point<f64, Logical>,
    pub window: WindowId,
    /// Where the frame was when the grab began.
    pub origin: Point<i32, Logical>,
    /// Grabbed filling its output: dragged far enough, it goes back to its
    /// floating size.
    pub unfill: bool,
}

/// A window a finger holds, as its client asked, moving or resizing it as
/// the finger goes.
pub enum FingerGrab {
    Move(MoveGrab),
    Resize(ResizeGrab),
}

/// A window whose edges follow those of another being dragged, with its
/// frame when the drag began.
pub type Following = (WindowId, Edges, Rectangle<i32, Logical>);

/// A window's frame following the pointer at some of its edges.
pub struct ResizeGrab {
    /// Where the pointer was when the grab began.
    pub start: Point<f64, Logical>,
    pub window: WindowId,
    pub edges: Edges,
    /// The frame when the grab began.
    pub grabbed: Rectangle<i32, Logical>,
    /// Tiled windows beside it, with their edges that follow the dragged
    /// ones and their frames when the grab began.
    pub neighbours: Vec<Following>,
}

impl State {
    pub(crate) fn resize_held(&mut self, grab: &ResizeGrab, location: Point<f64, Logical>) {
        let mut delta = (location - grab.start).to_i32_round();
        if !grab.neighbours.is_empty() {
            let resized = (grab.window, grab.edges, grab.grabbed);
            delta = self.held_delta(
                std::iter::once(resized).chain(grab.neighbours.iter().copied()),
                delta,
            );
        }
        self.resize_later(grab.window, grab.edges.resized(grab.grabbed.size, delta));
        for &(neighbour, edges, grabbed) in &grab.neighbours {
            self.resize_later(neighbour, edges.resized(grabbed.size, delta));
        }
        self.queue_frame();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grabbed() -> Rectangle<i32, Logical> {
        Rectangle::new((100, 100).into(), (300, 200).into())
    }

    #[test]
    fn the_right_edge_follows_the_pointer() {
        let edges = Edges::from(ResizeEdge::BottomRight);
        let size = edges.resized(grabbed().size, (60, 40).into());
        assert_eq!(size, (360, 240).into());
        assert_eq!(edges.anchored(grabbed(), size), grabbed().loc);
    }

    #[test]
    fn dragging_the_top_left_keeps_the_bottom_right() {
        let edges = Edges::from(ResizeEdge::TopLeft);
        let size = edges.resized(grabbed().size, (-80, -40).into());
        assert_eq!(size, (380, 240).into());
        assert_eq!(edges.anchored(grabbed(), size), (20, 60).into());
    }

    #[test]
    fn dragged_past_the_other_edge_a_frame_stays_a_pixel_wide() {
        let edges = Edges::from(ResizeEdge::Right);
        assert_eq!(
            edges.resized(grabbed().size, (-500, 0).into()),
            (1, 200).into()
        );
    }

    #[test]
    fn the_nearest_corner_is_that_of_the_quarter() {
        let edges = Edges::nearest(grabbed(), (120.0, 280.0).into());
        assert!(edges.left && edges.bottom && !edges.right && !edges.top);
    }
}
