//! The views a component last described, kept: where each was laid out
//! and what it was sent to the compositor as, so that a new description
//! changes only what differs.

use std::{
    any::Any,
    collections::VecDeque,
    panic::Location,
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_canvas::{Curve, Driver, Motion, NodeData, NodeId, Point};
use meridian_motion::Spring;
use meridian_text::{Font, Set};

use crate::{
    draw::DrawnFrom,
    entry::Field,
    view::{
        Alternate, Axis, Handlers, Icon, Key, Kind, Label, Layout, Leap, Look, Path, Pictured,
        Placed, PopoverOptions, ScrollTo, Side, Slide, View, Wave, When,
    },
};

pub(crate) type Measured = (Axis, Option<f32>, u32, (f32, f32));

pub(crate) type Build<M> = Rc<dyn Fn(usize) -> View<M>>;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Place {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

pub(crate) enum Shown<M> {
    Boxed {
        axis: Axis,
        spacing: f32,
        homogeneous: bool,
    },
    Overlay,
    Centred,
    Grid {
        spacing: [f32; 2],
        homogeneous: [bool; 2],
    },
    Columns {
        count: usize,
        spacing: [f32; 2],
    },
    Stack {
        shown: Key,
        narrow: Option<f32>,
        crossfade: Option<Spring>,
    },
    Scroll(Scrolled),
    LazyGrid(Box<Lazy<M>>),
    Label(Box<Text>),
    Icon(Icon),
    Picture(Pictured),
    Spinner,
    Path(Path),
    Marquee(f32),
    Entry(Box<Field>),
    Empty,
}

impl<M> Shown<M> {
    pub(crate) fn shows(&self, child: &Node<M>) -> bool {
        match self {
            _ if child.left_out => false,
            Self::Stack { shown, .. } => child.key == Some(*shown),
            _ => true,
        }
    }

    fn lays_out_as(&self, other: &Self) -> bool {
        let bits = |values: &[f32]| {
            values
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>()
        };
        match (self, other) {
            (
                Self::Boxed {
                    axis,
                    spacing,
                    homogeneous,
                },
                Self::Boxed {
                    axis: other_axis,
                    spacing: other_spacing,
                    homogeneous: other_homogeneous,
                },
            ) => {
                axis == other_axis
                    && spacing.to_bits() == other_spacing.to_bits()
                    && homogeneous == other_homogeneous
            }
            (
                Self::Grid {
                    spacing,
                    homogeneous,
                },
                Self::Grid {
                    spacing: other_spacing,
                    homogeneous: other_homogeneous,
                },
            ) => bits(spacing) == bits(other_spacing) && homogeneous == other_homogeneous,
            (
                Self::Columns { count, spacing },
                Self::Columns {
                    count: other_count,
                    spacing: other_spacing,
                },
            ) => count == other_count && bits(spacing) == bits(other_spacing),
            (Self::Icon(icon), Self::Icon(other)) => icon.size.to_bits() == other.size.to_bits(),
            (Self::Scroll(scrolled), Self::Scroll(other)) => scrolled.axis == other.axis,
            (Self::Marquee(widest), Self::Marquee(other)) => widest.to_bits() == other.to_bits(),
            (Self::LazyGrid(lazy), Self::LazyGrid(other)) => lazy.lays_out_as(other),
            (Self::Stack { narrow, .. }, Self::Stack { narrow: other, .. }) => {
                narrow.map(f32::to_bits) == other.map(f32::to_bits)
            }
            (Self::Overlay, Self::Overlay)
            | (Self::Centred, Self::Centred)
            | (Self::Entry(_), Self::Entry(_))
            | (Self::Picture(_), Self::Picture(_))
            | (Self::Spinner, Self::Spinner)
            | (Self::Path(_), Self::Path(_))
            | (Self::Empty, Self::Empty) => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Scrolled {
    pub(crate) axis: Axis,
    pub(crate) offset: f32,
    pub(crate) most: f32,
    pub(crate) laid: f32,
    pub(crate) glide: Option<Glide>,
    pub(crate) grows: Option<f32>,
    pub(crate) told: Option<f32>,
    pub(crate) paged: Option<Paged>,
    pub(crate) bar: Bar,
    pub(crate) bar_ends: (f32, f32),
    pub(crate) covered: f32,
}

/// How long a scroll view's bar stays after its content stops moving, or
/// after the pointer leaves it.
pub(crate) const BAR_REST: Duration = Duration::from_secs(1);
pub(crate) const BAR_SLIM: f32 = 3.0;
pub(crate) const BAR_WIDE: f32 = 8.0;
/// How far the thumb keeps from the view's edges, and further from its
/// ends unless told otherwise, clear of the rounded corners of what the
/// view is in.
pub(crate) const BAR_ROOM: f32 = 3.0;
pub(crate) const BAR_ENDS: f32 = 12.0;
/// The shortest and longest its thumb gets: as long as the share of its
/// content that shows, kept short.
const BAR_SHORTEST: f32 = 32.0;
const BAR_LONGEST: f32 = 64.0;
pub(crate) const BAR_REACH: f32 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Bar {
    /// Until when it shows since the wheel, a touchpad or the pointer last
    /// moved its content: fingers scroll with no bar.
    pub(crate) until: Option<Instant>,
    pub(crate) gliding: bool,
    pub(crate) hovered: bool,
    pub(crate) held: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Paged {
    pub(crate) asked: usize,
    pub(crate) turning: bool,
    pub(crate) page: usize,
    pub(crate) told: usize,
    pub(crate) laid: bool,
    pub(crate) held: bool,
    pub(crate) notched: f32,
}

impl Scrolled {
    fn new(
        axis: Axis,
        grows: Option<f32>,
        paged: Option<usize>,
        (bar_ends, covered): ((f32, f32), f32),
    ) -> Self {
        Self {
            axis,
            offset: 0.0,
            most: 0.0,
            laid: 0.0,
            glide: None,
            grows,
            told: None,
            paged: paged.map(|asked| Paged {
                asked,
                turning: true,
                page: asked,
                told: asked,
                laid: false,
                held: false,
                notched: 0.0,
            }),
            bar: Bar::default(),
            bar_ends,
            covered,
        }
    }

    pub(crate) fn has_bar(&self) -> bool {
        self.paged.is_none() && self.most > 0.0
    }

    pub(crate) fn bar_shows(&self) -> bool {
        let bar = &self.bar;
        self.has_bar() && (bar.until.is_some() || bar.hovered || bar.held)
    }

    pub(crate) fn thumb(&self, shown: f32, offset: f32) -> (f32, f32) {
        let (start, track) = self.track(shown);
        let length = (track * shown / (shown + self.most).max(1.0))
            .clamp(BAR_SHORTEST, BAR_LONGEST)
            .min(track);
        let along = if self.most > 0.0 {
            (offset / self.most).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (start + (track - length) * along, length)
    }

    fn track(&self, shown: f32) -> (f32, f32) {
        let (start, end) = (BAR_ROOM + self.bar_ends.0, BAR_ROOM + self.bar_ends.1);
        (start, (shown - start - end).max(0.0))
    }

    pub(crate) fn thumb_ratio(&self, shown: f32) -> f32 {
        if self.most <= 0.0 {
            return 0.0;
        }
        let (_, length) = self.thumb(shown, 0.0);
        (self.track(shown).1 - length).max(0.0) / self.most
    }

    pub(crate) fn on_bar(
        &self,
        (width, height): (f32, f32),
        (x, y): (f32, f32),
        thumb: bool,
    ) -> bool {
        let (across, along, thick, shown) = match self.axis {
            Axis::Down => (x, y, width, height),
            Axis::Across => (y, x, height, width),
        };
        if !self.has_bar()
            || across < thick - BAR_REACH
            || across >= thick
            || along < 0.0
            || along >= shown
        {
            return false;
        }
        if !thumb {
            return true;
        }
        let (start, length) = self.thumb(shown, self.offset);
        self.bar_shows() && along >= start - BAR_ROOM && along < start + length + BAR_ROOM
    }

    pub(crate) fn stop(&mut self, now: Instant) {
        if let Some(glide) = self.glide.take() {
            self.offset = glide.at(now);
        }
    }

    pub(crate) fn glide_to(&mut self, to: f32, velocity: Option<f32>, now: Instant) {
        let from = self.glide.map_or(self.offset, |glide| glide.at(now));
        self.glide = Some(Glide {
            from,
            to,
            velocity,
            curve: Curve::Spring {
                response: Spring::SMOOTH.response as f32,
            },
            since: now,
            cookie: None,
        });
        self.offset = to;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Glide {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) velocity: Option<f32>,
    pub(crate) curve: Curve,
    pub(crate) since: Instant,
    pub(crate) cookie: Option<u32>,
}

impl Glide {
    pub(crate) fn at(&self, now: Instant) -> f32 {
        let animation = meridian_canvas::Animation {
            node: NodeId(std::num::NonZeroU32::MIN),
            channel: meridian_canvas::Channel::Opacity,
            target: [self.to, 0.0, 0.0, 0.0],
            velocity: self.velocity.map(|velocity| [velocity, 0.0, 0.0, 0.0]),
            curve: self.curve,
            cookie: 0,
        };
        Motion::new(
            &animation,
            [self.from, 0.0, 0.0, 0.0],
            [0.0; 4],
            self.since,
            1.0,
        )
        .value(now)[0]
    }

    pub(crate) fn span(&self) -> (f32, f32) {
        (self.from.min(self.to), self.from.max(self.to))
    }
}

pub(crate) struct Lazy<M> {
    pub(crate) columns: usize,
    pub(crate) fit: Option<(usize, usize)>,
    pub(crate) laid_columns: usize,
    pub(crate) scroll_to: Option<(Key, ScrollTo)>,
    pub(crate) scrolled: Option<Key>,
    pub(crate) count: usize,
    pub(crate) cell: [f32; 2],
    pub(crate) spacing: [f32; 2],
    pub(crate) build: Build<M>,
    pub(crate) built: Vec<usize>,
    pub(crate) rebuild: bool,
}

impl<M> Lazy<M> {
    pub(crate) fn columns_in(&self, width: Option<f32>) -> usize {
        match (self.fit, width) {
            (Some((least, most)), Some(width)) => {
                let [cell, spacing] = [self.cell[0], self.spacing[0]];
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a count of columns, never negative"
                )]
                let fits = ((width + spacing) / (cell + spacing)).floor().max(0.0) as usize;
                fits.clamp(least, most)
            }
            (Some((least, _)), None) => least,
            (None, _) => self.columns,
        }
    }

    pub(crate) fn cell_width(&self, width: f32, columns: usize) -> f32 {
        if self.fit.is_none() {
            return self.cell[0];
        }
        let gaps = columns.saturating_sub(1) as f32 * self.spacing[0];
        ((width - gaps) / columns.max(1) as f32).max(0.0)
    }

    fn lays_out_as(&self, other: &Self) -> bool {
        let bits = |values: [f32; 2]| values.map(f32::to_bits);
        self.columns == other.columns
            && self.fit == other.fit
            && self.count == other.count
            && bits(self.cell) == bits(other.cell)
            && bits(self.spacing) == bits(other.spacing)
    }
}

pub(crate) struct Text {
    pub(crate) label: Label,
    pub(crate) font: Font,
    pub(crate) whole: Option<Set>,
    pub(crate) fitted: Option<(f32, Set)>,
}

#[derive(Default)]
pub(crate) struct Sent {
    pub(crate) group: Option<(NodeId, NodeData)>,
    pub(crate) shadow: Option<(NodeId, NodeData)>,
    pub(crate) glass: Option<(NodeId, NodeData)>,
    pub(crate) background: Option<(NodeId, NodeData)>,
    pub(crate) content: Vec<(NodeId, NodeData)>,
    pub(crate) ring: Option<(NodeId, NodeData)>,
    pub(crate) children: Vec<NodeId>,
    pub(crate) cut: Option<(NodeId, NodeData)>,
    pub(crate) cut_children: Vec<NodeId>,
    pub(crate) bar: SentBar,
    pub(crate) refusals: u32,
    pub(crate) leap: Option<Leap>,
    pub(crate) wave: Option<Wave>,
    pub(crate) slide: Option<Slide>,
    pub(crate) arrival: Option<Key>,
    pub(crate) transition: Option<(Key, Option<std::time::Instant>)>,
    pub(crate) sunk: bool,
    pub(crate) pulse: Option<[f32; 4]>,
    pub(crate) drive: Option<Drive>,
    pub(crate) listed: bool,
    pub(crate) drawn_from: Option<DrawnFrom>,
}

#[derive(Default)]
pub(crate) struct SentBar {
    pub(crate) group: Option<(NodeId, NodeData)>,
    pub(crate) glass: Option<(NodeId, NodeData)>,
    pub(crate) fill: Option<(NodeId, NodeData)>,
    pub(crate) children: Vec<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Drive {
    pub(crate) by: Driver,
    pub(crate) until: f32,
    pub(crate) from: [[f32; 4]; 3],
    pub(crate) to: [[f32; 4]; 3],
}

/// What a view or one in it holds that a walk of the tree each frame
/// looks for, so that the walk goes only where it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Holds {
    pub(crate) asks: bool,
    pub(crate) anchors: bool,
    pub(crate) seeks: bool,
    pub(crate) breaks: bool,
    pub(crate) focus_shaped: bool,
    pub(crate) held_scaled: bool,
    pub(crate) expires: bool,
}

impl Holds {
    fn with(self, other: Self) -> Self {
        Self {
            asks: self.asks || other.asks,
            anchors: self.anchors || other.anchors,
            seeks: self.seeks || other.seeks,
            breaks: self.breaks || other.breaks,
            focus_shaped: self.focus_shaped || other.focus_shaped,
            held_scaled: self.held_scaled || other.held_scaled,
            expires: self.expires || other.expires,
        }
    }
}

pub(crate) struct Shapes {
    pub(crate) when: When,
    pub(crate) other: (Layout, Look),
    pub(crate) taken: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Touched {
    pub(crate) hovered: bool,
    pub(crate) pressed: bool,
    pub(crate) held: bool,
    pub(crate) focused: bool,
    pub(crate) typing: bool,
    pub(crate) holds_focus: bool,
}

const TOOLTIP_GAP: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rest {
    Since(Instant),
    Long,
    Pressed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expiry {
    At(Instant),
    Held,
}

pub(crate) struct Popover<M> {
    pub(crate) side: Side,
    pub(crate) options: PopoverOptions<M>,
    pub(crate) root: Node<M>,
    /// Taken from it since it was last drawn.
    pub(crate) gone: Vec<Node<M>>,
}

impl<M> Popover<M> {
    fn new(popover: crate::view::Popover<M>, options: PopoverOptions<M>) -> Box<Self> {
        let mut root = Node::new(*popover.root);
        root.arrived();
        Box::new(Self {
            side: popover.side,
            options,
            root,
            gone: Vec::new(),
        })
    }

    pub(crate) fn tooltip(view: View<M>) -> Box<Self> {
        Box::new(Self {
            side: Side::Bottom,
            options: PopoverOptions {
                gap: TOOLTIP_GAP,
                passive: true,
                ..PopoverOptions::default()
            },
            root: Node::new(view),
            gone: Vec::new(),
        })
    }
}

pub(crate) struct Departing<M> {
    pub(crate) at: usize,
    pub(crate) spring: Spring,
    pub(crate) node: Node<M>,
    pub(crate) cookie: Option<u32>,
    pub(crate) shift: Point,
}

pub(crate) struct Node<M> {
    pub(crate) key: Option<Key>,
    pub(crate) site: &'static Location<'static>,
    pub(crate) shown: Shown<M>,
    pub(crate) layout: Layout,
    pub(crate) look: Look,
    pub(crate) handlers: Handlers<M>,
    pub(crate) children: Vec<Node<M>>,
    pub(crate) place: Place,
    pub(crate) touched: Touched,
    pub(crate) focus_asked: bool,
    pub(crate) reveal: bool,
    pub(crate) revealed: bool,
    pub(crate) sent: Sent,
    pub(crate) leaving: Option<u32>,
    pub(crate) departing: Vec<Departing<M>>,
    pub(crate) popover: Option<Box<Popover<M>>>,
    pub(crate) closed_popover: Option<Box<Popover<M>>>,
    pub(crate) tooltip: Option<Box<Popover<M>>>,
    pub(crate) rest: Option<Rest>,
    pub(crate) expiry: Option<Expiry>,
    pub(crate) window: Option<(Axis, f32, f32)>,
    pub(crate) cut_spring: Option<Spring>,
    pub(crate) stuck: Option<meridian_canvas::Sticky>,
    pub(crate) glide: Option<(Curve, Option<[f32; 4]>, u32)>,
    /// A lazy grid's cells let go of since it was last drawn.
    pub(crate) dropped: Vec<Node<M>>,
    /// Its measures since it or what is in it last changed, the surface's
    /// width 0 where no view in it is shaped by that.
    pub(crate) measured: Vec<Measured>,
    pub(crate) laid_in: Option<[u32; 3]>,
    pub(crate) restless: bool,
    pub(crate) touched_within: bool,
    pub(crate) holds: Holds,
    pub(crate) shapes: Option<Box<Shapes>>,
    pub(crate) told_size: Option<(f32, f32)>,
    pub(crate) left_out: bool,
    pub(crate) told_left_out: Option<Vec<usize>>,
    pub(crate) told_past: Option<bool>,
    pub(crate) told_place: Option<Placed>,
    pub(crate) slide: Option<Slide>,
    pub(crate) kept: Option<Box<dyn Any>>,
}

fn sort<M>(kind: &Kind<M>) -> u8 {
    match kind {
        Kind::Boxed(_) => 0,
        // A kept view is kept as the overlay of what it makes, as a view
        // made in the style shows.
        Kind::Overlay(_) | Kind::Kept(_) | Kind::Styled(_) => 1,
        Kind::Label(_) => 2,
        Kind::Empty => 3,
        Kind::Grid(_) => 4,
        Kind::Stack(_) => 5,
        Kind::Icon(_) => 6,
        Kind::Scroll(..) => 7,
        Kind::LazyGrid(_) => 8,
        Kind::Entry(_) => 9,
        Kind::Picture(_) => 10,
        Kind::Spinner => 11,
        Kind::Path(_) => 12,
        Kind::Marquee(..) => 13,
        Kind::Centred(_) => 14,
        Kind::Columns(_) => 15,
    }
}

fn same_site(a: &Location<'static>, b: &Location<'static>) -> bool {
    std::ptr::eq(a, b) || a.line() == b.line() && a.column() == b.column() && a.file() == b.file()
}

/// Which of `nodes` each of `views` takes on, if any: the one of its kind
/// with its key; without a key, the next of its kind made where it was
/// made, so a sibling coming or going before it moves nothing onto it;
/// else, for a view made somewhere new, the one in its place, as one
/// branch of an `if` changes into the other.
fn matched<M>(nodes: &[Node<M>], views: &[View<M>]) -> Vec<Option<usize>> {
    let mut claimed = vec![false; nodes.len()];
    let mut made: Vec<(&'static Location<'static>, u8, VecDeque<usize>)> = Vec::new();
    for (at, node) in nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.key.is_none())
    {
        let sort = node.sort();
        match made
            .iter_mut()
            .find(|(site, made, _)| *made == sort && same_site(site, node.site))
        {
            Some((_, _, ats)) => ats.push_back(at),
            None => made.push((node.site, sort, VecDeque::from([at]))),
        }
    }
    let mut found: Vec<Option<usize>> = views
        .iter()
        .map(|view| {
            let sort = sort(&view.kind);
            let found = match view.key {
                Some(key) => (0..nodes.len()).find(|&at| {
                    !claimed[at] && nodes[at].key == Some(key) && nodes[at].sort() == sort
                }),
                None => made
                    .iter_mut()
                    .find(|(site, made, _)| *made == sort && same_site(site, view.site))
                    .and_then(|(_, _, ats)| ats.pop_front()),
            };
            if let Some(at) = found {
                claimed[at] = true;
            }
            found
        })
        .collect();
    for (at, view) in views.iter().enumerate() {
        if found[at].is_some() || view.key.is_some() || claimed.get(at) != Some(&false) {
            continue;
        }
        if nodes[at].key.is_none() && nodes[at].sort() == sort(&view.kind) {
            found[at] = Some(at);
            claimed[at] = true;
        }
    }
    found
}

impl<M> Node<M> {
    fn sort(&self) -> u8 {
        match self.shown {
            Shown::Boxed { .. } => 0,
            Shown::Overlay => 1,
            Shown::Label(_) => 2,
            Shown::Empty => 3,
            Shown::Grid { .. } => 4,
            Shown::Stack { .. } => 5,
            Shown::Icon(_) => 6,
            Shown::Scroll(_) => 7,
            Shown::LazyGrid(_) => 8,
            Shown::Entry(_) => 9,
            Shown::Picture(_) => 10,
            Shown::Spinner => 11,
            Shown::Path(_) => 12,
            Shown::Marquee(_) => 13,
            Shown::Centred => 14,
            Shown::Columns { .. } => 15,
        }
    }

    pub(crate) fn focusable(&self) -> bool {
        self.handlers
            .focusable
            .unwrap_or(self.handlers.pressable() || matches!(self.shown, Shown::Entry(_)))
    }

    pub(crate) fn tell_laid_out(&mut self, told: &mut Vec<M>) {
        self.tell_laid_out_in(told, (0.0, 0.0));
    }

    fn tell_laid_out_in(&mut self, told: &mut Vec<M>, origin: (f32, f32)) {
        let place = Placed {
            x: origin.0 + self.place.x,
            y: origin.1 + self.place.y,
            width: self.place.width,
            height: self.place.height,
        };
        if let Some(placed) = &self.handlers.placed
            && self.told_place != Some(place)
        {
            self.told_place = Some(place);
            told.push(placed(place));
        }
        let size = (self.place.width, self.place.height);
        if let Some(sized) = &self.handlers.sized
            && self.told_size != Some(size)
        {
            self.told_size = Some(size);
            told.push(sized(size.0, size.1));
        }
        if let Some(left_out) = &self.handlers.left_out {
            let left: Vec<usize> = self
                .children
                .iter()
                .enumerate()
                .filter(|(_, child)| child.left_out && !child.layout.for_left_out)
                .map(|(at, _)| at)
                .collect();
            if self.told_left_out.as_ref() != Some(&left) {
                told.push(left_out(left.clone()));
                self.told_left_out = Some(left);
            }
        }
        if let (Shown::Scroll(scrolled), Some(scrolled_to)) =
            (&mut self.shown, &self.handlers.scrolled)
            && scrolled.told.map(f32::to_bits) != Some(scrolled.offset.to_bits())
        {
            scrolled.told = Some(scrolled.offset);
            told.push(scrolled_to(scrolled.offset));
        }
        if let (Shown::Scroll(scrolled), Some((at, past))) =
            (&self.shown, &self.handlers.scrolled_past)
        {
            let beyond = scrolled.offset > *at;
            if self.told_past != Some(beyond) {
                self.told_past = Some(beyond);
                told.push(past(beyond));
            }
        }
        if let (
            Shown::Scroll(Scrolled {
                paged: Some(paged), ..
            }),
            Some(turned),
        ) = (&mut self.shown, &self.handlers.turned)
            && paged.told != paged.page
        {
            paged.told = paged.page;
            told.push(turned(paged.page));
        }
        for child in &mut self.children {
            child.tell_laid_out_in(told, (place.x, place.y));
        }
        if let Some(popover) = &mut self.popover {
            popover.root.tell_laid_out(told);
        }
    }

    pub(crate) fn new(view: View<M>) -> Self {
        let (kind, kept) = match view.kind {
            Kind::Kept(making) => {
                let (made, kept) = making.make();
                (Kind::Overlay(vec![made]), Some(kept))
            }
            kind => (kind, None),
        };
        let (shown, children) = split(kind);
        let left_out = view.layout.for_left_out;
        let shapes = view.alternate.map(|alternate| {
            Box::new(Shapes {
                when: alternate.when,
                other: (alternate.layout, alternate.look),
                taken: false,
            })
        });
        let mut node = Self {
            key: view.key,
            site: view.site,
            shown,
            layout: view.layout,
            look: view.look,
            shapes,
            handlers: view.handlers,
            children: children.into_iter().map(Self::new).collect(),
            place: Place::default(),
            touched: Touched::default(),
            focus_asked: false,
            reveal: false,
            revealed: false,
            sent: Sent::default(),
            leaving: None,
            departing: Vec::new(),
            popover: None,
            closed_popover: None,
            tooltip: None,
            rest: None,
            expiry: None,
            window: None,
            cut_spring: None,
            stuck: None,
            glide: None,
            dropped: Vec::new(),
            measured: Vec::new(),
            laid_in: None,
            restless: false,
            touched_within: false,
            holds: Holds::default(),
            told_size: None,
            left_out,
            told_left_out: None,
            told_past: None,
            told_place: None,
            slide: None,
            kept,
        };
        if let Some((key, _)) = node.handlers.reveals {
            node.reveal_keyed(key);
        }
        node.repopover(view.popover, view.popover_options);
        node.expiry = node
            .handlers
            .expires
            .as_ref()
            .map(|(after, _)| Expiry::At(Instant::now() + *after));
        node.sum();
        node
    }

    fn holds_itself(&self) -> Holds {
        let seeks = self.reveal
            || self.revealed
            || matches!(&self.shown, Shown::LazyGrid(lazy)
                if lazy.scroll_to.is_some_and(|(generation, _)| lazy.scrolled != Some(generation)));
        Holds {
            asks: self.focus_asked,
            anchors: self.popover.is_some() || self.tooltip.is_some(),
            seeks,
            breaks: matches!(self.shape_when(), Some(When::Below(_)))
                || matches!(
                    self.shown,
                    Shown::Stack {
                        narrow: Some(_),
                        ..
                    }
                ),
            focus_shaped: self.shape_when() == Some(When::FocusInParent),
            held_scaled: self.look.held_scale.is_some(),
            expires: self.expiry.is_some(),
        }
    }

    fn shape_when(&self) -> Option<When> {
        self.shapes.as_ref().map(|shapes| shapes.when)
    }

    pub(crate) fn swap_shape(&mut self) {
        let Some(shapes) = &mut self.shapes else {
            return;
        };
        std::mem::swap(&mut self.layout, &mut shapes.other.0);
        std::mem::swap(&mut self.look, &mut shapes.other.1);
        shapes.taken = !shapes.taken;
        self.measured.clear();
        self.laid_in = None;
        self.sent.drawn_from = None;
    }

    pub(crate) fn sum(&mut self) {
        self.holds = self
            .children
            .iter()
            .fold(self.holds_itself(), |holds, child| holds.with(child.holds));
    }

    #[cfg(debug_assertions)]
    pub(crate) fn sums_cover(&self) -> bool {
        let afresh = self
            .children
            .iter()
            .fold(self.holds_itself(), |holds, child| holds.with(child.holds));
        let covers = |kept: bool, held: bool| kept || !held;
        covers(self.holds.asks, afresh.asks)
            && covers(self.holds.anchors, afresh.anchors)
            && covers(self.holds.seeks, afresh.seeks)
            && self.children.iter().all(Self::sums_cover)
    }

    pub(crate) fn ask_focus_keyed(&mut self, key: Key) -> bool {
        let found = self.children.iter_mut().any(|child| {
            if child.key == Some(key) {
                child.focus_asked = true;
                child.sum();
                true
            } else {
                child.ask_focus_keyed(key)
            }
        });
        if found {
            self.sum();
        }
        found
    }

    pub(crate) fn reveal_keyed(&mut self, key: Key) -> bool {
        let found = self.children.iter_mut().any(|child| {
            if child.key == Some(key) {
                child.revealed = true;
                child.sum();
                true
            } else {
                child.reveal_keyed(key)
            }
        });
        if found {
            self.sum();
        }
        found
    }

    pub(crate) fn retypeset(&mut self) {
        self.measured.clear();
        self.laid_in = None;
        self.sent.drawn_from = None;
        match &mut self.shown {
            Shown::Label(text) => {
                text.whole = None;
                text.fitted = None;
            }
            Shown::Entry(field) => field.retypeset(),
            _ => {}
        }
        for child in &mut self.children {
            child.retypeset();
        }
        for popover in [
            &mut self.popover,
            &mut self.closed_popover,
            &mut self.tooltip,
        ]
        .into_iter()
        .flatten()
        {
            popover.root.retypeset();
        }
    }

    /// Takes on `popover`, open or closed as it is now when the toolkit
    /// opens and closes it, open otherwise.
    fn repopover(&mut self, popover: Option<crate::view::Popover<M>>, options: PopoverOptions<M>) {
        let Some(new) = popover else {
            self.popover = None;
            self.closed_popover = None;
            return;
        };
        if !options.owned {
            self.closed_popover = None;
        } else if self
            .popover
            .as_ref()
            .is_some_and(|open| !open.options.owned)
        {
            self.popover = None;
        }
        let slot = if self.popover.is_some() || !options.owned {
            &mut self.popover
        } else {
            &mut self.closed_popover
        };
        match slot {
            Some(popover) => {
                popover.side = new.side;
                popover.options = options;
                popover.root.update(*new.root, &mut popover.gone);
            }
            None => *slot = Some(Popover::new(new, options)),
        }
    }

    pub(crate) fn open_popover(&mut self, id: NodeId, within: bool) -> bool {
        let within = within || crate::input::id_of(self) == Some(id);
        if within && let Some(mut popover) = self.closed_popover.take() {
            popover.root.arrived();
            self.popover = Some(popover);
            self.sum();
            return true;
        }
        let opened = self
            .children
            .iter_mut()
            .any(|child| child.open_popover(id, within));
        if opened {
            self.sum();
        }
        opened
    }

    pub(crate) fn close_popover(&mut self, told: &mut Vec<M>) -> bool
    where
        M: Clone,
    {
        let Some(popover) = self.popover.take_if(|popover| popover.options.owned) else {
            return false;
        };
        told.extend(popover.options.dismissed.clone());
        self.closed_popover = Some(popover);
        true
    }

    pub(crate) fn read_field(&mut self) -> Option<M> {
        let (Shown::Entry(field), Some(read)) = (&mut self.shown, &self.handlers.read) else {
            return None;
        };
        let told = read(field.text.as_str());
        // Told, it keeps what was read until the component describes what
        // came of it, avoiding a one-frame flash of the previous value.
        if told.is_some() {
            field.awaits = true;
        } else {
            field.revert();
        }
        told
    }

    pub(crate) fn popover_open_within(&self) -> bool {
        self.popover
            .as_ref()
            .is_some_and(|popover| popover.options.owned)
            || self.children.iter().any(Self::popover_open_within)
    }

    pub(crate) fn expire(&mut self, now: Instant, told: &mut Vec<M>) -> Option<Instant>
    where
        M: Clone,
    {
        if !self.holds.expires {
            return None;
        }
        let mut due = None;
        if let (Some(expiry), Some((after, expired))) = (self.expiry, &self.handlers.expires) {
            let at = match expiry {
                _ if self.touched.hovered || self.touched_within => None,
                Expiry::Held => Some(now + *after),
                Expiry::At(at) => Some(at),
            };
            self.expiry = match at {
                None => Some(Expiry::Held),
                Some(at) if at <= now => {
                    told.push(expired.clone());
                    None
                }
                Some(at) => {
                    due = Some(at);
                    Some(Expiry::At(at))
                }
            };
        }
        let due = self
            .children
            .iter_mut()
            .filter_map(|child| child.expire(now, told))
            .chain(due)
            .min();
        self.sum();
        due
    }

    fn arrived(&mut self) {
        self.focus_asked = self.handlers.take_focus;
        for child in &mut self.children {
            child.arrived();
        }
        self.sum();
    }

    /// Takes on `layout` and `look`, and `alternate` for while its
    /// condition holds, keeping the one of them it has now: whether that is
    /// laid out otherwise than it was.
    fn reshape(&mut self, layout: Layout, look: Look, alternate: Option<Box<Alternate>>) -> bool {
        let taken = self.shapes.as_ref().is_some_and(|shapes| shapes.taken);
        let (layout, look, shapes) = match alternate {
            Some(alternate) if taken => (
                alternate.layout,
                alternate.look,
                Some(Box::new(Shapes {
                    when: alternate.when,
                    other: (layout, look),
                    taken,
                })),
            ),
            Some(alternate) => (
                layout,
                look,
                Some(Box::new(Shapes {
                    when: alternate.when,
                    other: (alternate.layout, alternate.look),
                    taken,
                })),
            ),
            None => (layout, look, None),
        };
        let when = |shapes: &Option<Box<Shapes>>| shapes.as_ref().map(|shapes| shapes.when);
        let changed = self.layout != layout || when(&self.shapes) != when(&shapes);
        self.layout = layout;
        self.look = look;
        self.shapes = shapes;
        changed
    }

    #[expect(clippy::too_many_lines, reason = "an update for each kind of view")]
    pub(crate) fn update(&mut self, view: View<M>, gone: &mut Vec<Self>) -> bool {
        self.sent.drawn_from = None;
        self.site = view.site;
        let (kind, as_it_was) = self.unkept(view.kind);
        let (shown, children) = split(kind);
        let mut changed = self.reshape(view.layout, view.look, view.alternate);
        let revealed = (view.handlers.reveals)
            .filter(|now| self.handlers.reveals != Some(*now))
            .map(|(key, _)| key);
        if view.handlers.expires.is_none() {
            self.expiry = None;
        } else if self.handlers.expires.is_none() {
            self.expiry = (view.handlers.expires.as_ref())
                .map(|(after, _)| Expiry::At(Instant::now() + *after));
        }
        self.handlers = view.handlers;
        self.repopover(view.popover, view.popover_options);
        match (&mut self.shown, shown) {
            (Shown::Label(text), Shown::Label(new)) => {
                let reset = text.label.text != new.label.text
                    || text.label.font != new.label.font
                    || text.label.ellipsize != new.label.ellipsize
                    || text.label.in_middle != new.label.in_middle
                    || text.label.wrap != new.label.wrap
                    || text.label.centred != new.label.centred
                    || text.label.lines != new.label.lines
                    || text.label.fitting.map(f32::to_bits) != new.label.fitting.map(f32::to_bits)
                    || text.label.widest.map(f32::to_bits) != new.label.widest.map(f32::to_bits);
                if reset {
                    *text = new;
                } else {
                    text.label.color = new.label.color;
                    text.label.links = new.label.links;
                }
                changed |= reset;
            }
            (Shown::Entry(field), Shown::Entry(new)) => changed |= field.redescribed(&new),
            (Shown::Scroll(scrolled), Shown::Scroll(new)) => {
                changed |= scrolled.axis != new.axis
                    || scrolled.grows != new.grows
                    || scrolled.bar_ends != new.bar_ends;
                scrolled.axis = new.axis;
                scrolled.grows = new.grows;
                scrolled.bar_ends = new.bar_ends;
                scrolled.covered = new.covered;
                match (&mut scrolled.paged, new.paged) {
                    (Some(paged), Some(new)) if paged.asked != new.asked => {
                        paged.asked = new.asked;
                        paged.turning = true;
                        changed = true;
                    }
                    (Some(_), Some(_)) => {}
                    (paged, new) => {
                        changed |= paged.is_some() != new.is_some();
                        *paged = new;
                    }
                }
            }
            (Shown::LazyGrid(lazy), Shown::LazyGrid(new)) => {
                changed |= !lazy.lays_out_as(&new);
                changed |= new.scroll_to.map(|(key, _)| key) != lazy.scrolled;
                let built = std::mem::take(&mut lazy.built);
                **lazy = Lazy {
                    built,
                    rebuild: true,
                    laid_columns: lazy.laid_columns,
                    scrolled: lazy.scrolled,
                    ..*new
                };
            }
            // Which of a stack by width shows is the layout's to say.
            (
                Shown::Stack {
                    narrow: Some(below),
                    crossfade,
                    ..
                },
                Shown::Stack {
                    narrow: Some(new_below),
                    crossfade: new_crossfade,
                    ..
                },
            ) => {
                changed |= below.to_bits() != new_below.to_bits();
                *below = new_below;
                *crossfade = new_crossfade;
            }
            (shown, new) => {
                changed |= !shown.lays_out_as(&new);
                *shown = new;
                if matches!(self.shown, Shown::LazyGrid(_)) {
                    gone.append(&mut self.children);
                }
            }
        }
        // A lazy grid's cells are made as it is laid out.
        if !matches!(self.shown, Shown::LazyGrid(_)) && !as_it_was {
            changed |= self.update_children(children, gone);
        }
        if let Some(key) = revealed {
            changed |= self.reveal_keyed(key);
        }
        if changed {
            self.measured.clear();
            self.laid_in = None;
        }
        self.sum();
        changed
    }

    fn unkept(&mut self, kind: Kind<M>) -> (Kind<M>, bool) {
        match kind {
            Kind::Kept(making) if self.kept.as_deref().is_some_and(|kept| making.same(kept)) => {
                (Kind::Overlay(Vec::new()), true)
            }
            Kind::Kept(making) => {
                let (made, kept) = making.make();
                self.kept = Some(kept);
                (Kind::Overlay(vec![made]), false)
            }
            kind => {
                self.kept = None;
                (kind, false)
            }
        }
    }

    fn update_children(&mut self, views: Vec<View<M>>, gone: &mut Vec<Self>) -> bool {
        // Each in its place, as most are from one generation to the next:
        // the nodes are large, and moving them out and back cost more than
        // the rest of taking on what is described.
        let in_place = self.children.len() == views.len()
            && self.children.iter().zip(&views).all(|(node, view)| {
                node.sort() == sort(&view.kind)
                    && node.key == view.key
                    && same_site(node.site, view.site)
            });
        if in_place {
            let mut changed = false;
            for (node, view) in self.children.iter_mut().zip(views) {
                changed |= node.update(view, gone);
            }
            return changed;
        }
        let matched = matched(&self.children, &views);
        let mut kept: Vec<Option<Self>> = std::mem::take(&mut self.children)
            .into_iter()
            .map(Some)
            .collect();
        let mut changed = kept.len() != views.len();
        for ((at, view), found) in views.into_iter().enumerate().zip(matched) {
            let found = found.and_then(|found| {
                changed |= found != at;
                kept[found].take()
            });
            let child = if let Some(mut node) = found {
                changed |= node.update(view, gone);
                node
            } else {
                changed = true;
                let mut node = Self::new(view);
                node.arrived();
                node
            };
            self.children.push(child);
        }
        // A crossfading stack fades out a view taken off it as it would
        // one it hid.
        let crossfade = match self.shown {
            Shown::Stack { crossfade, .. } => crossfade,
            _ => None,
        };
        for (at, node) in kept.into_iter().enumerate() {
            let Some(node) = node else {
                continue;
            };
            match (node.look.spring)
                .or(crossfade)
                .filter(|_| node.sent.group.is_some())
            {
                Some(spring) => self.departing.push(Departing {
                    at,
                    spring,
                    node,
                    cookie: None,
                    shift: Point::default(),
                }),
                None => gone.push(node),
            }
        }
        changed
    }

    pub(crate) fn unsend(&mut self) {
        self.sent = Sent::default();
        self.leaving = None;
        self.departing.clear();
        self.dropped.clear();
        self.glide = None;
        if let Shown::Scroll(scrolled) = &mut self.shown {
            scrolled.glide = None;
        }
        if let Some(popover) = &mut self.popover {
            popover.root.unsend();
            popover.gone.clear();
        }
        if let Some(tooltip) = &mut self.tooltip {
            tooltip.root.unsend();
            tooltip.gone.clear();
        }
        for child in &mut self.children {
            child.unsend();
        }
    }

    pub(crate) fn settle(&mut self, cookie: u32, gone: &mut Vec<Self>) {
        let mut at = 0;
        while at < self.departing.len() {
            if self.departing[at].cookie == Some(cookie) {
                gone.push(self.departing.remove(at).node);
            } else {
                at += 1;
            }
        }
        if let Shown::Scroll(scrolled) = &mut self.shown
            && scrolled
                .glide
                .is_some_and(|glide| glide.cookie == Some(cookie))
        {
            scrolled.glide = None;
        }
        for child in &mut self.children {
            if child.leaving == Some(cookie) {
                child.leaving = None;
            }
            child.settle(cookie, gone);
        }
    }
}

fn split<M>(kind: Kind<M>) -> (Shown<M>, Vec<View<M>>) {
    match kind {
        Kind::Boxed(boxed) => (
            Shown::Boxed {
                axis: boxed.axis,
                spacing: boxed.spacing,
                homogeneous: boxed.homogeneous,
            },
            boxed.children,
        ),
        Kind::Overlay(children) => (Shown::Overlay, children),
        Kind::Centred(children) => (Shown::Centred, children),
        Kind::Grid(grid) => (
            Shown::Grid {
                spacing: grid.spacing,
                homogeneous: grid.homogeneous,
            },
            grid.children,
        ),
        Kind::Columns(columns) => (
            Shown::Columns {
                count: columns.count,
                spacing: columns.spacing,
            },
            columns.children,
        ),
        Kind::Stack(stack) => (
            Shown::Stack {
                shown: stack.shown,
                narrow: stack.narrow,
                crossfade: stack.crossfade,
            },
            stack.children,
        ),
        Kind::Icon(icon) => (Shown::Icon(icon), Vec::new()),
        Kind::Picture(path) => (Shown::Picture(path), Vec::new()),
        Kind::Spinner => (Shown::Spinner, Vec::new()),
        Kind::Path(path) => (Shown::Path(path), Vec::new()),
        Kind::Marquee(content, widest) => (Shown::Marquee(widest), vec![*content]),
        Kind::Scroll(axis, content, grows, paged, bar_ends, covered) => (
            Shown::Scroll(Scrolled::new(axis, grows, paged, (bar_ends, covered))),
            vec![*content],
        ),
        Kind::LazyGrid(grid) => (
            Shown::LazyGrid(Box::new(Lazy {
                columns: grid.columns,
                fit: grid.fit,
                laid_columns: grid.columns,
                scroll_to: grid.scroll_to,
                scrolled: None,
                count: grid.count,
                cell: grid.cell,
                spacing: grid.spacing,
                build: grid.build,
                built: Vec::new(),
                rebuild: false,
            })),
            Vec::new(),
        ),
        Kind::Label(label) => (
            Shown::Label(Box::new(Text {
                font: label.font.clone(),
                label,
                whole: None,
                fitted: None,
            })),
            Vec::new(),
        ),
        Kind::Entry(entry) => {
            let mut field = Field::new(entry.text, entry.secret, entry.placeholder, entry.font);
            field.color = entry.color;
            field.revealed = entry.revealed;
            field.digits = entry.digits;
            field.centred = entry.centred;
            field.lines = entry.lines;
            field.kept = entry.kept;
            (Shown::Entry(Box::new(field)), Vec::new())
        }
        Kind::Empty => (Shown::Empty, Vec::new()),
        Kind::Kept(making) => (Shown::Overlay, vec![making.make().0]),
        Kind::Styled(_) => unreachable!("a view made in the style is made before it is shown"),
    }
}

#[cfg(test)]
mod tests {
    use meridian_style::{Choices, Style};

    use super::Shown;
    use crate::{
        draw::drawn,
        input::id_of,
        view::{Axis, View, entry, label, scroll},
    };

    fn contacts(failed: bool) -> View<()> {
        let banner = failed.then(|| crate::row![label("The contacts could not be read")]);
        crate::column![
            ..banner,
            crate::row![entry("Ann")],
            scroll(Axis::Down, crate::column![label("Ann"), label("Bob")]),
        ]
        .into()
    }

    fn offset(node: &super::Node<()>) -> Option<f32> {
        match &node.shown {
            Shown::Scroll(scrolled) => Some(scrolled.offset),
            _ => None,
        }
    }

    #[test]
    fn a_banner_shown_over_a_field_and_a_list_leaves_them_their_focus_and_scroll_place() {
        let mut root = drawn(contacts(false), 200.0, 100.0);
        let field = id_of(&root.children[0].children[0]).expect("the field is drawn");
        let list = id_of(&root.children[1]).expect("the list is drawn");
        root.children[0].children[0].touched.focused = true;
        if let Shown::Scroll(scrolled) = &mut root.children[1].shown {
            scrolled.offset = 40.0;
        }
        root.update(
            contacts(true).styled_in(&Style::new(Choices::default())),
            &mut Vec::new(),
        );
        let [banner, search, scrolled] = &root.children[..] else {
            unreachable!("a banner, a field and a list");
        };
        assert_eq!(id_of(&search.children[0]), Some(field));
        assert!(
            search.children[0].touched.focused,
            "the field keeps the focus"
        );
        assert!(
            !banner.children[0].touched.focused,
            "the banner takes nothing of the field"
        );
        assert_eq!(id_of(scrolled), Some(list));
        assert_eq!(offset(scrolled), Some(40.0), "the list keeps its place");
    }
}
