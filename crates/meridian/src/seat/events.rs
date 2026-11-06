//! What input comes as: when it happened, keys and buttons going down and
//! up, and scrolling.

use std::time::{Duration, Instant};

use rustix::time::{ClockId, clock_gettime};
use wayland_server::protocol::wl_pointer;

/// When input happened, on the monotonic clock libinput and libei stamp
/// their events with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InputTime(u64);

impl InputTime {
    /// Now, for input Meridian makes up itself.
    pub fn now() -> Self {
        let now = clock_gettime(ClockId::Monotonic);
        Self(now.tv_sec.unsigned_abs() * 1_000_000 + now.tv_nsec.unsigned_abs() / 1000)
    }

    pub fn from_millis(millis: u32) -> Self {
        Self(u64::from(millis) * 1000)
    }

    pub fn from_micros(micros: u64) -> Self {
        Self(micros)
    }

    /// In milliseconds, wrapping as Wayland's 32 bits of them do.
    pub fn millis(self) -> u32 {
        (self.0 / 1000) as u32
    }

    pub fn micros(self) -> u64 {
        self.0
    }

    /// The same time as an `Instant`, which counts the same clock.
    pub fn instant(self) -> Instant {
        let ago = Duration::from_micros(Self::now().0.saturating_sub(self.0));
        let now = Instant::now();
        now.checked_sub(ago).unwrap_or(now)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyState {
    Released,
    Pressed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonState {
    Released,
    Pressed,
}

impl From<ButtonState> for wl_pointer::ButtonState {
    fn from(state: ButtonState) -> Self {
        match state {
            ButtonState::Released => Self::Released,
            ButtonState::Pressed => Self::Pressed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Axis {
    Horizontal,
    Vertical,
}

impl From<Axis> for wl_pointer::Axis {
    fn from(axis: Axis) -> Self {
        match axis {
            Axis::Horizontal => Self::HorizontalScroll,
            Axis::Vertical => Self::VerticalScroll,
        }
    }
}

/// What scrolled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AxisSource {
    Wheel,
    Finger,
    Continuous,
    WheelTilt,
}

impl From<AxisSource> for wl_pointer::AxisSource {
    fn from(source: AxisSource) -> Self {
        match source {
            AxisSource::Wheel => Self::Wheel,
            AxisSource::Finger => Self::Finger,
            AxisSource::Continuous => Self::Continuous,
            AxisSource::WheelTilt => Self::WheelTilt,
        }
    }
}

/// Whether content scrolls the way the fingers go, as with natural
/// scrolling, or the other way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AxisRelativeDirection {
    #[default]
    Identical,
    Inverted,
}

impl From<AxisRelativeDirection> for wl_pointer::AxisRelativeDirection {
    fn from(direction: AxisRelativeDirection) -> Self {
        match direction {
            AxisRelativeDirection::Identical => Self::Identical,
            AxisRelativeDirection::Inverted => Self::Inverted,
        }
    }
}

/// One frame of scrolling, across and down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisFrame {
    pub source: Option<AxisSource>,
    pub relative_direction: (AxisRelativeDirection, AxisRelativeDirection),
    pub time: InputTime,
    /// How far, in logical pixels.
    pub axis: (f64, f64),
    /// How far in wheel detents, 120 to one.
    pub v120: Option<(i32, i32)>,
    /// The fingers left the touchpad, on that axis.
    pub stop: (bool, bool),
}

impl AxisFrame {
    pub fn new(time: InputTime) -> Self {
        Self {
            source: None,
            relative_direction: Default::default(),
            time,
            axis: (0.0, 0.0),
            v120: None,
            stop: (false, false),
        }
    }

    #[must_use]
    pub fn source(mut self, source: AxisSource) -> Self {
        self.source = Some(source);
        self
    }

    #[must_use]
    pub fn value(mut self, axis: Axis, value: f64) -> Self {
        match axis {
            Axis::Horizontal => self.axis.0 = value,
            Axis::Vertical => self.axis.1 = value,
        }
        self
    }

    #[must_use]
    pub fn v120(mut self, axis: Axis, steps: i32) -> Self {
        let (across, down) = self.v120.get_or_insert((0, 0));
        match axis {
            Axis::Horizontal => *across = steps,
            Axis::Vertical => *down = steps,
        }
        self
    }

    #[must_use]
    pub fn stop(mut self, axis: Axis) -> Self {
        match axis {
            Axis::Horizontal => self.stop.0 = true,
            Axis::Vertical => self.stop.1 = true,
        }
        self
    }

    #[must_use]
    pub fn relative_direction(mut self, axis: Axis, direction: AxisRelativeDirection) -> Self {
        match axis {
            Axis::Horizontal => self.relative_direction.0 = direction,
            Axis::Vertical => self.relative_direction.1 = direction,
        }
        self
    }
}
