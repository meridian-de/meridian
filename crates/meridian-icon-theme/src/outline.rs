//! Turns the strokes of a symbolic icon into filled outlines with the
//! stroker resvg draws them with, as symbolic coloring fills every shape:
//! filled nonzero, they cover what the strokes did, crossings and retraced
//! lines too. A path with the id `slash` cuts a gap from everything else:
//! no part comes within `GAP` of the line it lies on, a stroke's round end
//! included.

use std::fmt::Write as _;

use resvg::usvg::{
    self, Node, Paint,
    tiny_skia_path::{Path, PathBuilder, PathSegment, PathStroker, Point, Transform},
};

const GAP: f32 = 1.75;

const STEPS: u16 = 48;

#[derive(Clone, Copy)]
struct Slash {
    from: Point,
    normal: Point,
}

impl Slash {
    fn of(path: &usvg::Path) -> Self {
        let data = path
            .data()
            .clone()
            .transform(path.abs_transform())
            .expect("a slash keeps its shape");
        let points = data.points();
        let (from, to) = (points[0], points[points.len() - 1]);
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let length = dx.hypot(dy);
        Self {
            from,
            normal: Point::from_xy(-dy / length, dx / length),
        }
    }

    fn side(self, point: Point) -> f32 {
        (point.x - self.from.x) * self.normal.x + (point.y - self.from.y) * self.normal.y
    }
}

fn runs(path: &Path) -> Vec<(Vec<Point>, bool)> {
    let mut runs: Vec<(Vec<Point>, bool)> = Vec::new();
    let mut last = Point::zero();
    let along = |step: u16| f32::from(step) / f32::from(STEPS);
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(to) => {
                runs.push((vec![to], false));
                last = to;
            }
            PathSegment::LineTo(to) => {
                if let Some((run, _)) = runs.last_mut() {
                    run.push(to);
                }
                last = to;
            }
            PathSegment::QuadTo(control, to) => {
                if let Some((run, _)) = runs.last_mut() {
                    for step in 1..=STEPS {
                        let t = along(step);
                        let u = 1.0 - t;
                        run.push(Point::from_xy(
                            u * u * last.x + 2.0 * u * t * control.x + t * t * to.x,
                            u * u * last.y + 2.0 * u * t * control.y + t * t * to.y,
                        ));
                    }
                }
                last = to;
            }
            PathSegment::CubicTo(first, second, to) => {
                if let Some((run, _)) = runs.last_mut() {
                    for step in 1..=STEPS {
                        let t = along(step);
                        let u = 1.0 - t;
                        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                        run.push(Point::from_xy(
                            a * last.x + b * first.x + c * second.x + d * to.x,
                            a * last.y + b * first.y + c * second.y + d * to.y,
                        ));
                    }
                }
                last = to;
            }
            PathSegment::Close => {
                if let Some((run, closed)) = runs.last_mut() {
                    *closed = true;
                    last = run[0];
                }
            }
        }
    }
    runs
}

fn crossing(slash: Slash, one: Point, other: Point, at: f32) -> Point {
    let (a, b) = (slash.side(one), slash.side(other));
    let t = (at - a) / (b - a);
    Point::from_xy(one.x + (other.x - one.x) * t, one.y + (other.y - one.y) * t)
}

enum Cut {
    Clear,
    Gone,
    Kept(Path),
}

