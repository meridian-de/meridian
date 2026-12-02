//! What a node shows itself, its paths, text, fields and glyphs.

use meridian_canvas::{
    Cap, Color, FillRule, Glyph, Icon, Image, Join, NodeData, PathElement, Point, Rect, Rectangle,
    Spinner, Stroke, Text,
};
use meridian_style::alpha;
use meridian_text::{Set, Spot};

use super::{CARET, DIMMED, Drawing, covered, underlines};
use crate::{
    entry::Field,
    tree::{self, Node, Place, Shown},
    view::{self, Align, Pictured, Segment, Trace},
};

impl Drawing<'_> {
    #[expect(
        clippy::too_many_lines,
        reason = "dispatches all Shown node variants to canvas node data"
    )]
    pub(super) fn content<M>(&mut self, node: &mut Node<M>) -> Vec<NodeData> {
        let typing = node.touched.typing;
        let place = node.place;
        let label_dim = if super::dims_text_only(node) {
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
            Shown::Picture(pictured) => {
                let whole = Rect {
                    x: 0.0,
                    y: 0.0,
                    width: place.width,
                    height: place.height,
                };
                let room = (place.width * self.scale, place.height * self.scale);
                match pictured {
                    Pictured::File(path) => self
                        .pictures
                        .picture(path, room, true)
                        .map(|(image, size)| (image, covered(size, place), whole, 0)),
                    Pictured::Whole(path) => self
                        .pictures
                        .picture(path, room, false)
                        .filter(|&(_, (width, height))| width > 0 && height > 0)
                        .map(|(image, (width, height))| {
                            let source = Rect {
                                x: 0.0,
                                y: 0.0,
                                width: width as f32,
                                height: height as f32,
                            };
                            (image, source, fitted(source, place), 0)
                        }),
                    Pictured::Thumbnail { path, max_side } => self
                        .pictures
                        .thumbnail(path, *max_side)
                        .map(|(image, size)| (image, covered(size, place), whole, 0)),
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
                                let source = Rect {
                                    x: 0.0,
                                    y: 0.0,
                                    width: size.0 as f32,
                                    height: size.1 as f32,
                                };
                                (image, source, fitted(source, place), 0)
                            } else {
                                (image, covered(size, place), whole, 0)
                            }
                        }),
                    Pictured::Live { sink, fit, .. } => {
                        if let Some(surface) = &self.surface {
                            sink.attach_surface(surface);
                        }
                        sink.current().map(|(image, size)| match fit {
                            view::FrameFit::Cover => (image, covered(size, place), whole, 0),
                            view::FrameFit::Exact => {
                                let dst_w = room.0.min(size.0 as f32).max(0.0);
                                let dst_h = room.1.min(size.1 as f32).max(0.0);
                                let source = Rect {
                                    x: 0.0,
                                    y: 0.0,
                                    width: dst_w,
                                    height: dst_h,
                                };
                                let rect = Rect {
                                    x: 0.0,
                                    y: 0.0,
                                    width: dst_w / self.scale,
                                    height: dst_h / self.scale,
                                };
                                (image, source, rect, 0)
                            }
                        })
                    }
                    Pictured::Held {
                        image,
                        part,
                        blocks,
                        fitted: fit_whole,
                    } => {
                        let size = image.size();
                        if *fit_whole && part.is_none() {
                            (size.0 > 0 && size.1 > 0).then(|| {
                                let source = Rect {
                                    x: 0.0,
                                    y: 0.0,
                                    width: size.0 as f32,
                                    height: size.1 as f32,
                                };
                                (image.id(), source, fitted(source, place), *blocks)
                            })
                        } else {
                            Some((
                                image.id(),
                                part.map_or_else(
                                    || covered(size, place),
                                    |(x, y, width, height)| Rect {
                                        x,
                                        y,
                                        width,
                                        height,
                                    },
                                ),
                                whole,
                                *blocks,
                            ))
                        }
                    }
                }
                .filter(|_| place.width > 0.0 && place.height > 0.0)
                .map(|(image, source, rect, blocks)| {
                    NodeData::Image(Image {
                        rect,
                        image,
                        source: Some(source),
                        radii: node.look.drawn_radii(rect.width, rect.height),
                        blocks,
                    })
                })
                .into_iter()
                .collect()
            }
            Shown::Label(text) => self.text(text, typing, place, node.layout.align[0], label_dim),
            Shown::Path(path) => vec![self.path(path, place)],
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

    fn path(&self, path: &view::Path, place: Place) -> NodeData {
        let at = |x: f32, y: f32| Point {
            x: x * place.width,
            y: y * place.height,
        };
        let elements = path
            .segments
            .iter()
            .map(|segment| match *segment {
                Segment::Move(x, y) => PathElement::Move(at(x, y)),
                Segment::Line(x, y) => PathElement::Line(at(x, y)),
                Segment::Close => PathElement::Close,
            })
            .collect();
        let paint = match path.trace {
            Trace::Fill(paint) => meridian_canvas::Paint::Fill {
                rule: FillRule::NonZero,
                color: paint.over(self.foreground),
            },
            Trace::Line(width, paint) => meridian_canvas::Paint::Stroke(Stroke {
                width,
                cap: Cap::Round,
                join: Join::Round,
                miter_limit: 4.0,
                dashes: Vec::new(),
                dash_offset: 0.0,
                color: paint.over(self.foreground),
            }),
        };
        NodeData::Path(meridian_canvas::Path { elements, paint })
    }

    /// A label's text nodes, its text centered down its place, and across
    /// it unless the label is `aligned` to one side, where it keeps to that
    /// side of its place too.
    #[expect(
        clippy::too_many_lines,
        reason = "renders base text, links, colored spans, and underlines"
    )]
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
        let mut selection_nodes = Vec::new();
        if typing && text.label.selectable {
            for [x0, y0, x1, y1] in text.selection_boxes() {
                selection_nodes.push(NodeData::Rectangle(Rectangle {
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
        let has_span_paint = text
            .label
            .spans
            .iter()
            .any(|span| span.color.is_some() || span.underline);
        if text.label.links.is_empty() && !has_span_paint {
            selection_nodes.extend(self.glyphs(set, origin, color));
            return selection_nodes;
        }
        let spot_color = |spot: &Spot| -> Option<(Color, bool)> {
            if spot.text.is_empty() {
                return None;
            }
            if text
                .label
                .links
                .iter()
                .any(|link| link.start <= spot.text.start && spot.text.end <= link.end)
            {
                return Some((alpha(self.link, dim), true));
            }
            let mut chosen_color = None;
            let mut underlined = false;
            for span in &text.label.spans {
                if span.range.start <= spot.text.start && spot.text.end <= span.range.end {
                    if let Some(paint) = span.color {
                        chosen_color = Some(alpha(paint.over(self.foreground), dim));
                    }
                    underlined |= span.underline;
                }
            }
            if chosen_color.is_some() || underlined {
                Some((chosen_color.unwrap_or(color), underlined))
            } else {
                None
            }
        };
        let mut buckets: Vec<(Color, Vec<&Spot>)> = Vec::new();
        let mut underline_buckets: Vec<(Color, Vec<&Spot>)> = Vec::new();
        let same_color = |a: Color, b: Color| a.map(f32::to_bits) == b.map(f32::to_bits);
        for spot in &set.spots {
            let Some((spot_col, underlined)) = spot_color(spot) else {
                continue;
            };
            if let Some((_, list)) = buckets.iter_mut().find(|(c, _)| same_color(*c, spot_col)) {
                list.push(spot);
            } else {
                buckets.push((spot_col, vec![spot]));
            }
            if underlined {
                if let Some((_, list)) = underline_buckets
                    .iter_mut()
                    .find(|(c, _)| same_color(*c, spot_col))
                {
                    list.push(spot);
                } else {
                    underline_buckets.push((spot_col, vec![spot]));
                }
            }
        }
        let in_spots = |glyph: &meridian_text::Glyph, spots: &[&Spot]| {
            spots.iter().any(|spot| {
                (spot.left..spot.right).contains(&glyph.x)
                    && (spot.top..spot.bottom).contains(&glyph.y)
            })
        };
        let mut plain = set.clone();
        for run in &mut plain.runs {
            run.glyphs
                .retain(|glyph| !buckets.iter().any(|(_, spots)| in_spots(glyph, spots)));
        }
        let mut nodes = selection_nodes;
        nodes.extend(self.glyphs(&plain, origin, color));
        for (bucket_color, spots) in &buckets {
            let mut colored = set.clone();
            for run in &mut colored.runs {
                run.glyphs.retain(|glyph| in_spots(glyph, spots));
            }
            nodes.extend(self.glyphs(&colored, origin, *bucket_color));
        }
        for (line_color, spots) in &underline_buckets {
            nodes.extend(
                underlines(spots)
                    .into_iter()
                    .map(|(left, right, top, size)| {
                        NodeData::Rectangle(Rectangle {
                            rect: Rect {
                                x: x + left,
                                y: y + top,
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

    #[expect(
        clippy::too_many_lines,
        reason = "draws highlights, selection, gutter, and clipped text"
    )]
    fn field(&mut self, field: &mut Field, typing: bool, place: Place) -> Vec<NodeData> {
        field.fit_scroll(place.width, place.height, typing, self.typesetter);
        let marks = field.marks(self.typesetter);
        let color = field
            .color
            .map_or(self.foreground, |paint| paint.over(self.foreground));
        let top = field.top(place.height, self.typesetter);
        let gutter = field.gutter_width(self.typesetter);
        let left = gutter - field.scroll;
        let clip_band = (field.lines && place.height > 0.0).then_some((
            field.scroll_down - 48.0,
            field.scroll_down + place.height + 48.0,
        ));
        let visible_y =
            |y0: f32, y1: f32| clip_band.is_none_or(|(min_y, max_y)| y1 >= min_y && y0 <= max_y);
        let strip = |x: f32, y: f32, width: f32, height: f32, color: Color| {
            NodeData::Rectangle(Rectangle {
                rect: Rect {
                    x: left + x,
                    y: top + y,
                    width,
                    height,
                },
                radii: [2.0; 4],
                color,
                bottom: None,
                border: None,
            })
        };
        let mut nodes = Vec::new();
        if !field.highlights.is_empty() && !field.blank() {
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
                    if visible_y(y0, y1) {
                        nodes.push(strip(x0, y0, x1 - x0, y1 - y0, fill));
                    }
                }
            }
        }
        if typing {
            for &[x0, y0, x1, y1] in &marks.selected {
                if visible_y(y0, y1) {
                    nodes.push(strip(x0, y0, x1 - x0, y1 - y0, self.selection));
                }
            }
        }
        let origin = Point { x: left, y: top };
        if field.blank() && !field.placeholder.is_empty() {
            let placeholder = self.typesetter.set(&field.placeholder, &field.font, None);
            let origin = if field.centred {
                Point {
                    x: (left - placeholder.width / 2.0).floor(),
                    ..origin
                }
            } else {
                origin
            };
            nodes.extend(self.glyphs(&placeholder, origin, alpha(color, DIMMED)));
        } else {
            let set = field.line(self.typesetter).runs_in_band(clip_band);
            nodes.extend(self.glyphs(&set, origin, color));
        }
        for &[x0, _, x1, y1] in &marks.composed {
            nodes.push(strip(x0, y1 - CARET, x1 - x0, CARET, color));
        }
        if gutter > 0.0 {
            let line_tops = field
                .line(self.typesetter)
                .logical_line_tops_in_band(clip_band);
            let num_font = field.font.clone().tabular();
            let num_color = alpha(color, DIMMED);
            let rule_x = (gutter - 7.0).floor();
            nodes.push(NodeData::Rectangle(Rectangle {
                rect: Rect {
                    x: rule_x,
                    y: 0.0,
                    width: 1.0,
                    height: place.height,
                },
                radii: [0.0; 4],
                color: alpha(self.foreground, 0.1),
                bottom: None,
                border: None,
            }));
            for (line_no, y0, y1) in line_tops {
                if !visible_y(y0, y1) {
                    continue;
                }
                let text = line_no.to_string();
                let num_set = self.typesetter.set(&text, &num_font, None);
                let num_x = (rule_x - 6.0 - num_set.width).max(0.0).floor();
                let num_y = top + y0 + (((y1 - y0) - num_set.height) / 2.0).floor();
                nodes.extend(self.glyphs(&num_set, Point { x: num_x, y: num_y }, num_color));
            }
        }
        nodes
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
