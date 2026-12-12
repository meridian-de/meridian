//! The keyboard's focus on a surface's views: the view keys go to first,
//! then the views it is in, moved by Tab and by presses; Enter and Space
//! press it, and a text field with it is typed in.

use std::{ops::ControlFlow, time::Instant};

use meridian_canvas::NodeId;
use meridian_text::Typesetter;

use crate::{
    access::Role,
    entry::{Composed, Field, Secret, Struck},
    input::{
        DOUBLE_CLICK, Frame, NEAR, Pressed, Secondary, deepest, drawn_at, find, find_mut, id_of,
        secondary,
    },
    tree::{Node, Place, Shown},
    view::{HandlerBox, Keystroke, Keysym},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Clip {
    Paste(NodeId),
    Copy(String),
}

#[derive(Debug, Default)]
pub(crate) struct Focus {
    node: Option<NodeId>,
    visible: bool,
    keyboard: bool,
    spaced: Option<NodeId>,
    selecting: Option<NodeId>,
    clicked: Option<(NodeId, Instant, (f32, f32))>,
    within: Vec<NodeId>,
    revealing: bool,
    in_modal: bool,
    outside: Option<NodeId>,
    pub(crate) pressed: Pressed,
}

impl Focus {
    pub(crate) fn keyboard(&mut self, on: bool) {
        self.keyboard = on;
        self.spaced = None;
    }

    pub(crate) fn focused(&self) -> Option<NodeId> {
        self.node.filter(|_| self.keyboard)
    }

    pub(crate) fn has_keyboard(&self) -> bool {
        self.keyboard
    }

    pub(crate) fn show(&mut self) {
        self.visible = true;
    }

    pub(crate) fn focus_on(&mut self, id: NodeId) {
        self.node = Some(id);
        self.visible = true;
        self.revealing = true;
    }

    pub(crate) fn pressed<M>(
        &mut self,
        root: &mut Node<M>,
        (x, y): (f32, f32),
        selects: bool,
        extend: bool,
        time: Instant,
        typesetter: &mut Typesetter,
    ) -> bool {
        let at = (x, y);
        let focusable = deepest(root, Frame::SURFACE, at, &|node| node.focusable());
        let id = match (framed_field(root, at, focusable), focusable) {
            (Some(field), _) => field,
            (None, Some(id)) => {
                let declined = deepest(root, Frame::SURFACE, at, &|node| {
                    node.focusable()
                        || node
                            .handlers
                            .get()
                            .is_some_and(|h| h.focusable == Some(false))
                });
                if declined != Some(id) {
                    return false;
                }
                id
            }
            (None, None) => return false,
        };
        let extend = extend && self.node == Some(id);
        self.node = Some(id);
        self.visible = false;
        let Some((field, place)) = entry(root, id) else {
            if let Some((text, place, aligned)) = selectable_label(root, id) {
                let (origin_x, origin_y) = text
                    .origin(place.width, place.height, aligned)
                    .unwrap_or((0.0, 0.0));
                let local = (place.across(x) - origin_x, place.down(y) - origin_y);
                text.point(local, extend);
                let again = !extend
                    && self
                        .clicked
                        .take()
                        .is_some_and(|(clicked, when, (from_x, from_y))| {
                            clicked == id
                                && time.saturating_duration_since(when) <= DOUBLE_CLICK
                                && f32::hypot(x - from_x, y - from_y) <= NEAR
                        });
                if selects && again {
                    text.select_word();
                    self.selecting = None;
                } else {
                    self.clicked = selects.then_some((id, time, (x, y)));
                    self.selecting = selects.then_some(id);
                }
                return true;
            }
            return custom_ime_of(root, id).is_some();
        };
        let (across, down) = field_point(field, place, (x, y), typesetter);
        field.point(across, down, extend, typesetter);
        let again = !extend
            && self
                .clicked
                .take()
                .is_some_and(|(clicked, when, (from_x, from_y))| {
                    clicked == id
                        && time.saturating_duration_since(when) <= DOUBLE_CLICK
                        && f32::hypot(x - from_x, y - from_y) <= NEAR
                });
        if selects && again {
            field.select_word(typesetter);
            self.selecting = None;
        } else {
            self.clicked = selects.then_some((id, time, (x, y)));
            self.selecting = selects.then_some(id);
        }
        true
    }

    pub(crate) fn pointed<M>(
        &mut self,
        root: &mut Node<M>,
        (x, y): (f32, f32),
        typesetter: &mut Typesetter,
    ) {
        let Some(id) = self.selecting else {
            return;
        };
        if let Some((field, place)) = entry(root, id) {
            let (across, down) = field_point(field, place, (x, y), typesetter);
            field.point(across, down, true, typesetter);
        } else if let Some((text, place, aligned)) = selectable_label(root, id) {
            let (origin_x, origin_y) = text
                .origin(place.width, place.height, aligned)
                .unwrap_or((0.0, 0.0));
            text.point((place.across(x) - origin_x, place.down(y) - origin_y), true);
        }
    }

    pub(crate) fn let_go(&mut self) {
        self.selecting = None;
    }

    pub(crate) fn key<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        keystroke: &Keystroke,
        typesetter: &mut Typesetter,
        told: &mut Vec<M>,
    ) -> Option<Clip> {
        self.settle(root);
        let active = scope(root);
        let mut path = Vec::new();
        if let Some(id) = self.node {
            holding(active, id, &mut path);
        }
        if direct_key_consumed(active, &path, keystroke) {
            return None;
        }
        if let Some(message) = path.last().copied().and_then(|n| key_handler(n, keystroke)) {
            told.push(message);
            return None;
        }
        let focused = self.node.filter(|_| !path.is_empty());
        if let Some(id) = focused
            && let ControlFlow::Break(clip) = field_key(root, id, keystroke, typesetter, told)
        {
            return clip;
        }
        let active = scope(root);
        if let Some(message) = ancestor_key(active, focused, keystroke) {
            told.push(message);
            return None;
        }
        if let Some(switch) = key_switch_target(active, focused, keystroke) {
            self.pressed.switches.push(switch);
            return None;
        }
        if let Some(message) = self.stepped(root, keystroke) {
            told.push(message);
            return None;
        }
        if self.opened_or_jumped(root, keystroke) {
            return None;
        }
        let node =
            focused.and_then(|id| find_mut(root, id, Frame::SURFACE).map(|(node, _)| &*node));
        if keystroke.pressed
            && let Some(value) =
                node.and_then(|node| node.handlers.get()?.access.as_ref()?.value.as_ref())
            && let Some(message) = value.keyed(keystroke.keysym)
        {
            told.push(message);
            return None;
        }
        let action = FocusedAction::of(node);
        self.dispatch_navigation_key(root, keystroke, action, told);
        None
    }

    fn dispatch_navigation_key<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        keystroke: &Keystroke,
        action: FocusedAction<M>,
        told: &mut Vec<M>,
    ) {
        let keysym = keystroke.keysym;
        let held = keystroke.modifiers;
        // With Alt or Super held, Return and Space are a shortcut's, and
        // with Ctrl but in a field, where Ctrl+Return sends its lines.
        let alone = !keystroke.repeat && !held.alt && !held.logo && (action.field || !held.control);
        let activates = action.activates();
        match (keysym, keystroke.pressed) {
            (Keysym::Tab | Keysym::ISO_Left_Tab, true) if !held.control && !held.alt => {
                let back = held.shift || keysym == Keysym::ISO_Left_Tab;
                let before = self.node;
                self.step(root, back);
                self.select_taken(root, before);
            }
            (Keysym::Up | Keysym::Down, true) if !held.control && !held.alt => {
                let before = self.node;
                if self.arrow(root, keysym == Keysym::Up, false) {
                    self.select_taken(root, before);
                } else {
                    self.fire_shortcut(root, keystroke, told);
                }
            }
            (Keysym::Home | Keysym::End, true) if !held.control && !held.alt => {
                let before = self.node;
                if self.arrow(root, keysym == Keysym::Home, true) {
                    self.select_taken(root, before);
                } else {
                    self.fire_shortcut(root, keystroke, told);
                }
            }
            (Keysym::Right, true) if alone && action.opens && action.opens_submenu => {
                if let Some(id) = self.node {
                    self.pressed.opened.push(id);
                }
            }
            (Keysym::Return | Keysym::KP_Enter | Keysym::ISO_Enter, true) if alone => {
                if activates {
                    self.activate_action(action, told);
                } else {
                    self.fire_shortcut(root, keystroke, told);
                }
            }
            (_, true) if asks_menu(keystroke) => match self.menu(root) {
                Some(Secondary::Tell(message)) => told.push(message),
                Some(Secondary::Menu(id, local)) => {
                    self.pressed
                        .context_menus
                        .push(crate::input::ContextMenuOpen {
                            id,
                            local,
                            keyed: true,
                            touch: None,
                        });
                }
                None => {}
            },
            (Keysym::space | Keysym::KP_Space, true) if alone && activates => {
                self.spaced = self.node;
            }
            (Keysym::space | Keysym::KP_Space, false)
                if self
                    .spaced
                    .take()
                    .is_some_and(|spaced| Some(spaced) == self.node) =>
            {
                self.activate_action(action, told);
            }
            _ => self.fire_shortcut(root, keystroke, told),
        }
    }

    fn activate_action<M: Clone>(&mut self, action: FocusedAction<M>, told: &mut Vec<M>) {
        self.press(
            action.pressing,
            action.opens,
            action.keeps,
            action.switch,
            (action.toggle_reveal, action.toggle_expand),
            told,
        );
    }

    fn menu<M>(&self, root: &Node<M>) -> Option<Secondary<M>> {
        let (node, frame) = find(root, self.node?, Frame::SURFACE)?;
        let cell = match (
            &node.shown,
            node.handlers.get().and_then(|h| h.step.as_ref()),
        ) {
            (Shown::LazyGrid(lazy), Some((Some(at), _))) => lazy
                .built
                .iter()
                .position(|built| built == at)
                .and_then(|child| node.children.get(child)),
            _ => None,
        };
        let (node, frame) = match cell {
            Some(cell) => (cell, frame.within(node).of(cell)),
            None => (node, frame),
        };
        let place = drawn_at(node);
        secondary(
            root,
            frame.x + place.width * frame.scale / 2.0,
            frame.y + place.height * frame.scale / 2.0,
        )
    }

    fn press<M>(
        &mut self,
        pressing: Option<crate::view::Sink<M>>,
        opens: bool,
        keeps: bool,
        switch: Option<crate::view::Key>,
        (toggle_reveal, toggle_expand): (bool, bool),
        told: &mut Vec<M>,
    ) {
        self.pressed.opened.extend(self.node.filter(|_| opens));
        if let (Some(id), Some(page)) = (self.node, switch) {
            self.pressed.switches.push((id, page));
        }
        if let Some(id) = self.node.filter(|_| toggle_reveal) {
            self.pressed.toggles_reveal.push(id);
        }
        if let Some(id) = self.node.filter(|_| toggle_expand) {
            self.pressed.toggles_expand.push(id);
        }
        self.pressed.picked |= pressing.is_some() && !keeps;
        match pressing {
            Some(crate::view::Sink::Tell(message)) => told.push(message),
            Some(crate::view::Sink::Run(run)) => run(),
            None => {}
        }
    }

    fn fire_shortcut<M: Clone>(&self, root: &Node<M>, keystroke: &Keystroke, told: &mut Vec<M>) {
        match self.shortcut(root, keystroke) {
            Some(crate::view::Sink::Tell(message)) => told.push(message),
            Some(crate::view::Sink::Run(run)) => run(),
            None => {}
        }
    }

    fn shortcut<M: Clone>(
        &self,
        root: &Node<M>,
        keystroke: &Keystroke,
    ) -> Option<crate::view::Sink<M>> {
        if !keystroke.pressed {
            return None;
        }
        let scope = scope(root);
        let mut path = Vec::new();
        if let Some(id) = self.node {
            holding(scope, id, &mut path);
        }
        path.iter()
            .rev()
            .find_map(|node| said(node, keystroke))
            .or_else(|| topmost_shortcut(scope, keystroke))
    }

    pub(crate) fn paste<M>(
        &mut self,
        root: &mut Node<M>,
        id: NodeId,
        pasted: &Secret,
        told: &mut Vec<M>,
    ) {
        self.settle(root);
        if self.node != Some(id) {
            return;
        }
        if let Some((node, _)) = find_mut(root, id, Frame::SURFACE)
            && let Shown::Entry(field) = &mut node.shown
            && field.paste(pasted)
        {
            edited(&node.handlers, &field.text, told);
        }
    }

    pub(crate) fn compose<M>(&mut self, root: &mut Node<M>, composed: Composed, told: &mut Vec<M>) {
        self.settle(root);
        let Some((node, _)) = self.node.and_then(|id| find_mut(root, id, Frame::SURFACE)) else {
            return;
        };
        if let Shown::Entry(field) = &mut node.shown
            && field.compose(composed)
        {
            edited(&node.handlers, &field.text, told);
        }
    }

    pub(crate) fn field<'a, M>(
        &self,
        root: &'a mut Node<M>,
    ) -> Option<(NodeId, &'a mut Field, Framed)> {
        let id = self.node.filter(|_| self.keyboard)?;
        entry(root, id).map(|(field, place)| (id, field, place))
    }

    pub(crate) fn custom_ime<M>(
        &self,
        root: &mut Node<M>,
    ) -> Option<(NodeId, crate::view::DirectIme, Framed)> {
        let id = self.node.filter(|_| self.keyboard)?;
        custom_ime_of(root, id).map(|(ime, place)| (id, ime, place))
    }

    fn step<M>(&mut self, root: &Node<M>, back: bool) {
        let mut order = Vec::new();
        focusable(scope(root), &mut order);
        if order.is_empty() {
            return;
        }
        let count = order.len();
        let current = self.node.map(|node| {
            let mut path = Vec::new();
            holding(root, node, &mut path);
            path.into_iter()
                .find(|node| node.handlers.get().is_some_and(|h| h.step.is_some()))
                .and_then(id_of)
                .unwrap_or(node)
        });
        let at = current.and_then(|node| order.iter().position(|&id| id == node));
        // From a view outside the order, as one that asked for the focus
        // without taking it, the next is the first after it.
        let between = self.node.filter(|_| at.is_none()).and_then(|node| {
            let mut before = 0;
            preceding(scope(root), node, &mut before).then_some(before)
        });
        let next = match (at, between, back) {
            (Some(at), _, false) => (at + 1) % count,
            (Some(at), _, true) => (at + count - 1) % count,
            (None, Some(before), false) => before % count,
            (None, Some(before), true) => (before + count - 1) % count,
            (None, None, false) => 0,
            (None, None, true) => count - 1,
        };
        self.node = Some(order[next]);
        self.visible = true;
        self.revealing = true;
        self.spaced = None;
    }

    fn arrow<M>(&mut self, root: &Node<M>, back: bool, to_end: bool) -> bool {
        let active = scope(root);
        let mut path = Vec::new();
        if let Some(id) = self.node {
            holding(active, id, &mut path);
        }
        let scope = match self.node {
            Some(_) => path.into_iter().rev().find(|node| node.handlers.arrows()),
            // With nothing focused, the first view the arrows move in.
            None => first_with_arrows(active),
        };
        let Some(scope) = scope else {
            return false;
        };
        let mut order = Vec::new();
        focusable(scope, &mut order);
        let at = self
            .node
            .and_then(|node| order.iter().position(|&id| id == node));
        let wraps = scope.handlers.get().is_some_and(|h| {
            h.access
                .as_ref()
                .is_some_and(|access| access.role == Some(crate::access::Role::Menu))
        });
        let next = match (at, back) {
            _ if to_end && back => order.first(),
            _ if to_end => order.last(),
            (None, false) => order.first(),
            (None, true) => order.last(),
            (Some(at), false) => order
                .get(at + 1)
                .or_else(|| if wraps { order.first() } else { order.last() }),
            (Some(0), true) if wraps => order.last(),
            (Some(at), true) => order.get(at.saturating_sub(1)),
        };
        let Some(&next) = next else {
            return false;
        };
        self.node = Some(next);
        self.visible = true;
        self.revealing = true;
        self.spaced = None;
        true
    }

    fn stepped<M>(&self, root: &Node<M>, keystroke: &Keystroke) -> Option<M> {
        if !keystroke.pressed || keystroke.modifiers.alt {
            return None;
        }
        // Control with a page key goes from tab to tab, so it is left to
        // the shortcuts.
        if keystroke.modifiers.control
            && matches!(
                keystroke.keysym,
                Keysym::Page_Up | Keysym::KP_Page_Up | Keysym::Page_Down | Keysym::KP_Page_Down
            )
        {
            return None;
        }
        let mut path = Vec::new();
        holding(root, self.node?, &mut path);
        let at = path
            .iter()
            .rposition(|node| node.handlers.get().is_some_and(|h| h.step.is_some()))?;
        let grid = path[at];
        let (row, laid_columns, count) = match &grid.shown {
            Shown::LazyGrid(lazy) => (
                lazy.cell[1] + lazy.spacing[1],
                lazy.laid_columns.max(1),
                lazy.count,
            ),
            Shown::LazyList(lazy) => (lazy.estimated + lazy.spacing, 1, lazy.count),
            _ => return None,
        };
        let (from, stepped) = grid.handlers.get().and_then(|h| h.step.as_ref())?;
        let page = path[..at]
            .iter()
            .rev()
            .find(|node| matches!(node.shown, Shown::Scroll(_)))
            .and_then(|scroll| {
                (row.is_finite() && row > 0.0 && scroll.place.height.is_finite())
                    .then(|| (scroll.place.height / row).floor())
                    .filter(|rows| rows.is_finite())
            })
            .unwrap_or(1.0);
        let page = page.max(1.0) as usize;
        let to = step_to(*from, keystroke.keysym, laid_columns, count, page)?;
        Some(stepped(to, keystroke.modifiers))
    }

    fn opened_or_jumped<M>(&mut self, root: &Node<M>, keystroke: &Keystroke) -> bool {
        if !keystroke.pressed || keystroke.repeat {
            return false;
        }
        if let Some(id) = opened_by(scope(root), keystroke) {
            self.pressed.opened.push(id);
            return true;
        }
        !keystroke.modifiers.control && !keystroke.modifiers.alt && self.jump(root, &keystroke.text)
    }

    fn jump<M>(&mut self, root: &Node<M>, text: &str) -> bool {
        let mut letters = text.chars();
        let (Some(letter), None) = (letters.next(), letters.next()) else {
            return false;
        };
        let Some(id) = self.node.filter(|_| letter.is_alphanumeric()) else {
            return false;
        };
        let mut path = Vec::new();
        holding(root, id, &mut path);
        let Some(menu) = path.into_iter().rev().find(|node| {
            node.handlers.get().is_some_and(|h| {
                h.arrows
                    && h.access
                        .as_ref()
                        .is_some_and(|access| access.role == Some(Role::Menu))
            })
        }) else {
            return false;
        };
        let mut items = Vec::new();
        named_focusable(menu, &mut items);
        let at = items.iter().position(|(item, _)| *item == id).unwrap_or(0);
        let starts = |name: &str| {
            name.chars()
                .next()
                .is_some_and(|first| first.to_lowercase().eq(letter.to_lowercase()))
        };
        let Some(&(next, _)) = items
            .iter()
            .cycle()
            .skip(at + 1)
            .take(items.len())
            .find(|(_, name)| starts(name))
        else {
            return false;
        };
        self.node = Some(next);
        self.visible = true;
        self.revealing = true;
        self.spaced = None;
        true
    }

    fn settle<M>(&mut self, root: &mut Node<M>) {
        let before = self.node;
        let mut asked = None;
        take_asked(root, &mut asked);
        let mut typing = false;
        if let Some((id, at_end)) = asked {
            self.node = Some(id);
            self.spaced = None;
            typing = at_end;
        }
        let modal = modal(root).is_some();
        if modal && !self.in_modal {
            self.outside = self.node;
        } else if !modal && self.in_modal {
            let outside = self.outside.take();
            if asked.is_none() && outside.is_some() {
                self.node = outside;
            }
        }
        self.in_modal = modal;
        let scope = scope(root);
        if self.node.is_some_and(|id| {
            let mut path = Vec::new();
            !holding(scope, id, &mut path) || path.iter().any(|node| node.handlers.insensitive())
        }) {
            self.node = None;
            self.spaced = None;
        }
        if self.node.is_none() {
            self.node = autofocused(scope).or_else(|| take_focused(scope));
            // A surface's first focus shows when the keyboard brought it.
            if before.is_some() {
                self.visible = false;
            }
        }
        if !typing {
            self.select_taken(root, before);
        }
    }

    fn select_taken<M>(&self, root: &mut Node<M>, before: Option<NodeId>) {
        if let Some(id) = self.node.filter(|&id| Some(id) != before)
            && let Some((field, _)) = entry(root, id)
        {
            field.select_focused();
        }
    }

    pub(crate) fn allocate<M>(
        &mut self,
        root: &mut Node<M>,
        place: Place,
        typesetter: &mut Typesetter,
    ) {
        let revealed = self.node.filter(|_| std::mem::take(&mut self.revealing));
        if let Some(id) = revealed {
            reveal(root, id, true);
        }
        root.allocate_root(place, typesetter);
        // One in no scroll view would go on asking.
        if let Some(id) = revealed {
            reveal(root, id, false);
        }
    }

    pub(crate) fn mark<M>(&mut self, root: &mut Node<M>) {
        self.settle(root);
        let focused = self.node.filter(|_| self.keyboard);
        mark(root, focused, self.visible, false);
    }

    pub(crate) fn tell<M>(&mut self, root: &mut Node<M>, told: &mut Vec<M>) -> bool {
        let was = self.node;
        self.settle(root);
        let mut came = Vec::new();
        let mut within = Vec::new();
        let mut path = Vec::new();
        if let Some(id) = self.node.filter(|_| self.keyboard) {
            holding(root, id, &mut path);
        }
        for node in path {
            let handlers = node.handlers.get();
            let reads = handlers.is_some_and(|h| h.focus.is_some() || h.read.is_some());
            if let Some(id) = id_of(node).filter(|_| reads) {
                within.push(id);
                if !self.within.contains(&id) {
                    came.extend(
                        handlers
                            .and_then(|h| h.focus.as_ref())
                            .map(|focused| focused(true)),
                    );
                }
            }
        }
        for &id in self.within.iter().filter(|id| !within.contains(id)) {
            if let Some((node, _)) = find_mut(root, id, Frame::SURFACE) {
                told.extend(
                    node.handlers
                        .get()
                        .and_then(|h| h.focus.as_ref())
                        .map(|focused| focused(false)),
                );
                told.extend(node.read_field());
            }
        }
        told.append(&mut came);
        self.within = within;
        self.node != was
    }
}

