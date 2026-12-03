//! The pointer, fingers and keys on the toolkit's surfaces, queued on the
//! surface they are on, or the one that has the keyboard, and what an input
//! method composes, on the one the seat's text input is on.

use std::{
    collections::HashMap,
    os::{fd::OwnedFd, unix::fs::FileExt},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use rustix::time::{ClockId, clock_gettime};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    protocol::{
        wl_keyboard::{self, KeyState, WlKeyboard},
        wl_pointer::{self, ButtonState, WlPointer},
        wl_seat::{self, Capability, WlSeat},
        wl_surface::WlSurface,
        wl_touch::{self, WlTouch},
    },
};
use wayland_protocols::wp::input_timestamps::zv1::client::zwp_input_timestamps_v1::{
    self, ZwpInputTimestampsV1,
};
use wayland_protocols::wp::{
    cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    pointer_gestures::zv1::client::zwp_pointer_gesture_pinch_v1::{self, ZwpPointerGesturePinchV1},
    text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3,
        zwp_text_input_v3::{self, ZwpTextInputV3},
    },
};
use xkbcommon::xkb;

use crate::{
    display::Heard,
    entry::{Composed, Preedit, Secret},
    surface::{self, Shared},
    view::{Carry, Cursor, Finger, Keystroke, Modifiers, PointerButton, ScrollSource},
};

pub(crate) const VERSIONS: std::ops::RangeInclusive<u32> = 3..=8;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

#[derive(Debug, Clone, PartialEq)]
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
        keys: Modifiers,
    },
    Up {
        by: Finger,
    },
    Secondary {
        x: f32,
        y: f32,
    },
    SecondaryUp {
        x: f32,
        y: f32,
    },
    Middle {
        x: f32,
        y: f32,
    },
    MiddleUp {
        x: f32,
        y: f32,
    },
    ExtraButton {
        button: PointerButton,
        pressed: bool,
        x: f32,
        y: f32,
    },
    Modifiers(Modifiers),
    Cancelled,
    Scroll {
        dx: f32,
        dy: f32,
        notches: bool,
        keys: Modifiers,
        source: ScrollSource,
    },
    ScrollEnded,
    Pinched {
        scale: f32,
    },
    PinchEnded,
    Focused(bool),
    Key(Keystroke),
    Typing(Option<ZwpTextInputV3>),
    Composed {
        composed: Composed,
        current: bool,
    },
    Pasted(Secret),
    DragData(Carry),
}

pub(crate) fn queue(heard: &mut Heard, surface: &WlSurface, input: Input) {
    queue_at(heard, surface, input, Instant::now());
}

fn queue_at(heard: &mut Heard, surface: &WlSurface, input: Input, at: Instant) {
    if let Some(told) = surface.data::<Shared>() {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(
            input,
            Input::Moved {
                by: Finger::Pointer,
                ..
            }
        ) && let Some(last) = told.input.last_mut()
            && matches!(
                last.0,
                Input::Moved {
                    by: Finger::Pointer,
                    ..
                }
            )
        {
            *last = (input, at);
        } else {
            told.input.push((input, at));
        }
        heard.changed = true;
    }
}

/// When an event the compositor stamped `time` happened, or `stamped`
/// to the nanosecond where input-timestamps told it: on the monotonic
/// clock, as compositors keep it. Events are only timed against each
/// other, so a compositor on another clock still has them the right time
/// apart.
fn happened(time: u32, stamped: Option<Duration>) -> Instant {
    let read = Instant::now();
    let now = clock_gettime(ClockId::Monotonic);
    if let Some(stamped) = stamped {
        let now = Duration::new(
            now.tv_sec.cast_unsigned(),
            now.tv_nsec.cast_unsigned() as u32,
        );
        return read
            .checked_sub(now.saturating_sub(stamped))
            .unwrap_or(read);
    }
    let millis = now.tv_sec.cast_unsigned() * 1000 + now.tv_nsec.cast_unsigned() / 1_000_000;
    let whole = (millis as u32).wrapping_sub(time);
    // From the start of the millisecond it was stamped in.
    let ago = Duration::from_millis(whole.into())
        + Duration::from_nanos(now.tv_nsec.cast_unsigned() % 1_000_000);
    read.checked_sub(ago).unwrap_or(read)
}

