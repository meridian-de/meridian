//! Meridian's own animations run on the springs the compositor's do, at
//! the speed set in the motion settings: what is timed here instead is at
//! speed 1.

use std::time::Duration;

use gio::prelude::*;
use meridian_motion::Spring;

/// A schema's settings, or none when it is not installed.
pub fn settings_if_installed(id: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(id, true)?;
    Some(gio::Settings::new(id))
}

/// Whether `settings` has `key`, which older schemas may lack.
pub fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

thread_local! {
    static APPEARANCE: Option<gio::Settings> = settings_if_installed("org.meridian.appearance");
}

/// `org.meridian.appearance`, when it is installed.
pub fn appearance() -> Option<gio::Settings> {
    APPEARANCE.with(Clone::clone)
}

/// How fast meridian's animations run, 1 as they are made.
pub fn speed() -> f64 {
    let (slowest, fastest) = meridian_config::groups::Motion::SPEED.into_inner();
    crate::config::get::<meridian_config::groups::Motion>()
        .speed
        .clamp(slowest, fastest)
}

/// How long what goes on `spring` still shows: next to nothing of it is
/// left once its response is up.
pub fn lingers(spring: Spring) -> Duration {
    Duration::from_secs_f64(spring.at_speed(speed()).response)
}

/// `msec` at the speed of meridian's animations.
pub fn at_speed(msec: u32) -> u32 {
    (f64::from(msec) / speed().max(0.01)).round() as u32
}
