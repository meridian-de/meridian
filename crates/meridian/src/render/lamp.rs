//! A window minimizing bent down into its icon on a dock below, and coming
//! back out of it: a picture of it drawn warped, each point of the output
//! showing the part of the window that pours through there.

use std::time::Instant;

use meridian_vulkan::Texture;

use super::{OutputElement, Place, snapshot::Snapshot};
use crate::{
    animation::{AnimatedRect, Spring, smoothstep},
    color::Conversion,
    geometry::{Logical, Physical, Point, Rectangle, Size, Transform},
    renderer::programs::{lamp, lamp_converted},
    scene::{Draw, Element, Id, Input, Sampled},
};

const BANDS: usize = 48;

/// A window on its way into its icon or out of it, as it showed at rest.
#[derive(Debug)]
pub struct Lamp {
    bands: [Id; BANDS],
    snapshot: Snapshot,
    icon: AnimatedRect,
    moved: Point<f64, Logical>,
}

impl Lamp {
    pub fn new(snapshot: Snapshot, icon: Rectangle<f64, Logical>) -> Self {
        Self {
            bands: std::array::from_fn(|_| Id::new()),
            snapshot,
            icon: AnimatedRect::at(icon),
            moved: Point::default(),
        }
    }

    /// Moves along with a window dragged by `by` on its way.
    pub fn shift(&mut self, by: Point<f64, Logical>) {
        self.moved += by;
    }

    /// Goes into the icon somewhere else, moving over to it on `spring`
    /// from where it goes now.
    pub fn retarget(&mut self, icon: Rectangle<f64, Logical>, spring: Spring, now: Instant) {
        self.icon = self.icon.toward(icon, spring, now);
    }

    /// Whether a window with this frame bends into the icon: only down,
    /// into one below its middle.
    pub fn bends_into(frame: Rectangle<i32, Logical>, icon: Rectangle<i32, Logical>) -> bool {
        icon.loc.y + icon.size.h / 2 > frame.loc.y + frame.size.h / 2
    }

    pub(super) fn elements(
        &self,
        place: Place,
        along: f64,
        now: Instant,
        conversion: Option<Conversion>,
    ) -> Vec<OutputElement> {
        let mut frame = self.snapshot.pose().frame;
        frame.loc += self.moved;
        let icon = self.icon.value(now);
        // The shadow and what the client draws around the frame bend with
        // it, shrunk into the icon about as much as the frame is.
        let area = self.snapshot.area().to_f64();
        let around = |rect: Rectangle<f64, Logical>| {
            let shrunk = |to: f64, from: f64| if from > 0.0 { to / from } else { 1.0 };
            let (x, y) = (
                shrunk(rect.size.w, frame.size.w),
                shrunk(rect.size.h, frame.size.h),
            );
            Rectangle::new(
                rect.loc + Point::from((area.loc.x * x, area.loc.y * y)),
                Size::from((area.size.w * x, area.size.h * y)),
            )
        };
        let bounds = place
            .physical_rect(around(frame).merge(around(icon)))
            .to_i32_up();
        let frame = place.physical_rect(frame);
        let icon = place.physical_rect(icon);
        let picture = area.to_physical(place.scale);
        let vec2 = |x: f64, y: f64| [x as f32, y as f32];
        let edges = bounds.to_f64();
        let params = lamp::Params {
            bounds_origin: vec2(edges.loc.x, edges.loc.y),
            bounds_size: vec2(edges.size.w, edges.size.h),
            frame_origin: vec2(frame.loc.x, frame.loc.y),
            frame_size: vec2(frame.size.w, frame.size.h),
            icon_origin: vec2(icon.loc.x, icon.loc.y),
            icon_size: vec2(icon.size.w, icon.size.h),
            picture_origin: vec2(picture.loc.x, picture.loc.y),
            picture_size: vec2(picture.size.w, picture.size.h),
            along: along as f32,
            band_rows: [0.0; 2],
            band_downs: [0.0; 2],
        };
        let texture: &Texture = self.snapshot.texture();
        let (width, height) = texture.size();
        let input = Input::Texture(Sampled {
            image: texture.clone(),
            src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
            transform: Transform::Normal,
            content: None,
        });
        let alpha = 1.0 - smoothstep(0.85, 1.0, along) as f32;
        let bend = Bend::of(&params);
        let strips = strips(&bend, bounds);
        let mut elements = Vec::new();
        for (id, strip) in self.bands.iter().zip(strips) {
            let Some(strip) = strip else {
                continue;
            };
            let edges = strip.to_f64();
            let rows = (edges.loc.y + 0.5, edges.loc.y + edges.size.h - 0.5);
            let params = lamp::Params {
                bounds_origin: vec2(edges.loc.x, edges.loc.y),
                bounds_size: vec2(edges.size.w, edges.size.h),
                band_rows: vec2(rows.0, rows.1),
                band_downs: vec2(bend.down_at(rows.0), bend.down_at(rows.1)),
                ..params
            };
            let draw = match conversion {
                Some(conversion) => Draw::effect(
                    &lamp_converted::SHADER,
                    &lamp_converted::Params {
                        bounds_origin: params.bounds_origin,
                        bounds_size: params.bounds_size,
                        frame_origin: params.frame_origin,
                        frame_size: params.frame_size,
                        icon_origin: params.icon_origin,
                        icon_size: params.icon_size,
                        picture_origin: params.picture_origin,
                        picture_size: params.picture_size,
                        along: params.along,
                        band_rows: params.band_rows,
                        band_downs: params.band_downs,
                        tf: conversion.transfer.0,
                        tf_power: conversion.transfer.1,
                        source_lum: conversion.source,
                        output_lum: conversion.output,
                        to_output: conversion.to_output(),
                    },
                    input.clone(),
                ),
                None => Draw::effect(&lamp::SHADER, &params, input.clone()),
            };
            let mut element = Element::new(*id, strip, draw);
            element.alpha = alpha;
            elements.push(element);
        }
        elements
    }
}

