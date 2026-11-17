//! Views laid out, sent as canvas nodes: a group each, a rectangle under
//! it when it is painted, a text node a run of its label, sending only
//! what changed since last drawn.

use std::{num::NonZeroU32, path::Path};

use meridian_canvas::{
    Animation, Border, Cap, Channel, Clip, Color, Curve, Edit, FillRule, Filter, FontId, Glass,
    Glyph, Group, Icon, Image, ImageId, Join, NodeData, NodeId, PathElement, Point, Rect,
    Rectangle, Shadow, Spinner, Stroke, Text, limits,
};
use meridian_motion::Spring;
use meridian_style::alpha;
use meridian_text::{FontData, Set, Spot, Typesetter};

use crate::{
    entry::Field,
    tree::{self, BAR_ROOM, BAR_SLIM, BAR_WIDE, Node, Place, Shown, Touched},
    view::{self, Align, Axis, Look, Paint, Pictured, Segment, Slide, Trace},
};

pub(crate) trait Fonts {
    fn font(
        &mut self,
        typesetter: &mut Typesetter,
        font: &FontData,
        coords: &[i16],
    ) -> Option<FontId>;
}

pub(crate) trait Pictures {
    fn picture(&mut self, path: &Path) -> Option<(ImageId, (u32, u32))>;
}

#[derive(Debug, Default)]
pub(crate) struct Ids {
    last: u32,
    free: Vec<NodeId>,
    freed: Vec<NodeId>,
    cookie: u32,
    full: bool,
}

const ROOM: usize = 1024;

impl Ids {
    pub(crate) fn sent(&mut self) {
        self.free.append(&mut self.freed);
    }

    fn take(&mut self) -> NodeId {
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

/// How far in from a marquee's ends the line running past them fades out,
/// and how long it waits at each end of its slide, in seconds.
const MARQUEE_FADE: f32 = 12.0;
const SCROLL_FADE: f32 = 16.0;

const BAR_FILL: f32 = 0.45;
const SLIDE_WAIT: f32 = 2.0;

const CHANNELS: [Channel; 5] = [
    Channel::Translation,
    Channel::Scale,
    Channel::Opacity,
    Channel::Bounds,
    Channel::Color,
];

#[expect(
    clippy::cast_possible_truncation,
    reason = "a spring's response is a second or so"
)]
fn curve(spring: Spring) -> Curve {
    Curve::Spring {
        response: spring.response as f32,
    }
}

fn group_of<M>(node: &Node<M>, whole: Rect) -> NodeData {
    let look = &node.look;
    let sunk = if look.sinks && node.touched.pressed {
        SUNK
    } else {
        1.0
    };
    let held = look.held_scale.filter(|_| node.touched.held).unwrap_or(1.0);
    let (translation, scale) = posed(look, node.place, sunk * held);
    let opacity = if node.handlers.insensitive {
        look.opacity * INSENSITIVE
    } else {
        look.opacity
    };
    NodeData::Group(Group {
        translation,
        scale,
        filter: filter(look, node.touched),
        opacity,
        // A scroll view's content is cut in a group of its own, under its
        // bar; pages come and go whole.
        clip: (look.clip && !casts_out(node)
            || node.window.is_some()
            || matches!(node.shown, Shown::Entry(_) | Shown::Marquee(_))
            || matches!(&node.shown, Shown::Scroll(scrolled) if scrolled.paged.is_some()))
        .then_some(Clip {
            rect: whole,
            radii: look.radii,
            fade: match &node.shown {
                Shown::Marquee(_) => Point {
                    x: MARQUEE_FADE,
                    y: 0.0,
                },
                _ => Point::default(),
            },
        }),
        shadows: look.drop_shadows.clone(),
        sticky: node.stuck,
    })
}

fn thumb_placed(scrolled: &tree::Scrolled, place: Place) -> (Point, Rect) {
    let (shown, room) = match scrolled.axis {
        Axis::Down => (place.height, place.width),
        Axis::Across => (place.width, place.height),
    };
    let (start, length) = scrolled.thumb(shown, scrolled.offset);
    let thick = if scrolled.bar.hovered || scrolled.bar.held {
        BAR_WIDE
    } else {
        BAR_SLIM
    };
    let edge = room - BAR_ROOM - BAR_WIDE;
    match scrolled.axis {
        Axis::Down => (
            Point { x: edge, y: start },
            Rect {
                x: BAR_WIDE - thick,
                y: 0.0,
                width: thick,
                height: length,
            },
        ),
        Axis::Across => (
            Point { x: start, y: edge },
            Rect {
                x: 0.0,
                y: BAR_WIDE - thick,
                width: length,
                height: thick,
            },
        ),
    }
}

fn cuts<M>(node: &Node<M>) -> bool {
    matches!(&node.shown, Shown::Scroll(scrolled) if scrolled.paged.is_none()) || casts_out(node)
}

fn casts_out<M>(node: &Node<M>) -> bool {
    node.look.clip
        && node.look.box_shadow.is_some_and(|shadow| !shadow.inset)
        && node.window.is_none()
        && !matches!(
            node.shown,
            Shown::Scroll(_) | Shown::Entry(_) | Shown::Marquee(_)
        )
}

fn unfolds<M>(node: &Node<M>) -> bool {
    node.look.folds && node.look.spring.is_some() && node.sent.group.is_none()
}

#[derive(Default)]
struct Folds {
    spacing: f32,
    folding: Vec<(f32, f32)>,
    unfolding: Vec<(f32, f32)>,
}

impl Folds {
    fn of<M>(node: &Node<M>, drawn: bool) -> Self {
        let Shown::Boxed {
            axis: Axis::Down,
            spacing,
            ..
        } = node.shown
        else {
            return Self::default();
        };
        let span = |node: &Node<M>| (node.place.y, node.place.height);
        let folding = (node.departing.iter())
            .filter(|departing| departing.cookie.is_none() && departing.node.look.folds)
            .map(|departing| span(&departing.node))
            .collect();
        let unfolding = (node.children.iter())
            .filter(|child| drawn && unfolds(child))
            .map(span)
            .collect();
        Self {
            spacing,
            folding,
            unfolding,
        }
    }

    fn room(&self, rows: &[(f32, f32)], y: f32, at: bool) -> f32 {
        (rows.iter())
            .filter(|&&(top, _)| if at { top <= y } else { top < y })
            .map(|(_, height)| height + self.spacing)
            .sum()
    }

    fn unfolding_from(&self, y: f32) -> Point {
        Point {
            x: 0.0,
            y: self.room(&self.folding, y, true) - self.room(&self.unfolding, y, false),
        }
    }

    fn folding_to(&self, y: f32) -> Point {
        Point {
            x: 0.0,
            y: self.room(&self.unfolding, y, false) - self.room(&self.folding, y, false),
        }
    }
}

fn shut(bounds: [f32; 4]) -> [f32; 4] {
    [bounds[0], bounds[1], bounds[2], 0.0]
}

fn posed(look: &Look, place: Place, zoom: f32) -> (Point, Point) {
    posed_as(look, place, look.offset, look.scale * zoom)
}

fn posed_as(look: &Look, place: Place, offset: Point, scale: f32) -> (Point, Point) {
    let grown = 1.0 - scale;
    let corner = look.drawn_at.unwrap_or(Point {
        x: place.x,
        y: place.y,
    });
    (
        Point {
            x: corner.x + offset.x + grown * place.width / 2.0,
            y: corner.y + offset.y + grown * place.height / 2.0,
        },
        Point { x: scale, y: scale },
    )
}

const DRIVEN: [Channel; 3] = [Channel::Translation, Channel::Scale, Channel::Opacity];

/// How a view's group comes or goes: from or to transparent, and, zoomed,
/// so many times its size.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Fade {
    In(Spring, Option<f32>),
    Out(Spring, u32, Option<f32>),
    Gone(Option<f32>),
    Unfold(Spring, Point),
    Fold(Spring, u32, Point),
}

type Slot = Option<(NodeId, NodeData)>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DrawnFrom {
    place: Place,
    touched: Touched,
    foreground: Color,
    cut_spring: Option<Spring>,
    stuck: Option<meridian_canvas::Sticky>,
    slide: Option<Slide>,
    windowed: bool,
}

impl DrawnFrom {
    fn of<M>(node: &Node<M>, foreground: Color) -> Self {
        Self {
            place: node.place,
            touched: node.touched,
            foreground,
            cut_spring: node.cut_spring,
            stuck: node.stuck,
            slide: node.slide,
            windowed: node.window.is_some(),
        }
    }
}

fn steady<M>(shown: &Shown<M>) -> bool {
    !matches!(
        shown,
        Shown::Entry(_)
            | Shown::Scroll(_)
            | Shown::LazyGrid(_)
            | Shown::Stack { .. }
            | Shown::Picture(_)
    )
}

const CARET: f32 = 1.0;

const DIMMED: f32 = 0.55;

const SUNK: f32 = 0.95;
const SUNK_CHANNELS: [Channel; 2] = [Channel::Translation, Channel::Scale];

const PULSE_DIMS: f32 = 0.7;
const PULSE_SECONDS: f32 = 1.4;

const INSENSITIVE: f32 = 0.5;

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
    pub(crate) bar_glass: Option<view::Glass>,
    pub(crate) transition: Option<Spring>,
    pub(crate) afresh: bool,
    pub(crate) sticky_top: f32,
}

