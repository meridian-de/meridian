//! Views laid out, sent as canvas nodes: a group each, a rectangle under
//! it when it is painted, a text node a run of its label, sending only
//! what changed since last drawn.

mod animate;
mod content;
mod layer;
mod look;
mod scroll;
#[cfg(test)]
#[expect(
    clippy::allow_attributes,
    reason = "float_cmp in tests differs across clippy versions"
)]
#[allow(clippy::float_cmp, reason = "colors are compared as they were given")]
mod tests;
mod traverse;

pub(crate) use self::look::DrawnFrom;

use std::{
    num::NonZeroU32,
    path::Path,
    time::{Duration, Instant},
};

use meridian_canvas::{
    Animation, Channel, Color, Curve, Edit, FontId, ImageId, NodeData, NodeId, Point, limits,
};
use meridian_motion::Spring;
use meridian_text::{FontData, Typesetter};

use self::look::{link_for, own_foreground};
use crate::tree::{self, Node, Touched};

pub(crate) trait Fonts {
    fn font(
        &mut self,
        typesetter: &mut Typesetter,
        font: &FontData,
        coords: &[i16],
    ) -> Option<FontId>;
}

pub(crate) trait Pictures {
    fn picture(
        &mut self,
        path: &Path,
        room: (f32, f32),
        covering: bool,
    ) -> Option<(ImageId, (u32, u32))>;

    fn thumbnail(&mut self, _path: &Path, _max_side: u32) -> Option<(ImageId, (u32, u32))> {
        None
    }

    fn picture_bytes(
        &mut self,
        _bytes: &std::sync::Arc<[u8]>,
        _room: (f32, f32),
        _covering: bool,
    ) -> Option<(ImageId, (u32, u32))> {
        None
    }
}

#[derive(Debug, Default)]
pub(crate) struct Ids {
    last: u32,
    free: Vec<NodeId>,
    freed: Vec<NodeId>,
    cookie: u32,
    full: bool,
    revision: u64,
}

const ROOM: usize = 1024;

impl Ids {
    pub(crate) fn sent(&mut self) {
        self.free.append(&mut self.freed);
    }

    fn take(&mut self) -> NodeId {
        self.revision = self.revision.wrapping_add(1);
        self.free.pop().unwrap_or_else(|| {
            self.last += 1;
            NodeId(NonZeroU32::new(self.last).expect("fewer nodes than ids"))
        })
    }

    fn fit(&mut self) -> bool {
        let live = self.last as usize - self.free.len();
        if live + ROOM <= limits::NODES {
            return true;
        }
        if !std::mem::replace(&mut self.full, true) {
            tracing::warn!("views left out past {} nodes", limits::NODES - ROOM);
        }
        false
    }

    pub(crate) fn cookie(&mut self) -> u32 {
        self.cookie = self.cookie.checked_add(1).unwrap_or(1);
        self.cookie
    }
}

const MARQUEE_FADE: f32 = 12.0;
pub(crate) const SCROLL_FADE: f32 = 16.0;

const BAR_FILL: f32 = 0.42;
const SLIDE_WAIT: f32 = 2.0;

const CHANNELS: [Channel; 6] = [
    Channel::Translation,
    Channel::Scale,
    Channel::Turn,
    Channel::Opacity,
    Channel::Bounds,
    Channel::Color,
];

