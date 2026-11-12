//! The button that turns a held display once. With the rotation lock on
//! and an app in front, the device turning offers it for a few seconds in
//! the bottom corner of the app's room, until the device is turned back;
//! a tap turns the display as the device is, the lock staying on and
//! holding it there.

use std::time::{Duration, Instant};

use super::Orientation;
use crate::{
    geometry::{Logical, Point, Rectangle, Transform},
    layers::usable_area,
    outputs::Output,
    render::CardIds,
    scene::Id,
    state::State,
};

const OFFERED_FOR: Duration = Duration::from_secs(5);
/// How wide the round button is, and how far in from the corner.
pub const SIZE: f64 = 48.0;
const INSET: f64 = 16.0;
/// Its icon's size and name.
pub const ICON: f64 = 24.0;
pub const ICON_NAME: &str = "rotation-allowed-symbolic";

#[derive(Debug, Default)]
pub struct RotateButton {
    pub ids: CardIds,
    pub icon: Id,
    offer: Option<Offer>,
}

#[derive(Debug)]
struct Offer {
    output: Output,
    transform: Transform,
    until: Instant,
}

impl RotateButton {
    /// Where it shows on `output` at `now`, if it is offered there.
    pub fn shown(&self, output: &Output, now: Instant) -> Option<Rectangle<f64, Logical>> {
        self.offer
            .as_ref()
            .filter(|offer| &offer.output == output && now < offer.until)
            .map(|offer| area(&offer.output))
    }

    pub(super) fn withdraw(&mut self) {
        self.offer = None;
    }
}

fn area(output: &Output) -> Rectangle<f64, Logical> {
    let room = usable_area(output).to_f64();
    Rectangle::new(
        (
            room.loc.x + room.size.w - INSET - SIZE,
            room.loc.y + room.size.h - INSET - SIZE,
        )
            .into(),
        (SIZE, SIZE).into(),
    )
}

impl State {
    pub(super) fn app_in_front(&self, output: &Output) -> bool {
        if self.mobile_output().as_ref() == Some(output) {
            !self.held_upright(output)
        } else {
            !self.locked() && self.front_on(&output.name()).is_some()
        }
    }

    pub(super) fn offer_rotation(&mut self, orientation: Orientation) {
        let transform = orientation.transform();
        let output = self
            .turning_output()
            .filter(|output| self.app_in_front(output) && output.current_transform() != transform);
        let Some(output) = output else {
            self.shell.rotate_button.withdraw();
            self.queue_frame();
            return;
        };
        let until = Instant::now() + OFFERED_FOR;
        self.shell.rotate_button.offer = Some(Offer {
            output,
            transform,
            until,
        });
        self.timed_wake = Some(self.timed_wake.map_or(until, |at| at.min(until)));
        self.queue_frame();
    }

    pub(crate) fn press_rotate_button(&mut self, at: Point<f64, Logical>) -> bool {
        let now = Instant::now();
        let Some(offer) = self
            .shell
            .rotate_button
            .offer
            .take_if(|offer| now < offer.until && area(&offer.output).contains(at))
        else {
            return false;
        };
        self.turn_display(&offer.output, offer.transform);
        true
    }
}