impl Drawing<'_> {
    pub(crate) fn root<M>(&mut self, root: &mut Node<M>, fade: Option<Fade>) -> (NodeId, bool) {
        let drawn = self.node(root, fade);
        #[cfg(debug_assertions)]
        {
            let afresh = std::mem::replace(&mut self.afresh, true);
            let mark = self.edits.len();
            self.node(root, fade);
            assert!(
                self.edits.len() == mark,
                "nodes skipped as drawn changed: {:?}",
                &self.edits[mark..]
            );
            self.afresh = afresh;
        }
        drawn
    }

    fn passed_over<M>(&mut self, node: &mut Node<M>, fade: Option<Fade>) -> Option<NodeId> {
        let from = node
            .sent
            .drawn_from
            .filter(|_| !self.afresh && fade.is_none())?;
        let (group, _) = node.sent.group.as_ref()?;
        let listed_as_shown =
            (node.children.iter()).all(|child| node.shown.shows(child) == child.sent.listed);
        let settled = from == DrawnFrom::of(node, self.foreground)
            && node.glide.is_none()
            && node.dropped.is_empty()
            && node.departing.is_empty()
            && listed_as_shown;
        if !settled {
            return None;
        }
        let group = *group;
        let inherited = self.foreground;
        self.foreground = own_foreground(&node.look, node.touched)
            .map_or(inherited, |paint| paint.over(inherited));
        for child in node.children.iter_mut().filter(|child| child.sent.listed) {
            self.node(child, None);
        }
        self.foreground = inherited;
        Some(group)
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
        if let (Some(spring), Some((id, sent))) = (spring, slot.as_mut())
            && std::mem::discriminant(sent) == std::mem::discriminant(&data)
        {
            for &channel in channels {
                let (Some(was), Some(is)) = (sent.channel(channel), data.channel(channel)) else {
                    continue;
                };
                if was.map(f32::to_bits) != is.map(f32::to_bits) {
                    self.edits.push(Edit::Animate(Animation {
                        node: *id,
                        channel,
                        target: is,
                        velocity: None,
                        curve: curve(spring),
                        cookie: 0,
                    }));
                    // The canvas holds a channel's target, so the node sent
                    // next keeps it moving.
                    sent.set_channel(channel, is);
                }
            }
        }
        self.send(slot, data)
    }

    fn animate(
        &mut self,
        slot: &mut Slot,
        channel: Channel,
        target: [f32; 4],
        curve: Curve,
        cookie: u32,
    ) -> bool {
        self.animate_from(slot, channel, target, None, curve, cookie)
    }

    fn animate_from(
        &mut self,
        slot: &mut Slot,
        channel: Channel,
        target: [f32; 4],
        velocity: Option<[f32; 4]>,
        curve: Curve,
        cookie: u32,
    ) -> bool {
        let Some((id, sent)) = slot.as_mut() else {
            return false;
        };
        if sent.channel(channel) == Some(target) {
            return false;
        }
        self.edits.push(Edit::Animate(Animation {
            node: *id,
            channel,
            target,
            velocity,
            curve,
            cookie,
        }));
        sent.set_channel(channel, target);
        true
    }

    fn arrive(
        &mut self,
        slot: &mut Slot,
        group: &NodeData,
        from: Point,
        grown: (Point, Point),
        spring: Option<Spring>,
    ) {
        let (Some(target), Some(scale)) = (
            group.channel(Channel::Translation),
            group.channel(Channel::Scale),
        ) else {
            return;
        };
        let (translation, grown) = grown;
        let mut away = group.clone();
        away.set_channel(
            Channel::Translation,
            [translation.x + from.x, translation.y + from.y, 0.0, 0.0],
        );
        away.set_channel(Channel::Scale, [grown.x, grown.y, 0.0, 0.0]);
        self.send(slot, away);
        let spring = spring.unwrap_or(Spring::SWIFT);
        self.animate(slot, Channel::Translation, target, curve(spring), 0);
        self.animate(slot, Channel::Scale, scale, curve(spring), 0);
    }

    fn shake(&mut self, slot: &mut Slot, target: [f32; 4]) {
        let Some((id, sent)) = slot.as_mut() else {
            return;
        };
        #[expect(clippy::cast_possible_truncation, reason = "a dozen pixels")]
        let swing = [meridian_motion::SWING as f32, 0.0, 0.0, 0.0];
        self.edits.push(Edit::Animate(Animation {
            node: *id,
            channel: Channel::Translation,
            target,
            velocity: None,
            curve: Curve::Shake { swing },
            cookie: 0,
        }));
        sent.set_channel(Channel::Translation, target);
    }

    fn go_along(&mut self, slot: &mut Slot, channel: Channel, target: [f32; 4], curve: Curve) {
        let Some((id, sent)) = slot.as_mut() else {
            return;
        };
        self.edits.push(Edit::Animate(Animation {
            node: *id,
            channel,
            target,
            velocity: None,
            curve,
            cookie: 0,
        }));
        sent.set_channel(channel, target);
    }

    fn fade(&mut self, slot: &mut Slot, opacity: f32, spring: Spring, cookie: u32) -> bool {
        let target = [opacity, 0.0, 0.0, 0.0];
        self.animate(slot, Channel::Opacity, target, curve(spring), cookie)
    }

    fn fade_group(
        &mut self,
        slot: &mut Slot,
        group: &mut NodeData,
        drawn: bool,
        fade: Fade,
        zoomed: Option<(Point, Point)>,
    ) -> bool {
        let shown = |channel| group.channel(channel).unwrap_or_default();
        let (translation, scale) = (shown(Channel::Translation), shown(Channel::Scale));
        let clip = group.channel(Channel::Bounds);
        let off = |shift: Point| {
            [
                translation[0] + shift.x,
                translation[1] + shift.y,
                translation[2],
                translation[3],
            ]
        };
        let zoomed = zoomed.map(|(translation, scale)| {
            (
                [translation.x, translation.y, 0.0, 0.0],
                [scale.x, scale.y, 0.0, 0.0],
            )
        });
        match fade {
            Fade::In(spring, _) => {
                if !drawn {
                    let mut hidden = group.clone();
                    hidden.set_channel(Channel::Opacity, [0.0; 4]);
                    if let Some((translation, scale)) = zoomed {
                        hidden.set_channel(Channel::Translation, translation);
                        hidden.set_channel(Channel::Scale, scale);
                    }
                    self.send(slot, hidden);
                }
                if zoomed.is_some() {
                    self.animate(slot, Channel::Scale, scale, curve(spring), 0);
                    self.animate(slot, Channel::Translation, translation, curve(spring), 0);
                }
                let opacity = shown(Channel::Opacity)[0];
                self.fade(slot, opacity, spring, 0)
            }
            Fade::Unfold(spring, shift) => {
                if !drawn {
                    let mut hidden = group.clone();
                    hidden.set_channel(Channel::Opacity, [0.0; 4]);
                    hidden.set_channel(Channel::Translation, off(shift));
                    if let Some(clip) = clip {
                        hidden.set_channel(Channel::Bounds, shut(clip));
                    }
                    self.send(slot, hidden);
                }
                if let Some(clip) = clip {
                    self.animate(slot, Channel::Bounds, clip, curve(spring), 0);
                }
                self.animate(slot, Channel::Translation, translation, curve(spring), 0);
                let opacity = shown(Channel::Opacity)[0];
                self.fade(slot, opacity, spring, 0)
            }
            Fade::Out(spring, cookie, _) => {
                group.set_channel(Channel::Opacity, [0.0; 4]);
                if let Some((translation, scale)) = zoomed {
                    group.set_channel(Channel::Translation, translation);
                    group.set_channel(Channel::Scale, scale);
                    self.animate(slot, Channel::Scale, scale, curve(spring), 0);
                    self.animate(slot, Channel::Translation, translation, curve(spring), 0);
                }
                self.fade(slot, 0.0, spring, cookie)
            }
            Fade::Fold(spring, cookie, shift) => {
                group.set_channel(Channel::Opacity, [0.0; 4]);
                if let Some(clip) = clip {
                    group.set_channel(Channel::Bounds, shut(clip));
                    self.animate(slot, Channel::Bounds, shut(clip), curve(spring), 0);
                }
                group.set_channel(Channel::Translation, off(shift));
                self.animate(slot, Channel::Translation, off(shift), curve(spring), 0);
                self.fade(slot, 0.0, spring, cookie)
            }
            Fade::Gone(_) => {
                group.set_channel(Channel::Opacity, [0.0; 4]);
                if let Some((translation, scale)) = zoomed {
                    group.set_channel(Channel::Translation, translation);
                    group.set_channel(Channel::Scale, scale);
                }
                false
            }
        }
    }

    fn destroy(&mut self, id: NodeId) {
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

    pub(crate) fn node<M>(&mut self, node: &mut Node<M>, fade: Option<Fade>) -> (NodeId, bool) {
        if let Some(group) = self.passed_over(node, fade) {
            return (group, false);
        }
        let inherited = self.foreground;
        let drawn = self.in_full(node, fade);
        node.sent.drawn_from = (fade.is_none() && steady(&node.shown) && node.departing.is_empty())
            .then(|| DrawnFrom::of(node, inherited));
        drawn
    }

    fn in_full<M>(&mut self, node: &mut Node<M>, fade: Option<Fade>) -> (NodeId, bool) {
        for dropped in std::mem::take(&mut node.dropped) {
            self.forget(dropped);
        }
        let inherited = self.foreground;
        let own = own_foreground(&node.look, node.touched);
        self.foreground = own.map_or(inherited, |own| own.over(inherited));
        let mark = self.edits.len();
        let drawn = node.sent.group.is_some();
        let inherited_transition = self.enter_transition(node, drawn);
        let (look, place) = (&node.look, node.place);
        let spring = look.spring.or(self.transition);
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        };
        let mut group = group_of(node, whole);
        let zoomed = match fade {
            Some(Fade::In(_, zoom) | Fade::Out(_, _, zoom) | Fade::Gone(zoom)) => {
                zoom.map(|zoom| posed(look, place, zoom))
            }
            Some(Fade::Unfold(..) | Fade::Fold(..)) | None => None,
        };
        let faded = fade.is_some_and(|fade| {
            self.fade_group(&mut node.sent.group, &mut group, drawn, fade, zoomed)
        });
        if let Some((curve, velocity, cookie)) = node.glide.take()
            && let Some(target) = group.channel(Channel::Translation)
        {
            let slot = &mut node.sent.group;
            self.animate_from(slot, Channel::Translation, target, velocity, curve, cookie);
        }
        if drawn
            && node.sent.refusals != look.refusals
            && let Some(target) = group.channel(Channel::Translation)
        {
            self.shake(&mut node.sent.group, target);
        }
        node.sent.refusals = look.refusals;
        if let Some((from, scale, arrival)) = look.arrival
            && node.sent.arrival.replace(arrival) != Some(arrival)
        {
            let grown = posed(look, place, scale);
            self.arrive(&mut node.sent.group, &group, from, grown, spring);
        }
        let rest = DRIVEN.map(|channel| group.channel(channel).unwrap_or_default());
        let [translation, _, opacity] = rest;
        let moved = node
            .sent
            .group
            .as_ref()
            .and_then(|(_, sent)| sent.channel(Channel::Translation))
            != Some(translation);
        // Only sinking and coming back up glide, not moving elsewhere.
        let sunk = look.sinks && node.touched.pressed;
        let sinking = spring.is_none() && drawn && node.sent.sunk != sunk;
        node.sent.sunk = sunk;
        let group = if sinking {
            self.send_gliding(
                &mut node.sent.group,
                group,
                Some(Spring::QUICK),
                &SUNK_CHANNELS,
            )
        } else if let (None, Some(cut)) = (spring, node.cut_spring) {
            self.send_gliding(&mut node.sent.group, group, Some(cut), &[Channel::Bounds])
        } else {
            self.send_moving(&mut node.sent.group, group, spring)
        };
        self.go_on(node, translation, moved);
        self.pulse(node, opacity);
        self.drive(node, rest, mark);
        node.sent.leap = node.look.leap;
        node.sent.slide = node.slide;
        let mut children = Vec::new();
        let cut = self.own_cut(node, &mut children);
        self.inside(node, drawn, cut, &mut children);
        let ring = (node.touched.focused && !node.look.ringless).then(|| {
            let (color, width) = self.focus_ring;
            NodeData::Rectangle(Rectangle {
                rect: whole,
                radii: node.look.radii,
                color: [0.0; 4],
                bottom: None,
                border: Some(Border { width, color }),
            })
        });
        self.send_some(&mut node.sent.ring, ring, None, &mut children);
        if node.sent.children != children {
            self.edits.push(Edit::Children {
                group,
                children: children.clone(),
            });
            node.sent.children = children;
        }
        self.foreground = inherited;
        self.transition = inherited_transition;
        (group, faded)
    }

    fn inside<M>(
        &mut self,
        node: &mut Node<M>,
        drawn: bool,
        mut cut: Vec<NodeId>,
        children: &mut Vec<NodeId>,
    ) {
        let folds = Folds::of(node, drawn);
        let glided = self.scroll(node);
        if cuts(node) {
            // What its own group held goes into the cut one: a node is in
            // one group at a time.
            if node.sent.cut.is_none()
                && !node.sent.children.is_empty()
                && let Some((group, _)) = node.sent.group
            {
                self.edits.push(Edit::Children {
                    group,
                    children: Vec::new(),
                });
                node.sent.children.clear();
            }
            let own = cut.len();
            self.children(node, drawn, &folds, &mut cut);
            self.departing(node, own, &folds, &mut cut);
            children.push(self.cut(node, cut));
            self.bar(node, glided, children);
        } else {
            // A cut group it no longer has lets go of what it held.
            if let Some((id, _)) = node.sent.cut.take() {
                node.sent.cut_children.clear();
                self.destroy(id);
            }
            let own = children.len();
            self.children(node, drawn, &folds, children);
            self.departing(node, own, &folds, children);
        }
    }

    fn enter_transition<M>(&mut self, node: &mut Node<M>, drawn: bool) -> Option<Spring> {
        let inherited = self.transition;
        if let Some((spring, key)) = node.look.transition {
            let now = std::time::Instant::now();
            let began = match node.sent.transition {
                Some((was, began)) if was == key => began,
                _ => drawn.then_some(now),
            };
            node.sent.transition = Some((key, began));
            let settling = std::time::Duration::from_millis(spring.settled_millis());
            if began.is_some_and(|began| now.duration_since(began) < settling) {
                self.transition = Some(spring);
            }
        }
        inherited
    }

    fn go_on<M>(&mut self, node: &mut Node<M>, target: [f32; 4], moved: bool) {
        let slot = &mut node.sent.group;
        if node.sent.leap != node.look.leap {
            match node.look.leap {
                Some(leap) => self.go_along(slot, Channel::Translation, target, leap.curve()),
                None if node.sent.leap.is_some_and(|leap| leap.leaps == 0) => {
                    self.go_along(slot, Channel::Translation, target, curve(Spring::QUICK));
                }
                None => {}
            }
        }
        if node.sent.slide != node.slide || node.slide.is_some() && moved {
            let along = match node.slide {
                Some(slide) => slide.curve(SLIDE_WAIT),
                None => curve(Spring::QUICK),
            };
            self.go_along(slot, Channel::Translation, target, along);
        }
    }

    fn drive<M>(&mut self, node: &mut Node<M>, from: [[f32; 4]; 3], mark: usize) {
        let Some((id, _)) = node.sent.group else {
            return;
        };
        let look = &node.look;
        let drive = look.driven.map(|(by, until, pose)| {
            let (translation, scale) = posed_as(look, node.place, pose.offset, pose.scale);
            let opacity = if node.handlers.insensitive {
                pose.opacity * INSENSITIVE
            } else {
                pose.opacity
            };
            tree::Drive {
                by,
                until,
                from,
                to: [
                    [translation.x, translation.y, 0.0, 0.0],
                    [scale.x, scale.y, 0.0, 0.0],
                    [opacity, 0.0, 0.0, 0.0],
                ],
            }
        });
        let moved: Vec<Channel> = self.edits[mark..]
            .iter()
            .filter_map(|edit| match edit {
                Edit::Animate(animation) if animation.node == id => Some(animation.channel),
                _ => None,
            })
            .collect();
        let was = std::mem::replace(&mut node.sent.drive, drive);
        let (targets, curve) = match drive {
            Some(drive) => (
                drive.to,
                Curve::Driven {
                    by: drive.by,
                    until: drive.until,
                },
            ),
            None if was.is_some() => (from, curve(Spring::QUICK)),
            None => return,
        };
        for (channel, target) in DRIVEN.into_iter().zip(targets) {
            let elsewhere = moved.contains(&channel);
            let again = match drive {
                Some(_) => was != drive || elsewhere,
                None => !elsewhere,
            };
            if again {
                self.edits.push(Edit::Animate(Animation {
                    node: id,
                    channel,
                    target,
                    velocity: None,
                    curve,
                    cookie: 0,
                }));
            }
        }
    }

    fn pulse<M>(&mut self, node: &mut Node<M>, opacity: [f32; 4]) {
        let about = node.look.pulse.then_some(opacity);
        if node.sent.pulse == about {
            return;
        }
        let was = std::mem::replace(&mut node.sent.pulse, about);
        let along = match about {
            Some(target) => Curve::Sweep {
                span: [-PULSE_DIMS * target[0], 0.0, 0.0, 0.0],
                travel: PULSE_SECONDS / 2.0,
                wait: 0.0,
            },
            None if was.is_some() => curve(Spring::QUICK),
            None => return,
        };
        self.go_along(&mut node.sent.group, Channel::Opacity, opacity, along);
    }

    fn own_cut<M>(&mut self, node: &mut Node<M>, ids: &mut Vec<NodeId>) -> Vec<NodeId> {
        let content = self.own(node, ids);
        if casts_out(node) {
            ids.split_off(content)
        } else {
            Vec::new()
        }
    }

    fn own<M>(&mut self, node: &mut Node<M>, ids: &mut Vec<NodeId>) -> usize {
        let (look, place) = (&node.look, node.place);
        let spring = look.spring.or(self.transition);
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        };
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
        let touched = node.touched;
        let shown = !look.touched_only || touched.hovered || touched.pressed || touched.focused;
        let glass = look.glass.filter(|_| shown).map(|glass| {
            NodeData::Glass(Glass {
                rect: whole,
                radii: look.radii,
                opacity: glass.opacity,
                contrast: glass.contrast,
                frost: glass.frost,
                fade: glass.fade,
            })
        });
        let background =
            background(look, touched, shown, place, self.foreground).map(NodeData::Rectangle);
        // An inset shadow goes over the fill, as CSS draws it. An outer one
        // only shows outside the view, so it goes over the view's glass,
        // which blurs what is under it.
        let inset = look.box_shadow.is_some_and(|shadow| shadow.inset);
        self.send_some(&mut node.sent.glass, glass, spring, ids);
        if !inset {
            self.send_some(&mut node.sent.shadow, shadow.clone(), spring, ids);
        }
        let bounds = |slot: &Slot| {
            slot.as_ref()
                .and_then(|(_, sent)| sent.channel(Channel::Bounds))
        };
        let was = bounds(&node.sent.background);
        match (background, look.recolor.filter(|_| spring.is_none())) {
            (Some(background), Some(recolor)) => {
                let slot = &mut node.sent.background;
                ids.push(self.send_gliding(slot, background, Some(recolor), &[Channel::Color]));
            }
            (background, _) => self.send_some(&mut node.sent.background, background, spring, ids),
        }
        // A wave goes on about where the fill is laid out, which changing
        // ends.
        let laid = bounds(&node.sent.background);
        if (node.sent.wave != look.wave || look.wave.is_some() && was != laid)
            && let Some(target) = laid
        {
            match look.wave {
                Some(wave) => {
                    let slot = &mut node.sent.background;
                    self.go_along(slot, Channel::Bounds, target, wave.curve());
                }
                None if node.sent.wave.is_some() => {
                    let slot = &mut node.sent.background;
                    self.go_along(slot, Channel::Bounds, target, curve(Spring::QUICK));
                }
                None => {}
            }
        }
        node.sent.wave = look.wave;
        if inset {
            self.send_some(&mut node.sent.shadow, shadow, spring, ids);
        }
        let before = ids.len();
        let content = self.content(node);
        let mut sent = std::mem::take(&mut node.sent.content).into_iter();
        for data in content {
            let mut slot = sent.next();
            ids.push(self.send_moving(&mut slot, data, spring));
            node.sent.content.extend(slot);
        }
        for (id, _) in sent {
            self.destroy(id);
        }
        before
    }

    fn content<M>(&mut self, node: &mut Node<M>) -> Vec<NodeData> {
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
            Shown::Picture(pictured) => match pictured {
                Pictured::File(path) => self
                    .pictures
                    .picture(path)
                    .map(|(image, size)| (image, covered(size, place), 0)),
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
                    *blocks,
                )),
            }
            .filter(|_| place.width > 0.0 && place.height > 0.0)
            .map(|(image, source, blocks)| {
                NodeData::Image(Image {
                    rect: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: place.width,
                        height: place.height,
                    },
                    image,
                    source: Some(source),
                    radii: node.look.radii,
                    blocks,
                })
            })
            .into_iter()
            .collect(),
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

    fn children<M>(
        &mut self,
        node: &mut Node<M>,
        drawn: bool,
        folds: &Folds,
        ids: &mut Vec<NodeId>,
    ) {
        let crossfade = match node.shown {
            Shown::Stack { crossfade, .. } => crossfade,
            _ => None,
        };
        // A scroll view's content is cut to its room, which glides as the
        // view does, for what folds or glides in it not to be cut short.
        let cut_spring = node
            .look
            .spring
            .or(self.transition)
            .filter(|_| matches!(node.shown, Shown::Scroll(_)));
        let sticky_top = self.sticky_top;
        if let Shown::Scroll(scrolled) = &node.shown {
            self.sticky_top = scrolled.covered;
        }
        let room = node.place.height;
        let Node {
            shown,
            children,
            sent,
            ..
        } = node;
        for child in children {
            child.cut_spring = cut_spring;
            // A sticky view goes down no further than the bottom of what
            // it is in.
            child.stuck = child.look.sticky.then_some(meridian_canvas::Sticky {
                top: self.sticky_top,
                until: room - child.place.height,
            });
            let attached = child
                .sent
                .group
                .as_ref()
                .is_some_and(|(id, _)| sent.children.contains(id));
            child.sent.listed = false;
            if shown.shows(child) {
                if child.sent.group.is_none() && !self.ids.fit() {
                    continue;
                }
                // Only a stack drawn before crossfades, and only a view
                // drawn before has what folds come into it: what first
                // shows is there at once.
                let crossfading = crossfade
                    .filter(|_| drawn && (!attached || child.leaving.is_some()))
                    .map(|spring| Fade::In(spring, None));
                let unfolding = (drawn && unfolds(child))
                    .then_some(child.look.spring)
                    .flatten()
                    .map(|spring| Fade::Unfold(spring, folds.unfolding_from(child.place.y)));
                let fade = crossfading.or(unfolding);
                child.leaving = None;
                ids.push(self.node(child, fade).0);
                child.sent.listed = true;
            } else if let Some(crossfade) = crossfade.filter(|_| attached) {
                let starting = child.leaving.is_none();
                let cookie = *child.leaving.get_or_insert_with(|| self.ids.cookie());
                let (id, faded) = self.node(child, Some(Fade::Out(crossfade, cookie, None)));
                if starting && !faded {
                    child.leaving = None;
                } else {
                    ids.push(id);
                    child.sent.listed = true;
                }
            } else {
                child.leaving = None;
            }
        }
        self.sticky_top = sticky_top;
    }

    fn scroll<M>(&mut self, node: &mut Node<M>) -> Option<(Curve, Option<f32>)> {
        let Shown::Scroll(scrolled) = &mut node.shown else {
            return None;
        };
        let (Some(glide), Some(content)) = (&mut scrolled.glide, node.children.first_mut()) else {
            return None;
        };
        if glide.cookie.is_some() {
            return None;
        }
        let target = [
            content.place.x + content.look.offset.x,
            content.place.y + content.look.offset.y,
            0.0,
            0.0,
        ];
        let sent = content
            .sent
            .group
            .as_ref()
            .and_then(|(_, sent)| sent.channel(Channel::Translation));
        if sent.is_none_or(|sent| sent.map(f32::to_bits) == target.map(f32::to_bits)) {
            scrolled.glide = None;
            return None;
        }
        let cookie = self.ids.cookie();
        glide.cookie = Some(cookie);
        // The content moves back as the offset grows.
        let velocity = glide.velocity.map(|velocity| match scrolled.axis {
            Axis::Across => [-velocity, 0.0, 0.0, 0.0],
            Axis::Down => [0.0, -velocity, 0.0, 0.0],
        });
        content.glide = Some((glide.curve, velocity, cookie));
        Some((glide.curve, glide.velocity))
    }

    fn cut<M>(&mut self, node: &mut Node<M>, children: Vec<NodeId>) -> NodeId {
        let fade = match &node.shown {
            Shown::Scroll(scrolled) if scrolled.axis == Axis::Across => Point {
                x: SCROLL_FADE,
                y: 0.0,
            },
            Shown::Scroll(_) => Point {
                x: 0.0,
                y: SCROLL_FADE,
            },
            _ => Point::default(),
        };
        let group = NodeData::Group(Group {
            clip: Some(Clip {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: node.place.width,
                    height: node.place.height,
                },
                radii: node.look.radii,
                fade,
            }),
            ..Group::default()
        });
        let spring = node.look.spring.or(self.transition);
        let id = self.send_moving(&mut node.sent.cut, group, spring);
        if node.sent.cut_children != children {
            self.edits.push(Edit::Children {
                group: id,
                children: children.clone(),
            });
            node.sent.cut_children = children;
        }
        id
    }

    fn bar<M>(
        &mut self,
        node: &mut Node<M>,
        glided: Option<(Curve, Option<f32>)>,
        ids: &mut Vec<NodeId>,
    ) {
        let Shown::Scroll(scrolled) = &node.shown else {
            return;
        };
        let sent = &mut node.sent.bar;
        if !scrolled.has_bar() {
            for (id, _) in [sent.group.take(), sent.glass.take(), sent.fill.take()]
                .into_iter()
                .flatten()
            {
                self.destroy(id);
            }
            sent.children.clear();
            return;
        }
        let (translation, rect) = thumb_placed(scrolled, node.place);
        let thick = rect.width.min(rect.height);
        let opacity = if scrolled.bar_shows() { 1.0 } else { 0.0 };
        let group = NodeData::Group(Group {
            translation,
            opacity,
            ..Group::default()
        });
        let quick = curve(Spring::QUICK);
        self.animate(
            &mut sent.group,
            Channel::Opacity,
            [opacity, 0.0, 0.0, 0.0],
            quick,
            0,
        );
        // Springs are linear in where they go and how fast, so the thumb
        // glides on the content's curve scaled to its track to stay with it.
        if let Some((curve, velocity)) = glided {
            let shown = match scrolled.axis {
                Axis::Down => node.place.height,
                Axis::Across => node.place.width,
            };
            let ratio = scrolled.thumb_ratio(shown);
            let velocity = velocity.map(|velocity| match scrolled.axis {
                Axis::Down => [0.0, velocity * ratio, 0.0, 0.0],
                Axis::Across => [velocity * ratio, 0.0, 0.0, 0.0],
            });
            let target = [translation.x, translation.y, 0.0, 0.0];
            self.animate_from(
                &mut sent.group,
                Channel::Translation,
                target,
                velocity,
                curve,
                0,
            );
        }
        let group = self.send(&mut sent.group, group);
        let radii = [thick / 2.0; 4];
        let glass = self.bar_glass.map(|glass| {
            NodeData::Glass(Glass {
                rect,
                radii,
                opacity: glass.opacity,
                contrast: glass.contrast,
                frost: glass.frost,
                fade: 0.0,
            })
        });
        let fill = NodeData::Rectangle(Rectangle {
            rect,
            radii,
            color: alpha(self.foreground, BAR_FILL),
            bottom: None,
            border: None,
        });
        let mut children = Vec::new();
        self.send_some(&mut sent.glass, glass, Some(Spring::QUICK), &mut children);
        self.send_some(
            &mut sent.fill,
            Some(fill),
            Some(Spring::QUICK),
            &mut children,
        );
        if sent.children != children {
            self.edits.push(Edit::Children {
                group,
                children: children.clone(),
            });
            sent.children = children;
        }
        ids.push(group);
    }

    fn departing<M>(
        &mut self,
        node: &mut Node<M>,
        own: usize,
        folds: &Folds,
        ids: &mut Vec<NodeId>,
    ) {
        let mut at = 0;
        while at < node.departing.len() {
            let departing = &mut node.departing[at];
            let starting = departing.cookie.is_none();
            if starting {
                departing.shift = folds.folding_to(departing.node.place.y);
            }
            let cookie = *departing.cookie.get_or_insert_with(|| self.ids.cookie());
            let fade = if departing.node.look.folds {
                Fade::Fold(departing.spring, cookie, departing.shift)
            } else {
                Fade::Out(departing.spring, cookie, None)
            };
            let (id, faded) = self.node(&mut departing.node, Some(fade));
            if starting && !faded {
                let gone = node.departing.remove(at);
                self.forget(gone.node);
                continue;
            }
            ids.insert((own + departing.at).min(ids.len()), id);
            at += 1;
        }
    }

    pub(crate) fn forget<M>(&mut self, node: Node<M>) {
        let tree::Sent {
            group,
            shadow,
            glass,
            background,
            content,
            ring,
            cut,
            bar,
            ..
        } = node.sent;
        let own = group
            .into_iter()
            .chain(shadow)
            .chain(glass)
            .chain(background)
            .chain(ring)
            .chain(cut)
            .chain(bar.group)
            .chain(bar.glass)
            .chain(bar.fill);
        for (id, _) in own.chain(content) {
            self.destroy(id);
        }
        let departed = node.departing.into_iter().map(|departing| departing.node);
        for child in node.children.into_iter().chain(departed) {
            self.forget(child);
        }
    }

    /// A label's text nodes, its text centered down its place, and across
    /// it unless the label is `aligned` to one side, where it keeps to that
    /// side of its place too.
    /// `path` drawn across `place`.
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
        if typing && let Some((x, y, height)) = marks.caret {
            nodes.push(strip(x.round(), y, CARET, height, color));
        }
        nodes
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

