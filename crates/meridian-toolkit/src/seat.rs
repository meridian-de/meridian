//! The pointer and fingers on the toolkit's surfaces, queued on the
//! surface they are on.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    protocol::{
        wl_pointer::{self, ButtonState, WlPointer},
        wl_seat::{self, Capability, WlSeat},
        wl_surface::WlSurface,
        wl_touch::{self, WlTouch},
    },
};

use crate::{display::Heard, surface::Shared, view::Finger};

pub(crate) const VERSIONS: std::ops::RangeInclusive<u32> = 3..=8;

const BTN_LEFT: u32 = 0x110;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Input {
    Moved {
        by: Finger,
        x: f32,
        y: f32,
    },
    Left,
    Down {
        by: Finger,
        x: f32,
        y: f32,
    },
    Up {
        by: Finger,
    },
    Cancelled,
    Scroll {
        dx: f32,
        dy: f32,
        notches: bool,
    },
}

fn queue(heard: &mut Heard, surface: &WlSurface, input: Input) {
    if let Some(told) = surface.data::<Shared>() {
        told.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .input
            .push(input);
        heard.changed = true;
    }
}

#[derive(Debug, Default)]
pub(crate) struct Devices {
    pointer: Option<WlPointer>,
    touch: Option<WlTouch>,
}

impl Dispatch<WlSeat, Mutex<Devices>> for Heard {
    fn event(
        _: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        devices: &Mutex<Devices>,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        let mut devices = devices.lock().unwrap_or_else(PoisonError::into_inner);
        let pointer = capabilities.contains(Capability::Pointer);
        if pointer && devices.pointer.is_none() {
            devices.pointer = Some(seat.get_pointer(handle, Mutex::default()));
        } else if !pointer && let Some(gone) = devices.pointer.take() {
            gone.release();
        }
        let touch = capabilities.contains(Capability::Touch);
        if touch && devices.touch.is_none() {
            devices.touch = Some(seat.get_touch(handle, Mutex::default()));
        } else if !touch && let Some(gone) = devices.touch.take() {
            gone.release();
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Pointing {
    over: Option<WlSurface>,
    at: (f32, f32),
    scrolled: (f32, f32),
    notched: (i32, i32),
}

impl Pointing {
    fn take_scroll(&mut self) -> Option<Input> {
        let (scrolled, notched) = (
            std::mem::take(&mut self.scrolled),
            std::mem::take(&mut self.notched),
        );
        if notched != (0, 0) {
            let turned = |by: i32| by as f32 / 120.0;
            return Some(Input::Scroll {
                dx: turned(notched.0),
                dy: turned(notched.1),
                notches: true,
            });
        }
        (scrolled != (0.0, 0.0)).then_some(Input::Scroll {
            dx: scrolled.0,
            dy: scrolled.1,
            notches: false,
        })
    }
}

impl Dispatch<WlPointer, Mutex<Pointing>> for Heard {
    fn event(
        heard: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        pointing: &Mutex<Pointing>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut pointing = pointing.lock().unwrap_or_else(PoisonError::into_inner);
        let input = match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                pointing.over = Some(surface);
                pointing.at = (surface_x as f32, surface_y as f32);
                moved(&pointing)
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                pointing.at = (surface_x as f32, surface_y as f32);
                moved(&pointing)
            }
            wl_pointer::Event::Leave { surface, .. } => {
                pointing.over = None;
                queue(heard, &surface, Input::Left);
                return;
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => {
                match axis {
                    wl_pointer::Axis::HorizontalScroll => pointing.scrolled.0 += value as f32,
                    wl_pointer::Axis::VerticalScroll => pointing.scrolled.1 += value as f32,
                    _ => {}
                }
                // Before frames, each event is one.
                if pointer.version() >= 5 {
                    return;
                }
                match pointing.take_scroll() {
                    Some(input) => input,
                    None => return,
                }
            }
            wl_pointer::Event::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => {
                match axis {
                    wl_pointer::Axis::HorizontalScroll => pointing.notched.0 += value120,
                    wl_pointer::Axis::VerticalScroll => pointing.notched.1 += value120,
                    _ => {}
                }
                return;
            }
            wl_pointer::Event::Frame => match pointing.take_scroll() {
                Some(input) => input,
                None => return,
            },
            wl_pointer::Event::Button {
                button: BTN_LEFT,
                state: WEnum::Value(state),
                ..
            } => match state {
                ButtonState::Pressed => Input::Down {
                    by: Finger::Pointer,
                    x: pointing.at.0,
                    y: pointing.at.1,
                },
                ButtonState::Released => Input::Up {
                    by: Finger::Pointer,
                },
                _ => return,
            },
            _ => return,
        };
        if let Some(surface) = &pointing.over {
            queue(heard, surface, input);
        }
    }
}

fn moved(pointing: &Pointing) -> Input {
    Input::Moved {
        by: Finger::Pointer,
        x: pointing.at.0,
        y: pointing.at.1,
    }
}

impl Dispatch<WlTouch, Mutex<HashMap<i32, WlSurface>>> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        touching: &Mutex<HashMap<i32, WlSurface>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut touching = touching.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            wl_touch::Event::Down {
                surface, id, x, y, ..
            } => {
                let by = Finger::Touch(id);
                let (x, y) = (x as f32, y as f32);
                queue(heard, &surface, Input::Down { by, x, y });
                touching.insert(id, surface);
            }
            wl_touch::Event::Motion { id, x, y, .. } => {
                if let Some(surface) = touching.get(&id) {
                    let by = Finger::Touch(id);
                    let (x, y) = (x as f32, y as f32);
                    queue(heard, surface, Input::Moved { by, x, y });
                }
            }
            wl_touch::Event::Up { id, .. } => {
                if let Some(surface) = touching.remove(&id) {
                    let by = Finger::Touch(id);
                    queue(heard, &surface, Input::Up { by });
                }
            }
            wl_touch::Event::Cancel => {
                let mut cancelled: Vec<WlSurface> = Vec::new();
                for (_, surface) in touching.drain() {
                    if !cancelled.iter().any(|seen| seen.id() == surface.id()) {
                        queue(heard, &surface, Input::Cancelled);
                        cancelled.push(surface);
                    }
                }
            }
            _ => {}
        }
    }
}
