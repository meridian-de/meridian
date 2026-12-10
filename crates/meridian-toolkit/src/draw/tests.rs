mod content;
mod fold;
mod layer;
mod motion;
mod scroll;
mod transition;

use std::time::{Duration, Instant};

use meridian_canvas::{
    Animation, Channel, Color, Contrast, Curve, Edit, Filter, FontId, ImageId, NodeData, NodeId,
    PathElement, Point, Rect, Sine, Tree,
};
use meridian_motion::Spring;
use meridian_style::{Choices, Style};
use meridian_text::{FontData, Typesetter};

use super::{Drawing, Fonts, Framed, Ids, Leaving, Pictures, Unnamed, curve, drawn, drawn_edits};
use crate::{
    Widget, WidgetLayout, WidgetLook, WidgetMotion,
    entry::Secret,
    tree::{Node, Place, Shown},
    view::{
        Align, BoxShadow, Fill, Glass, Insets, Paint, Segment, Trace, View, WidgetMaterial, column,
        empty, entry, icon, label, marquee, overlay, password_entry, path, picture, spinner, stack,
        themed_icon,
    },
};

const SIGNALS: [Color; 3] = [
    [0.0, 1.0, 0.0, 1.0],
    [1.0, 1.0, 0.0, 1.0],
    [1.0, 0.0, 0.0, 1.0],
];

struct Named(Vec<Option<std::path::PathBuf>>);

impl Fonts for Named {
    fn font(&mut self, typesetter: &mut Typesetter, font: &FontData, _: &[i16]) -> Option<FontId> {
        self.0.push(typesetter.source(font).map(|(path, _)| path));
        Some(FontId(7))
    }
}

struct Canvas {
    typesetter: Typesetter,
    fonts: Named,
    ids: Ids,
    root: Node<()>,
    gone: Vec<Node<()>>,
    width: f32,
    now: Instant,
}

impl Canvas {
    fn new(view: View<()>) -> Self {
        Self {
            typesetter: Typesetter::default(),
            fonts: Named(Vec::new()),
            ids: Ids::default(),
            root: Node::new(view.styled_in(&Style::new(Choices::default()))),
            gone: Vec::new(),
            width: 200.0,
            now: Instant::now(),
        }
    }

    fn settle(&mut self, cookie: u32) -> Vec<()> {
        let mut told = Vec::new();
        self.root.settle(cookie, &mut self.gone, &mut told);
        told
    }

    fn tell_settled(&mut self) -> Vec<()> {
        let mut told = Vec::new();
        self.root.tell_settled(&mut told);
        told
    }

    fn draw(&mut self, view: Option<View<()>>) -> Vec<Edit> {
        self.draw_with_pictures(view, &mut super::Framed)
    }

    fn draw_with_pictures(
        &mut self,
        view: Option<View<()>>,
        pictures: &mut dyn super::Pictures,
    ) -> Vec<Edit> {
        let mut gone = std::mem::take(&mut self.gone);
        if let Some(view) = view {
            let view = view.styled_in(&Style::new(Choices::default()));
            self.root.update(view, &mut gone);
        }
        let place = Place {
            x: 0.0,
            y: 0.0,
            width: self.width,
            height: 100.0,
        };
        self.root.allocate_root(place, &mut self.typesetter);
        let mut edits = Vec::new();
        let mut drawing = Drawing {
            typesetter: &mut self.typesetter,
            fonts: &mut self.fonts,
            pictures,
            ids: &mut self.ids,
            edits: &mut edits,
            signals: SIGNALS,
            foreground: [0.0, 0.0, 0.0, 1.0],
            focus_ring: ([0.0, 0.0, 1.0, 0.5], 2.0),
            selection: [0.0, 0.0, 1.0, 0.3],
            link: [0.0, 0.0, 1.0, 1.0],
            default_link: [0.0, 0.0, 1.0, 1.0],
            transition: None,
            recolor: None,
            parent_fade: None,
            held: false,
            hover_revealed: false,
            afresh: false,
            leaving: Leaving::Allowed,
            scale: 1.0,
            now: self.now,
            blinks_until: None,
            surface: None,
        };
        for node in gone {
            drawing.forget(node);
        }
        drawing.root(&mut self.root, None);
        self.ids.sent();
        edits
    }
}

fn painted() -> View<()> {
    crate::column![
        label("Kept").key(1).background([1.0, 0.0, 0.0, 1.0]),
        empty().key(2).background([0.0, 0.0, 1.0, 1.0]),
    ]
    .into()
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
            fade: 0.0,
        })
        .box_shadow(BoxShadow {
            offset: Point { x: 0.0, y: 2.0 },
            blur: 8.0,
            spread: 0.0,
            color: [0.0, 0.0, 0.0, 0.3],
            inset,
        })
        .background([1.0, 1.0, 1.0, 0.5])
}

fn animations(edits: &[Edit]) -> Vec<Animation> {
    edits
        .iter()
        .filter_map(|edit| match edit {
            Edit::Animate(animation) => Some(*animation),
            _ => None,
        })
        .collect()
}

fn group_of(node: &Node<()>) -> NodeId {
    node.sent.group.as_ref().expect("drawn").0
}

fn folding(key: u32) -> View<()> {
    crate::overlay![empty().min_size(10.0, 10.0).background([1.0; 4])]
        .key(key)
        .clip()
        .collapse_transition()
        .animate(Spring::SWIFT)
        .into()
}

fn clip_and_opacity(edits: &[Edit], node: NodeId) -> Option<(f32, f32)> {
    edits.iter().rev().find_map(|edit| match edit {
        Edit::Node {
            id,
            node: NodeData::Group(group),
        } if *id == node => Some((group.clip.as_ref()?.rect.height, group.opacity)),
        _ => None,
    })
}

fn sent_and_gliding_to(edits: &[Edit], node: NodeId) -> (Option<f32>, Option<f32>) {
    let sent = edits.iter().find_map(|edit| match edit {
        Edit::Node {
            id,
            node: NodeData::Group(group),
        } if *id == node => Some(group.translation.y),
        _ => None,
    });
    let gliding = animations(edits)
        .into_iter()
        .find(|animation| animation.node == node && animation.channel == Channel::Translation)
        .map(|animation| animation.target[1]);
    (sent, gliding)
}

fn draw_scheme_switch(canvas: &mut Canvas) -> Vec<Edit> {
    let mut pictures = super::Framed;
    let mut edits = Vec::new();
    let mut drawing = Drawing {
        typesetter: &mut canvas.typesetter,
        fonts: &mut canvas.fonts,
        pictures: &mut pictures,
        ids: &mut canvas.ids,
        edits: &mut edits,
        signals: SIGNALS,
        foreground: [1.0, 1.0, 1.0, 1.0],
        focus_ring: ([0.0, 0.0, 1.0, 0.5], 2.0),
        selection: [0.0, 0.0, 1.0, 0.3],
        link: [0.0, 0.0, 1.0, 1.0],
        default_link: [0.0, 0.0, 1.0, 1.0],
        transition: None,
        recolor: None,
        parent_fade: None,
        held: false,
        hover_revealed: false,
        afresh: true,
        leaving: Leaving::Allowed,
        scale: 1.0,
        now: canvas.now,
        blinks_until: None,
        surface: None,
    };
    drawing.cancel_transitions(&mut canvas.root);
    drawing.root(&mut canvas.root, None);
    canvas.ids.sent();
    edits
}