fn cut_line(path: &Path, slash: Slash, keep: f32) -> Cut {
    let runs = runs(path);
    let near = |point: &Point| slash.side(*point).abs() < keep;
    if !runs.iter().any(|(points, _)| points.iter().any(near)) {
        return Cut::Clear;
    }
    let mut pieces: Vec<Vec<Point>> = Vec::new();
    for (mut points, closed) in runs {
        if closed {
            points.push(points[0]);
        }
        let mut piece: Vec<Point> = Vec::new();
        for pair in points.windows(2) {
            let (one, other) = (pair[0], pair[1]);
            let (a, b) = (slash.side(one), slash.side(other));
            if piece.is_empty() && a.abs() >= keep {
                piece.push(one);
            }
            // Where the step leaves and enters the band, in its order.
            let mut edges: Vec<(f32, bool)> = Vec::new();
            for at in [keep, -keep] {
                if (a - at) * (b - at) < 0.0 {
                    let t = (at - a) / (b - a);
                    // Into the band when the step heads toward its middle.
                    edges.push((t, (b - a) * at < 0.0));
                }
            }
            edges.sort_by(|x, y| x.0.total_cmp(&y.0));
            for (t, entering) in edges {
                let point =
                    Point::from_xy(one.x + (other.x - one.x) * t, one.y + (other.y - one.y) * t);
                piece.push(point);
                if entering {
                    pieces.push(std::mem::take(&mut piece));
                }
            }
            if b.abs() >= keep && !piece.is_empty() {
                piece.push(other);
            }
        }
        if piece.len() > 1 {
            pieces.push(piece);
        }
    }
    // What is left of a part between two crossings of the band, shorter
    // than a unit, would be a speck.
    let length = |piece: &Vec<Point>| -> f32 {
        piece
            .windows(2)
            .map(|pair| (pair[1].x - pair[0].x).hypot(pair[1].y - pair[0].y))
            .sum()
    };
    let mut builder = PathBuilder::new();
    for piece in pieces
        .into_iter()
        .filter(|piece| piece.len() > 1 && length(piece) >= 1.0)
    {
        builder.move_to(piece[0].x, piece[0].y);
        for point in &piece[1..] {
            builder.line_to(point.x, point.y);
        }
    }
    builder.finish().map_or(Cut::Gone, Cut::Kept)
}

fn cut_fill(path: &Path, slash: Slash, keep: f32) -> Option<Path> {
    let runs = runs(path);
    if !runs
        .iter()
        .any(|(points, _)| points.iter().any(|point| slash.side(*point).abs() < keep))
    {
        return None;
    }
    let mut builder = PathBuilder::new();
    for (points, _) in runs {
        // Each run cut to either side of the band, one half-plane at a time.
        for sign in [1.0f32, -1.0] {
            let inside = |point: &Point| sign * slash.side(*point) >= keep;
            let mut kept = Vec::new();
            for index in 0..points.len() {
                let (one, other) = (points[index], points[(index + 1) % points.len()]);
                match (inside(&one), inside(&other)) {
                    (true, true) => kept.push(other),
                    (true, false) => kept.push(crossing(slash, one, other, sign * keep)),
                    (false, true) => {
                        kept.push(crossing(slash, one, other, sign * keep));
                        kept.push(other);
                    }
                    (false, false) => {}
                }
            }
            if kept.len() > 2 {
                builder.move_to(kept[0].x, kept[0].y);
                for point in &kept[1..] {
                    builder.line_to(point.x, point.y);
                }
                builder.close();
            }
        }
    }
    builder.finish()
}

/// `svg` with every stroke an outline; as it is when it strokes nothing.
pub fn outlined(name: &str, svg: &str) -> String {
    if !svg.contains("stroke") {
        return svg.to_owned();
    }
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default())
        .unwrap_or_else(|error| panic!("{name} does not read as SVG: {error}"));
    let mut body = String::new();
    let slash = slash_in(tree.root());
    group(tree.root(), &mut body, name, slash);
    let size = tree.size();
    let (w, h) = (size.width(), size.height());
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" \
         viewBox=\"0 0 {w} {h}\">{body}</svg>\n"
    )
}

fn slash_in(group: &usvg::Group) -> Option<Slash> {
    group.children().iter().find_map(|child| match child {
        Node::Group(inner) => slash_in(inner),
        Node::Path(path) if path.id() == "slash" => Some(Slash::of(path)),
        _ => None,
    })
}

