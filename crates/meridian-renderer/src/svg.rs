//! An SVG worked out in its pixels as the fills and layers color glyphs
//! are painted with, for the GPU to draw as resvg would. What they cannot
//! hold, masks, filters, blend modes, patterns and pictures, is left to
//! resvg. The widgets' own icons are strokes worked out the same way.

use meridian_icons::drawn::{self, Step};
use resvg::usvg::{
    self,
    tiny_skia_path::{
        LineCap, LineJoin, Path, PathBuilder, PathSegment, PathStroker, Stroke, Transform,
    },
};
use skrifa::color::{CompositeMode, Extend, Transform as Affine};

use super::{
    color_glyphs::{Brush, Clip, Item, Kind, MOST_CLIPS, MOST_STOPS, Painted},
    raster::{Outline, Rule, extent},
};
use crate::geometry::Rectangle;

/// Stops put between two that differ in color and alpha both: SVG mixes
/// colors before they are multiplied by their alpha, the painter after.
const BETWEEN: usize = 3;

/// What the painter cannot draw as SVG has it.
#[derive(Debug, PartialEq, Eq)]
pub struct Unpainted;

type Painting<T> = Result<T, Unpainted>;

/// `tree` drawn `width` by `height` pixels.
///
/// # Errors
/// When it draws what the painter cannot.
pub fn painted(tree: &usvg::Tree, (width, height): (u32, u32)) -> Painting<Painted> {
    let size = tree.size();
    let scale = Transform::from_scale(width as f32 / size.width(), height as f32 / size.height());
    let mut painter = Painter { clips: Vec::new() };
    let items = painter.children(tree.root(), scale)?;
    Ok(Painted {
        bounds: Rectangle::from_size((width.cast_signed(), height.cast_signed()).into()),
        clips: painter.clips,
        items,
        foreground: false,
    })
}

