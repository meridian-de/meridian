//! What a node shows itself, its paths, text, fields and glyphs.

use meridian_canvas::{
    Color, Glyph, Icon, Image, ImageId, NodeData, PathElement, Point, Rect, Rectangle, Spinner,
    Stroke, Text, Transform,
};
use meridian_style::alpha;
use meridian_text::{Set, Spot};

use super::{
    CARET, DIMMED, Drawing,
    look::{covered, dims_text_only, underlines},
};
use crate::{
    entry::Field,
    tree::{self, Node, Place, Shown},
    view::{self, Align, Look, Pictured, Segment, Trace},
};

struct PictureFrame {
    image: ImageId,
    source: Rect,
    rect: Rect,
    blocks: u8,
    transform: Transform,
}

struct FieldBand {
    top: f32,
    height: f32,
    clip: Option<(f32, f32)>,
}

impl FieldBand {
    fn contains(&self, y0: f32, y1: f32) -> bool {
        self.clip
            .is_none_or(|(min_y, max_y)| y1 >= min_y && y0 <= max_y)
    }
}

fn fitted_source(size: (u32, u32), place: Place) -> (Rect, Rect) {
    let source = Rect {
        x: 0.0,
        y: 0.0,
        width: size.0 as f32,
        height: size.1 as f32,
    };
    (source, fitted(source, place))
}

fn held_picture(
    image: &crate::image::Image,
    part: Option<(f32, f32, f32, f32)>,
    blocks: u8,
    fit_whole: bool,
    place: Place,
    whole: Rect,
) -> Option<PictureFrame> {
    let size = image.size();
    if fit_whole && part.is_none() {
        return (size.0 > 0 && size.1 > 0).then(|| {
            let (source, rect) = fitted_source(size, place);
            PictureFrame {
                image: image.id(),
                source,
                rect,
                blocks,
                transform: Transform::Normal,
            }
        });
    }
    Some(PictureFrame {
        image: image.id(),
        source: part.map_or_else(
            || covered(size, place),
            |(x, y, width, height)| Rect {
                x,
                y,
                width,
                height,
            },
        ),
        rect: whole,
        blocks,
        transform: Transform::Normal,
    })
}

fn field_strip(origin: Point, rect: [f32; 4], color: Color) -> NodeData {
    NodeData::Rectangle(Rectangle {
        rect: Rect {
            x: origin.x + rect[0],
            y: origin.y + rect[1],
            width: rect[2],
            height: rect[3],
        },
        radii: [2.0; 4],
        color,
        bottom: None,
        border: None,
    })
}