fn curve(spring: Spring) -> Curve {
    Curve::Spring {
        response: spring.response as f32,
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Fade {
    In(Spring, Option<f32>, Point),
    Out(Spring, u32, Option<f32>, Point),
    PoseIn(Spring, Option<f32>, Point),
    PoseOut(Spring, Option<f32>, Point),
    ChildrenIn,
    ChildrenOut(u32),
    Gone(Option<f32>),
    Unfold(Spring, Point),
    Fold(Spring, u32, Point),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParentFade {
    PoseIn,
    PoseOut,
    ChildrenIn,
}

type Slot = Option<(NodeId, NodeData)>;

const BAND_FILL: f32 = 0.2;

const CARET: f32 = 1.0;
const BLINK_WAIT: f32 = 0.45;
const BLINK_FADE: f32 = 0.15;
const BLINK_FOR: Duration = Duration::from_secs(10);

const DIMMED: f32 = 0.55;

const SUNK: f32 = 0.95;
const SUNK_CHANNELS: [Channel; 2] = [Channel::Translation, Channel::Scale];

const PULSE_DIMS: f32 = 0.7;
const PULSE_SECONDS: f32 = 1.4;

const INSENSITIVE: f32 = 0.5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leaving {
    Allowed,
    Canceled,
}

pub(crate) struct Drawing<'a> {
    pub(crate) typesetter: &'a mut Typesetter,
    pub(crate) fonts: &'a mut dyn Fonts,
    pub(crate) pictures: &'a mut dyn Pictures,
    pub(crate) ids: &'a mut Ids,
    pub(crate) edits: &'a mut Vec<Edit>,
    pub(crate) signals: [Color; 3],
    pub(crate) foreground: Color,
    pub(crate) focus_ring: (Color, f32),
    pub(crate) selection: Color,
    pub(crate) link: Color,
    pub(crate) default_link: Color,
    pub(crate) transition: Option<Spring>,
    pub(crate) recolor: Option<Spring>,
    pub(crate) parent_fade: Option<ParentFade>,
    pub(crate) held: bool,
    pub(crate) hover_revealed: bool,
    pub(crate) afresh: bool,
    pub(crate) leaving: Leaving,
    pub(crate) scale: f32,
    pub(crate) now: Instant,
    pub(crate) blinks_until: Option<Instant>,
    pub(crate) surface: Option<wayland_client::backend::ObjectId>,
}

#[derive(Clone, Copy)]
struct Inherited {
    foreground: Color,
    link: Color,
    recolor: Option<Spring>,
    held: bool,
    hover_revealed: bool,
}

impl Drawing<'_> {
    fn push_inherited<M>(&mut self, node: &Node<M>, touch: Touched) -> Inherited {
        let saved = Inherited {
            foreground: self.foreground,
            link: self.link,
            recolor: self.recolor,
            held: self.held,
            hover_revealed: self.hover_revealed,
        };
        self.foreground = own_foreground(&node.look, touch)
            .map_or(saved.foreground, |paint| paint.over(saved.foreground));
        self.link = link_for(
            &node.look,
            touch,
            self.foreground,
            saved.link,
            self.default_link,
        );
        self.recolor = node.look.recolor.or(saved.recolor);
        self.held = saved.held || node.touched.held;
        self.hover_revealed = if node.look.hover_scope {
            node.touched.hovered
        } else {
            saved.hover_revealed
        };
        saved
    }

    fn pop_inherited(&mut self, saved: Inherited) {
        self.foreground = saved.foreground;
        self.link = saved.link;
        self.recolor = saved.recolor;
        self.held = saved.held;
        self.hover_revealed = saved.hover_revealed;
    }

    pub(super) fn allows_leaving(&self) -> bool {
        self.leaving == Leaving::Allowed
    }

    pub(crate) fn cancel_transitions<M>(&mut self, node: &mut Node<M>) {
        self.leaving = Leaving::Canceled;
        node.sent.fold_transition = None;
        node.sent.attention_cookie = None;
        if let Some((id, _)) = node.sent.attention_node.take() {
            self.destroy(id);
        }
        for departing in node.departing.drain(..) {
            self.forget(departing.node);
        }
        for child in &mut node.children {
            if !node.shown.shows(child) {
                child.leaving = None;
            }
            self.cancel_transitions(child);
        }
    }

    pub(crate) fn root<M>(&mut self, root: &mut Node<M>, fade: Option<Fade>) -> (NodeId, bool) {
        let rev_before = self.ids.revision;
        animate::mark_starting_folds(root);
        let drawn = self.node(root, fade);
        #[cfg(debug_assertions)]
        {
            let afresh = std::mem::replace(&mut self.afresh, true);
            let mark = self.edits.len();
            animate::mark_starting_folds(root);
            self.node(root, fade);
            assert!(
                self.edits.len() == mark,
                "nodes skipped as drawn changed: {:?}",
                &self.edits[mark..]
            );
            self.afresh = afresh;
        }
        if self.ids.revision != rev_before || root.sent.index.as_ref().is_none_or(|i| !i.valid) {
            root.rebuild_index();
        }
        drawn
    }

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

    fn send_moving(&mut self, slot: &mut Slot, data: NodeData, spring: Option<Spring>) -> NodeId {
        self.send_gliding(slot, data, spring, &CHANNELS)
    }

    fn send_gliding(
        &mut self,
        slot: &mut Slot,
        data: NodeData,
        spring: Option<Spring>,
        channels: &[Channel],
    ) -> NodeId {
        self.send_gliding_with(slot, data, spring, channels, None, false)
            .0
    }

    fn send_gliding_with(
        &mut self,
        slot: &mut Slot,
        data: NodeData,
        spring: Option<Spring>,
        channels: &[Channel],
        velocity: Option<Point>,
        wants_settled: bool,
    ) -> (NodeId, Vec<(Channel, u32)>) {
        let mut cookies = Vec::new();
        if let (Some(spring), Some((id, sent))) = (spring, slot.as_mut())
            && std::mem::discriminant(sent) == std::mem::discriminant(&data)
        {
            for &channel in channels {
                let (Some(was), Some(is)) = (sent.channel(channel), data.channel(channel)) else {
                    continue;
                };
                if was.map(f32::to_bits) != is.map(f32::to_bits) {
                    let initial = if channel == Channel::Translation {
                        velocity.map(|v| [v.x, v.y, 0.0, 0.0])
                    } else {
                        None
                    };
                    let tag = if wants_settled {
                        let next = self.ids.cookie();
                        cookies.push((channel, next));
                        next
                    } else {
                        0
                    };
                    self.edits.push(Edit::Animate(Animation {
                        node: *id,
                        channel,
                        target: is,
                        velocity: initial,
                        curve: curve(spring),
                        cookie: tag,
                    }));
                    // The canvas holds a channel's target, so the node sent
                    // next keeps it moving.
                    sent.set_channel(channel, is);
                }
            }
        }
        (self.send(slot, data), cookies)
    }

    fn destroy(&mut self, id: NodeId) {
        self.ids.revision = self.ids.revision.wrapping_add(1);
        self.edits.push(Edit::Destroy(id));
        self.ids.freed.push(id);
    }

    fn send_some(
        &mut self,
        slot: &mut Slot,
        data: Option<NodeData>,
        spring: Option<Spring>,
        ids: &mut Vec<NodeId>,
    ) {
        match data {
            Some(data) => ids.push(self.send_moving(slot, data, spring)),
            None => {
                if let Some((id, _)) = slot.take() {
                    self.destroy(id);
                }
            }
        }
    }

    pub(crate) fn forget<M>(&mut self, node: Node<M>) {
        let tree::Sent {
            group,
            shadow,
            glass,
            background,
            content,
            ring_group,
            ring,
            band,
            attention_node,
            cut,
            bar,
            caret,
            ..
        } = node.sent;
        let own = group
            .into_iter()
            .chain(shadow)
            .chain(glass)
            .chain(background)
            .chain(ring_group)
            .chain(ring)
            .chain(band)
            .chain(attention_node)
            .chain(cut)
            .chain(bar.group)
            .chain(bar.fill)
            .chain(caret);
        for (id, _) in own.chain(content) {
            self.destroy(id);
        }
        let departed = node.departing.into_iter().map(|departing| departing.node);
        for child in node
            .children
            .into_iter()
            .chain(departed)
            .chain(node.dropped)
        {
            self.forget(child);
        }
    }
}

#[cfg(test)]
pub(crate) fn drawn<M: 'static>(
    view: impl Into<crate::View<M>>,
    width: f32,
    height: f32,
) -> Node<M> {
    let view = view.into();
    sent(view, width, height).0
}

