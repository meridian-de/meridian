//! The views a component last described, kept: where each was laid out
//! and what it was sent to the compositor as, so that a new description
//! changes only what differs.

mod scrolled;
mod update;

use std::{
    any::Any,
    collections::{HashMap, VecDeque},
    panic::Location,
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_canvas::{Curve, NodeData, NodeId, Point, Rect};
use meridian_motion::Spring;
use meridian_text::{Font, Set};

use crate::{
    draw::DrawnFrom,
    entry::Field,
    view::{
        Axis, HandlerBox, Icon, Key, Label, Layout, Leap, Look, Path, Pictured, Placed,
        PopoverOptions, ScrollOffsetTarget, ScrollTo, Side, Slide, View, Wave, When,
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

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CentredFit {
    pub(crate) middle_available: f32,
    pub(crate) middle_natural: f32,
    pub(crate) told: Option<(u32, u32)>,
}

pub(crate) enum Shown<M> {
    Boxed {
        axis: Axis,
        spacing: f32,
        homogeneous: bool,
    },
    Overlay,
    Centred(CentredFit),
    Grid {
        spacing: [f32; 2],
        homogeneous: [bool; 2],
    },
    Columns {
        count: usize,
        spacing: [f32; 2],
    },
    Wrap {
        spacing: [f32; 2],
        item_width: Option<(f32, f32)>,
    },
    Stack {
        shown: Key,
        narrow: Option<f32>,
        fits: bool,
        owned: bool,
        size_to_active: bool,
        crossfade: Option<Spring>,
        slide: Option<(Spring, Axis)>,
    },
    Scroll(Box<Scrolled>),
    LazyGrid(Box<Lazy<M>>),
    LazyList(Box<LazyRows<M>>),
    Label(Box<Text>),
    Icon(Icon),
    Picture(Pictured),
    Spinner,
    Path(Path),
    Levels(Box<crate::levels::LevelsSpec>),
    Marquee(f32),
    Entry(Box<Field>),
    Empty,
    Form(Fitted),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Fitted {
    Form { most: f32 },
    Row { how: How },
}

impl Fitted {
    pub(crate) fn same_part(self, other: Self) -> bool {
        match (self, other) {
            (Self::Form { most }, Self::Form { most: other }) => most.to_bits() == other.to_bits(),
            (Self::Row { .. }, Self::Row { .. }) => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum How {
    #[default]
    Trailing,
    Stacked,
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
        let pair = |v: [f32; 2]| [v[0].to_bits(), v[1].to_bits()];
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
            ) => pair(*spacing) == pair(*other_spacing) && homogeneous == other_homogeneous,
            (
                Self::Columns { count, spacing },
                Self::Columns {
                    count: other_count,
                    spacing: other_spacing,
                },
            ) => count == other_count && pair(*spacing) == pair(*other_spacing),
            (
                Self::Wrap {
                    spacing,
                    item_width,
                },
                Self::Wrap {
                    spacing: other_spacing,
                    item_width: other_item_width,
                },
            ) => {
                pair(*spacing) == pair(*other_spacing)
                    && item_width.map(|(a, b)| (a.to_bits(), b.to_bits()))
                        == other_item_width.map(|(a, b)| (a.to_bits(), b.to_bits()))
            }
            (Self::Icon(icon), Self::Icon(other)) => icon.size.to_bits() == other.size.to_bits(),
            (Self::Scroll(scrolled), Self::Scroll(other)) => scrolled.axis == other.axis,
            (Self::Marquee(widest), Self::Marquee(other)) => widest.to_bits() == other.to_bits(),
            (Self::LazyGrid(lazy), Self::LazyGrid(other)) => lazy.lays_out_as(other),
            (Self::LazyList(lazy), Self::LazyList(other)) => lazy.lays_out_as(other),
            (
                Self::Stack {
                    narrow,
                    fits,
                    owned,
                    size_to_active,
                    ..
                },
                Self::Stack {
                    narrow: other,
                    fits: other_fits,
                    owned: other_owned,
                    size_to_active: other_size_to_active,
                    ..
                },
            ) => {
                narrow.map(f32::to_bits) == other.map(f32::to_bits)
                    && fits == other_fits
                    && owned == other_owned
                    && size_to_active == other_size_to_active
            }
            (Self::Overlay, Self::Overlay)
            | (Self::Centred(_), Self::Centred(_))
            | (Self::Entry(_), Self::Entry(_))
            | (Self::Spinner, Self::Spinner)
            | (Self::Path(_), Self::Path(_))
            | (Self::Levels(_), Self::Levels(_))
            | (Self::Empty, Self::Empty) => true,
            (Self::Picture(a), Self::Picture(b)) => a.intrinsic_size() == b.intrinsic_size(),
            (Self::Form(fitted), Self::Form(other)) => fitted.same_part(*other),
            _ => false,
        }
    }

    pub(super) fn drawn_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Boxed { .. }, Self::Boxed { .. })
            | (Self::Overlay, Self::Overlay)
            | (Self::Centred(_), Self::Centred(_))
            | (Self::Grid { .. }, Self::Grid { .. })
            | (Self::Columns { .. }, Self::Columns { .. })
            | (Self::Wrap { .. }, Self::Wrap { .. })
            | (Self::Empty, Self::Empty) => true,
            (Self::Icon(a), Self::Icon(b)) => a == b,
            (Self::Picture(a), Self::Picture(b)) => a == b,
            (Self::Path(a), Self::Path(b)) => a == b,
            (Self::Levels(a), Self::Levels(b)) => a == b,
            (
                Self::Stack {
                    shown: a,
                    crossfade: ca,
                    ..
                },
                Self::Stack {
                    shown: b,
                    crossfade: cb,
                    ..
                },
            ) => a == b && ca == cb,
            _ => false,
        }
    }
}

pub(crate) const MAX_SCROLL_ANCHORS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollAnchor {
    pub(crate) key: Key,
    pub(crate) start: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Scrolled {
    pub(crate) axis: Axis,
    pub(crate) offset: f32,
    pub(crate) most: f32,
    pub(crate) shown: f32,
    pub(crate) laid: f32,
    pub(crate) laid_glide: Option<(u32, u32)>,
    pub(crate) laid_page: Option<(usize, bool, bool)>,
    pub(crate) glide: Option<Glide>,
    pub(crate) snap_glide: bool,
    pub(crate) grows: Option<f32>,
    pub(crate) told: Option<f32>,
    pub(crate) told_bounds: Option<(u32, u32, u32)>,
    pub(crate) paged: Option<Paged>,
    pub(crate) bar: Bar,
    pub(crate) bar_ends: (f32, f32),
    /// Base start bar clearance before adding any pinned header's height.
    pub(crate) base_bar_start: f32,
    pub(crate) covered: f32,
    /// Base top clearance before adding any pinned header's height.
    pub(crate) base_covered: f32,
    pub(crate) covered_bottom: f32,
    pub(crate) overscroll: f32,
    /// Laid-out height of the optional pinned header (`children[1]`).
    pub(crate) pinned_height: f32,
    pub(crate) scroll_to: Option<ScrollOffsetTarget>,
    pub(crate) applied_target: Option<Key>,
    pub(crate) preserve_anchor: bool,
    pub(crate) hide_scrollbar: bool,
    pub(crate) cross_bleed: (f32, f32),
    pub(crate) anchors: Vec<ScrollAnchor>,
}

/// How long a scroll view's bar stays after its content stops moving, or
/// after the pointer leaves it.
pub(crate) const BAR_REST: Duration = Duration::from_secs(1);
pub(crate) const BAR_SLIM: f32 = 4.0;
pub(crate) const BAR_WIDE: f32 = 8.0;
/// How far the thumb keeps from the view's edges, and further from its
/// ends unless told otherwise, clear of the rounded corners of what the
/// view is in.
pub(crate) const BAR_ROOM: f32 = 3.0;
pub(crate) const BAR_ENDS: f32 = 12.0;
/// The shortest and longest its thumb gets: as long as the share of its
/// content that shows, kept short.
pub(crate) const BAR_SHORTEST: f32 = 32.0;
pub(crate) const BAR_LONGEST: f32 = 64.0;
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Glide {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) velocity: Option<f32>,
    pub(crate) carried: f32,
    pub(crate) pace: f64,
    pub(crate) curve: Curve,
    pub(crate) since: Instant,
    pub(crate) cookie: Option<u32>,
}

pub(crate) struct Lazy<M> {
    pub(crate) columns: usize,
    pub(crate) fit: Option<(usize, usize)>,
    pub(crate) kept_width: bool,
    pub(crate) laid_columns: usize,
    pub(crate) scroll_to: Option<(Key, ScrollTo)>,
    pub(crate) scrolled: Option<Key>,
    pub(crate) count: usize,
    pub(crate) cell: [f32; 2],
    pub(crate) spacing: [f32; 2],
    pub(crate) build: Build<M>,
    pub(crate) built: Vec<usize>,
    pub(crate) rebuild: bool,
    pub(crate) band: Option<Rect>,
    pub(crate) raised: Option<usize>,
    pub(crate) laid_window: Option<(Axis, u32, u32)>,
    pub(crate) laid_raised: Option<usize>,
    #[cfg(debug_assertions)]
    pub(crate) warned_unbounded: bool,
}

pub(crate) struct LazyRows<M> {
    pub(crate) count: usize,
    pub(crate) estimated: f32,
    pub(crate) spacing: f32,
    pub(crate) scroll_to: Option<(Key, ScrollTo)>,
    pub(crate) scrolled: Option<Key>,
    pub(crate) build: Build<M>,
    pub(crate) built: Vec<usize>,
    pub(crate) rebuild: bool,
    pub(crate) heights: Vec<Option<f32>>,
    pub(crate) known_sum: f32,
    pub(crate) known_count: usize,
    pub(crate) laid_width: Option<u32>,
    pub(crate) laid_window: Option<(Axis, u32, u32)>,
    pub(crate) heights_changed: bool,
    #[cfg(debug_assertions)]
    pub(crate) warned_unbounded: bool,
}

impl<M> LazyRows<M> {
    pub(crate) fn lays_out_as(&self, other: &Self) -> bool {
        self.count == other.count
            && self.estimated.to_bits() == other.estimated.to_bits()
            && self.spacing.to_bits() == other.spacing.to_bits()
    }

    pub(crate) fn row_height(&self, index: usize) -> f32 {
        self.heights
            .get(index)
            .and_then(|height| *height)
            .unwrap_or(self.estimated)
    }

    pub(crate) fn set_height(&mut self, index: usize, height: f32) -> bool {
        let Some(slot) = self.heights.get_mut(index) else {
            return false;
        };
        if slot.map(f32::to_bits) == Some(height.to_bits()) {
            return false;
        }
        if let Some(prev) = *slot {
            self.known_sum += height - prev;
        } else {
            self.known_sum += height;
            self.known_count += 1;
        }
        *slot = Some(height);
        self.heights_changed = true;
        true
    }

    pub(crate) fn clear_heights(&mut self) {
        self.heights.fill(None);
        self.known_sum = 0.0;
        self.known_count = 0;
    }

    pub(crate) fn recompute_known(&mut self) {
        let mut sum = 0.0_f32;
        let mut known = 0_usize;
        for height in self.heights.iter().flatten() {
            sum += *height;
            known += 1;
        }
        self.known_sum = sum;
        self.known_count = known;
    }

    pub(crate) fn total_height(&self) -> f32 {
        if self.count == 0 {
            return 0.0;
        }
        let unknown = self.count.saturating_sub(self.known_count);
        let rows = self.known_sum + self.estimated * unknown as f32;
        rows + self.spacing * self.count.saturating_sub(1) as f32
    }

    pub(crate) fn offset_of(&self, index: usize) -> f32 {
        let end = index.min(self.count);
        let rows: f32 = (0..end).map(|at| self.row_height(at)).sum();
        rows + self.spacing * end as f32
    }

    pub(crate) fn visible_range(&self, start: f32, end: f32) -> std::ops::Range<usize> {
        if self.count == 0 {
            return 0..0;
        }
        let mut y = 0.0_f32;
        let mut first = self.count;
        let mut last = self.count;
        for index in 0..self.count {
            let h = self.row_height(index);
            if first == self.count && y + h > start {
                first = index;
            }
            if y >= end {
                last = index;
                break;
            }
            y += h + self.spacing;
        }
        let overscan = 2;
        first.saturating_sub(overscan)..last.saturating_add(overscan).min(self.count)
    }
}

pub(crate) struct Text {
    pub(crate) label: Label,
    pub(crate) font: Font,
    pub(crate) whole: Option<Set>,
    pub(crate) fitted: Option<(f32, Set)>,
    pub(crate) selection: Option<(usize, usize)>,
}

#[derive(Default)]
pub(crate) struct Sent {
    pub(crate) group: Option<(NodeId, NodeData)>,
    pub(crate) shadow: Option<(NodeId, NodeData)>,
    pub(crate) glass: Option<(NodeId, NodeData)>,
    pub(crate) background: Option<(NodeId, NodeData)>,
    pub(crate) background_leaving: Option<u32>,
    pub(crate) settled_cookies: Vec<(meridian_canvas::Channel, u32)>,
    pub(crate) settled_armed: bool,
    pub(crate) settled_now: bool,
    pub(crate) subtree_settled_now: bool,
    pub(crate) content: Vec<(NodeId, NodeData)>,
    pub(crate) ring_group: Option<(NodeId, NodeData)>,
    pub(crate) ring: Option<(NodeId, NodeData)>,
    pub(crate) band: Option<(NodeId, NodeData)>,
    pub(crate) children: Vec<NodeId>,
    pub(crate) cut: Option<(NodeId, NodeData)>,
    pub(crate) cut_children: Vec<NodeId>,
    pub(crate) bar: SentBar,
    pub(crate) refusals: u32,
    pub(crate) attention: u32,
    pub(crate) attention_node: Option<(NodeId, NodeData)>,
    pub(crate) attention_cookie: Option<u32>,
    pub(crate) leap: Option<Leap>,
    pub(crate) wave: Option<Wave>,
    pub(crate) slide: Option<Slide>,
    pub(crate) arrival: Option<Key>,
    pub(crate) transition: Option<(Key, Option<std::time::Instant>)>,
    pub(crate) fold_transition: Option<(Spring, std::time::Instant)>,
    pub(crate) starting_fold: Option<Spring>,
    pub(crate) sunk: bool,
    pub(crate) held: bool,
    pub(crate) insensitive: bool,
    pub(crate) hover_revealed: bool,
    pub(crate) picture_loaded: bool,
    pub(crate) stack_shown: Option<usize>,
    pub(crate) stack_slide_dir: f32,
    pub(crate) turned: bool,
    pub(crate) pulse: Option<([f32; 4], Option<u32>)>,
    pub(crate) listed: bool,
    pub(crate) drawn_from: Option<DrawnFrom>,
    pub(crate) subtree_clean: bool,
    pub(crate) index: Option<Box<NodeIndex>>,
    pub(crate) caret: Option<(NodeId, NodeData)>,
    pub(crate) caret_text: usize,
    pub(crate) blinking_since: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct NodeIndex {
    pub(crate) valid: bool,
    entries: HashMap<NodeId, (u32, u16)>,
    steps: Vec<usize>,
    scrolls: Vec<(NodeId, u32, u16)>,
}

impl NodeIndex {
    pub(crate) fn path(&self, id: NodeId) -> Option<&[usize]> {
        let &(start, len) = self.entries.get(&id)?;
        let start = start as usize;
        self.steps.get(start..start + usize::from(len))
    }

    pub(crate) fn scrolls(&self) -> impl Iterator<Item = (NodeId, &[usize])> {
        self.scrolls.iter().filter_map(|&(id, start, len)| {
            let start = start as usize;
            Some((id, self.steps.get(start..start + usize::from(len))?))
        })
    }

    fn rebuild<M>(&mut self, root: &Node<M>) {
        self.entries.clear();
        self.steps.clear();
        self.scrolls.clear();
        let mut stack = Vec::new();
        self.record(root, &mut stack);
        self.valid = true;
    }

    fn record<M>(&mut self, node: &Node<M>, stack: &mut Vec<usize>) {
        if let Some((id, _)) = node.sent.group
            && let (Ok(start), Ok(len)) =
                (u32::try_from(self.steps.len()), u16::try_from(stack.len()))
        {
            self.steps.extend_from_slice(stack);
            self.entries.insert(id, (start, len));
            if matches!(node.shown, Shown::Scroll(_)) {
                self.scrolls.push((id, start, len));
            }
        }
        for (idx, child) in node.children.iter().enumerate() {
            stack.push(idx);
            self.record(child, stack);
            stack.pop();
        }
    }
}

impl Sent {
    pub(crate) fn invalidate_index(&mut self) {
        if let Some(index) = self.index.as_deref_mut() {
            index.valid = false;
        }
    }
}

#[derive(Default)]
pub(crate) struct SentBar {
    pub(crate) group: Option<(NodeId, NodeData)>,
    pub(crate) fill: Option<(NodeId, NodeData)>,
    pub(crate) children: Vec<NodeId>,
}

/// What a view or one in it holds that a walk of the tree each frame
/// looks for, so that the walk goes only where it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Holds {
    pub(crate) asks: bool,
    pub(crate) anchors: bool,
    pub(crate) seeks: bool,
    pub(crate) breaks: bool,
    pub(crate) held_scaled: bool,
    pub(crate) expires: bool,
    pub(crate) modal: bool,
    pub(crate) autofocus: bool,
    pub(crate) take_focus: bool,
    pub(crate) pointer_hover: bool,
    pub(crate) tooltip: bool,
    pub(crate) laid_out: bool,
    pub(crate) scroll: bool,
    pub(crate) lazy_list: bool,
    pub(crate) entry: bool,
    pub(crate) submenu: bool,
    pub(crate) direct_pointer: bool,
    pub(crate) height_for_width: bool,
    pub(crate) live_aspect: bool,
    pub(crate) solid: bool,
    pub(crate) folds: bool,
    pub(crate) expands: [bool; 2],
}

impl Holds {
    fn with(self, other: Self) -> Self {
        Self {
            asks: self.asks || other.asks,
            anchors: self.anchors || other.anchors,
            seeks: self.seeks || other.seeks,
            breaks: self.breaks || other.breaks,
            held_scaled: self.held_scaled || other.held_scaled,
            expires: self.expires || other.expires,
            modal: self.modal || other.modal,
            autofocus: self.autofocus || other.autofocus,
            take_focus: self.take_focus || other.take_focus,
            pointer_hover: self.pointer_hover || other.pointer_hover,
            tooltip: self.tooltip || other.tooltip,
            laid_out: self.laid_out || other.laid_out,
            scroll: self.scroll || other.scroll,
            lazy_list: self.lazy_list || other.lazy_list,
            entry: self.entry || other.entry,
            submenu: self.submenu || other.submenu,
            direct_pointer: self.direct_pointer || other.direct_pointer,
            height_for_width: self.height_for_width || other.height_for_width,
            live_aspect: self.live_aspect || other.live_aspect,
            solid: self.solid || other.solid,
            folds: self.folds || other.folds,
            expands: [
                self.expands[0] || other.expands[0],
                self.expands[1] || other.expands[1],
            ],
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
    pub(crate) taking: bool,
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
    /// The keyboard opened it, so the focus on it shows from the start.
    pub(crate) keyed: bool,
    pub(crate) at: Option<(f32, f32)>,
    pub(crate) lazy: bool,
    pub(crate) touch_finger: Option<crate::view::Finger>,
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
            keyed: false,
            at: None,
            lazy: false,
            touch_finger: None,
        })
    }

    fn lazy_owned(side: Side, view: View<M>, dismissed: Option<M>, keyed: bool) -> Box<Self> {
        let mut root = Node::new(view);
        root.arrived();
        Box::new(Self {
            side,
            options: PopoverOptions {
                owned: true,
                dismissed,
                ..PopoverOptions::default()
            },
            root,
            gone: Vec::new(),
            keyed,
            at: None,
            lazy: true,
            touch_finger: None,
        })
    }

    pub(crate) fn context_menu(
        view: View<M>,
        at: (f32, f32),
        keyed: bool,
        touch: Option<crate::view::Finger>,
    ) -> Box<Self> {
        let mut root = Node::new(view);
        root.arrived();
        Box::new(Self {
            side: Side::Bottom,
            options: PopoverOptions {
                offset: crate::menu::from_point_for(touch.is_some()),
                align: crate::view::Align::Start,
                owned: true,
                pointer: true,
                ..PopoverOptions::default()
            },
            root,
            gone: Vec::new(),
            keyed,
            at: Some(at),
            lazy: true,
            touch_finger: touch,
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
            keyed: false,
            at: None,
            lazy: false,
            touch_finger: None,
        })
    }
}