impl Drawing<'_> {
    pub(super) fn content<M>(&mut self, node: &mut Node<M>) -> Vec<NodeData> {
        let typing = node.touched.typing;
        let place = node.place;
        let label_dim = if dims_text_only(node) {
            node.look.opacity
        } else {
            1.0
        };
        match &mut node.shown {
            Shown::Entry(field) => self.field(field, typing, place),
            Shown::Spinner => vec![NodeData::Spinner(Spinner {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: place.width,
                    height: place.height,
                },
                color: self.foreground,
            })],
            Shown::Picture(pictured) => self.picture(pictured, &node.look, place),
            Shown::Label(text) => self.text(text, typing, place, node.layout.align[0], label_dim),
            Shown::Path(path) => vec![self.path(path, place)],
            Shown::Levels(spec) => crate::levels::levels_nodes(spec, place, self.foreground),
            Shown::Icon(icon) if icon.names.is_empty() => Vec::new(),
            Shown::Icon(icon) => vec![NodeData::Icon(Icon {
                rect: Rect {
                    x: ((place.width - icon.size) / 2.0).floor(),
                    y: ((place.height - icon.size) / 2.0).floor(),
                    width: icon.size,
                    height: icon.size,
                },
                names: icon.names.clone(),
                palette: [
                    icon.color
                        .map_or(self.foreground, |paint| paint.over(self.foreground)),
                    self.signals[0],
                    self.signals[1],
                    self.signals[2],
                ],
            })],
            _ => Vec::new(),
        }
    }

    fn picture(&mut self, pictured: &Pictured, look: &Look, place: Place) -> Vec<NodeData> {
        if place.width <= 0.0 || place.height <= 0.0 {
            return Vec::new();
        }
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        };
        let room = (place.width * self.scale, place.height * self.scale);
        self.resolve_picture(pictured, place, whole, room)
            .map(|frame| {
                NodeData::Image(Image {
                    rect: frame.rect,
                    image: frame.image,
                    source: Some(frame.source),
                    radii: look.drawn_radii(frame.rect.width, frame.rect.height),
                    blocks: frame.blocks,
                    transform: frame.transform,
                })
            })
            .into_iter()
            .collect()
    }

    fn resolve_picture(
        &mut self,
        pictured: &Pictured,
        place: Place,
        whole: Rect,
        room: (f32, f32),
    ) -> Option<PictureFrame> {
        let plain = |image, source, rect| PictureFrame {
            image,
            source,
            rect,
            blocks: 0,
            transform: Transform::Normal,
        };
        match pictured {
            Pictured::File(path) => self
                .pictures
                .picture(path, room, true)
                .map(|(image, size)| plain(image, covered(size, place), whole)),
            Pictured::Whole(path) => self
                .pictures
                .picture(path, room, false)
                .filter(|&(_, (width, height))| width > 0 && height > 0)
                .map(|(image, size)| {
                    let (source, rect) = fitted_source(size, place);
                    plain(image, source, rect)
                }),
            Pictured::Thumbnail { path, max_side } => self
                .pictures
                .thumbnail(path, *max_side)
                .map(|(image, size)| plain(image, covered(size, place), whole)),
            Pictured::Bytes {
                bytes,
                fitted: fit_whole,
                ..
            } => self
                .pictures
                .picture_bytes(bytes, room, !*fit_whole)
                .filter(|&(_, (width, height))| width > 0 && height > 0)
                .map(|(image, size)| {
                    if *fit_whole {
                        let (source, rect) = fitted_source(size, place);
                        plain(image, source, rect)
                    } else {
                        plain(image, covered(size, place), whole)
                    }
                }),
            Pictured::Live {
                sink,
                fit,
                transform,
                ..
            } => {
                if let Some(surface) = &self.surface {
                    sink.attach_surface(surface);
                }
                let transform = *transform;
                sink.current()
                    .filter(|&(_, (w, h))| w > 0 && h > 0)
                    .map(|(image, size)| {
                        let (source, rect) =
                            live_placement(size, place, room, self.scale, *fit, transform);
                        PictureFrame {
                            image,
                            source,
                            rect,
                            blocks: 0,
                            transform,
                        }
                    })
            }
            Pictured::Held {
                image,
                part,
                blocks,
                fitted: fit_whole,
            } => held_picture(image, *part, *blocks, *fit_whole, place, whole),
        }
    }

    fn path(&self, path: &view::Path, place: Place) -> NodeData {
        let at = |x: f32, y: f32| {
            if path.pixels {
                Point { x, y }
            } else {
                Point {
                    x: x * place.width,
                    y: y * place.height,
                }
            }
        };
        let elements = path
            .segments
            .iter()
            .map(|segment| match *segment {
                Segment::Move(x, y) => PathElement::Move(at(x, y)),
                Segment::Line(x, y) => PathElement::Line(at(x, y)),
                Segment::Quad(cx, cy, x, y) => PathElement::Quadratic(at(cx, cy), at(x, y)),
                Segment::Cubic(c1x, c1y, c2x, c2y, x, y) => {
                    PathElement::Cubic(at(c1x, c1y), at(c2x, c2y), at(x, y))
                }
                Segment::Close => PathElement::Close,
            })
            .collect();
        let paint = match path.trace {
            Trace::Fill(paint) => meridian_canvas::Paint::Fill {
                rule: path.fill_rule,
                color: paint.over(self.foreground),
            },
            Trace::Line(width, paint) => meridian_canvas::Paint::Stroke(Stroke {
                width,
                cap: path.cap,
                join: path.join,
                miter_limit: path.miter_limit,
                dashes: path.dashes.clone(),
                dash_offset: path.dash_offset,
                color: paint.over(self.foreground),
            }),
        };
        NodeData::Path(meridian_canvas::Path { elements, paint })
    }

    /// A label's text nodes, its text centered down its place, and across
    /// it unless the label is `aligned` to one side, where it keeps to that
    /// side of its place too.
    fn text(
        &mut self,
        text: &tree::Text,
        typing: bool,
        place: Place,
        aligned: Align,
        dim: f32,
    ) -> Vec<NodeData> {
        let (Some(set), Some((x, y))) = (
            text.shown(),
            text.origin(place.width, place.height, aligned),
        ) else {
            return Vec::new();
        };
        let origin = Point { x, y };
        let mut nodes = Vec::new();
        if typing && text.label.selectable {
            for [x0, y0, x1, y1] in text.selection_boxes() {
                nodes.push(NodeData::Rectangle(Rectangle {
                    rect: Rect {
                        x: x + x0,
                        y: y + y0,
                        width: x1 - x0,
                        height: y1 - y0,
                    },
                    radii: [2.0; 4],
                    color: self.selection,
                    bottom: None,
                    border: None,
                }));
            }
        }
        let color = alpha(
            text.label
                .color
                .map_or(self.foreground, |paint| paint.over(self.foreground)),
            dim,
        );
        nodes.extend(self.styled_glyphs(
            set,
            origin,
            color,
            &text.label.links,
            &text.label.spans,
            dim,
        ));
        nodes
    }

    fn styled_glyphs(
        &mut self,
        set: &Set,
        origin: Point,
        base_color: Color,
        links: &[std::ops::Range<usize>],
        spans: &[view::TextSpan],
        dim: f32,
    ) -> Vec<NodeData> {
        let Some((band_start, band_end)) = visible_byte_range(&set.spots) else {
            return self.glyphs(set, origin, base_color);
        };
        let mut visible_links: Vec<&std::ops::Range<usize>> = links
            .iter()
            .filter(|link| link.start < band_end && link.end > band_start)
            .collect();
        let mut visible_spans: Vec<(usize, &view::TextSpan)> = spans
            .iter()
            .enumerate()
            .filter(|(_, span)| {
                (span.color.is_some() || span.underline)
                    && span.range.start < band_end
                    && span.range.end > band_start
            })
            .collect();
        if visible_links.is_empty() && visible_spans.is_empty() {
            return self.glyphs(set, origin, base_color);
        }
        visible_links.sort_unstable_by_key(|link| link.start);
        visible_spans.sort_unstable_by_key(|&(order, span)| (span.range.start, order));
        let link_color = alpha(self.link, dim);
        let underline_buckets = classify_underlines(
            &set.spots,
            &visible_links,
            &visible_spans,
            base_color,
            self.foreground,
            link_color,
            dim,
        );
        let (plain, colored_buckets) = partition_runs(
            set,
            &visible_links,
            &visible_spans,
            base_color,
            self.foreground,
            link_color,
            dim,
        );
        if colored_buckets.is_empty() && underline_buckets.is_empty() {
            return self.glyphs(set, origin, base_color);
        }
        let mut nodes = self.glyphs(&plain, origin, base_color);
        for (bucket_color, colored) in &colored_buckets {
            nodes.extend(self.glyphs(colored, origin, *bucket_color));
        }
        for (line_color, spots) in &underline_buckets {
            nodes.extend(
                underlines(spots)
                    .into_iter()
                    .map(|(left, right, top, size)| {
                        NodeData::Rectangle(Rectangle {
                            rect: Rect {
                                x: origin.x + left,
                                y: origin.y + top,
                                width: right - left,
                                height: size,
                            },
                            radii: [0.0; 4],
                            color: *line_color,
                            bottom: None,
                            border: None,
                        })
                    }),
            );
        }
        nodes
    }

    fn field(&mut self, field: &mut Field, typing: bool, place: Place) -> Vec<NodeData> {
        field.fit_scroll(place.width, place.height, typing, self.typesetter);
        let marks = field.marks(self.typesetter);
        let color = field
            .color
            .map_or(self.foreground, |paint| paint.over(self.foreground));
        let top = field.top(place.height, self.typesetter);
        let gutter = field.gutter_width(self.typesetter);
        let origin = Point {
            x: gutter - field.scroll,
            y: top,
        };
        let band = FieldBand {
            top,
            height: place.height,
            clip: (field.lines && place.height > 0.0).then_some((
                field.scroll_down - 48.0,
                field.scroll_down + place.height + 48.0,
            )),
        };
        let mut nodes = Vec::new();
        self.field_highlights(field, origin, &band, &mut nodes);
        if typing {
            for &[x0, y0, x1, y1] in &marks.selected {
                if band.contains(y0, y1) {
                    nodes.push(field_strip(
                        origin,
                        [x0, y0, x1 - x0, y1 - y0],
                        self.selection,
                    ));
                }
            }
        }
        self.field_text(field, origin, color, band.clip, &mut nodes);
        for &[x0, _, x1, y1] in &marks.composed {
            nodes.push(field_strip(origin, [x0, y1 - CARET, x1 - x0, CARET], color));
        }
        if gutter > 0.0 {
            self.field_gutter(field, gutter, &band, color, &mut nodes);
        }
        nodes
    }

    fn field_highlights(
        &mut self,
        field: &mut Field,
        origin: Point,
        band: &FieldBand,
        nodes: &mut Vec<NodeData>,
    ) {
        if field.highlights.is_empty() || field.blank() {
            return;
        }
        let highlights = field.highlights.clone();
        let active = field.active_highlight;
        let text_len = field.text.as_str().len();
        let [r, g, b, _] = self.signals[1];
        let passive_fill = [r, g, b, 0.25];
        let active_fill = [r, g, b, 0.55];
        let boxes: Vec<(Color, Vec<[f32; 4]>)> = {
            let line = field.line(self.typesetter);
            highlights
                .into_iter()
                .enumerate()
                .filter_map(|(idx, range)| {
                    let start = range.start.min(text_len);
                    let end = range.end.min(text_len);
                    if start >= end {
                        return None;
                    }
                    let fill = if active == Some(idx) {
                        active_fill
                    } else {
                        passive_fill
                    };
                    Some((fill, line.boxes(start..end)))
                })
                .collect()
        };
        for (fill, rects) in boxes {
            for [x0, y0, x1, y1] in rects {
                if band.contains(y0, y1) {
                    nodes.push(field_strip(origin, [x0, y0, x1 - x0, y1 - y0], fill));
                }
            }
        }
    }

    fn field_text(
        &mut self,
        field: &mut Field,
        origin: Point,
        color: Color,
        clip_band: Option<(f32, f32)>,
        nodes: &mut Vec<NodeData>,
    ) {
        if field.blank() && !field.placeholder.is_empty() {
            let placeholder = self.typesetter.set(&field.placeholder, &field.font, None);
            let origin = if field.centred {
                Point {
                    x: (origin.x - placeholder.width / 2.0).floor(),
                    ..origin
                }
            } else {
                origin
            };
            nodes.extend(self.glyphs(&placeholder, origin, alpha(color, DIMMED)));
            return;
        }
        let spans = field.active_spans().to_vec();
        let set = field.line(self.typesetter).runs_in_band(clip_band);
        if spans.is_empty() {
            nodes.extend(self.glyphs(&set, origin, color));
        } else {
            nodes.extend(self.styled_glyphs(&set, origin, color, &[], &spans, 1.0));
        }
    }

    fn field_gutter(
        &mut self,
        field: &mut Field,
        gutter: f32,
        band: &FieldBand,
        color: Color,
        nodes: &mut Vec<NodeData>,
    ) {
        let line_tops = field
            .line(self.typesetter)
            .logical_line_tops_in_band(band.clip);
        let num_font = field.font.clone().tabular();
        let num_color = alpha(color, DIMMED);
        let rule_x = (gutter - 7.0).floor();
        nodes.push(NodeData::Rectangle(Rectangle {
            rect: Rect {
                x: rule_x,
                y: 0.0,
                width: 1.0,
                height: band.height,
            },
            radii: [0.0; 4],
            color: alpha(self.foreground, 0.1),
            bottom: None,
            border: None,
        }));
        for (line_no, y0, y1) in line_tops {
            if !band.contains(y0, y1) {
                continue;
            }
            let text = line_no.to_string();
            let num_set = self.typesetter.set(&text, &num_font, None);
            let num_x = (rule_x - 6.0 - num_set.width).max(0.0).floor();
            let num_y = band.top + y0 + (((y1 - y0) - num_set.height) / 2.0).floor();
            nodes.extend(self.glyphs(&num_set, Point { x: num_x, y: num_y }, num_color));
        }
    }

    pub(super) fn caret(&mut self, field: &mut Field, place: Place) -> Option<NodeData> {
        let (x, y, height) = field.marks(self.typesetter).caret?;
        let color = field
            .color
            .map_or(self.foreground, |paint| paint.over(self.foreground));
        let top = field.top(place.height, self.typesetter);
        let gutter = field.gutter_width(self.typesetter);
        Some(NodeData::Rectangle(Rectangle {
            rect: Rect {
                x: gutter + x.round() - field.scroll,
                y: top + y,
                width: CARET,
                height,
            },
            radii: [0.0; 4],
            color,
            bottom: None,
            border: None,
        }))
    }

    fn glyphs(&mut self, set: &Set, origin: Point, color: Color) -> Vec<NodeData> {
        let mut nodes = Vec::new();
        for run in set.runs.iter().filter(|run| !run.glyphs.is_empty()) {
            let Some(font) = self.fonts.font(self.typesetter, &run.font, &run.coords) else {
                continue;
            };
            nodes.push(NodeData::Text(Text {
                origin,
                font,
                size: run.size,
                color,
                skew: run.skew,
                embolden: run.embolden,
                glyphs: run
                    .glyphs
                    .iter()
                    .map(|glyph| Glyph {
                        id: glyph.id,
                        offset: Point {
                            x: glyph.x,
                            y: glyph.y,
                        },
                    })
                    .collect(),
            }));
        }
        nodes
    }
}

