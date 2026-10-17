//! Events from the seat's input devices, read through libinput, handed to
//! the seat.

use input::{
    Device, DeviceCapability, Event,
    event::{
        DeviceEvent, EventTrait, GestureEvent, KeyboardEvent, PointerEvent, SwitchEvent,
        TouchEvent,
        gesture::{
            GestureEndEvent, GestureEventCoordinates, GestureEventTrait, GestureHoldEvent,
            GesturePinchEvent, GesturePinchEventTrait, GestureSwipeEvent,
        },
        keyboard::{KeyState as LibinputKey, KeyboardEventTrait},
        pointer::{
            Axis as LibinputAxis, ButtonState as LibinputButton, PointerEventTrait,
            PointerScrollEvent,
        },
        switch::{Switch, SwitchState},
        touch::{TouchEventPosition, TouchEventSlot, TouchEventTrait},
    },
};

use crate::{
    geometry::{Logical, Point},
    gestures::Gesture,
    keyboard::KeyOrigin,
    seat::{
        events::{
            Axis, AxisFrame, AxisRelativeDirection, AxisSource, ButtonState, InputTime, KeyState,
        },
        tablet::Tablet,
    },
    shell::output_area,
    state::State,
};

impl State {
    pub(crate) fn process_input(&mut self, event: Event) {
        match event {
            Event::Device(DeviceEvent::Added(added)) => {
                let device = added.device();
                self.devices.push((
                    device.sysname().to_owned(),
                    crate::requests::device_info(&device),
                ));
                if device.has_capability(DeviceCapability::Touch) {
                    self.add_touchscreen();
                }
                if device.has_capability(DeviceCapability::TabletTool) {
                    self.add_tablet(&tablet_of(&device));
                }
            }
            Event::Device(DeviceEvent::Removed(removed)) => {
                let device = removed.device();
                self.devices.retain(|(id, _)| id != device.sysname());
                if device.has_capability(DeviceCapability::Touch) {
                    self.remove_touchscreen();
                }
                if device.has_capability(DeviceCapability::TabletTool) {
                    self.remove_tablet(&tablet_of(&device), InputTime::now());
                }
            }
            Event::Keyboard(KeyboardEvent::Key(event)) => {
                let state = match event.key_state() {
                    LibinputKey::Pressed => KeyState::Pressed,
                    LibinputKey::Released => KeyState::Released,
                };
                // evdev codes are XKB's less 8.
                self.key(
                    (event.key() + 8).into(),
                    state,
                    InputTime::from_micros(event.time_usec()),
                    KeyOrigin::Local,
                );
            }
            Event::Pointer(event) => self.pointer_input(event),
            Event::Touch(TouchEvent::Down(event)) => {
                if let Some(at) = self.touched_at((event.x_transformed(1), event.y_transformed(1)))
                {
                    let time = InputTime::from_micros(event.time_usec());
                    self.touch_down(event.slot().unwrap_or(0), at, time);
                }
            }
            Event::Touch(TouchEvent::Motion(event)) => {
                if let Some(at) = self.touched_at((event.x_transformed(1), event.y_transformed(1)))
                {
                    let time = InputTime::from_micros(event.time_usec());
                    self.touch_moved(event.slot().unwrap_or(0), at, time);
                }
            }
            Event::Touch(TouchEvent::Up(event)) => {
                let time = InputTime::from_micros(event.time_usec());
                self.touch_up(event.slot().unwrap_or(0), time);
            }
            Event::Touch(TouchEvent::Cancel(event)) => {
                self.touch_cancelled(event.slot().unwrap_or(0));
            }
            Event::Touch(TouchEvent::Frame(_)) => self.touch_frame(),
            Event::Gesture(event) => self.gesture_input(event),
            Event::Switch(SwitchEvent::Toggle(event))
                if event.switch() == Some(Switch::TabletMode) =>
            {
                let device = event.device();
                let on = event.switch_state() == SwitchState::On;
                self.tablet_switch_toggled(device.sysname(), on);
            }
            Event::Tablet(event) => self.pen_input(event),
            _ => {}
        }
    }

