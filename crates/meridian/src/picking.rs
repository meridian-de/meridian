//! Picking a color or a window off the screen: the pointer shows a
//! crosshair, with a loupe beside it for a color, and reaches no window
//! until a button goes down, and the left button picks the color of the
//! pixel under it, or the window. Any other button, or Escape, gives up.

use smithay::{
    output::Output,
    utils::{Logical, Physical, Point, Rectangle, SERIAL_COUNTER},
};

use crate::{
    backend::{Capture, CaptureInto},
    control::{Reply, Response},
    cursor::CursorIcon,
    seat::{events::InputTime, pointer::PointerGrab},
    shell::output_area,
    state::State,
};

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
        self.shell.pick = Some((pick, reply));
        self.shell.cursor.hold(Some(CursorIcon::Crosshair));
        self.set_pointer_grab(
            PointerGrab::Pick(Picking),
            SERIAL_COUNTER.next_serial(),
            true,
        );
    }

    pub(crate) fn picking(&self) -> bool {
        self.shell.pick.is_some()
    }

    pub(crate) fn give_up_pick(&mut self, time: InputTime) {
        self.unset_pointer_grab(time);
    }

    pub(crate) fn picked(&mut self) {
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

    pub(crate) fn end_pick(&mut self) {
        if let Some((pick, reply)) = self.shell.pick.take() {
            reply.send(Response::error(match pick {
                Pick::Color => "no colour was picked",
                Pick::Window => "no window was picked",
            }));
        }
        self.shell.cursor.hold(None);
    }
}

/// The pointer held while a color or window is picked: the first press
/// picks, or gives up, and the hold lasts until every button is up, so
/// that no window hears a release without its press.
pub struct Picking;
