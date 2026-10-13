//! The pointer held by the compositor while it moves or resizes a window.

use smithay::{
    input::pointer::{
        AxisFrame, ButtonEvent, CursorIcon, GestureHoldBeginEvent, GestureHoldEndEvent,
        GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
        GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData,
        MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
    },
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle, Size},
};

use crate::{state::State, window::WindowId};

macro_rules! forward_the_rest {
    () => {
        fn relative_motion(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            focus: Option<(WlSurface, Point<f64, Logical>)>,
            event: &RelativeMotionEvent,
        ) {
            handle.relative_motion(state, focus, event);
        }

        fn axis(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            details: AxisFrame,
        ) {
            handle.axis(state, details);
        }

        fn frame(&mut self, state: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
            handle.frame(state);
        }

        fn gesture_swipe_begin(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureSwipeBeginEvent,
        ) {
            handle.gesture_swipe_begin(state, event);
        }

        fn gesture_swipe_update(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureSwipeUpdateEvent,
        ) {
            handle.gesture_swipe_update(state, event);
        }

        fn gesture_swipe_end(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureSwipeEndEvent,
        ) {
            handle.gesture_swipe_end(state, event);
        }

        fn gesture_pinch_begin(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GesturePinchBeginEvent,
        ) {
            handle.gesture_pinch_begin(state, event);
        }

        fn gesture_pinch_update(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GesturePinchUpdateEvent,
        ) {
            handle.gesture_pinch_update(state, event);
        }

        fn gesture_pinch_end(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GesturePinchEndEvent,
        ) {
            handle.gesture_pinch_end(state, event);
        }

        fn gesture_hold_begin(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureHoldBeginEvent,
        ) {
            handle.gesture_hold_begin(state, event);
        }

        fn gesture_hold_end(
            &mut self,
            state: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureHoldEndEvent,
        ) {
            handle.gesture_hold_end(state, event);
        }
    };
}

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
    pub start: GrabStartData<State>,
    pub window: WindowId,
    /// Where the frame was when the grab began.
    pub origin: Point<i32, Logical>,
    /// Grabbed filling its output: dragged far enough, it goes back to its
    /// floating size.
    pub unfill: bool,
}

impl PointerGrab<State> for MoveGrab {
    fn motion(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(state, None, event);
        state.drag_window(self, event.location);
    }

    fn button(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &ButtonEvent,
    ) {
        handle.button(state, event);
        if handle.current_pressed().is_empty() {
            handle.unset_grab(self, state, event.serial, event.time, true);
        }
    }

    fn start_data(&self) -> &GrabStartData<State> {
        &self.start
    }

    fn unset(&mut self, state: &mut State) {
        state.drop_window(self.window, self.origin);
        state.follow_display(self.window);
    }

    forward_the_rest!();
}

/// A window whose edges follow those of another being dragged, with its
/// frame when the drag began.
pub type Following = (WindowId, Edges, Rectangle<i32, Logical>);

/// A window's frame following the pointer at some of its edges.
pub struct ResizeGrab {
    pub start: GrabStartData<State>,
    pub window: WindowId,
    pub edges: Edges,
    /// The frame when the grab began.
    pub grabbed: Rectangle<i32, Logical>,
    /// Tiled windows beside it, with their edges that follow the dragged
    /// ones and their frames when the grab began.
    pub neighbours: Vec<Following>,
}

impl PointerGrab<State> for ResizeGrab {
    fn motion(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(state, None, event);
        let mut delta = (event.location - self.start.location).to_i32_round();
        if !self.neighbours.is_empty() {
            let resized = (self.window, self.edges, self.grabbed);
            delta = state.held_delta(
                std::iter::once(resized).chain(self.neighbours.iter().copied()),
                delta,
            );
        }
        state.resize(self.window, self.edges.resized(self.grabbed.size, delta));
        for &(neighbour, edges, grabbed) in &self.neighbours {
            state.resize(neighbour, edges.resized(grabbed.size, delta));
        }
    }

    fn button(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &ButtonEvent,
    ) {
        handle.button(state, event);
        if handle.current_pressed().is_empty() {
            handle.unset_grab(self, state, event.serial, event.time, true);
        }
    }

    fn start_data(&self) -> &GrabStartData<State> {
        &self.start
    }

    fn unset(&mut self, state: &mut State) {
        let neighbours: Vec<WindowId> = self.neighbours.iter().map(|&(id, ..)| id).collect();
        state.end_resize(self.window, &neighbours);
    }

    forward_the_rest!();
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
