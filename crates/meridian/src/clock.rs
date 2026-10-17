//! The monotonic clock, which frames, flips and presentation are timed by.

use std::time::Duration;

use rustix::time::{ClockId, clock_gettime};

/// The clock clients are told presentation times are on.
pub const ID: ClockId = ClockId::Monotonic;

pub fn now() -> Duration {
    let now = clock_gettime(ID);
    Duration::new(now.tv_sec.cast_unsigned(), now.tv_nsec as u32)
}