fn live_placement(
    size: (u32, u32),
    place: Place,
    room: (f32, f32),
    scale: f32,
    fit: view::FrameFit,
    transform: Transform,
) -> (Rect, Rect) {
    let whole = Rect {
        x: 0.0,
        y: 0.0,
        width: place.width,
        height: place.height,
    };
    let (disp_w, disp_h) = if transform.swaps_axes() {
        (size.1 as f32, size.0 as f32)
    } else {
        (size.0 as f32, size.1 as f32)
    };
    match fit {
        view::FrameFit::Cover => {
            let target = if transform.swaps_axes() {
                Place {
                    width: place.height,
                    height: place.width,
                    ..place
                }
            } else {
                place
            };
            (covered(size, target), whole)
        }
        view::FrameFit::Contain => {
            let source = Rect {
                x: 0.0,
                y: 0.0,
                width: size.0 as f32,
                height: size.1 as f32,
            };
            let displayed = Rect {
                x: 0.0,
                y: 0.0,
                width: disp_w,
                height: disp_h,
            };
            (source, fitted(displayed, place))
        }
        view::FrameFit::Exact => {
            let dst_w = room.0.min(disp_w).max(0.0);
            let dst_h = room.1.min(disp_h).max(0.0);
            let (src_w, src_h) = if transform.swaps_axes() {
                (dst_h, dst_w)
            } else {
                (dst_w, dst_h)
            };
            (
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: src_w,
                    height: src_h,
                },
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: dst_w / scale,
                    height: dst_h / scale,
                },
            )
        }
    }
}