#[derive(Debug, Default)]
pub(crate) struct Devices {
    pointer: Option<WlPointer>,
    touch: Option<WlTouch>,
    keyboard: Option<WlKeyboard>,
    text_input: Option<ZwpTextInputV3>,
}

pub(crate) fn add_text_input(
    seat: &WlSeat,
    manager: &ZwpTextInputManagerV3,
    handle: &QueueHandle<Heard>,
) {
    let text_input = manager.get_text_input(seat, handle, Mutex::default());
    if let Some(devices) = seat.data::<Mutex<Devices>>() {
        devices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .text_input = Some(text_input);
    }
}

impl Dispatch<WlSeat, Mutex<Devices>> for Heard {
    fn event(
        heard: &mut Self,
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
            let pointing = Pointing {
                seat: Some(seat.clone()),
                ..Pointing::default()
            };
            let made = seat.get_pointer(handle, Mutex::new(pointing));
            if let Some(pointing) = made.data::<Mutex<Pointing>>() {
                let mut pointing = pointing.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(shapes) = &heard.cursor_shapes {
                    pointing.shape = Some(shapes.get_pointer(&made, handle, ()));
                }
                if let Some(manager) = &heard.input_timestamps {
                    pointing
                        .stamps
                        .ask(|told| manager.get_pointer_timestamps(&made, handle, told));
                }
                if let Some(gestures) = &heard.pointer_gestures {
                    pointing.pinch =
                        Some(gestures.get_pinch_gesture(&made, handle, Mutex::default()));
                }
            }
            devices.pointer = Some(made);
        } else if !pointer && let Some(gone) = devices.pointer.take() {
            if let Some(pointing) = gone.data::<Mutex<Pointing>>() {
                let mut pointing = pointing.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(shape) = pointing.shape.take() {
                    shape.destroy();
                }
                if let Some(pinch) = pointing.pinch.take() {
                    pinch.destroy();
                }
                pointing.stamps.destroy();
            }
            gone.release();
        }
        let touch = capabilities.contains(Capability::Touch);
        let had = !heard.touchscreens.is_empty();
        if touch {
            heard.touchscreens.insert(seat.id());
        } else {
            heard.touchscreens.remove(&seat.id());
        }
        if had == heard.touchscreens.is_empty() {
            heard.touchscreen_changed = true;
        }
        if touch && devices.touch.is_none() {
            let touching = Touching {
                seat: seat.clone(),
                surfaces: HashMap::new(),
                stamps: Stamps::default(),
            };
            let made = seat.get_touch(handle, Mutex::new(touching));
            if let (Some(manager), Some(touching)) =
                (&heard.input_timestamps, made.data::<Mutex<Touching>>())
            {
                touching
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .stamps
                    .ask(|told| manager.get_touch_timestamps(&made, handle, told));
            }
            devices.touch = Some(made);
        } else if !touch && let Some(gone) = devices.touch.take() {
            if let Some(touching) = gone.data::<Mutex<Touching>>() {
                touching
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .stamps
                    .destroy();
            }
            gone.release();
        }
        let keyboard = capabilities.contains(Capability::Keyboard);
        if keyboard && devices.keyboard.is_none() {
            devices.keyboard = Some(seat.get_keyboard(handle, ()));
        } else if !keyboard && let Some(gone) = devices.keyboard.take() {
            gone.release();
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Pointing {
    seat: Option<WlSeat>,
    over: Option<WlSurface>,
    at: (f32, f32),
    scrolled: (f32, f32),
    notched: (i32, i32),
    scroll_source: ScrollSource,
    stopped: bool,
    time: Option<(u32, Option<Duration>)>,
    stamps: Stamps,
    shape: Option<WpCursorShapeDeviceV1>,
    entered: u32,
    shown: Option<Cursor>,
    closing: Vec<u32>,
    pinch: Option<ZwpPointerGesturePinchV1>,
}

impl Pointing {
    fn take_scroll(&mut self, keys: Modifiers) -> Option<Input> {
        let (scrolled, notched, source) = (
            std::mem::take(&mut self.scrolled),
            std::mem::take(&mut self.notched),
            std::mem::take(&mut self.scroll_source),
        );
        if notched != (0, 0) {
            let turned = |by: i32| by as f32 / 120.0;
            return Some(Input::Scroll {
                dx: turned(notched.0),
                dy: turned(notched.1),
                notches: true,
                keys,
                source,
            });
        }
        (scrolled != (0.0, 0.0)).then_some(Input::Scroll {
            dx: scrolled.0,
            dy: scrolled.1,
            notches: false,
            keys,
            source,
        })
    }
}

impl Dispatch<ZwpPointerGesturePinchV1, Mutex<Option<WlSurface>>> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZwpPointerGesturePinchV1,
        event: zwp_pointer_gesture_pinch_v1::Event,
        on: &Mutex<Option<WlSurface>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut on = on.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            zwp_pointer_gesture_pinch_v1::Event::Begin { surface, .. } => *on = Some(surface),
            zwp_pointer_gesture_pinch_v1::Event::Update { scale, .. } => {
                if let Some(surface) = on.as_ref() {
                    let scale = scale as f32;
                    queue(heard, surface, Input::Pinched { scale });
                }
            }
            zwp_pointer_gesture_pinch_v1::Event::End { .. } => {
                if let Some(surface) = on.take() {
                    queue(heard, &surface, Input::PinchEnded);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, Mutex<Pointing>> for Heard {
    #[expect(clippy::too_many_lines, reason = "handles all wl_pointer events")]
    fn event(
        heard: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        pointing: &Mutex<Pointing>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut pointing = pointing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut at = None;
        let input = match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                pointing.over = Some(surface);
                pointing.entered = serial;
                pointing.shown = None;
                pointing.at = (surface_x as f32, surface_y as f32);
                moved(&pointing)
            }
            wl_pointer::Event::Motion {
                time,
                surface_x,
                surface_y,
            } => {
                at = Some(happened(time, pointing.stamps.take()));
                pointing.at = (surface_x as f32, surface_y as f32);
                moved(&pointing)
            }
            wl_pointer::Event::Leave { surface, .. } => {
                pointing.over = None;
                queue(heard, &surface, Input::Left);
                return;
            }
            wl_pointer::Event::Axis {
                time,
                axis: WEnum::Value(axis),
                value,
            } => {
                pointing.time = Some((time, pointing.stamps.take()));
                match axis {
                    wl_pointer::Axis::HorizontalScroll => pointing.scrolled.0 += value as f32,
                    wl_pointer::Axis::VerticalScroll => pointing.scrolled.1 += value as f32,
                    _ => {}
                }
                // Before frames, each event is one.
                if pointer.version() >= 5 {
                    return;
                }
                at = pointing
                    .time
                    .take()
                    .map(|(time, stamped)| happened(time, stamped));
                match pointing.take_scroll(heard.keys.modifiers()) {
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
            wl_pointer::Event::AxisSource {
                axis_source: WEnum::Value(source),
            } => {
                pointing.scroll_source = match source {
                    wl_pointer::AxisSource::Finger => ScrollSource::Finger,
                    wl_pointer::AxisSource::Continuous => ScrollSource::Continuous,
                    wl_pointer::AxisSource::WheelTilt => ScrollSource::WheelTilt,
                    _ => ScrollSource::Wheel,
                };
                return;
            }
            wl_pointer::Event::AxisStop { time, .. } => {
                pointing.time = Some((time, pointing.stamps.take()));
                pointing.stopped = true;
                return;
            }
            wl_pointer::Event::Frame => {
                framed(heard, &mut pointing);
                return;
            }
            wl_pointer::Event::Button {
                serial,
                time,
                button,
                state: WEnum::Value(state),
            } => {
                at = Some(happened(time, pointing.stamps.take()));
                if state == ButtonState::Pressed
                    && let Some(seat) = &pointing.seat
                {
                    heard.pressed = Some((seat.clone(), serial));
                    heard.grab_serial = Some((seat.clone(), serial));
                    pressed_by(seat, false);
                }
                if closes_menus(heard, &mut pointing, button, state) {
                    return;
                }
                match pressed(button, state, pointing.at, heard.keys.modifiers()) {
                    Some(input) => input,
                    None => return,
                }
            }
            _ => return,
        };
        if let Some(surface) = &pointing.over {
            queue_at(heard, surface, input, at.unwrap_or_else(Instant::now));
        }
    }
}

pub(crate) fn show_cursor(seat: &WlSeat) {
    let Some(pointer) = seat.data::<Mutex<Devices>>().and_then(|devices| {
        devices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pointer
            .clone()
    }) else {
        return;
    };
    let Some(pointing) = pointer.data::<Mutex<Pointing>>() else {
        return;
    };
    let mut pointing = pointing.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(over) = &pointing.over else {
        return;
    };
    // Only the toolkit's own surfaces.
    let Some(told) = over.data::<Shared>() else {
        return;
    };
    let wanted = told
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .cursor
        .unwrap_or_default();
    if pointing.shown == Some(wanted) {
        return;
    }
    match (shape_of(wanted), &pointing.shape) {
        (None, _) => pointer.set_cursor(pointing.entered, None, 0, 0),
        (Some(wanted), Some(shape)) => shape.set_shape(pointing.entered, wanted),
        (Some(_), None) => return,
    }
    pointing.shown = Some(wanted);
}

fn shape_of(cursor: Cursor) -> Option<Shape> {
    Some(match cursor {
        Cursor::Default => Shape::Default,
        Cursor::Pointer => Shape::Pointer,
        Cursor::Text => Shape::Text,
        Cursor::Crosshair => Shape::Crosshair,
        Cursor::Move => Shape::Move,
        Cursor::Grab => Shape::Grab,
        Cursor::Grabbing => Shape::Grabbing,
        Cursor::NotAllowed => Shape::NotAllowed,
        Cursor::NorthResize => Shape::NResize,
        Cursor::NorthEastResize => Shape::NeResize,
        Cursor::EastResize => Shape::EResize,
        Cursor::SouthEastResize => Shape::SeResize,
        Cursor::SouthResize => Shape::SResize,
        Cursor::SouthWestResize => Shape::SwResize,
        Cursor::WestResize => Shape::WResize,
        Cursor::NorthWestResize => Shape::NwResize,
        Cursor::ColumnResize => Shape::ColResize,
        Cursor::RowResize => Shape::RowResize,
        Cursor::AllScroll => Shape::AllScroll,
        Cursor::Hidden => return None,
    })
}

fn pressed(button: u32, state: ButtonState, (x, y): (f32, f32), keys: Modifiers) -> Option<Input> {
    let by = Finger::Pointer;
    Some(match (state, button) {
        (ButtonState::Pressed, BTN_LEFT) => Input::Down { by, x, y, keys },
        (ButtonState::Pressed, BTN_RIGHT) => Input::Secondary { x, y },
        (ButtonState::Pressed, BTN_MIDDLE) => Input::Middle { x, y },
        (ButtonState::Pressed, BTN_SIDE) => Input::ExtraButton {
            button: PointerButton::Back,
            pressed: true,
            x,
            y,
        },
        (ButtonState::Pressed, BTN_EXTRA) => Input::ExtraButton {
            button: PointerButton::Forward,
            pressed: true,
            x,
            y,
        },
        (ButtonState::Pressed, code) => Input::ExtraButton {
            button: PointerButton::Extra(code),
            pressed: true,
            x,
            y,
        },
        (ButtonState::Released, BTN_LEFT) => Input::Up { by },
        (ButtonState::Released, BTN_RIGHT) => Input::SecondaryUp { x, y },
        (ButtonState::Released, BTN_MIDDLE) => Input::MiddleUp { x, y },
        (ButtonState::Released, BTN_SIDE) => Input::ExtraButton {
            button: PointerButton::Back,
            pressed: false,
            x,
            y,
        },
        (ButtonState::Released, BTN_EXTRA) => Input::ExtraButton {
            button: PointerButton::Forward,
            pressed: false,
            x,
            y,
        },
        (ButtonState::Released, code) => Input::ExtraButton {
            button: PointerButton::Extra(code),
            pressed: false,
            x,
            y,
        },
        _ => return None,
    })
}

fn closes_menus(
    heard: &mut Heard,
    pointing: &mut Pointing,
    button: u32,
    state: ButtonState,
) -> bool {
    if state == ButtonState::Released {
        let Some(closing) = pointing.closing.iter().position(|&held| held == button) else {
            return false;
        };
        pointing.closing.swap_remove(closing);
        return true;
    }
    let closed = pointing
        .over
        .as_ref()
        .is_some_and(|surface| surface::close_menus_beside(heard, surface));
    if closed {
        pointing.closing.push(button);
    }
    closed
}

fn framed(heard: &mut Heard, pointing: &mut Pointing) {
    let scrolled = pointing.take_scroll(heard.keys.modifiers());
    let stopped = std::mem::take(&mut pointing.stopped);
    let at = pointing
        .time
        .take()
        .map_or_else(Instant::now, |(time, stamped)| happened(time, stamped));
    if let Some(surface) = &pointing.over {
        for input in scrolled
            .into_iter()
            .chain(stopped.then_some(Input::ScrollEnded))
        {
            queue_at(heard, surface, input, at);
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

#[derive(Debug)]
pub(crate) struct Touching {
    seat: WlSeat,
    surfaces: HashMap<i32, WlSurface>,
    stamps: Stamps,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct Stamps {
    object: Option<ZwpInputTimestampsV1>,
    told: std::sync::Arc<Mutex<Option<Duration>>>,
}

impl Stamps {
    fn ask(
        &mut self,
        ask: impl FnOnce(std::sync::Arc<Mutex<Option<Duration>>>) -> ZwpInputTimestampsV1,
    ) {
        self.object = Some(ask(std::sync::Arc::clone(&self.told)));
    }

    fn take(&self) -> Option<Duration> {
        self.told
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn destroy(&mut self) {
        if let Some(object) = self.object.take() {
            object.destroy();
        }
    }
}

impl Dispatch<ZwpInputTimestampsV1, std::sync::Arc<Mutex<Option<Duration>>>> for Heard {
    fn event(
        _: &mut Self,
        _: &ZwpInputTimestampsV1,
        event: zwp_input_timestamps_v1::Event,
        told: &std::sync::Arc<Mutex<Option<Duration>>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let zwp_input_timestamps_v1::Event::Timestamp {
            tv_sec_hi,
            tv_sec_lo,
            tv_nsec,
        } = event
        else {
            return;
        };
        let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
        *told.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Duration::new(seconds, tv_nsec));
    }
}

impl Dispatch<WlTouch, Mutex<Touching>> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        touching: &Mutex<Touching>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut touching = touching.lock().unwrap_or_else(PoisonError::into_inner);
        let Touching {
            seat,
            surfaces,
            stamps,
        } = &mut *touching;
        match event {
            wl_touch::Event::Down {
                serial,
                time,
                surface,
                id,
                x,
                y,
            } => {
                heard.pressed = Some((seat.clone(), serial));
                heard.grab_serial = Some((seat.clone(), serial));
                pressed_by(seat, true);
                let at = happened(time, stamps.take());
                // Its moves and lift go nowhere either, its surface unknown.
                if surface::close_menus_beside(heard, &surface) {
                    return;
                }
                let by = Finger::Touch(id);
                let (x, y) = (x as f32, y as f32);
                let keys = heard.keys.modifiers();
                queue_at(heard, &surface, Input::Down { by, x, y, keys }, at);
                surfaces.insert(id, surface);
            }
            wl_touch::Event::Motion { time, id, x, y } => {
                let stamped = stamps.take();
                if let Some(surface) = surfaces.get(&id) {
                    let by = Finger::Touch(id);
                    let (x, y) = (x as f32, y as f32);
                    let at = happened(time, stamped);
                    queue_at(heard, surface, Input::Moved { by, x, y }, at);
                }
            }
            wl_touch::Event::Up { time, id, .. } => {
                let stamped = stamps.take();
                if let Some(surface) = surfaces.remove(&id) {
                    let by = Finger::Touch(id);
                    queue_at(heard, &surface, Input::Up { by }, happened(time, stamped));
                }
            }
            wl_touch::Event::Cancel => {
                let mut cancelled: Vec<WlSurface> = Vec::new();
                for (_, surface) in surfaces.drain() {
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

#[derive(Default)]
pub(crate) struct Keys {
    state: Option<xkb::State>,
    compose: Option<xkb::compose::State>,
    pub(crate) focus: Option<WlSurface>,
    pub(crate) serial: Option<u32>,
    rate: u32,
    delay: Duration,
    pub(crate) repeating: Option<Repeating>,
    /// The key that repeats changed since the timer was last set.
    pub(crate) rearm: bool,
    pub(crate) caps_lock: bool,
}

#[derive(Clone)]
pub(crate) struct Repeating {
    pub(crate) surface: WlSurface,
    pub(crate) keystroke: Keystroke,
    code: xkb::Keycode,
    pub(crate) delay: Duration,
    pub(crate) every: Duration,
}

impl Keys {
    fn stop_repeating(&mut self) {
        if self.repeating.take().is_some() {
            self.rearm = true;
        }
    }

    pub(crate) fn modifiers(&self) -> Modifiers {
        let Some(state) = &self.state else {
            return Modifiers::default();
        };
        let on = |name: &str| state.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
        Modifiers {
            shift: on(xkb::MOD_NAME_SHIFT),
            control: on(xkb::MOD_NAME_CTRL),
            alt: on(xkb::MOD_NAME_ALT),
            logo: on(xkb::MOD_NAME_LOGO),
            caps_lock: on(xkb::MOD_NAME_CAPS),
            num_lock: on(xkb::MOD_NAME_NUM),
            altgr: on("ISO_Level3_Shift") || on("Mod5"),
        }
    }

    fn keystroke(&mut self, code: xkb::Keycode, pressed: bool) -> Option<Keystroke> {
        let state = self.state.as_ref()?;
        let mut keysym = state.key_get_one_sym(code);
        let keymap = state.get_keymap();
        let plain = keymap
            .key_get_syms_by_level(code, state.key_get_layout(code), 0)
            .first()
            .copied()
            .unwrap_or(keysym);
        let latin_keysym = latin_keysym_of(&keymap, code);
        let mut text = state.key_get_utf8(code);
        if pressed
            && let Some(compose) = &mut self.compose
            && compose.feed(keysym) == xkb::compose::FeedResult::Accepted
        {
            match compose.status() {
                xkb::compose::Status::Composing => text.clear(),
                xkb::compose::Status::Composed => {
                    if let Some(composed_sym) = compose.keysym() {
                        keysym = composed_sym;
                    }
                    if let Some(utf8) = compose.utf8() {
                        text = utf8;
                    }
                    compose.reset();
                }
                xkb::compose::Status::Cancelled => {
                    text.clear();
                    compose.reset();
                }
                xkb::compose::Status::Nothing => {}
            }
        }
        Some(Keystroke {
            keysym,
            plain,
            // Control characters, as Ctrl+A or Return make, type nothing.
            text: if text.chars().any(char::is_control) {
                String::new()
            } else {
                text
            },
            modifiers: self.modifiers(),
            pressed,
            repeat: false,
            keycode: code.raw().saturating_sub(8),
            latin_keysym,
        })
    }
}

impl Dispatch<WlKeyboard, ()> for Heard {
    #[expect(clippy::too_many_lines, reason = "handles all wl_keyboard events")]
    fn event(
        heard: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                heard.keys.state =
                    read_keymap(fd, size as usize).map(|keymap| xkb::State::new(&keymap));
                heard.keys.compose = make_compose_state();
                heard.keys.stop_repeating();
            }
            wl_keyboard::Event::Enter { surface, .. } => {
                heard.keys.focus = Some(surface.clone());
                queue(heard, &surface, Input::Focused(true));
            }
            wl_keyboard::Event::Leave { surface, .. } => {
                heard.keys.focus = None;
                heard.keys.stop_repeating();
                if let Some(compose) = &mut heard.keys.compose {
                    compose.reset();
                }
                queue(heard, &surface, Input::Focused(false));
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(state) = &mut heard.keys.state {
                    state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                    let caps_lock =
                        state.mod_name_is_active(xkb::MOD_NAME_CAPS, xkb::STATE_MODS_LOCKED);
                    if heard.keys.caps_lock != caps_lock {
                        heard.keys.caps_lock = caps_lock;
                        heard.caps_lock_changed = true;
                    }
                    let mods = heard.keys.modifiers();
                    if let Some(surface) = heard.keys.focus.clone() {
                        queue(heard, &surface, Input::Modifiers(mods));
                    }
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                heard.keys.rate = u32::try_from(rate).unwrap_or(0);
                heard.keys.delay = Duration::from_millis(u64::try_from(delay).unwrap_or(0));
            }
            wl_keyboard::Event::Key {
                serial,
                key,
                state: WEnum::Value(state),
                ..
            } => {
                // Evdev numbers keys 8 below xkb.
                let code = xkb::Keycode::new(key + 8);
                let pressed = state == KeyState::Pressed;
                if pressed {
                    heard.keys.serial = Some(serial);
                    if let Some(seat) = heard.seats.first() {
                        heard.grab_serial = Some((seat.clone(), serial));
                    }
                    for seat in &heard.seats {
                        pressed_by(seat, false);
                    }
                }
                let (Some(surface), Some(keystroke)) = (
                    heard.keys.focus.clone(),
                    heard.keys.keystroke(code, pressed),
                ) else {
                    return;
                };
                // A compositor leaving the keyboard to the program while it
                // drags has the program cancel it.
                if pressed && keystroke.keysym == xkb::Keysym::Escape && heard.taking.escape() {
                    heard.changed = true;
                    return;
                }
                let repeats = heard
                    .keys
                    .state
                    .as_ref()
                    .is_some_and(|state| state.get_keymap().key_repeats(code));
                if pressed {
                    heard.keys.stop_repeating();
                    if repeats && heard.keys.rate > 0 {
                        heard.keys.repeating = Some(Repeating {
                            surface: surface.clone(),
                            keystroke: Keystroke {
                                repeat: true,
                                ..keystroke.clone()
                            },
                            code,
                            delay: heard.keys.delay,
                            every: Duration::from_secs(1) / heard.keys.rate,
                        });
                        heard.keys.rearm = true;
                    }
                } else if heard
                    .keys
                    .repeating
                    .as_ref()
                    .is_some_and(|repeating| repeating.code == code)
                {
                    heard.keys.stop_repeating();
                }
                queue(heard, &surface, Input::Key(keystroke));
            }
            _ => {}
        }
    }
}

pub(crate) fn repeat(heard: &mut Heard, repeating: &Repeating) {
    queue(
        heard,
        &repeating.surface,
        Input::Key(repeating.keystroke.clone()),
    );
}

fn read_keymap(fd: OwnedFd, size: usize) -> Option<xkb::Keymap> {
    // Every client is handed the same file, and so its offset.
    let mut text = vec![0; size];
    if let Err(error) = std::fs::File::from(fd).read_exact_at(&mut text, 0) {
        tracing::warn!("cannot read the keymap: {error}");
        return None;
    }
    let text = String::from_utf8_lossy(&text)
        .trim_end_matches('\0')
        .to_owned();
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    xkb::Keymap::new_from_string(
        &context,
        text,
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
}

fn latin_keysym_of(keymap: &xkb::Keymap, code: xkb::Keycode) -> Option<xkb::Keysym> {
    let is_latin = |sym: xkb::Keysym| {
        let raw = sym.raw();
        (0x0020..=0x007e).contains(&raw) || (0x00a0..=0x00ff).contains(&raw)
    };
    let group0 = keymap.key_get_syms_by_level(code, 0, 0).first().copied();
    if let Some(sym) = group0
        && is_latin(sym)
    {
        return Some(sym);
    }
    let layouts = keymap.num_layouts_for_key(code);
    for layout in 1..layouts {
        if let Some(&sym) = keymap.key_get_syms_by_level(code, layout, 0).first()
            && is_latin(sym)
        {
            return Some(sym);
        }
    }
    group0
}

fn compose_locale_from(
    lc_all: Option<std::ffi::OsString>,
    lc_ctype: Option<std::ffi::OsString>,
    lang: Option<std::ffi::OsString>,
) -> std::ffi::OsString {
    lc_all
        .filter(|v| !v.is_empty())
        .or_else(|| lc_ctype.filter(|v| !v.is_empty()))
        .or_else(|| lang.filter(|v| !v.is_empty()))
        .unwrap_or_else(|| std::ffi::OsString::from("C"))
}

fn make_compose_state() -> Option<xkb::compose::State> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let locale = compose_locale_from(
        std::env::var_os("LC_ALL"),
        std::env::var_os("LC_CTYPE"),
        std::env::var_os("LANG"),
    );
    let table =
        xkb::compose::Table::new_from_locale(&context, &locale, xkb::compose::COMPILE_NO_FLAGS)
            .ok()?;
    Some(xkb::compose::State::new(
        &table,
        xkb::compose::STATE_NO_FLAGS,
    ))
}

/// A seat's text input: the surface it is on, the commits sent on it, what
/// an input method composed since it last said done, and whether the seat's
/// last press was a finger's.
#[derive(Debug, Default)]
pub(crate) struct Composing {
    on: Option<WlSurface>,
    commits: u32,
    composed: Composed,
    by_finger: bool,
}

fn pressed_by(seat: &WlSeat, finger: bool) {
    let text_input = seat.data::<Mutex<Devices>>().and_then(|devices| {
        devices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .text_input
            .clone()
    });
    if let Some(composing) = text_input
        .as_ref()
        .and_then(|text_input| text_input.data::<Mutex<Composing>>())
    {
        composing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_finger = finger;
    }
}

pub(crate) fn pressed_by_finger(text_input: &ZwpTextInputV3) -> bool {
    text_input
        .data::<Mutex<Composing>>()
        .is_some_and(|composing| {
            composing
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .by_finger
        })
}

pub(crate) fn commit(text_input: &ZwpTextInputV3) {
    if let Some(composing) = text_input.data::<Mutex<Composing>>() {
        let mut composing = composing.lock().unwrap_or_else(PoisonError::into_inner);
        composing.commits = composing.commits.wrapping_add(1);
    }
    text_input.commit();
}

impl Dispatch<ZwpTextInputV3, Mutex<Composing>> for Heard {
    fn event(
        heard: &mut Self,
        text_input: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        composing: &Mutex<Composing>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut composing = composing.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                composing.on = Some(surface.clone());
                queue(heard, &surface, Input::Typing(Some(text_input.clone())));
            }
            zwp_text_input_v3::Event::Leave { surface } => {
                composing.on = None;
                composing.composed = Composed::default();
                queue(heard, &surface, Input::Typing(None));
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                // Either of them below 0 hides the caret.
                let caret = usize::try_from(cursor_begin)
                    .ok()
                    .zip(usize::try_from(cursor_end).ok())
                    .map(|(begin, end)| begin.min(end)..begin.max(end));
                composing.composed.preedit = text.map(|text| Preedit {
                    text: Secret::from(text),
                    caret,
                });
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                composing.composed.commit = text.map(Secret::from);
            }
            zwp_text_input_v3::Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                composing.composed.delete = (before_length as usize, after_length as usize);
            }
            zwp_text_input_v3::Event::Done { serial } => {
                let composed = std::mem::take(&mut composing.composed);
                let current = serial == composing.commits;
                if let Some(surface) = composing.on.clone() {
                    queue(heard, &surface, Input::Composed { composed, current });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_stamped_in_one_millisecond_are_timed_apart_by_their_nanoseconds() {
        let now = clock_gettime(ClockId::Monotonic);
        let now = Duration::new(
            now.tv_sec.cast_unsigned(),
            now.tv_nsec.cast_unsigned() as u32,
        );
        let first = now.saturating_sub(Duration::from_millis(5));
        let millis = first.as_millis() as u32;
        let apart = happened(millis, Some(first + Duration::from_micros(300)))
            - happened(millis, Some(first));
        assert!(
            apart.abs_diff(Duration::from_micros(300)) < Duration::from_micros(100),
            "{apart:?} apart"
        );
    }

    #[test]
    fn compose_locale_skips_empty_env_vars() {
        use std::ffi::OsString;
        assert_eq!(
            compose_locale_from(
                Some(OsString::from("")),
                Some(OsString::from("")),
                Some(OsString::from("en_US.UTF-8")),
            ),
            OsString::from("en_US.UTF-8")
        );
        assert_eq!(
            compose_locale_from(Some(OsString::from("")), None, None),
            OsString::from("C")
        );
    }

    #[test]
    fn latin_keysym_finds_latin_layout_when_group0_is_non_latin() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let Some(keymap) = xkb::Keymap::new_from_names(
            &context,
            "",
            "",
            "ru,us",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        ) else {
            return;
        };
        // Evdev KEY_C (46) + 8 = 54 -> Cyrillic_es in group 0, 'c' in group 1.
        let code = xkb::Keycode::new(46 + 8);
        assert_eq!(latin_keysym_of(&keymap, code), Some(xkb::Keysym::c));
    }
}
