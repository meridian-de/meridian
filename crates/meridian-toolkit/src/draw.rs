//! Views laid out, sent as canvas nodes: a group each, a rectangle under
//! it when it is painted, a text node a run of its label, sending only
//! what changed since last drawn.

use std::{num::NonZeroU32, path::Path};

use meridian_canvas::{
    Border, Edit, FontId, Glyph, Group, NodeData, NodeId, Point, Rect, Rectangle, Text,
};
use meridian_text::Typesetter;

use crate::{
    tree::{self, Node, Place, Shown, Touched},
    view::Look,
};

pub(crate) trait Fonts {
    fn font(&mut self, path: &Path, index: u32, coords: &[i16]) -> Option<FontId>;
}

#[derive(Debug, Default)]
pub(crate) struct Ids {
    last: u32,
    free: Vec<NodeId>,
}

impl Ids {
    fn take(&mut self) -> NodeId {
        self.free.pop().unwrap_or_else(|| {
            self.last += 1;
            NodeId(NonZeroU32::new(self.last).expect("fewer nodes than ids"))
        })
    }
}

type Slot = Option<(NodeId, NodeData)>;

pub(crate) struct Drawing<'a> {
    pub(crate) typesetter: &'a mut Typesetter,
    pub(crate) fonts: &'a mut dyn Fonts,
    pub(crate) ids: &'a mut Ids,
    pub(crate) edits: &'a mut Vec<Edit>,
}

