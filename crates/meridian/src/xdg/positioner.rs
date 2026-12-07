//! `xdg_positioner`: where a popup goes against its parent, and how it moves
//! to stay within an area.

use std::sync::Mutex;

use wayland_protocols::xdg::shell::server::xdg_positioner::{
    self, Anchor, ConstraintAdjustment, Gravity, XdgPositioner,
};
use wayland_server::{Client, DataInit, DisplayHandle, Resource, WEnum};

use crate::{
    dispatch::Requests,
    geometry::{Logical, Point, Rectangle, Size},
    serial::Serial,
    state::State,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Side {
    #[default]
    Middle,
    Start,
    End,
}

impl Side {
    fn flipped(self) -> Self {
        match self {
            Self::Middle => Self::Middle,
            Self::Start => Self::End,
            Self::End => Self::Start,
        }
    }
}

fn sides(value: u32) -> Option<(Side, Side)> {
    use Side::{End, Middle, Start};
    // Anchor and gravity number their edges alike.
    Some(match value {
        0 => (Middle, Middle),
        1 => (Middle, Start),
        2 => (Middle, End),
        3 => (Start, Middle),
        4 => (End, Middle),
        5 => (Start, Start),
        6 => (Start, End),
        7 => (End, Start),
        8 => (End, End),
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    X,
    Y,
}

impl Axis {
    fn of(self, rect: Rectangle<i32, Logical>) -> (i64, i64) {
        match self {
            Self::X => (rect.loc.x.into(), rect.size.w.into()),
            Self::Y => (rect.loc.y.into(), rect.size.h.into()),
        }
    }

    fn pick<T>(self, (x, y): (T, T)) -> T {
        match self {
            Self::X => x,
            Self::Y => y,
        }
    }

    fn flip(self) -> ConstraintAdjustment {
        match self {
            Self::X => ConstraintAdjustment::FlipX,
            Self::Y => ConstraintAdjustment::FlipY,
        }
    }

    fn slide(self) -> ConstraintAdjustment {
        match self {
            Self::X => ConstraintAdjustment::SlideX,
            Self::Y => ConstraintAdjustment::SlideY,
        }
    }

    fn resize(self) -> ConstraintAdjustment {
        match self {
            Self::X => ConstraintAdjustment::ResizeX,
            Self::Y => ConstraintAdjustment::ResizeY,
        }
    }
}

/// What a client set on a positioner, copied as a popup is made or moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Positioner {
    size: Size<i32, Logical>,
    /// From the parent's window geometry.
    pub anchor_rect: Rectangle<i32, Logical>,
    anchor_rect_set: bool,
    anchor: (Side, Side),
    gravity: (Side, Side),
    adjustment: ConstraintAdjustment,
    offset: Point<i32, Logical>,
    /// To be placed again as what it was placed by changes.
    pub reactive: bool,
    parent_size: Option<(i32, i32)>,
    parent_configure: Option<Serial>,
}

impl Default for Positioner {
    fn default() -> Self {
        Self {
            size: Size::default(),
            anchor_rect: Rectangle::default(),
            anchor_rect_set: false,
            anchor: (Side::Middle, Side::Middle),
            gravity: (Side::Middle, Side::Middle),
            adjustment: ConstraintAdjustment::empty(),
            offset: Point::default(),
            reactive: false,
            parent_size: None,
            parent_configure: None,
        }
    }
}

impl Positioner {
    pub(super) fn complete(&self) -> bool {
        self.size.w > 0 && self.size.h > 0 && self.anchor_rect_set
    }

    /// Where the popup goes, from the parent's window geometry, before it
    /// is kept within anything.
    pub fn geometry(&self) -> Rectangle<i32, Logical> {
        self.placed(|axis| self.start(axis, axis.pick(self.anchor), axis.pick(self.gravity)))
    }

    /// Where the popup goes to stay within `area`, both from the parent's
    /// window geometry, moved as the client allows: flipped, then slid,
    /// then shrunk, each axis on its own.
    pub fn within(&self, area: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        let x = self.within_on(Axis::X, Axis::X.of(area));
        let y = self.within_on(Axis::Y, Axis::Y.of(area));
        Rectangle::new(
            (clamped(x.0), clamped(y.0)).into(),
            (clamped(x.1), clamped(y.1)).into(),
        )
    }

    fn placed(&self, start: impl Fn(Axis) -> i64) -> Rectangle<i32, Logical> {
        Rectangle::new(
            (clamped(start(Axis::X)), clamped(start(Axis::Y))).into(),
            self.size,
        )
    }

    fn start(&self, axis: Axis, anchor: Side, gravity: Side) -> i64 {
        let (rect_start, rect_length) = axis.of(self.anchor_rect);
        let length = i64::from(axis.pick((self.size.w, self.size.h)));
        let point = rect_start
            + match anchor {
                Side::Start => 0,
                Side::End => rect_length,
                Side::Middle => rect_length / 2,
            };
        point + i64::from(axis.pick((self.offset.x, self.offset.y)))
            - match gravity {
                Side::Start => length,
                Side::End => 0,
                Side::Middle => length / 2,
            }
    }

    fn within_on(&self, axis: Axis, (area_start, area_length): (i64, i64)) -> (i64, i64) {
        // How far each end sticks out of the area; at most 0 when inside.
        let out = |start: i64, length: i64| {
            (
                area_start - start,
                start + length - (area_start + area_length),
            )
        };
        let constrained = |start: i64, length: i64| {
            let (before, after) = out(start, length);
            before > 0 || after > 0
        };
        let mut gravity = axis.pick(self.gravity);
        let mut start = self.start(axis, axis.pick(self.anchor), gravity);
        let mut length = i64::from(axis.pick((self.size.w, self.size.h)));
        if constrained(start, length) && self.adjustment.contains(axis.flip()) {
            let flipped = self.start(axis, axis.pick(self.anchor).flipped(), gravity.flipped());
            // A flip that leaves it constrained is not taken.
            if !constrained(flipped, length) {
                start = flipped;
                gravity = gravity.flipped();
            }
        }
        if constrained(start, length) && self.adjustment.contains(axis.slide()) {
            start = slid(start, length, gravity, out);
        }
        if constrained(start, length) && self.adjustment.contains(axis.resize()) {
            let from = start.max(area_start);
            let to = (start + length).min(area_start + area_length);
            // Wholly outside, it would shrink to nothing.
            if to > from {
                (start, length) = (from, to - from);
            }
        }
        (start, length)
    }
}

fn slid(start: i64, length: i64, gravity: Side, out: impl Fn(i64, i64) -> (i64, i64)) -> i64 {
    let towards_end = gravity != Side::Start;
    let (before, after) = out(start, length);
    if before > 0 && after > 0 {
        return if towards_end {
            start + before
        } else {
            start - after
        };
    }
    // Into the area by what sticks out before, as far as the room after
    // allows, and the other way round.
    let forward = |start: i64| {
        let (before, after) = out(start, length);
        if before > 0 {
            start + before.min((-after).max(0))
        } else {
            start
        }
    };
    let back = |start: i64| {
        let (before, after) = out(start, length);
        if after > 0 {
            start - after.min((-before).max(0))
        } else {
            start
        }
    };
    if towards_end {
        back(forward(start))
    } else {
        forward(back(start))
    }
}

fn clamped(value: i64) -> i32 {
    i32::try_from(value.clamp(i32::MIN.into(), i32::MAX.into())).unwrap_or_default()
}

#[derive(Debug, Default)]
pub(super) struct Rules(pub(super) Mutex<Positioner>);

impl Rules {
    pub(super) fn get(&self) -> Positioner {
        *self.0.lock().expect("a positioner's rules")
    }
}

impl Requests<XdgPositioner> for Rules {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &XdgPositioner,
        request: xdg_positioner::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use xdg_positioner::{Error, Request};
        let mut rules = self.0.lock().expect("a positioner's rules");
        let refuse = |what: String| resource.post_error(Error::InvalidInput, what);
        match request {
            Request::SetSize { width, height } => {
                if width < 1 || height < 1 {
                    refuse(format!("size {width}x{height}"));
                } else {
                    rules.size = (width, height).into();
                }
            }
            Request::SetAnchorRect {
                x,
                y,
                width,
                height,
            } => {
                if width < 0 || height < 0 {
                    refuse(format!("anchor rectangle {width}x{height}"));
                } else {
                    rules.anchor_rect = Rectangle::new((x, y).into(), (width, height).into());
                    rules.anchor_rect_set = true;
                }
            }
            Request::SetAnchor { anchor } => {
                match sides(raw(anchor, |anchor: Anchor| anchor as u32)) {
                    Some(sides) => rules.anchor = sides,
                    None => refuse(format!("anchor {anchor:?}")),
                }
            }
            Request::SetGravity { gravity } => {
                match sides(raw(gravity, |gravity: Gravity| gravity as u32)) {
                    Some(sides) => rules.gravity = sides,
                    None => refuse(format!("gravity {gravity:?}")),
                }
            }
            Request::SetConstraintAdjustment {
                constraint_adjustment,
            } => match constraint_adjustment {
                WEnum::Value(adjustment) => rules.adjustment = adjustment,
                WEnum::Unknown(bits) => refuse(format!("constraint adjustment {bits:#x}")),
            },
            Request::SetOffset { x, y } => rules.offset = (x, y).into(),
            Request::SetReactive => rules.reactive = true,
            Request::SetParentSize {
                parent_width,
                parent_height,
            } => rules.parent_size = Some((parent_width, parent_height)),
            Request::SetParentConfigure { serial } => {
                rules.parent_configure = Some(Serial::from(serial));
            }
            _ => {}
        }
    }
}

fn raw<T: Copy>(value: WEnum<T>, number: impl Fn(T) -> u32) -> u32 {
    match value {
        WEnum::Value(value) => number(value),
        WEnum::Unknown(value) => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn positioner(anchor: u32, gravity: u32, adjustment: ConstraintAdjustment) -> Positioner {
        Positioner {
            size: (100, 50).into(),
            anchor_rect: Rectangle::new((200, 100).into(), (20, 10).into()),
            anchor_rect_set: true,
            anchor: sides(anchor).unwrap(),
            gravity: sides(gravity).unwrap(),
            adjustment,
            ..Positioner::default()
        }
    }

    fn area() -> Rectangle<i32, Logical> {
        Rectangle::from_size((400, 300).into())
    }

    #[test]
    fn a_popup_is_placed_from_the_anchor_point_by_its_gravity() {
        // Bottom right anchor, bottom right gravity.
        let placed = positioner(8, 8, ConstraintAdjustment::empty()).geometry();
        assert_eq!(placed, Rectangle::new((220, 110).into(), (100, 50).into()));
        // No anchor, no gravity: centered on the rectangle's middle.
        let placed = positioner(0, 0, ConstraintAdjustment::empty()).geometry();
        assert_eq!(placed, Rectangle::new((160, 80).into(), (100, 50).into()));
    }

    #[test]
    fn a_flip_is_taken_only_when_it_frees_the_axis() {
        let mut flipping = positioner(4, 4, ConstraintAdjustment::FlipX);
        flipping.anchor_rect.loc.x = 350;
        // Right of 370 it sticks out; flipped it goes left of 350.
        assert_eq!(flipping.within(area()).loc.x, 250);
        // Too wide either way: it stays.
        flipping.size.w = 380;
        assert_eq!(flipping.within(area()).loc.x, 370);
    }

    #[test]
    fn a_slide_stops_where_the_far_end_would_leave() {
        let mut sliding = positioner(4, 4, ConstraintAdjustment::SlideX);
        sliding.anchor_rect.loc.x = 350;
        // It sticks out right by 70 and slides back to the edge.
        assert_eq!(sliding.within(area()).loc.x, 300);
        // Sticking out left with gravity right, it slides right no
        // further than the room on the right.
        sliding.anchor_rect.loc.x = -100;
        assert_eq!(sliding.within(area()).loc.x, 0);
    }

    #[test]
    fn a_popup_too_large_to_slide_free_shows_its_end_nearest_the_anchor() {
        let mut sliding = positioner(2, 2, ConstraintAdjustment::SlideY);
        sliding.size.h = 500;
        sliding.anchor_rect.loc.y = -20;
        // Gravity down: its top shows.
        assert_eq!(sliding.within(area()).loc.y, 0);
        sliding.gravity = sides(1).unwrap();
        sliding.anchor = sides(1).unwrap();
        // Gravity up: its bottom shows.
        assert_eq!(sliding.within(area()).loc.y, 300 - 500);
    }

    #[test]
    fn a_resize_cuts_what_sticks_out_unless_nothing_is_left() {
        let mut resizing = positioner(4, 4, ConstraintAdjustment::ResizeX);
        resizing.anchor_rect.loc.x = 350;
        let within = resizing.within(area());
        assert_eq!((within.loc.x, within.size.w), (370, 30));
        resizing.anchor_rect.loc.x = 500;
        let within = resizing.within(area());
        assert_eq!((within.loc.x, within.size.w), (520, 100));
    }

    #[test]
    fn huge_offsets_stay_within_an_int() {
        let mut far = positioner(8, 8, ConstraintAdjustment::empty());
        far.offset = (i32::MAX, i32::MAX).into();
        assert_eq!(far.geometry().loc, Point::from((i32::MAX, i32::MAX)));
    }

    #[test]
    fn zero_size_anchor_rect_completes_only_when_explicitly_set() {
        let mut pos = Positioner::default();
        assert!(!pos.complete());

        pos.size = (100, 60).into();
        assert!(!pos.complete());

        pos.anchor_rect = Rectangle::new((40, 30).into(), (0, 0).into());
        pos.anchor_rect_set = true;
        assert!(pos.complete());

        pos.anchor = sides(7).expect("top right");
        pos.gravity = sides(8).expect("bottom right");
        assert_eq!(
            pos.geometry(),
            Rectangle::new((40, 30).into(), (100, 60).into())
        );

        pos.size = Size::default();
        assert!(!pos.complete());
    }
}
