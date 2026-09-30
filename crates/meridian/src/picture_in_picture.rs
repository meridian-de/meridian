//! Picture-in-picture: the small video windows browsers open, known by their
//! titles, are kept above the rest on every workspace, in a corner of the
//! output, and go to the nearest corner when let go.

use std::time::Instant;

use smithay::utils::{Logical, Point, Rectangle, Size};

use crate::{
    animation::Kind,
    layers::usable_area,
    state::State,
    window::{WindowId, center},
};

const TITLES: [&str; 2] = ["Picture-in-Picture", "Picture in picture"];
const MARGIN: i32 = 24;

fn is_picture_in_picture(title: &str) -> bool {
    TITLES.iter().any(|known| title.eq_ignore_ascii_case(known))
}

fn nearest_corner(
    size: Size<i32, Logical>,
    point: Point<f64, Logical>,
    area: Rectangle<i32, Logical>,
) -> Point<i32, Logical> {
    let middle = center(area);
    let x = if point.x < middle.x {
        area.loc.x + MARGIN
    } else {
        area.loc.x + area.size.w - size.w - MARGIN
    };
    let y = if point.y < middle.y {
        area.loc.y + MARGIN
    } else {
        area.loc.y + area.size.h - size.h - MARGIN
    };
    Point::from((x, y))
}

impl State {
    pub(crate) fn keep_picture_in_picture(&mut self, id: WindowId) {
        let Some(window) = self
            .shell
            .window(id)
            .filter(|window| is_picture_in_picture(&window.title()))
        else {
            return;
        };
        let frame = window.frame();
        let Some(area) = self
            .output_at(self.shell.pointer)
            .map(|output| usable_area(&output))
        else {
            return;
        };
        let corner = Point::from((f64::MAX, f64::MAX));
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        window.picture_in_picture = true;
        window.above = true;
        window.sticky = true;
        window.location = nearest_corner(frame.size, corner, area);
        self.keep_above_on_top();
    }

    pub(crate) fn corner_picture_in_picture(&mut self, id: WindowId) -> bool {
        let Some(window) = self
            .shell
            .window(id)
            .filter(|window| window.picture_in_picture)
        else {
            return false;
        };
        let frame = window.frame();
        let Some(area) = self
            .output_at(center(frame))
            .map(|output| usable_area(&output))
        else {
            return true;
        };
        let from = window.pose(Instant::now());
        let motion = self.shell.motion(Kind::Reshape, from, None);
        if let Some(window) = self.shell.window_mut(id) {
            window.location = nearest_corner(frame.size, center(frame), area);
            window.set_out(motion.as_ref());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_goes_to_the_corner_of_the_quarter_it_is_in() {
        let area = Rectangle::new((0, 32).into(), (1000, 768).into());
        let size = Size::from((200, 120));
        assert_eq!(
            nearest_corner(size, (100.0, 100.0).into(), area),
            (24, 56).into()
        );
        assert_eq!(
            nearest_corner(size, (900.0, 700.0).into(), area),
            (776, 656).into()
        );
        assert!(is_picture_in_picture("Picture-in-Picture"));
        assert!(!is_picture_in_picture("Pictures"));
    }
}