impl Drawing<'_> {
    fn send(&mut self, slot: &mut Slot, data: NodeData) -> NodeId {
        match slot {
            Some((id, sent)) if *sent == data => *id,
            Some((id, sent)) => {
                self.edits.push(Edit::Node {
                    id: *id,
                    node: data.clone(),
                });
                *sent = data;
                *id
            }
            None => {
                let id = self.ids.take();
                self.edits.push(Edit::Node {
                    id,
                    node: data.clone(),
                });
                *slot = Some((id, data));
                id
            }
        }
    }

    fn destroy(&mut self, id: NodeId) {
        self.edits.push(Edit::Destroy(id));
        self.ids.free.push(id);
    }

    pub(crate) fn node<M>(&mut self, node: &mut Node<M>) -> NodeId {
        let group = NodeData::Group(Group {
            translation: Point {
                x: node.place.x,
                y: node.place.y,
            },
            opacity: node.look.opacity,
            ..Group::default()
        });
        let group = self.send(&mut node.sent.group, group);
        let mut children = Vec::new();
        match background(&node.look, node.touched, node.place) {
            Some(rectangle) => {
                children.push(self.send(&mut node.sent.background, NodeData::Rectangle(rectangle)));
            }
            None => {
                if let Some((id, _)) = node.sent.background.take() {
                    self.destroy(id);
                }
            }
        }
        let content = match &node.shown {
            Shown::Label(text) => self.text(text, node.place),
            _ => Vec::new(),
        };
        let mut sent = std::mem::take(&mut node.sent.content).into_iter();
        for data in content {
            let mut slot = sent.next();
            children.push(self.send(&mut slot, data));
            node.sent.content.extend(slot);
        }
        for (id, _) in sent {
            self.destroy(id);
        }
        for child in &mut node.children {
            children.push(self.node(child));
        }
        if node.sent.children != children {
            self.edits.push(Edit::Children {
                group,
                children: children.clone(),
            });
            node.sent.children = children;
        }
        group
    }

    pub(crate) fn forget<M>(&mut self, node: Node<M>) {
        let tree::Sent {
            group,
            background,
            content,
            ..
        } = node.sent;
        for (id, _) in group.into_iter().chain(background).chain(content) {
            self.destroy(id);
        }
        for child in node.children {
            self.forget(child);
        }
    }

    fn text(&mut self, text: &tree::Text, place: Place) -> Vec<NodeData> {
        let Some(set) = text.shown() else {
            return Vec::new();
        };
        let origin = Point {
            x: ((place.width - set.width) / 2.0).floor(),
            y: ((place.height - set.height) / 2.0).floor(),
        };
        let mut nodes = Vec::new();
        for run in &set.runs {
            let Some((path, index)) = self.typesetter.source(&run.font) else {
                continue;
            };
            let Some(font) = self.fonts.font(&path, index, &run.coords) else {
                continue;
            };
            nodes.push(NodeData::Text(Text {
                origin,
                font,
                size: run.size,
                color: text.label.color,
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

fn background(look: &Look, touched: Touched, place: Place) -> Option<Rectangle> {
    let fill = [
        (touched.pressed, look.pressed),
        (touched.hovered, look.hovered),
    ]
    .into_iter()
    .find_map(|(on, fill)| fill.filter(|_| on))
    .or(look.fill);
    if fill.is_none() && look.border.is_none() {
        return None;
    }
    Some(Rectangle {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        },
        radii: look.radii,
        color: fill.unwrap_or([0.0; 4]),
        border: look.border.map(|(width, color)| Border { width, color }),
    })
}

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "colours are compared as they were given")]
mod tests {
    use std::path::Path;

    use meridian_canvas::{Edit, FontId, NodeData, NodeId};
    use meridian_text::Typesetter;

    use super::{Drawing, Fonts, Ids};
    use crate::{
        tree::{Node, Place},
        view::{View, column, empty, label},
    };

    struct Named(Vec<std::path::PathBuf>);

    impl Fonts for Named {
        fn font(&mut self, path: &Path, _: u32, _: &[i16]) -> Option<FontId> {
            self.0.push(path.to_owned());
            Some(FontId(7))
        }
    }

    struct Canvas {
        typesetter: Typesetter,
        fonts: Named,
        ids: Ids,
        root: Node<()>,
    }

    impl Canvas {
        fn new(view: View<()>) -> Self {
            Self {
                typesetter: Typesetter::default(),
                fonts: Named(Vec::new()),
                ids: Ids::default(),
                root: Node::new(view),
            }
        }

        fn draw(&mut self, view: Option<View<()>>) -> Vec<Edit> {
            let mut gone = Vec::new();
            if let Some(view) = view {
                self.root.update(view, &mut gone);
            }
            let place = Place {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 100.0,
            };
            self.root.allocate(place, &mut self.typesetter);
            let mut edits = Vec::new();
            let mut drawing = Drawing {
                typesetter: &mut self.typesetter,
                fonts: &mut self.fonts,
                ids: &mut self.ids,
                edits: &mut edits,
            };
            for node in gone {
                drawing.forget(node);
            }
            drawing.node(&mut self.root);
            edits
        }
    }

    fn painted() -> View<()> {
        column([
            label("Kept").key(1).fill([1.0, 0.0, 0.0, 1.0]),
            empty().key(2).fill([0.0, 0.0, 1.0, 1.0]),
        ])
    }

    #[test]
    fn what_did_not_change_is_not_sent_again() {
        let mut canvas = Canvas::new(painted());
        assert!(!canvas.draw(None).is_empty());
        assert_eq!(canvas.draw(None), []);
        assert_eq!(canvas.draw(Some(painted())), []);
    }

    #[test]
    fn a_label_is_drawn_from_the_file_its_font_was_read_from() {
        let mut canvas = Canvas::new(label("Text"));
        let edits = canvas.draw(None);
        let text = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Text(text),
                ..
            } => Some(text),
            _ => None,
        });
        let text = text.expect("a text node");
        assert_eq!(text.font, FontId(7));
        assert_eq!(text.glyphs.len(), 4);
        assert!(canvas.fonts.0.iter().all(|path| path.is_absolute()));
    }

    #[test]
    fn a_new_fill_sends_only_the_rectangle() {
        let mut canvas = Canvas::new(painted());
        canvas.draw(None);
        let edits = canvas.draw(Some(column([
            label("Kept").key(1).fill([0.0, 1.0, 0.0, 1.0]),
            empty().key(2).fill([0.0, 0.0, 1.0, 1.0]),
        ])));
        assert!(
            matches!(&edits[..], [Edit::Node { node: NodeData::Rectangle(rectangle), .. }]
                if rectangle.color == [0.0, 1.0, 0.0, 1.0]),
            "{edits:?}"
        );
    }

    #[test]
    fn a_view_taken_away_takes_all_it_drew_with_it() {
        let mut canvas = Canvas::new(painted());
        let first = canvas.draw(None);
        let made: Vec<NodeId> = first
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        let edits = canvas.draw(Some(column([empty().key(2).fill([0.0, 0.0, 1.0, 1.0])])));
        let destroyed: Vec<NodeId> = edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Destroy(id) => Some(*id),
                _ => None,
            })
            .collect();
        // The label's group, rectangle and text; the view under it moves
        // up, the same nodes.
        assert_eq!(destroyed.len(), 3, "{edits:?}");
        assert!(destroyed.iter().all(|id| made.contains(id)));
        assert!(
            edits
                .iter()
                .any(|edit| matches!(edit, Edit::Children { children, .. } if children.len() == 1)),
            "{edits:?}"
        );
        assert!(
            edits.iter().any(|edit| matches!(edit,
                Edit::Node { id, node: NodeData::Group(group) }
                    if made.contains(id) && group.translation.y == 0.0)),
            "{edits:?}"
        );
        assert_eq!(edits.len(), 5, "{edits:?}");
    }
}