fn fitted(source: Rect, place: Place) -> Rect {
    let scale = (place.width / source.width).min(place.height / source.height);
    let (width, height) = (
        (source.width * scale).round(),
        (source.height * scale).round(),
    );
    Rect {
        x: ((place.width - width) / 2.0).round(),
        y: ((place.height - height) / 2.0).round(),
        width,
        height,
    }
}

type ColorBucket<'a> = (Color, Vec<&'a Spot>);

fn visible_byte_range(spots: &[Spot]) -> Option<(usize, usize)> {
    spots
        .iter()
        .filter(|spot| !spot.text.is_empty())
        .fold(None, |bounds, spot| {
            Some(match bounds {
                Some((lo, hi)) => (lo.min(spot.text.start), hi.max(spot.text.end)),
                None => (spot.text.start, spot.text.end),
            })
        })
}

fn push_bucket<'a>(buckets: &mut Vec<ColorBucket<'a>>, color: Color, spot: &'a Spot) {
    let key = color.map(f32::to_bits);
    if let Some((_, list)) = buckets
        .iter_mut()
        .find(|(existing, _)| existing.map(f32::to_bits) == key)
    {
        list.push(spot);
    } else {
        buckets.push((color, vec![spot]));
    }
}

fn resolve_ranges(
    ranges: &[std::ops::Range<usize>],
    links: &[&std::ops::Range<usize>],
    spans: &[(usize, &view::TextSpan)],
    base_color: Color,
    foreground: Color,
    link_color: Color,
    dim: f32,
) -> Vec<Option<(Color, bool)>> {
    let mut order: Vec<usize> = (0..ranges.len())
        .filter(|&i| !ranges[i].is_empty())
        .collect();
    order.sort_unstable_by_key(|&i| ranges[i].start);

    let mut resolved: Vec<Option<(Color, bool)>> = vec![None; ranges.len()];
    let mut link_cursor = 0_usize;
    let mut span_cursor = 0_usize;
    let mut active_links: Vec<&std::ops::Range<usize>> = Vec::new();
    let mut active_spans: Vec<(usize, &view::TextSpan)> = Vec::new();

    for idx in order {
        let range = &ranges[idx];
        while link_cursor < links.len() && links[link_cursor].start <= range.start {
            if links[link_cursor].end > range.start {
                active_links.push(links[link_cursor]);
            }
            link_cursor += 1;
        }
        active_links.retain(|link| link.end > range.start);
        let is_link = active_links.iter().any(|link| link.end >= range.end);

        while span_cursor < spans.len() && spans[span_cursor].1.range.start <= range.start {
            if spans[span_cursor].1.range.end > range.start {
                active_spans.push(spans[span_cursor]);
            }
            span_cursor += 1;
        }
        active_spans.retain(|(_, span)| span.range.end > range.start);
        resolved[idx] = if is_link {
            let color = resolve_spot_span(&active_spans, range, link_color, foreground, dim)
                .map_or(link_color, |(c, _)| c);
            Some((color, true))
        } else {
            resolve_spot_span(&active_spans, range, base_color, foreground, dim)
        };
    }
    resolved
}

