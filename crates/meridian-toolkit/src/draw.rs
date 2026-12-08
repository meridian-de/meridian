//! Views laid out, sent as canvas nodes: a group each, a rectangle under
//! it when it is painted, a text node a run of its label, sending only
//! what changed since last drawn.

mod animate;
mod content;
mod scroll;

use std::{
    num::NonZeroU32,
    path::Path,
    time::{Duration, Instant},
};

use meridian_canvas::{
    Animation, Border, Channel, Clip, Color, Curve, Edit, Filter, FontId, Glass, Group, ImageId,
    NodeData, NodeId, Point, Rect, Rectangle, Shadow, limits,
};
use meridian_motion::Spring;
use meridian_text::{FontData, Spot, Typesetter};

use crate::{
    tree::{self, BAR_ROOM, BAR_SLIM, BAR_WIDE, Node, Place, Shown, Touched},
    view::{Axis, Look, Paint, Slide},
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

pub(super) fn dims_text_only<M>(node: &Node<M>) -> bool {
    let look = &node.look;
    matches!(node.shown, Shown::Label(_))
        && node.children.is_empty()
        && !node.handlers.insensitive()
        && look.opacity > 0.0
        && look.opacity < 1.0
        && look.fill.is_none()
        && look.hovered.is_none()
        && look.pressed.is_none()
        && look.drop_fill.is_none()
        && look.focused.is_none()
        && look.border.is_none()
        && look.drop_border.is_none()
        && look.glass.is_none()
        && look.box_shadow.is_none()
        && look.drop_shadows.is_empty()
        && look.spring.is_none()
        && !look.pulse
}

fn group_of<M>(node: &Node<M>, whole: Rect, keep_pivot: bool, hover_revealed: bool) -> NodeData {
    let look = &node.look;
    let sunk = if look.sinks && node.touched.pressed {
        SUNK
    } else {
        1.0
    };
    let held = look.held_scale.filter(|_| node.touched.held).unwrap_or(1.0);
    let (translation, scale) = posed(look, node.place, sunk * held);
    let hidden_until_hover = look.reveal_on_hover && !hover_revealed;
    let base_opacity = if hidden_until_hover {
        0.0
    } else if node.handlers.insensitive() {
        look.opacity * INSENSITIVE
    } else if dims_text_only(node) {
        1.0
    } else {
        look.opacity
    };
    let opacity = if look.pulse && look.pulse_phase.is_some() {
        base_opacity * (1.0 - PULSE_DIMS / 2.0)
    } else {
        base_opacity
    };
    let turn = effective_turn(node);
    NodeData::Group(Group {
        translation,
        scale,
        turn,
        // Its middle, only while turned or rotating back to zero: a group sent
        // again each time its size changes would stop what glides in it.
        pivot: if !keep_pivot && turn == 0.0 {
            Point::default()
        } else {
            Point {
                x: node.place.width / 2.0,
                y: node.place.height / 2.0,
            }
        },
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
            radii: look.drawn_radii(whole.width, whole.height),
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

fn effective_turn<M>(node: &Node<M>) -> f32 {
    match (node.owned_open, node.look.owned_turn) {
        (Some(open), Some((_, degrees))) => {
            if open {
                degrees
            } else {
                0.0
            }
        }
        _ => node.look.turn,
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

pub(super) fn unfolds<M>(node: &Node<M>) -> bool {
    node.look.folds && node.look.spring.is_some() && node.sent.group.is_none()
}

const STACK_SLIDE: f32 = 24.0;

fn stack_slide_offset(axis: Axis, dir: f32) -> Point {
    match axis {
        Axis::Across => Point {
            x: dir * STACK_SLIDE,
            y: 0.0,
        },
        Axis::Down => Point {
            x: 0.0,
            y: dir * STACK_SLIDE,
        },
    }
}

struct StackTransitions {
    enter: Option<(Spring, Point)>,
    leave: Option<(Spring, Point)>,
}

fn stack_transitions<M>(node: &mut Node<M>) -> StackTransitions {
    let Shown::Stack {
        crossfade,
        slide: slide_cfg,
        ..
    } = node.shown
    else {
        return StackTransitions {
            enter: None,
            leave: None,
        };
    };
    if let Some((spring, axis)) = slide_cfg {
        let active_idx = node
            .children
            .iter()
            .position(|child| node.shown.shows(child));
        if let Some(next) = active_idx {
            if let Some(prev) = node.sent.stack_shown
                && prev != next
            {
                node.sent.stack_slide_dir = if next > prev { 1.0 } else { -1.0 };
            } else if node.sent.stack_slide_dir == 0.0 {
                node.sent.stack_slide_dir = 1.0;
            }
            node.sent.stack_shown = Some(next);
        }
        let dir = if node.sent.stack_slide_dir == 0.0 {
            1.0
        } else {
            node.sent.stack_slide_dir
        };
        return StackTransitions {
            enter: Some((spring, stack_slide_offset(axis, dir))),
            leave: Some((spring, stack_slide_offset(axis, -dir))),
        };
    }
    let fade = crossfade.map(|spring| (spring, Point::default()));
    StackTransitions {
        enter: fade,
        leave: fade,
    }
}

fn entering_fade<M>(
    child: &Node<M>,
    drawn: bool,
    attached: bool,
    is_stack: bool,
    stack_in: Option<(Spring, Point)>,
    parent_fade: Option<ParentFade>,
    folds: &Folds,
) -> Option<Fade> {
    let stack_unfolding =
        (drawn && is_stack && child.look.folds && (!attached || child.leaving.is_some()))
            .then_some(child.look.spring)
            .flatten()
            .map(|spring| Fade::Unfold(spring, Point::default()));
    let stack_entering = stack_in
        .filter(|_| drawn && (!attached || child.leaving.is_some()))
        .map(|(spring, offset)| Fade::In(spring, None, offset));
    let unfolding = (drawn && unfolds(child))
        .then_some(child.look.spring)
        .flatten()
        .map(|spring| Fade::Unfold(spring, folds.unfolding_from(child.place.y)));
    let fading = ((drawn || parent_fade == Some(ParentFade::ChildrenIn))
        && child.sent.group.is_none())
    .then_some(child.look.fade)
    .flatten()
    .map(|fade| {
        if fade.children_only {
            Fade::ChildrenIn
        } else {
            Fade::In(fade.spring, fade.scale, fade.offset)
        }
    });
    let nested_pose = match parent_fade {
        Some(ParentFade::PoseIn) => Some(true),
        Some(ParentFade::PoseOut) => Some(false),
        _ => None,
    }
    .and_then(|entering| {
        let fade = child.look.fade.filter(|fade| {
            !fade.children_only && (fade.scale.is_some() || fade.offset != Point::default())
        })?;
        if entering {
            child
                .sent
                .group
                .is_none()
                .then_some(Fade::PoseIn(fade.spring, fade.scale, fade.offset))
        } else {
            Some(Fade::PoseOut(fade.spring, fade.scale, fade.offset))
        }
    });
    stack_unfolding
        .or(stack_entering)
        .or(unfolding)
        .or(fading)
        .or(nested_pose)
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
    let (offset, scale) = (look.offset, look.scale * zoom);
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

/// How a view's group comes or goes: from or to transparent, and, zoomed,
/// so many times its size.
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DrawnFrom {
    place: Place,
    touched: Touched,
    foreground: Color,
    link: Color,
    recolor: Option<Spring>,
    held: bool,
    hover_revealed: bool,
    cut_spring: Option<Spring>,
    stuck: Option<meridian_canvas::Sticky>,
    slide: Option<Slide>,
    windowed: bool,
    owned_open: Option<bool>,
}

impl DrawnFrom {
    fn of<M>(
        node: &Node<M>,
        foreground: Color,
        link: Color,
        recolor: Option<Spring>,
        held: bool,
        hover_revealed: bool,
    ) -> Self {
        let mut place = node.place;
        if width_free_label(node) {
            place.width = f32::INFINITY;
        }
        Self {
            place,
            touched: touched(node),
            foreground,
            link,
            recolor,
            held,
            hover_revealed,
            cut_spring: node.cut_spring,
            stuck: node.stuck,
            slide: node.slide,
            windowed: node.window.is_some(),
            owned_open: node.owned_open,
        }
    }
}

fn width_free_label<M>(node: &Node<M>) -> bool {
    let Shown::Label(text) = &node.shown else {
        return false;
    };
    let look = &node.look;
    let t = touched(node);
    node.layout.align[0] == crate::view::Align::Start
        && !text.label.selectable
        && text.fitted.is_none()
        && !look.clip
        && look.fill.is_none()
        && look.hovered.is_none()
        && look.pressed.is_none()
        && look.drop_fill.is_none()
        && look.focused.is_none()
        && look.border.is_none()
        && look.drop_border.is_none()
        && look.glass.is_none()
        && look.box_shadow.is_none()
        && look.turn == 0.0
        && !node.sent.turned
        && look.owned_turn.is_none()
        && look.scale.to_bits() == 1.0_f32.to_bits()
        && !look.sinks
        && look.held_scale.is_none()
        && look.wave.is_none()
        && look.arrival.is_none()
        && !t.focused
        && node.window.is_none()
        && node.sent.ring_group.is_none()
}

fn touched<M>(node: &Node<M>) -> Touched {
    Touched {
        pressed: node.touched.pressed
            || node
                .popover
                .as_ref()
                .is_some_and(|popover| popover.options.owned),
        hovered: node.touched.hovered || node.touched.taking,
        ..node.touched
    }
}

fn steady<M>(node: &Node<M>) -> bool {
    match &node.shown {
        Shown::Picture(crate::view::Pictured::Held { .. }) => true,
        Shown::Label(text) if text.label.selectable => false,
        Shown::Entry(_)
        | Shown::Scroll(_)
        | Shown::LazyGrid(_)
        | Shown::LazyList(_)
        | Shown::Picture(_) => false,
        _ => true,
    }
}

fn transition_settled<M>(node: &Node<M>) -> bool {
    let explicit = match (node.look.transition, node.sent.transition) {
        (None, None) => true,
        (Some((_, key)), Some((was, None))) => was == key,
        _ => false,
    };
    explicit && node.sent.fold_transition.is_none()
}

/// How much of the accent a band drawn over a lazy grid is filled with,
/// light enough for the cells under it to show.
const BAND_FILL: f32 = 0.2;

const CARET: f32 = 1.0;
/// How long a caret shows, and is hidden, as it blinks, and how long it
/// takes to fade between; and how long after it last moved, or its text
/// changed, it stops blinking, drawn solid, as the defaults of the
/// `cursor-blink-time` and `cursor-blink-timeout` settings have it.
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

fn update_settled_cookies(
    sent: &mut crate::tree::Sent,
    wants_settled: bool,
    cookies: Vec<(Channel, u32)>,
) {
    if !wants_settled {
        sent.settled_cookies.clear();
        sent.settled_armed = false;
        sent.settled_now = false;
        return;
    }
    for (channel, cookie) in cookies {
        if let Some(existing) = sent
            .settled_cookies
            .iter_mut()
            .find(|(ch, _)| *ch == channel)
        {
            existing.1 = cookie;
        } else {
            sent.settled_cookies.push((channel, cookie));
        }
    }
    if !sent.settled_cookies.is_empty() {
        sent.settled_armed = true;
        sent.settled_now = false;
    } else if !sent.settled_armed {
        sent.settled_armed = true;
        sent.settled_now = true;
    }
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

    /// Draws `root` as [`Self::node`] does. Debug builds then draw it all
    /// again in full, which must send nothing: a node taken as drawn
    /// already when something it is drawn from changed fails there.
    /// Drops active fade-out and crossfade children so a scheme switch does
    /// not leave old-scheme text fading behind the new scheme.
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
        let from = node.sent.drawn_from.filter(|_| {
            !self.afresh && self.allows_leaving() && fade.is_none() && self.parent_fade.is_none()
        })?;
        let (group, _) = node.sent.group.as_ref()?;
        if node.sent.subtree_clean
            && self.transition.is_none()
            && from
                == DrawnFrom::of(
                    node,
                    self.foreground,
                    self.link,
                    self.recolor,
                    self.held,
                    self.hover_revealed,
                )
            && transition_settled(node)
        {
            return Some(*group);
        }
        let listed_as_shown = (node.children.iter())
            .all(|child| node.shown.shows(child) == child.sent.listed && child.leaving.is_none());
        let settled =
            from == DrawnFrom::of(
                node,
                self.foreground,
                self.link,
                self.recolor,
                self.held,
                self.hover_revealed,
            ) && transition_settled(node)
                && self.transition.is_none()
                && animate::starting_fold_spring(node, true).is_none()
                && node.glide.is_none()
                && node.dropped.is_empty()
                && node.departing.is_empty()
                && listed_as_shown;
        if !settled {
            return None;
        }
        let group = *group;
        let saved = self.push_inherited(node, touched(node));
        let mut children_clean = true;
        for child in node.children.iter_mut().filter(|child| child.sent.listed) {
            self.node(child, None);
            children_clean &= child.sent.subtree_clean;
        }
        self.pop_inherited(saved);
        node.sent.subtree_clean = steady(node) && children_clean;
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
        let inherited_link = self.link;
        let inherited_recolor = self.recolor;
        let inherited_held = self.held;
        let inherited_hover_revealed = self.hover_revealed;
        let drawn = self.in_full(node, fade);
        let steady_own = fade.is_none()
            && self.parent_fade.is_none()
            && steady(node)
            && node.departing.is_empty();
        node.sent.drawn_from = steady_own.then(|| {
            DrawnFrom::of(
                node,
                inherited,
                inherited_link,
                inherited_recolor,
                inherited_held,
                inherited_hover_revealed,
            )
        });
        node.sent.subtree_clean = steady_own
            && self.transition.is_none()
            && transition_settled(node)
            && node.glide.is_none()
            && node.dropped.is_empty()
            && node.children.iter().all(|child| {
                child.leaving.is_none() && (!child.sent.listed || child.sent.subtree_clean)
            });
        drawn
    }

    fn band<M>(&self, node: &Node<M>) -> Option<NodeData> {
        let Shown::LazyGrid(lazy) = &node.shown else {
            return None;
        };
        let rect = lazy.band?;
        let [red, green, blue, _] = self.focus_ring.0;
        Some(NodeData::Rectangle(Rectangle {
            rect,
            radii: [0.0; 4],
            color: [red, green, blue, BAND_FILL],
            bottom: None,
            border: Some(Border {
                width: 1.0,
                color: self.focus_ring.0,
            }),
        }))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "sends group pose, transitions, children, and focus ring together"
    )]
    fn in_full<M>(&mut self, node: &mut Node<M>, fade: Option<Fade>) -> (NodeId, bool) {
        for dropped in std::mem::take(&mut node.dropped) {
            self.forget(dropped);
        }
        let inherited_parent_fade = self.parent_fade;
        let touch = touched(node);
        let saved = self.push_inherited(node, touch);
        let drawn = node.sent.group.is_some();
        let inherited_transition = self.enter_transition(node, drawn);
        let (look, place) = (&node.look, node.place);
        let spring = look
            .spring
            .filter(|_| !(look.held_instant && self.held))
            .or(self.transition);
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        };
        let turn = effective_turn(node);
        let keep_pivot = turn != 0.0 || node.sent.turned;
        let hover_shown = !look.reveal_on_hover
            || saved.hover_revealed
            || touch.hovered
            || touch.pressed
            || touch.focused;
        let mut group = group_of(node, whole, keep_pivot, hover_shown);
        if turn != 0.0 {
            node.sent.turned = true;
        }
        let zoomed = match fade {
            Some(
                Fade::In(_, zoom, offset)
                | Fade::Out(_, _, zoom, offset)
                | Fade::PoseIn(_, zoom, offset)
                | Fade::PoseOut(_, zoom, offset),
            ) => (zoom.is_some() || offset != Point::default()).then(|| {
                let (mut translation, scale) = posed(look, place, zoom.unwrap_or(1.0));
                translation.x += offset.x;
                translation.y += offset.y;
                (translation, scale)
            }),
            Some(Fade::Gone(zoom)) => zoom.map(|zoom| posed(look, place, zoom)),
            Some(Fade::Unfold(..) | Fade::Fold(..) | Fade::ChildrenIn | Fade::ChildrenOut(_))
            | None => None,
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
            && look.refusals != 0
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
        let translation = group.channel(Channel::Translation).unwrap_or_default();
        let opacity = group.channel(Channel::Opacity).unwrap_or_default();
        let moved = node
            .sent
            .group
            .as_ref()
            .and_then(|(_, sent)| sent.channel(Channel::Translation))
            != Some(translation);
        // Only sinking and held-scale changes glide, not moving elsewhere.
        let sunk = look.sinks && node.touched.pressed;
        let held = look.held_scale.is_some() && node.touched.held;
        let insensitive = node.handlers.insensitive();
        let sinking =
            spring.is_none() && drawn && (node.sent.sunk != sunk || node.sent.held != held);
        let toggling_enabled = spring.is_none() && drawn && node.sent.insensitive != insensitive;
        let toggling_hover_reveal =
            spring.is_none() && drawn && node.sent.hover_revealed != hover_shown;
        let ending_phased_pulse = spring.is_none()
            && drawn
            && node.sent.pulse.is_some_and(|(_, phase)| phase.is_some())
            && !look.pulse;
        node.sent.sunk = sunk;
        node.sent.held = held;
        node.sent.insensitive = insensitive;
        node.sent.hover_revealed = hover_shown;
        let opacity_glide = ending_phased_pulse || toggling_enabled || toggling_hover_reveal;
        let group = if sinking && opacity_glide {
            self.send_gliding(
                &mut node.sent.group,
                group,
                Some(Spring::QUICK),
                &[Channel::Translation, Channel::Scale, Channel::Opacity],
            )
        } else if sinking {
            self.send_gliding(
                &mut node.sent.group,
                group,
                Some(Spring::QUICK),
                &SUNK_CHANNELS,
            )
        } else if opacity_glide {
            self.send_gliding(
                &mut node.sent.group,
                group,
                Some(Spring::QUICK),
                &[Channel::Opacity],
            )
        } else if let (None, Some(cut)) = (spring, node.cut_spring) {
            self.send_gliding(&mut node.sent.group, group, Some(cut), &[Channel::Bounds])
        } else {
            let velocity = node.look.offset_velocity;
            let wants_settled = node.handlers.get().is_some_and(|h| h.settled.is_some());
            let (id, cookies) = self.send_gliding_with(
                &mut node.sent.group,
                group,
                spring,
                &CHANNELS,
                velocity,
                wants_settled,
            );
            update_settled_cookies(&mut node.sent, wants_settled, cookies);
            id
        };
        self.go_on(node, translation, moved);
        self.pulse(node, opacity);
        node.sent.leap = node.look.leap;
        node.sent.slide = node.slide;
        let mut children = Vec::new();
        let cut = self.own_cut(node, drawn, &mut children);
        if matches!(node.shown, Shown::Picture(_)) {
            let loaded = !node.sent.content.is_empty();
            if drawn
                && loaded
                && !node.sent.picture_loaded
                && let Some(fade_spring) = node.look.fade_on_load
                && let Some((_, mut current)) = node.sent.group.clone()
            {
                let target_opacity = current.channel(Channel::Opacity).unwrap_or(opacity);
                current.set_channel(Channel::Opacity, [0.0; 4]);
                self.send(&mut node.sent.group, current);
                self.animate(
                    &mut node.sent.group,
                    Channel::Opacity,
                    target_opacity,
                    curve(fade_spring),
                    0,
                );
            }
            node.sent.picture_loaded = loaded;
        }
        self.parent_fade = match fade {
            Some(Fade::In(..)) => Some(ParentFade::PoseIn),
            Some(Fade::Out(..)) => Some(ParentFade::PoseOut),
            Some(Fade::ChildrenIn) => Some(ParentFade::ChildrenIn),
            Some(Fade::PoseIn(..) | Fade::PoseOut(..) | Fade::ChildrenOut(_)) => None,
            _ => inherited_parent_fade,
        };
        let mut children_out = match fade {
            Some(Fade::ChildrenOut(cookie)) => Some(Some(cookie)),
            _ => None,
        };
        self.inside(
            node,
            drawn,
            self.parent_fade,
            children_out.as_mut(),
            cut,
            &mut children,
        );
        let faded = faded || children_out == Some(None);
        self.focus_ring(node, whole, drawn, &mut children);
        self.attention(node, whole, drawn, &mut children);
        let band = self.band(node);
        self.send_some(&mut node.sent.band, band, None, &mut children);
        if node.sent.children != children {
            self.edits.push(Edit::Children {
                group,
                children: children.clone(),
            });
            node.sent.children = children;
        }
        self.pop_inherited(saved);
        self.parent_fade = inherited_parent_fade;
        self.transition = inherited_transition;
        (group, faded)
    }

    fn focus_ring<M>(
        &mut self,
        node: &mut Node<M>,
        whole: Rect,
        drawn: bool,
        children: &mut Vec<NodeId>,
    ) {
        if node.touched.focused && !node.look.ringless {
            let ring = self.focus_ring_node(node, whole);
            let was_ring = node.sent.ring.as_ref().map(|(id, _)| *id);
            let ring_id = self.send(&mut node.sent.ring, ring);
            let new_group = node.sent.ring_group.is_none();
            if new_group && drawn {
                self.send(
                    &mut node.sent.ring_group,
                    NodeData::Group(Group {
                        opacity: 0.0,
                        ..Group::default()
                    }),
                );
            }
            let group_id = self.send_gliding(
                &mut node.sent.ring_group,
                NodeData::Group(Group::default()),
                drawn.then_some(Spring::QUICK),
                &[Channel::Opacity],
            );
            if new_group || was_ring != Some(ring_id) {
                self.edits.push(Edit::Children {
                    group: group_id,
                    children: vec![ring_id],
                });
            }
            children.push(group_id);
        } else if node.sent.ring_group.is_some() {
            let hidden = NodeData::Group(Group {
                opacity: 0.0,
                ..Group::default()
            });
            let group_id = self.send_gliding(
                &mut node.sent.ring_group,
                hidden,
                Some(Spring::QUICK),
                &[Channel::Opacity],
            );
            children.push(group_id);
        }
    }

    fn focus_ring_node<M>(&self, node: &Node<M>, whole: Rect) -> NodeData {
        let (color, width) = self.focus_ring;
        let outset = if !node.look.clip && node.look.fill.is_some() {
            2.0
        } else {
            0.0
        };
        let radii = node
            .look
            .drawn_radii(whole.width, whole.height)
            .map(|r| if r > 0.0 { r + outset } else { 0.0 });
        NodeData::Rectangle(Rectangle {
            rect: Rect {
                x: whole.x - outset,
                y: whole.y - outset,
                width: whole.width + 2.0 * outset,
                height: whole.height + 2.0 * outset,
            },
            radii,
            color: [0.0; 4],
            bottom: None,
            border: Some(Border { width, color }),
        })
    }

    fn inside<M>(
        &mut self,
        node: &mut Node<M>,
        drawn: bool,
        parent_fade: Option<ParentFade>,
        children_out: Option<&mut Option<u32>>,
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
            self.children(node, drawn, parent_fade, children_out, &folds, &mut cut);
            let is_scroll = matches!(node.shown, Shown::Scroll(_));
            let content_count = usize::from(node.children.first().is_some_and(|c| c.sent.listed));
            let mut pinned_ids = if is_scroll && cut.len() > own + content_count {
                cut.split_off(own + content_count)
            } else {
                Vec::new()
            };
            self.departing(
                node,
                own,
                &folds,
                &mut cut,
                is_scroll.then_some(&mut pinned_ids),
            );
            children.push(self.cut(node, cut));
            children.extend(pinned_ids);
            self.bar(node, glided, children);
        } else {
            // A cut group it no longer has lets go of what it held.
            if let Some((id, _)) = node.sent.cut.take() {
                node.sent.cut_children.clear();
                self.destroy(id);
            }
            let own = children.len();
            self.children(node, drawn, parent_fade, children_out, &folds, children);
            self.departing(node, own, &folds, children, None);
        }
    }

    fn own_cut<M>(
        &mut self,
        node: &mut Node<M>,
        drawn: bool,
        ids: &mut Vec<NodeId>,
    ) -> Vec<NodeId> {
        let content = self.own(node, drawn, ids);
        if casts_out(node) {
            ids.split_off(content)
        } else {
            Vec::new()
        }
    }

    fn own<M>(&mut self, node: &mut Node<M>, drawn: bool, ids: &mut Vec<NodeId>) -> usize {
        let (look, place) = (&node.look, node.place);
        let spring = look
            .spring
            .filter(|_| !(look.held_instant && self.held))
            .or(self.transition);
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            width: place.width,
            height: place.height,
        };
        let shadow = look.box_shadow.map(|shadow| {
            NodeData::Shadow(Shadow {
                rect: whole,
                radii: look.drawn_radii(whole.width, whole.height),
                offset: shadow.offset,
                blur: shadow.blur,
                spread: shadow.spread,
                color: shadow.color,
                inset: shadow.inset,
            })
        });
        let touched = touched(node);
        let shown = !look.touched_only || touched.hovered || touched.pressed || touched.focused;
        let glass = look.glass.filter(|_| shown).map(|glass| {
            NodeData::Glass(Glass {
                rect: whole,
                radii: look.drawn_radii(whole.width, whole.height),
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
        let was = node
            .sent
            .background
            .as_ref()
            .and_then(|(_, sent)| sent.channel(Channel::Bounds));
        self.send_background(node, whole, background, spring, drawn, ids);
        self.update_wave(node, was);
        if inset {
            self.send_some(&mut node.sent.shadow, shadow, spring, ids);
        }
        let before = ids.len();
        self.send_content(node, spring, ids);
        self.blink(node, ids);
        before
    }

    fn send_background<M>(
        &mut self,
        node: &mut Node<M>,
        whole: Rect,
        background: Option<NodeData>,
        spring: Option<Spring>,
        drawn: bool,
        ids: &mut Vec<NodeId>,
    ) {
        let Some(recolor) = node.look.recolor else {
            node.sent.background_leaving = None;
            self.send_some(&mut node.sent.background, background, spring, ids);
            return;
        };
        let Some(background) = background else {
            self.fade_out_background(node, whole, recolor, ids);
            return;
        };
        node.sent.background_leaving = None;
        let slot = &mut node.sent.background;
        self.prime_background_fade(slot, &background, drawn);
        if let Some(move_spring) = spring {
            if move_spring == recolor {
                ids.push(self.send_moving(slot, background, Some(move_spring)));
                return;
            }
            if let Some((id, sent)) = slot.as_mut()
                && std::mem::discriminant(sent) == std::mem::discriminant(&background)
                && let (Some(was), Some(is)) = (
                    sent.channel(Channel::Color),
                    background.channel(Channel::Color),
                )
                && was.map(f32::to_bits) != is.map(f32::to_bits)
            {
                self.edits.push(Edit::Animate(Animation {
                    node: *id,
                    channel: Channel::Color,
                    target: is,
                    velocity: None,
                    curve: curve(recolor),
                    cookie: 0,
                }));
                sent.set_channel(Channel::Color, is);
            }
            ids.push(self.send_moving(slot, background, Some(move_spring)));
        } else {
            ids.push(self.send_gliding(slot, background, Some(recolor), &[Channel::Color]));
        }
    }

    fn prime_background_fade(&mut self, slot: &mut Slot, background: &NodeData, drawn: bool) {
        let NodeData::Rectangle(rect) = background else {
            return;
        };
        if rect.color[3] <= 0.0 || rect.bottom.is_some() {
            return;
        }
        if drawn && slot.is_none() {
            let mut clear = *rect;
            clear.color[3] = 0.0;
            self.send(slot, NodeData::Rectangle(clear));
        } else if let Some((_, NodeData::Rectangle(prev))) = slot
            && prev.color[3] == 0.0
            && prev.color[..3]
                .iter()
                .zip(&rect.color[..3])
                .any(|(a, b)| a.to_bits() != b.to_bits())
        {
            let mut matched = *prev;
            matched.color = [rect.color[0], rect.color[1], rect.color[2], 0.0];
            self.send(slot, NodeData::Rectangle(matched));
        }
    }

    fn fade_out_background<M>(
        &mut self,
        node: &mut Node<M>,
        whole: Rect,
        recolor: Spring,
        ids: &mut Vec<NodeId>,
    ) {
        let radii = node.look.drawn_radii(whole.width, whole.height);
        let slot = &mut node.sent.background;
        let leaving = node.sent.background_leaving;
        match slot.as_ref() {
            Some((_, NodeData::Rectangle(prev))) if prev.color[3] > 0.0 => {
                let cookie = *node
                    .sent
                    .background_leaving
                    .get_or_insert_with(|| self.ids.cookie());
                let clear = NodeData::Rectangle(Rectangle {
                    rect: whole,
                    radii,
                    color: [prev.color[0], prev.color[1], prev.color[2], 0.0],
                    bottom: None,
                    border: None,
                });
                if let Some(target) = clear.channel(Channel::Color) {
                    self.animate(slot, Channel::Color, target, curve(recolor), cookie);
                }
                ids.push(self.send(slot, clear));
            }
            Some((_, NodeData::Rectangle(prev))) if leaving.is_some() => {
                let clear = NodeData::Rectangle(Rectangle {
                    rect: whole,
                    radii,
                    color: prev.color,
                    bottom: None,
                    border: None,
                });
                ids.push(self.send(slot, clear));
            }
            Some((id, _)) => {
                let id = *id;
                *slot = None;
                node.sent.background_leaving = None;
                self.destroy(id);
            }
            None => {
                node.sent.background_leaving = None;
            }
        }
    }

    fn update_wave<M>(&mut self, node: &mut Node<M>, was: Option<[f32; 4]>) {
        // A wave goes on about where the fill is laid out, which changing ends.
        let laid = node
            .sent
            .background
            .as_ref()
            .and_then(|(_, sent)| sent.channel(Channel::Bounds));
        if (node.sent.wave != node.look.wave || node.look.wave.is_some() && was != laid)
            && let Some(target) = laid
        {
            match node.look.wave {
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
        node.sent.wave = node.look.wave;
    }

    fn send_content<M>(
        &mut self,
        node: &mut Node<M>,
        spring: Option<Spring>,
        ids: &mut Vec<NodeId>,
    ) {
        let content = self.content(node);
        let mut sent = std::mem::take(&mut node.sent.content).into_iter();
        for data in content {
            let mut slot = sent.next();
            let id = if let (None, Some(recolor)) = (spring, self.recolor) {
                self.send_gliding(&mut slot, data, Some(recolor), &[Channel::Color])
            } else {
                self.send_moving(&mut slot, data, spring)
            };
            ids.push(id);
            node.sent.content.extend(slot);
        }
        for (id, _) in sent {
            self.destroy(id);
        }
    }

    fn blink<M>(&mut self, node: &mut Node<M>, ids: &mut Vec<NodeId>) {
        let place = node.place;
        let (caret, length) = match &mut node.shown {
            Shown::Entry(field) if node.touched.typing && !field.read_only => {
                (self.caret(field, place), field.text.as_str().len())
            }
            _ => (None, 0),
        };
        let sent = &mut node.sent;
        let Some(caret) = caret else {
            if let Some((id, _)) = sent.caret.take() {
                self.destroy(id);
            }
            sent.blinking_since = None;
            return;
        };
        let moved =
            sent.caret.as_ref().is_none_or(|(_, was)| *was != caret) || sent.caret_text != length;
        sent.caret_text = length;
        let color = match &caret {
            NodeData::Rectangle(rectangle) => rectangle.color,
            _ => unreachable!("a caret is a rectangle"),
        };
        if moved {
            if let Some((id, _)) = sent.caret.take() {
                self.destroy(id);
            }
            let mut slot = None;
            ids.push(self.send_moving(&mut slot, caret, None));
            let blink = Curve::Sweep {
                span: [0.0, 0.0, 0.0, -color[3]],
                travel: BLINK_FADE,
                wait: BLINK_WAIT,
            };
            self.go_along(&mut slot, Channel::Color, color, blink);
            sent.caret = slot;
            sent.blinking_since = Some(self.now);
        } else {
            ids.extend(sent.caret.as_ref().map(|(id, _)| *id));
        }
        let Some(since) = sent.blinking_since else {
            return;
        };
        let until = since + BLINK_FOR;
        if self.now < until {
            self.blinks_until = Some(self.blinks_until.map_or(until, |due| due.min(until)));
        } else {
            sent.blinking_since = None;
            self.go_along(&mut sent.caret, Channel::Color, color, curve(Spring::QUICK));
        }
    }

    fn children<M>(
        &mut self,
        node: &mut Node<M>,
        drawn: bool,
        parent_fade: Option<ParentFade>,
        mut children_out: Option<&mut Option<u32>>,
        folds: &Folds,
        ids: &mut Vec<NodeId>,
    ) {
        let StackTransitions {
            enter: stack_in,
            leave: stack_out,
        } = stack_transitions(node);
        // A scroll view's content is cut to its room, which glides as the
        // view does, for what folds or glides in it not to be cut short.
        let cut_spring = node
            .look
            .spring
            .or(self.transition)
            .filter(|_| matches!(node.shown, Shown::Scroll(_)));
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
                top: 0.0,
                until: room - child.place.height,
            });
            let attached = child.sent.group.as_ref().is_some_and(|(id, _)| {
                sent.children.contains(id) || sent.cut_children.contains(id)
            });
            child.sent.listed = false;
            if shown.shows(child) {
                if child.sent.group.is_none() && !self.ids.fit() {
                    continue;
                }
                if let Some(pending) = children_out.as_deref_mut()
                    && let Some(cf) = child.look.fade
                {
                    let cookie = pending.unwrap_or(0);
                    let fade = if cf.children_only {
                        Fade::ChildrenOut(cookie)
                    } else {
                        Fade::Out(cf.spring, cookie, cf.scale, cf.offset)
                    };
                    child.leaving = None;
                    let (id, faded) = self.node(child, Some(fade));
                    if faded {
                        *pending = None;
                    }
                    ids.push(id);
                    child.sent.listed = true;
                    continue;
                }
                // Only a stack drawn before crossfades, and only a view
                // drawn before has what folds come into it: what first
                // shows is there at once.
                let is_stack = matches!(shown, Shown::Stack { .. });
                let fade = entering_fade(
                    child,
                    drawn,
                    attached,
                    is_stack,
                    stack_in,
                    parent_fade,
                    folds,
                );
                child.leaving = None;
                ids.push(self.node(child, fade).0);
                child.sent.listed = true;
            } else if self.allows_leaving()
                && attached
                && let Some(spring) = child.look.folds.then_some(child.look.spring).flatten()
            {
                let starting = child.leaving.is_none();
                let cookie = *child.leaving.get_or_insert_with(|| self.ids.cookie());
                let (id, faded) =
                    self.node(child, Some(Fade::Fold(spring, cookie, Point::default())));
                if starting && !faded {
                    child.leaving = None;
                } else {
                    ids.push(id);
                    child.sent.listed = true;
                }
            } else if self.allows_leaving()
                && let Some((spring, leave_offset)) = stack_out.filter(|_| attached)
            {
                let starting = child.leaving.is_none();
                let cookie = *child.leaving.get_or_insert_with(|| self.ids.cookie());
                let (id, faded) =
                    self.node(child, Some(Fade::Out(spring, cookie, None, leave_offset)));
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
    }

    fn departing<M>(
        &mut self,
        node: &mut Node<M>,
        own: usize,
        folds: &Folds,
        ids: &mut Vec<NodeId>,
        mut outside: Option<&mut Vec<NodeId>>,
    ) {
        let mut at = 0;
        while at < node.departing.len() {
            let departing = &mut node.departing[at];
            let goes_outside = outside.is_some() && departing.at > 0;
            if departing.slide_out {
                if departing.cookie.is_none() {
                    let gone = node.departing.remove(at);
                    self.forget(gone.node);
                    continue;
                }
                let (id, _) = self.node(&mut departing.node, None);
                if let (true, Some(out)) = (goes_outside, outside.as_deref_mut()) {
                    out.push(id);
                } else {
                    ids.insert((own + departing.at).min(ids.len()), id);
                }
                at += 1;
                continue;
            }
            let starting = departing.cookie.is_none();
            if starting {
                departing.shift = folds.folding_to(departing.node.place.y);
            }
            let cookie = *departing.cookie.get_or_insert_with(|| self.ids.cookie());
            let fade = if departing.node.look.folds {
                Fade::Fold(departing.spring, cookie, departing.shift)
            } else if let Some(fade) = departing.node.look.fade {
                if fade.children_only {
                    Fade::ChildrenOut(cookie)
                } else {
                    Fade::Out(fade.spring, cookie, fade.scale, fade.offset)
                }
            } else {
                Fade::Out(departing.spring, cookie, None, Point::default())
            };
            let (id, faded) = self.node(&mut departing.node, Some(fade));
            if starting && !faded {
                let gone = node.departing.remove(at);
                self.forget(gone.node);
                continue;
            }
            if let (true, Some(out)) = (goes_outside, outside.as_deref_mut()) {
                out.push(id);
            } else {
                ids.insert((own + departing.at).min(ids.len()), id);
            }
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

fn active_fill(look: &Look, touched: Touched) -> Option<crate::view::Fill> {
    [
        (touched.taking, look.drop_fill),
        (touched.pressed, look.pressed),
        (touched.hovered, look.hovered),
        (touched.focused, look.focused),
    ]
    .into_iter()
    .find_map(|(on, fill)| fill.filter(|_| on))
    .or(look.fill)
}

fn link_for(
    look: &Look,
    touched: Touched,
    foreground: Color,
    current: Color,
    default_link: Color,
) -> Color {
    let Some(fill) = active_fill(look, touched) else {
        return current;
    };
    let (bg, _) = fill.over(foreground);
    if bg[3] < 0.4 {
        return current;
    }
    if meridian_style::contrast_ratio(default_link, bg) >= 3.0 {
        default_link
    } else {
        foreground
    }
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
    let border = look
        .drop_border
        .filter(|_| touched.taking)
        .or_else(|| look.border.filter(|_| rimmed));
    let fill = active_fill(look, touched);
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
        radii: look.drawn_radii(place.width, place.height),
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

struct Framed;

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

struct Unnamed;

impl Fonts for Unnamed {
    fn font(&mut self, _: &mut Typesetter, _: &FontData, _: &[i16]) -> Option<FontId> {
        Some(FontId(0))
    }
}

pub(crate) fn unseen<M>(node: &mut Node<M>, typesetter: &mut Typesetter, ids: &mut Ids) {
    drawn_with(node, typesetter, ids, &mut Vec::new());
}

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
    use std::time::{Duration, Instant};

    use meridian_canvas::{
        Animation, Channel, Color, Contrast, Curve, Edit, Filter, FontId, ImageId, NodeData,
        NodeId, PathElement, Point, Rect, Sine, Tree,
    };
    use meridian_motion::Spring;
    use meridian_style::{Choices, Style};
    use meridian_text::{FontData, Typesetter};

    use super::{Drawing, Fonts, Ids, Leaving};
    use crate::{
        Widget, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion,
        entry::Secret,
        tree::{Node, Place, Shown},
        view::{
            Align, BoxShadow, Fill, Glass, Insets, Paint, Segment, Trace, View, column, empty,
            entry, icon, label, marquee, overlay, password_entry, path, picture, spinner, stack,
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
        let button = |x: f32| -> View<()> {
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
            .into()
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
        let tile = |left: f32, at: Option<(f32, f32)>| -> View<()> {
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
            .into()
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
    fn a_turned_view_turns_about_its_middle_and_arrives_unturned() {
        let tile = |turn: f32, arrival| {
            empty()
                .min_size(40.0, 20.0)
                .turn(turn)
                .animate(Spring::SWIFT)
                .enter_from(30.0, 0.0, arrival)
        };
        let sent = |edits: &[Edit], node| {
            edits.iter().find_map(|edit| match edit {
                Edit::Node {
                    id,
                    node: NodeData::Group(group),
                } if *id == node => Some((group.turn, group.pivot.x, group.pivot.y)),
                _ => None,
            })
        };
        let turning = |edits: &[Edit]| {
            animations(edits)
                .iter()
                .filter(|animation| animation.channel == Channel::Turn)
                .map(|animation| animation.target[0])
                .collect::<Vec<_>>()
        };
        let mut canvas = Canvas::new(tile(6.0, 1));
        let edits = canvas.draw(None);
        let (group, place) = (group_of(&canvas.root), canvas.root.place);
        let middle = (place.width / 2.0, place.height / 2.0);
        assert_eq!(
            sent(&edits, group),
            Some((0.0, middle.0, middle.1)),
            "unturned"
        );
        assert_eq!(turning(&edits), [6.0]);
        let edits = canvas.draw(Some(tile(-3.0, 1)));
        assert_eq!(turning(&edits), [-3.0], "glides to another turn");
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
    fn a_scroll_view_a_finger_moves_is_sent_where_it_put_it_and_how_long_ago() {
        let mut canvas = Canvas::new(
            crate::view::scroll(
                crate::view::Axis::Down,
                column((0..50).map(|row: u32| empty().min_size(0.0, 20.0).key(row))),
            )
            .into(),
        );
        canvas.draw(None);
        let content = group_of(&canvas.root.children[0]);
        let bar = canvas.root.sent.bar.group.as_ref().map(|(id, _)| *id);
        let since = canvas.now;
        canvas.now += std::time::Duration::from_millis(5);
        if let Shown::Scroll(scrolled) = &mut canvas.root.shown {
            scrolled.glide = Some(crate::tree::Glide {
                from: 0.0,
                to: 40.0,
                velocity: None,
                carried: 0.0,
                pace: 1.0,
                curve: Curve::Follow { ago: 0.0 },
                since,
                cookie: None,
            });
            scrolled.offset = 40.0;
        }
        let edits = canvas.draw(None);
        let followed: Vec<_> = animations(&edits)
            .into_iter()
            .filter(|animation| animation.channel == Channel::Translation)
            .map(|animation| (animation.node, animation.target[1], animation.curve))
            .collect();
        let told = Curve::Follow { ago: 0.005 };
        assert!(followed.contains(&(content, -40.0, told)), "{followed:?}");
        let bar = bar.expect("a bar for content longer than the view");
        assert!(
            followed
                .iter()
                .any(|&(node, _, curve)| node == bar && curve == told),
            "its thumb follows too: {followed:?}"
        );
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
                carried: 0.0,
                pace: 1.0,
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
            View::from(crate::overlay![
                empty()
                    .key(1)
                    .background([1.0, 0.0, 0.0, 1.0])
                    .margin(crate::view::Insets {
                        left,
                        ..crate::view::Insets::default()
                    })
            ])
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
    fn a_caret_blinks_shown_from_each_move_and_stays_once_left_a_while() {
        let mut canvas = Canvas::new(entry("ab").into());
        canvas.root.touched.typing = true;
        let blinks = |edits: &[Edit]| {
            animations(edits)
                .iter()
                .filter(|animation| {
                    animation.channel == Channel::Color
                        && matches!(animation.curve, Curve::Sweep { .. })
                })
                .count()
        };
        assert_eq!(blinks(&canvas.draw(None)), 1, "it blinks as it shows");
        assert_eq!(canvas.draw(None), [], "drawn again, it blinks on");
        canvas.now += Duration::from_secs(5);
        let Shown::Entry(field) = &mut canvas.root.shown else {
            unreachable!("an entry shows a field");
        };
        field.point(0.0, 0.0, false, &mut canvas.typesetter);
        let moved = canvas.draw(None);
        assert_eq!(blinks(&moved), 1, "moved, it blinks from its start");
        assert!(moved.iter().any(|edit| matches!(edit, Edit::Destroy(_))));
        canvas.now += Duration::from_secs(9);
        assert_eq!(canvas.draw(None), [], "it blinks for a while after moving");
        canvas.now += Duration::from_secs(2);
        let still = animations(&canvas.draw(None));
        assert!(
            matches!(
                &still[..],
                [Animation {
                    channel: Channel::Color,
                    curve: Curve::Spring { .. },
                    ..
                }]
            ),
            "{still:?}"
        );
        assert_eq!(canvas.draw(None), [], "then it stays shown");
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
                card.dialog().into()
            } else {
                card.background([1.0; 4]).into()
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
            .into()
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

    #[test]
    fn label_text_spans_draw_colored_runs_and_underlines() {
        let accent = [0.1, 0.4, 0.9, 1.0];
        let view: View<()> = label("Hello Meridian world")
            .spans(vec![
                crate::TextSpan::new(6..14).bold().underline().color(accent),
            ])
            .into();
        let edits = super::drawn_edits::<()>(view, 300.0, 60.0);
        let has_accent_text = edits.iter().any(|edit| {
            matches!(
                edit,
                Edit::Node {
                    node: NodeData::Text(text),
                    ..
                } if text.color == accent
            )
        });
        let has_underline = edits.iter().any(|edit| {
            matches!(
                edit,
                Edit::Node {
                    node: NodeData::Rectangle(rect),
                    ..
                } if rect.color == accent && rect.rect.width > 10.0 && rect.rect.height <= 4.0
            )
        });
        assert!(has_accent_text, "expected colored span text node");
        assert!(has_underline, "expected underline rectangle for span");
    }

    #[test]
    fn multiline_entry_draws_line_numbers_find_highlights_and_clips_to_viewport() {
        let text: String = (1..=200)
            .map(|n| format!("line {n} needle"))
            .collect::<Vec<_>>()
            .join("\n");
        let view: View<()> = entry(&text)
            .multiline()
            .line_numbers()
            .find("needle", Some(0))
            .min_size(300.0, 80.0)
            .into();
        let edits = super::drawn_edits::<()>(view, 300.0, 80.0);
        let text_glyphs: usize = edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Text(t),
                    ..
                } => Some(t.glyphs.len()),
                _ => None,
            })
            .sum();
        // 200 lines * ~15 chars would be ~3000 glyphs without viewport clipping.
        assert!(
            text_glyphs < 600,
            "viewport clipping keeps glyph count bounded, got {text_glyphs}"
        );
        let rects = edits
            .iter()
            .filter(|edit| {
                matches!(
                    edit,
                    Edit::Node {
                        node: NodeData::Rectangle(_),
                        ..
                    }
                )
            })
            .count();
        // At least the gutter divider + visible highlight strips.
        assert!(
            rects >= 2,
            "expected gutter rule and highlight strips, got {rects}"
        );
    }

    #[test]
    fn lazy_grid_band_draws_selection_rectangle() {
        let mut canvas = Canvas::new(
            crate::lazy_grid(2, 6, (80.0, 40.0), |_| empty())
                .on_band(|_| ())
                .into(),
        );
        let _ = canvas.draw(None);
        if let Shown::LazyGrid(lazy) = &mut canvas.root.shown {
            lazy.band = Some(Rect {
                x: 10.0,
                y: 10.0,
                width: 90.0,
                height: 50.0,
            });
        }
        let edits = canvas.draw(None);
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Node {
                    node: NodeData::Rectangle(rect),
                    ..
                } if (rect.rect.width - 90.0).abs() < 0.01 && (rect.rect.height - 50.0).abs() < 0.01
            )),
            "expected band selection rectangle edit"
        );
    }

    #[test]
    fn fade_scaled_and_slide_fade_animate_on_mount_and_unmount() {
        let with = |shown: bool| -> View<()> {
            let mut items: Vec<View<()>> = vec![label("Base").key("base").into()];
            if shown {
                items.push(
                    empty()
                        .key("sheet")
                        .min_size(80.0, 40.0)
                        .background([1.0; 4])
                        .fade_scaled(Spring::SWIFT, 0.94),
                );
                items.push(
                    empty()
                        .key("toast")
                        .min_size(80.0, 24.0)
                        .background([0.5; 4])
                        .slide_fade_transition(Spring::SWIFT, 0.0, 16.0),
                );
            }
            overlay(items).into()
        };
        let mut canvas = Canvas::new(with(false));
        let _ = canvas.draw(None);

        let mounted = canvas.draw(Some(with(true)));
        let opacity_in = mounted
            .iter()
            .filter(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Opacity && a.target[0] == 1.0))
            .count();
        let scale_in = mounted.iter().any(
            |e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && a.target[0] == 1.0),
        );
        let slide_in = mounted
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Translation));
        assert_eq!(opacity_in, 2, "both sheet and toast fade in on mount");
        assert!(scale_in, "fade_scaled scales in to 1.0");
        assert!(slide_in, "slide_fade_transition slides in to place");

        let unmounted = canvas.draw(Some(with(false)));
        let cookies: Vec<u32> = unmounted
            .iter()
            .filter_map(|e| match e {
                Edit::Animate(a)
                    if a.channel == Channel::Opacity && a.target[0] == 0.0 && a.cookie != 0 =>
                {
                    Some(a.cookie)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            cookies.len(),
            2,
            "both departing nodes fade out with cookies"
        );
        assert!(
            unmounted
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && (a.target[0] - 0.94).abs() < 1e-4)),
            "fade_scaled shrinks back to 0.94 on unmount"
        );
        for cookie in cookies {
            canvas.settle(cookie);
        }
        let cleaned = canvas.draw(None);
        assert!(
            cleaned.iter().any(|e| matches!(e, Edit::Destroy(_))),
            "departing nodes are destroyed once settled"
        );
    }

    #[test]
    fn color_transition_glides_transparent_fills_and_child_foreground() {
        let hovered_fill = [1.0, 1.0, 1.0, 0.1];
        let view = || -> View<()> {
            overlay([label("Item")])
                .min_size(80.0, 32.0)
                .foreground([0.8, 0.8, 0.8, 1.0])
                .hover_foreground([1.0, 1.0, 1.0, 1.0])
                .hover_background(hovered_fill)
                .color_transition(Spring::QUICK)
                .into()
        };
        let mut canvas = Canvas::new(view());
        let first = canvas.draw(None);
        assert!(
            !first.iter().any(|e| matches!(
                e,
                Edit::Node {
                    node: NodeData::Rectangle(_),
                    ..
                }
            )),
            "untouched view allocates no background rectangle at rest"
        );

        canvas.root.touched.hovered = true;
        let entered = canvas.draw(None);
        let fill_anim = entered
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Color && a.target == hovered_fill));
        let text_anim = entered
            .iter()
            .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Color && a.target == [1.0; 4]));
        assert!(fill_anim, "None -> Some fill glides in from transparent");
        assert!(text_anim, "child label colour glides with parent recolor");

        canvas.root.touched.hovered = false;
        let left = canvas.draw(None);
        assert!(
            left.iter().any(|e| matches!(
                e,
                Edit::Animate(a) if a.channel == Channel::Color && a.target == [1.0, 1.0, 1.0, 0.0]
            )),
            "Some -> None fill glides back to transparent"
        );
    }

    #[test]
    fn turn_keeps_centre_pivot_when_returning_to_zero() {
        let chevron = |angle: f32| -> View<()> {
            empty()
                .min_size(16.0, 16.0)
                .turn(angle)
                .animate(Spring::QUICK)
        };
        let mut canvas = Canvas::new(chevron(90.0));
        let _ = canvas.draw(None);
        let edits = canvas.draw(Some(chevron(0.0)));
        assert!(
            edits.iter().any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 0.0)),
            "turn animates back to 0 degrees"
        );
        let snapped_pivot = edits.iter().any(|e| {
            matches!(
                e,
                Edit::Node {
                    node: NodeData::Group(group),
                    ..
                } if group.pivot == Point::default()
            )
        });
        assert!(
            !snapped_pivot,
            "pivot must stay at centre while rotating back to 0"
        );
    }

    #[test]
    fn held_scale_glides_on_quick_spring() {
        let view: View<()> = empty().min_size(20.0, 20.0).held_scale(1.3);
        let mut canvas = Canvas::new(view);
        let _ = canvas.draw(None);

        canvas.root.touched.held = true;
        let grown = canvas.draw(None);
        assert!(
            grown.iter().any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && (a.target[0] - 1.3).abs() < 1e-4)),
            "held_scale animates scale up to 1.3"
        );

        canvas.root.touched.held = false;
        let shrunk = canvas.draw(None);
        assert!(
            shrunk.iter().any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && (a.target[0] - 1.0).abs() < 1e-4)),
            "held_scale animates scale back to 1.0"
        );
    }

    #[test]
    fn focus_ring_fades_in_and_out_lazily() {
        let view: View<()> = empty().min_size(60.0, 32.0);
        let mut canvas = Canvas::new(view);
        let initial = canvas.draw(None);
        assert!(
            !initial.iter().any(|e| matches!(
                e,
                Edit::Node {
                    node: NodeData::Rectangle(r),
                    ..
                } if r.border.is_some()
            )),
            "unfocused view allocates no focus ring"
        );

        canvas.root.touched.focused = true;
        let gained = canvas.draw(None);
        assert!(
            gained.iter().any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Opacity && a.target[0] == 1.0)),
            "focus ring fades in on focus"
        );

        canvas.root.touched.focused = false;
        let lost = canvas.draw(None);
        assert!(
            lost.iter().any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Opacity && a.target[0] == 0.0)),
            "focus ring fades out on blur"
        );
    }

    #[test]
    fn programmatic_scroll_glides_after_initial_layout() {
        let list = || -> View<()> {
            crate::scroll(
                crate::Axis::Down,
                crate::column![
                    empty().key("top").min_size(100.0, 150.0),
                    empty().key("bottom").min_size(100.0, 150.0),
                ],
            )
            .into()
        };
        let mut canvas = Canvas::new(list());
        let _ = canvas.draw(None);
        assert!(
            canvas
                .root
                .reveal_keyed(crate::view::Key::of("bottom"), false)
        );
        let _ = canvas.draw(None);
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            panic!("expected scroll node");
        };
        assert!(scrolled.offset > 0.0, "scroll moved to reveal bottom child");
        assert!(
            scrolled.glide.is_some(),
            "reveal after initial layout glides smoothly"
        );
    }

    #[test]
    fn scroll_to_glides_while_jump_to_and_preserve_anchor_snap_on_canvas() {
        let make = |items: &[&str], target: Option<(f32, u32, bool)>| -> View<()> {
            let rows: Vec<View<()>> = items
                .iter()
                .map(|&id| empty().key(id).min_size(100.0, 80.0))
                .collect();
            let view = crate::scroll(crate::Axis::Down, crate::column(rows)).preserve_anchor();
            match target {
                Some((offset, generation, true)) => view.scroll_to(offset, generation).into(),
                Some((offset, generation, false)) => view.jump_to(offset, generation).into(),
                None => view.into(),
            }
        };

        let mut canvas = Canvas::new(make(&["m10", "m11", "m12"], None));
        let _ = canvas.draw(None);

        let glided = canvas.draw(Some(make(&["m10", "m11", "m12"], Some((40.0, 1, true)))));
        assert!(
            glided.iter().any(
                |edit| matches!(edit, Edit::Animate(anim) if anim.channel == Channel::Translation)
            ),
            "scroll_to after initial layout animates translation"
        );

        let jumped = canvas.draw(Some(make(&["m10", "m11", "m12"], Some((20.0, 2, false)))));
        assert!(
            !jumped.iter().any(
                |edit| matches!(edit, Edit::Animate(anim) if anim.channel == Channel::Translation)
            ),
            "jump_to snaps without animating translation"
        );

        let prepended = canvas.draw(Some(make(
            &["m8", "m9", "m10", "m11", "m12"],
            Some((20.0, 2, false)),
        )));
        assert!(
            !prepended.iter().any(
                |edit| matches!(edit, Edit::Animate(anim) if anim.channel == Channel::Translation)
            ),
            "preserve_anchor snaps without animating translation"
        );
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            panic!("expected scroll node");
        };
        assert_eq!(scrolled.offset, 180.0);
    }

    #[test]
    fn scroll_to_repeated_same_target_preserves_glide_and_jump_to_same_target_snaps_canvas() {
        let make = |target: Option<(f32, u32, bool)>| -> View<()> {
            let view = crate::scroll(crate::Axis::Down, empty().min_size(100.0, 400.0));
            match target {
                Some((offset, generation, true)) => view.scroll_to(offset, generation).into(),
                Some((offset, generation, false)) => view.jump_to(offset, generation).into(),
                None => view.into(),
            }
        };

        let mut tree: meridian_canvas::Tree = meridian_canvas::Tree::default();
        let mut effects = Vec::new();
        let mut canvas = Canvas::new(make(None));
        for edit in canvas.draw(None) {
            tree.apply(edit, &mut effects).unwrap();
        }
        let content_id = group_of(&canvas.root.children[0]);

        effects.clear();
        for edit in canvas.draw(Some(make(Some((40.0, 1, true))))) {
            tree.apply(edit, &mut effects).unwrap();
        }
        assert!(effects.iter().any(|effect| matches!(
            effect,
            meridian_canvas::Effect::Animate { animation, .. }
                if animation.node == content_id && animation.channel == Channel::Translation
        )));

        // Repeated scroll_to with the same clamped target preserves the active glide.
        let _ = canvas.draw(Some(make(Some((40.0, 2, true)))));
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            panic!("expected scroll node");
        };
        assert!(
            scrolled.glide.is_some(),
            "repeated scroll_to to identical offset preserves active glide"
        );

        // jump_to to the same target offset cancels the in-flight compositor motion.
        effects.clear();
        for edit in canvas.draw(Some(make(Some((40.0, 3, false))))) {
            tree.apply(edit, &mut effects).unwrap();
        }
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            panic!("expected scroll node");
        };
        assert!(scrolled.glide.is_none());
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                meridian_canvas::Effect::Set { node, channel }
                    if *node == content_id && *channel == Channel::Translation
            )),
            "jump_to to active glide target emits Effect::Set to stop compositor motion: {effects:?}"
        );
        assert_eq!(
            tree.get(content_id)
                .unwrap()
                .data
                .channel(Channel::Translation),
            Some([0.0, -40.0, 0.0, 0.0])
        );
    }

    #[test]
    fn dialog_with_scrim_fades_and_scales_on_mount_and_unmount() {
        let host = |open: bool| -> View<()> {
            let mut items: Vec<View<()>> = vec![label("Base").key("base").into()];
            if open {
                items.push(
                    crate::dialog("Properties", (), label("Body"))
                        .key("dlg")
                        .into(),
                );
            }
            overlay(items).into()
        };
        let mut canvas = Canvas::new(host(false));
        canvas.width = 640.0;
        let _ = canvas.draw(None);

        let opened = canvas.draw(Some(host(true)));
        assert!(
            opened
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Opacity && a.target[0] == 1.0)),
            "dialog wrapper fades in on mount"
        );
        assert!(
            opened
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale && a.target[0] == 1.0)),
            "dialog sheet scales in from 0.94 to 1.0 on mount"
        );

        let closed = canvas.draw(Some(host(false)));
        let cookie = closed.iter().find_map(|e| match e {
            Edit::Animate(a)
                if a.channel == Channel::Opacity && a.target[0] == 0.0 && a.cookie != 0 =>
            {
                Some(a.cookie)
            }
            _ => None,
        });
        assert!(
            cookie.is_some(),
            "dialog wrapper fades out with settle cookie"
        );
        assert!(
            closed.iter().any(|e| matches!(
                e,
                Edit::Animate(a) if a.channel == Channel::Scale && (a.target[0] - 0.94).abs() < 1e-4
            )),
            "dialog sheet scales back to 0.94 on unmount"
        );

        let mut narrow = Canvas::new(host(false));
        narrow.width = 360.0;
        let _ = narrow.draw(None);
        let narrow_open = narrow.draw(Some(host(true)));
        assert!(
            narrow_open
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Translation)),
            "narrow bottom sheet slides up on mount"
        );
        let narrow_close = narrow.draw(Some(host(false)));
        assert!(
            narrow_close
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Translation)),
            "narrow bottom sheet slides down on unmount"
        );
    }

    #[test]
    fn expander_row_and_search_bar_animate_disclosure() {
        let view = |open: bool| -> View<()> {
            crate::column![
                crate::search_bar(open, crate::search_entry("", "Find", |_| ())).key("search"),
                crate::expander_row("Details", [crate::list_row("Item")])
                    .expanded(open, ())
                    .key("exp"),
            ]
            .into()
        };
        let mut canvas = Canvas::new(view(false));
        let _ = canvas.draw(None);

        let opened = canvas.draw(Some(view(true)));
        assert!(
            opened
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 90.0)),
            "expander chevron rotates to 90 degrees"
        );
        let unfolds = opened
            .iter()
            .filter(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds))
            .count();
        assert!(
            unfolds >= 2,
            "both search_bar and expander body unfold clip bounds: got {unfolds}"
        );

        let closed = canvas.draw(Some(view(false)));
        assert!(
            closed
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 0.0)),
            "expander chevron rotates back to 0 degrees"
        );
        assert!(
            closed
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds && a.target[3] == 0.0)),
            "closing search_bar and expander folds clip height to 0"
        );
    }

    #[test]
    fn animated_card_list_unfolds_inserted_rows_and_folds_removed_rows() {
        let list = |keys: &[&str]| -> View<()> {
            crate::card_list(keys.iter().map(|&k| crate::list_row(k).key(k)))
                .animated()
                .into()
        };
        let mut canvas = Canvas::new(list(&["a", "b"]));
        let _ = canvas.draw(None);

        let added = canvas.draw(Some(list(&["a", "b", "c"])));
        assert!(
            added
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds)),
            "inserted row unfolds clip bounds"
        );

        let removed = canvas.draw(Some(list(&["a", "c"])));
        assert!(
            removed
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds && a.target[3] == 0.0)),
            "removed row folds clip height to 0"
        );
    }

    #[test]
    fn color_transition_destroys_faded_out_background_and_snaps_clear_rgb() {
        let accent = [0.2, 0.5, 1.0, 1.0];
        let view = |fill: Option<Color>, border: bool| -> View<()> {
            let mut v = empty().min_size(40.0, 40.0).color_transition(Spring::QUICK);
            if let Some(c) = fill {
                v = v.background(c);
            }
            if border {
                v = v.border(1.0, [0.5, 0.5, 0.5, 1.0]);
            }
            v
        };
        let mut canvas = Canvas::new(view(None, true));
        let _ = canvas.draw(None);

        let filled = canvas.draw(Some(view(Some(accent), false)));
        let snapped = filled.iter().any(|e| {
            matches!(
                e,
                Edit::Node {
                    node: NodeData::Rectangle(r),
                    ..
                } if r.color == [accent[0], accent[1], accent[2], 0.0]
            )
        });
        assert!(
            snapped,
            "clear border-only fill snaps RGB before fading alpha in"
        );
        assert!(
            filled
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Color && a.target == accent)),
            "fill animates to accent"
        );

        let fading_out = canvas.draw(Some(view(None, false)));
        let (rect_id, cookie) = fading_out
            .iter()
            .find_map(|e| match e {
                Edit::Animate(a) if a.channel == Channel::Color && a.target[3] == 0.0 => {
                    Some((a.node, a.cookie))
                }
                _ => None,
            })
            .expect("background animates to alpha 0");
        assert_ne!(cookie, 0, "fade-out animation carries a settle cookie");

        canvas.settle(cookie);
        let cleaned = canvas.draw(None);
        assert!(
            cleaned
                .iter()
                .any(|e| matches!(e, Edit::Destroy(id) if *id == rect_id)),
            "settled transparent background rectangle is destroyed"
        );
    }

    #[test]
    fn nested_fade_scaled_propagates_through_intermediate_wrappers() {
        let host = |open: bool| -> View<()> {
            let modal = open.then(|| {
                crate::overlay![crate::column![
                    empty()
                        .min_size(80.0, 60.0)
                        .fade_scaled(Spring::SWIFT, 0.94)
                        .key("sheet"),
                ]]
                .fade_transition(Spring::SWIFT)
                .key("modal")
            });
            crate::overlay![empty().min_size(200.0, 100.0), ..modal].into()
        };
        let mut canvas = Canvas::new(host(false));
        let _ = canvas.draw(None);

        let open = canvas.draw(Some(host(true)));
        assert!(
            open.iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale)),
            "nested fade_scaled animates scale on mount through wrapper column"
        );

        let close = canvas.draw(Some(host(false)));
        assert!(
            close
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Scale)),
            "nested fade_scaled animates scale on unmount through wrapper column"
        );
    }

    #[test]
    fn carousel_pop_keeps_popped_page_until_slide_back_settles() {
        let pages = |two: bool| -> View<()> {
            let mut list: Vec<View<()>> = vec![empty().background([1.0, 0.0, 0.0, 1.0]).key("p0")];
            if two {
                list.push(empty().background([0.0, 0.0, 1.0, 1.0]).key("p1"));
            }
            crate::carousel(crate::Axis::Across, list)
                .page(usize::from(two))
                .into()
        };
        let mut canvas = Canvas::new(pages(true));
        let _ = canvas.draw(None);
        let popped_id = canvas.root.children[0].children[1]
            .sent
            .group
            .as_ref()
            .expect("page 1 drawn")
            .0;

        let popping = canvas.draw(Some(pages(false)));
        assert!(
            !popping
                .iter()
                .any(|e| matches!(e, Edit::Destroy(id) if *id == popped_id)),
            "popped page stays alive while carousel glides back"
        );
        let glide_cookie = popping
            .iter()
            .find_map(|e| match e {
                Edit::Animate(a) if a.channel == Channel::Translation && a.cookie != 0 => {
                    Some(a.cookie)
                }
                _ => None,
            })
            .expect("carousel glides back with settle cookie");

        canvas.settle(glide_cookie);
        let settled = canvas.draw(None);
        assert!(
            settled
                .iter()
                .any(|e| matches!(e, Edit::Destroy(id) if *id == popped_id)),
            "popped page is destroyed once carousel glide settles"
        );
    }

    #[test]
    fn uncontrolled_expander_row_rotates_chevron_and_folds_body() {
        let view = || -> View<()> {
            crate::expander_row("Details", [crate::list_row("Item")])
                .key("exp")
                .into()
        };
        let mut canvas = Canvas::new(view());
        let _ = canvas.draw(None);
        let header_id = crate::input::id_of(&canvas.root.children[0]).expect("header drawn");
        assert_eq!(canvas.root.children[0].expander_open(), Some(false));

        assert!(canvas.root.toggle_expand(header_id));
        assert_eq!(canvas.root.children[0].expander_open(), Some(true));
        let opened = canvas.draw(None);
        assert!(
            opened
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 90.0)),
            "uncontrolled chevron rotates to 90 degrees"
        );
        assert!(
            opened
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds)),
            "uncontrolled body unfolds clip height"
        );

        assert!(canvas.root.toggle_expand(header_id));
        assert_eq!(canvas.root.children[0].expander_open(), Some(false));
        let closed = canvas.draw(None);
        assert!(
            closed
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Turn && a.target[0] == 0.0)),
            "uncontrolled chevron rotates back to 0 degrees"
        );
        assert!(
            closed
                .iter()
                .any(|e| matches!(e, Edit::Animate(a) if a.channel == Channel::Bounds && a.target[3] == 0.0)),
            "uncontrolled body folds clip height to 0"
        );
    }

    #[test]
    fn repeated_scroll_target_does_not_abort_active_programmatic_glide() {
        let view = |gen_scroll: Option<u64>| -> View<()> {
            let mut list = crate::lazy_list(30, 20.0, |_| empty().min_size(0.0, 20.0));
            if let Some(g) = gen_scroll {
                list = list.scroll_to(10, g);
            }
            crate::scroll(crate::Axis::Down, list).into()
        };
        let mut canvas = Canvas::new(view(None));
        let _ = canvas.draw(None);

        let _ = canvas.draw(Some(view(Some(1))));
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            panic!("scroll node");
        };
        assert!(
            scrolled.glide.is_some(),
            "programmatic scroll starts a glide"
        );

        // Re-requesting the same target offset before glide settles keeps the glide alive.
        let _ = canvas.draw(Some(view(Some(2))));
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            panic!("scroll node");
        };
        assert!(
            scrolled.glide.is_some(),
            "re-emitting identical scroll target preserves active glide"
        );
    }

    #[test]
    fn dialog_scrim_and_sheet_fade_individually_without_outer_opacity_animation() {
        let host = |open: bool| -> View<()> {
            let dlg = open.then(|| View::from(crate::dialog("Info", (), label("Body"))).key("dlg"));
            crate::overlay![empty().min_size(600.0, 400.0), ..dlg].into()
        };
        let mut canvas = Canvas::new(host(false));
        canvas.width = 600.0;
        let _ = canvas.draw(None);

        let open = canvas.draw(Some(host(true)));
        let outer_id = canvas.root.children[1]
            .sent
            .group
            .as_ref()
            .expect("dialog wrapper drawn")
            .0;
        let scrim_id = canvas.root.children[1].children[0]
            .sent
            .group
            .as_ref()
            .expect("scrim drawn")
            .0;
        let sheet_id = canvas.root.children[1].children[1]
            .sent
            .group
            .as_ref()
            .expect("sheet drawn")
            .0;
        assert!(
            !open.iter().any(
                |e| matches!(e, Edit::Animate(a) if a.node == outer_id && a.channel == Channel::Opacity)
            ),
            "outer dialog wrapper stays at opacity 1.0 instead of allocating a full-window layer"
        );
        assert!(
            open.iter().any(
                |e| matches!(e, Edit::Animate(a) if a.node == scrim_id && a.channel == Channel::Opacity)
            ),
            "scrim fades directly"
        );
        assert!(
            open.iter().any(
                |e| matches!(e, Edit::Animate(a) if a.node == sheet_id && a.channel == Channel::Opacity)
            ),
            "sheet fades opacity"
        );
        assert!(
            open.iter().any(
                |e| matches!(e, Edit::Animate(a) if a.node == sheet_id && a.channel == Channel::Scale)
            ),
            "sheet animates scale"
        );

        let close = canvas.draw(Some(host(false)));
        assert!(
            !close.iter().any(
                |e| matches!(e, Edit::Animate(a) if a.node == outer_id && a.channel == Channel::Opacity)
            ),
            "closing dialog does not animate outer wrapper opacity"
        );
        let settle_cookie = close
            .iter()
            .find_map(|e| match e {
                Edit::Animate(a)
                    if (a.node == scrim_id || a.node == sheet_id)
                        && a.channel == Channel::Opacity
                        && a.cookie != 0 =>
                {
                    Some(a.cookie)
                }
                _ => None,
            })
            .expect("closing child carries settle cookie");
        assert!(
            close.iter().any(
                |e| matches!(e, Edit::Animate(a) if a.node == sheet_id && a.channel == Channel::Scale)
            ),
            "closing sheet animates scale"
        );

        canvas.settle(settle_cookie);
        let settled = canvas.draw(None);
        assert!(
            settled
                .iter()
                .any(|e| matches!(e, Edit::Destroy(id) if *id == outer_id)),
            "dialog wrapper is destroyed once its child fade settles"
        );
    }

    #[test]
    fn settled_transition_marks_subtree_clean_and_skips_redraw() {
        let view = |key: u32| -> View<()> {
            View::from(crate::column![label("Alpha"), label("Beta")]).transition(Spring::QUICK, key)
        };
        let mut canvas = Canvas::new(view(1));
        let _ = canvas.draw(None);
        assert!(canvas.root.sent.subtree_clean);

        let _ = canvas.draw(Some(view(2)));
        assert!(
            !canvas.root.sent.subtree_clean,
            "active transition keeps subtree dirty until settled"
        );

        canvas.now += Duration::from_millis(Spring::QUICK.settled_millis() + 10);
        let edits = canvas.draw(None);
        assert!(edits.is_empty());
        assert!(
            canvas.root.sent.subtree_clean,
            "settled transition marks subtree clean"
        );
        assert!(canvas.draw(None).is_empty());
    }

    #[test]
    fn unfocused_single_line_entry_rests_at_start_until_focused() {
        let long = "local/share/prefixes/default/drive_c/Program Files/Example/Game.exe";
        let mut canvas = Canvas::new(crate::entry(long).into());
        canvas.width = 120.0;
        let edits = canvas.draw(None);
        let text = edits
            .iter()
            .find_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Text(text),
                    ..
                } => Some(text),
                _ => None,
            })
            .expect("entry text node");
        assert!(
            text.origin.x.abs() < 0.5,
            "unfocused entry should start at x=0, got {}",
            text.origin.x
        );

        canvas.root.touched.typing = true;
        let edits = canvas.draw(None);
        let text = edits
            .iter()
            .find_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Text(text),
                    ..
                } => Some(text),
                _ => None,
            })
            .expect("focused entry text node");
        assert!(
            text.origin.x < -10.0,
            "focused entry with caret at end should scroll left, got {}",
            text.origin.x
        );

        canvas.root.touched.typing = false;
        let edits = canvas.draw(None);
        let text = edits
            .iter()
            .find_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Text(text),
                    ..
                } => Some(text),
                _ => None,
            })
            .expect("blurred entry text node");
        assert!(
            text.origin.x.abs() < 0.5,
            "blurred entry should rest back at x=0, got {}",
            text.origin.x
        );
    }

    #[test]
    fn fitted_picture_bytes_preserves_aspect_ratio_inside_room() {
        let bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(&b"image-bytes"[..]);
        let edits = super::drawn_edits::<()>(crate::fitted_picture_bytes(bytes), 200.0, 200.0);
        let image = edits
            .iter()
            .find_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Image(image),
                    ..
                } => Some(image),
                _ => None,
            })
            .expect("fitted bytes image node");
        // Framed mock returns 400x200 -> centered 200x100 inside 200x200.
        assert_eq!(image.rect.width, 200.0);
        assert_eq!(image.rect.height, 100.0);
        assert_eq!(image.rect.x, 0.0);
        assert_eq!(image.rect.y, 50.0);
    }

    #[test]
    fn dimmed_label_folds_opacity_into_text_color() {
        let mut canvas = Canvas::new(label("Secondary").opacity(meridian_style::DIM).into());
        let edits = canvas.draw(None);
        let group = edits
            .iter()
            .find_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Group(group),
                    ..
                } => Some(group),
                _ => None,
            })
            .expect("label group");
        let text = edits
            .iter()
            .find_map(|edit| match edit {
                Edit::Node {
                    node: NodeData::Text(text),
                    ..
                } => Some(text),
                _ => None,
            })
            .expect("label text");
        assert!((group.opacity - 1.0).abs() < f32::EPSILON);
        assert!((text.color[3] - meridian_style::DIM).abs() < 1e-4);
    }

    #[test]
    fn picture_bytes_aspect_fit_measures_intrinsic_ratio_within_bounds() {
        let make_png = |w: u32, h: u32| -> std::sync::Arc<[u8]> {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            bytes.extend_from_slice(&13u32.to_be_bytes());
            bytes.extend_from_slice(b"IHDR");
            bytes.extend_from_slice(&w.to_be_bytes());
            bytes.extend_from_slice(&h.to_be_bytes());
            std::sync::Arc::from(bytes)
        };

        // Landscape 1600x800 in 280x320 -> 280x140.
        let wide = super::drawn::<()>(
            crate::fitted_picture_bytes(make_png(1600, 800))
                .aspect_fit(280.0, 320.0)
                .align(Align::Start, Align::Start),
            500.0,
            500.0,
        );
        assert_eq!((wide.place.width, wide.place.height), (280.0, 140.0));

        // Portrait 800x1600 in 280x320 -> 160x320.
        let tall = super::drawn::<()>(
            crate::fitted_picture_bytes(make_png(800, 1600))
                .aspect_fit(280.0, 320.0)
                .align(Align::Start, Align::Start),
            500.0,
            500.0,
        );
        assert_eq!((tall.place.width, tall.place.height), (160.0, 320.0));

        // Narrower parent (200 px) shrinks landscape 1600x800 proportionally to 200x100.
        let narrow = super::drawn::<()>(
            crate::fitted_picture_bytes(make_png(1600, 800))
                .aspect_fit(280.0, 320.0)
                .align(Align::Start, Align::Start),
            200.0,
            500.0,
        );
        assert_eq!((narrow.place.width, narrow.place.height), (200.0, 100.0));

        // Small 120x80 image does not upscale inside 280x320.
        let small = super::drawn::<()>(
            crate::fitted_picture_bytes(make_png(120, 80))
                .aspect_fit(280.0, 320.0)
                .align(Align::Start, Align::Start),
            500.0,
            500.0,
        );
        assert_eq!((small.place.width, small.place.height), (120.0, 80.0));
    }

    #[test]
    fn frame_sink_aspect_fit_updates_layout_when_frames_arrive_and_resize() {
        let sink = crate::image::FrameSink::headless();
        let make = || {
            crate::column![
                crate::frame_sink(&sink)
                    .aspect_fit(320.0, 240.0)
                    .align(Align::Start, Align::Start)
                    .key("video"),
                crate::frame_sink(&sink)
                    .aspect_fit(320.0, 240.0)
                    .key("video-fill"),
            ]
            .into()
        };
        let mut node = Node::<()>::new(make());
        let mut typesetter = Typesetter::default();
        let room = Place {
            x: 0.0,
            y: 0.0,
            width: 500.0,
            height: 500.0,
        };
        node.allocate_root(room, &mut typesetter);
        assert_eq!(
            (node.children[0].place.width, node.children[0].place.height),
            (0.0, 0.0)
        );
        assert_eq!(
            (node.children[1].place.width, node.children[1].place.height),
            (320.0, 0.0)
        );

        // First frame arrives without rebuilding the view tree (as under FramePusher).
        assert!(sink.update_pixels(160, 80, 160 * 4, &vec![0xFF; 160 * 80 * 4]));
        node.allocate_root(room, &mut typesetter);
        assert_eq!(
            (node.children[0].place.width, node.children[0].place.height),
            (160.0, 80.0)
        );
        assert_eq!(
            (node.children[1].place.width, node.children[1].place.height),
            (320.0, 80.0)
        );

        // Resolution changes and view tree rebuilds with the same FrameSink.
        assert!(sink.update_pixels(640, 320, 640 * 4, &vec![0xFF; 640 * 320 * 4]));
        let mut gone = Vec::new();
        assert!(
            node.update(make(), &mut gone),
            "rebuilding with resized FrameSink must invalidate layout"
        );
        node.allocate_root(room, &mut typesetter);
        assert_eq!(
            (node.children[0].place.width, node.children[0].place.height),
            (320.0, 160.0)
        );
        assert_eq!(
            (node.children[1].place.width, node.children[1].place.height),
            (320.0, 160.0)
        );
    }

    #[test]
    fn entry_and_text_area_draw_colored_and_underlined_spans() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let text = "plain line\nerror here";
        let start = "plain line\n".len();
        let span = crate::TextSpan::new(start..(start + 5))
            .color(red)
            .bold()
            .underline();
        let edits = super::drawn_edits::<()>(crate::text_area(text).spans([span]), 300.0, 160.0);
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Node {
                    node: NodeData::Text(t),
                    ..
                } if t.color == red
            )),
            "TextArea spans must draw colored text runs"
        );
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Node {
                    node: NodeData::Rectangle(r),
                    ..
                } if r.color == red && r.rect.height <= 3.0
            )),
            "TextArea spans with underline must draw underline rectangles"
        );
    }

    #[test]
    fn label_links_keep_contrast_inside_chosen_and_accent_containers() {
        use crate::view::WidgetMaterial;
        use meridian_style::{Choices, Style};

        let style = Style::new(Choices::default());
        let draw_styled = |view: crate::View<()>| {
            let mut node = Node::new(view.styled_in(&style));
            let mut typesetter = Typesetter::default();
            let mut ids = Ids::default();
            node.allocate_root(
                Place {
                    x: 0.0,
                    y: 0.0,
                    width: 400.0,
                    height: 200.0,
                },
                &mut typesetter,
            );
            let mut edits = Vec::new();
            Drawing {
                typesetter: &mut typesetter,
                fonts: &mut super::Unnamed,
                pictures: &mut super::Framed,
                ids: &mut ids,
                edits: &mut edits,
                signals: [style.success.color, style.warning.color, style.error.color],
                foreground: style.card.foreground,
                focus_ring: style.focus_ring(),
                selection: style.selection(),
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
            edits
        };

        let link_colors = |edits: &[Edit]| -> Vec<Color> {
            edits
                .iter()
                .filter_map(|edit| match edit {
                    Edit::Node {
                        node: NodeData::Rectangle(r),
                        ..
                    } if r.rect.height <= 3.0 => Some(r.color),
                    _ => None,
                })
                .collect()
        };

        let link = 4..23;

        // Plain card keeps default accent link color.
        let plain =
            crate::overlay![label("see https://example.com").links(vec![link.clone()], |_| ())]
                .background(crate::paint::CARD)
                .foreground(crate::paint::ON_CARD)
                .into();
        assert_eq!(link_colors(&draw_styled(plain)), vec![style.accent.color]);

        // Inside `.chosen(false)` (accent bubble), link switches to on_accent foreground.
        let chosen =
            crate::overlay![label("see https://example.com").links(vec![link.clone()], |_| ())]
                .chosen(false)
                .into();
        assert_eq!(
            link_colors(&draw_styled(chosen)),
            vec![style.accent.foreground]
        );

        // Nested card inside `.chosen(false)` restores default accent link color.
        let nested = crate::overlay![
            crate::overlay![label("see https://example.com").links(vec![link.clone()], |_| ())]
                .background(crate::paint::CARD)
                .foreground(crate::paint::ON_CARD)
        ]
        .chosen(false)
        .into();
        assert_eq!(link_colors(&draw_styled(nested)), vec![style.accent.color]);

        // Explicit span color overrides link color while keeping the underline.
        let yellow = [1.0, 1.0, 0.0, 1.0];
        let overridden = crate::overlay![
            label("see https://example.com")
                .links(vec![link.clone()], |_| ())
                .spans(vec![crate::TextSpan::new(link).color(yellow)])
        ]
        .chosen(false)
        .into();
        assert_eq!(link_colors(&draw_styled(overridden)), vec![yellow]);
    }

    #[test]
    fn search_bar_and_revealer_glide_siblings_below_on_open_and_close() {
        let view = |open: bool| -> View<()> {
            crate::column![
                crate::search_bar(open, crate::search_entry("", "Find", |_| ())).key("search"),
                label("Below").key("below"),
            ]
            .into()
        };
        let mut canvas = Canvas::new(view(false));
        let _ = canvas.draw(None);
        let below_id = group_of(&canvas.root.children[1]);

        let opened = canvas.draw(Some(view(true)));
        assert!(
            animations(&opened).iter().any(|a| {
                a.node == below_id && a.channel == Channel::Translation && a.target[1] > 0.0
            }),
            "opening search_bar glides sibling below instead of snapping"
        );

        canvas.now += Duration::from_millis(Spring::SWIFT.settled_millis() + 10);
        let _ = canvas.draw(None);

        let closed = canvas.draw(Some(view(false)));
        assert!(
            animations(&closed).iter().any(|a| {
                a.node == below_id && a.channel == Channel::Translation && a.target[1] == 0.0
            }),
            "closing search_bar glides sibling back up instead of snapping"
        );
    }

    #[test]
    fn animated_card_list_glides_outer_card_bounds_and_expander_siblings() {
        let list = |expanded: bool, third: bool| -> View<()> {
            let mut rows: Vec<View<()>> = vec![
                crate::expander_row("Section", [crate::list_row("Nested")])
                    .expanded(expanded, ())
                    .key("exp")
                    .into(),
                crate::list_row("Second").key("second").into(),
            ];
            if third {
                rows.push(crate::list_row("Third").key("third").into());
            }
            crate::column![crate::card_list(rows).animated().key("card")].into()
        };
        let mut canvas = Canvas::new(list(false, false));
        let _ = canvas.draw(None);
        let card = &canvas.root.children[0];
        let card_bg = card.sent.background.as_ref().expect("card bg").0;
        let second_group = group_of(&card.children[1]);

        let expanded = canvas.draw(Some(list(true, false)));
        assert!(
            animations(&expanded)
                .iter()
                .any(|a| a.node == card_bg && a.channel == Channel::Bounds),
            "expanding ExpanderRow glides outer CardList background bounds"
        );
        assert!(
            animations(&expanded)
                .iter()
                .any(|a| a.node == second_group && a.channel == Channel::Translation),
            "expanding ExpanderRow glides sibling row below"
        );

        canvas.now += Duration::from_millis(Spring::SWIFT.settled_millis() + 10);
        let _ = canvas.draw(None);

        let added = canvas.draw(Some(list(true, true)));
        assert!(
            animations(&added)
                .iter()
                .any(|a| a.node == card_bg && a.channel == Channel::Bounds),
            "inserting row into animated CardList glides outer card background bounds"
        );
    }

    #[test]
    fn phased_pulse_uses_sine_wave_and_springs_back_when_stopped() {
        let dot = |on: bool| -> View<()> { empty().min_size(6.0, 6.0).pulses_phased(on, 2.0) };
        let mut canvas = Canvas::new(dot(true));
        let edits = animations(&canvas.draw(None));
        assert!(
            matches!(
                &edits[..],
                [Animation {
                    channel: Channel::Opacity,
                    curve: Curve::Wave { sines, .. },
                    ..
                }] if (sines[0].phase - 2.0).abs() < 1e-6
            ),
            "{edits:?}"
        );
        assert_eq!(canvas.draw(Some(dot(true))), []);

        let stopped = animations(&canvas.draw(Some(dot(false))));
        assert!(
            matches!(
                &stopped[..],
                [Animation {
                    channel: Channel::Opacity,
                    target,
                    curve: Curve::Spring { .. },
                    ..
                }] if (target[0] - 1.0).abs() < 1e-6
            ),
            "{stopped:?}"
        );
    }

    #[test]
    fn attention_pulses_accent_overlay_on_counter_change_and_cleans_up_on_settle() {
        let view = |count: u32| -> View<()> { empty().min_size(40.0, 20.0).attention(count) };
        let mut canvas = Canvas::new(view(1));
        assert!(
            animations(&canvas.draw(None)).is_empty(),
            "first draw does not fire attention pulse"
        );

        let pulsed = canvas.draw(Some(view(2)));
        let cookie = animations(&pulsed)
            .into_iter()
            .find_map(|a| {
                (a.channel == Channel::Color && matches!(a.curve, Curve::Leap { leaps: 1, .. }))
                    .then_some(a.cookie)
            })
            .expect("attention emits one-shot Color leap animation");
        assert!(cookie != 0);
        let overlay_id = canvas
            .root
            .sent
            .attention_node
            .as_ref()
            .expect("attention overlay node created")
            .0;

        canvas.settle(cookie);
        let settled = canvas.draw(None);
        assert!(
            settled.contains(&Edit::Destroy(overlay_id)),
            "settled attention overlay is destroyed"
        );
        assert!(canvas.root.sent.attention_node.is_none());

        // Resetting attention back to 0 must not trigger a second pulse.
        let cleared = canvas.draw(Some(view(0)));
        assert!(
            animations(&cleared).is_empty(),
            "resetting attention to 0 must not pulse: {cleared:?}"
        );
        assert!(canvas.root.sent.attention_node.is_none());

        // Setting a fresh non-zero counter after 0 triggers again.
        let retriggered = canvas.draw(Some(view(3)));
        assert!(
            animations(&retriggered)
                .iter()
                .any(|a| a.channel == Channel::Color
                    && matches!(a.curve, Curve::Leap { leaps: 1, .. })),
            "re-triggering attention after reset pulses again: {retriggered:?}"
        );
    }

    #[test]
    fn refused_reset_to_zero_does_not_shake() {
        let view = |count: u32| -> View<()> { empty().min_size(80.0, 32.0).refused(count) };
        let mut canvas = Canvas::new(view(0));
        assert!(animations(&canvas.draw(None)).is_empty());

        let first = animations(&canvas.draw(Some(view(1))));
        assert!(
            first.iter().any(
                |a| a.channel == Channel::Translation && matches!(a.curve, Curve::Shake { .. })
            ),
            "incrementing refused shakes: {first:?}"
        );

        let cleared = animations(&canvas.draw(Some(view(0))));
        assert!(
            cleared.is_empty(),
            "resetting refused back to 0 must not shake: {cleared:?}"
        );

        let second = animations(&canvas.draw(Some(view(2))));
        assert!(
            second.iter().any(
                |a| a.channel == Channel::Translation && matches!(a.curve, Curve::Shake { .. })
            ),
            "subsequent non-zero refusal shakes again: {second:?}"
        );
    }

    #[test]
    fn scroll_insets_clips_both_top_and_bottom_and_reveal_centered_centers_in_visible_band() {
        let view = || -> View<()> {
            let rows = (0..10).map(|i| empty().min_size(100.0, 20.0).key(("row", i)));
            crate::scroll(crate::Axis::Down, crate::column(rows))
                .scroll_insets(10.0, 20.0)
                .radius(12.0)
                .into()
        };
        let mut canvas = Canvas::new(view());
        let edits = canvas.draw(None);
        let cut_clip = edits.iter().find_map(|edit| match edit {
            Edit::Node {
                node: NodeData::Group(group),
                ..
            } => group.clip.filter(|clip| clip.fade.y > 0.0),
            _ => None,
        });
        let clip = cut_clip.expect("scroll cut group has vertical fade clip");
        assert_eq!(clip.rect.y, 10.0);
        assert_eq!(clip.rect.height, 70.0);
        assert_eq!(clip.radii, [0.0; 4]);

        // Row 5 spans y = 10 (top inset) + 100..120 -> center = 120.
        // Visible band is [10..80], visible center = 45 -> target offset = 75.
        assert!(
            canvas
                .root
                .reveal_keyed(crate::view::Key::of(("row", 5)), true)
        );
        let _ = canvas.draw(None);
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            unreachable!("root is scroll");
        };
        assert!(
            (scrolled.offset - 75.0).abs() < 1.0,
            "expected centered offset ~75, got {}",
            scrolled.offset
        );
    }

    #[test]
    fn enabled_toggle_glides_opacity_on_quick_spring() {
        use crate::view::WidgetInput;

        let view = |enabled: bool| -> View<()> {
            empty()
                .min_size(60.0, 24.0)
                .background([0.2, 0.4, 0.8, 1.0])
                .enabled(enabled)
        };
        let mut canvas = Canvas::new(view(true));
        let _ = canvas.draw(None);

        let disabled = animations(&canvas.draw(Some(view(false))));
        assert!(
            disabled.iter().any(|a| {
                a.channel == Channel::Opacity
                    && matches!(a.curve, Curve::Spring { .. })
                    && (a.target[0] - meridian_style::DISABLED).abs() < 1e-4
            }),
            "disabling glides opacity to DISABLED: {disabled:?}"
        );

        let reenabled = animations(&canvas.draw(Some(view(true))));
        assert!(
            reenabled.iter().any(|a| {
                a.channel == Channel::Opacity
                    && matches!(a.curve, Curve::Spring { .. })
                    && (a.target[0] - 1.0).abs() < 1e-4
            }),
            "re-enabling glides opacity back to 1.0: {reenabled:?}"
        );
    }

    #[test]
    fn picture_fade_on_load_fades_in_async_arrival_and_skips_first_frame_ready() {
        struct TogglePictures(bool);
        impl super::Pictures for TogglePictures {
            fn picture(
                &mut self,
                _: &std::path::Path,
                _: (f32, f32),
                _: bool,
            ) -> Option<(ImageId, (u32, u32))> {
                self.0.then_some((ImageId(5), (400, 200)))
            }
        }

        let view = || -> View<()> {
            crate::view::picture("/tmp/sample.png")
                .min_size(80.0, 40.0)
                .fade_on_load(Spring::QUICK)
        };
        let mut pics = TogglePictures(false);
        let mut canvas = Canvas::new(view());

        let first = canvas.draw_with_pictures(None, &mut pics);
        assert!(animations(&first).is_empty(), "loading state does not fade");

        pics.0 = true;
        let arrived = canvas.draw_with_pictures(None, &mut pics);
        assert!(
            animations(&arrived).iter().any(|a| {
                a.channel == Channel::Opacity
                    && matches!(a.curve, Curve::Spring { .. })
                    && (a.target[0] - 1.0).abs() < 1e-4
            }),
            "async image arrival fades opacity in: {arrived:?}"
        );

        let mut ready_canvas = Canvas::new(view());
        let ready_first = ready_canvas.draw_with_pictures(None, &mut pics);
        assert!(
            animations(&ready_first).is_empty(),
            "image already ready on first draw does not fade: {ready_first:?}"
        );
    }

    #[test]
    fn stack_slide_glides_entering_and_leaving_children_in_index_direction() {
        let view = |shown: usize| -> View<()> {
            crate::stack(
                shown,
                [
                    empty().min_size(80.0, 40.0).key(0_usize),
                    empty().min_size(80.0, 40.0).key(1_usize),
                ],
            )
            .slide(Spring::SWIFT, crate::Axis::Across)
            .into()
        };
        let mut canvas = Canvas::new(view(0));
        let _ = canvas.draw(None);

        let forward = canvas.draw(Some(view(1)));
        let fwd_translations: Vec<_> = animations(&forward)
            .into_iter()
            .filter(|a| a.channel == Channel::Translation)
            .collect();
        assert!(
            fwd_translations.iter().any(|a| a.target[0] < -1.0),
            "leaving child slides left on forward switch: {fwd_translations:?}"
        );
        assert!(
            fwd_translations.iter().any(|a| a.target[0].abs() < 1e-4),
            "entering child slides into origin on forward switch: {fwd_translations:?}"
        );

        canvas.now += Duration::from_millis(Spring::SWIFT.settled_millis() + 10);
        let _ = canvas.draw(None);

        let backward = canvas.draw(Some(view(0)));
        let back_translations: Vec<_> = animations(&backward)
            .into_iter()
            .filter(|a| a.channel == Channel::Translation)
            .collect();
        assert!(
            back_translations.iter().any(|a| a.target[0] > 1.0),
            "leaving child slides right on backward switch: {back_translations:?}"
        );
        assert!(
            back_translations.iter().any(|a| a.target[0].abs() < 1e-4),
            "entering child slides into origin on backward switch: {back_translations:?}"
        );
    }

    #[test]
    fn toggle_group_slides_thumb_between_selected_choices() {
        let group = |chosen: usize| -> View<()> {
            crate::toggle_group(
                [
                    crate::Toggle::text("Create", ()),
                    crate::Toggle::text("Restore", ()),
                ],
                Some(chosen),
            )
        };
        // Verify toggle_group does not claim spare space in an expanding column or row.
        let mut boxed = Canvas::new(
            crate::column![group(0).key("tg"), empty().expand()]
                .expand()
                .into(),
        );
        boxed.width = 400.0;
        let _ = boxed.draw(None);
        let tg = &boxed.root.children[0];
        assert!(
            tg.place.height < 48.0,
            "toggle_group keeps compact natural height in expanding column, got {}",
            tg.place.height
        );

        let mut canvas = Canvas::new(group(0));
        canvas.width = 240.0;
        let _ = canvas.draw(None);
        let track = &canvas.root.children[0];
        let thumb_h = track.children[0].place.height;
        assert!(
            thumb_h >= 24.0,
            "toggle_group thumb fills segment height without expand(), got {thumb_h}"
        );

        let switched = canvas.draw(Some(group(1)));
        assert!(
            animations(&switched)
                .iter()
                .any(|a| a.channel == Channel::Translation && a.target[0] > 10.0),
            "switching toggle_group slides thumb horizontally: {:?}",
            animations(&switched)
        );
    }

    #[test]
    fn lightbox_fades_scrim_scales_stage_slides_chrome_and_dismisses_on_escape_and_scrim() {
        let with_lightbox = |open: bool| -> View<()> {
            let mut layers: Vec<View<()>> = vec![empty().expand()];
            if open {
                layers.push(
                    crate::lightbox((), empty().min_size(80.0, 60.0))
                        .top(empty().min_size(80.0, 32.0))
                        .bottom(empty().min_size(80.0, 32.0))
                        .into(),
                );
            }
            crate::overlay(layers).into()
        };
        let mut canvas = Canvas::new(with_lightbox(false));
        canvas.width = 400.0;
        let _ = canvas.draw(None);

        // Opening the lightbox runs coordinated opacity, scale, and chrome slide animations.
        let opening = animations(&canvas.draw(Some(with_lightbox(true))));
        assert!(opening.iter().any(|a| a.channel == Channel::Opacity));
        assert!(opening.iter().any(|a| a.channel == Channel::Scale));
        assert!(opening.iter().any(|a| a.channel == Channel::Translation));

        // Escape shortcut dismisses the lightbox.
        let mut focus = crate::focus::Focus::default();
        focus.keyboard(true);
        let escape = crate::Keystroke {
            keysym: crate::view::Keysym::Escape,
            plain: crate::view::Keysym::Escape,
            text: String::new(),
            modifiers: crate::view::Modifiers::default(),
            pressed: true,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        };
        let mut told = Vec::new();
        focus.key(&mut canvas.root, &escape, &mut canvas.typesetter, &mut told);
        assert_eq!(told, vec![()]);

        // Clicking empty scrim space also dismisses the lightbox.
        let mut fingers = crate::input::Fingers::default();
        let mut clicked = Vec::new();
        for input in [
            crate::seat::Input::Down {
                by: crate::Finger::Pointer,
                x: 5.0,
                y: 5.0,
                keys: crate::view::Modifiers::default(),
            },
            crate::seat::Input::Up {
                by: crate::Finger::Pointer,
            },
        ] {
            fingers.take(
                &mut canvas.root,
                &input,
                canvas.now,
                canvas.now,
                &mut clicked,
                &mut Vec::new(),
            );
        }
        assert_eq!(clicked, vec![()]);

        // Removing the lightbox runs coordinated opacity, scale, and translation departures.
        let closing = animations(&canvas.draw(Some(with_lightbox(false))));
        assert!(closing.iter().any(|a| a.channel == Channel::Opacity));
        assert!(closing.iter().any(|a| a.channel == Channel::Scale));
        assert!(closing.iter().any(|a| a.channel == Channel::Translation));
    }

    #[test]
    fn pinned_search_bar_glides_scroll_cut_and_content_on_open_and_close() {
        let view = |open: bool| -> View<()> {
            let rows = (0..6).map(|i| empty().min_size(120.0, 40.0).key(("row", i)));
            crate::scroll(crate::Axis::Down, crate::column(rows))
                .scroll_insets(32.0, 0.0)
                .pinned_header(crate::search_bar(
                    open,
                    crate::search_entry("", "Find", |_| ()),
                ))
                .into()
        };
        let mut canvas = Canvas::new(view(false));
        let _ = canvas.draw(None);
        let cut_id = canvas.root.sent.cut.as_ref().expect("scroll cut").0;
        let content_id = group_of(&canvas.root.children[0]);

        let opened = animations(&canvas.draw(Some(view(true))));
        assert!(
            opened
                .iter()
                .any(|a| a.node == cut_id && a.channel == Channel::Bounds),
            "opening pinned search_bar glides scroll cut clip bounds: {opened:?}"
        );
        assert!(
            opened
                .iter()
                .any(|a| a.node == content_id && a.channel == Channel::Translation),
            "opening pinned search_bar glides scrolled content down: {opened:?}"
        );
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            unreachable!("root is scroll");
        };
        assert!(
            scrolled.covered > 32.0,
            "pinned search_bar expands top covered inset above base_covered"
        );

        canvas.now += Duration::from_millis(Spring::SWIFT.settled_millis() + 10);
        let _ = canvas.draw(None);

        let closed = animations(&canvas.draw(Some(view(false))));
        assert!(
            closed
                .iter()
                .any(|a| a.node == cut_id && a.channel == Channel::Bounds),
            "closing pinned search_bar glides scroll cut clip bounds back: {closed:?}"
        );
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            unreachable!("root is scroll");
        };
        assert_eq!(scrolled.covered, 32.0);
    }

    #[test]
    fn touch_overscroll_damps_past_bounds_and_springs_back_on_release() {
        let rows = (0..10).map(|i| empty().min_size(120.0, 30.0).key(("row", i)));
        let view: View<()> = crate::scroll(crate::Axis::Down, crate::column(rows)).into();
        let mut canvas = Canvas::new(view);
        let _ = canvas.draw(None);

        let mut fingers = crate::input::Fingers::default();
        let touch = crate::Finger::Touch(1);
        let mut told = Vec::new();
        let mut changed = Vec::new();
        let t0 = canvas.now;
        for (dt_ms, input) in [
            (
                0,
                crate::seat::Input::Down {
                    by: touch,
                    x: 50.0,
                    y: 20.0,
                    keys: crate::view::Modifiers::default(),
                },
            ),
            (
                16,
                crate::seat::Input::Moved {
                    by: touch,
                    x: 50.0,
                    y: 40.0,
                },
            ),
            (
                32,
                crate::seat::Input::Moved {
                    by: touch,
                    x: 50.0,
                    y: 120.0,
                },
            ),
        ] {
            let at = t0 + Duration::from_millis(dt_ms);
            fingers.take(&mut canvas.root, &input, at, at, &mut told, &mut changed);
        }

        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            unreachable!("root is scroll");
        };
        assert_eq!(scrolled.offset, 0.0, "logical scroll offset stays clamped");
        assert!(
            scrolled.overscroll < -10.0 && scrolled.overscroll > -96.0,
            "overscroll is damped negative displacement, got {}",
            scrolled.overscroll
        );

        let _ = canvas.draw(None);
        let t_up = t0 + Duration::from_millis(48);
        fingers.take(
            &mut canvas.root,
            &crate::seat::Input::Up { by: touch },
            t_up,
            t_up,
            &mut told,
            &mut changed,
        );
        let Shown::Scroll(scrolled) = &canvas.root.shown else {
            unreachable!("root is scroll");
        };
        assert_eq!(scrolled.overscroll, 0.0);
        assert!(
            matches!(
                scrolled.glide,
                Some(crate::tree::Glide {
                    curve: Curve::Spring { .. },
                    to,
                    ..
                }) if to == 0.0
            ),
            "releasing overscroll starts spring back to clamped offset"
        );
    }

    #[test]
    fn offset_velocity_and_on_settled_carry_velocity_and_deliver_cookie_message() {
        let mut canvas = Canvas::new(empty().min_size(100.0, 40.0).key(1).animate(Spring::SWIFT));
        let _ = canvas.draw(None);

        let dismissed = empty()
            .min_size(100.0, 40.0)
            .key(1)
            .animate(Spring::SWIFT)
            .offset(392.0, 0.0)
            .offset_velocity(850.0, 0.0)
            .opacity(0.0)
            .on_settled(());
        let edits = canvas.draw(Some(dismissed));
        let mut cookies = Vec::new();
        let mut trans_vel = None;
        for edit in &edits {
            if let Edit::Animate(anim) = edit {
                if anim.channel == Channel::Translation {
                    trans_vel = anim.velocity;
                }
                cookies.push((anim.channel, anim.cookie));
            }
        }
        assert_eq!(trans_vel, Some([850.0, 0.0, 0.0, 0.0]));
        assert_eq!(cookies.len(), 2, "both translation and opacity animate");
        let trans_cookie = cookies
            .iter()
            .find_map(|&(ch, c)| (ch == Channel::Translation).then_some(c))
            .expect("translation cookie");
        let opacity_cookie = cookies
            .iter()
            .find_map(|&(ch, c)| (ch == Channel::Opacity).then_some(c))
            .expect("opacity cookie");
        assert_ne!(trans_cookie, 0);
        assert_ne!(opacity_cookie, 0);
        assert_ne!(trans_cookie, opacity_cookie);

        // Settling translation alone (e.g. under reduced motion) must not fire
        // on_settled while opacity is still fading.
        assert!(canvas.settle(trans_cookie).is_empty());
        assert_eq!(canvas.settle(opacity_cookie), [()]);
        // Settling again with the same cookies does not fire a second time.
        assert!(canvas.settle(opacity_cookie).is_empty());
        assert!(canvas.tell_settled().is_empty());

        // Arming on_settled on a node drawn for the first time (no transition
        // starts) must report settled once without leaking the callback.
        let mut never_drawn = Canvas::new(
            empty()
                .min_size(100.0, 40.0)
                .key(2)
                .animate(Spring::SWIFT)
                .offset(392.0, 0.0)
                .opacity(0.0)
                .on_settled(()),
        );
        let _ = never_drawn.draw(None);
        assert_eq!(never_drawn.tell_settled(), [()]);
        // Subsequent redraws with on_settled still attached do not re-fire.
        let _ = never_drawn.draw(None);
        assert!(never_drawn.tell_settled().is_empty());
    }

    #[test]
    fn forget_destroys_focused_entry_caret() {
        let mut tree = Tree::<()>::default();
        let mut canvas = Canvas::new(crate::column![entry("Hello")].into());
        canvas.root.children[0].touched.typing = true;
        for edit in canvas.draw(None) {
            tree.apply(edit, &mut Vec::new()).expect("valid edit");
        }
        let caret_id = canvas.root.children[0]
            .sent
            .caret
            .as_ref()
            .expect("typing entry has a caret")
            .0;
        assert!(tree.get(caret_id).is_ok());

        let edits = canvas.draw(Some(empty()));
        for edit in &edits {
            tree.apply(edit.clone(), &mut Vec::new())
                .expect("valid edit");
        }
        assert!(
            edits.contains(&Edit::Destroy(caret_id)),
            "removing a focused entry must destroy its caret node"
        );
        assert!(
            tree.get(caret_id).is_err(),
            "caret node must not remain in canvas tree"
        );
        assert_eq!(
            tree.len(),
            1,
            "only the empty root group should remain in canvas tree"
        );
    }

    #[test]
    fn forget_destroys_lazy_grid_band_and_dropped_cells() {
        let mut tree = Tree::<()>::default();
        let mut canvas = Canvas::new(
            crate::column![
                crate::scroll(
                    crate::Axis::Down,
                    crate::lazy_grid(2, 100, (80.0, 40.0), |_| empty().background([1.0; 4]))
                        .on_band(|_| ()),
                )
                .expand()
            ]
            .into(),
        );
        for edit in canvas.draw(None) {
            tree.apply(edit, &mut Vec::new()).expect("valid edit");
        }
        if let Shown::LazyGrid(lazy) = &mut canvas.root.children[0].children[0].shown {
            lazy.band = Some(Rect {
                x: 10.0,
                y: 10.0,
                width: 90.0,
                height: 50.0,
            });
        }
        for edit in canvas.draw(None) {
            tree.apply(edit, &mut Vec::new()).expect("valid edit");
        }
        let band_id = canvas.root.children[0].children[0]
            .sent
            .band
            .as_ref()
            .expect("active band node")
            .0;
        if let Shown::Scroll(scrolled) = &mut canvas.root.children[0].shown {
            scrolled.offset = 1000.0;
        }
        canvas
            .root
            .allocate_root(canvas.root.place, &mut canvas.typesetter);
        let dropped_ids: Vec<NodeId> = canvas.root.children[0].children[0]
            .dropped
            .iter()
            .filter_map(|cell| cell.sent.group.as_ref().map(|(id, _)| *id))
            .collect();
        assert!(!dropped_ids.is_empty(), "scrolling moves cells to dropped");

        let edits = canvas.draw(Some(empty()));
        for edit in &edits {
            tree.apply(edit.clone(), &mut Vec::new())
                .expect("valid edit");
        }
        assert!(
            edits.contains(&Edit::Destroy(band_id)),
            "removing a lazy grid must destroy its band node"
        );
        for id in dropped_ids {
            assert!(
                edits.contains(&Edit::Destroy(id)),
                "removing a lazy grid must destroy pending dropped cells"
            );
        }
        assert_eq!(
            tree.len(),
            1,
            "only the empty root group should remain in canvas tree"
        );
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

    #[test]
    fn cancel_transitions_detaches_leaving_stack_child_with_edit_children() {
        let view = |shown: usize| -> View<()> {
            crate::stack(
                shown,
                [
                    empty().min_size(80.0, 40.0).key(0_usize),
                    empty().min_size(80.0, 40.0).key(1_usize),
                ],
            )
            .crossfade(Spring::SWIFT)
            .into()
        };
        let mut canvas = Canvas::new(view(0));
        let _ = canvas.draw(None);
        let _ = canvas.draw(Some(view(1)));

        let root_group = group_of(&canvas.root);
        let leaving_id = group_of(&canvas.root.children[0]);
        let active_id = group_of(&canvas.root.children[1]);
        assert_eq!(canvas.root.sent.children, [leaving_id, active_id]);
        assert!(canvas.root.children[0].leaving.is_some());

        let edits = draw_scheme_switch(&mut canvas);
        let sent_children = edits.iter().rev().find_map(|edit| match edit {
            Edit::Children { group, children } if *group == root_group => Some(children.clone()),
            _ => None,
        });
        assert_eq!(
            sent_children,
            Some(vec![active_id]),
            "scheme switch must emit Edit::Children detaching the leaving stack child: {edits:?}"
        );
        assert_eq!(canvas.root.sent.children, [active_id]);
        assert!(canvas.root.children[0].leaving.is_none());
    }

    #[test]
    fn cancel_transitions_detaches_leaving_child_of_clipped_stack() {
        let view = |shown: usize| -> View<()> {
            crate::stack(
                shown,
                [
                    empty().min_size(80.0, 40.0).key(0_usize),
                    empty().min_size(80.0, 40.0).key(1_usize),
                ],
            )
            .clip()
            .box_shadow(BoxShadow {
                offset: Point { x: 0.0, y: 2.0 },
                blur: 8.0,
                spread: 0.0,
                color: [0.0, 0.0, 0.0, 0.3],
                inset: false,
            })
            .slide(Spring::SWIFT, crate::Axis::Across)
            .into()
        };
        let mut canvas = Canvas::new(view(0));
        let _ = canvas.draw(None);
        let _ = canvas.draw(Some(view(1)));

        let cut_group = canvas.root.sent.cut.as_ref().expect("clipped cut group").0;
        let leaving_id = group_of(&canvas.root.children[0]);
        let active_id = group_of(&canvas.root.children[1]);
        assert_eq!(canvas.root.sent.cut_children, [leaving_id, active_id]);
        assert!(canvas.root.children[0].leaving.is_some());

        let edits = draw_scheme_switch(&mut canvas);
        let sent_children = edits.iter().rev().find_map(|edit| match edit {
            Edit::Children { group, children } if *group == cut_group => Some(children.clone()),
            _ => None,
        });
        assert_eq!(
            sent_children,
            Some(vec![active_id]),
            "scheme switch must emit Edit::Children on the clipped cut group: {edits:?}"
        );
        assert_eq!(canvas.root.sent.cut_children, [active_id]);
        assert!(canvas.root.children[0].leaving.is_none());
    }

    fn drop_target_canvas(style: &meridian_style::Style) -> Canvas {
        use crate::{WidgetInput, view::DragData};

        const IDLE_BG: [f32; 4] = [0.1, 0.1, 0.1, 1.0];
        const HOVER_BG: [f32; 4] = [0.2, 0.2, 0.2, 1.0];
        const DROP_BG: [f32; 4] = [0.0, 0.4, 0.8, 1.0];
        const IDLE_BORDER: [f32; 4] = [0.3, 0.3, 0.3, 1.0];
        const DROP_BORDER: [f32; 4] = [0.0, 0.6, 1.0, 1.0];

        let view: View<()> = crate::row![
            empty()
                .min_size(100.0, 100.0)
                .background(IDLE_BG)
                .hover_background(HOVER_BG)
                .border(1.0, IDLE_BORDER)
                .drop_background(DROP_BG)
                .drop_border(2.0, DROP_BORDER)
                .radius(8.0)
                .on_drop(|event| (event.carried == DragData::Files).then_some(())),
            empty()
                .min_size(100.0, 100.0)
                .drop_background(crate::paint::ACCENT_SOFT)
                .drop_border(2.0, crate::paint::ACCENT)
                .on_drop(|event| matches!(event.carried, DragData::Text(_)).then_some(())),
        ]
        .into();
        let mut canvas = Canvas::new(view.styled_in(style));
        let _ = canvas.draw(None);
        canvas
    }

    fn carry_step(
        canvas: &mut Canvas,
        fingers: &mut crate::input::Fingers,
        now: Instant,
        x: f32,
        carried: crate::view::DragData,
        phase: crate::view::DropPhase,
    ) -> Vec<Edit> {
        let over = crate::view::Carry {
            carried,
            phase,
            action: crate::view::DropAction::Copy,
            x,
            y: 50.0,
        };
        let _ = fingers.carried(&canvas.root, &over, now, &mut Vec::new());
        fingers.mark(&mut canvas.root);
        canvas.draw(None)
    }

    fn background_rect(node: &Node<()>) -> Option<meridian_canvas::Rectangle> {
        match &node.sent.background {
            Some((_, NodeData::Rectangle(rect))) => Some(*rect),
            _ => None,
        }
    }

    #[test]
    fn drop_target_hover_visuals_activate_only_for_accepted_drags() {
        use crate::{
            input::Fingers,
            view::{DragData, DropPhase},
        };

        const IDLE_BG: [f32; 4] = [0.1, 0.1, 0.1, 1.0];
        const DROP_BG: [f32; 4] = [0.0, 0.4, 0.8, 1.0];
        const IDLE_BORDER: [f32; 4] = [0.3, 0.3, 0.3, 1.0];
        const DROP_BORDER: [f32; 4] = [0.0, 0.6, 1.0, 1.0];

        let style = meridian_style::Style::new(meridian_style::Choices::default());
        let mut canvas = drop_target_canvas(&style);
        let mut fingers = Fingers::default();
        let now = Instant::now();

        let idle0 = background_rect(&canvas.root.children[0]).expect("target 0 idle background");
        assert_eq!(idle0.color, IDLE_BG);
        assert_eq!(
            idle0.border.map(|b| (b.width, b.color)),
            Some((1.0, IDLE_BORDER))
        );
        assert!(background_rect(&canvas.root.children[1]).is_none());

        let edits = carry_step(
            &mut canvas,
            &mut fingers,
            now,
            20.0,
            DragData::Files,
            DropPhase::Over,
        );
        assert!(
            edits.iter().any(|edit| matches!(edit, Edit::Node { .. })),
            "entering an accepted drop target must emit draw edits without rebuilding view()"
        );
        let active0 = background_rect(&canvas.root.children[0]).expect("target 0 drop background");
        assert_eq!(
            active0.color, DROP_BG,
            "drop_background overrides idle and hover fill"
        );
        assert_eq!(
            active0.border.map(|b| (b.width, b.color)),
            Some((2.0, DROP_BORDER)),
            "drop_border overrides idle border"
        );
        assert!(background_rect(&canvas.root.children[1]).is_none());

        let _ = carry_step(
            &mut canvas,
            &mut fingers,
            now,
            20.0,
            DragData::Text(None),
            DropPhase::Over,
        );
        let rejected0 = background_rect(&canvas.root.children[0]).expect("target 0 restored idle");
        assert_eq!(rejected0.color, IDLE_BG);
        assert_eq!(
            rejected0.border.map(|b| (b.width, b.color)),
            Some((1.0, IDLE_BORDER))
        );
    }

    #[test]
    fn drop_target_hover_visuals_clear_on_leave_drop_switch_and_cancel() {
        use crate::{
            input::Fingers,
            seat::Input,
            view::{DragData, DropData, DropPhase},
        };

        const IDLE_BG: [f32; 4] = [0.1, 0.1, 0.1, 1.0];
        const DROP_BG: [f32; 4] = [0.0, 0.4, 0.8, 1.0];
        const IDLE_BORDER: [f32; 4] = [0.3, 0.3, 0.3, 1.0];

        let style = meridian_style::Style::new(meridian_style::Choices::default());
        let mut canvas = drop_target_canvas(&style);
        let mut fingers = Fingers::default();
        let now = Instant::now();

        let _ = carry_step(
            &mut canvas,
            &mut fingers,
            now,
            150.0,
            DragData::Text(None),
            DropPhase::Over,
        );
        let active1 = background_rect(&canvas.root.children[1]).expect("target 1 drop background");
        assert_eq!(active1.color, style.accent.soft);
        assert_eq!(
            active1.border.map(|b| (b.width, b.color)),
            Some((2.0, style.accent.background))
        );

        let _ = carry_step(
            &mut canvas,
            &mut fingers,
            now,
            150.0,
            DragData::Text(None),
            DropPhase::Left,
        );
        assert!(
            background_rect(&canvas.root.children[1]).is_none(),
            "DropPhase::Left must clear drop styling"
        );

        let _ = carry_step(
            &mut canvas,
            &mut fingers,
            now,
            150.0,
            DragData::Text(None),
            DropPhase::Over,
        );
        assert!(background_rect(&canvas.root.children[1]).is_some());
        let _ = carry_step(
            &mut canvas,
            &mut fingers,
            now,
            150.0,
            DragData::Text(None),
            DropPhase::Dropped(DropData::Text("hi".to_owned())),
        );
        assert!(
            background_rect(&canvas.root.children[1]).is_none(),
            "DropPhase::Dropped must clear drop styling"
        );

        let _ = carry_step(
            &mut canvas,
            &mut fingers,
            now,
            20.0,
            DragData::Files,
            DropPhase::Over,
        );
        assert_eq!(
            background_rect(&canvas.root.children[0])
                .expect("active0")
                .color,
            DROP_BG
        );
        fingers.take(
            &mut canvas.root,
            &Input::Cancelled,
            now,
            now,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        fingers.mark(&mut canvas.root);
        let _ = canvas.draw(None);
        let cancelled0 = background_rect(&canvas.root.children[0]).expect("cancelled0");
        assert_eq!(
            cancelled0.color, IDLE_BG,
            "Input::Cancelled must clear drop styling"
        );
        assert_eq!(
            cancelled0.border.map(|b| (b.width, b.color)),
            Some((1.0, IDLE_BORDER))
        );
    }
}