fn group(group: &usvg::Group, out: &mut String, name: &str, slash: Option<Slash>) {
    assert!(
        group.clip_path().is_none() && group.mask().is_none() && group.filters().is_empty(),
        "{name}: a clip, mask or filter"
    );
    let opacity = group.opacity().get();
    if opacity < 1.0 {
        let _ = write!(out, "<g opacity=\"{}\">", number(opacity));
    }
    for child in group.children() {
        match child {
            Node::Group(inner) => self::group(inner, out, name, slash),
            Node::Path(path) if path.is_visible() => {
                let slash = slash.filter(|_| path.id() != "slash");
                if path.paint_order() == usvg::PaintOrder::FillAndStroke {
                    fill(path, out, name, slash);
                    stroke(path, out, name, slash);
                } else {
                    stroke(path, out, name, slash);
                    fill(path, out, name, slash);
                }
            }
            Node::Path(_) => {}
            _ => panic!("{name}: an image or text"),
        }
    }
    if opacity < 1.0 {
        out.push_str("</g>");
    }
}

fn fill(path: &usvg::Path, out: &mut String, name: &str, slash: Option<Slash>) {
    let Some(fill) = path.fill() else { return };
    let rule = match fill.rule() {
        usvg::FillRule::EvenOdd => " fill-rule=\"evenodd\"",
        usvg::FillRule::NonZero => "",
    };
    let data = path
        .data()
        .clone()
        .transform(path.abs_transform())
        .expect("a transform that keeps the shape");
    let data = match slash.and_then(|slash| cut_fill(&data, slash, GAP)) {
        Some(cut) => {
            assert!(rule.is_empty(), "{name}: a slash across a shape with holes");
            cut
        }
        None => data,
    };
    shape(&data, fill.paint(), fill.opacity().get(), rule, out, name);
}

fn stroke(path: &usvg::Path, out: &mut String, name: &str, slash: Option<Slash>) {
    let Some(stroke) = path.stroke() else { return };
    let mut style = stroke.to_tiny_skia();
    assert!(style.dash.is_none(), "{name}: a dashed stroke");
    // Fine enough for the largest an icon is drawn, 512 pixels from 16.
    let resolution = PathStroker::compute_resolution_scale(&Transform::from_scale(64.0, 64.0));
    let transform = path.abs_transform();
    let (sx, sy) = (
        transform.sx.hypot(transform.ky),
        transform.kx.hypot(transform.sy),
    );
    assert!((sx - sy).abs() < 1e-4, "{name}: a stroke scaled unevenly");
    style.width *= sx;
    let data = path
        .data()
        .clone()
        .transform(transform)
        .expect("a transform that keeps the shape");
    let data = match slash.map(|slash| cut_line(&data, slash, GAP + style.width / 2.0)) {
        Some(Cut::Kept(cut)) => cut,
        Some(Cut::Gone) => return,
        Some(Cut::Clear) | None => data,
    };
    let outline = data
        .stroke(&style, resolution)
        .unwrap_or_else(|| panic!("{name}: a stroke covering nothing"));
    shape(
        &outline,
        stroke.paint(),
        stroke.opacity().get(),
        "",
        out,
        name,
    );
}

fn shape(data: &Path, paint: &Paint, opacity: f32, rule: &str, out: &mut String, name: &str) {
    let Paint::Color(color) = paint else {
        panic!("{name}: a paint other than a colour")
    };
    let mut d = String::new();
    let p = |point: Point| format!("{} {}", number(point.x), number(point.y));
    for segment in data.segments() {
        let _ = match segment {
            PathSegment::MoveTo(to) => write!(d, "M{}", p(to)),
            PathSegment::LineTo(to) => write!(d, "L{}", p(to)),
            PathSegment::QuadTo(control, to) => write!(d, "Q{} {}", p(control), p(to)),
            PathSegment::CubicTo(first, second, to) => {
                write!(d, "C{} {} {}", p(first), p(second), p(to))
            }
            PathSegment::Close => write!(d, "Z"),
        };
    }
    let alpha = if opacity < 1.0 {
        format!(" fill-opacity=\"{}\"", number(opacity))
    } else {
        String::new()
    };
    let _ = write!(
        out,
        "<path d=\"{d}\" fill=\"#{:02x}{:02x}{:02x}\"{alpha}{rule}/>",
        color.red, color.green, color.blue
    );
}

fn number(value: f32) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}