fn reveal<M>(node: &mut Node<M>, id: NodeId, on: bool) -> bool {
    let found = if id_of(node) == Some(id) {
        node.reveal = on;
        true
    } else {
        node.children.iter_mut().any(|child| reveal(child, id, on))
    };
    if found {
        node.sum();
    }
    found
}

fn take_asked<M>(node: &mut Node<M>, asked: &mut Option<(NodeId, bool)>) {
    if node.handlers.insensitive() || !node.holds.asks {
        return;
    }
    if node.focus_asked
        && let Some(id) = id_of(node)
    {
        node.focus_asked = false;
        let mut within = Vec::new();
        if !node.focusable() {
            focusable(node, &mut within);
        }
        asked.get_or_insert((
            within.first().copied().unwrap_or(id),
            std::mem::take(&mut node.focus_typing),
        ));
    }
    let Node {
        shown, children, ..
    } = node;
    for child in children.iter_mut() {
        if shown.shows(child) {
            take_asked(child, asked);
        }
    }
    node.sum();
}

fn field_key<M>(
    root: &mut Node<M>,
    id: NodeId,
    keystroke: &Keystroke,
    typesetter: &mut Typesetter,
    told: &mut Vec<M>,
) -> ControlFlow<Option<Clip>> {
    let Some((node, _)) = find_mut(root, id, Frame::SURFACE) else {
        return ControlFlow::Continue(());
    };
    let Shown::Entry(field) = &mut node.shown else {
        if let Shown::Label(text) = &mut node.shown
            && text.label.selectable
        {
            return match text.key(keystroke) {
                crate::layout::LabelKey::Passed => ControlFlow::Continue(()),
                crate::layout::LabelKey::Changed => ControlFlow::Break(None),
                crate::layout::LabelKey::Copy(copied) => {
                    ControlFlow::Break(Some(Clip::Copy(copied)))
                }
            };
        }
        return ControlFlow::Continue(());
    };
    let completing = field.completes();
    let struck = field.key(keystroke, typesetter);
    let completed = completing && !field.completes();
    if completed || matches!(struck, Struck::Changed | Struck::Copy { cut: true, .. }) {
        edited(&node.handlers, &field.text, told);
    }
    let entered = keystroke.pressed
        && matches!(
            keystroke.keysym,
            Keysym::Return | Keysym::KP_Enter | Keysym::ISO_Enter
        );
    ControlFlow::Break(match struck {
        Struck::Passed if entered && node.handlers.get().is_some_and(|h| h.read.is_some()) => {
            told.extend(node.read_field());
            None
        }
        Struck::Passed => return ControlFlow::Continue(()),
        Struck::Moved | Struck::Changed => None,
        Struck::Paste => Some(Clip::Paste(id)),
        Struck::Copy { text, .. } => Some(Clip::Copy(text)),
    })
}