pub(crate) struct Departing<M> {
    pub(crate) at: usize,
    pub(crate) spring: Spring,
    pub(crate) node: Node<M>,
    pub(crate) cookie: Option<u32>,
    pub(crate) shift: Point,
    pub(crate) slide_out: bool,
}

pub(crate) struct Node<M> {
    pub(crate) key: Option<Key>,
    pub(crate) site: &'static Location<'static>,
    pub(crate) shown: Shown<M>,
    pub(crate) layout: Layout,
    pub(crate) look: Look,
    pub(crate) handlers: HandlerBox<M>,
    pub(crate) children: Vec<Node<M>>,
    pub(crate) place: Place,
    pub(crate) touched: Touched,
    pub(crate) focus_asked: bool,
    pub(crate) focus_typing: bool,
    pub(crate) reveal: bool,
    pub(crate) revealed: bool,
    pub(crate) revealed_centered: bool,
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
    pub(crate) measured: VecDeque<Measured>,
    pub(crate) laid_in: Option<[u32; 3]>,
    pub(crate) restless: bool,
    pub(crate) touched_within: bool,
    pub(crate) hover_told: bool,
    pub(crate) holds: Holds,
    pub(crate) shapes: Option<Box<Shapes>>,
    pub(crate) told_size: Option<(f32, f32)>,
    pub(crate) left_out: bool,
    pub(crate) told_left_out: Option<Vec<usize>>,
    pub(crate) told_place: Option<Placed>,
    pub(crate) slide: Option<Slide>,
    pub(crate) kept: Option<Box<dyn Any>>,
    pub(crate) owned_open: Option<bool>,
}