fn underlines(spots: &[&Spot]) -> Vec<(f32, f32, f32, f32)> {
    let mut lines: Vec<(f32, f32, f32, f32)> = Vec::new();
    for spot in spots {
        let (top, size) = (spot.underline.round(), spot.underline_size.round().max(1.0));
        match lines.last_mut() {
            Some(line) if line.2.to_bits() == top.to_bits() && (line.1 - spot.left).abs() < 0.5 => {
                line.1 = spot.right;
            }
            _ => lines.push((spot.left, spot.right, top, size)),
        }
    }
    lines
}

fn covered((width, height): (u32, u32), place: Place) -> Rect {
    let (width, height) = (width as f32, height as f32);
    let scale = (place.width / width).max(place.height / height);
    let (shown_width, shown_height) = (place.width / scale, place.height / scale);
    Rect {
        x: (width - shown_width) / 2.0,
        y: (height - shown_height) / 2.0,
        width: shown_width,
        height: shown_height,
    }
}

fn own_foreground(look: &Look, touched: Touched) -> Option<Paint> {
    look.hovered_foreground
        .filter(|_| touched.hovered || touched.pressed)
        .or(look.foreground)
}

fn filter(look: &Look, touched: Touched) -> Option<Filter> {
    look.pressed_filter
        .filter(|_| touched.pressed)
        .or(look.filter)
}