/// A widget's icon of `strokes`, drawn for Meridian, `width` by `height`
/// pixels, its strokes `stroke_width` wide in the grid's units: each
/// stroke filled in the foreground. None where none covers a pixel.
pub fn stroked(
    strokes: &[&[Step]],
    (width, height): (u32, u32),
    stroke_width: f32,
) -> Option<Painted> {
    let scale = Transform::from_scale(width as f32 / drawn::GRID, height as f32 / drawn::GRID);
    let stroke = Stroke {
        width: stroke_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let resolution = PathStroker::compute_resolution_scale(&scale);
    let mut clips = Vec::new();
    for steps in strokes {
        let mut path = PathBuilder::new();
        for step in *steps {
            match *step {
                Step::Move(x, y) => path.move_to(x, y),
                Step::Line(x, y) => path.line_to(x, y),
                Step::Quad(x1, y1, x, y) => path.quad_to(x1, y1, x, y),
                Step::Cubic(x1, y1, x2, y2, x, y) => path.cubic_to(x1, y1, x2, y2, x, y),
                Step::Close => path.close(),
            }
        }
        let Some(edges) = path
            .finish()
            .and_then(|path| path.stroke(&stroke, resolution))
        else {
            continue;
        };
        let lines = outline(&edges, scale);
        if let Some(extent) = extent(&lines) {
            clips.push(Clip {
                lines,
                extent,
                rule: Rule::NonZero,
            });
        }
    }
    let items = (0..clips.len())
        .map(|clip| Item::Fill {
            clips: vec![clip],
            brush: solid([0.0, 0.0, 0.0, 1.0]),
        })
        .collect::<Vec<_>>();
    (!items.is_empty()).then(|| Painted {
        bounds: Rectangle::from_size((width.cast_signed(), height.cast_signed()).into()),
        clips,
        items,
        foreground: false,
    })
}

struct Painter {
    clips: Vec<Clip>,
}

#[derive(Default)]
struct Cut {
    clips: Vec<usize>,
    within: Vec<Vec<Item>>,
    nothing: bool,
}

impl Painter {
    fn children(&mut self, group: &usvg::Group, transform: Transform) -> Painting<Vec<Item>> {
        let mut items = Vec::new();
        for node in group.children() {
            match node {
                usvg::Node::Group(group) => self.group(group, transform, &mut items)?,
                usvg::Node::Path(path) => self.path(path, transform, &mut items)?,
                usvg::Node::Text(text) => self.group(text.flattened(), transform, &mut items)?,
                usvg::Node::Image(_) => return Err(Unpainted),
            }
        }
        Ok(items)
    }

    fn group(
        &mut self,
        group: &usvg::Group,
        transform: Transform,
        items: &mut Vec<Item>,
    ) -> Painting<()> {
        if !group.filters().is_empty()
            || group.mask().is_some()
            || group.blend_mode() != usvg::BlendMode::Normal
        {
            return Err(Unpainted);
        }
        let transform = transform.pre_concat(group.transform());
        let mut inner = self.children(group, transform)?;
        if !group.should_isolate() {
            items.append(&mut inner);
            return Ok(());
        }
        let cut = match group.clip_path() {
            Some(clip) => self.cut(clip, transform)?,
            None => Cut::default(),
        };
        if cut.nothing || inner.is_empty() {
            return Ok(());
        }
        for shapes in cut.within {
            inner.push(Item::Layer {
                mode: CompositeMode::DestIn,
                clips: Vec::new(),
                items: shapes,
                opacity: 1.0,
            });
        }
        let opacity = group.opacity().get();
        // One fill alone fades as its brush does.
        if cut.clips.is_empty()
            && let [Item::Fill { brush, .. }] = inner.as_mut_slice()
        {
            for (_, color) in &mut brush.stops {
                *color = color.map(|channel| channel * opacity);
            }
            items.append(&mut inner);
            return Ok(());
        }
        items.push(Item::Layer {
            mode: CompositeMode::SrcOver,
            clips: cut.clips,
            items: inner,
            opacity,
        });
        Ok(())
    }

    fn cut(&mut self, clip: &usvg::ClipPath, transform: Transform) -> Painting<Cut> {
        let mut shapes = Vec::new();
        clip_shapes(
            clip.root(),
            transform.pre_concat(clip.transform()),
            &mut shapes,
        )?;
        let mut cut = match shapes.as_slice() {
            [] => Cut {
                nothing: true,
                ..Cut::default()
            },
            [(lines, rule)] => match extent(lines) {
                Some(extent) => {
                    self.clips.push(Clip {
                        lines: lines.clone(),
                        extent,
                        rule: *rule,
                    });
                    Cut {
                        clips: vec![self.clips.len() - 1],
                        ..Cut::default()
                    }
                }
                None => Cut {
                    nothing: true,
                    ..Cut::default()
                },
            },
            _ => {
                let fills = shapes
                    .into_iter()
                    .filter_map(|(lines, rule)| self.fill_of(lines, rule, solid([1.0; 4])))
                    .collect::<Vec<_>>();
                Cut {
                    nothing: fills.is_empty(),
                    within: vec![fills],
                    ..Cut::default()
                }
            }
        };
        if let Some(inner) = clip.clip_path() {
            let inner = self.cut(inner, transform)?;
            cut.nothing |= inner.nothing;
            cut.clips.extend(inner.clips);
            cut.within.extend(inner.within);
        }
        if cut.clips.len() > MOST_CLIPS {
            return Err(Unpainted);
        }
        Ok(cut)
    }

    fn path(
        &mut self,
        path: &usvg::Path,
        transform: Transform,
        items: &mut Vec<Item>,
    ) -> Painting<()> {
        if !path.is_visible() {
            return Ok(());
        }
        if path.paint_order() == usvg::PaintOrder::FillAndStroke {
            self.fill(path, transform, items)?;
            self.stroke(path, transform, items)
        } else {
            self.stroke(path, transform, items)?;
            self.fill(path, transform, items)
        }
    }

    fn fill(
        &mut self,
        path: &usvg::Path,
        transform: Transform,
        items: &mut Vec<Item>,
    ) -> Painting<()> {
        let Some(fill) = path.fill() else {
            return Ok(());
        };
        // A line straight across or down fills nothing.
        let bounds = path.data().bounds();
        if bounds.width() == 0.0 || bounds.height() == 0.0 {
            return Ok(());
        }
        let Some(brush) = brush(fill.paint(), fill.opacity(), transform)? else {
            return Ok(());
        };
        let lines = outline(path.data(), transform);
        items.extend(self.fill_of(lines, rule(fill.rule()), brush));
        Ok(())
    }

    fn stroke(
        &mut self,
        path: &usvg::Path,
        transform: Transform,
        items: &mut Vec<Item>,
    ) -> Painting<()> {
        let Some(stroke) = path.stroke() else {
            return Ok(());
        };
        let Some(brush) = brush(stroke.paint(), stroke.opacity(), transform)? else {
            return Ok(());
        };
        let style = stroke.to_tiny_skia();
        let resolution = PathStroker::compute_resolution_scale(&transform);
        let dashed;
        let data = match &style.dash {
            Some(dash) => {
                let Some(path) = path.data().dash(dash, resolution) else {
                    return Ok(());
                };
                dashed = path;
                &dashed
            }
            None => path.data(),
        };
        let Some(stroked) = data.stroke(&style, resolution) else {
            return Ok(());
        };
        items.extend(self.fill_of(outline(&stroked, transform), Rule::NonZero, brush));
        Ok(())
    }

    fn fill_of(&mut self, lines: Vec<[f32; 4]>, rule: Rule, brush: Brush) -> Option<Item> {
        let extent = extent(&lines)?;
        self.clips.push(Clip {
            lines,
            extent,
            rule,
        });
        Some(Item::Fill {
            clips: vec![self.clips.len() - 1],
            brush,
        })
    }
}

fn solid(color: [f32; 4]) -> Brush {
    Brush {
        kind: Kind::Solid,
        stops: vec![(0.0, color)],
        extend: Extend::Pad,
        inverse: Affine::IDENTITY,
    }
}

fn clip_shapes(
    group: &usvg::Group,
    transform: Transform,
    shapes: &mut Vec<(Vec<[f32; 4]>, Rule)>,
) -> Painting<()> {
    for node in group.children() {
        match node {
            usvg::Node::Path(path) => {
                let Some(fill) = path.fill().filter(|_| path.is_visible()) else {
                    continue;
                };
                shapes.push((outline(path.data(), transform), rule(fill.rule())));
            }
            usvg::Node::Text(text) => clip_shapes(text.flattened(), transform, shapes)?,
            usvg::Node::Group(group) => {
                if group.clip_path().is_some() {
                    return Err(Unpainted);
                }
                clip_shapes(group, transform.pre_concat(group.transform()), shapes)?;
            }
            usvg::Node::Image(_) => {}
        }
    }
    Ok(())
}

fn rule(rule: usvg::FillRule) -> Rule {
    match rule {
        usvg::FillRule::NonZero => Rule::NonZero,
        usvg::FillRule::EvenOdd => Rule::EvenOdd,
    }
}

fn outline(path: &Path, transform: Transform) -> Vec<[f32; 4]> {
    let at = |point: usvg::tiny_skia_path::Point| {
        (
            transform.sx * point.x + transform.kx * point.y + transform.tx,
            transform.ky * point.x + transform.sy * point.y + transform.ty,
        )
    };
    let mut outline = Outline::default();
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(to) => {
                let (x, y) = at(to);
                outline.move_to(x, y);
            }
            PathSegment::LineTo(to) => {
                let (x, y) = at(to);
                outline.line_to(x, y);
            }
            PathSegment::QuadTo(control, to) => {
                let (x1, y1) = at(control);
                let (x, y) = at(to);
                outline.quad_to(x1, y1, x, y);
            }
            PathSegment::CubicTo(first, second, to) => {
                let (x1, y1) = at(first);
                let (x2, y2) = at(second);
                let (x, y) = at(to);
                outline.cubic_to(x1, y1, x2, y2, x, y);
            }
            PathSegment::Close => outline.close(),
        }
    }
    outline.lines()
}

