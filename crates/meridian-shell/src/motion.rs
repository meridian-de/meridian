//! Meridian's own animations run on the springs the compositor's do, at
//! the speed set in the motion settings: what is timed here instead is at
//! speed 1.

use std::time::{Duration, Instant};

use meridian_motion::{Animated, Spring};

/// How fast meridian's animations run, 1 as they are made.
pub fn speed() -> f64 {
    crate::config::get::<meridian_config::groups::Motion>().speed
}

/// How long what goes on `spring` still shows: next to nothing of it is
/// left once its response is up.
pub fn lingers(spring: Spring) -> Duration {
    Duration::from_secs_f64(spring.at_speed(speed()).response)
}

/// How long a transition on `spring` takes to come to rest at the configured
/// animation speed, or zero when animations are turned off.
pub fn settles(spring: Spring) -> Duration {
    let motion = crate::config::get::<meridian_config::groups::Motion>();
    if !motion.animations {
        return Duration::ZERO;
    }
    let now = Instant::now();
    let fade = Animated::at(1.0).toward(0.0, spring.at_speed(motion.speed), now);
    fade.ends().saturating_duration_since(now)
}

/// `msec` at the speed of meridian's animations.
pub fn at_speed(msec: u32) -> u32 {
    (f64::from(msec) / speed().max(0.01)).round() as u32
}
