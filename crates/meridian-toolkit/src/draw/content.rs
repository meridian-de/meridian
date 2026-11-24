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
    pub(super) fn content<M>(&mut self, node: &mut Node<M>) -> Vec<NodeData> {
        let typing = node.touched.typing;
        let place = node.place;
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
                    Pictured::Held {
                        image,
                        part,
                        blocks,
                    } => Some((
                        image.id(),
                        part.map_or_else(
                            || covered(image.size(), place),
                            |(x, y, width, height)| Rect {
                                x,
                                y,
                                width,
                                height,
                            },
                        ),
                        whole,
                        *blocks,
                    )),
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
            Shown::Label(text) => self.text(text, place, node.layout.align[0]),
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
    fn text(&mut self, text: &tree::Text, place: Place, aligned: Align) -> Vec<NodeData> {
        let (Some(set), Some((x, y))) = (
            text.shown(),
            text.origin(place.width, place.height, aligned),
        ) else {
            return Vec::new();
        };
        let origin = Point { x, y };
        let color = text
            .label
            .color
            .map_or(self.foreground, |paint| paint.over(self.foreground));
        if text.label.links.is_empty() {
            return self.glyphs(set, origin, color);
        }
        let linked: Vec<&Spot> = set
            .spots
            .iter()
            .filter(|spot| {
                text.label.links.iter().any(|link| {
                    !spot.text.is_empty()
                        && link.start <= spot.text.start
                        && spot.text.end <= link.end
                })
            })
            .collect();
        let in_link = |glyph: &meridian_text::Glyph| {
            linked.iter().any(|spot| {
                (spot.left..spot.right).contains(&glyph.x)
                    && (spot.top..spot.bottom).contains(&glyph.y)
            })
        };
        let (mut plain, mut links) = (set.clone(), set.clone());
        for (run, link_run) in plain.runs.iter_mut().zip(&mut links.runs) {
            run.glyphs.retain(|glyph| !in_link(glyph));
            link_run.glyphs.retain(|glyph| in_link(glyph));
        }
        let mut nodes = self.glyphs(&plain, origin, color);
        nodes.extend(self.glyphs(&links, origin, self.link));
        nodes.extend(
            underlines(&linked)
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
                        color: self.link,
                        bottom: None,
                        border: None,
                    })
                }),
        );
        nodes
    }

    fn field(&mut self, field: &mut Field, typing: bool, place: Place) -> Vec<NodeData> {
        let marks = field.marks(self.typesetter);
        let color = field
            .color
            .map_or(self.foreground, |paint| paint.over(self.foreground));
        let top = field.top(place.height, self.typesetter);
        let left = -field.scroll;
        let strip = |x: f32, y: f32, width: f32, height: f32, color: Color| {
            NodeData::Rectangle(Rectangle {
                rect: Rect {
                    x: left + x,
                    y: top + y,
                    width,
                    height,
                },
                radii: [0.0; 4],
                color,
                bottom: None,
                border: None,
            })
        };
        let mut nodes = Vec::new();
        if typing {
            for &[x0, y0, x1, y1] in &marks.selected {
                nodes.push(strip(x0, y0, x1 - x0, y1 - y0, self.selection));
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
            let line = field.line(self.typesetter).set.clone();
            nodes.extend(self.glyphs(&line, origin, color));
        }
        for &[x0, _, x1, y1] in &marks.composed {
            nodes.push(strip(x0, y1 - CARET, x1 - x0, CARET, color));
        }
        nodes
    }

    pub(super) fn caret(&mut self, field: &mut Field, place: Place) -> Option<NodeData> {
        let (x, y, height) = field.marks(self.typesetter).caret?;
        let color = field
            .color
            .map_or(self.foreground, |paint| paint.over(self.foreground));
        let top = field.top(place.height, self.typesetter);
        Some(NodeData::Rectangle(Rectangle {
            rect: Rect {
                x: x.round() - field.scroll,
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