fn brush(
    paint: &usvg::Paint,
    opacity: usvg::Opacity,
    transform: Transform,
) -> Painting<Option<Brush>> {
    let opacity = opacity.get();
    let (base, kind): (&usvg::BaseGradient, Kind) = match paint {
        usvg::Paint::Color(color) => {
            return Ok(Some(solid(premultiplied(unmultiplied(*color, opacity)))));
        }
        usvg::Paint::LinearGradient(gradient) => (
            &**gradient,
            Kind::Linear {
                from: [gradient.x1(), gradient.y1()],
                to: [gradient.x2(), gradient.y2()],
            },
        ),
        usvg::Paint::RadialGradient(gradient) => (
            &**gradient,
            Kind::Radial {
                from: [gradient.fx(), gradient.fy()],
                from_radius: gradient.fr().get(),
                to: [gradient.cx(), gradient.cy()],
                to_radius: gradient.r().get(),
            },
        ),
        usvg::Paint::Pattern(_) => return Err(Unpainted),
    };
    let stops: Vec<(f32, [f32; 4])> = base
        .stops()
        .iter()
        .map(|stop| {
            (
                stop.offset().get(),
                unmultiplied(stop.color(), stop.opacity().get() * opacity),
            )
        })
        .collect();
    if stops.len() > MOST_STOPS {
        return Err(Unpainted);
    }
    let Some(&(_, last)) = stops.last() else {
        return Ok(None);
    };
    if let Kind::Linear { from, to } = kind
        && (to[0] - from[0]).hypot(to[1] - from[1]) < f32::EPSILON
    {
        // The line has no way along it: as resvg has it, the last color
        // padded all round.
        return match base.spread_method() {
            usvg::SpreadMethod::Pad => Ok(Some(solid(premultiplied(last)))),
            _ => Err(Unpainted),
        };
    }
    // A color line squashed flat paints nothing.
    let Some(inverse) = transform.pre_concat(base.transform()).invert() else {
        return Ok(None);
    };
    let extend = match base.spread_method() {
        usvg::SpreadMethod::Pad => Extend::Pad,
        usvg::SpreadMethod::Reflect => Extend::Reflect,
        usvg::SpreadMethod::Repeat => Extend::Repeat,
    };
    Ok(Some(Brush {
        kind,
        stops: mixed_before_multiplied(&stops),
        extend,
        inverse: Affine {
            xx: inverse.sx,
            xy: inverse.kx,
            dx: inverse.tx,
            yx: inverse.ky,
            yy: inverse.sy,
            dy: inverse.ty,
        },
    }))
}

