//! How far what each node of a canvas draws may reach, kept until the node
//! or what is in it changes, for a group to pass over what lies outside
//! what shows without building it.

use std::time::Instant;

use foldhash::{HashSet, HashSetExt};
use meridian_canvas::{Drives, Group, NodeData, NodeId, PathElement, Rect, Text};

use super::{REACH, model::Model};

/// What the nodes of a canvas reach at one frame.
pub struct Reach<'a> {
    canvas: &'a Model,
    now: Instant,
    drives: Drives,
    moving: HashSet<NodeId>,
}

impl<'a> Reach<'a> {
    pub fn new(canvas: &'a Model, now: Instant, drives: Drives) -> Self {
        let mut moving = HashSet::new();
        for id in canvas.moving() {
            let mut at = Some(id);
            while let Some(id) = at {
                if !moving.insert(id) {
                    break;
                }
                at = canvas
                    .tree
                    .get(id)
                    .ok()
                    .and_then(meridian_canvas::Node::parent);
            }
        }
        Self {
            canvas,
            now,
            drives,
            moving,
        }
    }

    /// Whether `id`, or anything in it, is on its way somewhere.
    pub fn moves(&self, id: NodeId) -> bool {
        self.moving.contains(&id)
    }

    /// Whether `id` is a sticky group or holds one: drawn wherever the
    /// clip it keeps in sight in shows, whatever of it shows where it lies.
    pub fn sticks(&self, id: NodeId) -> bool {
        let Ok(node) = self.canvas.tree.get(id) else {
            return false;
        };
        if let Some((changed, kept)) = node.attached.sticks.get()
            && changed == node.changed()
        {
            return kept;
        }
        let sticks = match &node.data {
            NodeData::Group(group) => {
                group.sticky.is_some() || node.children().iter().any(|&child| self.sticks(child))
            }
            _ => false,
        };
        node.attached.sticks.set(Some((node.changed(), sticks)));
        sticks
    }

    /// What `id` may draw over, in the coordinates of the group it is in;
    /// none when it draws nothing.
    pub fn of(&self, id: NodeId) -> Option<Rect> {
        let node = self.canvas.tree.get(id).ok()?;
        let moving = self.moving.contains(&id);
        if !moving
            && let Some((changed, kept)) = node.attached.reach.get()
            && changed == node.changed()
        {
            return kept;
        }
        let shown = self.canvas.shown(id, &node.data, self.now, self.drives);
        let reach = match &*shown {
            NodeData::Group(group) => self.group(group, node.children()),
            NodeData::Rectangle(filled) => sized(filled.rect),
            NodeData::Shadow(shadow) if shadow.inset => sized(shadow.rect),
            NodeData::Shadow(shadow) => {
                let cast = moved(
                    grown(shadow.rect, shadow.spread),
                    shadow.offset.x,
                    shadow.offset.y,
                );
                sized(grown(cast, blurred(shadow.blur / 2.0)))
            }
            NodeData::Glass(glass) => sized(glass.rect),
            NodeData::Icon(icon) => sized(icon.rect),
            NodeData::Image(image) => sized(image.rect),
            NodeData::Spinner(spinner) => sized(spinner.rect),
            NodeData::Text(text) => glyphs(text),
            NodeData::Path(path) => {
                let stroke = match &path.paint {
                    meridian_canvas::Paint::Fill { .. } => 0.0,
                    meridian_canvas::Paint::Stroke(stroke) => {
                        stroke.width * stroke.miter_limit.max(1.0)
                    }
                };
                points(&path.elements).map(|rect| grown(rect, stroke + 1.0))
            }
        };
        if !moving {
            node.attached.reach.set(Some((node.changed(), reach)));
        }
        reach
    }

    fn group(&self, group: &Group, children: &[NodeId]) -> Option<Rect> {
        if group.opacity <= 0.0 {
            return None;
        }
        let inner = match group.clip {
            Some(clip) => sized(clip.rect)?,
            None => children
                .iter()
                .filter_map(|&child| self.of(child))
                .reduce(merged)?,
        };
        let blur = group.filter.map_or(0.0, |filter| filter.blur);
        let mut reach = grown(inner, blurred(blur));
        for shadow in group.shadows.iter().filter(|shadow| shadow.color[3] > 0.0) {
            let deviation = (shadow.blur / 2.0).hypot(blur);
            let cast = moved(inner, shadow.offset.x, shadow.offset.y);
            reach = merged(reach, grown(cast, blurred(deviation)));
        }
        let (x, width) = scaled(reach.x, reach.width, group.translation.x, group.scale.x);
        let (y, height) = scaled(reach.y, reach.height, group.translation.y, group.scale.y);
        sized(Rect {
            x,
            y,
            width,
            height,
        })
    }
}

fn blurred(deviation: f32) -> f32 {
    REACH as f32 * deviation + 1.0
}

fn scaled(start: f32, length: f32, by: f32, scale: f32) -> (f32, f32) {
    let (from, to) = (by + start * scale, by + (start + length) * scale);
    (from.min(to), (to - from).abs())
}

fn glyphs(text: &Text) -> Option<Rect> {
    if text.color[3] <= 0.0 {
        return None;
    }
    let pens = text.glyphs.iter().map(|glyph| glyph.offset);
    let (left, right, top, bottom) =
        pens.fold(None, |span: Option<(f32, f32, f32, f32)>, pen| {
            Some(span.map_or(
                (pen.x, pen.x, pen.y, pen.y),
                |(left, right, top, bottom)| {
                    (
                        left.min(pen.x),
                        right.max(pen.x),
                        top.min(pen.y),
                        bottom.max(pen.y),
                    )
                },
            ))
        })?;
    let size = text.size.abs();
    sized(Rect {
        x: text.origin.x + left - size,
        y: text.origin.y + top - 2.0 * size,
        width: right - left + 3.0 * size,
        height: bottom - top + 3.0 * size,
    })
}

fn points(elements: &[PathElement]) -> Option<Rect> {
    elements
        .iter()
        .flat_map(|element| match *element {
            PathElement::Move(at) | PathElement::Line(at) => vec![at],
            PathElement::Quadratic(bend, at) => vec![bend, at],
            PathElement::Cubic(first, second, at) => vec![first, second, at],
            PathElement::Close => Vec::new(),
        })
        .map(|at| Rect {
            x: at.x,
            y: at.y,
            width: 0.0,
            height: 0.0,
        })
        .reduce(merged)
}

fn sized(rect: Rect) -> Option<Rect> {
    (rect.width > 0.0 && rect.height > 0.0).then_some(rect)
}

fn grown(rect: Rect, by: f32) -> Rect {
    Rect {
        x: rect.x - by,
        y: rect.y - by,
        width: rect.width + 2.0 * by,
        height: rect.height + 2.0 * by,
    }
}

fn moved(rect: Rect, x: f32, y: f32) -> Rect {
    Rect {
        x: rect.x + x,
        y: rect.y + y,
        ..rect
    }
}

fn merged(a: Rect, b: Rect) -> Rect {
    let (left, top) = (a.x.min(b.x), a.y.min(b.y));
    let right = (a.x + a.width).max(b.x + b.width);
    let bottom = (a.y + a.height).max(b.y + b.height);
    Rect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    }
}