fn background(
    look: &Look,
    touched: Touched,
    rimmed: bool,
    place: Place,
    foreground: Color,
) -> Option<Rectangle> {
    let border = look.border.filter(|_| rimmed);
    let fill = [
        (touched.pressed, look.pressed),
        (touched.hovered, look.hovered),
        (touched.focused, look.focused),
    ]
    .into_iter()
    .find_map(|(on, fill)| fill.filter(|_| on))
    .or(look.fill);
    if fill.is_none() && border.is_none() {
        return None;
    }
    let (color, bottom) = fill.map_or(([0.0; 4], None), |fill| fill.over(foreground));
    Some(Rectangle {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        },
        radii: look.radii,
        color,
        bottom,
        border: border.map(|(width, paint)| Border {
            width,
            color: paint.over(foreground),
        }),
    })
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
pub(crate) fn drawn_edits<M: 'static>(
    view: impl Into<crate::View<M>>,
    width: f32,
    height: f32,
) -> Vec<Edit> {
    let view = view.into();
    sent(view, width, height).1
}

struct Framed;

impl Pictures for Framed {
    fn picture(&mut self, _: &Path) -> Option<(ImageId, (u32, u32))> {
        Some((ImageId(5), (400, 200)))
    }
}

struct Unnamed;

impl Fonts for Unnamed {
    fn font(&mut self, _: &mut Typesetter, _: &FontData, _: &[i16]) -> Option<FontId> {
        Some(FontId(0))
    }
}

pub(crate) fn unseen<M>(node: &mut Node<M>, typesetter: &mut Typesetter, ids: &mut Ids) {
    drawn_with(node, typesetter, ids, &mut Vec::new());
}

fn drawn_with<M>(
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
        bar_glass: None,
        transition: None,
        afresh: false,
        sticky_top: 0.0,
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
    let place = Place {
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

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "colours are compared as they were given")]
mod tests {
    use meridian_canvas::{
        Animation, Channel, Color, Contrast, Curve, Driver, Edit, Filter, FontId, ImageId,
        NodeData, NodeId, PathElement, Point, Rect, Sine, Tree,
    };
    use meridian_motion::Spring;
    use meridian_style::{Choices, Style};
    use meridian_text::{FontData, Typesetter};

    use super::{Drawing, Fonts, Ids};
    use crate::{
        Widget, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion,
        entry::Secret,
        tree::{Node, Place, Shown},
        view::{
            Align, BoxShadow, Fill, Glass, Insets, Paint, Pose, Segment, Trace, View, column,
            empty, entry, icon, label, marquee, overlay, password_entry, path, picture, spinner,
            stack, themed_icon,
        },
    };

    const SIGNALS: [Color; 3] = [
        [0.0, 1.0, 0.0, 1.0],
        [1.0, 1.0, 0.0, 1.0],
        [1.0, 0.0, 0.0, 1.0],
    ];

    struct Named(Vec<Option<std::path::PathBuf>>);

    impl Fonts for Named {
        fn font(
            &mut self,
            typesetter: &mut Typesetter,
            font: &FontData,
            _: &[i16],
        ) -> Option<FontId> {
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
            }
        }

        fn settle(&mut self, cookie: u32) {
            self.root.settle(cookie, &mut self.gone);
        }

