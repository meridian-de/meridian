//! Coordinate placement, animated resize scaling, and rotation transforms for
//! canvas groups.

use glam::{Mat3, Vec2};
use meridian_canvas::{Group, Rect};

use super::{GlassPane, Spot};
use crate::{
    OutputElement,
    geometry::{Logical, Physical, Point, Rectangle},
    gpu::programs::turned,
    rounded::Radii,
    scene::{self, Draw, Element, Input, Sampled},
};

#[derive(Debug, Clone, Copy)]
pub(super) struct Placing {
    pub(super) offset: (f64, f64),
    pub(super) scale: (f64, f64),
}

impl Placing {
    pub(super) fn within(&self, group: &Group) -> Self {
        let max_scale = f64::from(meridian_canvas::limits::SCALE);
        Self {
            offset: (
                self.offset.0 + f64::from(group.translation.x) * self.scale.0,
                self.offset.1 + f64::from(group.translation.y) * self.scale.1,
            ),
            scale: (
                (self.scale.0 * f64::from(group.scale.x)).min(max_scale),
                (self.scale.1 * f64::from(group.scale.y)).min(max_scale),
            ),
        }
    }

    pub(super) fn at(&self, x: f32, y: f32) -> (f64, f64) {
        (
            self.offset.0 + f64::from(x) * self.scale.0,
            self.offset.1 + f64::from(y) * self.scale.1,
        )
    }

    pub(super) fn rect(&self, rect: Rect) -> Rectangle<f64, Logical> {
        Rectangle::new(
            Point::from((
                self.offset.0 + f64::from(rect.x) * self.scale.0,
                self.offset.1 + f64::from(rect.y) * self.scale.1,
            )),
            (
                f64::from(rect.width) * self.scale.0,
                f64::from(rect.height) * self.scale.1,
            )
                .into(),
        )
    }