fn unmultiplied(color: usvg::Color, alpha: f32) -> [f32; 4] {
    let channel = |value: u8| f32::from(value) / 255.0;
    [
        channel(color.red),
        channel(color.green),
        channel(color.blue),
        alpha.clamp(0.0, 1.0),
    ]
}

pub(crate) fn premultiplied([red, green, blue, alpha]: [f32; 4]) -> [f32; 4] {
    [red * alpha, green * alpha, blue * alpha, alpha]
}

fn mixed_before_multiplied(stops: &[(f32, [f32; 4])]) -> Vec<(f32, [f32; 4])> {
    #[expect(clippy::float_cmp, reason = "stops alike are those exactly alike")]
    let differ = |(_, one): &(f32, [f32; 4]), (_, other): &(f32, [f32; 4])| {
        one[3] != other[3] && one[..3] != other[..3]
    };
    let pairs = stops
        .windows(2)
        .filter(|pair| differ(&pair[0], &pair[1]))
        .count();
    let between = (MOST_STOPS - stops.len())
        .checked_div(pairs)
        .map_or(0, |room| room.min(BETWEEN));
    let mut mixed = Vec::with_capacity(stops.len() + pairs * between);
    for (index, &(offset, color)) in stops.iter().enumerate() {
        if let Some(&(before, from)) = index.checked_sub(1).map(|at| &stops[at])
            && differ(&(before, from), &(offset, color))
        {
            for step in 1..=between {
                let share = step as f32 / (between + 1) as f32;
                let color = std::array::from_fn(|channel| {
                    from[channel] + (color[channel] - from[channel]) * share
                });
                mixed.push((before + (offset - before) * share, premultiplied(color)));
            }
        }
        mixed.push((offset, premultiplied(color)));
    }
    mixed
}

#[cfg(test)]
mod tests {
    use resvg::tiny_skia::Pixmap;

    use super::*;
    use crate::{
        color_glyphs::{Job, draw},
        gpu,
        raster::Rasterizer,
    };

    const SIDE: u32 = 48;