        fn draw(&mut self, view: Option<View<()>>) -> Vec<Edit> {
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
                pictures: &mut super::Framed,
                ids: &mut self.ids,
                edits: &mut edits,
                signals: SIGNALS,
                foreground: [0.0, 0.0, 0.0, 1.0],
                focus_ring: ([0.0, 0.0, 1.0, 0.5], 2.0),
                selection: [0.0, 0.0, 1.0, 0.3],
                link: [0.0, 0.0, 1.0, 1.0],
                bar_glass: None,
                transition: None,
                afresh: false,
                sticky_top: 0.0,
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

    #[test]
    fn what_did_not_change_is_not_sent_again() {
        let mut canvas = Canvas::new(painted());
        assert!(!canvas.draw(None).is_empty());
        assert_eq!(canvas.draw(None), []);
        assert_eq!(canvas.draw(Some(painted())), []);
    }

    #[test]
    fn a_label_is_drawn_from_the_file_its_font_was_read_from() {
        let mut canvas = Canvas::new(label("Text").into());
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
        assert!(!canvas.fonts.0.is_empty());
        assert!(
            canvas
                .fonts
                .0
                .iter()
                .all(|path| path.as_ref().is_some_and(|path| path.is_absolute()))
        );
    }

    #[test]
    fn a_label_s_links_are_drawn_in_the_link_colour_underlined() {
        let more = 5..9;
        let mut canvas = Canvas::new(label("Read more").links(vec![more], |_| ()).into());
        let edits = canvas.draw(None);
        let nodes: Vec<&NodeData> = edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node { node, .. } => Some(node),
                _ => None,
            })
            .collect();
        let texts: Vec<(usize, Color)> = nodes
            .iter()
            .filter_map(|node| match node {
                NodeData::Text(text) => Some((text.glyphs.len(), text.color)),
                _ => None,
            })
            .collect();
        let link = [0.0, 0.0, 1.0, 1.0];
        assert_eq!(texts, [(5, [0.0, 0.0, 0.0, 1.0]), (4, link)]);
        let underline = nodes.iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) if rectangle.color == link => Some(rectangle.rect),
            _ => None,
        });
        let underline = underline.expect("an underline");
        assert!(underline.x > 0.0 && underline.width > 0.0 && underline.height >= 1.0);
    }

    #[test]
    fn a_label_keeps_its_text_to_the_side_it_is_aligned_to() {
        let across = |aligned| {
            let mut canvas = Canvas::new(
                label("Text")
                    .min_size(100.0, 20.0)
                    .align(aligned, Align::Start)
                    .into(),
            );
            canvas
                .draw(None)
                .iter()
                .find_map(|edit| match edit {
                    Edit::Node {
                        node: NodeData::Text(text),
                        ..
                    } => Some(text.origin.x),
                    _ => None,
                })
                .expect("a text node")
        };
        let (start, middle, end) = (
            across(Align::Start),
            across(Align::Center),
            across(Align::End),
        );
        assert_eq!(start, 0.0);
        assert!(
            middle > 0.0 && (end - 2.0 * middle).abs() <= 1.0,
            "{middle} {end}"
        );
    }

    #[test]
    fn a_path_is_drawn_across_its_room_in_the_foreground_as_its_paint_says() {
        let segments = vec![
            Segment::Move(0.0, 1.0),
            Segment::Line(0.5, 0.25),
            Segment::Close,
        ];
        let mut canvas = Canvas::new(path(segments, Trace::Line(1.5, Paint::Foreground(0.5))));
        let edits = canvas.draw(None);
        let drawn = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Path(drawn),
                ..
            } => Some(drawn),
            _ => None,
        });
        let drawn = drawn.expect("a path");
        assert_eq!(
            drawn.elements,
            [
                PathElement::Move(Point { x: 0.0, y: 100.0 }),
                PathElement::Line(Point { x: 100.0, y: 25.0 }),
                PathElement::Close,
            ]
        );
        assert!(
            matches!(&drawn.paint, meridian_canvas::Paint::Stroke(stroke)
                if stroke.width == 1.5 && stroke.color == [0.0, 0.0, 0.0, 0.5]),
            "{:?}",
            drawn.paint
        );
    }

    #[test]
    fn a_gradient_fills_from_its_top_colour_down_to_its_bottom_one() {
        let (top, bottom) = ([0.5, 0.7, 0.9, 1.0], [0.2, 0.5, 0.9, 1.0]);
        let mut canvas = Canvas::new(empty().background(Fill::Gradient { top, bottom }));
        let edits = canvas.draw(None);
        let filled = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Rectangle(rectangle),
                ..
            } => Some(rectangle),
            _ => None,
        });
        let filled = filled.expect("a rectangle");
        assert_eq!((filled.color, filled.bottom), (top, Some(bottom)));
    }

    #[test]
    fn a_view_showing_the_focus_is_filled_as_it_says_then() {
        let pill = || {
            empty()
                .background([0.1, 0.1, 0.1, 1.0])
                .focus_background([0.2, 0.2, 0.2, 1.0])
        };
        let mut canvas = Canvas::new(pill());
        canvas.draw(None);
        canvas.root.touched.focused = true;
        let edits = canvas.draw(None);
        assert!(
            edits.iter().any(|edit| matches!(edit,
                Edit::Node { node: NodeData::Rectangle(filled), .. }
                    if filled.color == [0.2, 0.2, 0.2, 1.0])),
            "{edits:?}"
        );
    }

    #[test]
    fn items_show_the_focus_by_their_fill_and_one_on_glass_is_set_into_it_only_while_touched() {
        let style = meridian_style::Style::new(meridian_style::Choices {
            glass: true,
            ..meridian_style::Choices::default()
        });
        let set_in = |edits: &[Edit]| {
            edits.iter().any(|edit| {
                matches!(edit,
                    Edit::Node { node: NodeData::Rectangle(rectangle), .. }
                        if rectangle.border.is_some() && rectangle.color != [0.0; 4])
            })
        };
        let ringed = |edits: &[Edit]| {
            edits.iter().any(|edit| {
                matches!(edit,
                    Edit::Node { node: NodeData::Rectangle(rectangle), .. }
                        if rectangle.border.is_some() && rectangle.color == [0.0; 4])
            })
        };
        let item = || {
            empty()
                .min_size(100.0, 40.0)
                .item_control(true)
                .styled_in(&style)
        };
        let mut canvas = Canvas::new(item());
        assert!(!set_in(&canvas.draw(None)));
        canvas.root.touched.hovered = true;
        assert!(set_in(&canvas.draw(None)));
        let mut canvas = Canvas::new(item());
        canvas.draw(None);
        canvas.root.touched.focused = true;
        let edits = canvas.draw(None);
        assert!(set_in(&edits) && !ringed(&edits), "{edits:?}");
        for item in [
            empty()
                .min_size(100.0, 40.0)
                .list_item(false)
                .styled_in(&style),
            entry("").min_size(100.0, 40.0).no_focus_ring().into(),
        ] {
            let mut canvas = Canvas::new(item);
            canvas.draw(None);
            canvas.root.touched.focused = true;
            let edits = canvas.draw(None);
            assert!(!ringed(&edits), "{edits:?}");
        }
    }

    #[test]
    fn a_secret_field_shows_dots_unless_it_is_revealed() {
        let field = |revealed| {
            password_entry(&Secret::from("ab"))
                .show_password(revealed)
                .min_size(100.0, 20.0)
        };
        let glyphs = |edits: &[Edit]| {
            edits
                .iter()
                .find_map(|edit| match edit {
                    Edit::Node {
                        node: NodeData::Text(text),
                        ..
                    } => Some(text.glyphs.iter().map(|glyph| glyph.id).collect::<Vec<_>>()),
                    _ => None,
                })
                .expect("a text node")
        };
        let mut canvas = Canvas::new(field(true).into());
        let shown = glyphs(&canvas.draw(None));
        assert!(shown.len() == 2 && shown[0] != shown[1], "{shown:?}");
        let dotted = glyphs(&canvas.draw(Some(field(false).into())));
        assert!(dotted.len() == 2 && dotted[0] == dotted[1], "{dotted:?}");
        assert_eq!(glyphs(&canvas.draw(Some(field(true).into()))), shown);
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

    #[test]
    fn a_shadow_goes_over_the_glass_it_is_cast_round_and_an_inset_one_over_the_fill() {
        let mut canvas = Canvas::new(looked(false));
        let edits = canvas.draw(None);
        assert_eq!(
            root_children(&canvas, &edits),
            ["glass", "shadow", "rectangle"]
        );
        let mut canvas = Canvas::new(looked(true));
        let edits = canvas.draw(None);
        assert_eq!(
            root_children(&canvas, &edits),
            ["glass", "rectangle", "shadow"]
        );
    }

    #[test]
    fn a_view_cut_to_its_room_casts_its_shadow_outside_what_it_cuts() {
        let cut: View<()> = crate::column![label("Cut").key(1)]
            .radius(8.0)
            .clip()
            .box_shadow(BoxShadow {
                offset: Point { x: 0.0, y: 1.0 },
                blur: 3.0,
                spread: 1.0,
                color: [0.0, 0.0, 0.0, 0.1],
                inset: false,
            })
            .background([1.0; 4])
            .into();
        let mut canvas = Canvas::new(cut);
        let edits = canvas.draw(None);
        assert_eq!(
            root_children(&canvas, &edits),
            ["shadow", "rectangle", "group"]
        );
        let clip_of = |of: NodeId| {
            edits
                .iter()
                .find_map(|edit| match edit {
                    Edit::Node {
                        id,
                        node: NodeData::Group(group),
                    } if *id == of => Some(group.clip),
                    _ => None,
                })
                .expect("a group")
        };
        let root = canvas.root.sent.group.as_ref().expect("drawn").0;
        assert!(clip_of(root).is_none(), "the shadow cut away");
        let inner = canvas.root.sent.cut.as_ref().expect("cut").0;
        assert!(clip_of(inner).is_some_and(|clip| clip.radii == [8.0; 4]));
        assert_eq!(
            canvas.root.sent.cut_children,
            [group_of(&canvas.root.children[0])]
        );
    }

    #[test]
    fn a_picture_covers_its_place_cut_evenly_and_round() {
        let filter = Filter {
            blur: 4.0,
            brightness: 0.8,
            saturation: 1.0,
        };
        let view = crate::row![
            picture("/a.png")
                .min_size(50.0, 100.0)
                .radius(25.0)
                .scale(0.5)
                .filter(filter)
                .key(1)
        ];
        let mut canvas = Canvas::new(view.into());
        let edits = canvas.draw(None);
        let image = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Image(image),
                ..
            } => Some(image),
            _ => None,
        });
        let image = image.expect("an image node");
        assert_eq!(image.image, ImageId(5));
        assert_eq!(
            image.rect,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 50.0,
                height: 100.0
            }
        );
        // 400 by 200 pixels at half their size: 100 by 200 of them shown.
        assert_eq!(
            image.source,
            Some(Rect {
                x: 150.0,
                y: 0.0,
                width: 100.0,
                height: 200.0
            })
        );
        assert_eq!(image.radii, [25.0; 4]);
        let pictured = &canvas.root.children[0];
        let drawn = pictured.sent.group.as_ref().map(|(id, _)| *id);
        let group = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                id,
                node: NodeData::Group(group),
            } if Some(*id) == drawn => Some(group),
            _ => None,
        });
        let group = group.expect("the picture's group");
        assert_eq!(group.filter, Some(filter));
        assert_eq!(group.scale, Point { x: 0.5, y: 0.5 });
        let x = pictured.place.x;
        assert_eq!(
            group.translation,
            Point {
                x: x + 12.5,
                y: 25.0
            }
        );
    }

    #[test]
    fn a_spinner_takes_its_room_in_the_foreground_it_is_in() {
        let blue = [0.0, 0.0, 1.0, 1.0];
        let mut canvas = Canvas::new(crate::row![spinner().key(1)].foreground(blue).into());
        let edits = canvas.draw(None);
        let spinning = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Spinner(spinning),
                ..
            } => Some(spinning),
            _ => None,
        });
        let spinning = spinning.expect("a spinner node");
        assert_eq!(spinning.color, blue);
        assert_eq!((spinning.rect.width, spinning.rect.height), (16.0, 100.0));
    }

    #[test]
    fn an_icon_is_centred_in_its_place_in_the_style_s_signals() {
        let mut canvas = Canvas::new(
            icon("go-next-symbolic", 16.0)
                .color([0.0, 0.0, 1.0, 1.0])
                .into(),
        );
        let edits = canvas.draw(None);
        let icon = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Icon(icon),
                ..
            } => Some(icon),
            _ => None,
        });
        let icon = icon.expect("an icon node");
        let rect = icon.rect;
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (92.0, 42.0, 16.0, 16.0)
        );
        let [foreground, signals @ ..] = icon.palette;
        assert_eq!((foreground, signals), ([0.0, 0.0, 1.0, 1.0], SIGNALS));
    }

    #[test]
    fn an_icon_draws_only_names_an_icon_theme_can_have() {
        let names = |view: View<()>| -> Vec<Vec<String>> {
            Canvas::new(view)
                .draw(None)
                .into_iter()
                .filter_map(|edit| match edit {
                    Edit::Node {
                        node: NodeData::Icon(icon),
                        ..
                    } => Some(icon.names),
                    _ => None,
                })
                .collect()
        };
        assert!(names(icon("", 16.0).into()).is_empty());
        assert!(names(icon("Firefox Web Browser", 16.0).into()).is_empty());
        let names = names(
            themed_icon(
                [
                    "/usr/share/pixmaps/app.png".to_owned(),
                    ".hidden".to_owned(),
                    "app-generic".to_owned(),
                ],
                16.0,
            )
            .into(),
        );
        assert_eq!(names, [["app-generic"]]);
    }

    #[test]
    fn what_says_no_colour_of_its_own_is_drawn_in_the_foreground_it_is_in() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let blue = [0.0, 0.0, 1.0, 1.0];
        let view = crate::row![
            icon("go-next-symbolic", 16.0),
            empty()
                .background(Paint::Foreground(0.1))
                .pressed_background(Paint::Foreground(0.2))
                .border(1.0, Paint::Foreground(0.5)),
            crate::column![icon("go-up-symbolic", 16.0)].foreground(blue),
            icon("go-down-symbolic", 16.0).color(blue),
        ]
        .foreground(red);
        let mut canvas = Canvas::new(view.into());
        let edits = canvas.draw(None);
        let icons: Vec<_> = edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Icon(icon),
                    ..
                } => Some((icon.names[0].as_str(), icon.palette[0])),
                _ => None,
            })
            .collect();
        assert_eq!(
            icons,
            [
                ("go-next-symbolic", red),
                ("go-up-symbolic", blue),
                ("go-down-symbolic", blue)
            ]
        );
        let filled = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Rectangle(rectangle),
                ..
            } => Some(rectangle),
            _ => None,
        });
        let filled = filled.expect("a rectangle");
        assert_eq!(filled.color, [1.0, 0.0, 0.0, 0.1]);
        assert_eq!(
            filled.border.map(|border| border.color),
            Some([1.0, 0.0, 0.0, 0.5])
        );
    }

    #[test]
    fn a_stack_draws_only_the_view_it_shows_and_keeps_the_others() {
        let pages = |shown| {
            stack(
                shown,
                [
                    empty().key(1).background([1.0, 0.0, 0.0, 1.0]),
                    empty().key(2).background([0.0, 0.0, 1.0, 1.0]),
                ],
            )
        };
        let mut canvas = Canvas::new(pages(2).into());
        let edits = canvas.draw(None);
        assert_eq!(root_children(&canvas, &edits), ["group"]);
        let second = canvas.root.children[1].sent.group.as_ref().unwrap().0;
        assert!(canvas.root.children[0].sent.group.is_none());
        let edits = canvas.draw(Some(pages(1).into()));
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
        let edits = canvas.draw(Some(pages(2).into()));
        assert!(
            edits.iter().any(|edit| matches!(edit,
                Edit::Children { children, .. } if *children == [second])),
            "{edits:?}"
        );
        assert_eq!(edits.len(), 1, "{edits:?}");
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

    #[test]
    fn a_view_pressed_is_passed_through_its_pressed_filter() {
        let darker = Filter {
            blur: 0.0,
            brightness: 0.7,
            saturation: 1.0,
        };
        let mut canvas = Canvas::new(empty().min_size(10.0, 10.0).pressed_filter(darker));
        let filter = |canvas: &Canvas, edits: &[Edit]| {
            let drawn = group_of(&canvas.root);
            edits.iter().find_map(|edit| match edit {
                Edit::Node {
                    id,
                    node: NodeData::Group(group),
                } if *id == drawn => Some(group.filter),
                _ => None,
            })
        };
        let edits = canvas.draw(None);
        assert_eq!(filter(&canvas, &edits), Some(None));
        canvas.root.touched.pressed = true;
        let edits = canvas.draw(Some(empty().min_size(10.0, 10.0).pressed_filter(darker)));
        assert_eq!(filter(&canvas, &edits), Some(Some(darker)));
    }

    #[test]
    fn a_view_that_sinks_glides_smaller_while_pressed_and_moves_elsewhere_at_once() {
        let button = |x: f32| {
            crate::overlay![
                empty()
                    .min_size(20.0, 20.0)
                    .press_scale()
                    .margin(Insets {
                        left: x,
                        ..Insets::default()
                    })
                    .align(Align::Start, Align::Start)
            ]
        };
        let mut canvas = Canvas::new(button(0.0));
        canvas.draw(None);
        canvas.root.children[0].touched.pressed = true;
        let edits = canvas.draw(Some(button(0.0)));
        let sunk = animations(&edits);
        assert!(
            sunk.iter().any(|animation| animation.channel == Channel::Scale
                && animation.target[0] == 0.95),
            "{edits:?}"
        );
        // A tenth of the width shrunk away, half of it on each side.
        assert!(
            sunk.iter()
                .any(|animation| animation.channel == Channel::Translation
                    && (animation.target[0] - 0.5).abs() < 1e-4),
            "{edits:?}"
        );
        canvas.root.children[0].touched.pressed = false;
        assert!(
            !animations(&canvas.draw(Some(button(0.0)))).is_empty(),
            "back up"
        );
        let edits = canvas.draw(Some(button(30.0)));
        assert_eq!(animations(&edits), [], "moved at once");
    }

    #[test]
    fn a_view_drawn_at_a_point_stays_there_laid_out_elsewhere_and_glides_back_from_there() {
        let tile = |left: f32, at: Option<(f32, f32)>| {
            let tile = empty()
                .min_size(20.0, 20.0)
                .margin(Insets {
                    left,
                    ..Insets::default()
                })
                .align(Align::Start, Align::Start);
            crate::overlay![match at {
                Some((x, y)) => tile.position(x, y),
                None => tile.animate(Spring::QUICK),
            }]
        };
        let translation = |canvas: &Canvas| {
            canvas.root.children[0]
                .sent
                .group
                .as_ref()
                .and_then(|(_, group)| group.channel(Channel::Translation))
        };
        let mut canvas = Canvas::new(tile(0.0, Some((30.0, 40.0))));
        canvas.draw(None);
        assert_eq!(translation(&canvas), Some([30.0, 40.0, 0.0, 0.0]));
        canvas.draw(Some(tile(50.0, Some((35.0, 40.0)))));
        assert_eq!(translation(&canvas), Some([35.0, 40.0, 0.0, 0.0]));
        let edits = canvas.draw(Some(tile(50.0, None)));
        assert!(
            animations(&edits)
                .iter()
                .any(|animation| animation.channel == Channel::Translation
                    && animation.target == [50.0, 0.0, 0.0, 0.0]),
            "{edits:?}"
        );
    }

    #[test]
    fn a_pulsing_view_fades_down_and_up_on_and_on_and_back_once_it_stops() {
        let symbol = |pulsing| empty().min_size(10.0, 10.0).opacity(0.5).pulses(pulsing);
        let mut canvas = Canvas::new(symbol(true));
        let edits = animations(&canvas.draw(None));
        assert!(
            matches!(
                &edits[..],
                [Animation {
                    channel: Channel::Opacity,
                    target: [0.5, 0.0, 0.0, 0.0],
                    curve: Curve::Sweep { span, .. },
                    ..
                }] if (span[0] + 0.35).abs() < 1e-6
            ),
            "{edits:?}"
        );
        assert_eq!(canvas.draw(Some(symbol(true))), []);
        let edits = animations(&canvas.draw(Some(symbol(false))));
        assert!(
            matches!(
                &edits[..],
                [Animation {
                    channel: Channel::Opacity,
                    curve: Curve::Spring { .. },
                    ..
                }]
            ),
            "{edits:?}"
        );
    }

    #[test]
    fn an_animated_view_glides_to_its_new_fill() {
        let tinted = |color| empty().animate(Spring::QUICK).background(color);
        let mut canvas = Canvas::new(tinted([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(animations(&canvas.draw(None)), []);
        let edits = canvas.draw(Some(tinted([0.0, 1.0, 0.0, 1.0])));
        assert!(
            matches!(
                &edits[..],
                [Edit::Animate(Animation {
                    channel: Channel::Color,
                    target: [0.0, 1.0, 0.0, 1.0],
                    cookie: 0,
                    ..
                })]
            ),
            "{edits:?}"
        );
        assert_eq!(canvas.draw(None), []);
    }

    #[test]
    fn a_line_wider_than_its_marquee_slides_to_its_end_and_back_and_one_that_fits_stays() {
        let line =
            |width| marquee(empty().min_size(width, 10.0), 120.0).align(Align::Start, Align::Start);
        let mut canvas = Canvas::new(line(300.0));
        let edits = canvas.draw(None);
        let (cut, slid) = (group_of(&canvas.root), group_of(&canvas.root.children[0]));
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Node { id, node: NodeData::Group(group) }
                    if *id == cut && group.clip.is_some_and(|clip| {
                        clip.rect.width == 120.0 && clip.fade == Point { x: 12.0, y: 0.0 }
                    })
            )),
            "{edits:?}"
        );
        let sliding = animations(&edits);
        assert!(
            matches!(
                &sliding[..],
                [Animation {
                    node,
                    channel: Channel::Translation,
                    target: [0.0, 0.0, 0.0, 0.0],
                    curve: Curve::Sweep {
                        span: [-180.0, 0.0, 0.0, 0.0],
                        travel: 6.0,
                        wait: 2.0,
                    },
                    ..
                }] if *node == slid
            ),
            "{sliding:?}"
        );
        assert_eq!(animations(&canvas.draw(Some(line(300.0)))), []);
        let still = animations(&canvas.draw(Some(line(100.0))));
        assert!(
            matches!(&still[..], [Animation { node, curve: Curve::Spring { .. }, .. }] if *node == slid),
            "{still:?}"
        );
        assert_eq!(animations(&canvas.draw(Some(line(100.0)))), []);
    }

    #[test]
    fn a_fill_recoloured_glides_to_its_colour_and_takes_its_size_at_once() {
        let tint = |width, color| {
            empty()
                .min_size(width, 10.0)
                .background(color)
                .color_transition(Spring::SMOOTH)
                .align(Align::Start, Align::Start)
        };
        let mut canvas = Canvas::new(tint(20.0, [1.0, 0.0, 0.0, 1.0]));
        canvas.draw(None);
        let edits = canvas.draw(Some(tint(30.0, [0.0, 0.0, 1.0, 1.0])));
        assert!(
            matches!(
                &animations(&edits)[..],
                [Animation {
                    channel: Channel::Color,
                    target: [0.0, 0.0, 1.0, 1.0],
                    curve: Curve::Spring { .. },
                    ..
                }]
            ),
            "{edits:?}"
        );
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Node { node: NodeData::Rectangle(rectangle), .. }
                    if rectangle.rect.width == 30.0
            )),
            "{edits:?}"
        );
    }

    #[test]
    fn a_waving_fill_goes_about_its_middle_until_it_stops_and_glides_back() {
        let sines = [Sine {
            frequency: 7.0,
            amplitude: 0.25,
            phase: 1.0,
        }; 3];
        let bar = |height, waving| {
            let bar = empty()
                .min_size(4.0, height)
                .background([1.0; 4])
                .align(Align::Start, Align::Start);
            if waving { bar.waving(6.0, sines) } else { bar }
        };
        let waved = |edits: &[Edit]| {
            matches!(
                &animations(edits)[..],
                [Animation {
                    channel: Channel::Bounds,
                    curve: Curve::Wave {
                        swing: [0.0, -3.0, 0.0, 6.0],
                        ..
                    },
                    ..
                }]
            )
        };
        let mut canvas = Canvas::new(bar(14.0, true));
        let edits = canvas.draw(None);
        assert!(waved(&edits), "{edits:?}");
        assert_eq!(animations(&canvas.draw(Some(bar(14.0, true)))), []);
        // Laid out anew, it waves about where it is now.
        let taller = canvas.draw(Some(bar(18.0, true)));
        assert!(waved(&taller), "{taller:?}");
        let back = animations(&canvas.draw(Some(bar(18.0, false))));
        assert!(
            matches!(
                &back[..],
                [Animation {
                    channel: Channel::Bounds,
                    target: [0.0, 0.0, 4.0, 18.0],
                    curve: Curve::Spring { .. },
                    ..
                }]
            ),
            "{back:?}"
        );
    }

    #[test]
    fn a_view_leaps_from_where_it_rests_until_it_lands_or_comes_down() {
        let icon = |leaps: Option<u32>| {
            let view = empty().min_size(10.0, 10.0).offset(3.0, 4.0);
            match leaps {
                Some(leaps) => view.bounce(19.0, 0.7, leaps),
                None => view,
            }
        };
        let leap = |leaps| Curve::Leap {
            height: [0.0, -19.0, 0.0, 0.0],
            period: 0.7,
            leaps,
        };
        let mut canvas = Canvas::new(icon(Some(0)));
        let edits = animations(&canvas.draw(None));
        let leaping = group_of(&canvas.root);
        assert!(
            matches!(
                &edits[..],
                [Animation {
                    node,
                    channel: Channel::Translation,
                    target: [3.0, 4.0, 0.0, 0.0],
                    curve,
                    ..
                }] if *node == leaping && *curve == leap(0)
            ),
            "{edits:?}"
        );
        assert_eq!(canvas.draw(Some(icon(Some(0)))), []);
        let landing = animations(&canvas.draw(Some(icon(Some(3)))));
        assert!(
            matches!(&landing[..], [Animation { curve, .. }] if *curve == leap(3)),
            "{landing:?}"
        );
        // Landing on its own, it is let finish.
        assert_eq!(canvas.draw(Some(icon(None))), []);
        canvas.draw(Some(icon(Some(0))));
        let down = animations(&canvas.draw(Some(icon(None))));
        assert!(
            matches!(
                &down[..],
                [Animation {
                    target: [3.0, 4.0, 0.0, 0.0],
                    curve: Curve::Spring { .. },
                    ..
                }]
            ),
            "{down:?}"
        );
    }

    #[test]
    fn a_driven_view_goes_from_where_it_rests_to_its_pose_as_its_driver_comes_in() {
        let pose = Pose {
            offset: Point { x: 6.0, y: -2.0 },
            scale: 2.0,
            opacity: 0.5,
        };
        let clock = |width: f32, driven: bool, refusals: u32| {
            let view = empty()
                .min_size(width, 10.0)
                .offset(3.0, 4.0)
                .align(Align::Start, Align::Start)
                .refused(refusals);
            if driven {
                view.driven(Driver::ControlCenter, pose)
            } else {
                view
            }
        };
        let driven = |animations: &[Animation]| -> Vec<(Channel, [f32; 4])> {
            animations
                .iter()
                .filter(|animation| {
                    animation.curve
                        == Curve::Driven {
                            by: Driver::ControlCenter,
                            until: 1.0,
                        }
                })
                .map(|animation| (animation.channel, animation.target))
                .collect()
        };
        let mut canvas = Canvas::new(clock(10.0, true, 0));
        let edits = animations(&canvas.draw(None));
        let posed = group_of(&canvas.root);
        assert!(edits.iter().all(|animation| animation.node == posed));
        // Twice as large about its middle, 5 up and left of where it is laid
        // out, and that far off it.
        assert_eq!(
            driven(&edits),
            [
                (Channel::Translation, [1.0, -7.0, 0.0, 0.0]),
                (Channel::Scale, [2.0, 2.0, 0.0, 0.0]),
                (Channel::Opacity, [0.5, 0.0, 0.0, 0.0]),
            ]
        );
        assert_eq!(canvas.draw(Some(clock(10.0, true, 0))), []);
        let wider = animations(&canvas.draw(Some(clock(20.0, true, 0))));
        assert_eq!(driven(&wider).len(), 3, "{wider:?}");
        assert_eq!(driven(&wider)[0].1, [-4.0, -7.0, 0.0, 0.0]);
        // Shaken, it follows its driver again once the shake is over.
        let shaken = animations(&canvas.draw(Some(clock(20.0, true, 1))));
        assert!(
            matches!(
                &shaken[..],
                [
                    Animation {
                        channel: Channel::Translation,
                        curve: Curve::Shake { .. },
                        ..
                    },
                    Animation {
                        channel: Channel::Translation,
                        curve: Curve::Driven { .. },
                        ..
                    },
                ]
            ),
            "{shaken:?}"
        );
        let rests = animations(&canvas.draw(Some(clock(20.0, false, 1))));
        assert!(
            matches!(
                &rests[..],
                [
                    Animation {
                        target: [3.0, 4.0, 0.0, 0.0],
                        curve: Curve::Spring { .. },
                        ..
                    },
                    Animation {
                        target: [1.0, 1.0, 0.0, 0.0],
                        ..
                    },
                    Animation {
                        target: [1.0, 0.0, 0.0, 0.0],
                        ..
                    },
                ]
            ),
            "{rests:?}"
        );
    }

    #[test]
    fn a_view_refused_again_shakes_about_where_it_is_and_not_as_it_first_shows() {
        let field = |refusals| {
            empty()
                .min_size(10.0, 10.0)
                .offset(3.0, 4.0)
                .refused(refusals)
        };
        let mut canvas = Canvas::new(field(2));
        assert_eq!(animations(&canvas.draw(None)), []);
        let edits = canvas.draw(Some(field(3)));
        let shaken = group_of(&canvas.root);
        assert!(
            matches!(
                &edits[..],
                [Edit::Animate(Animation {
                    node,
                    channel: Channel::Translation,
                    target: [3.0, 4.0, 0.0, 0.0],
                    curve: Curve::Shake { swing: [-12.0, 0.0, 0.0, 0.0] },
                    ..
                })] if *node == shaken
            ),
            "{edits:?}"
        );
        assert_eq!(canvas.draw(Some(field(3))), []);
        // Fading in as it first shows, it does not shake.
        let pages = |shown| {
            stack(shown, [empty().key(1), empty().key(2).refused(1)]).crossfade(Spring::SWIFT)
        };
        let mut canvas = Canvas::new(pages(1).into());
        canvas.draw(None);
        let faded = animations(&canvas.draw(Some(pages(2).into())));
        assert!(
            faded
                .iter()
                .all(|animation| animation.channel == Channel::Opacity),
            "{faded:?}"
        );
    }

    #[test]
    fn a_view_arriving_scaled_shrinks_about_its_middle_to_its_size() {
        let icon = |arrival| empty().min_size(10.0, 10.0).enter_scaled(2.0, arrival);
        let mut canvas = Canvas::new(icon(1));
        let edits = canvas.draw(None);
        let grown = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Group(group),
                ..
            } => Some((group.translation, group.scale)),
            _ => None,
        });
        assert_eq!(
            grown,
            // Twice the canvas's 200 by 100 about its middle.
            Some((
                Point {
                    x: -100.0,
                    y: -50.0
                },
                Point { x: 2.0, y: 2.0 }
            )),
            "{edits:?}"
        );
        let channels: Vec<_> = animations(&edits)
            .into_iter()
            .map(|animation| (animation.channel, animation.target))
            .collect();
        assert_eq!(
            channels,
            [
                (Channel::Translation, [0.0; 4]),
                (Channel::Scale, [1.0, 1.0, 0.0, 0.0])
            ]
        );
        assert_eq!(animations(&canvas.draw(Some(icon(1)))), []);
    }

    #[test]
    fn a_view_arrives_from_a_point_each_time_its_arrival_changes() {
        let tile = |arrival| {
            empty()
                .min_size(10.0, 10.0)
                .offset(3.0, 4.0)
                .animate(Spring::SWIFT)
                .enter_from(40.0, -20.0, arrival)
        };
        let moved_from = |edits: &[Edit], node| {
            edits.iter().find_map(|edit| match edit {
                Edit::Node {
                    id,
                    node: NodeData::Group(group),
                } if *id == node => Some((group.translation.x, group.translation.y)),
                _ => None,
            })
        };
        let gliding = |edits: &[Edit]| {
            animations(edits)
                .iter()
                .filter(|animation| animation.channel == Channel::Translation)
                .map(|animation| animation.target)
                .collect::<Vec<_>>()
        };
        let mut canvas = Canvas::new(tile(1));
        let edits = canvas.draw(None);
        let group = group_of(&canvas.root);
        assert_eq!(moved_from(&edits, group), Some((43.0, -16.0)));
        assert_eq!(gliding(&edits), [[3.0, 4.0, 0.0, 0.0]]);
        assert_eq!(canvas.draw(Some(tile(1))), []);
        let edits = canvas.draw(Some(tile(2)));
        assert_eq!(moved_from(&edits, group), Some((43.0, -16.0)));
        assert_eq!(gliding(&edits), [[3.0, 4.0, 0.0, 0.0]]);
    }

    #[test]
    fn an_animated_view_taken_away_fades_out_before_it_goes() {
        let both = || {
            crate::column![
                empty()
                    .key(1)
                    .min_size(10.0, 10.0)
                    .animate(Spring::SWIFT)
                    .background([1.0; 4]),
                empty().key(2).min_size(10.0, 10.0).background([1.0; 4]),
            ]
        };
        let mut canvas = Canvas::new(both().into());
        canvas.draw(None);
        let (leaving, staying) = (
            group_of(&canvas.root.children[0]),
            group_of(&canvas.root.children[1]),
        );
        let edits = canvas.draw(Some(
            crate::column![empty().key(2).min_size(10.0, 10.0).background([1.0; 4])].into(),
        ));
        let faded = animations(&edits);
        assert!(
            matches!(&faded[..], [Animation { node, channel: Channel::Opacity, target: [0.0, ..], cookie, .. }]
                if *node == leaving && *cookie != 0),
            "{edits:?}"
        );
        assert!(
            !edits.iter().any(|edit| matches!(edit, Edit::Destroy(_))),
            "{edits:?}"
        );
        assert_eq!(canvas.root.sent.children, [leaving, staying]);
        assert_eq!(canvas.draw(None), []);
        canvas.settle(faded[0].cookie);
        let edits = canvas.draw(None);
        assert_eq!(
            edits
                .iter()
                .filter(|edit| matches!(edit, Edit::Destroy(_)))
                .count(),
            2
        );
        assert_eq!(canvas.root.sent.children, [staying]);
    }

    fn folding(key: u32) -> View<()> {
        crate::overlay![empty().min_size(10.0, 10.0).background([1.0; 4])]
            .key(key)
            .clip()
            .collapse_transition()
            .animate(Spring::SWIFT)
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

    #[test]
    fn a_view_that_folds_opens_from_nothing_as_it_comes_into_a_drawn_one() {
        let mut canvas = Canvas::new(crate::column![folding(1)].into());
        canvas.draw(None);
        let edits = canvas.draw(Some(crate::column![folding(2), folding(1)].into()));
        let coming = group_of(&canvas.root.children[0]);
        assert_eq!(
            clip_and_opacity(&edits, coming),
            Some((0.0, 0.0)),
            "{edits:?}"
        );
        let gliding: Vec<_> = animations(&edits)
            .into_iter()
            .filter(|animation| animation.node == coming)
            .map(|animation| (animation.channel, animation.target))
            .collect();
        assert_eq!(
            gliding,
            [
                (Channel::Bounds, [0.0, 0.0, 200.0, 10.0]),
                (Channel::Opacity, [1.0, 0.0, 0.0, 0.0])
            ]
        );
        assert_eq!(canvas.draw(None), []);
    }

    #[test]
    fn a_view_that_folds_is_there_at_once_on_a_surface_drawn_first() {
        let mut canvas = Canvas::new(crate::column![folding(1), folding(2)].into());
        let edits = canvas.draw(None);
        assert_eq!(animations(&edits), [], "{edits:?}");
        let first = group_of(&canvas.root.children[0]);
        assert_eq!(clip_and_opacity(&edits, first), Some((10.0, 1.0)));
    }

    #[test]
    fn a_view_that_folds_folds_up_as_it_fades_out_when_taken_away() {
        let mut canvas = Canvas::new(crate::column![folding(1), folding(2)].into());
        canvas.draw(None);
        let leaving = group_of(&canvas.root.children[0]);
        let edits = canvas.draw(Some(crate::column![folding(2)].into()));
        let going: Vec<_> = animations(&edits)
            .into_iter()
            .filter(|animation| animation.node == leaving)
            .map(|animation| (animation.channel, animation.target))
            .collect();
        assert_eq!(
            going,
            [
                (Channel::Bounds, [0.0, 0.0, 200.0, 0.0]),
                (Channel::Opacity, [0.0; 4])
            ],
            "{edits:?}"
        );
        assert_eq!(canvas.draw(None), []);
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

    #[test]
    fn rows_unfolding_together_open_each_from_the_edge_of_the_one_above() {
        let mut canvas = Canvas::new(crate::column![folding(1), folding(9)].spacing(2.0).into());
        canvas.draw(None);
        let edits = canvas.draw(Some(
            crate::column![folding(1), folding(2), folding(3), folding(9)]
                .spacing(2.0)
                .into(),
        ));
        let second = group_of(&canvas.root.children[1]);
        let third = group_of(&canvas.root.children[2]);
        assert_eq!(sent_and_gliding_to(&edits, second), (Some(12.0), None));
        assert_eq!(
            sent_and_gliding_to(&edits, third),
            (Some(12.0), Some(24.0)),
            "{edits:?}"
        );
    }

    #[test]
    fn rows_folding_away_together_go_each_with_the_edge_of_the_one_above() {
        let mut canvas = Canvas::new(
            crate::column![folding(1), folding(2), folding(3), folding(9)]
                .spacing(2.0)
                .into(),
        );
        canvas.draw(None);
        let second = group_of(&canvas.root.children[1]);
        let third = group_of(&canvas.root.children[2]);
        let edits = canvas.draw(Some(
            crate::column![folding(1), folding(9)].spacing(2.0).into(),
        ));
        let gliding_to = |node| sent_and_gliding_to(&edits, node).1;
        assert_eq!(gliding_to(second), None);
        assert_eq!(gliding_to(third), Some(12.0), "{edits:?}");
    }

    #[test]
    fn a_row_unfolding_where_one_folds_away_opens_below_it() {
        let mut canvas = Canvas::new(crate::column![folding(1), folding(9)].into());
        canvas.draw(None);
        let leaving = group_of(&canvas.root.children[0]);
        let edits = canvas.draw(Some(crate::column![folding(2), folding(9)].into()));
        let coming = group_of(&canvas.root.children[0]);
        assert_eq!(sent_and_gliding_to(&edits, coming), (Some(10.0), Some(0.0)));
        assert_eq!(sent_and_gliding_to(&edits, leaving).1, None, "{edits:?}");
    }

    #[test]
    fn a_gliding_scroll_view_glides_the_cut_of_what_it_scrolls() {
        let list = |keys: &[u32]| {
            crate::view::scroll(
                crate::view::Axis::Down,
                column(keys.iter().map(|&key| folding(key))),
            )
            .max_content_size(f32::INFINITY)
            .animate(Spring::SWIFT)
        };
        let mut canvas = Canvas::new(crate::column![list(&[1, 2, 3])].into());
        canvas.draw(None);
        let content = group_of(&canvas.root.children[0].children[0]);
        let edits = canvas.draw(Some(crate::column![list(&[1, 3])].into()));
        let cut: Vec<_> = animations(&edits)
            .into_iter()
            .filter(|animation| animation.node == content)
            .map(|animation| (animation.channel, animation.target))
            .collect();
        assert_eq!(
            cut,
            [(Channel::Bounds, [0.0, 0.0, 200.0, 20.0])],
            "{edits:?}"
        );
        assert_eq!(clip_and_opacity(&edits, content), None, "{edits:?}");
    }

    #[test]
    fn a_scroll_view_s_thumb_fades_in_while_it_shows_glides_with_its_content_and_widens() {
        let rows = || {
            crate::view::scroll(
                crate::view::Axis::Down,
                column((0..50).map(|row: u32| empty().min_size(0.0, 20.0).key(row))),
            )
            .into()
        };
        let mut canvas = Canvas::new(rows());
        canvas.draw(None);
        let bar = canvas.root.sent.bar.group.as_ref().map(|(id, _)| *id);
        let bar = bar.expect("a bar for content longer than the view");
        let opacity = |canvas: &Canvas| match &canvas.root.sent.bar.group {
            Some((_, NodeData::Group(group))) => group.opacity,
            _ => unreachable!("a group"),
        };
        assert_eq!(opacity(&canvas), 0.0, "hidden at rest");

        let curve = Curve::Spring { response: 0.5 };
        if let Shown::Scroll(scrolled) = &mut canvas.root.shown {
            scrolled.bar.until = Some(std::time::Instant::now());
            scrolled.glide = Some(crate::tree::Glide {
                from: 0.0,
                to: 500.0,
                velocity: Some(1000.0),
                curve,
                since: std::time::Instant::now(),
                cookie: None,
            });
            scrolled.offset = 500.0;
        }
        let edits = canvas.draw(None);
        let moved: Vec<_> = animations(&edits)
            .into_iter()
            .filter(|animation| animation.node == bar)
            .collect();
        let fade = moved
            .iter()
            .find(|animation| animation.channel == Channel::Opacity)
            .expect("fades in");
        assert_eq!(fade.target[0], 1.0);
        // 50 rows of 20 in a view 100 tall: a thumb 32 long goes 38 for 900,
        // 15 in from the ends.
        let glide = moved
            .iter()
            .find(|animation| animation.channel == Channel::Translation)
            .expect("glides with the content");
        assert_eq!(glide.curve, curve);
        let start = 15.0 + 38.0 * 500.0 / 900.0;
        assert!((glide.target[1] - start).abs() < 0.01, "{glide:?}");
        assert_eq!(
            glide.target[0],
            200.0 - crate::tree::BAR_ROOM - crate::tree::BAR_WIDE
        );
        let speed = glide.velocity.expect("as fast as the content, scaled")[1];
        assert!((speed - 1000.0 * 38.0 / 900.0).abs() < 0.01, "{speed}");

        let fill = canvas.root.sent.bar.fill.as_ref().map(|(id, _)| *id);
        let fill = fill.expect("a fill");
        if let Shown::Scroll(scrolled) = &mut canvas.root.shown {
            scrolled.bar.hovered = true;
        }
        let edits = canvas.draw(None);
        let widened = animations(&edits)
            .into_iter()
            .find(|animation| animation.node == fill && animation.channel == Channel::Bounds)
            .expect("widens under the pointer");
        assert_eq!(widened.target[2], crate::tree::BAR_WIDE);
    }

    #[test]
    fn a_scroll_view_s_thumb_is_kept_short_and_clear_of_its_ends() {
        let mut canvas = Canvas::new(
            View::from(crate::view::scroll(
                crate::view::Axis::Across,
                empty().min_size(240.0, 0.0),
            ))
            .bar_ends(20.0, 10.0),
        );
        canvas.draw(None);
        let Some((_, NodeData::Group(group))) = &canvas.root.sent.bar.group else {
            unreachable!("a bar");
        };
        assert_eq!(group.translation.x, crate::tree::BAR_ROOM + 20.0);
        let Some((_, NodeData::Rectangle(fill))) = &canvas.root.sent.bar.fill else {
            unreachable!("a fill");
        };
        // A sixth of the content is hidden, but the thumb stays short.
        assert_eq!(fill.rect.width, 64.0);
    }

    #[test]
    fn what_is_in_a_transition_glides_to_its_new_place_each_time_it_is_another() {
        let laid = |transition: u32, left: f32| -> View<()> {
            crate::overlay![empty().key(1).background([1.0, 0.0, 0.0, 1.0]).margin(
                crate::view::Insets {
                    left,
                    ..crate::view::Insets::default()
                }
            )]
            .transition(Spring::QUICK, transition)
        };
        let mut canvas = Canvas::new(laid(0, 0.0));
        canvas.draw(None);
        let moved = group_of(&canvas.root.children[0]);
        let edits = canvas.draw(Some(laid(1, 50.0)));
        let glided: Vec<_> = animations(&edits)
            .into_iter()
            .filter(|animation| animation.node == moved)
            .map(|animation| (animation.channel, animation.target[0], animation.curve))
            .collect();
        assert_eq!(
            glided,
            [(Channel::Translation, 50.0, super::curve(Spring::QUICK))],
            "{edits:?}"
        );
        let edits = canvas.draw(Some(laid(1, 80.0)));
        let glided: Vec<_> = animations(&edits)
            .into_iter()
            .filter(|animation| animation.node == moved)
            .map(|animation| (animation.channel, animation.target[0]))
            .collect();
        assert_eq!(
            glided,
            [(Channel::Translation, 80.0)],
            "jumped while the transition still glides"
        );
        if let Some((_, began)) = &mut canvas.root.sent.transition {
            *began = began.and_then(|began| began.checked_sub(std::time::Duration::from_secs(1)));
        }
        let edits = canvas.draw(Some(laid(1, 100.0)));
        assert_eq!(
            animations(&edits),
            [],
            "glided in a transition that had settled"
        );
    }

    #[test]
    fn a_crossfading_stack_fades_out_a_view_taken_off_it_as_another_fades_in() {
        let shown = |key: u32| stack(key, [empty().key(key)]).crossfade(Spring::SWIFT);
        let mut canvas = Canvas::new(shown(1).into());
        canvas.draw(None);
        let first = group_of(&canvas.root.children[0]);
        let edits = canvas.draw(Some(shown(2).into()));
        let second = group_of(&canvas.root.children[0]);
        let faded = animations(&edits);
        let out = faded
            .iter()
            .find(|fade| fade.node == first)
            .expect("the first fading out");
        assert!(
            faded
                .iter()
                .any(|fade| fade.node == second && fade.target[0] == 1.0),
            "{faded:?}"
        );
        assert_eq!(out.target[0], 0.0);
        assert_eq!(canvas.root.sent.children, [first, second]);
        canvas.settle(out.cookie);
        canvas.draw(None);
        assert_eq!(canvas.root.sent.children, [second]);
    }

    #[test]
    fn a_crossfading_stack_fades_one_view_in_as_the_other_fades_out() {
        let pages = |shown| {
            stack(
                shown,
                [
                    empty().key(1).background([1.0, 0.0, 0.0, 1.0]),
                    empty().key(2).background([0.0, 0.0, 1.0, 1.0]).opacity(0.5),
                ],
            )
            .crossfade(Spring::SWIFT)
        };
        let mut canvas = Canvas::new(pages(1).into());
        assert_eq!(animations(&canvas.draw(None)), []);
        let edits = canvas.draw(Some(pages(2).into()));
        let (first, second) = (
            group_of(&canvas.root.children[0]),
            group_of(&canvas.root.children[1]),
        );
        let created = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                id,
                node: NodeData::Group(group),
            } if *id == second => Some(group.opacity),
            _ => None,
        });
        assert_eq!(created, Some(0.0));
        let faded = animations(&edits);
        let out = faded
            .iter()
            .find(|fade| fade.node == first)
            .expect("the first fading out");
        let into = faded
            .iter()
            .find(|fade| fade.node == second)
            .expect("the second fading in");
        assert_eq!((out.target[0], into.target[0], into.cookie), (0.0, 0.5, 0));
        assert_eq!(canvas.root.sent.children, [first, second]);
        canvas.settle(out.cookie);
        let edits = canvas.draw(None);
        assert!(
            !edits.iter().any(|edit| matches!(edit, Edit::Destroy(_))),
            "{edits:?}"
        );
        assert_eq!(canvas.root.sent.children, [second]);
        let edits = canvas.draw(Some(pages(1).into()));
        let back = animations(&edits);
        assert!(
            back.iter()
                .any(|fade| fade.node == first && fade.target[0] == 1.0),
            "{edits:?}"
        );
    }

    #[test]
    fn a_new_fill_sends_only_the_rectangle() {
        let mut canvas = Canvas::new(painted());
        canvas.draw(None);
        let edits = canvas.draw(Some(
            crate::column![
                label("Kept").key(1).background([0.0, 1.0, 0.0, 1.0]),
                empty().key(2).background([0.0, 0.0, 1.0, 1.0]),
            ]
            .into(),
        ));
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
        let edits = canvas.draw(Some(
            crate::column![empty().key(2).background([0.0, 0.0, 1.0, 1.0])].into(),
        ));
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

    #[test]
    fn views_past_the_nodes_a_canvas_takes_are_left_out() {
        let rows = (0..70).map(|_| overlay((0..1000).map(|_| empty())));
        let mut canvas = Canvas::new(column(rows).into());
        let mut tree = Tree::<()>::default();
        for edit in canvas.draw(None) {
            tree.apply(edit, &mut Vec::new()).unwrap();
        }
    }

    #[test]
    fn nodes_made_again_in_place_of_others_stay_in_their_group() {
        // A field's caret giving way to a selection lets go of its text and
        // caret and draws a strip and the text in their places.
        let mut canvas = Canvas::new(entry("ab").into());
        canvas.root.touched.typing = true;
        let mut tree = Tree::<()>::default();
        let mut apply = |edits: Vec<Edit>| {
            for edit in edits {
                tree.apply(edit, &mut Vec::new()).unwrap();
            }
        };
        apply(canvas.draw(None));
        let Shown::Entry(field) = &mut canvas.root.shown else {
            unreachable!("an entry shows a field");
        };
        field.point(0.0, 0.0, true, &mut canvas.typesetter);
        apply(canvas.draw(None));
        let group = canvas.root.sent.group.as_ref().unwrap().0;
        assert_eq!(
            tree.get(group).unwrap().children(),
            canvas.root.sent.children
        );
    }

    #[test]
    fn a_clipped_view_keeps_what_it_holds_as_its_shadow_comes_and_goes() {
        // Cut and casting a shadow, it holds what it cuts in a group of its
        // own; without the shadow, in its own group.
        let card = |shadowed: bool| -> View<()> {
            let card = crate::overlay![label("Held").key("held")]
                .radius(15.0)
                .clip();
            if shadowed {
                card.dialog()
            } else {
                card.background([1.0; 4])
            }
        };
        let mut canvas = Canvas::new(card(true));
        let mut tree = Tree::<()>::default();
        for shadowed in [true, false, true, false] {
            for edit in canvas.draw(Some(card(shadowed))) {
                tree.apply(edit, &mut Vec::new()).unwrap();
            }
        }
    }

    #[test]
    fn a_view_taking_another_shape_on_a_narrow_surface_stays_whole_on_the_canvas() {
        let sheet = || -> View<()> {
            let answers = crate::view::responsive(300.0, label("Narrow"), label("Wide"));
            crate::overlay![crate::column![
                label("Asked").key("asked"),
                answers.key("answers")
            ]]
            .radius(15.0)
            .clip()
            .background([1.0, 1.0, 1.0, 1.0])
            .below_width(300.0, empty().radius(20.0).clip().dialog())
        };
        let mut canvas = Canvas::new(sheet());
        let mut tree = Tree::<()>::default();
        let mut apply = |edits: Vec<Edit>| {
            for edit in edits {
                tree.apply(edit, &mut Vec::new()).unwrap();
            }
        };
        for width in [200.0, 400.0, 200.0, 400.0] {
            canvas.width = width;
            apply(canvas.draw(Some(sheet())));
            apply(canvas.draw(None));
        }
    }
}
