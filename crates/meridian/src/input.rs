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
        tablet::{Tablet, UsbId},
    },
    shell::output_area,
    state::State,
};

impl State {
    pub(crate) fn process_input(&mut self, event: Event) {
        // A stream has the session: what is touched here only wakes the lock.
        if self.stream_session.is_some()
            && matches!(
                event,
                Event::Pointer(_) | Event::Touch(_) | Event::Gesture(_) | Event::Tablet(_)
            )
        {
            self.input_at_pc();
            return;
        }
        match event {
            Event::Device(DeviceEvent::Added(added)) => self.device_added(&added.device()),
            Event::Device(DeviceEvent::Removed(removed)) => self.device_removed(&removed.device()),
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
            Event::Tablet(event) => self.pen_input(event),
            Event::Switch(SwitchEvent::Toggle(event)) => {
                self.switch_input(event.switch(), event.switch_state());
            }
            _ => {}
        }
    }

    fn switch_input(&mut self, switch: Option<Switch>, state: SwitchState) {
        if switch == Some(Switch::Lid) && state == SwitchState::Off {
            if self.stream_session.is_some() {
                self.input_at_pc();
            } else {
                self.seat_used();
            }
        }
    }

    fn pointer_input(&mut self, event: PointerEvent) {
        self.pointer_device_used();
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
        let at =
            crate::sensors::rotation::touched_on(output.current_transform(), across, area.size);
        Some(at + area.loc.to_f64())
    }
}

impl State {
    pub(crate) fn set_touch_input(&mut self, touch: bool) {
        if self.touch_input == touch {
            return;
        }
        self.touch_input = touch;
        self.tell_input_mode(touch);
    }

    pub(crate) fn add_pointer_device(&mut self) {
        self.pointer_devices += 1;
        if !self.input_mode_explicit {
            self.set_touch_input(false);
        }
    }

    pub(crate) fn remove_pointer_device(&mut self) {
        self.pointer_devices = self.pointer_devices.saturating_sub(1);
        if self.pointer_devices == 0 {
            if self.touchscreens > 0 {
                self.set_touch_input(true);
            } else {
                self.input_mode_explicit = false;
            }
        }
    }

    pub(crate) fn device_added(&mut self, device: &Device) {
        self.devices.push((
            device.sysname().to_owned(),
            crate::requests::device_info(device),
        ));
        if device.has_capability(DeviceCapability::Pointer) {
            self.add_pointer_device();
        }
        if device.has_capability(DeviceCapability::Touch) {
            self.add_touchscreen();
        }
        if device.has_capability(DeviceCapability::TabletTool) {
            self.add_tablet(&tablet_of(device));
        }
    }

    pub(crate) fn device_removed(&mut self, device: &Device) {
        self.devices.retain(|(id, _)| id != device.sysname());
        if device.has_capability(DeviceCapability::Pointer) {
            self.remove_pointer_device();
        }
        if device.has_capability(DeviceCapability::Touch) {
            self.remove_touchscreen();
        }
        if device.has_capability(DeviceCapability::TabletTool) {
            self.remove_tablet(&tablet_of(device), InputTime::now());
        }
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
        usb_id: Some(UsbId {
            vendor: device.id_vendor(),
            product: device.id_product(),
        }),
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

#[cfg(test)]
mod tests {
    use calloop::EventLoop;

    use super::*;
    use crate::{
        config::{BackendKind, Config, SettingsSource},
        geometry::Size,
        outputs::Output,
        stream_session::Wanted,
    };

    fn headless_state() -> (EventLoop<'static, State>, State, Output) {
        let mut event_loop = EventLoop::try_new().expect("event loop");
        let config = Config {
            backend: BackendKind::Headless { outputs: 1 },
            output_size: Some(Size::from((64, 48))),
            settings: SettingsSource::Fixed,
            ..Config::default()
        };
        let state = State::new(&config, &mut event_loop, false).expect("headless state");
        let output = state.shell.outputs[0].clone();
        (event_loop, state, output)
    }

    #[test]
    fn lid_open_wakes_dark_outputs_while_lid_close_leaves_them_dark() {
        let (_loop, mut state, output) = headless_state();
        state.set_lit(&output, false);
        assert!(!state.lit(&output));

        state.switch_input(Some(Switch::Lid), SwitchState::On);
        assert!(
            !state.lit(&output),
            "lid close should leave dark output off"
        );

        state.switch_input(Some(Switch::TabletMode), SwitchState::Off);
        assert!(
            !state.lit(&output),
            "tablet mode switch should leave dark output off"
        );

        state.switch_input(Some(Switch::Lid), SwitchState::Off);
        assert!(state.lit(&output), "lid open should wake dark output");
    }

    #[test]
    fn lid_open_during_stream_wakes_pc_lock_without_lid_close_doing_so() {
        let (_loop, mut state, _output) = headless_state();
        state
            .take_session(Wanted {
                size: (1280, 720).into(),
                millihertz: 60_000,
                scale: 1.0,
            })
            .expect("stream session");

        state.switch_input(Some(Switch::Lid), SwitchState::On);
        assert!(
            !state
                .stream_session
                .as_ref()
                .expect("stream session")
                .awake(),
            "lid close should not wake PC lock"
        );

        state.switch_input(Some(Switch::Lid), SwitchState::Off);
        assert!(
            state
                .stream_session
                .as_ref()
                .expect("stream session")
                .awake(),
            "lid open should wake PC lock during stream"
        );
    }

    #[test]
    fn touch_input_follows_device_hotplug_and_explicit_input() {
        let (_loop, mut state, _output) = headless_state();
        assert!(!state.touch_input);

        // Touchscreen without a physical pointer initializes touch mode.
        state.add_touchscreen();
        assert!(state.touch_input);

        // Adding a pointer during startup enumeration (before explicit touch)
        // resets to pointer mode regardless of udev order.
        state.add_pointer_device();
        assert!(!state.touch_input);

        // Explicit touch switches to touch mode; hotplugging another pointer
        // keeps touch mode until the pointer is actually used.
        state.touch_down(0, (10.0, 10.0).into(), InputTime::now());
        state.touch_up(0, InputTime::now());
        assert!(state.touch_input);

        state.add_pointer_device();
        assert!(state.touch_input);

        state.pointer_device_used();
        assert!(!state.touch_input);

        // Removing all pointer devices while a touchscreen remains returns to touch mode.
        state.remove_pointer_device();
        assert!(!state.touch_input);
        state.remove_pointer_device();
        assert!(state.touch_input);

        // Removing the last touchscreen leaves touch mode.
        state.remove_touchscreen();
        assert!(!state.touch_input);
    }
}