fn strips(
    bend: &Bend,
    bounds: Rectangle<i32, Physical>,
) -> [Option<Rectangle<i32, Physical>>; BANDS] {
    let rows = bounds.size.h.max(0);
    let count = i32::try_from(BANDS).unwrap_or(i32::MAX);
    let band_rows = (rows + count - 1) / count;
    let mut index = 0;
    std::array::from_fn(|_| {
        let first = bounds.loc.y + index * band_rows;
        index += 1;
        let last = (first + band_rows).min(bounds.loc.y + rows);
        let (left, right) = (first..last)
            .filter_map(|row| bend.across(f64::from(row) + 0.5))
            .reduce(|(left, right), (l, r)| (left.min(l), right.max(r)))?;
        // A pixel past the edge is still partly covered.
        let left = (left.floor() as i32 - 2).max(bounds.loc.x);
        let right = (right.ceil() as i32 + 2).min(bounds.loc.x + bounds.size.w);
        (right > left)
            .then(|| Rectangle::new((left, first).into(), (right - left, last - first).into()))
    })
}

struct Bend {
    frame_origin: [f64; 2],
    frame_size: [f64; 2],
    icon_origin: [f64; 2],
    icon_size: [f64; 2],
    picture_origin: [f64; 2],
    picture_size: [f64; 2],
    funnel: f64,
    pour: f64,
}

impl Bend {
    fn of(params: &lamp::Params) -> Self {
        let wide = |pair: [f32; 2]| pair.map(f64::from);
        let along = f64::from(params.along);
        Self {
            frame_origin: wide(params.frame_origin),
            frame_size: wide(params.frame_size),
            icon_origin: wide(params.icon_origin),
            icon_size: wide(params.icon_size),
            picture_origin: wide(params.picture_origin),
            picture_size: wide(params.picture_size),
            funnel: smoothstep(0.0, 0.4, along),
            pour: smoothstep(0.2, 1.0, along),
        }
    }

    fn row_at(&self, down: f64) -> f64 {
        let moved = smoothstep(0.0, 1.0, self.pour * 1.6 - (1.0 - down) * 0.6);
        mix(
            self.frame_origin[1] + down * self.frame_size[1],
            self.icon_origin[1] + down * self.icon_size[1],
            moved,
        )
    }

    fn down_at(&self, y: f64) -> f64 {
        let (mut above, mut below) = (0.0, 1.0);
        for _ in 0..52 {
            let middle = (above + below) * 0.5;
            if self.row_at(middle) < y {
                above = middle;
            } else {
                below = middle;
            }
        }
        (above + below) * 0.5
    }

    fn sides_at(&self, row: f64) -> [f64; 2] {
        let reach = (self.icon_origin[1] + self.icon_size[1] * 0.5 - self.frame_origin[1]).max(1.0);
        let narrowed = smoothstep(0.0, 1.0, (row - self.frame_origin[1]) / reach) * self.funnel;
        [
            mix(self.frame_origin[0], self.icon_origin[0], narrowed),
            mix(
                self.frame_origin[0] + self.frame_size[0],
                self.icon_origin[0] + self.icon_size[0],
                narrowed,
            ),
        ]
    }