fn classify_underlines<'a>(
    spots: &'a [Spot],
    links: &[&std::ops::Range<usize>],
    spans: &[(usize, &view::TextSpan)],
    base_color: Color,
    foreground: Color,
    link_color: Color,
    dim: f32,
) -> Vec<ColorBucket<'a>> {
    let ranges: Vec<std::ops::Range<usize>> = spots.iter().map(|spot| spot.text.clone()).collect();
    let resolved = resolve_ranges(
        &ranges, links, spans, base_color, foreground, link_color, dim,
    );
    let mut underline_buckets = Vec::new();
    for (spot, entry) in spots.iter().zip(resolved) {
        if let Some((color, true)) = entry {
            push_bucket(&mut underline_buckets, color, spot);
        }
    }
    underline_buckets
}

fn resolve_spot_span(
    active: &[(usize, &view::TextSpan)],
    range: &std::ops::Range<usize>,
    base_color: Color,
    foreground: Color,
    dim: f32,
) -> Option<(Color, bool)> {
    let mut chosen: Option<(usize, Color)> = None;
    let mut underlined = false;
    for &(ord, span) in active {
        if span.range.end < range.end {
            continue;
        }
        if let Some(paint) = span.color
            && chosen.is_none_or(|(prev, _)| ord >= prev)
        {
            chosen = Some((ord, alpha(paint.over(foreground), dim)));
        }
        underlined |= span.underline;
    }
    (chosen.is_some() || underlined).then(|| (chosen.map_or(base_color, |(_, c)| c), underlined))
}

