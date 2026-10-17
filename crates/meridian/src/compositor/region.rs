//! `wl_region`: rectangles added and taken away, in order, which surfaces
//! copy as their opaque and input regions.

use std::sync::Mutex;

use smithay::{
    reexports::wayland_server::{
        Client, DataInit, DisplayHandle, Resource,
        protocol::wl_region::{self, WlRegion},
    },
    utils::{Logical, Point, Rectangle},
    wayland::Dispatch2,
};

use super::{client_scale, from_client};
use crate::state::State;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RectangleKind {
    Add,
    Subtract,
}

/// An area, as rectangles added and taken away in order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RegionAttributes {
    pub rects: Vec<(RectangleKind, Rectangle<i32, Logical>)>,
}

impl RegionAttributes {
    pub fn contains(&self, point: impl Into<Point<i32, Logical>>) -> bool {
        let point = point.into();
        self.rects
            .iter()
            .rfind(|(_, rect)| rect.contains(point))
            .is_some_and(|(kind, _)| *kind == RectangleKind::Add)
    }
}

/// What a region object holds.
pub fn region_of(region: &WlRegion) -> RegionAttributes {
    region
        .data::<Region>()
        .map(|data| data.0.lock().expect("a region's rectangles").clone())
        .unwrap_or_default()
}

#[derive(Debug, Default)]
pub(super) struct Region(Mutex<RegionAttributes>);

impl Dispatch2<WlRegion, State> for Region {
    fn request(
        &self,
        _state: &mut State,
        client: &Client,
        _resource: &WlRegion,
        request: wl_region::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let (kind, x, y, width, height) = match request {
            wl_region::Request::Add {
                x,
                y,
                width,
                height,
            } => (RectangleKind::Add, x, y, width, height),
            wl_region::Request::Subtract {
                x,
                y,
                width,
                height,
            } => (RectangleKind::Subtract, x, y, width, height),
            _ => return,
        };
        // An empty rectangle neither adds nor takes away anything.
        if width <= 0 || height <= 0 {
            return;
        }
        let rect = from_client(x, y, width, height, client_scale(client));
        self.0
            .lock()
            .expect("a region's rectangles")
            .rects
            .push((kind, rect));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn the_last_rectangle_holding_a_point_decides() {
        let region = RegionAttributes {
            rects: vec![
                (RectangleKind::Add, rect(0, 0, 10, 10)),
                (RectangleKind::Subtract, rect(0, 0, 5, 5)),
                (RectangleKind::Add, rect(2, 2, 2, 2)),
            ],
        };
        assert!(!region.contains((0, 0)));
        assert!(region.contains((5, 5)));
        assert!(region.contains((2, 2)));
        assert!(!region.contains((20, 20)));
        assert!(!RegionAttributes::default().contains((0, 0)));
    }
}