#[cfg(test)]
pub(crate) fn drawn_in_style<M: 'static>(
    view: impl Into<crate::View<M>>,
    style: &meridian_style::Style,
    width: f32,
    height: f32,
) -> Node<M> {
    let mut view = view.into();
    view.in_style(style);
    let mut node = Node::new(view);
    let mut typesetter = Typesetter::default();
    let place = crate::tree::Place {
        x: 0.0,
        y: 0.0,
        width,
        height,
    };
    node.allocate(place, &mut typesetter);
    let mut edits = Vec::new();
    Drawing {
        typesetter: &mut typesetter,
        fonts: &mut Unnamed,
        pictures: &mut Framed,
        ids: &mut Ids::default(),
        edits: &mut edits,
        signals: [style.error.color, style.warning.color, style.success.color],
        foreground: style.dialog.foreground,
        focus_ring: (style.accent.color, 2.0),
        selection: style.accent.soft,
        link: style.accent.color,
        default_link: style.accent.color,
        transition: None,
        recolor: None,
        parent_fade: None,
        held: false,
        hover_revealed: false,
        afresh: false,
        leaving: Leaving::Allowed,
        scale: 1.0,
        now: Instant::now(),
        blinks_until: None,
        surface: None,
    }
    .root(&mut node, None);
    node
}

