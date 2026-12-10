//! The device's vibration motor, felt as a person uses what the toolkit
//! draws, where the compositor has one.

use wayland_client::{Connection, Dispatch, QueueHandle};

use crate::{
    display::{Display, Heard},
    protocol::haptics::meridian_haptics_v1::{self, MeridianHapticsV1},
};

/// What the motor is made to feel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Haptic {
    /// A long press took hold.
    Press,
    /// A gesture passed the point where it acts.
    Edge,
    /// An on-screen key went down.
    Key,
    /// A switch or tile turned, or a slider reached an end.
    Control,
    Notification,
    /// A call or an alarm.
    Urgent,
}

impl Display {
    /// Whether the device has a vibration motor, as far as the compositor
    /// told.
    pub fn motor(&self) -> bool {
        self.0.heard.borrow().motor
    }

    /// Calls `changed` with whether there is a motor each time that
    /// changes.
    pub fn on_motor(&self, changed: impl Fn(bool) + 'static) {
        self.0.motor_changed.borrow_mut().push(Box::new(changed));
    }

    /// Has the motor felt as `feel`, where there is one and its kind is on.
    pub fn feel(&self, feel: Haptic) {
        if let Some(haptics) = &self.0.heard.borrow().haptics {
            haptics.feel(match feel {
                Haptic::Press => meridian_haptics_v1::Feel::Press,
                Haptic::Edge => meridian_haptics_v1::Feel::Edge,
                Haptic::Key => meridian_haptics_v1::Feel::Key,
                Haptic::Control => meridian_haptics_v1::Feel::Control,
                Haptic::Notification => meridian_haptics_v1::Feel::Notification,
                Haptic::Urgent => meridian_haptics_v1::Feel::Urgent,
            });
            self.flush();
        }
    }

    /// Stops an urgent feel playing and its pulses still to come.
    pub fn stop_feeling(&self) {
        if let Some(haptics) = &self.0.heard.borrow().haptics {
            haptics.stop();
            self.flush();
        }
    }
}

impl Dispatch<MeridianHapticsV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianHapticsV1,
        event: meridian_haptics_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let meridian_haptics_v1::Event::Motor { present } = event else {
            return;
        };
        let present = present != 0;
        heard.motor_changed |= heard.motor != present;
        heard.motor = present;
    }
}