    fn across(&self, y: f64) -> Option<(f64, f64)> {
        let (top, bottom) = (self.row_at(0.0), self.row_at(1.0));
        let row = y.clamp(top, bottom);
        let sides = self.sides_at(row);
        let next = self.sides_at(row + 1.0);
        let lean = [next[0] - sides[0], next[1] - sides[1]];
        let squeeze = ((sides[1] - sides[0]) / self.frame_size[0]).max(1e-3);
        let [x, y_origin] = self.picture_origin;
        let [w, h] = self.picture_size;
        // Past the frame's top and bottom only the picture's margins show,
        // shrunk with the row nearest.
        let down = if y < top {
            (y - top) / squeeze
        } else if y > bottom {
            self.frame_size[1] + (y - bottom) / squeeze
        } else {
            0.0
        };
        if down < y_origin - 1.0 || down > y_origin + h + 1.0 {
            return None;
        }
        let beside = |past: f64, lean: f64| past * squeeze * (1.0 + lean * lean).sqrt();
        let left = if x < 0.0 {
            sides[0] + beside(x, lean[0])
        } else {
            sides[0] + x * squeeze
        };
        let right = if x + w > self.frame_size[0] {
            sides[1] + beside(x + w - self.frame_size[0], lean[1])
        } else {
            sides[0] + (x + w) * squeeze
        };
        Some((left, right))
    }
}

fn mix(from: f64, to: f64, along: f64) -> f64 {
    from + (to - from) * along
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(bend: &Bend, at: (f64, f64)) -> bool {
        let down = bend.down_at(at.1);
        let (top, bottom) = (bend.row_at(0.0), bend.row_at(1.0));
        let row = at.1.clamp(top, bottom);
        let sides = bend.sides_at(row);
        let next = bend.sides_at(row + 1.0);
        let lean = [next[0] - sides[0], next[1] - sides[1]];
        let squeeze = ((sides[1] - sides[0]) / bend.frame_size[0]).max(1e-3);
        let mut x = (at.0 - sides[0]) / squeeze;
        if at.0 < sides[0] {
            x /= (1.0 + lean[0] * lean[0]).sqrt();
        } else if at.0 > sides[1] {
            x = bend.frame_size[0] + (at.0 - sides[1]) / (1.0 + lean[1] * lean[1]).sqrt() / squeeze;
        }
        let y = if at.1 < top {
            (at.1 - top) / squeeze
        } else if at.1 > bottom {
            bend.frame_size[1] + (at.1 - bottom) / squeeze
        } else {
            down * bend.frame_size[1]
        };
        // Edges blend over about a pixel either way.
        let inside = |at: f64, origin: f64, size: f64| {
            let from = (at - origin) * squeeze;
            from > -1.0 && from < size * squeeze + 1.0
        };
        inside(x, bend.picture_origin[0], bend.picture_size[0])
            && inside(y, bend.picture_origin[1], bend.picture_size[1])
    }

    #[test]
    fn every_pixel_the_bent_window_shows_is_in_a_band() {
        let bounds = Rectangle::<i32, Physical>::new((0, 0).into(), (900, 800).into());
        for along in [0.05, 0.2, 0.35, 0.5, 0.65, 0.8, 0.95] {
            let bend = Bend {
                frame_origin: [150.0, 60.0],
                frame_size: [500.0, 360.0],
                icon_origin: [620.0, 740.0],
                icon_size: [40.0, 40.0],
                picture_origin: [-30.0, -20.0],
                picture_size: [560.0, 420.0],
                funnel: smoothstep(0.0, 0.4, along),
                pour: smoothstep(0.2, 1.0, along),
            };
            let strips = strips(&bend, bounds);
            let mut drawn = 0;
            for y in 0..bounds.size.h {
                for x in 0..bounds.size.w {
                    let at = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                    if !shown(&bend, at) {
                        continue;
                    }
                    drawn += 1;
                    let banded = strips.iter().flatten().any(|strip| {
                        (strip.loc.x..strip.loc.x + strip.size.w).contains(&x)
                            && (strip.loc.y..strip.loc.y + strip.size.h).contains(&y)
                    });
                    assert!(banded, "{along}: ({x}, {y}) is shown in no band");
                }
            }
            assert!(drawn > 0, "{along}: nothing shown");
            let banded: i32 = strips
                .iter()
                .flatten()
                .map(|strip| strip.size.w * strip.size.h)
                .sum();
            let whole = bounds.size.w * bounds.size.h;
            assert!(banded * 2 < whole, "{along}: {banded} of {whole} banded");
        }
    }
}
