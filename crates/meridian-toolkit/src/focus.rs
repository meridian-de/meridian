//! The keyboard's focus on a surface's views: the view keys go to first,
//! then the views it is in, moved by Tab and by presses; Enter and Space
//! press it.

use meridian_canvas::NodeId;

use crate::{
    input::{deepest, id_of},
    tree::Node,
    view::{Keystroke, Keysym},
};

#[derive(Debug, Default)]
pub(crate) struct Focus {
    node: Option<NodeId>,
    visible: bool,
    keyboard: bool,
    spaced: Option<NodeId>,
}

impl Focus {
    pub(crate) fn keyboard(&mut self, on: bool) {
        self.keyboard = on;
        self.spaced = None;
    }

    pub(crate) fn pressed<M>(&mut self, root: &Node<M>, x: f32, y: f32) {
        if let Some(id) = deepest(root, x, y, &|node| node.handlers.focusable()) {
            self.node = Some(id);
            self.visible = false;
        }
    }

    pub(crate) fn key<M: Clone>(
        &mut self,
        root: &Node<M>,
        keystroke: &Keystroke,
        told: &mut Vec<M>,
    ) {
        self.settle(root);
        let mut path = Vec::new();
        if let Some(id) = self.node {
            holding(root, id, &mut path);
        }
        if path.is_empty() {
            path.push(root);
        }
        let read = path.iter().rev().find_map(|node| {
            node.handlers
                .key
                .as_ref()
                .and_then(|struck| struck(keystroke))
        });
        if let Some(message) = read {
            told.push(message);
            return;
        }
        let focused = self.node.and_then(|_| path.last().copied());
        let pressing = focused.and_then(|node| node.handlers.press.clone());
        let keysym = keystroke.keysym;
        let held = keystroke.modifiers;
        match (keysym, keystroke.pressed) {
            (Keysym::Tab | Keysym::ISO_Left_Tab, true) if !held.control && !held.alt => {
                let back = held.shift || keysym == Keysym::ISO_Left_Tab;
                self.step(root, back);
            }
            (Keysym::Return | Keysym::KP_Enter | Keysym::ISO_Enter, true) if !keystroke.repeat => {
                told.extend(pressing);
            }
            (Keysym::space | Keysym::KP_Space, true) if !keystroke.repeat => {
                self.spaced = self.node.filter(|_| pressing.is_some());
            }
            (Keysym::space | Keysym::KP_Space, false)
                if self
                    .spaced
                    .take()
                    .is_some_and(|spaced| Some(spaced) == self.node) =>
            {
                told.extend(pressing);
            }
            _ => {}
        }
    }

    fn step<M>(&mut self, root: &Node<M>, back: bool) {
        let mut order = Vec::new();
        focusable(root, &mut order);
        if order.is_empty() {
            return;
        }
        let at = self
            .node
            .and_then(|node| order.iter().position(|&id| id == node));
        let count = order.len();
        let next = match (at, back) {
            (None, false) => 0,
            (None, true) => count - 1,
            (Some(at), false) => (at + 1) % count,
            (Some(at), true) => (at + count - 1) % count,
        };
        self.node = Some(order[next]);
        self.visible = true;
        self.spaced = None;
    }

    fn settle<M>(&mut self, root: &Node<M>) {
        if self
            .node
            .is_some_and(|id| !holding(root, id, &mut Vec::new()))
        {
            self.node = None;
            self.spaced = None;
        }
        if self.node.is_none() {
            self.node = autofocused(root);
            self.visible = false;
        }
    }

    pub(crate) fn mark<M>(&mut self, root: &mut Node<M>) {
        self.settle(root);
        let shown = self.node.filter(|_| self.visible && self.keyboard);
        mark(root, shown);
    }
}

fn holding<'a, M>(node: &'a Node<M>, id: NodeId, path: &mut Vec<&'a Node<M>>) -> bool {
    path.push(node);
    if id_of(node) == Some(id) {
        return true;
    }
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        if holding(child, id, path) {
            return true;
        }
    }
    path.pop();
    false
}

fn focusable<M>(node: &Node<M>, order: &mut Vec<NodeId>) {
    if node.handlers.focusable()
        && let Some(id) = id_of(node)
    {
        order.push(id);
    }
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        focusable(child, order);
    }
}