    fn pointer_input(&mut self, event: PointerEvent) {
        match event {
            PointerEvent::Motion(event) => {
                self.pointer_moved_by(
                    (event.dx(), event.dy()).into(),
                    (event.dx_unaccelerated(), event.dy_unaccelerated()).into(),
                    InputTime::from_micros(event.time_usec()),
                );
            }
            PointerEvent::MotionAbsolute(event) => {
                let bounds = self.layout_bounds();
                let across: Point<f64, Logical> = (
                    event.absolute_x_transformed(bounds.size.w.cast_unsigned()),
                    event.absolute_y_transformed(bounds.size.h.cast_unsigned()),
                )
                    .into();
                let time = InputTime::from_micros(event.time_usec());
                self.pointer_moved(across + bounds.loc.to_f64(), time);
            }
            PointerEvent::Button(event) => {
                let state = match event.button_state() {
                    LibinputButton::Pressed => ButtonState::Pressed,
                    LibinputButton::Released => ButtonState::Released,
                };
                let time = InputTime::from_micros(event.time_usec());
                self.pointer_button(event.button(), state, time);
            }
            PointerEvent::ScrollWheel(event) => {
                let steps = |axis| Some(event.scroll_value_v120(axis));
                self.pointer_scrolled(axis_frame(&event, AxisSource::Wheel, steps));
            }
            PointerEvent::ScrollFinger(event) => {
                self.pointer_scrolled(axis_frame(&event, AxisSource::Finger, |_| None));
            }
            PointerEvent::ScrollContinuous(event) => {
                self.pointer_scrolled(axis_frame(&event, AxisSource::Continuous, |_| None));
            }
            _ => {}
        }
    }

    fn gesture_input(&mut self, event: GestureEvent) {
        let time = InputTime::from_micros(event.time_usec());
        let gesture = match event {
            GestureEvent::Swipe(GestureSwipeEvent::Begin(event)) => Gesture::SwipeBegin {
                fingers: event.finger_count().cast_unsigned(),
            },
            GestureEvent::Swipe(GestureSwipeEvent::Update(event)) => Gesture::SwipeUpdate {
                delta: (event.dx(), event.dy()).into(),
            },
            GestureEvent::Swipe(GestureSwipeEvent::End(event)) => Gesture::SwipeEnd {
                cancelled: event.cancelled(),
            },
            GestureEvent::Pinch(GesturePinchEvent::Begin(event)) => Gesture::PinchBegin {
                fingers: event.finger_count().cast_unsigned(),
            },
            GestureEvent::Pinch(GesturePinchEvent::Update(event)) => Gesture::PinchUpdate {
                delta: (event.dx(), event.dy()).into(),
                scale: event.scale(),
                rotation: event.angle_delta(),
            },
            GestureEvent::Pinch(GesturePinchEvent::End(event)) => Gesture::PinchEnd {
                cancelled: event.cancelled(),
            },
            GestureEvent::Hold(GestureHoldEvent::Begin(event)) => Gesture::HoldBegin {
                fingers: event.finger_count().cast_unsigned(),
            },
            GestureEvent::Hold(GestureHoldEvent::End(event)) => Gesture::HoldEnd {
                cancelled: event.cancelled(),
            },
            _ => return,
        };
        self.gesture(gesture, time);
    }

    pub(crate) fn touched_at(&self, across: (f64, f64)) -> Option<Point<f64, Logical>> {
        let output = self
            .built_in_output()
            .or_else(|| self.primary_output())
            .or_else(|| self.shell.outputs.first().cloned())?;
        let area = output_area(&output);
        let at = crate::rotation::touched_on(output.current_transform(), across, area.size);
        Some(at + area.loc.to_f64())
    }
}

#[expect(
    unsafe_code,
    reason = "libinput hands a device's udev device over only through an unsafe call"
)]
pub(crate) fn tablet_of(device: &Device) -> Tablet {
    // SAFETY: the udev device comes with a reference of its own to the udev
    // context libinput made it in, which is the one it is read from.
    let udev = unsafe { device.udev_device() };
    Tablet {
        name: device.name().into_owned(),
        usb_id: Some((device.id_product(), device.id_vendor())),
        syspath: udev.map(|udev| udev.syspath().to_owned()),
    }
}

fn axis_frame<E: PointerScrollEvent + PointerEventTrait + EventTrait>(
    event: &E,
    source: AxisSource,
    steps: impl Fn(LibinputAxis) -> Option<f64>,
) -> AxisFrame {
    let direction = if event.device().config_scroll_natural_scroll_enabled() {
        AxisRelativeDirection::Inverted
    } else {
        AxisRelativeDirection::Identical
    };
    let mut frame = AxisFrame::new(InputTime::from_micros(event.time_usec())).source(source);
    for (axis, along) in [
        (Axis::Horizontal, LibinputAxis::Horizontal),
        (Axis::Vertical, LibinputAxis::Vertical),
    ] {
        if !event.has_axis(along) {
            continue;
        }
        let amount = event.scroll_value(along);
        if amount != 0.0 {
            frame = frame
                .relative_direction(axis, direction)
                .value(axis, amount);
            if let Some(steps) = steps(along) {
                frame = frame.v120(axis, steps as i32);
            }
        } else if source == AxisSource::Finger {
            // Fingers lifted off the touchpad: kinetic scrolling may start.
            frame = frame.stop(axis);
        }
    }
    frame
}
