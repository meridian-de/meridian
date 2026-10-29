//! The monotonic clock, which frames, flips and presentation are timed by.

use std::time::{Duration, Instant};

use rustix::time::{ClockId, clock_gettime};

/// The clock clients are told presentation times are on.
pub const ID: ClockId = ClockId::Monotonic;

pub fn now() -> Duration {
    let now = clock_gettime(ID);
    Duration::new(now.tv_sec.cast_unsigned(), now.tv_nsec as u32)
}

/// `at` on the monotonic clock.
pub fn of(at: Instant) -> Duration {
    let (now, clock) = (Instant::now(), now());
    match at.checked_duration_since(now) {
        Some(ahead) => clock + ahead,
        None => clock.saturating_sub(now - at),
    }
}