fn autofocused<M>(node: &Node<M>) -> Option<NodeId> {
    if node.handlers.autofocus {
        return id_of(node);
    }
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .find_map(autofocused)
}

fn mark<M>(node: &mut Node<M>, shown: Option<NodeId>) {
    node.touched.focused = shown.is_some() && id_of(node) == shown;
    for child in &mut node.children {
        mark(child, shown);
    }
}

#[cfg(test)]
mod tests {
    use super::Focus;
    use crate::{
        draw::drawn,
        input::id_of,
        tree::Node,
        view::{Keystroke, Keysym, Modifiers, View, column, empty},
    };

    #[derive(Debug, Clone, PartialEq)]
    enum Told {
        Pressed(u8),
        Typed(String),
    }

    fn struck(keysym: Keysym, pressed: bool, shift: bool) -> Keystroke {
        Keystroke {
            keysym,
            text: String::new(),
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
            pressed,
            repeat: false,
        }
    }

    fn tap(focus: &mut Focus, root: &Node<Told>, keysym: Keysym, shift: bool) -> Vec<Told> {
        let mut told = Vec::new();
        focus.key(root, &struck(keysym, true, shift), &mut told);
        focus.key(root, &struck(keysym, false, shift), &mut told);
        told
    }

    fn buttons() -> View<Told> {
        column([
            empty().least(10.0, 10.0).on_press(Told::Pressed(0)),
            empty().least(10.0, 10.0),
            empty().least(10.0, 10.0).on_press(Told::Pressed(1)),
        ])
    }

    fn focused(root: &Node<Told>) -> Vec<bool> {
        root.children
            .iter()
            .map(|child| child.touched.focused)
            .collect()
    }

    #[test]
    fn tab_goes_round_the_views_that_take_the_focus_and_enter_presses_it() {
        let root = drawn(buttons(), 10.0, 30.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        assert!(tap(&mut focus, &root, Keysym::Return, false).is_empty());
        tap(&mut focus, &root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &root, Keysym::Return, false),
            [Told::Pressed(0)]
        );
        tap(&mut focus, &root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &root, Keysym::space, false),
            [Told::Pressed(1)]
        );
        tap(&mut focus, &root, Keysym::Tab, false);
        assert_eq!(
            tap(&mut focus, &root, Keysym::Return, false),
            [Told::Pressed(0)]
        );
        tap(&mut focus, &root, Keysym::Tab, true);
        assert_eq!(
            tap(&mut focus, &root, Keysym::Return, false),
            [Told::Pressed(1)]
        );
    }

    #[test]
    fn the_focus_shows_once_it_came_by_the_keyboard() {
        let mut root = drawn(buttons(), 10.0, 30.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.pressed(&root, 5.0, 25.0);
        focus.mark(&mut root);
        assert_eq!(focused(&root), [false, false, false]);
        assert_eq!(
            tap(&mut focus, &root, Keysym::Return, false),
            [Told::Pressed(1)]
        );
        tap(&mut focus, &root, Keysym::Tab, false);
        focus.mark(&mut root);
        assert_eq!(focused(&root), [true, false, false]);
        focus.keyboard(false);
        focus.mark(&mut root);
        assert_eq!(focused(&root), [false, false, false]);
    }

    #[test]
    fn keys_go_to_the_focused_view_then_out_through_what_it_is_in() {
        let view = column([
            empty().least(10.0, 10.0).autofocus().on_key(|keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::a)
                    .then(|| Told::Typed("a".to_owned()))
            }),
            empty().least(10.0, 10.0).on_press(Told::Pressed(0)),
        ])
        .on_key(|keystroke| {
            (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                .then(|| Told::Typed("escape".to_owned()))
        });
        let root = drawn(view, 10.0, 20.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        assert_eq!(
            tap(&mut focus, &root, Keysym::a, false),
            [Told::Typed("a".to_owned())]
        );
        assert_eq!(
            tap(&mut focus, &root, Keysym::Escape, false),
            [Told::Typed("escape".to_owned())]
        );
        tap(&mut focus, &root, Keysym::Tab, false);
        assert!(tap(&mut focus, &root, Keysym::a, false).is_empty());
        assert_eq!(
            focus.node,
            id_of(&root.children[1]),
            "Tab went on from the view that took the focus by itself"
        );
    }
}