fn edited<M>(handlers: &HandlerBox<M>, text: &Secret, told: &mut Vec<M>) {
    told.extend(
        handlers
            .get()
            .and_then(|h| h.input.as_ref())
            .map(|edited| edited(text.as_str())),
    );
}

fn step_to(
    at: Option<usize>,
    key: Keysym,
    columns: usize,
    count: usize,
    page: usize,
) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let across = columns > 1;
    let moves = match key {
        Keysym::Left | Keysym::KP_Left | Keysym::Right | Keysym::KP_Right => across,
        Keysym::Up
        | Keysym::KP_Up
        | Keysym::Down
        | Keysym::KP_Down
        | Keysym::Home
        | Keysym::KP_Home
        | Keysym::End
        | Keysym::KP_End
        | Keysym::Page_Up
        | Keysym::KP_Page_Up
        | Keysym::Page_Down
        | Keysym::KP_Page_Down => true,
        _ => false,
    };
    if !moves {
        return None;
    }
    let Some(at) = at.map(|at| at.min(last)) else {
        return Some(if matches!(key, Keysym::End | Keysym::KP_End) {
            last
        } else {
            0
        });
    };
    let step = columns.saturating_mul(page);
    Some(match key {
        Keysym::Left | Keysym::KP_Left => at.saturating_sub(1),
        Keysym::Right | Keysym::KP_Right => at.saturating_add(1).min(last),
        Keysym::Up | Keysym::KP_Up if at >= columns => at - columns,
        Keysym::Down | Keysym::KP_Down if at.saturating_add(columns) <= last => at + columns,
        // From the row above the last, short of a cell below, to the last.
        Keysym::Down | Keysym::KP_Down if at / columns < last / columns => last,
        Keysym::Home | Keysym::KP_Home => 0,
        Keysym::End | Keysym::KP_End => last,
        Keysym::Page_Up | Keysym::KP_Page_Up => at.saturating_sub(step),
        Keysym::Page_Down | Keysym::KP_Page_Down => at.saturating_add(step).min(last),
        _ => at,
    })
}

fn first_with_arrows<M>(node: &Node<M>) -> Option<&Node<M>> {
    if node.handlers.insensitive() || node.leaving.is_some() {
        return None;
    }
    if node.handlers.arrows() {
        return Some(node);
    }
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .find_map(first_with_arrows)
}

fn modal<M>(node: &Node<M>) -> Option<&Node<M>> {
    if !node.holds.modal || node.leaving.is_some() {
        return None;
    }
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .filter_map(modal)
        .next_back()
        .or_else(|| node.handlers.modal().then_some(node))
}

fn said<M: Clone>(node: &Node<M>, keystroke: &Keystroke) -> Option<crate::view::Sink<M>> {
    let handlers = node.handlers.get()?;
    handlers
        .shortcuts
        .iter()
        .find(|(accelerator, _)| crate::accelerator::struck(keystroke, accelerator))
        .map(|(_, message)| crate::view::Sink::Tell(message.clone()))
        .or_else(|| {
            handlers
                .run
                .as_deref()?
                .shortcuts
                .iter()
                .find(|(accelerator, _)| crate::accelerator::struck(keystroke, accelerator))
                .map(|(_, run)| crate::view::Sink::Run(std::rc::Rc::clone(run)))
        })
}

fn topmost_shortcut<M: Clone>(
    node: &Node<M>,
    keystroke: &Keystroke,
) -> Option<crate::view::Sink<M>> {
    if node.handlers.insensitive() || node.leaving.is_some() {
        return None;
    }
    node.children
        .iter()
        .rev()
        .filter(|child| node.shown.shows(child))
        .find_map(|child| topmost_shortcut(child, keystroke))
        .or_else(|| said(node, keystroke))
}

fn opened_by<M>(node: &Node<M>, keystroke: &Keystroke) -> Option<NodeId> {
    if node.handlers.insensitive() || node.leaving.is_some() {
        return None;
    }
    node.children
        .iter()
        .rev()
        .filter(|child| node.shown.shows(child))
        .find_map(|child| opened_by(child, keystroke))
        .or_else(|| {
            node.handlers
                .get()?
                .opened_by
                .as_ref()
                .filter(|accelerator| crate::accelerator::struck(keystroke, accelerator))
                .and_then(|_| id_of(node))
        })
}

fn scope<M>(root: &Node<M>) -> &Node<M> {
    modal(root).unwrap_or(root)
}

fn asks_menu(keystroke: &Keystroke) -> bool {
    let held = keystroke.modifiers;
    let menu = keystroke.keysym == Keysym::Menu;
    (menu || keystroke.keysym == Keysym::F10) && !held.control && !held.alt && held.shift != menu
}

fn holding<'a, M>(node: &'a Node<M>, id: NodeId, path: &mut Vec<&'a Node<M>>) -> bool {
    if let Some(found) = crate::input::holding_indexed(node, id, path) {
        return found;
    }
    holding_dfs(node, id, path)
}

fn holding_dfs<'a, M>(node: &'a Node<M>, id: NodeId, path: &mut Vec<&'a Node<M>>) -> bool {
    path.push(node);
    if id_of(node) == Some(id) {
        return true;
    }
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        if holding_dfs(child, id, path) {
            return true;
        }
    }
    path.pop();
    false
}

fn focusable<M>(node: &Node<M>, order: &mut Vec<NodeId>) {
    if node.handlers.insensitive() {
        return;
    }
    if node.tab_focusable()
        && let Some(id) = id_of(node)
    {
        order.push(id);
    }
    if node.handlers.get().is_some_and(|h| h.step.is_some()) {
        return;
    }
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        focusable(child, order);
    }
}

fn named_focusable<M>(node: &Node<M>, items: &mut Vec<(NodeId, String)>) {
    if node.handlers.insensitive() {
        return;
    }
    if node.focusable()
        && let Some(id) = id_of(node)
    {
        let name = node
            .handlers
            .get()
            .and_then(|h| h.access.as_ref())
            .and_then(|access| access.name.clone());
        items.push((id, name.unwrap_or_default()));
    }
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        named_focusable(child, items);
    }
}

fn preceding<M>(node: &Node<M>, id: NodeId, before: &mut usize) -> bool {
    if id_of(node) == Some(id) {
        return true;
    }
    if node.handlers.insensitive() {
        return false;
    }
    if node.focusable() && id_of(node).is_some() {
        *before += 1;
    }
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .any(|child| preceding(child, id, before))
}

/// Whether a view the focus may go to on `root` came since it was drawn:
/// drawn as no node yet, keys cannot reach it.
pub(crate) fn awaits_drawing<M>(root: &Node<M>) -> bool {
    undrawn_focusable(scope(root))
}

fn undrawn_focusable<M>(node: &Node<M>) -> bool {
    if node.handlers.insensitive() {
        return false;
    }
    let takes = node.focusable() || node.handlers.autofocus() || node.focus_asked;
    (takes && id_of(node).is_none())
        || node
            .children
            .iter()
            .filter(|child| node.shown.shows(child))
            .any(undrawn_focusable)
}

