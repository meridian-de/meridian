//! Nodes made from views, and matched with the views of the next describe.

use std::{
    collections::{HashMap, VecDeque},
    panic::Location,
    time::Instant,
};

use meridian_canvas::{Point, Transform};

use super::{
    CentredFit, Departing, Expiry, Fitted, Holds, How, Lazy, LazyRows, Node, Place, Scrolled, Sent,
    Shapes, Shown, Text, Touched,
};
use crate::{
    entry::Field,
    image::FrameSink,
    view::{Alternate, FormPart, FrameFit, Kind, Layout, Look, Pictured, View},
};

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
            Shown::Centred(_) => 14,
            Shown::Columns { .. } => 15,
            Shown::Form(_) => 16,
            Shown::Wrap { .. } => 17,
            Shown::LazyList(_) => 18,
            Shown::Levels(_) => 19,
        }
    }

    pub(crate) fn new(view: View<M>) -> Self {
        let (root, children) = Self::new_shell(view);
        if children.is_empty() {
            return root;
        }
        let mut stack = vec![(root, children.into_iter())];
        loop {
            let Some((mut parent, mut iter)) = stack.pop() else {
                unreachable!("non-empty build stack");
            };
            if let Some(child_view) = iter.next() {
                let (child, grandchildren) = Self::new_shell(child_view);
                if grandchildren.is_empty() {
                    parent.children.push(child);
                    stack.push((parent, iter));
                } else {
                    stack.push((parent, iter));
                    stack.push((child, grandchildren.into_iter()));
                }
            } else {
                parent.sum();
                if let Some((grandparent, _)) = stack.last_mut() {
                    grandparent.children.push(parent);
                } else {
                    return parent;
                }
            }
        }
    }

    fn new_shell(view: View<M>) -> (Self, Vec<View<M>>) {
        let (kind, kept) = match view.kind {
            Kind::Kept(making) => {
                let (made, kept) = making.make();
                (Kind::Overlay(vec![made]), Some(kept))
            }
            kind => (kind, None),
        };
        let (shown, children) = split(kind);
        #[cfg(debug_assertions)]
        warn_duplicate_sibling_keys(&children);
        let left_out = view.layout.for_left_out;
        let shapes = view.alternate.map(|alternate| {
            Box::new(Shapes {
                when: alternate.when,
                other: (alternate.layout, alternate.look),
                taken: false,
            })
        });
        let owned_open = view.look.owned_turn.map(|(open, _)| open);
        let mut node = Self {
            key: view.key,
            site: view.site,
            shown,
            layout: view.layout,
            look: view.look.into_look(),
            shapes,
            handlers: view.handlers,
            children: Vec::with_capacity(children.len()),
            place: Place::default(),
            touched: Touched::default(),
            focus_asked: false,
            focus_typing: false,
            reveal: false,
            revealed: false,
            revealed_centered: false,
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
            measured: VecDeque::new(),
            laid_in: None,
            restless: false,
            touched_within: false,
            hover_told: false,
            holds: Holds::default(),
            told_size: None,
            left_out,
            told_left_out: None,
            told_place: None,
            slide: None,
            kept,
            owned_open,
        };
        node.repopover(view.popover, view.popover_options);
        node.expiry = node
            .handlers
            .expires_after()
            .map(|after| Expiry::At(Instant::now() + after));
        node.sum();
        (node, children)
    }

    pub(super) fn holds_itself(&self) -> Holds {
        let seeks = self.reveal
            || self.revealed
            || self.revealed_centered
            || matches!(&self.shown, Shown::LazyGrid(lazy)
                if lazy.scroll_to.is_some_and(|(generation, _)| lazy.scrolled != Some(generation)))
            || matches!(&self.shown, Shown::LazyList(lazy)
                if lazy.scroll_to.is_some_and(|(generation, _)| lazy.scrolled != Some(generation)));
        let handlers = self.handlers.get();
        let run = handlers.and_then(|h| h.run.as_deref());
        let laid_out = self.popover.is_some()
            || handlers.is_some_and(|h| {
                h.placed.is_some()
                    || h.sized.is_some()
                    || h.left_out.is_some()
                    || h.middle_fit.is_some()
                    || h.scrolled.is_some()
                    || h.scrolled_bounds.is_some()
                    || h.turned.is_some()
            })
            || run.is_some_and(|r| {
                r.placed.is_some()
                    || r.sized.is_some()
                    || r.left_out.is_some()
                    || r.middle_fit.is_some()
            });
        let height_for_width = self.layout.leaves_out
            || self.layout.aspect_fit.is_some()
            || match &self.shown {
                Shown::Label(text) => text.label.wrap,
                Shown::Entry(field) => field.lines,
                Shown::LazyGrid(lazy) => lazy.fit.is_some(),
                Shown::Columns { .. } | Shown::Wrap { .. } | Shown::Form(_) => true,
                Shown::Scroll(scrolled) => scrolled.paged.is_some(),
                _ => false,
            };
        Holds {
            asks: self.focus_asked,
            anchors: self.popover.is_some() || self.tooltip.is_some(),
            seeks,
            breaks: self.shapes.is_some()
                || matches!(
                    self.shown,
                    Shown::Stack {
                        narrow: Some(_),
                        ..
                    }
                ),
            held_scaled: self.look.held_scale.is_some(),
            expires: self.expiry.is_some(),
            modal: self.handlers.modal(),
            autofocus: self.handlers.autofocus(),
            take_focus: self.handlers.take_focus(),
            pointer_hover: handlers.is_some_and(|h| h.pointer.is_some() || h.hover.is_some()),
            tooltip: handlers.is_some_and(|h| h.tooltip.is_some()),
            laid_out,
            scroll: matches!(self.shown, Shown::Scroll(_)),
            lazy_list: matches!(self.shown, Shown::LazyList(_)),
            entry: matches!(self.shown, Shown::Entry(_))
                || matches!(&self.shown, Shown::Label(text) if text.label.selectable),
            submenu: self.has_submenu_popover(),
            direct_pointer: handlers
                .and_then(|h| h.direct.as_deref())
                .is_some_and(|d| d.pointer.is_some()),
            height_for_width,
            live_aspect: self.layout.aspect_fit.is_some()
                && matches!(self.shown, Shown::Picture(Pictured::Live { .. })),
            solid: self.handlers.solid(),
            folds: self.look.folds
                || self.shapes.as_ref().is_some_and(|s| s.other.1.folds)
                || !self.departing.is_empty(),
            expands: [false; 2],
        }
    }

    /// Invalidates cached layout along any path holding a `FrameSink` with
    /// `aspect_fit` whose frame dimensions changed since it was last measured.
    pub(crate) fn sync_live_aspect(&mut self) -> bool {
        if !self.holds.live_aspect {
            return false;
        }
        let mut changed = false;
        if self.layout.aspect_fit.is_some()
            && let Shown::Picture(Pictured::Live {
                sink,
                transform,
                measured,
                ..
            }) = &mut self.shown
        {
            let current = oriented_size(sink.size(), *transform);
            if *measured != current {
                *measured = current;
                changed = true;
            }
        }
        for child in &mut self.children {
            changed |= child.sync_live_aspect();
        }
        if changed {
            self.measured.clear();
            self.laid_in = None;
            self.sent.drawn_from = None;
            self.sent.subtree_clean = false;
        }
        changed
    }

    /// Takes on `layout` and `look`, and `alternate` for while its
    /// condition holds, keeping the one of them it has now: whether that is
    /// laid out otherwise than it was, and whether its look changed.
    fn reshape(
        &mut self,
        layout: Layout,
        look: Look,
        alternate: Option<Box<Alternate>>,
    ) -> (bool, bool) {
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
        let layout_changed = self.layout != layout || when(&self.shapes) != when(&shapes);
        let look_changed = self.look != look;
        self.layout = layout;
        self.look = look;
        self.shapes = shapes;
        (layout_changed, look_changed)
    }

    pub(crate) fn update(&mut self, view: View<M>, gone: &mut Vec<Self>) -> bool {
        let (changed, structure_changed) = self.update_with(view, gone, false);
        if structure_changed {
            self.sent.invalidate_index();
        }
        changed
    }

    fn update_with(
        &mut self,
        view: View<M>,
        gone: &mut Vec<Self>,
        slide_out: bool,
    ) -> (bool, bool) {
        let was_scroll = matches!(self.shown, Shown::Scroll(_));
        let (mut changed, children) = self.update_self(view, gone);
        let mut structure_changed = was_scroll != matches!(self.shown, Shown::Scroll(_));
        let child_slide_out =
            matches!(&self.shown, Shown::Scroll(scrolled) if scrolled.paged.is_some());
        if let Some(children) = children {
            let (children_changed, children_restructured) =
                self.update_children(children, gone, slide_out, child_slide_out);
            changed |= children_changed;
            structure_changed |= children_restructured;
        }
        if changed {
            self.measured.clear();
            self.laid_in = None;
        }
        if changed
            || self.sent.drawn_from.is_none()
            || self.children.iter().any(|child| !child.sent.subtree_clean)
        {
            self.sent.subtree_clean = false;
        }
        self.sum();
        (changed, structure_changed)
    }

    fn update_self(&mut self, view: View<M>, gone: &mut Vec<Self>) -> (bool, Option<Vec<View<M>>>) {
        self.site = view.site;
        let (kind, as_it_was) = self.unkept(view.kind);
        let (shown, children) = split(kind);
        let (mut changed, look_changed) =
            self.reshape(view.layout, view.look.into_look(), view.alternate);
        match self.look.owned_turn {
            Some((initial, _)) => {
                self.owned_open.get_or_insert(initial);
            }
            None => {
                self.owned_open = None;
            }
        }
        let was_insensitive = self.handlers.insensitive();
        let was_popover_owned = self.popover.as_ref().is_some_and(|p| p.options.owned);
        if view.handlers.expires_after().is_none() {
            self.expiry = None;
        } else if self.handlers.expires_after().is_none() {
            self.expiry = view
                .handlers
                .expires_after()
                .map(|after| Expiry::At(Instant::now() + after));
        }
        let cleared_tooltip = if view.handlers.tooltip().is_none() {
            self.rest = None;
            self.tooltip.take().is_some()
        } else {
            false
        };
        self.handlers = view.handlers;
        self.repopover(view.popover, view.popover_options);
        let mut draw_dirty = changed
            || look_changed
            || cleared_tooltip
            || was_insensitive != self.handlers.insensitive()
            || was_popover_owned != self.popover.as_ref().is_some_and(|p| p.options.owned);
        let (shown_changed, shown_dirty) = self.update_shown(shown, &children, gone);
        changed |= shown_changed;
        draw_dirty |= shown_dirty;
        if draw_dirty {
            self.sent.drawn_from = None;
            self.sent.subtree_clean = false;
        }
        // A lazy grid's cells and a lazy list's rows are made as they are laid out.
        let children = (!matches!(self.shown, Shown::LazyGrid(_) | Shown::LazyList(_))
            && !as_it_was)
            .then_some(children);
        (changed, children)
    }

    fn update_shown(
        &mut self,
        shown: Shown<M>,
        children: &[View<M>],
        gone: &mut Vec<Self>,
    ) -> (bool, bool) {
        if let Some(pair) = update_stack(&mut self.shown, &shown, children) {
            return pair;
        }
        match (&mut self.shown, shown) {
            (Shown::Label(text), Shown::Label(new)) => update_label(text, *new),
            (Shown::Entry(field), Shown::Entry(new)) => (field.redescribed(&new), true),
            (Shown::Scroll(scrolled), Shown::Scroll(new)) => update_scroll(scrolled, &new),
            (Shown::LazyGrid(lazy), Shown::LazyGrid(new)) => (update_lazy_grid(lazy, *new), true),
            (Shown::LazyList(lazy), Shown::LazyList(new)) => (update_lazy_list(lazy, *new), true),
            // How a form's part is laid out is its form's fit to say.
            (Shown::Form(fitted), Shown::Form(new)) => {
                if fitted.same_part(new) {
                    (false, false)
                } else {
                    *fitted = new;
                    (true, true)
                }
            }
            (
                Shown::Picture(Pictured::Live {
                    sink: old_sink,
                    fit: old_fit,
                    transform: old_transform,
                    measured,
                }),
                Shown::Picture(Pictured::Live {
                    sink: new_sink,
                    fit: new_fit,
                    transform: new_transform,
                    ..
                }),
            ) => update_live_picture(
                self.layout.aspect_fit.is_some(),
                (old_sink, old_fit, old_transform, measured),
                (new_sink, new_fit, new_transform),
            ),
            (Shown::Centred(_), Shown::Centred(_)) => (false, false),
            (shown, new) => {
                let changed = !shown.lays_out_as(&new);
                let mut dirty = !shown.drawn_as(&new);
                *shown = new;
                if matches!(self.shown, Shown::LazyGrid(_) | Shown::LazyList(_)) {
                    gone.append(&mut self.children);
                    dirty = true;
                }
                (changed, dirty)
            }
        }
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

    fn update_children(
        &mut self,
        views: Vec<View<M>>,
        gone: &mut Vec<Self>,
        slide_out: bool,
        child_slide_out: bool,
    ) -> (bool, bool) {
        #[cfg(debug_assertions)]
        warn_duplicate_sibling_keys(&views);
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
            let mut structure_changed = false;
            for (node, view) in self.children.iter_mut().zip(views) {
                let (c, s) = node.update_with(view, gone, child_slide_out);
                changed |= c;
                structure_changed |= s;
            }
            return (changed, structure_changed);
        }
        (
            self.update_children_reordered(views, gone, slide_out, child_slide_out),
            true,
        )
    }

    fn update_children_reordered(
        &mut self,
        views: Vec<View<M>>,
        gone: &mut Vec<Self>,
        slide_out: bool,
        child_slide_out: bool,
    ) -> bool {
        self.sent.drawn_from = None;
        self.sent.subtree_clean = false;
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
                changed |= node.update_with(view, gone, child_slide_out).0;
                node
            } else {
                changed = true;
                let mut node = Self::new(view);
                node.arrived();
                node
            };
            self.children.push(child);
        }
        if slide_out {
            // Sliding-out pages at slots occupied by live pages would overlap them.
            let live = self.children.len();
            let mut idx = 0;
            while idx < self.departing.len() {
                if self.departing[idx].slide_out && self.departing[idx].at < live {
                    gone.push(self.departing.remove(idx).node);
                } else {
                    idx += 1;
                }
            }
        }
        // A crossfading stack fades out a view taken off it as it would
        // one it hid.
        let crossfade = match self.shown {
            Shown::Stack {
                crossfade, slide, ..
            } => crossfade.or(slide.map(|(spring, _)| spring)),
            _ => None,
        };
        for (at, node) in kept.into_iter().enumerate() {
            let Some(node) = node else {
                continue;
            };
            if slide_out && node.sent.group.is_some() && at >= self.children.len() {
                self.departing.push(Departing {
                    at,
                    spring: meridian_motion::Spring::SMOOTH,
                    node,
                    cookie: None,
                    shift: Point::default(),
                    slide_out: true,
                });
                continue;
            }
            match (node.look.spring)
                .or(node.look.fade.map(|fade| fade.spring))
                .or(crossfade)
                .filter(|_| node.sent.group.is_some())
            {
                Some(spring) => self.departing.push(Departing {
                    at,
                    spring,
                    node,
                    cookie: None,
                    shift: Point::default(),
                    slide_out: false,
                }),
                None => gone.push(node),
            }
        }
        changed
    }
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
        Kind::Form(..) => 16,
        Kind::Wrap(_) => 17,
        Kind::LazyList(_) => 18,
        Kind::Levels(_) => 19,
    }
}

