//! The monotonic clock, which frames, flips and presentation are timed by.

use std::time::{Duration, Instant};

use rustix::time::{ClockId, clock_gettime};

/// The clock clients are told presentation times are on.
pub const ID: ClockId = ClockId::Monotonic;

/// How long before a time that matters a thread wakes, to sleep the rest. A
/// sleep long enough for a CPU's deepest idle state wakes as late as leaving
/// it takes: on a mobile chip whose cluster powers down (~890 us declared exit
/// latency), one sleep in ten over 6 ms woke 0.75-1.2 ms late, and none under
/// 6 ms woke more than 0.45 ms late. The rest, this short, is slept in a
/// shallow state.
pub const WAKE_EARLY: Duration = Duration::from_millis(2);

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