fn autofocused<M>(node: &Node<M>) -> Option<NodeId> {
    if !node.holds.autofocus || node.handlers.insensitive() {
        return None;
    }
    if node.handlers.autofocus() {
        return id_of(node);
    }
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .find_map(autofocused)
}

fn take_focused<M>(node: &Node<M>) -> Option<NodeId> {
    if !node.holds.take_focus || node.handlers.insensitive() {
        return None;
    }
    if node.handlers.take_focus()
        && let Some(id) = id_of(node)
    {
        if node.focusable() {
            return Some(id);
        }
        let mut within = Vec::new();
        focusable(node, &mut within);
        return Some(within.first().copied().unwrap_or(id));
    }
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .find_map(take_focused)
}

fn mark<M>(
    node: &mut Node<M>,
    focused: Option<NodeId>,
    visible: bool,
    within: bool,
) -> (bool, bool) {
    if (focused.is_none() || (!visible && !node.holds.entry))
        && !node.touched.holds_focus
        && !node.touched.focused
        && !node.touched.typing
    {
        return (false, false);
    }
    let was = node.touched;
    let has = focused.is_some() && id_of(node) == focused;
    let editable = matches!(node.shown, Shown::Entry(_));
    let selectable = matches!(&node.shown, Shown::Label(text) if text.label.selectable);
    let shows = has && (visible || editable);
    node.touched.typing = has && (editable || selectable);
    let ringed = within || node.look.focus_within;
    let mut inside = false;
    let mut dirty = false;
    for child in &mut node.children {
        let (child_inside, child_dirty) = mark(child, focused, visible, ringed);
        inside |= child_inside;
        dirty |= child_dirty;
    }
    node.touched.focused = if node.look.focus_within {
        shows || inside
    } else {
        shows && !within
    };
    node.touched.holds_focus = shows || inside;
    dirty |= node.touched != was;
    if dirty {
        node.sent.subtree_clean = false;
    }
    (shows || inside, dirty)
}

fn direct_key_consumed<M>(root: &Node<M>, path: &[&Node<M>], keystroke: &Keystroke) -> bool {
    let fires = |node: &Node<M>| {
        node.handlers
            .get()
            .and_then(|h| h.direct.as_deref())
            .and_then(|d| d.key.as_ref())
            .is_some_and(|f| f(keystroke))
    };
    if path.is_empty() {
        fires(root)
    } else {
        path.iter().rev().any(|node| fires(node))
    }
}

fn key_handler<M>(node: &Node<M>, keystroke: &Keystroke) -> Option<M> {
    node.handlers
        .get()?
        .key
        .as_ref()
        .and_then(|struck| struck(keystroke))
}

fn ancestor_key<M>(root: &Node<M>, focused: Option<NodeId>, keystroke: &Keystroke) -> Option<M> {
    let mut path = Vec::new();
    if let Some(id) = focused {
        holding(root, id, &mut path);
        path.pop();
    }
    if path.is_empty() && focused.is_none() {
        path.push(root);
    }
    path.iter()
        .rev()
        .find_map(|node| key_handler(node, keystroke))
}

fn key_switch_target<M>(
    root: &Node<M>,
    focused: Option<NodeId>,
    keystroke: &Keystroke,
) -> Option<(NodeId, crate::view::Key)> {
    if !keystroke.pressed
        || keystroke.repeat
        || keystroke.modifiers.control
        || keystroke.modifiers.alt
        || keystroke.modifiers.logo
    {
        return None;
    }
    let mut full = Vec::new();
    if let Some(id) = focused {
        holding(root, id, &mut full);
    } else {
        full.push(root);
    }
    full.iter().rev().find_map(|node| {
        let page = node
            .handlers
            .get()?
            .key_switch
            .iter()
            .find(|(sym, _)| *sym == keystroke.keysym)
            .map(|(_, page)| *page)?;
        Some((id_of(node)?, page))
    })
}

struct FocusedAction<M> {
    pressing: Option<crate::view::Sink<M>>,
    opens: bool,
    opens_submenu: bool,
    keeps: bool,
    switch: Option<crate::view::Key>,
    toggle_reveal: bool,
    toggle_expand: bool,
    field: bool,
}

impl<M: Clone> FocusedAction<M> {
    fn of(node: Option<&Node<M>>) -> Self {
        let pressing = node.and_then(|node| match (&node.shown, node.handlers.get()?) {
            (Shown::Entry(_), handlers) => handlers.submit.clone().map(crate::view::Sink::Tell),
            (_, handlers) => handlers
                .press
                .clone()
                .map(crate::view::Sink::Tell)
                .or_else(|| {
                    handlers
                        .run
                        .as_deref()?
                        .press
                        .clone()
                        .map(crate::view::Sink::Run)
                }),
        });
        Self {
            pressing,
            opens: node.is_some_and(|node| node.handlers.opens_popover()),
            opens_submenu: node.is_some_and(Node::has_submenu_popover),
            keeps: node.is_some_and(|node| node.handlers.keeps_popover()),
            switch: node.and_then(|node| node.handlers.get()?.switch_page),
            toggle_reveal: node
                .is_some_and(|node| node.handlers.get().is_some_and(|h| h.toggle_reveal)),
            toggle_expand: node
                .is_some_and(|node| node.handlers.get().is_some_and(|h| h.toggle_expand)),
            field: node.is_some_and(|node| matches!(node.shown, Shown::Entry(_))),
        }
    }