fn same_site(a: &Location<'static>, b: &Location<'static>) -> bool {
    std::ptr::eq(a, b) || a.line() == b.line() && a.column() == b.column() && a.file() == b.file()
}

#[cfg(debug_assertions)]
fn warn_duplicate_sibling_keys<M>(views: &[View<M>]) {
    if views.len() < 2 {
        return;
    }
    if views.len() <= 16 {
        for (at, view) in views.iter().enumerate() {
            let Some(key) = view.key else {
                continue;
            };
            if views[at + 1..].iter().any(|other| other.key == Some(key)) {
                tracing::warn!(
                    "duplicate sibling key {key:?} at {} (sibling keys must be unique)",
                    view.site
                );
                return;
            }
        }
        return;
    }
    let mut seen = std::collections::HashSet::with_capacity(views.len());
    for view in views {
        if let Some(key) = view.key
            && !seen.insert(key)
        {
            tracing::warn!(
                "duplicate sibling key {key:?} at {} (sibling keys must be unique)",
                view.site
            );
            return;
        }
    }
}

/// Which of `nodes` each of `views` takes on, if any: the one of its kind
/// with its key; without a key, the next of its kind made where it was
/// made, so a sibling coming or going before it moves nothing onto it;
/// else, for a view made somewhere new, the one in its place, as one
/// branch of an `if` changes into the other.
fn matched<M>(nodes: &[Node<M>], views: &[View<M>]) -> Vec<Option<usize>> {
    let mut claimed = vec![false; nodes.len()];
    let mut made: Vec<(&'static Location<'static>, u8, VecDeque<usize>)> = Vec::new();
    let use_key_map = nodes.len() > 16;
    let mut keyed: HashMap<(crate::view::Key, u8), VecDeque<usize>> = if use_key_map {
        HashMap::with_capacity(nodes.len())
    } else {
        HashMap::new()
    };
    for (at, node) in nodes.iter().enumerate() {
        let sort = node.sort();
        if let Some(key) = node.key {
            if use_key_map {
                keyed.entry((key, sort)).or_default().push_back(at);
            }
            continue;
        }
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
                Some(key) if use_key_map => {
                    keyed.get_mut(&(key, sort)).and_then(VecDeque::pop_front)
                }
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

fn update_label(text: &mut Text, new: Text) -> (bool, bool) {
    let reset = text.label.text != new.label.text
        || text.label.font != new.label.font
        || text.label.ellipsize != new.label.ellipsize
        || text.label.in_middle != new.label.in_middle
        || text.label.wrap != new.label.wrap
        || text.label.centred != new.label.centred
        || text.label.lines != new.label.lines
        || text.label.fitting.map(f32::to_bits) != new.label.fitting.map(f32::to_bits)
        || text.label.widest.map(f32::to_bits) != new.label.widest.map(f32::to_bits)
        || text.label.spans != new.label.spans;
    if reset {
        *text = new;
        return (true, true);
    }
    let dirty = text.label.color != new.label.color
        || text.label.links != new.label.links
        || text.label.selectable != new.label.selectable;
    text.label.color = new.label.color;
    text.label.links = new.label.links;
    if !new.label.selectable {
        text.selection = None;
    }
    text.label.selectable = new.label.selectable;
    (false, dirty)
}

// Which of a stack by width or room shows is the layout's to say;
// an owned stack keeps its active child while that child still exists.
fn update_stack<M>(
    old: &mut Shown<M>,
    new: &Shown<M>,
    children: &[View<M>],
) -> Option<(bool, bool)> {
    let (
        Shown::Stack {
            shown,
            narrow,
            fits,
            owned,
            crossfade,
            slide,
            ..
        },
        Shown::Stack {
            shown: new_shown,
            narrow: new_narrow,
            fits: new_fits,
            owned: new_owned,
            crossfade: new_crossfade,
            slide: new_slide,
            ..
        },
    ) = (old, new)
    else {
        return None;
    };
    let changed = match (
        &mut *narrow,
        *new_narrow,
        *fits && *new_fits,
        *owned && *new_owned,
    ) {
        (Some(below), Some(new_below), _, _) => {
            let changed = below.to_bits() != new_below.to_bits();
            *below = new_below;
            changed
        }
        (_, _, true, _) => false,
        (_, _, _, true) => {
            let changed = !children.iter().any(|child| child.key == Some(*shown));
            if changed {
                *shown = *new_shown;
            }
            changed
        }
        _ => return None,
    };
    let dirty = changed || *crossfade != *new_crossfade || *slide != *new_slide;
    *crossfade = *new_crossfade;
    *slide = *new_slide;
    Some((changed, dirty))
}

fn update_live_picture(
    has_aspect_fit: bool,
    (old_sink, old_fit, old_transform, measured): (
        &mut FrameSink,
        &mut FrameFit,
        &mut Transform,
        &mut Option<(u32, u32)>,
    ),
    (new_sink, new_fit, new_transform): (FrameSink, FrameFit, Transform),
) -> (bool, bool) {
    let current = oriented_size(new_sink.size(), new_transform);
    let size_changed = has_aspect_fit && *measured != current;
    let drawn_changed =
        *old_sink != new_sink || *old_fit != new_fit || *old_transform != new_transform;
    *old_sink = new_sink;
    *old_fit = new_fit;
    *old_transform = new_transform;
    if size_changed {
        *measured = current;
    }
    (size_changed, size_changed || drawn_changed)
}

fn update_scroll(scrolled: &mut Scrolled, new: &Scrolled) -> (bool, bool) {
    if new.scroll_to.is_none() {
        scrolled.applied_target = None;
    }
    let target_changed = new
        .scroll_to
        .is_some_and(|target| scrolled.applied_target != Some(target.generation));
    let anchor_changed = scrolled.preserve_anchor != new.preserve_anchor;
    let axis_changed = scrolled.axis != new.axis;
    let scroll_changed = axis_changed
        || scrolled.grows != new.grows
        || scrolled.base_bar_start.to_bits() != new.base_bar_start.to_bits()
        || scrolled.bar_ends.1.to_bits() != new.bar_ends.1.to_bits()
        || target_changed
        || anchor_changed;
    let covered_changed = scrolled.base_covered.to_bits() != new.base_covered.to_bits()
        || scrolled.covered_bottom.to_bits() != new.covered_bottom.to_bits()
        || scrolled.hide_scrollbar != new.hide_scrollbar
        || scrolled.cross_bleed.0.to_bits() != new.cross_bleed.0.to_bits()
        || scrolled.cross_bleed.1.to_bits() != new.cross_bleed.1.to_bits();
    let mut changed = scroll_changed || covered_changed;
    let mut dirty = changed;
    scrolled.axis = new.axis;
    scrolled.grows = new.grows;
    scrolled.base_bar_start = new.base_bar_start;
    scrolled.bar_ends = (new.base_bar_start + scrolled.pinned_height, new.bar_ends.1);
    scrolled.base_covered = new.base_covered;
    scrolled.covered = new.base_covered + scrolled.pinned_height;
    scrolled.covered_bottom = new.covered_bottom;
    scrolled.scroll_to = new.scroll_to;
    scrolled.preserve_anchor = new.preserve_anchor;
    scrolled.hide_scrollbar = new.hide_scrollbar;
    scrolled.cross_bleed = new.cross_bleed;
    if !scrolled.preserve_anchor || axis_changed {
        scrolled.anchors.clear();
    }
    match (&mut scrolled.paged, new.paged) {
        (Some(paged), Some(new)) if paged.asked != new.asked => {
            paged.asked = new.asked;
            paged.turning = true;
            changed = true;
            dirty = true;
        }
        (Some(_), Some(_)) => {}
        (paged, new) => {
            let flipped = paged.is_some() != new.is_some();
            changed |= flipped;
            dirty |= flipped;
            *paged = new;
        }
    }
    (changed, dirty)
}

fn update_lazy_grid<M>(lazy: &mut Lazy<M>, new: Lazy<M>) -> bool {
    let changed = !lazy.lays_out_as(&new) || new.scroll_to.map(|(key, _)| key) != lazy.scrolled;
    let built = std::mem::take(&mut lazy.built);
    *lazy = Lazy {
        built,
        rebuild: true,
        laid_columns: lazy.laid_columns,
        scrolled: lazy.scrolled,
        band: lazy.band,
        laid_window: None,
        laid_raised: None,
        #[cfg(debug_assertions)]
        warned_unbounded: lazy.warned_unbounded,
        ..new
    };
    changed
}

fn update_lazy_list<M>(lazy: &mut LazyRows<M>, new: LazyRows<M>) -> bool {
    let changed = !lazy.lays_out_as(&new) || new.scroll_to.map(|(key, _)| key) != lazy.scrolled;
    let built = std::mem::take(&mut lazy.built);
    let mut heights = std::mem::take(&mut lazy.heights);
    heights.resize(new.count, None);
    *lazy = LazyRows {
        built,
        rebuild: true,
        scrolled: lazy.scrolled,
        heights,
        known_sum: 0.0,
        known_count: 0,
        laid_width: lazy.laid_width,
        laid_window: None,
        heights_changed: false,
        #[cfg(debug_assertions)]
        warned_unbounded: lazy.warned_unbounded,
        ..new
    };
    lazy.recompute_known();
    changed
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
        Kind::Centred(children) => (Shown::Centred(CentredFit::default()), children),
        Kind::Form(part, children) => (
            Shown::Form(match part {
                FormPart::Form { most } => Fitted::Form { most },
                FormPart::Row => Fitted::Row { how: How::Trailing },
            }),
            children,
        ),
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
        Kind::Wrap(wrap) => (
            Shown::Wrap {
                spacing: wrap.spacing,
                item_width: wrap.item_width,
            },
            wrap.children,
        ),
        Kind::Stack(stack) => (
            Shown::Stack {
                shown: stack.shown,
                narrow: stack.narrow,
                fits: stack.fits,
                owned: stack.owned,
                size_to_active: stack.size_to_active,
                crossfade: stack.crossfade,
                slide: stack.slide,
            },
            stack.children,
        ),
        Kind::Icon(icon) => (Shown::Icon(*icon), Vec::new()),
        Kind::Picture(path) => (Shown::Picture(path), Vec::new()),
        Kind::Spinner => (Shown::Spinner, Vec::new()),
        Kind::Path(path) => (Shown::Path(*path), Vec::new()),
        Kind::Levels(spec) => (Shown::Levels(spec), Vec::new()),
        Kind::Marquee(content, widest) => (Shown::Marquee(widest), vec![*content]),
        Kind::Scroll(scroll) => split_scroll(*scroll),
        Kind::LazyGrid(grid) => (split_lazy_grid(*grid), Vec::new()),
        Kind::LazyList(list) => (split_lazy_list(*list), Vec::new()),
        Kind::Label(label) => (
            Shown::Label(Box::new(Text {
                font: label.font.clone(),
                label: *label,
                whole: None,
                fitted: None,
                selection: None,
            })),
            Vec::new(),
        ),
        Kind::Entry(entry) => (split_entry(*entry), Vec::new()),
        Kind::Empty => (Shown::Empty, Vec::new()),
        Kind::Kept(making) => (Shown::Overlay, vec![making.make().0]),
        Kind::Styled(_) => unreachable!("a view made in the style is made before it is shown"),
    }
}

fn split_scroll<M>(scroll: crate::view::Scroll<M>) -> (Shown<M>, Vec<View<M>>) {
    let mut children = vec![*scroll.content];
    if let Some(pinned) = scroll.pinned {
        children.push(*pinned);
    }
    let scrolled = Scrolled::new(
        scroll.axis,
        scroll.grows,
        scroll.paged,
        (
            scroll.bar_ends.effective(),
            scroll.covered,
            scroll.covered_bottom,
        ),
        scroll.scroll_to,
        (
            scroll.preserve_anchor,
            scroll.hide_scrollbar,
            scroll.cross_bleed,
        ),
    );
    (Shown::Scroll(Box::new(scrolled)), children)
}

fn split_lazy_grid<M>(grid: crate::view::LazyGrid<M>) -> Shown<M> {
    Shown::LazyGrid(Box::new(Lazy {
        columns: grid.columns,
        fit: grid.fit,
        kept_width: grid.kept_width,
        laid_columns: grid.columns,
        scroll_to: grid.scroll_to,
        scrolled: None,
        count: grid.count,
        cell: grid.cell,
        spacing: grid.spacing,
        build: grid.build,
        built: Vec::new(),
        rebuild: false,
        band: None,
        raised: grid.raised,
        laid_window: None,
        laid_raised: None,
        #[cfg(debug_assertions)]
        warned_unbounded: false,
    }))
}

fn split_lazy_list<M>(list: crate::view::LazyList<M>) -> Shown<M> {
    Shown::LazyList(Box::new(LazyRows {
        count: list.count,
        estimated: list.estimated,
        spacing: list.spacing,
        scroll_to: list.scroll_to,
        scrolled: None,
        build: list.build,
        built: Vec::new(),
        rebuild: false,
        heights: vec![None; list.count],
        known_sum: 0.0,
        known_count: 0,
        laid_width: None,
        laid_window: None,
        heights_changed: false,
        #[cfg(debug_assertions)]
        warned_unbounded: false,
    }))
}

fn split_entry<M>(entry: crate::view::Entry) -> Shown<M> {
    let mut field = Field::new(entry.text, entry.secret, entry.placeholder, entry.font);
    field.color = entry.color;
    field.revealed = entry.revealed;
    field.owned_reveal = entry.owned_reveal;
    field.read_only = entry.read_only;
    field.natural_width = entry.natural_width;
    field.digits = entry.digits;
    field.centred = entry.centred;
    field.lines = entry.lines;
    field.submit_on_enter = entry.submit_on_enter;
    field.kept = entry.kept;
    field.completion = entry.completion;
    field.focus_selects = entry.focus_selects;
    field.line_numbers = entry.line_numbers;
    field.highlights = entry.highlights;
    field.active_highlight = entry.active_highlight;
    field.spans = entry.spans;
    field.complete();
    Shown::Entry(Box::new(field))
}

fn oriented_size(
    size: Option<(u32, u32)>,
    transform: meridian_canvas::Transform,
) -> Option<(u32, u32)> {
    size.map(|(w, h)| {
        if transform.swaps_axes() {
            (h, w)
        } else {
            (w, h)
        }
    })
}

#[cfg(test)]
mod tests {
    use meridian_motion::Spring;
    use meridian_style::{Choices, Style};
    use meridian_text::Typesetter;

    use super::Shown;
    use crate::{
        Axis, View, WidgetLayout, WidgetMotion, draw::drawn, entry, input::id_of, label, lazy_list,
        scroll,
    };

    fn entry_list(count: usize) -> View<()> {
        scroll(
            Axis::Down,
            lazy_list(count, 40.0, |at| {
                entry(&format!("Row {at}")).min_size(0.0, 40.0)
            }),
        )
        .into()
    }

    #[test]
    fn lazy_list_update_reuses_live_rows_and_preserves_state() {
        let style = Style::new(Choices::default());
        let mut root = drawn(entry_list(20), 200.0, 120.0);
        let row_id = id_of(&root.children[0].children[0]).expect("first row is drawn");
        root.children[0].children[0].touched.focused = true;
        root.children[0].children[0].touched.hovered = true;
        if let Shown::Entry(field) = &mut root.children[0].children[0].shown {
            field.select_all();
        } else {
            unreachable!("first row is an entry");
        }

        let mut gone = Vec::new();
        root.update(entry_list(21).styled_in(&style), &mut gone);
        assert!(
            gone.is_empty(),
            "updating a lazy list must not move live rows into gone"
        );
        assert!(
            !root.children[0].children.is_empty(),
            "live rows must remain until layout reconciles them"
        );

        let mut typesetter = Typesetter::default();
        root.allocate_root(root.place, &mut typesetter);
        let row0 = &root.children[0].children[0];
        assert_eq!(
            id_of(row0),
            Some(row_id),
            "live row node must be reused across update"
        );
        assert!(row0.touched.focused, "reused row must keep focus state");
        assert!(row0.touched.hovered, "reused row must keep hover state");
        let Shown::Entry(field) = &row0.shown else {
            unreachable!("first row is an entry");
        };
        assert_eq!(
            field.selection(),
            0..5,
            "reused entry row must keep selection"
        );
    }

    #[test]
    fn replacing_container_with_lazy_list_moves_previous_children_to_gone() {
        let style = Style::new(Choices::default());
        let old: View<()> = crate::column![
            label("Old 1").fade_transition(Spring::SMOOTH),
            label("Old 2"),
        ]
        .into();
        let mut root = drawn(old, 200.0, 120.0);
        assert_eq!(root.children.len(), 2);

        let replacement: View<()> =
            lazy_list(4, 40.0, |at| label(format!("Row {at}")).min_size(0.0, 40.0)).into();
        let mut gone = Vec::new();
        root.update(replacement.styled_in(&style), &mut gone);
        assert_eq!(
            gone.len(),
            2,
            "previous container children must move directly to gone"
        );
        assert!(
            root.children.is_empty(),
            "previous container children must be cleared"
        );
        assert!(
            root.departing.is_empty(),
            "replaced container children must not linger in departing"
        );
        assert!(
            root.sent.drawn_from.is_none(),
            "replacing into a lazy list must invalidate draw cache"
        );
    }

    #[test]
    fn rotated_live_frame_aspect_stays_stable_across_sync_and_update() {
        use meridian_canvas::Transform;

        use crate::{
            image::FrameSink,
            view::{FrameFit, Pictured, frame_sink_with},
        };

        let sink = FrameSink::headless();
        let initial = vec![0_u8; 40 * 20 * 4];
        assert!(sink.update_pixels(40, 20, 40 * 4, &initial));

        let make_view = || -> View<()> {
            frame_sink_with(&sink, FrameFit::Contain, Transform::_90).aspect_fit(200.0, 200.0)
        };

        let style = Style::new(Choices::default());
        let mut root = drawn(make_view().styled_in(&style), 200.0, 200.0);
        let mut gone = Vec::new();
        root.update(make_view().styled_in(&style), &mut gone);

        assert!(
            !root.sync_live_aspect(),
            "sync_live_aspect must not flip measured size on a 90-degree rotated FrameSink"
        );
        assert!(
            !root.update(make_view().styled_in(&style), &mut gone),
            "subsequent update must not invalidate layout after sync_live_aspect"
        );

        let resized = vec![0_u8; 60 * 30 * 4];
        assert!(sink.update_pixels(60, 30, 60 * 4, &resized));
        assert!(
            root.sync_live_aspect(),
            "sync_live_aspect must detect genuine FrameSink size changes"
        );
        assert!(
            matches!(
                root.shown,
                Shown::Picture(Pictured::Live {
                    measured: Some((30, 60)),
                    ..
                })
            ),
            "sync_live_aspect must store axis-swapped dimensions for 90-degree transform"
        );
        assert!(
            !root.update(make_view().styled_in(&style), &mut gone),
            "update after resized sync_live_aspect must see matching swapped dimensions"
        );
    }
}