fn color_bucket_index(buckets: &mut Vec<(Color, Set)>, color: Color, template: &Set) -> usize {
    let key = color.map(f32::to_bits);
    if let Some(idx) = buckets
        .iter()
        .position(|(existing, _)| existing.map(f32::to_bits) == key)
    {
        return idx;
    }
    buckets.push((
        color,
        Set {
            width: template.width,
            height: template.height,
            runs: Vec::new(),
            spots: Vec::new(),
        },
    ));
    buckets.len() - 1
}

fn partition_runs(
    set: &Set,
    links: &[&std::ops::Range<usize>],
    spans: &[(usize, &view::TextSpan)],
    base_color: Color,
    foreground: Color,
    link_color: Color,
    dim: f32,
) -> (Set, Vec<(Color, Set)>) {
    let ranges: Vec<std::ops::Range<usize>> = set
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(meridian_text::Glyph::text))
        .collect();
    let resolved = resolve_ranges(
        &ranges, links, spans, base_color, foreground, link_color, dim,
    );
    let base_key = base_color.map(f32::to_bits);
    let mut plain = Set {
        width: set.width,
        height: set.height,
        runs: Vec::new(),
        spots: Vec::new(),
    };
    let mut colored: Vec<(Color, Set)> = Vec::new();
    let mut cursor = 0_usize;

    for run in &set.runs {
        let mut plain_glyphs = Vec::new();
        let mut bucket_glyphs: Vec<Vec<meridian_text::Glyph>> = vec![Vec::new(); colored.len()];
        for glyph in &run.glyphs {
            let entry = resolved[cursor];
            cursor += 1;
            if let Some((color, _)) = entry
                && color.map(f32::to_bits) != base_key
            {
                let idx = color_bucket_index(&mut colored, color, set);
                if bucket_glyphs.len() < colored.len() {
                    bucket_glyphs.resize_with(colored.len(), Vec::new);
                }
                bucket_glyphs[idx].push(*glyph);
            } else {
                plain_glyphs.push(*glyph);
            }
        }
        if !plain_glyphs.is_empty() {
            let mut next = run.clone();
            next.glyphs = plain_glyphs;
            plain.runs.push(next);
        }
        for ((_, bucket_set), glyphs) in colored.iter_mut().zip(bucket_glyphs) {
            if !glyphs.is_empty() {
                let mut next = run.clone();
                next.glyphs = glyphs;
                bucket_set.runs.push(next);
            }
        }
    }
    (plain, colored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_fit_contain_accounts_for_quarter_turn_axis_swap() {
        let place = Place {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 800.0,
        };
        // 1920x1080 landscape sensor rotated 90 degrees -> 1080x1920 portrait aspect.
        let (src, dst) = live_placement(
            (1920, 1080),
            place,
            (400.0, 800.0),
            1.0,
            view::FrameFit::Contain,
            Transform::_90,
        );
        assert!((src.width - 1920.0).abs() <= 0.01);
        assert!((src.height - 1080.0).abs() <= 0.01);
        assert!((dst.width - 400.0).abs() <= 0.01);
        assert!((dst.height - 711.0).abs() <= 1.0, "height {}", dst.height);
        assert!(dst.x.abs() <= 0.01);
        assert!((dst.y - 44.0).abs() <= 1.0, "y {}", dst.y);

        // Same buffer unrotated in 400x800 fits width 400 -> height 225, vertically centered.
        let (_, flat_dst) = live_placement(
            (1920, 1080),
            place,
            (400.0, 800.0),
            1.0,
            view::FrameFit::Contain,
            Transform::Normal,
        );
        assert!((flat_dst.width - 400.0).abs() <= 0.01);
        assert!((flat_dst.height - 225.0).abs() <= 0.01);
        assert!(flat_dst.x.abs() <= 0.01);
        assert!((flat_dst.y - 288.0).abs() <= 1.0, "y {}", flat_dst.y);
    }

    #[test]
    fn styled_glyphs_attribute_negative_offset_combining_and_boundary_glyphs_by_cluster() {
        let mut typesetter = meridian_text::Typesetter::default();
        let text = "ae\u{0301}bc";
        let mut set = typesetter.set(text, &meridian_text::Font::BODY, None);
        assert!(!set.runs.is_empty());

        // Simulate negative HarfBuzz x-offset on the second cluster ("e\u{0301}") and
        // 1-ULP boundary drift on the third cluster ("b").
        let accent_spot = set
            .spots
            .iter()
            .find(|spot| spot.text == (1..4))
            .expect("combining cluster spot")
            .clone();
        let b_spot = set
            .spots
            .iter()
            .find(|spot| spot.text == (4..5))
            .expect("b spot")
            .clone();

        let mut moved_accent = false;
        let mut moved_b = false;
        for run in &mut set.runs {
            for glyph in &mut run.glyphs {
                if !moved_accent && glyph.x >= accent_spot.left && glyph.x < accent_spot.right {
                    glyph.x = accent_spot.left - 1.5;
                    moved_accent = true;
                } else if !moved_b && glyph.x >= b_spot.left && glyph.x < b_spot.right {
                    glyph.x = b_spot.left.next_down();
                    moved_b = true;
                }
            }
        }
        assert!(moved_accent && moved_b);

        let red = [1.0, 0.0, 0.0, 1.0];
        let green = [0.0, 1.0, 0.0, 1.0];
        let blue = [0.0, 0.0, 1.0, 1.0];
        let base = [0.0, 0.0, 0.0, 1.0];
        let spans = vec![
            view::TextSpan::new(0..1).color(red),
            view::TextSpan::new(1..4).color(green),
            view::TextSpan::new(4..5).color(blue),
        ];

        let mut fonts = crate::draw::Unnamed;
        let mut pictures = crate::draw::Framed;
        let mut ids = crate::draw::Ids::default();
        let mut edits = Vec::new();
        let mut drawing = Drawing {
            typesetter: &mut typesetter,
            fonts: &mut fonts,
            pictures: &mut pictures,
            ids: &mut ids,
            edits: &mut edits,
            signals: [base; 3],
            foreground: base,
            focus_ring: (base, 1.0),
            selection: base,
            link: blue,
            default_link: blue,
            transition: None,
            recolor: None,
            parent_fade: None,
            held: false,
            hover_revealed: false,
            afresh: false,
            leaving: crate::draw::Leaving::Allowed,
            scale: 1.0,
            now: std::time::Instant::now(),
            blinks_until: None,
            surface: None,
        };

        let nodes = drawing.styled_glyphs(&set, Point::default(), base, &[], &spans, 1.0);
        let count_color = |target: Color| -> usize {
            let key = target.map(f32::to_bits);
            nodes
                .iter()
                .filter_map(|node| match node {
                    NodeData::Text(t) if t.color.map(f32::to_bits) == key => Some(t.glyphs.len()),
                    _ => None,
                })
                .sum()
        };

        // "a" has 1 glyph (red), "e\u{0301}" has >=1 glyph (green), "b" has 1 glyph (blue), "c" has 1 glyph (base).
        assert_eq!(count_color(red), 1, "only 'a' belongs in red span");
        assert!(
            count_color(green) >= 1,
            "combining cluster with negative x-offset must stay in green span"
        );
        assert_eq!(
            count_color(blue),
            1,
            "1-ULP boundary glyph 'b' must stay in blue span"
        );
        assert_eq!(count_color(base), 1, "only 'c' belongs in base color");
    }
}
