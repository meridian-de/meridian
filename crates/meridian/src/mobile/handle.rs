//! The gesture handle over the bottom edge of the Mobile display, where a
//! finger swiped up goes home or opens the app switcher. Apps put buttons
//! along their bottom edge and know nothing of the handle, so they end a
//! strip above the bottom, which is filled with the color along their
//! bottom edge, the handle drawn on it. It shows over home and in the
//! keys' empty strip too, light or dark by what is under it, fading from
//! one to the other. The strip's height and the handle's width are the
//! user's to set. A fullscreen
//! app has neither strip nor handle: the first finger from the edge brings
//! the handle back a while, and only one landing while it shows takes the
//! edge from the app.

use std::{
    sync::atomic::{AtomicI32, Ordering},
    time::{Duration, Instant},
};

use crate::{
    animation::{Animated, Spring, mix},
    geometry::{Logical, Rectangle},
    outputs::Output,
    scene::Id,
    shell::output_area,
    state::{Shell, State},
};

/// How tall the handle is.
pub const HEIGHT: f64 = 4.0;
const BROUGHT_BACK: Duration = Duration::from_secs(3);
/// How light what is under the handle is, of 255, past which it turns
/// dark, and below which light again: apart, so that what is under it
/// hovering about the middle does not make it flicker.
const TURNS_DARK: u8 = 140;
const TURNS_LIGHT: u8 = 115;
const LIGHT: [f32; 4] = [1.0, 1.0, 1.0, 0.9];
const DARK: [f32; 4] = [0.11, 0.11, 0.13, 0.9];

/// The handle as drawn.
#[derive(Debug)]
pub struct Handle {
    /// What it is known by from frame to frame.
    pub id: Id,
    on_light: bool,
    dark: Animated,
    brought_back: Option<Instant>,
}

impl Default for Handle {
    fn default() -> Self {
        Self {
            id: Id::new(),
            on_light: false,
            dark: Animated::at(0.0),
            brought_back: None,
        }
    }
}

impl Handle {
    /// Where it shows on `output`, `width` wide, in the layout: centered
    /// along the bottom, in the middle of the strip.
    pub fn area(output: &Output, width: f64) -> Rectangle<f64, Logical> {
        let whole = output_area(output).to_f64();
        let middle = whole.loc.y + whole.size.h - f64::from(room(output)) / 2.0;
        Rectangle::new(
            (
                whole.loc.x + (whole.size.w - width) / 2.0,
                middle - HEIGHT / 2.0,
            )
                .into(),
            (width, HEIGHT).into(),
        )
    }

    /// What of `output` is read for how light it is under the handle,
    /// `width` wide: as wide as the handle, the strip's height.
    pub fn read_area(output: &Output, width: f64) -> Rectangle<f64, Logical> {
        let whole = output_area(output).to_f64();
        let strip = f64::from(room(output));
        Rectangle::new(
            (
                whole.loc.x + (whole.size.w - width) / 2.0,
                whole.loc.y + whole.size.h - strip,
            )
                .into(),
            (width, strip).into(),
        )
    }

    pub fn color(&self, now: Instant) -> [f32; 4] {
        let dark = self.dark.value(now).clamp(0.0, 1.0);
        #[expect(clippy::cast_possible_truncation, reason = "channels from 0 to 1")]
        std::array::from_fn(|channel| {
            mix(f64::from(LIGHT[channel]), f64::from(DARK[channel]), dark) as f32
        })
    }

    /// Takes up `light`, how light what is under it is, of 255, fading to
    /// dark or light for it on `spring` from `now`: whether it turned.
    pub fn read(&mut self, light: u8, spring: Spring, now: Instant) -> bool {
        let on_light = if light >= TURNS_DARK {
            true
        } else if light <= TURNS_LIGHT {
            false
        } else {
            self.on_light
        };
        if std::mem::replace(&mut self.on_light, on_light) == on_light {
            return false;
        }
        self.dark = self.dark.toward(f64::from(u8::from(on_light)), spring, now);
        true
    }

    /// Whether it is still fading.
    pub fn fading(&self, now: Instant) -> bool {
        !self.dark.done(now)
    }

    /// Whether it was brought back over a fullscreen app and shows yet.
    pub fn brought_back(&self, now: Instant) -> bool {
        self.brought_back.is_some_and(|until| now < until)
    }
}

impl Shell {
    /// Whether the handle shows on `output` at `now`: on the Mobile display
    /// while it is on, but over a fullscreen app until brought back.
    pub fn handle_shows(&self, output: &Output, now: Instant) -> bool {
        room(output) > 0 && (!self.fullscreen_in_front(output) || self.handle.brought_back(now))
    }
}

#[derive(Debug, Default)]
struct Room(AtomicI32);

/// How much of the bottom of `output` the handle's strip takes.
pub fn room(output: &Output) -> i32 {
    output
        .user_data()
        .get::<Room>()
        .map_or(0, |room| room.0.load(Ordering::Relaxed))
}

impl State {
    pub(crate) fn set_handle_rooms(&self) -> Vec<Output> {
        let mobile = self.mobile_output();
        self.shell
            .outputs
            .iter()
            .filter(|&output| {
                let height = mobile
                    .as_ref()
                    .filter(|&mobile| mobile == output)
                    .and(self.shell.desktop.behaviour.gesture_handle)
                    .map_or(0, |handle| handle.room);
                output.user_data().insert_if_missing(Room::default);
                output
                    .user_data()
                    .get::<Room>()
                    .is_some_and(|room| room.0.swap(height, Ordering::Relaxed) != height)
            })
            .cloned()
            .collect()
    }

    pub(crate) fn keep_handle_rooms(&mut self) {
        for output in self.set_handle_rooms() {
            self.layers_changed(&output);
        }
    }

    pub(crate) fn bring_handle_back(&mut self, output: &Output) -> bool {
        let now = Instant::now();
        if self.mobile_output().as_ref() != Some(output)
            || !self.shell.fullscreen_in_front(output)
            || self.shell.handle.brought_back(now)
        {
            return false;
        }
        let until = now + BROUGHT_BACK;
        self.shell.handle.brought_back = Some(until);
        self.timed_wake = Some(self.timed_wake.map_or(until, |at| at.min(until)));
        self.queue_frame();
        true
    }
}