    fn activates(&self) -> bool {
        self.pressing.is_some()
            || self.opens
            || self.switch.is_some()
            || self.toggle_reveal
            || self.toggle_expand
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Framed {
    pub(crate) frame: Frame,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl Framed {
    pub(crate) fn across(self, x: f32) -> f32 {
        (x - self.frame.x) / self.frame.scale.max(f32::MIN_POSITIVE)
    }

    pub(crate) fn down(self, y: f32) -> f32 {
        (y - self.frame.y) / self.frame.scale.max(f32::MIN_POSITIVE)
    }
}

fn framed_field<M>(root: &Node<M>, at: (f32, f32), focusable: Option<NodeId>) -> Option<NodeId> {
    let frame = deepest(root, Frame::SURFACE, at, &|node| node.look.focus_within)?;
    let inside = focusable.is_none_or(|focusable| {
        find(root, focusable, Frame::SURFACE)
            .is_some_and(|(node, frame_of)| find(node, frame, frame_of).is_some())
    });
    let (node, _) = find(root, frame, Frame::SURFACE).filter(|_| inside)?;
    let mut fields = Vec::new();
    fields_in(node, &mut fields);
    match fields[..] {
        [field] => Some(field),
        _ => None,
    }
}

fn fields_in<M>(node: &Node<M>, fields: &mut Vec<NodeId>) {
    if matches!(node.shown, Shown::Entry(_)) {
        fields.extend(id_of(node));
    }
    for child in &node.children {
        fields_in(child, fields);
    }
}

pub(crate) fn entry<M>(root: &mut Node<M>, id: NodeId) -> Option<(&mut Field, Framed)> {
    let (node, frame) = find_mut(root, id, Frame::SURFACE)?;
    let Place { width, height, .. } = node.place;
    let Shown::Entry(field) = &mut node.shown else {
        return None;
    };
    Some((
        field,
        Framed {
            frame,
            width,
            height,
        },
    ))
}

fn field_point(
    field: &mut Field,
    place: Framed,
    (x, y): (f32, f32),
    typesetter: &mut Typesetter,
) -> (f32, f32) {
    let gutter = field.gutter_width(typesetter);
    let across = if gutter > 0.0 {
        (place.across(x) - gutter).max(0.0)
    } else {
        place.across(x)
    };
    (across + field.scroll, place.down(y) + field.scroll_down)
}

fn selectable_label<M>(
    root: &mut Node<M>,
    id: NodeId,
) -> Option<(&mut crate::tree::Text, Framed, crate::view::Align)> {
    let (node, frame) = find_mut(root, id, Frame::SURFACE)?;
    let Place { width, height, .. } = node.place;
    let aligned = node.layout.align[0];
    let Shown::Label(text) = &mut node.shown else {
        return None;
    };
    text.label.selectable.then_some((
        text,
        Framed {
            frame,
            width,
            height,
        },
        aligned,
    ))
}

pub(crate) fn custom_ime_of<M>(
    root: &mut Node<M>,
    id: NodeId,
) -> Option<(crate::view::DirectIme, Framed)> {
    let (node, frame) = find_mut(root, id, Frame::SURFACE)?;
    let Place { width, height, .. } = node.place;
    let ime = node.handlers.get()?.direct.as_deref()?.ime.clone()?;
    Some((
        ime,
        Framed {
            frame,
            width,
            height,
        },
    ))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use meridian_text::Typesetter;

    use super::Focus;
    use crate::{
        Widget, WidgetInput, WidgetLayout, WidgetLook,
        draw::drawn,
        input::id_of,
        tree::{Node, Place, Shown},
        view::{Axis, Key, Keystroke, Keysym, Modifiers, View, column, empty, entry, scroll},
    };

    #[derive(Debug, Clone, PartialEq)]
    enum Told {
        Pressed(u8),
        Typed(String),
        Focused(u8, bool),
        Stepped(usize, bool),
    }

    fn struck(keysym: Keysym, pressed: bool, shift: bool) -> Keystroke {
        Keystroke {
            keysym,
            plain: keysym,
            text: String::new(),
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
            pressed,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        }
    }

    fn tap(focus: &mut Focus, root: &mut Node<Told>, keysym: Keysym, shift: bool) -> Vec<Told> {
        let mut typesetter = Typesetter::default();
        let mut told = Vec::new();
        focus.key(
            root,
            &struck(keysym, true, shift),
            &mut typesetter,
            &mut told,
        );
        focus.key(
            root,
            &struck(keysym, false, shift),
            &mut typesetter,
            &mut told,
        );
        told
    }

    fn buttons() -> View<Told> {
        crate::column![
            empty().min_size(10.0, 10.0).on_press(Told::Pressed(0)),
            empty().min_size(10.0, 10.0),
            empty().min_size(10.0, 10.0).on_press(Told::Pressed(1)),
        ]
        .into()
    }

    fn focused(root: &Node<Told>) -> Vec<bool> {
        root.children
            .iter()
            .map(|child| child.touched.focused)
            .collect()
    }

    #[test]
    fn a_shortcut_is_taken_with_nothing_focused_but_not_from_under_a_modal_view() {
        let page = |modal: bool| -> View<Told> {
            let deep = crate::column![
                empty()
                    .min_size(10.0, 10.0)
                    .shortcut("Escape", Told::Pressed(1))
            ];
            let over = modal.then(|| {
                empty()
                    .min_size(10.0, 10.0)
                    .on_press(Told::Pressed(2))
                    .modal()
            });
            crate::overlay![deep, ..over].into()
        };
        for modal in [false, true] {
            let mut root = drawn(page(modal), 10.0, 30.0);
            let mut focus = Focus::default();
            let told = tap(&mut focus, &mut root, Keysym::Escape, false);
            let expected = if modal {
                vec![]
            } else {
                vec![Told::Pressed(1)]
            };
            assert_eq!(told, expected, "modal: {modal}");
        }
    }

    #[test]
    fn a_shortcut_of_a_view_holding_the_focus_is_told_past_a_text_field() {
        let view: View<Told> = crate::column![
            entry("").on_input(Told::Typed),
            empty().min_size(10.0, 10.0).on_press(Told::Pressed(0)),
        ]
        .shortcut("<Control>q", Told::Pressed(9))
        .into();
        let mut root = drawn(view, 10.0, 30.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        let control_q = |pressed| Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Modifiers::default()
            },
            ..struck(Keysym::q, pressed, false)
        };
        let mut typesetter = Typesetter::default();
        for focused in [false, true] {
            if focused {
                tap(&mut focus, &mut root, Keysym::Tab, false);
            }
            let mut told = Vec::new();
            for pressed in [true, false] {
                focus.key(&mut root, &control_q(pressed), &mut typesetter, &mut told);
            }
            assert_eq!(told, [Told::Pressed(9)], "focused: {focused}");
        }
        assert_eq!(tap(&mut focus, &mut root, Keysym::w, false), []);
    }

    #[test]
    fn enter_and_space_held_with_alt_or_control_strike_shortcuts_not_the_focused_view() {
        let view: View<Told> =
            crate::column![empty().min_size(10.0, 10.0).on_press(Told::Pressed(0)),]
                .shortcut("<Alt>Return", Told::Pressed(8))
                .shortcut("<Control>space", Told::Pressed(9))
                .into();
        let mut root = drawn(view, 10.0, 30.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        let mut typesetter = Typesetter::default();
        let mut held = |keysym, modifiers| {
            let mut told = Vec::new();
            for pressed in [true, false] {
                let keystroke = Keystroke {
                    modifiers,
                    ..struck(keysym, pressed, false)
                };
                focus.key(&mut root, &keystroke, &mut typesetter, &mut told);
            }
            told
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(held(Keysym::Return, alt), [Told::Pressed(8)]);
        assert_eq!(held(Keysym::space, control), [Told::Pressed(9)]);
        assert_eq!(
            held(Keysym::Return, Modifiers::default()),
            [Told::Pressed(0)]
        );
    }

    #[test]
    fn tab_goes_round_the_views_that_take_the_focus_and_enter_presses_it() {
        let mut root = drawn(buttons(), 10.0, 30.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        assert_eq!(tap(&mut focus, &mut root, Keysym::Return, false), []);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(0)]
        );
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::space, false),
            [Told::Pressed(1)]
        );
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(0)]
        );
        tap(&mut focus, &mut root, Keysym::Tab, true);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(1)]
        );
    }

    #[test]
    fn a_modal_view_keeps_the_focus_until_it_goes() {
        let dialog = |modal: bool| {
            let sheet = crate::column![
                empty().min_size(10.0, 10.0).on_press(Told::Pressed(2)),
                empty().min_size(10.0, 10.0).on_press(Told::Pressed(3)),
            ];
            crate::column![
                empty().min_size(10.0, 10.0).on_press(Told::Pressed(0)),
                empty().min_size(10.0, 10.0).on_press(Told::Pressed(1)),
                if modal { sheet.modal() } else { sheet },
            ]
        };
        let mut root = drawn(dialog(false), 10.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        root.update(dialog(true).into(), &mut Vec::new());
        focus.mark(&mut root);
        assert_eq!(focus.node, None, "the focus left what is under the dialog");
        let pressed = |focus: &mut Focus, root: &mut Node<Told>| {
            tap(focus, root, Keysym::Tab, false);
            tap(focus, root, Keysym::Return, false)
        };
        assert_eq!(pressed(&mut focus, &mut root), [Told::Pressed(2)]);
        assert_eq!(pressed(&mut focus, &mut root), [Told::Pressed(3)]);
        assert_eq!(pressed(&mut focus, &mut root), [Told::Pressed(2)]);
        root.update(dialog(false).into(), &mut Vec::new());
        focus.mark(&mut root);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(0)],
            "back where it was"
        );
    }

    #[test]
    fn up_down_home_and_end_move_the_focus_within_what_has_the_arrows() {
        let mut root = drawn(buttons().arrow_navigation(), 10.0, 30.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Down, false);
        focus.mark(&mut root);
        assert_eq!(focused(&root), [true, false, false]);
        tap(&mut focus, &mut root, Keysym::Down, false);
        tap(&mut focus, &mut root, Keysym::Down, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(1)]
        );
        tap(&mut focus, &mut root, Keysym::Up, false);
        tap(&mut focus, &mut root, Keysym::Up, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(0)]
        );
        tap(&mut focus, &mut root, Keysym::End, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(1)]
        );
        tap(&mut focus, &mut root, Keysym::Home, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(0)]
        );

        let mut root = drawn(buttons(), 10.0, 30.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Down, false);
        assert_eq!(tap(&mut focus, &mut root, Keysym::Return, false), []);
    }

    #[test]
    #[expect(
        clippy::allow_attributes,
        reason = "float_cmp in tests differs across clippy versions"
    )]
    #[allow(
        clippy::float_cmp,
        reason = "layout on whole pixels gives exact offsets"
    )]
    fn the_scroll_view_the_keyboard_moves_the_focus_in_shows_it() {
        let buttons = (0..10).map(|at| empty().min_size(10.0, 10.0).on_press(Told::Pressed(at)));
        let mut root = drawn(
            scroll(Axis::Down, column(buttons)).arrow_navigation(),
            10.0,
            30.0,
        );
        let mut focus = Focus::default();
        focus.keyboard(true);
        let mut moved = |keysym, times| {
            for _ in 0..times {
                tap(&mut focus, &mut root, keysym, false);
            }
            let whole = Place {
                width: 10.0,
                height: 30.0,
                ..Place::default()
            };
            focus.allocate(&mut root, whole, &mut Typesetter::default());
            match &root.shown {
                Shown::Scroll(scrolled) => scrolled.offset,
                _ => unreachable!("a scroll view"),
            }
        };
        assert_eq!(moved(Keysym::Down, 5), 20.0, "the fifth at the bottom");
        assert_eq!(moved(Keysym::Up, 1), 20.0, "the fourth in sight already");
        assert_eq!(moved(Keysym::Up, 3), 0.0, "the first at the top");
    }

    #[test]
    fn a_view_kept_from_the_focus_pressed_leaves_it_where_it_was() {
        let view = crate::column![
            empty().min_size(10.0, 10.0).on_press(Told::Pressed(0)),
            empty()
                .min_size(10.0, 10.0)
                .on_press(Told::Pressed(1))
                .focusable(false),
        ]
        .on_press(Told::Pressed(2));
        let mut root = drawn(view, 10.0, 20.0);
        let mut focus = Focus::default();
        let mut typesetter = Typesetter::default();
        focus.pressed(
            &mut root,
            (5.0, 5.0),
            false,
            false,
            Instant::now(),
            &mut typesetter,
        );
        focus.pressed(
            &mut root,
            (5.0, 15.0),
            false,
            false,
            Instant::now(),
            &mut typesetter,
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(0)]
        );
    }

    #[test]
    fn the_focus_shows_once_it_came_by_the_keyboard() {
        let mut root = drawn(buttons(), 10.0, 30.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.pressed(
            &mut root,
            (5.0, 25.0),
            true,
            false,
            Instant::now(),
            &mut Typesetter::default(),
        );
        focus.mark(&mut root);
        assert_eq!(focused(&root), [false, false, false]);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(1)]
        );
        tap(&mut focus, &mut root, Keysym::Tab, false);
        focus.mark(&mut root);
        assert_eq!(focused(&root), [true, false, false]);
        focus.keyboard(false);
        focus.mark(&mut root);
        assert_eq!(focused(&root), [false, false, false]);
    }

    #[test]
    fn keys_go_to_the_focused_view_then_out_through_what_it_is_in() {
        let view = crate::column![
            empty()
                .min_size(10.0, 10.0)
                .autofocus()
                .on_key(|keystroke| {
                    (keystroke.pressed && keystroke.keysym == Keysym::a)
                        .then(|| Told::Typed("a".to_owned()))
                }),
            empty().min_size(10.0, 10.0).on_press(Told::Pressed(0)),
        ]
        .on_key(|keystroke| {
            (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                .then(|| Told::Typed("escape".to_owned()))
        });
        let mut root = drawn(view, 10.0, 20.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::a, false),
            [Told::Typed("a".to_owned())]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Escape, false),
            [Told::Typed("escape".to_owned())]
        );
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(tap(&mut focus, &mut root, Keysym::a, false), []);
        assert_eq!(
            focus.node,
            id_of(&root.children[1]),
            "Tab went on from the view that took the focus by itself"
        );
    }

    #[test]
    fn an_insensitive_view_loses_the_focus_and_takes_it_back_once_sensitive() {
        let typed = |sensitive| {
            crate::column![
                empty()
                    .min_size(10.0, 10.0)
                    .autofocus()
                    .enabled(sensitive)
                    .on_key(|keystroke| {
                        (keystroke.pressed && keystroke.keysym == Keysym::a)
                            .then(|| Told::Typed("a".to_owned()))
                    })
            ]
        };
        let mut root = drawn(typed(true), 10.0, 10.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        assert_eq!(focus.node, id_of(&root.children[0]));
        root.update(typed(false).into(), &mut Vec::new());
        focus.mark(&mut root);
        assert_eq!(focus.node, None);
        assert_eq!(tap(&mut focus, &mut root, Keysym::a, false), []);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(focus.node, None, "Tab skips it");
        root.update(typed(true).into(), &mut Vec::new());
        focus.mark(&mut root);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::a, false),
            [Told::Typed("a".to_owned())]
        );
    }

    #[test]
    fn a_view_showing_the_focus_within_it_shows_it_for_what_is_in_it() {
        let pill = crate::column![
            crate::row![
                entry::<Told>("text").autofocus(),
                empty().min_size(10.0, 10.0)
            ]
            .focus_within(),
            empty().min_size(10.0, 10.0).on_press(Told::Pressed(0)),
        ];
        let mut root = drawn(pill, 100.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        let ringed = &root.children[0];
        assert!(ringed.touched.focused);
        assert!(!ringed.children[0].touched.focused, "no ring of its own");
        assert!(ringed.children[0].touched.typing, "its caret shows");
        tap(&mut focus, &mut root, Keysym::Tab, false);
        focus.mark(&mut root);
        assert!(!root.children[0].touched.focused);
        assert!(root.children[1].touched.focused);
    }

    #[test]
    fn a_field_focused_for_typing_types_on_after_its_text() {
        let typed = |typing: bool| {
            let field = crate::column![entry::<Told>("ab").on_input(Told::Typed).key("field")];
            let mut root = drawn(field, 200.0, 40.0);
            let mut focus = Focus::default();
            focus.keyboard(true);
            focus.mark(&mut root);
            assert!(root.ask_focus_keyed(Key::of("field"), typing));
            focus.mark(&mut root);
            let c = Keystroke {
                text: "c".to_owned(),
                ..struck(Keysym::c, true, false)
            };
            let mut told = Vec::new();
            focus.key(&mut root, &c, &mut Typesetter::default(), &mut told);
            told
        };
        assert_eq!(typed(true), [Told::Typed("abc".to_owned())]);
        // Given the focus otherwise, all its text is selected and typed over.
        assert_eq!(typed(false), [Told::Typed("c".to_owned())]);
    }

    #[test]
    fn a_view_asking_for_the_focus_hands_it_to_the_first_in_it_taking_it() {
        let form = crate::column![
            empty::<Told>()
                .min_size(10.0, 10.0)
                .on_press(Told::Pressed(0)),
            crate::row![
                empty().min_size(10.0, 10.0),
                entry("first"),
                entry("second")
            ]
            .key("form"),
        ];
        let mut root = drawn(form, 200.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        assert!(root.ask_focus_keyed(Key::of("form"), false));
        focus.mark(&mut root);
        assert_eq!(focus.node, id_of(&root.children[1].children[1]));
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(focus.node, id_of(&root.children[1].children[2]));
    }

    #[test]
    fn tab_from_a_view_not_taking_the_focus_goes_to_the_next_after_it() {
        let form = crate::column![
            empty::<Told>()
                .min_size(10.0, 10.0)
                .on_press(Told::Pressed(0)),
            crate::row![empty().min_size(10.0, 10.0)].autofocus(),
            entry("after"),
        ];
        let mut root = drawn(form, 200.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        assert_eq!(focus.node, id_of(&root.children[1]));
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(focus.node, id_of(&root.children[2]));
        focus.node = id_of(&root.children[1]);
        tap(&mut focus, &mut root, Keysym::Tab, true);
        assert_eq!(
            focus.node,
            id_of(&root.children[0]),
            "and back, the one before"
        );
    }

    #[test]
    fn keys_step_a_grid_by_cells_rows_pages_and_ends() {
        use super::step_to;
        let step = |at, key| step_to(at, key, 4, 10, 2);
        assert_eq!(step(None, Keysym::Down), Some(0), "from none, the first");
        assert_eq!(step(None, Keysym::End), Some(9));
        assert_eq!(step(Some(5), Keysym::Left), Some(4));
        assert_eq!(step(Some(0), Keysym::Left), Some(0));
        assert_eq!(step(Some(9), Keysym::Right), Some(9));
        assert_eq!(step(Some(5), Keysym::Up), Some(1));
        assert_eq!(step(Some(1), Keysym::Up), Some(1));
        assert_eq!(step(Some(5), Keysym::Down), Some(9));
        assert_eq!(
            step(Some(6), Keysym::Down),
            Some(9),
            "short of a cell below"
        );
        assert_eq!(step(Some(9), Keysym::Down), Some(9));
        assert_eq!(step(Some(6), Keysym::Home), Some(0));
        assert_eq!(step(Some(1), Keysym::End), Some(9));
        assert_eq!(step(Some(1), Keysym::Page_Down), Some(9));
        assert_eq!(step(Some(9), Keysym::Page_Up), Some(1));
        assert_eq!(step(Some(1), Keysym::a), None);
        assert_eq!(step_to(Some(1), Keysym::Left, 1, 10, 2), None, "a list");
        assert_eq!(step_to(None, Keysym::Down, 4, 0, 2), None, "nothing in it");
    }

    #[test]
    fn space_on_a_view_it_does_not_press_goes_on_to_the_shortcuts() {
        let view: View<Told> = crate::column![
            crate::lazy_grid(2, 4, (10.0, 10.0), |_| empty())
                .on_step(None, |to, keys| Told::Stepped(to, keys.shift)),
        ]
        .shortcut("space", Told::Pressed(7))
        .shortcut("<Control>space", Told::Pressed(8))
        .into();
        let mut root = drawn(view, 20.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(focus.node, id_of(&root.children[0]));
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::space, false),
            [Told::Pressed(7)]
        );
        let mut typesetter = Typesetter::default();
        let mut told = Vec::new();
        for pressed in [true, false] {
            let control_space = Keystroke {
                modifiers: Modifiers {
                    control: true,
                    ..Modifiers::default()
                },
                ..struck(Keysym::space, pressed, false)
            };
            focus.key(&mut root, &control_space, &mut typesetter, &mut told);
        }
        assert_eq!(told, [Told::Pressed(8)]);
    }

    #[test]
    fn the_menu_key_opens_the_menu_of_the_cell_the_keys_are_on() {
        let grid = |at| -> View<Told> {
            crate::column![
                crate::lazy_grid(2, 4, (10.0, 10.0), |cell| {
                    let cell = u8::try_from(cell).unwrap_or(u8::MAX);
                    empty().on_secondary_press(move |_, _| Told::Pressed(cell))
                })
                .on_step(at, |to, keys| Told::Stepped(to, keys.shift))
                .on_secondary_press(|_, _| Told::Pressed(9))
                .min_size(20.0, 60.0),
            ]
            .into()
        };
        let mut root = drawn(grid(Some(3)), 20.0, 60.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Menu, false),
            [Told::Pressed(3)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::F10, true),
            [Told::Pressed(3)],
            "Shift+F10 too"
        );
        let mut root = drawn(grid(None), 20.0, 60.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Menu, false),
            [Told::Pressed(9)],
            "no cell: what is in the grid's middle"
        );
    }

    #[test]
    fn control_with_a_page_key_goes_on_from_a_grid_to_the_shortcuts() {
        let view: View<Told> = crate::column![
            crate::lazy_grid(2, 4, (10.0, 10.0), |_| empty())
                .on_step(Some(0), |to, keys| Told::Stepped(to, keys.shift)),
        ]
        .shortcut("<Control>Page_Down", Told::Pressed(7))
        .into();
        let mut root = drawn(view, 20.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        let mut typesetter = Typesetter::default();
        let mut told = Vec::new();
        for pressed in [true, false] {
            let control_page = Keystroke {
                modifiers: Modifiers {
                    control: true,
                    ..Modifiers::default()
                },
                ..struck(Keysym::Page_Down, pressed, false)
            };
            focus.key(&mut root, &control_page, &mut typesetter, &mut told);
        }
        assert_eq!(told, [Told::Pressed(7)]);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Page_Down, false),
            [Told::Stepped(2, false)],
            "alone, it pages"
        );
    }

    #[test]
    fn a_grid_the_keys_step_in_is_one_stop_for_tab() {
        let view: View<Told> = crate::column![
            crate::lazy_grid(2, 4, (10.0, 10.0), |at| {
                empty().on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
            })
            .on_step(Some(1), |to, keys| Told::Stepped(to, keys.shift)),
            empty().min_size(10.0, 10.0).on_press(Told::Pressed(9)),
        ]
        .into();
        let mut root = drawn(view, 20.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(focus.node, id_of(&root.children[0]), "the grid, not a cell");
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Down, false),
            [Told::Stepped(3, false)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Left, true),
            [Told::Stepped(0, true)]
        );
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(focus.node, id_of(&root.children[1]), "past its cells");
        let mut typesetter = Typesetter::default();
        focus.pressed(
            &mut root,
            (15.0, 15.0),
            false,
            false,
            Instant::now(),
            &mut typesetter,
        );
        assert_eq!(focus.node, id_of(&root.children[0].children[3]), "a cell");
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            focus.node,
            id_of(&root.children[1]),
            "from a cell, past them"
        );
    }

    #[test]
    fn tab_takes_a_completion_into_its_field_and_then_moves_the_focus_on() {
        let view = |completion: &str| -> View<Told> {
            crate::column![
                entry("/ho")
                    .completion(completion)
                    .on_input(Told::Typed)
                    .autofocus(),
                empty().min_size(10.0, 10.0).on_press(Told::Pressed(0)),
            ]
            .into()
        };
        let mut root = drawn(view(""), 100.0, 40.0);
        root.update(view("me/"), &mut Vec::new());
        let id = id_of(&root.children[0]).expect("a field");
        let shown = super::entry(&mut root, id)
            .expect("a field")
            .0
            .text
            .as_str()
            .to_owned();
        assert_eq!(shown, "/home/", "shown once as it comes");
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        let told = tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(told, [Told::Typed("/home/".into())]);
        assert_eq!(focus.node, id_of(&root.children[0]), "the focus stays");
        assert_eq!(tap(&mut focus, &mut root, Keysym::Tab, false), []);
        assert_eq!(focus.node, id_of(&root.children[1]), "then moves on");
    }

    #[test]
    fn a_field_the_focus_comes_to_but_by_a_press_has_its_text_selected() {
        let fields = || crate::column![entry::<Told>("first").autofocus(), entry("second")];
        let mut root = drawn(fields(), 100.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        let selected = |root: &mut Node<Told>, at: usize| {
            let id = id_of(&root.children[at]).expect("a field");
            super::entry(root, id).expect("a field").0.selection()
        };
        assert_eq!(selected(&mut root, 0), 0..5, "taken as it showed");
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(selected(&mut root, 1), 0..6, "taken by Tab");
        let mut typesetter = Typesetter::default();
        focus.pressed(
            &mut root,
            (90.0, 10.0),
            true,
            false,
            Instant::now(),
            &mut typesetter,
        );
        focus.mark(&mut root);
        assert_eq!(selected(&mut root, 0), 5..5, "pressed at its end");
    }

    #[test]
    fn a_field_given_a_part_to_select_selects_it_as_the_focus_comes() {
        let fields = || {
            crate::column![
                entry::<Told>("notes.txt").select_on_focus(0..5).autofocus(),
                entry("report.pdf").select_on_focus(0..6),
            ]
        };
        let mut root = drawn(fields(), 100.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        let selected = |root: &mut Node<Told>, at: usize| {
            let id = id_of(&root.children[at]).expect("a field");
            super::entry(root, id).expect("a field").0.selection()
        };
        assert_eq!(selected(&mut root, 0), 0..5, "taken as it showed");
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(selected(&mut root, 1), 0..6, "taken by Tab");
    }

    #[test]
    fn a_second_click_soon_after_the_first_selects_the_word_under_it() {
        let mut root = drawn(crate::column![entry::<Told>("hello world")], 200.0, 20.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        let mut typesetter = Typesetter::default();
        let selected = |root: &mut Node<Told>| {
            let id = id_of(&root.children[0]).expect("a field");
            super::entry(root, id).expect("a field").0.selection()
        };
        let first = Instant::now();
        let mut click = |root: &mut Node<Told>, at: Instant| {
            focus.pressed(root, (190.0, 10.0), true, false, at, &mut typesetter);
            focus.let_go();
        };
        click(&mut root, first);
        assert_eq!(selected(&mut root), 11..11, "one click puts the caret");
        click(&mut root, first + Duration::from_millis(200));
        assert_eq!(selected(&mut root), 6..11, "a second selects the word");
        click(&mut root, first + Duration::from_secs(1));
        click(&mut root, first + Duration::from_millis(1500));
        assert_eq!(selected(&mut root), 11..11, "one late is a click again");
    }

    #[test]
    fn views_reading_the_focus_are_told_as_it_comes_and_goes() {
        let view = crate::column![
            crate::row![entry::<Told>("text").autofocus()]
                .on_focus(|focused| Told::Focused(0, focused)),
            empty()
                .min_size(10.0, 10.0)
                .on_press(Told::Pressed(0))
                .on_focus(|focused| Told::Focused(1, focused)),
        ];
        let mut root = drawn(view, 100.0, 40.0);
        let mut focus = Focus::default();
        let mut told = Vec::new();
        focus.tell(&mut root, &mut told);
        assert!(told.is_empty(), "not while the surface lacks the keyboard");
        focus.keyboard(true);
        focus.tell(&mut root, &mut told);
        assert_eq!(told, [Told::Focused(0, true)]);
        told.clear();
        focus.tell(&mut root, &mut told);
        assert!(told.is_empty(), "told once");
        tap(&mut focus, &mut root, Keysym::Tab, false);
        focus.tell(&mut root, &mut told);
        assert_eq!(told, [Told::Focused(0, false), Told::Focused(1, true)]);
        told.clear();
        focus.keyboard(false);
        focus.tell(&mut root, &mut told);
        assert_eq!(told, [Told::Focused(1, false)]);
    }

    #[test]
    fn menu_key_and_shift_f10_queue_node_owned_context_menu_and_owned_submenu_navigates() {
        let item = empty::<Told>()
            .min_size(100.0, 40.0)
            .focusable(true)
            .autofocus()
            .context_menu(|| {
                crate::menu::menu([vec![
                    crate::menu::MenuItem::submenu(
                        "More",
                        [vec![crate::menu::MenuItem::new("Deep", Told::Pressed(9))]],
                    ),
                    crate::menu::MenuItem::new("Direct", Told::Pressed(1)),
                ]])
            });
        let mut root = drawn(item, 200.0, 100.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.mark(&mut root);
        let mut typesetter = Typesetter::default();
        let mut told = Vec::new();
        focus.key(
            &mut root,
            &Keystroke {
                keysym: Keysym::F10,
                plain: Keysym::F10,
                text: String::new(),
                modifiers: crate::view::Modifiers {
                    shift: true,
                    ..Default::default()
                },
                pressed: true,
                repeat: false,
                keycode: 0,
                latin_keysym: None,
            },
            &mut typesetter,
            &mut told,
        );
        assert_eq!(focus.pressed.context_menus.len(), 1);
        let menu = focus.pressed.context_menus.remove(0);
        assert!(menu.keyed);
        assert_eq!(menu.touch, None);
        assert!(root.open_context_menu(menu, false));
        let popover = root.popover.as_mut().expect("context menu opened");
        popover.root.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 200.0,
            },
            &mut typesetter,
        );
        let mut ids = crate::draw::Ids::default();
        crate::draw::unseen(&mut popover.root, &mut typesetter, &mut ids);
        let mut menu_focus = Focus::default();
        menu_focus.keyboard(true);
        menu_focus.mark(&mut popover.root);

        // Right arrow on "More" opens its cascading submenu popover without telling the app.
        let told = tap(&mut menu_focus, &mut popover.root, Keysym::Right, false);
        assert_eq!(told, []);
        assert_eq!(menu_focus.pressed.opened.len(), 1);
        let open_id = menu_focus.pressed.opened.remove(0);
        assert!(popover.root.open_popover(open_id, true));
    }

    #[test]
    fn inline_submenu_navigates_in_place_on_right_and_left() {
        let mut typesetter = Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        let inline_item = empty::<Told>()
            .min_size(100.0, 40.0)
            .focusable(true)
            .autofocus()
            .context_menu(|| {
                crate::menu::menu([vec![
                    crate::menu::MenuItem::inline_submenu(
                        "More",
                        [vec![crate::menu::MenuItem::new("Deep", Told::Pressed(9))]],
                    ),
                    crate::menu::MenuItem::new("Direct", Told::Pressed(1)),
                ]])
            });
        let mut inline_root = drawn(inline_item, 200.0, 100.0);
        let mut inline_focus = Focus::default();
        inline_focus.keyboard(true);
        inline_focus.mark(&mut inline_root);
        let inline_id = crate::input::id_of(&inline_root).expect("root id");
        assert!(inline_root.open_context_menu(
            crate::input::ContextMenuOpen {
                id: inline_id,
                local: (0.0, 0.0),
                keyed: true,
                touch: None,
            },
            false,
        ));
        let inline_popover = inline_root.popover.as_mut().expect("inline menu opened");
        inline_popover.root.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 200.0,
            },
            &mut typesetter,
        );
        crate::draw::unseen(&mut inline_popover.root, &mut typesetter, &mut ids);
        let mut inline_menu_focus = Focus::default();
        inline_menu_focus.keyboard(true);
        inline_menu_focus.mark(&mut inline_popover.root);

        let told = tap(
            &mut inline_menu_focus,
            &mut inline_popover.root,
            Keysym::Right,
            false,
        );
        assert_eq!(told, []);
        assert_eq!(inline_menu_focus.pressed.switches.len(), 1);
        let (switch_id, page) = inline_menu_focus.pressed.switches.remove(0);
        assert!(inline_popover.root.switch_stack(switch_id, page));
        inline_popover.root.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 200.0,
            },
            &mut typesetter,
        );
        crate::draw::unseen(&mut inline_popover.root, &mut typesetter, &mut ids);
        inline_menu_focus.mark(&mut inline_popover.root);

        let told = tap(
            &mut inline_menu_focus,
            &mut inline_popover.root,
            Keysym::Left,
            false,
        );
        assert_eq!(told, []);
        assert_eq!(inline_menu_focus.pressed.switches.len(), 1);
        let (back_id, parent) = inline_menu_focus.pressed.switches.remove(0);
        assert!(inline_popover.root.switch_stack(back_id, parent));
    }

    #[test]
    fn on_key_direct_consumes_keystrokes_before_on_key_and_shortcuts() {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(u32, Option<Keysym>)>::new()));
        let seen_cb = std::rc::Rc::clone(&seen);
        let view: View<Told> = empty()
            .min_size(10.0, 10.0)
            .focusable(true)
            .on_key_direct(move |k| {
                seen_cb.borrow_mut().push((k.keycode, k.latin_keysym));
                k.keysym != Keysym::F1
            })
            .on_key(|_| Some(Told::Pressed(1)))
            .shortcut("<Control>q", Told::Pressed(2));
        let mut root = drawn(view, 10.0, 10.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        seen.borrow_mut().clear();
        let mut typesetter = Typesetter::default();
        let mut told = Vec::new();
        let ks = Keystroke {
            keysym: Keysym::q,
            plain: Keysym::q,
            text: "q".to_owned(),
            modifiers: Modifiers {
                control: true,
                ..Modifiers::default()
            },
            pressed: true,
            repeat: false,
            keycode: 16,
            latin_keysym: Some(Keysym::q),
        };
        focus.key(&mut root, &ks, &mut typesetter, &mut told);
        assert!(
            told.is_empty(),
            "direct key handler must suppress message emission"
        );
        assert_eq!(*seen.borrow(), vec![(16, Some(Keysym::q))]);
    }

    #[test]
    fn selectable_label_preserves_links_spans_ellipsize_and_copies_selection() {
        let link_range = 6..25;
        let view: View<Told> = crate::label("Visit https://example.org for bold notes")
            .links(vec![link_range.clone()], |idx| {
                Told::Pressed(u8::try_from(idx).unwrap())
            })
            .spans(vec![
                crate::TextSpan::new(30..34)
                    .bold()
                    .color([1.0, 0.2, 0.2, 1.0]),
            ])
            .wrap()
            .max_lines(2)
            .selectable()
            .into();
        let mut root = drawn(view, 320.0, 60.0);
        let Shown::Label(text) = &root.shown else {
            panic!("selectable label must remain Shown::Label, not Shown::Entry");
        };
        assert!(text.label.selectable);
        assert_eq!(text.label.links, vec![link_range]);
        assert_eq!(text.label.spans.len(), 1);
        assert_eq!(text.label.lines, Some(2));

        let mut focus = Focus::default();
        let mut typesetter = Typesetter::default();
        focus.keyboard(true);
        let now = Instant::now();
        assert!(focus.pressed(&mut root, (4.0, 10.0), true, false, now, &mut typesetter,));
        focus.pointed(&mut root, (40.0, 10.0), &mut typesetter);
        focus.let_go();
        focus.mark(&mut root);
        assert!(root.touched.typing);
        assert!(!root.touched.focused, "pointer click draws no focus ring");

        let mut told = Vec::new();
        let ctrl_c = Keystroke {
            keysym: Keysym::c,
            plain: Keysym::c,
            text: "c".to_owned(),
            modifiers: Modifiers {
                control: true,
                ..Modifiers::default()
            },
            pressed: true,
            repeat: false,
            keycode: 54,
            latin_keysym: Some(Keysym::c),
        };
        let clip = focus.key(&mut root, &ctrl_c, &mut typesetter, &mut told);
        match clip {
            Some(super::Clip::Copy(copied)) => assert_ne!(copied, ""),
            other => panic!("expected selected text copied, got {other:?}"),
        }

        // Ctrl+A selects the entire text and copies it cleanly.
        let ctrl_a = Keystroke {
            keysym: Keysym::a,
            plain: Keysym::a,
            text: "a".to_owned(),
            modifiers: Modifiers {
                control: true,
                ..Modifiers::default()
            },
            pressed: true,
            repeat: false,
            keycode: 38,
            latin_keysym: Some(Keysym::a),
        };
        focus.key(&mut root, &ctrl_a, &mut typesetter, &mut told);
        let clip = focus.key(&mut root, &ctrl_c, &mut typesetter, &mut told);
        assert_eq!(
            clip,
            Some(super::Clip::Copy(
                "Visit https://example.org for bold notes".to_owned()
            ))
        );
    }

    #[test]
    fn selectable_label_skips_tab_by_default_and_supports_shift_click_word_and_vertical_selection()
    {
        // Tab skips selectable labels unless explicitly marked focusable(true).
        let page: View<Told> = crate::column![
            empty().min_size(20.0, 20.0).on_press(Told::Pressed(1)),
            crate::label("First line here\nSecond line here")
                .wrap()
                .selectable(),
            empty().min_size(20.0, 20.0).on_press(Told::Pressed(2)),
        ]
        .into();
        let mut root = drawn(page, 260.0, 120.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(focus.node, id_of(&root.children[0]));
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            focus.node,
            id_of(&root.children[2]),
            "Tab skips selectable label"
        );

        // Shift+Click extends selection, Ctrl+Shift+Right selects by word,
        // Shift+Down extends to the next line, and selection_boxes merges across spaces.
        let label_view: View<Told> = crate::label("alpha beta gamma\ndelta epsilon")
            .wrap()
            .selectable()
            .align(crate::Align::Start, crate::Align::Start)
            .into();
        let mut root = drawn(label_view, 260.0, 80.0);
        let mut focus = Focus::default();
        let mut typesetter = Typesetter::default();
        focus.keyboard(true);
        let now = Instant::now();
        assert!(focus.pressed(&mut root, (0.0, 6.0), true, false, now, &mut typesetter));
        focus.let_go();
        assert!(focus.pressed(
            &mut root,
            (100.0, 6.0),
            true,
            true,
            now + Duration::from_millis(50),
            &mut typesetter,
        ));
        focus.let_go();
        let Shown::Label(text) = &root.shown else {
            panic!("expected Shown::Label");
        };
        let shifted = text.selected_text().expect("Shift+Click selection");
        assert!(shifted.starts_with("alpha "), "got {shifted:?}");
        // Single visual line selection merges across spaces into one box.
        assert_eq!(text.selection_boxes().len(), 1);

        // Reset at start and test Ctrl+Shift+Right then Shift+Down.
        let mut told = Vec::new();
        assert!(focus.pressed(
            &mut root,
            (0.0, 6.0),
            true,
            false,
            now + Duration::from_secs(1),
            &mut typesetter,
        ));
        focus.let_go();
        let ctrl_shift_right = Keystroke {
            keysym: Keysym::Right,
            plain: Keysym::Right,
            text: String::new(),
            modifiers: Modifiers {
                control: true,
                shift: true,
                ..Modifiers::default()
            },
            pressed: true,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        };
        focus.key(&mut root, &ctrl_shift_right, &mut typesetter, &mut told);
        let Shown::Label(text) = &root.shown else {
            panic!("expected Shown::Label");
        };
        assert_eq!(text.selected_text().as_deref(), Some("alpha"));

        let shift_down = struck(Keysym::Down, true, true);
        focus.key(&mut root, &shift_down, &mut typesetter, &mut told);
        let Shown::Label(text) = &root.shown else {
            panic!("expected Shown::Label");
        };
        let multiline = text.selected_text().expect("Shift+Down selection");
        assert!(
            multiline.contains('\n'),
            "expected selection across newline, got {multiline:?}"
        );
        assert_eq!(text.selection_boxes().len(), 2);
    }

    #[test]
    fn modal_blocks_unhandled_keys_from_reaching_background_handlers() {
        let modal: View<Told> =
            crate::column![empty().min_size(20.0, 20.0).on_press(Told::Pressed(1)),]
                .modal()
                .into();
        let page: View<Told> = crate::overlay![
            empty().min_size(100.0, 100.0).on_press(Told::Pressed(0)),
            modal,
        ]
        .on_key(|keystroke| keystroke.pressed.then_some(Told::Pressed(99)))
        .into();
        let mut root = drawn(page, 200.0, 200.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        let told = tap(&mut focus, &mut root, Keysym::a, false);
        assert!(
            told.is_empty(),
            "unhandled keys must not leak past modal into background on_key: {told:?}"
        );
    }

    #[test]
    fn menu_arrow_navigation_wraps_at_ends() {
        let view = crate::menu::menu([vec![
            crate::menu::MenuItem::new("First", Told::Pressed(1)),
            crate::menu::MenuItem::new("Second", Told::Pressed(2)),
            crate::menu::MenuItem::new("Third", Told::Pressed(3)),
        ]]);
        let mut root = drawn(view, 220.0, 200.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.settle(&mut root);
        // Starts autofocused on First; pressing Up wraps to Third.
        tap(&mut focus, &mut root, Keysym::Up, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            vec![Told::Pressed(3)]
        );
        // Pressing Down from Third wraps back to First.
        tap(&mut focus, &mut root, Keysym::Down, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            vec![Told::Pressed(1)]
        );
    }

    #[test]
    fn drag_select_in_numbered_multiline_entry_subtracts_gutter_width() {
        let view: View<Told> = entry("abcdefghij\nklmnopqrst")
            .multiline()
            .line_numbers()
            .min_size(300.0, 80.0)
            .into();
        let mut root = drawn(view, 300.0, 80.0);
        let mut typesetter = Typesetter::default();
        let mut focus = Focus::default();
        focus.keyboard(true);
        let id = id_of(&root).expect("entry node");
        let (gutter, start_x, y) = {
            let (field, place) = super::entry(&mut root, id).expect("entry node");
            let gutter = field.gutter_width(&mut typesetter);
            assert!(gutter > 0.0, "expected nonzero line-number gutter");
            (gutter, place.frame.x + gutter + 1.0, place.frame.y + 8.0)
        };
        assert!(focus.pressed(
            &mut root,
            (start_x, y),
            true,
            false,
            Instant::now(),
            &mut typesetter,
        ));
        let (caret_x_on_press, _, _) = super::entry(&mut root, id)
            .expect("entry node")
            .0
            .caret(&mut typesetter);

        focus.pointed(&mut root, (start_x, y), &mut typesetter);

        let (field, _) = super::entry(&mut root, id).expect("entry node");
        let (caret_x_after_drag, _, _) = field.caret(&mut typesetter);
        assert!(
            field.selection().is_empty(),
            "dragging at press point (gutter={gutter}) must not shift selection: {:?}",
            field.selection()
        );
        assert!(
            (caret_x_after_drag - caret_x_on_press).abs() < 0.01,
            "caret x shifted from {caret_x_on_press} to {caret_x_after_drag}"
        );
    }

    #[test]
    fn lazy_grid_page_keys_with_zero_cell_height_do_not_overflow() {
        let view: View<Told> = crate::scroll(
            crate::Axis::Down,
            crate::lazy_grid(2, 10, (10.0, 0.0), |_| empty())
                .on_step(Some(2), |to, keys| Told::Stepped(to, keys.shift)),
        )
        .into();
        let mut root = drawn(view, 100.0, 100.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);

        // `lazy_grid` clamps cell height to >= 1.0, so a 100 px viewport fits all rows.
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Page_Down, false),
            [Told::Stepped(9, false)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Page_Up, false),
            [Told::Stepped(0, false)]
        );

        // Even if a zero cell height reaches layout directly, `stepped` falls back to 1 row.
        if let Shown::LazyGrid(lazy) = &mut root.children[0].shown {
            lazy.cell[1] = 0.0;
        }
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Page_Down, false),
            [Told::Stepped(4, false)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Page_Up, false),
            [Told::Stepped(0, false)]
        );
        assert_eq!(
            super::step_to(Some(2), Keysym::Page_Down, 2, 10, usize::MAX),
            Some(9)
        );
        assert_eq!(
            super::step_to(Some(2), Keysym::Page_Up, 2, 10, usize::MAX),
            Some(0)
        );
    }

    #[test]
    fn unhandled_navigation_keys_fall_through_to_shortcuts_outside_arrow_containers() {
        let with_shortcuts = |view: View<Told>| {
            view.shortcut("Home", Told::Pressed(10))
                .shortcut("End", Told::Pressed(11))
                .shortcut("Up", Told::Pressed(12))
                .shortcut("Down", Told::Pressed(13))
        };

        // No arrowable container: shortcuts fire whether focus is absent or on a plain button.
        let mut root = drawn(with_shortcuts(buttons()), 10.0, 30.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Home, false),
            [Told::Pressed(10)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::End, false),
            [Told::Pressed(11)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Up, false),
            [Told::Pressed(12)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Down, false),
            [Told::Pressed(13)]
        );
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Home, false),
            [Told::Pressed(10)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::End, false),
            [Told::Pressed(11)]
        );

        // Focus outside an arrowable list still triggers shortcuts; focus inside keeps arrow nav.
        let mixed: View<Told> = crate::column![
            empty().min_size(10.0, 10.0).on_press(Told::Pressed(99)),
            buttons().arrow_navigation(),
        ]
        .into();
        let mut root = drawn(with_shortcuts(mixed), 10.0, 50.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Home, false),
            [Told::Pressed(10)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Down, false),
            [Told::Pressed(13)]
        );

        // Tab into the arrowable list: arrow/Home/End stay owned by the list.
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(tap(&mut focus, &mut root, Keysym::Home, false), []);
        assert_eq!(tap(&mut focus, &mut root, Keysym::End, false), []);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(1)]
        );
        assert_eq!(tap(&mut focus, &mut root, Keysym::Up, false), []);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(0)]
        );

        // Hidden stack page with arrow navigation must not capture shortcuts on the visible page.
        let stacked: View<Told> = crate::stack(
            0,
            [empty().min_size(10.0, 10.0), buttons().arrow_navigation()],
        )
        .into();
        let mut root = drawn(with_shortcuts(stacked), 10.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Home, false),
            [Told::Pressed(10)]
        );
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::End, false),
            [Told::Pressed(11)]
        );
    }

    #[test]
    fn explicit_focus_request_is_not_overwritten_on_modal_exit() {
        let page = |show_modal: bool| -> View<Told> {
            let base = crate::column![
                empty()
                    .min_size(10.0, 10.0)
                    .on_press(Told::Pressed(0))
                    .key("first"),
                empty()
                    .min_size(10.0, 10.0)
                    .on_press(Told::Pressed(1))
                    .key("second"),
            ];
            let over = show_modal.then(|| {
                crate::overlay![
                    empty()
                        .min_size(10.0, 10.0)
                        .on_press(Told::Pressed(2))
                        .autofocus()
                ]
                .modal()
                .key("sheet")
            });
            crate::overlay![base, ..over].into()
        };

        let mut root = Node::new(page(false));
        let mut typesetter = Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        let bounds = Place {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let mut focus = Focus::default();
        focus.keyboard(true);
        let mut told = Vec::new();
        focus.allocate(&mut root, bounds, &mut typesetter);
        crate::draw::unseen(&mut root, &mut typesetter, &mut ids);
        tap(&mut focus, &mut root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(0)]
        );

        // Open modal while first button holds focus.
        root.update(page(true), &mut Vec::new());
        focus.allocate(&mut root, bounds, &mut typesetter);
        crate::draw::unseen(&mut root, &mut typesetter, &mut ids);
        focus.tell(&mut root, &mut told);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(2)]
        );

        // Close modal and explicitly request focus on the second button.
        root.update(page(false), &mut Vec::new());
        focus.allocate(&mut root, bounds, &mut typesetter);
        crate::draw::unseen(&mut root, &mut typesetter, &mut ids);
        assert!(root.ask_focus_keyed(crate::view::Key::of("second"), false));
        focus.tell(&mut root, &mut told);
        assert_eq!(
            tap(&mut focus, &mut root, Keysym::Return, false),
            [Told::Pressed(1)],
            "explicit focus request must win over restored pre-modal focus"
        );
        assert!(
            focus.outside.is_none(),
            "pre-modal focus slot must be drained on modal exit"
        );
    }
}
