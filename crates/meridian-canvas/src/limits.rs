//! How far each value may go, and how much a canvas may hold. Coordinates
//! stay well inside what an output's pixels can be counted in, so nothing
//! the compositor works out from them overflows.

/// The largest a coordinate, length, translation or radius may be either
/// way, in logical pixels.
pub const COORDINATE: f32 = 1.0e6;
/// The largest a surface may be a side, in logical pixels.
pub const SIZE: u32 = 1_000_000;
/// The largest a group's scale may be; it is never negative.
pub const SCALE: f32 = 1.0e3;
/// The furthest a group may be turned either way, in degrees.
pub const TURN: f32 = 3600.0;
/// The widest blur, of a group's filter or of a shadow, in logical pixels.
pub const BLUR: f32 = 1.0e3;
/// The most a filter multiplies brightness or saturation by.
pub const FILTER_FACTOR: f32 = 100.0;
/// The most frost glass may have.
pub const FROST: u8 = 6;
/// The widest an image's blocks may be, in its pixels.
pub const BLOCKS: u8 = 16;
/// The largest text, in logical pixels.
pub const FONT_SIZE: f32 = 4096.0;
/// The furthest synthetic oblique skew may lean either way, in degrees.
pub const SKEW: f32 = 85.0;
/// The widest stroke, and the largest miter limit.
pub const STROKE_WIDTH: f32 = 1.0e4;
pub const MITER_LIMIT: f32 = 1.0e3;
/// The longest a spring may take, in seconds.
pub const SPRING_RESPONSE: f32 = 10.0;
/// The longest one leap may take, in seconds.
pub const LEAP_PERIOD: f32 = 10.0;
/// The longest a sweep may take to cross or wait at an end, in seconds.
pub const SWEEP_TIME: f32 = 600.0;
/// The highest frequency of a wave's sine, in radians a second, and the
/// furthest its phase may be given.
pub const WAVE_FREQUENCY: f32 = 1.0e3;
pub const WAVE_PHASE: f32 = 1.0e3;
/// The fastest a decay may slow, per second.
pub const DECAY_RATE: f32 = 1.0e3;
/// The slowest a decay may slow, per second: played at a quarter of its
/// speed, the slowest pace, it still comes near enough to end in about
/// 46 minutes, a time an `Instant` can hold.
pub const MIN_DECAY_RATE: f32 = 0.01;
/// The longest before its commit a finger may have put a followed
/// channel where it goes, in seconds.
pub const FOLLOWED_AGO: f32 = 1.0;
/// The fastest an animation may start, per second.
pub const VELOCITY: f32 = 1.0e7;

/// The most nodes a canvas may hold.
pub const NODES: usize = 1 << 16;
/// The most children a group may have.
pub const CHILDREN: usize = 4096;
/// The most groups above a group given children, itself included. A tree
/// put together from the bottom up may grow deeper; what lies deeper than
/// this many groups is not drawn.
pub const DEPTH: usize = 128;
/// The most glyphs one text may have.
pub const GLYPHS: usize = 1 << 16;
/// The most elements one path may have.
pub const PATH_ELEMENTS: usize = 1 << 16;
/// The most dash lengths a stroke may have.
pub const DASHES: usize = 32;
/// The most shadows a group may cast.
pub const SHADOWS: usize = 4;
/// The longest an icon's name may be, in bytes, and the most names it has.
pub const ICON_NAME: usize = 255;
pub const ICON_NAMES: usize = 8;

/// Whether `name` is one an icon theme can have: looked up as a file name,
/// it is no longer than [`ICON_NAME`], does not start with a dot, and has
/// only letters, digits and `-_.+`.
#[must_use]
pub fn icon_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= ICON_NAME
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.+".contains(&byte))
}

/// The most bytes of edits a commit may carry.
pub const EDIT_BYTES: usize = 16 << 20;
