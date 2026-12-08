//! How far what each node of a canvas draws may reach, kept until the node
//! or what is in it changes, for a group to pass over what lies outside
//! what shows without building it.

use std::{cell::RefCell, time::Instant};

use foldhash::{HashMap, HashMapExt, HashSet, HashSetExt};
use meridian_canvas::{Group, NodeData, NodeId, PathElement, Rect, Text};

use super::{REACH, model::Model};

/// What the nodes of a canvas reach at one frame.
pub struct Reach<'a> {
    canvas: &'a Model,
    now: Instant,
    moving: HashSet<NodeId>,
    moving_reach: RefCell<HashMap<NodeId, Option<Rect>>>,
}

impl<'a> Reach<'a> {
    pub fn new(canvas: &'a Model, now: Instant) -> Self {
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
            moving,
            moving_reach: RefCell::new(HashMap::new()),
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
        if moving {
            if let Some(&kept) = self.moving_reach.borrow().get(&id) {
                return kept;
            }
        } else if let Some((changed, kept)) = node.attached.reach.get()
            && changed == node.changed()
        {
            return kept;
        }
        let shown = self.canvas.shown(id, &node.data, self.now);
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
        if moving {
            self.moving_reach.borrow_mut().insert(id, reach);
        } else {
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
        let rect = Rect {
            x,
            y,
            width,
            height,
        };
        let rect = if group.turn == 0.0 {
            rect
        } else {
            let pivot = (
                group.translation.x + group.pivot.x * group.scale.x,
                group.translation.y + group.pivot.y * group.scale.y,
            );
            turned(rect, group.turn, pivot)
        };
        sized(rect)
    }
}

fn turned(rect: Rect, degrees: f32, (px, py): (f32, f32)) -> Rect {
    let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
    let (px, py) = (f64::from(px), f64::from(py));
    let (left, top) = (f64::from(rect.x), f64::from(rect.y));
    let (right, bottom) = (left + f64::from(rect.width), top + f64::from(rect.height));
    let rotate = |x: f64, y: f64| {
        let (dx, dy) = (x - px, y - py);
        (px + dx * cos - dy * sin, py + dx * sin + dy * cos)
    };
    let corners = [
        rotate(left, top),
        rotate(right, top),
        rotate(right, bottom),
        rotate(left, bottom),
    ];
    let x0 = corners
        .iter()
        .map(|&(x, _)| x)
        .fold(f64::INFINITY, f64::min);
    let y0 = corners
        .iter()
        .map(|&(_, y)| y)
        .fold(f64::INFINITY, f64::min);
    let x1 = corners
        .iter()
        .map(|&(x, _)| x)
        .fold(f64::NEG_INFINITY, f64::max);
    let y1 = corners
        .iter()
        .map(|&(_, y)| y)
        .fold(f64::NEG_INFINITY, f64::max);
    Rect {
        x: x0 as f32,
        y: y0 as f32,
        width: (x1 - x0) as f32,
        height: (y1 - y0) as f32,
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

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use meridian_canvas::{Edit, Point as At, Rectangle as Filled};

    use super::*;

    fn id(number: u32) -> NodeId {
        NodeId(NonZeroU32::new(number).expect("non-zero node id"))
    }

    fn model_with(group: Group, rect: Rect) -> Model {
        let mut model = Model::default();
        let mut effects = Vec::new();
        for edit in [
            Edit::Node {
                id: id(1),
                node: NodeData::Group(group),
            },
            Edit::Node {
                id: id(2),
                node: NodeData::Rectangle(Filled {
                    rect,
                    radii: [0.0; 4],
                    color: [1.0, 0.0, 0.0, 1.0],
                    bottom: None,
                    border: None,
                }),
            },
            Edit::Children {
                group: id(1),
                children: vec![id(2)],
            },
            Edit::Root(Some(id(1))),
        ] {
            model.tree.apply(edit, &mut effects).expect("edit applied");
        }
        model
    }

    #[test]
    fn turned_group_reach_covers_rotated_corners() {
        let group = Group {
            translation: At { x: 160.0, y: 120.0 },
            pivot: At { x: 0.0, y: 0.0 },
            turn: 90.0,
            ..Group::default()
        };
        let rect = Rect {
            x: -40.0,
            y: -100.0,
            width: 40.0,
            height: 40.0,
        };
        let model = model_with(group, rect);
        let reach = Reach::new(&model, Instant::now())
            .of(id(1))
            .expect("turned group reach");
        assert!((reach.x - 219.0).abs() <= 1.5, "got {reach:?}");
        assert!((reach.y - 79.0).abs() <= 1.5, "got {reach:?}");
        assert!((reach.width - 42.0).abs() <= 1.5, "got {reach:?}");
        assert!((reach.height - 42.0).abs() <= 1.5, "got {reach:?}");

        let stretched = Group {
            scale: At { x: 2.0, y: 1.0 },
            pivot: At { x: 0.0, y: 0.0 },
            turn: 90.0,
            ..Group::default()
        };
        let square = Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
        let stretched_model = model_with(stretched, square);
        let stretched_reach = Reach::new(&stretched_model, Instant::now())
            .of(id(1))
            .expect("stretched turned group reach");
        assert!(
            stretched_reach.height >= 20.0,
            "non-uniform scale must apply before rotation: {stretched_reach:?}"
        );
    }

    fn moving_model(start: Instant) -> Model {
        use meridian_canvas::{Animation, Channel, Curve};

        use super::super::model::Pace;

        let mut bytes = Vec::new();
        for edit in [
            Edit::Node {
                id: id(1),
                node: NodeData::Group(Group::default()),
            },
            Edit::Node {
                id: id(2),
                node: NodeData::Group(Group::default()),
            },
            Edit::Node {
                id: id(3),
                node: NodeData::Rectangle(Filled {
                    rect: Rect {
                        x: 10.0,
                        y: 20.0,
                        width: 40.0,
                        height: 30.0,
                    },
                    radii: [0.0; 4],
                    color: [1.0, 0.0, 0.0, 1.0],
                    bottom: None,
                    border: None,
                }),
            },
            Edit::Children {
                group: id(2),
                children: vec![id(3)],
            },
            Edit::Children {
                group: id(1),
                children: vec![id(2)],
            },
            Edit::Root(Some(id(1))),
            Edit::Animate(Animation {
                node: id(2),
                channel: Channel::Translation,
                target: [50.0, 25.0, 0.0, 0.0],
                velocity: None,
                curve: Curve::Spring { response: 0.3 },
                cookie: 0,
            }),
        ] {
            edit.write(&mut bytes);
        }
        let mut model = Model::default();
        let (started, refused) = model.apply(&bytes, start, Pace::default());
        assert!(started && refused.is_none());
        model
    }

    #[test]
    fn moving_group_reach_memoizes_within_frame_without_writing_static_cache() {
        use std::time::Duration;

        let start = Instant::now();
        let mid = start + Duration::from_millis(50);
        let model = moving_model(start);
        let reach = Reach::new(&model, mid);
        let first_root = reach.of(id(1));
        let second_root = reach.of(id(1));
        let first_child = reach.of(id(2));
        let second_child = reach.of(id(2));

        let fresh = Reach::new(&model, mid);
        assert!(first_root.is_some());
        assert_eq!(first_root, second_root);
        assert_eq!(first_child, second_child);
        assert_eq!(first_root, fresh.of(id(1)));
        assert_eq!(first_child, fresh.of(id(2)));
        assert_eq!(reach.moving_reach.borrow().get(&id(1)), Some(&first_root));
        assert_eq!(reach.moving_reach.borrow().get(&id(2)), Some(&first_child));
        assert!(!reach.moving_reach.borrow().contains_key(&id(3)));

        let static_cached = |n| model.tree.get(id(n)).expect("node").attached.reach.get();
        assert!(static_cached(1).is_none());
        assert!(static_cached(2).is_none());
        assert!(static_cached(3).is_some());
    }
}
