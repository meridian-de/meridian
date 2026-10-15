//! Events from the input devices a backend reads, handed to the seat.

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, Device, DeviceCapability, Event,
        GestureBeginEvent, GestureEndEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent,
        InputBackend, InputEvent, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
        PointerMotionEvent, Switch, SwitchState, SwitchToggleEvent, TouchEvent,
    },
    input::{pointer::AxisFrame, tablet::TabletDescriptor},
    utils::{Logical, Point},
};

use crate::{
    eis::DETENT, gestures::Gesture, keyboard::KeyOrigin, shell::output_area, state::State,
};

impl State {
    #[expect(
        dead_code,
        reason = "used by the display backend, which returns with Meridian's own KMS path"
    )]
    pub(crate) fn process_input<B: InputBackend>(&mut self, event: InputEvent<B>) {
        match event {
            InputEvent::DeviceAdded { device } => {
                self.devices
                    .push((device.id(), crate::requests::device_info(&device)));
                if device.has_capability(DeviceCapability::Touch) {
                    self.add_touchscreen();
                }
                if device.has_capability(DeviceCapability::TabletTool) {
                    self.add_tablet(&TabletDescriptor::from(&device));
                }
            }
            InputEvent::DeviceRemoved { device } => {
                self.devices.retain(|(id, _)| *id != device.id());
                if device.has_capability(DeviceCapability::Touch) {
                    self.remove_touchscreen();
                }
                if device.has_capability(DeviceCapability::TabletTool) {
                    self.remove_tablet(&TabletDescriptor::from(&device));
                }
            }
            InputEvent::Keyboard { event } => {
                self.key(
                    event.key_code(),
                    event.state(),
                    event.time(),
                    KeyOrigin::Local,
                );
            }
            InputEvent::PointerMotion { event } => {
                self.pointer_moved_by(event.delta(), event.delta_unaccel(), event.time());
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let bounds = self.layout_bounds();
                let at = event.position_transformed(bounds.size) + bounds.loc.to_f64();
                self.pointer_moved(at, event.time());
            }
            InputEvent::PointerButton { event } => {
                self.pointer_button(event.button_code(), event.state(), event.time());
            }
            InputEvent::PointerAxis { event } => self.pointer_scrolled(axis_frame::<B>(&event)),
            InputEvent::TouchDown { event } => {
                if let Some(at) = self.touched_at::<B, _>(&event) {
                    self.touch_down(finger(event.slot()), at, event.time());
                }
            }
            InputEvent::TouchMotion { event } => {
                if let Some(at) = self.touched_at::<B, _>(&event) {
                    self.touch_moved(finger(event.slot()), at, event.time());
                }
            }
            InputEvent::TouchUp { event } => self.touch_up(finger(event.slot()), event.time()),
            InputEvent::TouchCancel { event } => self.touch_cancelled(finger(event.slot())),
            InputEvent::TouchFrame { .. } => self.touch_frame(),
            InputEvent::GestureSwipeBegin { event } => {
                let fingers = event.fingers();
                self.gesture(Gesture::SwipeBegin { fingers }, event.time());
            }
            InputEvent::GestureSwipeUpdate { event } => {
                let delta = GestureSwipeUpdateEvent::delta(&event);
                self.gesture(Gesture::SwipeUpdate { delta }, event.time());
            }
            InputEvent::GestureSwipeEnd { event } => {
                let cancelled = event.cancelled();
                self.gesture(Gesture::SwipeEnd { cancelled }, event.time());
            }
            InputEvent::GesturePinchBegin { event } => {
                let fingers = event.fingers();
                self.gesture(Gesture::PinchBegin { fingers }, event.time());
            }
            InputEvent::GesturePinchUpdate { event } => {
                let gesture = Gesture::PinchUpdate {
                    delta: GesturePinchUpdateEvent::delta(&event),
                    scale: event.scale(),
                    rotation: event.rotation(),
                };
                self.gesture(gesture, event.time());
            }
            InputEvent::GesturePinchEnd { event } => {
                let cancelled = event.cancelled();
                self.gesture(Gesture::PinchEnd { cancelled }, event.time());
            }
            InputEvent::GestureHoldBegin { event } => {
                let fingers = event.fingers();
                self.gesture(Gesture::HoldBegin { fingers }, event.time());
            }
            InputEvent::GestureHoldEnd { event } => {
                let cancelled = event.cancelled();
                self.gesture(Gesture::HoldEnd { cancelled }, event.time());
            }
            InputEvent::SwitchToggle { event } if event.switch() == Some(Switch::TabletMode) => {
                let device = event.device().id();
                self.tablet_switch_toggled(&device, event.state() == SwitchState::On);
            }
            event @ (InputEvent::TabletToolProximity { .. }
            | InputEvent::TabletToolAxis { .. }
            | InputEvent::TabletToolTip { .. }
            | InputEvent::TabletToolButton { .. }) => self.pen_input(event),
            _ => {}
        }
    }

    pub(crate) fn touched_at<B: InputBackend, E: AbsolutePositionEvent<B>>(
        &self,
        event: &E,
    ) -> Option<Point<f64, Logical>> {
        let output = self
            .built_in_output()
            .or_else(|| self.primary_output())
            .or_else(|| self.shell.outputs.first().cloned())?;
        let area = output_area(&output);
        let across = event.position_transformed((1, 1).into());
        let at = crate::rotation::touched_on(
            output.current_transform(),
            (across.x, across.y),
            area.size,
        );
        Some(at + area.loc.to_f64())
    }
}

fn finger(slot: smithay::backend::input::TouchSlot) -> u32 {
    u32::try_from(i32::from(slot)).unwrap_or(0)
}

fn axis_frame<B: InputBackend>(event: &B::PointerAxisEvent) -> AxisFrame {
    let source = event.source();
    let mut frame = AxisFrame::new(event.time()).source(source);
    for axis in [Axis::Horizontal, Axis::Vertical] {
        let steps = event.amount_v120(axis);
        let amount = event
            .amount(axis)
            .unwrap_or_else(|| steps.unwrap_or(0.0) / 120.0 * DETENT);
        if amount != 0.0 {
            frame = frame
                .relative_direction(axis, event.relative_direction(axis))
                .value(axis, amount);
            if let Some(steps) = steps {
                frame = frame.v120(axis, steps as i32);
            }
        } else if source == AxisSource::Finger && event.amount(axis) == Some(0.0) {
            // Fingers lifted off the touchpad: kinetic scrolling may start.
            frame = frame.stop(axis);
        }
    }
    frame
}