impl<M> Node<M> {
    pub(crate) fn focusable(&self) -> bool {
        self.handlers.focusable().unwrap_or(
            self.handlers.pressable()
                || matches!(self.shown, Shown::Entry(_))
                || matches!(&self.shown, Shown::Label(text) if text.label.selectable),
        )
    }

    pub(crate) fn tab_focusable(&self) -> bool {
        self.handlers
            .focusable()
            .unwrap_or(self.handlers.pressable() || matches!(self.shown, Shown::Entry(_)))
    }

    pub(crate) fn tell_laid_out(&mut self, told: &mut Vec<M>) {
        self.tell_laid_out_in(told, (0.0, 0.0));
    }

    fn tell_laid_out_in(&mut self, told: &mut Vec<M>, origin: (f32, f32)) {
        if !self.holds.laid_out {
            return;
        }
        let place = Placed {
            x: origin.0 + self.place.x,
            y: origin.1 + self.place.y,
            width: self.place.width,
            height: self.place.height,
        };
        if let Some(handlers) = self.handlers.get() {
            let run = handlers.run.as_deref();
            let run_placed = run.and_then(|r| r.placed.as_ref());
            if (handlers.placed.is_some() || run_placed.is_some()) && self.told_place != Some(place)
            {
                self.told_place = Some(place);
                if let Some(placed) = &handlers.placed {
                    told.push(placed(place));
                }
                if let Some(placed) = run_placed {
                    placed(place);
                }
            }
            let size = (self.place.width, self.place.height);
            let run_sized = run.and_then(|r| r.sized.as_ref());
            if (handlers.sized.is_some() || run_sized.is_some()) && self.told_size != Some(size) {
                self.told_size = Some(size);
                if let Some(sized) = &handlers.sized {
                    told.push(sized(size.0, size.1));
                }
                if let Some(sized) = run_sized {
                    sized(size.0, size.1);
                }
            }
            let run_left = run.and_then(|r| r.left_out.as_ref());
            if handlers.left_out.is_some() || run_left.is_some() {
                let left: Vec<usize> = self
                    .children
                    .iter()
                    .enumerate()
                    .filter(|(_, child)| child.left_out && !child.layout.for_left_out)
                    .map(|(at, _)| at)
                    .collect();
                if self.told_left_out.as_ref() != Some(&left) {
                    if let Some(left_out) = &handlers.left_out {
                        told.push(left_out(left.clone()));
                    }
                    if let Some(left_out) = run_left {
                        left_out(left.clone());
                    }
                    self.told_left_out = Some(left);
                }
            }
            if let Shown::Centred(fit) = &mut self.shown {
                Self::tell_middle_fit(
                    fit,
                    handlers.middle_fit.as_deref(),
                    run.and_then(|r| r.middle_fit.as_deref()),
                    told,
                );
            }
            if let (Shown::Scroll(scrolled), Some(scrolled_to)) =
                (&mut self.shown, &handlers.scrolled)
                && scrolled.told.map(f32::to_bits) != Some(scrolled.offset.to_bits())
            {
                scrolled.told = Some(scrolled.offset);
                told.push(scrolled_to(scrolled.offset));
            }
            if let (Shown::Scroll(scrolled), Some(bounds_cb)) =
                (&mut self.shown, &handlers.scrolled_bounds)
            {
                let key = (
                    scrolled.offset.to_bits(),
                    scrolled.shown.to_bits(),
                    scrolled.most.to_bits(),
                );
                if scrolled.told_bounds != Some(key) {
                    scrolled.told_bounds = Some(key);
                    told.push(bounds_cb(crate::view::ScrollBounds {
                        offset: scrolled.offset,
                        viewport: scrolled.shown,
                        content: scrolled.shown + scrolled.most,
                        max_offset: scrolled.most,
                        at_end: scrolled.offset >= scrolled.most - 0.5,
                    }));
                }
            }
            if let (Shown::Scroll(scrolled), Some(turned)) = (&mut self.shown, &handlers.turned)
                && let Some(paged) = &mut scrolled.paged
                && paged.told != paged.page
            {
                paged.told = paged.page;
                told.push(turned(paged.page));
            }
        }
        for child in &mut self.children {
            child.tell_laid_out_in(told, (place.x, place.y));
        }
        if let Some(popover) = &mut self.popover {
            popover.root.tell_laid_out(told);
        }
    }