    pub(super) fn radii(&self, radii: [f32; 4]) -> Radii {
        let by = self.scale.0.min(self.scale.1);
        let [top_left, top_right, bottom_right, bottom_left] =
            radii.map(|radius| f64::from(radius) * by);
        Radii {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Resize {
    pub(super) times: (f64, f64),
    pub(super) by: (f64, f64),
    pub(super) logical: (f64, f64),
}

impl Resize {
    pub(super) fn between(from: Placing, to: Placing, spot: Spot) -> Option<Self> {
        let positive_finite = |value: f64| value > 0.0 && value.is_finite();
        if !positive_finite(from.scale.0)
            || !positive_finite(from.scale.1)
            || !to.scale.0.is_finite()
            || !to.scale.1.is_finite()
        {
            return None;
        }
        let times = (to.scale.0 / from.scale.0, to.scale.1 / from.scale.1);
        if !times.0.is_finite() || !times.1.is_finite() {
            return None;
        }
        let logical = (
            to.offset.0 - times.0 * from.offset.0,
            to.offset.1 - times.1 * from.offset.1,
        );
        Some(Self {
            times,
            by: (
                spot.origin.x * (1.0 - times.0) + spot.scale.x * logical.0,
                spot.origin.y * (1.0 - times.1) + spot.scale.y * logical.1,
            ),
            logical,
        })
    }

    pub(super) fn exact(&self, rect: Rectangle<f64, Physical>) -> Rectangle<f64, Physical> {
        Rectangle::new(
            (
                rect.loc.x * self.times.0 + self.by.0,
                rect.loc.y * self.times.1 + self.by.1,
            )
                .into(),
            (rect.size.w * self.times.0, rect.size.h * self.times.1).into(),
        )
    }

    pub(super) fn physical(&self, rect: Rectangle<i32, Physical>) -> Rectangle<i32, Physical> {
        let exact = self.exact(rect.to_f64());
        let loc = exact.loc.to_i32_round();
        let end = (exact.loc + exact.size).to_i32_round();
        Rectangle::new(loc, (end - loc).to_size())
    }

    pub(super) fn pane(&self, pane: &mut GlassPane) {
        let least = self.times.0.min(self.times.1);
        pane.placed.rect = self.exact(pane.placed.rect);
        pane.placed.radii = pane.placed.radii.map(|radius| radius * least);
        pane.placed.fade *= self.times.1;
        pane.placed.scale *= least;
        let rect = pane.shape.rect.to_f64();
        pane.shape.rect = Rectangle::<f64, Logical>::new(
            (
                rect.loc.x * self.times.0 + self.logical.0,
                rect.loc.y * self.times.1 + self.logical.1,
            )
                .into(),
            (rect.size.w * self.times.0, rect.size.h * self.times.1).into(),
        )
        .to_i32_round();
        pane.shape.radii = pane
            .shape
            .radii
            .map(|radius| (f64::from(radius) * least).round() as i32);
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Turn {
    pub(super) degrees: f64,
    pub(super) pivot: (f64, f64),
}

impl Turn {
    pub(super) fn of(self, element: OutputElement) -> OutputElement {
        let Draw::Texture(sampled) = &element.draw else {
            return element;
        };
        let geometry = element.geometry.to_f64();
        let (sin, cos) = self.degrees.to_radians().sin_cos();
        let (px, py) = self.pivot;
        let turned = |x: f64, y: f64| {
            let (dx, dy) = (x - px, y - py);
            (px + dx * cos - dy * sin, py + dx * sin + dy * cos)
        };
        let (left, top) = (geometry.loc.x, geometry.loc.y);
        let (right, bottom) = (left + geometry.size.w, top + geometry.size.h);
        let corners = [
            turned(left, top),
            turned(right, top),
            turned(right, bottom),
            turned(left, bottom),
        ];
        let least =
            |pick: fn(&(f64, f64)) -> f64| corners.iter().map(pick).fold(f64::MAX, f64::min);
        let most = |pick: fn(&(f64, f64)) -> f64| corners.iter().map(pick).fold(f64::MIN, f64::max);
        let (x0, y0) = (least(|c| c.0).floor(), least(|c| c.1).floor());
        let (x1, y1) = (most(|c| c.0).ceil(), most(|c| c.1).ceil());
        let covered = Rectangle::<i32, Physical>::new(
            (x0 as i32, y0 as i32).into(),
            ((x1 - x0) as i32, (y1 - y0) as i32).into(),
        );
        if covered.is_empty() || geometry.size.w <= 0.0 || geometry.size.h <= 0.0 {
            return element;
        }
        // Its texture's pixels a pixel of the output across and down.
        let per = (
            sampled.src.size.w / geometry.size.w,
            sampled.src.size.h / geometry.size.h,
        );
        let src = Rectangle::new(
            (
                sampled.src.loc.x + (x0 - left) * per.0,
                sampled.src.loc.y + (y0 - top) * per.1,
            )
                .into(),
            ((x1 - x0) * per.0, (y1 - y0) * per.1).into(),
        );
        let shown = Sampled {
            src,
            ..sampled.clone()
        };
        let (width, height) = sampled.image.size();
        // From where a pixel is drawn to where it shows of the picture: its
        // texture coordinates over what it covers to its place on the
        // output, turned back about the pivot, to its place on the picture,
        // and on to the picture's texture coordinates.
        let back = Mat3::from_translation(Vec2::new(px as f32, py as f32))
            * Mat3::from_angle(-self.degrees.to_radians() as f32)
            * Mat3::from_translation(Vec2::new(-px as f32, -py as f32));
        let turn = scene::sampling_matrix(sampled, element.geometry.size)
            * Mat3::from_translation(Vec2::new(-left as f32, -top as f32))
            * back
            * Mat3::from_translation(Vec2::new(x0 as f32, y0 as f32))
            * scene::sampling_matrix(&shown, covered.size).inverse();
        let bounds = [
            sampled.src.loc.x as f32,
            sampled.src.loc.y as f32,
            (sampled.src.loc.x + sampled.src.size.w) as f32,
            (sampled.src.loc.y + sampled.src.size.h) as f32,
        ];
        let draw = Draw::effect(
            &turned::SHADER,
            &turned::Params {
                turn: turn.to_cols_array_2d(),
                bounds,
                size: [width as f32, height as f32],
            },
            Input::Texture(shown),
        );
        Element {
            geometry: covered,
            draw,
            opaque: Vec::new(),
            hole: None,
            // A change anywhere in the picture may show anywhere it covers.
            reach: covered.size.w.max(covered.size.h),
            ..element
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Placing, Resize, Spot};
    use crate::geometry::{Point, Scale};

    fn at_one() -> Spot {
        Spot {
            origin: Point::from((0.0, 0.0)),
            scale: Scale::from(1.0),
            alpha: 1.0,
        }
    }

    #[test]
    fn resize_between_rejects_non_positive_and_non_finite_scales() {
        let placing = |scale| Placing {
            offset: (0.0, 0.0),
            scale,
        };
        assert!(Resize::between(placing((0.0, 1.0)), placing((0.0, 1.0)), at_one()).is_none());
        assert!(Resize::between(placing((-1.0, 1.0)), placing((1.0, 1.0)), at_one()).is_none());
        assert!(Resize::between(placing((f64::NAN, 1.0)), placing((1.0, 1.0)), at_one()).is_none());
        assert!(
            Resize::between(placing((1.0, 1.0)), placing((f64::INFINITY, 1.0)), at_one()).is_none()
        );
        assert!(Resize::between(placing((1e-300, 1.0)), placing((1e20, 1.0)), at_one()).is_none());
        let collapsed =
            Resize::between(placing((1.0, 1.0)), placing((0.0, 0.5)), at_one()).expect("finite");
        assert!(collapsed.times.0.abs() < 1e-12 && (collapsed.times.1 - 0.5).abs() < 1e-12);
    }
}
