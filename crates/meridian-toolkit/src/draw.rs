//! Views laid out, sent as canvas nodes: a group each, a rectangle under
//! it when it is painted, a text node a run of its label, sending only
//! what changed since last drawn.

use std::{num::NonZeroU32, path::Path};

use meridian_canvas::{
    Border, Clip, Edit, FontId, Glass, Glyph, Group, Icon, NodeData, NodeId, Point, Rect,
    Rectangle, Shadow, Text,
};
use meridian_text::Typesetter;

use crate::{
    tree::{self, Node, Place, Shown, Touched},
    view::{self, Look},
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
        if let Some((id, sent)) = slot
            && std::mem::discriminant(sent) != std::mem::discriminant(&data)
        {
            let id = *id;
            *slot = None;
            self.destroy(id);
        }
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

    fn send_some(&mut self, slot: &mut Slot, data: Option<NodeData>, ids: &mut Vec<NodeId>) {
        match data {
            Some(data) => ids.push(self.send(slot, data)),
            None => {
                if let Some((id, _)) = slot.take() {
                    self.destroy(id);
                }
            }
        }
    }

    pub(crate) fn node<M>(&mut self, node: &mut Node<M>) -> NodeId {
        let (look, place) = (&node.look, node.place);
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        };
        let group = NodeData::Group(Group {
            translation: Point {
                x: place.x + look.offset.x,
                y: place.y + look.offset.y,
            },
            opacity: look.opacity,
            clip: look.clip.then_some(Clip {
                rect: whole,
                radii: look.radii,
            }),
            shadows: look.drop_shadows.clone(),
            ..Group::default()
        });
        let group = self.send(&mut node.sent.group, group);
        let shadow = look.box_shadow.map(|shadow| {
            NodeData::Shadow(Shadow {
                rect: whole,
                radii: look.radii,
                offset: shadow.offset,
                blur: shadow.blur,
                spread: shadow.spread,
                color: shadow.color,
                inset: shadow.inset,
            })
        });
        let glass = look.glass.map(|glass| {
            NodeData::Glass(Glass {
                rect: whole,
                radii: look.radii,
                opacity: glass.opacity,
                contrast: glass.contrast,
                frost: glass.frost,
            })
        });
        let background = background(look, node.touched, place).map(NodeData::Rectangle);
        // An inset shadow goes over the fill, as CSS draws it.
        let inset = look.box_shadow.is_some_and(|shadow| shadow.inset);
        let mut children = Vec::new();
        if !inset {
            self.send_some(&mut node.sent.shadow, shadow.clone(), &mut children);
        }
        self.send_some(&mut node.sent.glass, glass, &mut children);
        self.send_some(&mut node.sent.background, background, &mut children);
        if inset {
            self.send_some(&mut node.sent.shadow, shadow, &mut children);
        }
        let content = match &node.shown {
            Shown::Label(text) => self.text(text, place),
            Shown::Icon(icon) => vec![NodeData::Icon(Icon {
                rect: Rect {
                    x: ((place.width - icon.size) / 2.0).floor(),
                    y: ((place.height - icon.size) / 2.0).floor(),
                    width: icon.size,
                    height: icon.size,
                },
                name: icon.name.clone(),
                palette: [
                    icon.color,
                    view::SIGNALS[0],
                    view::SIGNALS[1],
                    view::SIGNALS[2],
                ],
            })],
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
        let Node {
            shown,
            children: nodes,
            ..
        } = node;
        for child in nodes.iter_mut().filter(|child| shown.shows(child)) {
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
            shadow,
            glass,
            background,
            content,
            ..
        } = node.sent;
        let own = group
            .into_iter()
            .chain(shadow)
            .chain(glass)
            .chain(background);
        for (id, _) in own.chain(content) {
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

    use meridian_canvas::{Contrast, Edit, FontId, NodeData, NodeId, Point};
    use meridian_text::Typesetter;

    use super::{Drawing, Fonts, Ids};
    use crate::{
        tree::{Node, Place},
        view::{BoxShadow, Glass, View, column, empty, icon, label, stack},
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

    fn root_children(canvas: &Canvas, edits: &[Edit]) -> Vec<&'static str> {
        let root = canvas.root.sent.group.as_ref().unwrap().0;
        let children = edits
            .iter()
            .find_map(|edit| match edit {
                Edit::Children { group, children } if *group == root => Some(children),
                _ => None,
            })
            .expect("the root's children");
        children
            .iter()
            .map(|child| {
                let node = edits.iter().find_map(|edit| match edit {
                    Edit::Node { id, node } if id == child => Some(node),
                    _ => None,
                });
                match node {
                    Some(NodeData::Group(_)) => "group",
                    Some(NodeData::Shadow(_)) => "shadow",
                    Some(NodeData::Glass(_)) => "glass",
                    Some(NodeData::Rectangle(_)) => "rectangle",
                    Some(NodeData::Icon(_)) => "icon",
                    Some(NodeData::Text(_)) => "text",
                    _ => "other",
                }
            })
            .collect()
    }

    fn looked(inset: bool) -> View<()> {
        empty()
            .glass(Glass {
                frost: 3,
                contrast: Contrast::None,
                opacity: 1.0,
            })
            .box_shadow(BoxShadow {
                offset: Point { x: 0.0, y: 2.0 },
                blur: 8.0,
                spread: 0.0,
                color: [0.0, 0.0, 0.0, 0.3],
                inset,
            })
            .fill([1.0, 1.0, 1.0, 0.5])
    }

    #[test]
    fn a_shadow_goes_under_the_glass_and_an_inset_one_over_the_fill() {
        let mut canvas = Canvas::new(looked(false));
        let edits = canvas.draw(None);
        assert_eq!(
            root_children(&canvas, &edits),
            ["shadow", "glass", "rectangle"]
        );
        let mut canvas = Canvas::new(looked(true));
        let edits = canvas.draw(None);
        assert_eq!(
            root_children(&canvas, &edits),
            ["glass", "rectangle", "shadow"]
        );
    }

    #[test]
    fn an_icon_is_centred_in_its_place() {
        let mut canvas = Canvas::new(icon("go-next-symbolic", 16.0));
        let edits = canvas.draw(None);
        let rect = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Icon(icon),
                ..
            } => Some(icon.rect),
            _ => None,
        });
        let rect = rect.expect("an icon node");
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (92.0, 42.0, 16.0, 16.0)
        );
    }

    #[test]
    fn a_stack_draws_only_the_view_it_shows_and_keeps_the_others() {
        let pages = |shown| {
            stack(
                shown,
                [
                    empty().key(1).fill([1.0, 0.0, 0.0, 1.0]),
                    empty().key(2).fill([0.0, 0.0, 1.0, 1.0]),
                ],
            )
        };
        let mut canvas = Canvas::new(pages(2));
        let edits = canvas.draw(None);
        assert_eq!(root_children(&canvas, &edits), ["group"]);
        let second = canvas.root.children[1].sent.group.as_ref().unwrap().0;
        assert!(canvas.root.children[0].sent.group.is_none());
        let edits = canvas.draw(Some(pages(1)));
        assert!(
            !edits.iter().any(|edit| matches!(edit, Edit::Destroy(_))),
            "{edits:?}"
        );
        let first = canvas.root.children[0].sent.group.as_ref().unwrap().0;
        assert!(
            edits.iter().any(|edit| matches!(edit,
                Edit::Children { children, .. } if *children == [first])),
            "{edits:?}"
        );
        let edits = canvas.draw(Some(pages(2)));
        assert!(
            edits.iter().any(|edit| matches!(edit,
                Edit::Children { children, .. } if *children == [second])),
            "{edits:?}"
        );
        assert_eq!(edits.len(), 1, "{edits:?}");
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