    fn tell_middle_fit(
        fit: &mut CentredFit,
        handler: Option<&dyn Fn(f32, f32) -> M>,
        run: Option<&dyn Fn(f32, f32)>,
        told: &mut Vec<M>,
    ) {
        if handler.is_none() && run.is_none() {
            return;
        }
        let key = (fit.middle_available.to_bits(), fit.middle_natural.to_bits());
        if fit.told == Some(key) {
            return;
        }
        fit.told = Some(key);
        if let Some(handler) = handler {
            told.push(handler(fit.middle_available, fit.middle_natural));
        }
        if let Some(run) = run {
            run(fit.middle_available, fit.middle_natural);
        }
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
        self.sent.subtree_clean = false;
    }

    fn computed_holds(&self) -> Holds {
        let mut holds = self
            .children
            .iter()
            .fold(self.holds_itself(), |holds, child| holds.with(child.holds));
        for axis in 0..2 {
            let child_expands = holds.expands[axis];
            let own = self.layout.expand[axis].unwrap_or(child_expands);
            let alternate = self
                .shapes
                .as_ref()
                .is_some_and(|shapes| shapes.other.0.expand[axis].unwrap_or(child_expands));
            holds.expands[axis] = own || alternate;
        }
        holds
    }

    pub(crate) fn sum(&mut self) {
        self.holds = self.computed_holds();
    }