    fn tree(body: &str) -> usvg::Tree {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">{body}</svg>"#
        );
        usvg::Tree::from_str(&svg, &usvg::Options::default()).expect("an svg")
    }

    fn drawn(tree: &usvg::Tree) -> Vec<u8> {
        let painted = painted(tree, (SIDE, SIDE)).expect("painted");
        let mut gpu = crate::gpu::testing::Gpu::any().expect("a GPU");
        let side = SIDE.cast_signed();
        let target = gpu::texture(&mut gpu.renderer, "test", (side, side)).expect("a texture");
        let job = Job {
            painted: &painted,
            target: &target,
            at: (0, 0).into(),
        };
        draw(&mut gpu.renderer, &mut Rasterizer::default(), &[job]).expect("drawn");
        let whole = Rectangle::from_size((side, side).into());
        crate::gpu::testing::read(&mut gpu.renderer, &target, whole)
            .expect("read back")
            .pixels
    }

    fn rendered(tree: &usvg::Tree) -> Vec<u8> {
        let mut pixmap = Pixmap::new(SIDE, SIDE).expect("a pixmap");
        resvg::render(tree, Transform::from_scale(3.0, 3.0), &mut pixmap.as_mut());
        pixmap.data().to_vec()
    }

    fn apart(body: &str) -> (f64, f64) {
        let tree = tree(body);
        let (drawn, rendered) = (drawn(&tree), rendered(&tree));
        let differences: Vec<u8> = drawn
            .iter()
            .zip(&rendered)
            .map(|(one, other)| one.abs_diff(*other))
            .collect();
        let mean =
            differences.iter().map(|&d| f64::from(d)).sum::<f64>() / differences.len() as f64;
        let far = differences.iter().filter(|&&d| d > 6).count() as f64 / differences.len() as f64;
        (mean, far)
    }

    #[test]
    fn what_the_gpu_draws_is_what_resvg_draws() {
        for (what, body) in [
            (
                "a group faded as one",
                r##"<g opacity="0.5"><rect x="1" y="1" width="9" height="9" fill="#e01b24"/><circle cx="10" cy="10" r="5" fill="#3584e4"/></g>"##,
            ),
            (
                "a colour line fading out and reflected",
                r##"<defs><linearGradient id="g" x1="2" y1="0" x2="8" y2="4" gradientUnits="userSpaceOnUse" spreadMethod="reflect"><stop offset="0" stop-color="#ffffff" stop-opacity="1"/><stop offset="1" stop-color="#1a5fb4" stop-opacity="0.1"/></linearGradient></defs><rect width="16" height="16" fill="url(#g)"/>"##,
            ),
            (
                "a colour line round a focal point",
                r##"<defs><radialGradient id="g" cx="8" cy="8" r="7" fx="5" fy="6" gradientUnits="userSpaceOnUse"><stop offset="0.1" stop-color="#f6d32d"/><stop offset="0.9" stop-color="#c01c28"/></radialGradient></defs><circle cx="8" cy="8" r="7" fill="url(#g)"/>"##,
            ),
            (
                "strokes, joined round and dashed",
                r##"<path d="M2 2L14 4L6 14" fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linejoin="round"/><path d="M1 8h14" stroke="#26a269" stroke-width="2" stroke-dasharray="3 1.5" stroke-linecap="round"/>"##,
            ),
            (
                "a ring filled even-odd",
                r##"<path d="M8 1a7 7 0 1 0 0.01 0zM8 4a4 4 0 1 0 0.01 0z" fill="#613583" fill-rule="evenodd"/>"##,
            ),
            (
                "turned and skewed",
                r##"<g transform="rotate(20 8 8) skewX(10)"><rect x="3" y="3" width="10" height="6" rx="2" fill="#986a44"/></g>"##,
            ),
            (
                "clipped to one shape",
                r##"<defs><clipPath id="c"><rect x="3" y="3" width="8" height="8" rx="3"/></clipPath></defs><g clip-path="url(#c)"><rect width="16" height="16" fill="#33d17a"/><circle cx="12" cy="12" r="5" fill="#c64600"/></g>"##,
            ),
            (
                "clipped to two shapes, within another clip",
                r##"<defs><clipPath id="o"><rect width="16" height="9"/></clipPath><clipPath id="c" clip-path="url(#o)"><circle cx="5" cy="8" r="4"/><circle cx="11" cy="8" r="4"/></clipPath></defs><rect width="16" height="16" fill="#1c71d8" clip-path="url(#c)"/>"##,
            ),
        ] {
            let (mean, far) = apart(body);
            assert!(
                mean < 1.0 && far < 0.02,
                "{what}: {mean} apart on average, {far} far"
            );
        }
    }

    #[test]
    fn what_the_painter_cannot_draw_is_left_to_resvg() {
        for body in [
            r#"<defs><mask id="m"><rect width="8" height="16" fill="white"/></mask></defs><rect width="16" height="16" mask="url(#m)"/>"#,
            r#"<defs><filter id="f"><feGaussianBlur stdDeviation="1"/></filter></defs><rect width="16" height="16" filter="url(#f)"/>"#,
            r#"<g style="mix-blend-mode:multiply"><rect width="16" height="16"/></g>"#,
        ] {
            assert!(painted(&tree(body), (SIDE, SIDE)).is_err(), "{body}");
        }
    }
}
