//! Picking a color or a window off the screen: the pointer shows a
//! crosshair, with a loupe beside it for a color, and reaches no window
//! until a button goes down, and the left button picks the color of the
//! pixel under it, or the window. Any other button, or Escape, gives up.

use smithay::{
    backend::input::InputTime,
    input::pointer::{
        AxisFrame, ButtonEvent, CursorIcon, Focus, GestureHoldBeginEvent, GestureHoldEndEvent,
        GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
        GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData,
        MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
    },
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Physical, Point, Rectangle, SERIAL_COUNTER},
};

use crate::{
    backend::{Capture, CaptureInto},
    control::{Reply, Response},
    shell::output_area,
    state::State,
};

const BTN_LEFT: u32 = 0x110;

pub(crate) fn pixel_under(output: &Output, at: Point<f64, Logical>) -> Point<i32, Physical> {
    let local = (at - output_area(output).loc.to_f64())
        .to_physical(output.current_scale().fractional_scale());
    let size = output
        .current_mode()
        .map(|mode| mode.size)
        .unwrap_or_default();
    (
        (local.x.floor() as i32).clamp(0, (size.w - 1).max(0)),
        (local.y.floor() as i32).clamp(0, (size.h - 1).max(0)),
    )
        .into()
}

/// What is picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Color,
    Window,
}

impl State {
    pub(crate) fn pick(&mut self, pick: Pick, reply: Reply) {
        if self.shell.pick.is_some() {
            return reply.send(Response::error("something is being picked already"));
        }
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        self.shell.pick = Some((pick, reply));
        self.shell.cursor.hold(Some(CursorIcon::Crosshair));
        let start = GrabStartData {
            focus: None,
            button: BTN_LEFT,
            location: self.shell.pointer,
        };
        pointer.set_grab(
            self,
            Picking { start },
            SERIAL_COUNTER.next_serial(),
            Focus::Clear,
        );
    }

    pub(crate) fn picking(&self) -> bool {
        self.shell.pick.is_some()
    }

    pub(crate) fn give_up_pick(&mut self, time: InputTime) {
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
    }

    fn picked(&mut self) {
        let Some((pick, reply)) = self.shell.pick.take() else {
            return;
        };
        let at = self.shell.pointer;
        if pick == Pick::Window {
            let window = self
                .window_under(at)
                .and_then(|(id, _)| self.shell.window(id))
                .map(|window| self.window_info(window));
            return reply.send(window.map_or_else(
                || Response::error("there is no window under the pointer"),
                Response::Window,
            ));
        }
        let Some(output) = self.output_at(at).filter(|output| self.lit(output)) else {
            return reply.send(Response::error("there is no display under the pointer"));
        };
        let pixel = pixel_under(&output, at);
        let done = Box::new(move |image: Result<crate::control::Image, &str>| {
            reply.send(match image {
                Ok(image) if image.width > 0 && image.height > 0 => {
                    Response::Color(image.pixel(0, 0))
                }
                Ok(_) => Response::error("nothing was read under the pointer"),
                Err(error) => Response::error(error),
            });
        });
        self.capture_output(
            &output,
            Capture {
                cursor: false,
                as_shown: true,
                into: CaptureInto::Memory {
                    region: Rectangle::new(pixel, (1, 1).into()),
                    done,
                },
            },
        );
    }

    fn end_pick(&mut self) {
        if let Some((pick, reply)) = self.shell.pick.take() {
            reply.send(Response::error(match pick {
                Pick::Color => "no colour was picked",
                Pick::Window => "no window was picked",
            }));
        }
        self.shell.cursor.hold(None);
    }
}

struct Picking {
    start: GrabStartData<State>,
}

impl PointerGrab<State> for Picking {
    fn motion(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(state, None, event);
    }

    fn relative_motion(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(state, None, event);
    }

    /// The first press picks, or gives up; the grab lasts until every
    /// button is up, so that no window hears a release without its press.
    fn button(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &ButtonEvent,
    ) {
        if event.button == BTN_LEFT {
            state.picked();
        } else if state.picking() {
            state.end_pick();
        }
        if handle.current_pressed().is_empty() {
            handle.unset_grab(self, state, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        _state: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _details: AxisFrame,
    ) {
    }

    fn frame(&mut self, state: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
        handle.frame(state);
    }

    fn gesture_swipe_begin(
        &mut self,
        _state: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _event: &GestureSwipeBeginEvent,
    ) {
    }

    fn gesture_swipe_update(
        &mut self,
        _state: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _event: &GestureSwipeUpdateEvent,
    ) {
    }

    fn gesture_swipe_end(
        &mut self,
        _state: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _event: &GestureSwipeEndEvent,
    ) {
    }

    fn gesture_pinch_begin(
        &mut self,
        _state: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _event: &GesturePinchBeginEvent,
    ) {
    }

    fn gesture_pinch_update(
        &mut self,
        _state: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _event: &GesturePinchUpdateEvent,
    ) {
    }

    fn gesture_pinch_end(
        &mut self,
        _state: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _event: &GesturePinchEndEvent,
    ) {
    }

    fn gesture_hold_begin(
        &mut self,
        _state: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _event: &GestureHoldBeginEvent,
    ) {
    }

    fn gesture_hold_end(
        &mut self,
        _state: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _event: &GestureHoldEndEvent,
    ) {
    }

    fn start_data(&self) -> &GrabStartData<State> {
        &self.start
    }

    fn unset(&mut self, state: &mut State) {
        state.end_pick();
    }
}