    #[cfg(any(test, feature = "verify-layout"))]
    pub(crate) fn sums_cover(&self) -> bool {
        let afresh = self.computed_holds();
        let covers = |kept: bool, held: bool| kept || !held;
        covers(self.holds.asks, afresh.asks)
            && covers(self.holds.anchors, afresh.anchors)
            && covers(self.holds.seeks, afresh.seeks)
            && covers(self.holds.modal, afresh.modal)
            && covers(self.holds.autofocus, afresh.autofocus)
            && covers(self.holds.take_focus, afresh.take_focus)
            && covers(self.holds.pointer_hover, afresh.pointer_hover)
            && covers(self.holds.tooltip, afresh.tooltip)
            && covers(self.holds.laid_out, afresh.laid_out)
            && covers(self.holds.scroll, afresh.scroll)
            && covers(self.holds.lazy_list, afresh.lazy_list)
            && covers(self.holds.entry, afresh.entry)
            && covers(self.holds.submenu, afresh.submenu)
            && covers(self.holds.direct_pointer, afresh.direct_pointer)
            && covers(self.holds.height_for_width, afresh.height_for_width)
            && covers(self.holds.solid, afresh.solid)
            && covers(self.holds.folds, afresh.folds)
            && covers(self.holds.expands[0], afresh.expands[0])
            && covers(self.holds.expands[1], afresh.expands[1])
            && self.children.iter().all(Self::sums_cover)
    }

    pub(crate) fn ask_focus_keyed(&mut self, key: Key, typing: bool) -> bool {
        let found = self.children.iter_mut().any(|child| {
            if child.key == Some(key) {
                child.focus_asked = true;
                child.focus_typing = typing;
                child.sum();
                true
            } else {
                child.ask_focus_keyed(key, typing)
            }
        });
        if found {
            self.sum();
        }
        found
    }