#[cfg(test)]
pub(crate) fn find_scroll<M>(node: &Node<M>) -> Option<&crate::tree::Scrolled> {
    if let crate::tree::Shown::Scroll(scrolled) = &node.shown {
        return Some(scrolled);
    }
    node.children.iter().find_map(find_scroll)
}

#[cfg(test)]
pub(crate) fn drawn_edits<M: 'static>(
    view: impl Into<crate::View<M>>,
    width: f32,
    height: f32,
) -> Vec<Edit> {
    let view = view.into();
    sent(view, width, height).1
}

#[cfg(any(test, feature = "testing"))]
struct Framed;

#[cfg(any(test, feature = "testing"))]
impl Pictures for Framed {
    fn picture(&mut self, _: &Path, _: (f32, f32), _: bool) -> Option<(ImageId, (u32, u32))> {
        Some((ImageId(5), (400, 200)))
    }

    fn picture_bytes(
        &mut self,
        _: &std::sync::Arc<[u8]>,
        _: (f32, f32),
        _: bool,
    ) -> Option<(ImageId, (u32, u32))> {
        Some((ImageId(5), (400, 200)))
    }
}

#[cfg(any(test, feature = "testing"))]
struct Unnamed;

#[cfg(any(test, feature = "testing"))]
impl Fonts for Unnamed {
    fn font(&mut self, _: &mut Typesetter, _: &FontData, _: &[i16]) -> Option<FontId> {
        Some(FontId(0))
    }
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn unseen<M>(node: &mut Node<M>, typesetter: &mut Typesetter, ids: &mut Ids) {
    drawn_with(node, typesetter, ids, &mut Vec::new());
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn drawn_with<M>(
    node: &mut Node<M>,
    typesetter: &mut Typesetter,
    ids: &mut Ids,
    edits: &mut Vec<Edit>,
) {
    Drawing {
        typesetter,
        fonts: &mut Unnamed,
        pictures: &mut Framed,
        ids,
        edits,
        signals: [[0.0; 4]; 3],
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
        now: Instant::now(),
        blinks_until: None,
        surface: None,
    }
    .root(node, None);
}

#[cfg(test)]
fn sent<M: 'static>(
    view: impl Into<crate::View<M>>,
    width: f32,
    height: f32,
) -> (Node<M>, Vec<Edit>) {
    let mut view = view.into();
    view.in_style(&meridian_style::Style::new(
        meridian_style::Choices::default(),
    ));
    let mut node = Node::new(view);
    let mut typesetter = Typesetter::default();
    let place = crate::tree::Place {
        x: 0.0,
        y: 0.0,
        width,
        height,
    };
    node.allocate(place, &mut typesetter);
    let mut edits = Vec::new();
    drawn_with(&mut node, &mut typesetter, &mut Ids::default(), &mut edits);
    (node, edits)
}
