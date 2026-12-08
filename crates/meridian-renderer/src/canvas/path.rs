//! Vector path outlining, stroking, and coverage-masked element construction.

use meridian_canvas::{Cap, FillRule, Join, Paint, Path, PathElement, Stroke};
use meridian_vulkan::Texture;
use tiny_skia_path::{LineCap, LineJoin, PathBuilder, PathSegment, PathStroker, StrokeDash};

use super::shapes::Outlined;
use crate::{
    OutputElement,
    geometry::{Physical, Rectangle},
    gpu::programs::{masked, symbolic},
    raster::{Outline, Rule, extent},
    scene::{Draw, Element, Id, Input, Sampled},
};

pub(super) fn outlined(path: &Path, [across, down, x, y]: [f64; 4]) -> Option<Outlined> {
    let at = |x0: f32, y0: f32| {
        (
            (x + f64::from(x0) * across) as f32,
            (y + f64::from(y0) * down) as f32,
        )
    };
    let mut outline = Outline::default();
    let rule = match &path.paint {
        Paint::Fill { rule, .. } => {
            for element in &path.elements {
                match *element {
                    PathElement::Move(to) => {
                        let (x, y) = at(to.x, to.y);
                        outline.move_to(x, y);
                    }
                    PathElement::Line(to) => {
                        let (x, y) = at(to.x, to.y);
                        outline.line_to(x, y);
                    }
                    PathElement::Quadratic(control, to) => {
                        let (x1, y1) = at(control.x, control.y);
                        let (x, y) = at(to.x, to.y);
                        outline.quad_to(x1, y1, x, y);
                    }
                    PathElement::Cubic(first, second, to) => {
                        let (x1, y1) = at(first.x, first.y);
                        let (x2, y2) = at(second.x, second.y);
                        let (x, y) = at(to.x, to.y);
                        outline.cubic_to(x1, y1, x2, y2, x, y);
                    }
                    PathElement::Close => outline.close(),
                }
            }
            match rule {
                FillRule::NonZero => Rule::NonZero,
                FillRule::EvenOdd => Rule::EvenOdd,
            }
        }
        Paint::Stroke(stroke) => {
            for segment in stroked(&path.elements, stroke, across.max(down))?.segments() {
                match segment {
                    PathSegment::MoveTo(to) => {
                        let (x, y) = at(to.x, to.y);
                        outline.move_to(x, y);
                    }
                    PathSegment::LineTo(to) => {
                        let (x, y) = at(to.x, to.y);
                        outline.line_to(x, y);
                    }
                    PathSegment::QuadTo(control, to) => {
                        let (x1, y1) = at(control.x, control.y);
                        let (x, y) = at(to.x, to.y);
                        outline.quad_to(x1, y1, x, y);
                    }
                    PathSegment::CubicTo(first, second, to) => {
                        let (x1, y1) = at(first.x, first.y);
                        let (x2, y2) = at(second.x, second.y);
                        let (x, y) = at(to.x, to.y);
                        outline.cubic_to(x1, y1, x2, y2, x, y);
                    }
                    PathSegment::Close => outline.close(),
                }
            }
            Rule::NonZero
        }
    };
    let lines = outline.lines();
    Some((extent(&lines)?, lines, rule))
}

fn stroked(elements: &[PathElement], stroke: &Stroke, scale: f64) -> Option<tiny_skia_path::Path> {
    let mut builder = PathBuilder::new();
    for element in elements {
        match *element {
            PathElement::Move(to) => builder.move_to(to.x, to.y),
            PathElement::Line(to) => builder.line_to(to.x, to.y),
            PathElement::Quadratic(control, to) => {
                builder.quad_to(control.x, control.y, to.x, to.y);
            }
            PathElement::Cubic(first, second, to) => {
                builder.cubic_to(first.x, first.y, second.x, second.y, to.x, to.y);
            }
            PathElement::Close => builder.close(),
        }
    }
    let resolution = if scale > 0.0 { scale as f32 } else { 1.0 };
    let mut path = builder.finish()?;
    if !stroke.dashes.is_empty() {
        let mut dashes = stroke.dashes.clone();
        if dashes.len() % 2 == 1 {
            dashes.extend_from_within(..);
        }
        let dash = StrokeDash::new(dashes, stroke.dash_offset)?;
        path = path.dash(&dash, resolution)?;
    }
    let style = tiny_skia_path::Stroke {
        width: stroke.width,
        miter_limit: stroke.miter_limit,
        line_cap: match stroke.cap {
            Cap::Butt => LineCap::Butt,
            Cap::Round => LineCap::Round,
            Cap::Square => LineCap::Square,
        },
        line_join: match stroke.join {
            Join::Miter => LineJoin::Miter,
            Join::Round => LineJoin::Round,
            Join::Bevel => LineJoin::Bevel,
        },
        dash: None,
    };
    PathStroker::new().stroke(&path, &style, resolution)
}

pub(super) fn masked_by(
    id: Id,
    coverage: Texture,
    geometry: Rectangle<i32, Physical>,
    color: [f32; 4],
) -> OutputElement {
    let sampled = Sampled {
        image: coverage,
        src: Rectangle::from_size((f64::from(geometry.size.w), f64::from(geometry.size.h)).into()),
        transform: crate::geometry::Transform::Normal,
        content: None,
    };
    Element::new(
        id,
        geometry,
        Draw::effect(
            &masked::SHADER,
            &symbolic::Params { color },
            Input::Texture(sampled),
        ),
    )
}