    pub(crate) fn reveal_keyed(&mut self, key: Key, centered: bool) -> bool {
        let found = self.children.iter_mut().any(|child| {
            if child.key == Some(key) {
                if centered {
                    child.revealed_centered = true;
                } else {
                    child.revealed = true;
                }
                child.sum();
                true
            } else {
                child.reveal_keyed(key, centered)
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
        self.sent.subtree_clean = false;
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
    fn repopover(
        &mut self,
        popover: Option<crate::view::Popover<M>>,
        options: Option<Box<PopoverOptions<M>>>,
    ) {
        let Some(new) = popover else {
            let keep_lazy = self.popover.as_ref().is_some_and(|open| open.lazy)
                && self
                    .handlers
                    .get()
                    .is_some_and(|h| h.context_menu.is_some() || h.lazy_popover.is_some());
            if !keep_lazy {
                self.popover = None;
            }
            self.closed_popover = None;
            return;
        };
        let options = options.map_or_else(PopoverOptions::default, |options| *options);
        if !options.owned {
            self.closed_popover = None;
        } else if self
            .popover
            .as_ref()
            .is_some_and(|open| !open.options.owned || open.lazy)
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

    pub(crate) fn open_context_menu(
        &mut self,
        menu: crate::input::ContextMenuOpen,
        touch_density: bool,
    ) -> bool {
        let opened = if crate::input::id_of(self) == Some(menu.id) {
            if let Some(make) = self
                .handlers
                .get()
                .and_then(|h| h.context_menu.as_ref())
                .cloned()
            {
                let use_touch = if menu.keyed {
                    touch_density
                } else {
                    menu.touch.is_some()
                };
                let view = crate::density::with_touch(use_touch, || make());
                self.popover = Some(Popover::context_menu(
                    view, menu.local, menu.keyed, menu.touch,
                ));
                true
            } else {
                false
            }
        } else {
            self.children
                .iter_mut()
                .any(|child| child.open_context_menu(menu, touch_density))
        };
        if opened {
            self.sent.subtree_clean = false;
            self.sum();
        }
        opened
    }

    pub(crate) fn switch_stack(&mut self, target: NodeId, page: Key) -> bool {
        enum Found {
            No,
            Switch,
            Done,
        }
        fn walk<M>(node: &mut Node<M>, target: NodeId, page: Key) -> Found {
            if crate::input::id_of(node) == Some(target) {
                if let Shown::Stack {
                    owned: true, shown, ..
                } = &mut node.shown
                    && node.children.iter().any(|child| child.key == Some(page))
                {
                    *shown = page;
                    if let Some(child) = node
                        .children
                        .iter_mut()
                        .find(|child| child.key == Some(page))
                    {
                        child.arrived();
                    }
                    node.measured.clear();
                    node.laid_in = None;
                    node.sent.subtree_clean = false;
                    node.sum();
                    return Found::Done;
                }
                return Found::Switch;
            }
            if let Some(popover) = &mut node.popover
                && popover.root.switch_stack(target, page)
            {
                return Found::Done;
            }
            for at in 0..node.children.len() {
                if !node.shown.shows(&node.children[at]) {
                    continue;
                }
                match walk(&mut node.children[at], target, page) {
                    Found::No => {}
                    Found::Switch => {
                        if let Shown::Stack {
                            owned: true, shown, ..
                        } = &mut node.shown
                            && node.children.iter().any(|child| child.key == Some(page))
                        {
                            *shown = page;
                            if let Some(active) = node
                                .children
                                .iter_mut()
                                .find(|child| child.key == Some(page))
                            {
                                active.arrived();
                            }
                            node.measured.clear();
                            node.laid_in = None;
                            node.sent.subtree_clean = false;
                            node.sum();
                            return Found::Done;
                        }
                        return Found::Switch;
                    }
                    Found::Done => {
                        node.measured.clear();
                        node.laid_in = None;
                        node.sent.subtree_clean = false;
                        node.sum();
                        return Found::Done;
                    }
                }
            }
            Found::No
        }
        matches!(walk(self, target, page), Found::Done)
    }

    pub(crate) fn reset_owned_stacks(&mut self) {
        if let Shown::Stack {
            owned: true, shown, ..
        } = &mut self.shown
            && let Some(first) = self.children.first().and_then(|child| child.key)
            && *shown != first
        {
            *shown = first;
            self.measured.clear();
            self.laid_in = None;
            self.sent.subtree_clean = false;
        }
        for child in &mut self.children {
            child.reset_owned_stacks();
            if !child.sent.subtree_clean {
                self.sent.subtree_clean = false;
            }
        }
    }

    pub(crate) fn toggle_reveal(&mut self, target: NodeId) -> bool {
        enum Found {
            No,
            Toggle,
            Done,
        }
        fn flip_entry<M>(node: &mut Node<M>) -> bool {
            if let Shown::Entry(field) = &mut node.shown
                && field.owned_reveal
            {
                field.revealed = !field.revealed;
                field.retypeset();
                node.sent.drawn_from = None;
                node.sent.subtree_clean = false;
                return true;
            }
            let flipped = node.children.iter_mut().any(flip_entry);
            if flipped {
                node.sent.subtree_clean = false;
            }
            flipped
        }
        fn walk<M>(node: &mut Node<M>, target: NodeId) -> Found {
            if crate::input::id_of(node) == Some(target) {
                return Found::Toggle;
            }
            if let Some(popover) = &mut node.popover
                && popover.root.toggle_reveal(target)
            {
                return Found::Done;
            }
            for at in 0..node.children.len() {
                match walk(&mut node.children[at], target) {
                    Found::No => {}
                    Found::Toggle => {
                        if let Shown::Stack {
                            owned: true, shown, ..
                        } = &mut node.shown
                        {
                            *shown = if *shown == Key::of(false) {
                                Key::of(true)
                            } else {
                                Key::of(false)
                            };
                            node.measured.clear();
                            node.laid_in = None;
                            node.sent.subtree_clean = false;
                            node.sum();
                            return Found::Toggle;
                        }
                        if node
                            .children
                            .iter_mut()
                            .enumerate()
                            .any(|(i, child)| i != at && flip_entry(child))
                        {
                            node.measured.clear();
                            node.laid_in = None;
                            node.sent.subtree_clean = false;
                            node.sum();
                            return Found::Done;
                        }
                        return Found::Toggle;
                    }
                    Found::Done => {
                        node.measured.clear();
                        node.laid_in = None;
                        node.sent.subtree_clean = false;
                        node.sum();
                        return Found::Done;
                    }
                }
            }
            Found::No
        }
        matches!(walk(self, target), Found::Done)
    }

    pub(crate) fn toggle_expand(&mut self, target: NodeId) -> bool {
        enum Found {
            No,
            Toggle,
            Done,
        }
        fn flip_bool_stacks<M>(node: &mut Node<M>) -> bool {
            let mut flipped = false;
            if let Some(open) = &mut node.owned_open {
                *open = !*open;
                node.sent.drawn_from = None;
                node.sent.subtree_clean = false;
                flipped = true;
            }
            if let Shown::Stack {
                owned: true, shown, ..
            } = &mut node.shown
                && (*shown == Key::of(false) || *shown == Key::of(true))
            {
                *shown = if *shown == Key::of(false) {
                    Key::of(true)
                } else {
                    Key::of(false)
                };
                node.measured.clear();
                node.laid_in = None;
                node.sent.subtree_clean = false;
                node.sum();
                return true;
            }
            for child in &mut node.children {
                // Do not descend into a nested expander row.
                if child.handlers.get().is_some_and(|h| h.toggle_expand) {
                    continue;
                }
                flipped |= flip_bool_stacks(child);
            }
            if flipped {
                node.measured.clear();
                node.laid_in = None;
                node.sent.subtree_clean = false;
                node.sum();
            }
            flipped
        }
        fn walk<M>(node: &mut Node<M>, target: NodeId) -> Found {
            if crate::input::id_of(node) == Some(target) {
                return Found::Toggle;
            }
            if let Some(popover) = &mut node.popover
                && popover.root.toggle_expand(target)
            {
                return Found::Done;
            }
            for child in &mut node.children {
                match walk(child, target) {
                    Found::No => {}
                    Found::Toggle => {
                        let mut flipped = false;
                        for sibling in &mut node.children {
                            flipped |= flip_bool_stacks(sibling);
                        }
                        if flipped {
                            node.measured.clear();
                            node.laid_in = None;
                            node.sent.subtree_clean = false;
                            node.sum();
                            return Found::Done;
                        }
                        return Found::Toggle;
                    }
                    Found::Done => {
                        node.measured.clear();
                        node.laid_in = None;
                        node.sent.subtree_clean = false;
                        node.sum();
                        return Found::Done;
                    }
                }
            }
            Found::No
        }
        matches!(walk(self, target), Found::Done)
    }

    pub(crate) fn expander_open(&self) -> Option<bool> {
        if let Some(open) = self.owned_open {
            return Some(open);
        }
        if let Shown::Stack {
            owned: true, shown, ..
        } = self.shown
        {
            if shown == Key::of(true) {
                return Some(true);
            }
            if shown == Key::of(false) {
                return Some(false);
            }
        }
        self.children.iter().find_map(Self::expander_open)
    }

    pub(crate) fn has_submenu_popover(&self) -> bool {
        self.popover.as_ref().is_some_and(|p| p.options.submenu)
            || self
                .closed_popover
                .as_ref()
                .is_some_and(|p| p.options.submenu)
    }

    pub(crate) fn open_popover(&mut self, id: NodeId, keyed: bool) -> bool
    where
        M: Clone,
    {
        self.open_popover_within(id, false, keyed)
    }

    fn open_popover_within(&mut self, id: NodeId, within: bool, keyed: bool) -> bool
    where
        M: Clone,
    {
        let within = within || crate::input::id_of(self) == Some(id);
        if within {
            if let Some(mut popover) = self.closed_popover.take() {
                popover.root.arrived();
                popover.keyed = keyed;
                self.popover = Some(popover);
                self.sent.subtree_clean = false;
                self.sum();
                return true;
            }
            if self.popover.is_none()
                && let Some((side, build, dismissed)) = self
                    .handlers
                    .get()
                    .and_then(|h| h.lazy_popover.as_ref())
                    .map(|lazy| (lazy.side, Rc::clone(&lazy.build), lazy.dismissed.clone()))
            {
                self.popover = Some(Popover::lazy_owned(side, build(), dismissed, keyed));
                self.sent.subtree_clean = false;
                self.sum();
                return true;
            }
        }
        let mut opened = self
            .children
            .iter_mut()
            .any(|child| child.open_popover_within(id, within, keyed));
        if !opened
            && let Some(popover) = &mut self.popover
            && popover.root.open_popover_within(id, false, keyed)
        {
            opened = true;
        }
        if opened {
            self.sent.subtree_clean = false;
            self.sum();
        }
        opened
    }

    fn close_nested_popovers(&mut self, told: &mut Vec<M>)
    where
        M: Clone,
    {
        if self.popover.as_ref().is_some_and(|p| p.options.owned) {
            self.close_popover(told);
        }
        for child in &mut self.children {
            child.close_nested_popovers(told);
        }
    }

    fn close_popover(&mut self, told: &mut Vec<M>) -> bool
    where
        M: Clone,
    {
        let Some(mut popover) = self.popover.take_if(|popover| popover.options.owned) else {
            return false;
        };
        popover.root.close_nested_popovers(told);
        told.extend(popover.options.dismissed.clone());
        if !popover.lazy {
            popover.root.reset_owned_stacks();
            self.closed_popover = Some(popover);
        }
        self.sent.subtree_clean = false;
        self.sum();
        true
    }

    pub(crate) fn close_popover_at(&mut self, id: NodeId, told: &mut Vec<M>) -> bool
    where
        M: Clone,
    {
        if !self.holds.anchors {
            return false;
        }
        let closed = if self.sent.group.as_ref().is_some_and(|(own, _)| *own == id) {
            self.close_popover(told)
        } else {
            self.children
                .iter_mut()
                .any(|child| child.close_popover_at(id, told))
                || self
                    .popover
                    .as_mut()
                    .is_some_and(|popover| popover.root.close_popover_at(id, told))
        };
        if closed {
            self.sent.subtree_clean = false;
            self.sum();
        }
        closed
    }

    pub(crate) fn read_field(&mut self) -> Option<M> {
        let (Shown::Entry(field), Some(read)) = (
            &mut self.shown,
            self.handlers.get().and_then(|h| h.read.as_ref()),
        ) else {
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

    pub(crate) fn popover_anchor_within(&self) -> Option<NodeId> {
        if self
            .popover
            .as_ref()
            .is_some_and(|popover| popover.options.owned)
        {
            return crate::input::id_of(self);
        }
        self.children.iter().find_map(Self::popover_anchor_within)
    }

    pub(crate) fn expire(&mut self, now: Instant, told: &mut Vec<M>) -> Option<Instant>
    where
        M: Clone,
    {
        if !self.holds.expires {
            return None;
        }
        let mut due = None;
        if let (Some(expiry), Some(after)) = (self.expiry, self.handlers.expires_after()) {
            let at = match expiry {
                _ if self.touched.hovered || self.touched_within => None,
                Expiry::Held => Some(now + after),
                Expiry::At(at) => Some(at),
            };
            self.expiry = match at {
                None => Some(Expiry::Held),
                Some(at) if at <= now => {
                    if let Some(handlers) = self.handlers.get() {
                        if let Some((_, expired)) = &handlers.expires {
                            told.push(expired.clone());
                        } else if let Some((_, expired)) =
                            handlers.run.as_deref().and_then(|r| r.expires.as_ref())
                        {
                            expired();
                        }
                    }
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

    pub(crate) fn arrived(&mut self) {
        self.focus_asked = self.handlers.take_focus();
        for child in &mut self.children {
            child.arrived();
        }
        self.sum();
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

    pub(crate) fn settle(&mut self, cookie: u32, gone: &mut Vec<Self>, told: &mut Vec<M>)
    where
        M: Clone,
    {
        let mut changed = false;
        if self.sent.background_leaving == Some(cookie) {
            self.sent.background_leaving = None;
            self.sent.drawn_from = None;
            changed = true;
        }
        if let Some(pos) = self
            .sent
            .settled_cookies
            .iter()
            .position(|&(_, pending)| pending == cookie)
        {
            self.sent.settled_cookies.swap_remove(pos);
            if self.sent.settled_cookies.is_empty()
                && let Some(message) = self.handlers.get().and_then(|h| h.settled.clone())
            {
                told.push(message);
            }
            changed = true;
        }
        if self.sent.attention_cookie == Some(cookie) {
            self.sent.attention_cookie = None;
            self.sent.drawn_from = None;
            changed = true;
        }
        let mut at = 0;
        while at < self.departing.len() {
            if self.departing[at].cookie == Some(cookie) {
                gone.push(self.departing.remove(at).node);
                changed = true;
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
            changed = true;
        }
        for child in &mut self.children {
            if child.leaving == Some(cookie) {
                child.leaving = None;
                changed = true;
            }
            child.settle(cookie, gone, told);
            if !child.sent.subtree_clean {
                changed = true;
            }
        }
        if changed {
            self.sent.subtree_clean = false;
        }
    }

    pub(crate) fn rebuild_index(&mut self) {
        let mut index = self.sent.index.take().unwrap_or_default();
        index.rebuild(self);
        self.sent.index = Some(index);
    }

    pub(crate) fn tell_settled(&mut self, told: &mut Vec<M>)
    where
        M: Clone,
    {
        if !std::mem::take(&mut self.sent.subtree_settled_now) {
            return;
        }
        if std::mem::take(&mut self.sent.settled_now)
            && let Some(message) = self.handlers.get().and_then(|h| h.settled.clone())
        {
            told.push(message);
        }
        for child in &mut self.children {
            child.tell_settled(told);
        }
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

    #[test]
    fn view_and_node_size_do_not_grow_with_message_size() {
        assert_eq!(
            std::mem::size_of::<View<[u8; 1024]>>(),
            std::mem::size_of::<View<()>>()
        );
        assert_eq!(
            std::mem::size_of::<super::Node<[u8; 1024]>>(),
            std::mem::size_of::<super::Node<()>>()
        );
    }

    #[test]
    fn deep_tree_with_large_message_builds_and_updates_on_small_stack() {
        #[derive(Clone)]
        struct Big(#[expect(dead_code, reason = "inflates message size")] [u8; 1024]);

        fn nested(depth: usize) -> View<Big> {
            use crate::WidgetInput;
            let mut view: View<Big> = label("leaf").on_press(Big([0; 1024])).into();
            for _ in 0..depth {
                view = crate::column![view].into();
            }
            view
        }

        let handle = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let mut root = super::Node::new(nested(64));
                root.update(nested(64), &mut Vec::new());
            })
            .expect("spawn thread");
        handle.join().expect("deep tree did not overflow stack");
    }

    #[test]
    fn holds_tracks_solid_and_per_axis_expands_with_blocking() {
        use crate::{WidgetInput, WidgetLayout, view::empty};

        let plain = super::Node::<()>::new(crate::column![label("a"), empty()].into());
        assert!(!plain.holds.solid);
        assert_eq!(plain.holds.expands, [false, false]);
        assert!(plain.sums_cover());

        let nested_solid =
            super::Node::<()>::new(crate::column![crate::row![empty().input_region()]].into());
        assert!(nested_solid.holds.solid);
        assert!(nested_solid.children[0].holds.solid);
        assert!(nested_solid.sums_cover());

        let blocked_both =
            super::Node::<()>::new(crate::column![empty().expand()].no_expand().into());
        assert_eq!(blocked_both.holds.expands, [false, false]);
        assert_eq!(blocked_both.children[0].holds.expands, [true, true]);
        assert!(blocked_both.sums_cover());

        let width_only =
            super::Node::<()>::new(crate::column![empty().expand()].expand_width().into());
        assert_eq!(width_only.holds.expands, [true, false]);
        assert!(width_only.sums_cover());

        let height_only =
            super::Node::<()>::new(crate::column![empty().expand()].expand_height().into());
        assert_eq!(height_only.holds.expands, [false, true]);
        assert!(height_only.sums_cover());

        let mut alt = super::Node::<()>::new(crate::view::with_alternate(
            empty().no_expand(),
            crate::view::When::Below(500.0),
            empty().expand_width(),
        ));
        assert_eq!(alt.holds.expands, [true, false]);
        assert!(alt.sums_cover());
        alt.swap_shape();
        assert_eq!(alt.holds.expands, [true, false]);
        assert!(alt.sums_cover());
    }
}
